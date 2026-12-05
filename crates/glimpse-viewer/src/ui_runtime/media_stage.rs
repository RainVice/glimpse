use std::{cell::Cell, rc::Rc, sync::Arc};

use glimpse_core::{ImageFormatKind, Strings};
use gpui_kit::{
    component::{
        ActiveTheme, IconName,
        button::{Button, ButtonVariant, ButtonVariants},
    },
    *,
};

/// Discrete zoom steps (%) for keyboard & toolbar +/- stepping across image/media stages.
pub const IMAGE_ZOOM_STEPS: &[u32] = &[
    15, 25, 33, 50, 67, 75, 100, 125, 150, 200, 300, 400, 600, 800, 1200, 1600,
];
pub const MIN_IMAGE_SCALE: f32 = 0.15;
pub const MAX_IMAGE_SCALE: f32 = 16.0;

/// Reusable interactive zoom & pan stage state shared by `UiNode::MediaStage` and the Lightbox.
#[derive(Clone)]
pub struct ImageStageState {
    /// `None` = Fit-to-stage; `Some(scale)` = explicit scale factor (`1.0` = 100% native pixels).
    pub scale: Option<f32>,
    pub pan_x: f32,
    pub pan_y: f32,
    pub drag_origin: Option<(f32, f32, f32, f32)>,
    pub bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// Estimated viewport size from `window.viewport_size()` used before Frame-1 bounds paint.
    pub fallback_size: Option<(f32, f32)>,
}

impl Default for ImageStageState {
    fn default() -> Self {
        Self {
            scale: None,
            pan_x: 0.0,
            pan_y: 0.0,
            drag_origin: None,
            bounds: Rc::new(Cell::new(None)),
            fallback_size: None,
        }
    }
}

impl ImageStageState {
    pub fn seed_viewport_hint(&mut self, est_w: f32, est_h: f32) {
        if self.bounds.get().is_none()
            && est_w.is_finite()
            && est_w > 64.0
            && est_h.is_finite()
            && est_h > 64.0
        {
            self.fallback_size = Some((est_w, est_h));
        }
    }

    pub fn reset(&mut self) {
        self.scale = None;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.drag_origin = None;
    }

    pub fn zoom_percent(&self) -> Option<u32> {
        self.scale.map(|s| (s * 100.0).round() as u32)
    }

    pub fn stage_size(&self) -> (f32, f32) {
        if let Some(b) = self.bounds.get() {
            let w: f32 = b.size.width.into();
            let h: f32 = b.size.height.into();
            if w > 32.0 && h > 32.0 {
                return (w, h);
            }
        }
        self.fallback_size.unwrap_or((820.0, 540.0))
    }

    pub fn fit_scale(&self, img_w: u32, img_h: u32) -> f32 {
        let (sw, sh) = self.stage_size();
        let avail_w = (sw - 24.0).max(64.0);
        let avail_h = (sh - 24.0).max(64.0);
        let iw = (img_w.max(1)) as f32;
        let ih = (img_h.max(1)) as f32;
        (avail_w / iw).min(avail_h / ih).clamp(0.05, 1.0)
    }

    pub fn effective_scale(&self, img_w: u32, img_h: u32) -> f32 {
        self.scale
            .unwrap_or_else(|| self.fit_scale(img_w, img_h))
            .clamp(MIN_IMAGE_SCALE, MAX_IMAGE_SCALE)
    }

    /// Zooms smoothly anchored at `cursor_pos` (or stage center when `None`) so the pixel under
    /// the mouse pointer stays locked in place.
    pub fn zoom_at(
        &mut self,
        img_w: u32,
        img_h: u32,
        direction: isize,
        cursor_pos: Option<Point<Pixels>>,
    ) {
        let old_scale = self.effective_scale(img_w, img_h);
        let next_scale = if cursor_pos.is_some() {
            let factor = if direction > 0 { 1.18 } else { 1.0 / 1.18 };
            (old_scale * factor).clamp(MIN_IMAGE_SCALE, MAX_IMAGE_SCALE)
        } else {
            let cur_pct = (old_scale * 100.0).round() as u32;
            let next_pct = if direction > 0 {
                IMAGE_ZOOM_STEPS
                    .iter()
                    .copied()
                    .find(|&step| step > cur_pct + 2)
                    .unwrap_or(*IMAGE_ZOOM_STEPS.last().unwrap_or(&1600))
            } else {
                IMAGE_ZOOM_STEPS
                    .iter()
                    .rev()
                    .copied()
                    .find(|&step| step + 2 < cur_pct)
                    .unwrap_or(*IMAGE_ZOOM_STEPS.first().unwrap_or(&15))
            };
            (next_pct as f32 / 100.0).clamp(MIN_IMAGE_SCALE, MAX_IMAGE_SCALE)
        };

        if (next_scale - old_scale).abs() < 0.001 {
            return;
        }

        if let (Some(pos), Some(bounds)) = (cursor_pos, self.bounds.get()) {
            let bx: f32 = bounds.origin.x.into();
            let by: f32 = bounds.origin.y.into();
            let bw: f32 = bounds.size.width.into();
            let bh: f32 = bounds.size.height.into();
            let cx_pt = bx + bw * 0.5;
            let cy_pt = by + bh * 0.5;
            let px_x: f32 = pos.x.into();
            let px_y: f32 = pos.y.into();
            let rel_x = px_x - cx_pt;
            let rel_y = px_y - cy_pt;
            let ratio = 1.0 - next_scale / old_scale;
            self.pan_x += (rel_x - self.pan_x) * ratio;
            self.pan_y += (rel_y - self.pan_y) * ratio;
        }

        self.scale = Some(next_scale);
    }

    pub fn begin_drag(&mut self, pos: Point<Pixels>) {
        let x: f32 = pos.x.into();
        let y: f32 = pos.y.into();
        self.drag_origin = Some((x, y, self.pan_x, self.pan_y));
    }

    pub fn update_drag(&mut self, pos: Point<Pixels>) -> bool {
        if let Some((sx, sy, ox, oy)) = self.drag_origin {
            let x: f32 = pos.x.into();
            let y: f32 = pos.y.into();
            self.pan_x = ox + (x - sx);
            self.pan_y = oy + (y - sy);
            true
        } else {
            false
        }
    }

    pub fn end_drag(&mut self) -> bool {
        self.drag_origin.take().is_some()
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
        ImageFormatKind::Pnm => ImageFormat::Png,
    }
}

/// Zero-dependency magic-byte image format & dimension sniffer for local/remote inline images.
pub fn sniff_image_format_and_dims(bytes: &[u8]) -> Option<(ImageFormatKind, u32, u32)> {
    if bytes.len() >= 24 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return Some((ImageFormatKind::Png, w.max(1), h.max(1)));
    }
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return Some((ImageFormatKind::Gif, w.max(1), h.max(1)));
    }
    if bytes.len() >= 26 && bytes.starts_with(b"BM") {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]).unsigned_abs();
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
        return Some((ImageFormatKind::Bmp, w.max(1), h.max(1)));
    }
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2usize;
        while i + 9 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = bytes[i + 1];
            i += 2;
            if marker == 0xD8 || marker == 0xD9 || marker == 0x01 || (0xD0..=0xD7).contains(&marker)
            {
                continue;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            if matches!(
                marker,
                0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
            ) && i + 7 <= bytes.len()
            {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                return Some((ImageFormatKind::Jpeg, w.max(1), h.max(1)));
            }
            i += seg_len;
        }
        return Some((ImageFormatKind::Jpeg, 800, 600));
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        if bytes.len() >= 30 && &bytes[12..16] == b"VP8X" {
            let w = 1 + (bytes[24] as u32 | ((bytes[25] as u32) << 8) | ((bytes[26] as u32) << 16));
            let h = 1 + (bytes[27] as u32 | ((bytes[28] as u32) << 8) | ((bytes[29] as u32) << 16));
            return Some((ImageFormatKind::Webp, w, h));
        }
        return Some((ImageFormatKind::Webp, 800, 600));
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(512)]);
    if head.contains("<svg") || head.contains("<SVG") {
        let (w, h) = glimpse_core::parse_svg_dimensions(bytes);
        return Some((ImageFormatKind::Svg, w.unwrap_or(600), h.unwrap_or(400)));
    }
    None
}

/// Wraps a simple SVG payload inside a rotated root `<svg>` viewport when `rotation_quarters % 4 != 0`
/// so pure-Rust `usvg`/`resvg` re-rasterizes it cleanly at any 90° orientation.
pub fn wrap_rotated_svg(svg_bytes: &[u8], rotation_quarters: u8) -> Vec<u8> {
    let q = rotation_quarters % 4;
    if q == 0 {
        return svg_bytes.to_vec();
    }
    let (w, h) = glimpse_core::parse_svg_dimensions(svg_bytes);
    let w = w.unwrap_or(512) as f32;
    let h = h.unwrap_or(512) as f32;
    let (out_w, out_h, transform) = match q {
        1 => (h, w, format!("translate({h} 0) rotate(90)")),
        2 => (w, h, format!("translate({w} {h}) rotate(180)")),
        _ => (h, w, format!("translate(0 {w}) rotate(270)")),
    };
    let raw = String::from_utf8_lossy(svg_bytes);
    let inner = raw
        .find("<svg")
        .or_else(|| raw.find("<SVG"))
        .map(|pos| &raw[pos..])
        .unwrap_or(raw.as_ref());
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{out_w}" height="{out_h}" viewBox="0 0 {out_w} {out_h}"><g transform="{transform}">{inner}</g></svg>"#
    )
    .into_bytes()
}

/// Decoded visual surface handed to `render_interactive_media_stage`.
pub enum PreparedMediaSurface<'a> {
    Raster(&'a Arc<Image>),
    RenderedSvg(&'a Arc<RenderImage>),
}

/// GPU checkerboard canvas painted behind transparent images/SVGs.
pub fn checkerboard_canvas(is_dark: bool) -> AnyElement {
    let light = Hsla::from(rgb(if is_dark { 0x1E2025 } else { 0xF5F6F8 }));
    let dark = Hsla::from(rgb(if is_dark { 0x282B32 } else { 0xD4D8DF }));
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let x0: f32 = bounds.origin.x.into();
            let y0: f32 = bounds.origin.y.into();
            let w: f32 = bounds.size.width.into();
            let h: f32 = bounds.size.height.into();
            let tile = 14.0_f32;
            window.paint_quad(fill(bounds, light));
            let cols = (w / tile).ceil() as usize;
            let rows = (h / tile).ceil() as usize;
            for r in 0..rows {
                for c in 0..cols {
                    if (r + c) % 2 == 1 {
                        let tx = x0 + c as f32 * tile;
                        let ty = y0 + r as f32 * tile;
                        let tw = tile.min((x0 + w - tx).max(0.0));
                        let th = tile.min((y0 + h - ty).max(0.0));
                        if tw > 0.5 && th > 0.5 {
                            window.paint_quad(fill(
                                Bounds::new(point(px(tx), px(ty)), size(px(tw), px(th))),
                                dark,
                            ));
                        }
                    }
                }
            }
        },
    )
    .size_full()
    .into_any_element()
}

pub type MediaWheelZoomFn = Box<dyn Fn(isize, Point<Pixels>, &mut Window, &mut App) + 'static>;
pub type MediaMouseDownFn = Box<dyn Fn(Point<Pixels>, usize, &mut Window, &mut App) + 'static>;
pub type MediaMouseMoveFn = Box<dyn Fn(Point<Pixels>, &mut Window, &mut App) + 'static>;
pub type MediaUnitFn = Box<dyn Fn(&mut Window, &mut App) + 'static>;

pub struct MediaStageCallbacks {
    pub on_wheel_zoom: MediaWheelZoomFn,
    pub on_mouse_down: MediaMouseDownFn,
    pub on_mouse_move: MediaMouseMoveFn,
    pub on_mouse_up: MediaUnitFn,
}

/// Renders an interactive GPU pan/zoom/rotate media stage (`UiNode::MediaStage { interactive: true }`).
#[allow(clippy::too_many_arguments)]
pub fn render_interactive_media_stage(
    id: &str,
    surface: Option<PreparedMediaSurface<'_>>,
    raw_width: u32,
    raw_height: u32,
    stage: &ImageStageState,
    rotation_quarters: u8,
    checkerboard: bool,
    callbacks: MediaStageCallbacks,
    strings: &Strings,
    cx: &App,
) -> AnyElement {
    let is_svg_rendered = matches!(surface, Some(PreparedMediaSurface::RenderedSvg(_)));
    let (eff_w, eff_h) = if is_svg_rendered && rotation_quarters % 2 == 1 {
        (raw_height.max(1), raw_width.max(1))
    } else {
        (raw_width.max(1), raw_height.max(1))
    };

    let scale = stage.effective_scale(eff_w, eff_h);
    let draw_w = (eff_w as f32 * scale).max(12.0);
    let draw_h = (eff_h as f32 * scale).max(12.0);
    let bounds_cell = Rc::clone(&stage.bounds);

    let bounds_probe = canvas(
        move |bounds, _, _| {
            bounds_cell.set(Some(bounds));
        },
        |_, _, _, _| {},
    )
    .size_full();

    let media_el: AnyElement = match surface {
        Some(PreparedMediaSurface::Raster(image)) => {
            let mut im = img(Arc::clone(image))
                .w(px(draw_w))
                .h(px(draw_h))
                .object_fit(ObjectFit::Contain);
            if !rotation_quarters.is_multiple_of(4) {
                im = im.w(px(draw_w)).h(px(draw_h));
            }
            im.into_any_element()
        }
        Some(PreparedMediaSurface::RenderedSvg(render_img)) => img(Arc::clone(render_img))
            .w(px(draw_w))
            .h(px(draw_h))
            .object_fit(ObjectFit::Contain)
            .into_any_element(),
        None => div()
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(strings.image_prepare_error)
            .into_any_element(),
    };

    let is_dragging = stage.drag_origin.is_some();
    let MediaStageCallbacks {
        on_wheel_zoom,
        on_mouse_down,
        on_mouse_move,
        on_mouse_up,
    } = callbacks;

    let mut root = div()
        .id(ElementId::Name(format!("media-stage-{id}").into()))
        .relative()
        .flex()
        .flex_1()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .items_center()
        .justify_center()
        .bg(cx.theme().secondary.opacity(0.25))
        .cursor(if is_dragging {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::OpenHand
        })
        .on_scroll(move |ev: &ScrollEvent, window, cx| {
            let dy: f32 = ev.delta.pixel_delta(px(20.0)).y.into();
            if dy.abs() > 0.01 {
                on_wheel_zoom(if dy > 0.0 { 1 } else { -1 }, ev.position, window, cx);
                cx.stop_propagation();
            }
        })
        .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, window, cx| {
            on_mouse_down(ev.position, ev.click_count, window, cx);
        })
        .on_mouse_move(move |ev: &MouseMoveEvent, window, cx| {
            if ev.pressed_button == Some(MouseButton::Left) {
                on_mouse_move(ev.position, window, cx);
            }
        })
        .on_mouse_up(MouseButton::Left, move |_, window, cx| {
            on_mouse_up(window, cx);
        });

    if checkerboard {
        let is_dark = cx.theme().background.l < 0.5;
        root = root.child(
            div()
                .absolute()
                .inset_0()
                .child(checkerboard_canvas(is_dark)),
        );
    }

    root = root
        .child(div().absolute().inset_0().child(bounds_probe))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .ml(px(stage.pan_x * 2.0))
                .mt(px(stage.pan_y * 2.0))
                .child(media_el),
        );

    root.into_any_element()
}

/// Renders a non-interactive inline image/thumbnail (`UiNode::MediaStage { interactive: false }`)
/// such as Markdown figures, PDF pages, or Audio album art.
#[allow(clippy::too_many_arguments)]
pub fn render_inline_media(
    id: &str,
    surface: Option<PreparedMediaSurface<'_>>,
    width: Option<u32>,
    height: Option<u32>,
    max_height: Option<f32>,
    caption: Option<&str>,
    on_click: Option<MediaUnitFn>,
    cx: &App,
) -> AnyElement {
    let border = cx.theme().border.opacity(0.5);
    let muted = cx.theme().muted_foreground;

    let mut frame = div()
        .id(ElementId::Name(format!("inline-media-{id}").into()))
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .overflow_hidden();

    let media_el: AnyElement = match surface {
        Some(PreparedMediaSurface::Raster(image)) => {
            let mut im = img(Arc::clone(image)).object_fit(ObjectFit::Contain);
            if let Some(mh) = max_height {
                im = im.max_h(px(mh));
            }
            if let (Some(w), Some(h)) = (width, height)
                && w > 0
                && h > 0
            {
                let mut disp_w = w as f32;
                let mut disp_h = h as f32;
                if let Some(mh) = max_height
                    && disp_h > mh
                {
                    let ratio = mh / disp_h;
                    disp_w *= ratio;
                    disp_h = mh;
                }
                im = im.w(px(disp_w)).h(px(disp_h));
            }
            im.rounded_md().into_any_element()
        }
        Some(PreparedMediaSurface::RenderedSvg(render_img)) => {
            let mut im = img(Arc::clone(render_img)).object_fit(ObjectFit::Contain);
            if let Some(mh) = max_height {
                im = im.max_h(px(mh));
            }
            im.rounded_md().into_any_element()
        }
        None => div()
            .px_4()
            .py_3()
            .rounded_md()
            .bg(cx.theme().secondary.opacity(0.5))
            .border_1()
            .border_color(border)
            .text_xs()
            .text_color(muted)
            .child(caption.unwrap_or("Loading image…").to_string())
            .into_any_element(),
    };

    let mut img_box = div()
        .rounded_lg()
        .overflow_hidden()
        .border_1()
        .border_color(border)
        .bg(cx.theme().secondary.opacity(0.2))
        .child(media_el);

    if let Some(cb) = on_click {
        img_box =
            img_box
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    cx.stop_propagation();
                    cb(window, cx);
                });
    }

    frame = frame.child(img_box);
    if let Some(cap) = caption
        && !cap.is_empty()
    {
        frame = frame.child(div().text_xs().text_color(muted).child(cap.to_string()));
    }

    frame.into_any_element()
}

/// Renders the full-window interactive image Lightbox modal overlay.
#[allow(clippy::too_many_arguments)]
pub fn render_lightbox_overlay(
    image: &Arc<Image>,
    caption: &str,
    width: u32,
    height: u32,
    stage: &ImageStageState,
    callbacks: MediaStageCallbacks,
    on_close: MediaUnitFn,
    strings: &Strings,
    cx: &App,
) -> AnyElement {
    let on_close = Rc::new(on_close);
    let close_bg = Rc::clone(&on_close);
    let close_btn = on_close;

    let zoom_label = stage
        .zoom_percent()
        .map(|p| format!("{p}%"))
        .unwrap_or_else(|| strings.zoom_fit.to_string());

    div()
        .id("glimpse-lightbox-overlay")
        .absolute()
        .inset_0()
        .flex()
        .flex_col()
        .bg(gpui_kit::black().opacity(0.84))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            close_bg(window, cx);
        })
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px_4()
                .py_2()
                .bg(gpui_kit::black().opacity(0.45))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_3()
                        .text_xs()
                        .text_color(gpui_kit::white().opacity(0.9))
                        .child(caption.to_string())
                        .child(
                            div()
                                .text_color(gpui_kit::white().opacity(0.6))
                                .child(format!(
                                    "{width}×{height} · {zoom_label} · {}",
                                    strings.lightbox_hint
                                )),
                        ),
                )
                .child(
                    Button::new("lightbox-close")
                        .with_variant(ButtonVariant::Ghost)
                        .compact()
                        .icon(IconName::Close)
                        .on_click(move |_, window, cx| close_btn(window, cx)),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h(px(0.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(render_interactive_media_stage(
                    "lightbox",
                    Some(PreparedMediaSurface::Raster(image)),
                    width,
                    height,
                    stage,
                    0,
                    false,
                    callbacks,
                    strings,
                    cx,
                )),
        )
        .into_any_element()
}
