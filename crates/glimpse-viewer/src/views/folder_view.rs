use glimpse_core::{DirectoryEntry, Strings, format_bytes};
use gpui_kit::{
    component::{ActiveTheme, scroll::ScrollableElement},
    prelude::FluentBuilder as _,
    *,
};

use super::{contains_ci, render_file_icon};

#[allow(clippy::too_many_arguments)]
pub fn render_folder_view<F>(
    entries: &[DirectoryEntry],
    file_count: u64,
    dir_count: u64,
    total_bytes: u64,
    truncated: bool,
    search_query: &str,
    strings: &Strings,
    mut on_open_entry: F,
    cx: &App,
) -> AnyElement
where
    F: FnMut(String, bool) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
{
    let border = cx.theme().border.opacity(0.35);
    let muted = cx.theme().muted_foreground;
    let even_bg = cx.theme().table_even.opacity(0.42);
    let hover_bg = cx.theme().accent.opacity(0.16);
    let surface_bg = cx.theme().background.opacity(0.74);
    let head_bg = cx.theme().table_head.opacity(0.65);

    let header = div()
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .px_4()
        .py(px(7.0))
        .gap_2()
        .bg(head_bg)
        .border_b_1()
        .border_color(border)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(muted)
        .child(div().flex_1().child(strings.col_name))
        .child(
            div()
                .w(px(96.0))
                .flex_shrink_0()
                .text_right()
                .child(strings.col_size),
        );

    let mut rows = div().flex().flex_col().w_full().py_1();
    let mut shown = 0usize;

    for (idx, entry) in entries.iter().enumerate() {
        if !search_query.is_empty() && !contains_ci(&entry.name, search_query) {
            continue;
        }
        let size_str = if entry.is_dir {
            "—".to_string()
        } else {
            format_bytes(entry.size)
        };
        let handler = on_open_entry(entry.name.clone(), entry.is_dir);

        let mut row = div()
            .id(("folder-entry-row", idx))
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .px_4()
            .py(px(6.0))
            .gap_2()
            .text_sm()
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |ev, window, cx| handler(ev, window, cx))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .flex_1()
                    .min_w(px(0.0))
                    .gap(px(8.0))
                    .child(render_file_icon(&entry.name, entry.is_dir, false, cx))
                    .child(
                        div()
                            .truncate()
                            .when(entry.is_dir, |d| d.font_weight(FontWeight::MEDIUM))
                            .child(entry.name.clone()),
                    ),
            )
            .child(
                div()
                    .w(px(96.0))
                    .flex_shrink_0()
                    .text_right()
                    .text_xs()
                    .text_color(muted)
                    .child(size_str),
            );
        if shown % 2 == 1 {
            row = row.bg(even_bg);
        }
        rows = rows.child(row);
        shown += 1;
    }

    let mut note = format!(
        "{dir_count} {} · {file_count} {} · {}",
        strings.unit_folders,
        strings.unit_files,
        format_bytes(total_bytes)
    );
    if !search_query.is_empty() {
        note.push_str(&format!(" · {shown} {}", strings.unit_matches));
    } else if truncated {
        note.push_str(&format!(" · {}", strings.folder_truncated));
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .size_full()
        .min_h(px(0.0))
        .bg(surface_bg)
        .child(header)
        .child(
            div()
                .flex_1()
                .size_full()
                .min_h(px(0.0))
                .child(rows)
                .overflow_y_scrollbar()
                .id("folder-view-scroll"),
        )
        .child(
            div()
                .px_4()
                .py(px(5.0))
                .border_t_1()
                .border_color(border)
                .text_xs()
                .text_color(muted)
                .child(note),
        )
        .into_any_element()
}
