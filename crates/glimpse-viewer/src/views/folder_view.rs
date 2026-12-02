use glimpse_core::{DirectoryEntry, format_bytes};
use gpui_kit::component::ActiveTheme;
use gpui_kit::*;

use super::contains_ci;

pub fn render_folder_view(
    entries: &[DirectoryEntry],
    file_count: u64,
    dir_count: u64,
    total_bytes: u64,
    truncated: bool,
    search_query: &str,
    cx: &App,
) -> AnyElement {
    let border = cx.theme().border;
    let muted = cx.theme().muted_foreground;
    let even_bg = cx.theme().table_even;

    let mut rows = div().flex().flex_col().w_full();
    let mut shown = 0usize;

    for entry in entries {
        if !search_query.is_empty() && !contains_ci(&entry.name, search_query) {
            continue;
        }
        let prefix = if entry.is_dir { "[DIR] " } else { "      " };
        let size_str = if entry.is_dir {
            "—".to_string()
        } else {
            format_bytes(entry.size)
        };
        let mut row = div()
            .flex()
            .flex_row()
            .justify_between()
            .w_full()
            .px_3()
            .py_1()
            .text_sm()
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .child(format!("{prefix}{}", entry.name)),
            )
            .child(div().text_color(muted).child(size_str));
        if shown % 2 == 1 {
            row = row.bg(even_bg);
        }
        rows = rows.child(row);
        shown += 1;
    }

    let mut note = format!(
        "{dir_count} folder(s) · {file_count} file(s) · {}",
        format_bytes(total_bytes)
    );
    if !search_query.is_empty() {
        note.push_str(&format!(" · showing {shown} match(es)"));
    } else if truncated {
        note.push_str(" · first 200 items shown");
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
                .id("folder-scroll")
                .flex_1()
                .size_full()
                .overflow_scroll()
                .rounded_md()
                .border_1()
                .border_color(border)
                .child(rows),
        )
        .child(div().text_xs().text_color(muted).child(note))
        .into_any_element()
}
