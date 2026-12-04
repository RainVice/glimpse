use std::sync::Arc;

use glimpse_core::{PageFitMode, PageFlowItem};
use gpui_kit::{base::Scrollbar, component::ActiveTheme, *};

use super::{SearchMatcher, media_stage::PreparedMediaSurface};

pub const PAGE_FLOW_PAD_X: f32 = 24.0;
pub const PAGE_FLOW_PAD_Y: f32 = 20.0;
pub const PAGE_FLOW_GAP: f32 = 18.0;
pub const PAGE_FLOW_CAPTION_H: f32 = 22.0;
pub const PAGE_FLOW_MIN_ZOOM: f32 = 0.50;
pub const PAGE_FLOW_MAX_ZOOM: f32 = 3.00;

/// Per-`UiNode::PageFlow` live zoom, fit-mode, layout, and thumbnail-sync state.
#[derive(Debug, Clone)]
pub struct PageFlowState {
    pub fit_mode: PageFitMode,
    pub zoom: f32,
    pub active_page: usize,
    pub page_count: usize,
    pub sync_thumb_list_id: Option<String>,
    pub page_dims: Vec<(u32, u32)>,
    /// Cached `(top_y, row_height)` for each page under the latest viewport & zoom.
    pub layout_offsets: Vec<(f32, f32)>,
    pub last_viewport_w: f32,
    pub last_viewport_h: f32,
    pub last_synced_thumb: Option<usize>,
    /// Preserves a programmatic jump (e.g. clicking a thumbnail) for one frame before scroll settles.
    pub pending_jump_page: Option<usize>,
}

impl PageFlowState {
    pub fn new(
        default_fit: PageFitMode,
        sync_thumb_list_id: Option<String>,
        page_dims: Vec<(u32, u32)>,
    ) -> Self {
        let page_count = page_dims.len();
        Self {
            fit_mode: default_fit,
            zoom: 1.0,
            active_page: 0,
            page_count,
            sync_thumb_list_id,
            page_dims,
            layout_offsets: Vec::new(),
            last_viewport_w: 800.0,
            last_viewport_h: 640.0,
            last_synced_thumb: None,
            pending_jump_page: None,
        }
    }

    /// Resolves `Auto` into `FitPage` for single-page documents and `FitWidth` for multi-page docs.
    pub fn effective_fit(&self) -> PageFitMode {
        match self.fit_mode {
            PageFitMode::Auto => {
                if self.page_count <= 1 {
                    PageFitMode::FitPage
                } else {
                    PageFitMode::FitWidth
                }
            }
            other => other,
        }
    }

    pub fn fit_width_ref(vp_w: f32) -> f32 {
        (vp_w - PAGE_FLOW_PAD_X * 2.0).clamp(240.0, 1080.0)
    }

    /// Computes logical display `(width, height)` for a single page at the given viewport size.
    pub fn compute_page_size(&self, w_px: u32, h_px: u32, vp_w: f32, vp_h: f32) -> (f32, f32) {
        let nat_w = w_px.max(1) as f32;
        let nat_h = h_px.max(1) as f32;
        let aspect = (nat_w / nat_h).clamp(0.15, 6.0);
        let single_page = self.page_count <= 1;
        let caption_h = if single_page {
            0.0
        } else {
            PAGE_FLOW_CAPTION_H
        };
        let avail_w = (vp_w - PAGE_FLOW_PAD_X * 2.0).max(200.0);
        let avail_h = (vp_h - PAGE_FLOW_PAD_Y * 2.0 - caption_h).max(200.0);
        let ref_w = Self::fit_width_ref(vp_w);

        match self.effective_fit() {
            PageFitMode::FitPage => {
                let mut disp_h = avail_h;
                let mut disp_w = disp_h * aspect;
                if disp_w > avail_w {
                    disp_w = avail_w;
                    disp_h = disp_w / aspect;
                }
                (disp_w.max(120.0), disp_h.max(120.0))
            }
            PageFitMode::FitWidth | PageFitMode::Auto => {
                let disp_w = ref_w;
                let disp_h = disp_w / aspect;
                (disp_w, disp_h)
            }
            PageFitMode::Manual => {
                let z = self.zoom.clamp(PAGE_FLOW_MIN_ZOOM, PAGE_FLOW_MAX_ZOOM);
                let disp_w = (ref_w * z).max(160.0);
                let disp_h = disp_w / aspect;
                (disp_w, disp_h)
            }
        }
    }

    /// Returns the effective zoom percentage shown in the header stepper (`25..=300`).
    pub fn effective_zoom_pct(&self) -> u32 {
        let ratio = self.effective_zoom_ratio();
        (ratio * 100.0).round().clamp(25.0, 300.0) as u32
    }

    /// Returns the effective zoom factor relative to `fit_width_ref`, used for smooth transitions
    /// when zooming out of `FitPage` / `FitWidth` into `Manual` without sudden jumps.
    pub fn effective_zoom_ratio(&self) -> f32 {
        if self.effective_fit() == PageFitMode::Manual {
            return self.zoom.clamp(PAGE_FLOW_MIN_ZOOM, PAGE_FLOW_MAX_ZOOM);
        }
        let ref_w = Self::fit_width_ref(self.last_viewport_w).max(1.0);
        if let Some(&(w, h)) = self.page_dims.first() {
            let (dw, _) = self.compute_page_size(w, h, self.last_viewport_w, self.last_viewport_h);
            (dw / ref_w).clamp(0.25, PAGE_FLOW_MAX_ZOOM)
        } else {
            1.0
        }
    }

    /// Recomputes vertical layout offsets for every page and returns total scrollable content height.
    pub fn recompute_layout(&mut self, vp_w: f32, vp_h: f32) -> f32 {
        if vp_w.is_finite() && vp_w > 64.0 {
            self.last_viewport_w = vp_w;
        }
        if vp_h.is_finite() && vp_h > 64.0 {
            self.last_viewport_h = vp_h;
        }
        let single_page = self.page_count <= 1;
        let caption_h = if single_page {
            0.0
        } else {
            PAGE_FLOW_CAPTION_H
        };
        let mut y = PAGE_FLOW_PAD_Y;
        self.layout_offsets.clear();
        self.layout_offsets.reserve(self.page_dims.len());
        for (idx, &(w, h)) in self.page_dims.iter().enumerate() {
            let (_, disp_h) =
                self.compute_page_size(w, h, self.last_viewport_w, self.last_viewport_h);
            let row_h = disp_h + caption_h;
            self.layout_offsets.push((y, row_h));
            y += row_h;
            if idx + 1 < self.page_dims.len() {
                y += PAGE_FLOW_GAP;
            }
        }
        y + PAGE_FLOW_PAD_Y
    }

    /// Resolves the 0-based page index crossing the viewport focus line (`scroll_y + 0.40 * vp_h`).
    pub fn page_at_scroll(&self, scroll_y: f32, vp_h: f32) -> usize {
        if self.layout_offsets.is_empty() {
            return 0;
        }
        let anchor = (scroll_y.max(0.0)) + vp_h.max(100.0) * 0.40;
        let mut best_idx = 0usize;
        let mut best_dist = f32::MAX;
        for (idx, &(top, h)) in self.layout_offsets.iter().enumerate() {
            let bottom = top + h;
            if anchor >= top && anchor <= bottom {
                return idx;
            }
            let dist = if anchor < top {
                top - anchor
            } else {
                anchor - bottom
            };
            if dist < best_dist {
                best_dist = dist;
                best_idx = idx;
            }
        }
        best_idx
    }

    /// Returns the target vertical scroll offset (`>= 0.0`) to align page `index` near the top.
    pub fn scroll_y_for_page(&self, index: usize) -> f32 {
        let Some(&(top, _)) = self.layout_offsets.get(index) else {
            return 0.0;
        };
        (top - PAGE_FLOW_PAD_Y).max(0.0)
    }
}

pub type PageFlowZoomFn = Box<dyn Fn(isize, &mut Window, &mut App) + 'static>;
pub type PageFlowScrollFn = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// Renders a generic `UiNode::PageFlow` document viewport natively in GPUI:
/// - True horizontal centering for all pages (plus vertical centering for single-page docs)
/// - Crisp paper sheet elevation on a subtle recessed canvas
/// - Direct in-viewport `Ctrl + Wheel` zoom with 2D scrolling (NO modal click lightbox!)
/// - Bidirectional scroll & active-highlight sync with an optional sidebar thumbnail list
#[allow(clippy::too_many_arguments)]
pub fn render_page_flow<'a, FResolve>(
    id: &str,
    pages: &[PageFlowItem],
    state: &PageFlowState,
    empty_message: Option<&str>,
    scroll_handle: &ScrollHandle,
    search: &SearchMatcher,
    active_match_idx: Option<usize>,
    resolve_surface: FResolve,
    on_wheel_zoom: PageFlowZoomFn,
    on_scroll_activity: PageFlowScrollFn,
    cx: &App,
) -> AnyElement
where
    FResolve: Fn(&PageFlowItem) -> Option<PreparedMediaSurface<'a>>,
{
    let muted = cx.theme().muted_foreground;
    let is_dark = cx.theme().background.l < 0.5;
    let canvas_bg = if is_dark {
        Hsla::from(rgb(0x14171D))
    } else {
        Hsla::from(rgb(0xECEFF4))
    };
    let sheet_border = if is_dark {
        Hsla::from(rgb(0xFFFFFF)).opacity(0.10)
    } else {
        Hsla::from(rgb(0x0F172A)).opacity(0.12)
    };
    let match_ring = Hsla::from(rgb(0xF59E0B)).opacity(0.65);
    let active_match_ring = Hsla::from(rgb(0xF97316)).opacity(0.95);

    if pages.is_empty() {
        return div()
            .flex()
            .flex_1()
            .size_full()
            .items_center()
            .justify_center()
            .bg(canvas_bg)
            .p_6()
            .text_sm()
            .text_color(muted)
            .child(empty_message.unwrap_or("No pages").to_string())
            .into_any_element();
    }

    let bounds_size = scroll_handle.bounds().size;
    let raw_w: f32 = bounds_size.width.into();
    let raw_h: f32 = bounds_size.height.into();
    let vp_w = if raw_w.is_finite() && raw_w > 64.0 {
        raw_w
    } else {
        state.last_viewport_w
    };
    let vp_h = if raw_h.is_finite() && raw_h > 64.0 {
        raw_h
    } else {
        state.last_viewport_h
    };

    let single_page = pages.len() <= 1;
    let caption_h = if single_page {
        0.0
    } else {
        PAGE_FLOW_CAPTION_H
    };

    let mut total_h = PAGE_FLOW_PAD_Y * 2.0;
    let mut max_page_w: f32 = 0.0;
    let mut sizes = Vec::with_capacity(pages.len());
    for (idx, p) in pages.iter().enumerate() {
        let (dw, dh) = state.compute_page_size(p.width, p.height, vp_w, vp_h);
        max_page_w = max_page_w.max(dw);
        total_h += dh + caption_h;
        if idx + 1 < pages.len() {
            total_h += PAGE_FLOW_GAP;
        }
        sizes.push((dw, dh));
    }

    let content_w = (max_page_w + PAGE_FLOW_PAD_X * 2.0).max(vp_w);
    let center_vertically = total_h <= vp_h + 2.0;

    let mut stack = div()
        .flex()
        .flex_col()
        .items_center()
        .w(px(content_w))
        .min_h(px(vp_h))
        .px(px(PAGE_FLOW_PAD_X))
        .py(px(PAGE_FLOW_PAD_Y))
        .gap(px(PAGE_FLOW_GAP));

    if center_vertically {
        stack = stack.justify_center();
    } else {
        stack = stack.justify_start();
    }

    for (idx, (page, (disp_w, disp_h))) in pages.iter().zip(sizes).enumerate() {
        let is_match = search.is_active() && search.is_match(&page.searchable_text);
        let is_active_match = active_match_idx == Some(idx) && is_match;

        let surface = resolve_surface(page);
        let page_body: AnyElement = match surface {
            Some(PreparedMediaSurface::Raster(image)) => img(Arc::clone(image))
                .w(px(disp_w))
                .h(px(disp_h))
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            Some(PreparedMediaSurface::RenderedSvg(render_img)) => img(Arc::clone(render_img))
                .w(px(disp_w))
                .h(px(disp_h))
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            None => div()
                .w(px(disp_w))
                .h(px(disp_h))
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(muted)
                .child(page.label.clone().unwrap_or_else(|| format!("{}", idx + 1)))
                .into_any_element(),
        };

        let border_col = if is_active_match {
            active_match_ring
        } else if is_match {
            match_ring
        } else {
            sheet_border
        };

        let sheet = div()
            .id(ElementId::Name(format!("pflow-{id}-sheet-{idx}").into()))
            .rounded(px(4.0))
            .bg(rgb(0xFFFFFF))
            .border_1()
            .border_color(border_col)
            .shadow_md()
            .overflow_hidden()
            .flex_shrink_0()
            .child(page_body);

        let mut page_wrap = div()
            .flex()
            .flex_col()
            .items_center()
            .flex_shrink_0()
            .child(sheet);

        if !single_page {
            let caption = page
                .label
                .clone()
                .unwrap_or_else(|| format!("{} / {}", idx + 1, pages.len()));
            page_wrap = page_wrap.child(
                div()
                    .h(px(PAGE_FLOW_CAPTION_H))
                    .flex()
                    .items_end()
                    .justify_center()
                    .text_size(px(11.0))
                    .text_color(muted)
                    .child(caption),
            );
        }

        stack = stack.child(page_wrap);
    }

    let viewport = div()
        .id(ElementId::Name(format!("pflow-vp-{id}").into()))
        .flex()
        .flex_col()
        .flex_1()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .bg(canvas_bg)
        .overflow_scroll()
        .track_scroll(scroll_handle)
        .on_scroll(move |ev: &ScrollEvent, window, cx| {
            if ev.modifiers.control || ev.modifiers.platform {
                cx.stop_propagation();
                let dy: f32 = match ev.delta {
                    ScrollDelta::Lines(p) => p.y,
                    ScrollDelta::Pixels(p) => p.y.into(),
                };
                if dy.abs() > 0.01 {
                    on_wheel_zoom(if dy > 0.0 { 1 } else { -1 }, window, cx);
                }
            } else {
                on_scroll_activity(window, cx);
            }
        })
        .child(stack);

    let mut root = div()
        .relative()
        .flex()
        .flex_1()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .child(viewport)
        .child(Scrollbar::vertical(scroll_handle));

    if content_w > vp_w + 2.0 {
        root = root.child(Scrollbar::horizontal(scroll_handle));
    }

    root.into_any_element()
}
