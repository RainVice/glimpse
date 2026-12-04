use std::{cell::Cell, ops::Range, rc::Rc};

use glimpse_core::{Strings, StyledSpan, format_bytes};
use gpui_kit::{
    base::{Scrollbar, TextSelectionHandle},
    component::ActiveTheme,
    *,
};

use super::{SearchMatcher, merge_search_highlights};
use crate::selectable_text::SelectableText;

/// Exact height of one unwrapped source line (`text_sm` 18px line-height + 3px vertical padding).
pub const TEXT_ROW_HEIGHT_PX: f32 = 21.0;
/// Top/bottom padding inside the code viewport (`py_2()`).
pub const TEXT_LIST_PAD_Y: f32 = 8.0;
/// Overscan rows kept above and below the visible viewport for butter-smooth fast scrolling.
pub const TEXT_VIRTUAL_OVERSCAN: usize = 16;
/// Bounded pool size for virtualized line `TextSelectionHandle` reuse (strictly exceeds max
/// simultaneously visible + overscan rows even on tall 4K portrait displays).
pub const MAX_TEXT_SELECTION_POOL: usize = 192;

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

/// Computes visual column width of a line (tabs = 4, wide CJK/emoji chars = 2).
fn visual_line_cols(text: &str) -> usize {
    let mut cols = 0usize;
    for ch in text.chars() {
        cols += match ch {
            '\t' => 4,
            c if c as u32 > 0x2E7F => 2,
            _ => 1,
        };
    }
    cols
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

/// Compact minimap metadata for one source line, shared via `Rc` with the GPU minimap canvas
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
    pub cols: u32,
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
    /// Exact O(1) visible range calculation for unwrapped single-height source lines.
    pub fn compute_fixed(total_lines: usize, scroll_y: f32, viewport_h: f32) -> Self {
        if total_lines == 0 {
            return Self {
                start_idx: 0,
                end_idx: 0,
                top_spacer_h: 0.0,
                bottom_spacer_h: 0.0,
            };
        }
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
        let first_visible = ((scroll / TEXT_ROW_HEIGHT_PX).floor() as usize).min(total_lines);
        let visible_count = ((vp_h / TEXT_ROW_HEIGHT_PX).ceil() as usize).max(1);
        let start_idx = first_visible
            .saturating_sub(TEXT_VIRTUAL_OVERSCAN)
            .min(total_lines);
        let end_idx = first_visible
            .saturating_add(visible_count)
            .saturating_add(TEXT_VIRTUAL_OVERSCAN)
            .min(total_lines);
        let top_spacer_h = start_idx as f32 * TEXT_ROW_HEIGHT_PX;
        let bottom_spacer_h = total_lines.saturating_sub(end_idx) as f32 * TEXT_ROW_HEIGHT_PX;
        Self {
            start_idx,
            end_idx,
            top_spacer_h,
            bottom_spacer_h,
        }
    }

    /// Estimated cumulative height window for word-wrapped source lines (keeps DOM node count
    /// bounded while letting visible soft-wrapped rows size naturally without vertical clipping).
    pub fn compute_wrapped(
        lines: &[PreparedLine],
        scroll_y: f32,
        viewport_h: f32,
        viewport_w: f32,
    ) -> Self {
        let total_lines = lines.len();
        if total_lines == 0 {
            return Self {
                start_idx: 0,
                end_idx: 0,
                top_spacer_h: 0.0,
                bottom_spacer_h: 0.0,
            };
        }
        let vp_h = if viewport_h.is_finite() && viewport_h > 1.0 {
            viewport_h
        } else {
            720.0
        };
        let vp_w = if viewport_w.is_finite() && viewport_w > 120.0 {
            viewport_w
        } else {
            860.0
        };
        let scroll = if scroll_y.is_finite() {
            (scroll_y - TEXT_LIST_PAD_Y).max(0.0)
        } else {
            0.0
        };
        // Subtract gutter (42px) + gap (12px) + horizontal padding (24px) + scrollbar margin (16px).
        let avail_code_w = (vp_w - 94.0).max(160.0);
        let cols_per_row = ((avail_code_w / 8.2).floor() as usize).max(16);

        let est_height = |cols: u32| -> f32 {
            let wrapped_rows = (cols as usize).max(1).div_ceil(cols_per_row);
            wrapped_rows as f32 * 18.0 + 3.0
        };

        let mut cum_y = 0.0_f32;
        let mut first_visible = total_lines.saturating_sub(1);
        let mut found_first = false;
        let mut last_visible = total_lines;
        let view_bottom = scroll + vp_h;

        for (idx, line) in lines.iter().enumerate() {
            let h = est_height(line.cols);
            let next_y = cum_y + h;
            if !found_first && next_y >= scroll {
                first_visible = idx;
                found_first = true;
            }
            if found_first && cum_y > view_bottom {
                last_visible = idx;
                break;
            }
            cum_y = next_y;
        }

        let start_idx = first_visible.saturating_sub(TEXT_VIRTUAL_OVERSCAN);
        let end_idx = last_visible
            .saturating_add(TEXT_VIRTUAL_OVERSCAN)
            .min(total_lines);

        let top_spacer_h: f32 = lines[..start_idx].iter().map(|l| est_height(l.cols)).sum();
        let bottom_spacer_h: f32 = lines[end_idx..].iter().map(|l| est_height(l.cols)).sum();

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
}

impl PreparedTextView {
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
        // truncate lines beyond `highlighted_lines.len()`; remaining lines seamlessly fall back
        // to plain text.
        for (idx, raw_line) in content.lines().enumerate() {
            let (plain, highlights, segs) =
                if let Some(spans) = highlighted_lines.and_then(|hl| hl.get(idx)) {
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
                                segs.push((
                                    trimmed.chars().count().min(u16::MAX as usize) as u16,
                                    span.rgb,
                                ));
                            }
                        }
                    }
                    (plain, highlights, segs)
                } else {
                    let trimmed_len = raw_line.trim().chars().count().min(u16::MAX as usize) as u16;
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
                cols: cols.min(u32::MAX as usize) as u32,
            });
        }

        Self {
            lines,
            minimap_rows: Rc::new(minimap_rows),
            max_cols,
            match_count,
        }
    }
}

pub struct TextViewProps<'a> {
    pub content: &'a str,
    pub encoding: &'a str,
    pub language_hint: Option<&'a str>,
    pub highlighted_lines: Option<&'a [Vec<StyledSpan>]>,
    pub prepared: Option<&'a PreparedTextView>,
    pub truncated: bool,
    pub total_bytes: u64,
    pub search: &'a SearchMatcher,
    pub active_match_line: Option<usize>,
    pub word_wrap: bool,
    pub show_minimap: bool,
    pub scroll_handle: &'a ScrollHandle,
    pub selection_handles: &'a [TextSelectionHandle],
    pub minimap_drag_grab_y: &'a Rc<Cell<Option<f32>>>,
    pub strings: &'a Strings,
}

/// Renders a bug-free, truly virtualized, selectable, syntax-highlighted text/code view with:
/// - Windowed virtual scrolling (renders only visible lines + overscan + top/bottom spacers so
///   10,000+ line files render smoothly at 120fps with bounded DOM & selection-handle memory)
/// - Explicit `ScrollHandle` + native `Scrollbar` (no `.overflow_scrollbar()` layout conflicts)
/// - Toggleable Word Wrap (vertical-only scroll when wrapped; exact longest-line 2D scroll when unwrapped)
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
        search,
        active_match_line,
        word_wrap,
        show_minimap,
        scroll_handle,
        selection_handles,
        minimap_drag_grab_y,
        strings,
    } = props;

    let mono_font = cx.theme().mono_font_family.clone();
    let gutter_fg = cx.theme().muted_foreground.opacity(0.55);
    let gutter_border = cx.theme().border.opacity(0.28);
    let note_muted = cx.theme().muted_foreground;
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
    let exact_content_width = (max_cols as f32 * 8.2 + gutter_w + 46.0).max(320.0);

    let cur_scroll_y: f32 = (-scroll_handle.offset().y).into();
    let vp_bounds = scroll_handle.bounds();
    let vp_h: f32 = vp_bounds.size.height.into();
    let vp_w: f32 = vp_bounds.size.width.into();

    let vwin = if word_wrap {
        VirtualTextWindow::compute_wrapped(prepared, cur_scroll_y, vp_h, vp_w)
    } else {
        VirtualTextWindow::compute_fixed(total_lines, cur_scroll_y, vp_h)
    };

    let mut rows = div()
        .flex()
        .flex_col()
        .flex_shrink_0()
        .py(px(TEXT_LIST_PAD_Y))
        .font_family(mono_font)
        .text_sm()
        .text_color(fg_default)
        .gap_0();

    rows = if word_wrap {
        rows.w_full()
    } else {
        rows.w(px(exact_content_width)).min_w_full()
    };

    if vwin.top_spacer_h > 0.5 {
        rows = rows.child(div().w_full().h(px(vwin.top_spacer_h)).flex_shrink_0());
    }

    let pool_len = selection_handles.len();
    for idx in vwin.start_idx..vwin.end_idx {
        let line = &prepared[idx];
        let is_match = !line.matches.is_empty();
        let is_active = active_match_line == Some(idx) && is_match;
        let mut line_el = div()
            .flex()
            .flex_row()
            .w_full()
            .flex_shrink_0()
            .px_3()
            .gap_3();
        line_el = if word_wrap {
            line_el.py(px(1.5))
        } else {
            line_el.h(px(TEXT_ROW_HEIGHT_PX)).items_center()
        };
        if is_active {
            line_el = line_el.bg(active_row_bg);
        } else if is_match {
            line_el = line_el.bg(row_match_bg);
        }

        let gutter = div()
            .w(px(gutter_w))
            .pr_2()
            .flex_shrink_0()
            .border_r_1()
            .border_color(if is_active {
                Hsla::from(rgb(0xF97316))
            } else {
                gutter_border
            })
            .text_right()
            .text_xs()
            .text_color(if is_active {
                Hsla::from(rgb(0xEA580C))
            } else {
                gutter_fg
            })
            .child(format!("{}", idx + 1));

        let display_text = if line.plain.is_empty() {
            " ".to_string()
        } else {
            line.plain.clone()
        };

        let merged_highlights = if is_match {
            merge_search_highlights(
                line.highlights.clone(),
                &line.matches,
                if is_active {
                    active_span_bg
                } else {
                    span_match_bg
                },
            )
        } else {
            line.highlights.clone()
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

        let mut code_cell = div().flex_1().min_w(px(0.0));
        if !word_wrap {
            code_cell = code_cell.whitespace_nowrap();
        }
        code_cell = code_cell.child(text_el);

        rows = rows.child(line_el.child(gutter).child(code_cell));
    }

    if vwin.bottom_spacer_h > 0.5 {
        rows = rows.child(div().w_full().h(px(vwin.bottom_spacer_h)).flex_shrink_0());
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

    if show_minimap && total_lines > 0 {
        let minimap_rows = Rc::clone(&view.minimap_rows);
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

    let mut notes = Vec::new();
    if let Some(lang) = language_hint
        && !lang.is_empty()
    {
        notes.push(lang.to_string());
    }
    if !encoding.is_empty() {
        notes.push(encoding.to_string());
    }
    if search.error().is_some() {
        notes.push(strings.search_invalid_regex.to_string());
    } else if search.is_active() {
        notes.push(format!(
            "{match_count} {} (\"{}\")",
            strings.unit_matches,
            search.query()
        ));
    }
    if truncated {
        notes.push(format!(
            "{} ({} {})",
            strings.text_excerpt,
            strings.text_total,
            format_bytes(total_bytes)
        ));
    }
    if !notes.is_empty() {
        container = container.child(
            div()
                .px_3()
                .py(px(5.0))
                .border_t_1()
                .border_color(border)
                .text_xs()
                .text_color(note_muted)
                .child(notes.join(" · ")),
        );
    }

    container.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{MINIMAP_MIN_SEG_W, MINIMAP_PAD_Y, MinimapGeometry, compute_minimap_segment_spans};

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

        let top = VirtualTextWindow::compute_fixed(total, 0.0, vp_h);
        assert_eq!(top.start_idx, 0);
        assert!(top.end_idx <= 64);
        assert_eq!(top.top_spacer_h, 0.0);
        assert!(
            ((top.end_idx as f32 * TEXT_ROW_HEIGHT_PX + top.bottom_spacer_h)
                - (total as f32 * TEXT_ROW_HEIGHT_PX))
                .abs()
                < 1.0
        );

        let mid = VirtualTextWindow::compute_fixed(total, 10_000.0 * TEXT_ROW_HEIGHT_PX, vp_h);
        assert!(mid.start_idx > 9_950 && mid.start_idx < 10_000);
        assert!(mid.end_idx - mid.start_idx <= 70);
        assert!(mid.top_spacer_h > 0.0 && mid.bottom_spacer_h > 0.0);

        let bot =
            VirtualTextWindow::compute_fixed(total, (total as f32) * TEXT_ROW_HEIGHT_PX, vp_h);
        assert_eq!(bot.end_idx, total);
        assert_eq!(bot.bottom_spacer_h, 0.0);
        assert!(bot.end_idx - bot.start_idx <= 70);
    }
}
