use std::sync::Arc;

use glimpse_core::{PageFitMode, PageFlowItem};
use glimpse_ui::*;

use super::{SearchMatcher, media_stage::PreparedMediaSurface};

pub const PAGE_FLOW_PAD_X: f32 = 24.0;
pub const PAGE_FLOW_PAD_Y: f32 = 20.0;
pub const PAGE_FLOW_GAP: f32 = 18.0;
pub const PAGE_FLOW_SPREAD_GAP: f32 = 12.0;
pub const PAGE_FLOW_CAPTION_H: f32 = 22.0;
pub const PAGE_FLOW_SHEET_BORDER: f32 = 2.0;
pub const PAGE_FLOW_MIN_ZOOM: f32 = 0.25;
pub const PAGE_FLOW_MAX_ZOOM: f32 = 5.00;

/// Per-`UiNode::PageFlow` live zoom, fit-mode, dual-page spread, layout, drag-pan, and thumbnail-sync state.
#[derive(Debug, Clone)]
pub struct PageFlowState {
    pub fit_mode: PageFitMode,
    pub dual_page: bool,
    pub zoom: f32,
    pub active_page: usize,
    pub page_count: usize,
    pub sync_thumb_list_id: Option<String>,
    pub page_dims: Vec<(u32, u32)>,
    /// Cached `(top_y, disp_w, disp_h, row_height)` for each page under the latest viewport & zoom.
    pub layout_rects: Vec<(f32, f32, f32, f32)>,
    pub last_viewport_w: f32,
    pub last_viewport_h: f32,
    pub last_natural_content_w: f32,
    pub last_content_w: f32,
    pub last_total_h: f32,
    pub last_synced_thumb: Option<usize>,
    /// Preserves a programmatic jump (e.g. clicking a thumbnail) for one frame before scroll settles.
    pub pending_jump_page: Option<usize>,
    /// Active mouse drag-to-pan anchor: `(mouse_x, mouse_y, start_scroll_x, start_scroll_y)`.
    pub drag_origin: Option<(f32, f32, f32, f32)>,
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
            dual_page: false,
            zoom: 1.0,
            active_page: 0,
            page_count,
            sync_thumb_list_id,
            page_dims,
            layout_rects: Vec::new(),
            last_viewport_w: 800.0,
            last_viewport_h: 640.0,
            last_natural_content_w: 800.0,
            last_content_w: 800.0,
            last_total_h: 640.0,
            last_synced_thumb: None,
            pending_jump_page: None,
            drag_origin: None,
        }
    }

    /// Groups page indices into visual rows: singletons in single-page mode, or cover-solo plus
    /// side-by-side spreads `[0], [1, 2], [3, 4], ...` in dual-page mode.
    pub fn spread_rows(&self) -> Vec<(usize, Option<usize>)> {
        let mut rows = Vec::new();
        if self.page_count == 0 {
            return rows;
        }
        if !self.dual_page || self.page_count <= 1 {
            for i in 0..self.page_count {
                rows.push((i, None));
            }
            return rows;
        }
        // Page 0 (cover) stands centered alone; pages 1+ pair into 2-up spreads.
        rows.push((0, None));
        let mut i = 1usize;
        while i < self.page_count {
            let right = (i + 1 < self.page_count).then_some(i + 1);
            rows.push((i, right));
            i += 2;
        }
        rows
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
        (vp_w - PAGE_FLOW_PAD_X * 2.0 - PAGE_FLOW_SHEET_BORDER).clamp(240.0, 1080.0)
    }

    fn per_page_ref_width(&self, vp_w: f32) -> f32 {
        let base = Self::fit_width_ref(vp_w);
        if self.dual_page && self.page_count > 1 {
            ((base - PAGE_FLOW_SPREAD_GAP - PAGE_FLOW_SHEET_BORDER) * 0.5).max(160.0)
        } else {
            base
        }
    }

    /// Computes logical display `(width, height)` for a single page at the given viewport size.
    pub fn compute_page_size(&self, w_px: u32, h_px: u32, vp_w: f32, vp_h: f32) -> (f32, f32) {
        let nat_w = w_px.max(1) as f32;
        let nat_h = h_px.max(1) as f32;
        let aspect = (nat_w / nat_h).clamp(0.15, 6.0);
        let caption_h = if self.page_count <= 1 {
            0.0
        } else {
            PAGE_FLOW_CAPTION_H
        };
        let total_avail_w = (vp_w - PAGE_FLOW_PAD_X * 2.0 - PAGE_FLOW_SHEET_BORDER).max(200.0);
        let avail_w = if self.dual_page && self.page_count > 1 {
            ((total_avail_w - PAGE_FLOW_SPREAD_GAP - PAGE_FLOW_SHEET_BORDER) * 0.5).max(140.0)
        } else {
            total_avail_w
        };
        let avail_h =
            (vp_h - PAGE_FLOW_PAD_Y * 2.0 - PAGE_FLOW_SHEET_BORDER - caption_h).max(200.0);
        let ref_w = self.per_page_ref_width(vp_w);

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
            PageFitMode::FitWidth | PageFitMode::Auto => (ref_w, ref_w / aspect),
            PageFitMode::Manual => {
                let z = self.zoom.clamp(PAGE_FLOW_MIN_ZOOM, PAGE_FLOW_MAX_ZOOM);
                let disp_w = (ref_w * z).max(120.0);
                (disp_w, disp_w / aspect)
            }
        }
    }

    /// Returns the effective zoom percentage shown in the header stepper (`25..=500`).
    pub fn effective_zoom_pct(&self) -> u32 {
        (self.effective_zoom_ratio() * 100.0)
            .round()
            .clamp(25.0, 500.0) as u32
    }

    /// Returns the effective zoom factor relative to the single-page reference width, used for
    /// smooth transitions when zooming out of `FitPage` / `FitWidth` into `Manual`.
    pub fn effective_zoom_ratio(&self) -> f32 {
        if self.effective_fit() == PageFitMode::Manual {
            return self.zoom.clamp(PAGE_FLOW_MIN_ZOOM, PAGE_FLOW_MAX_ZOOM);
        }
        let ref_w = self.per_page_ref_width(self.last_viewport_w).max(1.0);
        if let Some(&(w, h)) = self.page_dims.first() {
            let (dw, _) = self.compute_page_size(w, h, self.last_viewport_w, self.last_viewport_h);
            (dw / ref_w).clamp(PAGE_FLOW_MIN_ZOOM, PAGE_FLOW_MAX_ZOOM)
        } else {
            1.0
        }
    }

    /// Recomputes layout rects for every page (single or dual-page spread) and returns `(content_w, total_h)`.
    pub fn recompute_layout(&mut self, vp_w: f32, vp_h: f32) -> (f32, f32) {
        if vp_w.is_finite() && vp_w > 64.0 {
            self.last_viewport_w = vp_w;
        }
        if vp_h.is_finite() && vp_h > 64.0 {
            self.last_viewport_h = vp_h;
        }
        let caption_h = if self.page_count <= 1 {
            0.0
        } else {
            PAGE_FLOW_CAPTION_H
        };
        let mut y = PAGE_FLOW_PAD_Y;
        let mut max_row_w: f32 = 0.0;
        self.layout_rects = vec![(0.0, 0.0, 0.0, 0.0); self.page_dims.len()];

        let rows = self.spread_rows();
        let row_count = rows.len();
        for (row_idx, (left_idx, right_opt)) in rows.into_iter().enumerate() {
            let (lw, lh) = self.page_dims[left_idx];
            let (l_disp_w, l_disp_h) =
                self.compute_page_size(lw, lh, self.last_viewport_w, self.last_viewport_h);
            let l_sheet_w = l_disp_w + PAGE_FLOW_SHEET_BORDER;
            let l_sheet_h = l_disp_h + PAGE_FLOW_SHEET_BORDER;

            if let Some(right_idx) = right_opt {
                let (rw, rh) = self.page_dims[right_idx];
                let (r_disp_w, r_disp_h) =
                    self.compute_page_size(rw, rh, self.last_viewport_w, self.last_viewport_h);
                let r_sheet_w = r_disp_w + PAGE_FLOW_SHEET_BORDER;
                let r_sheet_h = r_disp_h + PAGE_FLOW_SHEET_BORDER;
                let row_w = l_sheet_w + PAGE_FLOW_SPREAD_GAP + r_sheet_w;
                let row_h = l_sheet_h.max(r_sheet_h) + caption_h;
                max_row_w = max_row_w.max(row_w);
                self.layout_rects[left_idx] = (y, l_disp_w, l_disp_h, row_h);
                self.layout_rects[right_idx] = (y, r_disp_w, r_disp_h, row_h);
                y += row_h;
            } else {
                let row_h = l_sheet_h + caption_h;
                max_row_w = max_row_w.max(l_sheet_w);
                self.layout_rects[left_idx] = (y, l_disp_w, l_disp_h, row_h);
                y += row_h;
            }

            if row_idx + 1 < row_count {
                y += PAGE_FLOW_GAP;
            }
        }

        let total_h = y + PAGE_FLOW_PAD_Y;
        let natural_content_w = max_row_w + PAGE_FLOW_PAD_X * 2.0;
        let content_w = natural_content_w.max(self.last_viewport_w);
        self.last_natural_content_w = natural_content_w;
        self.last_content_w = content_w;
        self.last_total_h = total_h;
        (content_w, total_h)
    }

    /// Computes new `(scroll_x, scroll_y)` after a zoom transition so the exact document point
    /// under `rel` (`(rel_x, rel_y)`) inside `viewport` (`(vp_w, vp_h)`) stays locked under the cursor.
    pub fn compute_anchored_scroll(
        old: PageFlowLayoutSnapshot<'_>,
        old_scroll: (f32, f32),
        viewport: (f32, f32),
        rel: (f32, f32),
        new: PageFlowLayoutSnapshot<'_>,
    ) -> (f32, f32) {
        let (old_scroll_x, old_scroll_y) = old_scroll;
        let (vp_w, vp_h) = viewport;
        let (rel_x, rel_y) = rel;
        let max_scroll_x = (new.content_w - vp_w).max(0.0);
        let max_scroll_y = (new.total_h - vp_h).max(0.0);

        let old_v_pad = ((vp_h - old.total_h) * 0.5).max(0.0);
        let new_v_pad = ((vp_h - new.total_h) * 0.5).max(0.0);
        let old_content_x = old_scroll_x.max(0.0) + rel_x;
        let old_content_y = old_scroll_y.max(0.0) + rel_y;

        if old.rects.is_empty() || new.rects.len() != old.rects.len() {
            let ratio = (new.zoom_ratio / old.zoom_ratio.max(0.01)).max(0.01);
            let dx = old_content_x - old.content_w * 0.5;
            let new_cx = new.content_w * 0.5 + dx * ratio;
            let frac_y = (old_content_y / old.total_h.max(1.0)).clamp(0.0, 1.0);
            let new_cy = frac_y * new.total_h;
            return (
                (new_cx - rel_x).clamp(0.0, max_scroll_x),
                (new_cy - rel_y).clamp(0.0, max_scroll_y),
            );
        }

        // Locate the page closest to the cursor's Y position so non-scaling inter-page gaps
        // never introduce vertical drift while zooming in/out on later pages.
        let mut anchor_idx = 0usize;
        let mut best_dist = f32::MAX;
        for (idx, &(top, _dw, _dh, row_h)) in old.rects.iter().enumerate() {
            let page_top = old_v_pad + top;
            let page_bottom = page_top + row_h;
            if old_content_y >= page_top && old_content_y <= page_bottom {
                anchor_idx = idx;
                break;
            }
            let dist = if old_content_y < page_top {
                page_top - old_content_y
            } else {
                old_content_y - page_bottom
            };
            if dist < best_dist {
                best_dist = dist;
                anchor_idx = idx;
            }
        }

        let (old_top, _, old_dh, _) = old.rects[anchor_idx];
        let (new_top, _, new_dh, _) = new.rects[anchor_idx];
        let old_page_h = old_dh + PAGE_FLOW_SHEET_BORDER;
        let new_page_h = new_dh + PAGE_FLOW_SHEET_BORDER;
        let scale_ratio = if old_page_h > 0.5 {
            new_page_h / old_page_h
        } else {
            (new.zoom_ratio / old.zoom_ratio.max(0.01)).max(0.01)
        };

        let old_page_top = old_v_pad + old_top;
        let new_page_top = new_v_pad + new_top;
        let frac_y = (old_content_y - old_page_top) / old_page_h.max(1.0);
        let new_content_y = new_page_top + frac_y * new_page_h.max(1.0);
        let new_scroll_y = (new_content_y - rel_y).clamp(0.0, max_scroll_y);

        let dx_from_center = old_content_x - old.content_w * 0.5;
        let new_content_x = new.content_w * 0.5 + dx_from_center * scale_ratio;
        let new_scroll_x = (new_content_x - rel_x).clamp(0.0, max_scroll_x);

        (new_scroll_x, new_scroll_y)
    }

    pub fn begin_drag(&mut self, pos: Point<Pixels>, scroll_x: f32, scroll_y: f32) {
        let mx: f32 = pos.x.into();
        let my: f32 = pos.y.into();
        self.drag_origin = Some((mx, my, scroll_x.max(0.0), scroll_y.max(0.0)));
    }

    pub fn drag_target_scroll(&self, pos: Point<Pixels>) -> Option<(f32, f32)> {
        let (sx, sy, ox, oy) = self.drag_origin?;
        let mx: f32 = pos.x.into();
        let my: f32 = pos.y.into();
        let max_x = (self.last_content_w - self.last_viewport_w).max(0.0);
        let max_y = (self.last_total_h - self.last_viewport_h).max(0.0);
        Some((
            (ox - (mx - sx)).clamp(0.0, max_x),
            (oy - (my - sy)).clamp(0.0, max_y),
        ))
    }

    pub fn end_drag(&mut self) -> bool {
        self.drag_origin.take().is_some()
    }

    /// Resolves the 0-based page index crossing the viewport focus line (`scroll_y + 0.40 * vp_h`).
    pub fn page_at_scroll(&self, scroll_y: f32, vp_h: f32) -> usize {
        if self.layout_rects.is_empty() {
            return 0;
        }
        let anchor = (scroll_y.max(0.0)) + vp_h.max(100.0) * 0.40;
        let mut best_idx = 0usize;
        let mut best_dist = f32::MAX;
        for (idx, &(top, _dw, _dh, row_h)) in self.layout_rects.iter().enumerate() {
            let bottom = top + row_h;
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
        let Some(&(top, _, _, _)) = self.layout_rects.get(index) else {
            return 0.0;
        };
        (top - PAGE_FLOW_PAD_Y).max(0.0)
    }
}

/// Snapshot of a `PageFlowState` layout before or after a zoom transition for cursor-anchored scrolling.
#[derive(Clone, Copy)]
pub struct PageFlowLayoutSnapshot<'a> {
    pub content_w: f32,
    pub total_h: f32,
    pub rects: &'a [(f32, f32, f32, f32)],
    pub zoom_ratio: f32,
}

pub type PageFlowZoomFn = Box<dyn Fn(isize, Point<Pixels>, &mut Window, &mut App) + 'static>;
pub type PageFlowScrollFn = Box<dyn Fn(&mut Window, &mut App) + 'static>;
pub type PageFlowMouseDownFn = Box<dyn Fn(Point<Pixels>, usize, &mut Window, &mut App) + 'static>;
pub type PageFlowMouseMoveFn = Box<dyn Fn(Point<Pixels>, &mut Window, &mut App) + 'static>;
pub type PageFlowMouseUpFn = Box<dyn Fn(&mut Window, &mut App) + 'static>;

pub struct PageFlowCallbacks {
    pub on_wheel_zoom: PageFlowZoomFn,
    pub on_scroll_activity: PageFlowScrollFn,
    pub on_mouse_down: PageFlowMouseDownFn,
    pub on_mouse_move: PageFlowMouseMoveFn,
    pub on_mouse_up: PageFlowMouseUpFn,
}

/// Properties for rendering a [`UiNode::PageFlow`](glimpse_core::UiNode::PageFlow) viewport.
pub struct PageFlowProps<'a> {
    pub id: &'a str,
    pub pages: &'a [PageFlowItem],
    pub state: &'a PageFlowState,
    pub empty_message: Option<&'a str>,
    pub active_match_idx: Option<usize>,
}

/// Renders a generic `UiNode::PageFlow` document viewport natively in GPUI:
/// - True horizontal centering for all pages and dual-page spreads (plus vertical centering for single-page docs)
/// - Crisp paper sheet elevation on a subtle recessed canvas
/// - Exact 2D cursor-anchored `Ctrl + Wheel` zoom & smooth mouse drag-to-pan (NO modal lightbox!)
/// - Bidirectional scroll & active-highlight sync with an optional sidebar thumbnail list
pub fn render_page_flow<'a, FResolve>(
    props: PageFlowProps<'_>,
    scroll_handle: &ScrollHandle,
    search: &SearchMatcher,
    resolve_surface: FResolve,
    callbacks: PageFlowCallbacks,
    cx: &App,
) -> AnyElement
where
    FResolve: Fn(&PageFlowItem) -> Option<PreparedMediaSurface<'a>>,
{
    let PageFlowProps {
        id,
        pages,
        state,
        empty_message,
        active_match_idx,
    } = props;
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

    let fallback_state;
    let layout = if state.layout_rects.len() == pages.len() {
        state
    } else {
        fallback_state = {
            let mut s = state.clone();
            s.page_dims = pages.iter().map(|p| (p.width, p.height)).collect();
            s.page_count = pages.len();
            s.recompute_layout(s.last_viewport_w, s.last_viewport_h);
            s
        };
        &fallback_state
    };
    let single_page = pages.len() <= 1;
    let vp_w = layout.last_viewport_w;
    let vp_h = layout.last_viewport_h;
    let natural_content_w = layout.last_natural_content_w;
    let content_w = layout.last_content_w;
    let total_h = layout.last_total_h;
    let can_pan = natural_content_w > vp_w + 1.0 || total_h > vp_h + 1.0;

    let PageFlowCallbacks {
        on_wheel_zoom,
        on_scroll_activity,
        on_mouse_down,
        on_mouse_move,
        on_mouse_up,
    } = callbacks;

    let mut stack = div()
        .id(ElementId::Name(format!("pflow-stack-{id}").into()))
        .flex()
        .flex_col()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .w(px(natural_content_w))
        .min_w_full()
        .h(px(total_h))
        .min_h_full()
        .px(px(PAGE_FLOW_PAD_X))
        .py(px(PAGE_FLOW_PAD_Y))
        .gap(px(PAGE_FLOW_GAP))
        .cursor(if state.drag_origin.is_some() {
            CursorStyle::ClosedHand
        } else if can_pan {
            CursorStyle::OpenHand
        } else {
            CursorStyle::Arrow
        })
        .on_scroll(move |ev: &ScrollEvent, window, cx| {
            if ev.modifiers.control || ev.modifiers.platform {
                cx.stop_propagation();
                let dy: f32 = ev.delta.pixel_delta(px(20.0)).y.into();
                if dy.abs() > 0.01 {
                    on_wheel_zoom(if dy > 0.0 { 1 } else { -1 }, ev.position, window, cx);
                }
            } else {
                on_scroll_activity(window, cx);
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

    let build_page_card = |idx: usize| -> AnyElement {
        let page = &pages[idx];
        let (_, disp_w, disp_h, _) = layout.layout_rects[idx];
        let is_match = search.is_active() && search.is_match(&page.searchable_text);
        let is_active_match = active_match_idx == Some(idx) && is_match;

        let surface = resolve_surface(page);
        let page_body: AnyElement = match surface {
            Some(PreparedMediaSurface::Raster(image)) => img(Arc::clone(image))
                .w(px(disp_w))
                .h(px(disp_h))
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            Some(PreparedMediaSurface::Rendered(render_img, _)) => img(Arc::clone(render_img))
                .w(px(disp_w))
                .h(px(disp_h))
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            Some(PreparedMediaSurface::VectorSlice(slice)) => img(Arc::clone(&slice.image))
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

        page_wrap.into_any_element()
    };

    for (left_idx, right_opt) in layout.spread_rows() {
        if let Some(right_idx) = right_opt {
            stack = stack.child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .justify_center()
                    .gap(px(PAGE_FLOW_SPREAD_GAP))
                    .flex_shrink_0()
                    .child(build_page_card(left_idx))
                    .child(build_page_card(right_idx)),
            );
        } else {
            stack = stack.child(build_page_card(left_idx));
        }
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

#[cfg(test)]
mod tests {
    use glimpse_core::PageFitMode;
    use glimpse_ui::{point, px};

    use super::{PAGE_FLOW_PAD_Y, PAGE_FLOW_SHEET_BORDER, PageFlowLayoutSnapshot, PageFlowState};

    #[test]
    fn anchored_zoom_keeps_cursor_pixel_locked_in_2d() {
        let mut flow = PageFlowState::new(PageFitMode::FitWidth, None, vec![(800, 1200); 5]);
        let vp_w = 848.0;
        let vp_h = 700.0;
        let (old_cw, old_th) = flow.recompute_layout(vp_w, vp_h);
        let old_rects = flow.layout_rects.clone();
        let old_ratio = flow.effective_zoom_ratio();

        // Scroll to page 3 and hover near its bottom-right quadrant.
        let old_scroll_x = 0.0;
        let old_scroll_y = flow.scroll_y_for_page(2) + 200.0;
        let rel_x = 680.0;
        let rel_y = 420.0;

        flow.fit_mode = PageFitMode::Manual;
        flow.zoom = 2.0;
        let (new_cw, new_th) = flow.recompute_layout(vp_w, vp_h);
        let new_ratio = flow.effective_zoom_ratio();

        let (new_sx, new_sy) = PageFlowState::compute_anchored_scroll(
            PageFlowLayoutSnapshot {
                content_w: old_cw,
                total_h: old_th,
                rects: &old_rects,
                zoom_ratio: old_ratio,
            },
            (old_scroll_x, old_scroll_y),
            (vp_w, vp_h),
            (rel_x, rel_y),
            PageFlowLayoutSnapshot {
                content_w: new_cw,
                total_h: new_th,
                rects: &flow.layout_rects,
                zoom_ratio: new_ratio,
            },
        );

        // Verify the page-relative Y coordinate under rel_y matches before and after zoom.
        let (old_top, _, old_dh, _) = old_rects[2];
        let (new_top, _, new_dh, _) = flow.layout_rects[2];
        let old_frac_y = (old_scroll_y + rel_y - old_top) / (old_dh + PAGE_FLOW_SHEET_BORDER);
        let new_frac_y = (new_sy + rel_y - new_top) / (new_dh + PAGE_FLOW_SHEET_BORDER);
        assert!((old_frac_y - new_frac_y).abs() < 1e-3);

        // Verify horizontal offset shifted right so the right-side cursor pixel stays locked.
        let old_dx = (old_scroll_x + rel_x) - old_cw * 0.5;
        let new_dx = (new_sx + rel_x) - new_cw * 0.5;
        assert!((new_dx - old_dx * 2.0).abs() < 2.0);
    }

    #[test]
    fn drag_to_pan_clamps_to_2d_scroll_bounds() {
        let mut flow = PageFlowState::new(PageFitMode::Manual, None, vec![(800, 1200); 3]);
        flow.zoom = 2.0;
        let (cw, th) = flow.recompute_layout(800.0, 600.0);
        assert!(cw > 800.0);
        assert!(th > 600.0);

        flow.begin_drag(point(px(300.0), px(300.0)), 100.0, 200.0);
        let (sx, sy) = flow
            .drag_target_scroll(point(px(220.0), px(180.0)))
            .expect("drag active");
        assert!((sx - 180.0).abs() < 0.01);
        assert!((sy - 320.0).abs() < 0.01);

        assert!(flow.end_drag());
        assert!(flow.drag_target_scroll(point(px(0.0), px(0.0))).is_none());
    }

    #[test]
    fn recompute_layout_caches_rects_and_fits_single_page_without_overflow() {
        let mut flow = PageFlowState::new(PageFitMode::Auto, None, vec![(800, 1200)]);
        let (_cw, total_h) = flow.recompute_layout(1400.0, 900.0);
        assert_eq!(flow.layout_rects.len(), 1);
        let (top_y, disp_w, disp_h, row_h) = flow.layout_rects[0];
        assert!((top_y - PAGE_FLOW_PAD_Y).abs() < 0.01);
        assert!(disp_w > 0.0 && disp_h > 0.0);
        assert!((row_h - (disp_h + PAGE_FLOW_SHEET_BORDER)).abs() < 0.01);
        assert!((total_h - (disp_h + PAGE_FLOW_SHEET_BORDER + PAGE_FLOW_PAD_Y * 2.0)).abs() < 0.01);
        assert!(total_h <= 900.0 + 0.01);
    }

    #[test]
    fn dual_page_spread_pairs_interior_pages_and_halves_vertical_height() {
        let mut flow = PageFlowState::new(PageFitMode::FitWidth, None, vec![(800, 1100); 5]);
        let (_, single_h) = flow.recompute_layout(1000.0, 720.0);

        flow.dual_page = true;
        assert_eq!(
            flow.spread_rows(),
            vec![(0, None), (1, Some(2)), (3, Some(4))]
        );
        let (_, dual_h) = flow.recompute_layout(1000.0, 720.0);
        assert!(dual_h < single_h * 0.6);

        // Paired pages share the exact same top Y coordinate.
        assert!((flow.layout_rects[1].0 - flow.layout_rects[2].0).abs() < 0.01);
        assert!((flow.layout_rects[3].0 - flow.layout_rects[4].0).abs() < 0.01);
        assert!(flow.layout_rects[3].0 > flow.layout_rects[1].0);
        assert_eq!(flow.page_at_scroll(flow.scroll_y_for_page(3), 720.0), 3);
    }
}
