use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc,
        atomic::AtomicU64,
        mpsc::{Receiver, Sender},
    },
    time::Instant,
};

use glimpse_core::{DirectoryEntry, Locale, PreviewCache, PreviewDocument};
use glimpse_plugin::FormatterCapabilities;
use gpui_kit::{base::TextSelectionHandle, component::input::InputState, *};

use crate::{
    ipc_queue::AsyncWakeSignal,
    islands::ActivePaneResize,
    views::{
        SearchMatcher, SearchOptions,
        archive_view::CachedArchiveTree,
        folder_view::FolderSort,
        html_view::HtmlViewMode,
        image_view::ImageStageState,
        markdown_view::LoadedInlineImage,
        pdf_view::PdfNavTab,
        table_view::TableSort,
        text_view::{DEFAULT_TEXT_FONT_SIZE, PreparedTextView},
    },
    webview::NativeWebViewHost,
    worker_client::WorkerClient,
};

pub const PANE_FOLDER_TREE: &str = "folder-tree";
pub const PANE_ARCHIVE_TREE: &str = "archive-tree";
pub const PANE_MD_TOC: &str = "md-toc";
pub const PANE_PDF_NAV: &str = "pdf-nav";
pub const PANE_INSPECTOR: &str = "inspector";

pub const PRIMARY_WORKER_IDLE_SECS: u64 = 15;
pub const PRELOADER_WORKER_IDLE_SECS: u64 = 8;

#[derive(Debug, Clone, Copy)]
pub enum TableCopyMode {
    Cell,
    Row,
    All,
}

pub struct LightboxState {
    pub image: Arc<Image>,
    pub caption: String,
    pub width: u32,
    pub height: u32,
    pub stage: ImageStageState,
}

#[derive(Default)]
pub struct ImageSurfaceState {
    pub cached_image: Option<Arc<Image>>,
    /// Parsed pure-Rust `usvg` tree for simple SVGs rendered natively inside GPUI (Route B).
    pub parsed_svg: Option<Arc<ParsedSvg>>,
    /// Dynamically rasterized `RenderImage` at the active zoom scale × display DPI.
    pub rendered_svg: Option<Arc<RenderImage>>,
    /// Cache key `(device_w, device_h, rotation_quarters)` for [`Self::rendered_svg`].
    pub rendered_svg_key: Option<(u32, u32, u8)>,
    pub stage: ImageStageState,
    pub rotation_quarters: u8,
    pub use_webview_svg: bool,
    pub webview_svg_html: Option<String>,
}

pub struct PdfSurfaceState {
    pub cached_pages: Vec<Arc<Image>>,
    pub active_page: usize,
    pub show_nav: bool,
    pub nav_tab: PdfNavTab,
    pub zoom_percent: Option<u32>,
    pub scroll_handle: ScrollHandle,
    pub nav_scroll_handle: ScrollHandle,
    pub nav_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub programmatic_scroll_until: Option<Instant>,
    pub last_scroll_y: f32,
    pub last_nav_scroll_y: f32,
}

impl Default for PdfSurfaceState {
    fn default() -> Self {
        Self {
            cached_pages: Vec::new(),
            active_page: 0,
            show_nav: true,
            nav_tab: PdfNavTab::Thumbnails,
            zoom_percent: None,
            scroll_handle: ScrollHandle::new(),
            nav_scroll_handle: ScrollHandle::new(),
            nav_bounds: Rc::new(Cell::new(None)),
            programmatic_scroll_until: None,
            last_scroll_y: 0.0,
            last_nav_scroll_y: 0.0,
        }
    }
}

pub struct TextSurfaceState {
    pub scroll_handle: ScrollHandle,
    pub last_scroll_x: f32,
    pub last_max_scroll_x: f32,
    pub last_scroll_y: f32,
    pub last_max_scroll_y: f32,
    pub last_viewport_h: f32,
    pub last_viewport_w: f32,
    pub selected_all: bool,
    pub format_enabled: bool,
    pub formatting_in_progress: bool,
    pub formatted_cache: Option<(String, Option<Vec<Vec<glimpse_core::StyledSpan>>>)>,
    pub highlighted_jump_line: Option<usize>,
    pub minimap_drag_grab_y: Rc<Cell<Option<f32>>>,
    pub prepared: Option<PreparedTextView>,
}

impl Default for TextSurfaceState {
    fn default() -> Self {
        Self {
            scroll_handle: ScrollHandle::new(),
            last_scroll_x: 0.0,
            last_max_scroll_x: 0.0,
            last_scroll_y: 0.0,
            last_max_scroll_y: 0.0,
            last_viewport_h: 0.0,
            last_viewport_w: 0.0,
            selected_all: false,
            format_enabled: false,
            formatting_in_progress: false,
            formatted_cache: None,
            highlighted_jump_line: None,
            minimap_drag_grab_y: Rc::new(Cell::new(None)),
            prepared: None,
        }
    }
}

pub struct RichDocSurfaceState {
    pub markdown_source_mode: bool,
    pub mermaid_source_blocks: HashSet<usize>,
    pub html_mode: HtmlViewMode,
    pub webview_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pub show_toc: bool,
    pub active_heading_block: Option<usize>,
    pub rich_scroll_handle: ScrollHandle,
    pub toc_scroll_handle: ScrollHandle,
    pub inline_images: HashMap<String, LoadedInlineImage>,
    pub pending_remote_images: usize,
}

impl Default for RichDocSurfaceState {
    fn default() -> Self {
        Self {
            markdown_source_mode: false,
            mermaid_source_blocks: HashSet::new(),
            html_mode: HtmlViewMode::Fast,
            webview_bounds: Rc::new(Cell::new(None)),
            show_toc: true,
            active_heading_block: None,
            rich_scroll_handle: ScrollHandle::new(),
            toc_scroll_handle: ScrollHandle::new(),
            inline_images: HashMap::new(),
            pending_remote_images: 0,
        }
    }
}

pub struct TableSurfaceState {
    pub scroll_handle: ScrollHandle,
    pub active_sheet: usize,
    pub selected_cell: Option<(usize, usize)>,
    pub sort: Option<TableSort>,
}

impl Default for TableSurfaceState {
    fn default() -> Self {
        Self {
            scroll_handle: ScrollHandle::new(),
            active_sheet: 0,
            selected_cell: None,
            sort: None,
        }
    }
}

/// All per-document transient rendering surfaces & interaction states bundled together.
/// Resetting `self.surface = DocumentSurfaceState::default()` guarantees zero stale state
/// leaks across file switches without manually tracking 25+ individual fields.
pub struct DocumentSurfaceState {
    pub image: ImageSurfaceState,
    pub pdf: PdfSurfaceState,
    pub text: TextSurfaceState,
    pub rich: RichDocSurfaceState,
    pub table: TableSurfaceState,
    pub cached_audio_cover: Option<Arc<Image>>,
    pub font_scroll_handle: ScrollHandle,
    pub lightbox: Option<LightboxState>,
    pub selection_handles: Vec<TextSelectionHandle>,
    pub selection_subscriptions: Vec<Subscription>,
}

impl Default for DocumentSurfaceState {
    fn default() -> Self {
        Self {
            image: ImageSurfaceState::default(),
            pdf: PdfSurfaceState::default(),
            text: TextSurfaceState::default(),
            rich: RichDocSurfaceState::default(),
            table: TableSurfaceState::default(),
            cached_audio_cover: None,
            font_scroll_handle: ScrollHandle::new(),
            lightbox: None,
            selection_handles: Vec::new(),
            selection_subscriptions: Vec::new(),
        }
    }
}

/// IDE split-pane preview state when inspecting a child file inside a Folder or Archive.
pub struct SplitPreviewState {
    pub doc: Option<Arc<PreviewDocument>>,
    pub selected_file: Option<PathBuf>,
    pub selected_archive_entry: Option<String>,
    pub temp_file: Option<PathBuf>,
    pub show_tree_sidebar: bool,
    pub decode_generation: u64,
}

impl Default for SplitPreviewState {
    fn default() -> Self {
        Self {
            doc: None,
            selected_file: None,
            selected_archive_entry: None,
            temp_file: None,
            show_tree_sidebar: true,
            decode_generation: 0,
        }
    }
}

/// Cached Folder & Archive container hierarchy state for the active top-level document.
#[derive(Default)]
pub struct ContainerTreeState {
    pub folder_children_cache: HashMap<PathBuf, Vec<DirectoryEntry>>,
    pub expanded_folder_dirs: HashSet<PathBuf>,
    pub folder_sort: FolderSort,
    pub expanded_archive_dirs: HashSet<String>,
    pub cached_archive_tree: Option<CachedArchiveTree>,
}

/// Interactive in-document search bar & match navigation state.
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
    pub image_checkerboard: bool,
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
            image_checkerboard: false,
            show_spotter: false,
            pinned: false,
            topmost: true,
        }
    }
}

pub struct GlimpseViewer {
    pub focus_handle: FocusHandle,
    pub raw_hwnd: isize,
    pub locale: Locale,
    pub worker: Arc<WorkerClient>,
    pub preloader_worker: Arc<WorkerClient>,
    pub cache: Arc<PreviewCache>,
    pub formatter_caps: FormatterCapabilities,

    // Process & window lifecycle
    pub serve_mode: bool,
    pub visible: bool,
    pub in_file_manager: bool,
    pub reveal_generation: u64,
    pub decode_generation: u64,
    pub preload_generation: Arc<AtomicU64>,
    pub remote_image_gen: Arc<AtomicU64>,
    pub pending_reveal_gen: Option<u64>,
    pub pending_hide_gen: Option<u64>,
    pub idle_since: Option<Instant>,
    pub idle_exit_secs: u64,
    pub last_scroll_activity: Option<Instant>,
    pub maintenance_wake: Arc<AsyncWakeSignal>,

    // Navigation & primary document
    pub paths: Vec<PathBuf>,
    pub current_index: usize,
    pub document: Option<Arc<PreviewDocument>>,
    pub loading_target: Option<(String, u64, bool)>,
    pub fast_preview_path: Option<PathBuf>,

    // Cleanly grouped sub-states
    pub surface: DocumentSurfaceState,
    pub split: SplitPreviewState,
    pub container: ContainerTreeState,
    pub search: SearchState,
    pub goto_line: GoToLineState,
    pub prefs: ViewerPreferences,

    // Native WebView & media channels
    pub webview: NativeWebViewHost,
    pub remote_img_tx: Sender<(u64, String, Vec<u8>)>,
    pub remote_img_rx: Receiver<(u64, String, Vec<u8>)>,

    // Universal Islands layout & font registry
    pub pane_widths: HashMap<&'static str, f32>,
    pub active_resize: Option<ActivePaneResize>,
    pub inspector_scroll_handle: ScrollHandle,
    pub registered_fonts: HashSet<String>,
    pub font_sample_input: Entity<InputState>,
    pub font_custom_sample: String,
    pub last_ime_composing_at: Option<Instant>,

    // User feedback banners & structured error diagnostics
    pub status_notice: Option<String>,
    pub error_info: Option<glimpse_core::PreviewErrorInfo>,
    pub error_scroll_handle: ScrollHandle,
    pub _subscriptions: Vec<Subscription>,
}
