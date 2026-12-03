use std::sync::Arc;

use glimpse_core::{PdfPagePreview, Strings};
use gpui_kit::{
    component::{ActiveTheme, scroll::ScrollableElement},
    *,
};

#[allow(clippy::too_many_arguments)]
pub fn render_pdf_view(
    page_count: usize,
    pages: &[PdfPagePreview],
    active_page: usize,
    cached_page_image: Option<&Arc<Image>>,
    zoom_percent: Option<u32>,
    truncated: bool,
    strings: &Strings,
    cx: &App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border.opacity(0.45);

    let Some(page_meta) = pages.get(active_page).or_else(|| pages.first()) else {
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
    };

    let Some(image) = cached_page_image else {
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
    };

    let sheet_canvas: AnyElement = match zoom_percent {
        Some(pct) => {
            let scale = pct as f32 / 100.0;
            let scaled_w = (page_meta.width as f32 * scale * 0.65).max(160.0);
            let scaled_h = (page_meta.height as f32 * scale * 0.65).max(160.0);
            div()
                .flex_1()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .p_4()
                .child(
                    div()
                        .rounded_md()
                        .overflow_hidden()
                        .border_1()
                        .border_color(border)
                        .bg(rgb(0xFFFFFF))
                        .child(
                            img(image.clone())
                                .w(px(scaled_w))
                                .h(px(scaled_h))
                                .object_fit(ObjectFit::Contain),
                        ),
                )
                .overflow_scrollbar()
                .id("pdf-zoom-scroll")
                .into_any_element()
        }
        None => div()
            .flex()
            .flex_1()
            .w_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .items_center()
            .justify_center()
            .p_3()
            .overflow_hidden()
            .child(
                div()
                    .w_full()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        img(image.clone())
                            .max_w_full()
                            .max_h_full()
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            )
            .into_any_element(),
    };

    let mut page_badge = format!(
        "{} {} / {page_count}",
        strings.pdf_page, page_meta.page_number
    );
    if truncated {
        page_badge.push_str(&format!(
            " {} {} {}",
            strings.pdf_truncated_prefix,
            pages.len(),
            strings.pdf_truncated_suffix
        ));
    }

    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .overflow_hidden()
        .child(sheet_canvas)
        .child(
            div().flex().flex_row().justify_center().pb_2().child(
                div()
                    .px_3()
                    .py(px(3.0))
                    .rounded_full()
                    .bg(cx.theme().secondary.opacity(0.85))
                    .border_1()
                    .border_color(border)
                    .text_xs()
                    .text_color(muted)
                    .child(page_badge),
            ),
        )
        .into_any_element()
}
