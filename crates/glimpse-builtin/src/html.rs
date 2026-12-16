//! Built-in HTML, Internet Shortcut (`.url`/`.webloc`), and Windows Shell Link (`.lnk`) handler.
//!
//! Emits pure GPUI `VirtualText` source view by default for `.html`/`.htm`/`.xhtml` (0 WebView),
//! with an explicit opt-in Header toggle to open `UiNode::WebFrame`. `.lnk` files resolve their
//! target path via `view.redirect_path`, and `.url`/`.webloc` files preview the target URL.

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};
use glimpse_core::{
    Align, CancelToken, DefaultCopy, Direction, EventTarget, FileProbe, HeaderItem,
    HighlightRequest, HostEffect, IconToken, InspectorField, InspectorSection, Justify, PluginView,
    RenderContext, SegmentOption, StatusItem, SurfaceStyle, TextSize, TextWeight, UiNode, UiTone,
    WebFrameSource, cap, format_bytes,
};
use serde::{Deserialize, Serialize};

use crate::{BuiltinDispatchOutcome, ExternalHighlightFn, highlight_with_fallback, read_bounded};

pub const PLUGIN_ID: &str = "builtin.html";

const MAX_HTML_BYTES: usize = 2 * 1024 * 1024;
const MAX_LNK_BYTES: usize = 256 * 1024;
const MAX_URL_BYTES: usize = 64 * 1024;
const EAGER_HL_LINES: usize = 150;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HtmlSession {
    #[serde(default)]
    webview: bool,
}

pub fn supports_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "html" | "htm" | "xhtml" | "url" | "webloc" | "lnk"
    )
}

pub fn open(
    probe: &FileProbe,
    ctx: &RenderContext,
    cancel: &CancelToken,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> Result<PluginView> {
    render_with_session(probe, &HtmlSession::default(), ctx, cancel, external_hl)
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
    let mut session: HtmlSession = session_state
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    match event_id {
        "mode" => {
            session.webview = payload == Some("webview");
            let view = render_with_session(probe, &session, ctx, cancel, external_hl)?;
            Ok(BuiltinDispatchOutcome::View(Box::new(view)))
        }
        other => bail!("unknown builtin.html event `{other}`"),
    }
}

fn render_with_session(
    probe: &FileProbe,
    session: &HtmlSession,
    ctx: &RenderContext,
    cancel: &CancelToken,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> Result<PluginView> {
    if cancel.is_cancelled() {
        bail!("html preview cancelled");
    }
    let locale = crate::locale_of(ctx);
    let ext = probe
        .extension
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "lnk" => render_lnk(probe, locale),
        "url" | "webloc" => render_url_shortcut(probe, &ext, locale),
        _ => render_html(probe, session, ctx, locale, external_hl),
    }
}

fn render_html(
    probe: &FileProbe,
    session: &HtmlSession,
    ctx: &RenderContext,
    locale: glimpse_core::Locale,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> Result<PluginView> {
    let (bytes, truncated) = read_bounded(&probe.path, MAX_HTML_BYTES)?;
    let (decoded, encoding_name) = crate::text::decode_text_bytes(&bytes);
    let page_title = extract_html_title(&decoded);
    let line_count = decoded.lines().count().max(1);

    let body = if session.webview {
        UiNode::WebFrame {
            id: "html-webview".to_string(),
            source: WebFrameSource::LocalFile {
                path: probe.path.to_string_lossy().into_owned(),
            },
            checkerboard_bg: false,
            wait_ipc_ready: false,
        }
    } else {
        let head = crate::text::slice_first_lines(&decoded, EAGER_HL_LINES);
        let hl_req = HighlightRequest {
            content: head.to_string(),
            language_hint: Some("html".to_string()),
            file_name: probe.file_name.clone(),
            left_context: None,
            max_lines: Some(EAGER_HL_LINES),
            dark_mode: ctx.dark_mode,
        };
        let hl_resp = highlight_with_fallback(&hl_req, external_hl);
        UiNode::VirtualText {
            id: "html-source".to_string(),
            content: decoded.clone(),
            language: Some("html".to_string()),
            file_name: probe.file_name.clone(),
            highlighted_lines: (!hl_resp.lines.is_empty()).then_some(hl_resp.lines),
            show_line_numbers: true,
            allow_word_wrap: true,
            allow_minimap: true,
            highlight_capability: Some(cap::TEXT_HIGHLIGHT.to_string()),
        }
    };

    let mut view = PluginView::new(PLUGIN_ID, probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Globe);
    view.subtitle = Some(match &page_title {
        Some(t) => format!("HTML · {t}"),
        None => format!("HTML · {}", format_bytes(probe.file_size)),
    });
    view.session_state = serde_json::to_string(session).ok();

    view.header_items.push(HeaderItem::Segmented {
        id: "html-mode".to_string(),
        selected: if session.webview { "webview" } else { "source" }.to_string(),
        options: vec![
            SegmentOption {
                value: "source".to_string(),
                icon: Some(IconToken::Code),
                label: locale.tr("源码", "原始碼", "ソース", "Source").to_string(),
                tooltip: Some(
                    locale
                        .tr(
                            "原生语法高亮源码视图（零 WebView 瞬开）",
                            "原生語法高亮原始碼檢視（零 WebView 瞬開）",
                            "ネイティブ構文ハイライト表示（WebView なし）",
                            "Instant native GPUI syntax-highlighted source (0 WebView)",
                        )
                        .into(),
                ),
                action: EventTarget::plugin_with("mode", "source"),
            },
            SegmentOption {
                value: "webview".to_string(),
                icon: Some(IconToken::Globe),
                label: locale
                    .tr("网页预览", "網頁預覽", "Web プレビュー", "WebView")
                    .to_string(),
                tooltip: Some(
                    locale
                        .tr(
                            "使用系统内嵌浏览器渲染网页",
                            "使用系統內嵌瀏覽器渲染網頁",
                            "組み込みブラウザでページを表示",
                            "Render page inside embedded browser WebView",
                        )
                        .into(),
                ),
                action: EventTarget::plugin_with("mode", "webview"),
            },
        ],
    });

    if !session.webview {
        view.default_copy = Some(DefaultCopy::Text {
            text: decoded,
            toast: Some(
                locale
                    .tr(
                        "已复制 HTML 源码",
                        "已複製 HTML 原始碼",
                        "HTML ソースをコピーしました",
                        "Copied HTML source",
                    )
                    .to_string(),
            ),
        });
    }

    view.status_items.push(StatusItem::left(
        "html-lines",
        format!("{line_count} {}", locale.tr("行", "行", "行", "lines")),
    ));
    view.status_items
        .push(StatusItem::right("html-enc", encoding_name));
    if truncated {
        let cap_str = format_bytes(MAX_HTML_BYTES as u64);
        let trunc_msg = match locale {
            glimpse_core::Locale::ZhCn => format!("已截断（上限 {cap_str}）"),
            glimpse_core::Locale::ZhTw => format!("已截斷（上限 {cap_str}）"),
            glimpse_core::Locale::Ja => format!("省略あり（上限 {cap_str}）"),
            glimpse_core::Locale::En => format!("Truncated at {cap_str}"),
        };
        let mut s = StatusItem::right("html-trunc", trunc_msg);
        s.tone = UiTone::Warning;
        view.status_items.push(s);
    }

    let mut fields = vec![
        InspectorField::kv(
            "Format",
            locale.tr(
                "HTML 文档",
                "HTML 文件",
                "HTML ドキュメント",
                "HTML Document",
            ),
        ),
        InspectorField::kv("Encoding", encoding_name),
        InspectorField::kv("Lines", line_count.to_string()),
        InspectorField::kv("Size", format_bytes(probe.file_size)),
    ];
    if let Some(title) = page_title {
        fields.insert(
            0,
            InspectorField::copyable(
                locale.tr("网页标题", "網頁標題", "ページタイトル", "Page Title"),
                title,
            ),
        );
    }
    view.inspector_sections.push(InspectorSection {
        id: "html-info".to_string(),
        title: "HTML".to_string(),
        priority: 20,
        fields,
    });
    Ok(view)
}

fn extract_html_title(html: &str) -> Option<String> {
    let lower = html.as_bytes();
    let max_scan = lower.len().min(32 * 1024);
    let prefix = &html[..html.floor_char_boundary(max_scan)];
    let lower_str = prefix.to_ascii_lowercase();
    let start = lower_str.find("<title")?;
    let gt = lower_str[start..].find('>')? + start + 1;
    let end = lower_str[gt..].find("</title>")? + gt;
    let title = prefix.get(gt..end)?.trim();
    if title.is_empty() {
        None
    } else {
        Some(title.split_whitespace().collect::<Vec<_>>().join(" "))
    }
}

fn render_url_shortcut(
    probe: &FileProbe,
    ext: &str,
    locale: glimpse_core::Locale,
) -> Result<PluginView> {
    let (bytes, _) = read_bounded(&probe.path, MAX_URL_BYTES)?;
    let url = if ext == "webloc" {
        parse_webloc_url(&bytes).unwrap_or_default()
    } else {
        parse_url_ini(&bytes).unwrap_or_default()
    };

    let body = if !url.is_empty() {
        UiNode::WebFrame {
            id: "url-frame".to_string(),
            source: WebFrameSource::Url { url: url.clone() },
            checkerboard_bg: false,
            wait_ipc_ready: false,
        }
    } else {
        UiNode::muted_text(locale.tr(
            "网络快捷方式中未找到有效链接。",
            "網路捷徑中未找到有效連結。",
            "インターネットショートカットに有効な URL が見つかりません。",
            "No valid URL found in internet shortcut.",
        ))
    };

    let shortcut_lbl = locale.tr(
        "网络快捷方式",
        "網路捷徑",
        "インターネットショートカット",
        "Internet Shortcut",
    );
    let mut view = PluginView::new(PLUGIN_ID, probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::Globe);
    view.subtitle = Some(shortcut_lbl.to_string());
    if !url.is_empty() {
        view.header_items.push(HeaderItem::Button {
            id: "open-browser".to_string(),
            icon: Some(IconToken::ExternalLink),
            label: Some(
                locale
                    .tr(
                        "在浏览器中打开",
                        "在瀏覽器中開啟",
                        "ブラウザで開く",
                        "Open in Browser",
                    )
                    .to_string(),
            ),
            tooltip: Some(url.clone()),
            active: false,
            primary: true,
            disabled: false,
            binding: None,
            action: EventTarget::host(HostEffect::OpenUrl { url: url.clone() }),
        });
        view.default_copy = Some(DefaultCopy::Text {
            text: url.clone(),
            toast: Some(
                locale
                    .tr(
                        "已复制链接",
                        "已複製連結",
                        "URL をコピーしました",
                        "Copied URL",
                    )
                    .to_string(),
            ),
        });
    }
    view.inspector_sections.push(InspectorSection {
        id: "url-info".to_string(),
        title: shortcut_lbl.to_string(),
        priority: 20,
        fields: vec![
            InspectorField::copyable("URL", url),
            InspectorField::kv("Size", format_bytes(probe.file_size)),
        ],
    });
    Ok(view)
}

fn parse_url_ini(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    text.lines().find_map(|line| {
        let trimmed = line.trim();
        if trimmed.len() > 4 && trimmed[..4].eq_ignore_ascii_case("url=") {
            let val = trimmed[4..].trim();
            (!val.is_empty()).then(|| val.to_string())
        } else {
            None
        }
    })
}

fn parse_webloc_url(bytes: &[u8]) -> Option<String> {
    // 1. XML plist: `<key>URL</key><string>https://...</string>`
    if let Ok(text) = std::str::from_utf8(bytes)
        && let Some(key_pos) = text.find("<key>URL</key>")
        && let Some(s_start) = text[key_pos..].find("<string>")
    {
        let body = &text[key_pos + s_start + 8..];
        if let Some(s_end) = body.find("</string>") {
            let url = body[..s_end].trim();
            if !url.is_empty() {
                return Some(url.to_string());
            }
        }
    }
    // 2. Binary plist fallback: scan for ASCII `https://` or `http://` run.
    for prefix in [b"https://".as_slice(), b"http://".as_slice()] {
        if let Some(pos) = bytes.windows(prefix.len()).position(|w| w == prefix) {
            let tail = &bytes[pos..];
            let end = tail
                .iter()
                .position(|&b| !(0x21..0x7f).contains(&b) || b == b'<' || b == b'"' || b == b'\'')
                .unwrap_or(tail.len());
            if let Ok(s) = std::str::from_utf8(&tail[..end])
                && s.len() > prefix.len()
            {
                return Some(s.to_string());
            }
        }
    }
    None
}

fn render_lnk(probe: &FileProbe, locale: glimpse_core::Locale) -> Result<PluginView> {
    let (bytes, _) = read_bounded(&probe.path, MAX_LNK_BYTES)?;
    let win_shortcut_lbl = locale.tr(
        "Windows 快捷方式",
        "Windows 捷徑",
        "Windows ショートカット",
        "Windows Shortcut",
    );
    if let Some(target_path) = parse_lnk_target(&bytes, probe.path.parent()) {
        let redirect_msg = match locale {
            glimpse_core::Locale::ZhCn => format!("正在跳转到 {target_path}…"),
            glimpse_core::Locale::ZhTw => format!("正在跳轉到 {target_path}…"),
            glimpse_core::Locale::Ja => format!("{target_path} へリダイレクト中…"),
            glimpse_core::Locale::En => format!("Redirecting to {target_path}…"),
        };
        let mut view = PluginView::new(
            PLUGIN_ID,
            probe.file_name.clone(),
            UiNode::muted_text(redirect_msg),
        );
        view.title_icon = Some(IconToken::ExternalLink);
        view.subtitle = Some(format!(
            "{} → {target_path}",
            locale.tr("快捷方式", "捷徑", "ショートカット", "Shortcut")
        ));
        view.redirect_path = Some(PathBuf::from(&target_path));
        view.inspector_sections.push(InspectorSection {
            id: "lnk-info".to_string(),
            title: win_shortcut_lbl.to_string(),
            priority: 20,
            fields: vec![
                InspectorField::copyable(
                    locale.tr("目标", "目標", "リンク先", "Target"),
                    target_path,
                ),
                InspectorField::kv("Size", format_bytes(probe.file_size)),
            ],
        });
        return Ok(view);
    }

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
            gap: 8.0,
            padding: 20.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::Card,
            border: true,
            rounded: true,
            fill: false,
            max_width: Some(460.0),
            children: vec![
                UiNode::Text {
                    text: probe.file_name.clone(),
                    size: TextSize::Md,
                    weight: TextWeight::Semibold,
                    tone: UiTone::Default,
                    monospace: false,
                    font_family: None,
                    selectable: false,
                    truncate: true,
                },
                UiNode::Text {
                    text: locale
                        .tr(
                            "无法解析本地快捷方式目标。",
                            "無法解析本機捷徑目標。",
                            "ローカルショートカットのリンク先を解決できませんでした。",
                            "Unable to resolve local shortcut target.",
                        )
                        .to_string(),
                    size: TextSize::Sm,
                    weight: TextWeight::Normal,
                    tone: UiTone::Muted,
                    monospace: false,
                    font_family: None,
                    selectable: false,
                    truncate: false,
                },
            ],
        }],
    };
    let mut view = PluginView::new(PLUGIN_ID, probe.file_name.clone(), body);
    view.title_icon = Some(IconToken::ExternalLink);
    view.subtitle = Some(format!(
        "{win_shortcut_lbl} · {}",
        format_bytes(probe.file_size)
    ));
    Ok(view)
}

/// Pure-Rust Microsoft Shell Link (`.lnk`) binary parser (MS-SHLLINK).
fn parse_lnk_target(data: &[u8], shortcut_dir: Option<&Path>) -> Option<String> {
    if data.len() < 76 || u32::from_le_bytes([data[0], data[1], data[2], data[3]]) != 0x0000_004C {
        return None;
    }
    let link_flags = u32::from_le_bytes([data[20], data[21], data[22], data[23]]);
    let has_id_list = (link_flags & 0x01) != 0;
    let has_link_info = (link_flags & 0x02) != 0;
    let has_name = (link_flags & 0x04) != 0;
    let has_rel_path = (link_flags & 0x08) != 0;
    let is_unicode = (link_flags & 0x80) != 0;

    let mut pos = 76usize;
    if has_id_list {
        if pos + 2 > data.len() {
            return None;
        }
        let id_list_size = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        pos = pos.checked_add(2 + id_list_size)?;
    }

    if has_link_info && pos + 28 <= data.len() {
        let info_start = pos;
        let info_size =
            u32::from_le_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]) as usize;
        let info_hdr_size =
            u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]])
                as usize;
        let info_flags =
            u32::from_le_bytes([data[pos + 8], data[pos + 9], data[pos + 10], data[pos + 11]]);

        if info_size >= 28 && info_start + info_size <= data.len() {
            let slice = &data[info_start..info_start + info_size];
            if (info_flags & 0x01) != 0 {
                if info_hdr_size >= 0x24 && slice.len() >= 36 {
                    let u_base =
                        u32::from_le_bytes([slice[28], slice[29], slice[30], slice[31]]) as usize;
                    let u_suf =
                        u32::from_le_bytes([slice[32], slice[33], slice[34], slice[35]]) as usize;
                    if let Some(base) = read_utf16z(slice, u_base) {
                        let suf = read_utf16z(slice, u_suf).unwrap_or_default();
                        let full = format!("{base}{suf}");
                        if !full.is_empty() {
                            return Some(full);
                        }
                    }
                }
                let local_base =
                    u32::from_le_bytes([slice[16], slice[17], slice[18], slice[19]]) as usize;
                let suf_off =
                    u32::from_le_bytes([slice[24], slice[25], slice[26], slice[27]]) as usize;
                if let Some(base) = read_cstr(slice, local_base) {
                    let suf = read_cstr(slice, suf_off).unwrap_or_default();
                    let full = format!("{base}{suf}");
                    if !full.is_empty() {
                        return Some(full);
                    }
                }
            }
            pos = info_start + info_size;
        }
    }

    if has_name {
        pos = read_counted_string(data, pos, is_unicode)?.1;
    }
    if has_rel_path
        && let Some((rel, _)) = read_counted_string(data, pos, is_unicode)
        && !rel.is_empty()
    {
        return Some(match shortcut_dir {
            Some(base) => base.join(&rel).to_string_lossy().into_owned(),
            None => rel,
        });
    }
    None
}

fn read_cstr(slice: &[u8], offset: usize) -> Option<String> {
    if offset == 0 || offset >= slice.len() {
        return None;
    }
    let tail = &slice[offset..];
    let end = tail.iter().position(|&b| b == 0).unwrap_or(tail.len());
    Some(String::from_utf8_lossy(&tail[..end]).into_owned())
}

fn read_utf16z(slice: &[u8], offset: usize) -> Option<String> {
    if offset == 0 || offset + 2 > slice.len() {
        return None;
    }
    let mut units = Vec::new();
    let mut i = offset;
    while i + 1 < slice.len() {
        let u = u16::from_le_bytes([slice[i], slice[i + 1]]);
        if u == 0 {
            break;
        }
        units.push(u);
        i += 2;
    }
    Some(String::from_utf16_lossy(&units))
}

fn read_counted_string(data: &[u8], pos: usize, is_unicode: bool) -> Option<(String, usize)> {
    if pos + 2 > data.len() {
        return None;
    }
    let count = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
    let start = pos + 2;
    if is_unicode {
        let byte_len = count.checked_mul(2)?;
        if start + byte_len > data.len() {
            return None;
        }
        let units: Vec<u16> = data[start..start + byte_len]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect();
        Some((String::from_utf16_lossy(&units), start + byte_len))
    } else {
        if start + count > data.len() {
            return None;
        }
        Some((
            String::from_utf8_lossy(&data[start..start + count]).into_owned(),
            start + count,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_html_title_and_shortcuts() {
        assert_eq!(
            extract_html_title("<html><head><TITLE> Hello  Glimpse </title></head></html>")
                .as_deref(),
            Some("Hello Glimpse")
        );
        assert_eq!(
            parse_url_ini(b"[InternetShortcut]\r\nURL=https://example.com/a\r\n").as_deref(),
            Some("https://example.com/a")
        );
        assert_eq!(
            parse_webloc_url(
                b"<plist><dict><key>URL</key><string>https://rust-lang.org</string></dict></plist>"
            )
            .as_deref(),
            Some("https://rust-lang.org")
        );
    }
}
