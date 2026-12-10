use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    ops::Range,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::AtomicU64,
        mpsc::{Receiver, Sender},
    },
    time::Instant,
};

use glimpse_core::{
    EmbeddedTarget, EventTarget, HotkeyConfig, InlineSpan, Locale, MediaSource, PluginPrefsStore,
    PluginView, PreviewCache, PreviewErrorInfo, StyledSpan, SurfaceStateSnapshot, TableAlignment,
    ThemePreference, WebFrameSource,
};
use gpui_kit::{base::TextSelectionHandle, component::input::InputState, *};

use crate::{
    ipc_queue::AsyncWakeSignal,
    islands::ActivePaneResize,
    native_surface::{ActiveNativeSurface, NativeSurfaceHost},
    ui_runtime::{
        SearchMatcher, SearchOptions,
        media_stage::{AnimatedRasterState, ImageStageState, ImageTransform},
        page_flow::PageFlowState,
        virtual_text::{DEFAULT_TEXT_FONT_SIZE, PreparedTextView, ViewportSliceKey},
    },
    webview::NativeWebViewHost,
    worker_client::WorkerClient,
};

pub const PANE_INSPECTOR: &str = "inspector";
/// Private-memory ceiling (32 MiB) above which an idle resident `glimpse-worker` is recycled
/// after hiding the viewer and replaced with a fresh low-memory standby.
pub const WORKER_RECYCLE_THRESHOLD_BYTES: u64 = 32 * 1024 * 1024;
/// Brief grace window before uncloaking a loading shell so fast decodes (<80ms) appear
/// directly with final content and zero "Loading preview..." flash.
pub const REVEAL_GRACE_MS: u64 = 80;
/// Hard safety ceiling before unconditionally uncloaking a Windows overlay if `on_next_frame`
/// is ever delayed by DWM/driver scheduling.
#[cfg(target_os = "windows")]
pub const UNCLOAK_FAILSAFE_MS: u64 = 120;
pub const MAX_VIEWPORT_HL_CACHE_ENTRIES: usize = 512;
/// Hard ceiling on recursive `EmbeddedPreview` nesting (e.g. Folder -> Archive -> Archive -> File).
pub const MAX_EMBEDDED_DEPTH: usize = 4;

/// Unified address targeting either the root preview surface or a nested embedded pane at `depth`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SurfaceTarget {
    Root,
    Embedded(usize),
}

impl SurfaceTarget {
    /// Returns the child depth opened from this target (`Root` -> `0`, `Embedded(d)` -> `d + 1`).
    pub const fn child_depth(self) -> usize {
        match self {
            Self::Root => 0,
            Self::Embedded(d) => d + 1,
        }
    }
}

/// Reversible text/highlight overlay applied to a `UiNode::VirtualText` node by any external
/// contributor capability returning `ContributorActionResponse::ReplaceVirtualText`.
pub struct VirtualTextOverlay {
    pub plugin_id: String,
    pub capability: String,
    pub action_id: String,
    pub enabled: bool,
    pub content: String,
    pub highlighted_lines: Option<Vec<Vec<StyledSpan>>>,
    pub active_label: Option<String>,
}

/// Active background contributor capability invocation attached to a view surface.
pub struct BusyContributorJob {
    pub plugin_id: String,
    pub action_id: String,
    pub busy_label: Option<String>,
}

/// Per-`UiNode::VirtualText` transient interaction, scroll, highlight-cache, and overlay state.
pub struct VirtualTextSurface {
    pub prepared: Option<PreparedTextView>,
    pub last_scroll_x: f32,
    pub last_max_scroll_x: f32,
    pub last_scroll_y: f32,
    pub last_max_scroll_y: f32,
    pub last_viewport_h: f32,
    pub last_viewport_w: f32,
    pub selected_all: bool,
    pub highlighted_jump_line: Option<usize>,
    pub minimap_drag_grab_y: Rc<Cell<Option<f32>>>,
    pub viewport_hl_cache: HashMap<ViewportSliceKey, Vec<(Range<usize>, HighlightStyle)>>,
    pub viewport_hl_inflight: HashSet<ViewportSliceKey>,
    pub overlay: Option<VirtualTextOverlay>,
}

impl Default for VirtualTextSurface {
    fn default() -> Self {
        Self {
            prepared: None,
            last_scroll_x: 0.0,
            last_max_scroll_x: 0.0,
            last_scroll_y: 0.0,
            last_max_scroll_y: 0.0,
            last_viewport_h: 0.0,
            last_viewport_w: 0.0,
            selected_all: false,
            highlighted_jump_line: None,
            minimap_drag_grab_y: Rc::new(Cell::new(None)),
            viewport_hl_cache: HashMap::new(),
            viewport_hl_inflight: HashSet::new(),
            overlay: None,
        }
    }
}

impl VirtualTextSurface {
    pub fn active_overlay_content(&self) -> Option<(&str, Option<&[Vec<StyledSpan>]>)> {
        let ov = self.overlay.as_ref()?;
        if ov.enabled && !ov.content.is_empty() {
            Some((ov.content.as_str(), ov.highlighted_lines.as_deref()))
        } else {
            None
        }
    }
}

/// Active `UiNode::WebFrame` descriptor detected during surface preparation (zero WebView process
/// is spawned unless a plugin emits a `UiNode::WebFrame`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveWebFrame {
    pub id: String,
    pub source: WebFrameSource,
    pub checkerboard_bg: bool,
    pub wait_ipc_ready: bool,
}

/// Cached rasterized SVG paired with its `(device_w, device_h, canonical_transform_code)` key.
pub type RenderedSvgEntry = (Arc<RenderImage>, (u32, u32, u8));

/// Multi-format visual media rendered inside the host full-window Lightbox modal.
pub enum LightboxMedia {
    Raster {
        image: Arc<Image>,
        transformed: Option<(Arc<RenderImage>, u8)>,
    },
    Svg {
        raw_bytes: Vec<u8>,
        parsed: Option<(Arc<ParsedSvg>, u8)>,
        rendered: Option<RenderedSvgEntry>,
    },
    Animated {
        anim: AnimatedRasterState,
        raw_bytes: Option<Vec<u8>>,
        format: glimpse_core::ImageFormatKind,
    },
}

pub struct LightboxState {
    pub media: LightboxMedia,
    pub caption: String,
    pub width: u32,
    pub height: u32,
    pub stage: ImageStageState,
    pub transform: ImageTransform,
    pub checkerboard: bool,
}

/// Host-native full-window preview modal for expanded `UiNode::RichTable` cards.
pub struct TableModalState {
    pub headers: Vec<Vec<InlineSpan>>,
    pub rows: Vec<Vec<Vec<InlineSpan>>>,
    pub alignments: Vec<TableAlignment>,
    pub h_scroll: ScrollHandle,
    pub v_scroll: ScrollHandle,
}

/// A single viewport-highlighted slice paired with its GPUI style runs.
pub type ViewportHighlightEntry = (ViewportSliceKey, Vec<(Range<usize>, HighlightStyle)>);

/// Async viewport highlight result returned from `glimpse-worker`'s highlight capability provider.
pub struct ViewportHighlightResult {
    pub generation: u64,
    pub target: SurfaceTarget,
    pub node_id: String,
    pub entries: Vec<ViewportHighlightEntry>,
}

/// Generic, 100% format-blind GPUI rendering state for any [`PluginView`] tree.
/// Resetting `ViewSurfaceState::default()` guarantees zero state leak across file switches.
#[derive(Default)]
pub struct ViewSurfaceState {
    pub blob_images: HashMap<String, Arc<Image>>,
    pub file_images: HashMap<String, (Arc<Image>, u32, u32)>,
    pub remote_images: HashMap<String, (Arc<Image>, u32, u32)>,
    pub pending_remote_images: usize,
    /// Raw SVG bytes keyed by media_id (or blob_id) for dynamic zoom×DPI re-rasterization.
    pub svg_sources: HashMap<String, Vec<u8>>,
    /// Pure-Rust `usvg` parsed SVG trees keyed by `(media_id, canonical_transform_code)`.
    pub parsed_svgs: HashMap<String, (Arc<ParsedSvg>, u8)>,
    /// Rasterized GPU `RenderImage` cache keyed by media_id + `(device_w, device_h, canonical_transform_code)`.
    pub rendered_svgs: HashMap<String, RenderedSvgEntry>,
    /// Source descriptors of all `MediaStage` nodes for raster transforms and Lightbox expansion.
    pub media_sources: HashMap<String, MediaSource>,
    /// Sniffed/parsed natural pixel dimensions `(w, h)` keyed by media_id for accurate fit/zoom math.
    pub media_dims: HashMap<String, (u32, u32)>,
    /// Transformed raster GPU `RenderImage` cache keyed by `(media_id -> (RenderImage, canonical_code))`.
    pub transformed_rasters: HashMap<String, (Arc<RenderImage>, u8)>,
    /// Native multi-frame animated GIF/APNG/WebP playback states keyed by media_id (or blob_id/path/url).
    pub animated_rasters: HashMap<String, AnimatedRasterState>,
    pub media_stages: HashMap<String, ImageStageState>,
    pub media_transforms: HashMap<String, ImageTransform>,
    pub media_checkerboards: HashMap<String, bool>,
    pub page_flows: HashMap<String, PageFlowState>,
    /// Live active item indices synced into sidebar `VirtualList` widgets (e.g. PDF thumbnails).
    pub synced_list_active: HashMap<String, usize>,
    pub scroll_handles: HashMap<String, ScrollHandle>,
    pub virtual_texts: HashMap<String, VirtualTextSurface>,
    pub busy_contributor: Option<BusyContributorJob>,
    pub grid_selections: HashMap<String, (usize, usize)>,
    pub text_inputs: HashMap<String, (Entity<InputState>, String)>,
    pub input_subscriptions: Vec<Subscription>,
    pub selection_handles: Vec<TextSelectionHandle>,
    pub selection_subscriptions: Vec<Subscription>,
    /// Layout bounds cells & live drag overrides for pure-GPUI `UiNode::Slider` controls.
    pub slider_bounds: HashMap<String, Rc<Cell<Option<Bounds<Pixels>>>>>,
    pub slider_drags: HashMap<String, f64>,
    /// Currently expanded pure-GPUI `Select` popover ID (dismissed on outside click / selection).
    pub open_select_id: Option<String>,
    pub webview_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub active_webframe: Option<ActiveWebFrame>,
    /// Layout bounds probe, active descriptor, and polled live states for `UiNode::NativeSurface`.
    pub surface_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub active_native_surface: Option<ActiveNativeSurface>,
    pub surface_states: HashMap<String, SurfaceStateSnapshot>,
    pub sidebar_open: Option<bool>,
    pub lightbox: Option<LightboxState>,
    pub table_modal: Option<TableModalState>,
    /// Cached host basic Inspector fields computed once on view load (avoids 60fps disk probing).
    pub host_basic_fields: Vec<glimpse_core::InspectorField>,
}

/// Nested preview state mounted inside a container plugin's `UiNode::EmbeddedPreview` slot.
pub struct EmbeddedSlotState {
    pub slot_id: String,
    pub target: EmbeddedTarget,
    pub title_override: Option<String>,
    pub on_close: Option<glimpse_core::EventTarget>,
    pub view: Option<Arc<PluginView>>,
    pub loading: bool,
    pub error: Option<PreviewErrorInfo>,
    pub temp_file_to_cleanup: Option<PathBuf>,
    pub surface: ViewSurfaceState,
    pub decode_generation: u64,
}

impl EmbeddedSlotState {
    pub fn target_path(&self) -> &PathBuf {
        match &self.target {
            EmbeddedTarget::Path { path } | EmbeddedTarget::TempFile { path, .. } => path,
        }
    }

    pub fn display_label(&self) -> String {
        if let Some(title) = self.title_override.as_deref()
            && !title.trim().is_empty()
        {
            return title.to_string();
        }
        if let Some(v) = &self.view
            && !v.title.trim().is_empty()
        {
            return v.title.clone();
        }
        self.target_path()
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.target_path().display().to_string())
    }
}

/// Interactive in-document search bar & match navigation state for native GPUI surfaces.
pub struct SearchState {
    pub show: bool,
    pub input: Entity<InputState>,
    pub query: String,
    pub options: SearchOptions,
    pub matcher: SearchMatcher,
    pub match_positions: Vec<usize>,
    pub active_match: usize,
}

/// Compact inline Go-to-Line (`Ctrl+G` / `Cmd+G`) jump bar state.
pub struct GoToLineState {
    pub show: bool,
    pub input: Entity<InputState>,
}

/// Persistent user view preferences preserved across file switches.
pub struct ViewerPreferences {
    pub word_wrap: bool,
    pub show_minimap: bool,
    pub text_font_size: f32,
    pub show_spotter: bool,
    pub pinned: bool,
    pub topmost: bool,
}

impl Default for ViewerPreferences {
    fn default() -> Self {
        Self {
            word_wrap: false,
            show_minimap: true,
            text_font_size: DEFAULT_TEXT_FONT_SIZE,
            show_spotter: false,
            pinned: false,
            topmost: true,
        }
    }
}

/// Window-level captured slider drag state so pointer tracking continues seamlessly even when the
/// user drags outside the 22px slider bar or beyond the preview window bounds.
pub struct ActiveSliderDrag {
    pub target: SurfaceTarget,
    pub slider_id: String,
    pub bounds: Bounds<Pixels>,
    pub min: f64,
    pub max: f64,
    pub step: Option<f64>,
    pub on_change: EventTarget,
    pub on_commit: Option<EventTarget>,
    pub last_value: f64,
    pub last_dispatch_at: Instant,
}

/// Pure GPUI microkernel preview host — zero format-specific view state or plugin hardcoding.
pub struct GlimpseViewer {
    pub focus_handle: FocusHandle,
    pub raw_hwnd: isize,
    pub locale: Locale,
    pub theme_pref: ThemePreference,
    pub dark_mode: bool,
    pub hotkeys: HotkeyConfig,
    pub plugin_prefs: PluginPrefsStore,
    pub worker: Arc<WorkerClient>,
    pub cache: Arc<PreviewCache>,

    // Process & window lifecycle
    pub serve_mode: bool,
    pub visible: bool,
    pub in_file_manager: bool,
    pub reveal_generation: u64,
    pub decode_generation: u64,
    /// Atomic mirror of `decode_generation` shared with background decode tasks & `WorkerClient`
    /// for zero-delay stale skipping and cooperative preemption.
    pub decode_gen_atomic: Arc<AtomicU64>,
    /// Timestamp of the previous file switch, used to auto-debounce burst keyboard navigation.
    pub last_nav_at: Option<Instant>,
    pub preload_generation: Arc<AtomicU64>,
    pub remote_image_gen: Arc<AtomicU64>,
    pub pending_reveal_gen: Option<u64>,
    /// Tracks whether the OS overlay is still cloaked awaiting `reveal_overlay` for the current
    /// `reveal_generation` so `on_next_frame` and the 120ms failsafe uncloak at most once.
    pub uncloak_pending_gen: Option<u64>,
    /// Tracks whether the OS overlay window has already been shown (cloaked or revealed) for the
    /// current visible session so fast decodes (<80ms) can uncloak directly with final content.
    pub reveal_window_shown: bool,
    pub idle_since: Option<Instant>,
    pub idle_exit_secs: u64,
    pub pending_delayed_trim_at: Option<Instant>,
    pub last_scroll_activity: Option<Instant>,
    pub maintenance_wake: Arc<AsyncWakeSignal>,

    // Navigation & active PluginView
    pub paths: Vec<PathBuf>,
    pub current_index: usize,
    pub view: Option<Arc<PluginView>>,
    pub loading_target: Option<(String, u64, bool)>,

    // Generic format-blind surfaces & recursive multi-level embedded preview stack
    pub surface: ViewSurfaceState,
    pub embedded_stack: Vec<EmbeddedSlotState>,
    pub search: SearchState,
    pub goto_line: GoToLineState,
    pub prefs: ViewerPreferences,

    // Native child surfaces (WebFrame + generic NativeSurface) & background async channels
    pub webview: NativeWebViewHost,
    pub native_surface: NativeSurfaceHost,
    pub remote_img_tx: Sender<(u64, SurfaceTarget, String, Option<Vec<u8>>)>,
    pub remote_img_rx: Receiver<(u64, SurfaceTarget, String, Option<Vec<u8>>)>,
    pub hl_tx: Sender<ViewportHighlightResult>,
    pub hl_rx: Receiver<ViewportHighlightResult>,

    // Universal Islands layout & transient font registry
    pub pane_widths: HashMap<String, f32>,
    pub active_resize: Option<ActivePaneResize>,
    pub active_slider: Option<ActiveSliderDrag>,
    pub inspector_scroll_handle: ScrollHandle,
    pub registered_fonts: HashSet<String>,
    pub last_ime_composing_at: Option<Instant>,

    // User feedback banners & structured error diagnostics
    pub status_notice: Option<String>,
    pub error_info: Option<PreviewErrorInfo>,
    pub error_scroll_handle: ScrollHandle,
    pub _subscriptions: Vec<Subscription>,
}
