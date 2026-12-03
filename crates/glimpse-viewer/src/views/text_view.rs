use std::ops::Range;

use glimpse_core::{Strings, StyledSpan, format_bytes};
use gpui_kit::{
    base::{Scrollbar, TextSelectionHandle},
    component::ActiveTheme,
    *,
};

use super::{SearchMatcher, merge_search_highlights};
use crate::selectable_text::SelectableText;

pub const MAX_RENDERED_LINES: usize = 600;
const MINIMAP_MAX_BARS: usize = 160;
const MINIMAP_WIDTH_PX: f32 = 72.0;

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

/// Pre-parsed display line cached across scroll frames so 60fps scrolling never re-allocates
/// `String`s, `HighlightStyle` vectors, or re-runs search regexes.
pub struct PreparedLine {
    pub plain: String,
    pub highlights: Vec<(Range<usize>, HighlightStyle)>,
    pub matches: Vec<Range<usize>>,
    pub indent_cols: usize,
    pub minimap_segs: Vec<(usize, u32)>,
    pub cols: usize,
}

/// Cached text/source representation rebuilt only when the active document or search query changes.
pub struct PreparedTextView {
    pub lines: Vec<PreparedLine>,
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
        let mut max_cols = 40usize;
        let mut match_count = 0usize;

        if let Some(hl_lines) = highlighted_lines {
            lines.reserve(hl_lines.len().min(MAX_RENDERED_LINES));
            for spans in hl_lines.iter().take(MAX_RENDERED_LINES) {
                let mut plain = String::new();
                let mut highlights = Vec::new();
                let mut minimap_segs = Vec::new();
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
                        if !trimmed.is_empty() && minimap_segs.len() < 4 {
                            minimap_segs.push((trimmed.chars().count(), span.rgb));
                        }
                    }
                }
                let matches = search.find_ranges(&plain);
                if !matches.is_empty() {
                    match_count += 1;
                }
                let cols = visual_line_cols(&plain);
                if cols > max_cols {
                    max_cols = cols;
                }
                let indent_cols = leading_whitespace_cols(&plain);
                lines.push(PreparedLine {
                    plain,
                    highlights,
                    matches,
                    indent_cols,
                    minimap_segs,
                    cols,
                });
            }
        } else {
            for line in content.lines().take(MAX_RENDERED_LINES) {
                let matches = search.find_ranges(line);
                if !matches.is_empty() {
                    match_count += 1;
                }
                let cols = visual_line_cols(line);
                if cols > max_cols {
                    max_cols = cols;
                }
                let indent_cols = leading_whitespace_cols(line);
                let trimmed_len = line.trim().chars().count();
                let minimap_segs = if trimmed_len > 0 {
                    vec![(trimmed_len, 0x6B7280)]
                } else {
                    Vec::new()
                };
                lines.push(PreparedLine {
                    plain: line.to_string(),
                    highlights: Vec::new(),
                    matches,
                    indent_cols,
                    minimap_segs,
                    cols,
                });
            }
        }

        Self {
            lines,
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
    pub minimap_bounds: Option<Bounds<Pixels>>,
    pub strings: &'a Strings,
}

pub struct MinimapCallbacks<FMinimapBounds, FMinimapJump>
where
    FMinimapBounds: Fn(Bounds<Pixels>) + Clone + 'static,
    FMinimapJump: Fn(f32, &mut Window, &mut App) + Clone + 'static,
{
    pub on_bounds: FMinimapBounds,
    pub on_jump: FMinimapJump,
}

/// Renders a bug-free, selectable, syntax-highlighted text/code view with:
/// - Explicit `ScrollHandle` + native `Scrollbar` (no `.overflow_scrollbar()` layout conflicts)
/// - Toggleable Word Wrap (vertical-only scroll when wrapped; exact longest-line 2D scroll when unwrapped)
/// - Optional VS Code-style syntax-colored Code Minimap with click & drag viewport scrubbing and search match markers
pub fn render_text_view<FMinimapBounds, FMinimapJump>(
    props: TextViewProps<'_>,
    callbacks: MinimapCallbacks<FMinimapBounds, FMinimapJump>,
    cx: &App,
) -> AnyElement
where
    FMinimapBounds: Fn(Bounds<Pixels>) + Clone + 'static,
    FMinimapJump: Fn(f32, &mut Window, &mut App) + Clone + 'static,
{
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
        minimap_bounds,
        strings,
    } = props;
    let on_minimap_bounds = callbacks.on_bounds;
    let on_minimap_jump = callbacks.on_jump;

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
    let exact_content_width = (max_cols as f32 * 8.2 + 88.0).max(320.0);

    let mut rows = div()
        .flex()
        .flex_col()
        .py_2()
        .font_family(mono_font)
        .text_sm()
        .text_color(fg_default)
        .gap_0();

    rows = if word_wrap {
        rows.w_full()
    } else {
        rows.w(px(exact_content_width)).min_w_full()
    };

    for (idx, line) in prepared.iter().enumerate() {
        let is_match = !line.matches.is_empty();
        let is_active = active_match_line == Some(idx) && is_match;
        let mut line_el = div()
            .flex()
            .flex_row()
            .w_full()
            .flex_shrink_0()
            .px_3()
            .py(px(1.5))
            .gap_3();
        if is_active {
            line_el = line_el.bg(active_row_bg);
        } else if is_match {
            line_el = line_el.bg(row_match_bg);
        }

        let gutter = div()
            .w(px(42.0))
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

        let text_el: AnyElement = if let Some(handle) = selection_handles.get(idx) {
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

    // Optional VS Code-style Code Minimap rail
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
        const MINIMAP_PAD_Y: f32 = 6.0;
        const MINIMAP_BAR_H: f32 = 2.5;
        const MINIMAP_BAR_GAP: f32 = 1.5;
        const MINIMAP_BAR_PITCH: f32 = MINIMAP_BAR_H + MINIMAP_BAR_GAP;

        let vp_h: f32 = scroll_handle.bounds().size.height.into();
        let max_off: f32 = scroll_handle.max_offset().y.into();
        let cur_off: f32 = (-scroll_handle.offset().y).into();
        let rail_h: f32 = minimap_bounds
            .map(|b| {
                let h: f32 = b.size.height.into();
                h
            })
            .unwrap_or(vp_h)
            .max(80.0);
        let avail_h = (rail_h - MINIMAP_PAD_Y * 2.0).max(24.0);
        let max_bars =
            ((avail_h / MINIMAP_BAR_PITCH).floor() as usize).clamp(16, MINIMAP_MAX_BARS.max(220));
        let step = total_lines.div_ceil(max_bars).max(1);
        let sampled_count = total_lines.div_ceil(step);

        // Exact rendered vertical height of the minimap code lines so the viewport frame
        // strictly matches the displayed code and NEVER slides into blank space below it.
        let bars_h = if sampled_count == 0 {
            0.0
        } else {
            (sampled_count as f32 * MINIMAP_BAR_H
                + sampled_count.saturating_sub(1) as f32 * MINIMAP_BAR_GAP)
                .min(avail_h)
        };

        let mut bars = div()
            .flex()
            .flex_col()
            .w_full()
            .px(px(6.0))
            .py(px(MINIMAP_PAD_Y))
            .gap(px(MINIMAP_BAR_GAP));

        for (sample_idx, line) in prepared.iter().enumerate().step_by(step) {
            let chunk_end = (sample_idx + step).min(prepared.len());
            let has_chunk_match = prepared[sample_idx..chunk_end]
                .iter()
                .any(|l| !l.matches.is_empty());
            let indent = (line.indent_cols as f32 * 0.7).min(22.0);
            let mut row_bar = div()
                .flex()
                .flex_row()
                .items_center()
                .h(px(MINIMAP_BAR_H))
                .w_full()
                .flex_shrink_0()
                .gap(px(1.5))
                .pl(px(indent));
            if has_chunk_match {
                row_bar = row_bar.bg(Hsla::from(rgb(0xF59E0B)).opacity(0.42));
            }

            if line.minimap_segs.is_empty() {
                let w = ((line.cols as f32) * 0.5).clamp(0.0, 48.0);
                if w > 0.5 {
                    row_bar = row_bar.child(
                        div()
                            .h(px(2.0))
                            .w(px(w))
                            .rounded(px(1.0))
                            .bg(cx.theme().muted_foreground.opacity(0.28)),
                    );
                }
            } else {
                let mut used = indent;
                let max_bar = MINIMAP_WIDTH_PX - 14.0;
                for &(chars, color_rgb) in &line.minimap_segs {
                    let remaining = (max_bar - used).max(0.0);
                    if remaining < 2.0 {
                        break;
                    }
                    let seg_w = (chars as f32 * 0.65).clamp(3.0, remaining);
                    used += seg_w + 1.5;
                    row_bar = row_bar.child(
                        div()
                            .h(px(2.0))
                            .w(px(seg_w))
                            .flex_shrink_0()
                            .rounded(px(1.0))
                            .bg(Hsla::from(rgb(color_rgb)).opacity(0.68)),
                    );
                }
            }
            bars = bars.child(row_bar);
        }

        // Compute VS Code-accurate viewport frame tightly bounded to [MINIMAP_PAD_Y, MINIMAP_PAD_Y + bars_h].
        let (thumb_h, thumb_top) = if max_off <= 1.0 || vp_h <= 1.0 {
            (bars_h.max(12.0), MINIMAP_PAD_Y)
        } else {
            let visible_ratio = (vp_h / (vp_h + max_off)).clamp(0.05, 1.0);
            let th = (bars_h * visible_ratio).clamp(14.0, bars_h.max(14.0));
            let scroll_ratio = (cur_off / max_off).clamp(0.0, 1.0);
            let travel = (bars_h - th).max(0.0);
            (th, MINIMAP_PAD_Y + scroll_ratio * travel)
        };
        let travel = (bars_h - thumb_h).max(0.0);
        let (accent_base, _, _) = super::active_accent_colors(cx);

        let jump_down = on_minimap_jump.clone();
        let jump_move = on_minimap_jump;
        let bounds_for_down = minimap_bounds;
        let bounds_for_move = minimap_bounds;

        let measure_canvas = canvas(
            move |bounds, _window, _cx| {
                on_minimap_bounds(bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();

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
            .child(measure_canvas)
            .child(bars)
            .child(
                div()
                    .absolute()
                    .left(px(2.0))
                    .right(px(2.0))
                    .top(px(thumb_top))
                    .h(px(thumb_h))
                    .rounded(px(3.0))
                    .bg(accent_base.opacity(0.18))
                    .border_1()
                    .border_color(accent_base.opacity(0.55)),
            )
            .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, window, cx| {
                if let Some(b) = bounds_for_down
                    && travel > 0.5
                {
                    let top: f32 = b.origin.y.into();
                    let py: f32 = ev.position.y.into();
                    let ratio =
                        ((py - top - MINIMAP_PAD_Y - thumb_h * 0.5) / travel).clamp(0.0, 1.0);
                    jump_down(ratio, window, cx);
                }
            })
            .on_mouse_move(move |ev: &MouseMoveEvent, window, cx| {
                if ev.pressed_button == Some(MouseButton::Left)
                    && let Some(b) = bounds_for_move
                    && travel > 0.5
                {
                    let top: f32 = b.origin.y.into();
                    let py: f32 = ev.position.y.into();
                    let ratio =
                        ((py - top - MINIMAP_PAD_Y - thumb_h * 0.5) / travel).clamp(0.0, 1.0);
                    jump_move(ratio, window, cx);
                }
            });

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
