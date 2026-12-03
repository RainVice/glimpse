use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};
use glimpse_core::{
    CancelToken, Decoder, FileProbe, InlineSpan, MarkdownBlock, PreviewAction, PreviewBody,
    PreviewDocument, PropertyItem, format_bytes,
};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

const MAX_MARKDOWN_BYTES: usize = 512 * 1024;
const MAX_BLOCKS: usize = 500;

pub struct MarkdownDecoder;

impl Decoder for MarkdownDecoder {
    fn id(&self) -> &'static str {
        "builtin.markdown"
    }

    fn priority(&self) -> i32 {
        55
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        if probe.is_dir {
            return false;
        }
        matches!(
            probe.extension.as_deref(),
            Some("md" | "markdown" | "mdown" | "mkd" | "mdx")
        )
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        if cancel.is_cancelled() {
            bail!("markdown decode cancelled");
        }
        let mut raw_bytes = Vec::new();
        let mut truncated = false;
        if probe.file_size > 0 {
            let mut file = File::open(&probe.path)?;
            let to_read = usize::try_from(probe.file_size.min(MAX_MARKDOWN_BYTES as u64))
                .unwrap_or(MAX_MARKDOWN_BYTES);
            truncated = probe.file_size > to_read as u64;
            raw_bytes.resize(to_read, 0);
            let n = file.read(&mut raw_bytes)?;
            raw_bytes.truncate(n);
        }

        let raw_markdown = String::from_utf8_lossy(&raw_bytes).into_owned();
        let base_dir = probe.path.parent();
        let blocks = parse_markdown_blocks(&raw_markdown, base_dir, cancel)?;
        let source_highlighted_lines =
            crate::text::highlight_source(&raw_markdown, Some("md"), &probe.file_name, cancel)
                .ok()
                .flatten();
        let headings = blocks
            .iter()
            .filter(|b| matches!(b, MarkdownBlock::Heading { .. }))
            .count();

        let subtitle = Some(format!(
            "Markdown · {} · {} blocks",
            format_bytes(probe.file_size),
            blocks.len()
        ));

        let properties = vec![
            PropertyItem::new("Type", "Markdown"),
            PropertyItem::new("Size", format_bytes(probe.file_size)),
            PropertyItem::new("Headings", headings.to_string()),
            PropertyItem::new("Blocks", blocks.len().to_string()),
        ];

        Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle,
            decoder_id: self.id().to_string(),
            body: PreviewBody::Markdown {
                blocks,
                raw_markdown,
                source_highlighted_lines,
                truncated,
            },
            properties,
            actions: vec![PreviewAction::new("copy_text", "Copy Markdown").with_shortcut("Ctrl+C")],
        })
    }
}

fn push_inline_span(spans: &mut Vec<InlineSpan>, span: InlineSpan) {
    if span.text().is_empty() {
        return;
    }
    if let (Some(InlineSpan::Plain { text: prev }), InlineSpan::Plain { text: next }) =
        (spans.last_mut(), &span)
    {
        prev.push_str(next);
        return;
    }
    spans.push(span);
}

fn has_non_empty_spans(spans: &[InlineSpan]) -> bool {
    spans.iter().any(|s| !s.text().trim().is_empty())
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

/// Extracts all HTML `<img ... src="..." alt="..." ...>` tags from raw HTML fragments
/// embedded in Markdown (widely used in GitHub READMEs).
fn extract_html_images(html: &str, base_dir: Option<&Path>) -> Vec<MarkdownBlock> {
    let mut out = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0usize;

    while let Some(rel) = lower[cursor..].find("<img") {
        let tag_start = cursor + rel;
        let after_tag = tag_start + 4;
        if after_tag < lower.len()
            && !lower.as_bytes()[after_tag].is_ascii_whitespace()
            && lower.as_bytes()[after_tag] != b'/'
            && lower.as_bytes()[after_tag] != b'>'
        {
            cursor = after_tag;
            continue;
        }
        let Some(rel_end) = html[after_tag..].find('>') else {
            break;
        };
        let attrs = &html[after_tag..after_tag + rel_end];
        cursor = after_tag + rel_end + 1;

        if let Some(src) = extract_html_attr(attrs, "src") {
            let alt = extract_html_attr(attrs, "alt").unwrap_or_default();
            let resolved_path = resolve_local_image(&src, base_dir);
            out.push(MarkdownBlock::Image {
                alt,
                src,
                resolved_path,
            });
        }
    }
    out
}

fn extract_html_attr(attrs: &str, name: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let needle = format!("{name}=");
    let pos = lower.find(&needle)?;
    let rest = attrs[pos + needle.len()..].trim_start();
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let end = rest[1..].find(quote)?;
        Some(
            rest[1..1 + end]
                .replace("&amp;", "&")
                .replace("&quot;", "\"")
                .replace("&#39;", "'"),
        )
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(rest.len());
        Some(rest[..end].replace("&amp;", "&"))
    }
}

fn parse_markdown_blocks(
    input: &str,
    base_dir: Option<&Path>,
    cancel: &CancelToken,
) -> Result<Vec<MarkdownBlock>> {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(input, options);
    let mut blocks = Vec::new();

    let mut heading_level: Option<u8> = None;
    let mut in_paragraph = false;
    let mut in_blockquote = false;
    let mut in_code_block: Option<Option<String>> = None;
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut in_list_item = false;
    let mut list_item_checked: Option<bool> = None;

    let mut in_table = false;
    let mut in_table_head = false;
    let mut table_headers: Vec<String> = Vec::new();
    let mut table_rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();

    // Rich inline state
    let mut strong_depth = 0usize;
    let mut emphasis_depth = 0usize;
    let mut strike_depth = 0usize;
    let mut active_link: Option<String> = None;
    let mut active_image: Option<(String, String)> = None;

    let mut buf = String::new();
    let mut spans: Vec<InlineSpan> = Vec::new();

    for event in parser {
        if cancel.is_cancelled() {
            bail!("markdown parse cancelled");
        }
        if blocks.len() >= MAX_BLOCKS {
            break;
        }

        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    buf.clear();
                    spans.clear();
                    heading_level = Some(heading_to_u8(level));
                }
                Tag::Paragraph => {
                    if !in_list_item && !in_blockquote {
                        buf.clear();
                        spans.clear();
                        in_paragraph = true;
                    }
                }
                Tag::BlockQuote(_) => {
                    buf.clear();
                    spans.clear();
                    in_blockquote = true;
                }
                Tag::CodeBlock(kind) => {
                    // If a code block starts inside a list item or blockquote, flush any preceding text first.
                    if in_list_item && has_non_empty_spans(&spans) {
                        let (ordered, index) = match list_stack.last_mut() {
                            Some(Some(n)) => {
                                let cur = *n;
                                *n += 1;
                                (true, Some(cur))
                            }
                            _ => (false, None),
                        };
                        blocks.push(MarkdownBlock::ListItem {
                            ordered,
                            index,
                            checked: list_item_checked.take(),
                            spans: std::mem::take(&mut spans),
                        });
                    }
                    buf.clear();
                    spans.clear();
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => {
                            let token = info
                                .trim()
                                .split(|c: char| c.is_whitespace() || c == ',' || c == '{')
                                .next()
                                .unwrap_or("")
                                .trim_start_matches('.')
                                .to_string();
                            if token.is_empty() { None } else { Some(token) }
                        }
                        CodeBlockKind::Indented => None,
                    };
                    in_code_block = Some(lang);
                }
                Tag::List(start) => {
                    list_stack.push(start);
                }
                Tag::Item => {
                    buf.clear();
                    spans.clear();
                    in_list_item = true;
                    list_item_checked = None;
                }
                Tag::Table(_) => {
                    in_table = true;
                    table_headers.clear();
                    table_rows.clear();
                }
                Tag::TableHead => {
                    in_table_head = true;
                    current_row.clear();
                }
                Tag::TableRow => {
                    current_row.clear();
                }
                Tag::TableCell => {
                    buf.clear();
                    spans.clear();
                }
                Tag::Strong => strong_depth += 1,
                Tag::Emphasis => emphasis_depth += 1,
                Tag::Strikethrough => strike_depth += 1,
                Tag::Link { dest_url, .. } => {
                    active_link = Some(dest_url.to_string());
                }
                Tag::Image { dest_url, .. } => {
                    active_image = Some((dest_url.to_string(), String::new()));
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Heading(_) => {
                    if let Some(level) = heading_level.take() {
                        let text = buf.trim().to_string();
                        if !text.is_empty() {
                            blocks.push(MarkdownBlock::Heading { level, text });
                        }
                    }
                    buf.clear();
                    spans.clear();
                }
                TagEnd::Paragraph => {
                    if in_paragraph {
                        in_paragraph = false;
                        if has_non_empty_spans(&spans) {
                            blocks.push(MarkdownBlock::Paragraph {
                                spans: std::mem::take(&mut spans),
                            });
                        }
                        buf.clear();
                        spans.clear();
                    }
                }
                TagEnd::BlockQuote(_) => {
                    in_blockquote = false;
                    if has_non_empty_spans(&spans) {
                        blocks.push(MarkdownBlock::BlockQuote {
                            spans: std::mem::take(&mut spans),
                        });
                    }
                    buf.clear();
                    spans.clear();
                }
                TagEnd::CodeBlock => {
                    if let Some(language) = in_code_block.take() {
                        let code = buf.trim_end_matches('\n').to_string();
                        let highlighted_lines = language.as_deref().and_then(|lang| {
                            crate::text::highlight_source(&code, Some(lang), "", cancel)
                                .ok()
                                .flatten()
                        });
                        blocks.push(MarkdownBlock::CodeBlock {
                            language,
                            code,
                            highlighted_lines,
                        });
                    }
                    buf.clear();
                    spans.clear();
                }
                TagEnd::List(_) => {
                    list_stack.pop();
                }
                TagEnd::Item => {
                    in_list_item = false;
                    if has_non_empty_spans(&spans) {
                        let (ordered, index) = match list_stack.last_mut() {
                            Some(Some(n)) => {
                                let cur = *n;
                                *n += 1;
                                (true, Some(cur))
                            }
                            _ => (false, None),
                        };
                        blocks.push(MarkdownBlock::ListItem {
                            ordered,
                            index,
                            checked: list_item_checked.take(),
                            spans: std::mem::take(&mut spans),
                        });
                    }
                    buf.clear();
                    spans.clear();
                }
                TagEnd::TableCell => {
                    current_row.push(buf.trim().to_string());
                    buf.clear();
                    spans.clear();
                }
                TagEnd::TableHead => {
                    in_table_head = false;
                    table_headers = std::mem::take(&mut current_row);
                }
                TagEnd::TableRow => {
                    if !in_table_head {
                        table_rows.push(std::mem::take(&mut current_row));
                    }
                }
                TagEnd::Table => {
                    in_table = false;
                    blocks.push(MarkdownBlock::Table {
                        headers: std::mem::take(&mut table_headers),
                        rows: std::mem::take(&mut table_rows),
                    });
                }
                TagEnd::Strong => strong_depth = strong_depth.saturating_sub(1),
                TagEnd::Emphasis => emphasis_depth = emphasis_depth.saturating_sub(1),
                TagEnd::Strikethrough => strike_depth = strike_depth.saturating_sub(1),
                TagEnd::Link => active_link = None,
                TagEnd::Image => {
                    if let Some((src, alt)) = active_image.take() {
                        let resolved_path = resolve_local_image(&src, base_dir);
                        blocks.push(MarkdownBlock::Image {
                            alt,
                            src,
                            resolved_path,
                        });
                    }
                }
                _ => {}
            },
            Event::Text(t) => {
                if let Some((_, alt)) = active_image.as_mut() {
                    alt.push_str(&t);
                    continue;
                }
                buf.push_str(&t);
                if in_code_block.is_none() && !in_table && heading_level.is_none() {
                    let s = t.to_string();
                    let span = if let Some(url) = &active_link {
                        InlineSpan::Link {
                            text: s,
                            url: url.clone(),
                        }
                    } else if strike_depth > 0 {
                        InlineSpan::Strike { text: s }
                    } else if strong_depth > 0 && emphasis_depth > 0 {
                        InlineSpan::BoldItalic { text: s }
                    } else if strong_depth > 0 {
                        InlineSpan::Bold { text: s }
                    } else if emphasis_depth > 0 {
                        InlineSpan::Italic { text: s }
                    } else {
                        InlineSpan::Plain { text: s }
                    };
                    push_inline_span(&mut spans, span);
                }
            }
            Event::Code(c) => {
                buf.push('`');
                buf.push_str(&c);
                buf.push('`');
                if in_code_block.is_none() && !in_table && heading_level.is_none() {
                    push_inline_span(
                        &mut spans,
                        InlineSpan::Code {
                            text: c.to_string(),
                        },
                    );
                }
            }
            Event::Html(raw) | Event::InlineHtml(raw) => {
                if in_code_block.is_some() {
                    buf.push_str(&raw);
                } else {
                    let imgs = extract_html_images(&raw, base_dir);
                    if !imgs.is_empty() {
                        if in_paragraph && has_non_empty_spans(&spans) {
                            blocks.push(MarkdownBlock::Paragraph {
                                spans: std::mem::take(&mut spans),
                            });
                            buf.clear();
                        }
                        blocks.extend(imgs);
                    } else if raw.trim().eq_ignore_ascii_case("<br>")
                        || raw.trim().eq_ignore_ascii_case("<br/>")
                        || raw.trim().eq_ignore_ascii_case("<br />")
                    {
                        buf.push('\n');
                        if heading_level.is_none() && !in_table {
                            push_inline_span(&mut spans, InlineSpan::Plain { text: "\n".into() });
                        }
                    }
                }
            }
            Event::SoftBreak => {
                if !in_table {
                    buf.push(' ');
                    if in_code_block.is_none() && heading_level.is_none() {
                        push_inline_span(&mut spans, InlineSpan::Plain { text: " ".into() });
                    }
                }
            }
            Event::HardBreak => {
                buf.push('\n');
                if in_code_block.is_none() && !in_table && heading_level.is_none() {
                    push_inline_span(&mut spans, InlineSpan::Plain { text: "\n".into() });
                }
            }
            Event::Rule => blocks.push(MarkdownBlock::Rule),
            Event::TaskListMarker(checked) => {
                list_item_checked = Some(checked);
            }
            _ => {}
        }
    }

    Ok(blocks)
}

const fn heading_to_u8(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_inline_spans_code_lists_images_and_gfm_tables() {
        let md = r#"
# Glimpse Architecture

Fast **GPUI** previewer with `inline code` and [GitHub](https://github.com/RainVice/glimpse).

![Diagram](diagram.png)

<p align="center"><img src="https://example.com/banner.png" alt="Hero Banner" width="600"/></p>

- [x] Instant preview
- [ ] Plugin marketplace

```rust,no_run
fn main() {}
```

```powershell
Get-ChildItem -Path C:\Temp
```

```typescript
const count: number = 42;
```

| Crate | Role |
| --- | --- |
| glimpse-core | IR & cache |
"#;
        let blocks = parse_markdown_blocks(md, None, &CancelToken::new()).unwrap();
        assert!(
            blocks
                .iter()
                .any(|b| matches!(b, MarkdownBlock::Heading { level: 1, text } if text == "Glimpse Architecture"))
        );
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Paragraph { spans }
                if spans.iter().any(|s| matches!(s, InlineSpan::Bold { .. }))
                    && spans.iter().any(|s| matches!(s, InlineSpan::Link { .. }))
        )));
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Image { src, alt, .. } if src == "diagram.png" && alt == "Diagram"
        )));
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Image { src, alt, .. }
                if src == "https://example.com/banner.png" && alt == "Hero Banner"
        )));
        // All three fenced blocks (rust,no_run + powershell + typescript) must be syntax-highlighted!
        let highlighted_code_blocks = blocks
            .iter()
            .filter(|b| {
                matches!(
                    b,
                    MarkdownBlock::CodeBlock {
                        highlighted_lines: Some(lines),
                        ..
                    } if !lines.is_empty()
                )
            })
            .count();
        assert_eq!(highlighted_code_blocks, 3);
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Table { headers, rows }
                if headers == &["Crate", "Role"] && rows.len() == 1
        )));
    }
}
