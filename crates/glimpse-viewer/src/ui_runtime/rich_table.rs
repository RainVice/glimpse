use std::rc::Rc;

use glimpse_core::{InlineSpan, Strings, TableAlignment, TextSize, spans_plain_text};
use gpui_kit::{
    assets::IconName as LucideIcon,
    base::Scrollbar,
    component::{
        ActiveTheme,
        button::{Button, ButtonVariant, ButtonVariants},
    },
    prelude::FluentBuilder as _,
    *,
};

use super::{
    SearchMatcher,
    rich_text::{OpenUrlFn, RichTextStyleOpts, render_rich_text},
};

/// Callback invoked when the user clicks the hover-revealed expand button on a `UiNode::RichTable`.
pub type OpenTableModalFn = Rc<
    dyn Fn(
            Vec<Vec<InlineSpan>>,
            Vec<Vec<Vec<InlineSpan>>>,
            Vec<TableAlignment>,
            &mut Window,
            &mut App,
        ) + 'static,
>;

/// Computes pixel-aligned minimum widths for each column based on header + sample body text,
/// accounting for CJK full-width glyphs so tables stay readable without crushing narrow columns.
pub fn compute_table_column_widths(
    headers: &[Vec<InlineSpan>],
    rows: &[Vec<Vec<InlineSpan>>],
    modal_mode: bool,
) -> Vec<f32> {
    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);

    let (min_col, max_col) = if modal_mode {
        (96.0f32, 520.0f32)
    } else {
        (80.0f32, 340.0f32)
    };

    let mut widths = vec![min_col; col_count];
    let measure_spans = |spans: &[InlineSpan], bold_factor: f32| -> f32 {
        let plain = spans_plain_text(spans);
        let max_line_units = plain
            .lines()
            .map(|line| {
                line.chars().fold(
                    0.0f32,
                    |acc, c| {
                        if c.is_ascii() { acc + 1.0 } else { acc + 1.85 }
                    },
                )
            })
            .fold(0.0f32, f32::max);
        (max_line_units * 8.2 * bold_factor + 26.0).clamp(min_col, max_col)
    };

    for (c, cell) in headers.iter().enumerate().take(col_count) {
        widths[c] = widths[c].max(measure_spans(cell, 1.06));
    }
    for row in rows.iter().take(120) {
        for (c, cell) in row.iter().enumerate().take(col_count) {
            widths[c] = widths[c].max(measure_spans(cell, 1.0));
        }
    }

    widths
}

fn boldify_header_spans(spans: &[InlineSpan]) -> Vec<InlineSpan> {
    spans
        .iter()
        .cloned()
        .map(|sp| match sp {
            InlineSpan::Plain { text } => InlineSpan::Bold { text },
            InlineSpan::Italic { text } => InlineSpan::BoldItalic { text },
            other => other,
        })
        .collect()
}

/// Borrowed table schema & cell contents shared by inline and modal `RichTable` renderers.
#[derive(Clone, Copy)]
pub struct RichTableData<'a> {
    pub headers: &'a [Vec<InlineSpan>],
    pub rows: &'a [Vec<Vec<InlineSpan>>],
    pub alignments: &'a [TableAlignment],
}

/// Renders the shared core table rows (used identically by inline `UiNode::RichTable` cards and
/// the full-window table preview modal).
fn build_table_grid(
    data: RichTableData<'_>,
    col_widths: &[f32],
    search: &SearchMatcher,
    on_open_url: &OpenUrlFn,
    cx: &App,
) -> Div {
    let RichTableData {
        headers,
        rows,
        alignments,
    } = data;
    let is_dark = cx.theme().background.l < 0.5;
    let border = cx.theme().border.opacity(0.45);
    let hdr_bg = cx
        .theme()
        .secondary
        .opacity(if is_dark { 0.58 } else { 0.65 });
    let stripe_bg = cx
        .theme()
        .secondary
        .opacity(if is_dark { 0.16 } else { 0.22 });
    let total_w: f32 = col_widths.iter().sum::<f32>().max(120.0);
    let col_count = col_widths.len();

    let mut grid = div().flex().flex_col().w_full().min_w(px(total_w));

    let make_cell = |spans: &[InlineSpan], col_idx: usize, is_header: bool| {
        let w = col_widths.get(col_idx).copied().unwrap_or(100.0);
        let align = alignments
            .get(col_idx)
            .copied()
            .unwrap_or(TableAlignment::None);
        let rendered_spans = if is_header {
            boldify_header_spans(spans)
        } else {
            spans.to_vec()
        };
        let rt = render_rich_text(
            &rendered_spans,
            TextSize::Sm,
            RichTextStyleOpts {
                line_height: Some(1.45),
                ..Default::default()
            },
            search,
            None,
            Some(on_open_url.clone()),
            cx,
        );
        let mut cell = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_w(px(w))
            .px(px(12.0))
            .py(px(8.0))
            .items_center()
            .overflow_hidden();
        cell = match align {
            TableAlignment::Right => cell.justify_end(),
            TableAlignment::Center => cell.justify_center(),
            _ => cell.justify_start(),
        };
        if col_idx > 0 {
            cell = cell.border_l_1().border_color(border.opacity(0.45));
        }
        cell.child(rt)
    };

    if !headers.is_empty() {
        let mut hdr_row = div()
            .flex()
            .flex_row()
            .items_stretch()
            .w_full()
            .bg(hdr_bg)
            .border_b_1()
            .border_color(border);
        for c in 0..col_count {
            let cell_spans = headers.get(c).map(Vec::as_slice).unwrap_or(&[]);
            hdr_row = hdr_row.child(make_cell(cell_spans, c, true));
        }
        grid = grid.child(hdr_row);
    }

    for (r_idx, row) in rows.iter().enumerate() {
        let mut body_row = div()
            .flex()
            .flex_row()
            .items_stretch()
            .w_full()
            .when(r_idx > 0, |d| {
                d.border_t_1().border_color(border.opacity(0.55))
            })
            .when(r_idx % 2 == 1, |d| d.bg(stripe_bg));
        for c in 0..col_count {
            let cell_spans = row.get(c).map(Vec::as_slice).unwrap_or(&[]);
            body_row = body_row.child(make_cell(cell_spans, c, false));
        }
        grid = grid.child(body_row);
    }

    grid
}

/// Properties for rendering an inline [`UiNode::RichTable`](glimpse_core::UiNode::RichTable) card.
pub struct RichTableInlineProps<'a> {
    pub id: &'a str,
    pub data: RichTableData<'a>,
    pub expandable: bool,
    pub scroll_handle: &'a ScrollHandle,
    pub search: &'a SearchMatcher,
    pub strings: &'a Strings,
}

/// Renders an inline `UiNode::RichTable` card: fills 100% available width, never overflows its
/// parent bounds (strict internal horizontal scrolling), and reveals a floating top-right expand
/// button on hover when `expandable` is enabled.
pub fn render_rich_table_inline(
    props: RichTableInlineProps<'_>,
    on_open_url: &OpenUrlFn,
    on_expand: &OpenTableModalFn,
    cx: &App,
) -> AnyElement {
    let RichTableInlineProps {
        id,
        data,
        expandable,
        scroll_handle,
        search,
        strings,
    } = props;
    let is_dark = cx.theme().background.l < 0.5;
    let border = cx.theme().border.opacity(0.55);
    let card_bg = cx
        .theme()
        .secondary
        .opacity(if is_dark { 0.20 } else { 0.14 });
    let col_widths = compute_table_column_widths(data.headers, data.rows, false);
    let table_grid = build_table_grid(data, &col_widths, search, on_open_url, cx);

    let group_name: SharedString = format!("rich-tbl-grp-{id}").into();
    let h_viewport = div()
        .id(ElementId::Name(format!("rich-tbl-hscroll-{id}").into()))
        .w_full()
        .min_w(px(0.0))
        .overflow_x_scroll()
        .track_scroll(scroll_handle)
        .child(table_grid);

    let mut card = div()
        .relative()
        .group(group_name.clone())
        .w_full()
        .min_w(px(0.0))
        .my(px(4.0))
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(card_bg)
        .overflow_hidden()
        .child(h_viewport)
        .child(Scrollbar::horizontal(scroll_handle));

    if expandable {
        let headers_cl = data.headers.to_vec();
        let rows_cl = data.rows.to_vec();
        let aligns_cl = data.alignments.to_vec();
        let cb = on_expand.clone();
        let btn_bg = cx.theme().background.opacity(0.92);

        card = card.child(
            div()
                .absolute()
                .top(px(6.0))
                .right(px(6.0))
                .opacity(0.0)
                .group_hover(group_name, |st| st.opacity(1.0))
                .rounded(px(6.0))
                .bg(btn_bg)
                .border_1()
                .border_color(border)
                .shadow_sm()
                .child(
                    Button::new(ElementId::Name(format!("rich-tbl-expand-{id}").into()))
                        .with_variant(ButtonVariant::Ghost)
                        .compact()
                        .icon(LucideIcon::Maximize2)
                        .tooltip(strings.tip_expand_table)
                        .on_click(move |_, window, cx| {
                            cb(
                                headers_cl.clone(),
                                rows_cl.clone(),
                                aligns_cl.clone(),
                                window,
                                cx,
                            );
                        }),
                ),
        );
    }

    card.into_any_element()
}

/// Renders the host-native full-window table preview modal overlay (supports smooth 2D vertical +
/// horizontal scrolling when wide/tall, dismissed via `Esc`, backdrop click, or `×`).
pub fn render_table_modal_overlay(
    data: RichTableData<'_>,
    scroll_handles: (&ScrollHandle, &ScrollHandle),
    search: &SearchMatcher,
    strings: &Strings,
    on_open_url: &OpenUrlFn,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> AnyElement {
    let (h_scroll, v_scroll) = scroll_handles;
    let is_dark = cx.theme().background.l < 0.5;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border.opacity(0.55);
    let col_widths = compute_table_column_widths(data.headers, data.rows, true);
    let col_count = col_widths.len();
    let row_count = data.rows.len();

    let table_grid = build_table_grid(data, &col_widths, search, on_open_url, cx);

    let on_close = Rc::new(on_close);
    let close_backdrop = on_close.clone();
    let close_btn = on_close;

    let h_viewport = div()
        .id("table-modal-hscroll")
        .w_full()
        .min_w(px(0.0))
        .overflow_x_scroll()
        .track_scroll(h_scroll)
        .child(table_grid);

    let v_viewport = div()
        .id("table-modal-vscroll")
        .flex()
        .flex_col()
        .flex_1()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_y_scroll()
        .track_scroll(v_scroll)
        .child(h_viewport);

    let dialog = div()
        .flex()
        .flex_col()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .rounded(px(12.0))
        .bg(cx.theme().background)
        .border_1()
        .border_color(border)
        .shadow_lg()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .px_3()
                .h(px(42.0))
                .flex_shrink_0()
                .bg(cx
                    .theme()
                    .secondary
                    .opacity(if is_dark { 0.35 } else { 0.45 }))
                .border_b_1()
                .border_color(border)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .child(strings.table_modal_title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(format!("{row_count} × {col_count}")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(strings.table_modal_hint),
                        )
                        .child(
                            Button::new("table-modal-close")
                                .with_variant(ButtonVariant::Ghost)
                                .compact()
                                .icon(LucideIcon::X)
                                .tooltip(strings.tip_close)
                                .on_click(move |_, window, cx| close_btn(window, cx)),
                        ),
                ),
        )
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .child(v_viewport)
                .child(Scrollbar::vertical(v_scroll))
                .child(Scrollbar::horizontal(h_scroll)),
        );

    div()
        .id("glimpse-table-modal-overlay")
        .absolute()
        .inset_0()
        .p_4()
        .bg(Hsla::from(rgb(0x000000)).opacity(if is_dark { 0.68 } else { 0.48 }))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            close_backdrop(window, cx);
        })
        .child(dialog)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn computes_bounded_column_widths_for_ascii_and_cjk() {
        let headers = vec![
            vec![InlineSpan::Plain { text: "#".into() }],
            vec![InlineSpan::Plain {
                text: "说明描述".into(),
            }],
        ];
        let rows = vec![vec![
            vec![InlineSpan::Plain { text: "1".into() }],
            vec![InlineSpan::Plain {
                text: "这是一段比较长的中文说明内容用于测试自动列宽估算是否合理".into(),
            }],
        ]];

        let inline_w = compute_table_column_widths(&headers, &rows, false);
        assert_eq!(inline_w.len(), 2);
        assert!((80.0..=340.0).contains(&inline_w[0]));
        assert!(inline_w[1] > inline_w[0]);
        assert!(inline_w[1] <= 340.0);

        let modal_w = compute_table_column_widths(&headers, &rows, true);
        assert!(modal_w[1] >= inline_w[1]);
        assert!(modal_w[1] <= 520.0);
    }
}
