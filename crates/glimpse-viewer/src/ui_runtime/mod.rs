pub mod controls;
pub mod data_grid;
pub mod error_panel;
pub mod media_stage;
pub mod page_flow;
pub mod rich_table;
pub mod rich_text;
pub mod virtual_list;
pub mod virtual_text;

use std::{ops::Range, rc::Rc};

use glimpse_core::{
    Align, Direction, EmbeddedTarget, EventTarget, IconToken, Justify, MediaSource, SurfaceStyle,
    TextWeight, UiNode, UiTone, WebFrameSource,
};
use gpui_kit::{
    assets::IconName as LucideIcon,
    base::{Disableable as _, Scrollbar, TextSelectionHandle},
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariant, ButtonVariants},
        input::Input,
    },
    *,
};
use regex::{Regex, RegexBuilder};

use crate::{
    islands::{ActivePaneResize, IslandPane, ResizeSide, render_island_workspace},
    selectable_text::SelectableText,
    state::ViewSurfaceState,
    ui_runtime::{
        controls::{
            SelectOpenFn, SliderDragStartFn, render_custom_svg_icon, render_select, render_slider,
            render_svg_icon_node, render_toggle, resolve_bound_bool, resolve_bound_f64,
            resolve_bound_icon, resolve_bound_max, resolve_bound_options, resolve_bound_string,
        },
        data_grid::render_data_grid,
        media_stage::{
            MediaStageCallbacks, PreparedMediaSurface, render_inline_media,
            render_interactive_media_stage,
        },
        page_flow::{PageFlowCallbacks, PageFlowState, render_page_flow},
        rich_table::{OpenTableModalFn, render_rich_table_inline},
        rich_text::{
            OpenUrlFn, RichTextStyleOpts, apply_text_size, render_rich_text, render_vector_canvas,
        },
        virtual_list::{VirtualListLayoutOpts, render_virtual_list},
        virtual_text::{ViewportSliceKey, VirtualTextProps, render_virtual_text},
    },
};

/// Maps a semantic plugin [`IconToken`] to a bundled Lucide SVG icon in GPUI.
pub const fn map_icon(token: IconToken) -> LucideIcon {
    match token {
        IconToken::File => LucideIcon::File,
        IconToken::Folder => LucideIcon::Folder,
        IconToken::FolderOpen => LucideIcon::FolderOpen,
        IconToken::Code => LucideIcon::Code,
        IconToken::Eye => LucideIcon::Eye,
        IconToken::Globe => LucideIcon::Globe,
        IconToken::Image => LucideIcon::Image,
        IconToken::Archive => LucideIcon::Archive,
        IconToken::Table => LucideIcon::Table,
        IconToken::TextWrap => LucideIcon::TextWrap,
        IconToken::Map => LucideIcon::Map,
        IconToken::LayoutGrid => LucideIcon::LayoutGrid,
        IconToken::TableOfContents => LucideIcon::TableOfContents,
        IconToken::ZoomIn => LucideIcon::ZoomIn,
        IconToken::ZoomOut => LucideIcon::ZoomOut,
        IconToken::RotateCw => LucideIcon::RotateCw,
        IconToken::RotateCcw => LucideIcon::RotateCcw,
        IconToken::FlipHorizontal => LucideIcon::FlipHorizontal2,
        IconToken::FlipVertical => LucideIcon::FlipVertical2,
        IconToken::Grid2x2 => LucideIcon::Grid2x2,
        IconToken::Copy => LucideIcon::Copy,
        IconToken::Search => LucideIcon::Search,
        IconToken::Info => LucideIcon::Info,
        IconToken::ExternalLink => LucideIcon::ExternalLink,
        IconToken::ChevronLeft => LucideIcon::ChevronLeft,
        IconToken::ChevronRight => LucideIcon::ChevronRight,
        IconToken::ChevronUp => LucideIcon::ChevronUp,
        IconToken::ChevronDown => LucideIcon::ChevronDown,
        IconToken::Close => LucideIcon::X,
        IconToken::Sparkles => LucideIcon::Sparkles,
        IconToken::Music => LucideIcon::Music,
        IconToken::Film => LucideIcon::Film,
        IconToken::Type => LucideIcon::Type,
        IconToken::Package => LucideIcon::Package,
        IconToken::Refresh => LucideIcon::RefreshCw,
        IconToken::Download => LucideIcon::Download,
        IconToken::Save => LucideIcon::Save,
        IconToken::Check => LucideIcon::Check,
        IconToken::ArrowUpDown => LucideIcon::ArrowUpDown,
        IconToken::ChevronsDownUp => LucideIcon::ChevronsDownUp,
        IconToken::ArrowLeftRight => LucideIcon::ArrowLeftRight,
        IconToken::Maximize => LucideIcon::Maximize,
        IconToken::Minimize => LucideIcon::Minimize,
        IconToken::Play => LucideIcon::Play,
        IconToken::Pause => LucideIcon::Pause,
        IconToken::SkipBack => LucideIcon::SkipBack,
        IconToken::SkipForward => LucideIcon::SkipForward,
        IconToken::Volume => LucideIcon::Volume2,
        IconToken::VolumeMuted => LucideIcon::VolumeX,
        IconToken::Repeat => LucideIcon::Repeat,
        IconToken::Subtitles => LucideIcon::Captions,
        IconToken::Languages => LucideIcon::Languages,
        IconToken::Lock => LucideIcon::Lock,
        IconToken::Unlock => LucideIcon::LockOpen,
        IconToken::Filter => LucideIcon::Funnel,
        IconToken::Clock => LucideIcon::Clock,
        IconToken::Sliders => LucideIcon::SlidersHorizontal,
        IconToken::Columns2 => LucideIcon::Columns2,
        IconToken::FileText => LucideIcon::FileText,
        IconToken::Camera => LucideIcon::Camera,
        IconToken::BookOpen => LucideIcon::BookOpen,
    }
}

/// Maps a semantic [`UiTone`] to an adaptive Light/Dark GPUI color.
pub fn map_tone(tone: UiTone, cx: &App) -> Hsla {
    let is_dark = cx.theme().background.l < 0.5;
    match tone {
        UiTone::Default => cx.theme().foreground,
        UiTone::Muted => cx.theme().muted_foreground,
        UiTone::Accent => active_accent_colors(cx).1,
        UiTone::Warning => Hsla::from(rgb(if is_dark { 0xFBBF24 } else { 0xD97706 })),
        UiTone::Danger => Hsla::from(rgb(if is_dark { 0xF87171 } else { 0xDC2626 })),
    }
}

/// Adaptive vibrant accent palette `(base, foreground, soft_bg)` with crisp contrast in both
/// Light & Dark themes (avoiding near-black `theme().primary` monochrome tint in Light mode).
pub fn active_accent_colors(cx: &App) -> (Hsla, Hsla, Hsla) {
    let is_dark = cx.theme().background.l < 0.5;
    if is_dark {
        let base = Hsla::from(rgb(0x3B82F6));
        (base, Hsla::from(rgb(0x93C5FD)), base.opacity(0.24))
    } else {
        let base = Hsla::from(rgb(0x2563EB));
        (base, Hsla::from(rgb(0x1D4ED8)), base.opacity(0.14))
    }
}

/// JetBrains Islands active toggle button variant: soft tinted blue pill (`~20%` opacity with
/// vibrant accent icon/text) instead of harsh solid white blocks in Dark mode.
pub fn active_toggle_variant(active: bool, cx: &App) -> ButtonVariant {
    if active {
        let (base, fg, _) = active_accent_colors(cx);
        let is_dark = cx.theme().background.l < 0.5;
        ButtonVariant::Custom(
            ButtonCustomVariant::new(cx)
                .color(base)
                .foreground(fg)
                .hover_foreground(fg)
                .hover(base.opacity(if is_dark { 0.32 } else { 0.22 }))
                .active(base.opacity(if is_dark { 0.42 } else { 0.30 })),
        )
    } else {
        ButtonVariant::Ghost
    }
}

/// JetBrains Islands primary CTA variant (used for prominent actions like installing a plugin).
pub fn islands_primary_variant(cx: &App) -> ButtonVariant {
    let (base, fg, _) = active_accent_colors(cx);
    let is_dark = cx.theme().background.l < 0.5;
    ButtonVariant::Custom(
        ButtonCustomVariant::new(cx)
            .color(base)
            .foreground(fg)
            .hover_foreground(fg)
            .hover(base.opacity(if is_dark { 0.36 } else { 0.24 }))
            .active(base.opacity(if is_dark { 0.46 } else { 0.34 })),
    )
}

// ── Universal Search Matcher & Highlight Merger ─────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SearchMatcher {
    query: String,
    regex: Option<Regex>,
    error: Option<String>,
}

impl SearchMatcher {
    pub fn compile(query: &str, opts: SearchOptions) -> Self {
        if query.is_empty() {
            return Self::default();
        }
        let pattern = if opts.use_regex {
            query.to_string()
        } else {
            regex::escape(query)
        };
        let pattern = if opts.whole_word {
            format!(r"\b(?:{pattern})\b")
        } else {
            pattern
        };
        match RegexBuilder::new(&pattern)
            .case_insensitive(!opts.case_sensitive)
            .size_limit(1 << 20)
            .build()
        {
            Ok(regex) => Self {
                query: query.to_string(),
                regex: Some(regex),
                error: None,
            },
            Err(err) => Self {
                query: query.to_string(),
                regex: None,
                error: Some(err.to_string()),
            },
        }
    }

    pub fn is_active(&self) -> bool {
        self.regex.is_some()
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn is_match(&self, text: &str) -> bool {
        self.regex.as_ref().is_some_and(|r| r.is_match(text))
    }

    pub fn find_ranges(&self, text: &str) -> Vec<Range<usize>> {
        let Some(re) = &self.regex else {
            return Vec::new();
        };
        re.find_iter(text)
            .filter(|m| m.start() < m.end())
            .map(|m| m.start()..m.end())
            .collect()
    }
}

/// Merges base syntax/inline highlights with search match background highlights without breaking
/// GPUI `StyledText`'s strictly sorted, non-overlapping range invariant.
pub fn merge_search_highlights(
    base: Vec<(Range<usize>, HighlightStyle)>,
    matches: &[Range<usize>],
    match_bg: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if matches.is_empty() {
        return base;
    }

    let mut cuts: Vec<usize> = Vec::with_capacity(base.len() * 2 + matches.len() * 2);
    for (r, _) in &base {
        if r.start < r.end {
            cuts.push(r.start);
            cuts.push(r.end);
        }
    }
    for r in matches {
        if r.start < r.end {
            cuts.push(r.start);
            cuts.push(r.end);
        }
    }
    cuts.sort_unstable();
    cuts.dedup();

    let mut out = Vec::with_capacity(cuts.len());
    for pair in cuts.windows(2) {
        let s = pair[0];
        let e = pair[1];
        if s >= e {
            continue;
        }
        let mut style = base
            .iter()
            .find(|(r, _)| r.start <= s && r.end >= e)
            .map(|(_, st)| *st);
        let in_match = matches.iter().any(|m| m.start <= s && m.end >= e);
        if in_match {
            let mut st = style.unwrap_or_default();
            st.background_color = Some(match_bg);
            style = Some(st);
        }
        if let Some(st) = style {
            out.push((s..e, st));
        }
    }
    out
}

// ── Recursive Format-Blind `UiNode` Tree Renderer ───────────────────────────────────────────────

pub type DispatchFn = Rc<dyn Fn(EventTarget, &mut Window, &mut App) + 'static>;
pub type SelectCellFn = Rc<dyn Fn(String, usize, usize, &mut Window, &mut App) + 'static>;
pub type StartResizeFn =
    Rc<dyn Fn(String, f32, f32, f32, ResizeSide, f32, &mut Window, &mut App) + 'static>;
pub type MediaWheelFn = Rc<dyn Fn(String, isize, Point<Pixels>, &mut Window, &mut App) + 'static>;
pub type MediaMouseDownFn =
    Rc<dyn Fn(String, Point<Pixels>, usize, &mut Window, &mut App) + 'static>;
pub type MediaMouseMoveFn = Rc<dyn Fn(String, Point<Pixels>, &mut Window, &mut App) + 'static>;
pub type MediaMouseUpFn = Rc<dyn Fn(String, &mut Window, &mut App) + 'static>;
pub type PageFlowZoomCb = Rc<dyn Fn(String, isize, Point<Pixels>, &mut Window, &mut App) + 'static>;
pub type PageFlowScrollCb = Rc<dyn Fn(&mut Window, &mut App) + 'static>;
pub type PageFlowMouseDownCb =
    Rc<dyn Fn(String, Point<Pixels>, usize, &mut Window, &mut App) + 'static>;
pub type PageFlowMouseMoveCb = Rc<dyn Fn(String, Point<Pixels>, &mut Window, &mut App) + 'static>;
pub type PageFlowMouseUpCb = Rc<dyn Fn(String, &mut Window, &mut App) + 'static>;
pub type RenderEmbeddedFn<'a> = &'a dyn Fn(&str, &EmbeddedTarget, Option<&str>, &App) -> AnyElement;

pub struct UiRenderCallbacks {
    pub on_dispatch: DispatchFn,
    pub on_open_url: OpenUrlFn,
    pub on_select_cell: SelectCellFn,
    pub on_start_resize: StartResizeFn,
    pub on_media_wheel: MediaWheelFn,
    pub on_media_down: MediaMouseDownFn,
    pub on_media_move: MediaMouseMoveFn,
    pub on_media_up: MediaMouseUpFn,
    pub on_page_flow_zoom: PageFlowZoomCb,
    pub on_page_flow_scroll: PageFlowScrollCb,
    pub on_page_flow_down: PageFlowMouseDownCb,
    pub on_page_flow_move: PageFlowMouseMoveCb,
    pub on_page_flow_up: PageFlowMouseUpCb,
    pub on_slider_drag_start: SliderDragStartFn,
    pub on_select_open: SelectOpenFn,
    pub on_open_table_modal: OpenTableModalFn,
}

pub struct UiRenderEnv<'a> {
    pub surface: &'a ViewSurfaceState,
    pub pane_widths: &'a std::collections::HashMap<String, f32>,
    pub active_resize: Option<&'a ActivePaneResize>,
    pub search: &'a SearchMatcher,
    pub active_match_index: Option<usize>,
    pub word_wrap: bool,
    pub show_minimap: bool,
    pub text_font_size: f32,
    pub strings: &'a glimpse_core::Strings,
    pub webview_supported: bool,
    pub webview_error: Option<&'a str>,
    pub webview_visible: bool,
    pub failed_surfaces: &'a std::collections::HashSet<String>,
    pub callbacks: &'a UiRenderCallbacks,
    /// Borrow-safe embedded slot renderer (`None` inside leaf pane without further nested preview).
    pub render_embedded: Option<RenderEmbeddedFn<'a>>,
    /// Active embedded preview `slot_id` (if any); allows `UiNode::Split` to collapse cleanly back
    /// to full-width `left` the instant the user clicks the host Back button without blank flicker.
    pub active_embedded_slot: Option<&'a str>,
    /// Collects unhighlighted visible `VirtualText` slices (`(node_id, capability, slice_key)`)
    /// during render so `GlimpseViewer` can dispatch one batched async capability call.
    pub pending_hl_slices: std::cell::RefCell<Vec<(String, String, ViewportSliceKey)>>,
    pub doc_order_counter: std::cell::Cell<u64>,
    pub selection_cursor: std::cell::Cell<usize>,
}

impl<'a> UiRenderEnv<'a> {
    fn next_doc_order(&self) -> u64 {
        let cur = self.doc_order_counter.get();
        self.doc_order_counter.set(cur.saturating_add(1));
        cur
    }

    fn next_selection_handle(&self) -> Option<TextSelectionHandle> {
        let handles = &self.surface.selection_handles;
        if handles.is_empty() {
            return None;
        }
        let idx = self.selection_cursor.get();
        self.selection_cursor.set(idx + 1);
        handles.get(idx % handles.len()).cloned()
    }
}

/// Recursively renders ANY format-blind declarative [`UiNode`] directly into native GPUI elements.
pub fn render_ui_node(node: &UiNode, env: &UiRenderEnv<'_>, cx: &App) -> AnyElement {
    let is_dark = cx.theme().background.l < 0.5;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border.opacity(0.55);

    match node {
        UiNode::Stack {
            direction,
            gap,
            padding,
            align,
            justify,
            surface,
            border: has_border,
            rounded,
            fill,
            max_width,
            children,
        } => {
            let mut el = div().flex().min_w(px(0.0));
            el = match direction {
                Direction::Column => el.flex_col(),
                Direction::Row => el.flex_row(),
            };
            if *gap > 0.0 {
                el = el.gap(px(*gap));
            }
            if *padding > 0.0 {
                el = el.p(px(*padding));
            }
            el = match align {
                Align::Stretch => el.items_stretch(),
                Align::Start => el.items_start(),
                Align::Center => el.items_center(),
                Align::End => el.items_end(),
            };
            el = match justify {
                Justify::Start => el.justify_start(),
                Justify::Center => el.justify_center(),
                Justify::End => el.justify_end(),
                Justify::Between => el.justify_between(),
            };
            el = match surface {
                SurfaceStyle::None => el,
                SurfaceStyle::Secondary => el.bg(cx.theme().secondary.opacity(0.45)),
                SurfaceStyle::Card => el.bg(cx.theme().secondary.opacity(0.32)),
                SurfaceStyle::Code => {
                    el.bg(Hsla::from(rgb(if is_dark { 0x16181D } else { 0xF6F8FA })))
                }
                SurfaceStyle::PanelHeader => el
                    .w_full()
                    .min_w(px(0.0))
                    .h(px(crate::islands::ISLAND_PANEL_HEADER_HEIGHT))
                    .pl_3()
                    .pr_2()
                    .flex_shrink_0()
                    .bg(cx.theme().secondary.opacity(0.12))
                    .border_b_1()
                    .border_color(cx.theme().border.opacity(0.35)),
                SurfaceStyle::AccentSoft => el.bg(active_accent_colors(cx).2),
                SurfaceStyle::WarningSoft => {
                    el.bg(Hsla::from(rgb(if is_dark { 0xFBBF24 } else { 0xD97706 })).opacity(0.14))
                }
                SurfaceStyle::DangerSoft => {
                    el.bg(Hsla::from(rgb(if is_dark { 0xF87171 } else { 0xDC2626 })).opacity(0.14))
                }
            };
            if *has_border {
                el = el.border_1().border_color(border);
            }
            if *rounded {
                el = el.rounded_lg();
            }
            if *has_border || *rounded {
                el = el.overflow_hidden();
            }
            if *fill {
                el = el.flex_1().w_full().min_h(px(0.0)).overflow_hidden();
            }
            if let Some(mw) = max_width {
                el = el.w_full().max_w(px(*mw));
            }
            for child in children {
                el = el.child(render_ui_node(child, env, cx));
            }
            el.into_any_element()
        }

        UiNode::Scroll {
            id,
            horizontal,
            child,
        } => {
            let handle = env
                .surface
                .scroll_handles
                .get(id)
                .cloned()
                .unwrap_or_else(ScrollHandle::new);
            if *horizontal {
                let viewport = div()
                    .id(ElementId::Name(format!("hscroll-{id}").into()))
                    .w_full()
                    .min_w(px(0.0))
                    .overflow_x_scroll()
                    .track_scroll(&handle)
                    .child(render_ui_node(child, env, cx));
                div()
                    .relative()
                    .w_full()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .child(viewport)
                    .child(Scrollbar::horizontal(&handle))
                    .into_any_element()
            } else {
                let viewport = div()
                    .id(ElementId::Name(format!("scroll-{id}").into()))
                    .flex()
                    .flex_col()
                    .flex_1()
                    .size_full()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .track_scroll(&handle)
                    .child(render_ui_node(child, env, cx));

                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .size_full()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(viewport)
                    .child(Scrollbar::vertical(&handle))
                    .into_any_element()
            }
        }

        UiNode::Split {
            id,
            left_width,
            min_left_width,
            max_left_width,
            left,
            right,
        } => {
            if let UiNode::EmbeddedPreview { slot_id, .. } = right.as_ref()
                && env.active_embedded_slot != Some(slot_id.as_str())
            {
                return render_ui_node(left, env, cx);
            }
            let width = env.pane_widths.get(id).copied().unwrap_or(*left_width);
            let left_el = render_ui_node(left, env, cx);
            let right_el = render_ui_node(right, env, cx);
            let start_resize = Rc::clone(&env.callbacks.on_start_resize);
            render_island_workspace(
                vec![
                    IslandPane::left_sidebar(
                        id.clone(),
                        width,
                        *min_left_width,
                        *max_left_width,
                        left_el,
                    ),
                    IslandPane::center(format!("{id}-right"), right_el),
                ],
                env.active_resize.map(|r| r.pane_id.as_str()),
                move |pane_id, w, min_w, max_w, side, sx, window, cx| {
                    start_resize(pane_id, w, min_w, max_w, side, sx, window, cx);
                },
                cx,
            )
        }

        UiNode::Tabs { id, active, tabs } => {
            let (_, accent_fg, accent_bg) = active_accent_colors(cx);
            let hover_bg = cx.theme().secondary.opacity(0.6);
            let mut tab_bar = div()
                .flex()
                .flex_row()
                .items_center()
                .gap_1()
                .px_2()
                .py_1()
                .flex_shrink_0()
                .border_b_1()
                .border_color(border)
                .bg(cx.theme().secondary.opacity(0.35));

            for tab in tabs {
                let is_active = tab.id == *active;
                let mut pill = div()
                    .id(ElementId::Name(format!("tab-{id}-{}", tab.id).into()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_1()
                    .px_2()
                    .py(px(3.0))
                    .rounded_md()
                    .text_xs()
                    .font_weight(if is_active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if is_active { accent_fg } else { muted });
                if is_active {
                    pill = pill.bg(accent_bg);
                } else {
                    pill = pill.hover(move |s| s.bg(hover_bg));
                }
                if let Some(icon_tok) = tab.icon {
                    pill = pill.child(
                        Icon::new(map_icon(icon_tok))
                            .size(px(12.0))
                            .text_color(if is_active { accent_fg } else { muted }),
                    );
                }
                pill = pill.child(tab.label.clone());
                if let Some(target) = tab.on_select.clone() {
                    let cb = Rc::clone(&env.callbacks.on_dispatch);
                    pill = pill.cursor_pointer().on_click(move |_, window, cx| {
                        cb(target.clone(), window, cx);
                    });
                }
                tab_bar = tab_bar.child(pill);
            }

            let active_body = tabs
                .iter()
                .find(|t| t.id == *active)
                .or_else(|| tabs.first())
                .map(|t| render_ui_node(&t.body, env, cx))
                .unwrap_or_else(|| div().into_any_element());

            div()
                .flex()
                .flex_col()
                .flex_1()
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .child(tab_bar)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(0.0))
                        .min_h(px(0.0))
                        .overflow_hidden()
                        .child(active_body),
                )
                .into_any_element()
        }

        UiNode::Text {
            text,
            size,
            weight,
            tone,
            monospace,
            font_family,
            selectable,
            truncate,
        } => {
            let color = map_tone(*tone, cx);
            let mut el = apply_text_size(div().min_w(px(0.0)).text_color(color), *size);
            el = match weight {
                TextWeight::Normal => el,
                TextWeight::Medium => el.font_weight(FontWeight::MEDIUM),
                TextWeight::Semibold => el.font_weight(FontWeight::SEMIBOLD),
                TextWeight::Bold => el.font_weight(FontWeight::BOLD),
            };
            if let Some(family) = font_family {
                el = el.font_family(SharedString::from(family.clone()));
            } else if *monospace {
                el = el.font_family(cx.theme().mono_font_family.clone());
            }
            if *truncate {
                el = el.truncate().whitespace_nowrap();
            }
            if *selectable && let Some(handle) = env.next_selection_handle() {
                let order = env.next_doc_order();
                el.child(SelectableText::new(handle, text.clone(), Vec::new(), order))
                    .into_any_element()
            } else {
                el.child(text.clone()).into_any_element()
            }
        }

        UiNode::RichText {
            spans,
            size,
            quote_bar,
            indent_level,
            prefix,
            checked,
            monospace,
            margin_top,
            margin_bottom,
            line_height,
            bottom_divider,
        } => {
            let order = env.next_doc_order();
            let handle = env.next_selection_handle();
            render_rich_text(
                spans,
                *size,
                RichTextStyleOpts {
                    quote_bar: *quote_bar,
                    indent_level: *indent_level,
                    checked: *checked,
                    monospace: *monospace,
                    margin_top: (*margin_top > 0.0).then_some(*margin_top),
                    margin_bottom: (*margin_bottom > 0.0).then_some(*margin_bottom),
                    line_height: *line_height,
                    bottom_divider: *bottom_divider,
                },
                prefix.as_deref(),
                env.search,
                false,
                handle,
                order,
                Some(Rc::clone(&env.callbacks.on_open_url)),
                cx,
            )
        }

        UiNode::VirtualText {
            id,
            content,
            highlighted_lines,
            show_line_numbers,
            allow_word_wrap,
            allow_minimap,
            highlight_capability,
            ..
        } => {
            let handle = env
                .surface
                .scroll_handles
                .get(id)
                .cloned()
                .unwrap_or_else(ScrollHandle::new);
            let vt_state = env.surface.virtual_texts.get(id);
            let empty_hl_cache = std::collections::HashMap::new();
            let fallback_grab = Rc::new(std::cell::Cell::new(None));

            // If an external contributor applied a reversible text overlay on this node, render it.
            let active_overlay = vt_state.and_then(|s| s.active_overlay_content());
            let (eff_content, eff_hl) = match active_overlay {
                Some((txt, hl)) => (txt, hl),
                None => (content.as_str(), highlighted_lines.as_deref()),
            };

            let mut missing = Vec::new();
            let el = render_virtual_text(
                VirtualTextProps {
                    id,
                    content: eff_content,
                    highlighted_lines: eff_hl,
                    prepared: vt_state.and_then(|s| s.prepared.as_ref()),
                    viewport_highlights: vt_state
                        .map(|s| &s.viewport_hl_cache)
                        .unwrap_or(&empty_hl_cache),
                    has_highlight_capability: highlight_capability.is_some(),
                    show_line_numbers: *show_line_numbers,
                    font_size: env.text_font_size,
                    highlighted_jump_line: vt_state.and_then(|s| s.highlighted_jump_line),
                    search: env.search,
                    active_match_line: env.active_match_index,
                    word_wrap: *allow_word_wrap && env.word_wrap,
                    show_minimap: *allow_minimap && env.show_minimap,
                    scroll_handle: &handle,
                    selection_handles: &env.surface.selection_handles,
                    minimap_drag_grab_y: vt_state
                        .map(|s| &s.minimap_drag_grab_y)
                        .unwrap_or(&fallback_grab),
                },
                &mut missing,
                cx,
            );

            if !missing.is_empty()
                && let Some(cap) = highlight_capability
            {
                let mut sink = env.pending_hl_slices.borrow_mut();
                for slice_key in missing {
                    sink.push((id.clone(), cap.clone(), slice_key));
                }
            }
            el
        }

        UiNode::VirtualList {
            id,
            items,
            fixed_item_height,
            empty_message,
            max_content_width,
            padding_x,
            padding_y,
            item_gap,
        } => {
            let handle = env
                .surface
                .scroll_handles
                .get(id)
                .cloned()
                .unwrap_or_else(ScrollHandle::new);
            let synced_active_idx = env.surface.synced_list_active.get(id).copied();
            let dispatch = Rc::clone(&env.callbacks.on_dispatch);
            render_virtual_list(
                id,
                items,
                *fixed_item_height,
                VirtualListLayoutOpts {
                    max_content_width: *max_content_width,
                    padding_x: *padding_x,
                    padding_y: *padding_y,
                    item_gap: *item_gap,
                },
                empty_message.as_deref(),
                &handle,
                env.search,
                env.active_match_index,
                synced_active_idx,
                |child, _idx| render_ui_node(child, env, cx),
                move |target, window, cx| dispatch(target, window, cx),
                cx,
            )
        }

        UiNode::DataGrid {
            id,
            columns,
            rows,
            sort_col,
            sort_asc,
            striped,
            compact,
            show_header,
            empty_message,
            on_sort,
        } => {
            let handle = env
                .surface
                .scroll_handles
                .get(id)
                .cloned()
                .unwrap_or_else(ScrollHandle::new);
            let selected_cell = env.surface.grid_selections.get(id).copied();
            let dispatch = Rc::clone(&env.callbacks.on_dispatch);
            let select_cell = Rc::clone(&env.callbacks.on_select_cell);
            render_data_grid(
                id,
                columns,
                rows,
                *sort_col,
                *sort_asc,
                *striped,
                *compact,
                *show_header,
                empty_message.as_deref(),
                on_sort.as_ref(),
                selected_cell,
                &handle,
                env.search,
                env.active_match_index,
                |child| render_ui_node(child, env, cx),
                move |target, window, cx| dispatch(target, window, cx),
                move |gid, r, c, window, cx| select_cell(gid, r, c, window, cx),
                cx,
            )
        }

        UiNode::RichTable {
            id,
            headers,
            rows,
            alignments,
            expandable,
        } => {
            let handle = env
                .surface
                .scroll_handles
                .get(id)
                .cloned()
                .unwrap_or_else(ScrollHandle::new);
            render_rich_table_inline(
                id,
                headers,
                rows,
                alignments,
                *expandable,
                &handle,
                env.search,
                env.strings,
                &env.callbacks.on_open_url,
                &env.callbacks.on_open_table_modal,
                cx,
            )
        }

        UiNode::MediaStage {
            id,
            source,
            width,
            height,
            interactive,
            max_height,
            caption,
            on_click,
        } => {
            let (prepared_surface, inferred_w, inferred_h) = resolve_media_surface(id, source, env);
            let eff_w = width.or(inferred_w).unwrap_or(800);
            let eff_h = height.or(inferred_h).unwrap_or(600);

            if *interactive {
                let stage = env
                    .surface
                    .media_stages
                    .get(id)
                    .cloned()
                    .unwrap_or_default();
                let transform = env
                    .surface
                    .media_transforms
                    .get(id)
                    .copied()
                    .unwrap_or_default();
                let checkerboard = env
                    .surface
                    .media_checkerboards
                    .get(id)
                    .copied()
                    .unwrap_or(false);

                let mid_w = id.clone();
                let cb_wheel = Rc::clone(&env.callbacks.on_media_wheel);
                let mid_d = id.clone();
                let cb_down = Rc::clone(&env.callbacks.on_media_down);
                let mid_m = id.clone();
                let cb_move = Rc::clone(&env.callbacks.on_media_move);
                let mid_u = id.clone();
                let cb_up = Rc::clone(&env.callbacks.on_media_up);

                render_interactive_media_stage(
                    id,
                    prepared_surface,
                    eff_w,
                    eff_h,
                    &stage,
                    transform,
                    checkerboard,
                    MediaStageCallbacks {
                        on_wheel_zoom: Box::new(move |dir, pos, w, cx| {
                            cb_wheel(mid_w.clone(), dir, pos, w, cx);
                        }),
                        on_mouse_down: Box::new(move |pos, clicks, w, cx| {
                            cb_down(mid_d.clone(), pos, clicks, w, cx);
                        }),
                        on_mouse_move: Box::new(move |pos, w, cx| {
                            cb_move(mid_m.clone(), pos, w, cx);
                        }),
                        on_mouse_up: Box::new(move |w, cx| {
                            cb_up(mid_u.clone(), w, cx);
                        }),
                    },
                    env.strings,
                    cx,
                )
            } else {
                let click_cb = on_click.clone().map(|target| {
                    let dispatch = Rc::clone(&env.callbacks.on_dispatch);
                    Box::new(move |w: &mut Window, cx: &mut App| {
                        dispatch(target.clone(), w, cx);
                    }) as Box<dyn Fn(&mut Window, &mut App) + 'static>
                });
                render_inline_media(
                    id,
                    prepared_surface,
                    width.or(inferred_w),
                    height.or(inferred_h),
                    *max_height,
                    caption.as_deref(),
                    click_cb,
                    cx,
                )
            }
        }

        UiNode::PageFlow {
            id,
            pages,
            default_fit,
            sync_thumb_list_id,
            empty_message,
        } => {
            let handle = env
                .surface
                .scroll_handles
                .get(id)
                .cloned()
                .unwrap_or_else(ScrollHandle::new);
            let fallback_state;
            let state = if let Some(st) = env.surface.page_flows.get(id) {
                st
            } else {
                let dims = pages.iter().map(|p| (p.width, p.height)).collect();
                fallback_state = PageFlowState::new(*default_fit, sync_thumb_list_id.clone(), dims);
                &fallback_state
            };

            let fid_z = id.clone();
            let fid_d = id.clone();
            let fid_m = id.clone();
            let fid_u = id.clone();
            let cb_zoom = Rc::clone(&env.callbacks.on_page_flow_zoom);
            let cb_scroll = Rc::clone(&env.callbacks.on_page_flow_scroll);
            let cb_down = Rc::clone(&env.callbacks.on_page_flow_down);
            let cb_move = Rc::clone(&env.callbacks.on_page_flow_move);
            let cb_up = Rc::clone(&env.callbacks.on_page_flow_up);

            render_page_flow(
                id,
                pages,
                state,
                empty_message.as_deref(),
                &handle,
                env.search,
                env.active_match_index,
                |page| resolve_media_surface(&page.id, &page.source, env).0,
                PageFlowCallbacks {
                    on_wheel_zoom: Box::new(move |dir, pos, w, cx| {
                        cb_zoom(fid_z.clone(), dir, pos, w, cx)
                    }),
                    on_scroll_activity: Box::new(move |w, cx| cb_scroll(w, cx)),
                    on_mouse_down: Box::new(move |pos, clicks, w, cx| {
                        cb_down(fid_d.clone(), pos, clicks, w, cx)
                    }),
                    on_mouse_move: Box::new(move |pos, w, cx| cb_move(fid_m.clone(), pos, w, cx)),
                    on_mouse_up: Box::new(move |w, cx| cb_up(fid_u.clone(), w, cx)),
                },
                cx,
            )
        }

        UiNode::VectorCanvas {
            width,
            height,
            shapes,
        } => render_vector_canvas(*width, *height, shapes, cx),

        UiNode::Button {
            id,
            label,
            icon,
            custom_svg,
            tooltip,
            primary,
            active,
            ghost,
            disabled,
            binding,
            action,
        } => {
            let live_active =
                resolve_bound_bool(&env.surface.surface_states, binding.as_ref(), *active);
            let live_icon =
                resolve_bound_icon(&env.surface.surface_states, binding.as_ref(), *icon);

            if let Some(svg_raw) = custom_svg.as_deref() {
                let (_, accent_fg, accent_bg) = active_accent_colors(cx);
                let text_col = if *primary || live_active {
                    accent_fg
                } else {
                    fg
                };
                let bg_col = if *primary || live_active {
                    accent_bg
                } else if *ghost {
                    gpui_kit::transparent_black()
                } else {
                    cx.theme().secondary.opacity(0.6)
                };
                let hover_bg = cx.theme().secondary.opacity(0.8);
                let mut el = div()
                    .id(ElementId::Name(format!("ui-btn-{id}").into()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .h(px(26.0))
                    .px(px(8.0))
                    .rounded_md()
                    .bg(bg_col)
                    .text_xs()
                    .text_color(text_col)
                    .flex_shrink_0();
                if let Some(svg_el) = render_custom_svg_icon(svg_raw, 14.0, text_col, cx) {
                    el = el.child(svg_el);
                }
                if let Some(lbl) = label {
                    el = el.child(lbl.clone());
                }
                if *disabled {
                    el = el.opacity(0.45);
                } else {
                    let target = action.clone();
                    let dispatch = Rc::clone(&env.callbacks.on_dispatch);
                    el = el.cursor_pointer().hover(move |s| s.bg(hover_bg)).on_click(
                        move |_, window, cx| {
                            dispatch(target.clone(), window, cx);
                        },
                    );
                }
                return el.into_any_element();
            }

            let variant = if *primary {
                islands_primary_variant(cx)
            } else if live_active {
                active_toggle_variant(true, cx)
            } else if *ghost {
                ButtonVariant::Ghost
            } else {
                ButtonVariant::Secondary
            };
            let mut btn =
                Button::new(ElementId::Name(format!("ui-btn-{id}").into())).with_variant(variant);
            btn = if *ghost && label.is_none() {
                btn.xsmall()
            } else {
                btn.compact()
            };
            if let Some(tok) = live_icon {
                btn = btn.icon(map_icon(tok));
            }
            if let Some(lbl) = label {
                btn = btn.label(lbl.clone());
            }
            if let Some(tip) = tooltip {
                btn = btn.tooltip(tip.clone());
            }
            if *disabled {
                btn = btn.disabled(true);
            } else {
                let target = action.clone();
                let dispatch = Rc::clone(&env.callbacks.on_dispatch);
                btn = btn.on_click(move |_, window, cx| {
                    dispatch(target.clone(), window, cx);
                });
            }
            btn.into_any_element()
        }

        UiNode::DynamicText {
            fallback,
            binding,
            size,
            weight,
            tone,
            monospace,
            truncate,
        } => {
            let live_text =
                resolve_bound_string(&env.surface.surface_states, Some(binding), fallback);
            let mut el = apply_text_size(div(), *size).text_color(map_tone(*tone, cx));
            el = match weight {
                TextWeight::Normal => el.font_weight(FontWeight::NORMAL),
                TextWeight::Medium => el.font_weight(FontWeight::MEDIUM),
                TextWeight::Semibold => el.font_weight(FontWeight::SEMIBOLD),
                TextWeight::Bold => el.font_weight(FontWeight::BOLD),
            };
            if *monospace {
                el = el.font_family(cx.theme().mono_font_family.clone());
            }
            if *truncate {
                el = el.truncate();
            }
            el.flex_shrink_0().child(live_text).into_any_element()
        }

        UiNode::Slider {
            id,
            value,
            min,
            max,
            step,
            width,
            disabled,
            binding,
            on_change,
            on_drag_start,
            on_commit,
        } => {
            let drag_val = env.surface.slider_drags.get(id).copied();
            let live_max = resolve_bound_max(&env.surface.surface_states, binding.as_ref(), *max);
            let live_val = drag_val.unwrap_or_else(|| {
                resolve_bound_f64(&env.surface.surface_states, binding.as_ref(), *value)
            });
            let bounds_cell = env
                .surface
                .slider_bounds
                .get(id)
                .cloned()
                .unwrap_or_else(|| Rc::new(std::cell::Cell::new(None)));

            render_slider(
                id,
                live_val,
                *min,
                live_max,
                *step,
                *width,
                *disabled,
                bounds_cell,
                drag_val.is_some(),
                on_change.clone(),
                on_drag_start.as_deref().cloned(),
                on_commit.as_deref().cloned(),
                Rc::clone(&env.callbacks.on_slider_drag_start),
                cx,
            )
        }

        UiNode::Toggle {
            id,
            label,
            checked,
            disabled,
            binding,
            on_change,
        } => {
            let live_checked =
                resolve_bound_bool(&env.surface.surface_states, binding.as_ref(), *checked);
            render_toggle(
                id,
                label.as_deref(),
                live_checked,
                *disabled,
                on_change.clone(),
                Rc::clone(&env.callbacks.on_dispatch),
                cx,
            )
        }

        UiNode::Select {
            id,
            icon,
            selected,
            options,
            placeholder,
            width,
            disabled,
            binding,
            on_change,
        } => {
            let live_selected =
                resolve_bound_string(&env.surface.surface_states, binding.as_ref(), selected);
            let live_opts =
                resolve_bound_options(&env.surface.surface_states, binding.as_ref(), options);
            let is_open = env.surface.open_select_id.as_deref() == Some(id.as_str());
            render_select(
                id,
                *icon,
                &live_selected,
                live_opts,
                placeholder.as_deref(),
                *width,
                *disabled,
                is_open,
                on_change.clone(),
                Rc::clone(&env.callbacks.on_select_open),
                Rc::clone(&env.callbacks.on_dispatch),
                cx,
            )
        }

        UiNode::Input { id, .. } => {
            if let Some((entity, _)) = env.surface.text_inputs.get(id) {
                Input::new(entity).small().into_any_element()
            } else {
                div().into_any_element()
            }
        }

        UiNode::Badge { text, tone } => {
            let color = map_tone(*tone, cx);
            let bg = match tone {
                UiTone::Default | UiTone::Muted => cx.theme().secondary.opacity(0.65),
                UiTone::Accent => active_accent_colors(cx).2,
                UiTone::Warning => {
                    Hsla::from(rgb(if is_dark { 0xFBBF24 } else { 0xD97706 })).opacity(0.16)
                }
                UiTone::Danger => {
                    Hsla::from(rgb(if is_dark { 0xF87171 } else { 0xDC2626 })).opacity(0.16)
                }
            };
            div()
                .px_2()
                .py(px(2.0))
                .rounded_full()
                .bg(bg)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .flex_shrink_0()
                .child(text.clone())
                .into_any_element()
        }

        UiNode::Icon { icon, size, tone } => Icon::new(map_icon(*icon))
            .size(px(size.max(10.0)))
            .text_color(map_tone(*tone, cx))
            .into_any_element(),

        UiNode::SvgIcon { svg, size, tone } => render_svg_icon_node(svg, *size, *tone, cx),

        UiNode::Divider => div()
            .w_full()
            .h(px(1.0))
            .bg(border)
            .flex_shrink_0()
            .into_any_element(),

        UiNode::EmbeddedPreview {
            slot_id,
            target,
            title_override,
            ..
        } => {
            if let Some(render_emb) = env.render_embedded {
                render_emb(slot_id, target, title_override.as_deref(), cx)
            } else {
                div().into_any_element()
            }
        }

        UiNode::WebFrame {
            id,
            source,
            checkerboard_bg,
            ..
        } => {
            let bounds_cell = Rc::clone(&env.surface.webview_bounds);
            let probe = canvas(
                move |bounds, _, _| {
                    bounds_cell.set(Some(bounds));
                },
                |_, _, _, _| {},
            )
            .size_full();

            let status_msg = if !env.webview_supported {
                Some(env.strings.webview_unavailable.to_string())
            } else if let Some(err) = env.webview_error {
                Some(format!("{}: {err}", env.strings.webview_unavailable))
            } else if !env.webview_visible {
                Some(match source {
                    WebFrameSource::Url { url } => {
                        format!("{} ({url})", env.strings.webview_loading)
                    }
                    _ => env.strings.webview_loading.to_string(),
                })
            } else {
                None
            };

            let mut host_box = div()
                .id(ElementId::Name(format!("webframe-{id}").into()))
                .relative()
                .flex()
                .flex_1()
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .bg(if *checkerboard_bg {
                    Hsla::from(rgb(if is_dark { 0x1E2025 } else { 0xF5F6F8 }))
                } else {
                    cx.theme().background
                });

            if *checkerboard_bg {
                host_box = host_box.child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(media_stage::checkerboard_canvas(is_dark)),
                );
            }

            host_box = host_box.child(div().absolute().inset_0().child(probe));

            if let Some(msg) = status_msg {
                host_box = host_box.child(
                    div()
                        .flex()
                        .flex_1()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .p_4()
                        .text_xs()
                        .text_color(if env.webview_error.is_some() {
                            fg
                        } else {
                            muted
                        })
                        .child(msg),
                );
            }

            host_box.into_any_element()
        }

        UiNode::NativeSurface {
            id,
            visible,
            dark_backdrop,
            fallback,
            ..
        } => {
            if env.failed_surfaces.contains(id) {
                if let Some(fb) = fallback {
                    return render_ui_node(fb, env, cx);
                }
                return div()
                    .flex()
                    .flex_1()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .text_color(muted)
                    .child("Native surface unavailable")
                    .into_any_element();
            }

            if !*visible {
                return div().w(px(0.0)).h(px(0.0)).into_any_element();
            }

            let bounds_cell = Rc::clone(&env.surface.surface_bounds);
            let probe = canvas(
                move |bounds, _, _| {
                    bounds_cell.set(Some(bounds));
                },
                |_, _, _, _| {},
            )
            .size_full();

            let backdrop = if *dark_backdrop {
                gpui_kit::black()
            } else {
                cx.theme().background
            };

            div()
                .id(ElementId::Name(format!("native-surface-{id}").into()))
                .relative()
                .flex()
                .flex_1()
                .size_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .bg(backdrop)
                .child(div().absolute().inset_0().child(probe))
                .into_any_element()
        }
    }
}

fn resolve_media_surface<'a>(
    media_id: &str,
    source: &MediaSource,
    env: &'a UiRenderEnv<'a>,
) -> (Option<PreparedMediaSurface<'a>>, Option<u32>, Option<u32>) {
    // 1. Native multi-frame animated GIF/APNG/WebP (already carries any active D4 transform).
    if let Some(anim) = env.surface.animated_rasters.get(media_id) {
        return (
            Some(PreparedMediaSurface::Rendered(
                &anim.active,
                anim.frame_index,
            )),
            None,
            None,
        );
    }

    // 2. Transformed static raster GPU RenderImage takes precedence when rotated/flipped.
    if let Some((render_img, _)) = env.surface.transformed_rasters.get(media_id) {
        return (
            Some(PreparedMediaSurface::Rendered(render_img, 0)),
            None,
            None,
        );
    }

    // 3. Dynamically rasterized pure-Rust SVG takes precedence when present for this node/blob.
    if let Some((render_img, _)) = env.surface.rendered_svgs.get(media_id) {
        return (
            Some(PreparedMediaSurface::Rendered(render_img, 0)),
            None,
            None,
        );
    }

    match source {
        MediaSource::Blob { blob_id, .. } => {
            if let Some(anim) = env.surface.animated_rasters.get(blob_id) {
                return (
                    Some(PreparedMediaSurface::Rendered(
                        &anim.active,
                        anim.frame_index,
                    )),
                    None,
                    None,
                );
            }
            if let Some((render_img, _)) = env.surface.rendered_svgs.get(blob_id) {
                return (
                    Some(PreparedMediaSurface::Rendered(render_img, 0)),
                    None,
                    None,
                );
            }
            if let Some(img) = env.surface.blob_images.get(blob_id) {
                return (Some(PreparedMediaSurface::Raster(img)), None, None);
            }
            (None, None, None)
        }
        MediaSource::FilePath { path } => {
            if let Some(anim) = env.surface.animated_rasters.get(path) {
                let dims = env.surface.file_images.get(path).map(|(_, w, h)| (*w, *h));
                return (
                    Some(PreparedMediaSurface::Rendered(
                        &anim.active,
                        anim.frame_index,
                    )),
                    dims.map(|d| d.0),
                    dims.map(|d| d.1),
                );
            }
            if let Some((img, w, h)) = env.surface.file_images.get(path) {
                (Some(PreparedMediaSurface::Raster(img)), Some(*w), Some(*h))
            } else {
                (None, None, None)
            }
        }
        MediaSource::RemoteUrl { url } => {
            if let Some(anim) = env.surface.animated_rasters.get(url) {
                let dims = env.surface.remote_images.get(url).map(|(_, w, h)| (*w, *h));
                return (
                    Some(PreparedMediaSurface::Rendered(
                        &anim.active,
                        anim.frame_index,
                    )),
                    dims.map(|d| d.0),
                    dims.map(|d| d.1),
                );
            }
            if let Some((render_img, _)) = env.surface.rendered_svgs.get(url) {
                return (
                    Some(PreparedMediaSurface::Rendered(render_img, 0)),
                    None,
                    None,
                );
            }
            if let Some((img, w, h)) = env.surface.remote_images.get(url) {
                (Some(PreparedMediaSurface::Raster(img)), Some(*w), Some(*h))
            } else {
                (None, None, None)
            }
        }
        MediaSource::SvgMarkup { .. } => (None, None, None),
    }
}
