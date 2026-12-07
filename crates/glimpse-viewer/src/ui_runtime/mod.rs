pub mod controls;
pub mod data_grid;
pub mod error_panel;
pub mod media_stage;
mod nodes_layout;
mod nodes_widgets;
pub mod page_flow;
pub mod rich_table;
pub mod rich_text;
pub mod virtual_list;
pub mod virtual_text;

use std::{ops::Range, rc::Rc};

use glimpse_core::{EmbeddedTarget, EventTarget, IconToken, UiNode, UiTone};
use gpui_kit::{
    assets::IconName as LucideIcon,
    base::TextSelectionHandle,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{ButtonCustomVariant, ButtonVariant},
        input::Input,
    },
    *,
};
use regex::{Regex, RegexBuilder};

use crate::{
    islands::{ActivePaneResize, ResizeSide},
    state::ViewSurfaceState,
    ui_runtime::{
        controls::{SelectOpenFn, SliderDragStartFn},
        rich_table::OpenTableModalFn,
        rich_text::{OpenUrlFn, render_vector_canvas},
        virtual_list::VirtualListLayoutOpts,
        virtual_text::ViewportSliceKey,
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
    pub maintenance_wake: &'a std::sync::Arc<crate::ipc_queue::AsyncWakeSignal>,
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
    pub(super) fn next_doc_order(&self) -> u64 {
        let cur = self.doc_order_counter.get();
        self.doc_order_counter.set(cur.saturating_add(1));
        cur
    }

    pub(super) fn next_selection_handle(&self) -> Option<TextSelectionHandle> {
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
    let border = cx.theme().border.opacity(0.55);

    match node {
        UiNode::Stack { .. } => nodes_layout::render_stack_node(node, env, cx),
        UiNode::Scroll {
            id,
            horizontal,
            child,
        } => nodes_layout::render_scroll_node(id, *horizontal, child, env, cx),
        UiNode::Split { .. } => nodes_layout::render_split_node(node, env, cx),
        UiNode::Tabs { id, active, tabs } => {
            nodes_layout::render_tabs_node(id, active, tabs, env, cx)
        }
        UiNode::Text { .. } => nodes_widgets::render_text_node(node, env, cx),
        UiNode::RichText { .. } => nodes_widgets::render_rich_text_node(node, env, cx),
        UiNode::VirtualText { .. } => nodes_widgets::render_virtual_text_node(node, env, cx),
        UiNode::VirtualList {
            id,
            items,
            fixed_item_height,
            empty_message,
            max_content_width,
            padding_x,
            padding_y,
            item_gap,
        } => nodes_layout::render_virtual_list_node(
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
            env,
            cx,
        ),
        UiNode::DataGrid { .. } => nodes_layout::render_data_grid_node(node, env, cx),
        UiNode::RichTable {
            id,
            headers,
            rows,
            alignments,
            expandable,
        } => nodes_layout::render_rich_table_node(
            id,
            headers,
            rows,
            alignments,
            *expandable,
            env,
            cx,
        ),
        UiNode::MediaStage { .. } => nodes_widgets::render_media_stage_node(node, env, cx),
        UiNode::PageFlow { .. } => nodes_widgets::render_page_flow_node(node, env, cx),
        UiNode::VectorCanvas {
            width,
            height,
            shapes,
        } => render_vector_canvas(*width, *height, shapes, cx),
        UiNode::Button { .. } => nodes_widgets::render_button_node(node, env, cx),
        UiNode::DynamicText { .. } => nodes_widgets::render_dynamic_text_node(node, env, cx),
        UiNode::Slider { .. } => nodes_widgets::render_slider_node(node, env, cx),
        UiNode::Select { .. } => nodes_widgets::render_select_node(node, env, cx),
        UiNode::Input { id, .. } => {
            if let Some((entity, _)) = env.surface.text_inputs.get(id) {
                Input::new(entity).small().into_any_element()
            } else {
                div().into_any_element()
            }
        }
        UiNode::Badge { text, tone } => nodes_widgets::render_badge_node(text, *tone, cx),
        UiNode::Icon { icon, size, tone } => Icon::new(map_icon(*icon))
            .size(px(size.max(10.0)))
            .text_color(map_tone(*tone, cx))
            .into_any_element(),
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
        } => nodes_layout::render_web_frame_node(id, source, *checkerboard_bg, env, cx),
        UiNode::NativeSurface {
            id,
            visible,
            dark_backdrop,
            fallback,
            ..
        } => nodes_layout::render_native_surface_node(
            id,
            *visible,
            *dark_backdrop,
            fallback.as_deref(),
            env,
            cx,
        ),
    }
}
