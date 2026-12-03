use glimpse_core::{Strings, StyledSpan, format_bytes};
use gpui_kit::{
    component::{ActiveTheme, scroll::ScrollableElement},
    *,
};

use super::contains_ci;

const MAX_RENDERED_LINES: usize = 400;

#[allow(clippy::too_many_arguments)]
pub fn render_text_view(
    content: &str,
    encoding: &str,
    highlighted_lines: Option<&[Vec<StyledSpan>]>,
    truncated: bool,
    total_bytes: u64,
    search_query: &str,
    strings: &Strings,
    cx: &App,
) -> AnyElement {
    let mono_font = cx.theme().mono_font_family.clone();
    let gutter_fg = cx.theme().muted_foreground.opacity(0.55);
    let gutter_border = cx.theme().border.opacity(0.28);
    let note_muted = cx.theme().muted_foreground;
    let highlight_bg = cx.theme().accent.opacity(0.24);
    let surface_bg = cx.theme().background.opacity(0.78);

    let mut rows = div()
        .flex()
        .flex_col()
        .w_full()
        .py_2()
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

            let mut line_el = div().flex().flex_row().w_full().px_3().py(px(1.5)).gap_3();
            if is_match {
                line_el = line_el.bg(highlight_bg);
            }

            line_el = line_el.child(
                div()
                    .w(px(40.0))
                    .pr_2()
                    .flex_shrink_0()
                    .border_r_1()
                    .border_color(gutter_border)
                    .text_right()
                    .text_xs()
                    .text_color(gutter_fg)
                    .child(format!("{}", idx + 1)),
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
            let mut line_el = div().flex().flex_row().w_full().px_3().py(px(1.5)).gap_3();
            if is_match {
                line_el = line_el.bg(highlight_bg);
            }
            line_el = line_el
                .child(
                    div()
                        .w(px(40.0))
                        .pr_2()
                        .flex_shrink_0()
                        .border_r_1()
                        .border_color(gutter_border)
                        .text_right()
                        .text_xs()
                        .text_color(gutter_fg)
                        .child(format!("{}", idx + 1)),
                )
                .child(
                    div()
                        .flex_1()
                        .whitespace_nowrap()
                        .child(if line.is_empty() {
                            " ".to_string()
                        } else {
                            line.to_string()
                        }),
                );
            rows = rows.child(line_el);
        }
    }

    let mut container = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .bg(surface_bg)
        .child(
            div()
                .flex_1()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .child(rows)
                .overflow_scrollbar()
                .id("text-preview-scroll"),
        );

    let mut notes = Vec::new();
    if !search_query.is_empty() {
        notes.push(format!(
            "{match_count} {} (\"{search_query}\")",
            strings.unit_matches
        ));
    }
    if truncated {
        notes.push(format!(
            "{} ({encoding}, {} {})",
            strings.text_excerpt,
            strings.text_total,
            format_bytes(total_bytes)
        ));
    }
    if !notes.is_empty() {
        container = container.child(
            div()
                .px_3()
                .py(px(5.0))
                .border_t_1()
                .border_color(cx.theme().border.opacity(0.35))
                .text_xs()
                .text_color(note_muted)
                .child(notes.join(" · ")),
        );
    }

    container.into_any_element()
}
