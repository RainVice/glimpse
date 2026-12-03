use std::cmp::Ordering;

use glimpse_core::{Strings, TableSheet};
use gpui_kit::{base::Scrollbar, component::ActiveTheme, *};

use super::SearchMatcher;

const ROW_NUM_WIDTH: f32 = 44.0;
const COL_WIDTH: f32 = 152.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableSort {
    pub col: usize,
    pub ascending: bool,
}

pub struct TableViewProps<'a> {
    pub format: &'a str,
    pub sheets: &'a [TableSheet],
    pub active_sheet: usize,
    pub truncated: bool,
    pub search: &'a SearchMatcher,
    pub selected_cell: Option<(usize, usize)>,
    pub sort: Option<TableSort>,
    pub scroll_handle: &'a ScrollHandle,
    pub sheet_tabs: Option<AnyElement>,
    pub strings: &'a Strings,
}

/// Interactive spreadsheet & CSV table preview with:
/// - Smooth 2D scrolling (explicit `ScrollHandle` + computed content width, zero layout conflicts)
/// - Click-to-sort column headers (`▲` / `▼`)
/// - Clickable cell & row selection highlight for `Ctrl+C` and right-click Copy Cell / Row / Table
pub fn render_table_view<FSelectCell, FSortCol>(
    props: TableViewProps<'_>,
    on_select_cell: FSelectCell,
    on_sort_col: FSortCol,
    cx: &App,
) -> AnyElement
where
    FSelectCell: Fn(usize, usize, &mut Window, &mut App) + Clone + 'static,
    FSortCol: Fn(usize, &mut Window, &mut App) + Clone + 'static,
{
    let TableViewProps {
        format,
        sheets,
        active_sheet,
        truncated,
        search,
        selected_cell,
        sort,
        scroll_handle,
        sheet_tabs,
        strings,
    } = props;
    let border = cx.theme().border.opacity(0.38);
    let muted = cx.theme().muted_foreground;
    let primary = cx.theme().primary;
    let even_bg = cx.theme().table_even.opacity(0.42);
    let hover_bg = cx.theme().accent.opacity(0.14);
    let selected_row_bg = primary.opacity(0.10);
    let selected_cell_bg = primary.opacity(0.22);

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

    // Build filtered + optionally sorted row indices (keeps original index for copying).
    let mut row_indices: Vec<usize> = sheet
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| !search.is_active() || row.iter().any(|cell| search.is_match(cell)))
        .map(|(i, _)| i)
        .collect();

    if let Some(s) = sort {
        row_indices.sort_by(|&a, &b| {
            let va = sheet.rows[a].get(s.col).map(String::as_str).unwrap_or("");
            let vb = sheet.rows[b].get(s.col).map(String::as_str).unwrap_or("");
            let ord = match (va.trim().parse::<f64>(), vb.trim().parse::<f64>()) {
                (Ok(na), Ok(nb)) => na.partial_cmp(&nb).unwrap_or(Ordering::Equal),
                _ => va.to_ascii_lowercase().cmp(&vb.to_ascii_lowercase()),
            };
            if s.ascending { ord } else { ord.reverse() }
        });
    }

    let exact_table_width = ROW_NUM_WIDTH + col_count as f32 * (COL_WIDTH + 8.0) + 32.0;

    let mut table = div()
        .flex()
        .flex_col()
        .w(px(exact_table_width))
        .min_w_full();

    // Header row
    let mut hrow = div()
        .flex()
        .flex_row()
        .w_full()
        .flex_shrink_0()
        .bg(cx.theme().table_head.opacity(0.75))
        .border_b_1()
        .border_color(border)
        .px_3()
        .py_2()
        .gap_2()
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD);

    hrow = hrow.child(
        div()
            .w(px(ROW_NUM_WIDTH))
            .flex_shrink_0()
            .text_color(muted)
            .child("#"),
    );

    for col_idx in 0..col_count {
        let base_label = sheet
            .headers
            .get(col_idx)
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("Col {}", col_idx + 1));
        let sort_marker = match sort {
            Some(s) if s.col == col_idx && s.ascending => " ▲",
            Some(s) if s.col == col_idx => " ▼",
            _ => "",
        };
        let label = format!("{base_label}{sort_marker}");
        let sort_cb = on_sort_col.clone();

        hrow = hrow.child(
            div()
                .id(ElementId::Name(format!("tbl-head-{col_idx}").into()))
                .w(px(COL_WIDTH))
                .flex_shrink_0()
                .truncate()
                .cursor_pointer()
                .rounded_sm()
                .px_1()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, window, cx| sort_cb(col_idx, window, cx))
                .child(label),
        );
    }
    table = table.child(hrow);

    let shown = row_indices.len();
    for (display_idx, orig_row_idx) in row_indices.into_iter().enumerate() {
        let row = &sheet.rows[orig_row_idx];
        let is_row_selected = selected_cell.is_some_and(|(r, _)| r == orig_row_idx);

        let mut r = div()
            .flex()
            .flex_row()
            .w_full()
            .flex_shrink_0()
            .px_3()
            .py(px(5.0))
            .gap_2()
            .text_xs()
            .border_b_1()
            .border_color(border.opacity(0.35));

        if is_row_selected {
            r = r.bg(selected_row_bg);
        } else if display_idx % 2 == 1 {
            r = r.bg(even_bg);
        }

        r = r.child(
            div()
                .w(px(ROW_NUM_WIDTH))
                .flex_shrink_0()
                .text_color(if is_row_selected { primary } else { muted })
                .child(format!("{}", orig_row_idx + 1)),
        );

        for col_idx in 0..col_count {
            let val = row.get(col_idx).cloned().unwrap_or_default();
            let is_cell_selected = selected_cell == Some((orig_row_idx, col_idx));
            let is_cell_matched = search.is_active() && search.is_match(&val);
            let select_cb = on_select_cell.clone();

            let mut cell = div()
                .id(ElementId::Name(
                    format!("tbl-cell-{orig_row_idx}-{col_idx}").into(),
                ))
                .w(px(COL_WIDTH))
                .flex_shrink_0()
                .truncate()
                .px_1()
                .rounded_sm()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    select_cb(orig_row_idx, col_idx, window, cx);
                })
                .child(val);

            if is_cell_selected {
                cell = cell
                    .bg(selected_cell_bg)
                    .border_1()
                    .border_color(primary.opacity(0.7));
            } else if is_cell_matched {
                cell = cell.bg(Hsla::from(rgb(0xF59E0B)).opacity(0.24));
            }
            r = r.child(cell);
        }
        table = table.child(r);
    }

    let mut wrapper = div()
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .overflow_hidden();

    if let Some(tabs) = sheet_tabs {
        wrapper = wrapper.child(
            div()
                .px_3()
                .py_1()
                .flex_shrink_0()
                .border_b_1()
                .border_color(border)
                .child(tabs),
        );
    }

    let mut footer = format!(
        "{format} · {} \"{}\" · {} {}",
        strings.sheet_label, sheet.name, sheet.total_rows, strings.unit_rows
    );
    if search.is_active() {
        footer.push_str(&format!(" · {shown} {}", strings.unit_matches));
    } else if truncated {
        footer.push_str(&format!(" · {}", strings.table_truncated));
    }

    wrapper
        .child(
            div()
                .relative()
                .flex()
                .flex_1()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .child(
                    div()
                        .id("table-preview-viewport")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .w_full()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .h_full()
                        .overflow_scroll()
                        .track_scroll(scroll_handle)
                        .child(table),
                )
                .child(Scrollbar::vertical(scroll_handle))
                .child(Scrollbar::horizontal(scroll_handle)),
        )
        .child(
            div()
                .px_3()
                .py(px(5.0))
                .flex_shrink_0()
                .border_t_1()
                .border_color(border)
                .text_xs()
                .text_color(muted)
                .child(footer),
        )
        .into_any_element()
}
