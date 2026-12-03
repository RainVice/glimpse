use std::sync::Arc;

use glimpse_core::{ImageFormatKind, Strings};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
        label::Label,
    },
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

/// Computes the natural Fit-to-Window scale factor for an image inside `stage_bounds`.
pub fn fit_scale_for_stage(img_w: u32, img_h: u32, stage_bounds: Option<Bounds<Pixels>>) -> f32 {
    let Some(bounds) = stage_bounds else {
        return 1.0;
    };
    let sw: f32 = bounds.size.width.into();
    let sh: f32 = bounds.size.height.into();
    let avail_w = (sw - 16.0).max(32.0);
    let avail_h = (sh - 16.0).max(32.0);
    let iw = (img_w as f32).max(1.0);
    let ih = (img_h as f32).max(1.0);
    (avail_w / iw).min(avail_h / ih).min(1.0)
}

#[allow(clippy::too_many_arguments)]
pub fn render_image_view<FBounds, FWheel, FDragStart, FDragMove, FDragEnd>(
    cached_image: Option<&Arc<Image>>,
    width: Option<u32>,
    height: Option<u32>,
    zoom_percent: Option<u32>,
    pan_offset: (f32, f32),
    dragging: bool,
    show_checkerboard: bool,
    source_note: Option<&str>,
    strings: &Strings,
    on_stage_bounds: FBounds,
    on_wheel_zoom: FWheel,
    on_drag_start: FDragStart,
    on_drag_move: FDragMove,
    on_drag_end: FDragEnd,
    cx: &App,
) -> AnyElement
where
    FBounds: Fn(Bounds<Pixels>) + 'static,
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

    let bounds_probe = canvas(
        move |bounds, _window, _cx| {
            on_stage_bounds(bounds);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0();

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
        .child(bounds_probe)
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
            let scaled_w = (w as f32 * scale).max(24.0);
            let scaled_h = (h as f32 * scale).max(24.0);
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

/// Full-window translucent Lightbox overlay for inspecting clicked inline images
/// inside Markdown or HTML previews (supports cursor-anchored wheel zoom, drag pan, copy & Esc close).
#[allow(clippy::too_many_arguments)]
pub fn render_image_lightbox<FBounds, FWheel, FDragStart, FDragMove, FDragEnd, FCopy, FClose>(
    image: &Arc<Image>,
    caption: &str,
    width: u32,
    height: u32,
    zoom_percent: Option<u32>,
    pan_offset: (f32, f32),
    dragging: bool,
    strings: &Strings,
    on_bounds: FBounds,
    on_wheel: FWheel,
    on_drag_start: FDragStart,
    on_drag_move: FDragMove,
    on_drag_end: FDragEnd,
    on_copy: FCopy,
    on_close: FClose,
    cx: &App,
) -> AnyElement
where
    FBounds: Fn(Bounds<Pixels>) + 'static,
    FWheel: Fn(&ScrollEvent, &mut Window, &mut App) + 'static,
    FDragStart: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    FDragMove: Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static,
    FDragEnd: Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
    FCopy: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    FClose: Fn(&ClickEvent, &mut Window, &mut App) + Clone + 'static,
{
    let (pan_x, pan_y) = pan_offset;
    let close_bg = on_close.clone();

    let bounds_probe = canvas(
        move |bounds, _window, _cx| {
            on_bounds(bounds);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0();

    let img_body: AnyElement = if let Some(pct) = zoom_percent {
        let scale = pct as f32 / 100.0;
        let sw = (width as f32 * scale).max(32.0);
        let sh = (height as f32 * scale).max(32.0);
        div()
            .relative()
            .left(px(pan_x))
            .top(px(pan_y))
            .flex_shrink_0()
            .child(
                img(image.clone())
                    .w(px(sw))
                    .h(px(sh))
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element()
    } else {
        div()
            .w_full()
            .h_full()
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                img(image.clone())
                    .max_w_full()
                    .max_h_full()
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element()
    };

    let mut stage = div()
        .id("lightbox-image-stage")
        .relative()
        .flex()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .items_center()
        .justify_center()
        .overflow_hidden()
        .child(bounds_probe)
        .on_scroll(on_wheel)
        .on_mouse_down(MouseButton::Left, on_drag_start)
        .on_mouse_move(on_drag_move)
        .on_mouse_up(MouseButton::Left, on_drag_end)
        .child(img_body);

    if zoom_percent.is_some() {
        stage = if dragging {
            stage.cursor_grabbing()
        } else {
            stage.cursor_grab()
        };
    }

    let zoom_tag = zoom_percent
        .map(|z| format!("{z}%"))
        .unwrap_or_else(|| strings.zoom_fit.to_string());

    div()
        .id("image-lightbox-backdrop")
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .bg(Hsla::from(rgb(0x0B0F19)).opacity(0.84))
        .p_4()
        .gap_2()
        .on_click(move |ev, window, cx| {
            close_bg(ev, window, cx);
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px_3()
                .py_2()
                .rounded_xl()
                .bg(cx.theme().background.opacity(0.92))
                .border_1()
                .border_color(cx.theme().border.opacity(0.5))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .truncate()
                                .child(caption.to_string()),
                        )
                        .child(
                            div()
                                .px_2()
                                .py(px(1.0))
                                .rounded_full()
                                .bg(cx.theme().secondary)
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("{width} × {height} · {zoom_tag}")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(
                            Button::new("lightbox-copy")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Copy).w(px(13.0)).h(px(13.0)))
                                .label(strings.ctx_copy_image)
                                .on_click(on_copy),
                        )
                        .child(
                            Button::new("lightbox-close")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Close).w(px(14.0)).h(px(14.0)))
                                .tooltip(strings.tip_close)
                                .on_click(on_close),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_1()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(stage),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .justify_center()
                .text_xs()
                .text_color(Hsla::from(rgb(0xE2E8F0)).opacity(0.85))
                .child(strings.lightbox_hint),
        )
        .into_any_element()
}
