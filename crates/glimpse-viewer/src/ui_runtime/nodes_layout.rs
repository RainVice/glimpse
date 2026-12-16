use std::rc::Rc;

use glimpse_core::{
    Align, Direction, GridColumn, GridRow, InlineSpan, Justify, ListItem, SurfaceStyle, TabItem,
    TableAlignment, UiNode, WebFrameSource,
};
use glimpse_ui::*;

use super::{
    UiRenderEnv, active_accent_colors,
    data_grid::{DataGridProps, render_data_grid},
    map_icon, media_stage, render_ui_node,
    rich_table::{RichTableData, RichTableInlineProps, render_rich_table_inline},
    virtual_list::{VirtualListLayoutOpts, VirtualListProps, render_virtual_list},
};

pub(super) fn render_stack_node(node: &UiNode, env: &UiRenderEnv<'_>, cx: &App) -> AnyElement {
    render_stack_node_with_fill(node, env, cx, true)
}

fn render_stack_node_with_fill(
    node: &UiNode,
    env: &UiRenderEnv<'_>,
    cx: &App,
    allow_vertical_fill: bool,
) -> AnyElement {
    let UiNode::Stack {
        direction,
        gap,
        padding,
        align,
        justify,
        surface,
        border: has_border,
        rounded,
        fill,
        max_width,
        children,
    } = node
    else {
        unreachable!();
    };
    let t = cx.theme();
    let border = t.line;

    let mut el = div().flex().min_w(px(0.0));
    el = match direction {
        Direction::Column => el.flex_col(),
        Direction::Row => el.flex_row(),
    };
    if *gap > 0.0 {
        el = el.gap(px(*gap));
    }
    if *padding > 0.0 {
        el = el.p(px(*padding));
    }
    el = match align {
        Align::Stretch => el.items_stretch(),
        Align::Start => el.items_start(),
        Align::Center => el.items_center(),
        Align::End => el.items_end(),
    };
    el = match justify {
        Justify::Start => el.justify_start(),
        Justify::Center => el.justify_center(),
        Justify::End => el.justify_end(),
        Justify::Between => el.justify_between(),
    };
    el = match surface {
        SurfaceStyle::None => el,
        SurfaceStyle::Secondary => el.bg(t.wash),
        SurfaceStyle::Card => el.bg(t.wash),
        SurfaceStyle::Code => el.bg(t.wash),
        SurfaceStyle::PanelHeader => el
            .w_full()
            .min_w(px(0.0))
            .h(t.panel_header_height())
            .pl_3()
            .pr_2()
            .flex_shrink_0()
            .bg(t.wash)
            .border_b_1()
            .border_color(t.line),
        SurfaceStyle::AccentSoft => el.bg(t.signal_wash),
        SurfaceStyle::WarningSoft => el.bg(t.warning.opacity(0.14)),
        SurfaceStyle::DangerSoft => el.bg(t.danger_surface),
    };
    if *has_border {
        el = el.border_1().border_color(border);
    }
    if *rounded {
        el = el.rounded(px(6.0));
    }
    if *has_border || *rounded {
        el = el.overflow_hidden();
    }
    if *fill {
        if allow_vertical_fill {
            el = el.flex_1().w_full().min_h(px(0.0)).overflow_hidden();
        } else {
            el = el.w_full();
        }
    }
    if let Some(mw) = max_width {
        el = el.w_full().max_w(px(*mw));
    }
    for child in children {
        el = el.child(render_ui_node(child, env, cx));
    }
    el.into_any_element()
}

pub(super) fn render_scroll_node(
    id: &str,
    horizontal: bool,
    child: &UiNode,
    env: &UiRenderEnv<'_>,
    cx: &App,
) -> AnyElement {
    let handle = env
        .surface
        .scroll_handles
        .get(id)
        .cloned()
        .unwrap_or_else(ScrollHandle::new);
    if horizontal {
        let viewport = div()
            .id(ElementId::Name(format!("hscroll-{id}").into()))
            .w_full()
            .min_w(px(0.0))
            .overflow_x_scroll()
            .track_scroll(&handle)
            .child(render_ui_node(child, env, cx));
        div()
            .relative()
            .w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .child(viewport)
            .child(Scrollbar::horizontal(&handle))
            .into_any_element()
    } else {
        // Direct children of a vertical scroll viewport must expand to their intrinsic content
        // height; strip `fill`'s height-clamping (`flex_1 + min_h(0) + overflow_hidden`) and wrap
        // in a non-shrinking full-width container so plugins cannot accidentally block scrolling.
        let content = match child {
            UiNode::Stack { .. } => render_stack_node_with_fill(child, env, cx, false),
            _ => render_ui_node(child, env, cx),
        };
        let viewport = div()
            .id(ElementId::Name(format!("scroll-{id}").into()))
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&handle)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .flex_shrink_0()
                    .child(content),
            );

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .child(viewport)
            .child(Scrollbar::vertical(&handle))
            .into_any_element()
    }
}

pub(super) fn render_split_node(node: &UiNode, env: &UiRenderEnv<'_>, cx: &App) -> AnyElement {
    let UiNode::Split {
        id,
        left_width,
        min_left_width,
        max_left_width,
        left,
        right,
    } = node
    else {
        unreachable!();
    };
    if let UiNode::EmbeddedPreview { slot_id, .. } = right.as_ref()
        && env.active_embedded_slot != Some(slot_id.as_str())
    {
        return render_ui_node(left, env, cx);
    }
    let width = env.pane_widths.get(id).copied().unwrap_or(*left_width);
    let left_el = render_ui_node(left, env, cx);
    let right_el = render_ui_node(right, env, cx);
    let start_resize = Rc::clone(&env.callbacks.on_start_resize);
    render_framed_workspace(
        FrameStyle::Unified,
        vec![
            WorkspacePane::left_sidebar(
                id.clone(),
                width,
                *min_left_width,
                *max_left_width,
                left_el,
            ),
            WorkspacePane::center(format!("{id}-right"), right_el),
        ],
        env.active_resize.map(|r| r.pane_id.as_str()),
        move |pane_id, w, min_w, max_w, side, sx, window, cx| {
            start_resize(pane_id, w, min_w, max_w, side, sx, window, cx);
        },
        cx,
    )
}

pub(super) fn render_tabs_node(
    id: &str,
    active: &str,
    tabs: &[TabItem],
    env: &UiRenderEnv<'_>,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border.opacity(0.55);
    let (_, accent_fg, accent_bg) = active_accent_colors(cx);
    let hover_bg = cx.theme().secondary.opacity(0.6);
    let mut tab_bar = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .px_2()
        .py_1()
        .flex_shrink_0()
        .border_b_1()
        .border_color(border)
        .bg(cx.theme().secondary.opacity(0.35));

    for tab in tabs {
        let is_active = tab.id == active;
        let mut pill = div()
            .id(ElementId::Name(format!("tab-{id}-{}", tab.id).into()))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .py(px(3.0))
            .rounded_md()
            .text_xs()
            .font_weight(if is_active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::NORMAL
            })
            .text_color(if is_active { accent_fg } else { muted });
        if is_active {
            pill = pill.bg(accent_bg);
        } else {
            pill = pill.hover(move |s| s.bg(hover_bg));
        }
        if let Some(icon_tok) = tab.icon {
            pill = pill.child(
                Icon::new(map_icon(icon_tok))
                    .size(px(12.0))
                    .text_color(if is_active { accent_fg } else { muted }),
            );
        }
        pill = pill.child(tab.label.clone());
        if let Some(target) = tab.on_select.clone() {
            let cb = Rc::clone(&env.callbacks.on_dispatch);
            pill = pill.cursor_pointer().on_click(move |_, window, cx| {
                cb(target.clone(), window, cx);
            });
        }
        tab_bar = tab_bar.child(pill);
    }

    let active_body = tabs
        .iter()
        .find(|t| t.id == active)
        .or_else(|| tabs.first())
        .map(|t| render_ui_node(&t.body, env, cx))
        .unwrap_or_else(|| div().into_any_element());

    div()
        .flex()
        .flex_col()
        .flex_1()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .child(tab_bar)
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .child(active_body),
        )
        .into_any_element()
}

pub(super) fn render_virtual_list_node(
    id: &str,
    items: &[ListItem],
    fixed_item_height: Option<f32>,
    layout: VirtualListLayoutOpts,
    empty_message: Option<&str>,
    env: &UiRenderEnv<'_>,
    cx: &App,
) -> AnyElement {
    let handle = env
        .surface
        .scroll_handles
        .get(id)
        .cloned()
        .unwrap_or_else(ScrollHandle::new);
    let synced_active_idx = env.surface.synced_list_active.get(id).copied();
    let dispatch = Rc::clone(&env.callbacks.on_dispatch);
    render_virtual_list(
        VirtualListProps {
            id,
            items,
            fixed_item_height,
            layout,
            empty_message: Some(empty_message.unwrap_or(env.strings.empty_items)),
            active_match_idx: env.active_match_index,
            synced_active_idx,
        },
        &handle,
        env.search,
        |child, _idx| render_ui_node(child, env, cx),
        move |target, window, cx| dispatch(target, window, cx),
        cx,
    )
}

pub(super) fn render_data_grid_node(node: &UiNode, env: &UiRenderEnv<'_>, cx: &App) -> AnyElement {
    let UiNode::DataGrid {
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
    } = node
    else {
        unreachable!();
    };
    let handle = env
        .surface
        .scroll_handles
        .get(id)
        .cloned()
        .unwrap_or_else(ScrollHandle::new);
    let selected_cell = env.surface.grid_selections.get(id).copied();
    let dispatch = Rc::clone(&env.callbacks.on_dispatch);
    let select_cell = Rc::clone(&env.callbacks.on_select_cell);
    render_data_grid(
        DataGridProps {
            id,
            columns: columns as &[GridColumn],
            rows: rows as &[GridRow],
            sort_col: *sort_col,
            sort_asc: *sort_asc,
            striped: *striped,
            compact: *compact,
            show_header: *show_header,
            empty_message: Some(empty_message.as_deref().unwrap_or(env.strings.empty_items)),
            on_sort: on_sort.as_ref(),
            selected_cell,
            active_match_row: env.active_match_index,
        },
        &handle,
        env.search,
        |child| render_ui_node(child, env, cx),
        move |target, window, cx| dispatch(target, window, cx),
        move |gid, r, c, window, cx| select_cell(gid, r, c, window, cx),
        cx,
    )
}

pub(super) fn render_rich_table_node(
    id: &str,
    headers: &[Vec<InlineSpan>],
    rows: &[Vec<Vec<InlineSpan>>],
    alignments: &[TableAlignment],
    expandable: bool,
    env: &UiRenderEnv<'_>,
    cx: &App,
) -> AnyElement {
    let handle = env
        .surface
        .scroll_handles
        .get(id)
        .cloned()
        .unwrap_or_else(ScrollHandle::new);
    render_rich_table_inline(
        RichTableInlineProps {
            id,
            data: RichTableData {
                headers,
                rows,
                alignments,
            },
            expandable,
            scroll_handle: &handle,
            search: env.search,
            strings: env.strings,
        },
        &env.callbacks.on_open_url,
        &env.callbacks.on_open_table_modal,
        cx,
    )
}

pub(super) fn render_web_frame_node(
    id: &str,
    source: &WebFrameSource,
    checkerboard_bg: bool,
    env: &UiRenderEnv<'_>,
    cx: &App,
) -> AnyElement {
    let is_dark = cx.theme().background.l < 0.5;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let bounds_cell = Rc::clone(&env.surface.webview_bounds);
    let wake = std::sync::Arc::clone(env.maintenance_wake);
    let probe = canvas(
        move |bounds, _, _| {
            if bounds_cell.replace(Some(bounds)) != Some(bounds) {
                wake.notify();
            }
        },
        |_, _, _, _| {},
    )
    .size_full();

    let status_msg = if !env.webview_supported {
        Some(env.strings.webview_unavailable.to_string())
    } else if let Some(err) = env.webview_error {
        Some(format!("{}: {err}", env.strings.webview_unavailable))
    } else if !env.webview_visible {
        Some(match source {
            WebFrameSource::Url { url } => {
                format!("{} ({url})", env.strings.webview_loading)
            }
            _ => env.strings.webview_loading.to_string(),
        })
    } else {
        None
    };

    let mut host_box = div()
        .id(ElementId::Name(format!("webframe-{id}").into()))
        .relative()
        .flex()
        .flex_1()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .bg(if checkerboard_bg {
            Hsla::from(rgb(if is_dark { 0x1E2025 } else { 0xF5F6F8 }))
        } else {
            cx.theme().background
        });

    if checkerboard_bg {
        host_box = host_box.child(
            div()
                .absolute()
                .inset_0()
                .child(media_stage::checkerboard_canvas(is_dark)),
        );
    }

    host_box = host_box.child(div().absolute().inset_0().child(probe));

    if let Some(msg) = status_msg {
        host_box = host_box.child(
            div()
                .flex()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .p_4()
                .text_xs()
                .text_color(if env.webview_error.is_some() {
                    fg
                } else {
                    muted
                })
                .child(msg),
        );
    }

    host_box.into_any_element()
}

pub(super) fn render_native_surface_node(
    id: &str,
    visible: bool,
    dark_backdrop: bool,
    fallback: Option<&UiNode>,
    env: &UiRenderEnv<'_>,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    if env.failed_surfaces.contains(id) {
        if let Some(fb) = fallback {
            return render_ui_node(fb, env, cx);
        }
        return div()
            .flex()
            .flex_1()
            .size_full()
            .items_center()
            .justify_center()
            .text_xs()
            .text_color(muted)
            .child(env.strings.native_surface_unavailable)
            .into_any_element();
    }

    if !visible {
        return div().w(px(0.0)).h(px(0.0)).into_any_element();
    }

    let bounds_cell = Rc::clone(&env.surface.surface_bounds);
    let wake = std::sync::Arc::clone(env.maintenance_wake);
    let probe = canvas(
        move |bounds, _, _| {
            if bounds_cell.replace(Some(bounds)) != Some(bounds) {
                wake.notify();
            }
        },
        |_, _, _, _| {},
    )
    .size_full();

    let backdrop = if dark_backdrop {
        black()
    } else {
        cx.theme().background
    };

    div()
        .id(ElementId::Name(format!("native-surface-{id}").into()))
        .relative()
        .flex()
        .flex_1()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .bg(backdrop)
        .child(div().absolute().inset_0().child(probe))
        .into_any_element()
}
