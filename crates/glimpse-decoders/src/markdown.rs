use std::{fs::File, io::Read};

use anyhow::{Result, bail};
use glimpse_core::{
    CancelToken, Decoder, FileProbe, MarkdownBlock, PreviewAction, PreviewBody, PreviewDocument,
    PropertyItem, format_bytes,
};
use pulldown_cmark::{CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

const MAX_MARKDOWN_BYTES: usize = 512 * 1024;
const MAX_BLOCKS: usize = 400;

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
        let blocks = parse_markdown_blocks(&raw_markdown, cancel)?;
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
            actions: vec![PreviewAction {
                id: "copy_text".to_string(),
                label: "Copy Markdown".to_string(),
                shortcut_hint: Some("Ctrl+C".to_string()),
            }],
        })
    }
}

fn parse_markdown_blocks(input: &str, cancel: &CancelToken) -> Result<Vec<MarkdownBlock>> {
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

    let mut buf = String::new();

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
                    heading_level = Some(heading_to_u8(level));
                }
                Tag::Paragraph => {
                    if !in_list_item && !in_blockquote {
                        buf.clear();
                        in_paragraph = true;
                    }
                }
                Tag::BlockQuote(_) => {
                    buf.clear();
                    in_blockquote = true;
                }
                Tag::CodeBlock(kind) => {
                    buf.clear();
                    let lang = match kind {
                        CodeBlockKind::Fenced(info) => {
                            let s = info.split_whitespace().next().unwrap_or("").to_string();
                            if s.is_empty() { None } else { Some(s) }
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
                }
                TagEnd::Paragraph => {
                    if in_paragraph {
                        in_paragraph = false;
                        let text = buf.trim().to_string();
                        if !text.is_empty() {
                            blocks.push(MarkdownBlock::Paragraph { text });
                        }
                        buf.clear();
                    }
                }
                TagEnd::BlockQuote(_) => {
                    in_blockquote = false;
                    let text = buf.trim().to_string();
                    if !text.is_empty() {
                        blocks.push(MarkdownBlock::BlockQuote { text });
                    }
                    buf.clear();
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
                }
                TagEnd::List(_) => {
                    list_stack.pop();
                }
                TagEnd::Item => {
                    in_list_item = false;
                    let (ordered, index) = match list_stack.last_mut() {
                        Some(Some(n)) => {
                            let cur = *n;
                            *n += 1;
                            (true, Some(cur))
                        }
                        _ => (false, None),
                    };
                    let text = buf.trim().to_string();
                    if !text.is_empty() {
                        blocks.push(MarkdownBlock::ListItem {
                            ordered,
                            index,
                            checked: list_item_checked.take(),
                            text,
                        });
                    }
                    buf.clear();
                }
                TagEnd::TableCell => {
                    current_row.push(buf.trim().to_string());
                    buf.clear();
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
                _ => {}
            },
            Event::Text(t) => buf.push_str(&t),
            Event::Code(c) => {
                buf.push('`');
                buf.push_str(&c);
                buf.push('`');
            }
            Event::SoftBreak => {
                if !in_table {
                    buf.push(' ');
                }
            }
            Event::HardBreak => buf.push('\n'),
            Event::Rule => blocks.push(MarkdownBlock::Rule),
            Event::TaskListMarker(checked) => {
                list_item_checked = Some(checked);
            }
            _ => {}
        }
    }

    Ok(blocks)
}

fn heading_to_u8(level: HeadingLevel) -> u8 {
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
    fn parses_headings_code_lists_and_gfm_tables() {
        let md = r#"# Glimpse

Hello **world**!

- [x] Done task
- [ ] Pending task

```rust
fn hi() {}
```

| Name | Speed |
| ---- | ----- |
| Rust | Fast  |
"#;
        let blocks = parse_markdown_blocks(md, &CancelToken::new()).unwrap();
        assert!(matches!(
            &blocks[0],
            MarkdownBlock::Heading { level: 1, text } if text == "Glimpse"
        ));
        assert!(blocks.iter().any(
            |b| matches!(b, MarkdownBlock::CodeBlock { language: Some(l), .. } if l == "rust")
        ));
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::ListItem {
                checked: Some(true),
                ..
            }
        )));
        assert!(blocks.iter().any(|b| matches!(
            b,
            MarkdownBlock::Table { headers, rows } if headers == &["Name", "Speed"] && rows.len() == 1
        )));
    }
}
