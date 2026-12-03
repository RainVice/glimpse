use glimpse_core::{Strings, TableSheet};
use gpui_kit::{
    component::{ActiveTheme, scroll::ScrollableElement},
    *,
};

use super::contains_ci;

#[allow(clippy::too_many_arguments)]
pub fn render_table_view(
    format: &str,
    sheets: &[TableSheet],
    active_sheet: usize,
    truncated: bool,
    search_query: &str,
    sheet_tabs: Option<AnyElement>,
    strings: &Strings,
    cx: &App,
) -> AnyElement {
    let border = cx.theme().border.opacity(0.35);
    let muted = cx.theme().muted_foreground;
    let even_bg = cx.theme().table_even.opacity(0.45);
    let surface_bg = cx.theme().background.opacity(0.76);

    let Some(sheet) = sheets.get(active_sheet).or_else(|| sheets.first()) else {
        return div()
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(muted)
            .child(strings.empty_spreadsheet)
            .into_any_element();
    };

    let col_count = sheet
        .headers
        .len()
        .max(sheet.rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);

    let mut table = div().flex().flex_col().w_full();

    if !sheet.headers.is_empty() {
        let mut hrow = div()
            .flex()
            .flex_row()
            .bg(cx.theme().table_head.opacity(0.70))
            .border_b_1()
            .border_color(border)
            .px_3()
            .py_2()
            .gap_2()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD);
        hrow = hrow.child(
            div()
                .w(px(36.0))
                .flex_shrink_0()
                .text_color(muted)
                .child("#"),
        );
        for col_idx in 0..col_count {
            let label = sheet.headers.get(col_idx).cloned().unwrap_or_default();
            hrow = hrow.child(div().w(px(144.0)).flex_shrink_0().truncate().child(label));
        }
        table = table.child(hrow);
    }

    let mut shown = 0usize;
    for (row_idx, row) in sheet.rows.iter().enumerate() {
        if !search_query.is_empty() && !row.iter().any(|cell| contains_ci(cell, search_query)) {
            continue;
        }
        let mut r = div().flex().flex_row().px_3().py(px(5.0)).gap_2().text_xs();
        if shown % 2 == 1 {
            r = r.bg(even_bg);
        }
        r = r.child(
            div()
                .w(px(36.0))
                .flex_shrink_0()
                .text_color(muted)
                .child(format!("{}", row_idx + 1)),
        );
        for col_idx in 0..col_count {
            let val = row.get(col_idx).cloned().unwrap_or_default();
            r = r.child(div().w(px(144.0)).flex_shrink_0().truncate().child(val));
        }
        table = table.child(r);
        shown += 1;
    }

    let mut wrapper = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .bg(surface_bg);

    if let Some(tabs) = sheet_tabs {
        wrapper = wrapper.child(
            div()
                .px_3()
                .py_1()
                .border_b_1()
                .border_color(border)
                .child(tabs),
        );
    }

    let mut footer = format!(
        "{format} · {} \"{}\" · {} {}",
        strings.sheet_label, sheet.name, sheet.total_rows, strings.unit_rows
    );
    if !search_query.is_empty() {
        footer.push_str(&format!(" · {shown} {}", strings.unit_matches));
    } else if truncated {
        footer.push_str(&format!(" · {}", strings.table_truncated));
    }

    wrapper
        .child(
            div()
                .flex_1()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .child(table)
                .overflow_scrollbar()
                .id("table-view-scroll"),
        )
        .child(
            div()
                .px_3()
                .py(px(5.0))
                .border_t_1()
                .border_color(border)
                .text_xs()
                .text_color(muted)
                .child(footer),
        )
        .into_any_element()
}
