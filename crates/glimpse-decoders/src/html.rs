use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};
use glimpse_core::{
    CancelToken, Decoder, FileProbe, InlineSpan, MarkdownBlock, PreviewAction, PreviewBody,
    PreviewDocument, PropertyItem, format_bytes,
};

const MAX_HTML_BYTES: usize = 512 * 1024;
const MAX_BLOCKS: usize = 400;

/// Pure-Rust HTML / MHTML / `.url` / `.lnk` (Windows Shell Link) decoder.
///
/// - `.lnk`: parses the Shell Link binary format and emits `PreviewBody::Redirect`
///   so Glimpse transparently previews the target file or folder via the unified plugin router.
/// - `.url`: parses `[InternetShortcut]` and displays a link card with one-click browser launch.
/// - `.html` / `.htm` / `.xhtml` / `.mhtml` / `.mht`: parses structured DOM blocks
///   (headings, paragraphs with inline styles/links, lists, tables, pre/code, local images)
///   AND highlights raw HTML source for instant Rendered/Source switching.
pub struct HtmlDecoder;

impl Decoder for HtmlDecoder {
    fn id(&self) -> &'static str {
        "builtin.html"
    }

    fn priority(&self) -> i32 {
        58
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        if probe.is_dir {
            return false;
        }
        matches!(
            probe.extension.as_deref(),
            Some("html" | "htm" | "xhtml" | "mhtml" | "mht" | "url" | "lnk")
        )
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        if cancel.is_cancelled() {
            bail!("html decode cancelled");
        }
        match probe.extension.as_deref() {
            Some("lnk") => decode_lnk_shortcut(probe),
            Some("url") => decode_url_shortcut(probe),
            Some("mhtml" | "mht") => decode_mhtml(probe, cancel),
            _ => decode_html_file(probe, cancel),
        }
    }
}

fn decode_lnk_shortcut(probe: &FileProbe) -> Result<PreviewDocument> {
    let bytes = fs::read(&probe.path)?;
    let target = parse_lnk_target(&bytes, probe.path.parent());

    if let Some(target_path) = target {
        return Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle: Some(format!("Shortcut → {target_path}")),
            decoder_id: "builtin.html".to_string(),
            body: PreviewBody::Redirect {
                target_path: target_path.clone(),
                label: Some(probe.file_name.clone()),
            },
            properties: vec![
                PropertyItem::new("Type", "Windows Shortcut (.lnk)"),
                PropertyItem::new("Target", target_path),
                PropertyItem::new("Size", format_bytes(probe.file_size)),
            ],
            actions: Vec::new(),
        });
    }

    Ok(PreviewDocument {
        title: probe.file_name.clone(),
        subtitle: Some(format!(
            "Windows Shortcut · {}",
            format_bytes(probe.file_size)
        )),
        decoder_id: "builtin.html".to_string(),
        body: PreviewBody::PropertyCard {
            heading: probe.file_name.clone(),
            summary: Some(
                "Windows Shell Link (.lnk) — target path could not be resolved locally.".into(),
            ),
        },
        properties: vec![
            PropertyItem::new("Type", "Windows Shortcut (.lnk)"),
            PropertyItem::new("Size", format_bytes(probe.file_size)),
        ],
        actions: Vec::new(),
    })
}

/// Pure-Rust Microsoft Shell Link (`.lnk`) binary parser (MS-SHLLINK).
/// Extracts `LocalBasePathUnicode`, `LocalBasePath` + `CommonPathSuffix`, or `RELATIVE_PATH`.
fn parse_lnk_target(data: &[u8], shortcut_dir: Option<&Path>) -> Option<String> {
    // Header must be 0x4C bytes with ShellLink CLSID
    if data.len() < 76 || u32::from_le_bytes([data[0], data[1], data[2], data[3]]) != 0x0000_004C {
        return None;
    }
    let link_flags = u32::from_le_bytes([data[20], data[21], data[22], data[23]]);
    let has_link_target_id_list = (link_flags & 0x01) != 0;
    let has_link_info = (link_flags & 0x02) != 0;
    let has_name = (link_flags & 0x04) != 0;
    let has_relative_path = (link_flags & 0x08) != 0;
    let is_unicode = (link_flags & 0x80) != 0;

    let mut pos = 76usize;

    // Skip LinkTargetIDList
    if has_link_target_id_list {
        if pos + 2 > data.len() {
            return None;
        }
        let id_list_size = u16::from_le_bytes([data[pos], data[pos + 1]]) as usize;
        pos = pos.checked_add(2 + id_list_size)?;
    }

    // Parse LinkInfo structure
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
            let info_slice = &data[info_start..info_start + info_size];
            if (info_flags & 0x01) != 0 {
                // VolumeIDAndLocalBasePath present
                if info_hdr_size >= 0x24 && info_slice.len() >= 36 {
                    let uni_base_off = u32::from_le_bytes([
                        info_slice[28],
                        info_slice[29],
                        info_slice[30],
                        info_slice[31],
                    ]) as usize;
                    let uni_suffix_off = u32::from_le_bytes([
                        info_slice[32],
                        info_slice[33],
                        info_slice[34],
                        info_slice[35],
                    ]) as usize;
                    if let Some(base) = read_utf16z(info_slice, uni_base_off) {
                        let suffix = read_utf16z(info_slice, uni_suffix_off).unwrap_or_default();
                        let full = format!("{base}{suffix}");
                        if !full.is_empty() {
                            return Some(full);
                        }
                    }
                }
                let local_base_off = u32::from_le_bytes([
                    info_slice[16],
                    info_slice[17],
                    info_slice[18],
                    info_slice[19],
                ]) as usize;
                let suffix_off = u32::from_le_bytes([
                    info_slice[24],
                    info_slice[25],
                    info_slice[26],
                    info_slice[27],
                ]) as usize;
                if let Some(base) = read_cstr(info_slice, local_base_off) {
                    let suffix = read_cstr(info_slice, suffix_off).unwrap_or_default();
                    let full = format!("{base}{suffix}");
                    if !full.is_empty() {
                        return Some(full);
                    }
                }
            }
            pos = info_start + info_size;
        }
    }

    // Fallback: StringData -> RELATIVE_PATH
    if has_name {
        pos = skip_counted_string(data, pos, is_unicode)?;
    }
    if has_relative_path
        && let Some((rel, _)) = read_counted_string(data, pos, is_unicode)
        && !rel.is_empty()
    {
        if let Some(base) = shortcut_dir {
            let joined = base.join(&rel);
            return Some(joined.to_string_lossy().into_owned());
        }
        return Some(rel);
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

fn skip_counted_string(data: &[u8], pos: usize, is_unicode: bool) -> Option<usize> {
    read_counted_string(data, pos, is_unicode).map(|(_, next)| next)
}

fn decode_url_shortcut(probe: &FileProbe) -> Result<PreviewDocument> {
    let raw = fs::read_to_string(&probe.path)?;
    let url = raw
        .lines()
        .find_map(|line| {
            let trimmed = line.trim();
            if trimmed.len() > 4 && trimmed[..4].eq_ignore_ascii_case("url=") {
                Some(trimmed[4..].trim().to_string())
            } else {
                None
            }
        })
        .unwrap_or_default();

    let blocks = vec![
        MarkdownBlock::Heading {
            level: 2,
            text: probe.file_name.clone(),
        },
        MarkdownBlock::Paragraph {
            text: url.clone(),
            spans: if url.is_empty() {
                Vec::new()
            } else {
                vec![InlineSpan::Link {
                    text: url.clone(),
                    url: url.clone(),
                }]
            },
        },
    ];

    Ok(PreviewDocument {
        title: probe.file_name.clone(),
        subtitle: Some("Internet Shortcut (.url)".to_string()),
        decoder_id: "builtin.html".to_string(),
        body: PreviewBody::Html {
            blocks,
            raw_html: raw,
            source_highlighted_lines: None,
            link_url: if url.is_empty() {
                None
            } else {
                Some(url.clone())
            },
            truncated: false,
        },
        properties: vec![
            PropertyItem::new("Type", "Internet Shortcut (.url)"),
            PropertyItem::new("URL", url),
            PropertyItem::new("Size", format_bytes(probe.file_size)),
        ],
        actions: Vec::new(),
    })
}

fn decode_mhtml(probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
    let raw_bytes = fs::read(&probe.path)?;
    let truncated = raw_bytes.len() > MAX_HTML_BYTES;
    let slice = &raw_bytes[..raw_bytes.len().min(MAX_HTML_BYTES)];
    let raw_mhtml = String::from_utf8_lossy(slice).into_owned();
    let html = extract_html_from_mhtml(&raw_mhtml);
    build_html_doc(probe, &html, "MHTML", truncated, cancel)
}

fn extract_html_from_mhtml(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    if let Some(start) = lower.find("<html").or_else(|| lower.find("<!doctype")) {
        let mut snippet = &raw[start..];
        if let Some(end) = snippet.to_ascii_lowercase().find("</html>") {
            snippet = &snippet[..end + 7];
        }
        return decode_quoted_printable(snippet);
    }
    raw.to_string()
}

fn decode_quoted_printable(input: &str) -> String {
    let mut out = Vec::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'=' {
            if i + 2 < bytes.len() && bytes[i + 1] == b'\r' && bytes[i + 2] == b'\n' {
                i += 3;
                continue;
            }
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
                continue;
            }
            if i + 2 < bytes.len()
                && let Ok(hex_str) = std::str::from_utf8(&bytes[i + 1..i + 3])
                && let Ok(val) = u8::from_str_radix(hex_str, 16)
            {
                out.push(val);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn decode_html_file(probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
    let raw_bytes = fs::read(&probe.path)?;
    let truncated = raw_bytes.len() > MAX_HTML_BYTES;
    let slice = &raw_bytes[..raw_bytes.len().min(MAX_HTML_BYTES)];
    let raw_html = String::from_utf8_lossy(slice).into_owned();
    build_html_doc(probe, &raw_html, "HTML", truncated, cancel)
}

fn build_html_doc(
    probe: &FileProbe,
    html: &str,
    format_label: &str,
    truncated: bool,
    cancel: &CancelToken,
) -> Result<PreviewDocument> {
    let (page_title, blocks) = parse_html_to_blocks(html, probe.path.parent(), cancel)?;
    let source_highlighted_lines =
        crate::text::highlight_source(html, Some("html"), &probe.file_name, cancel)
            .ok()
            .flatten();

    let subtitle = Some(format!(
        "{format_label} · {} · {} blocks",
        format_bytes(probe.file_size),
        blocks.len()
    ));

    let mut properties = vec![
        PropertyItem::new("Type", format_label),
        PropertyItem::new("Size", format_bytes(probe.file_size)),
        PropertyItem::new("Blocks", blocks.len().to_string()),
    ];
    if let Some(t) = page_title {
        properties.insert(0, PropertyItem::new("Title", t));
    }

    Ok(PreviewDocument {
        title: probe.file_name.clone(),
        subtitle,
        decoder_id: "builtin.html".to_string(),
        body: PreviewBody::Html {
            blocks,
            raw_html: html.to_string(),
            source_highlighted_lines,
            link_url: None,
            truncated,
        },
        properties,
        actions: vec![PreviewAction {
            id: "copy_text".to_string(),
            label: "Copy HTML".to_string(),
            shortcut_hint: Some("Ctrl+C".to_string()),
        }],
    })
}

/// Lightweight, resilient pure-Rust HTML-to-blocks parser supporting headings,
/// paragraphs with inline bold/italic/code/strike/links, lists, tables,
/// preformatted code blocks, blockquotes, horizontal rules, and local images.
fn parse_html_to_blocks(
    html: &str,
    base_dir: Option<&Path>,
    cancel: &CancelToken,
) -> Result<(Option<String>, Vec<MarkdownBlock>)> {
    let mut blocks = Vec::new();
    let mut page_title: Option<String> = None;

    let mut skip_depth = 0usize; // <script>, <style>, <noscript>, <svg>
    let mut in_title = false;
    let mut title_buf = String::new();
    let mut in_pre = false;
    let mut pre_buf = String::new();

    let mut heading_level: Option<u8> = None;
    let mut in_blockquote = false;
    let mut in_li = false;
    let mut in_table = false;
    let mut table_headers: Vec<String> = Vec::new();
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut cur_row: Vec<String> = Vec::new();
    let mut cur_row_is_header = false;
    let mut in_cell = false;

    let mut bold_depth = 0usize;
    let mut italic_depth = 0usize;
    let mut code_depth = 0usize;
    let mut strike_depth = 0usize;
    let mut active_href: Option<String> = None;

    let mut text_buf = String::new();
    let mut spans: Vec<InlineSpan> = Vec::new();

    let flush_paragraph =
        |blocks: &mut Vec<MarkdownBlock>, buf: &mut String, sp: &mut Vec<InlineSpan>| {
            let trimmed = collapse_ws(buf);
            if !trimmed.is_empty() && blocks.len() < MAX_BLOCKS {
                blocks.push(MarkdownBlock::Paragraph {
                    text: trimmed,
                    spans: std::mem::take(sp),
                });
            }
            buf.clear();
            sp.clear();
        };

    let bytes = html.as_bytes();
    let mut i = 0;

    while i < bytes.len() && blocks.len() < MAX_BLOCKS {
        if cancel.is_cancelled() {
            bail!("html parse cancelled");
        }

        if bytes[i] == b'<' {
            // HTML comment `<!-- ... -->`
            if html[i..].starts_with("<!--") {
                if let Some(end) = html[i + 4..].find("-->") {
                    i = i + 4 + end + 3;
                    continue;
                }
                break;
            }

            let Some(rel_end) = html[i..].find('>') else {
                break;
            };
            let raw_tag = &html[i + 1..i + rel_end];
            i += rel_end + 1;

            let trimmed_tag = raw_tag.trim();
            if trimmed_tag.is_empty()
                || trimmed_tag.starts_with('!')
                || trimmed_tag.starts_with('?')
            {
                continue;
            }

            let is_closing = trimmed_tag.starts_with('/');
            let tag_inner = trimmed_tag
                .trim_start_matches('/')
                .trim_end_matches('/')
                .trim();
            let tag_name_end = tag_inner
                .find(|c: char| c.is_whitespace())
                .unwrap_or(tag_inner.len());
            let tag_name = tag_inner[..tag_name_end].to_ascii_lowercase();
            let attrs = &tag_inner[tag_name_end..];

            if matches!(tag_name.as_str(), "script" | "style" | "noscript" | "svg") {
                if is_closing {
                    skip_depth = skip_depth.saturating_sub(1);
                } else if !trimmed_tag.ends_with('/') {
                    skip_depth += 1;
                }
                continue;
            }
            if skip_depth > 0 {
                continue;
            }

            if tag_name == "title" {
                if is_closing {
                    in_title = false;
                    let t = collapse_ws(&title_buf);
                    if !t.is_empty() {
                        page_title = Some(t);
                    }
                    title_buf.clear();
                } else {
                    in_title = true;
                    title_buf.clear();
                }
                continue;
            }

            if tag_name == "pre" {
                if is_closing {
                    in_pre = false;
                    let code = decode_html_entities(&pre_buf)
                        .trim_matches('\n')
                        .to_string();
                    if !code.is_empty() {
                        blocks.push(MarkdownBlock::CodeBlock {
                            language: None,
                            code,
                            highlighted_lines: None,
                        });
                    }
                    pre_buf.clear();
                } else {
                    flush_paragraph(&mut blocks, &mut text_buf, &mut spans);
                    in_pre = true;
                    pre_buf.clear();
                }
                continue;
            }
            if in_pre {
                continue;
            }

            match tag_name.as_str() {
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                    let lvl = tag_name.as_bytes()[1] - b'0';
                    if is_closing {
                        let t = collapse_ws(&text_buf);
                        if !t.is_empty() {
                            blocks.push(MarkdownBlock::Heading {
                                level: heading_level.take().unwrap_or(lvl),
                                text: t,
                            });
                        }
                        text_buf.clear();
                        spans.clear();
                    } else {
                        flush_paragraph(&mut blocks, &mut text_buf, &mut spans);
                        heading_level = Some(lvl);
                    }
                }
                "p" | "div" | "section" | "article" | "header" | "footer" | "main" => {
                    if !in_li && !in_table && !in_blockquote && heading_level.is_none() {
                        flush_paragraph(&mut blocks, &mut text_buf, &mut spans);
                    }
                }
                "br" => {
                    text_buf.push('\n');
                    spans.push(InlineSpan::Plain { text: "\n".into() });
                }
                "hr" => {
                    flush_paragraph(&mut blocks, &mut text_buf, &mut spans);
                    blocks.push(MarkdownBlock::Rule);
                }
                "blockquote" => {
                    if is_closing {
                        in_blockquote = false;
                        let t = collapse_ws(&text_buf);
                        if !t.is_empty() {
                            blocks.push(MarkdownBlock::BlockQuote {
                                text: t,
                                spans: std::mem::take(&mut spans),
                            });
                        }
                        text_buf.clear();
                        spans.clear();
                    } else {
                        flush_paragraph(&mut blocks, &mut text_buf, &mut spans);
                        in_blockquote = true;
                    }
                }
                "li" => {
                    if is_closing {
                        in_li = false;
                        let t = collapse_ws(&text_buf);
                        if !t.is_empty() {
                            blocks.push(MarkdownBlock::ListItem {
                                ordered: false,
                                index: None,
                                checked: None,
                                text: t,
                                spans: std::mem::take(&mut spans),
                            });
                        }
                        text_buf.clear();
                        spans.clear();
                    } else {
                        flush_paragraph(&mut blocks, &mut text_buf, &mut spans);
                        in_li = true;
                    }
                }
                "table" => {
                    if is_closing {
                        in_table = false;
                        if !table_headers.is_empty() || !table_rows.is_empty() {
                            blocks.push(MarkdownBlock::Table {
                                headers: std::mem::take(&mut table_headers),
                                rows: std::mem::take(&mut table_rows),
                            });
                        }
                    } else {
                        flush_paragraph(&mut blocks, &mut text_buf, &mut spans);
                        in_table = true;
                        table_headers.clear();
                        table_rows.clear();
                    }
                }
                "tr" => {
                    if is_closing {
                        if !cur_row.is_empty() {
                            if cur_row_is_header && table_headers.is_empty() {
                                table_headers = std::mem::take(&mut cur_row);
                            } else {
                                table_rows.push(std::mem::take(&mut cur_row));
                            }
                        }
                        cur_row_is_header = false;
                    } else {
                        cur_row.clear();
                        cur_row_is_header = false;
                    }
                }
                "th" | "td" => {
                    if is_closing {
                        in_cell = false;
                        cur_row.push(collapse_ws(&text_buf));
                        text_buf.clear();
                        spans.clear();
                    } else {
                        in_cell = true;
                        if tag_name == "th" {
                            cur_row_is_header = true;
                        }
                        text_buf.clear();
                        spans.clear();
                    }
                }
                "img" => {
                    if let Some(src) = extract_attr(attrs, "src") {
                        flush_paragraph(&mut blocks, &mut text_buf, &mut spans);
                        let alt = extract_attr(attrs, "alt").unwrap_or_default();
                        let resolved_path = resolve_local_image(&src, base_dir);
                        blocks.push(MarkdownBlock::Image {
                            alt,
                            src,
                            resolved_path,
                        });
                    }
                }
                "b" | "strong" => {
                    if is_closing {
                        bold_depth = bold_depth.saturating_sub(1);
                    } else {
                        bold_depth += 1;
                    }
                }
                "i" | "em" => {
                    if is_closing {
                        italic_depth = italic_depth.saturating_sub(1);
                    } else {
                        italic_depth += 1;
                    }
                }
                "code" | "kbd" => {
                    if is_closing {
                        code_depth = code_depth.saturating_sub(1);
                    } else {
                        code_depth += 1;
                    }
                }
                "s" | "del" | "strike" => {
                    if is_closing {
                        strike_depth = strike_depth.saturating_sub(1);
                    } else {
                        strike_depth += 1;
                    }
                }
                "a" => {
                    if is_closing {
                        active_href = None;
                    } else {
                        active_href = extract_attr(attrs, "href");
                    }
                }
                _ => {}
            }
        } else {
            let next_tag = html[i..].find('<').map(|o| i + o).unwrap_or(html.len());
            let raw_text = &html[i..next_tag];
            i = next_tag;

            if skip_depth > 0 {
                continue;
            }
            if in_title {
                title_buf.push_str(&decode_html_entities(raw_text));
                continue;
            }
            if in_pre {
                pre_buf.push_str(raw_text);
                continue;
            }

            let decoded = decode_html_entities(raw_text);
            let normalized = collapse_inline_ws(&decoded);
            if normalized.is_empty() {
                continue;
            }
            text_buf.push_str(&normalized);

            if heading_level.is_none() && !in_cell {
                let span = if let Some(url) = &active_href {
                    InlineSpan::Link {
                        text: normalized,
                        url: url.clone(),
                    }
                } else if code_depth > 0 {
                    InlineSpan::Code { text: normalized }
                } else if strike_depth > 0 {
                    InlineSpan::Strike { text: normalized }
                } else if bold_depth > 0 && italic_depth > 0 {
                    InlineSpan::BoldItalic { text: normalized }
                } else if bold_depth > 0 {
                    InlineSpan::Bold { text: normalized }
                } else if italic_depth > 0 {
                    InlineSpan::Italic { text: normalized }
                } else {
                    InlineSpan::Plain { text: normalized }
                };
                spans.push(span);
            }
        }
    }

    flush_paragraph(&mut blocks, &mut text_buf, &mut spans);
    Ok((page_title, blocks))
}

fn resolve_local_image(src: &str, base_dir: Option<&Path>) -> Option<String> {
    let trimmed = src.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("data:")
    {
        return None;
    }
    let clean = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
    let candidate = if Path::new(clean).is_absolute() {
        PathBuf::from(clean)
    } else {
        base_dir?.join(clean)
    };
    if candidate.is_file() {
        Some(candidate.to_string_lossy().into_owned())
    } else {
        None
    }
}

fn extract_attr(attrs: &str, name: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let needle = format!("{name}=");
    let pos = lower.find(&needle)?;
    let rest = attrs[pos + needle.len()..].trim_start();
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let end = rest[1..].find(quote)?;
        Some(decode_html_entities(&rest[1..1 + end]))
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>')
            .unwrap_or(rest.len());
        Some(decode_html_entities(&rest[..end]))
    }
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn collapse_inline_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    if out.trim().is_empty() {
        String::new()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_html_headings_links_lists_and_tables() {
        let html = r#"
<!DOCTYPE html>
<html>
<head><title>Hello Glimpse</title><style>body { color: red; }</style></head>
<body>
  <h1>Welcome</h1>
  <p>Visit <a href="https://example.com"><strong>Glimpse</strong></a> with <code>Rust</code>.</p>
  <ul><li>Fast</li><li>Modular</li></ul>
  <table><tr><th>Key</th><th>Val</th></tr><tr><td>A</td><td>1</td></tr></table>
</body>
</html>
"#;
        let (title, blocks) = parse_html_to_blocks(html, None, &CancelToken::new()).unwrap();
        assert_eq!(title.as_deref(), Some("Hello Glimpse"));
        assert!(
            blocks.iter().any(
                |b| matches!(b, MarkdownBlock::Heading { level: 1, text } if text == "Welcome")
            )
        );
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Table { headers, rows } if headers == &["Key", "Val"] && rows.len() == 1
        )));
    }

    #[test]
    fn parses_url_internet_shortcut() {
        let dir = std::env::temp_dir().join(format!("glimpse-url-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("site.url");
        fs::write(
            &path,
            "[InternetShortcut]\nURL=https://github.com/RainVice/glimpse\n",
        )
        .unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let doc = HtmlDecoder.decode(&probe, &CancelToken::new()).unwrap();
        match doc.body {
            PreviewBody::Html { link_url, .. } => {
                assert_eq!(
                    link_url.as_deref(),
                    Some("https://github.com/RainVice/glimpse")
                );
            }
            other => panic!("expected Html body, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }
}
