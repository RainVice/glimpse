use glimpse_core::{StyledSpan, format_bytes};
use gpui_kit::component::ActiveTheme;
use gpui_kit::*;

use super::contains_ci;

const MAX_RENDERED_LINES: usize = 350;

pub fn render_text_view(
    content: &str,
    encoding: &str,
    highlighted_lines: Option<&[Vec<StyledSpan>]>,
    truncated: bool,
    total_bytes: u64,
    search_query: &str,
    cx: &App,
) -> AnyElement {
    let mono_font = cx.theme().mono_font_family.clone();
    let muted = cx.theme().muted_foreground;
    let highlight_bg = cx.theme().accent.opacity(0.25);

    let mut rows = div()
        .flex()
        .flex_col()
        .w_full()
        .font_family(mono_font)
        .text_sm()
        .gap_0();

    let mut match_count = 0usize;

    if let Some(hl_lines) = highlighted_lines {
        for (idx, spans) in hl_lines.iter().take(MAX_RENDERED_LINES).enumerate() {
            let line_plain: String = spans.iter().map(|s| s.text.as_str()).collect();
            let is_match = contains_ci(&line_plain, search_query);
            if is_match {
                match_count += 1;
            }

            let mut line_el = div().flex().flex_row().w_full().px_2().py(px(1.0)).gap_3();
            if is_match {
                line_el = line_el.bg(highlight_bg);
            }

            line_el = line_el.child(
                div()
                    .w(px(40.0))
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(muted)
                    .child(format!("{:>4}", idx + 1)),
            );

            let mut code_row = div().flex().flex_row().flex_1().whitespace_nowrap();
            if spans.is_empty() {
                code_row = code_row.child(" ");
            } else {
                for span in spans {
                    code_row =
                        code_row.child(div().text_color(rgb(span.rgb)).child(span.text.clone()));
                }
            }
            rows = rows.child(line_el.child(code_row));
        }
    } else {
        for (idx, line) in content.lines().take(MAX_RENDERED_LINES).enumerate() {
            let is_match = contains_ci(line, search_query);
            if is_match {
                match_count += 1;
            }
            let mut line_el = div().flex().flex_row().w_full().px_2().py(px(1.0)).gap_3();
            if is_match {
                line_el = line_el.bg(highlight_bg);
            }
            line_el = line_el
                .child(
                    div()
                        .w(px(40.0))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(muted)
                        .child(format!("{:>4}", idx + 1)),
                )
                .child(div().flex_1().child(if line.is_empty() {
                    " ".to_string()
                } else {
                    line.to_string()
                }));
            rows = rows.child(line_el);
        }
    }

    let mut container = div()
        .flex()
        .flex_col()
        .flex_1()
        .size_full()
        .min_h(px(0.0))
        .p_3()
        .gap_2()
        .child(
            div()
                .id("text-preview-scroll")
                .flex_1()
                .size_full()
                .overflow_scroll()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(cx.theme().border)
                .child(rows),
        );

    let mut notes = Vec::new();
    if !search_query.is_empty() {
        notes.push(format!(
            "{match_count} matching line(s) for \"{search_query}\""
        ));
    }
    if truncated {
        notes.push(format!(
            "Preview truncated ({encoding}, total {})",
            format_bytes(total_bytes)
        ));
    }
    if !notes.is_empty() {
        container = container.child(div().text_xs().text_color(muted).child(notes.join(" · ")));
    }

    container.into_any_element()
}
