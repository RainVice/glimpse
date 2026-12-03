use std::{ops::Range, rc::Rc};

use gpui_kit::{
    base::{TextSelectionHandle, TextSelectionRegistration, TextSelectionRun},
    component::ActiveTheme,
    *,
};

type LinkClickFn = Rc<dyn Fn(usize, &mut Window, &mut App) + 'static>;

/// Selectable styled text element participating in GPUI-Kit's window-wide
/// [`gpui_kit::base::TextSelection`] system.
///
/// Supports:
/// - Native I-beam cursor and cross-block / cross-line mouse drag selection
/// - Double-click word selection and triple-click line selection
/// - Automatic crisp selection highlight painting (including soft-wrapped lines)
/// - `Ctrl+C` copy selected text & `Ctrl+A` select all
/// - Optional clickable hyperlink ranges (distinguishes click vs text-selection drag)
pub struct SelectableText {
    selection: TextSelectionHandle,
    text: SharedString,
    styled_text: StyledText,
    document_order: u64,
    bg_highlight_ranges: Vec<Range<usize>>,
    link_ranges: Vec<Range<usize>>,
    on_link_click: Option<LinkClickFn>,
}

impl SelectableText {
    pub fn new(
        selection: TextSelectionHandle,
        text: impl Into<SharedString>,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
        document_order: u64,
    ) -> Self {
        let text = text.into();
        let bg_highlight_ranges: Vec<Range<usize>> = highlights
            .iter()
            .filter(|(r, style)| style.background_color.is_some() && r.start < r.end)
            .map(|(r, _)| r.clone())
            .collect();
        let styled_text = if highlights.is_empty() {
            StyledText::new(text.clone())
        } else {
            StyledText::new(text.clone()).with_highlights(highlights)
        };
        Self {
            selection,
            text,
            styled_text,
            document_order,
            bg_highlight_ranges,
            link_ranges: Vec::new(),
            on_link_click: None,
        }
    }

    pub fn with_links<F>(mut self, ranges: Vec<Range<usize>>, on_click: F) -> Self
    where
        F: Fn(usize, &mut Window, &mut App) + 'static,
    {
        self.link_ranges = ranges;
        self.on_link_click = Some(Rc::new(on_click));
        self
    }
}

pub struct SelectablePrepaintState {
    hitbox: Hitbox,
}

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = SelectablePrepaintState;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.styled_text
            .request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.styled_text
            .prepaint(id, inspector_id, bounds, &mut (), window, cx);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        self.selection.register(
            TextSelectionRegistration::new(hitbox.clone(), bounds)
                .with_document_order(self.document_order)
                .with_text_bounds(vec![bounds])
                .with_rendered_element(&self.selection, window, cx),
            window,
            cx,
        );
        SelectablePrepaintState { hitbox }
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        window.set_cursor_style(CursorStyle::IBeam, &prepaint.hitbox);

        let layout = self.styled_text.layout().clone();
        let projection = self.selection.update_runs(
            &[
                TextSelectionRun::new(self.text.clone(), layout.clone(), bounds)
                    .with_document_order(self.document_order),
            ],
            cx,
        );

        let sel_color = cx.theme().selection;
        let selected_range = projection
            .ranges()
            .first()
            .and_then(|r| r.as_ref())
            .filter(|r| r.start < r.end)
            .cloned();

        // Paint base selection behind text glyphs for crisp contrast on regular text.
        if let Some(ref range) = selected_range {
            paint_selection_range(&layout, bounds, range.clone(), sel_color, window);
        }

        // Optional hyperlink click detection (only fires on a clean click without dragging).
        if !self.link_ranges.is_empty()
            && let Some(on_click) = self.on_link_click.clone()
        {
            let link_ranges = self.link_ranges.clone();
            let layout_for_click = layout.clone();
            let hitbox = prepaint.hitbox.clone();
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                    return;
                }
                if !hitbox.is_hovered(window) {
                    return;
                }
                // If user actively dragged a text selection, do not trigger navigation.
                if gpui_kit::base::TextSelection::has_selection(window, cx) {
                    return;
                }
                let Ok(byte_idx) = layout_for_click.index_for_position(event.position) else {
                    return;
                };
                if let Some(idx) = link_ranges
                    .iter()
                    .position(|r| byte_idx >= r.start && byte_idx < r.end)
                {
                    on_click(idx, window, cx);
                }
            });
        }

        self.styled_text
            .paint(id, inspector_id, bounds, &mut (), &mut (), window, cx);

        // Background-styled spans (e.g. Markdown inline `code` pills and search highlights) paint
        // their own opaque/semi-opaque background quads inside `StyledText::paint`, burying the
        // selection quad painted behind them. Overlay a translucent selection tint strictly on the
        // intersecting subranges so inline `code` selection stays unmistakably visible & continuous.
        if let Some(ref range) = selected_range
            && !self.bg_highlight_ranges.is_empty()
        {
            for bg_r in &self.bg_highlight_ranges {
                let start = range.start.max(bg_r.start);
                let end = range.end.min(bg_r.end);
                if start < end {
                    paint_selection_range(&layout, bounds, start..end, sel_color, window);
                }
            }
        }
    }
}

/// Paints translucent selection quads across single-line or soft-wrapped text ranges.
fn paint_selection_range(
    layout: &TextLayout,
    bounds: Bounds<Pixels>,
    range: Range<usize>,
    color: Hsla,
    window: &mut Window,
) {
    let line_height = layout.line_height().max(px(14.0));
    let Some(start_pos) = layout.position_for_index(range.start) else {
        return;
    };
    let end_pos = layout
        .position_for_index(range.end)
        .unwrap_or_else(|| point(bounds.right(), bounds.bottom() - line_height));

    // Single visual line
    if (end_pos.y - start_pos.y).abs() < line_height * 0.5 {
        let right = if end_pos.x > start_pos.x {
            end_pos.x
        } else {
            bounds.right()
        };
        let rect = Bounds::from_corners(start_pos, point(right, start_pos.y + line_height));
        window.paint_quad(fill(rect, color));
        return;
    }

    // First wrapped line
    window.paint_quad(fill(
        Bounds::from_corners(start_pos, point(bounds.right(), start_pos.y + line_height)),
        color,
    ));

    // Intermediate full-width wrapped lines
    let mut y = start_pos.y + line_height;
    while y + line_height * 0.5 < end_pos.y {
        window.paint_quad(fill(
            Bounds::from_corners(
                point(bounds.left(), y),
                point(bounds.right(), y + line_height),
            ),
            color,
        ));
        y += line_height;
    }

    // Final wrapped line
    if end_pos.x > bounds.left() {
        window.paint_quad(fill(
            Bounds::from_corners(
                point(bounds.left(), end_pos.y),
                point(end_pos.x, end_pos.y + line_height),
            ),
            color,
        ));
    }
}
