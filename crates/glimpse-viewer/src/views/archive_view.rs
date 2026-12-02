use glimpse_core::{ArchiveEntry, format_bytes};
use gpui_kit::component::ActiveTheme;
use gpui_kit::*;

use super::contains_ci;

#[allow(clippy::too_many_arguments)]
pub fn render_archive_view<F>(
    format: &str,
    entries: &[ArchiveEntry],
    total_entries: usize,
    total_uncompressed: u64,
    truncated: bool,
    search_query: &str,
    mut on_open_entry: F,
    cx: &App,
) -> AnyElement
where
    F: FnMut(String, usize) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
{
    let border = cx.theme().border.opacity(0.35);
    let muted = cx.theme().muted_foreground;
    let even_bg = cx.theme().table_even.opacity(0.45);
    let hover_bg = cx.theme().accent.opacity(0.18);
    let surface_bg = cx.theme().background.opacity(0.72);

    let mut rows = div().flex().flex_col().w_full();
    let header = div()
        .flex()
        .flex_row()
        .w_full()
        .px_4()
        .py_2()
        .bg(cx.theme().table_head.opacity(0.65))
        .border_b_1()
        .border_color(border)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(muted)
        .child(
            div()
                .flex_1()
                .child("Archive Entry (click any file to preview)"),
        )
        .child(div().w(px(92.0)).child("Size"))
        .child(div().w(px(92.0)).child("Packed"));
    rows = rows.child(header);

    let mut shown = 0usize;
    for (idx, entry) in entries.iter().enumerate() {
        if !search_query.is_empty() && !contains_ci(&entry.path, search_query) {
            continue;
        }
        let icon = if entry.is_dir { "▸ " } else { "· " };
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
            .id(("archive-entry", idx))
            .flex()
            .flex_row()
            .w_full()
            .px_4()
            .py(px(5.0))
            .text_xs()
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .child(format!("{icon}{}", entry.path)),
            )
            .child(div().w(px(92.0)).text_color(muted).child(size_str))
            .child(div().w(px(92.0)).text_color(muted).child(packed_str));

        if shown % 2 == 1 {
            row = row.bg(even_bg);
        }

        if !entry.is_dir {
            let handler = on_open_entry(entry.path.clone(), idx);
            row = row
                .cursor_pointer()
                .hover(move |style| style.bg(hover_bg))
                .on_click(move |ev, window, cx| handler(ev, window, cx));
        }

        rows = rows.child(row);
        shown += 1;
    }

    let mut summary = format!(
        "{format} · {total_entries} items · {} uncompressed",
        format_bytes(total_uncompressed)
    );
    if !search_query.is_empty() {
        summary.push_str(&format!(" · {shown} match(es)"));
    } else if truncated {
        summary.push_str(" · first 500 entries");
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .size_full()
        .min_h(px(0.0))
        .bg(surface_bg)
        .child(
            div()
                .id("archive-scroll")
                .flex_1()
                .size_full()
                .overflow_scroll()
                .child(rows),
        )
        .child(
            div()
                .px_4()
                .py_1()
                .border_t_1()
                .border_color(border)
                .text_xs()
                .text_color(muted)
                .child(summary),
        )
        .into_any_element()
}
