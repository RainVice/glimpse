use glimpse_core::MarkdownBlock;
use gpui_kit::component::ActiveTheme;
use gpui_kit::*;

use super::contains_ci;

pub fn render_markdown_view(
    blocks: &[MarkdownBlock],
    truncated: bool,
    search_query: &str,
    cx: &App,
) -> AnyElement {
    let border = cx.theme().border;
    let muted = cx.theme().muted_foreground;
    let secondary = cx.theme().secondary;
    let primary = cx.theme().primary;
    let accent_bg = cx.theme().accent.opacity(0.22);
    let mono = cx.theme().mono_font_family.clone();

    let mut col = div().flex().flex_col().w_full().gap_3().p_5();

    for block in blocks {
        let block_el: Div = match block {
            MarkdownBlock::Heading { level, text } => {
                let mut el = div().w_full().child(text.clone());
                el = match level {
                    1 => el
                        .text_2xl()
                        .font_weight(FontWeight::BOLD)
                        .pb_1()
                        .border_b_1()
                        .border_color(border),
                    2 => el.text_xl().font_weight(FontWeight::SEMIBOLD),
                    3 => el.text_lg().font_weight(FontWeight::SEMIBOLD),
                    _ => el.text_base().font_weight(FontWeight::MEDIUM),
                };
                if contains_ci(text, search_query) {
                    el = el.bg(accent_bg).rounded_sm().px_1();
                }
                el
            }
            MarkdownBlock::Paragraph { text } => {
                let mut el = div().text_sm().child(text.clone());
                if contains_ci(text, search_query) {
                    el = el.bg(accent_bg).rounded_sm().px_1();
                }
                el
            }
            MarkdownBlock::CodeBlock { language, code } => {
                let mut box_el = div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .p_3()
                    .gap_1()
                    .rounded_md()
                    .bg(secondary)
                    .border_1()
                    .border_color(border);
                if let Some(lang) = language {
                    box_el = box_el.child(div().text_xs().text_color(muted).child(lang.clone()));
                }
                let mut code_el = div()
                    .font_family(mono.clone())
                    .text_xs()
                    .child(code.clone());
                if contains_ci(code, search_query) {
                    code_el = code_el.bg(accent_bg);
                }
                box_el.child(code_el)
            }
            MarkdownBlock::ListItem {
                ordered,
                index,
                checked,
                text,
            } => {
                let marker = match (checked, ordered, index) {
                    (Some(true), _, _) => "[x] ".to_string(),
                    (Some(false), _, _) => "[ ] ".to_string(),
                    (None, true, Some(n)) => format!("{n}. "),
                    _ => "• ".to_string(),
                };
                let mut el = div()
                    .flex()
                    .flex_row()
                    .pl_3()
                    .gap_2()
                    .text_sm()
                    .child(div().text_color(muted).flex_shrink_0().child(marker))
                    .child(div().flex_1().child(text.clone()));
                if contains_ci(text, search_query) {
                    el = el.bg(accent_bg).rounded_sm();
                }
                el
            }
            MarkdownBlock::BlockQuote { text } => {
                let mut el = div()
                    .pl_3()
                    .py_1()
                    .border_l_2()
                    .border_color(primary)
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
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .overflow_hidden();

                if !headers.is_empty() {
                    let mut hrow = div()
                        .flex()
                        .flex_row()
                        .w_full()
                        .bg(cx.theme().table_head)
                        .border_b_1()
                        .border_color(border)
                        .px_2()
                        .py_1()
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
                        .px_2()
                        .py_1()
                        .gap_2()
                        .text_xs();
                    if r_idx % 2 == 1 {
                        r = r.bg(cx.theme().table_even);
                    }
                    for cell in row {
                        r = r.child(div().flex_1().child(cell.clone()));
                    }
                    tbl = tbl.child(r);
                }
                tbl
            }
            MarkdownBlock::Rule => div().h(px(1.0)).w_full().bg(border),
        };
        col = col.child(block_el);
    }

    if truncated {
        col = col.child(
            div()
                .text_xs()
                .text_color(muted)
                .child("Markdown preview truncated for large file"),
        );
    }

    div()
        .id("markdown-scroll")
        .flex_1()
        .size_full()
        .min_h(px(0.0))
        .bg(cx.theme().background.opacity(0.76))
        .overflow_scroll()
        .child(col)
        .into_any_element()
}
