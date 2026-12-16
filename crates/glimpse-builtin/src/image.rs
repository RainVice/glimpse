//! Built-in image & SVG previewer (zero-dep header sniffer, EXIF APP1 orientation 2–8,
//! native GPUI `MediaStage` with D4 rotation/flip/zoom/1:1/checkerboard, SVG Source view,
//! and interactive browser-rendered WebFrame SVG fallback).

use std::io::Read;

use anyhow::{Result, bail};
use glimpse_core::{
    CancelToken, ContextMenuItem, DefaultCopy, EventTarget, FileProbe, HeaderItem,
    HighlightRequest, HostEffect, IconToken, ImageFormatKind, InspectorField, InspectorSection,
    Locale, MediaSource, PluginView, RenderContext, SegmentOption, StatusItem, UiNode,
    WebFrameSource, cap, format_bytes, parse_svg_dimensions,
};
use serde::{Deserialize, Serialize};

use crate::{BuiltinDispatchOutcome, ExternalHighlightFn, highlight_with_fallback, read_bounded};

pub const PLUGIN_ID: &str = "builtin.image";
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_SVG_BYTES: usize = 4 * 1024 * 1024;
const EAGER_SVG_HL_LINES: usize = 150;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ImageSession {
    #[serde(default)]
    source_mode: bool,
}

pub fn supports_ext(ext: &str, mime: Option<&str>) -> bool {
    if matches!(
        ext,
        "png"
            | "jpg"
            | "jpeg"
            | "jpe"
            | "jfif"
            | "gif"
            | "webp"
            | "bmp"
            | "ico"
            | "tif"
            | "tiff"
            | "tga"
            | "qoi"
            | "pbm"
            | "pgm"
            | "ppm"
            | "pnm"
            | "svg"
            | "svgz"
    ) {
        return true;
    }
    matches!(
        mime,
        Some(
            "image/png"
                | "image/jpeg"
                | "image/gif"
                | "image/webp"
                | "image/bmp"
                | "image/x-icon"
                | "image/tiff"
                | "image/svg+xml"
        )
    )
}

/// Fast zero-allocation header dimension sniffer for PNG, JPEG, GIF, WebP, and BMP.
pub fn sniff_raster_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG: 8-byte sig + IHDR chunk (length 4 + "IHDR" 4 + width 4 + height 4)
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return (w > 0 && h > 0).then_some((w, h));
    }
    // GIF: "GIF87a" / "GIF89a" + u16le w + u16le h
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return (w > 0 && h > 0).then_some((w, h));
    }
    // BMP: "BM" + header
    if bytes.len() >= 26 && bytes.starts_with(b"BM") {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]).unsigned_abs();
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
        return (w > 0 && h > 0).then_some((w, h));
    }
    // WebP: "RIFF" .... "WEBP" + VP8 / VP8L / VP8X
    if bytes.len() >= 30 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        match &bytes[12..16] {
            b"VP8X" => {
                let w =
                    1 + (bytes[24] as u32 | ((bytes[25] as u32) << 8) | ((bytes[26] as u32) << 16));
                let h =
                    1 + (bytes[27] as u32 | ((bytes[28] as u32) << 8) | ((bytes[29] as u32) << 16));
                return Some((w, h));
            }
            b"VP8L" if bytes.len() >= 25 && bytes[20] == 0x2F => {
                let b0 = bytes[21] as u32;
                let b1 = bytes[22] as u32;
                let b2 = bytes[23] as u32;
                let b3 = bytes[24] as u32;
                let w = 1 + (b0 | ((b1 & 0x3F) << 8));
                let h = 1 + ((b1 >> 6) | (b2 << 2) | ((b3 & 0x0F) << 10));
                return Some((w, h));
            }
            b"VP8 " if bytes.len() >= 30 && &bytes[23..26] == b"\x9d\x01\x2a" => {
                let w = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF) as u32;
                let h = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            _ => {}
        }
    }
    // JPEG: scan SOF0..SOF3/SOF5..SOF7/SOF9..SOF11/SOF13..SOF15 markers
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2;
        while i + 4 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let marker = bytes[i];
            i += 1;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if matches!(marker, 0x01 | 0xD0..=0xD8) {
                continue;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            if matches!(
                marker,
                0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
            ) && seg_len >= 7
            {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            i += seg_len;
        }
    }
    None
}

/// Zero-dep JPEG APP1 EXIF Orientation tag (`0x0112`, values 1..=8) extractor.
fn read_jpeg_exif_orientation(bytes: &[u8]) -> Option<u16> {
    if bytes.len() < 12 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 4 < bytes.len() {
        if bytes[i] != 0xFF {
            return None;
        }
        let marker = bytes[i + 1];
        i += 2;
        if marker == 0xDA || marker == 0xD9 {
            return None;
        }
        if i + 2 > bytes.len() {
            return None;
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            return None;
        }
        if marker == 0xE1 && seg_len > 14 && &bytes[i + 2..i + 8] == b"Exif\0\0" {
            let tiff = &bytes[i + 8..i + seg_len];
            if tiff.len() < 8 {
                return None;
            }
            let le = match &tiff[0..2] {
                b"II" => true,
                b"MM" => false,
                _ => return None,
            };
            let u16_at = |off: usize| -> Option<u16> {
                let s = tiff.get(off..off + 2)?;
                Some(if le {
                    u16::from_le_bytes([s[0], s[1]])
                } else {
                    u16::from_be_bytes([s[0], s[1]])
                })
            };
            let u32_at = |off: usize| -> Option<u32> {
                let s = tiff.get(off..off + 4)?;
                Some(if le {
                    u32::from_le_bytes([s[0], s[1], s[2], s[3]])
                } else {
                    u32::from_be_bytes([s[0], s[1], s[2], s[3]])
                })
            };
            let ifd0 = u32_at(4)? as usize;
            let count = u16_at(ifd0)? as usize;
            for n in 0..count.min(64) {
                let entry = ifd0 + 2 + n * 12;
                if u16_at(entry)? == 0x0112 {
                    return u16_at(entry + 8);
                }
            }
        }
        i += seg_len;
    }
    None
}

fn svg_requires_browser_renderer(svg: &str) -> bool {
    let lower = svg.to_ascii_lowercase();
    lower.contains("<foreignobject")
        || lower.contains("var(--")
        || lower.contains("color-mix(")
        || lower.contains("<animate")
        || lower.contains("<set ")
        || lower.contains("@keyframes")
}

fn format_kind_from_probe(ext: &str, bytes: &[u8]) -> ImageFormatKind {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return ImageFormatKind::Png;
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return ImageFormatKind::Jpeg;
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return ImageFormatKind::Gif;
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return ImageFormatKind::Webp;
    }
    if bytes.starts_with(b"BM") {
        return ImageFormatKind::Bmp;
    }
    if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        return ImageFormatKind::Ico;
    }
    if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        return ImageFormatKind::Tiff;
    }
    match ext {
        "svg" | "svgz" => ImageFormatKind::Svg,
        "jpg" | "jpeg" | "jpe" | "jfif" => ImageFormatKind::Jpeg,
        "gif" => ImageFormatKind::Gif,
        "webp" => ImageFormatKind::Webp,
        "bmp" => ImageFormatKind::Bmp,
        "ico" => ImageFormatKind::Ico,
        "tif" | "tiff" => ImageFormatKind::Tiff,
        _ => ImageFormatKind::Png,
    }
}

pub fn open(
    probe: &FileProbe,
    ctx: &RenderContext,
    cancel: &CancelToken,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> Result<PluginView> {
    render_with_session(probe, &ImageSession::default(), ctx, cancel, external_hl)
}

pub fn dispatch(
    probe: &FileProbe,
    session_state: Option<&str>,
    event_id: &str,
    payload: Option<&str>,
    ctx: &RenderContext,
    cancel: &CancelToken,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> Result<BuiltinDispatchOutcome> {
    let mut session: ImageSession = session_state
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    match event_id {
        "svg_mode" => {
            session.source_mode = payload == Some("source");
            let view = render_with_session(probe, &session, ctx, cancel, external_hl)?;
            Ok(BuiltinDispatchOutcome::View(Box::new(view)))
        }
        _ => Ok(BuiltinDispatchOutcome::View(Box::new(render_with_session(
            probe,
            &session,
            ctx,
            cancel,
            external_hl,
        )?))),
    }
}

fn render_with_session(
    probe: &FileProbe,
    session: &ImageSession,
    ctx: &RenderContext,
    cancel: &CancelToken,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> Result<PluginView> {
    let locale = crate::locale_of(ctx);
    let ext = probe.extension.as_deref().unwrap_or("");
    if ext == "svg" || ext == "svgz" || probe.mime.as_deref() == Some("image/svg+xml") {
        return open_svg(probe, session, ctx, locale, ext == "svgz", external_hl);
    }

    if probe.file_size > MAX_IMAGE_BYTES as u64 {
        let cap_str = format_bytes(MAX_IMAGE_BYTES as u64);
        let size_str = format_bytes(probe.file_size);
        let msg = match locale {
            Locale::ZhCn => format!("图片大小（{size_str}）超出预览上限（{cap_str}）"),
            Locale::ZhTw => format!("圖片大小（{size_str}）超出預覽上限（{cap_str}）"),
            Locale::Ja => {
                format!("画像サイズ（{size_str}）がプレビュー上限（{cap_str}）を超えています")
            }
            Locale::En => format!("Image exceeds {cap_str} preview limit ({size_str})"),
        };
        bail!("{msg}");
    }
    let (bytes, _) = read_bounded(&probe.path, MAX_IMAGE_BYTES)?;
    if cancel.is_cancelled() {
        bail!("cancelled");
    }

    let fmt = format_kind_from_probe(ext, &bytes);
    let mut dims = sniff_raster_dimensions(&bytes);
    let exif_orient = if fmt == ImageFormatKind::Jpeg {
        read_jpeg_exif_orientation(&bytes)
    } else {
        None
    };

    // For JPEG with EXIF orientation 5..=8, dimensions swap visually.
    if let (Some((w, h)), Some(5..=8)) = (dims, exif_orient) {
        dims = Some((h, w));
    }

    let blob_id = "primary-image".to_string();
    let media_id = "builtin-media".to_string();
    let body = UiNode::MediaStage {
        id: media_id.clone(),
        source: MediaSource::Blob {
            blob_id: blob_id.clone(),
            format: fmt,
        },
        width: dims.map(|(w, _)| w),
        height: dims.map(|(_, h)| h),
        interactive: true,
        max_height: None,
        caption: None,
        on_click: None,
        expandable: false,
    };

    let mut view = PluginView::new(PLUGIN_ID, &probe.file_name, body);
    view.title_icon = Some(IconToken::Image);
    view.blobs.insert(blob_id.clone(), bytes);
    view.default_copy = Some(DefaultCopy::BlobImage {
        blob_id: blob_id.clone(),
        format: fmt,
    });

    let dim_text = dims.map(|(w, h)| format!("{w} × {h}"));
    view.subtitle = Some(match &dim_text {
        Some(d) => format!("{d} · {}", format_bytes(probe.file_size)),
        None => format_bytes(probe.file_size),
    });

    push_image_toolbar_and_menu(
        &mut view,
        &MediaActions::native(&media_id),
        locale,
        HostEffect::CopyBlobImage {
            blob_id,
            format: fmt,
        },
        locale.tr("复制图片", "複製圖片", "画像をコピー", "Copy Image"),
    );

    view.status_items
        .push(StatusItem::left("img-fmt", fmt.label().to_string()));
    if let Some(d) = dim_text {
        view.status_items
            .push(StatusItem::left("img-dims", d.clone()));
        let mut fields = vec![
            InspectorField::kv("Dimensions", d),
            InspectorField::kv("Format", fmt.label()),
        ];
        if let Some(ori) = exif_orient {
            fields.push(InspectorField::kv(
                locale.tr("EXIF 方向", "EXIF 方向", "EXIF 向き", "EXIF Orientation"),
                ori.to_string(),
            ));
        }
        view.inspector_sections.push(InspectorSection {
            id: "builtin.image.info".into(),
            title: locale
                .tr("图片信息", "圖片資訊", "画像情報", "Image")
                .into(),
            priority: 10,
            fields,
        });
    }

    Ok(view)
}

fn open_svg(
    probe: &FileProbe,
    session: &ImageSession,
    ctx: &RenderContext,
    locale: Locale,
    gzipped: bool,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> Result<PluginView> {
    let (raw, truncated) = read_bounded(&probe.path, MAX_SVG_BYTES)?;
    if truncated {
        let cap_str = format_bytes(MAX_SVG_BYTES as u64);
        let msg = match locale {
            Locale::ZhCn => format!("SVG 文件超出预览上限（{cap_str}）"),
            Locale::ZhTw => format!("SVG 檔案超出預覽上限（{cap_str}）"),
            Locale::Ja => format!("SVG ファイルがプレビュー上限（{cap_str}）を超えています"),
            Locale::En => format!("SVG exceeds {cap_str} preview limit"),
        };
        bail!("{msg}");
    }
    let svg_bytes = if gzipped {
        let dec = flate2::read::GzDecoder::new(raw.as_slice());
        let mut out = Vec::new();
        dec.take((MAX_SVG_BYTES + 1) as u64).read_to_end(&mut out)?;
        out
    } else {
        raw
    };
    let svg_str = String::from_utf8_lossy(&svg_bytes).into_owned();
    let dims = parse_svg_dimensions(&svg_bytes);
    let dim_text = match dims {
        (Some(w), Some(h)) => Some(format!("{w} × {h}")),
        _ => None,
    };

    let svg_mode_segment = |selected: &str| HeaderItem::Segmented {
        id: "svg-mode".to_string(),
        selected: selected.to_string(),
        options: vec![
            SegmentOption {
                value: "preview".to_string(),
                icon: Some(IconToken::Eye),
                label: locale
                    .tr("预览", "預覽", "プレビュー", "Preview")
                    .to_string(),
                tooltip: Some(
                    locale
                        .tr(
                            "无损矢量图预览",
                            "無損向量圖預覽",
                            "ベクターグラフィックプレビュー",
                            "Lossless vector preview",
                        )
                        .into(),
                ),
                action: EventTarget::plugin_with("svg_mode", "preview"),
            },
            SegmentOption {
                value: "source".to_string(),
                icon: Some(IconToken::Code),
                label: locale.tr("源码", "原始碼", "ソース", "Source").to_string(),
                tooltip: Some(
                    locale
                        .tr(
                            "查看 SVG XML 源码",
                            "檢視 SVG XML 原始碼",
                            "SVG XML ソースを表示",
                            "View SVG XML source",
                        )
                        .into(),
                ),
                action: EventTarget::plugin_with("svg_mode", "source"),
            },
        ],
    };

    let copy_svg_toast = locale
        .tr(
            "已复制 SVG 源码",
            "已複製 SVG 原始碼",
            "SVG ソースをコピーしました",
            "Copied SVG source",
        )
        .to_string();

    if session.source_mode {
        let line_count = svg_str.lines().count().max(1);
        let head = crate::text::slice_first_lines(&svg_str, EAGER_SVG_HL_LINES);
        let hl_req = HighlightRequest {
            content: head.to_string(),
            language_hint: Some("xml".to_string()),
            file_name: probe.file_name.clone(),
            left_context: None,
            max_lines: Some(EAGER_SVG_HL_LINES),
            dark_mode: ctx.dark_mode,
        };
        let hl_resp = highlight_with_fallback(&hl_req, external_hl);
        let body = UiNode::VirtualText {
            id: "svg-source".to_string(),
            content: svg_str.clone(),
            language: Some("xml".to_string()),
            file_name: probe.file_name.clone(),
            highlighted_lines: (!hl_resp.lines.is_empty()).then_some(hl_resp.lines),
            show_line_numbers: true,
            allow_word_wrap: true,
            allow_minimap: true,
            highlight_capability: Some(cap::TEXT_HIGHLIGHT.to_string()),
        };
        let mut view = PluginView::new(PLUGIN_ID, &probe.file_name, body);
        view.title_icon = Some(IconToken::Code);
        view.session_state = serde_json::to_string(session).ok();
        view.subtitle = Some(match &dim_text {
            Some(d) => format!("{d} · SVG"),
            None => format!("SVG · {}", format_bytes(probe.file_size)),
        });
        view.default_copy = Some(DefaultCopy::Text {
            text: svg_str,
            toast: Some(copy_svg_toast),
        });
        view.header_items.push(svg_mode_segment("source"));
        view.header_items.push(HeaderItem::icon_btn(
            "svg-wrap",
            IconToken::TextWrap,
            locale.tr("自动换行", "自動換行", "折り返し", "Word Wrap"),
            false,
            EventTarget::host(HostEffect::ToggleWordWrap),
        ));
        view.header_items.push(HeaderItem::icon_btn(
            "svg-minimap",
            IconToken::Map,
            locale.tr("代码缩略图", "程式碼縮圖", "ミニマップ", "Minimap"),
            false,
            EventTarget::host(HostEffect::ToggleMinimap),
        ));
        view.status_items.push(StatusItem::left(
            "svg-lines",
            format!("{line_count} {}", locale.tr("行", "行", "行", "lines")),
        ));
        push_svg_inspector(
            &mut view,
            locale,
            dim_text.as_deref(),
            probe.file_size,
            locale.tr("XML 源码", "XML 原始碼", "XML ソース", "XML Source"),
        );
        return Ok(view);
    }

    if svg_requires_browser_renderer(&svg_str) {
        let frame_id = "builtin-svg-web".to_string();
        let initial_checker = ctx
            .plugin_prefs
            .get("checkerboard")
            .is_some_and(|v| v == "true");
        let html = build_interactive_svg_html(&svg_str, dims, ctx.dark_mode, initial_checker);
        let body = UiNode::WebFrame {
            id: frame_id.clone(),
            source: WebFrameSource::Html { html },
            checkerboard_bg: initial_checker,
            wait_ipc_ready: true,
        };
        let mut view = PluginView::new(PLUGIN_ID, &probe.file_name, body);
        view.title_icon = Some(IconToken::Image);
        view.session_state = serde_json::to_string(session).ok();
        view.default_copy = Some(DefaultCopy::Text {
            text: svg_str.clone(),
            toast: Some(copy_svg_toast.clone()),
        });
        view.subtitle = Some(match &dim_text {
            Some(d) => format!("{d} · SVG"),
            None => format!("SVG · {}", format_bytes(probe.file_size)),
        });

        view.header_items.push(svg_mode_segment("preview"));
        push_image_toolbar_and_menu(
            &mut view,
            &MediaActions::web_svg(&frame_id),
            locale,
            HostEffect::CopyText {
                text: svg_str,
                toast: Some(copy_svg_toast),
            },
            locale.tr(
                "复制 SVG 源码",
                "複製 SVG 原始碼",
                "SVG ソースをコピー",
                "Copy SVG Source",
            ),
        );

        let renderer_lbl = locale.tr("浏览器渲染", "瀏覽器渲染", "ブラウザ描画", "Browser");
        view.status_items.push(StatusItem::left(
            "svg-mode",
            format!("SVG · {renderer_lbl}"),
        ));
        if let Some(d) = &dim_text {
            view.status_items
                .push(StatusItem::left("svg-dims", d.clone()));
        }
        push_svg_inspector(
            &mut view,
            locale,
            dim_text.as_deref(),
            probe.file_size,
            renderer_lbl,
        );
        return Ok(view);
    }

    let media_id = "builtin-svg".to_string();
    let blob_id = "primary-svg".to_string();
    let body = UiNode::MediaStage {
        id: media_id.clone(),
        source: MediaSource::Blob {
            blob_id: blob_id.clone(),
            format: ImageFormatKind::Svg,
        },
        width: dims.0,
        height: dims.1,
        interactive: true,
        max_height: None,
        caption: None,
        on_click: None,
        expandable: false,
    };
    let mut view = PluginView::new(PLUGIN_ID, &probe.file_name, body);
    view.title_icon = Some(IconToken::Image);
    view.session_state = serde_json::to_string(session).ok();
    view.blobs.insert(blob_id, svg_bytes);
    view.default_copy = Some(DefaultCopy::Text {
        text: svg_str.clone(),
        toast: Some(copy_svg_toast.clone()),
    });
    view.subtitle = Some(match &dim_text {
        Some(d) => format!("{d} · SVG"),
        None => format!("SVG · {}", format_bytes(probe.file_size)),
    });

    view.header_items.push(svg_mode_segment("preview"));
    push_image_toolbar_and_menu(
        &mut view,
        &MediaActions::native(&media_id),
        locale,
        HostEffect::CopyText {
            text: svg_str,
            toast: Some(copy_svg_toast),
        },
        locale.tr(
            "复制 SVG 源码",
            "複製 SVG 原始碼",
            "SVG ソースをコピー",
            "Copy SVG Source",
        ),
    );

    let renderer_lbl = locale.tr(
        "原生矢量",
        "原生向量",
        "ネイティブベクター",
        "Native Vector",
    );
    view.status_items.push(StatusItem::left(
        "svg-mode",
        format!("SVG · {renderer_lbl}"),
    ));
    if let Some(d) = &dim_text {
        view.status_items
            .push(StatusItem::left("svg-dims", d.clone()));
    }
    push_svg_inspector(
        &mut view,
        locale,
        dim_text.as_deref(),
        probe.file_size,
        renderer_lbl,
    );
    Ok(view)
}

fn push_svg_inspector(
    view: &mut PluginView,
    locale: Locale,
    dim_text: Option<&str>,
    file_size: u64,
    renderer: &str,
) {
    let mut fields = Vec::with_capacity(4);
    if let Some(d) = dim_text {
        fields.push(InspectorField::kv("Dimensions", d));
    }
    fields.push(InspectorField::kv("Format", "SVG"));
    fields.push(InspectorField::kv(
        locale.tr("渲染引擎", "渲染引擎", "レンダラー", "Renderer"),
        renderer,
    ));
    fields.push(InspectorField::kv("Size", format_bytes(file_size)));
    view.inspector_sections.push(InspectorSection {
        id: "builtin.svg.info".into(),
        title: locale
            .tr("矢量图信息", "向量圖資訊", "ベクター情報", "Vector Image")
            .into(),
        priority: 10,
        fields,
    });
}

struct MediaActions {
    id_prefix: &'static str,
    zoom_out: EventTarget,
    reset: EventTarget,
    zoom_in: EventTarget,
    one_to_one: EventTarget,
    rotate_cw: EventTarget,
    flip_h: EventTarget,
    flip_v: EventTarget,
    checkerboard: EventTarget,
}

impl MediaActions {
    fn native(media_id: &str) -> Self {
        Self {
            id_prefix: "img",
            zoom_out: EventTarget::host(HostEffect::MediaZoom {
                media_id: media_id.into(),
                delta: -1,
            }),
            reset: EventTarget::host(HostEffect::MediaReset {
                media_id: media_id.into(),
            }),
            zoom_in: EventTarget::host(HostEffect::MediaZoom {
                media_id: media_id.into(),
                delta: 1,
            }),
            one_to_one: EventTarget::host(HostEffect::MediaZoomOneToOne {
                media_id: media_id.into(),
            }),
            rotate_cw: EventTarget::host(HostEffect::MediaRotateCw {
                media_id: media_id.into(),
            }),
            flip_h: EventTarget::host(HostEffect::MediaFlipH {
                media_id: media_id.into(),
            }),
            flip_v: EventTarget::host(HostEffect::MediaFlipV {
                media_id: media_id.into(),
            }),
            checkerboard: EventTarget::host(HostEffect::MediaToggleCheckerboard {
                media_id: media_id.into(),
            }),
        }
    }

    fn web_svg(frame_id: &str) -> Self {
        let eval = |script: &str| {
            EventTarget::host(HostEffect::WebEval {
                frame_id: frame_id.into(),
                script: script.into(),
            })
        };
        Self {
            id_prefix: "svg-web",
            zoom_out: eval("window.__glimpseZoom&&window.__glimpseZoom(-1)"),
            reset: eval("window.__glimpseReset&&window.__glimpseReset()"),
            zoom_in: eval("window.__glimpseZoom&&window.__glimpseZoom(1)"),
            one_to_one: eval("window.__glimpseOneToOne&&window.__glimpseOneToOne()"),
            rotate_cw: eval("window.__glimpseRotateCw&&window.__glimpseRotateCw()"),
            flip_h: eval("window.__glimpseFlipH&&window.__glimpseFlipH()"),
            flip_v: eval("window.__glimpseFlipV&&window.__glimpseFlipV()"),
            checkerboard: eval(
                "window.__glimpseToggleCheckerboard&&window.__glimpseToggleCheckerboard()",
            ),
        }
    }
}

fn push_image_toolbar_and_menu(
    view: &mut PluginView,
    actions: &MediaActions,
    locale: Locale,
    copy_effect: HostEffect,
    copy_label: &str,
) {
    let p = actions.id_prefix;
    let tip_one_to_one = locale.tr(
        "1:1 实际尺寸 / 适应窗口",
        "1:1 實際尺寸 / 適應視窗",
        "1:1 実寸 / ウィンドウに合わせる",
        "1:1 Actual Size / Fit",
    );
    let tip_rot = locale.tr(
        "顺时针旋转 90°",
        "順時針旋轉 90°",
        "右に 90° 回転",
        "Rotate 90° CW",
    );
    let tip_flip_h = locale.tr("水平翻转", "水平翻轉", "左右反転", "Flip Horizontal");
    let tip_flip_v = locale.tr("垂直翻转", "垂直翻轉", "上下反転", "Flip Vertical");
    let tip_checker = locale.tr(
        "透明棋盘格背景",
        "透明棋盤格背景",
        "透過チェッカーボード背景",
        "Checkerboard Background",
    );

    view.header_items.push(HeaderItem::Stepper {
        id: format!("{p}-zoom"),
        label: locale.tr("适应", "適應", "フィット", "Fit").into(),
        tooltip: Some(
            locale
                .tr(
                    "点击重置缩放与旋转 (Ctrl+0)",
                    "點擊重設縮放與旋轉 (Ctrl+0)",
                    "クリックでズームと回転をリセット (Ctrl+0)",
                    "Click to reset zoom & rotation (Ctrl+0)",
                )
                .into(),
        ),
        dec_icon: IconToken::ZoomOut,
        inc_icon: IconToken::ZoomIn,
        on_dec: actions.zoom_out.clone(),
        on_reset: Some(actions.reset.clone()),
        on_inc: actions.zoom_in.clone(),
    });
    view.header_items.push(HeaderItem::Button {
        id: format!("{p}-1to1"),
        icon: None,
        label: Some("1:1".into()),
        tooltip: Some(tip_one_to_one.into()),
        active: false,
        primary: false,
        disabled: false,
        binding: None,
        action: actions.one_to_one.clone(),
    });
    view.header_items.push(HeaderItem::icon_btn(
        format!("{p}-rot-cw"),
        IconToken::RotateCw,
        tip_rot,
        false,
        actions.rotate_cw.clone(),
    ));
    view.header_items.push(HeaderItem::icon_btn(
        format!("{p}-flip-h"),
        IconToken::FlipHorizontal,
        tip_flip_h,
        false,
        actions.flip_h.clone(),
    ));
    view.header_items.push(HeaderItem::icon_btn(
        format!("{p}-flip-v"),
        IconToken::FlipVertical,
        tip_flip_v,
        false,
        actions.flip_v.clone(),
    ));
    view.header_items.push(HeaderItem::icon_btn(
        format!("{p}-checker"),
        IconToken::Grid2x2,
        tip_checker,
        false,
        actions.checkerboard.clone(),
    ));

    view.context_menu.extend([
        ContextMenuItem::Action {
            label: copy_label.into(),
            icon: Some(IconToken::Copy),
            action: EventTarget::host(copy_effect),
        },
        ContextMenuItem::Separator,
        ContextMenuItem::Action {
            label: tip_one_to_one.into(),
            icon: Some(IconToken::Maximize),
            action: actions.one_to_one.clone(),
        },
        ContextMenuItem::Action {
            label: locale
                .tr("重置视图", "重設檢視", "表示をリセット", "Reset View")
                .into(),
            icon: Some(IconToken::Refresh),
            action: actions.reset.clone(),
        },
        ContextMenuItem::Separator,
        ContextMenuItem::Action {
            label: tip_rot.into(),
            icon: Some(IconToken::RotateCw),
            action: actions.rotate_cw.clone(),
        },
        ContextMenuItem::Action {
            label: tip_flip_h.into(),
            icon: Some(IconToken::FlipHorizontal),
            action: actions.flip_h.clone(),
        },
        ContextMenuItem::Action {
            label: tip_flip_v.into(),
            icon: Some(IconToken::FlipVertical),
            action: actions.flip_v.clone(),
        },
        ContextMenuItem::Separator,
        ContextMenuItem::Action {
            label: tip_checker.into(),
            icon: Some(IconToken::Grid2x2),
            action: actions.checkerboard.clone(),
        },
    ]);
}

/// Builds an interactive HTML host for browser-only SVGs (`<foreignObject>`, CSS `var(--)`,
/// `@keyframes`, SMIL `<animate>`).
///
/// Scales the `<svg>` via actual CSS `width`/`height` reflow rather than `transform: scale()`
/// so Chromium/WebKit re-rasterizes vector paths natively at every zoom level without bitmap blur.
fn build_interactive_svg_html(
    svg_str: &str,
    hint_dims: (Option<u32>, Option<u32>),
    dark_mode: bool,
    initial_checker: bool,
) -> String {
    let bg = if dark_mode { "#18191b" } else { "#fbfbfb" };
    let chk_a = if dark_mode { "#1e2025" } else { "#f5f6f8" };
    let chk_b = if dark_mode { "#292c33" } else { "#e5e7eb" };
    let pill_bg = if dark_mode {
        "rgba(24,25,27,0.82)"
    } else {
        "rgba(255,255,255,0.86)"
    };
    let pill_fg = if dark_mode { "#e4e4e7" } else { "#27272a" };
    let pill_bd = if dark_mode {
        "rgba(255,255,255,0.12)"
    } else {
        "rgba(0,0,0,0.10)"
    };
    let body_cls = if initial_checker { "checker" } else { "" };
    let hint_w = hint_dims.0.unwrap_or(0);
    let hint_h = hint_dims.1.unwrap_or(0);

    format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><style>
html,body{{margin:0;padding:0;width:100%;height:100%;overflow:hidden;background:{bg};user-select:none;-webkit-user-select:none;}}
body.checker{{background-color:{chk_a};background-image:linear-gradient(45deg,{chk_b} 25%,transparent 25%),linear-gradient(-45deg,{chk_b} 25%,transparent 25%),linear-gradient(45deg,transparent 75%,{chk_b} 75%),linear-gradient(-45deg,transparent 75%,{chk_b} 75%);background-size:20px 20px;background-position:0 0,0 10px,10px -10px,-10px 0;}}
#stage{{position:fixed;inset:0;overflow:hidden;cursor:grab;}}
#stage.dragging{{cursor:grabbing;}}
#wrap{{position:absolute;left:0;top:0;transform-origin:center center;display:flex;align-items:center;justify-content:center;}}
#wrap>svg{{display:block;overflow:visible;}}
#hud{{position:fixed;right:12px;bottom:12px;padding:3px 8px;border-radius:6px;font:500 11px/1.4 ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;background:{pill_bg};color:{pill_fg};border:1px solid {pill_bd};pointer-events:none;opacity:0;transition:opacity 180ms ease;font-variant-numeric:tabular-nums;}}
#hud.show{{opacity:1;}}
</style></head><body class="{body_cls}">
<div id="stage"><div id="wrap">{svg_str}</div></div>
<div id="hud"></div>
<script>
(function(){{
  var stage=document.getElementById('stage');
  var wrap=document.getElementById('wrap');
  var hud=document.getElementById('hud');
  var svg=wrap.querySelector('svg');
  var natW={hint_w}||0, natH={hint_h}||0;
  var scale=1, panX=0, panY=0, fitMode=true, rot=0, flipH=false, flipV=false, hudTimer=null;

  function initSvg(){{
    if(!svg) return;
    var vb=svg.viewBox&&svg.viewBox.baseVal;
    if(vb&&vb.width>0&&vb.height>0){{
      if(!natW||!natH){{ natW=vb.width; natH=vb.height; }}
    }} else {{
      var r=svg.getBoundingClientRect();
      if(!natW||!natH){{
        if(r.width>0&&r.height>0){{ natW=r.width; natH=r.height; }}
        else {{
          try{{ var bb=svg.getBBox(); if(bb.width>0&&bb.height>0){{ natW=bb.width; natH=bb.height; }} }}catch(_){{}}
        }}
      }}
      if(natW>0&&natH>0&&!svg.getAttribute('viewBox')){{
        svg.setAttribute('viewBox','0 0 '+natW+' '+natH);
      }}
    }}
    if(!(natW>0)) natW=600;
    if(!(natH>0)) natH=400;
    svg.style.maxWidth='none';
    svg.style.maxHeight='none';
  }}

  function effDims(){{
    return (rot%180!==0)?[natH,natW]:[natW,natH];
  }}
  function maxScale(){{
    var m=Math.max(natW,natH,1);
    return Math.min(64,Math.max(16,16384/m));
  }}
  function fitScale(){{
    var d=effDims();
    var avW=Math.max(64,window.innerWidth-32);
    var avH=Math.max(64,window.innerHeight-32);
    return Math.min(maxScale(),Math.max(0.05,Math.min(avW/d[0],avH/d[1])));
  }}
  function flashHud(){{
    if(!hud) return;
    hud.textContent=Math.round(scale*100)+'%';
    hud.classList.add('show');
    if(hudTimer) clearTimeout(hudTimer);
    hudTimer=setTimeout(function(){{ hud.classList.remove('show'); }},1100);
  }}
  function apply(){{
    if(!svg) return;
    if(fitMode){{ scale=fitScale(); panX=0; panY=0; }}
    var w=Math.max(1,natW*scale);
    var h=Math.max(1,natH*scale);
    svg.setAttribute('width',w.toFixed(2)+'px');
    svg.setAttribute('height',h.toFixed(2)+'px');
    svg.style.width=w.toFixed(2)+'px';
    svg.style.height=h.toFixed(2)+'px';
    var left=Math.round(window.innerWidth/2+panX-w/2);
    var top=Math.round(window.innerHeight/2+panY-h/2);
    wrap.style.width=w.toFixed(2)+'px';
    wrap.style.height=h.toFixed(2)+'px';
    wrap.style.left=left+'px';
    wrap.style.top=top+'px';
    var t='';
    if(rot) t+='rotate('+rot+'deg) ';
    if(flipH||flipV) t+='scale('+(flipH?-1:1)+','+(flipV?-1:1)+')';
    wrap.style.transform=t||'none';
  }}
  function zoomBy(factor,cx,cy){{
    var cur=fitMode?fitScale():scale;
    var next=Math.min(maxScale(),Math.max(0.15,cur*factor));
    if(Math.abs(next-cur)<1e-5) return;
    var r=next/cur;
    var ax=(cx!=null?cx:window.innerWidth/2)-window.innerWidth/2;
    var ay=(cy!=null?cy:window.innerHeight/2)-window.innerHeight/2;
    panX=ax-(ax-panX)*r;
    panY=ay-(ay-panY)*r;
    scale=next;
    fitMode=false;
    apply();
    flashHud();
  }}

  window.__glimpseZoom=function(dir){{
    if(dir===0){{ window.__glimpseReset(); return; }}
    zoomBy(dir>0?1.25:1/1.25,null,null);
  }};
  window.__glimpseReset=function(){{
    fitMode=true; panX=0; panY=0; rot=0; flipH=false; flipV=false;
    apply(); flashHud();
  }};
  window.__glimpseOneToOne=function(){{
    if(!fitMode&&Math.abs(scale-1)<0.02){{ fitMode=true; panX=0; panY=0; }}
    else {{ fitMode=false; scale=1; panX=0; panY=0; }}
    apply(); flashHud();
  }};
  window.__glimpseRotateCw=function(){{ rot=(rot+90)%360; apply(); }};
  window.__glimpseFlipH=function(){{ flipH=!flipH; apply(); }};
  window.__glimpseFlipV=function(){{ flipV=!flipV; apply(); }};
  window.__glimpseToggleCheckerboard=function(){{ document.body.classList.toggle('checker'); }};

  stage.addEventListener('wheel',function(e){{
    e.preventDefault();
    var step=e.ctrlKey?Math.exp(-e.deltaY*0.01):(e.deltaY<0?1.18:1/1.18);
    zoomBy(step,e.clientX,e.clientY);
  }},{{passive:false}});

  var dragging=false, sx=0, sy=0, ox=0, oy=0;
  stage.addEventListener('pointerdown',function(e){{
    if(e.button!==0) return;
    dragging=true; sx=e.clientX; sy=e.clientY; ox=panX; oy=panY;
    if(fitMode){{ scale=fitScale(); fitMode=false; }}
    stage.classList.add('dragging');
    try{{ stage.setPointerCapture(e.pointerId); }}catch(_){{}}
  }});
  stage.addEventListener('pointermove',function(e){{
    if(!dragging) return;
    panX=ox+(e.clientX-sx);
    panY=oy+(e.clientY-sy);
    apply();
  }});
  function endDrag(){{ dragging=false; stage.classList.remove('dragging'); }}
  stage.addEventListener('pointerup',endDrag);
  stage.addEventListener('pointercancel',endDrag);
  stage.addEventListener('dblclick',function(){{ window.__glimpseReset(); }});

  window.addEventListener('keydown',function(e){{
    if(!(e.ctrlKey||e.metaKey)) return;
    if(e.key==='='||e.key==='+'){{ e.preventDefault(); window.__glimpseZoom(1); }}
    else if(e.key==='-'){{ e.preventDefault(); window.__glimpseZoom(-1); }}
    else if(e.key==='0'){{ e.preventDefault(); window.__glimpseReset(); }}
  }});
  window.addEventListener('resize',apply);

  initSvg();
  apply();
  window.ipc&&window.ipc.postMessage('glimpse:ready');
}})();
</script></body></html>"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_png_gif_bmp_dimensions_without_decoding() {
        let mut png = vec![0u8; 24];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&1920u32.to_be_bytes());
        png[20..24].copy_from_slice(&1080u32.to_be_bytes());
        assert_eq!(sniff_raster_dimensions(&png), Some((1920, 1080)));

        let mut gif = vec![0u8; 10];
        gif[..6].copy_from_slice(b"GIF89a");
        gif[6..8].copy_from_slice(&320u16.to_le_bytes());
        gif[8..10].copy_from_slice(&240u16.to_le_bytes());
        assert_eq!(sniff_raster_dimensions(&gif), Some((320, 240)));
    }

    #[test]
    fn browser_svg_html_includes_zoom_hooks_and_avoids_css_scale_blur() {
        let html = build_interactive_svg_html(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="10"/></svg>"#,
            (Some(24), Some(24)),
            true,
            false,
        );
        assert!(html.contains("__glimpseZoom"));
        assert!(html.contains("__glimpseOneToOne"));
        assert!(html.contains("svg.style.width="));
        assert!(!html.contains("will-change:transform"));
    }
}
