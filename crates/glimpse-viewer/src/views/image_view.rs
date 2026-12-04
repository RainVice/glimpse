use std::{cell::Cell, rc::Rc, sync::Arc};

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

/// Discrete zoom steps shared by main image preview and inline image Lightbox.
pub const IMAGE_ZOOM_STEPS: &[u32] = &[
    15, 25, 33, 50, 67, 75, 100, 125, 150, 200, 300, 400, 600, 800, 1200, 1600,
];

/// Reusable interactive pan/zoom/drag state shared by the main Image viewer and Lightbox overlay.
#[derive(Clone)]
pub struct ImageStageState {
    pub zoom_percent: Option<u32>,
    pub pan: (f32, f32),
    pub dragging: bool,
    pub drag_origin: (f32, f32),
    pub pan_origin: (f32, f32),
    pub bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

impl Default for ImageStageState {
    fn default() -> Self {
        Self {
            zoom_percent: None,
            pan: (0.0, 0.0),
            dragging: false,
            drag_origin: (0.0, 0.0),
            pan_origin: (0.0, 0.0),
            bounds: Rc::new(Cell::new(None)),
        }
    }
}

impl ImageStageState {
    pub fn reset(&mut self) {
        self.zoom_percent = None;
        self.pan = (0.0, 0.0);
        self.dragging = false;
    }

    pub fn begin_drag(&mut self, pos: Point<Pixels>) -> bool {
        self.dragging = true;
        self.drag_origin = (pos.x.into(), pos.y.into());
        self.pan_origin = self.pan;
        true
    }

    pub fn update_drag(&mut self, pos: Point<Pixels>, left_pressed: bool) -> bool {
        if !self.dragging {
            return false;
        }
        if !left_pressed {
            self.dragging = false;
            return true;
        }
        let mx: f32 = pos.x.into();
        let my: f32 = pos.y.into();
        self.pan = (
            self.pan_origin.0 + (mx - self.drag_origin.0),
            self.pan_origin.1 + (my - self.drag_origin.1),
        );
        true
    }

    pub fn end_drag(&mut self) -> bool {
        if self.dragging {
            self.dragging = false;
            true
        } else {
            false
        }
    }

    /// Cursor-anchored zoom step used identically by main image view and Lightbox.
    pub fn zoom_at(
        &mut self,
        img_w: u32,
        img_h: u32,
        direction: isize,
        cursor_pos: Option<Point<Pixels>>,
    ) {
        let stage_bounds = self.bounds.get();
        let fit_scale = fit_scale_for_stage(img_w, img_h, stage_bounds);
        let old_scale = self
            .zoom_percent
            .map(|pct| pct as f32 / 100.0)
            .unwrap_or(fit_scale);

        let cur_pct = (old_scale * 100.0).round() as u32;
        let next_pct = if direction > 0 {
            IMAGE_ZOOM_STEPS
                .iter()
                .copied()
                .find(|&step| step > cur_pct.saturating_add(2))
                .unwrap_or(*IMAGE_ZOOM_STEPS.last().unwrap_or(&800))
        } else {
            IMAGE_ZOOM_STEPS
                .iter()
                .rev()
                .copied()
                .find(|&step| step < cur_pct.saturating_sub(2))
                .unwrap_or(*IMAGE_ZOOM_STEPS.first().unwrap_or(&15))
        };

        let new_scale = next_pct as f32 / 100.0;
        if let (Some(cursor), Some(bounds)) = (cursor_pos, stage_bounds)
            && old_scale > 0.001
        {
            let center_x: f32 = (bounds.origin.x + bounds.size.width * 0.5).into();
            let center_y: f32 = (bounds.origin.y + bounds.size.height * 0.5).into();
            let cx_pos: f32 = cursor.x.into();
            let cy_pos: f32 = cursor.y.into();
            let rel_x = cx_pos - center_x;
            let rel_y = cy_pos - center_y;
            let ratio = 1.0 - (new_scale / old_scale);
            self.pan.0 += (rel_x - self.pan.0) * ratio;
            self.pan.1 += (rel_y - self.pan.1) * ratio;
        }
        self.zoom_percent = Some(next_pct);
    }
}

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

/// Interactive callbacks shared by both main Image view and Lightbox stage.
pub struct ImageStageCallbacks<FBounds, FWheel, FDragStart, FDragMove, FDragEnd>
where
    FBounds: Fn(Bounds<Pixels>) + 'static,
    FWheel: Fn(&ScrollEvent, &mut Window, &mut App) + 'static,
    FDragStart: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    FDragMove: Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static,
    FDragEnd: Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
{
    pub on_bounds: FBounds,
    pub on_wheel: FWheel,
    pub on_drag_start: FDragStart,
    pub on_drag_move: FDragMove,
    pub on_drag_end: FDragEnd,
}

/// Unified GPUI image source reference for raster [`Image`] assets and dynamically
/// re-rasterized vector SVG [`RenderImage`] bitmaps.
#[derive(Clone, Copy)]
pub enum PreparedImageRef<'a> {
    Encoded(&'a Arc<Image>),
    Rendered(&'a Arc<RenderImage>),
}

impl PreparedImageRef<'_> {
    fn to_image_source(self) -> ImageSource {
        match self {
            Self::Encoded(img) => ImageSource::Image(img.clone()),
            Self::Rendered(img) => ImageSource::Render(img.clone()),
        }
    }
}

/// Wraps a simple SVG payload in a lossless rotated root `<svg>` transform for 90°/180°/270°
/// client-side GPUI rotation without round-tripping through `glimpse-worker`.
pub fn wrap_rotated_svg(raw_svg: &[u8], base_w: f32, base_h: f32, quarters: u8) -> Vec<u8> {
    let q = quarters % 4;
    if q == 0 {
        return raw_svg.to_vec();
    }
    let w = base_w.max(1.0);
    let h = base_h.max(1.0);
    let (out_w, out_h, transform) = match q {
        1 => (h, w, format!("translate({h} 0) rotate(90)")),
        2 => (w, h, format!("translate({w} {h}) rotate(180)")),
        _ => (h, w, format!("translate(0 {w}) rotate(270)")),
    };
    let text = String::from_utf8_lossy(raw_svg);
    // Strip optional XML declaration / DOCTYPE so the inner `<svg>` nests cleanly as valid XML.
    let inner = match text.find("<svg").or_else(|| text.find("<SVG")) {
        Some(idx) => &text[idx..],
        None => text.as_ref(),
    };
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{out_w}" height="{out_h}" viewBox="0 0 {out_w} {out_h}"><g transform="{transform}">{inner}</g></svg>"#
    )
    .into_bytes()
}

pub struct ImageViewProps<'a> {
    pub cached_image: Option<PreparedImageRef<'a>>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub stage: &'a ImageStageState,
    pub show_checkerboard: bool,
    pub use_webview_svg: bool,
    pub webview_error: Option<&'a str>,
    pub source_note: Option<&'a str>,
    pub strings: &'a Strings,
}

pub struct ImageLightboxProps<'a> {
    pub image: &'a Arc<Image>,
    pub caption: &'a str,
    pub width: u32,
    pub height: u32,
    pub stage: &'a ImageStageState,
    pub strings: &'a Strings,
}

/// GPU-accelerated transparency checkerboard drawn directly via GPUI `canvas` quads
/// (zero child Flexbox DOM nodes; paints only the visible stage bounds).
fn render_checkerboard_canvas() -> impl IntoElement {
    canvas(
        |_, _, _| {},
        |bounds, _, window, _| {
            let light = Hsla::from(rgb(0xF5F6F8));
            let dark = Hsla::from(rgb(0xD4D8DF));
            window.paint_quad(fill(bounds, light));
            let tile = 14.0f32;
            let x0: f32 = bounds.origin.x.into();
            let y0: f32 = bounds.origin.y.into();
            let w: f32 = bounds.size.width.into();
            let h: f32 = bounds.size.height.into();
            if w <= 0.0 || h <= 0.0 {
                return;
            }
            let cols = (w / tile).ceil() as usize;
            let rows = (h / tile).ceil() as usize;
            for row in 0..rows {
                let ry0 = y0 + row as f32 * tile;
                let ry1 = (ry0 + tile).min(y0 + h);
                let mut col = usize::from(row.is_multiple_of(2));
                while col < cols {
                    let rx0 = x0 + col as f32 * tile;
                    let rx1 = (rx0 + tile).min(x0 + w);
                    window.paint_quad(fill(
                        Bounds::from_corners(point(px(rx0), px(ry0)), point(px(rx1), px(ry1))),
                        dark,
                    ));
                    col += 2;
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

struct StageRenderConfig<'a> {
    id: &'static str,
    image: PreparedImageRef<'a>,
    width: Option<u32>,
    height: Option<u32>,
    stage: &'a ImageStageState,
    show_checkerboard: bool,
    fit_padding: Pixels,
    min_scaled_dim: f32,
}

fn render_image_stage<FBounds, FWheel, FDragStart, FDragMove, FDragEnd>(
    cfg: StageRenderConfig<'_>,
    callbacks: ImageStageCallbacks<FBounds, FWheel, FDragStart, FDragMove, FDragEnd>,
) -> Stateful<Div>
where
    FBounds: Fn(Bounds<Pixels>) + 'static,
    FWheel: Fn(&ScrollEvent, &mut Window, &mut App) + 'static,
    FDragStart: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    FDragMove: Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static,
    FDragEnd: Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
{
    let (pan_x, pan_y) = cfg.stage.pan;
    let on_bounds = callbacks.on_bounds;

    let bounds_probe = canvas(
        move |bounds, _window, _cx| {
            on_bounds(bounds);
        },
        |_, _, _, _| {},
    )
    .absolute()
    .inset_0();

    let mut stage = div()
        .id(cfg.id)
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
        .on_scroll(callbacks.on_wheel)
        .on_mouse_down(MouseButton::Left, callbacks.on_drag_start)
        .on_mouse_move(callbacks.on_drag_move)
        .on_mouse_up(MouseButton::Left, callbacks.on_drag_end);

    stage = if cfg.stage.dragging {
        stage.cursor_grabbing()
    } else {
        stage.cursor_grab()
    };

    if cfg.show_checkerboard {
        stage = stage.child(render_checkerboard_canvas());
    }

    let image_el: AnyElement = if let Some(pct) = cfg.stage.zoom_percent {
        let (base_w, base_h) = match (cfg.width, cfg.height) {
            (Some(w), Some(h)) => (w as f32, h as f32),
            _ => cfg
                .stage
                .bounds
                .get()
                .map(|b| {
                    let sw: f32 = b.size.width.into();
                    let sh: f32 = b.size.height.into();
                    ((sw - 16.0).max(200.0), (sh - 16.0).max(200.0))
                })
                .unwrap_or((800.0, 600.0)),
        };
        let scale = pct as f32 / 100.0;
        let scaled_w = (base_w * scale).max(cfg.min_scaled_dim);
        let scaled_h = (base_h * scale).max(cfg.min_scaled_dim);
        div()
            .relative()
            .left(px(pan_x))
            .top(px(pan_y))
            .flex_shrink_0()
            .child(
                img(cfg.image.to_image_source())
                    .w(px(scaled_w))
                    .h(px(scaled_h))
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element()
    } else {
        div()
            .relative()
            .left(px(pan_x))
            .top(px(pan_y))
            .flex()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .w_full()
            .h_full()
            .items_center()
            .justify_center()
            .p(cfg.fit_padding)
            .child(
                img(cfg.image.to_image_source())
                    .max_w_full()
                    .max_h_full()
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element()
    };

    stage.child(image_el)
}

pub fn render_image_view<FBounds, FWheel, FDragStart, FDragMove, FDragEnd>(
    props: ImageViewProps<'_>,
    callbacks: ImageStageCallbacks<FBounds, FWheel, FDragStart, FDragMove, FDragEnd>,
    cx: &App,
) -> AnyElement
where
    FBounds: Fn(Bounds<Pixels>) + 'static,
    FWheel: Fn(&ScrollEvent, &mut Window, &mut App) + 'static,
    FDragStart: Fn(&MouseDownEvent, &mut Window, &mut App) + 'static,
    FDragMove: Fn(&MouseMoveEvent, &mut Window, &mut App) + 'static,
    FDragEnd: Fn(&MouseUpEvent, &mut Window, &mut App) + 'static,
{
    let stage: AnyElement = if props.use_webview_svg {
        let on_bounds = callbacks.on_bounds;
        let bounds_probe = canvas(
            move |bounds, _window, _cx| {
                on_bounds(bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();

        let mut placeholder = div()
            .id("svg-webview-stage")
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
            .child(bounds_probe);

        if props.show_checkerboard {
            placeholder = placeholder.child(render_checkerboard_canvas());
        }
        if let Some(err) = props.webview_error {
            placeholder = placeholder.child(
                div()
                    .px_4()
                    .py_2()
                    .rounded_lg()
                    .bg(cx.theme().secondary.opacity(0.85))
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("WebView SVG: {err}")),
            );
        }
        placeholder.into_any_element()
    } else {
        let Some(image) = props.cached_image else {
            return div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .h_full()
                .items_center()
                .justify_center()
                .child(Label::new(props.strings.image_prepare_error))
                .into_any_element();
        };

        render_image_stage(
            StageRenderConfig {
                id: "image-interactive-stage",
                image,
                width: props.width,
                height: props.height,
                stage: props.stage,
                show_checkerboard: props.show_checkerboard,
                fit_padding: px(8.0),
                min_scaled_dim: 24.0,
            },
            callbacks,
        )
        .into_any_element()
    };

    let mut wrapper = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .overflow_hidden()
        .child(stage);

    if let Some(note) = props.source_note {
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
/// inside Markdown or HTML previews (reuses [`render_image_stage`] for pan/zoom/drag).
pub fn render_image_lightbox<FBounds, FWheel, FDragStart, FDragMove, FDragEnd, FCopy, FClose>(
    props: ImageLightboxProps<'_>,
    stage_callbacks: ImageStageCallbacks<FBounds, FWheel, FDragStart, FDragMove, FDragEnd>,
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
    let close_bg = on_close.clone();

    let stage = render_image_stage(
        StageRenderConfig {
            id: "lightbox-image-stage",
            image: PreparedImageRef::Encoded(props.image),
            width: Some(props.width),
            height: Some(props.height),
            stage: props.stage,
            show_checkerboard: false,
            fit_padding: px(24.0),
            min_scaled_dim: 32.0,
        },
        stage_callbacks,
    );

    let zoom_tag = props
        .stage
        .zoom_percent
        .map(|z| format!("{z}%"))
        .unwrap_or_else(|| props.strings.zoom_fit.to_string());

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
                                .child(props.caption.to_string()),
                        )
                        .child(
                            div()
                                .px_2()
                                .py(px(1.0))
                                .rounded_full()
                                .bg(cx.theme().secondary)
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("{} × {} · {zoom_tag}", props.width, props.height)),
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
                                .label(props.strings.ctx_copy_image)
                                .on_click(on_copy),
                        )
                        .child(
                            Button::new("lightbox-close")
                                .ghost()
                                .xsmall()
                                .icon(Icon::new(IconName::Close).w(px(14.0)).h(px(14.0)))
                                .tooltip(props.strings.tip_close)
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
                .child(props.strings.lightbox_hint),
        )
        .into_any_element()
}
