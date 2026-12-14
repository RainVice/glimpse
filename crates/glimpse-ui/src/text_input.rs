//! Pure-GPUI single-line text input with full UTF-16 IME support (`EntityInputHandler`),
//! selection, clipboard, and Arke-styled border/focus feedback.

use std::ops::Range;

use gpui::*;

use crate::theme::ActiveTheme;

actions!(
    glimpse_input,
    [
        Backspace,
        Delete,
        Left,
        Right,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Copy,
        Cut,
        Paste,
        Enter,
        ShiftEnter,
        Escape,
    ]
);

/// Events emitted by [`InputState`].
#[derive(Debug, Clone)]
pub enum InputEvent {
    Change,
    PressEnter { shift: bool },
    Focus,
    Blur,
}

/// Entity backing a single-line Arke text field.
pub struct InputState {
    focus_handle: FocusHandle,
    value: String,
    placeholder: SharedString,
    /// Selected UTF-8 byte range (`selected_range.start <= selected_range.end`).
    selected_range: Range<usize>,
    /// True when the active cursor end is `selected_range.start`.
    selection_reversed: bool,
    /// Active IME marked (preedit) UTF-8 byte range.
    marked_range: Option<Range<usize>>,
    /// Cached last painted line layout + bounds for pointer hit-testing and IME positioning.
    last_layout: Option<ShapedLine>,
    last_bounds: Option<Bounds<Pixels>>,
    scroll_x: f32,
    is_dragging: bool,
}

impl EventEmitter<InputEvent> for InputState {}

impl Focusable for InputState {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl InputState {
    pub fn new(_window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            value: String::new(),
            placeholder: SharedString::default(),
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_layout: None,
            last_bounds: None,
            scroll_x: 0.0,
            is_dragging: false,
        }
    }

    pub fn placeholder(mut self, placeholder: impl Into<SharedString>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    pub fn set_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.placeholder = placeholder.into();
        cx.notify();
    }

    pub fn value(&self) -> &str {
        &self.value
    }

    pub fn is_composing(&self) -> bool {
        self.marked_range.is_some()
    }

    pub fn set_value(
        &mut self,
        value: impl Into<String>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = value.into().replace(['\r', '\n'], " ");
        if self.value == next {
            return;
        }
        self.value = next;
        let len = self.value.len();
        self.selected_range = len..len;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_x = 0.0;
        cx.notify();
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn prev_char_boundary(&self, offset: usize) -> usize {
        let mut idx = offset.min(self.value.len());
        if idx == 0 {
            return 0;
        }
        idx -= 1;
        while idx > 0 && !self.value.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    fn next_char_boundary(&self, offset: usize) -> usize {
        let len = self.value.len();
        let mut idx = offset.min(len);
        if idx >= len {
            return len;
        }
        idx += 1;
        while idx < len && !self.value.is_char_boundary(idx) {
            idx += 1;
        }
        idx
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8 = 0;
        let mut utf16 = 0;
        for ch in self.value.chars() {
            if utf16 >= offset {
                break;
            }
            utf16 += ch.len_utf16();
            utf8 += ch.len_utf8();
        }
        utf8
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf8 = 0;
        let mut utf16 = 0;
        for ch in self.value.chars() {
            if utf8 >= offset {
                break;
            }
            utf8 += ch.len_utf8();
            utf16 += ch.len_utf16();
        }
        utf16
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn move_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let o = offset.min(self.value.len());
        self.selected_range = o..o;
        self.selection_reversed = false;
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, cx: &mut Context<Self>) {
        let o = offset.min(self.value.len());
        if self.selection_reversed {
            if o <= self.selected_range.end {
                self.selected_range.start = o;
            } else {
                self.selected_range = self.selected_range.end..o;
                self.selection_reversed = false;
            }
        } else if o >= self.selected_range.start {
            self.selected_range.end = o;
        } else {
            self.selected_range = o..self.selected_range.start;
            self.selection_reversed = true;
        }
        cx.notify();
    }

    fn index_for_mouse_position(&self, pos: Point<Pixels>) -> usize {
        if self.value.is_empty() {
            return 0;
        }
        let (Some(bounds), Some(line)) = (self.last_bounds, &self.last_layout) else {
            return self.value.len();
        };
        let local_x: f32 = (pos.x - bounds.left()).into();
        let text_x = (local_x + self.scroll_x).max(0.0);
        line.closest_index_for_x(px(text_x)).min(self.value.len())
    }

    fn replace_range_utf8(&mut self, range: Range<usize>, new_text: &str, cx: &mut Context<Self>) {
        let clean = new_text.replace(['\r', '\n'], " ");
        let start = range.start.min(self.value.len());
        let end = range.end.min(self.value.len()).max(start);
        self.value.replace_range(start..end, &clean);
        let cursor = start + clean.len();
        self.selected_range = cursor..cursor;
        self.selection_reversed = false;
        self.marked_range = None;
        cx.emit(InputEvent::Change);
        cx.notify();
    }

    fn on_backspace(&mut self, _: &Backspace, _window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let start = self.prev_char_boundary(self.selected_range.start);
            if start < self.selected_range.start {
                self.replace_range_utf8(start..self.selected_range.start, "", cx);
            }
        } else {
            self.replace_range_utf8(self.selected_range.clone(), "", cx);
        }
    }

    fn on_delete(&mut self, _: &Delete, _window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let end = self.next_char_boundary(self.selected_range.end);
            if end > self.selected_range.end {
                self.replace_range_utf8(self.selected_range.end..end, "", cx);
            }
        } else {
            self.replace_range_utf8(self.selected_range.clone(), "", cx);
        }
    }

    fn on_left(&mut self, _: &Left, _window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.prev_char_boundary(self.cursor_offset());
            self.move_to(prev, cx);
        } else {
            self.move_to(self.selected_range.start, cx);
        }
    }

    fn on_right(&mut self, _: &Right, _window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_char_boundary(self.cursor_offset());
            self.move_to(next, cx);
        } else {
            self.move_to(self.selected_range.end, cx);
        }
    }

    fn on_select_left(&mut self, _: &SelectLeft, _window: &mut Window, cx: &mut Context<Self>) {
        let prev = self.prev_char_boundary(self.cursor_offset());
        self.select_to(prev, cx);
    }

    fn on_select_right(&mut self, _: &SelectRight, _window: &mut Window, cx: &mut Context<Self>) {
        let next = self.next_char_boundary(self.cursor_offset());
        self.select_to(next, cx);
    }

    fn on_select_all(&mut self, _: &SelectAll, _window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = 0..self.value.len();
        self.selection_reversed = false;
        cx.notify();
    }

    fn on_home(&mut self, _: &Home, _window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(0, cx);
    }

    fn on_end(&mut self, _: &End, _window: &mut Window, cx: &mut Context<Self>) {
        self.move_to(self.value.len(), cx);
    }

    fn on_copy(&mut self, _: &Copy, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.value[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn on_cut(&mut self, _: &Cut, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.value[self.selected_range.clone()].to_string(),
            ));
            self.replace_range_utf8(self.selected_range.clone(), "", cx);
        }
    }

    fn on_paste(&mut self, _: &Paste, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|c| c.text()) {
            self.replace_range_utf8(self.selected_range.clone(), &text, cx);
        }
    }

    fn on_enter(&mut self, _: &Enter, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::PressEnter { shift: false });
    }

    fn on_shift_enter(&mut self, _: &ShiftEnter, _window: &mut Window, cx: &mut Context<Self>) {
        cx.emit(InputEvent::PressEnter { shift: true });
    }

    fn on_mouse_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        self.is_dragging = true;
        if ev.click_count >= 2 {
            self.selected_range = 0..self.value.len();
            self.selection_reversed = false;
            cx.notify();
            return;
        }
        let idx = self.index_for_mouse_position(ev.position);
        if ev.modifiers.shift {
            self.select_to(idx, cx);
        } else {
            self.move_to(idx, cx);
        }
    }

    fn on_mouse_move(&mut self, ev: &MouseMoveEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.is_dragging && ev.pressed_button == Some(MouseButton::Left) {
            let idx = self.index_for_mouse_position(ev.position);
            self.select_to(idx, cx);
        } else {
            self.is_dragging = false;
        }
    }

    fn on_mouse_up(&mut self, _ev: &MouseUpEvent, _window: &mut Window, _cx: &mut Context<Self>) {
        self.is_dragging = false;
    }
}

impl EntityInputHandler for InputState {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        adjusted_range.replace(self.range_to_utf16(&range));
        Some(self.value[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range.as_ref().map(|r| self.range_to_utf16(r))
    }

    fn unmark_text(&mut self, _window: &mut Window, _cx: &mut Context<Self>) {
        self.marked_range = None;
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        self.replace_range_utf8(range, new_text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or_else(|| self.marked_range.clone())
            .unwrap_or_else(|| self.selected_range.clone());
        let clean = new_text.replace(['\r', '\n'], " ");
        let start = range.start.min(self.value.len());
        let end = range.end.min(self.value.len()).max(start);
        self.value.replace_range(start..end, &clean);
        if clean.is_empty() {
            self.marked_range = None;
            self.selected_range = start..start;
        } else {
            self.marked_range = Some(start..start + clean.len());
            self.selected_range = new_selected_range_utf16
                .map(|r| {
                    let s = self.offset_from_utf16(self.offset_to_utf16(start) + r.start);
                    let e = self.offset_from_utf16(self.offset_to_utf16(start) + r.end);
                    s..e
                })
                .unwrap_or(start + clean.len()..start + clean.len());
        }
        self.selection_reversed = false;
        cx.emit(InputEvent::Change);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let line = self.last_layout.as_ref()?;
        let range = self.range_from_utf16(&range_utf16);
        let start_x = line.x_for_index(range.start) - px(self.scroll_x);
        let end_x = line.x_for_index(range.end) - px(self.scroll_x);
        Some(Bounds::from_corners(
            point(element_bounds.left() + start_x, element_bounds.top()),
            point(element_bounds.left() + end_x, element_bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let utf8 = self.index_for_mouse_position(point);
        Some(self.offset_to_utf16(utf8))
    }
}

/// Custom element painting text, selection, IME underline, and caret inside [`Input`].
struct InputTextElement {
    state: Entity<InputState>,
    font_size: Pixels,
}

struct InputTextPrepaint {
    line: ShapedLine,
    cursor_x: Pixels,
    selection_quad: Option<PaintQuad>,
    marked_underline: Option<Bounds<Pixels>>,
    scroll_x: f32,
    is_focused: bool,
}

impl Element for InputTextElement {
    type RequestLayoutState = ();
    type PrepaintState = InputTextPrepaint;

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
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = px(f32::from(self.font_size) + 6.0).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let t = cx.theme().clone();
        let (
            display,
            is_placeholder,
            selected_range,
            marked_range,
            cursor_idx,
            is_focused,
            prev_scroll,
        ) = {
            let st = self.state.read(cx);
            let focused = st.focus_handle.is_focused(window);
            if st.value.is_empty() {
                (st.placeholder.clone(), true, 0..0, None, 0, focused, 0.0)
            } else {
                (
                    SharedString::from(st.value.clone()),
                    false,
                    st.selected_range.clone(),
                    st.marked_range.clone(),
                    st.cursor_offset(),
                    focused,
                    st.scroll_x,
                )
            }
        };

        let text_color = if is_placeholder { t.subtle } else { t.ink };
        let run = TextRun {
            len: display.len(),
            font: Font {
                family: t.ui_font_family,
                features: FontFeatures::default(),
                fallbacks: None,
                weight: FontWeight::NORMAL,
                style: FontStyle::Normal,
            },
            color: text_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window
            .text_system()
            .shape_line(display, self.font_size, &[run], None);

        let cursor_raw_x: f32 = if is_placeholder {
            0.0
        } else {
            line.x_for_index(cursor_idx).into()
        };
        let box_w: f32 = bounds.size.width.into();
        let mut scroll_x = prev_scroll;
        if box_w > 8.0 {
            if cursor_raw_x - scroll_x > box_w - 4.0 {
                scroll_x = (cursor_raw_x - box_w + 8.0).max(0.0);
            } else if cursor_raw_x < scroll_x {
                scroll_x = (cursor_raw_x - 4.0).max(0.0);
            }
            let max_scroll = (f32::from(line.width) - box_w + 8.0).max(0.0);
            scroll_x = scroll_x.clamp(0.0, max_scroll);
        } else {
            scroll_x = 0.0;
        }

        let selection_quad = if !is_placeholder && !selected_range.is_empty() && is_focused {
            let sx = line.x_for_index(selected_range.start) - px(scroll_x);
            let ex = line.x_for_index(selected_range.end) - px(scroll_x);
            Some(fill(
                Bounds::from_corners(
                    point(bounds.left() + sx, bounds.top() + px(1.0)),
                    point(bounds.left() + ex, bounds.bottom() - px(1.0)),
                ),
                t.selection,
            ))
        } else {
            None
        };

        let marked_underline = if !is_placeholder
            && let Some(mr) = marked_range
            && mr.start < mr.end
        {
            let sx = line.x_for_index(mr.start) - px(scroll_x);
            let ex = line.x_for_index(mr.end) - px(scroll_x);
            Some(Bounds::from_corners(
                point(bounds.left() + sx, bounds.bottom() - px(2.0)),
                point(bounds.left() + ex, bounds.bottom() - px(1.0)),
            ))
        } else {
            None
        };

        InputTextPrepaint {
            line,
            cursor_x: px(cursor_raw_x - scroll_x),
            selection_quad,
            marked_underline,
            scroll_x,
            is_focused,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.state.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.state.clone()),
            cx,
        );

        let t = cx.theme().clone();
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if let Some(quad) = prepaint.selection_quad.take() {
                window.paint_quad(quad);
            }
            let origin = point(
                bounds.left() - px(prepaint.scroll_x),
                bounds.top() + px(2.0),
            );
            let line_h = bounds.size.height;
            let _ = prepaint
                .line
                .paint(origin, line_h, TextAlign::Left, None, window, cx);
            if let Some(ul) = prepaint.marked_underline {
                window.paint_quad(fill(ul, t.signal));
            }
            if prepaint.is_focused && prepaint.selection_quad.is_none() {
                let cx_pos = bounds.left() + prepaint.cursor_x;
                window.paint_quad(fill(
                    Bounds::new(
                        point(cx_pos, bounds.top() + px(2.0)),
                        size(px(1.5), (bounds.size.height - px(4.0)).max(px(10.0))),
                    ),
                    t.signal,
                ));
            }
        });

        self.state.update(cx, |st, _| {
            st.last_layout = Some(prepaint.line.clone());
            st.last_bounds = Some(bounds);
            st.scroll_x = prepaint.scroll_x;
        });
    }
}

/// Declarative single-line input element bound to an [`Entity<InputState>`].
#[derive(IntoElement)]
pub struct Input {
    state: Entity<InputState>,
    small: bool,
}

impl Input {
    pub fn new(state: &Entity<InputState>) -> Self {
        Self {
            state: state.clone(),
            small: false,
        }
    }

    pub fn small(mut self) -> Self {
        self.small = true;
        self
    }
}

impl RenderOnce for Input {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let t = cx.theme();
        let focus_handle = self.state.read(cx).focus_handle.clone();
        let focused = focus_handle.is_focused(window);
        let height = if self.small { px(26.0) } else { px(30.0) };
        let font_size = if self.small { px(12.5) } else { px(13.0) };

        let s_bs = self.state.clone();
        let s_del = self.state.clone();
        let s_l = self.state.clone();
        let s_r = self.state.clone();
        let s_sl = self.state.clone();
        let s_sr = self.state.clone();
        let s_sa = self.state.clone();
        let s_hm = self.state.clone();
        let s_en = self.state.clone();
        let s_cp = self.state.clone();
        let s_ct = self.state.clone();
        let s_ps = self.state.clone();
        let s_ent = self.state.clone();
        let s_sent = self.state.clone();
        let s_md = self.state.clone();
        let s_mm = self.state.clone();
        let s_mu = self.state.clone();

        div()
            .id(ElementId::Name(
                format!("glimpse-input-{:?}", self.state.entity_id()).into(),
            ))
            .key_context("Input")
            .track_focus(&focus_handle)
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .h(height)
            .px(px(8.0))
            .rounded(px(6.0))
            .bg(t.wash)
            .border_1()
            .border_color(if focused { t.signal } else { t.line_strong })
            .cursor(CursorStyle::IBeam)
            .overflow_hidden()
            .on_action(move |a: &Backspace, w, cx| {
                s_bs.update(cx, |s, cx| s.on_backspace(a, w, cx))
            })
            .on_action(move |a: &Delete, w, cx| s_del.update(cx, |s, cx| s.on_delete(a, w, cx)))
            .on_action(move |a: &Left, w, cx| s_l.update(cx, |s, cx| s.on_left(a, w, cx)))
            .on_action(move |a: &Right, w, cx| s_r.update(cx, |s, cx| s.on_right(a, w, cx)))
            .on_action(move |a: &SelectLeft, w, cx| {
                s_sl.update(cx, |s, cx| s.on_select_left(a, w, cx))
            })
            .on_action(move |a: &SelectRight, w, cx| {
                s_sr.update(cx, |s, cx| s.on_select_right(a, w, cx))
            })
            .on_action(move |a: &SelectAll, w, cx| {
                s_sa.update(cx, |s, cx| s.on_select_all(a, w, cx))
            })
            .on_action(move |a: &Home, w, cx| s_hm.update(cx, |s, cx| s.on_home(a, w, cx)))
            .on_action(move |a: &End, w, cx| s_en.update(cx, |s, cx| s.on_end(a, w, cx)))
            .on_action(move |a: &Copy, w, cx| s_cp.update(cx, |s, cx| s.on_copy(a, w, cx)))
            .on_action(move |a: &Cut, w, cx| s_ct.update(cx, |s, cx| s.on_cut(a, w, cx)))
            .on_action(move |a: &Paste, w, cx| s_ps.update(cx, |s, cx| s.on_paste(a, w, cx)))
            .on_action(move |a: &Enter, w, cx| s_ent.update(cx, |s, cx| s.on_enter(a, w, cx)))
            .on_action(move |a: &ShiftEnter, w, cx| {
                s_sent.update(cx, |s, cx| s.on_shift_enter(a, w, cx))
            })
            .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                cx.stop_propagation();
                s_md.update(cx, |s, cx| s.on_mouse_down(ev, w, cx));
            })
            .on_mouse_move(move |ev, w, cx| {
                s_mm.update(cx, |s, cx| s.on_mouse_move(ev, w, cx));
            })
            .on_mouse_up(MouseButton::Left, move |ev, w, cx| {
                s_mu.update(cx, |s, cx| s.on_mouse_up(ev, w, cx));
            })
            .child(InputTextElement {
                state: self.state,
                font_size,
            })
    }
}

pub(crate) fn init(cx: &mut App) {
    const CTX: Option<&str> = Some("Input");
    let mut bindings = vec![
        KeyBinding::new("backspace", Backspace, CTX),
        KeyBinding::new("delete", Delete, CTX),
        KeyBinding::new("left", Left, CTX),
        KeyBinding::new("right", Right, CTX),
        KeyBinding::new("shift-left", SelectLeft, CTX),
        KeyBinding::new("shift-right", SelectRight, CTX),
        KeyBinding::new("home", Home, CTX),
        KeyBinding::new("end", End, CTX),
        KeyBinding::new("enter", Enter, CTX),
        KeyBinding::new("shift-enter", ShiftEnter, CTX),
        KeyBinding::new("escape", Escape, CTX),
    ];

    #[cfg(target_os = "macos")]
    {
        bindings.push(KeyBinding::new("cmd-a", SelectAll, CTX));
        bindings.push(KeyBinding::new("cmd-c", Copy, CTX));
        bindings.push(KeyBinding::new("cmd-x", Cut, CTX));
        bindings.push(KeyBinding::new("cmd-v", Paste, CTX));
    }
    #[cfg(not(target_os = "macos"))]
    {
        bindings.push(KeyBinding::new("ctrl-a", SelectAll, CTX));
        bindings.push(KeyBinding::new("ctrl-c", Copy, CTX));
        bindings.push(KeyBinding::new("ctrl-x", Cut, CTX));
        bindings.push(KeyBinding::new("ctrl-v", Paste, CTX));
    }

    cx.bind_keys(bindings);
}
