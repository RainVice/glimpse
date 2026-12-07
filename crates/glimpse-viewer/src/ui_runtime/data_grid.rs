use std::rc::Rc;

use glimpse_core::{EventTarget, GridCell, GridColumn, GridRow, TableAlignment};
use gpui_kit::{
    assets::IconName as LucideIcon,
    base::Scrollbar,
    component::{ActiveTheme, Icon},
    prelude::FluentBuilder as _,
    *,
};

use crate::islands::ISLAND_PANEL_HEADER_HEIGHT;

use super::{SearchMatcher, active_accent_colors, rich_text::build_inline_spans};

const GRID_OVERSCAN: usize = 12;

/// Properties for rendering a virtualized [`UiNode::DataGrid`](glimpse_core::UiNode::DataGrid).
pub struct DataGridProps<'a> {
    pub id: &'a str,
    pub columns: &'a [GridColumn],
    pub rows: &'a [GridRow],
    pub sort_col: Option<usize>,
    pub sort_asc: bool,
    pub striped: bool,
    pub compact: bool,
    pub show_header: bool,
    pub empty_message: Option<&'a str>,
    pub on_sort: Option<&'a EventTarget>,
    pub selected_cell: Option<(usize, usize)>,
    pub active_match_row: Option<usize>,
}

/// Renders a generic virtualized multi-column `UiNode::DataGrid` natively in GPUI.
///
/// Powers directory browsers, archive trees, CSV/Excel spreadsheets, and Markdown tables
/// uniformly with refined Islands column headers, vector sort chevrons, tree indentation
/// (`row.depth`), cell selection, search match highlights, and O(1) virtual scrolling.
pub fn render_data_grid<FRender, FDispatch, FSelectCell>(
    props: DataGridProps<'_>,
    scroll_handle: &ScrollHandle,
    search: &SearchMatcher,
    render_node: FRender,
    on_dispatch: FDispatch,
    on_select_cell: FSelectCell,
    cx: &App,
) -> AnyElement
where
    FRender: Fn(&glimpse_core::UiNode) -> AnyElement,
    FDispatch: Fn(EventTarget, &mut Window, &mut App) + Clone + 'static,
    FSelectCell: Fn(String, usize, usize, &mut Window, &mut App) + Clone + 'static,
{
    let DataGridProps {
        id,
        columns,
        rows,
        sort_col,
        sort_asc,
        striped,
        compact,
        show_header,
        empty_message,
        on_sort,
        selected_cell,
        active_match_row,
    } = props;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border.opacity(0.35);
    let header_bg = cx.theme().secondary.opacity(0.12);
    let stripe_bg = cx.theme().secondary.opacity(0.18);
    let hover_bg = cx.theme().secondary.opacity(0.5);
    let (accent_base, accent_fg, accent_bg) = active_accent_colors(cx);
    let match_bg = Hsla::from(rgb(0xF59E0B)).opacity(0.12);
    let active_match_bg = Hsla::from(rgb(0xF97316)).opacity(0.22);

    let on_dispatch = Rc::new(on_dispatch);
    let on_select_cell = Rc::new(on_select_cell);

    let vp_w: f32 = scroll_handle.bounds().size.width.into();
    let col_widths = compute_responsive_column_widths(columns, vp_w);

    let render_header = show_header && !columns.is_empty();
    let header_row = render_header.then(|| {
        // Unified 34px translucent Islands header bar (replaces clunky solid grey table strip).
        let mut header = div()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .min_w(px(0.0))
            .h(px(ISLAND_PANEL_HEADER_HEIGHT))
            .pl_3()
            .pr(px(16.0))
            .gap_2()
            .flex_shrink_0()
            .bg(header_bg)
            .border_b_1()
            .border_color(border)
            .text_size(px(11.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(muted);

        for (col_idx, col) in columns.iter().enumerate() {
            let is_sorted = sort_col == Some(col_idx);
            let mut cell = apply_col_layout(
                div()
                    .id(ElementId::Name(format!("grid-{id}-hdr-{col_idx}").into()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(if is_sorted { fg } else { muted }),
                col,
                col_widths[col_idx],
            );

            if col.sortable
                && let Some(sort_target) = on_sort
            {
                let target = with_sort_col_payload(sort_target, col_idx);
                let cb = Rc::clone(&on_dispatch);
                cell = cell
                    .cursor_pointer()
                    .rounded_md()
                    .px(px(5.0))
                    .py(px(3.0))
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, window, cx| {
                        cb(target.clone(), window, cx);
                    });
            }

            cell = cell.child(div().truncate().child(col.label.clone()));
            if is_sorted {
                cell = cell.child(
                    Icon::new(if sort_asc {
                        LucideIcon::ChevronUp
                    } else {
                        LucideIcon::ChevronDown
                    })
                    .size(px(12.0))
                    .text_color(accent_fg)
                    .flex_shrink_0(),
                );
            }
            header = header.child(cell);
        }
        header
    });

    if rows.is_empty() {
        return div()
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .when_some(header_row, |d, h| d.child(h))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .w_full()
                    .items_center()
                    .justify_center()
                    .p_6()
                    .text_sm()
                    .text_color(muted)
                    .child(empty_message.unwrap_or("Empty").to_string()),
            )
            .into_any_element();
    }

    let row_h = if compact { 26.0 } else { 32.0 };
    let cur_y: f32 = (-scroll_handle.offset().y).into();
    let vp_h: f32 = scroll_handle.bounds().size.height.into();
    let vp_h = if vp_h.is_finite() && vp_h > 32.0 {
        vp_h
    } else {
        640.0
    };
    let total = rows.len();
    let first = ((cur_y.max(0.0) / row_h).floor() as usize).min(total);
    let vis = ((vp_h / row_h).ceil() as usize).max(1);
    let start = first.saturating_sub(GRID_OVERSCAN).min(total);
    let end = first
        .saturating_add(vis)
        .saturating_add(GRID_OVERSCAN)
        .min(total);
    let top_spacer = start as f32 * row_h;
    let bottom_spacer = total.saturating_sub(end) as f32 * row_h;

    let mut body = div().flex().flex_col().w_full().min_w(px(0.0));
    if top_spacer > 0.5 {
        body = body.child(div().w_full().h(px(top_spacer)).flex_shrink_0());
    }

    for (row_idx, row_data) in rows.iter().enumerate().take(end).skip(start) {
        let is_match = search.is_active() && search.is_match(&row_data.searchable_text);
        let is_active_match = active_match_row == Some(row_idx) && is_match;

        let mut row_el = div()
            .id(ElementId::Name(format!("grid-{id}-r-{row_idx}").into()))
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .min_w(px(0.0))
            .h(px(row_h))
            .pl_3()
            .pr(px(16.0))
            .gap_2()
            .flex_shrink_0()
            .border_b_1()
            .border_color(border.opacity(0.4))
            .text_xs()
            .text_color(fg);

        if row_data.selected {
            row_el = row_el.bg(accent_bg);
        } else if is_active_match {
            row_el = row_el.bg(active_match_bg);
        } else if is_match {
            row_el = row_el.bg(match_bg);
        } else if striped && row_idx % 2 == 1 {
            row_el = row_el.bg(stripe_bg);
        }

        if let Some(target) = row_data.on_click.clone() {
            let cb = Rc::clone(&on_dispatch);
            row_el = row_el
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, window, cx| {
                    cb(target.clone(), window, cx);
                });
        } else {
            row_el = row_el.hover(move |s| s.bg(hover_bg.opacity(0.55)));
        }

        for (col_idx, col) in columns.iter().enumerate() {
            let is_cell_selected = selected_cell == Some((row_idx, col_idx));
            let mut cell_div = apply_col_layout(
                div()
                    .id(ElementId::Name(
                        format!("grid-{id}-c-{row_idx}-{col_idx}").into(),
                    ))
                    .flex()
                    .flex_row()
                    .items_center()
                    .h_full()
                    .overflow_hidden()
                    .whitespace_nowrap(),
                col,
                col_widths[col_idx],
            );

            if col_idx == 0 && row_data.depth > 0 {
                cell_div = cell_div.pl(px(f32::from(row_data.depth.min(10)) * 16.0));
            }

            if is_cell_selected {
                cell_div = cell_div
                    .bg(accent_bg)
                    .border_1()
                    .border_color(accent_base.opacity(0.65))
                    .rounded_sm()
                    .px_1();
            }

            if row_data.on_click.is_none() {
                let grid_id = id.to_string();
                let sel_cb = Rc::clone(&on_select_cell);
                cell_div = cell_div.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    sel_cb(grid_id.clone(), row_idx, col_idx, window, cx);
                });
            }

            let cell_content: AnyElement = match row_data.cells.get(col_idx) {
                Some(GridCell::Text { text }) => {
                    if search.is_active() {
                        let ranges = search.find_ranges(text);
                        if !ranges.is_empty() {
                            let bg = if is_active_match {
                                Hsla::from(rgb(0xF97316)).opacity(0.45)
                            } else {
                                Hsla::from(rgb(0xF59E0B)).opacity(0.30)
                            };
                            let hl: Vec<_> = ranges
                                .into_iter()
                                .map(|r| {
                                    (
                                        r,
                                        HighlightStyle {
                                            background_color: Some(bg),
                                            ..Default::default()
                                        },
                                    )
                                })
                                .collect();
                            div()
                                .truncate()
                                .child(StyledText::new(text.clone()).with_highlights(hl))
                                .into_any_element()
                        } else {
                            div().truncate().child(text.clone()).into_any_element()
                        }
                    } else {
                        div().truncate().child(text.clone()).into_any_element()
                    }
                }
                Some(GridCell::Rich { spans }) => {
                    let (plain, hl, _) = build_inline_spans(spans, search, is_active_match, cx);
                    if hl.is_empty() {
                        div().truncate().child(plain).into_any_element()
                    } else {
                        div()
                            .truncate()
                            .child(StyledText::new(plain).with_highlights(hl))
                            .into_any_element()
                    }
                }
                Some(GridCell::Node { node }) => render_node(node),
                None => div().into_any_element(),
            };

            row_el = row_el.child(cell_div.child(cell_content));
        }

        body = body.child(row_el);
    }

    if bottom_spacer > 0.5 {
        body = body.child(div().w_full().h(px(bottom_spacer)).flex_shrink_0());
    }

    let viewport = div()
        .id(ElementId::Name(format!("grid-scroll-{id}").into()))
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_y_scroll()
        .track_scroll(scroll_handle)
        .child(body);

    div()
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .when_some(header_row, |d, h| d.child(h))
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .child(viewport)
                .child(Scrollbar::vertical(scroll_handle)),
        )
        .into_any_element()
}

fn compute_responsive_column_widths(columns: &[GridColumn], viewport_w: f32) -> Vec<f32> {
    let base: Vec<f32> = columns
        .iter()
        .map(|col| {
            if col.width_weight <= 0.01 {
                col.min_width.max(48.0)
            } else {
                col.min_width.max(40.0)
            }
        })
        .collect();

    if columns.is_empty() || !viewport_w.is_finite() || viewport_w <= 64.0 {
        return base;
    }

    let gaps = columns.len().saturating_sub(1) as f32 * 8.0;
    let avail = (viewport_w - 28.0 - gaps).max(80.0);
    let total_base: f32 = base.iter().sum();
    if total_base <= avail {
        return base;
    }

    let mut out = base;
    let mut excess = total_base - avail;
    for (idx, col) in columns.iter().enumerate() {
        if col.width_weight > 0.01 && excess > 0.0 {
            let floor = 64.0f32.min(out[idx]);
            let reducible = (out[idx] - floor).max(0.0);
            let cut = reducible.min(excess);
            out[idx] -= cut;
            excess -= cut;
        }
    }
    if excess > 0.5 {
        let cur_total: f32 = out.iter().sum();
        if cur_total > 0.0 {
            let scale = (avail / cur_total).clamp(0.45, 1.0);
            for w in &mut out {
                *w = (*w * scale).max(40.0);
            }
        }
    }
    out
}

fn apply_col_layout(mut el: Stateful<Div>, col: &GridColumn, eff_min_w: f32) -> Stateful<Div> {
    if col.width_weight <= 0.01 {
        el = el.w(px(eff_min_w.max(40.0))).flex_shrink_0();
    } else {
        el = el.flex_1().min_w(px(eff_min_w.max(40.0)));
        if let Some(max_w) = col.max_width {
            el = el.max_w(px(max_w));
        }
    }
    match col.align {
        TableAlignment::Right => el.justify_end(),
        TableAlignment::Center => el.justify_center(),
        TableAlignment::Left | TableAlignment::None => el.justify_start(),
    }
}

fn with_sort_col_payload(base: &EventTarget, col_idx: usize) -> EventTarget {
    match base {
        EventTarget::Plugin { event_id, .. } => EventTarget::Plugin {
            event_id: event_id.clone(),
            payload: Some(col_idx.to_string()),
        },
        EventTarget::Contributor {
            plugin_id,
            capability,
            action_id,
            busy_label,
            ..
        } => EventTarget::Contributor {
            plugin_id: plugin_id.clone(),
            capability: capability.clone(),
            action_id: action_id.clone(),
            payload: Some(col_idx.to_string()),
            busy_label: busy_label.clone(),
        },
        EventTarget::Host { effect } => EventTarget::Host {
            effect: effect.clone(),
        },
    }
}
