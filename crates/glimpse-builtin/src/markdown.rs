//! Built-in Markdown previewer (`pulldown-cmark` -> native GPUI `RichText` / `RichTable` /
//! syntax-highlighted code blocks + clickable heading TOC sidebar + Preview/Source toggle).

use anyhow::Result;
use glimpse_core::{
    CancelToken, DefaultCopy, Direction, EventTarget, FileProbe, HeaderItem, HighlightRequest,
    HostEffect, IconToken, InlineSpan, ListItem, PluginView, RenderContext, SegmentOption,
    SidebarSlot, StatusItem, SurfaceStyle, TableAlignment, TextSize, TextWeight, UiNode, UiTone,
    cap, format_bytes,
};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};

use crate::{
    BuiltinDispatchOutcome, ExternalHighlightFn, highlight_with_fallback, read_bounded,
    text::{decode_text_bytes, slice_first_lines},
};

pub const PLUGIN_ID: &str = "builtin.markdown";
const MAX_MD_BYTES: usize = 4 * 1024 * 1024;
const MD_LIST_ID: &str = "builtin-md-doc";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct MdSession {
    #[serde(default)]
    source_mode: bool,
}

pub fn supports_ext(ext: &str) -> bool {
    matches!(ext, "md" | "markdown" | "mdown" | "mkd" | "mdx")
}

pub fn open(
    probe: &FileProbe,
    ctx: &RenderContext,
    cancel: &CancelToken,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> Result<PluginView> {
    render_md(probe, &MdSession::default(), ctx, cancel, external_hl)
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
    let mut session: MdSession = session_state
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    if event_id == "set_mode" {
        session.source_mode = payload == Some("source");
    }
    let view = render_md(probe, &session, ctx, cancel, external_hl)?;
    Ok(BuiltinDispatchOutcome::View(Box::new(view)))
}

fn render_md(
    probe: &FileProbe,
    session: &MdSession,
    ctx: &RenderContext,
    cancel: &CancelToken,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> Result<PluginView> {
    let locale = crate::locale_of(ctx);
    let (bytes, truncated) = read_bounded(&probe.path, MAX_MD_BYTES)?;
    if cancel.is_cancelled() {
        anyhow::bail!("cancelled");
    }
    let (md_text, encoding) = decode_text_bytes(&bytes);

    let mode_seg = HeaderItem::Segmented {
        id: "md-mode".into(),
        selected: if session.source_mode {
            "source".into()
        } else {
            "preview".into()
        },
        options: vec![
            SegmentOption {
                value: "preview".into(),
                label: locale.tr("预览", "預覽", "プレビュー", "Preview").into(),
                icon: Some(IconToken::Eye),
                tooltip: None,
                action: EventTarget::plugin_with("set_mode", "preview"),
            },
            SegmentOption {
                value: "source".into(),
                label: locale.tr("源码", "原始碼", "ソース", "Source").into(),
                icon: Some(IconToken::Code),
                tooltip: None,
                action: EventTarget::plugin_with("set_mode", "source"),
            },
        ],
    };

    if session.source_mode {
        let head = slice_first_lines(&md_text, 150);
        let hl = highlight_with_fallback(
            &HighlightRequest {
                content: head.to_string(),
                language_hint: Some("markdown".into()),
                file_name: probe.file_name.clone(),
                left_context: None,
                max_lines: Some(150),
                dark_mode: ctx.dark_mode,
            },
            external_hl,
        );
        let body = UiNode::VirtualText {
            id: "builtin-md-src".into(),
            content: md_text.clone(),
            language: Some("Markdown".into()),
            file_name: probe.file_name.clone(),
            highlighted_lines: Some(hl.lines),
            show_line_numbers: true,
            allow_word_wrap: true,
            allow_minimap: true,
            highlight_capability: Some(cap::TEXT_HIGHLIGHT.to_string()),
        };
        let mut view = PluginView::new(PLUGIN_ID, &probe.file_name, body);
        view.title_icon = Some(IconToken::BookOpen);
        view.subtitle = Some(format_bytes(probe.file_size));
        view.session_state = serde_json::to_string(session).ok();
        view.header_items.push(mode_seg);
        view.default_copy = Some(DefaultCopy::Text {
            text: md_text,
            toast: None,
        });
        view.status_items.push(StatusItem::left(
            "md",
            locale.tr(
                "Markdown 源码",
                "Markdown 原始碼",
                "Markdown ソース",
                "Markdown Source",
            ),
        ));
        view.status_items.push(StatusItem::right("enc", encoding));
        return Ok(view);
    }

    let (items, headings) = parse_markdown_blocks(&md_text, ctx.dark_mode, external_hl);
    let body = UiNode::VirtualList {
        id: MD_LIST_ID.into(),
        items,
        fixed_item_height: None,
        empty_message: Some(
            locale
                .tr(
                    "空白 Markdown 文档",
                    "空白 Markdown 文件",
                    "空の Markdown ドキュメント",
                    "Empty Markdown document",
                )
                .into(),
        ),
        max_content_width: Some(820.0),
        padding_x: Some(32.0),
        padding_y: Some(24.0),
        item_gap: Some(8.0),
    };

    let mut view = PluginView::new(PLUGIN_ID, &probe.file_name, body);
    view.title_icon = Some(IconToken::BookOpen);
    view.subtitle = Some(format_bytes(probe.file_size));
    view.session_state = serde_json::to_string(session).ok();
    view.header_items.push(mode_seg);
    view.default_copy = Some(DefaultCopy::Text {
        text: md_text,
        toast: None,
    });

    if !headings.is_empty() {
        let toc_items: Vec<ListItem> = headings
            .iter()
            .enumerate()
            .map(|(idx, (level, title, block_idx))| ListItem {
                id: format!("toc-{idx}"),
                depth: level.saturating_sub(1),
                selected: false,
                searchable_text: title.clone(),
                on_click: Some(EventTarget::host(HostEffect::ScrollListTo {
                    list_id: MD_LIST_ID.into(),
                    index: *block_idx,
                })),
                content: UiNode::Text {
                    text: title.clone(),
                    size: TextSize::Xs,
                    weight: if *level <= 2 {
                        TextWeight::Medium
                    } else {
                        TextWeight::Normal
                    },
                    tone: if *level == 1 {
                        UiTone::Default
                    } else {
                        UiTone::Muted
                    },
                    monospace: false,
                    font_family: None,
                    selectable: false,
                    truncate: true,
                },
            })
            .collect();
        view.left_sidebar = Some(SidebarSlot {
            id: "builtin-md-toc".into(),
            title: Some(locale.tr("目录", "目錄", "目次", "Contents").into()),
            default_width: 220.0,
            min_width: 160.0,
            max_width: 340.0,
            default_open: headings.len() >= 2,
            body: Box::new(UiNode::VirtualList {
                id: "builtin-md-toc-list".into(),
                items: toc_items,
                fixed_item_height: Some(26.0),
                empty_message: None,
                max_content_width: None,
                padding_x: Some(6.0),
                padding_y: Some(6.0),
                item_gap: Some(1.0),
            }),
        });
    }

    view.status_items.push(StatusItem::left("md", "Markdown"));
    if !headings.is_empty() {
        view.status_items.push(StatusItem::left(
            "toc-count",
            format!(
                "{} {}",
                headings.len(),
                locale.tr("个标题", "個標題", "見出し", "headings")
            ),
        ));
    }
    view.status_items.push(StatusItem::right("enc", encoding));
    if truncated {
        let mut st = StatusItem::left(
            "trunc",
            locale.tr("已截断", "已截斷", "省略あり", "Truncated"),
        );
        st.tone = UiTone::Warning;
        view.status_items.push(st);
    }

    Ok(view)
}

fn parse_markdown_blocks(
    md: &str,
    dark_mode: bool,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> (Vec<ListItem>, Vec<(u8, String, usize)>) {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_TABLES);
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(md, opts);

    let mut items: Vec<ListItem> = Vec::new();
    let mut headings: Vec<(u8, String, usize)> = Vec::new();

    let mut spans: Vec<InlineSpan> = Vec::new();
    let mut plain_buf = String::new();
    let mut bold = false;
    let mut italic = false;
    let mut strike = false;
    let mut link_url: Option<String> = None;
    let mut heading_lvl: Option<u8> = None;
    let mut quote_depth: u8 = 0;
    let mut list_stack: Vec<Option<u64>> = Vec::new();
    let mut task_checked: Option<bool> = None;

    let mut in_code_block = false;
    let mut code_lang = String::new();
    let mut code_buf = String::new();

    let mut in_table = false;
    let mut in_table_head = false;
    let mut table_aligns: Vec<TableAlignment> = Vec::new();
    let mut table_headers: Vec<Vec<InlineSpan>> = Vec::new();
    let mut table_rows: Vec<Vec<Vec<InlineSpan>>> = Vec::new();
    let mut cur_row: Vec<Vec<InlineSpan>> = Vec::new();

    let flush_rich = |items: &mut Vec<ListItem>,
                      spans: &mut Vec<InlineSpan>,
                      plain_buf: &mut String,
                      size: TextSize,
                      quote_bar: bool,
                      indent: u8,
                      prefix: Option<String>,
                      checked: Option<bool>,
                      margin_top: f32,
                      bottom_divider: bool| {
        if spans.is_empty() {
            return;
        }
        let idx = items.len();
        items.push(ListItem {
            id: format!("md-b-{idx}"),
            depth: 0,
            selected: false,
            searchable_text: std::mem::take(plain_buf),
            on_click: None,
            content: UiNode::RichText {
                spans: std::mem::take(spans),
                size,
                quote_bar,
                indent_level: indent,
                prefix,
                checked,
                monospace: false,
                margin_top,
                margin_bottom: 4.0,
                line_height: Some(1.64),
                bottom_divider,
            },
        });
    };

    for ev in parser {
        match ev {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    heading_lvl = Some(match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        HeadingLevel::H4 => 4,
                        HeadingLevel::H5 => 5,
                        HeadingLevel::H6 => 6,
                    });
                }
                Tag::BlockQuote(_) => quote_depth = quote_depth.saturating_add(1),
                Tag::List(start) => list_stack.push(start),
                Tag::Item => {
                    task_checked = None;
                }
                Tag::CodeBlock(kind) => {
                    in_code_block = true;
                    code_buf.clear();
                    code_lang = match kind {
                        CodeBlockKind::Fenced(l) => {
                            l.split_whitespace().next().unwrap_or("").to_string()
                        }
                        CodeBlockKind::Indented => String::new(),
                    };
                }
                Tag::Table(aligns) => {
                    in_table = true;
                    table_headers.clear();
                    table_rows.clear();
                    table_aligns = aligns
                        .into_iter()
                        .map(|a| match a {
                            Alignment::Center => TableAlignment::Center,
                            Alignment::Right => TableAlignment::Right,
                            _ => TableAlignment::Left,
                        })
                        .collect();
                }
                Tag::TableHead => {
                    in_table_head = true;
                    cur_row.clear();
                }
                Tag::TableRow => cur_row.clear(),
                Tag::TableCell => {
                    spans.clear();
                    plain_buf.clear();
                }
                Tag::Strong => bold = true,
                Tag::Emphasis => italic = true,
                Tag::Strikethrough => strike = true,
                Tag::Link { dest_url, .. } => link_url = Some(dest_url.to_string()),
                _ => {}
            },
            Event::End(end) => match end {
                TagEnd::Heading(_) => {
                    let lvl = heading_lvl.take().unwrap_or(2);
                    let title = plain_buf.trim().to_string();
                    let block_idx = items.len();
                    if !title.is_empty() {
                        headings.push((lvl, title, block_idx));
                    }
                    let sz = match lvl {
                        1 => TextSize::Xl,
                        2 => TextSize::Lg,
                        _ => TextSize::Md,
                    };
                    flush_rich(
                        &mut items,
                        &mut spans,
                        &mut plain_buf,
                        sz,
                        quote_depth > 0,
                        0,
                        None,
                        None,
                        if lvl <= 2 { 14.0 } else { 8.0 },
                        lvl <= 2,
                    );
                }
                TagEnd::Paragraph => {
                    if !in_table {
                        let indent = list_stack.len().saturating_sub(1) as u8;
                        let prefix = list_stack.last_mut().map(|ord| {
                            if let Some(n) = ord {
                                let cur = *n;
                                *n += 1;
                                format!("{cur}.")
                            } else {
                                "•".to_string()
                            }
                        });
                        flush_rich(
                            &mut items,
                            &mut spans,
                            &mut plain_buf,
                            TextSize::Md,
                            quote_depth > 0,
                            indent,
                            if task_checked.is_some() { None } else { prefix },
                            task_checked.take(),
                            0.0,
                            false,
                        );
                    }
                }
                TagEnd::Item => {
                    let indent = list_stack.len().saturating_sub(1) as u8;
                    let prefix = list_stack.last_mut().map(|ord| {
                        if let Some(n) = ord {
                            let cur = *n;
                            *n += 1;
                            format!("{cur}.")
                        } else {
                            "•".to_string()
                        }
                    });
                    flush_rich(
                        &mut items,
                        &mut spans,
                        &mut plain_buf,
                        TextSize::Md,
                        quote_depth > 0,
                        indent,
                        if task_checked.is_some() { None } else { prefix },
                        task_checked.take(),
                        0.0,
                        false,
                    );
                }
                TagEnd::List(_) => {
                    list_stack.pop();
                }
                TagEnd::BlockQuote(_) => quote_depth = quote_depth.saturating_sub(1),
                TagEnd::CodeBlock => {
                    in_code_block = false;
                    let code = code_buf.trim_end_matches('\n').to_string();
                    let hl = highlight_with_fallback(
                        &HighlightRequest {
                            content: code.clone(),
                            language_hint: (!code_lang.is_empty()).then(|| code_lang.clone()),
                            file_name: format!(
                                "snippet.{}",
                                if code_lang.is_empty() {
                                    "txt"
                                } else {
                                    &code_lang
                                }
                            ),
                            left_context: None,
                            max_lines: Some(400),
                            dark_mode,
                        },
                        external_hl,
                    );
                    let mut code_spans = Vec::new();
                    for (li, line) in hl.lines.into_iter().enumerate() {
                        if li > 0 {
                            code_spans.push(InlineSpan::Plain { text: "\n".into() });
                        }
                        for sp in line {
                            code_spans.push(InlineSpan::Colored {
                                text: sp.text,
                                rgb: sp.rgb,
                            });
                        }
                    }
                    let idx = items.len();
                    items.push(ListItem {
                        id: format!("md-code-{idx}"),
                        depth: 0,
                        selected: false,
                        searchable_text: code,
                        on_click: None,
                        content: UiNode::Stack {
                            direction: Direction::Column,
                            gap: 4.0,
                            padding: 12.0,
                            align: glimpse_core::Align::Stretch,
                            justify: glimpse_core::Justify::Start,
                            surface: SurfaceStyle::Code,
                            border: true,
                            rounded: true,
                            fill: false,
                            max_width: None,
                            children: vec![UiNode::RichText {
                                spans: code_spans,
                                size: TextSize::Sm,
                                quote_bar: false,
                                indent_level: 0,
                                prefix: None,
                                checked: None,
                                monospace: true,
                                margin_top: 0.0,
                                margin_bottom: 0.0,
                                line_height: Some(1.5),
                                bottom_divider: false,
                            }],
                        },
                    });
                }
                TagEnd::TableCell => {
                    cur_row.push(std::mem::take(&mut spans));
                    plain_buf.clear();
                }
                TagEnd::TableHead => {
                    in_table_head = false;
                    table_headers = std::mem::take(&mut cur_row);
                }
                TagEnd::TableRow => {
                    if !in_table_head {
                        table_rows.push(std::mem::take(&mut cur_row));
                    }
                }
                TagEnd::Table => {
                    in_table = false;
                    let idx = items.len();
                    let searchable = table_headers
                        .iter()
                        .chain(table_rows.iter().flatten())
                        .flat_map(|cell| cell.iter().map(InlineSpan::text))
                        .collect::<Vec<_>>()
                        .join(" ");
                    items.push(ListItem {
                        id: format!("md-tbl-{idx}"),
                        depth: 0,
                        selected: false,
                        searchable_text: searchable,
                        on_click: None,
                        content: UiNode::RichTable {
                            id: format!("md-rtbl-{idx}"),
                            headers: std::mem::take(&mut table_headers),
                            rows: std::mem::take(&mut table_rows),
                            alignments: std::mem::take(&mut table_aligns),
                            expandable: true,
                        },
                    });
                }
                TagEnd::Strong => bold = false,
                TagEnd::Emphasis => italic = false,
                TagEnd::Strikethrough => strike = false,
                TagEnd::Link => link_url = None,
                _ => {}
            },
            Event::Text(t) => {
                if in_code_block {
                    code_buf.push_str(&t);
                } else {
                    plain_buf.push_str(&t);
                    let text = t.to_string();
                    let span = if let Some(url) = &link_url {
                        InlineSpan::Link {
                            text,
                            url: url.clone(),
                        }
                    } else if strike {
                        InlineSpan::Strike { text }
                    } else if bold && italic {
                        InlineSpan::BoldItalic { text }
                    } else if bold {
                        InlineSpan::Bold { text }
                    } else if italic {
                        InlineSpan::Italic { text }
                    } else {
                        InlineSpan::Plain { text }
                    };
                    spans.push(span);
                }
            }
            Event::Code(c) => {
                plain_buf.push_str(&c);
                spans.push(InlineSpan::Code {
                    text: c.to_string(),
                });
            }
            Event::SoftBreak => {
                plain_buf.push(' ');
                spans.push(InlineSpan::Plain { text: " ".into() });
            }
            Event::HardBreak => {
                plain_buf.push('\n');
                spans.push(InlineSpan::Plain { text: "\n".into() });
            }
            Event::Rule => {
                let idx = items.len();
                items.push(ListItem {
                    id: format!("md-hr-{idx}"),
                    depth: 0,
                    selected: false,
                    searchable_text: String::new(),
                    on_click: None,
                    content: UiNode::Divider,
                });
            }
            Event::TaskListMarker(checked) => {
                task_checked = Some(checked);
            }
            _ => {}
        }
    }

    flush_rich(
        &mut items,
        &mut spans,
        &mut plain_buf,
        TextSize::Md,
        quote_depth > 0,
        0,
        None,
        None,
        0.0,
        false,
    );

    (items, headings)
}
