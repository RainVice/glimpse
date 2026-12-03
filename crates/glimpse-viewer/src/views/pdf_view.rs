use std::sync::Arc;

use glimpse_core::{PdfOutlineItem, PdfPagePreview, Strings};
use gpui_kit::{
    assets::IconName,
    base::Scrollbar,
    component::{ActiveTheme, Icon},
    prelude::FluentBuilder as _,
    *,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PdfNavTab {
    Thumbnails,
    Outline,
}

/// Renders the draggable left PDF navigation island (Thumbnails | Outlines switcher).
#[allow(clippy::too_many_arguments)]
pub fn render_pdf_nav_island<FSelectTab, FSelectPage>(
    pages: &[PdfPagePreview],
    cached_pages: &[Arc<Image>],
    outlines: &[PdfOutlineItem],
    active_page: usize,
    nav_tab: PdfNavTab,
    nav_scroll_handle: &ScrollHandle,
    strings: &Strings,
    on_select_tab: FSelectTab,
    on_select_page: FSelectPage,
    cx: &App,
) -> AnyElement
where
    FSelectTab: Fn(PdfNavTab, &mut Window, &mut App) + Clone + 'static,
    FSelectPage: Fn(usize, &mut Window, &mut App) + Clone + 'static,
{
    let border = cx.theme().border.opacity(0.45);
    let muted = cx.theme().muted_foreground;
    let primary = cx.theme().primary;
    let hover_bg = cx.theme().accent.opacity(0.14);
    let active_bg = primary.opacity(0.14);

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
                .cursor_pointer()
                .text_xs()
                .when(nav_tab == PdfNavTab::Thumbnails, |s| {
                    s.bg(active_bg)
                        .text_color(primary)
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
                .cursor_pointer()
                .text_xs()
                .when(nav_tab == PdfNavTab::Outline, |s| {
                    s.bg(active_bg)
                        .text_color(primary)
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

    let mut list = div().flex().flex_col().w_full().p_2().gap_2();

    match nav_tab {
        PdfNavTab::Thumbnails => {
            for (idx, meta) in pages.iter().enumerate() {
                let is_active = idx == active_page;
                let cb = on_select_page.clone();
                let aspect = (meta.height as f32 / (meta.width as f32).max(1.0)).clamp(0.5, 2.0);
                let thumb_w = 128.0f32;
                let thumb_h = (thumb_w * aspect).clamp(64.0, 200.0);

                let mut item = div()
                    .id(ElementId::Name(format!("pdf-thumb-{idx}").into()))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_1()
                    .p(px(6.0))
                    .rounded_lg()
                    .cursor_pointer()
                    .flex_shrink_0()
                    .border_1()
                    .border_color(if is_active {
                        primary
                    } else {
                        border.opacity(0.6)
                    })
                    .bg(if is_active {
                        active_bg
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
                                    .w(px(thumb_w))
                                    .h(px(thumb_h))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    );
                }

                item = item.child(
                    div()
                        .text_xs()
                        .text_color(if is_active { primary } else { muted })
                        .font_weight(if is_active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .child(format!("{}", meta.page_number)),
                );

                list = list.child(item);
            }
        }
        PdfNavTab::Outline => {
            if outlines.is_empty() {
                list = list.child(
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
                        .child(strings.pdf_no_outline),
                );
            } else {
                for (i, item) in outlines.iter().enumerate() {
                    let target_idx = item.page_number.saturating_sub(1);
                    let is_active = target_idx == active_page;
                    let indent = px(8.0 + f32::from(item.level.min(5)) * 12.0);
                    let cb = on_select_page.clone();

                    list = list.child(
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
                                primary
                            } else {
                                cx.theme().foreground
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
                                    .text_color(muted)
                                    .child(format!("{}", item.page_number)),
                            ),
                    );
                }
            }
        }
    }

    div()
        .flex()
        .flex_col()
        .w_full()
        .h_full()
        .min_h(px(0.0))
        .overflow_hidden()
        .child(tab_bar)
        .child(
            div()
                .relative()
                .flex()
                .flex_1()
                .w_full()
                .min_h(px(0.0))
                .overflow_hidden()
                .child(
                    div()
                        .id("pdf-nav-viewport")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .w_full()
                        .min_h(px(0.0))
                        .h_full()
                        .overflow_y_scroll()
                        .track_scroll(nav_scroll_handle)
                        .child(list),
                )
                .child(Scrollbar::vertical(nav_scroll_handle)),
        )
        .into_any_element()
}

/// Renders all rendered PDF pages as a continuous smooth vertical scroll stream.
#[allow(clippy::too_many_arguments)]
pub fn render_pdf_view<FSelectPage>(
    page_count: usize,
    pages: &[PdfPagePreview],
    cached_pages: &[Arc<Image>],
    active_page: usize,
    zoom_percent: Option<u32>,
    truncated: bool,
    scroll_handle: &ScrollHandle,
    strings: &Strings,
    on_select_page: FSelectPage,
    cx: &App,
) -> AnyElement
where
    FSelectPage: Fn(usize, &mut Window, &mut App) + Clone + 'static,
{
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border.opacity(0.45);
    let primary = cx.theme().primary;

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
                        primary.opacity(0.6)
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
                    .text_color(if is_active { primary } else { muted })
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
        .p_5()
        .gap_5()
        .track_scroll(scroll_handle);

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
