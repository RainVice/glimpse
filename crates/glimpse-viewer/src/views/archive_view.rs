use glimpse_core::{ArchiveEntry, format_bytes};
use gpui_kit::component::ActiveTheme;
use gpui_kit::*;

use super::contains_ci;

pub fn render_archive_view(
    format: &str,
    entries: &[ArchiveEntry],
    total_entries: usize,
    total_uncompressed: u64,
    truncated: bool,
    search_query: &str,
    cx: &App,
) -> AnyElement {
    let border = cx.theme().border;
    let muted = cx.theme().muted_foreground;
    let even_bg = cx.theme().table_even;

    let mut rows = div().flex().flex_col().w_full();
    let header = div()
        .flex()
        .flex_row()
        .w_full()
        .px_3()
        .py_2()
        .bg(cx.theme().table_head)
        .border_b_1()
        .border_color(border)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .child(div().flex_1().child("Path"))
        .child(div().w(px(100.0)).child("Size"))
        .child(div().w(px(100.0)).child("Packed"));
    rows = rows.child(header);

    let mut shown = 0usize;
    for entry in entries {
        if !search_query.is_empty() && !contains_ci(&entry.path, search_query) {
            continue;
        }
        let prefix = if entry.is_dir { "[DIR] " } else { "" };
        let size_str = if entry.is_dir {
            "—".to_string()
        } else {
            format_bytes(entry.uncompressed_size)
        };
        let packed_str = if entry.is_dir || entry.compressed_size == 0 {
            "—".to_string()
        } else {
            format_bytes(entry.compressed_size)
        };

        let mut row = div()
            .flex()
            .flex_row()
            .w_full()
            .px_3()
            .py_1()
            .text_xs()
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .child(format!("{prefix}{}", entry.path)),
            )
            .child(div().w(px(100.0)).text_color(muted).child(size_str))
            .child(div().w(px(100.0)).text_color(muted).child(packed_str));

        if shown % 2 == 1 {
            row = row.bg(even_bg);
        }
        rows = rows.child(row);
        shown += 1;
    }

    let mut summary = format!(
        "{format} · {total_entries} item(s) · {} uncompressed",
        format_bytes(total_uncompressed)
    );
    if !search_query.is_empty() {
        summary.push_str(&format!(" · showing {shown} match(es)"));
    } else if truncated {
        summary.push_str(" · list capped at 500 entries");
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .size_full()
        .min_h(px(0.0))
        .p_3()
        .gap_2()
        .child(
            div()
                .id("archive-scroll")
                .flex_1()
                .size_full()
                .overflow_scroll()
                .rounded_md()
                .border_1()
                .border_color(border)
                .child(rows),
        )
        .child(div().text_xs().text_color(muted).child(summary))
        .into_any_element()
}
