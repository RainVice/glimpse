//! Pure-GPUI overlay scrollbars (`Scrollbar::vertical` / `Scrollbar::horizontal`) with thumb drag
//! and NaN/inverted-bounds clamp guards.

use std::{cell::Cell, rc::Rc};

use gpui::*;

use crate::theme::ActiveTheme;

const BAR_THICKNESS: f32 = 10.0;
const THUMB_THICKNESS: f32 = 6.0;
const BAR_INSET: f32 = 2.0;
const MIN_THUMB_LEN: f32 = 28.0;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ScrollAxis {
    Vertical,
    Horizontal,
}

#[derive(Clone, Copy)]
struct DragAnchor {
    start_pointer: f32,
    start_offset: f32,
}

/// Overlay scrollbar attached to any GPUI [`ScrollHandle`].
pub struct Scrollbar {
    axis: ScrollAxis,
    handle: ScrollHandle,
}

impl Scrollbar {
    pub fn vertical(handle: &ScrollHandle) -> Self {
        Self {
            axis: ScrollAxis::Vertical,
            handle: handle.clone(),
        }
    }

    pub fn horizontal(handle: &ScrollHandle) -> Self {
        Self {
            axis: ScrollAxis::Horizontal,
            handle: handle.clone(),
        }
    }
}

pub struct ScrollbarPrepaint {
    hitbox: Hitbox,
    track_bounds: Bounds<Pixels>,
    thumb_bounds: Bounds<Pixels>,
    max_scroll: f32,
    scrollable_track: f32,
    visible: bool,
}

impl Element for Scrollbar {
    type RequestLayoutState = ();
    type PrepaintState = ScrollbarPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style {
            position: Position::Absolute,
            ..Default::default()
        };
        match self.axis {
            ScrollAxis::Vertical => {
                style.inset.top = px(0.0).into();
                style.inset.bottom = px(0.0).into();
                style.inset.right = px(0.0).into();
                style.size.width = px(BAR_THICKNESS).into();
            }
            ScrollAxis::Horizontal => {
                style.inset.left = px(0.0).into();
                style.inset.right = px(0.0).into();
                style.inset.bottom = px(0.0).into();
                style.size.height = px(BAR_THICKNESS).into();
            }
        }
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        let max_off = self.handle.max_offset();
        let cur_off = self.handle.offset();

        let (track_len, max_scroll, scroll_pos) = match self.axis {
            ScrollAxis::Vertical => {
                let len: f32 = bounds.size.height.into();
                let max_s: f32 = max_off.y.into();
                let cur_s: f32 = (-cur_off.y).into();
                (len, max_s, cur_s)
            }
            ScrollAxis::Horizontal => {
                let len: f32 = bounds.size.width.into();
                let max_s: f32 = max_off.x.into();
                let cur_s: f32 = (-cur_off.x).into();
                (len, max_s, cur_s)
            }
        };

        let track_inner = (track_len - BAR_INSET * 2.0).max(0.0);
        if !max_scroll.is_finite()
            || max_scroll <= 0.5
            || !track_inner.is_finite()
            || track_inner < MIN_THUMB_LEN
        {
            let hitbox = window.insert_hitbox(Bounds::default(), HitboxBehavior::Normal);
            return ScrollbarPrepaint {
                hitbox,
                track_bounds: bounds,
                thumb_bounds: Bounds::default(),
                max_scroll: 0.0,
                scrollable_track: 0.0,
                visible: false,
            };
        }

        let content_len = track_len + max_scroll;
        let ratio = (track_len / content_len.max(1.0)).clamp(0.0, 1.0);
        let thumb_len = (track_inner * ratio).clamp(MIN_THUMB_LEN, track_inner);
        let scrollable_track = (track_inner - thumb_len).max(0.0);
        let progress = (scroll_pos / max_scroll).clamp(0.0, 1.0);
        let thumb_start = BAR_INSET + scrollable_track * progress;

        let thumb_bounds = match self.axis {
            ScrollAxis::Vertical => Bounds::new(
                point(
                    bounds.origin.x + px((BAR_THICKNESS - THUMB_THICKNESS) * 0.5),
                    bounds.origin.y + px(thumb_start),
                ),
                size(px(THUMB_THICKNESS), px(thumb_len)),
            ),
            ScrollAxis::Horizontal => Bounds::new(
                point(
                    bounds.origin.x + px(thumb_start),
                    bounds.origin.y + px((BAR_THICKNESS - THUMB_THICKNESS) * 0.5),
                ),
                size(px(thumb_len), px(THUMB_THICKNESS)),
            ),
        };

        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        ScrollbarPrepaint {
            hitbox,
            track_bounds: bounds,
            thumb_bounds,
            max_scroll,
            scrollable_track,
            visible: true,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        _bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        if !prepaint.visible {
            return;
        }

        // Persist active drag anchor across frames inside GPUI's element-scoped state isn't needed
        // globally; keep a window-local Cell keyed by ScrollHandle pointer identity using a
        // lightweight thread_local map of active scrollbar drag.
        let hovered = prepaint.hitbox.is_hovered(window);
        let t = cx.theme();
        let thumb_color = if hovered {
            t.ink.opacity(if t.is_dark() { 0.38 } else { 0.34 })
        } else {
            t.ink.opacity(if t.is_dark() { 0.20 } else { 0.18 })
        };

        window.paint_quad(
            fill(prepaint.thumb_bounds, thumb_color)
                .corner_radii(Corners::all(px(THUMB_THICKNESS * 0.5))),
        );

        let axis = self.axis;
        let handle_down = self.handle.clone();
        let handle_move = self.handle.clone();
        let hitbox = prepaint.hitbox.clone();
        let track_bounds = prepaint.track_bounds;
        let thumb_bounds = prepaint.thumb_bounds;
        let max_scroll = prepaint.max_scroll;
        let scrollable_track = prepaint.scrollable_track;
        let drag: Rc<Cell<Option<DragAnchor>>> = Rc::new(Cell::new(None));
        let drag_move = Rc::clone(&drag);
        let drag_up = Rc::clone(&drag);

        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                return;
            }
            if !hitbox.is_hovered(window) {
                return;
            }
            cx.stop_propagation();
            let cur_off = handle_down.offset();
            let (pointer, cur_scroll, in_thumb, track_origin, thumb_len) = match axis {
                ScrollAxis::Vertical => {
                    let p: f32 = event.position.y.into();
                    let s: f32 = (-cur_off.y).into();
                    let top: f32 = thumb_bounds.top().into();
                    let bot: f32 = thumb_bounds.bottom().into();
                    let orig: f32 = track_bounds.top().into();
                    let tl: f32 = thumb_bounds.size.height.into();
                    (p, s, p >= top && p <= bot, orig, tl)
                }
                ScrollAxis::Horizontal => {
                    let p: f32 = event.position.x.into();
                    let s: f32 = (-cur_off.x).into();
                    let left: f32 = thumb_bounds.left().into();
                    let right: f32 = thumb_bounds.right().into();
                    let orig: f32 = track_bounds.left().into();
                    let tl: f32 = thumb_bounds.size.width.into();
                    (p, s, p >= left && p <= right, orig, tl)
                }
            };

            let start_offset = if in_thumb || scrollable_track <= 0.0 {
                cur_scroll
            } else {
                let target_thumb_top = (pointer - track_origin - BAR_INSET - thumb_len * 0.5)
                    .clamp(0.0, scrollable_track);
                let next_scroll = (target_thumb_top / scrollable_track) * max_scroll;
                apply_scroll(&handle_down, axis, next_scroll, max_scroll);
                window.refresh();
                next_scroll
            };

            ACTIVE_DRAG.with(|slot| {
                *slot.borrow_mut() = Some(ActiveScrollbarDrag {
                    axis,
                    handle: handle_down.clone(),
                    anchor: DragAnchor {
                        start_pointer: pointer,
                        start_offset,
                    },
                    max_scroll,
                    scrollable_track,
                });
            });
            drag.set(Some(DragAnchor {
                start_pointer: pointer,
                start_offset,
            }));
        });

        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            if event.pressed_button != Some(MouseButton::Left) {
                if drag_move.take().is_some() {
                    ACTIVE_DRAG.with(|slot| *slot.borrow_mut() = None);
                }
                return;
            }
            ACTIVE_DRAG.with(|slot| {
                let Some(active) = slot.borrow().clone() else {
                    return;
                };
                if active.axis != axis || active.scrollable_track <= 0.0 {
                    return;
                }
                let pointer: f32 = match axis {
                    ScrollAxis::Vertical => event.position.y.into(),
                    ScrollAxis::Horizontal => event.position.x.into(),
                };
                let delta_px = pointer - active.anchor.start_pointer;
                let next_scroll = active.anchor.start_offset
                    + (delta_px / active.scrollable_track) * active.max_scroll;
                apply_scroll(&active.handle, axis, next_scroll, active.max_scroll);
                window.refresh();
            });
            let _ = &handle_move;
        });

        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, _| {
            if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                return;
            }
            drag_up.set(None);
            ACTIVE_DRAG.with(|slot| *slot.borrow_mut() = None);
        });
    }
}

#[derive(Clone)]
struct ActiveScrollbarDrag {
    axis: ScrollAxis,
    handle: ScrollHandle,
    anchor: DragAnchor,
    max_scroll: f32,
    scrollable_track: f32,
}

thread_local! {
    static ACTIVE_DRAG: std::cell::RefCell<Option<ActiveScrollbarDrag>> = const { std::cell::RefCell::new(None) };
}

fn apply_scroll(handle: &ScrollHandle, axis: ScrollAxis, scroll_pos: f32, max_scroll: f32) {
    let clamped = if max_scroll.is_finite() && max_scroll > 0.0 {
        scroll_pos.clamp(0.0, max_scroll)
    } else {
        0.0
    };
    let cur = handle.offset();
    match axis {
        ScrollAxis::Vertical => handle.set_offset(point(cur.x, px(-clamped))),
        ScrollAxis::Horizontal => handle.set_offset(point(px(-clamped), cur.y)),
    }
}
