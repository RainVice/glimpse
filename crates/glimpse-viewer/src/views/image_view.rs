use std::sync::Arc;

use glimpse_core::{ImageFormatKind, Strings};
use gpui_kit::{
    component::{ActiveTheme, label::Label, scroll::ScrollableElement},
    *,
};

pub fn to_gpui_image_format(kind: ImageFormatKind) -> ImageFormat {
    match kind {
        ImageFormatKind::Png => ImageFormat::Png,
        ImageFormatKind::Jpeg => ImageFormat::Jpeg,
        ImageFormatKind::Webp => ImageFormat::Webp,
        ImageFormatKind::Gif => ImageFormat::Gif,
        ImageFormatKind::Svg => ImageFormat::Svg,
        ImageFormatKind::Bmp => ImageFormat::Bmp,
        ImageFormatKind::Tiff => ImageFormat::Tiff,
        ImageFormatKind::Ico => ImageFormat::Ico,
        ImageFormatKind::Pnm => ImageFormat::Pnm,
    }
}

pub fn render_image_view(
    cached_image: Option<&Arc<Image>>,
    width: Option<u32>,
    height: Option<u32>,
    zoom_percent: Option<u32>,
    source_note: Option<&str>,
    strings: &Strings,
    cx: &App,
) -> AnyElement {
    let Some(image) = cached_image else {
        return div()
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .child(Label::new(strings.image_prepare_error))
            .into_any_element();
    };

    let image_el: AnyElement = match (zoom_percent, width, height) {
        (Some(pct), Some(w), Some(h)) => {
            let scale = pct as f32 / 100.0;
            let scaled_w = (w as f32 * scale).max(32.0);
            let scaled_h = (h as f32 * scale).max(32.0);
            div()
                .flex_1()
                .size_full()
                .min_h(px(0.0))
                .p_3()
                .child(
                    img(image.clone())
                        .w(px(scaled_w))
                        .h(px(scaled_h))
                        .object_fit(ObjectFit::Contain),
                )
                .overflow_scrollbar()
                .id("image-zoom-scroll")
                .into_any_element()
        }
        _ => div()
            .flex()
            .flex_1()
            .size_full()
            .items_center()
            .justify_center()
            .p_2()
            .overflow_hidden()
            .child(
                img(image.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element(),
    };

    let mut wrapper = div()
        .flex()
        .flex_col()
        .flex_1()
        .size_full()
        .min_h(px(0.0))
        .child(image_el);

    if let Some(note) = source_note {
        wrapper = wrapper.child(
            div().flex().flex_row().justify_center().pb_2().child(
                div()
                    .px_3()
                    .py(px(2.0))
                    .rounded_full()
                    .bg(cx.theme().secondary.opacity(0.8))
                    .border_1()
                    .border_color(cx.theme().border.opacity(0.4))
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(note.to_string()),
            ),
        );
    }

    wrapper.into_any_element()
}
