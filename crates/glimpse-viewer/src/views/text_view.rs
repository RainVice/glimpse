use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
};

use glimpse_core::{Strings, StyledSpan, format_bytes};
use gpui_kit::{
    base::{Scrollbar, TextSelectionHandle},
    component::ActiveTheme,
    *,
};

use super::{
    SearchMatcher, active_accent_colors, merge_search_highlights,
    viewport_highlight::{ViewportLang, highlight_viewport_slice},
};
use crate::selectable_text::SelectableText;

/// Default monospace preview font size (`px`), matching GPUI `text_sm` (14px).
pub const DEFAULT_TEXT_FONT_SIZE: f32 = 14.0;
pub const MIN_TEXT_FONT_SIZE: f32 = 10.0;
pub const MAX_TEXT_FONT_SIZE: f32 = 28.0;
pub const TEXT_FONT_ZOOM_STEP: f32 = 2.0;

/// Exact height of one source visual row at default 14px font size.
pub const TEXT_ROW_HEIGHT_PX: f32 = 21.0;
/// Top/bottom padding inside the code viewport (`py_2()`).
pub const TEXT_LIST_PAD_Y: f32 = 8.0;
/// Overscan rows kept above and below the visible viewport for butter-smooth fast scrolling.
pub const TEXT_VIRTUAL_OVERSCAN: usize = 16;
/// Horizontal column overscan kept left and right of the visible viewport in unwrapped mode.
pub const TEXT_HORIZONTAL_OVERSCAN_COLS: usize = 48;
/// Monospace column advance (`px`) at default 14px font size.
pub const MONO_CHAR_WIDTH_PX: f32 = 8.2;
/// Bounded pool size for virtualized line `TextSelectionHandle` reuse (strictly exceeds max
/// simultaneously visible + overscan rows even on tall 4K portrait displays).
pub const MAX_TEXT_SELECTION_POOL: usize = 192;

/// Returns `(row_height_px, mono_char_w_px, wrap_char_w_px)` scaled proportionally for `font_size`
/// so 2D virtualization, word-wrap, minimap tracking, and line jumps remain pixel-exact at all sizes.
pub fn text_layout_metrics(font_size: f32) -> (f32, f32, f32) {
    let fs = font_size.clamp(MIN_TEXT_FONT_SIZE, MAX_TEXT_FONT_SIZE);
    let ratio = fs / DEFAULT_TEXT_FONT_SIZE;
    let row_h = (TEXT_ROW_HEIGHT_PX * ratio).round().max(15.0);
    let mono_w = MONO_CHAR_WIDTH_PX * ratio;
    let wrap_w = 8.65 * ratio;
    (row_h, mono_w, wrap_w)
}

const MINIMAP_WIDTH_PX: f32 = 76.0;
const MINIMAP_PAD_X: f32 = 6.0;
const MINIMAP_PAD_Y: f32 = 6.0;
/// Natural per-line vertical pitch (2px bar + 1px gap) when the entire file fits inside the rail.
const MINIMAP_NATURAL_PITCH: f32 = 3.0;
/// Minimum vertical pitch per sampled bar row when compressing long files to fill the full rail.
const MINIMAP_MIN_BAR_PITCH: f32 = 2.0;
const MINIMAP_MIN_THUMB_H: f32 = 18.0;
/// Minimum rendered width of a single syntax-colored minimap bar segment.
/// Shared by both the remaining-width guard and the clamp lower bound so `min <= max` always holds.
const MINIMAP_MIN_SEG_W: f32 = 2.5;
const MINIMAP_SEG_GAP: f32 = 1.5;

/// Computes safe `(offset_x, width, color_rgb)` spans for syntax-colored minimap micro-bars
/// inside `[indent, max_bar_w]`, guaranteeing `f32::clamp` never violates `min <= max`.
fn compute_minimap_segment_spans(
    indent: f32,
    max_bar_w: f32,
    segs: &[(u16, u32)],
) -> Vec<(f32, f32, u32)> {
    if !indent.is_finite() || !max_bar_w.is_finite() || max_bar_w <= 0.0 {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(segs.len());
    let mut used = indent.max(0.0);
    for &(chars, color_rgb) in segs {
        let remaining = max_bar_w - used;
        if !remaining.is_finite() || remaining < MINIMAP_MIN_SEG_W {
            break;
        }
        let seg_w = (chars as f32 * 0.65).clamp(MINIMAP_MIN_SEG_W, remaining);
        out.push((used, seg_w, color_rgb));
        used += seg_w + MINIMAP_SEG_GAP;
    }
    out
}

/// Visual column advance of one character (tabs = 4, CJK/wide chars = 2, others = 1).
#[inline]
const fn char_visual_cols(ch: char) -> usize {
    match ch {
        '\t' => 4,
        c if c as u32 > 0x2E7F => 2,
        _ => 1,
    }
}

/// Computes visual column width of a line (tabs = 4, wide CJK/emoji chars = 2),
/// with an O(1) fast-path for tab-free ASCII lines (e.g. multi-MB minified JSON/JS).
fn visual_line_cols(text: &str) -> usize {
    if text.is_ascii() && !text.as_bytes().contains(&b'\t') {
        return text.len();
    }
    text.chars().map(char_visual_cols).sum()
}

/// Pure horizontal visible column window for 2D virtual scrolling in unwrapped mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HorizontalTextWindow {
    pub start_col: usize,
    pub end_col: usize,
}

impl HorizontalTextWindow {
    pub fn compute(
        max_cols: usize,
        scroll_x: f32,
        viewport_w: f32,
        gutter_w: f32,
        mono_char_w: f32,
    ) -> Self {
        if max_cols == 0 {
            return Self {
                start_col: 0,
                end_col: 0,
            };
        }
        let char_w = if mono_char_w.is_finite() && mono_char_w > 1.0 {
            mono_char_w
        } else {
            MONO_CHAR_WIDTH_PX
        };
        let vp_w = if viewport_w.is_finite() && viewport_w > 64.0 {
            viewport_w
        } else {
            920.0
        };
        let code_origin_x = gutter_w + 24.0;
        let code_scroll_x = if scroll_x.is_finite() {
            (scroll_x - code_origin_x).max(0.0)
        } else {
            0.0
        };
        let first_col = ((code_scroll_x / char_w).floor() as usize).min(max_cols);
        let visible_cols = ((vp_w / char_w).ceil() as usize).max(48);
        let start_col = first_col
            .saturating_sub(TEXT_HORIZONTAL_OVERSCAN_COLS)
            .min(max_cols);
        let end_col = first_col
            .saturating_add(visible_cols)
            .saturating_add(TEXT_HORIZONTAL_OVERSCAN_COLS)
            .min(max_cols);
        Self { start_col, end_col }
    }
}

/// Extracts the exact UTF-8 byte range of `text` overlapping visual columns `[start_col..end_col)`
/// together with the actual starting visual column of the returned slice.
///
/// Uses an O(1) slice fast-path for tab-free ASCII lines so even 2,000,000-character minified
/// JSON lines slice in nanoseconds without touching off-screen bytes.
fn slice_line_by_visual_cols(
    text: &str,
    start_col: usize,
    end_col: usize,
) -> (Range<usize>, usize) {
    if text.is_empty() || start_col >= end_col {
        return (0..0, start_col);
    }
    if text.is_ascii() && !text.as_bytes().contains(&b'\t') {
        let s = start_col.min(text.len());
        let e = end_col.min(text.len());
        return (s..e, s);
    }

    let mut col = 0usize;
    let mut byte_start: Option<usize> = None;
    let mut actual_start_col = start_col;
    let mut byte_end = text.len();

    for (idx, ch) in text.char_indices() {
        let cw = char_visual_cols(ch);
        let next_col = col + cw;
        if byte_start.is_none() && next_col > start_col {
            byte_start = Some(idx);
            actual_start_col = col;
        }
        if col >= end_col {
            byte_end = idx;
            break;
        }
        col = next_col;
    }

    match byte_start {
        Some(s) if s <= byte_end => (s..byte_end, actual_start_col),
        _ => (0..0, col),
    }
}

fn leading_whitespace_cols(text: &str) -> usize {
    let mut cols = 0usize;
    for ch in text.chars() {
        match ch {
            ' ' => cols += 1,
            '\t' => cols += 4,
            _ => break,
        }
    }
    cols
}

/// Splits a logical line into UTF-8 char-boundary byte ranges that each fit within `wrap_cols`
/// visual columns, preferring word/punctuation boundaries near the right edge.
fn wrap_line_byte_ranges(text: &str, wrap_cols: usize) -> Vec<Range<usize>> {
    let wrap_cols = wrap_cols.max(8);
    if text.is_empty() {
        return std::iter::once(0..0).collect();
    }

    let mut out = Vec::new();
    let mut seg_start = 0usize;

    while seg_start < text.len() {
        let mut cols = 0usize;
        let mut last_break: Option<(usize, usize)> = None;
        let mut split_end = text.len();

        for (rel_idx, ch) in text[seg_start..].char_indices() {
            let abs_idx = seg_start + rel_idx;
            let ch_end = abs_idx + ch.len_utf8();
            let cw = char_visual_cols(ch);

            if cols > 0 && cols + cw > wrap_cols {
                if let Some((brk_byte, brk_cols)) = last_break
                    && brk_cols.saturating_mul(100) >= wrap_cols.saturating_mul(65)
                    && brk_byte > seg_start
                {
                    split_end = brk_byte;
                } else {
                    split_end = abs_idx;
                }
                break;
            }

            cols += cw;
            if matches!(
                ch,
                ' ' | '\t' | ',' | ';' | ')' | ']' | '}' | '/' | '\\' | '-'
            ) {
                last_break = Some((ch_end, cols));
            }
        }

        // Defensive progress guard in case a single wide char exceeds `wrap_cols`.
        if split_end <= seg_start {
            let first_len = text[seg_start..].chars().next().map_or(1, char::len_utf8);
            split_end = (seg_start + first_len).min(text.len());
        }

        out.push(seg_start..split_end);
        seg_start = split_end;
    }

    out
}

/// Clips and rebases sorted byte-range highlights to a single wrapped visual slice in O(log H + K).
fn slice_highlights_for_segment(
    highlights: &[(Range<usize>, HighlightStyle)],
    seg: &Range<usize>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if highlights.is_empty() || seg.is_empty() {
        return Vec::new();
    }
    let first = highlights.partition_point(|(r, _)| r.end <= seg.start);
    let mut out = Vec::new();
    for (r, style) in &highlights[first..] {
        if r.start >= seg.end {
            break;
        }
        let s = r.start.max(seg.start) - seg.start;
        let e = r.end.min(seg.end) - seg.start;
        if s < e {
            out.push((s..e, *style));
        }
    }
    out
}

/// Clips and rebases sorted search match byte ranges to a single wrapped visual slice.
fn slice_matches_for_segment(matches: &[Range<usize>], seg: &Range<usize>) -> Vec<Range<usize>> {
    if matches.is_empty() || seg.is_empty() {
        return Vec::new();
    }
    let first = matches.partition_point(|r| r.end <= seg.start);
    let mut out = Vec::new();
    for r in &matches[first..] {
        if r.start >= seg.end {
            break;
        }
        let s = r.start.max(seg.start) - seg.start;
        let e = r.end.min(seg.end) - seg.start;
        if s < e {
            out.push(s..e);
        }
    }
    out
}

/// Compact minimap metadata for one visual row, shared via `Rc` with the GPU minimap canvas
/// so every paint frame incurs zero allocations.
pub struct MinimapRow {
    pub indent_cols: u16,
    pub cols: u16,
    pub has_match: bool,
    pub segs: Vec<(u16, u32)>,
}

/// Pure, DPI-independent geometry mapping between the code viewport's live `ScrollHandle`
/// and the GPU-painted minimap rail.
#[derive(Debug, Clone, Copy)]
pub struct MinimapGeometry {
    pub content_top: f32,
    pub content_h: f32,
    pub slot_count: usize,
    pub slot_pitch: f32,
    pub bar_h: f32,
    pub thumb_top: f32,
    pub thumb_h: f32,
    pub travel: f32,
    pub scrollable: bool,
}

impl MinimapGeometry {
    pub fn compute(
        rail_top: f32,
        rail_h: f32,
        total_lines: usize,
        vp_h: f32,
        max_off: f32,
        cur_off: f32,
    ) -> Self {
        let rail_h = rail_h.max(1.0);
        let content_top = rail_top + MINIMAP_PAD_Y;
        let avail_h = (rail_h - MINIMAP_PAD_Y * 2.0).max(1.0);
        let natural_h = total_lines as f32 * MINIMAP_NATURAL_PITCH;
        let content_h = natural_h.min(avail_h).max(1.0);

        let (slot_count, slot_pitch, bar_h) = if total_lines == 0 {
            (0, MINIMAP_NATURAL_PITCH, 2.0)
        } else if natural_h <= avail_h {
            (total_lines, MINIMAP_NATURAL_PITCH, 2.0)
        } else {
            let slots = ((avail_h / MINIMAP_MIN_BAR_PITCH).floor() as usize).clamp(1, total_lines);
            let pitch = content_h / slots as f32;
            let bh = (pitch - 0.8).clamp(1.0, 2.0);
            (slots, pitch, bh)
        };

        let scrollable = max_off > 0.5 && vp_h > 0.5;
        let (thumb_h, thumb_top, travel) = if !scrollable {
            (
                content_h.max(MINIMAP_MIN_THUMB_H.min(avail_h)),
                content_top,
                0.0,
            )
        } else {
            let doc_h = vp_h + max_off;
            let visible_ratio = (vp_h / doc_h).clamp(0.0, 1.0);
            let min_thumb = MINIMAP_MIN_THUMB_H.min(content_h);
            let th = (content_h * visible_ratio).clamp(min_thumb, content_h);
            let tr = (content_h - th).max(0.0);
            let scroll_ratio = (cur_off.clamp(0.0, max_off) / max_off).clamp(0.0, 1.0);
            (th, content_top + scroll_ratio * tr, tr)
        };

        Self {
            content_top,
            content_h,
            slot_count,
            slot_pitch,
            bar_h,
            thumb_top,
            thumb_h,
            travel,
            scrollable,
        }
    }

    pub fn contains_thumb_y(&self, pointer_y: f32) -> bool {
        pointer_y >= self.thumb_top && pointer_y <= self.thumb_top + self.thumb_h
    }

    pub fn ratio_for_pointer_y(&self, pointer_y: f32, grab_offset_y: f32) -> f32 {
        if self.travel <= 0.5 {
            return 0.0;
        }
        ((pointer_y - grab_offset_y - self.content_top) / self.travel).clamp(0.0, 1.0)
    }
}

/// Pre-parsed display line cached across scroll frames so 60–120fps virtualized scrolling never
/// re-allocates `String`s, `HighlightStyle` vectors, or re-runs search regexes.
pub struct PreparedLine {
    pub plain: String,
    pub highlights: Vec<(Range<usize>, HighlightStyle)>,
    pub matches: Vec<Range<usize>>,
}

/// One fixed-height (`TEXT_ROW_HEIGHT_PX`) visual line slice produced by pre-wrapping logical
/// lines for the current viewport column width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedVisualRow {
    pub logical_line: usize,
    pub is_first_segment: bool,
    pub byte_range: Range<usize>,
}

/// Cached fixed-height visual row layout for word-wrap mode, rebuilt ONLY when `wrap_cols`
/// changes (window resize) or the active document/search changes.
struct WrappedTextCache {
    wrap_cols: usize,
    rows: Vec<WrappedVisualRow>,
    logical_to_visual: Vec<usize>,
    minimap_rows: Rc<Vec<MinimapRow>>,
}

/// Pure virtualized visible line window + spacer geometry for `render_text_view`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VirtualTextWindow {
    pub start_idx: usize,
    pub end_idx: usize,
    pub top_spacer_h: f32,
    pub bottom_spacer_h: f32,
}

impl VirtualTextWindow {
    /// Exact O(1) visible range calculation for fixed-height visual rows (used in both unwrapped
    /// and pre-wrapped modes so total scrollable height is strictly constant with zero thumb jump).
    pub fn compute_fixed(
        total_rows: usize,
        scroll_y: f32,
        viewport_h: f32,
        row_height: f32,
    ) -> Self {
        if total_rows == 0 {
            return Self {
                start_idx: 0,
                end_idx: 0,
                top_spacer_h: 0.0,
                bottom_spacer_h: 0.0,
            };
        }
        let rh = if row_height.is_finite() && row_height > 4.0 {
            row_height
        } else {
            TEXT_ROW_HEIGHT_PX
        };
        let vp_h = if viewport_h.is_finite() && viewport_h > 1.0 {
            viewport_h
        } else {
            720.0
        };
        let scroll = if scroll_y.is_finite() {
            (scroll_y - TEXT_LIST_PAD_Y).max(0.0)
        } else {
            0.0
        };
        let first_visible = ((scroll / rh).floor() as usize).min(total_rows);
        let visible_count = ((vp_h / rh).ceil() as usize).max(1);
        let start_idx = first_visible
            .saturating_sub(TEXT_VIRTUAL_OVERSCAN)
            .min(total_rows);
        let end_idx = first_visible
            .saturating_add(visible_count)
            .saturating_add(TEXT_VIRTUAL_OVERSCAN)
            .min(total_rows);
        let top_spacer_h = start_idx as f32 * rh;
        let bottom_spacer_h = total_rows.saturating_sub(end_idx) as f32 * rh;
        Self {
            start_idx,
            end_idx,
            top_spacer_h,
            bottom_spacer_h,
        }
    }
}

/// Cached text/source representation rebuilt only when the active document or search query changes.
pub struct PreparedTextView {
    pub lines: Vec<PreparedLine>,
    pub minimap_rows: Rc<Vec<MinimapRow>>,
    pub max_cols: usize,
    pub match_count: usize,
    wrapped_cache: RefCell<Option<WrappedTextCache>>,
}

impl PreparedTextView {
    pub fn line_count(&self) -> usize {
        self.lines.len().max(1)
    }

    pub fn build(
        content: &str,
        highlighted_lines: Option<&[Vec<StyledSpan>]>,
        search: &SearchMatcher,
    ) -> Self {
        let mut lines = Vec::new();
        let mut minimap_rows = Vec::new();
        let mut max_cols = 40usize;
        let mut match_count = 0usize;

        // ALWAYS iterate ALL lines of `content` — syntax highlighting cap MUST NEVER silently
        // truncate lines beyond `highlighted_lines.len()`; remaining lines and oversized lines
        // highlight on demand for the currently visible viewport slice.
        for (idx, raw_line) in content.lines().enumerate() {
            let (plain, highlights, segs) = if let Some(spans) =
                highlighted_lines.and_then(|hl| hl.get(idx))
                && !spans.is_empty()
            {
                let mut plain = String::new();
                let mut highlights = Vec::new();
                let mut segs = Vec::new();
                for span in spans {
                    let start = plain.len();
                    plain.push_str(&span.text);
                    let end = plain.len();
                    if start < end {
                        highlights.push((
                            start..end,
                            HighlightStyle {
                                color: Some(Hsla::from(rgb(span.rgb))),
                                ..Default::default()
                            },
                        ));
                        let trimmed = span.text.trim();
                        if !trimmed.is_empty() && segs.len() < 4 {
                            segs.push((trimmed.chars().take(512).count() as u16, span.rgb));
                        }
                    }
                }
                (plain, highlights, segs)
            } else {
                let trimmed_len = raw_line.trim().chars().take(512).count() as u16;
                let segs = if trimmed_len > 0 {
                    vec![(trimmed_len, 0x6B7280)]
                } else {
                    Vec::new()
                };
                (raw_line.to_string(), Vec::new(), segs)
            };

            let matches = search.find_ranges(&plain);
            let has_match = !matches.is_empty();
            if has_match {
                match_count += 1;
            }
            let cols = visual_line_cols(&plain);
            if cols > max_cols {
                max_cols = cols;
            }
            let indent_cols = leading_whitespace_cols(&plain);
            minimap_rows.push(MinimapRow {
                indent_cols: indent_cols.min(u16::MAX as usize) as u16,
                cols: cols.min(u16::MAX as usize) as u16,
                has_match,
                segs,
            });
            lines.push(PreparedLine {
                plain,
                highlights,
                matches,
            });
        }

        Self {
            lines,
            minimap_rows: Rc::new(minimap_rows),
            max_cols,
            match_count,
            wrapped_cache: RefCell::new(None),
        }
    }

    /// Rebuilds the cached fixed-height visual row table if `wrap_cols` changed.
    fn ensure_wrapped(&self, wrap_cols: usize) {
        if self
            .wrapped_cache
            .borrow()
            .as_ref()
            .is_some_and(|c| c.wrap_cols == wrap_cols)
        {
            return;
        }

        let mut rows = Vec::with_capacity(self.lines.len());
        let mut logical_to_visual = Vec::with_capacity(self.lines.len());
        let mut minimap_rows = Vec::with_capacity(self.lines.len());

        for (logical_idx, line) in self.lines.iter().enumerate() {
            logical_to_visual.push(rows.len());
            let base_mm = self.minimap_rows.get(logical_idx);
            let segs = wrap_line_byte_ranges(&line.plain, wrap_cols);
            for (seg_idx, byte_range) in segs.into_iter().enumerate() {
                let slice = &line.plain[byte_range.clone()];
                let seg_cols = visual_line_cols(slice).min(u16::MAX as usize) as u16;
                let indent_cols = if seg_idx == 0 {
                    leading_whitespace_cols(slice).min(u16::MAX as usize) as u16
                } else {
                    0
                };
                let has_match = !slice_matches_for_segment(&line.matches, &byte_range).is_empty();
                let mm_segs = if seg_idx == 0 {
                    base_mm.map(|r| r.segs.clone()).unwrap_or_default()
                } else if seg_cols > 0 {
                    let accent_rgb = base_mm
                        .and_then(|r| r.segs.last().map(|(_, rgb)| *rgb))
                        .unwrap_or(0x6B7280);
                    vec![(seg_cols, accent_rgb)]
                } else {
                    Vec::new()
                };
                minimap_rows.push(MinimapRow {
                    indent_cols,
                    cols: seg_cols,
                    has_match,
                    segs: mm_segs,
                });
                rows.push(WrappedVisualRow {
                    logical_line: logical_idx,
                    is_first_segment: seg_idx == 0,
                    byte_range,
                });
            }
        }

        *self.wrapped_cache.borrow_mut() = Some(WrappedTextCache {
            wrap_cols,
            rows,
            logical_to_visual,
            minimap_rows: Rc::new(minimap_rows),
        });
    }

    /// Returns the exact first visual row index for `logical_line` in word-wrap mode (when cached).
    pub fn visual_row_for_logical_line(&self, logical_line: usize) -> Option<usize> {
        self.wrapped_cache
            .borrow()
            .as_ref()
            .and_then(|c| c.logical_to_visual.get(logical_line).copied())
    }
}

pub type TextClickHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
pub type TextZoomHandler = Box<dyn Fn(i8, &mut Window, &mut App) + 'static>;

pub struct TextViewProps<'a> {
    pub content: &'a str,
    pub encoding: &'a str,
    pub language_hint: Option<&'a str>,
    pub highlighted_lines: Option<&'a [Vec<StyledSpan>]>,
    pub prepared: Option<&'a PreparedTextView>,
    pub truncated: bool,
    pub total_bytes: u64,
    pub format_active: bool,
    pub formatting_in_progress: bool,
    pub is_minified: bool,
    pub can_format: bool,
    pub font_size: f32,
    pub highlighted_jump_line: Option<usize>,
    pub search: &'a SearchMatcher,
    pub active_match_line: Option<usize>,
    pub word_wrap: bool,
    pub show_minimap: bool,
    pub scroll_handle: &'a ScrollHandle,
    pub selection_handles: &'a [TextSelectionHandle],
    pub minimap_drag_grab_y: &'a Rc<Cell<Option<f32>>>,
    pub on_toggle_format: Option<TextClickHandler>,
    pub on_open_goto_line: Option<TextClickHandler>,
    pub on_text_zoom: Option<TextZoomHandler>,
    pub strings: &'a Strings,
}

/// Renders a bug-free, truly 2D-virtualized, selectable, syntax-highlighted text/code view with:
/// - Exact fixed-height windowed virtual scrolling in BOTH unwrapped and word-wrap modes (renders
///   only visible rows + overscan + exact top/bottom spacers, guaranteeing 0.0px scroll height
///   drift and rock-steady minimap tracking even on 16,000-char wrapped JSON lines)
/// - Horizontal column virtualization in unwrapped mode so multi-MB single-line minified JSON/JS
///   never hands millions of glyphs to DirectWrite/CoreText
/// - On-demand O(visible_chars) viewport syntax highlighting for lines beyond the `syntect` line
///   cap AND for visible slices of oversized minified lines (`> 8 KiB`)
/// - Proportional font-size zooming (`10px..=28px`), Go-to-Line indicator, and clickable status pills
/// - Optional VS Code-style GPU-painted Code Minimap synchronized directly to live current-frame
///   `ScrollHandle` bounds & offset (zero flex pixel-rounding drift, zero 1-frame lag, full-window drag)
pub fn render_text_view(props: TextViewProps<'_>, cx: &App) -> AnyElement {
    let TextViewProps {
        content,
        encoding,
        language_hint,
        highlighted_lines,
        prepared: cached_prepared,
        truncated,
        total_bytes,
        format_active,
        formatting_in_progress,
        is_minified,
        can_format,
        font_size,
        highlighted_jump_line,
        search,
        active_match_line,
        word_wrap,
        show_minimap,
        scroll_handle,
        selection_handles,
        minimap_drag_grab_y,
        on_toggle_format,
        on_open_goto_line,
        on_text_zoom,
        strings,
    } = props;

    let fs = font_size.clamp(MIN_TEXT_FONT_SIZE, MAX_TEXT_FONT_SIZE);
    let (row_height_px, mono_char_w_px, wrap_char_w_px) = text_layout_metrics(fs);
    let viewport_lang = ViewportLang::from_hint(language_hint);

    let mono_font = cx.theme().mono_font_family.clone();
    let gutter_fg = cx.theme().muted_foreground.opacity(0.55);
    let gutter_border = cx.theme().border.opacity(0.28);
    let note_muted = cx.theme().muted_foreground;
    let (accent_base, accent_fg, accent_bg) = active_accent_colors(cx);
    let jump_row_bg = accent_base.opacity(0.14);
    let row_match_bg = Hsla::from(rgb(0xF59E0B)).opacity(0.10);
    let active_row_bg = Hsla::from(rgb(0xF97316)).opacity(0.18);
    let span_match_bg = Hsla::from(rgb(0xF59E0B)).opacity(0.32);
    let active_span_bg = Hsla::from(rgb(0xF97316)).opacity(0.50);
    let fg_default = cx.theme().foreground;
    let border = cx.theme().border.opacity(0.35);

    let fallback_prepared;
    let view = match cached_prepared {
        Some(cached) => cached,
        None => {
            fallback_prepared = PreparedTextView::build(content, highlighted_lines, search);
            &fallback_prepared
        }
    };

    let prepared = &view.lines;
    let max_cols = view.max_cols;
    let match_count = view.match_count;
    let total_lines = prepared.len();
    let gutter_w = if total_lines >= 10_000 {
        56.0
    } else if total_lines >= 1_000 {
        48.0
    } else {
        42.0
    };
    let exact_content_width = (max_cols as f32 * mono_char_w_px + gutter_w + 46.0).max(320.0);

    let cur_scroll_x: f32 = (-scroll_handle.offset().x).into();
    let cur_scroll_y: f32 = (-scroll_handle.offset().y).into();
    let vp_bounds = scroll_handle.bounds();
    let vp_h: f32 = vp_bounds.size.height.into();
    let vp_w: f32 = vp_bounds.size.width.into();

    let mut rows = div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .py(px(TEXT_LIST_PAD_Y))
        .font_family(mono_font)
        .text_size(px(fs))
        .text_color(fg_default)
        .gap_0();

    rows = if word_wrap {
        rows.w_full()
    } else {
        rows.w(px(exact_content_width)).min_w_full()
    };

    let pool_len = selection_handles.len();
    let active_minimap_rows: Rc<Vec<MinimapRow>>;

    if word_wrap {
        let effective_vp_w = if vp_w.is_finite() && vp_w > 120.0 {
            vp_w
        } else {
            860.0
        };
        // Subtract gutter + gap (12px) + px_3*2 (24px) + scrollbar breathing room (20px).
        let avail_code_w = (effective_vp_w - gutter_w - 56.0).max(140.0);
        let wrap_cols = ((avail_code_w / wrap_char_w_px).floor() as usize).max(16);
        view.ensure_wrapped(wrap_cols);

        let wrapped_ref = view.wrapped_cache.borrow();
        let wrapped = wrapped_ref.as_ref().expect("wrapped cache populated");
        active_minimap_rows = Rc::clone(&wrapped.minimap_rows);

        let vwin =
            VirtualTextWindow::compute_fixed(wrapped.rows.len(), cur_scroll_y, vp_h, row_height_px);
        if vwin.top_spacer_h > 0.5 {
            rows = rows.child(div().w_full().h(px(vwin.top_spacer_h)).flex_shrink_0());
        }

        for visual_idx in vwin.start_idx..vwin.end_idx {
            let vrow = &wrapped.rows[visual_idx];
            let logical_idx = vrow.logical_line;
            let line = &prepared[logical_idx];
            let seg_matches = slice_matches_for_segment(&line.matches, &vrow.byte_range);
            let is_match = !seg_matches.is_empty();
            let is_active = active_match_line == Some(logical_idx) && !line.matches.is_empty();
            let is_jump = highlighted_jump_line == Some(logical_idx);

            let mut line_el = div()
                .flex()
                .flex_row()
                .w_full()
                .h(px(row_height_px))
                .items_center()
                .flex_shrink_0()
                .px_3()
                .gap_3();
            if is_active {
                line_el = line_el.bg(active_row_bg);
            } else if is_match {
                line_el = line_el.bg(row_match_bg);
            } else if is_jump {
                line_el = line_el.bg(jump_row_bg);
            }

            let gutter_label = if vrow.is_first_segment {
                format!("{}", logical_idx + 1)
            } else {
                String::new()
            };
            let gutter = div()
                .w(px(gutter_w))
                .pr_2()
                .flex_shrink_0()
                .border_r_1()
                .border_color(if is_active {
                    Hsla::from(rgb(0xF97316))
                } else if is_jump {
                    accent_base
                } else {
                    gutter_border
                })
                .text_right()
                .text_xs()
                .text_color(if is_active {
                    Hsla::from(rgb(0xEA580C))
                } else if is_jump {
                    accent_fg
                } else {
                    gutter_fg
                })
                .child(gutter_label);

            let seg_text = &line.plain[vrow.byte_range.clone()];
            let display_text = if seg_text.is_empty() {
                " ".to_string()
            } else {
                seg_text.to_string()
            };

            let seg_highlights = if !line.highlights.is_empty() {
                slice_highlights_for_segment(&line.highlights, &vrow.byte_range)
            } else if let Some(vlang) = viewport_lang {
                highlight_viewport_slice(&line.plain, vrow.byte_range.clone(), vlang)
            } else {
                Vec::new()
            };
            let merged_highlights = if is_match {
                merge_search_highlights(
                    seg_highlights,
                    &seg_matches,
                    if is_active {
                        active_span_bg
                    } else {
                        span_match_bg
                    },
                )
            } else {
                seg_highlights
            };

            let text_el: AnyElement = if pool_len > 0 {
                let handle = &selection_handles[visual_idx % pool_len];
                SelectableText::new(
                    handle.clone(),
                    display_text,
                    merged_highlights,
                    visual_idx as u64,
                )
                .into_any_element()
            } else if merged_highlights.is_empty() {
                div().child(display_text).into_any_element()
            } else {
                StyledText::new(display_text)
                    .with_highlights(merged_highlights)
                    .into_any_element()
            };

            let code_cell = div()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .child(text_el);

            rows = rows.child(line_el.child(gutter).child(code_cell));
        }

        if vwin.bottom_spacer_h > 0.5 {
            rows = rows.child(div().w_full().h(px(vwin.bottom_spacer_h)).flex_shrink_0());
        }
    } else {
        active_minimap_rows = Rc::clone(&view.minimap_rows);
        let vwin = VirtualTextWindow::compute_fixed(total_lines, cur_scroll_y, vp_h, row_height_px);
        let hwin =
            HorizontalTextWindow::compute(max_cols, cur_scroll_x, vp_w, gutter_w, mono_char_w_px);
        if vwin.top_spacer_h > 0.5 {
            rows = rows.child(div().w_full().h(px(vwin.top_spacer_h)).flex_shrink_0());
        }

        for idx in vwin.start_idx..vwin.end_idx {
            let line = &prepared[idx];
            let is_match = !line.matches.is_empty();
            let is_active = active_match_line == Some(idx) && is_match;
            let is_jump = highlighted_jump_line == Some(idx);
            let mut line_el = div()
                .flex()
                .flex_row()
                .w_full()
                .h(px(row_height_px))
                .items_center()
                .flex_shrink_0()
                .px_3()
                .gap_3();
            if is_active {
                line_el = line_el.bg(active_row_bg);
            } else if is_match {
                line_el = line_el.bg(row_match_bg);
            } else if is_jump {
                line_el = line_el.bg(jump_row_bg);
            }

            let gutter = div()
                .w(px(gutter_w))
                .pr_2()
                .flex_shrink_0()
                .border_r_1()
                .border_color(if is_active {
                    Hsla::from(rgb(0xF97316))
                } else if is_jump {
                    accent_base
                } else {
                    gutter_border
                })
                .text_right()
                .text_xs()
                .text_color(if is_active {
                    Hsla::from(rgb(0xEA580C))
                } else if is_jump {
                    accent_fg
                } else {
                    gutter_fg
                })
                .child(format!("{}", idx + 1));

            let needs_h_slice = hwin.start_col > 0 || line.plain.len() > hwin.end_col;
            let (display_text, merged_highlights, left_spacer_px) = if needs_h_slice {
                let (seg_range, actual_start_col) =
                    slice_line_by_visual_cols(&line.plain, hwin.start_col, hwin.end_col);
                let seg_str = &line.plain[seg_range.clone()];
                let display = if seg_str.is_empty() {
                    " ".to_string()
                } else {
                    seg_str.to_string()
                };
                let seg_hl = if !line.highlights.is_empty() {
                    slice_highlights_for_segment(&line.highlights, &seg_range)
                } else if let Some(vlang) = viewport_lang {
                    highlight_viewport_slice(&line.plain, seg_range.clone(), vlang)
                } else {
                    Vec::new()
                };
                let seg_matches = slice_matches_for_segment(&line.matches, &seg_range);
                let merged = if !seg_matches.is_empty() {
                    merge_search_highlights(
                        seg_hl,
                        &seg_matches,
                        if is_active {
                            active_span_bg
                        } else {
                            span_match_bg
                        },
                    )
                } else {
                    seg_hl
                };
                (display, merged, actual_start_col as f32 * mono_char_w_px)
            } else {
                let display = if line.plain.is_empty() {
                    " ".to_string()
                } else {
                    line.plain.clone()
                };
                let base_hl = if !line.highlights.is_empty() {
                    line.highlights.clone()
                } else if let Some(vlang) = viewport_lang {
                    highlight_viewport_slice(&line.plain, 0..line.plain.len(), vlang)
                } else {
                    Vec::new()
                };
                let merged = if is_match {
                    merge_search_highlights(
                        base_hl,
                        &line.matches,
                        if is_active {
                            active_span_bg
                        } else {
                            span_match_bg
                        },
                    )
                } else {
                    base_hl
                };
                (display, merged, 0.0)
            };

            let text_el: AnyElement = if pool_len > 0 {
                let handle = &selection_handles[idx % pool_len];
                SelectableText::new(handle.clone(), display_text, merged_highlights, idx as u64)
                    .into_any_element()
            } else if merged_highlights.is_empty() {
                div().child(display_text).into_any_element()
            } else {
                StyledText::new(display_text)
                    .with_highlights(merged_highlights)
                    .into_any_element()
            };

            let mut code_cell = div()
                .flex()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w(px(0.0))
                .whitespace_nowrap();
            if left_spacer_px > 0.5 {
                code_cell = code_cell.child(div().w(px(left_spacer_px)).flex_shrink_0());
            }
            code_cell = code_cell.child(text_el);

            rows = rows.child(line_el.child(gutter).child(code_cell));
        }

        if vwin.bottom_spacer_h > 0.5 {
            rows = rows.child(div().w_full().h(px(vwin.bottom_spacer_h)).flex_shrink_0());
        }
    }

    // Native GPUI scrollable viewport — guarantees reliable vertical wheel scroll & accurate 2D scrollbars!
    let mut viewport = div()
        .id("text-preview-viewport")
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .track_scroll(scroll_handle);

    viewport = if word_wrap {
        viewport.overflow_y_scroll()
    } else {
        viewport.overflow_scroll()
    };

    let mut scroll_layer = div()
        .relative()
        .flex()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .overflow_hidden()
        .child(viewport.child(rows))
        .child(Scrollbar::vertical(scroll_handle));

    if !word_wrap {
        scroll_layer = scroll_layer.child(Scrollbar::horizontal(scroll_handle));
    }

    // Optional VS Code-style Code Minimap rail painted in a single GPU canvas.
    // Because `paint()` executes AFTER `viewport.prepaint()` on the SAME frame, the minimap
    // always reads live current-frame `bounds`, `max_offset`, and clamped `offset` with zero lag.
    let mut workspace_row = div()
        .flex()
        .flex_row()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .child(scroll_layer);

    if show_minimap && !active_minimap_rows.is_empty() {
        let minimap_rows = active_minimap_rows;
        let handle_for_paint = scroll_handle.clone();
        let drag_state = Rc::clone(minimap_drag_grab_y);
        let (accent_base, _, _) = super::active_accent_colors(cx);
        let muted_bar_bg = cx.theme().muted_foreground.opacity(0.28);
        let match_strip_bg = Hsla::from(rgb(0xF59E0B)).opacity(0.42);

        let minimap_canvas = canvas(
            move |bounds, window, _cx| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |bounds, hitbox, window, cx| {
                if let Err(err) =
                    crate::crash_guard::run_error_boundary("glimpse-viewer::minimap", None, || {
                        let row_count = minimap_rows.len();
                        let rail_left: f32 = bounds.origin.x.into();
                        let rail_top: f32 = bounds.origin.y.into();
                        let rail_w: f32 = bounds.size.width.into();
                        let rail_h: f32 = bounds.size.height.into();
                        let vp_h: f32 = handle_for_paint.bounds().size.height.into();
                        let max_off: f32 = handle_for_paint.max_offset().y.into();
                        let cur_off: f32 = (-handle_for_paint.offset().y).into();

                        let geom = MinimapGeometry::compute(
                            rail_top, rail_h, row_count, vp_h, max_off, cur_off,
                        );
                        let max_bar_w = (rail_w - MINIMAP_PAD_X * 2.0).max(4.0);

                        // 1. Paint sampled syntax-colored micro-code bars + search match highlights.
                        for slot in 0..geom.slot_count {
                            let line_start = (slot * row_count) / geom.slot_count;
                            let line_end = (((slot + 1) * row_count) / geom.slot_count)
                                .max(line_start + 1)
                                .min(row_count);
                            let chunk = &minimap_rows[line_start..line_end];
                            let has_chunk_match = chunk.iter().any(|r| r.has_match);
                            let rep = chunk
                                .iter()
                                .find(|r| !r.segs.is_empty() || r.cols > 0)
                                .unwrap_or(&chunk[0]);

                            let y = geom.content_top + slot as f32 * geom.slot_pitch;
                            let content_bottom = geom.content_top + geom.content_h;
                            let bar_h = geom.bar_h.min((content_bottom - y).max(0.5));

                            if has_chunk_match {
                                window.paint_quad(fill(
                                    Bounds::new(
                                        point(px(rail_left + 2.0), px(y)),
                                        size(px((rail_w - 4.0).max(2.0)), px(bar_h.max(1.5))),
                                    ),
                                    match_strip_bg,
                                ));
                            }

                            let indent =
                                (rep.indent_cols as f32 * 0.7).min((max_bar_w * 0.38).min(22.0));
                            if rep.segs.is_empty() {
                                let avail = (max_bar_w - indent).max(0.0);
                                let w = ((rep.cols as f32) * 0.5).clamp(0.0, avail);
                                if w > 0.5 {
                                    window.paint_quad(
                                        fill(
                                            Bounds::new(
                                                point(
                                                    px(rail_left + MINIMAP_PAD_X + indent),
                                                    px(y),
                                                ),
                                                size(px(w), px(bar_h)),
                                            ),
                                            muted_bar_bg,
                                        )
                                        .corner_radii(px(0.8)),
                                    );
                                }
                            } else {
                                for (offset_x, seg_w, color_rgb) in
                                    compute_minimap_segment_spans(indent, max_bar_w, &rep.segs)
                                {
                                    window.paint_quad(
                                        fill(
                                            Bounds::new(
                                                point(
                                                    px(rail_left + MINIMAP_PAD_X + offset_x),
                                                    px(y),
                                                ),
                                                size(px(seg_w), px(bar_h)),
                                            ),
                                            Hsla::from(rgb(color_rgb)).opacity(0.68),
                                        )
                                        .corner_radii(px(0.8)),
                                    );
                                }
                            }
                        }

                        // 2. Paint viewport slider quad in the EXACT same coordinate space as the bars.
                        let is_dragging = drag_state.get().is_some();
                        let thumb_bounds = Bounds::new(
                            point(px(rail_left + 2.0), px(geom.thumb_top)),
                            size(px((rail_w - 4.0).max(4.0)), px(geom.thumb_h)),
                        );
                        window.paint_quad(quad(
                            thumb_bounds,
                            Corners::all(px(3.0)),
                            accent_base.opacity(if is_dragging { 0.24 } else { 0.16 }),
                            Edges::all(px(1.0)),
                            accent_base.opacity(if is_dragging { 0.75 } else { 0.55 }),
                            BorderStyle::Solid,
                        ));

                        // 3. Register frame-accurate, window-wide mouse & wheel handlers (matching Scrollbar).
                        let current_view = window.current_view();
                        let line_height = window.line_height();

                        // Left-click: grab inside slider smoothly without jumping; click outside centers slider.
                        {
                            let hitbox = hitbox.clone();
                            let handle = handle_for_paint.clone();
                            let drag_state = Rc::clone(&drag_state);
                            window.on_mouse_event(move |ev: &MouseDownEvent, phase, window, cx| {
                                if phase == DispatchPhase::Bubble
                                    && ev.button == MouseButton::Left
                                    && hitbox.is_hovered(window)
                                {
                                    let vp_h: f32 = handle.bounds().size.height.into();
                                    let max_off: f32 = handle.max_offset().y.into();
                                    let cur_off: f32 = (-handle.offset().y).into();
                                    let live = MinimapGeometry::compute(
                                        rail_top, rail_h, row_count, vp_h, max_off, cur_off,
                                    );
                                    if live.scrollable && live.travel > 0.5 {
                                        let py: f32 = ev.position.y.into();
                                        if live.contains_thumb_y(py) {
                                            drag_state.set(Some(py - live.thumb_top));
                                        } else {
                                            let grab = live.thumb_h * 0.5;
                                            drag_state.set(Some(grab));
                                            let ratio = live.ratio_for_pointer_y(py, grab);
                                            let cur_x = handle.offset().x;
                                            handle.set_offset(point(cur_x, px(-(ratio * max_off))));
                                        }
                                        cx.notify(current_view);
                                    }
                                    cx.stop_propagation();
                                }
                            });
                        }

                        // Active drag: runs during Capture phase across the entire window so dragging
                        // continues smoothly even if the cursor leaves the 76px minimap horizontally.
                        {
                            let handle = handle_for_paint.clone();
                            let drag_state = Rc::clone(&drag_state);
                            window.on_mouse_event(
                                move |ev: &MouseMoveEvent, phase, _window, cx| {
                                    if phase == DispatchPhase::Capture
                                        && let Some(grab) = drag_state.get()
                                    {
                                        if ev.pressed_button == Some(MouseButton::Left) {
                                            let vp_h: f32 = handle.bounds().size.height.into();
                                            let max_off: f32 = handle.max_offset().y.into();
                                            let cur_off: f32 = (-handle.offset().y).into();
                                            let live = MinimapGeometry::compute(
                                                rail_top, rail_h, row_count, vp_h, max_off, cur_off,
                                            );
                                            if live.scrollable && live.travel > 0.5 {
                                                let ratio = live.ratio_for_pointer_y(
                                                    ev.position.y.into(),
                                                    grab,
                                                );
                                                let cur_x = handle.offset().x;
                                                handle.set_offset(point(
                                                    cur_x,
                                                    px(-(ratio * max_off)),
                                                ));
                                                cx.notify(current_view);
                                            }
                                            cx.stop_propagation();
                                        } else {
                                            drag_state.set(None);
                                            cx.notify(current_view);
                                        }
                                    }
                                },
                            );
                        }

                        // Mouse up anywhere in the window releases minimap drag cleanly.
                        {
                            let drag_state = Rc::clone(&drag_state);
                            window.on_mouse_event(move |ev: &MouseUpEvent, phase, _window, cx| {
                                if phase == DispatchPhase::Capture
                                    && ev.button == MouseButton::Left
                                    && drag_state.take().is_some()
                                {
                                    cx.notify(current_view);
                                    cx.stop_propagation();
                                }
                            });
                        }

                        // Wheel scrolling directly over the minimap scrolls the code viewport naturally.
                        {
                            let hitbox = hitbox.clone();
                            let handle = handle_for_paint.clone();
                            window.on_mouse_event(move |ev: &ScrollEvent, phase, window, cx| {
                                if phase == DispatchPhase::Bubble && hitbox.is_hovered(window) {
                                    let max_y: f32 = handle.max_offset().y.into();
                                    if max_y > 0.5 {
                                        let delta_y: f32 =
                                            ev.delta.pixel_delta(line_height).y.into();
                                        let cur_offset = handle.offset();
                                        let cur_y: f32 = cur_offset.y.into();
                                        let next_y = (cur_y + delta_y).clamp(-max_y, 0.0);
                                        if (next_y - cur_y).abs() > 0.01 {
                                            handle.set_offset(point(cur_offset.x, px(next_y)));
                                            cx.notify(current_view);
                                        }
                                        cx.stop_propagation();
                                    }
                                }
                            });
                        }
                    })
                {
                    let view_id = window.current_view();
                    crate::crash_guard::report_paint_error(*err);
                    cx.notify(view_id);
                }
            },
        )
        .size_full();

        let minimap_rail = div()
            .id("code-minimap-rail")
            .relative()
            .w(px(MINIMAP_WIDTH_PX))
            .h_full()
            .flex_shrink_0()
            .border_l_1()
            .border_color(border)
            .bg(cx.theme().secondary.opacity(0.32))
            .overflow_hidden()
            .cursor_pointer()
            .child(minimap_canvas);

        workspace_row = workspace_row.child(minimap_rail);
    }

    let mut container = div()
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .child(workspace_row);

    let hover_bg = cx.theme().accent.opacity(0.16);
    let mut left_items: Vec<AnyElement> = Vec::new();
    let push_sep = |items: &mut Vec<AnyElement>| {
        if !items.is_empty() {
            items.push(
                div()
                    .text_color(note_muted.opacity(0.55))
                    .child("·")
                    .into_any_element(),
            );
        }
    };

    if let Some(lang) = language_hint
        && !lang.is_empty()
    {
        left_items.push(div().child(lang.to_string()).into_any_element());
    }
    if !encoding.is_empty() {
        push_sep(&mut left_items);
        left_items.push(div().child(encoding.to_string()).into_any_element());
    }
    push_sep(&mut left_items);
    let line_label = format!("{total_lines} {}", strings.unit_lines);
    if let Some(on_goto) = on_open_goto_line {
        left_items.push(
            div()
                .id("text-status-goto-line")
                .px(px(5.0))
                .py(px(1.0))
                .rounded_sm()
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |ev, window, cx| on_goto(ev, window, cx))
                .child(line_label)
                .into_any_element(),
        );
    } else {
        left_items.push(div().child(line_label).into_any_element());
    }

    if formatting_in_progress {
        push_sep(&mut left_items);
        left_items.push(
            div()
                .px(px(7.0))
                .py(px(1.0))
                .rounded_full()
                .bg(accent_bg)
                .text_color(accent_fg)
                .child(strings.text_formatting)
                .into_any_element(),
        );
    } else if format_active {
        push_sep(&mut left_items);
        let mut pill = div()
            .id("text-status-formatted-pill")
            .px(px(7.0))
            .py(px(1.0))
            .rounded_full()
            .bg(accent_bg)
            .text_color(accent_fg)
            .font_weight(FontWeight::MEDIUM)
            .child(strings.text_formatted_badge);
        if let Some(on_fmt) = on_toggle_format {
            pill = pill
                .cursor_pointer()
                .on_click(move |ev, window, cx| on_fmt(ev, window, cx));
        }
        left_items.push(pill.into_any_element());
    } else if is_minified && can_format {
        push_sep(&mut left_items);
        let mut pill = div()
            .id("text-status-format-cta")
            .px(px(8.0))
            .py(px(1.0))
            .rounded_full()
            .bg(accent_bg)
            .border_1()
            .border_color(accent_base.opacity(0.45))
            .text_color(accent_fg)
            .font_weight(FontWeight::MEDIUM)
            .child(strings.text_minified_hint);
        if let Some(on_fmt) = on_toggle_format {
            pill = pill
                .cursor_pointer()
                .hover(move |s| s.bg(accent_base.opacity(0.26)))
                .on_click(move |ev, window, cx| on_fmt(ev, window, cx));
        }
        left_items.push(pill.into_any_element());
    }

    if search.error().is_some() {
        push_sep(&mut left_items);
        left_items.push(
            div()
                .text_color(Hsla::from(rgb(0xDC2626)))
                .child(strings.search_invalid_regex)
                .into_any_element(),
        );
    } else if search.is_active() {
        push_sep(&mut left_items);
        left_items.push(
            div()
                .child(format!(
                    "{match_count} {} (\"{}\")",
                    strings.unit_matches,
                    search.query()
                ))
                .into_any_element(),
        );
    }

    if truncated {
        push_sep(&mut left_items);
        left_items.push(
            div()
                .child(format!(
                    "{} ({} {})",
                    strings.text_excerpt,
                    strings.text_total,
                    format_bytes(total_bytes)
                ))
                .into_any_element(),
        );
    }

    let mut status_bar = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_2()
        .px_3()
        .py(px(4.0))
        .flex_shrink_0()
        .border_t_1()
        .border_color(border)
        .text_xs()
        .text_color(note_muted)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(5.0))
                .overflow_hidden()
                .children(left_items),
        );

    if let Some(on_zoom) = on_text_zoom {
        let on_zoom = Rc::new(on_zoom);
        let z_out = Rc::clone(&on_zoom);
        let z_reset = Rc::clone(&on_zoom);
        let z_in = on_zoom;
        let is_custom_fs = (fs - DEFAULT_TEXT_FONT_SIZE).abs() > 0.1;
        status_bar = status_bar.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_shrink_0()
                .gap(px(2.0))
                .child(
                    div()
                        .id("text-zoom-out")
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, window, cx| z_out(-1, window, cx))
                        .child("−"),
                )
                .child(
                    div()
                        .id("text-zoom-reset")
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded_sm()
                        .cursor_pointer()
                        .text_color(if is_custom_fs { accent_fg } else { note_muted })
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, window, cx| z_reset(0, window, cx))
                        .child(format!("{}px", fs.round() as u32)),
                )
                .child(
                    div()
                        .id("text-zoom-in")
                        .px(px(5.0))
                        .py(px(1.0))
                        .rounded_sm()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, window, cx| z_in(1, window, cx))
                        .child("+"),
                ),
        );
    }

    container = container.child(status_bar);

    container.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        MINIMAP_MIN_SEG_W, MINIMAP_PAD_Y, MinimapGeometry, compute_minimap_segment_spans,
        text_layout_metrics,
    };

    #[test]
    fn minimap_segment_spans_never_panic_on_publish_baseline_dead_zone_lines() {
        // Verbatim crash vectors reproduced from `publish-baseline.json`:
        // - L244 (`d6d403b`): indent=4.2, max_bar_w=58.0 -> remaining=2.1000023 in [2.0, 3.0)
        // - L350 (`19a70e2`): indent=2.8, max_bar_w=64.0 -> remaining=2.2000046 in [2.0, 2.5)
        let line_244_segs = [
            (6u16, 0x183691),
            (1, 0x323232),
            (62, 0x183691),
            (1, 0x323232),
        ];
        let line_350_segs = [
            (24u16, 0x183691),
            (1, 0x323232),
            (56, 0x183691),
            (4, 0x0086B3),
        ];

        for &(indent, max_bar_w, segs) in &[
            (4.2_f32, 58.0_f32, &line_244_segs[..]),
            (2.8_f32, 64.0_f32, &line_350_segs[..]),
        ] {
            let spans = compute_minimap_segment_spans(indent, max_bar_w, segs);
            assert!(!spans.is_empty());
            for (offset_x, width, _) in spans {
                assert!(offset_x >= indent - 1e-4);
                assert!(width >= MINIMAP_MIN_SEG_W - 1e-4);
                assert!(offset_x + width <= max_bar_w + 1e-4);
            }
        }
    }

    #[test]
    fn minimap_segment_spans_sweep_remaining_dead_zone_and_non_finite_inputs() {
        let segs = [
            (1u16, 0x111111),
            (5, 0x222222),
            (17, 0x333333),
            (80, 0x444444),
        ];
        // Sweep every 0.05px across [0.0, 120.0], guaranteeing coverage of remaining in [2.0, 2.5)
        for step in 0..=2400 {
            let max_bar_w = step as f32 * 0.05;
            for &indent in &[0.0_f32, 2.1, 8.4, 22.0] {
                let spans = compute_minimap_segment_spans(indent, max_bar_w, &segs);
                for (offset_x, width, _) in spans {
                    assert!(offset_x >= indent - 1e-4);
                    assert!(width >= MINIMAP_MIN_SEG_W - 1e-4);
                    assert!(offset_x + width <= max_bar_w + 1e-4);
                }
            }
        }
        assert!(compute_minimap_segment_spans(f32::NAN, 64.0, &segs).is_empty());
        assert!(compute_minimap_segment_spans(0.0, f32::NAN, &segs).is_empty());
        assert!(compute_minimap_segment_spans(0.0, -5.0, &segs).is_empty());
    }

    #[test]
    fn minimap_geometry_aligns_thumb_with_top_middle_and_bottom_for_long_file() {
        let rail_top = 40.0;
        let rail_h = 600.0;
        let total_lines = 500;
        let vp_h = 600.0;
        let max_off = 9900.0;

        let g_top = MinimapGeometry::compute(rail_top, rail_h, total_lines, vp_h, max_off, 0.0);
        assert!(g_top.scrollable);
        assert!((g_top.content_h - 588.0).abs() < 0.01);
        assert!((g_top.thumb_top - (rail_top + MINIMAP_PAD_Y)).abs() < 0.01);

        let g_mid =
            MinimapGeometry::compute(rail_top, rail_h, total_lines, vp_h, max_off, max_off * 0.5);
        let mid_center = g_mid.thumb_top + g_mid.thumb_h * 0.5;
        let expected_center = g_mid.content_top + g_mid.content_h * 0.5;
        assert!((mid_center - expected_center).abs() < 0.01);

        let g_bot = MinimapGeometry::compute(rail_top, rail_h, total_lines, vp_h, max_off, max_off);
        let bot_edge = g_bot.thumb_top + g_bot.thumb_h;
        assert!((bot_edge - (rail_top + rail_h - MINIMAP_PAD_Y)).abs() < 0.01);

        // Round-trip pointer drag identity: grabbing any point inside the thumb keeps exact ratio.
        let grab = g_mid.thumb_h * 0.25;
        let ratio = g_mid.ratio_for_pointer_y(g_mid.thumb_top + grab, grab);
        assert!((ratio - 0.5).abs() < 1e-4);
    }

    #[test]
    fn minimap_geometry_bounds_short_scrollable_file_strictly_to_code_lines() {
        let rail_top = 0.0;
        let rail_h = 600.0;
        let total_lines = 45;
        let vp_h = 600.0;
        let max_off = 360.0;

        let g_bot = MinimapGeometry::compute(rail_top, rail_h, total_lines, vp_h, max_off, max_off);
        assert_eq!(g_bot.slot_count, 45);
        assert!((g_bot.content_h - 135.0).abs() < 0.01);
        assert!((g_bot.thumb_top + g_bot.thumb_h - (MINIMAP_PAD_Y + 135.0)).abs() < 0.01);
    }

    #[test]
    fn prepared_text_view_never_truncates_lines_beyond_highlight_cap() {
        use super::{PreparedTextView, SearchMatcher};
        use glimpse_core::StyledSpan;

        let content: String = (1..=1500)
            .map(|n| format!("line {n}: const value_{n} = {n};\n"))
            .collect();
        // Simulate syntax highlighter capping at 400 lines while content has 1,500 lines
        let hl_lines: Vec<Vec<StyledSpan>> = (1..=400)
            .map(|n| {
                vec![StyledSpan {
                    text: format!("line {n}: const value_{n} = {n};"),
                    rgb: 0x005CC5,
                }]
            })
            .collect();

        let matcher = SearchMatcher::default();
        let view = PreparedTextView::build(&content, Some(&hl_lines), &matcher);
        assert_eq!(view.lines.len(), 1500);
        assert_eq!(view.minimap_rows.len(), 1500);
        assert!(!view.lines[0].highlights.is_empty());
        assert!(!view.lines[399].highlights.is_empty());
        // Lines past highlight cap MUST remain verbatim in plain text (never dropped)
        assert!(view.lines[400].highlights.is_empty());
        assert_eq!(view.lines[400].plain, "line 401: const value_401 = 401;");
        assert_eq!(
            view.lines[1499].plain,
            "line 1500: const value_1500 = 1500;"
        );
    }

    #[test]
    fn virtual_text_window_bounds_dom_rows_for_20000_line_files() {
        use super::{TEXT_ROW_HEIGHT_PX, VirtualTextWindow};

        let total = 20_000usize;
        let vp_h = 630.0; // 30 visible rows

        let top = VirtualTextWindow::compute_fixed(total, 0.0, vp_h, TEXT_ROW_HEIGHT_PX);
        assert_eq!(top.start_idx, 0);
        assert!(top.end_idx <= 64);
        assert_eq!(top.top_spacer_h, 0.0);
        assert!(
            ((top.end_idx as f32 * TEXT_ROW_HEIGHT_PX + top.bottom_spacer_h)
                - (total as f32 * TEXT_ROW_HEIGHT_PX))
                .abs()
                < 1.0
        );

        let mid = VirtualTextWindow::compute_fixed(
            total,
            10_000.0 * TEXT_ROW_HEIGHT_PX,
            vp_h,
            TEXT_ROW_HEIGHT_PX,
        );
        assert!(mid.start_idx > 9_950 && mid.start_idx < 10_000);
        assert!(mid.end_idx - mid.start_idx <= 70);
        assert!(mid.top_spacer_h > 0.0 && mid.bottom_spacer_h > 0.0);

        let bot = VirtualTextWindow::compute_fixed(
            total,
            (total as f32) * TEXT_ROW_HEIGHT_PX,
            vp_h,
            TEXT_ROW_HEIGHT_PX,
        );
        assert_eq!(bot.end_idx, total);
        assert_eq!(bot.bottom_spacer_h, 0.0);
        assert!(bot.end_idx - bot.start_idx <= 70);
    }

    #[test]
    fn word_wrap_prewrapping_keeps_constant_scroll_height_on_16kb_lines() {
        use super::{
            PreparedTextView, SearchMatcher, TEXT_ROW_HEIGHT_PX, VirtualTextWindow,
            wrap_line_byte_ranges,
        };
        use glimpse_core::StyledSpan;

        // Reproduce `publish-baseline.json` giant line structure (16,332+ chars, mixed ASCII/CJK).
        let giant_line = format!(
            "  \"snapshot\": \"{}\",",
            "const cfg = { key: '值中文测试', path: '/api/v1/assets/item-01' }; ".repeat(260)
        );
        assert!(giant_line.len() > 16_000);

        let content =
            format!("{{\n  \"meta\": \"ok\",\n{giant_line}\n  \"tail\": \"needle-match\"\n}}");
        let hl_lines = vec![
            vec![StyledSpan {
                text: "{".to_string(),
                rgb: 0x323232,
            }],
            vec![StyledSpan {
                text: "  \"meta\": \"ok\",".to_string(),
                rgb: 0x183691,
            }],
            vec![StyledSpan {
                text: giant_line.clone(),
                rgb: 0x183691,
            }],
            vec![StyledSpan {
                text: "  \"tail\": \"needle-match\"".to_string(),
                rgb: 0x0086B3,
            }],
            vec![StyledSpan {
                text: "}".to_string(),
                rgb: 0x323232,
            }],
        ];

        // 1. Direct UTF-8 byte-range coverage check on giant mixed ASCII/CJK line.
        let ranges = wrap_line_byte_ranges(&giant_line, 96);
        assert!(ranges.len() > 150);
        let mut reconstructed = String::with_capacity(giant_line.len());
        let mut cursor = 0usize;
        for r in &ranges {
            assert_eq!(r.start, cursor);
            assert!(r.end > r.start);
            assert!(giant_line.is_char_boundary(r.start));
            assert!(giant_line.is_char_boundary(r.end));
            reconstructed.push_str(&giant_line[r.clone()]);
            cursor = r.end;
        }
        assert_eq!(cursor, giant_line.len());
        assert_eq!(reconstructed, giant_line);

        // 2. PreparedTextView wrapped cache invariants: 1:1 minimap alignment, exact logical->visual
        //    mapping, and strictly constant total scrollable height at every scroll offset.
        let matcher = SearchMatcher::compile("needle", Default::default());
        let view = PreparedTextView::build(&content, Some(&hl_lines), &matcher);
        view.ensure_wrapped(96);

        let wrapped = view.wrapped_cache.borrow();
        let cache = wrapped.as_ref().expect("wrapped cache built");
        let total_visual = cache.rows.len();
        assert_eq!(cache.minimap_rows.len(), total_visual);
        assert_eq!(cache.logical_to_visual.len(), view.lines.len());
        assert_eq!(cache.logical_to_visual[0], 0);
        assert_eq!(cache.logical_to_visual[2], 2);
        assert_eq!(cache.logical_to_visual[3], 2 + ranges.len());
        drop(wrapped);
        assert_eq!(view.visual_row_for_logical_line(3), Some(2 + ranges.len()));

        let expected_total_h = total_visual as f32 * TEXT_ROW_HEIGHT_PX;
        let vp_h = 630.0;
        for step in 0..=20 {
            let scroll_y = (step as f32 / 20.0) * expected_total_h;
            let win =
                VirtualTextWindow::compute_fixed(total_visual, scroll_y, vp_h, TEXT_ROW_HEIGHT_PX);
            let rendered_h = win.top_spacer_h
                + (win.end_idx - win.start_idx) as f32 * TEXT_ROW_HEIGHT_PX
                + win.bottom_spacer_h;
            assert!(
                (rendered_h - expected_total_h).abs() < 1e-3,
                "height drift at scroll_y={scroll_y}: got {rendered_h}, expected {expected_total_h}"
            );
        }
    }

    #[test]
    fn horizontal_virtualization_bounds_shaped_slice_on_2mb_minified_json_and_utf8() {
        use super::{
            HorizontalTextWindow, MONO_CHAR_WIDTH_PX, PreparedTextView, SearchMatcher,
            slice_line_by_visual_cols,
        };

        let (row_h_14, mono_14, _) = text_layout_metrics(14.0);
        assert!((row_h_14 - 21.0).abs() < 1e-3);
        assert!((mono_14 - MONO_CHAR_WIDTH_PX).abs() < 1e-3);

        // 1. 2MB single-line minified JSON with empty skipped highlight list must preserve verbatim
        //    text and slice horizontally in O(1) to a tiny visible window.
        let minified = format!(
            "[{}]",
            r#"{"id":123,"name":"glimpse-fast-viewer","active":true},"#.repeat(38_000)
        );
        assert!(minified.len() > 2_000_000);

        let skipped_hl = vec![Vec::new()];
        let matcher = SearchMatcher::default();
        let view = PreparedTextView::build(&minified, Some(&skipped_hl), &matcher);
        assert_eq!(view.lines.len(), 1);
        assert_eq!(view.lines[0].plain.len(), minified.len());

        let hwin_left =
            HorizontalTextWindow::compute(view.max_cols, 0.0, 960.0, 42.0, MONO_CHAR_WIDTH_PX);
        let (r_left, col_left) =
            slice_line_by_visual_cols(&view.lines[0].plain, hwin_left.start_col, hwin_left.end_col);
        assert_eq!(col_left, 0);
        assert!(r_left.len() < 300, "visible slice must stay bounded");

        let mid_scroll_x = 1_000_000.0 * MONO_CHAR_WIDTH_PX;
        let hwin_mid = HorizontalTextWindow::compute(
            view.max_cols,
            mid_scroll_x,
            960.0,
            42.0,
            MONO_CHAR_WIDTH_PX,
        );
        let (r_mid, col_mid) =
            slice_line_by_visual_cols(&view.lines[0].plain, hwin_mid.start_col, hwin_mid.end_col);
        assert!(col_mid > 999_000);
        assert!(r_mid.len() < 300, "scrolled slice must stay bounded");
        assert_eq!(&view.lines[0].plain[r_mid.clone()], &minified[r_mid]);

        // 2. Mixed ASCII + CJK + tabs must always return valid UTF-8 char boundaries.
        let mixed = "\t你好世界abc\t测试UTF8内容xyz";
        for start in 0..32 {
            let (r, actual_col) = slice_line_by_visual_cols(mixed, start, start + 10);
            assert!(mixed.is_char_boundary(r.start));
            assert!(mixed.is_char_boundary(r.end));
            assert!(actual_col <= start || r.is_empty());
        }
    }
}
