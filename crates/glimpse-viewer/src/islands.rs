use gpui_kit::{component::ActiveTheme, *};

/// Which edge of an [`IslandPane`] is attached to a draggable splitter handle.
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
        next.clamp(self.min_width, self.max_width)
    }
}

/// Declarative floating panel registered into Glimpse's universal Islands UI workspace.
///
/// Any plugin-contributed left sidebar, center preview surface, or host inspector constructs an
/// `IslandPane` and automatically inherits rounded Islands chrome + drag-to-resize splitters.
pub struct IslandPane {
    pub id: String,
    /// `Some(width_px)` for fixed/resizable side islands; `None` for the flexible center island.
    pub width: Option<f32>,
    pub min_width: f32,
    pub max_width: f32,
    pub resize_side: Option<ResizeSide>,
    pub content: AnyElement,
}

impl IslandPane {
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
            content,
        }
    }
}

/// Styled floating island surface following the JetBrains Islands UI aesthetic.
pub fn island_card(cx: &App) -> Div {
    div()
        .flex()
        .flex_col()
        .rounded(px(12.0))
        .bg(cx.theme().background.opacity(0.92))
        .border_1()
        .border_color(cx.theme().border.opacity(0.55))
        .shadow_xs()
        .overflow_hidden()
}

/// Renders an ordered list of floating [`IslandPane`] cards in a horizontal workspace,
/// automatically inserting interactive 8px drag-to-resize splitters between adjacent islands.
pub fn render_island_workspace<FStart>(
    panes: Vec<IslandPane>,
    active_resize_id: Option<&str>,
    on_start_resize: FStart,
    cx: &App,
) -> AnyElement
where
    FStart: Fn(String, f32, f32, f32, ResizeSide, f32, &mut Window, &mut App) + Clone + 'static,
{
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

    for (idx, pane) in panes.into_iter().enumerate() {
        let mut card = island_card(cx).h_full().min_h(px(0.0));
        if let Some(w) = pane.width {
            card = card.w(px(w)).flex_shrink_0();
        } else {
            card = card.flex_1().min_w(px(0.0));
        }
        row = row.child(card.child(pane.content));

        // Insert an 8px Islands gap / drag-resize splitter between every pair of visible panes.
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
                let pill_color = if is_dragging {
                    cx.theme().primary.opacity(0.9)
                } else {
                    cx.theme().border.opacity(0.65)
                };
                let pill_hover_color = cx.theme().primary.opacity(0.7);
                let cb = on_start_resize.clone();
                let split_el_id = format!("island-splitter-{idx}-{target_id}");

                let splitter = div()
                    .id(ElementId::Name(split_el_id.into()))
                    .w(px(8.0))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_col_resize()
                    .group(SharedString::from(format!("split-{idx}")))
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
                            .w(px(3.0))
                            .h(if is_dragging { px(48.0) } else { px(26.0) })
                            .rounded_full()
                            .bg(pill_color)
                            .group_hover(SharedString::from(format!("split-{idx}")), move |s| {
                                s.h(px(40.0)).bg(pill_hover_color)
                            }),
                    );
                row = row.child(splitter);
            } else {
                row = row.child(div().w(px(8.0)).flex_shrink_0());
            }
        }
    }

    row.into_any_element()
}
