use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    ops::Range,
    rc::Rc,
    sync::Arc,
};

use glimpse_core::{
    InlineSpan, MarkdownBlock, Strings, StyledSpan, TableAlignment, spans_plain_text,
};
use gpui_kit::{
    assets::IconName,
    base::{Scrollbar, TextSelectionHandle},
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
    },
    *,
};

use super::{
    SearchMatcher, active_accent_colors, active_toggle_variant, merge_search_highlights,
    text_view::render_text_view,
};
use crate::selectable_text::SelectableText;

/// Upper bound on `TextSelectionHandle` entities allocated for rich Markdown/HTML documents
/// (reused safely via modulo indexing so giant multi-hundred-row tables never bloat memory).
const MAX_MARKDOWN_SELECTION_HANDLES: usize = 512;

/// Cached loaded inline image with its decoded natural dimensions for accurate GPUI layout & Lightbox.
#[derive(Clone)]
pub struct LoadedInlineImage {
    pub image: Arc<Image>,
    pub width: u32,
    pub height: u32,
}

/// Inserts soft zero-width break points into long URLs / paths so fallback image pills wrap cleanly.
pub fn wrappable_url(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 32);
    for ch in raw.chars() {
        out.push(ch);
        if matches!(ch, '/' | '\\' | '?' | '&' | '=' | '-' | '_' | '.') {
            out.push('\u{200B}');
        }
    }
    out
}

/// Counts the number of `TextSelectionHandle` instances required to render `blocks`
/// (bounded by [`MAX_MARKDOWN_SELECTION_HANDLES`] for giant tables).
pub fn count_markdown_selection_handles(blocks: &[MarkdownBlock]) -> usize {
    let raw: usize = blocks
        .iter()
        .map(|b| match b {
            MarkdownBlock::Table { headers, rows, .. } => {
                let cols = headers
                    .len()
                    .max(rows.iter().map(Vec::len).max().unwrap_or(0));
                cols.saturating_mul(rows.len().saturating_add(usize::from(!headers.is_empty())))
            }
            MarkdownBlock::Image { .. } | MarkdownBlock::Rule => 0,
            _ => 1,
        })
        .sum();
    raw.min(MAX_MARKDOWN_SELECTION_HANDLES)
}

/// Computes visual character width of text (CJK/wide chars count as 2 columns).
fn visual_text_width(text: &str) -> usize {
    let mut cols = 0usize;
    for ch in text.chars() {
        cols += if ch as u32 > 0x2E7F { 2 } else { 1 };
    }
    cols
}

/// Computes content-proportional column `(flex_grow, min_width_px)` tuples for a Markdown/HTML
/// table so compact columns (`编号`, `状态`) stay tight while rich evidence/code columns receive
/// generous room instead of equal `1/N` squeezing.
fn compute_table_column_layout(
    col_count: usize,
    headers: &[String],
    rows: &[Vec<String>],
) -> Vec<(f32, f32)> {
    if col_count == 0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(col_count);
    for col in 0..col_count {
        let mut max_w = headers.get(col).map_or(0, |h| visual_text_width(h.trim()));
        let mut sum_w = max_w;
        let mut count = usize::from(max_w > 0);

        for row in rows.iter().take(64) {
            if let Some(cell) = row.get(col) {
                let w = visual_text_width(cell.trim());
                if w > max_w {
                    max_w = w;
                }
                sum_w += w;
                count += 1;
            }
        }

        let avg_w = sum_w.checked_div(count).unwrap_or(0);
        // Blend max & average with square-root damping so a single long cell doesn't crush neighbors
        // while narrow columns (e.g. `1`, `2`, `[ ] 未解决`) stay cleanly compact.
        let blended = ((avg_w as f32) * 0.65 + (max_w.min(180) as f32) * 0.35).max(4.0);
        let (weight, min_w) = if max_w <= 6 {
            (0.45_f32, 44.0_f32)
        } else if max_w <= 14 {
            (0.85_f32, 76.0_f32)
        } else {
            let w = (blended.sqrt() * 0.42).clamp(1.0, 4.2);
            (w, (blended * 4.5).clamp(92.0, 200.0))
        };
        out.push((weight, min_w));
    }
    out
}

/// Renders rich inline spans using [`SelectableText`] (native drag-select + clickable hyperlinks + inline search highlights).
fn render_rich_inline<FOpenUrl>(
    spans: &[InlineSpan],
    search: &SearchMatcher,
    is_active_match: bool,
    selection_handle: Option<&TextSelectionHandle>,
    document_order: u64,
    on_open_url: &FOpenUrl,
    cx: &App,
) -> AnyElement
where
    FOpenUrl: Fn(String) + Clone + 'static,
{
    let is_dark = cx.theme().mode.is_dark();
    let primary = cx.theme().primary;
    let code_bg = cx
        .theme()
        .secondary
        .opacity(if is_dark { 0.85 } else { 0.72 });
    let code_fg = if is_dark {
        Hsla::from(rgb(0xFCA5A5))
    } else {
        Hsla::from(rgb(0xB42318))
    };
    let strike_fg = cx.theme().muted_foreground;

    let mut full_text = String::new();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut link_ranges: Vec<Range<usize>> = Vec::new();
    let mut link_urls: Vec<String> = Vec::new();

    for span in spans {
        let start = full_text.len();
        full_text.push_str(span.text());
        let end = full_text.len();
        if start == end {
            continue;
        }
        match span {
            InlineSpan::Plain { .. } => {}
            InlineSpan::Bold { .. } => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        font_weight: Some(FontWeight::BOLD),
                        ..Default::default()
                    },
                ));
            }
            InlineSpan::Italic { .. } => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        font_style: Some(FontStyle::Italic),
                        ..Default::default()
                    },
                ));
            }
            InlineSpan::BoldItalic { .. } => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        font_weight: Some(FontWeight::BOLD),
                        font_style: Some(FontStyle::Italic),
                        ..Default::default()
                    },
                ));
            }
            InlineSpan::Code { .. } => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        color: Some(code_fg),
                        background_color: Some(code_bg),
                        ..Default::default()
                    },
                ));
            }
            InlineSpan::Strike { .. } => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        color: Some(strike_fg),
                        strikethrough: Some(StrikethroughStyle {
                            thickness: px(1.0),
                            color: Some(strike_fg),
                        }),
                        ..Default::default()
                    },
                ));
            }
            InlineSpan::Link { url, .. } => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        color: Some(primary),
                        underline: Some(UnderlineStyle {
                            thickness: px(1.0),
                            color: Some(primary),
                            wavy: false,
                        }),
                        ..Default::default()
                    },
                ));
                link_ranges.push(start..end);
                link_urls.push(url.clone());
            }
        }
    }

    if full_text.is_empty() {
        full_text.push(' ');
    }

    let match_ranges = search.find_ranges(&full_text);
    let has_match = !match_ranges.is_empty();
    let span_bg = if is_active_match {
        Hsla::from(rgb(0xF97316)).opacity(0.48)
    } else {
        Hsla::from(rgb(0xF59E0B)).opacity(0.32)
    };
    let merged_highlights = merge_search_highlights(highlights, &match_ranges, span_bg);

    let mut wrapper = div().w_full().min_w(px(0.0));
    if has_match && is_active_match {
        wrapper = wrapper
            .bg(Hsla::from(rgb(0xF97316)).opacity(0.12))
            .rounded_sm()
            .px_1();
    }

    let text_el: AnyElement = if let Some(handle) = selection_handle {
        let mut st =
            SelectableText::new(handle.clone(), full_text, merged_highlights, document_order);
        if !link_ranges.is_empty() {
            let cb = on_open_url.clone();
            st = st.with_links(link_ranges, move |range_idx, _, _| {
                if let Some(url) = link_urls.get(range_idx) {
                    cb(url.clone());
                }
            });
        }
        st.into_any_element()
    } else {
        StyledText::new(full_text)
            .with_highlights(merged_highlights)
            .into_any_element()
    };

    wrapper.child(text_el).into_any_element()
}

/// Renders the standalone draggable TOC outline island for Markdown / HTML documents.
pub fn render_toc_island<FJump>(
    blocks: &[MarkdownBlock],
    active_heading_block: Option<usize>,
    toc_scroll_handle: &ScrollHandle,
    strings: &Strings,
    mut on_select_heading: FJump,
    cx: &App,
) -> AnyElement
where
    FJump: FnMut(usize) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
{
    let border = cx.theme().border.opacity(0.42);
    let muted = cx.theme().muted_foreground;
    let (_, accent_fg, active_toc_bg) = active_accent_colors(cx);
    let hover_bg = cx.theme().accent.opacity(0.14);

    let headings: Vec<(usize, u8, &str)> = blocks
        .iter()
        .enumerate()
        .filter_map(|(idx, b)| match b {
            MarkdownBlock::Heading { level, text, .. } if *level <= 4 => {
                Some((idx, *level, text.as_str()))
            }
            _ => None,
        })
        .collect();

    let mut toc_list = div().flex().flex_col().w_full().p_2().gap(px(2.0));
    if headings.is_empty() {
        toc_list = toc_list.child(
            div()
                .px_2()
                .py_3()
                .text_xs()
                .text_color(muted)
                .child(strings.toc_empty),
        );
    } else {
        for (block_idx, level, text) in &headings {
            let indent = match level {
                1 => px(6.0),
                2 => px(14.0),
                3 => px(22.0),
                _ => px(30.0),
            };
            let is_active = active_heading_block == Some(*block_idx);
            let handler = on_select_heading(*block_idx);
            let mut item = div()
                .id(ElementId::Name(format!("toc-item-{block_idx}").into()))
                .w_full()
                .flex_shrink_0()
                .pl(indent)
                .pr_2()
                .py(px(5.0))
                .rounded_md()
                .cursor_pointer()
                .text_xs()
                .truncate()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |ev, window, cx| handler(ev, window, cx))
                .child((*text).to_string());

            item = if is_active {
                item.bg(active_toc_bg)
                    .text_color(accent_fg)
                    .font_weight(FontWeight::SEMIBOLD)
            } else if *level == 1 {
                item.font_weight(FontWeight::MEDIUM)
            } else {
                item.text_color(muted)
            };
            toc_list = toc_list.child(item);
        }
    }

    div()
        .flex()
        .flex_col()
        .w_full()
        .h_full()
        .min_h(px(0.0))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .px_3()
                .py_2()
                .flex_shrink_0()
                .border_b_1()
                .border_color(border)
                .child(
                    Icon::new(IconName::TableOfContents)
                        .w(px(13.0))
                        .h(px(13.0))
                        .text_color(muted),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(muted)
                        .child(strings.toc_title),
                ),
        )
        .child(
            div()
                .relative()
                .flex()
                .flex_1()
                .w_full()
                .min_h(px(0.0))
                .overflow_hidden()
                .child(
                    div()
                        .id("md-toc-viewport")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .w_full()
                        .min_h(px(0.0))
                        .h_full()
                        .overflow_y_scroll()
                        .track_scroll(toc_scroll_handle)
                        .child(toc_list),
                )
                .child(Scrollbar::vertical(toc_scroll_handle)),
        )
        .into_any_element()
}

pub struct MarkdownViewProps<'a> {
    pub blocks: &'a [MarkdownBlock],
    pub raw_source: &'a str,
    pub source_language_hint: Option<&'a str>,
    pub source_highlighted_lines: Option<&'a [Vec<StyledSpan>]>,
    pub prepared_source: Option<&'a super::text_view::PreparedTextView>,
    pub truncated: bool,
    pub search: &'a SearchMatcher,
    pub active_match_index: Option<usize>,
    pub source_mode: bool,
    pub word_wrap: bool,
    pub show_minimap: bool,
    pub active_heading_block: Option<usize>,
    pub scroll_handle: &'a ScrollHandle,
    pub text_scroll_handle: &'a ScrollHandle,
    pub selection_handles: &'a [TextSelectionHandle],
    pub minimap_drag_grab_y: &'a Rc<Cell<Option<f32>>>,
    pub inline_images: &'a HashMap<String, LoadedInlineImage>,
    pub mermaid_source_blocks: &'a HashSet<usize>,
    pub strings: &'a Strings,
}

pub struct MarkdownCallbacks<FOpenUrl, FCopyCode, FOpenImage, FToggleMermaid>
where
    FOpenUrl: Fn(String) + Clone + 'static,
    FCopyCode: Fn(String, &mut Window, &mut App) + Clone + 'static,
    FOpenImage: Fn(String, String, &mut Window, &mut App) + Clone + 'static,
    FToggleMermaid: Fn(usize, &mut Window, &mut App) + Clone + 'static,
{
    pub on_open_url: FOpenUrl,
    pub on_copy_code: FCopyCode,
    pub on_open_image: FOpenImage,
    pub on_toggle_mermaid: FToggleMermaid,
}

/// Renders the main Markdown content canvas (or source code view when `source_mode == true`).
/// The TOC sidebar is rendered separately via [`render_toc_island`] inside the universal Islands dock.
pub fn render_markdown_view<FOpenUrl, FCopyCode, FOpenImage, FToggleMermaid>(
    props: MarkdownViewProps<'_>,
    callbacks: MarkdownCallbacks<FOpenUrl, FCopyCode, FOpenImage, FToggleMermaid>,
    cx: &App,
) -> AnyElement
where
    FOpenUrl: Fn(String) + Clone + 'static,
    FCopyCode: Fn(String, &mut Window, &mut App) + Clone + 'static,
    FOpenImage: Fn(String, String, &mut Window, &mut App) + Clone + 'static,
    FToggleMermaid: Fn(usize, &mut Window, &mut App) + Clone + 'static,
{
    let MarkdownViewProps {
        blocks,
        raw_source,
        source_language_hint,
        source_highlighted_lines,
        prepared_source,
        truncated,
        search,
        active_match_index,
        source_mode,
        word_wrap,
        show_minimap,
        active_heading_block,
        scroll_handle,
        text_scroll_handle,
        selection_handles,
        minimap_drag_grab_y,
        inline_images,
        mermaid_source_blocks,
        strings,
    } = props;
    let MarkdownCallbacks {
        on_open_url,
        on_copy_code,
        on_open_image,
        on_toggle_mermaid,
    } = callbacks;

    if source_mode {
        return render_text_view(
            super::text_view::TextViewProps {
                content: raw_source,
                encoding: "UTF-8",
                language_hint: source_language_hint,
                highlighted_lines: source_highlighted_lines,
                prepared: prepared_source,
                truncated,
                total_bytes: raw_source.len() as u64,
                search,
                active_match_line: active_match_index,
                word_wrap,
                show_minimap,
                scroll_handle: text_scroll_handle,
                selection_handles,
                minimap_drag_grab_y,
                strings,
            },
            cx,
        );
    }

    let border = cx.theme().border.opacity(0.45);
    let muted = cx.theme().muted_foreground;
    let secondary = cx.theme().secondary.opacity(0.72);
    let primary = cx.theme().primary;
    let (accent_base, accent_fg, _) = active_accent_colors(cx);
    let span_match_bg = Hsla::from(rgb(0xF59E0B)).opacity(0.32);
    let active_span_bg = Hsla::from(rgb(0xF97316)).opacity(0.48);
    let active_block_bg = Hsla::from(rgb(0xF97316)).opacity(0.12);
    let mono = cx.theme().mono_font_family.clone();

    let mut block_elements: Vec<AnyElement> = Vec::with_capacity(blocks.len() + 1);
    let mut handle_cursor = 0usize;
    let pool_len = selection_handles.len();
    let next_handle = |cursor: &mut usize| -> (Option<&TextSelectionHandle>, u64) {
        let idx = *cursor;
        *cursor += 1;
        let handle = (pool_len > 0).then(|| &selection_handles[idx % pool_len]);
        (handle, idx as u64)
    };

    for (block_idx, block) in blocks.iter().enumerate() {
        let is_selected_heading = active_heading_block == Some(block_idx);
        let is_active_match = active_match_index == Some(block_idx);
        let (sel_handle, order) = match block {
            MarkdownBlock::Table { .. } | MarkdownBlock::Image { .. } | MarkdownBlock::Rule => {
                (None, handle_cursor as u64)
            }
            _ => next_handle(&mut handle_cursor),
        };

        let block_el: AnyElement = match block {
            MarkdownBlock::Heading { level, text, spans } => {
                let heading_matches = search.find_ranges(text);
                let heading_child: AnyElement = if !spans.is_empty() {
                    render_rich_inline(
                        spans,
                        search,
                        is_active_match,
                        sel_handle,
                        order,
                        &on_open_url,
                        cx,
                    )
                } else {
                    let heading_hl = merge_search_highlights(
                        Vec::new(),
                        &heading_matches,
                        if is_active_match {
                            active_span_bg
                        } else {
                            span_match_bg
                        },
                    );
                    if let Some(h) = sel_handle {
                        SelectableText::new(h.clone(), text.clone(), heading_hl, order)
                            .into_any_element()
                    } else if heading_hl.is_empty() {
                        div().child(text.clone()).into_any_element()
                    } else {
                        StyledText::new(text.clone())
                            .with_highlights(heading_hl)
                            .into_any_element()
                    }
                };
                let mut el = div()
                    .w_full()
                    .min_w(px(0.0))
                    .flex_shrink_0()
                    .child(heading_child);
                el = match level {
                    1 => el
                        .text_2xl()
                        .font_weight(FontWeight::BOLD)
                        .pb_2()
                        .mt_1()
                        .border_b_1()
                        .border_color(border),
                    2 => el
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .pt_2()
                        .pb_1()
                        .border_b_1()
                        .border_color(border.opacity(0.55)),
                    3 => el.text_lg().font_weight(FontWeight::SEMIBOLD).pt_1(),
                    _ => el.text_base().font_weight(FontWeight::MEDIUM).pt_1(),
                };
                if !heading_matches.is_empty() && is_active_match {
                    el = el.bg(active_block_bg).rounded_sm().px_1();
                } else if is_selected_heading {
                    el = el.text_color(accent_fg);
                }
                el.into_any_element()
            }
            MarkdownBlock::Paragraph { spans } => div()
                .w_full()
                .min_w(px(0.0))
                .flex_shrink_0()
                .text_sm()
                .child(render_rich_inline(
                    spans,
                    search,
                    is_active_match,
                    sel_handle,
                    order,
                    &on_open_url,
                    cx,
                ))
                .into_any_element(),
            MarkdownBlock::CodeBlock {
                language,
                code,
                highlighted_lines,
                rendered_svg,
                render_error,
            } => {
                let code_for_copy = code.clone();
                let copy_cb = on_copy_code.clone();
                let is_mermaid = rendered_svg.is_some()
                    || render_error.is_some()
                    || language
                        .as_deref()
                        .is_some_and(|l| l.eq_ignore_ascii_case("mermaid"));
                let mermaid_key = format!("mermaid://{block_idx}");
                let loaded_diagram = if is_mermaid {
                    inline_images.get(&mermaid_key)
                } else {
                    None
                };
                let showing_diagram =
                    loaded_diagram.is_some() && !mermaid_source_blocks.contains(&block_idx);

                let mut right_actions = div().flex().flex_row().items_center().gap_1();
                if is_mermaid && loaded_diagram.is_some() {
                    let toggle_diag = on_toggle_mermaid.clone();
                    let toggle_src = on_toggle_mermaid.clone();
                    let diag_btn =
                        Button::new(ElementId::Name(format!("mermaid-diag-{block_idx}").into()))
                            .xsmall()
                            .label(strings.mermaid_diagram);
                    let diag_btn = if showing_diagram {
                        diag_btn.custom(active_toggle_variant(cx))
                    } else {
                        diag_btn.ghost().on_click(move |_, window, cx| {
                            toggle_diag(block_idx, window, cx);
                        })
                    };

                    let src_btn =
                        Button::new(ElementId::Name(format!("mermaid-src-{block_idx}").into()))
                            .xsmall()
                            .label(strings.mermaid_source);
                    let src_btn = if !showing_diagram {
                        src_btn.custom(active_toggle_variant(cx))
                    } else {
                        src_btn.ghost().on_click(move |_, window, cx| {
                            toggle_src(block_idx, window, cx);
                        })
                    };

                    right_actions = right_actions.child(diag_btn).child(src_btn);
                }

                right_actions = right_actions.child(
                    Button::new(ElementId::Name(format!("copy-code-{block_idx}").into()))
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Copy).w(px(12.0)).h(px(12.0)))
                        .tooltip(strings.tip_copy_code)
                        .on_click(move |_, window, cx| {
                            copy_cb(code_for_copy.clone(), window, cx);
                        }),
                );

                let header = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_3()
                    .py(px(4.0))
                    .border_b_1()
                    .border_color(border.opacity(0.6))
                    .bg(cx.theme().table_head.opacity(0.5))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_mermaid { accent_fg } else { muted })
                            .child(language.clone().unwrap_or_else(|| "text".to_string())),
                    )
                    .child(right_actions);

                let (body_el, has_active_code_match): (AnyElement, bool) = if showing_diagram
                    && let Some(loaded_img) = loaded_diagram
                {
                    let nat_w = (loaded_img.width as f32).max(1.0);
                    let nat_h = (loaded_img.height as f32).max(1.0);
                    let max_w = 680.0f32;
                    let max_h = 480.0f32;
                    let scale = (max_w / nat_w).min(max_h / nat_h).min(1.5);
                    let disp_w = (nat_w * scale).max(120.0);
                    let disp_h = (nat_h * scale).max(64.0);
                    let open_cb = on_open_image.clone();
                    let key_owned = mermaid_key.clone();

                    let diagram_stage = div()
                        .id(ElementId::Name(format!("md-mermaid-{block_idx}").into()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .w_full()
                        .p_4()
                        .bg(rgb(0xFFFFFF))
                        .cursor_pointer()
                        .hover(move |s| s.border_color(accent_base))
                        .on_click(move |_, window, cx| {
                            open_cb(key_owned.clone(), "Mermaid".to_string(), window, cx);
                        })
                        .child(
                            img(loaded_img.image.clone())
                                .w(px(disp_w))
                                .h(px(disp_h))
                                .max_w_full()
                                .object_fit(ObjectFit::Contain),
                        )
                        .into_any_element();
                    (diagram_stage, false)
                } else {
                    // Iterate ALL lines of `code` so lines beyond the syntax-highlight cap are
                    // NEVER silently dropped; remaining lines render seamlessly in plain text.
                    let (full_code, code_highlights) = if let Some(hl_lines) = highlighted_lines {
                        let mut text = String::with_capacity(code.len());
                        let mut hls = Vec::new();
                        for (line_idx, raw_line) in code.lines().enumerate() {
                            if line_idx > 0 {
                                text.push('\n');
                            }
                            if let Some(spans) = hl_lines.get(line_idx) {
                                for span in spans {
                                    let start = text.len();
                                    text.push_str(&span.text);
                                    let end = text.len();
                                    if start < end {
                                        hls.push((
                                            start..end,
                                            HighlightStyle {
                                                color: Some(Hsla::from(rgb(span.rgb))),
                                                ..Default::default()
                                            },
                                        ));
                                    }
                                }
                            } else {
                                text.push_str(raw_line);
                            }
                        }
                        (text, hls)
                    } else {
                        (code.clone(), Vec::new())
                    };

                    let code_matches = search.find_ranges(&full_code);
                    let has_code_match = !code_matches.is_empty();
                    let merged_code_hl = merge_search_highlights(
                        code_highlights,
                        &code_matches,
                        if is_active_match {
                            active_span_bg
                        } else {
                            span_match_bg
                        },
                    );

                    let code_el: AnyElement = if let Some(h) = sel_handle {
                        SelectableText::new(h.clone(), full_code, merged_code_hl, order)
                            .into_any_element()
                    } else if merged_code_hl.is_empty() {
                        div().child(full_code).into_any_element()
                    } else {
                        StyledText::new(full_code)
                            .with_highlights(merged_code_hl)
                            .into_any_element()
                    };

                    let mut code_wrap = div().flex().flex_col().w_full().min_w(px(0.0));
                    if let Some(err) = render_error {
                        code_wrap = code_wrap.child(
                            div()
                                .px_3()
                                .py(px(5.0))
                                .border_b_1()
                                .border_color(Hsla::from(rgb(0xD97706)).opacity(0.35))
                                .bg(Hsla::from(rgb(0xF59E0B)).opacity(0.12))
                                .text_xs()
                                .text_color(Hsla::from(rgb(0xB45309)))
                                .child(format!("{}: {err}", strings.mermaid_error_prefix)),
                        );
                    }
                    let mut code_body = div()
                        .w_full()
                        .min_w(px(0.0))
                        .p_3()
                        .font_family(mono.clone())
                        .text_xs()
                        .child(code_el);
                    if has_code_match && is_active_match {
                        code_body = code_body.bg(active_block_bg);
                    }
                    (
                        code_wrap.child(code_body).into_any_element(),
                        has_code_match && is_active_match,
                    )
                };

                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w(px(0.0))
                    .flex_shrink_0()
                    .rounded_lg()
                    .bg(secondary)
                    .border_1()
                    .border_color(if has_active_code_match {
                        Hsla::from(rgb(0xF97316)).opacity(0.75)
                    } else {
                        border
                    })
                    .overflow_hidden()
                    .child(header)
                    .child(body_el)
                    .into_any_element()
            }
            MarkdownBlock::ListItem {
                ordered,
                index,
                checked,
                depth,
                spans,
            } => {
                let marker_el: AnyElement = match (checked, ordered, index) {
                    (Some(true), _, _) => div()
                        .w(px(15.0))
                        .h(px(15.0))
                        .mt(px(2.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .rounded(px(4.0))
                        .bg(primary)
                        .child(
                            Icon::new(IconName::Check)
                                .w(px(11.0))
                                .h(px(11.0))
                                .text_color(Hsla::from(rgb(0xFFFFFF))),
                        )
                        .into_any_element(),
                    (Some(false), _, _) => div()
                        .w(px(15.0))
                        .h(px(15.0))
                        .mt(px(2.0))
                        .flex_shrink_0()
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(muted)
                        .into_any_element(),
                    (None, true, Some(n)) => div()
                        .text_color(muted)
                        .font_weight(FontWeight::MEDIUM)
                        .flex_shrink_0()
                        .child(format!("{n}."))
                        .into_any_element(),
                    _ => match depth % 3 {
                        0 => div()
                            .w(px(5.0))
                            .h(px(5.0))
                            .mt(px(7.0))
                            .rounded_full()
                            .bg(muted)
                            .flex_shrink_0()
                            .into_any_element(),
                        1 => div()
                            .w(px(5.0))
                            .h(px(5.0))
                            .mt(px(7.0))
                            .rounded_full()
                            .border_1()
                            .border_color(muted)
                            .flex_shrink_0()
                            .into_any_element(),
                        _ => div()
                            .w(px(4.5))
                            .h(px(4.5))
                            .mt(px(7.5))
                            .bg(muted)
                            .flex_shrink_0()
                            .into_any_element(),
                    },
                };

                let indent_px = 12.0 + f32::from((*depth).min(6)) * 18.0;
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .w_full()
                    .min_w(px(0.0))
                    .flex_shrink_0()
                    .pl(px(indent_px))
                    .gap_2()
                    .text_sm()
                    .child(marker_el)
                    .child(div().flex_1().min_w(px(0.0)).child(render_rich_inline(
                        spans,
                        search,
                        is_active_match,
                        sel_handle,
                        order,
                        &on_open_url,
                        cx,
                    )))
                    .into_any_element()
            }
            MarkdownBlock::BlockQuote { spans } => div()
                .w_full()
                .min_w(px(0.0))
                .flex_shrink_0()
                .pl_3()
                .py_1()
                .border_l_2()
                .border_color(primary)
                .bg(secondary.opacity(0.45))
                .rounded_r_sm()
                .italic()
                .text_sm()
                .text_color(muted)
                .child(render_rich_inline(
                    spans,
                    search,
                    is_active_match,
                    sel_handle,
                    order,
                    &on_open_url,
                    cx,
                ))
                .into_any_element(),
            MarkdownBlock::Table {
                headers,
                rows,
                alignments,
                header_spans,
                row_spans,
            } => {
                let col_count = headers
                    .len()
                    .max(rows.iter().map(Vec::len).max().unwrap_or(0))
                    .max(1);
                let col_layout = compute_table_column_layout(col_count, headers, rows);
                let cell_border = border.opacity(0.42);

                let style_cell = |col_idx: usize, is_last: bool, inner: AnyElement| -> Div {
                    let (weight, min_w) = col_layout.get(col_idx).copied().unwrap_or((1.0, 80.0));
                    let safe_min_w = min_w.min(96.0).min(420.0 / col_count as f32);
                    let mut cell = div()
                        .flex()
                        .flex_col()
                        .flex_grow(weight)
                        .flex_basis(px(0.0))
                        .min_w(px(safe_min_w))
                        .px(px(10.0))
                        .py(px(6.0))
                        .overflow_hidden()
                        .child(inner);
                    if !is_last {
                        cell = cell.border_r_1().border_color(cell_border.opacity(0.55));
                    }
                    match alignments.get(col_idx).copied().unwrap_or_default() {
                        TableAlignment::Center => cell.text_center(),
                        TableAlignment::Right => cell.text_right(),
                        TableAlignment::None | TableAlignment::Left => cell.text_left(),
                    }
                };

                let mut tbl = div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w(px(0.0))
                    .flex_shrink_0()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .overflow_hidden();

                if !headers.is_empty() {
                    let mut hrow = div()
                        .flex()
                        .flex_row()
                        .w_full()
                        .bg(cx.theme().table_head.opacity(0.75))
                        .border_b_1()
                        .border_color(border)
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD);
                    for col_idx in 0..col_count {
                        let (cell_handle, cell_order) = next_handle(&mut handle_cursor);
                        let fallback_plain = [InlineSpan::Plain {
                            text: headers.get(col_idx).cloned().unwrap_or_default(),
                        }];
                        let cell_spans: &[InlineSpan] = header_spans
                            .get(col_idx)
                            .filter(|s| !s.is_empty())
                            .map(Vec::as_slice)
                            .unwrap_or(&fallback_plain);
                        let cell_el = render_rich_inline(
                            cell_spans,
                            search,
                            is_active_match,
                            cell_handle,
                            cell_order,
                            &on_open_url,
                            cx,
                        );
                        hrow = hrow.child(style_cell(col_idx, col_idx + 1 == col_count, cell_el));
                    }
                    tbl = tbl.child(hrow);
                }

                for (r_idx, row) in rows.iter().enumerate() {
                    let mut r = div().flex().flex_row().w_full().text_xs();
                    if r_idx > 0 {
                        r = r.border_t_1().border_color(cell_border);
                    }
                    if r_idx % 2 == 1 {
                        r = r.bg(cx.theme().table_even.opacity(0.42));
                    }
                    let rich_row = row_spans.get(r_idx);
                    for col_idx in 0..col_count {
                        let (cell_handle, cell_order) = next_handle(&mut handle_cursor);
                        let fallback_plain = [InlineSpan::Plain {
                            text: row.get(col_idx).cloned().unwrap_or_default(),
                        }];
                        let cell_spans: &[InlineSpan] = rich_row
                            .and_then(|rr| rr.get(col_idx))
                            .filter(|s| !s.is_empty())
                            .map(Vec::as_slice)
                            .unwrap_or(&fallback_plain);
                        let cell_el = render_rich_inline(
                            cell_spans,
                            search,
                            is_active_match,
                            cell_handle,
                            cell_order,
                            &on_open_url,
                            cx,
                        );
                        r = r.child(style_cell(col_idx, col_idx + 1 == col_count, cell_el));
                    }
                    tbl = tbl.child(r);
                }
                tbl.into_any_element()
            }
            MarkdownBlock::Image {
                alt,
                src,
                resolved_path,
            } => {
                let lookup_key = resolved_path.as_deref().unwrap_or(src.as_str());
                let loaded = inline_images
                    .get(lookup_key)
                    .or_else(|| inline_images.get(src.as_str()));

                if let Some(loaded_img) = loaded {
                    // Explicit bounded dimensions prevent GPUI flex_col collapse and keep aspect crisp!
                    let nat_w = (loaded_img.width as f32).max(1.0);
                    let nat_h = (loaded_img.height as f32).max(1.0);
                    let max_w = 560.0f32;
                    let max_h = 360.0f32;
                    let scale = (max_w / nat_w).min(max_h / nat_h).min(1.0);
                    let disp_w = (nat_w * scale).max(36.0);
                    let disp_h = (nat_h * scale).max(20.0);

                    let key_owned = lookup_key.to_string();
                    let caption = if alt.is_empty() {
                        src.clone()
                    } else {
                        alt.clone()
                    };
                    let open_cb = on_open_image.clone();

                    let mut card = div()
                        .flex()
                        .flex_col()
                        .items_start()
                        .gap_1()
                        .w_full()
                        .min_w(px(0.0))
                        .flex_shrink_0()
                        .child(
                            div()
                                .id(ElementId::Name(format!("md-img-{block_idx}").into()))
                                .rounded_lg()
                                .overflow_hidden()
                                .border_1()
                                .border_color(border)
                                .cursor_pointer()
                                .hover(move |s| s.border_color(primary))
                                .on_click(move |_, window, cx| {
                                    open_cb(key_owned.clone(), caption.clone(), window, cx);
                                })
                                .child(
                                    img(loaded_img.image.clone())
                                        .w(px(disp_w))
                                        .h(px(disp_h))
                                        .max_w_full()
                                        .object_fit(ObjectFit::Contain),
                                ),
                        );
                    if !alt.is_empty() {
                        card = card.child(div().text_xs().text_color(muted).child(alt.clone()));
                    }
                    card.into_any_element()
                } else {
                    // Graceful fallback pill with soft-wrapping long URLs so it never clips horizontally.
                    let label = if alt.is_empty() {
                        wrappable_url(src)
                    } else {
                        format!("{alt} ({})", wrappable_url(src))
                    };
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap_2()
                        .w_full()
                        .min_w(px(0.0))
                        .px_3()
                        .py_2()
                        .rounded_md()
                        .bg(secondary)
                        .border_1()
                        .border_color(border)
                        .text_xs()
                        .text_color(muted)
                        .flex_shrink_0()
                        .child(
                            Icon::new(IconName::FileImage)
                                .w(px(14.0))
                                .h(px(14.0))
                                .mt(px(2.0))
                                .flex_shrink_0()
                                .text_color(muted),
                        )
                        .child(div().flex_1().min_w(px(0.0)).child(label))
                        .into_any_element()
                }
            }
            MarkdownBlock::Rule => div()
                .h(px(1.0))
                .w_full()
                .flex_shrink_0()
                .my_1()
                .bg(border)
                .into_any_element(),
        };
        block_elements.push(block_el);
    }

    if truncated {
        block_elements.push(
            div()
                .flex_shrink_0()
                .pt_2()
                .text_xs()
                .text_color(muted)
                .child(strings.md_truncated)
                .into_any_element(),
        );
    }

    // Check plain-text fallback for unused helper warning elimination
    let _ = spans_plain_text;

    div()
        .relative()
        .flex()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .overflow_hidden()
        .child(
            div()
                .id("markdown-doc-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .h_full()
                .px_6()
                .py_5()
                .gap_3()
                .overflow_y_scroll()
                .track_scroll(scroll_handle)
                .children(block_elements),
        )
        .child(Scrollbar::vertical(scroll_handle))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_MARKDOWN_SELECTION_HANDLES, compute_table_column_layout,
        count_markdown_selection_handles,
    };
    use glimpse_core::MarkdownBlock;

    #[test]
    fn proportional_table_layout_keeps_short_columns_compact_and_expands_rich_columns() {
        let headers = vec![
            "编号".to_string(),
            "状态".to_string(),
            "Native 实现位置与实际证据".to_string(),
        ];
        let rows = vec![vec![
            "1".to_string(),
            "[ ] 未解决".to_string(),
            "EHiBase/src/main/java/cn/ydf/component/netextra/RequestMobileContext.java:14,93-95 经 Gson 输出含 Source=Android".to_string(),
        ]];
        let layout = compute_table_column_layout(3, &headers, &rows);
        assert_eq!(layout.len(), 3);
        assert!(layout[0].0 < layout[1].0);
        assert!(layout[1].0 < layout[2].0);
        assert!(layout[0].1 <= 50.0);
        assert!(layout[2].1 >= 120.0);
    }

    #[test]
    fn selection_handle_count_is_bounded_for_giant_tables() {
        let rows: Vec<Vec<String>> = (0..300)
            .map(|i| vec![i.to_string(), "a".into(), "b".into(), "c".into()])
            .collect();
        let blocks = vec![MarkdownBlock::Table {
            headers: vec!["#".into(), "A".into(), "B".into(), "C".into()],
            rows,
            alignments: Vec::new(),
            header_spans: Vec::new(),
            row_spans: Vec::new(),
        }];
        assert_eq!(
            count_markdown_selection_handles(&blocks),
            MAX_MARKDOWN_SELECTION_HANDLES
        );
    }
}
