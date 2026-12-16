//! Lossless viewport-cropped 1:1 physical-pixel SVG rasterizer built directly on
//! `usvg` + `resvg` (exact crate versions already linked by `gpui-fast`).
//!
//! Unlike whole-canvas SVG caching (which caps out at 4096px and blurs/fringes when zoomed
//! past 400%), this module computes the exact visible viewport intersection plus a 25%
//! overscan buffer in scaled-SVG coordinates, applies $D_4$ rotation/flip directly in the
//! vector `tiny_skia::Transform`, rasterizes strictly at 1:1 physical device pixels, un-premultiplies
//! with proper rounding, and applies a zero-alloc 1px straight-alpha color bleed so GPU
//! compositing never introduces dark halos or jagged edges at any zoom level up to 6400%.

use std::sync::{Arc, OnceLock};

use glimpse_ui::RenderImage;
use resvg::tiny_skia::{Pixmap, Transform};

use super::media_stage::{ImageStageState, ImageTransform, encode_render_image_to_png};

/// Hard defensive safety cap for a single viewport tile (only engaged on >4K monitors).
const MAX_TILE_DIM: u32 = 4096;
/// Maximum physical dimension for non-interactive inline thumbnails (e.g. Markdown figures).
const MAX_INLINE_SVG_DIM: u32 = 2048;
/// Maximum overscan margin in logical pixels per side around the visible viewport.
const MAX_OVERSCAN_LOGICAL: f32 = 256.0;

/// Cached lossless raster tile for a visible slice (or full canvas) of an SVG document.
#[derive(Clone)]
pub struct RenderedSvgSlice {
    pub image: Arc<RenderImage>,
    pub transform_code: u8,
    /// Logical SVG scale factor (`1.0` = 100% SVG user units).
    pub scale: f32,
    /// Window DPI scale factor (`window.scale_factor()`).
    pub dpr: f32,
    /// Post-$D_4$ intrinsic SVG logical dimensions (`eff_w × eff_h`).
    pub eff_w: f32,
    pub eff_h: f32,
    /// Crop origin in scaled-SVG-local logical pixels relative to SVG top-left.
    pub crop_x: f32,
    pub crop_y: f32,
    /// Exact logical size of this tile (`dev_w / tile_dpr`, `dev_h / tile_dpr`).
    pub crop_w: f32,
    pub crop_h: f32,
}

impl RenderedSvgSlice {
    /// Returns `true` when this cached tile already covers the requested visible SVG region
    /// at the exact same orientation, scale, and DPI (allowing 120fps panning with 0 CPU work).
    pub fn covers(&self, spec: &SvgViewportQuery) -> bool {
        if self.transform_code != spec.transform_code {
            return false;
        }
        if (self.scale - spec.scale).abs() > spec.scale * 1e-4 + 1e-5 {
            return false;
        }
        if (self.dpr - spec.dpr).abs() > 1e-3 {
            return false;
        }
        spec.vis_x0 >= self.crop_x - 0.5
            && spec.vis_y0 >= self.crop_y - 0.5
            && spec.vis_x1 <= self.crop_x + self.crop_w + 0.5
            && spec.vis_y1 <= self.crop_y + self.crop_h + 0.5
    }
}

/// Visible SVG viewport query in scaled-SVG-local logical coordinates.
#[derive(Debug, Clone, Copy)]
pub struct SvgViewportQuery {
    pub transform_code: u8,
    pub scale: f32,
    pub dpr: f32,
    pub full_w: f32,
    pub full_h: f32,
    pub stage_w: f32,
    pub stage_h: f32,
    pub vis_x0: f32,
    pub vis_y0: f32,
    pub vis_x1: f32,
    pub vis_y1: f32,
}

/// Physical pixel crop rectangle & transform spec used to invoke `resvg::render`.
#[derive(Debug, Clone, Copy)]
pub struct SvgTilePlan {
    pub dev_x0: i32,
    pub dev_y0: i32,
    pub dev_w: u32,
    pub dev_h: u32,
    pub tile_dpr: f32,
    pub crop_x: f32,
    pub crop_y: f32,
    pub crop_w: f32,
    pub crop_h: f32,
}

fn shared_fontdb() -> Arc<usvg::fontdb::Database> {
    static DB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    Arc::clone(DB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_system_fonts();
        Arc::new(db)
    }))
}

/// Parses raw SVG / SVGZ bytes into a reusable pure-Rust [`usvg::Tree`] with system font fallback.
pub fn parse_svg_tree(bytes: &[u8]) -> Option<Arc<usvg::Tree>> {
    let opts = usvg::Options {
        fontdb: shared_fontdb(),
        ..Default::default()
    };
    usvg::Tree::from_data(bytes, &opts).ok().map(Arc::new)
}

/// Returns integer display dimensions `(w, h)` from a parsed [`usvg::Tree`] (accurately resolving
/// physical SVG units such as `mm`, `cm`, `in`, `pt`, `em`, and `viewBox`).
pub fn svg_tree_display_dims(tree: &usvg::Tree) -> (u32, u32) {
    let sz = tree.size();
    (
        sz.width().round().max(1.0) as u32,
        sz.height().round().max(1.0) as u32,
    )
}

/// Computes the post-$D_4$ intrinsic SVG size `(eff_w, eff_h)` and exact affine [`Transform`]
/// mapping source SVG coordinates `[0, raw_w] × [0, raw_h]` into oriented space `[0, eff_w] × [0, eff_h]`.
pub fn d4_svg_transform(raw_w: f32, raw_h: f32, tf: ImageTransform) -> (f32, f32, Transform) {
    let w = raw_w.max(1.0);
    let h = raw_h.max(1.0);
    let q = tf.rot % 4;
    let (eff_w, eff_h, mut mat) = match q {
        0 => (w, h, Transform::identity()),
        1 => (h, w, Transform::from_row(0.0, 1.0, -1.0, 0.0, h, 0.0)),
        2 => (w, h, Transform::from_row(-1.0, 0.0, 0.0, -1.0, w, h)),
        _ => (h, w, Transform::from_row(0.0, -1.0, 1.0, 0.0, 0.0, w)),
    };
    if tf.flip_h {
        mat = mat.post_concat(Transform::from_row(-1.0, 0.0, 0.0, 1.0, eff_w, 0.0));
    }
    if tf.flip_v {
        mat = mat.post_concat(Transform::from_row(1.0, 0.0, 0.0, -1.0, 0.0, eff_h));
    }
    (eff_w, eff_h, mat)
}

/// Computes the visible SVG region in scaled-SVG-local logical pixels for an interactive stage.
pub fn compute_viewport_query(
    raw_w: f32,
    raw_h: f32,
    tf: ImageTransform,
    stage: &ImageStageState,
    dpr: f32,
) -> Option<SvgViewportQuery> {
    let (eff_w, eff_h, _) = d4_svg_transform(raw_w, raw_h, tf);
    let dpr = dpr.max(1.0);
    let scale = stage.effective_scale_f32(eff_w, eff_h);
    let (stage_w, stage_h) = stage.stage_size();
    let full_w = (eff_w * scale).max(1.0);
    let full_h = (eff_h * scale).max(1.0);

    let svg_x0 = stage_w * 0.5 + stage.pan_x - full_w * 0.5;
    let svg_y0 = stage_h * 0.5 + stage.pan_y - full_h * 0.5;

    let vis_x0 = (-svg_x0).clamp(0.0, full_w);
    let vis_y0 = (-svg_y0).clamp(0.0, full_h);
    let vis_x1 = (stage_w - svg_x0).clamp(0.0, full_w);
    let vis_y1 = (stage_h - svg_y0).clamp(0.0, full_h);

    if vis_x1 <= vis_x0 + 0.01 || vis_y1 <= vis_y0 + 0.01 {
        return None;
    }

    Some(SvgViewportQuery {
        transform_code: tf.canonical_code(),
        scale,
        dpr,
        full_w,
        full_h,
        stage_w,
        stage_h,
        vis_x0,
        vis_y0,
        vis_x1,
        vis_y1,
    })
}

/// Plans the physical device-pixel crop rectangle (including up to 25% overscan per side) for
/// `query`. Never downscales unless the visible viewport itself exceeds `MAX_TILE_DIM` physical px.
pub fn plan_viewport_tile(q: &SvgViewportQuery) -> SvgTilePlan {
    let mut pad_x = (q.stage_w * 0.25).min(MAX_OVERSCAN_LOGICAL);
    let mut pad_y = (q.stage_h * 0.25).min(MAX_OVERSCAN_LOGICAL);

    // Trim overscan first if adding overscan would exceed MAX_TILE_DIM physical pixels.
    let max_logical = MAX_TILE_DIM as f32 / q.dpr;
    let vis_w = q.vis_x1 - q.vis_x0;
    let vis_h = q.vis_y1 - q.vis_y0;
    if vis_w + 2.0 * pad_x > max_logical {
        pad_x = ((max_logical - vis_w) * 0.5).max(0.0);
    }
    if vis_h + 2.0 * pad_y > max_logical {
        pad_y = ((max_logical - vis_h) * 0.5).max(0.0);
    }

    let req_x0 = (q.vis_x0 - pad_x).clamp(0.0, q.full_w);
    let req_y0 = (q.vis_y0 - pad_y).clamp(0.0, q.full_h);
    let req_x1 = (q.vis_x1 + pad_x).clamp(0.0, q.full_w);
    let req_y1 = (q.vis_y1 + pad_y).clamp(0.0, q.full_h);

    let req_w = (req_x1 - req_x0).max(1.0);
    let req_h = (req_y1 - req_y0).max(1.0);
    let max_dev = (req_w * q.dpr).max(req_h * q.dpr);
    let tile_dpr = if max_dev > MAX_TILE_DIM as f32 {
        q.dpr * (MAX_TILE_DIM as f32 / max_dev)
    } else {
        q.dpr
    };

    let dev_x0 = (req_x0 * tile_dpr).floor().max(0.0) as i32;
    let dev_y0 = (req_y0 * tile_dpr).floor().max(0.0) as i32;
    let dev_x1 = (req_x1 * tile_dpr).ceil().max((dev_x0 + 1) as f32) as i32;
    let dev_y1 = (req_y1 * tile_dpr).ceil().max((dev_y0 + 1) as f32) as i32;
    let dev_w = ((dev_x1 - dev_x0).max(1) as u32).min(MAX_TILE_DIM);
    let dev_h = ((dev_y1 - dev_y0).max(1) as u32).min(MAX_TILE_DIM);

    SvgTilePlan {
        dev_x0,
        dev_y0,
        dev_w,
        dev_h,
        tile_dpr,
        crop_x: dev_x0 as f32 / tile_dpr,
        crop_y: dev_y0 as f32 / tile_dpr,
        crop_w: dev_w as f32 / tile_dpr,
        crop_h: dev_h as f32 / tile_dpr,
    }
}

/// Rasterizes an interactive viewport tile if `cached` does not already cover the current viewport.
/// Returns `Some(new_slice)` only when re-rasterization was needed (`None` on cache hit).
pub fn ensure_interactive_svg_slice(
    tree: &usvg::Tree,
    tf: ImageTransform,
    stage: &ImageStageState,
    dpr: f32,
    cached: Option<&RenderedSvgSlice>,
) -> Option<RenderedSvgSlice> {
    let sz = tree.size();
    let query = compute_viewport_query(sz.width(), sz.height(), tf, stage, dpr)?;
    if cached.is_some_and(|c| c.covers(&query)) {
        return None;
    }
    let plan = plan_viewport_tile(&query);
    let (eff_w, eff_h, d4_mat) = d4_svg_transform(sz.width(), sz.height(), tf);
    let s = query.scale * plan.tile_dpr;
    let render_tf = d4_mat
        .post_scale(s, s)
        .post_translate(-(plan.dev_x0 as f32), -(plan.dev_y0 as f32));

    let image = rasterize_tree_region(tree, plan.dev_w, plan.dev_h, render_tf)?;
    Some(RenderedSvgSlice {
        image,
        transform_code: query.transform_code,
        scale: query.scale,
        dpr: query.dpr,
        eff_w,
        eff_h,
        crop_x: plan.crop_x,
        crop_y: plan.crop_y,
        crop_w: plan.crop_w,
        crop_h: plan.crop_h,
    })
}

/// Rasterizes a full SVG canvas for non-interactive inline figures (Markdown/docs thumbnails)
/// at crisp HiDPI resolution capped at `MAX_INLINE_SVG_DIM`.
pub fn ensure_inline_svg_slice(
    tree: &usvg::Tree,
    tf: ImageTransform,
    dpr: f32,
    cached: Option<&RenderedSvgSlice>,
) -> Option<RenderedSvgSlice> {
    let sz = tree.size();
    let (eff_w, eff_h, d4_mat) = d4_svg_transform(sz.width(), sz.height(), tf);
    let dpr = dpr.max(1.0);
    let code = tf.canonical_code();

    let max_dev = (eff_w * dpr).max(eff_h * dpr);
    let tile_dpr = if max_dev > MAX_INLINE_SVG_DIM as f32 {
        dpr * (MAX_INLINE_SVG_DIM as f32 / max_dev)
    } else {
        dpr
    };
    let dev_w = (eff_w * tile_dpr).ceil().max(1.0) as u32;
    let dev_h = (eff_h * tile_dpr).ceil().max(1.0) as u32;

    if let Some(prev) = cached
        && prev.transform_code == code
        && (prev.dpr - dpr).abs() < 1e-3
        && (prev.scale - 1.0).abs() < 1e-4
    {
        return None;
    }

    let render_tf = d4_mat.post_scale(tile_dpr, tile_dpr);
    let image = rasterize_tree_region(tree, dev_w, dev_h, render_tf)?;
    Some(RenderedSvgSlice {
        image,
        transform_code: code,
        scale: 1.0,
        dpr,
        eff_w,
        eff_h,
        crop_x: 0.0,
        crop_y: 0.0,
        crop_w: dev_w as f32 / tile_dpr,
        crop_h: dev_h as f32 / tile_dpr,
    })
}

/// Renders the entire SVG document cleanly into PNG bytes (e.g. for Lightbox clipboard copy),
/// independent of any zoomed viewport crop.
pub fn rasterize_full_svg_to_png(tree: &usvg::Tree, tf: ImageTransform) -> Option<Vec<u8>> {
    let sz = tree.size();
    let (eff_w, eff_h, d4_mat) = d4_svg_transform(sz.width(), sz.height(), tf);
    let target_scale = (2048.0 / eff_w.max(eff_h)).clamp(0.25, 4.0);
    let dev_w = (eff_w * target_scale).ceil().max(1.0) as u32;
    let dev_h = (eff_h * target_scale).ceil().max(1.0) as u32;
    let render_img = rasterize_tree_region(
        tree,
        dev_w,
        dev_h,
        d4_mat.post_scale(target_scale, target_scale),
    )?;
    encode_render_image_to_png(&render_img, 0)
}

/// Converts premultiplied RGBA8 (from `tiny-skia::Pixmap`) into straight BGRA8 (for GPUI
/// `RenderImage`) with exact rounding and a zero-alloc 1px straight-alpha edge bleed that
/// eliminates dark bilinear halo artifacts ("毛边") along anti-aliased transparent boundaries.
pub fn premul_rgba_to_clean_straight_bgra(buf: &mut [u8], w: u32, h: u32) {
    for px in buf.as_chunks_mut::<4>().0 {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a == 255 {
            px.swap(0, 2);
        } else {
            let r = ((px[0] as f32 * 255.0 / a as f32).round().min(255.0)) as u8;
            let g = ((px[1] as f32 * 255.0 / a as f32).round().min(255.0)) as u8;
            let b = ((px[2] as f32 * 255.0 / a as f32).round().min(255.0)) as u8;
            px[0] = b;
            px[1] = g;
            px[2] = r;
        }
    }

    // In-place 1px straight-alpha edge color bleed:
    // Only reads RGB from neighbors with `a > 0` and only writes RGB to `a == 0` pixels
    // (never changing any alpha byte), so the scan is order-independent and allocation-free.
    let w = w as usize;
    let h = h as usize;
    if w == 0 || h == 0 || buf.len() < w * h * 4 {
        return;
    }
    for y in 0..h {
        let row = y * w;
        for x in 0..w {
            let idx = (row + x) * 4;
            if buf[idx + 3] != 0 {
                continue;
            }
            let mut sb = 0u32;
            let mut sg = 0u32;
            let mut sr = 0u32;
            let mut cnt = 0u32;
            if x > 0 {
                let n = idx - 4;
                if buf[n + 3] != 0 {
                    sb += buf[n] as u32;
                    sg += buf[n + 1] as u32;
                    sr += buf[n + 2] as u32;
                    cnt += 1;
                }
            }
            if x + 1 < w {
                let n = idx + 4;
                if buf[n + 3] != 0 {
                    sb += buf[n] as u32;
                    sg += buf[n + 1] as u32;
                    sr += buf[n + 2] as u32;
                    cnt += 1;
                }
            }
            if y > 0 {
                let n = idx - w * 4;
                if buf[n + 3] != 0 {
                    sb += buf[n] as u32;
                    sg += buf[n + 1] as u32;
                    sr += buf[n + 2] as u32;
                    cnt += 1;
                }
            }
            if y + 1 < h {
                let n = idx + w * 4;
                if buf[n + 3] != 0 {
                    sb += buf[n] as u32;
                    sg += buf[n + 1] as u32;
                    sr += buf[n + 2] as u32;
                    cnt += 1;
                }
            }
            if let Some(b) = (sb + cnt / 2).checked_div(cnt) {
                buf[idx] = b as u8;
                buf[idx + 1] = (sg + cnt / 2).checked_div(cnt).unwrap_or(0) as u8;
                buf[idx + 2] = (sr + cnt / 2).checked_div(cnt).unwrap_or(0) as u8;
            }
        }
    }
}

fn rasterize_tree_region(
    tree: &usvg::Tree,
    dev_w: u32,
    dev_h: u32,
    transform: Transform,
) -> Option<Arc<RenderImage>> {
    if dev_w == 0 || dev_h == 0 {
        return None;
    }
    let mut pixmap = Pixmap::new(dev_w, dev_h)?;
    resvg::render(tree, transform, &mut pixmap.as_mut());
    let mut raw = pixmap.take();
    premul_rgba_to_clean_straight_bgra(&mut raw, dev_w, dev_h);
    let img_buf = image::RgbaImage::from_raw(dev_w, dev_h, raw)?;
    Some(Arc::new(RenderImage::new(vec![image::Frame::new(img_buf)])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn high_zoom_crops_to_viewport_instead_of_downscaling_4096_canvas() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="1000" viewBox="0 0 1000 1000"><circle cx="500" cy="500" r="400" fill="white"/></svg>"#;
        let tree = parse_svg_tree(svg).expect("parse svg");
        let mut stage = ImageStageState {
            is_vector: true,
            scale: Some(16.0), // 1600% -> 16000x16000 virtual logical px (32000x32000 physical on 2x DPI)
            ..Default::default()
        };

        let q = compute_viewport_query(1000.0, 1000.0, ImageTransform::default(), &stage, 2.0)
            .expect("visible query");
        let plan = plan_viewport_tile(&q);

        // Exact 2.0 physical DPR preserved (zero downscaling despite 32000px full canvas!)
        assert!((plan.tile_dpr - 2.0).abs() < 1e-4);
        assert!(plan.dev_w <= MAX_TILE_DIM && plan.dev_h <= MAX_TILE_DIM);
        // Overscan covers the entire visible stage + margin
        assert!(plan.crop_x < q.vis_x0);
        assert!(plan.crop_x + plan.crop_w > q.vis_x1);

        let slice =
            ensure_interactive_svg_slice(&tree, ImageTransform::default(), &stage, 2.0, None)
                .expect("initial tile");

        // Small pan within overscan must hit cache with 0 re-rasterization
        stage.pan_x += 40.0;
        stage.pan_y -= 30.0;
        assert!(
            ensure_interactive_svg_slice(
                &tree,
                ImageTransform::default(),
                &stage,
                2.0,
                Some(&slice)
            )
            .is_none()
        );

        // Large pan beyond overscan triggers fresh tile
        stage.pan_x += 500.0;
        assert!(
            ensure_interactive_svg_slice(
                &tree,
                ImageTransform::default(),
                &stage,
                2.0,
                Some(&slice)
            )
            .is_some()
        );
    }

    #[test]
    fn d4_matrix_matches_raster_pixel_orientation_on_asymmetric_svg() {
        // 2x2 SVG: TL=Red(255,0,0), TR=Green(0,255,0), BL=Blue(0,0,255), BR=Yellow(255,255,0)
        let svg =
            br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2" viewBox="0 0 2 2">
            <rect x="0" y="0" width="1" height="1" fill="rgb(255,0,0)"/>
            <rect x="1" y="0" width="1" height="1" fill="rgb(0,255,0)"/>
            <rect x="0" y="1" width="1" height="1" fill="rgb(0,0,255)"/>
            <rect x="1" y="1" width="1" height="1" fill="rgb(255,255,0)"/>
        </svg>"#;
        let tree = parse_svg_tree(svg).expect("parse 2x2 svg");

        let mut tf = ImageTransform::default();
        tf.rotate_cw();
        let (_, _, mat) = d4_svg_transform(2.0, 2.0, tf);
        let img = rasterize_tree_region(&tree, 2, 2, mat).expect("render rotated");
        let bytes = img.as_bytes(0).unwrap();
        // After 90° CW: TL=Blue(B=255,G=0,R=0), TR=Red(B=0,G=0,R=255), BL=Yellow(B=0,G=255,R=255), BR=Green(B=0,G=255,R=0)
        assert_eq!(&bytes[0..4], &[255, 0, 0, 255]); // TL = Blue (BGRA)
        assert_eq!(&bytes[4..8], &[0, 0, 255, 255]); // TR = Red (BGRA)
        assert_eq!(&bytes[8..12], &[0, 255, 255, 255]); // BL = Yellow (BGRA)
        assert_eq!(&bytes[12..16], &[0, 255, 0, 255]); // BR = Green (BGRA)
    }

    #[test]
    fn premul_bgra_rounds_accurately_and_bleeds_edge_color_into_transparent_neighbors() {
        // 2x1: left pixel opaque white (255,255,255,255), right pixel transparent (0,0,0,0)
        let mut buf = vec![255, 255, 255, 255, 0, 0, 0, 0];
        premul_rgba_to_clean_straight_bgra(&mut buf, 2, 1);
        assert_eq!(&buf[0..4], &[255, 255, 255, 255]);
        // Transparent neighbor inherits white RGB with alpha=0 so bilinear sampling never creates a dark fringe
        assert_eq!(&buf[4..8], &[255, 255, 255, 0]);

        // Semi-transparent white (premultiplied 128,128,128,128) must un-premultiply to pure 255 (not truncated 254)
        let mut semi = vec![128, 128, 128, 128];
        premul_rgba_to_clean_straight_bgra(&mut semi, 1, 1);
        assert_eq!(semi, vec![255, 255, 255, 128]);
    }
}
