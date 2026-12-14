//! Arke Frame + Surface/Paper workspace layout and `1px` hairline drag-to-resize splitters.
//!
//! Replaces the old JetBrains Islands floating-card workspace (`8px` canvas gaps + nested `12px`
//! cards) with two clean architectural layouts:
//! - [`FrameStyle::Unified`]: Quick Look overlay — flush panes inside a single unified `surface`
//!   separated by crisp `1px` `line` hairlines with an interactive `5px` drag zone.
//! - [`FrameStyle::FramePaper`]: Tool windows (Plugin Manager / Settings) — translucent `ground`
//!   navigation sidebar resting beside a rounded `r_paper` elevated `surface` Paper pane.

use gpui::*;

use crate::theme::{ActiveTheme, paper_surface};

/// Unified height for sub-panel headers (DataGrid, Sidebar TOC, Split Tree, Inspector).
pub const PANEL_HEADER_HEIGHT: f32 = 32.0;

/// Visual framing mode for [`render_framed_workspace`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStyle {
    /// Quick Look card: flush panes separated by `1px` hairline dividers inside one unified surface.
    Unified,
    /// Tool window: transparent `ground` sidebar rail paired with rounded `surface` Paper pane(s).
    FramePaper,
}

/// Which edge of a [`WorkspacePane`] is attached to a draggable splitter handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResizeSide {
    /// Pane sits to the left of the main canvas; its right edge resizes it (positive dx widens).
    RightEdge,
    /// Pane sits to the right of the main canvas; its left edge resizes it (negative dx widens).
    LeftEdge,
}

/// Active pointer-drag resize state tracked on the root window so fast drags never drop capture.
#[derive(Debug, Clone)]
pub struct ActivePaneResize {
    pub pane_id: String,
    pub start_x: f32,
    pub start_width: f32,
    pub min_width: f32,
    pub max_width: f32,
    pub side: ResizeSide,
}

impl ActivePaneResize {
    pub fn compute_width(&self, current_x: f32) -> f32 {
        let delta = current_x - self.start_x;
        let next = match self.side {
            ResizeSide::RightEdge => self.start_width + delta,
            ResizeSide::LeftEdge => self.start_width - delta,
        };
        let lo = self.min_width.min(self.max_width);
        let hi = self.min_width.max(self.max_width);
        next.clamp(lo, hi)
    }
}

/// Declarative workspace pane registered into Glimpse's Arke layout engine.
pub struct WorkspacePane {
    pub id: String,
    /// `Some(width_px)` for fixed/resizable side panes; `None` for the flexible center pane.
    pub width: Option<f32>,
    pub min_width: f32,
    pub max_width: f32,
    pub resize_side: Option<ResizeSide>,
    /// True for translucent Frame rails (e.g. Plugin Manager sidebar); false for Paper/Surface panes.
    pub is_frame_rail: bool,
    pub content: AnyElement,
}

impl WorkspacePane {
    pub fn left_sidebar(
        id: impl Into<String>,
        width: f32,
        min_width: f32,
        max_width: f32,
        content: AnyElement,
    ) -> Self {
        Self {
            id: id.into(),
            width: Some(width),
            min_width,
            max_width,
            resize_side: Some(ResizeSide::RightEdge),
            is_frame_rail: false,
            content,
        }
    }

    pub fn frame_rail(id: impl Into<String>, width: f32, content: AnyElement) -> Self {
        Self {
            id: id.into(),
            width: Some(width),
            min_width: width,
            max_width: width,
            resize_side: None,
            is_frame_rail: true,
            content,
        }
    }

    pub fn center(id: impl Into<String>, content: AnyElement) -> Self {
        Self {
            id: id.into(),
            width: None,
            min_width: 240.0,
            max_width: 4000.0,
            resize_side: None,
            is_frame_rail: false,
            content,
        }
    }

    pub fn right_sidebar(
        id: impl Into<String>,
        width: f32,
        min_width: f32,
        max_width: f32,
        content: AnyElement,
    ) -> Self {
        Self {
            id: id.into(),
            width: Some(width),
            min_width,
            max_width,
            resize_side: Some(ResizeSide::LeftEdge),
            is_frame_rail: false,
            content,
        }
    }
}

/// Renders an ordered list of [`WorkspacePane`] regions horizontally according to [`FrameStyle`],
/// inserting subtle `1px` Arke hairline dividers with draggable resize handles between adjacent panes.
pub fn render_framed_workspace<FStart>(
    style: FrameStyle,
    panes: Vec<WorkspacePane>,
    active_resize_id: Option<&str>,
    on_start_resize: FStart,
    cx: &App,
) -> AnyElement
where
    FStart: Fn(String, f32, f32, f32, ResizeSide, f32, &mut Window, &mut App) + Clone + 'static,
{
    let t = cx.theme();
    let mut row = div()
        .flex()
        .flex_row()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .overflow_hidden();

    struct PaneMeta {
        id: String,
        width: Option<f32>,
        min_width: f32,
        max_width: f32,
        resize_side: Option<ResizeSide>,
    }

    let count = panes.len();
    let meta: Vec<PaneMeta> = panes
        .iter()
        .map(|p| PaneMeta {
            id: p.id.clone(),
            width: p.width,
            min_width: p.min_width,
            max_width: p.max_width,
            resize_side: p.resize_side,
        })
        .collect();

    let hairline = t.line;
    let signal = t.signal;

    for (idx, pane) in panes.into_iter().enumerate() {
        let mut container = match (style, pane.is_frame_rail) {
            (FrameStyle::FramePaper, false) => paper_surface(cx).h_full().min_h(px(0.0)),
            (FrameStyle::FramePaper, true) => div()
                .flex()
                .flex_col()
                .h_full()
                .min_h(px(0.0))
                .overflow_hidden(),
            (FrameStyle::Unified, _) => {
                // Sidebars in Unified Quick Look get a barely perceptible ground tint so hierarchy
                // reads immediately without heavy borders or floating gaps.
                let is_side = pane.resize_side.is_some();
                let mut el = div()
                    .flex()
                    .flex_col()
                    .h_full()
                    .min_h(px(0.0))
                    .overflow_hidden();
                if is_side {
                    el = el.bg(t.wash);
                }
                el
            }
        };

        if let Some(w) = pane.width {
            container = container.w(px(w)).flex_shrink_0();
        } else {
            container = container.flex_1().min_w(px(0.0));
        }
        row = row.child(container.child(pane.content));

        if idx + 1 < count {
            let left = &meta[idx];
            let right = &meta[idx + 1];

            let drag_target = if left.resize_side == Some(ResizeSide::RightEdge)
                && let Some(w) = left.width
            {
                Some((
                    left.id.clone(),
                    w,
                    left.min_width,
                    left.max_width,
                    ResizeSide::RightEdge,
                ))
            } else if right.resize_side == Some(ResizeSide::LeftEdge)
                && let Some(w) = right.width
            {
                Some((
                    right.id.clone(),
                    w,
                    right.min_width,
                    right.max_width,
                    ResizeSide::LeftEdge,
                ))
            } else {
                None
            };

            if let Some((target_id, start_w, min_w, max_w, side)) = drag_target {
                let is_dragging = active_resize_id == Some(target_id.as_str());
                let line_color = if is_dragging { signal } else { hairline };
                let hover_color = signal.opacity(0.75);
                let cb = on_start_resize.clone();
                let split_el_id = format!("arke-splitter-{idx}-{target_id}");
                let split_group = SharedString::from(format!("arke-split-grp-{target_id}"));

                let hit_width = match style {
                    FrameStyle::Unified => px(5.0),
                    FrameStyle::FramePaper => t.paper_gap().max(px(6.0)),
                };
                let splitter = div()
                    .id(ElementId::Name(split_el_id.into()))
                    .w(hit_width)
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_col_resize()
                    .group(split_group.clone())
                    .on_mouse_down(
                        MouseButton::Left,
                        move |event: &MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let start_x: f32 = event.position.x.into();
                            cb(
                                target_id.clone(),
                                start_w,
                                min_w,
                                max_w,
                                side,
                                start_x,
                                window,
                                cx,
                            );
                        },
                    )
                    .child(
                        div()
                            .w(if is_dragging { px(2.0) } else { px(1.0) })
                            .h_full()
                            .bg(line_color)
                            .group_hover(split_group, move |s| s.w(px(2.0)).bg(hover_color)),
                    );
                row = row.child(splitter);
            } else if style == FrameStyle::FramePaper {
                row = row.child(div().w(t.paper_gap()).flex_shrink_0());
            } else {
                row = row.child(div().w(px(1.0)).h_full().bg(hairline).flex_shrink_0());
            }
        }
    }

    row.into_any_element()
}
