use std::rc::Rc;

use glimpse_core::{EventTarget, ListItem};
use gpui_kit::{base::Scrollbar, component::ActiveTheme, *};

use super::{SearchMatcher, active_accent_colors};

const LIST_OVERSCAN: usize = 12;

/// Optional editorial/document layout options for [`render_virtual_list`].
#[derive(Debug, Clone, Copy, Default)]
pub struct VirtualListLayoutOpts {
    pub max_content_width: Option<f32>,
    pub padding_x: Option<f32>,
    pub padding_y: Option<f32>,
    pub item_gap: Option<f32>,
}

/// Properties for rendering a [`UiNode::VirtualList`](glimpse_core::UiNode::VirtualList).
pub struct VirtualListProps<'a> {
    pub id: &'a str,
    pub items: &'a [ListItem],
    pub fixed_item_height: Option<f32>,
    pub layout: VirtualListLayoutOpts,
    pub empty_message: Option<&'a str>,
    pub active_match_idx: Option<usize>,
    pub synced_active_idx: Option<usize>,
}

/// Renders a generic `UiNode::VirtualList` natively in GPUI.
///
/// - When `fixed_item_height` is `Some(row_h)`, performs O(1) virtual windowing with exact
///   top/bottom spacers so 10,000+ item lists (archives, logs, directories) render at 120fps.
/// - When `fixed_item_height` is `None`, renders each item as a direct child of the tracked
///   scroll viewport so `ScrollHandle::scroll_to_top_of_item(index)` jumps accurately to any block
///   (Markdown headings, PDF pages, etc.) while honoring optional centered `max_content_width`.
pub fn render_virtual_list<FRender, FDispatch>(
    props: VirtualListProps<'_>,
    scroll_handle: &ScrollHandle,
    search: &SearchMatcher,
    render_item_content: FRender,
    on_dispatch: FDispatch,
    cx: &App,
) -> AnyElement
where
    FRender: Fn(&glimpse_core::UiNode, usize) -> AnyElement,
    FDispatch: Fn(EventTarget, &mut Window, &mut App) + Clone + 'static,
{
    let VirtualListProps {
        id,
        items,
        fixed_item_height,
        layout,
        empty_message,
        active_match_idx,
        synced_active_idx,
    } = props;
    let muted = cx.theme().muted_foreground;
    let hover_bg = cx.theme().secondary.opacity(0.65);
    let (accent_base, _, accent_bg) = active_accent_colors(cx);
    let match_bg = Hsla::from(rgb(0xF59E0B)).opacity(0.12);
    let active_match_bg = Hsla::from(rgb(0xF97316)).opacity(0.22);

    if items.is_empty() {
        return div()
            .flex()
            .flex_1()
            .size_full()
            .items_center()
            .justify_center()
            .p_6()
            .text_sm()
            .text_color(muted)
            .child(empty_message.unwrap_or("No items").to_string())
            .into_any_element();
    }

    let on_dispatch = Rc::new(on_dispatch);
    let pad_x = layout.padding_x.unwrap_or(4.0);
    let pad_y = layout.padding_y.unwrap_or(4.0);
    let gap = layout.item_gap.unwrap_or(0.0);

    let viewport = if let Some(row_h) = fixed_item_height.filter(|h| h.is_finite() && *h >= 16.0) {
        let mut rows = div().flex().flex_col().w_full().py(px(pad_y)).px(px(pad_x));
        if gap > 0.0 {
            rows = rows.gap(px(gap));
        }

        let cur_y: f32 = (-scroll_handle.offset().y).into();
        let vp_h: f32 = scroll_handle.bounds().size.height.into();
        let vp_h = if vp_h.is_finite() && vp_h > 32.0 {
            vp_h
        } else {
            680.0
        };
        let total = items.len();
        let first = ((cur_y.max(0.0) / row_h).floor() as usize).min(total);
        let vis = ((vp_h / row_h).ceil() as usize).max(1);
        let start = first.saturating_sub(LIST_OVERSCAN).min(total);
        let end = first
            .saturating_add(vis)
            .saturating_add(LIST_OVERSCAN)
            .min(total);
        let top_spacer = start as f32 * row_h;
        let bottom_spacer = total.saturating_sub(end) as f32 * row_h;

        if top_spacer > 0.5 {
            rows = rows.child(div().w_full().h(px(top_spacer)).flex_shrink_0());
        }

        let row_ctx = ListRowRenderCtx {
            list_id: id,
            fixed_h: Some(row_h),
            flush_doc: false,
            search,
            active_match_idx,
            synced_active_idx,
            hover_bg,
            accent_base,
            accent_bg,
            match_bg,
            active_match_bg,
            render_item_content: &render_item_content,
            on_dispatch: &on_dispatch,
        };
        for (idx, item) in items.iter().enumerate().take(end).skip(start) {
            rows = rows.child(row_ctx.render(idx, item));
        }

        if bottom_spacer > 0.5 {
            rows = rows.child(div().w_full().h(px(bottom_spacer)).flex_shrink_0());
        }

        div()
            .id(ElementId::Name(format!("vlist-{id}").into()))
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(scroll_handle)
            .child(rows)
    } else {
        let flush_doc = layout.max_content_width.is_some();
        let mut vp = div()
            .id(ElementId::Name(format!("vlist-{id}").into()))
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .px(px(pad_x))
            .py(px(pad_y))
            .overflow_y_scroll()
            .track_scroll(scroll_handle);
        if gap > 0.0 {
            vp = vp.gap(px(gap));
        }

        let row_ctx = ListRowRenderCtx {
            list_id: id,
            fixed_h: None,
            flush_doc,
            search,
            active_match_idx,
            synced_active_idx,
            hover_bg,
            accent_base,
            accent_bg,
            match_bg,
            active_match_bg,
            render_item_content: &render_item_content,
            on_dispatch: &on_dispatch,
        };
        for (idx, item) in items.iter().enumerate() {
            let row_el = row_ctx.render(idx, item);
            if let Some(mw) = layout.max_content_width {
                vp = vp.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_row()
                        .justify_center()
                        .flex_shrink_0()
                        .child(div().w_full().max_w(px(mw)).min_w(px(0.0)).child(row_el)),
                );
            } else {
                vp = vp.child(row_el);
            }
        }
        vp
    };

    div()
        .relative()
        .flex()
        .flex_1()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .child(viewport)
        .child(Scrollbar::vertical(scroll_handle))
        .into_any_element()
}

struct ListRowRenderCtx<'a, FRender, FDispatch> {
    list_id: &'a str,
    fixed_h: Option<f32>,
    flush_doc: bool,
    search: &'a SearchMatcher,
    active_match_idx: Option<usize>,
    synced_active_idx: Option<usize>,
    hover_bg: Hsla,
    accent_base: Hsla,
    accent_bg: Hsla,
    match_bg: Hsla,
    active_match_bg: Hsla,
    render_item_content: &'a FRender,
    on_dispatch: &'a Rc<FDispatch>,
}

impl<FRender, FDispatch> ListRowRenderCtx<'_, FRender, FDispatch>
where
    FRender: Fn(&glimpse_core::UiNode, usize) -> AnyElement,
    FDispatch: Fn(EventTarget, &mut Window, &mut App) + 'static,
{
    fn render(&self, idx: usize, item: &ListItem) -> AnyElement {
        let is_match = self.search.is_active() && self.search.is_match(&item.searchable_text);
        let is_active_match = self.active_match_idx == Some(idx) && is_match;
        let is_synced_active = self.synced_active_idx == Some(idx);
        let is_selected = item.selected || is_synced_active;
        let indent_px = f32::from(item.depth.min(10)) * 16.0;

        let mut row = div()
            .id(ElementId::Name(
                format!("vlist-{}-item-{idx}", self.list_id).into(),
            ))
            .flex()
            .w_full()
            .min_w(px(0.0))
            .flex_shrink_0()
            .rounded_lg();

        if self.flush_doc && item.on_click.is_none() {
            // Editorial document blocks (Markdown / HTML / Office) stretch to 100% width and strictly
            // clip outer overflow so wide tables/code blocks scroll strictly INSIDE their own cards.
            row = row.flex_col().items_stretch().overflow_hidden();
        } else {
            row = row.flex_row().items_center();
        }

        if self.synced_active_idx.is_some() {
            // Reserve a constant 1px border on synced thumbnail cards so active highlight causes 0px shift.
            row = row.border_1().border_color(if is_synced_active {
                self.accent_base.opacity(0.75)
            } else {
                transparent_black()
            });
        }

        if self.flush_doc && item.on_click.is_none() {
            if indent_px > 0.0 {
                row = row.pl(px(indent_px));
            }
        } else if self.synced_active_idx.is_some() {
            row = row.justify_center().p(px(4.0));
        } else {
            row = row.pl(px(8.0 + indent_px)).pr_2();
            row = if let Some(h) = self.fixed_h {
                row.h(px(h))
            } else {
                row.py_1()
            };
        }

        if is_selected {
            row = row.bg(self.accent_bg);
        } else if is_active_match {
            row = row.bg(self.active_match_bg);
        } else if is_match {
            row = row.bg(self.match_bg);
        }

        if let Some(target) = item.on_click.clone() {
            let cb = Rc::clone(self.on_dispatch);
            let accent_bg = self.accent_bg;
            let hover_bg = self.hover_bg;
            row = row
                .cursor_pointer()
                .hover(move |s| {
                    if is_selected {
                        s.bg(accent_bg)
                    } else {
                        s.bg(hover_bg)
                    }
                })
                .on_click(move |_, window, cx| {
                    cb(target.clone(), window, cx);
                });
        }

        row.child((self.render_item_content)(&item.content, idx))
            .into_any_element()
    }
}
