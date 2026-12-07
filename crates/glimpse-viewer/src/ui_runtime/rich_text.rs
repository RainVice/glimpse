use std::{ops::Range, rc::Rc};

use glimpse_core::{InlineSpan, TextSize, VectorShape};
use gpui_kit::{base::TextSelectionHandle, component::ActiveTheme, *};

use super::{SearchMatcher, map_tone, merge_search_highlights};
use crate::selectable_text::SelectableText;

pub type OpenUrlFn = Rc<dyn Fn(String, &mut Window, &mut App) + 'static>;
pub type InlineSpanLayout = (
    String,
    Vec<(Range<usize>, HighlightStyle)>,
    Vec<(Range<usize>, String)>,
);

/// Converts a slice of [`InlineSpan`] items into plain text, GPUI highlight spans, and clickable
/// hyperlink byte ranges + URLs.
pub fn build_inline_spans(
    spans: &[InlineSpan],
    search: &SearchMatcher,
    is_active_match: bool,
    cx: &App,
) -> InlineSpanLayout {
    let mut text = String::new();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut links: Vec<(Range<usize>, String)> = Vec::new();

    let is_dark = cx.theme().background.l < 0.5;
    let code_bg = Hsla::from(rgb(if is_dark { 0x272B35 } else { 0xEEF1F5 }));
    let code_fg = Hsla::from(rgb(if is_dark { 0xE5E7EB } else { 0x1F2937 }));
    let link_fg = Hsla::from(rgb(if is_dark { 0x60A5FA } else { 0x2563EB }));
    let strike_fg = cx.theme().muted_foreground;

    for span in spans {
        let start = text.len();
        text.push_str(span.text());
        let end = text.len();
        if start == end {
            continue;
        }
        match span {
            InlineSpan::Plain { .. } => {}
            InlineSpan::Bold { .. } => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        font_weight: Some(FontWeight::SEMIBOLD),
                        ..Default::default()
                    },
                ));
            }
            InlineSpan::Italic { .. } => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        font_style: Some(FontStyle::Italic),
                        ..Default::default()
                    },
                ));
            }
            InlineSpan::BoldItalic { .. } => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        font_weight: Some(FontWeight::SEMIBOLD),
                        font_style: Some(FontStyle::Italic),
                        ..Default::default()
                    },
                ));
            }
            InlineSpan::Code { .. } => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        color: Some(code_fg),
                        background_color: Some(code_bg),
                        ..Default::default()
                    },
                ));
            }
            InlineSpan::Strike { .. } => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        color: Some(strike_fg),
                        strikethrough: Some(StrikethroughStyle {
                            thickness: px(1.0),
                            color: Some(strike_fg),
                        }),
                        ..Default::default()
                    },
                ));
            }
            InlineSpan::Link { url, .. } => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        color: Some(link_fg),
                        underline: Some(UnderlineStyle {
                            thickness: px(1.0),
                            color: Some(link_fg.opacity(0.65)),
                            wavy: false,
                        }),
                        ..Default::default()
                    },
                ));
                links.push((start..end, url.clone()));
            }
            InlineSpan::Colored { rgb: color_rgb, .. } => {
                highlights.push((
                    start..end,
                    HighlightStyle {
                        color: Some(Hsla::from(rgb(*color_rgb))),
                        ..Default::default()
                    },
                ));
            }
        }
    }

    if search.is_active() {
        let ranges = search.find_ranges(&text);
        if !ranges.is_empty() {
            let bg = if is_active_match {
                Hsla::from(rgb(0xF97316)).opacity(0.48)
            } else {
                Hsla::from(rgb(0xF59E0B)).opacity(0.30)
            };
            highlights = merge_search_highlights(highlights, &ranges, bg);
        }
    }

    (text, highlights, links)
}

pub fn apply_text_size(el: Div, size: TextSize) -> Div {
    match size {
        TextSize::Xs => el.text_size(px(12.5)),
        TextSize::Sm => el.text_size(px(13.5)),
        TextSize::Md => el.text_size(px(15.0)),
        TextSize::Lg => el.text_size(px(16.0)).font_weight(FontWeight::SEMIBOLD),
        TextSize::Xl => el.text_size(px(18.0)).font_weight(FontWeight::SEMIBOLD),
        TextSize::H1 => el.text_size(px(26.0)).font_weight(FontWeight::BOLD),
        TextSize::H2 => el.text_size(px(20.0)).font_weight(FontWeight::SEMIBOLD),
        TextSize::H3 => el.text_size(px(16.5)).font_weight(FontWeight::SEMIBOLD),
    }
}

/// Optional editorial typography & spacing parameters for [`render_rich_text`].
#[derive(Debug, Clone, Copy, Default)]
pub struct RichTextStyleOpts<'a> {
    pub quote_bar: bool,
    pub indent_level: u8,
    pub prefix: Option<&'a str>,
    pub checked: Option<bool>,
    pub monospace: bool,
    pub margin_top: Option<f32>,
    pub margin_bottom: Option<f32>,
    pub line_height: Option<f32>,
    pub bottom_divider: bool,
    pub is_active_match: bool,
}

/// Renders a generic `UiNode::RichText` block natively in GPUI with full drag selection,
/// clickable links, optional flush editorial quote rule, monospace code support, and checkboxes.
pub fn render_rich_text(
    spans: &[InlineSpan],
    size: TextSize,
    opts: RichTextStyleOpts<'_>,
    search: &SearchMatcher,
    selection: Option<(TextSelectionHandle, u64)>,
    on_open_url: Option<OpenUrlFn>,
    cx: &App,
) -> AnyElement {
    let prefix = opts.prefix;
    let (plain, highlights, links) = build_inline_spans(spans, search, opts.is_active_match, cx);
    let display_text = if plain.is_empty() {
        " ".to_string()
    } else {
        plain
    };

    let text_el: AnyElement = if let Some((handle, doc_order)) = selection {
        let mut sel = SelectableText::new(handle, display_text, highlights, doc_order);
        if !links.is_empty()
            && let Some(open_url) = on_open_url
        {
            let ranges: Vec<Range<usize>> = links.iter().map(|(r, _)| r.clone()).collect();
            let urls: Vec<String> = links.into_iter().map(|(_, u)| u).collect();
            sel = sel.with_links(ranges, move |idx, window, cx| {
                if let Some(url) = urls.get(idx) {
                    open_url(url.clone(), window, cx);
                }
            });
        }
        sel.into_any_element()
    } else if highlights.is_empty() {
        div().child(display_text).into_any_element()
    } else {
        StyledText::new(display_text)
            .with_highlights(highlights)
            .into_any_element()
    };

    let is_dark = cx.theme().background.l < 0.5;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let (_, accent_fg, _) = super::active_accent_colors(cx);

    let mut content_row = div().flex().flex_row().items_start().gap_2().min_w(px(0.0));

    if let Some(is_checked) = opts.checked {
        let box_bg = if is_checked {
            accent_fg
        } else {
            cx.theme().secondary
        };
        content_row = content_row.child(
            div()
                .mt(px(5.0))
                .size(px(14.0))
                .rounded(px(3.5))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .bg(box_bg)
                .border_1()
                .border_color(if is_checked { accent_fg } else { border })
                .text_size(px(10.5))
                .text_color(if is_dark {
                    Hsla::from(rgb(0x0F172A))
                } else {
                    gpui_kit::white()
                })
                .child(if is_checked { "✓" } else { "" }),
        );
    } else if let Some(pfx) = prefix {
        content_row = content_row.child(
            div()
                .flex_shrink_0()
                .min_w(px(16.0))
                .text_color(muted)
                .child(pfx.to_string()),
        );
    }

    let mut text_wrap = div().flex_1().min_w(px(0.0)).child(text_el);
    if opts.monospace {
        text_wrap = text_wrap.whitespace_nowrap();
    }
    content_row = content_row.child(text_wrap);

    let default_lh = match size {
        TextSize::H1 | TextSize::H2 | TextSize::H3 => 1.32,
        TextSize::Lg | TextSize::Xl => 1.4,
        TextSize::Md => 1.68,
        TextSize::Sm => 1.56,
        TextSize::Xs => 1.5,
    };
    let eff_lh = opts.line_height.unwrap_or(default_lh);

    let mut outer = apply_text_size(
        div()
            .w_full()
            .min_w(px(0.0))
            .line_height(relative(eff_lh))
            .text_color(if opts.quote_bar { muted } else { fg }),
        size,
    );

    if opts.monospace {
        outer = outer
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(px(13.0));
    }
    if let Some(mt) = opts.margin_top {
        outer = outer.mt(px(mt));
    }
    if let Some(mb) = opts.margin_bottom {
        outer = outer.mb(px(mb));
    }

    if opts.bottom_divider || matches!(size, TextSize::H1 | TextSize::H2) {
        outer = outer
            .pb(px(6.0))
            .border_b_1()
            .border_color(border.opacity(0.45));
    }

    if opts.indent_level > 0 {
        outer = outer.pl(px(f32::from(opts.indent_level.min(8)) * 20.0));
    }

    // Editorial flush left rule for blockquotes (clean vertical rule, never a rounded card).
    if opts.quote_bar {
        let rule_color = if is_dark {
            border.opacity(0.95)
        } else {
            Hsla::from(rgb(0xCBD5E1))
        };
        outer = outer
            .pl(px(14.0))
            .py(px(3.0))
            .border_l(px(3.0))
            .border_color(rule_color);
    }

    outer.child(content_row).into_any_element()
}

/// Renders a generic 2D GPU vector canvas (`UiNode::VectorCanvas`) using native GPUI quads/lines
/// — powers waveforms, sparklines, progress histograms, and custom charts with zero WebView.
pub fn render_vector_canvas(
    width: Option<f32>,
    height: f32,
    shapes: &[VectorShape],
    cx: &App,
) -> AnyElement {
    let resolved: Vec<(VectorShape, Hsla)> = shapes
        .iter()
        .map(|shape| {
            let tone = match shape {
                VectorShape::Rect { tone, .. } | VectorShape::Line { tone, .. } => *tone,
            };
            (shape.clone(), map_tone(tone, cx))
        })
        .collect();

    let c = canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let bx: f32 = bounds.origin.x.into();
            let by: f32 = bounds.origin.y.into();
            let bw: f32 = bounds.size.width.into();
            let bh: f32 = bounds.size.height.into();
            if bw <= 0.5 || bh <= 0.5 {
                return;
            }

            for (shape, base_color) in &resolved {
                match shape {
                    VectorShape::Rect {
                        x,
                        y,
                        w,
                        h,
                        radius,
                        opacity,
                        normalized,
                        ..
                    } => {
                        let (rx, ry, rw, rh) = if *normalized {
                            (
                                bx + x * bw,
                                by + y * bh,
                                (w * bw).max(1.0),
                                (h * bh).max(1.0),
                            )
                        } else {
                            (bx + *x, by + *y, w.max(1.0), h.max(1.0))
                        };
                        let col = base_color.opacity(opacity.clamp(0.0, 1.0));
                        let mut q = fill(
                            Bounds::new(point(px(rx), px(ry)), size(px(rw), px(rh))),
                            col,
                        );
                        if *radius > 0.1 {
                            q = q.corner_radii(px(*radius));
                        }
                        window.paint_quad(q);
                    }
                    VectorShape::Line {
                        x1,
                        y1,
                        x2,
                        y2,
                        stroke_width,
                        opacity,
                        normalized,
                        ..
                    } => {
                        let (ax, ay, zx, zy) = if *normalized {
                            (bx + x1 * bw, by + y1 * bh, bx + x2 * bw, by + y2 * bh)
                        } else {
                            (bx + *x1, by + *y1, bx + *x2, by + *y2)
                        };
                        let sw = stroke_width.max(1.0);
                        let col = base_color.opacity(opacity.clamp(0.0, 1.0));
                        let left = ax.min(zx);
                        let top = ay.min(zy);
                        let rw = (ax - zx).abs().max(sw);
                        let rh = (ay - zy).abs().max(sw);
                        window.paint_quad(fill(
                            Bounds::new(point(px(left), px(top)), size(px(rw), px(rh))),
                            col,
                        ));
                    }
                }
            }
        },
    )
    .h(px(height.max(8.0)));

    let mut wrap = div().overflow_hidden().flex_shrink_0();
    wrap = if let Some(w) = width {
        wrap.w(px(w.max(8.0)))
    } else {
        wrap.w_full()
    };
    wrap.child(c.size_full()).into_any_element()
}
