//! Built-in OS-native PDF preview (Option A: `Windows.Data.Pdf` on Windows, CoreGraphics
//! `CGPDFDocument` on macOS, plus zero-dependency pure-Rust PDF metadata & page-count parser).
//!
//! Eliminates shipping a ~3.15 MB embedded Rust/C++ PDFium/hayro engine on Windows & macOS
//! while keeping full `UiNode::PageFlow` rendering, 2D zoom, dual-page spread, and synced
//! thumbnail sidebar. Users needing specialized PDF forms/annotations or Linux rasterization can
//! still install any external PDF plugin, which automatically overrides `builtin.pdf`.

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use anyhow::{Result, bail};
use glimpse_core::{
    Align, CancelToken, Direction, EventTarget, FileProbe, HostEffect, IconToken, InspectorField,
    InspectorSection, Justify, PluginView, RenderContext, StatusItem, SurfaceStyle, TextSize,
    TextWeight, UiNode, UiTone, format_bytes,
};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use glimpse_core::{
    HeaderItem, ImageFormatKind, ListItem, MediaSource, PageFitMode, PageFlowItem, SidebarSlot,
};
use serde::{Deserialize, Serialize};

use crate::BuiltinDispatchOutcome;

pub const PLUGIN_ID: &str = "builtin.pdf";
#[cfg(any(target_os = "windows", target_os = "macos"))]
const FLOW_ID: &str = "pdf-pages";
#[cfg(any(target_os = "windows", target_os = "macos"))]
const THUMB_LIST_ID: &str = "pdf-thumbs";
#[cfg(any(target_os = "windows", target_os = "macos"))]
const PAGES_PER_BATCH: usize = 24;
const META_CHUNK_BYTES: usize = 512 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PdfSession {
    #[serde(default)]
    batch: usize,
}

#[derive(Debug, Clone, Default)]
pub struct PdfMetadata {
    pub version: Option<String>,
    pub page_count: Option<usize>,
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
}

pub fn supports_ext(ext: &str, mime: Option<&str>) -> bool {
    ext.eq_ignore_ascii_case("pdf")
        || mime.is_some_and(|m| m.eq_ignore_ascii_case("application/pdf"))
}

pub fn open(probe: &FileProbe, ctx: &RenderContext, cancel: &CancelToken) -> Result<PluginView> {
    render_with_session(probe, &PdfSession::default(), ctx, cancel)
}

pub fn dispatch(
    probe: &FileProbe,
    session_state: Option<&str>,
    event_id: &str,
    payload: Option<&str>,
    ctx: &RenderContext,
    cancel: &CancelToken,
) -> Result<BuiltinDispatchOutcome> {
    let mut session: PdfSession = session_state
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    match event_id {
        "batch" => {
            if let Some(idx) = payload.and_then(|s| s.parse::<usize>().ok()) {
                session.batch = idx;
            }
            let view = render_with_session(probe, &session, ctx, cancel)?;
            Ok(BuiltinDispatchOutcome::View(Box::new(view)))
        }
        other => bail!("unknown builtin.pdf event `{other}`"),
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
struct RenderedPage {
    page_index: usize,
    width: u32,
    height: u32,
    png_bytes: Vec<u8>,
}

fn render_with_session(
    probe: &FileProbe,
    session: &PdfSession,
    ctx: &RenderContext,
    cancel: &CancelToken,
) -> Result<PluginView> {
    if cancel.is_cancelled() {
        bail!("pdf preview cancelled");
    }

    let locale = crate::locale_of(ctx);
    let meta = parse_pdf_metadata(&probe.path).unwrap_or_default();

    #[cfg(any(target_os = "windows", target_os = "macos"))]
    {
        match render_os_native_pages(&probe.path, session.batch, cancel) {
            Ok((total_pages, rendered)) if !rendered.is_empty() => {
                return Ok(build_pageflow_view(
                    probe,
                    &meta,
                    total_pages,
                    session.batch,
                    rendered,
                    locale,
                ));
            }
            Ok(_) => {}
            Err(_) => {
                // Fall back to structured metadata card if password-protected or corrupt.
            }
        }
    }

    Ok(build_metadata_overview(probe, &meta, session.batch, locale))
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
fn build_pageflow_view(
    probe: &FileProbe,
    meta: &PdfMetadata,
    total_pages: usize,
    batch: usize,
    rendered: Vec<RenderedPage>,
    locale: glimpse_core::Locale,
) -> PluginView {
    let total_batches = total_pages.div_ceil(PAGES_PER_BATCH).max(1);
    let active_batch = batch.min(total_batches - 1);
    let mut pages = Vec::with_capacity(rendered.len());
    let mut thumbs = Vec::with_capacity(rendered.len());
    let mut blobs = std::collections::HashMap::with_capacity(rendered.len());

    for (local_idx, rp) in rendered.into_iter().enumerate() {
        let page_num = rp.page_index + 1;
        let blob_id = format!("pdf-p-{page_num}");
        let page_id = format!("page-{page_num}");
        blobs.insert(blob_id.clone(), rp.png_bytes);
        let source = MediaSource::Blob {
            blob_id,
            format: ImageFormatKind::Png,
        };
        let page_label = match locale {
            glimpse_core::Locale::ZhCn => format!("第 {page_num} 页"),
            glimpse_core::Locale::ZhTw => format!("第 {page_num} 頁"),
            glimpse_core::Locale::Ja => format!("{page_num} ページ"),
            glimpse_core::Locale::En => format!("Page {page_num}"),
        };
        pages.push(PageFlowItem {
            id: page_id.clone(),
            source: source.clone(),
            width: rp.width.max(1),
            height: rp.height.max(1),
            label: Some(page_label),
            searchable_text: String::new(),
        });
        thumbs.push(ListItem {
            id: format!("thumb-{page_num}"),
            depth: 0,
            selected: local_idx == 0,
            searchable_text: format!("{page_num}"),
            on_click: Some(EventTarget::host(HostEffect::ScrollListTo {
                list_id: FLOW_ID.to_string(),
                index: local_idx,
            })),
            content: UiNode::Stack {
                direction: Direction::Column,
                gap: 4.0,
                padding: 4.0,
                align: Align::Center,
                justify: Justify::Start,
                surface: SurfaceStyle::None,
                border: false,
                rounded: false,
                fill: true,
                max_width: None,
                children: vec![
                    UiNode::MediaStage {
                        id: format!("thumb-img-{page_num}"),
                        source,
                        width: Some(rp.width.max(1)),
                        height: Some(rp.height.max(1)),
                        interactive: false,
                        max_height: Some(120.0),
                        caption: None,
                        on_click: None,
                        expandable: false,
                    },
                    UiNode::Text {
                        text: page_num.to_string(),
                        size: TextSize::Xs,
                        weight: TextWeight::Normal,
                        tone: UiTone::Muted,
                        monospace: true,
                        font_family: None,
                        selectable: false,
                        truncate: true,
                    },
                ],
            },
        });
    }

    let body = UiNode::PageFlow {
        id: FLOW_ID.to_string(),
        pages,
        default_fit: PageFitMode::Auto,
        sync_thumb_list_id: Some(THUMB_LIST_ID.to_string()),
        empty_message: Some(
            locale
                .tr(
                    "此 PDF 不包含可渲染页面。",
                    "此 PDF 不包含可渲染頁面。",
                    "この PDF には表示可能なページがありません。",
                    "PDF contains no renderable pages.",
                )
                .to_string(),
        ),
    };

    let title = meta
        .title
        .clone()
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| probe.file_name.clone());
    let mut view = PluginView::new(PLUGIN_ID, title, body);
    view.blobs = blobs;
    view.title_icon = Some(IconToken::FileText);
    view.subtitle = Some(format!(
        "PDF · {total_pages} {} · {}",
        locale.tr("页", "頁", "ページ", "pages"),
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(&PdfSession {
        batch: active_batch,
    })
    .ok();

    if total_pages > 1 {
        view.left_sidebar = Some(SidebarSlot {
            id: "pdf-sidebar".to_string(),
            title: Some(format!(
                "{} ({total_pages})",
                locale.tr("页面", "頁面", "ページ", "Pages")
            )),
            default_width: 152.0,
            min_width: 120.0,
            max_width: 240.0,
            default_open: total_pages <= 80,
            body: Box::new(UiNode::VirtualList {
                id: THUMB_LIST_ID.to_string(),
                items: thumbs,
                fixed_item_height: Some(152.0),
                empty_message: None,
                max_content_width: None,
                padding_x: Some(8.0),
                padding_y: Some(8.0),
                item_gap: Some(6.0),
            }),
        });
    }

    view.header_items.push(HeaderItem::icon_btn(
        "pdf-fit-width",
        IconToken::Maximize,
        locale.tr("适应宽度", "符合寬度", "幅に合わせる", "Fit Width"),
        false,
        EventTarget::host(HostEffect::PageFlowSetFit {
            flow_id: FLOW_ID.to_string(),
            mode: PageFitMode::FitWidth,
        }),
    ));
    view.header_items.push(HeaderItem::icon_btn(
        "pdf-fit-page",
        IconToken::Minimize,
        locale.tr("适应页面", "符合頁面", "ページ全体", "Fit Page"),
        false,
        EventTarget::host(HostEffect::PageFlowSetFit {
            flow_id: FLOW_ID.to_string(),
            mode: PageFitMode::FitPage,
        }),
    ));
    view.header_items.push(HeaderItem::Stepper {
        id: "pdf-zoom".to_string(),
        label: locale.tr("缩放", "縮放", "ズーム", "Zoom").to_string(),
        tooltip: Some(
            locale
                .tr(
                    "缩放 PDF 页面（亦支持 Ctrl+滚轮）",
                    "縮放 PDF 頁面（亦支援 Ctrl+滾輪）",
                    "PDF ページを拡大・縮小（Ctrl+ホイール対応）",
                    "Zoom PDF pages (Ctrl+Scroll also supported)",
                )
                .to_string(),
        ),
        dec_icon: IconToken::ZoomOut,
        inc_icon: IconToken::ZoomIn,
        on_dec: EventTarget::host(HostEffect::PageFlowZoom {
            flow_id: FLOW_ID.to_string(),
            delta: -1,
        }),
        on_reset: Some(EventTarget::host(HostEffect::PageFlowZoom {
            flow_id: FLOW_ID.to_string(),
            delta: 0,
        })),
        on_inc: EventTarget::host(HostEffect::PageFlowZoom {
            flow_id: FLOW_ID.to_string(),
            delta: 1,
        }),
    });
    if total_pages > 1 {
        view.header_items.push(HeaderItem::icon_btn(
            "pdf-dual",
            IconToken::Columns2,
            locale.tr(
                "切换双页并排",
                "切換雙頁並排",
                "見開き表示を切替",
                "Toggle Dual-Page Spread",
            ),
            false,
            EventTarget::host(HostEffect::PageFlowToggleDualPage {
                flow_id: FLOW_ID.to_string(),
            }),
        ));
    }
    if total_batches > 1 {
        let start_p = active_batch * PAGES_PER_BATCH + 1;
        let end_p = ((active_batch + 1) * PAGES_PER_BATCH).min(total_pages);
        let prev = active_batch.saturating_sub(1);
        let next = (active_batch + 1).min(total_batches - 1);
        let range_lbl = match locale {
            glimpse_core::Locale::ZhCn => format!("第 {start_p}–{end_p} / {total_pages} 页"),
            glimpse_core::Locale::ZhTw => format!("第 {start_p}–{end_p} / {total_pages} 頁"),
            glimpse_core::Locale::Ja => format!("{start_p}–{end_p} / {total_pages} ページ"),
            glimpse_core::Locale::En => format!("pp. {start_p}–{end_p} / {total_pages}"),
        };
        view.header_items.push(HeaderItem::Stepper {
            id: "pdf-batch".to_string(),
            label: range_lbl,
            tooltip: Some(
                locale
                    .tr(
                        "切换已渲染页范围",
                        "切換已渲染頁範圍",
                        "表示ページ範囲を切替",
                        "Switch rendered page range",
                    )
                    .to_string(),
            ),
            dec_icon: IconToken::ChevronLeft,
            inc_icon: IconToken::ChevronRight,
            on_dec: EventTarget::plugin_with("batch", prev.to_string()),
            on_reset: None,
            on_inc: EventTarget::plugin_with("batch", next.to_string()),
        });
    }

    push_pdf_status_and_inspector(&mut view, probe, meta, Some(total_pages), locale);
    view
}

fn build_metadata_overview(
    probe: &FileProbe,
    meta: &PdfMetadata,
    batch: usize,
    locale: glimpse_core::Locale,
) -> PluginView {
    let pages_unit = locale.tr("页", "頁", "ページ", "pages");
    let mut rows = vec![
        UiNode::Text {
            text: meta
                .title
                .clone()
                .unwrap_or_else(|| probe.file_name.clone()),
            size: TextSize::Lg,
            weight: TextWeight::Semibold,
            tone: UiTone::Default,
            monospace: false,
            font_family: None,
            selectable: true,
            truncate: false,
        },
        UiNode::Text {
            text: format!(
                "PDF {} · {} · {}",
                meta.version.as_deref().unwrap_or(locale.tr(
                    "文档",
                    "文件",
                    "ドキュメント",
                    "Document"
                )),
                meta.page_count
                    .map(|n| format!("{n} {pages_unit}"))
                    .unwrap_or_else(|| {
                        locale
                            .tr("未知页数", "未知頁數", "ページ数不明", "Unknown page count")
                            .to_string()
                    }),
                format_bytes(probe.file_size),
            ),
            size: TextSize::Sm,
            weight: TextWeight::Normal,
            tone: UiTone::Muted,
            monospace: false,
            font_family: None,
            selectable: true,
            truncate: false,
        },
        UiNode::Divider,
    ];

    for (label, val) in [
        (
            locale.tr("作者", "作者", "作成者", "Author"),
            meta.author.as_deref(),
        ),
        (
            locale.tr("主题", "主旨", "件名", "Subject"),
            meta.subject.as_deref(),
        ),
        (
            locale.tr("创建工具", "建立工具", "作成ツール", "Creator"),
            meta.creator.as_deref(),
        ),
        (
            locale.tr("生成程序", "產生程式", "PDF 変換", "Producer"),
            meta.producer.as_deref(),
        ),
    ] {
        if let Some(v) = val {
            rows.push(UiNode::Text {
                text: format!("{label}: {v}"),
                size: TextSize::Sm,
                weight: TextWeight::Normal,
                tone: UiTone::Default,
                monospace: false,
                font_family: None,
                selectable: true,
                truncate: false,
            });
        }
    }

    rows.push(UiNode::Text {
        text: if cfg!(any(target_os = "windows", target_os = "macos")) {
            locale
                .tr(
                    "无法通过系统原生引擎渲染此 PDF（可能已加密或文件损坏）。",
                    "無法透過系統原生引擎渲染此 PDF（可能已加密或檔案損毀）。",
                    "OS ネイティブエンジンでこの PDF を描画できません（暗号化または破損の可能性があります）。",
                    "OS-native page rendering unavailable for this PDF (it may be encrypted or damaged).",
                )
                .to_string()
        } else {
            locale
                .tr(
                    "内置原生 PDF 渲染依赖 Windows.Data.Pdf（Windows）或 CoreGraphics（macOS）。在 Linux 上请从插件市场安装 PDF 插件以渲染页面。",
                    "內建原生 PDF 渲染依賴 Windows.Data.Pdf（Windows）或 CoreGraphics（macOS）。在 Linux 上請從外掛市集安裝 PDF 外掛以渲染頁面。",
                    "組み込み PDF 描画は Windows.Data.Pdf (Windows) / CoreGraphics (macOS) を使用します。Linux ではマーケットから PDF プラグインをインストールしてください。",
                    "Built-in OS-native PDF page rendering uses Windows.Data.Pdf on Windows and CoreGraphics on macOS. Install an optional PDF plugin from Marketplace for Linux page rendering.",
                )
                .to_string()
        },
        size: TextSize::Sm,
        weight: TextWeight::Normal,
        tone: UiTone::Muted,
        monospace: false,
        font_family: None,
        selectable: false,
        truncate: false,
    });

    rows.push(UiNode::Stack {
        direction: Direction::Row,
        gap: 8.0,
        padding: 4.0,
        align: Align::Center,
        justify: Justify::Start,
        surface: SurfaceStyle::None,
        border: false,
        rounded: false,
        fill: false,
        max_width: None,
        children: vec![
            UiNode::Button {
                id: "pdf-open-ext".to_string(),
                label: Some(
                    locale
                        .tr(
                            "用默认应用打开",
                            "以預設應用開啟",
                            "既定のアプリで開く",
                            "Open in Default App",
                        )
                        .to_string(),
                ),
                icon: Some(IconToken::ExternalLink),
                tooltip: None,
                primary: true,
                active: false,
                ghost: false,
                disabled: false,
                binding: None,
                action: EventTarget::host(HostEffect::OpenPath {
                    path: probe.path.to_string_lossy().into_owned(),
                }),
            },
            UiNode::Button {
                id: "pdf-find-plugin".to_string(),
                label: Some(
                    locale
                        .tr(
                            "查找 PDF 插件",
                            "尋找 PDF 外掛",
                            "PDF プラグインを探す",
                            "Find PDF Plugin",
                        )
                        .to_string(),
                ),
                icon: Some(IconToken::Package),
                tooltip: None,
                primary: false,
                active: false,
                ghost: false,
                disabled: false,
                binding: None,
                action: EventTarget::host(HostEffect::OpenPluginManager {
                    query: Some("pdf".to_string()),
                }),
            },
        ],
    });

    let body = UiNode::Stack {
        direction: Direction::Column,
        gap: 0.0,
        padding: 24.0,
        align: Align::Center,
        justify: Justify::Center,
        surface: SurfaceStyle::None,
        border: false,
        rounded: false,
        fill: true,
        max_width: None,
        children: vec![UiNode::Stack {
            direction: Direction::Column,
            gap: 10.0,
            padding: 20.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::Card,
            border: true,
            rounded: true,
            fill: false,
            max_width: Some(520.0),
            children: rows,
        }],
    };

    let mut view = PluginView::new(PLUGIN_ID, probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::FileText);
    view.subtitle = Some(format!("PDF · {}", format_bytes(probe.file_size)));
    view.session_state = serde_json::to_string(&PdfSession { batch }).ok();
    push_pdf_status_and_inspector(&mut view, probe, meta, meta.page_count, locale);
    view
}

fn push_pdf_status_and_inspector(
    view: &mut PluginView,
    probe: &FileProbe,
    meta: &PdfMetadata,
    page_count: Option<usize>,
    locale: glimpse_core::Locale,
) {
    if let Some(n) = page_count {
        view.status_items.push(StatusItem::left(
            "pdf-pages-count",
            format!("{n} {}", locale.tr("页", "頁", "ページ", "pages")),
        ));
    }
    if let Some(ver) = &meta.version {
        view.status_items
            .push(StatusItem::right("pdf-ver", format!("PDF {ver}")));
    }

    let mut fields = vec![InspectorField::kv("Size", format_bytes(probe.file_size))];
    if let Some(v) = &meta.version {
        fields.push(InspectorField::kv(
            locale.tr("PDF 版本", "PDF 版本", "PDF バージョン", "PDF Version"),
            v.clone(),
        ));
    }
    if let Some(n) = page_count {
        fields.push(InspectorField::kv("Pages", n.to_string()));
    }
    if let Some(t) = &meta.title {
        fields.push(InspectorField::copyable("Title", t.clone()));
    }
    if let Some(a) = &meta.author {
        fields.push(InspectorField::kv(
            locale.tr("作者", "作者", "作成者", "Author"),
            a.clone(),
        ));
    }
    if let Some(s) = &meta.subject {
        fields.push(InspectorField::kv(
            locale.tr("主题", "主旨", "件名", "Subject"),
            s.clone(),
        ));
    }
    if let Some(c) = &meta.creator {
        fields.push(InspectorField::kv(
            locale.tr("创建工具", "建立工具", "作成ツール", "Creator"),
            c.clone(),
        ));
    }
    if let Some(p) = &meta.producer {
        fields.push(InspectorField::kv(
            locale.tr("生成程序", "產生程式", "PDF 変換", "Producer"),
            p.clone(),
        ));
    }
    view.inspector_sections.push(InspectorSection {
        id: "pdf-info".to_string(),
        title: locale
            .tr("PDF 文档", "PDF 文件", "PDF ドキュメント", "PDF Document")
            .to_string(),
        priority: 20,
        fields,
    });
}

// ── Cross-Platform Pure-Rust PDF Metadata Parser (Zero Extra Deps) ─────────────────────────────

/// Parses PDF version, best-effort page count, and `/Info` dictionary strings from bounded head
/// and tail chunks so multi-GB PDFs parse metadata in <1 ms with bounded RAM.
pub fn parse_pdf_metadata(path: &Path) -> Result<PdfMetadata> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len() as usize;
    let mut head = vec![0u8; len.min(META_CHUNK_BYTES)];
    file.read_exact(&mut head)?;

    let mut tail = Vec::new();
    if len > META_CHUNK_BYTES {
        let tail_len = (len - META_CHUNK_BYTES).min(META_CHUNK_BYTES);
        file.seek(SeekFrom::End(-(tail_len as i64)))?;
        tail.resize(tail_len, 0);
        file.read_exact(&mut tail)?;
    }

    Ok(parse_pdf_metadata_slices(&head, &tail))
}

fn parse_pdf_metadata_slices(head: &[u8], tail: &[u8]) -> PdfMetadata {
    let mut meta = PdfMetadata::default();

    // Header: `%PDF-1.7`
    if let Some(pos) = find_bytes(head, b"%PDF-") {
        let ver_slice = &head[pos + 5..(pos + 12).min(head.len())];
        let ver: String = ver_slice
            .iter()
            .take_while(|&&b| b.is_ascii_digit() || b == b'.')
            .map(|&b| b as char)
            .collect();
        if !ver.is_empty() {
            meta.version = Some(ver);
        }
    }

    // Best-effort `/Count N` across head + tail (take max `/Pages` count).
    let mut best_count: Option<usize> = None;
    for chunk in [head, tail] {
        scan_pdf_page_counts(chunk, &mut best_count);
    }
    meta.page_count = best_count;

    // `/Info` fields (prefer tail where incremental updates live, fallback to head).
    for (key, slot) in [
        (b"/Title".as_slice(), &mut meta.title),
        (b"/Author".as_slice(), &mut meta.author),
        (b"/Subject".as_slice(), &mut meta.subject),
        (b"/Creator".as_slice(), &mut meta.creator),
        (b"/Producer".as_slice(), &mut meta.producer),
    ] {
        *slot = extract_pdf_dict_string(tail, key).or_else(|| extract_pdf_dict_string(head, key));
    }

    meta
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn scan_pdf_page_counts(chunk: &[u8], best: &mut Option<usize>) {
    let mut i = 0;
    while i + 7 < chunk.len() {
        if let Some(rel) = find_bytes(&chunk[i..], b"/Count") {
            let pos = i + rel + 6;
            // Ensure `/Count` is a token boundary (followed by whitespace).
            if pos < chunk.len() && chunk[pos].is_ascii_whitespace() {
                let mut p = pos;
                while p < chunk.len() && chunk[p].is_ascii_whitespace() {
                    p += 1;
                }
                let start = p;
                while p < chunk.len() && chunk[p].is_ascii_digit() {
                    p += 1;
                }
                if p > start
                    && let Ok(n) = std::str::from_utf8(&chunk[start..p])
                        .unwrap_or("")
                        .parse::<usize>()
                    && n > 0
                    && n < 1_000_000
                {
                    *best = Some(best.map_or(n, |cur| cur.max(n)));
                }
            }
            i = pos;
        } else {
            break;
        }
    }
}

fn extract_pdf_dict_string(chunk: &[u8], key: &[u8]) -> Option<String> {
    let mut search_from = 0;
    while let Some(rel) = find_bytes(&chunk[search_from..], key) {
        let mut p = search_from + rel + key.len();
        while p < chunk.len() && chunk[p].is_ascii_whitespace() {
            p += 1;
        }
        if p < chunk.len() {
            if chunk[p] == b'(' {
                if let Some(s) = decode_pdf_literal_string(&chunk[p + 1..]) {
                    return Some(s);
                }
            } else if chunk[p] == b'<'
                && p + 1 < chunk.len()
                && chunk[p + 1] != b'<'
                && let Some(s) = decode_pdf_hex_string(&chunk[p + 1..])
            {
                return Some(s);
            }
        }
        search_from = p.max(search_from + rel + key.len());
    }
    None
}

fn decode_pdf_literal_string(bytes: &[u8]) -> Option<String> {
    let mut out = Vec::new();
    let mut depth = 1usize;
    let mut i = 0;
    while i < bytes.len() && out.len() < 512 {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            i += 1;
            match bytes[i] {
                b'n' => out.push(b'\n'),
                b'r' => out.push(b'\r'),
                b't' => out.push(b'\t'),
                b'(' => out.push(b'('),
                b')' => out.push(b')'),
                b'\\' => out.push(b'\\'),
                c => out.push(c),
            }
        } else if b == b'(' {
            depth += 1;
            out.push(b);
        } else if b == b')' {
            depth -= 1;
            if depth == 0 {
                break;
            }
            out.push(b);
        } else {
            out.push(b);
        }
        i += 1;
    }
    decode_pdf_text_bytes(&out)
}

fn decode_pdf_hex_string(bytes: &[u8]) -> Option<String> {
    let end = bytes.iter().position(|&b| b == b'>')?;
    let hex_chars: Vec<u8> = bytes[..end]
        .iter()
        .copied()
        .filter(|b| b.is_ascii_hexdigit())
        .take(1024)
        .collect();
    if hex_chars.len() < 2 {
        return None;
    }
    let mut decoded = Vec::with_capacity(hex_chars.len() / 2);
    for pair in hex_chars.as_chunks::<2>().0 {
        let hi = (pair[0] as char).to_digit(16)? as u8;
        let lo = (pair[1] as char).to_digit(16)? as u8;
        decoded.push((hi << 4) | lo);
    }
    decode_pdf_text_bytes(&decoded)
}

fn decode_pdf_text_bytes(raw: &[u8]) -> Option<String> {
    let s = if raw.len() >= 2 && raw[0] == 0xFE && raw[1] == 0xFF {
        let units: Vec<u16> = raw[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(raw).into_owned()
    };
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

// ── Windows OS-Native PDF Rendering (`Windows.Data.Pdf`) ───────────────────────────────────────

#[cfg(target_os = "windows")]
fn render_os_native_pages(
    path: &Path,
    batch: usize,
    cancel: &CancelToken,
) -> Result<(usize, Vec<RenderedPage>)> {
    use windows::{
        Data::Pdf::{PdfDocument, PdfPageRenderOptions},
        Storage::StorageFile,
        Storage::Streams::{DataReader, InMemoryRandomAccessStream},
        Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize},
        core::HSTRING,
    };

    unsafe {
        // Ignore RPC_E_CHANGED_MODE if the calling thread already initialized COM/WinRT.
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }

    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let path_str = canonical.to_string_lossy();
    let clean_path = path_str.strip_prefix(r"\\?\").unwrap_or(&path_str);
    let hpath = HSTRING::from(clean_path);

    let file = StorageFile::GetFileFromPathAsync(&hpath)?.join()?;
    let doc = PdfDocument::LoadFromFileAsync(&file)?.join()?;
    let total_pages = doc.PageCount()? as usize;
    if total_pages == 0 {
        return Ok((0, Vec::new()));
    }

    let start = batch.saturating_mul(PAGES_PER_BATCH).min(total_pages);
    let end = (start + PAGES_PER_BATCH).min(total_pages);
    let mut rendered = Vec::with_capacity(end.saturating_sub(start));

    for idx in start..end {
        if cancel.is_cancelled() {
            bail!("pdf render cancelled");
        }
        let page = doc.GetPage(idx as u32)?;
        let size = page.Size()?;
        let scale = if size.Width > 0.0 {
            (1200.0_f32 / size.Width).clamp(1.0, 2.0)
        } else {
            1.5
        };
        let dst_w = ((size.Width * scale).round() as u32).clamp(16, 2048);
        let dst_h = ((size.Height * scale).round() as u32).clamp(16, 4096);

        let opts = PdfPageRenderOptions::new()?;
        opts.SetDestinationWidth(dst_w)?;
        opts.SetDestinationHeight(dst_h)?;

        let stream = InMemoryRandomAccessStream::new()?;
        page.RenderWithOptionsToStreamAsync(&stream, &opts)?
            .join()?;
        let stream_size = stream.Size()? as u32;
        stream.Seek(0)?;

        let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
        reader.LoadAsync(stream_size)?.join()?;
        let mut png_bytes = vec![0u8; stream_size as usize];
        reader.ReadBytes(&mut png_bytes)?;

        rendered.push(RenderedPage {
            page_index: idx,
            width: dst_w,
            height: dst_h,
            png_bytes,
        });
    }

    Ok((total_pages, rendered))
}

// ── macOS OS-Native PDF Rendering (`CoreGraphics CGPDFDocument`) ───────────────────────────────

#[cfg(target_os = "macos")]
fn render_os_native_pages(
    path: &Path,
    batch: usize,
    cancel: &CancelToken,
) -> Result<(usize, Vec<RenderedPage>)> {
    use std::ffi::c_void;
    use std::os::unix::ffi::OsStrExt;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGSize {
        width: f64,
        height: f64,
    }
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFURLCreateFromFileSystemRepresentation(
            allocator: *const c_void,
            buffer: *const u8,
            buf_len: isize,
            is_directory: bool,
        ) -> *const c_void;
        fn CFRelease(cf: *const c_void);
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGPDFDocumentCreateWithURL(url: *const c_void) -> *mut c_void;
        fn CGPDFDocumentRelease(doc: *mut c_void);
        fn CGPDFDocumentGetNumberOfPages(doc: *mut c_void) -> usize;
        fn CGPDFDocumentGetPage(doc: *mut c_void, page_number: usize) -> *mut c_void;
        fn CGPDFPageGetBoxRect(page: *mut c_void, box_type: i32) -> CGRect;
        fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
        fn CGColorSpaceRelease(space: *mut c_void);
        fn CGBitmapContextCreate(
            data: *mut c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: *mut c_void,
            bitmap_info: u32,
        ) -> *mut c_void;
        fn CGContextRelease(ctx: *mut c_void);
        fn CGContextSetRGBFillColor(ctx: *mut c_void, r: f64, g: f64, b: f64, a: f64);
        fn CGContextFillRect(ctx: *mut c_void, rect: CGRect);
        fn CGContextScaleCTM(ctx: *mut c_void, sx: f64, sy: f64);
        fn CGContextTranslateCTM(ctx: *mut c_void, tx: f64, ty: f64);
        fn CGContextDrawPDFPage(ctx: *mut c_void, page: *mut c_void);
    }

    const K_CG_PDF_MEDIA_BOX: i32 = 0;
    const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;

    let raw_bytes = path.as_os_str().as_bytes();
    let cf_url = unsafe {
        CFURLCreateFromFileSystemRepresentation(
            std::ptr::null(),
            raw_bytes.as_ptr(),
            raw_bytes.len() as isize,
            false,
        )
    };
    if cf_url.is_null() {
        bail!("CFURLCreateFromFileSystemRepresentation returned null");
    }
    let doc = unsafe { CGPDFDocumentCreateWithURL(cf_url) };
    unsafe { CFRelease(cf_url) };
    if doc.is_null() {
        bail!("CGPDFDocumentCreateWithURL returned null");
    }

    let total_pages = unsafe { CGPDFDocumentGetNumberOfPages(doc) };
    let color_space = unsafe { CGColorSpaceCreateDeviceRGB() };
    if color_space.is_null() {
        unsafe { CGPDFDocumentRelease(doc) };
        bail!("CGColorSpaceCreateDeviceRGB returned null");
    }

    let start = batch.saturating_mul(PAGES_PER_BATCH).min(total_pages);
    let end = (start + PAGES_PER_BATCH).min(total_pages);
    let mut rendered = Vec::with_capacity(end.saturating_sub(start));

    for idx in start..end {
        if cancel.is_cancelled() {
            unsafe {
                CGColorSpaceRelease(color_space);
                CGPDFDocumentRelease(doc);
            }
            bail!("pdf render cancelled");
        }
        let page = unsafe { CGPDFDocumentGetPage(doc, idx + 1) };
        if page.is_null() {
            continue;
        }
        let rect = unsafe { CGPDFPageGetBoxRect(page, K_CG_PDF_MEDIA_BOX) };
        let pw = rect.size.width.max(1.0);
        let ph = rect.size.height.max(1.0);
        let scale = (1200.0 / pw).clamp(1.0, 2.0);
        let dst_w = ((pw * scale).round() as usize).clamp(16, 2048);
        let dst_h = ((ph * scale).round() as usize).clamp(16, 4096);

        let mut rgba = vec![255u8; dst_w * dst_h * 4];
        let cg_ctx = unsafe {
            CGBitmapContextCreate(
                rgba.as_mut_ptr().cast(),
                dst_w,
                dst_h,
                8,
                dst_w * 4,
                color_space,
                K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST,
            )
        };
        if cg_ctx.is_null() {
            continue;
        }
        unsafe {
            CGContextSetRGBFillColor(cg_ctx, 1.0, 1.0, 1.0, 1.0);
            CGContextFillRect(
                cg_ctx,
                CGRect {
                    origin: CGPoint { x: 0.0, y: 0.0 },
                    size: CGSize {
                        width: dst_w as f64,
                        height: dst_h as f64,
                    },
                },
            );
            CGContextScaleCTM(cg_ctx, dst_w as f64 / pw, dst_h as f64 / ph);
            CGContextTranslateCTM(cg_ctx, -rect.origin.x, -rect.origin.y);
            CGContextDrawPDFPage(cg_ctx, page);
            CGContextRelease(cg_ctx);
        }

        let mut png_bytes = Vec::new();
        {
            use image::ImageEncoder;
            let encoder = image::codecs::png::PngEncoder::new(&mut png_bytes);
            encoder.write_image(
                &rgba,
                dst_w as u32,
                dst_h as u32,
                image::ExtendedColorType::Rgba8,
            )?;
        }
        rendered.push(RenderedPage {
            page_index: idx,
            width: dst_w as u32,
            height: dst_h as u32,
            png_bytes,
        });
    }

    unsafe {
        CGColorSpaceRelease(color_space);
        CGPDFDocumentRelease(doc);
    }
    Ok((total_pages, rendered))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pdf_version_page_count_and_info_fields() {
        let sample = b"%PDF-1.7\n1 0 obj << /Type /Pages /Count 42 >> endobj\n\
            2 0 obj << /Title (Glimpse Architecture) /Author <FEFF0041006C006900630065> >> endobj\n%%EOF";
        let meta = parse_pdf_metadata_slices(sample, &[]);
        assert_eq!(meta.version.as_deref(), Some("1.7"));
        assert_eq!(meta.page_count, Some(42));
        assert_eq!(meta.title.as_deref(), Some("Glimpse Architecture"));
        assert_eq!(meta.author.as_deref(), Some("Alice"));
    }
}
