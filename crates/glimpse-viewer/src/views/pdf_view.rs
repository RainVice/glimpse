use std::sync::Arc;

use glimpse_core::{PdfOutlineItem, PdfPagePreview, Strings};
use gpui_kit::{
    assets::IconName,
    base::Scrollbar,
    component::{ActiveTheme, Icon},
    prelude::FluentBuilder as _,
    *,
};

use super::active_accent_colors;

pub const PDF_VIEWPORT_PAD_Y: f32 = 20.0;
pub const PDF_CARD_GAP_Y: f32 = 20.0;
const PDF_CARD_CHROME_H: f32 = 22.0;

pub const PDF_NAV_PAD_Y: f32 = 8.0;
pub const PDF_NAV_GAP_Y: f32 = 8.0;
const PDF_THUMB_IMG_W: f32 = 128.0;
const PDF_THUMB_CHROME_H: f32 = 34.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfNavTab {
    Thumbnails,
    Outline,
}

/// Computes the rendered vertical card height (image + border + caption) of a single PDF page
/// in the continuous stream so scroll-offset ↔ active-page tracking stays in exact lockstep.
pub fn pdf_page_card_height(meta: &PdfPagePreview, zoom_percent: Option<u32>) -> f32 {
    let scale = zoom_percent.map(|pct| pct as f32 / 100.0).unwrap_or(1.0);
    let base_w = (meta.width as f32 * 0.62).clamp(320.0, 760.0);
    let aspect = (meta.height as f32) / (meta.width as f32).max(1.0);
    let disp_w = (base_w * scale).max(200.0);
    let disp_h = (disp_w * aspect).max(160.0);
    disp_h + PDF_CARD_CHROME_H
}

/// Computes the exact fixed height of a PDF thumbnail card in the left navigation island
/// so the proportional VS Code-style viewport frame aligns pixel-for-pixel with rendered pages.
pub fn pdf_thumb_card_height(meta: &PdfPagePreview) -> f32 {
    let aspect = (meta.height as f32 / (meta.width as f32).max(1.0)).clamp(0.5, 2.0);
    let thumb_h = (PDF_THUMB_IMG_W * aspect).clamp(64.0, 200.0);
    thumb_h + PDF_THUMB_CHROME_H
}

/// Maps a continuous scroll position + viewport height in the main PDF canvas into exact
/// fractional page indices `(start_page_f, end_page_f)` in `[0.0, pages.len() as f32]`.
pub fn compute_pdf_visible_page_range(
    pages: &[PdfPagePreview],
    zoom_percent: Option<u32>,
    scroll_y: f32,
    viewport_h: f32,
) -> (f32, f32) {
    if pages.is_empty() {
        return (0.0, 0.0);
    }
    let vis_top = scroll_y.max(0.0);
    let vis_bottom = vis_top + viewport_h.max(1.0);

    let map_y = |target_y: f32| -> f32 {
        let mut cursor_y = PDF_VIEWPORT_PAD_Y;
        for (idx, meta) in pages.iter().enumerate() {
            let card_h = pdf_page_card_height(meta, zoom_percent).max(1.0);
            let card_bottom = cursor_y + card_h;
            if target_y <= cursor_y {
                return idx as f32;
            }
            if target_y <= card_bottom {
                return idx as f32 + ((target_y - cursor_y) / card_h).clamp(0.0, 1.0);
            }
            if target_y <= card_bottom + PDF_CARD_GAP_Y {
                return (idx + 1) as f32;
            }
            cursor_y = card_bottom + PDF_CARD_GAP_Y;
        }
        pages.len() as f32
    };

    let start_f = map_y(vis_top).clamp(0.0, pages.len() as f32);
    let end_f = map_y(vis_bottom).clamp(start_f, pages.len() as f32);
    (start_f, end_f)
}

/// Maps a fractional page position in `[0.0, pages.len() as f32]` into an exact Y coordinate
/// in the thumbnail scroll content space (strictly bounded to `[PDF_NAV_PAD_Y, last_thumb_bottom]`).
fn map_page_fraction_to_thumb_y(pages: &[PdfPagePreview], page_f: f32) -> f32 {
    if pages.is_empty() {
        return PDF_NAV_PAD_Y;
    }
    let clamped = page_f.clamp(0.0, pages.len() as f32);
    let mut cursor_y = PDF_NAV_PAD_Y;
    for (idx, meta) in pages.iter().enumerate() {
        let card_h = pdf_thumb_card_height(meta);
        let next_idx = (idx + 1) as f32;
        if clamped <= next_idx || idx + 1 == pages.len() {
            let local = (clamped - idx as f32).clamp(0.0, 1.0);
            return cursor_y + local * card_h;
        }
        cursor_y += card_h + PDF_NAV_GAP_Y;
    }
    cursor_y
}

/// Maps a pointer Y coordinate in thumbnail scroll content space back to a fractional page index.
fn map_thumb_y_to_page_fraction(thumb_heights: &[f32], content_y: f32) -> f32 {
    if thumb_heights.is_empty() {
        return 0.0;
    }
    let mut cursor_y = PDF_NAV_PAD_Y;
    for (idx, &card_h) in thumb_heights.iter().enumerate() {
        let h = card_h.max(1.0);
        let bottom = cursor_y + h;
        if content_y <= cursor_y {
            return idx as f32;
        }
        if content_y <= bottom {
            return idx as f32 + ((content_y - cursor_y) / h).clamp(0.0, 1.0);
        }
        if content_y <= bottom + PDF_NAV_GAP_Y {
            return (idx + 1) as f32;
        }
        cursor_y = bottom + PDF_NAV_GAP_Y;
    }
    thumb_heights.len() as f32
}

pub struct PdfNavProps<'a> {
    pub pages: &'a [PdfPagePreview],
    pub cached_pages: &'a [Arc<Image>],
    pub outlines: &'a [PdfOutlineItem],
    pub active_page: usize,
    pub visible_page_range: (f32, f32),
    pub nav_tab: PdfNavTab,
    pub nav_scroll_handle: &'a ScrollHandle,
    pub nav_bounds: Option<Bounds<Pixels>>,
    pub strings: &'a Strings,
}

pub struct PdfNavCallbacks<FSelectTab, FSelectPage, FNavBounds, FScrubPage>
where
    FSelectTab: Fn(PdfNavTab, &mut Window, &mut App) + Clone + 'static,
    FSelectPage: Fn(usize, &mut Window, &mut App) + Clone + 'static,
    FNavBounds: Fn(Bounds<Pixels>) + Clone + 'static,
    FScrubPage: Fn(f32, &mut Window, &mut App) + Clone + 'static,
{
    pub on_select_tab: FSelectTab,
    pub on_select_page: FSelectPage,
    pub on_nav_bounds: FNavBounds,
    pub on_scrub_page_fraction: FScrubPage,
}

/// Renders the draggable left PDF navigation island (Thumbnails | Outlines switcher)
/// with a VS Code-style proportional viewport indicator frame and continuous drag scrubbing.
pub fn render_pdf_nav_island<FSelectTab, FSelectPage, FNavBounds, FScrubPage>(
    props: PdfNavProps<'_>,
    callbacks: PdfNavCallbacks<FSelectTab, FSelectPage, FNavBounds, FScrubPage>,
    cx: &App,
) -> AnyElement
where
    FSelectTab: Fn(PdfNavTab, &mut Window, &mut App) + Clone + 'static,
    FSelectPage: Fn(usize, &mut Window, &mut App) + Clone + 'static,
    FNavBounds: Fn(Bounds<Pixels>) + Clone + 'static,
    FScrubPage: Fn(f32, &mut Window, &mut App) + Clone + 'static,
{
    let PdfNavProps {
        pages,
        cached_pages,
        outlines,
        active_page,
        visible_page_range,
        nav_tab,
        nav_scroll_handle,
        nav_bounds,
        strings,
    } = props;
    let PdfNavCallbacks {
        on_select_tab,
        on_select_page,
        on_nav_bounds,
        on_scrub_page_fraction,
    } = callbacks;

    let border = cx.theme().border.opacity(0.45);
    let muted = cx.theme().muted_foreground;
    let (accent_base, accent_fg, active_bg) = active_accent_colors(cx);
    let hover_bg = cx.theme().accent.opacity(0.14);

    let tab_thumbs_cb = on_select_tab.clone();
    let tab_outline_cb = on_select_tab;

    let tab_bar = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_1()
        .p(px(6.0))
        .flex_shrink_0()
        .border_b_1()
        .border_color(border)
        .child(
            div()
                .id("pdf-nav-tab-thumbs")
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .flex_1()
                .gap(px(4.0))
                .px_2()
                .py(px(4.0))
                .rounded_md()
                .border_1()
                .border_color(if nav_tab == PdfNavTab::Thumbnails {
                    accent_base.opacity(0.65)
                } else {
                    Hsla::transparent_black()
                })
                .cursor_pointer()
                .text_xs()
                .when(nav_tab == PdfNavTab::Thumbnails, |s| {
                    s.bg(active_bg)
                        .text_color(accent_fg)
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .when(nav_tab != PdfNavTab::Thumbnails, |s| {
                    s.text_color(muted).hover(move |h| h.bg(hover_bg))
                })
                .on_click(move |_, window, cx| tab_thumbs_cb(PdfNavTab::Thumbnails, window, cx))
                .child(strings.pdf_nav_thumbs),
        )
        .child(
            div()
                .id("pdf-nav-tab-outline")
                .flex()
                .flex_row()
                .items_center()
                .justify_center()
                .flex_1()
                .gap(px(4.0))
                .px_2()
                .py(px(4.0))
                .rounded_md()
                .border_1()
                .border_color(if nav_tab == PdfNavTab::Outline {
                    accent_base.opacity(0.65)
                } else {
                    Hsla::transparent_black()
                })
                .cursor_pointer()
                .text_xs()
                .when(nav_tab == PdfNavTab::Outline, |s| {
                    s.bg(active_bg)
                        .text_color(accent_fg)
                        .font_weight(FontWeight::SEMIBOLD)
                })
                .when(nav_tab != PdfNavTab::Outline, |s| {
                    s.text_color(muted).hover(move |h| h.bg(hover_bg))
                })
                .on_click(move |_, window, cx| tab_outline_cb(PdfNavTab::Outline, window, cx))
                .child(format!(
                    "{}{}",
                    strings.pdf_nav_outline,
                    if outlines.is_empty() {
                        String::new()
                    } else {
                        format!(" ({})", outlines.len())
                    }
                )),
        );

    let mut nav_items: Vec<AnyElement> = Vec::new();
    let mut thumb_heights: Vec<f32> = Vec::new();

    match nav_tab {
        PdfNavTab::Thumbnails => {
            for (idx, meta) in pages.iter().enumerate() {
                let is_active = idx == active_page;
                let cb = on_select_page.clone();
                let aspect = (meta.height as f32 / (meta.width as f32).max(1.0)).clamp(0.5, 2.0);
                let thumb_h = (PDF_THUMB_IMG_W * aspect).clamp(64.0, 200.0);
                let card_h = thumb_h + PDF_THUMB_CHROME_H;
                thumb_heights.push(card_h);

                let mut item = div()
                    .id(ElementId::Name(format!("pdf-thumb-{idx}").into()))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_between()
                    .h(px(card_h))
                    .gap_1()
                    .p(px(6.0))
                    .rounded_lg()
                    .cursor_pointer()
                    .flex_shrink_0()
                    .border_1()
                    .border_color(if is_active {
                        accent_base
                    } else {
                        border.opacity(0.6)
                    })
                    .bg(if is_active {
                        active_bg.opacity(0.65)
                    } else {
                        cx.theme().secondary.opacity(0.35)
                    })
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, window, cx| cb(idx, window, cx));

                if let Some(page_img) = cached_pages.get(idx) {
                    item = item.child(
                        div()
                            .rounded_sm()
                            .overflow_hidden()
                            .bg(rgb(0xFFFFFF))
                            .border_1()
                            .border_color(border.opacity(0.5))
                            .child(
                                img(page_img.clone())
                                    .w(px(PDF_THUMB_IMG_W))
                                    .h(px(thumb_h))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    );
                }

                item = item.child(
                    div()
                        .text_xs()
                        .text_color(if is_active { accent_fg } else { muted })
                        .font_weight(if is_active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .child(format!("{}", meta.page_number)),
                );

                nav_items.push(item.into_any_element());
            }
        }
        PdfNavTab::Outline => {
            if outlines.is_empty() {
                nav_items.push(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_2()
                        .py_6()
                        .px_3()
                        .text_xs()
                        .text_color(muted)
                        .child(
                            Icon::new(IconName::TableOfContents)
                                .w(px(18.0))
                                .h(px(18.0))
                                .text_color(muted.opacity(0.6)),
                        )
                        .child(strings.pdf_no_outline)
                        .into_any_element(),
                );
            } else {
                for (i, item) in outlines.iter().enumerate() {
                    let target_idx = item.page_number.saturating_sub(1);
                    let is_active = target_idx == active_page;
                    let indent = px(8.0 + f32::from(item.level.min(5)) * 12.0);
                    let cb = on_select_page.clone();

                    nav_items.push(
                        div()
                            .id(ElementId::Name(format!("pdf-outline-{i}").into()))
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .w_full()
                            .flex_shrink_0()
                            .pl(indent)
                            .pr_2()
                            .py(px(5.0))
                            .rounded_md()
                            .cursor_pointer()
                            .text_xs()
                            .bg(if is_active {
                                active_bg
                            } else {
                                Hsla::transparent_black()
                            })
                            .text_color(if is_active {
                                accent_fg
                            } else {
                                cx.theme().foreground
                            })
                            .font_weight(if is_active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(move |_, window, cx| cb(target_idx, window, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .truncate()
                                    .child(item.title.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(if is_active { accent_fg } else { muted })
                                    .child(format!("{}", item.page_number)),
                            )
                            .into_any_element(),
                    );
                }
            }
        }
    }

    let nav_scroll_offset_y: f32 = nav_scroll_handle.offset().y.into();

    let mut list_container = div()
        .relative()
        .flex()
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .overflow_hidden();

    let mut viewport = div()
        .id("pdf-nav-viewport")
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .h_full()
        .p(px(PDF_NAV_PAD_Y))
        .gap(px(PDF_NAV_GAP_Y))
        .overflow_y_scroll()
        .track_scroll(nav_scroll_handle)
        .children(nav_items);

    // Support VS Code-style continuous vertical drag scrubbing along the thumbnail strip.
    if nav_tab == PdfNavTab::Thumbnails && !thumb_heights.is_empty() {
        let nav_scroll_y = (-nav_scroll_offset_y).max(0.0);
        let heights_for_drag = thumb_heights;
        viewport = viewport.on_mouse_move(move |ev: &MouseMoveEvent, window, cx| {
            if ev.pressed_button == Some(MouseButton::Left)
                && let Some(b) = nav_bounds
            {
                let top: f32 = b.origin.y.into();
                let py: f32 = ev.position.y.into();
                let content_y = (py - top) + nav_scroll_y;
                let page_f = map_thumb_y_to_page_fraction(&heights_for_drag, content_y);
                on_scrub_page_fraction(page_f, window, cx);
            }
        });
    }

    list_container = list_container.child(viewport);

    // Paint the VS Code-style proportional viewport indicator frame cleanly OVER the thumbnails
    // (zero hitbox so clicks/hovers/wheel pass straight through, strictly bounded to rendered thumbnails).
    if nav_tab == PdfNavTab::Thumbnails && !pages.is_empty() {
        let box_top_content = map_page_fraction_to_thumb_y(pages, visible_page_range.0);
        let box_bottom_content =
            map_page_fraction_to_thumb_y(pages, visible_page_range.1).max(box_top_content + 14.0);
        let max_content_bottom =
            map_page_fraction_to_thumb_y(pages, pages.len() as f32).max(PDF_NAV_PAD_Y);
        let clamped_top = box_top_content.clamp(PDF_NAV_PAD_Y, max_content_bottom);
        let clamped_bottom = box_bottom_content.clamp(clamped_top, max_content_bottom);

        let fill_color = accent_base.opacity(0.14);
        let stroke_color = accent_base.opacity(0.75);

        let viewport_frame_canvas = canvas(
            move |bounds, _window, _cx| {
                on_nav_bounds(bounds);
                bounds
            },
            move |bounds, _, window, cx| {
                if let Err(err) =
                    crate::crash_guard::run_error_boundary("glimpse-viewer::pdf_nav", None, || {
                        let origin_y: f32 = bounds.origin.y.into();
                        let container_h: f32 = bounds.size.height.into();
                        let container_w: f32 = bounds.size.width.into();
                        if container_h <= 2.0 || container_w <= 12.0 {
                            return;
                        }
                        let raw_top = origin_y + clamped_top + nav_scroll_offset_y;
                        let raw_bottom = origin_y + clamped_bottom + nav_scroll_offset_y;
                        let vis_top = raw_top.max(origin_y);
                        let vis_bottom = raw_bottom.min(origin_y + container_h);
                        if vis_bottom <= vis_top + 2.0 {
                            return;
                        }
                        let left = bounds.origin.x + px(4.0);
                        let right = bounds.origin.x + bounds.size.width - px(8.0);
                        let frame_bounds = Bounds::from_corners(
                            point(left, px(vis_top)),
                            point(right, px(vis_bottom)),
                        );
                        window.paint_quad(PaintQuad {
                            bounds: frame_bounds,
                            corner_radii: Corners::all(px(8.0)),
                            background: fill_color.into(),
                            border_widths: Edges::all(px(1.5)),
                            border_color: stroke_color,
                            border_style: BorderStyle::default(),
                        });
                    })
                {
                    let view_id = window.current_view();
                    crate::crash_guard::report_paint_error(*err);
                    cx.notify(view_id);
                }
            },
        )
        .absolute()
        .inset_0();

        list_container = list_container.child(viewport_frame_canvas);
    }

    list_container = list_container.child(Scrollbar::vertical(nav_scroll_handle));

    div()
        .flex()
        .flex_col()
        .w_full()
        .h_full()
        .min_h(px(0.0))
        .overflow_hidden()
        .child(tab_bar)
        .child(list_container)
        .into_any_element()
}

pub struct PdfViewProps<'a> {
    pub page_count: usize,
    pub pages: &'a [PdfPagePreview],
    pub cached_pages: &'a [Arc<Image>],
    pub active_page: usize,
    pub zoom_percent: Option<u32>,
    pub truncated: bool,
    pub scroll_handle: &'a ScrollHandle,
    pub strings: &'a Strings,
}

/// Renders all rendered PDF pages as a continuous smooth vertical scroll stream
/// with `Ctrl/Cmd + Wheel` zooming and active page sync.
pub fn render_pdf_view<FSelectPage, FWheelZoom>(
    props: PdfViewProps<'_>,
    on_select_page: FSelectPage,
    on_wheel_zoom: FWheelZoom,
    cx: &App,
) -> AnyElement
where
    FSelectPage: Fn(usize, &mut Window, &mut App) + Clone + 'static,
    FWheelZoom: Fn(isize, &mut Window, &mut App) + Clone + 'static,
{
    let PdfViewProps {
        page_count,
        pages,
        cached_pages,
        active_page,
        zoom_percent,
        truncated,
        scroll_handle,
        strings,
    } = props;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border.opacity(0.45);
    let (accent_base, accent_fg, _) = active_accent_colors(cx);

    if pages.is_empty() {
        return div()
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .h_full()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(muted)
            .child(strings.pdf_no_pages)
            .into_any_element();
    }

    if cached_pages.is_empty() {
        return div()
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .h_full()
            .items_center()
            .justify_center()
            .text_sm()
            .text_color(muted)
            .child(strings.pdf_preparing)
            .into_any_element();
    }

    let scale = zoom_percent.map(|pct| pct as f32 / 100.0).unwrap_or(1.0);
    let mut page_cards: Vec<AnyElement> = Vec::with_capacity(pages.len());

    for (idx, meta) in pages.iter().enumerate() {
        let Some(page_img) = cached_pages.get(idx) else {
            continue;
        };
        let base_w = (meta.width as f32 * 0.62).clamp(320.0, 760.0);
        let aspect = (meta.height as f32) / (meta.width as f32).max(1.0);
        let disp_w = (base_w * scale).max(200.0);
        let disp_h = (disp_w * aspect).max(160.0);
        let is_active = idx == active_page;
        let cb = on_select_page.clone();

        let card = div()
            .id(ElementId::Name(format!("pdf-page-card-{idx}").into()))
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                cb(idx, window, cx);
            })
            .child(
                div()
                    .rounded_md()
                    .overflow_hidden()
                    .bg(rgb(0xFFFFFF))
                    .border_1()
                    .border_color(if is_active {
                        accent_base.opacity(0.85)
                    } else {
                        border
                    })
                    .shadow_sm()
                    .child(
                        img(page_img.clone())
                            .w(px(disp_w))
                            .h(px(disp_h))
                            .object_fit(ObjectFit::Contain),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(if is_active { accent_fg } else { muted })
                    .font_weight(if is_active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .child(format!(
                        "{} {} / {page_count}",
                        strings.pdf_page, meta.page_number
                    )),
            )
            .into_any_element();

        page_cards.push(card);
    }

    let mut page_badge = format!(
        "{} {} / {page_count}",
        strings.pdf_page,
        (active_page + 1).min(page_count)
    );
    if truncated {
        page_badge.push_str(&format!(
            " {} {} {}",
            strings.pdf_truncated_prefix,
            pages.len(),
            strings.pdf_truncated_suffix
        ));
    }

    let mut viewport = div()
        .id("pdf-continuous-viewport")
        .flex()
        .flex_col()
        .items_center()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .p(px(PDF_VIEWPORT_PAD_Y))
        .gap(px(PDF_CARD_GAP_Y))
        .track_scroll(scroll_handle)
        .on_scroll(move |ev: &ScrollEvent, window, cx| {
            if ev.modifiers.control || ev.modifiers.platform {
                let dy: f32 = ev.delta.pixel_delta(px(24.0)).y.into();
                if dy.abs() > 0.1 {
                    cx.stop_propagation();
                    on_wheel_zoom(if dy > 0.0 { 1 } else { -1 }, window, cx);
                }
            }
        });

    viewport = if zoom_percent.is_some_and(|z| z > 100) {
        viewport.overflow_scroll()
    } else {
        viewport.overflow_y_scroll()
    };

    let mut scroll_layer = div()
        .relative()
        .flex()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .child(viewport.children(page_cards))
        .child(Scrollbar::vertical(scroll_handle));

    if zoom_percent.is_some_and(|z| z > 100) {
        scroll_layer = scroll_layer.child(Scrollbar::horizontal(scroll_handle));
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .overflow_hidden()
        .child(scroll_layer)
        .child(
            div()
                .flex()
                .flex_row()
                .justify_center()
                .py(px(4.0))
                .border_t_1()
                .border_color(border.opacity(0.6))
                .flex_shrink_0()
                .child(div().text_xs().text_color(muted).child(page_badge)),
        )
        .into_any_element()
}
