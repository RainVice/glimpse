use std::sync::Arc;

use glimpse_core::{ImageFormatKind, Strings};
use gpui_kit::{
    component::{ActiveTheme, label::Label},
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

#[allow(clippy::too_many_arguments)]
pub fn render_image_view<FWheel, FDragStart, FDragMove, FDragEnd>(
    cached_image: Option<&Arc<Image>>,
    width: Option<u32>,
    height: Option<u32>,
    zoom_percent: Option<u32>,
    pan_offset: (f32, f32),
    dragging: bool,
    show_checkerboard: bool,
    source_note: Option<&str>,
    strings: &Strings,
    on_wheel_zoom: FWheel,
    on_drag_start: FDragStart,
    on_drag_move: FDragMove,
    on_drag_end: FDragEnd,
    cx: &App,
) -> AnyElement
where
    FWheel: Fn(&ScrollEvent, &mut Window, &mut App) + 'static,
    FDragStart: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    FDragMove: Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static,
    FDragEnd: Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
{
    let Some(image) = cached_image else {
        return div()
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .h_full()
            .items_center()
            .justify_center()
            .child(Label::new(strings.image_prepare_error))
            .into_any_element();
    };

    let (pan_x, pan_y) = pan_offset;
    let is_zoomed = zoom_percent.is_some();

    let mut stage = div()
        .id("image-interactive-stage")
        .relative()
        .flex()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .w_full()
        .h_full()
        .items_center()
        .justify_center()
        .overflow_hidden()
        .on_scroll(on_wheel_zoom)
        .on_mouse_down(MouseButton::Left, on_drag_start)
        .on_mouse_move(on_drag_move)
        .on_mouse_up(MouseButton::Left, on_drag_end);

    if is_zoomed {
        stage = if dragging {
            stage.cursor_grabbing()
        } else {
            stage.cursor_grab()
        };
    }

    if show_checkerboard {
        // Clean alternating subtle neutral checkerboard tile grid behind transparent images
        let mut grid = div()
            .absolute()
            .inset_0()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(0xE8EAEE));
        let tile = px(14.0);
        for row in 0..72usize {
            let mut line = div().flex().flex_row().h(tile).flex_shrink_0();
            for col in 0..110usize {
                let dark = (row + col) % 2 == 1;
                line = line.child(div().w(tile).h(tile).flex_shrink_0().bg(if dark {
                    rgb(0xD4D8DF)
                } else {
                    rgb(0xF5F6F8)
                }));
            }
            grid = grid.child(line);
        }
        stage = stage.child(grid);
    }

    let image_el: AnyElement = match (zoom_percent, width, height) {
        (Some(pct), Some(w), Some(h)) => {
            let scale = pct as f32 / 100.0;
            let scaled_w = (w as f32 * scale).max(32.0);
            let scaled_h = (h as f32 * scale).max(32.0);
            div()
                .relative()
                .left(px(pan_x))
                .top(px(pan_y))
                .flex_shrink_0()
                .child(
                    img(image.clone())
                        .w(px(scaled_w))
                        .h(px(scaled_h))
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element()
        }
        _ => div()
            .relative()
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .w_full()
            .h_full()
            .items_center()
            .justify_center()
            .p_2()
            .child(
                img(image.clone())
                    .max_w_full()
                    .max_h_full()
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element(),
    };

    stage = stage.child(image_el);

    let mut wrapper = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .overflow_hidden()
        .child(stage);

    if let Some(note) = source_note {
        wrapper = wrapper.child(
            div().flex().flex_row().justify_center().py_1().child(
                div()
                    .px_3()
                    .py(px(2.0))
                    .rounded_full()
                    .bg(cx.theme().secondary.opacity(0.82))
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
