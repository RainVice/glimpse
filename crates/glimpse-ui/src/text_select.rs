//! Lightweight window-scoped multi-block text selection system replacing `gpui-base::TextSelection`.
//!
//! Supports cross-line / cross-paragraph mouse drag selection, double-click word selection,
//! triple-click full-block selection, `Ctrl+A` select all, and `Ctrl+C` copy across any
//! element participating via [`TextSelectionHandle`].

use std::{
    collections::HashMap,
    ops::Range,
    sync::atomic::{AtomicU64, Ordering},
};

use gpui::*;

static NEXT_HANDLE_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
struct RegisteredRun {
    document_order: u64,
    text: SharedString,
    layout: TextLayout,
    bounds: Bounds<Pixels>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct SelectionEndpoint {
    document_order: u64,
    byte_index: usize,
}

#[derive(Default)]
struct WindowSelectionState {
    runs: HashMap<u64, RegisteredRun>,
    anchor: Option<SelectionEndpoint>,
    head: Option<SelectionEndpoint>,
    dragging: bool,
    select_all: bool,
}

impl WindowSelectionState {
    fn clear(&mut self) {
        self.anchor = None;
        self.head = None;
        self.dragging = false;
        self.select_all = false;
    }

    fn ordered_range(&self) -> Option<(SelectionEndpoint, SelectionEndpoint)> {
        let a = self.anchor?;
        let b = self.head?;
        if a == b {
            return None;
        }
        if a < b { Some((a, b)) } else { Some((b, a)) }
    }

    fn has_selection(&self) -> bool {
        self.select_all || self.ordered_range().is_some()
    }

    fn projected_range_for(&self, document_order: u64, text_len: usize) -> Option<Range<usize>> {
        if text_len == 0 {
            return None;
        }
        if self.select_all {
            return Some(0..text_len);
        }
        let (start, end) = self.ordered_range()?;
        if document_order < start.document_order || document_order > end.document_order {
            return None;
        }
        let lo = if document_order == start.document_order {
            start.byte_index.min(text_len)
        } else {
            0
        };
        let hi = if document_order == end.document_order {
            end.byte_index.min(text_len)
        } else {
            text_len
        };
        (lo < hi).then_some(lo..hi)
    }

    fn selected_text(&self) -> String {
        let mut runs: Vec<&RegisteredRun> = self.runs.values().collect();
        runs.sort_by_key(|r| r.document_order);
        let mut parts = Vec::new();
        for run in runs {
            if let Some(range) = self.projected_range_for(run.document_order, run.text.len()) {
                let s = &run.text.as_ref()[range];
                parts.push(s);
            }
        }
        parts.join("\n")
    }

    fn hit_test(&self, pos: Point<Pixels>) -> Option<SelectionEndpoint> {
        let mut best: Option<(f32, &RegisteredRun)> = None;
        for run in self.runs.values() {
            if run.bounds.contains(&pos) {
                best = Some((0.0, run));
                break;
            }
            let dy = if pos.y < run.bounds.top() {
                f32::from(run.bounds.top() - pos.y)
            } else if pos.y > run.bounds.bottom() {
                f32::from(pos.y - run.bounds.bottom())
            } else {
                0.0
            };
            let dx = if pos.x < run.bounds.left() {
                f32::from(run.bounds.left() - pos.x)
            } else if pos.x > run.bounds.right() {
                f32::from(pos.x - run.bounds.right())
            } else {
                0.0
            };
            let dist = dy * 1000.0 + dx;
            if best.is_none_or(|(d, _)| dist < d) {
                best = Some((dist, run));
            }
        }
        let (_, run) = best?;
        let idx = match run.layout.index_for_position(pos) {
            Ok(i) => i,
            Err(i) => i,
        }
        .min(run.text.len());
        Some(SelectionEndpoint {
            document_order: run.document_order,
            byte_index: clamp_char_boundary(run.text.as_ref(), idx),
        })
    }
}

#[derive(Default)]
struct TextSelectionStore {
    windows: HashMap<WindowId, WindowSelectionState>,
}

impl Global for TextSelectionStore {}

pub(crate) fn init(cx: &mut App) {
    if !cx.has_global::<TextSelectionStore>() {
        cx.set_global(TextSelectionStore::default());
    }
}

/// Window-wide text selection coordinator.
pub struct TextSelection;

impl TextSelection {
    pub fn has_selection(window: &Window, cx: &App) -> bool {
        let wid = window.window_handle().window_id();
        cx.try_global::<TextSelectionStore>()
            .and_then(|s| s.windows.get(&wid))
            .is_some_and(WindowSelectionState::has_selection)
    }

    pub fn selected_text(window: &Window, cx: &App) -> String {
        let wid = window.window_handle().window_id();
        cx.try_global::<TextSelectionStore>()
            .and_then(|s| s.windows.get(&wid))
            .map(WindowSelectionState::selected_text)
            .unwrap_or_default()
    }

    pub fn select_all(window: &mut Window, cx: &mut App) {
        let wid = window.window_handle().window_id();
        cx.update_default_global::<TextSelectionStore, _>(|store, _| {
            let ws = store.windows.entry(wid).or_default();
            ws.select_all = true;
            ws.dragging = false;
        });
        window.refresh();
    }

    pub fn clear(window: &mut Window, cx: &mut App) {
        let wid = window.window_handle().window_id();
        cx.update_default_global::<TextSelectionStore, _>(|store, _| {
            if let Some(ws) = store.windows.get_mut(&wid) {
                ws.clear();
                ws.runs.clear();
            }
        });
        window.refresh();
    }
}

/// Per-element handle connecting a selectable text node to [`TextSelection`].
#[derive(Clone)]
pub struct TextSelectionHandle {
    id: u64,
}

impl TextSelectionHandle {
    pub fn new(_initial_text: &str, _cx: &mut App) -> Self {
        Self {
            id: NEXT_HANDLE_ID.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// Returns a lightweight subscription handle kept for lifecycle ownership symmetry.
    pub fn refresh_window_on_change(&self, _window: &Window, _cx: &mut App) -> Subscription {
        Subscription::new(|| {})
    }

    pub fn register(&self, reg: TextSelectionRegistration, window: &mut Window, _cx: &mut App) {
        let wid = window.window_handle().window_id();
        let hitbox = reg.hitbox;
        let doc_order = reg.document_order;
        let handle_id = self.id;

        let hitbox_down = hitbox.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                return;
            }
            if !hitbox_down.is_hovered(window) {
                return;
            }
            cx.update_default_global::<TextSelectionStore, _>(|store, _| {
                let ws = store.windows.entry(wid).or_default();
                let Some(run) = ws.runs.get(&handle_id).cloned() else {
                    return;
                };
                let idx = match run.layout.index_for_position(event.position) {
                    Ok(i) => i,
                    Err(i) => i,
                }
                .min(run.text.len());
                let idx = clamp_char_boundary(run.text.as_ref(), idx);
                ws.select_all = false;

                if event.click_count >= 3 {
                    ws.anchor = Some(SelectionEndpoint {
                        document_order: doc_order,
                        byte_index: 0,
                    });
                    ws.head = Some(SelectionEndpoint {
                        document_order: doc_order,
                        byte_index: run.text.len(),
                    });
                    ws.dragging = false;
                } else if event.click_count == 2 {
                    let word = word_range_at(run.text.as_ref(), idx);
                    ws.anchor = Some(SelectionEndpoint {
                        document_order: doc_order,
                        byte_index: word.start,
                    });
                    ws.head = Some(SelectionEndpoint {
                        document_order: doc_order,
                        byte_index: word.end,
                    });
                    ws.dragging = false;
                } else if event.modifiers.shift && ws.anchor.is_some() {
                    ws.head = Some(SelectionEndpoint {
                        document_order: doc_order,
                        byte_index: idx,
                    });
                    ws.dragging = true;
                } else {
                    let ep = SelectionEndpoint {
                        document_order: doc_order,
                        byte_index: idx,
                    };
                    ws.anchor = Some(ep);
                    ws.head = Some(ep);
                    ws.dragging = true;
                }
            });
            window.refresh();
        });

        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let is_dragging = cx
                .try_global::<TextSelectionStore>()
                .and_then(|s| s.windows.get(&wid))
                .is_some_and(|ws| ws.dragging);
            if !is_dragging {
                return;
            }
            if event.pressed_button != Some(MouseButton::Left) {
                cx.update_default_global::<TextSelectionStore, _>(|store, _| {
                    if let Some(ws) = store.windows.get_mut(&wid) {
                        ws.dragging = false;
                    }
                });
                return;
            }
            if !hitbox.is_hovered(window) {
                return;
            }
            let changed = cx.update_default_global::<TextSelectionStore, _>(|store, _| {
                let Some(ws) = store.windows.get_mut(&wid) else {
                    return false;
                };
                if let Some(ep) = ws.hit_test(event.position)
                    && ws.head != Some(ep)
                {
                    ws.head = Some(ep);
                    return true;
                }
                false
            });
            if changed {
                window.refresh();
            }
        });

        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                return;
            }
            cx.update_default_global::<TextSelectionStore, _>(|store, _| {
                if let Some(ws) = store.windows.get_mut(&wid) {
                    ws.dragging = false;
                }
            });
        });
    }

    pub fn update_runs(&self, runs: &[TextSelectionRun], cx: &mut App) -> TextSelectionProjection {
        let mut out_ranges = Vec::with_capacity(runs.len());
        cx.update_default_global::<TextSelectionStore, _>(|store, _| {
            let single_window = store.windows.len() == 1;
            for run in runs {
                let mut matched = None;
                for ws in store.windows.values_mut() {
                    if ws.runs.contains_key(&self.id) || single_window {
                        ws.runs.insert(
                            self.id,
                            RegisteredRun {
                                document_order: run.document_order,
                                text: run.text.clone(),
                                layout: run.layout.clone(),
                                bounds: run.bounds,
                            },
                        );
                        matched = ws.projected_range_for(run.document_order, run.text.len());
                        break;
                    }
                }
                out_ranges.push(matched);
            }
        });
        TextSelectionProjection { ranges: out_ranges }
    }

    /// Updates runs explicitly scoped to `window` (preferred when window reference is available).
    pub fn update_runs_in_window(
        &self,
        runs: &[TextSelectionRun],
        window: &Window,
        cx: &mut App,
    ) -> TextSelectionProjection {
        let wid = window.window_handle().window_id();
        let mut out_ranges = Vec::with_capacity(runs.len());
        cx.update_default_global::<TextSelectionStore, _>(|store, _| {
            let ws = store.windows.entry(wid).or_default();
            for run in runs {
                ws.runs.insert(
                    self.id,
                    RegisteredRun {
                        document_order: run.document_order,
                        text: run.text.clone(),
                        layout: run.layout.clone(),
                        bounds: run.bounds,
                    },
                );
                out_ranges.push(ws.projected_range_for(run.document_order, run.text.len()));
            }
        });
        TextSelectionProjection { ranges: out_ranges }
    }
}

pub struct TextSelectionRegistration {
    hitbox: Hitbox,
    document_order: u64,
}

impl TextSelectionRegistration {
    pub fn new(hitbox: Hitbox, _bounds: Bounds<Pixels>) -> Self {
        Self {
            hitbox,
            document_order: 0,
        }
    }

    pub fn with_document_order(mut self, order: u64) -> Self {
        self.document_order = order;
        self
    }

    pub fn with_text_bounds(self, _bounds: Vec<Bounds<Pixels>>) -> Self {
        self
    }

    pub fn with_rendered_element(
        self,
        _handle: &TextSelectionHandle,
        window: &Window,
        cx: &mut App,
    ) -> Self {
        let wid = window.window_handle().window_id();
        cx.update_default_global::<TextSelectionStore, _>(|store, _| {
            store.windows.entry(wid).or_default();
        });
        self
    }
}

pub struct TextSelectionRun {
    text: SharedString,
    layout: TextLayout,
    bounds: Bounds<Pixels>,
    document_order: u64,
}

impl TextSelectionRun {
    pub fn new(text: SharedString, layout: TextLayout, bounds: Bounds<Pixels>) -> Self {
        Self {
            text,
            layout,
            bounds,
            document_order: 0,
        }
    }

    pub fn with_document_order(mut self, order: u64) -> Self {
        self.document_order = order;
        self
    }
}

pub struct TextSelectionProjection {
    ranges: Vec<Option<Range<usize>>>,
}

impl TextSelectionProjection {
    pub fn ranges(&self) -> &[Option<Range<usize>>] {
        &self.ranges
    }
}

fn clamp_char_boundary(s: &str, idx: usize) -> usize {
    let mut i = idx.min(s.len());
    while i > 0 && !s.is_char_boundary(i) {
        i -= 1;
    }
    i
}

fn word_range_at(s: &str, idx: usize) -> Range<usize> {
    if s.is_empty() {
        return 0..0;
    }
    let idx = clamp_char_boundary(s, idx);
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut start = idx;
    for (pos, ch) in s[..idx].char_indices().rev() {
        if is_word(ch) {
            start = pos;
        } else {
            break;
        }
    }
    let mut end = idx;
    for (rel, ch) in s[idx..].char_indices() {
        if is_word(ch) {
            end = idx + rel + ch.len_utf8();
        } else {
            break;
        }
    }
    if start == end && idx < s.len() {
        let next = s[idx..]
            .chars()
            .next()
            .map(|c| idx + c.len_utf8())
            .unwrap_or(idx);
        return idx..next;
    }
    start..end
}
