use glimpse_core::PageFitMode;
use gpui_kit::*;

use crate::{
    state::{GlimpseViewer, SurfaceTarget, ViewSurfaceState},
    ui_runtime::page_flow::{
        PAGE_FLOW_MAX_ZOOM, PAGE_FLOW_MIN_ZOOM, PageFlowLayoutSnapshot, PageFlowState,
    },
};

impl GlimpseViewer {
    /// Toggles single-page / dual-page spread layout on a `UiNode::PageFlow`.
    pub fn toggle_page_flow_dual_page(
        &mut self,
        target: SurfaceTarget,
        flow_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(sf) = self.surface_mut_for(target) else {
            return;
        };
        let handle = sf.scroll_handles.get(flow_id).cloned();
        let Some(flow) = sf.page_flows.get_mut(flow_id) else {
            return;
        };
        let cur_page = flow.active_page;
        flow.drag_origin = None;
        flow.dual_page = !flow.dual_page;
        flow.pending_jump_page = Some(cur_page);
        if let Some(h) = &handle {
            let b = h.bounds().size;
            flow.recompute_layout(b.width.into(), b.height.into());
            let target_y = flow.scroll_y_for_page(cur_page);
            h.set_offset(point(px(0.0), px(-target_y)));
        }
        self.mark_scroll_activity();
        cx.notify();
    }


    /// Synchronizes all active `UiNode::PageFlow` layouts and linked sidebar thumbnails right before rendering.
    pub fn sync_page_flows(&mut self, window: &Window) {
        let win = window.viewport_size();
        let (win_w, win_h): (f32, f32) = (win.width.into(), win.height.into());
        let fallback_h = if win_h.is_finite() && win_h > 160.0 {
            (win_h - 96.0).max(200.0)
        } else {
            640.0
        };
        let mut fallback_w = if win_w.is_finite() && win_w > 200.0 {
            win_w - 18.0
        } else {
            800.0
        };
        if let Some(sb) = self.view.as_ref().and_then(|v| v.left_sidebar.as_ref())
            && self.surface.sidebar_open.unwrap_or(sb.default_open)
        {
            fallback_w -= self
                .pane_widths
                .get(&sb.id)
                .copied()
                .unwrap_or(sb.default_width)
                + 8.0;
        }
        if self.prefs.show_spotter {
            fallback_w -= self
                .pane_widths
                .get(crate::state::PANE_INSPECTOR)
                .copied()
                .unwrap_or(260.0)
                + 8.0;
        }
        let fallback_vp = (fallback_w.max(240.0), fallback_h);

        Self::sync_surface_page_flows(&mut self.surface, fallback_vp);
        for emb in &mut self.embedded_stack {
            Self::sync_surface_page_flows(&mut emb.surface, fallback_vp);
        }
    }

    fn sync_surface_page_flows(surface: &mut ViewSurfaceState, fallback_vp: (f32, f32)) {
        let flow_ids: Vec<String> = surface.page_flows.keys().cloned().collect();
        for flow_id in flow_ids {
            let Some(handle) = surface.scroll_handles.get(&flow_id).cloned() else {
                continue;
            };
            let bounds = handle.bounds().size;
            let raw_w: f32 = bounds.width.into();
            let raw_h: f32 = bounds.height.into();
            let (vp_w, vp_h) =
                if raw_w.is_finite() && raw_w > 64.0 && raw_h.is_finite() && raw_h > 64.0 {
                    (raw_w, raw_h)
                } else {
                    fallback_vp
                };
            let scroll_y: f32 = (-handle.offset().y).into();

            let thumb_to_scroll = {
                let Some(flow) = surface.page_flows.get_mut(&flow_id) else {
                    continue;
                };
                flow.recompute_layout(vp_w, vp_h);
                if let Some(jump_idx) = flow.pending_jump_page.take() {
                    let clamped = jump_idx.min(flow.page_count.saturating_sub(1));
                    flow.active_page = clamped;
                    let target_y = flow.scroll_y_for_page(clamped);
                    handle.set_offset(point(handle.offset().x, px(-target_y)));
                } else if flow.page_count > 0 {
                    flow.active_page = flow.page_at_scroll(scroll_y, flow.last_viewport_h);
                }

                let mut scroll_thumb = None;
                if let Some(thumb_id) = flow.sync_thumb_list_id.clone() {
                    if flow.last_synced_thumb != Some(flow.active_page) {
                        flow.last_synced_thumb = Some(flow.active_page);
                        scroll_thumb = Some((thumb_id.clone(), flow.active_page));
                    }
                    surface
                        .synced_list_active
                        .insert(thumb_id, flow.active_page);
                }
                scroll_thumb
            };

            if let Some((thumb_id, page_idx)) = thumb_to_scroll
                && let Some(th) = surface.scroll_handles.get(&thumb_id)
            {
                th.scroll_to_item(page_idx);
            }
        }
    }

    /// Adjusts zoom directly inside a `UiNode::PageFlow` viewport (`delta == 0` resets to Auto fit),
    /// anchoring the exact 2D document point under `cursor_pos` (or viewport center when `None`)
    /// with zero plugin worker re-rendering.
    pub fn adjust_page_flow_zoom(
        &mut self,
        target: SurfaceTarget,
        flow_id: &str,
        delta: isize,
        cursor_pos: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let zoom_target = if delta == 0 {
            PageFlowZoomTarget::Reset
        } else {
            PageFlowZoomTarget::Step(delta)
        };
        self.apply_page_flow_zoom(target, flow_id, zoom_target, cursor_pos, cx);
    }

    fn apply_page_flow_zoom(
        &mut self,
        surface_target: SurfaceTarget,
        flow_id: &str,
        target: PageFlowZoomTarget,
        cursor_pos: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let Some(sf) = self.surface_mut_for(surface_target) else {
            return;
        };
        let handle = sf.scroll_handles.get(flow_id).cloned();
        let Some(flow) = sf.page_flows.get_mut(flow_id) else {
            return;
        };

        let (bounds_opt, vp_w, vp_h, old_scroll_x, old_scroll_y) = if let Some(h) = &handle {
            let b = h.bounds();
            let bw: f32 = b.size.width.into();
            let bh: f32 = b.size.height.into();
            (
                (bw.is_finite() && bw > 64.0 && bh.is_finite() && bh > 64.0).then_some(b),
                bw,
                bh,
                (-h.offset().x).into(),
                (-h.offset().y).into(),
            )
        } else {
            (None, flow.last_viewport_w, flow.last_viewport_h, 0.0, 0.0)
        };

        let (old_cw, old_th) = flow.recompute_layout(vp_w, vp_h);
        let eff_vp_w = flow.last_viewport_w;
        let eff_vp_h = flow.last_viewport_h;
        let old_rects = flow.layout_rects.clone();
        let old_ratio = flow.effective_zoom_ratio();

        let (rel_x, rel_y) = if let (Some(pos), Some(b)) = (cursor_pos, bounds_opt) {
            let bx: f32 = b.origin.x.into();
            let by: f32 = b.origin.y.into();
            let mx: f32 = pos.x.into();
            let my: f32 = pos.y.into();
            (
                (mx - bx).clamp(0.0, eff_vp_w),
                (my - by).clamp(0.0, eff_vp_h),
            )
        } else {
            (eff_vp_w * 0.5, eff_vp_h * 0.40)
        };

        flow.drag_origin = None;
        match target {
            PageFlowZoomTarget::Reset => {
                flow.fit_mode = PageFitMode::Auto;
                flow.zoom = 1.0;
            }
            PageFlowZoomTarget::Step(delta) => {
                let factor = if delta > 0 { 1.18f32 } else { 1.0 / 1.18f32 };
                let next = (old_ratio * factor).clamp(PAGE_FLOW_MIN_ZOOM, PAGE_FLOW_MAX_ZOOM);
                // Snap cleanly near 100% for crisp tactile feel.
                flow.fit_mode = PageFitMode::Manual;
                flow.zoom = if (next - 1.0).abs() < 0.035 {
                    1.0
                } else {
                    next
                };
            }
            PageFlowZoomTarget::Exact(zoom) => {
                flow.fit_mode = PageFitMode::Manual;
                flow.zoom = zoom.clamp(PAGE_FLOW_MIN_ZOOM, PAGE_FLOW_MAX_ZOOM);
            }
        }

        let (new_cw, new_th) = flow.recompute_layout(vp_w, vp_h);
        let new_ratio = flow.effective_zoom_ratio();
        if let Some(h) = &handle {
            let (new_sx, new_sy) = PageFlowState::compute_anchored_scroll(
                PageFlowLayoutSnapshot {
                    content_w: old_cw,
                    total_h: old_th,
                    rects: &old_rects,
                    zoom_ratio: old_ratio,
                },
                (old_scroll_x, old_scroll_y),
                (eff_vp_w, eff_vp_h),
                (rel_x, rel_y),
                PageFlowLayoutSnapshot {
                    content_w: new_cw,
                    total_h: new_th,
                    rects: &flow.layout_rects,
                    zoom_ratio: new_ratio,
                },
            );
            h.set_offset(point(px(-new_sx), px(-new_sy)));
        }
        self.mark_scroll_activity();
        cx.notify();
    }

    /// Handles left-button press inside a `PageFlow` viewport: single click starts 2D drag-pan,
    /// double click toggles comfortably between fit mode and cursor-anchored 175% magnification.
    pub fn page_flow_mouse_down(
        &mut self,
        target: SurfaceTarget,
        flow_id: &str,
        pos: Point<Pixels>,
        click_count: usize,
        cx: &mut Context<Self>,
    ) {
        if click_count >= 2 {
            let is_zoomed_in = self
                .surface_opt(target)
                .and_then(|sf| sf.page_flows.get(flow_id))
                .is_some_and(|f| {
                    f.effective_fit() == PageFitMode::Manual || f.effective_zoom_ratio() > 1.15
                });
            let zoom_target = if is_zoomed_in {
                PageFlowZoomTarget::Reset
            } else {
                PageFlowZoomTarget::Exact(1.75)
            };
            self.apply_page_flow_zoom(target, flow_id, zoom_target, Some(pos), cx);
            return;
        }

        let Some(sf) = self.surface_mut_for(target) else {
            return;
        };
        if let Some(h) = sf.scroll_handles.get(flow_id).cloned()
            && let Some(flow) = sf.page_flows.get_mut(flow_id)
        {
            let b = h.bounds().size;
            flow.recompute_layout(b.width.into(), b.height.into());
            let sx: f32 = (-h.offset().x).into();
            let sy: f32 = (-h.offset().y).into();
            flow.begin_drag(pos, sx, sy);
            cx.notify();
        }
    }

    /// Updates any active `PageFlow` drag-pan across primary and embedded surfaces (also auto-cancels
    /// if the left mouse button was released outside the window).
    pub fn update_active_page_flow_drag(
        &mut self,
        pos: Point<Pixels>,
        left_pressed: bool,
        cx: &mut Context<Self>,
    ) {
        let mut changed = Self::update_surface_page_flow_drag(&mut self.surface, pos, left_pressed);
        for emb in &mut self.embedded_stack {
            changed |= Self::update_surface_page_flow_drag(&mut emb.surface, pos, left_pressed);
        }
        if changed {
            if left_pressed {
                self.mark_scroll_activity();
            }
            cx.notify();
        }
    }

    fn update_surface_page_flow_drag(
        surface: &mut ViewSurfaceState,
        pos: Point<Pixels>,
        left_pressed: bool,
    ) -> bool {
        let mut changed = false;
        let flow_ids: Vec<String> = surface.page_flows.keys().cloned().collect();
        for flow_id in flow_ids {
            let Some(flow) = surface.page_flows.get_mut(&flow_id) else {
                continue;
            };
            if flow.drag_origin.is_none() {
                continue;
            }
            if !left_pressed {
                flow.end_drag();
                changed = true;
                continue;
            }
            if let Some((sx, sy)) = flow.drag_target_scroll(pos)
                && let Some(h) = surface.scroll_handles.get(&flow_id)
            {
                let cur_x: f32 = (-h.offset().x).into();
                let cur_y: f32 = (-h.offset().y).into();
                if (sx - cur_x).abs() > 0.25 || (sy - cur_y).abs() > 0.25 {
                    h.set_offset(point(px(-sx), px(-sy)));
                    changed = true;
                }
            }
        }
        changed
    }

    pub fn end_all_page_flow_drags(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        for flow in self.surface.page_flows.values_mut() {
            changed |= flow.end_drag();
        }
        for emb in &mut self.embedded_stack {
            for flow in emb.surface.page_flows.values_mut() {
                changed |= flow.end_drag();
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Switches fit mode (`FitWidth` / `FitPage` / `Auto`) on a `UiNode::PageFlow` in place.
    pub fn set_page_flow_fit(
        &mut self,
        target: SurfaceTarget,
        flow_id: &str,
        mode: PageFitMode,
        cx: &mut Context<Self>,
    ) {
        let Some(sf) = self.surface_mut_for(target) else {
            return;
        };
        let handle = sf.scroll_handles.get(flow_id).cloned();
        let Some(flow) = sf.page_flows.get_mut(flow_id) else {
            return;
        };

        let cur_page = flow.active_page;
        flow.drag_origin = None;
        flow.fit_mode = mode;
        flow.zoom = 1.0;
        flow.pending_jump_page = Some(cur_page);
        if let Some(h) = &handle {
            let b = h.bounds().size;
            flow.recompute_layout(b.width.into(), b.height.into());
            let target_y = flow.scroll_y_for_page(cur_page);
            h.set_offset(point(px(0.0), px(-target_y)));
        }
        self.mark_scroll_activity();
        cx.notify();
    }

}

enum PageFlowZoomTarget {
    Reset,
    Step(isize),
    Exact(f32),
}

