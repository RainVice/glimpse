use glimpse_core::{MarkdownBlock, Strings, StyledSpan};
use gpui_kit::{
    assets::IconName,
    component::{ActiveTheme, Icon, scroll::ScrollableElement},
    *,
};

use super::{contains_ci, text_view::render_text_view};

#[allow(clippy::too_many_arguments)]
pub fn render_markdown_view<FJump>(
    blocks: &[MarkdownBlock],
    raw_markdown: &str,
    source_highlighted_lines: Option<&[Vec<StyledSpan>]>,
    truncated: bool,
    search_query: &str,
    source_mode: bool,
    show_toc: bool,
    active_heading_block: Option<usize>,
    scroll_handle: &ScrollHandle,
    strings: &Strings,
    mut on_select_heading: FJump,
    cx: &App,
) -> AnyElement
where
    FJump: FnMut(usize) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
{
    if source_mode {
        return render_text_view(
            raw_markdown,
            "UTF-8",
            source_highlighted_lines,
            truncated,
            raw_markdown.len() as u64,
            search_query,
            strings,
            cx,
        );
    }

    let border = cx.theme().border.opacity(0.45);
    let muted = cx.theme().muted_foreground;
    let secondary = cx.theme().secondary.opacity(0.72);
    let primary = cx.theme().primary;
    let accent_bg = cx.theme().accent.opacity(0.22);
    let hover_bg = cx.theme().accent.opacity(0.14);
    let active_toc_bg = primary.opacity(0.14);
    let surface_bg = cx.theme().background.opacity(0.78);
    let toc_bg = cx.theme().secondary.opacity(0.56);
    let mono = cx.theme().mono_font_family.clone();

    // Collect outline headings (block_idx, level, text)
    let headings: Vec<(usize, u8, &str)> = blocks
        .iter()
        .enumerate()
        .filter_map(|(idx, b)| match b {
            MarkdownBlock::Heading { level, text } if *level <= 4 => {
                Some((idx, *level, text.as_str()))
            }
            _ => None,
        })
        .collect();

    // Build block elements as DIRECT children of the tracked ScrollHandle container
    // so `scroll_handle.scroll_to_top_of_item(block_idx)` lands squarely on any TOC heading.
    let mut block_elements: Vec<AnyElement> = Vec::with_capacity(blocks.len() + 1);

    for (block_idx, block) in blocks.iter().enumerate() {
        let is_selected_heading = active_heading_block == Some(block_idx);
        let block_el: Div = match block {
            MarkdownBlock::Heading { level, text } => {
                let mut el = div().w_full().flex_shrink_0().child(text.clone());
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
                if contains_ci(text, search_query) {
                    el = el.bg(accent_bg).rounded_sm().px_1();
                } else if is_selected_heading {
                    el = el.text_color(primary);
                }
                el
            }
            MarkdownBlock::Paragraph { text } => {
                let mut el = div().w_full().flex_shrink_0().text_sm().child(text.clone());
                if contains_ci(text, search_query) {
                    el = el.bg(accent_bg).rounded_sm().px_1();
                }
                el
            }
            MarkdownBlock::CodeBlock {
                language,
                code,
                highlighted_lines,
            } => {
                let mut box_el = div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .flex_shrink_0()
                    .rounded_lg()
                    .bg(secondary)
                    .border_1()
                    .border_color(border)
                    .overflow_hidden();

                if let Some(lang) = language {
                    box_el = box_el.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .px_3()
                            .py(px(4.0))
                            .border_b_1()
                            .border_color(border.opacity(0.6))
                            .bg(cx.theme().table_head.opacity(0.5))
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(muted)
                            .child(lang.clone()),
                    );
                }

                let mut code_body = div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .p_3()
                    .font_family(mono.clone())
                    .text_xs()
                    .gap(px(1.5));

                if let Some(hl_lines) = highlighted_lines {
                    for spans in hl_lines {
                        let line_plain: String = spans.iter().map(|s| s.text.as_str()).collect();
                        let mut line_row = div().flex().flex_row().whitespace_nowrap();
                        if contains_ci(&line_plain, search_query) {
                            line_row = line_row.bg(accent_bg);
                        }
                        if spans.is_empty() {
                            line_row = line_row.child(" ");
                        } else {
                            for span in spans {
                                line_row = line_row.child(
                                    div().text_color(rgb(span.rgb)).child(span.text.clone()),
                                );
                            }
                        }
                        code_body = code_body.child(line_row);
                    }
                } else {
                    let mut plain = div().child(code.clone());
                    if contains_ci(code, search_query) {
                        plain = plain.bg(accent_bg);
                    }
                    code_body = code_body.child(plain);
                }

                box_el.child(code_body)
            }
            MarkdownBlock::ListItem {
                ordered,
                index,
                checked,
                text,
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
                    _ => div()
                        .w(px(5.0))
                        .h(px(5.0))
                        .mt(px(7.0))
                        .rounded_full()
                        .bg(muted)
                        .flex_shrink_0()
                        .into_any_element(),
                };

                let mut el = div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .w_full()
                    .flex_shrink_0()
                    .pl_3()
                    .gap_2()
                    .text_sm()
                    .child(marker_el)
                    .child(div().flex_1().child(text.clone()));
                if contains_ci(text, search_query) {
                    el = el.bg(accent_bg).rounded_sm();
                }
                el
            }
            MarkdownBlock::BlockQuote { text } => {
                let mut el = div()
                    .w_full()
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
                    .child(text.clone());
                if contains_ci(text, search_query) {
                    el = el.bg(accent_bg);
                }
                el
            }
            MarkdownBlock::Table { headers, rows } => {
                let mut tbl = div()
                    .flex()
                    .flex_col()
                    .w_full()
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
                        .bg(cx.theme().table_head.opacity(0.7))
                        .border_b_1()
                        .border_color(border)
                        .px_3()
                        .py(px(6.0))
                        .gap_2()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD);
                    for h in headers {
                        hrow = hrow.child(div().flex_1().child(h.clone()));
                    }
                    tbl = tbl.child(hrow);
                }
                for (r_idx, row) in rows.iter().enumerate() {
                    let mut r = div()
                        .flex()
                        .flex_row()
                        .w_full()
                        .px_3()
                        .py(px(5.0))
                        .gap_2()
                        .text_xs();
                    if r_idx % 2 == 1 {
                        r = r.bg(cx.theme().table_even.opacity(0.45));
                    }
                    for cell in row {
                        r = r.child(div().flex_1().child(cell.clone()));
                    }
                    tbl = tbl.child(r);
                }
                tbl
            }
            MarkdownBlock::Rule => div().h(px(1.0)).w_full().flex_shrink_0().my_1().bg(border),
        };
        block_elements.push(block_el.into_any_element());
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

    let rendered_pane = div()
        .relative()
        .flex_1()
        .size_full()
        .min_h(px(0.0))
        .min_w(px(0.0))
        .bg(surface_bg)
        .child(
            div()
                .id("markdown-rendered-scroll")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(scroll_handle)
                .flex()
                .flex_col()
                .gap_3()
                .px_6()
                .py_5()
                .children(block_elements),
        )
        .vertical_scrollbar(scroll_handle);

    if !show_toc {
        return rendered_pane.into_any_element();
    }

    // Collapsible Table of Contents (Outline) sidebar on the left
    let mut toc_list = div().flex().flex_col().w_full().gap(px(2.0)).py_1();
    if headings.is_empty() {
        toc_list = toc_list.child(
            div()
                .px_2()
                .py_2()
                .text_xs()
                .text_color(muted)
                .child(strings.toc_empty),
        );
    } else {
        for (toc_idx, (block_idx, level, text)) in headings.iter().enumerate() {
            let indent = 8.0 + (level.saturating_sub(1) as f32 * 11.0);
            let is_active = active_heading_block == Some(*block_idx);
            let handler = on_select_heading(*block_idx);

            let mut item = div()
                .id(("md-toc-item", toc_idx))
                .w_full()
                .pl(px(indent))
                .pr_2()
                .py(px(5.0))
                .rounded_md()
                .text_xs()
                .cursor_pointer()
                .truncate()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |ev, window, cx| handler(ev, window, cx))
                .child((*text).to_string());

            if *level == 1 {
                item = item.font_weight(FontWeight::SEMIBOLD);
            } else if *level == 2 {
                item = item.font_weight(FontWeight::MEDIUM);
            }

            if is_active {
                item = item.bg(active_toc_bg).text_color(primary);
            } else {
                item = item.text_color(if *level <= 2 {
                    cx.theme().foreground.opacity(0.9)
                } else {
                    muted
                });
            }

            toc_list = toc_list.child(item);
        }
    }

    let toc_sidebar = div()
        .flex()
        .flex_col()
        .w(px(212.0))
        .flex_shrink_0()
        .h_full()
        .min_h(px(0.0))
        .bg(toc_bg)
        .border_r_1()
        .border_color(border)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(border.opacity(0.6))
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
                .flex_1()
                .size_full()
                .min_h(px(0.0))
                .px_2()
                .py_1()
                .child(toc_list)
                .overflow_y_scrollbar()
                .id("md-toc-scroll"),
        );

    div()
        .flex()
        .flex_row()
        .flex_1()
        .size_full()
        .min_h(px(0.0))
        .overflow_hidden()
        .child(toc_sidebar)
        .child(rendered_pane)
        .into_any_element()
}
