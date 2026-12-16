use std::{
    cell::Cell,
    io::Cursor,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use glimpse_core::{ImageFormatKind, Strings};
use glimpse_ui::{IconName as LucideIcon, prelude::FluentBuilder as _, *};

use super::{active_toggle_variant, svg_viewport::RenderedSvgSlice};

/// Discrete zoom steps (%) for keyboard & toolbar +/- stepping across raster image stages.
pub const IMAGE_ZOOM_STEPS: &[u32] = &[
    15, 25, 33, 50, 67, 75, 100, 125, 150, 200, 300, 400, 600, 800, 1200, 1600,
];
/// Extended discrete zoom steps (%) for lossless vector SVG stages (up to 6400%).
pub const VECTOR_ZOOM_STEPS: &[u32] = &[
    15, 25, 33, 50, 67, 75, 100, 125, 150, 200, 300, 400, 600, 800, 1200, 1600, 2400, 3200, 4800,
    6400,
];
pub const MIN_IMAGE_SCALE: f32 = 0.15;
pub const MAX_IMAGE_SCALE: f32 = 16.0;
pub const MAX_VECTOR_SCALE: f32 = 64.0;

/// Reusable interactive zoom & pan stage state shared by `UiNode::MediaStage` and the Lightbox.
#[derive(Clone)]
pub struct ImageStageState {
    /// `None` = Fit-to-stage; `Some(scale)` = explicit scale factor (`1.0` = 100% native pixels).
    pub scale: Option<f32>,
    pub pan_x: f32,
    pub pan_y: f32,
    pub drag_origin: Option<(f32, f32, f32, f32)>,
    pub bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    /// True for lossless vector SVG stages (allows fitting small icons cleanly and zooming up to 6400%).
    pub is_vector: bool,
}

impl Default for ImageStageState {
    fn default() -> Self {
        Self {
            scale: None,
            pan_x: 0.0,
            pan_y: 0.0,
            drag_origin: None,
            bounds: Rc::new(Cell::new(None)),
            is_vector: false,
        }
    }
}

impl ImageStageState {
    pub fn reset(&mut self) {
        self.scale = None;
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.drag_origin = None;
    }

    /// Toggles cleanly between native `1:1` pixel zoom (`100%`) and fit-to-stage.
    pub fn toggle_one_to_one(&mut self) {
        let is_one_to_one = self.scale.is_some_and(|s| (s - 1.0).abs() < 0.005);
        self.scale = if is_one_to_one { None } else { Some(1.0) };
        self.pan_x = 0.0;
        self.pan_y = 0.0;
        self.drag_origin = None;
    }

    pub fn is_one_to_one(&self) -> bool {
        self.scale.is_some_and(|s| (s - 1.0).abs() < 0.005)
    }

    pub fn zoom_percent(&self) -> Option<u32> {
        self.scale.map(|s| (s * 100.0).round() as u32)
    }

    #[inline]
    pub fn max_scale(&self) -> f32 {
        if self.is_vector {
            MAX_VECTOR_SCALE
        } else {
            MAX_IMAGE_SCALE
        }
    }

    #[inline]
    fn zoom_steps(&self) -> &'static [u32] {
        if self.is_vector {
            VECTOR_ZOOM_STEPS
        } else {
            IMAGE_ZOOM_STEPS
        }
    }

    pub fn stage_size(&self) -> (f32, f32) {
        if let Some(b) = self.bounds.get() {
            let w: f32 = b.size.width.into();
            let h: f32 = b.size.height.into();
            if w > 32.0 && h > 32.0 {
                return (w, h);
            }
        }
        (820.0, 540.0)
    }

    pub fn fit_scale_f32(&self, img_w: f32, img_h: f32) -> f32 {
        let (sw, sh) = self.stage_size();
        let avail_w = (sw - 24.0).max(64.0);
        let avail_h = (sh - 24.0).max(64.0);
        let iw = img_w.max(1.0);
        let ih = img_h.max(1.0);
        let max_fit = if self.is_vector {
            MAX_VECTOR_SCALE
        } else {
            1.0
        };
        (avail_w / iw).min(avail_h / ih).clamp(0.05, max_fit)
    }

    pub fn fit_scale(&self, img_w: u32, img_h: u32) -> f32 {
        self.fit_scale_f32(img_w.max(1) as f32, img_h.max(1) as f32)
    }

    pub fn effective_scale_f32(&self, img_w: f32, img_h: f32) -> f32 {
        let fit = self.fit_scale_f32(img_w, img_h);
        let max_s = self.max_scale();
        let min_s = MIN_IMAGE_SCALE.min(fit).min(max_s);
        self.scale.unwrap_or(fit).clamp(min_s, max_s)
    }

    pub fn effective_scale(&self, img_w: u32, img_h: u32) -> f32 {
        self.effective_scale_f32(img_w.max(1) as f32, img_h.max(1) as f32)
    }

    fn apply_anchored_scale(
        &mut self,
        old_scale: f32,
        next_scale: f32,
        cursor_pos: Option<Point<Pixels>>,
    ) {
        if !next_scale.is_finite() || (next_scale - old_scale).abs() < 0.0005 {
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

    /// Zooms continuously by multiplicative `factor` anchored at `cursor_pos` (used by trackpad
    /// pinch gestures and smooth wheel steps).
    pub fn zoom_by_factor(
        &mut self,
        img_w: u32,
        img_h: u32,
        factor: f32,
        cursor_pos: Option<Point<Pixels>>,
    ) {
        if !factor.is_finite() || factor <= 0.0 {
            return;
        }
        let max_s = self.max_scale();
        let min_s = MIN_IMAGE_SCALE.min(self.fit_scale(img_w, img_h)).min(max_s);
        let old_scale = self.effective_scale(img_w, img_h);
        let next_scale = (old_scale * factor).clamp(min_s, max_s);
        self.apply_anchored_scale(old_scale, next_scale, cursor_pos);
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
        if cursor_pos.is_some() {
            let factor = if direction > 0 { 1.18 } else { 1.0 / 1.18 };
            self.zoom_by_factor(img_w, img_h, factor, cursor_pos);
            return;
        }
        let max_s = self.max_scale();
        let min_s = MIN_IMAGE_SCALE.min(self.fit_scale(img_w, img_h)).min(max_s);
        let old_scale = self.effective_scale(img_w, img_h);
        let cur_pct = (old_scale * 100.0).round() as u32;
        let steps = self.zoom_steps();
        let next_pct = if direction > 0 {
            steps
                .iter()
                .copied()
                .find(|&step| step > cur_pct + 2)
                .unwrap_or(*steps.last().unwrap_or(&1600))
        } else {
            steps
                .iter()
                .rev()
                .copied()
                .find(|&step| step + 2 < cur_pct)
                .unwrap_or(*steps.first().unwrap_or(&15))
        };
        let next_scale = (next_pct as f32 / 100.0).clamp(min_s, max_s);
        self.apply_anchored_scale(old_scale, next_scale, None);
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

/// Dihedral $D_4$ orientation transform applied uniformly to both raster images and SVGs:
/// source pixels are rotated clockwise by `rot * 90°`, then mirrored in screen space by
/// `flip_h` / `flip_v` so toolbar flip actions always match visual horizontal/vertical axes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ImageTransform {
    pub rot: u8,
    pub flip_h: bool,
    pub flip_v: bool,
}

impl ImageTransform {
    pub fn is_identity(self) -> bool {
        let q = self.rot % 4;
        (q == 0 && !self.flip_h && !self.flip_v) || (q == 2 && self.flip_h && self.flip_v)
    }

    pub fn swaps_axes(self) -> bool {
        (self.rot % 2) == 1
    }

    pub fn rotate_cw(&mut self) {
        self.rot = (self.rot + 1) % 4;
        std::mem::swap(&mut self.flip_h, &mut self.flip_v);
    }

    pub fn flip_horizontal(&mut self) {
        self.flip_h = !self.flip_h;
    }

    pub fn flip_vertical(&mut self) {
        self.flip_v = !self.flip_v;
    }

    /// Compact canonical cache key across all 8 distinct $D_4$ orientations.
    pub fn canonical_code(self) -> u8 {
        let mut q = self.rot % 4;
        let mut fh = self.flip_h;
        let mut fv = self.flip_v;
        if fh && fv {
            q = (q + 2) % 4;
            fh = false;
            fv = false;
        }
        (q & 0x03) | ((fh as u8) << 2) | ((fv as u8) << 3)
    }
}

/// Applies [`ImageTransform`] to an RGBA/BGRA 4-byte-per-pixel buffer, returning `(out_w, out_h, dst)`.
pub fn transform_bgra_pixels(
    src: &[u8],
    w: u32,
    h: u32,
    transform: ImageTransform,
) -> (u32, u32, Vec<u8>) {
    let w_usize = w as usize;
    let h_usize = h as usize;
    if w == 0 || h == 0 || src.len() < w_usize.saturating_mul(h_usize).saturating_mul(4) {
        return (w, h, src.to_vec());
    }
    if transform.is_identity() {
        return (w, h, src[..w_usize * h_usize * 4].to_vec());
    }

    let q = transform.rot % 4;
    let (out_w, out_h) = if q % 2 == 1 { (h, w) } else { (w, h) };
    let ow = out_w as usize;
    let oh = out_h as usize;
    let mut dst = vec![0u8; ow * oh * 4];

    for sy in 0..h_usize {
        for sx in 0..w_usize {
            let (mut dx, mut dy) = match q {
                0 => (sx, sy),
                1 => (h_usize - 1 - sy, sx),
                2 => (w_usize - 1 - sx, h_usize - 1 - sy),
                _ => (sy, w_usize - 1 - sx),
            };
            if transform.flip_h {
                dx = ow - 1 - dx;
            }
            if transform.flip_v {
                dy = oh - 1 - dy;
            }
            let src_i = (sy * w_usize + sx) * 4;
            let dst_i = (dy * ow + dx) * 4;
            dst[dst_i..dst_i + 4].copy_from_slice(&src[src_i..src_i + 4]);
        }
    }
    (out_w, out_h, dst)
}

/// Transforms every frame of a GPUI [`RenderImage`] (preserving animated GIF/WebP frame delays).
pub fn transform_render_image(
    orig: &RenderImage,
    transform: ImageTransform,
) -> Option<Arc<RenderImage>> {
    let count = orig.frame_count();
    if count == 0 {
        return None;
    }
    let mut frames = Vec::with_capacity(count);
    for idx in 0..count {
        let sz = orig.size(idx);
        let w = sz.width.0.max(0) as u32;
        let h = sz.height.0.max(0) as u32;
        let bytes = orig.as_bytes(idx)?;
        let (nw, nh, out_bytes) = transform_bgra_pixels(bytes, w, h, transform);
        let buf = image::RgbaImage::from_raw(nw, nh, out_bytes)?;
        frames.push(image::Frame::from_parts(buf, 0, 0, orig.delay(idx)));
    }
    Some(Arc::new(RenderImage::new(frames)))
}

/// Encodes a single BGRA frame of a GPUI [`RenderImage`] into standard RGBA PNG bytes
/// (used for copying vector SVGs / rotated images cleanly to the OS image clipboard).
pub fn encode_render_image_to_png(render_img: &RenderImage, frame_idx: usize) -> Option<Vec<u8>> {
    use image::ImageEncoder as _;
    let count = render_img.frame_count();
    if count == 0 {
        return None;
    }
    let idx = frame_idx.min(count - 1);
    let sz = render_img.size(idx);
    let w = sz.width.0.max(0) as u32;
    let h = sz.height.0.max(0) as u32;
    let bgra = render_img.as_bytes(idx)?;
    let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if w == 0 || h == 0 || bgra.len() < expected {
        return None;
    }
    let mut rgba = bgra[..expected].to_vec();
    for px_chunk in rgba.as_chunks_mut::<4>().0 {
        px_chunk.swap(0, 2); // BGRA -> RGBA
    }
    let mut png = Vec::new();
    let enc = image::codecs::png::PngEncoder::new(&mut png);
    enc.write_image(&rgba, w, h, image::ExtendedColorType::Rgba8)
        .ok()?;
    Some(png)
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

/// Decoded visual surface handed to `render_interactive_media_stage` and `render_inline_media`.
pub enum PreparedMediaSurface<'a> {
    Raster(&'a Arc<Image>),
    Rendered(&'a Arc<RenderImage>, usize),
    VectorSlice(&'a RenderedSvgSlice),
}

/// Normalizes a frame delay from GIF/APNG/WebP (matches browser floor for 0ms frames).
pub fn normalized_frame_delay(delay: image::Delay) -> Duration {
    let dur = Duration::from(delay);
    if dur <= Duration::from_millis(10) {
        Duration::from_millis(100)
    } else {
        dur.max(Duration::from_millis(20))
    }
}

/// Fast, zero-allocation PNG chunk scan checking for an APNG `acTL` header with > 1 frame.
pub fn is_apng_bytes(bytes: &[u8]) -> bool {
    const PNG_SIG: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
    if bytes.len() < 33 || !bytes.starts_with(PNG_SIG) {
        return false;
    }
    let mut pos = 8usize;
    while pos + 12 <= bytes.len() {
        let len = u32::from_be_bytes([bytes[pos], bytes[pos + 1], bytes[pos + 2], bytes[pos + 3]])
            as usize;
        let kind = &bytes[pos + 4..pos + 8];
        if kind == b"IDAT" || kind == b"IEND" {
            return false;
        }
        if kind == b"acTL" && len >= 8 && pos + 12 <= bytes.len() {
            let num_frames = u32::from_be_bytes([
                bytes[pos + 8],
                bytes[pos + 9],
                bytes[pos + 10],
                bytes[pos + 11],
            ]);
            return num_frames > 1;
        }
        let Some(next) = pos.checked_add(12).and_then(|v| v.checked_add(len)) else {
            return false;
        };
        pos = next;
    }
    false
}

/// Pure-Rust APNG multi-frame decoder producing a BGRA GPUI [`RenderImage`].
pub fn decode_apng_render_image(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    use image::AnimationDecoder as _;
    if !is_apng_bytes(bytes) {
        return None;
    }
    let decoder = image::codecs::png::PngDecoder::new(Cursor::new(bytes)).ok()?;
    let apng = decoder.apng().ok()?;
    const MAX_APNG_FRAMES: usize = 600;
    let mut frames = Vec::new();
    for mut frame in apng.into_frames().take(MAX_APNG_FRAMES).flatten() {
        for pixel in frame.buffer_mut().pixels_mut() {
            pixel.0.swap(0, 2); // RGBA -> BGRA for GPUI RenderImage
        }
        frames.push(frame);
    }
    (frames.len() > 1).then(|| Arc::new(RenderImage::new(frames)))
}

/// Deadline-driven multi-frame GPU animation playback state (works even in no-focus overlays).
pub struct AnimatedRasterState {
    pub base: Arc<RenderImage>,
    pub active: Arc<RenderImage>,
    pub transform_code: u8,
    pub frame_index: usize,
    pub next_frame_at: Instant,
}

impl AnimatedRasterState {
    pub fn new(render_img: Arc<RenderImage>) -> Self {
        let now = Instant::now();
        let delay = normalized_frame_delay(render_img.delay(0));
        Self {
            active: Arc::clone(&render_img),
            base: render_img,
            transform_code: 0,
            frame_index: 0,
            next_frame_at: now + delay,
        }
    }

    pub fn advance(&mut self, now: Instant) -> bool {
        let count = self.active.frame_count();
        if count <= 1 || now < self.next_frame_at {
            return false;
        }
        self.frame_index = (self.frame_index + 1) % count;
        let delay = normalized_frame_delay(self.active.delay(self.frame_index));
        self.next_frame_at = now + delay;
        true
    }

    pub fn time_until_next_frame(&self, now: Instant) -> Duration {
        self.next_frame_at
            .saturating_duration_since(now)
            .max(Duration::from_millis(8))
    }
}

/// Paints a specific frame of a multi-frame [`RenderImage`] directly on the GPU canvas without
/// depending on GPUI's focus-gated `img()` animation loop.
fn paint_animated_frame_canvas(
    render_img: Arc<RenderImage>,
    frame_idx: usize,
    rounded: bool,
) -> Canvas<()> {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            if render_img.frame_count() == 0 {
                return;
            }
            let safe_idx = frame_idx.min(render_img.frame_count() - 1);
            let draw_bounds = ObjectFit::Contain.get_bounds(bounds, render_img.size(safe_idx));
            let radii = if rounded {
                Corners::all(px(6.0))
            } else {
                Corners::default()
            };
            let _ = window.paint_image(
                bounds,
                draw_bounds,
                radii,
                Arc::clone(&render_img),
                safe_idx,
                false,
            );
        },
    )
}

/// Paints a viewport-cropped [`RenderedSvgSlice`] across the full interactive stage at exact
/// 1:1 physical device-pixel coordinates so GPU bilinear filtering never softens or fringes edges.
fn paint_vector_slice_canvas(slice: RenderedSvgSlice, pan_x: f32, pan_y: f32) -> Canvas<()> {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let dpr = window.scale_factor().max(1.0);
            let bx: f32 = bounds.origin.x.into();
            let by: f32 = bounds.origin.y.into();
            let bw: f32 = bounds.size.width.into();
            let bh: f32 = bounds.size.height.into();
            let full_w = slice.eff_w * slice.scale;
            let full_h = slice.eff_h * slice.scale;
            let svg_x0 = bx + bw * 0.5 + pan_x - full_w * 0.5;
            let svg_y0 = by + bh * 0.5 + pan_y - full_h * 0.5;
            let draw_x = ((svg_x0 + slice.crop_x) * dpr).round() / dpr;
            let draw_y = ((svg_y0 + slice.crop_y) * dpr).round() / dpr;
            let image_bounds = Bounds::new(
                point(px(draw_x), px(draw_y)),
                size(px(slice.crop_w), px(slice.crop_h)),
            );
            let _ = window.paint_image(
                bounds,
                image_bounds,
                Corners::default(),
                Arc::clone(&slice.image),
                0,
                false,
            );
        },
    )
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
pub type MediaPinchZoomFn = Box<dyn Fn(f32, Point<Pixels>, &mut Window, &mut App) + 'static>;
pub type MediaMouseDownFn = Box<dyn Fn(Point<Pixels>, usize, &mut Window, &mut App) + 'static>;
pub type MediaMouseMoveFn = Box<dyn Fn(Point<Pixels>, &mut Window, &mut App) + 'static>;
pub type MediaUnitFn = Box<dyn Fn(&mut Window, &mut App) + 'static>;

pub struct MediaStageCallbacks {
    pub on_wheel_zoom: MediaWheelZoomFn,
    pub on_pinch_zoom: MediaPinchZoomFn,
    pub on_mouse_down: MediaMouseDownFn,
    pub on_mouse_move: MediaMouseMoveFn,
    pub on_mouse_up: MediaUnitFn,
}

/// Properties for rendering an interactive GPU pan/zoom/rotate/flip media stage.
pub struct InteractiveMediaProps<'a> {
    pub id: &'a str,
    pub surface: Option<PreparedMediaSurface<'a>>,
    pub raw_width: u32,
    pub raw_height: u32,
    pub stage: &'a ImageStageState,
    pub transform: ImageTransform,
    pub checkerboard: bool,
    /// When `Some(max_h)`, renders as a bounded inline stage inside a scrollable document
    /// (requiring `Ctrl`/`Cmd` + wheel to zoom so plain wheel scrolling stays uninterrupted).
    pub embedded_max_height: Option<f32>,
}

/// Renders an interactive GPU pan/zoom/rotate/flip media stage (`UiNode::MediaStage { interactive: true }`).
pub fn render_interactive_media_stage(
    props: InteractiveMediaProps<'_>,
    callbacks: MediaStageCallbacks,
    strings: &Strings,
    cx: &App,
) -> AnyElement {
    let InteractiveMediaProps {
        id,
        surface,
        raw_width,
        raw_height,
        stage,
        transform,
        checkerboard,
        embedded_max_height,
    } = props;
    let (eff_w, eff_h) = if transform.swaps_axes() {
        (raw_height.max(1), raw_width.max(1))
    } else {
        (raw_width.max(1), raw_height.max(1))
    };

    let native_fit = stage.scale.is_none() && stage.pan_x.abs() < 0.5 && stage.pan_y.abs() < 0.5;
    let scale = stage.effective_scale(eff_w, eff_h);
    let draw_w = (eff_w as f32 * scale).max(12.0);
    let draw_h = (eff_h as f32 * scale).max(12.0);
    let bounds_cell = Rc::clone(&stage.bounds);
    let is_vector_stage =
        stage.is_vector || matches!(surface, Some(PreparedMediaSurface::VectorSlice(_)));

    let bounds_probe = canvas(
        move |bounds, window, cx| {
            let prev = bounds_cell.get();
            bounds_cell.set(Some(bounds));
            if is_vector_stage {
                let size_changed = prev.is_none_or(|p| {
                    let pw: f32 = p.size.width.into();
                    let ph: f32 = p.size.height.into();
                    let nw: f32 = bounds.size.width.into();
                    let nh: f32 = bounds.size.height.into();
                    (pw - nw).abs() > 1.0 || (ph - nh).abs() > 1.0
                });
                if size_changed {
                    window.defer(cx, |window, _| window.refresh());
                }
            }
        },
        |_, _, _, _| {},
    )
    .size_full();

    let style_img = |el: Img| -> AnyElement {
        let el = if native_fit {
            el.w(px(eff_w as f32))
                .h(px(eff_h as f32))
                .max_w_full()
                .max_h_full()
        } else {
            el.w(px(draw_w)).h(px(draw_h)).flex_shrink_0()
        };
        el.object_fit(ObjectFit::Contain).into_any_element()
    };

    let vector_layer: Option<AnyElement> = match surface {
        Some(PreparedMediaSurface::VectorSlice(slice)) => Some(
            div()
                .absolute()
                .inset_0()
                .child(
                    paint_vector_slice_canvas(slice.clone(), stage.pan_x, stage.pan_y).size_full(),
                )
                .into_any_element(),
        ),
        _ => None,
    };

    let media_el: Option<AnyElement> = if vector_layer.is_some() {
        None
    } else {
        Some(match surface {
            Some(PreparedMediaSurface::Raster(image)) => style_img(img(Arc::clone(image))),
            Some(PreparedMediaSurface::Rendered(render_img, frame_idx)) => {
                if render_img.frame_count() > 1 {
                    let c = paint_animated_frame_canvas(Arc::clone(render_img), frame_idx, false);
                    if native_fit {
                        c.w(px(eff_w as f32))
                            .h(px(eff_h as f32))
                            .max_w_full()
                            .max_h_full()
                            .into_any_element()
                    } else {
                        c.w(px(draw_w))
                            .h(px(draw_h))
                            .flex_shrink_0()
                            .into_any_element()
                    }
                } else {
                    style_img(img(Arc::clone(render_img)))
                }
            }
            Some(PreparedMediaSurface::VectorSlice(_)) => unreachable!(),
            None => div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(strings.image_prepare_error)
                .into_any_element(),
        })
    };

    let is_dragging = stage.drag_origin.is_some();
    let require_mod_wheel = embedded_max_height.is_some();
    let MediaStageCallbacks {
        on_wheel_zoom,
        on_pinch_zoom,
        on_mouse_down,
        on_mouse_move,
        on_mouse_up,
    } = callbacks;
    let on_pinch_zoom = Rc::new(on_pinch_zoom);
    let on_scroll_pinch = Rc::clone(&on_pinch_zoom);

    let mut root = div()
        .id(ElementId::Name(format!("media-stage-{id}").into()))
        .relative()
        .flex()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .items_center()
        .justify_center()
        .bg(cx
            .theme()
            .secondary
            .opacity(if embedded_max_height.is_some() {
                0.14
            } else {
                0.25
            }))
        .cursor(if is_dragging {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::OpenHand
        })
        .on_scroll(move |ev: &ScrollEvent, window, cx| {
            if require_mod_wheel && !(ev.modifiers.control || ev.modifiers.platform) {
                return;
            }
            let dy: f32 = ev.delta.pixel_delta(px(20.0)).y.into();
            if dy.abs() > 0.01 {
                if ev.modifiers.control && ev.delta.precise() {
                    let factor = (dy * 0.006).exp().clamp(0.75, 1.35);
                    on_scroll_pinch(factor, ev.position, window, cx);
                } else {
                    on_wheel_zoom(if dy > 0.0 { 1 } else { -1 }, ev.position, window, cx);
                }
                cx.stop_propagation();
            }
        })
        .on_pinch(move |ev: &PinchEvent, window, cx| {
            if ev.delta.is_finite() && ev.delta.abs() > 1e-4 {
                let factor = (1.0 + ev.delta).clamp(0.5, 2.0);
                on_pinch_zoom(factor, ev.position, window, cx);
                cx.stop_propagation();
            }
        })
        .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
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

    root = if let Some(max_h) = embedded_max_height {
        let max_h = max_h.max(120.0);
        let stage_h = (eff_h as f32 + 28.0).clamp(220.0f32.min(max_h), max_h);
        root.w_full().h(px(stage_h)).flex_shrink_0()
    } else {
        root.flex_1().size_full()
    };

    if checkerboard {
        let is_dark = cx.theme().background.l < 0.5;
        root = root.child(
            div()
                .absolute()
                .inset_0()
                .child(checkerboard_canvas(is_dark)),
        );
    }

    root = root.child(div().absolute().inset_0().child(bounds_probe));

    if let Some(vec_el) = vector_layer {
        root = root.child(vec_el);
    } else if let Some(media_el) = media_el {
        let content_wrap = if native_fit {
            div()
                .flex()
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .p_3()
                .items_center()
                .justify_center()
                .child(media_el)
        } else {
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .ml(px(stage.pan_x * 2.0))
                .mt(px(stage.pan_y * 2.0))
                .child(media_el)
        };
        root = root.child(content_wrap);
    }

    root.into_any_element()
}

/// Properties for rendering a non-interactive inline image/thumbnail.
pub struct InlineMediaProps<'a> {
    pub id: &'a str,
    pub surface: Option<PreparedMediaSurface<'a>>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub max_height: Option<f32>,
    pub caption: Option<&'a str>,
    pub expandable: bool,
    pub strings: &'a Strings,
}

fn style_inline_img(
    mut im: Img,
    width: Option<u32>,
    height: Option<u32>,
    max_height: Option<f32>,
) -> AnyElement {
    im = im.max_w_full().object_fit(ObjectFit::Contain);
    if let Some(mh) = max_height {
        im = im.max_h(px(mh));
    }
    if let (Some(w), Some(h)) = (width, height)
        && w > 0
        && h > 0
    {
        let mut disp_w = w as f32;
        if let Some(mh) = max_height
            && (h as f32) > mh
        {
            disp_w *= mh / (h as f32);
        }
        im = im.w(px(disp_w.max(16.0)));
    }
    im.rounded_md().into_any_element()
}

/// Renders a non-interactive inline image/thumbnail (`UiNode::MediaStage { interactive: false }`)
/// such as Markdown figures, PDF pages, or Audio album art.
pub fn render_inline_media(
    props: InlineMediaProps<'_>,
    on_click: Option<MediaUnitFn>,
    on_expand: Option<MediaUnitFn>,
    cx: &App,
) -> AnyElement {
    let InlineMediaProps {
        id,
        surface,
        width,
        height,
        max_height,
        caption,
        expandable,
        strings,
    } = props;
    let border = cx.theme().border.opacity(0.5);
    let muted = cx.theme().muted_foreground;
    let has_surface = surface.is_some();

    let mut frame = div()
        .id(ElementId::Name(format!("inline-media-{id}").into()))
        .flex()
        .flex_col()
        .max_w_full()
        .min_w(px(0.0))
        .items_center()
        .gap_1()
        .overflow_hidden();

    let media_el: AnyElement = match surface {
        Some(PreparedMediaSurface::Raster(image)) => {
            style_inline_img(img(Arc::clone(image)), width, height, max_height)
        }
        Some(PreparedMediaSurface::VectorSlice(slice)) => {
            style_inline_img(img(Arc::clone(&slice.image)), width, height, max_height)
        }
        Some(PreparedMediaSurface::Rendered(render_img, frame_idx)) => {
            if render_img.frame_count() > 1 {
                let sz = render_img.size(frame_idx.min(render_img.frame_count() - 1));
                let mut disp_w = width.unwrap_or(sz.width.0.max(1) as u32) as f32;
                let mut disp_h = height.unwrap_or(sz.height.0.max(1) as u32) as f32;
                if let Some(mh) = max_height
                    && disp_h > mh
                {
                    let ratio = mh / disp_h;
                    disp_w *= ratio;
                    disp_h = mh;
                }
                paint_animated_frame_canvas(Arc::clone(render_img), frame_idx, true)
                    .w(px(disp_w.max(16.0)))
                    .h(px(disp_h.max(16.0)))
                    .max_w_full()
                    .into_any_element()
            } else {
                style_inline_img(img(Arc::clone(render_img)), width, height, max_height)
            }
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
            .child(caption.unwrap_or(strings.loading_image).to_string())
            .into_any_element(),
    };

    let group_name: SharedString = format!("inline-media-grp-{id}").into();
    let mut img_box = div()
        .relative()
        .group(group_name.clone())
        .max_w_full()
        .min_w(px(0.0))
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

    if expandable
        && has_surface
        && let Some(expand_cb) = on_expand
    {
        let btn_bg = cx.theme().background.opacity(0.92);
        img_box = img_box.child(
            div()
                .absolute()
                .top(px(6.0))
                .right(px(6.0))
                .opacity(0.0)
                .group_hover(group_name, |st| st.opacity(1.0))
                .rounded(px(6.0))
                .bg(btn_bg)
                .border_1()
                .border_color(border)
                .shadow_sm()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    Button::new(ElementId::Name(format!("inline-media-expand-{id}").into()))
                        .with_variant(ButtonVariant::Ghost)
                        .compact()
                        .icon(LucideIcon::Maximize2)
                        .tooltip(strings.tip_expand_media)
                        .on_click(move |_, window, cx| expand_cb(window, cx)),
                ),
        );
    }

    frame = frame.child(img_box);
    if let Some(cap) = caption
        && !cap.is_empty()
    {
        frame = frame.child(div().text_xs().text_color(muted).child(cap.to_string()));
    }

    frame.into_any_element()
}

/// Properties for rendering the full-window interactive multi-format Lightbox modal overlay.
pub struct LightboxProps<'a> {
    pub surface: Option<PreparedMediaSurface<'a>>,
    pub caption: &'a str,
    pub width: u32,
    pub height: u32,
    pub stage: &'a ImageStageState,
    pub transform: ImageTransform,
    pub checkerboard: bool,
}

/// Toolbar action callbacks wired to the Lightbox header controls.
pub struct LightboxToolbarActions {
    pub on_zoom_out: MediaUnitFn,
    pub on_reset: MediaUnitFn,
    pub on_zoom_in: MediaUnitFn,
    pub on_one_to_one: MediaUnitFn,
    pub on_rotate_cw: MediaUnitFn,
    pub on_toggle_checkerboard: MediaUnitFn,
    pub on_copy: MediaUnitFn,
    pub on_save: MediaUnitFn,
    pub on_close: MediaUnitFn,
}

/// Renders the full-window interactive multi-format Lightbox modal overlay (JetBrains Islands card,
/// theme-aware canvas background, live SVG zoom×DPI re-rasterization, pan/zoom/rotate/copy/save).
pub fn render_lightbox_overlay(
    props: LightboxProps<'_>,
    callbacks: MediaStageCallbacks,
    actions: LightboxToolbarActions,
    strings: &Strings,
    cx: &App,
) -> AnyElement {
    let LightboxProps {
        surface,
        caption,
        width,
        height,
        stage,
        transform,
        checkerboard,
    } = props;
    let LightboxToolbarActions {
        on_zoom_out,
        on_reset,
        on_zoom_in,
        on_one_to_one,
        on_rotate_cw,
        on_toggle_checkerboard,
        on_copy,
        on_save,
        on_close,
    } = actions;

    let is_dark = cx.theme().background.l < 0.5;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border.opacity(0.55);

    let on_close = Rc::new(on_close);
    let close_bg = Rc::clone(&on_close);
    let close_btn = on_close;

    let (eff_w, eff_h) = if transform.swaps_axes() {
        (height.max(1), width.max(1))
    } else {
        (width.max(1), height.max(1))
    };
    let title = if caption.trim().is_empty() {
        strings.lightbox_default_title
    } else {
        caption
    };
    let zoom_label = stage
        .zoom_percent()
        .map(|p| format!("{p}%"))
        .unwrap_or_else(|| strings.zoom_fit.to_string());
    let is_one_to_one = stage.is_one_to_one();

    let sep = || {
        div()
            .w(px(1.0))
            .h(px(14.0))
            .mx(px(2.0))
            .bg(border.opacity(0.7))
    };

    let dialog = div()
        .flex()
        .flex_col()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .rounded(px(12.0))
        .bg(cx.theme().background)
        .border_1()
        .border_color(border)
        .shadow_lg()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .px_3()
                .h(px(42.0))
                .flex_shrink_0()
                .bg(cx
                    .theme()
                    .secondary
                    .opacity(if is_dark { 0.35 } else { 0.45 }))
                .border_b_1()
                .border_color(border)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(fg)
                                .truncate()
                                .whitespace_nowrap()
                                .child(title.to_string()),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .flex_shrink_0()
                                .child(format!("{eff_w}×{eff_h}")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .flex_shrink_0()
                        .child(
                            Button::new("lightbox-zoom-out")
                                .with_variant(ButtonVariant::Ghost)
                                .compact()
                                .icon(LucideIcon::ZoomOut)
                                .tooltip(strings.hk_zoom_out)
                                .on_click(move |_, window, cx| on_zoom_out(window, cx)),
                        )
                        .child(
                            Button::new("lightbox-zoom-reset")
                                .with_variant(ButtonVariant::Ghost)
                                .compact()
                                .label(zoom_label)
                                .tooltip(strings.hk_zoom_reset)
                                .on_click(move |_, window, cx| on_reset(window, cx)),
                        )
                        .child(
                            Button::new("lightbox-zoom-in")
                                .with_variant(ButtonVariant::Ghost)
                                .compact()
                                .icon(LucideIcon::ZoomIn)
                                .tooltip(strings.hk_zoom_in)
                                .on_click(move |_, window, cx| on_zoom_in(window, cx)),
                        )
                        .child(
                            Button::new("lightbox-one-to-one")
                                .with_variant(active_toggle_variant(is_one_to_one, cx))
                                .compact()
                                .label("1:1")
                                .tooltip(strings.tip_one_to_one)
                                .on_click(move |_, window, cx| on_one_to_one(window, cx)),
                        )
                        .child(sep())
                        .child(
                            Button::new("lightbox-rotate")
                                .with_variant(ButtonVariant::Ghost)
                                .compact()
                                .icon(LucideIcon::RotateCw)
                                .tooltip(strings.tip_rotate_cw)
                                .on_click(move |_, window, cx| on_rotate_cw(window, cx)),
                        )
                        .child(
                            Button::new("lightbox-checkerboard")
                                .with_variant(active_toggle_variant(checkerboard, cx))
                                .compact()
                                .icon(LucideIcon::Grid2x2)
                                .tooltip(strings.tip_checkerboard)
                                .on_click(move |_, window, cx| on_toggle_checkerboard(window, cx)),
                        )
                        .child(sep())
                        .child(
                            Button::new("lightbox-copy")
                                .with_variant(ButtonVariant::Ghost)
                                .compact()
                                .icon(LucideIcon::Copy)
                                .tooltip(strings.tip_copy)
                                .on_click(move |_, window, cx| on_copy(window, cx)),
                        )
                        .child(
                            Button::new("lightbox-save")
                                .with_variant(ButtonVariant::Ghost)
                                .compact()
                                .icon(LucideIcon::Save)
                                .tooltip(strings.tip_save)
                                .on_click(move |_, window, cx| on_save(window, cx)),
                        )
                        .child(sep())
                        .child(
                            Button::new("lightbox-close")
                                .with_variant(ButtonVariant::Ghost)
                                .compact()
                                .icon(LucideIcon::X)
                                .tooltip(strings.tip_close)
                                .on_click(move |_, window, cx| close_btn(window, cx)),
                        ),
                ),
        )
        .child(
            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .child(render_interactive_media_stage(
                    InteractiveMediaProps {
                        id: "lightbox",
                        surface,
                        raw_width: width,
                        raw_height: height,
                        stage,
                        transform,
                        checkerboard,
                        embedded_max_height: None,
                    },
                    callbacks,
                    strings,
                    cx,
                ))
                .when(!strings.lightbox_hint.is_empty(), |d| {
                    d.child(
                        div()
                            .absolute()
                            .bottom(px(10.0))
                            .left(px(12.0))
                            .px_2()
                            .py(px(3.0))
                            .rounded_full()
                            .bg(cx.theme().background.opacity(0.84))
                            .border_1()
                            .border_color(border.opacity(0.6))
                            .text_xs()
                            .text_color(muted)
                            .child(strings.lightbox_hint),
                    )
                }),
        );

    div()
        .id("glimpse-lightbox-overlay")
        .absolute()
        .inset_0()
        .p_4()
        .bg(Hsla::from(rgb(0x000000)).opacity(if is_dark { 0.68 } else { 0.48 }))
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            cx.stop_propagation();
            close_bg(window, cx);
        })
        .child(dialog)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn transforms_raster_bgra_pixels_across_rotations_and_flips() {
        // 2x2 image: [A, B / C, D]
        let src = vec![
            1, 0, 0, 255, // A (0,0)
            2, 0, 0, 255, // B (1,0)
            3, 0, 0, 255, // C (0,1)
            4, 0, 0, 255, // D (1,1)
        ];

        // Flip horizontal -> [B, A / D, C]
        let mut tf = ImageTransform::default();
        tf.flip_horizontal();
        let (w, h, out) = transform_bgra_pixels(&src, 2, 2, tf);
        assert_eq!((w, h), (2, 2));
        assert_eq!([out[0], out[4], out[8], out[12]], [2, 1, 4, 3]);

        // Rotate CW after FlipH -> [D, B / C, A]
        tf.rotate_cw();
        let (_, _, out_cw) = transform_bgra_pixels(&src, 2, 2, tf);
        assert_eq!([out_cw[0], out_cw[4], out_cw[8], out_cw[12]], [4, 2, 3, 1]);

        // Three more CW rotations reverse one RotateCW -> back to [B, A / D, C]
        for _ in 0..3 {
            tf.rotate_cw();
        }
        let (_, _, out_back) = transform_bgra_pixels(&src, 2, 2, tf);
        assert_eq!(out_back, out);

        // FlipH + FlipV equals 180° rotation
        let mut tf_hv = ImageTransform::default();
        tf_hv.flip_horizontal();
        tf_hv.flip_vertical();
        let (_, _, out_hv) = transform_bgra_pixels(&src, 2, 2, tf_hv);
        assert_eq!([out_hv[0], out_hv[4], out_hv[8], out_hv[12]], [4, 3, 2, 1]);

        // Non-square 3x2 rotated 90° CW becomes 2x3
        let rect = vec![0u8; 3 * 2 * 4];
        let mut tf90 = ImageTransform::default();
        tf90.rotate_cw();
        let (rw, rh, _) = transform_bgra_pixels(&rect, 3, 2, tf90);
        assert_eq!((rw, rh), (2, 3));
    }

    #[::core::prelude::v1::test]
    fn toggles_one_to_one_and_scales_vector_icons_up_to_6400_percent() {
        let mut raster = ImageStageState::default();
        assert!(!raster.is_one_to_one());
        // Small 24x24 raster stays <= 1.0 in Fit mode (never blurrily upscaled by default)
        assert!((raster.fit_scale(24, 24) - 1.0).abs() < 1e-4);
        raster.toggle_one_to_one();
        assert!(raster.is_one_to_one());
        assert_eq!(raster.zoom_percent(), Some(100));
        raster.toggle_one_to_one();
        assert!(!raster.is_one_to_one());
        assert_eq!(raster.scale, None);

        // Small 24x24 lossless vector SVG scales up cleanly to fill the preview stage
        let mut vector = ImageStageState {
            is_vector: true,
            ..Default::default()
        };
        assert!(vector.fit_scale(24, 24) > 10.0);
        vector.zoom_by_factor(24, 24, 100.0, None);
        assert_eq!(vector.zoom_percent(), Some(6400));
    }

    #[::core::prelude::v1::test]
    fn sniffs_apng_and_advances_animated_raster_frames_on_deadline() {
        // Build a minimal valid static 1x1 PNG -> must NOT be detected as APNG.
        let mut static_png = Vec::new();
        {
            let enc = image::codecs::png::PngEncoder::new(&mut static_png);
            use image::ImageEncoder as _;
            enc.write_image(&[255, 0, 0, 255], 1, 1, image::ExtendedColorType::Rgba8)
                .unwrap();
        }
        assert!(!is_apng_bytes(&static_png));
        assert!(decode_apng_render_image(&static_png).is_none());

        // Inject a synthetic acTL chunk with num_frames = 2 right before IDAT to verify chunk scan.
        let idat_pos = static_png.windows(4).position(|w| w == b"IDAT").unwrap() - 4;
        let mut fake_apng = Vec::new();
        fake_apng.extend_from_slice(&static_png[..idat_pos]);
        fake_apng.extend_from_slice(&8u32.to_be_bytes());
        fake_apng.extend_from_slice(b"acTL");
        fake_apng.extend_from_slice(&2u32.to_be_bytes()); // num_frames = 2
        fake_apng.extend_from_slice(&0u32.to_be_bytes()); // num_plays = 0
        fake_apng.extend_from_slice(&0u32.to_be_bytes()); // crc placeholder
        fake_apng.extend_from_slice(&static_png[idat_pos..]);
        assert!(is_apng_bytes(&fake_apng));

        // Verify AnimatedRasterState advances only once deadline elapses and wraps cleanly.
        let f0 = image::Frame::from_parts(
            image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 255, 255])),
            0,
            0,
            image::Delay::from_numer_denom_ms(50, 1),
        );
        let f1 = image::Frame::from_parts(
            image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 255, 0, 255])),
            0,
            0,
            image::Delay::from_numer_denom_ms(0, 1), // 0ms clamped to 100ms
        );
        assert_eq!(
            normalized_frame_delay(image::Delay::from_numer_denom_ms(0, 1)),
            Duration::from_millis(100)
        );
        let render_img = Arc::new(RenderImage::new(vec![f0, f1]));
        let mut anim = AnimatedRasterState::new(render_img);
        assert_eq!(anim.frame_index, 0);
        let t0 = anim.next_frame_at - Duration::from_millis(10);
        assert!(!anim.advance(t0));
        assert!(anim.advance(anim.next_frame_at));
        assert_eq!(anim.frame_index, 1);
        assert!(anim.advance(anim.next_frame_at));
        assert_eq!(anim.frame_index, 0);
    }

    #[::core::prelude::v1::test]
    fn encodes_bgra_render_image_to_rgba_png_and_fits_wide_diagrams() {
        // BGRA pixel (B=10, G=20, R=200, A=255) must decode back as RGBA (R=200, G=20, B=10, A=255).
        let frame = image::Frame::from_parts(
            image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 200, 255])),
            0,
            0,
            image::Delay::from_numer_denom_ms(0, 1),
        );
        let render_img = RenderImage::new(vec![frame]);
        let png = encode_render_image_to_png(&render_img, 0).expect("PNG bytes");
        let decoded = image::load_from_memory(&png).expect("valid PNG").to_rgba8();
        assert_eq!(decoded.dimensions(), (2, 2));
        assert_eq!(decoded.get_pixel(0, 0).0, [200, 20, 10, 255]);

        // Ultra-wide 8000×800 diagram on default 820×540 stage fits below MIN_IMAGE_SCALE (~0.10)
        // without popping upward when starting to pan.
        let stage = ImageStageState::default();
        let fit = stage.fit_scale(8000, 800);
        assert!(fit < MIN_IMAGE_SCALE);
        assert!((stage.effective_scale(8000, 800) - fit).abs() < 1e-4);
    }
}
