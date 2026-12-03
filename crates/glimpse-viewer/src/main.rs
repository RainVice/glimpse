#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod islands;
mod selectable_text;
mod views;
mod webview;
mod worker_client;

use std::{
    borrow::Cow,
    cell::Cell,
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    process::Command,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    task::{Poll, Waker},
    time::{Duration, Instant},
};

use glimpse_core::{
    ActionPlacement, AppConfig, CacheKey, DirectoryEntry, FileProbe, Locale, MarkdownBlock,
    PreviewBody, PreviewCache, PreviewDocument, PropertyItem, RequestId, format_bytes,
};
use glimpse_ipc::{
    DaemonCommand, IpcError, IpcServer, read_message, send_message, viewer_endpoint,
};
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_plugin::{default_plugins_dir, install_package};
use gpui_kit::{
    assets::{Assets, IconName, icon_assets},
    base::{Disableable as _, Scrollbar, TextSelection, TextSelectionHandle},
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::{Escape as InputEscape, Input, InputEvent, InputState},
        label::Label,
        menu::{ContextMenuExt, PopupMenuItem},
        scroll::ScrollbarMode,
        theme::Theme,
    },
    prelude::FluentBuilder as _,
    *,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tracing::{debug, info, warn};

use crate::{
    islands::{ActivePaneResize, IslandPane, island_card, render_island_workspace},
    views::{
        SearchMatcher, SearchOptions, active_accent_colors, active_toggle_variant,
        archive_view::{
            collect_all_archive_dirs, default_expanded_archive_dirs, render_archive_view,
        },
        audio_view::render_audio_view,
        folder_view::render_folder_view,
        font_view::render_font_view,
        html_view::{HtmlViewMode, render_html_view},
        image_view::{
            fit_scale_for_stage, render_image_lightbox, render_image_view, to_gpui_image_format,
        },
        markdown_view::{
            LoadedInlineImage, count_markdown_selection_handles, render_markdown_view,
            render_toc_island,
        },
        pdf_view::{
            PDF_CARD_GAP_Y, PDF_VIEWPORT_PAD_Y, PdfNavTab, compute_pdf_visible_page_range,
            pdf_page_card_height, render_pdf_nav_island, render_pdf_view,
        },
        render_file_icon, sniff_image_format_and_dims,
        table_view::{TableSort, render_table_view},
        text_view::{MAX_RENDERED_LINES, render_text_view},
    },
    webview::{NativeWebViewHost, WebViewTarget},
    worker_client::WorkerClient,
};

// Bundle extra Lucide SVG icons not pre-embedded in gpui_kit's default `Assets`.
icon_assets!(
    ExtraIcons,
    [
        ArrowUpToLine,
        Pin,
        PinOff,
        ZoomIn,
        ZoomOut,
        TableOfContents,
        Code,
        Maximize2,
        Minimize2,
        Grid2x2,
        Link,
        ChevronsDownUp,
        FileCode,
        FileArchive,
        FileImage,
        FileSpreadsheet,
        Music,
        TextWrap,
        Map,
        Globe,
        LayoutGrid,
    ]
);

struct GlimpseAssets;

impl AssetSource for GlimpseAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut items = Assets.list(path)?;
        items.extend(ExtraIcons.list(path)?);
        Ok(items)
    }
}

actions!(
    glimpse_viewer,
    [
        Dismiss,
        SpaceDismiss,
        OpenCurrent,
        PrevFile,
        NextFile,
        ToggleSearch,
        CopyCurrent,
        SelectAllText,
        ToggleSpotter,
        TogglePin,
        ZoomIn,
        ZoomOut,
        ZoomReset
    ]
);

const ZOOM_STEPS: &[u32] = &[
    15, 25, 33, 50, 67, 75, 90, 100, 115, 125, 150, 175, 200, 250, 300, 400, 600, 800,
];

const PANE_FOLDER_TREE: &str = "folder-tree";
const PANE_ARCHIVE_TREE: &str = "archive-tree";
const PANE_MD_TOC: &str = "md-toc";
const PANE_PDF_NAV: &str = "pdf-nav";
const PANE_INSPECTOR: &str = "inspector";
const FAST_TEXT_PREVIEW_BYTES: usize = 32 * 1024;
const PRIMARY_WORKER_IDLE_SECS: u64 = 15;
const PRELOADER_WORKER_IDLE_SECS: u64 = 8;

struct LightboxState {
    image: Arc<Image>,
    caption: String,
    width: u32,
    height: u32,
    zoom_percent: Option<u32>,
    pan: (f32, f32),
    dragging: bool,
    drag_origin: (f32, f32),
    pan_start: (f32, f32),
}

fn extract_raw_window_handle(window: &Window) -> isize {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return 0;
    };
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => win32.hwnd.get(),
        _ => 0,
    }
}

/// Crisp vector-icon toolbar button with localized hover tooltip and active/danger state.
fn toolbar_icon_btn(
    id: impl Into<ElementId>,
    icon: IconName,
    tooltip: &'static str,
    active: bool,
    danger_hover: bool,
    cx: &App,
) -> Button {
    let mut btn = Button::new(id)
        .icon(Icon::new(icon).w(px(15.0)).h(px(15.0)))
        .xsmall()
        .tooltip(tooltip);

    if danger_hover {
        let style = ButtonCustomVariant::new(cx)
            .color(Hsla::transparent_black())
            .foreground(cx.theme().foreground.opacity(0.76))
            .hover(Hsla::from(rgb(0xE81123)).opacity(0.92))
            .hover_foreground(Hsla::from(rgb(0xFFFFFF)))
            .active(Hsla::from(rgb(0xC50F1F)));
        btn = btn.custom(style);
    } else if active {
        btn = btn.custom(active_toggle_variant(cx));
    } else {
        btn = btn.ghost();
    }

    btn
}

fn toolbar_divider(cx: &App) -> Div {
    div()
        .w(px(1.0))
        .h(px(16.0))
        .mx(px(3.0))
        .flex_shrink_0()
        .bg(cx.theme().border.opacity(0.5))
}

/// Opens the containing folder and highlights `path` in Windows Explorer or macOS Finder.
fn reveal_in_folder(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("explorer.exe")
            .arg(format!("/select,{}", path.display()))
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg("-R").arg(path).spawn();
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(parent) = path.parent() {
            let _ = native_platform().open_with_default(parent);
        }
    }
}

/// Joins a relative Markdown/HTML image `src` against an archive entry path (e.g. `docs/README.md` + `../img/a.png`).
fn resolve_archive_relative_path(entry_path: &str, src: &str) -> Option<String> {
    let clean_src = src.trim().split(['?', '#']).next()?.replace('\\', "/");
    if clean_src.is_empty()
        || clean_src.starts_with("http://")
        || clean_src.starts_with("https://")
        || clean_src.starts_with("data:")
    {
        return None;
    }
    let norm_entry = entry_path.replace('\\', "/");
    let mut parts: Vec<&str> = match norm_entry.rsplit_once('/') {
        Some((dir, _)) => dir.split('/').filter(|p| !p.is_empty()).collect(),
        None => Vec::new(),
    };
    for seg in clean_src.trim_start_matches('/').split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Fetches a remote image over HTTP/HTTPS on a background worker using the OS-native `curl` binary
/// (preinstalled on Windows 10/11 & macOS, zero extra Rust TLS/HTTP crate overhead).
fn spawn_remote_image_fetch(generation: u64, url: String, tx: Sender<(u64, String, Vec<u8>)>) {
    let _ = std::thread::Builder::new()
        .name("glimpse-img-fetch".to_string())
        .spawn(move || {
            let mut cmd = Command::new(if cfg!(target_os = "windows") {
                "curl.exe"
            } else {
                "curl"
            });
            cmd.args([
                "-fsSL",
                "--max-time",
                "6",
                "--max-filesize",
                "8388608",
                &url,
            ]);
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            if let Ok(out) = cmd.output()
                && out.status.success()
                && !out.stdout.is_empty()
                && out.stdout.len() <= 8 * 1024 * 1024
            {
                let _ = tx.send((generation, url, out.stdout));
            }
        });
}

/// Zero-dependency Waker-driven IPC command queue: wakes GPUI in <0.1ms on Spacebar
/// with 0% CPU polling overhead while the pre-warmed viewer sits hidden in standby.
struct AsyncIpcQueue {
    state: Mutex<(VecDeque<DaemonCommand>, Option<Waker>, bool)>,
}

impl AsyncIpcQueue {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new((VecDeque::new(), None, false)),
        })
    }

    fn push(&self, cmd: DaemonCommand) {
        let waker = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.0.push_back(cmd);
            guard.1.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    fn close(&self) {
        let waker = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.2 = true;
            guard.1.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    async fn recv(&self) -> Option<DaemonCommand> {
        std::future::poll_fn(|cx| {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(cmd) = guard.0.pop_front() {
                Poll::Ready(Some(cmd))
            } else if guard.2 {
                Poll::Ready(None)
            } else {
                guard.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
    }
}

struct GlimpseViewer {
    focus_handle: FocusHandle,
    raw_hwnd: isize,
    locale: Locale,
    worker: Arc<WorkerClient>,
    preloader_worker: Arc<WorkerClient>,
    cache: Arc<PreviewCache>,
    serve_mode: bool,
    visible: bool,
    in_file_manager: bool,
    reveal_generation: u64,
    decode_generation: u64,
    split_decode_generation: u64,
    preload_generation: Arc<AtomicU64>,
    pending_reveal_gen: Option<u64>,
    pending_hide_gen: Option<u64>,
    topmost: bool,
    idle_since: Option<Instant>,
    idle_exit_secs: u64,
    paths: Vec<PathBuf>,
    current_index: usize,

    /// Primary document for the currently selected Explorer/Finder path.
    document: Option<Arc<PreviewDocument>>,
    /// Lightweight loading placeholder `(file_name, file_size, is_dir)` shown on Frame 1
    /// during an asynchronous cold-worker decode for non-text files.
    loading_target: Option<(String, u64, bool)>,
    /// Tracks whether `document` is currently a synchronous <=32 KiB plain-text first frame
    /// waiting to upgrade smoothly to the full syntax-highlighted worker document.
    fast_preview_path: Option<PathBuf>,
    /// IDE split-pane right preview document when a file is clicked inside a Folder or Archive tree.
    split_doc: Option<Arc<PreviewDocument>>,
    split_selected_file: Option<PathBuf>,
    split_selected_archive_entry: Option<String>,
    split_temp_file: Option<PathBuf>,
    show_tree_sidebar: bool,

    /// Universal Islands UI draggable pane widths & active resize state.
    pane_widths: HashMap<&'static str, f32>,
    active_resize: Option<ActivePaneResize>,

    /// Lazily loaded subdirectories for the collapsible Folder tree.
    folder_children_cache: HashMap<PathBuf, Vec<DirectoryEntry>>,
    expanded_folder_dirs: HashSet<PathBuf>,
    /// Expanded directory paths inside the collapsible Archive tree.
    expanded_archive_dirs: HashSet<String>,

    /// Cached GPU image surfaces & inline document images for the active view.
    cached_gpui_image: Option<Arc<Image>>,
    cached_pdf_pages: Vec<Arc<Image>>,
    cached_audio_cover: Option<Arc<Image>>,
    inline_images: HashMap<String, LoadedInlineImage>,
    remote_image_gen: u64,
    remote_img_tx: Sender<(u64, String, Vec<u8>)>,
    remote_img_rx: Receiver<(u64, String, Vec<u8>)>,

    /// Tracks registered fonts by unique file/face key (never skips same-family italic/bold!).
    registered_fonts: HashSet<String>,
    font_sample_input: Entity<InputState>,
    font_custom_sample: String,

    /// PDF continuous scroll & navigation state.
    active_pdf_page: usize,
    show_pdf_nav: bool,
    pdf_nav_tab: PdfNavTab,
    pdf_scroll_handle: ScrollHandle,
    pdf_nav_scroll_handle: ScrollHandle,
    pdf_nav_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    pdf_programmatic_scroll_until: Option<Instant>,
    last_pdf_scroll_y: f32,
    last_pdf_nav_scroll_y: f32,

    /// Image viewer & Lightbox interactive state (cursor-anchored zoom, drag pan, rotate, checkerboard).
    zoom_percent: Option<u32>,
    image_pan: (f32, f32),
    image_dragging: bool,
    image_drag_origin: (f32, f32),
    image_pan_start: (f32, f32),
    image_rotation_quarters: u8,
    image_checkerboard: bool,
    image_stage_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    lightbox: Option<LightboxState>,
    lightbox_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,

    /// Text / Code / Source view state (Word Wrap, Minimap, ScrollHandle, SelectableText handles).
    word_wrap: bool,
    show_minimap: bool,
    text_scroll_handle: ScrollHandle,
    last_text_scroll_y: f32,
    minimap_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    selection_handles: Vec<TextSelectionHandle>,
    selection_subscriptions: Vec<Subscription>,

    /// Markdown & HTML viewer state (3-mode HTML + native WebView2/WKWebView + TOC + Mermaid toggle).
    markdown_source_mode: bool,
    mermaid_source_blocks: HashSet<usize>,
    html_mode: HtmlViewMode,
    webview: NativeWebViewHost,
    webview_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    show_toc: bool,
    active_heading_block: Option<usize>,
    rich_scroll_handle: ScrollHandle,
    toc_scroll_handle: ScrollHandle,

    /// Font & Table view scroll / interactive state.
    font_scroll_handle: ScrollHandle,
    table_scroll_handle: ScrollHandle,
    active_sheet: usize,
    table_selected_cell: Option<(usize, usize)>,
    table_sort: Option<TableSort>,

    /// Search, Spotter inspector, Pin & status notices.
    show_search: bool,
    search_input: Entity<InputState>,
    search_query: String,
    search_options: SearchOptions,
    search_matcher: SearchMatcher,
    search_match_positions: Vec<usize>,
    active_search_match: usize,
    last_ime_composing_at: Option<Instant>,
    show_spotter: bool,
    inspector_scroll_handle: ScrollHandle,
    pinned: bool,
    status_notice: Option<String>,
    error_message: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl GlimpseViewer {
    fn new(
        initial_paths: Vec<PathBuf>,
        serve_mode: bool,
        hidden_mode: bool,
        ipc_queue: Option<Arc<AsyncIpcQueue>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = AppConfig::load();
        let locale = Locale::from_config_or_system(&config);
        let s = locale.strings();
        let worker = Arc::new(WorkerClient::new(PRIMARY_WORKER_IDLE_SECS));
        let preloader_worker = Arc::new(WorkerClient::new(PRELOADER_WORKER_IDLE_SECS));
        let cache = Arc::new(PreviewCache::new(config.preloader_capacity));
        let focus_handle = cx.focus_handle();
        let raw_hwnd = extract_raw_window_handle(window);
        let topmost = true;
        let in_file_manager = native_platform().is_foreground_file_manager();

        if hidden_mode {
            native_platform().configure_floating_overlay_hidden(raw_hwnd, topmost);
        } else {
            native_platform().configure_floating_overlay(raw_hwnd, topmost);
        }

        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(s.search_placeholder));
        let search_sub = cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
            let composing = input.read(cx).is_composing();
            if composing {
                this.last_ime_composing_at = Some(Instant::now());
            }
            match event {
                InputEvent::Change => {
                    this.search_query = input.read(cx).value().to_string();
                    this.rebuild_search(cx);
                }
                InputEvent::PressEnter { shift, .. } => {
                    let recently_composing = composing
                        || this
                            .last_ime_composing_at
                            .is_some_and(|t| t.elapsed() < Duration::from_millis(160));
                    if !recently_composing {
                        this.step_search_match(if *shift { -1 } else { 1 }, cx);
                    }
                }
                _ => {}
            }
        });

        let font_sample_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(s.font_sample_placeholder));
        let font_sub = cx.subscribe(&font_sample_input, |this, input, event: &InputEvent, cx| {
            if input.read(cx).is_composing() {
                this.last_ime_composing_at = Some(Instant::now());
            }
            if matches!(event, InputEvent::Change) {
                this.font_custom_sample = input.read(cx).value().to_string();
                cx.notify();
            }
        });

        let (remote_img_tx, remote_img_rx) = mpsc::channel();
        let (paths, current_index) = resolve_navigation_list(initial_paths);

        let mut pane_widths = HashMap::new();
        pane_widths.insert(PANE_FOLDER_TREE, 248.0);
        pane_widths.insert(PANE_ARCHIVE_TREE, 256.0);
        pane_widths.insert(PANE_MD_TOC, 214.0);
        pane_widths.insert(PANE_PDF_NAV, 188.0);
        pane_widths.insert(PANE_INSPECTOR, 260.0);

        let mut viewer = Self {
            focus_handle,
            raw_hwnd,
            locale,
            worker,
            preloader_worker,
            cache,
            serve_mode,
            visible: !hidden_mode,
            in_file_manager,
            reveal_generation: 0,
            decode_generation: 0,
            split_decode_generation: 0,
            preload_generation: Arc::new(AtomicU64::new(0)),
            pending_reveal_gen: None,
            pending_hide_gen: None,
            topmost,
            idle_since: if hidden_mode && !in_file_manager {
                Some(Instant::now())
            } else {
                None
            },
            idle_exit_secs: config.idle_exit_secs,
            paths,
            current_index,
            document: None,
            loading_target: None,
            fast_preview_path: None,
            split_doc: None,
            split_selected_file: None,
            split_selected_archive_entry: None,
            split_temp_file: None,
            show_tree_sidebar: true,
            pane_widths,
            active_resize: None,
            folder_children_cache: HashMap::new(),
            expanded_folder_dirs: HashSet::new(),
            expanded_archive_dirs: HashSet::new(),
            cached_gpui_image: None,
            cached_pdf_pages: Vec::new(),
            cached_audio_cover: None,
            inline_images: HashMap::new(),
            remote_image_gen: 0,
            remote_img_tx,
            remote_img_rx,
            registered_fonts: HashSet::new(),
            font_sample_input,
            font_custom_sample: String::new(),
            active_pdf_page: 0,
            show_pdf_nav: true,
            pdf_nav_tab: PdfNavTab::Thumbnails,
            pdf_scroll_handle: ScrollHandle::new(),
            pdf_nav_scroll_handle: ScrollHandle::new(),
            pdf_nav_bounds: Rc::new(Cell::new(None)),
            pdf_programmatic_scroll_until: None,
            last_pdf_scroll_y: 0.0,
            last_pdf_nav_scroll_y: 0.0,
            zoom_percent: None,
            image_pan: (0.0, 0.0),
            image_dragging: false,
            image_drag_origin: (0.0, 0.0),
            image_pan_start: (0.0, 0.0),
            image_rotation_quarters: 0,
            image_checkerboard: false,
            image_stage_bounds: Rc::new(Cell::new(None)),
            lightbox: None,
            lightbox_bounds: Rc::new(Cell::new(None)),
            word_wrap: false,
            show_minimap: true,
            text_scroll_handle: ScrollHandle::new(),
            last_text_scroll_y: 0.0,
            minimap_bounds: Rc::new(Cell::new(None)),
            selection_handles: Vec::new(),
            selection_subscriptions: Vec::new(),
            markdown_source_mode: false,
            mermaid_source_blocks: HashSet::new(),
            html_mode: HtmlViewMode::Fast,
            webview: NativeWebViewHost::new(),
            webview_bounds: Rc::new(Cell::new(None)),
            show_toc: true,
            active_heading_block: None,
            rich_scroll_handle: ScrollHandle::new(),
            toc_scroll_handle: ScrollHandle::new(),
            font_scroll_handle: ScrollHandle::new(),
            table_scroll_handle: ScrollHandle::new(),
            active_sheet: 0,
            table_selected_cell: None,
            table_sort: None,
            show_search: false,
            search_input,
            search_query: String::new(),
            search_options: SearchOptions::default(),
            search_matcher: SearchMatcher::default(),
            search_match_positions: Vec::new(),
            active_search_match: 0,
            last_ime_composing_at: None,
            show_spotter: false,
            inspector_scroll_handle: ScrollHandle::new(),
            pinned: false,
            status_notice: None,
            error_message: None,
            _subscriptions: vec![search_sub, font_sub],
        };

        if !hidden_mode && !viewer.paths.is_empty() {
            viewer.load_current(window, cx);
        }

        // Trim cold initialization working set right after hidden pre-warm settles.
        if hidden_mode {
            cx.spawn_in(window, async move |weak_self, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(250))
                    .await;
                let _ = weak_self.update(cx, |this, _cx| {
                    if !this.visible {
                        native_platform().trim_working_set();
                    }
                });
            })
            .detach();
        }

        // 1. Zero-latency IPC receiver: wakes GPUI in <0.1ms on Spacebar with 0% idle CPU.
        if let Some(queue) = ipc_queue {
            cx.spawn_in(window, async move |weak_self, cx| {
                while let Some(cmd) = queue.recv().await {
                    let keep_running = weak_self
                        .update_in(cx, |this, window, cx| {
                            this.handle_daemon_command(cmd, window, cx)
                        })
                        .unwrap_or(false);
                    if !keep_running {
                        break;
                    }
                }
            })
            .detach();
        }

        // 2. Adaptive UI maintenance loop: 16ms while visible (smooth 60fps minimap & PDF
        // viewport sync, remote Markdown images, WebView bounds); 500ms while hidden (idle reap).
        cx.spawn_in(window, async move |weak_self, cx| {
            let mut next_interval = Duration::from_millis(if hidden_mode { 500 } else { 16 });
            loop {
                cx.background_executor().timer(next_interval).await;

                let tick = weak_self
                    .update_in(cx, |this, window, cx| {
                        this.poll_remote_images(cx);
                        this.sync_scroll_visuals(cx);
                        this.sync_native_webview(window);
                        this.webview.reap_if_idle(Duration::from_secs(60));
                        let keep = this.check_idle_exit(cx);
                        (keep, this.visible)
                    })
                    .unwrap_or((false, false));

                if !tick.0 {
                    break;
                }
                next_interval = Duration::from_millis(if tick.1 { 16 } else { 500 });
            }
        })
        .detach();

        viewer
    }

    fn pane_width(&self, id: &'static str, default_w: f32) -> f32 {
        self.pane_widths.get(id).copied().unwrap_or(default_w)
    }

    fn sync_native_webview(&mut self, window: &Window) {
        let should_show = self.visible
            && self.lightbox.is_none()
            && self.html_mode == HtmlViewMode::WebView
            && matches!(
                self.active_doc().map(|d| &d.body),
                Some(PreviewBody::Html { .. })
            );

        if !should_show {
            if self.webview.is_visible() {
                self.webview.hide();
            }
            return;
        }

        let Some(bounds) = self.webview_bounds.get() else {
            return;
        };

        let target = match self.active_doc().map(|d| &d.body) {
            Some(PreviewBody::Html {
                link_url: Some(url),
                ..
            }) => Some(WebViewTarget::Url(url.clone())),
            Some(PreviewBody::Html {
                source_path: Some(path),
                ..
            }) => Some(WebViewTarget::LocalFile(path.clone())),
            Some(PreviewBody::Html { raw_html, .. }) => Some(WebViewTarget::Html(raw_html.clone())),
            _ => None,
        };

        self.webview.sync(window, target.as_ref(), bounds);
    }

    fn poll_remote_images(&mut self, cx: &mut Context<Self>) {
        let mut updated = false;
        while let Ok((gen_id, src, bytes)) = self.remote_img_rx.try_recv() {
            if gen_id != self.remote_image_gen {
                continue;
            }
            if let Some((fmt, w, h)) = sniff_image_format_and_dims(&bytes) {
                self.inline_images.insert(
                    src,
                    LoadedInlineImage {
                        image: Arc::new(Image::from_bytes(fmt, bytes)),
                        width: w,
                        height: h,
                    },
                );
                updated = true;
            }
        }
        if updated {
            cx.notify();
        }
    }

    fn handle_daemon_command(
        &mut self,
        cmd: DaemonCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match cmd {
            DaemonCommand::Preview {
                paths,
                neighbors,
                only_if_visible,
                ..
            } => {
                if only_if_visible && !self.visible {
                    return true;
                }
                if !paths.is_empty() {
                    self.show_paths(paths, neighbors, window, cx);
                }
                true
            }
            DaemonCommand::Toggle {
                paths, neighbors, ..
            } => {
                if paths.is_empty() {
                    if self.visible {
                        self.dismiss_or_hide(window, cx);
                    }
                    return true;
                }
                let same_target = self.visible
                    && self
                        .current_path()
                        .is_some_and(|cur| paths.first().is_some_and(|next| cur == next));
                if same_target {
                    self.dismiss_or_hide(window, cx);
                } else {
                    self.show_paths(paths, neighbors, window, cx);
                }
                true
            }
            DaemonCommand::Close => {
                if !self.pinned && !self.show_search && !self.is_any_text_input_focused(window, cx)
                {
                    self.dismiss_or_hide(window, cx);
                }
                true
            }
            DaemonCommand::ToggleFullscreen => {
                window.toggle_fullscreen();
                cx.notify();
                true
            }
            DaemonCommand::TogglePin => {
                self.pinned = !self.pinned;
                cx.notify();
                true
            }
            DaemonCommand::OpenDefault => {
                if self.visible
                    && let Some(path) = self.active_display_path()
                {
                    let _ = native_platform().open_with_default(&path);
                    if !self.pinned {
                        self.dismiss_or_hide(window, cx);
                    }
                }
                true
            }
            DaemonCommand::SetLocale { tag } => {
                self.locale = match tag.as_deref().and_then(Locale::from_tag) {
                    Some(loc) => loc,
                    None => Locale::detect_system(),
                };
                let s = self.locale.strings();
                self.search_input.update(cx, |input, cx| {
                    input.set_placeholder(s.search_placeholder, window, cx);
                });
                self.font_sample_input.update(cx, |input, cx| {
                    input.set_placeholder(s.font_sample_placeholder, window, cx);
                });
                self.status_notice = Some(format!(
                    "{} {}",
                    s.toast_language_switched,
                    self.locale.native_name()
                ));
                cx.notify();
                true
            }
            DaemonCommand::SetForegroundContext { in_file_manager } => {
                self.in_file_manager = in_file_manager;
                if !self.visible && !self.pinned {
                    if in_file_manager {
                        self.idle_since = None;
                    } else if self.idle_since.is_none() {
                        self.idle_since = Some(Instant::now());
                    }
                }
                true
            }
            DaemonCommand::Quit => {
                self.worker.shutdown();
                self.preloader_worker.shutdown();
                self.webview.destroy();
                self.clear_split_preview();
                cx.quit();
                false
            }
        }
    }

    fn check_idle_exit(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.serve_mode || self.visible || self.pinned || self.idle_exit_secs == 0 {
            return true;
        }
        // Self-healing check while hidden (once per 500ms, zero-COM): if focus already left
        // Explorer/Desktop without a daemon transition, begin the idle reclaim countdown.
        if self.in_file_manager && !native_platform().is_foreground_file_manager() {
            self.in_file_manager = false;
            self.idle_since = Some(Instant::now());
        }
        if self.in_file_manager {
            self.idle_since = None;
            return true;
        }
        let since = *self.idle_since.get_or_insert_with(Instant::now);
        if since.elapsed() >= Duration::from_secs(self.idle_exit_secs) {
            info!(
                idle_secs = self.idle_exit_secs,
                "warm viewer idle timeout reached outside file manager; releasing GPU/UI memory"
            );
            self.worker.shutdown();
            self.preloader_worker.shutdown();
            self.webview.destroy();
            self.clear_split_preview();
            self.cache.clear();
            cx.quit();
            return false;
        }
        true
    }

    fn show_paths(
        &mut self,
        incoming_paths: Vec<PathBuf>,
        neighbors: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_hidden = !self.visible;
        self.reveal_generation = self.reveal_generation.wrapping_add(1);
        let reveal_gen = self.reveal_generation;
        self.pending_hide_gen = None;

        self.webview.hide();
        self.lightbox = None;
        self.clear_split_preview();
        let (paths, current_index) = resolve_navigation_list(incoming_paths);
        self.paths = paths;
        self.current_index = current_index;
        self.visible = true;
        self.idle_since = None;
        self.show_search = false;
        self.search_query.clear();
        self.search_matcher = SearchMatcher::default();
        self.search_match_positions.clear();
        self.active_search_match = 0;
        self.search_input
            .update(cx, |input, cx| input.set_value("", window, cx));

        self.load_current(window, cx);
        if !neighbors.is_empty() {
            self.preload_paths(neighbors);
        }

        if was_hidden {
            // Show window at alpha=0 first; `Render::render` arms a single post-present reveal
            // callback so frame 1 of the new document is guaranteed drawn before alpha=255.
            self.pending_reveal_gen = Some(reveal_gen);
            native_platform().show_overlay_prepare_transparent(self.raw_hwnd, self.topmost);
            #[cfg(target_os = "macos")]
            cx.activate(true);
            cx.notify();
        } else {
            self.pending_reveal_gen = None;
            native_platform().set_overlay_topmost(self.raw_hwnd, self.topmost);
            cx.notify();
        }
    }

    fn dismiss_or_hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_generation = self.reveal_generation.wrapping_add(1);
        self.decode_generation = self.decode_generation.wrapping_add(1);
        self.split_decode_generation = self.split_decode_generation.wrapping_add(1);
        self.preload_generation.fetch_add(1, Ordering::Relaxed);
        let reveal_gen = self.reveal_generation;
        self.pending_reveal_gen = None;

        self.webview.hide();
        self.lightbox = None;
        self.loading_target = None;
        self.fast_preview_path = None;
        self.clear_split_preview();
        self.folder_children_cache.clear();
        self.expanded_folder_dirs.clear();
        self.cache.clear();
        self.cached_gpui_image = None;
        self.cached_pdf_pages.clear();
        self.cached_audio_cover = None;
        self.inline_images.clear();
        self.mermaid_source_blocks.clear();
        self.selection_handles.clear();
        self.selection_subscriptions.clear();
        TextSelection::clear(window, cx);
        if self.serve_mode {
            self.document = None;
            self.error_message = None;
            self.status_notice = None;
            self.visible = false;
            self.idle_since = if self.in_file_manager {
                None
            } else {
                Some(Instant::now())
            };
            self.pending_hide_gen = Some(reveal_gen);
            // Hide pixels immediately (alpha=0); `Render::render` paints 1 spotless blank frame
            // and arms `hide_overlay` right after present so DWM holds zero stale pixels.
            native_platform().hide_overlay_prepare(self.raw_hwnd);
            cx.notify();
        } else {
            self.worker.shutdown();
            self.preloader_worker.shutdown();
            self.webview.destroy();
            cx.quit();
        }
    }

    fn clear_split_preview(&mut self) {
        self.split_decode_generation = self.split_decode_generation.wrapping_add(1);
        self.webview.hide();
        self.lightbox = None;
        self.split_doc = None;
        self.split_selected_file = None;
        self.split_selected_archive_entry = None;
        if let Some(tmp) = self.split_temp_file.take() {
            let _ = fs::remove_file(tmp);
        }
    }

    fn close_split_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.split_doc.is_none() {
            return;
        }
        self.clear_split_preview();
        self.show_tree_sidebar = true;
        if let Some(doc) = self.document.clone() {
            window.set_window_title(&format!("Glimpse — {}", doc.title));
            self.prepare_document_surfaces(
                &doc,
                self.current_path().cloned().as_deref(),
                window,
                cx,
            );
        }
        cx.notify();
    }

    fn current_path(&self) -> Option<&PathBuf> {
        self.paths.get(self.current_index)
    }

    fn active_doc(&self) -> Option<&Arc<PreviewDocument>> {
        self.split_doc.as_ref().or(self.document.as_ref())
    }

    fn active_display_path(&self) -> Option<PathBuf> {
        self.split_selected_file
            .clone()
            .or_else(|| self.split_temp_file.clone())
            .or_else(|| self.current_path().cloned())
    }

    fn is_split_container(&self) -> bool {
        matches!(
            self.document.as_ref().map(|d| &d.body),
            Some(PreviewBody::Folder { .. } | PreviewBody::Archive { .. })
        )
    }

    /// Rebuilds stable `TextSelectionHandle` instances for every selectable line/block/table-cell
    /// of the active view and subscribes each handle to refresh the window live while dragging.
    fn rebuild_selection_handles(
        &mut self,
        doc: &PreviewDocument,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.selection_handles.clear();
        self.selection_subscriptions.clear();
        TextSelection::clear(window, cx);

        let count = match &doc.body {
            PreviewBody::Text {
                content,
                highlighted_lines,
                ..
            } => highlighted_lines
                .as_ref()
                .map(|l| l.len().min(MAX_RENDERED_LINES))
                .unwrap_or_else(|| content.lines().take(MAX_RENDERED_LINES).count()),
            PreviewBody::Markdown {
                blocks,
                raw_markdown,
                source_highlighted_lines,
                ..
            } => {
                if self.markdown_source_mode {
                    source_highlighted_lines
                        .as_ref()
                        .map(|l| l.len().min(MAX_RENDERED_LINES))
                        .unwrap_or_else(|| raw_markdown.lines().take(MAX_RENDERED_LINES).count())
                } else {
                    count_markdown_selection_handles(blocks)
                }
            }
            PreviewBody::Html {
                blocks,
                raw_html,
                source_highlighted_lines,
                ..
            } => {
                if self.html_mode == HtmlViewMode::Source {
                    source_highlighted_lines
                        .as_ref()
                        .map(|l| l.len().min(MAX_RENDERED_LINES))
                        .unwrap_or_else(|| raw_html.lines().take(MAX_RENDERED_LINES).count())
                } else {
                    count_markdown_selection_handles(blocks)
                }
            }
            PreviewBody::Hex { lines, .. } => lines.len(),
            _ => 0,
        };

        self.selection_handles.reserve(count);
        self.selection_subscriptions.reserve(count);
        for _ in 0..count {
            let handle = TextSelectionHandle::new("", cx);
            // Critical: mouse-move drags mutate `WindowSelectionState` without triggering a view
            // render on their own; subscribing each handle makes selection highlight live at 60-120fps!
            let sub = handle.refresh_window_on_change(window, cx);
            self.selection_handles.push(handle);
            self.selection_subscriptions.push(sub);
        }
    }

    fn prepare_document_surfaces(
        &mut self,
        doc: &PreviewDocument,
        source_path: Option<&Path>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.webview.hide();
        self.lightbox = None;
        self.cached_gpui_image = None;
        self.cached_pdf_pages.clear();
        self.cached_audio_cover = None;
        self.inline_images.clear();
        self.mermaid_source_blocks.clear();
        self.remote_image_gen = self.remote_image_gen.wrapping_add(1);
        self.active_pdf_page = 0;
        self.pdf_programmatic_scroll_until = None;
        self.last_pdf_scroll_y = 0.0;
        self.last_pdf_nav_scroll_y = 0.0;
        self.last_text_scroll_y = 0.0;
        self.zoom_percent = None;
        self.image_pan = (0.0, 0.0);
        self.image_dragging = false;
        self.image_rotation_quarters = 0;
        self.markdown_source_mode = false;
        self.html_mode = HtmlViewMode::Fast;
        self.active_heading_block = None;
        self.active_sheet = 0;
        self.table_selected_cell = None;
        self.table_sort = None;
        self.text_scroll_handle = ScrollHandle::new();
        self.rich_scroll_handle = ScrollHandle::new();
        self.toc_scroll_handle = ScrollHandle::new();
        self.pdf_scroll_handle = ScrollHandle::new();
        self.pdf_nav_scroll_handle = ScrollHandle::new();
        self.font_scroll_handle = ScrollHandle::new();
        self.table_scroll_handle = ScrollHandle::new();

        match &doc.body {
            PreviewBody::Image {
                format,
                encoded_bytes,
                ..
            } => {
                let img = Image::from_bytes(to_gpui_image_format(*format), encoded_bytes.clone());
                self.cached_gpui_image = Some(Arc::new(img));
            }
            PreviewBody::Pdf {
                pages, outlines, ..
            } => {
                self.cached_pdf_pages = pages
                    .iter()
                    .map(|p| Arc::new(Image::from_bytes(ImageFormat::Png, p.png_bytes.clone())))
                    .collect();
                self.show_pdf_nav = pages.len() > 1 || !outlines.is_empty();
                self.pdf_nav_tab = if !outlines.is_empty() {
                    PdfNavTab::Outline
                } else {
                    PdfNavTab::Thumbnails
                };
            }
            PreviewBody::Audio {
                cover_art: Some((fmt, bytes)),
                ..
            } => {
                let img = Image::from_bytes(to_gpui_image_format(*fmt), bytes.clone());
                self.cached_audio_cover = Some(Arc::new(img));
            }
            PreviewBody::Font {
                full_name,
                font_bytes: Some(bytes),
                ..
            } => {
                // Key registration by file path + full_name so Bold/Italic faces of the same family
                // are NEVER skipped after viewing Regular!
                let reg_key = format!(
                    "{}::{}",
                    source_path
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    full_name
                );
                if !self.registered_fonts.contains(&reg_key) {
                    match cx.text_system().add_fonts(vec![Cow::Owned(bytes.clone())]) {
                        Ok(()) => {
                            self.registered_fonts.insert(reg_key);
                        }
                        Err(err) => {
                            warn!(full_name = %full_name, error = %err, "failed to register live font bytes");
                        }
                    }
                }
            }
            PreviewBody::Markdown { blocks, .. } | PreviewBody::Html { blocks, .. } => {
                let heading_count = blocks
                    .iter()
                    .filter(|b| matches!(b, MarkdownBlock::Heading { level, .. } if *level <= 4))
                    .count();
                self.show_toc = heading_count >= 2;
                self.load_inline_images(blocks);
            }
            _ => {}
        }

        self.rebuild_selection_handles(doc, window, cx);
    }

    /// Progressively loads Markdown/HTML inline images and pre-rendered Mermaid SVG diagrams:
    /// 0) Pre-rendered Mermaid SVG (`MarkdownBlock::CodeBlock { rendered_svg: Some(..) }`) -> immediate;
    /// 1) Local filesystem path -> immediate;
    /// 2) Archive-relative path (when viewing a Markdown/HTML extracted from ZIP/7Z/TAR) -> extract via archive worker;
    /// 3) Remote `http(s)://` URL -> async background fetch (graceful wrapped fallback if unreachable).
    fn load_inline_images(&mut self, blocks: &[MarkdownBlock]) {
        let gen_id = self.remote_image_gen;
        let mut remote_dispatched = 0usize;
        let archive_ctx = self
            .current_path()
            .cloned()
            .zip(self.split_selected_archive_entry.clone());

        for (block_idx, block) in blocks.iter().enumerate() {
            if let MarkdownBlock::CodeBlock {
                rendered_svg: Some(svg),
                ..
            } = block
            {
                let bytes = svg.as_bytes().to_vec();
                let (fmt, w, h) =
                    sniff_image_format_and_dims(&bytes).unwrap_or((ImageFormat::Svg, 640, 360));
                self.inline_images.insert(
                    format!("mermaid://{block_idx}"),
                    LoadedInlineImage {
                        image: Arc::new(Image::from_bytes(fmt, bytes)),
                        width: w,
                        height: h,
                    },
                );
                continue;
            }

            let MarkdownBlock::Image {
                src, resolved_path, ..
            } = block
            else {
                continue;
            };

            let key = resolved_path.as_deref().unwrap_or(src.as_str()).to_string();
            if self.inline_images.contains_key(&key) || self.inline_images.contains_key(src) {
                continue;
            }

            // 1. Direct local file on disk
            if let Some(local_path) = resolved_path.as_deref()
                && let Ok(bytes) = fs::read(local_path)
                && bytes.len() <= 16 * 1024 * 1024
                && let Some((fmt, w, h)) = sniff_image_format_and_dims(&bytes)
            {
                self.inline_images.insert(
                    local_path.to_string(),
                    LoadedInlineImage {
                        image: Arc::new(Image::from_bytes(fmt, bytes)),
                        width: w,
                        height: h,
                    },
                );
                continue;
            }

            // 2. Relative image inside an open archive
            if let Some((archive_path, entry_path)) = &archive_ctx
                && let Some(target_entry) = resolve_archive_relative_path(entry_path, src)
                && let Ok(tmp_img) = self
                    .worker
                    .extract_archive_entry(archive_path, &target_entry)
            {
                let loaded = fs::read(&tmp_img).ok();
                let _ = fs::remove_file(&tmp_img);
                if let Some(bytes) = loaded
                    && bytes.len() <= 16 * 1024 * 1024
                    && let Some((fmt, w, h)) = sniff_image_format_and_dims(&bytes)
                {
                    self.inline_images.insert(
                        src.clone(),
                        LoadedInlineImage {
                            image: Arc::new(Image::from_bytes(fmt, bytes)),
                            width: w,
                            height: h,
                        },
                    );
                    continue;
                }
            }

            // 3. Remote HTTP/HTTPS URL (async, non-blocking, capped at 12 images per document)
            if (src.starts_with("https://") || src.starts_with("http://")) && remote_dispatched < 12
            {
                remote_dispatched += 1;
                spawn_remote_image_fetch(gen_id, src.clone(), self.remote_img_tx.clone());
            }
        }
    }

    fn apply_loaded_document(
        &mut self,
        doc: Arc<PreviewDocument>,
        path: &Path,
        preserve_text_scroll: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved_text_offset = if preserve_text_scroll {
            Some(self.text_scroll_handle.offset())
        } else {
            None
        };
        window.set_window_title(&format!("Glimpse — {}", doc.title));
        if let PreviewBody::Archive { entries, .. } = &doc.body {
            self.expanded_archive_dirs = default_expanded_archive_dirs(entries);
        }
        self.prepare_document_surfaces(&doc, Some(path), window, cx);
        if let Some(offset) = saved_text_offset {
            self.text_scroll_handle.set_offset(offset);
            self.last_text_scroll_y = (-offset.y).into();
        }
        self.document = Some(doc);
        self.refresh_search_matches();
    }

    fn load_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.decode_generation = self.decode_generation.wrapping_add(1);
        let gen_id = self.decode_generation;

        self.clear_split_preview();
        self.folder_children_cache.clear();
        self.expanded_folder_dirs.clear();
        self.expanded_archive_dirs.clear();
        self.show_tree_sidebar = true;
        self.error_message = None;
        self.status_notice = None;
        self.loading_target = None;
        self.fast_preview_path = None;

        let Some(path) = self.current_path().cloned() else {
            self.document = None;
            return;
        };

        let probe = match FileProbe::from_path(&path) {
            Ok(p) => p,
            Err(err) => {
                self.document = None;
                self.error_message = Some(err.to_string());
                return;
            }
        };

        let cache_key = CacheKey::from_probe(&probe);
        if let Some(hit) = self.cache.get(&cache_key) {
            self.apply_loaded_document(hit, &path, false, window, cx);
            self.spawn_preloader();
            return;
        }

        // Progressive First Frame: render readable plain text (<32 KiB) or a crisp loading card
        // synchronously in <15ms while disposable `glimpse-worker` runs full plugin/syntax decode.
        if let Some(fast_doc) = try_build_fast_text_preview(&probe) {
            self.fast_preview_path = Some(path.clone());
            self.apply_loaded_document(Arc::new(fast_doc), &path, false, window, cx);
        } else {
            self.document = None;
            self.loading_target = Some((probe.file_name.clone(), probe.file_size, probe.is_dir));
            window.set_window_title(&format!("Glimpse — {}", probe.file_name));
        }

        let worker = self.worker.clone();
        let cache = self.cache.clone();
        let path_bg = path.clone();

        cx.spawn_in(window, async move |weak_self, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    let doc = worker.decode(&path_bg, 3)?;
                    let arc = Arc::new(doc);
                    cache.insert(cache_key, arc.clone());
                    Ok::<Arc<PreviewDocument>, anyhow::Error>(arc)
                })
                .await;

            let _ = weak_self.update_in(cx, |this, window, cx| {
                if this.decode_generation != gen_id || !this.visible {
                    return;
                }
                this.loading_target = None;
                match decoded {
                    Ok(doc) => {
                        let preserve_scroll =
                            this.fast_preview_path.take().as_deref() == Some(path.as_path());
                        this.apply_loaded_document(doc, &path, preserve_scroll, window, cx);
                        this.spawn_preloader();
                    }
                    Err(err) => {
                        this.document = None;
                        this.fast_preview_path = None;
                        this.error_message = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Toggles a subdirectory inside the IDE Folder tree, lazily loading children via `glimpse-worker`.
    fn toggle_folder_dir(&mut self, dir_path: PathBuf, cx: &mut Context<Self>) {
        if self.expanded_folder_dirs.contains(&dir_path) {
            self.expanded_folder_dirs.remove(&dir_path);
            cx.notify();
            return;
        }

        if !self.folder_children_cache.contains_key(&dir_path)
            && let Ok(doc) = decode_via_worker_cached(&dir_path, &self.worker, &self.cache, 1)
            && let PreviewBody::Folder { entries, .. } = &doc.body
        {
            self.folder_children_cache
                .insert(dir_path.clone(), entries.clone());
        }
        self.expanded_folder_dirs.insert(dir_path);
        cx.notify();
    }

    /// Opens a file from the Folder tree inside the right-hand IDE split preview pane.
    fn open_folder_file_in_split(
        &mut self,
        file_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_split_preview();
        self.status_notice = None;
        let split_gen = self.split_decode_generation;

        if let Ok(probe) = FileProbe::from_path(&file_path) {
            let key = CacheKey::from_probe(&probe);
            if let Some(hit) = self.cache.get(&key) {
                window.set_window_title(&format!("Glimpse — {}", hit.title));
                self.split_selected_file = Some(file_path.clone());
                self.prepare_document_surfaces(&hit, Some(&file_path), window, cx);
                self.split_doc = Some(hit);
                self.refresh_search_matches();
                cx.notify();
                return;
            }
        }

        self.split_selected_file = Some(file_path.clone());
        let worker = self.worker.clone();
        let cache = self.cache.clone();
        let path_bg = file_path.clone();

        cx.spawn_in(window, async move |weak_self, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { decode_via_worker_cached(&path_bg, &worker, &cache, 3) })
                .await;

            let _ = weak_self.update_in(cx, |this, window, cx| {
                if this.split_decode_generation != split_gen || !this.visible {
                    return;
                }
                match result {
                    Ok(doc) => {
                        window.set_window_title(&format!("Glimpse — {}", doc.title));
                        this.split_selected_file = Some(file_path.clone());
                        this.prepare_document_surfaces(&doc, Some(&file_path), window, cx);
                        this.split_doc = Some(doc);
                        this.refresh_search_matches();
                    }
                    Err(err) => {
                        this.split_selected_file = None;
                        this.status_notice = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Extracts an inner archive file via the Archive plugin in `glimpse-worker` and opens it
    /// in the right-hand IDE split preview pane.
    fn open_archive_entry_in_split(
        &mut self,
        entry_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(archive_path) = self.current_path().cloned() else {
            return;
        };
        self.clear_split_preview();
        self.status_notice = None;
        let split_gen = self.split_decode_generation;
        self.split_selected_archive_entry = Some(entry_path.clone());

        let worker = self.worker.clone();
        let cache = self.cache.clone();
        let entry_bg = entry_path.clone();

        cx.spawn_in(window, async move |weak_self, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let temp_file = worker.extract_archive_entry(&archive_path, &entry_bg)?;
                    match decode_via_worker_cached(&temp_file, &worker, &cache, 2) {
                        Ok(doc) => Ok((temp_file, doc)),
                        Err(err) => {
                            let _ = fs::remove_file(&temp_file);
                            Err(err)
                        }
                    }
                })
                .await;

            let _ = weak_self.update_in(cx, |this, window, cx| {
                if this.split_decode_generation != split_gen || !this.visible {
                    if let Ok((tmp, _)) = result {
                        let _ = fs::remove_file(tmp);
                    }
                    return;
                }
                match result {
                    Ok((temp_file, mut doc)) => {
                        let clean_name = entry_path
                            .rsplit(['/', '\\'])
                            .next()
                            .unwrap_or(&entry_path)
                            .to_string();
                        Arc::make_mut(&mut doc).title = clean_name.clone();
                        window.set_window_title(&format!("Glimpse — {clean_name}"));
                        this.split_selected_archive_entry = Some(entry_path);
                        this.split_temp_file = Some(temp_file.clone());
                        this.prepare_document_surfaces(&doc, Some(&temp_file), window, cx);
                        this.split_doc = Some(doc);
                        this.refresh_search_matches();
                    }
                    Err(err) => {
                        this.split_selected_archive_entry = None;
                        this.status_notice = Some(format!(
                            "{}: {err}",
                            this.locale.strings().toast_archive_error
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn toggle_archive_dir(&mut self, dir_path: String, cx: &mut Context<Self>) {
        if !self.expanded_archive_dirs.remove(&dir_path) {
            self.expanded_archive_dirs.insert(dir_path);
        }
        cx.notify();
    }

    fn expand_all_archive_dirs(&mut self, cx: &mut Context<Self>) {
        if let Some(doc) = &self.document
            && let PreviewBody::Archive { entries, .. } = &doc.body
        {
            self.expanded_archive_dirs = collect_all_archive_dirs(entries);
            cx.notify();
        }
    }

    fn collapse_all_archive_dirs(&mut self, cx: &mut Context<Self>) {
        self.expanded_archive_dirs.clear();
        cx.notify();
    }

    fn rotate_image_cw(&mut self, cx: &mut Context<Self>) {
        let Some(target_path) = self.active_display_path() else {
            return;
        };
        let next_q = (self.image_rotation_quarters + 1) % 4;
        let action_id = match next_q {
            1 => "rotate_90",
            2 => "rotate_180",
            3 => "rotate_270",
            _ => "rotate_0",
        };
        if let Ok(rotated_doc) = self.worker.run_action(&target_path, action_id) {
            self.image_rotation_quarters = next_q;
            self.image_pan = (0.0, 0.0);
            if let PreviewBody::Image {
                format,
                encoded_bytes,
                ..
            } = &rotated_doc.body
            {
                self.cached_gpui_image = Some(Arc::new(Image::from_bytes(
                    to_gpui_image_format(*format),
                    encoded_bytes.clone(),
                )));
            }
            let arc_doc = Arc::new(rotated_doc);
            if self.split_doc.is_some() {
                self.split_doc = Some(arc_doc);
            } else {
                self.document = Some(arc_doc);
            }
            cx.notify();
        }
    }

    fn run_plugin_action(&mut self, action_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if action_id == "install_plugin" {
            self.install_current_plugin(cx);
            return;
        }
        let Some(path) = self.active_display_path() else {
            return;
        };
        if let Ok(updated_doc) = self.worker.run_action(&path, action_id) {
            window.set_window_title(&format!("Glimpse — {}", updated_doc.title));
            self.prepare_document_surfaces(&updated_doc, Some(&path), window, cx);
            let arc_doc = Arc::new(updated_doc);
            if self.split_doc.is_some() {
                self.split_doc = Some(arc_doc);
            } else {
                self.document = Some(arc_doc);
            }
            cx.notify();
        }
    }

    fn jump_to_pdf_page(&mut self, page_idx: usize, cx: &mut Context<Self>) {
        let Some(doc) = self.active_doc() else {
            return;
        };
        let PreviewBody::Pdf { pages, .. } = &doc.body else {
            return;
        };
        if pages.is_empty() {
            return;
        }
        let clamped = page_idx.min(pages.len().saturating_sub(1));
        self.active_pdf_page = clamped;
        self.pdf_programmatic_scroll_until = Some(Instant::now() + Duration::from_millis(250));
        self.pdf_scroll_handle.scroll_to_top_of_item(clamped);
        if self.show_pdf_nav && self.pdf_nav_tab == PdfNavTab::Thumbnails {
            self.pdf_nav_scroll_handle.scroll_to_item(clamped);
        }
        cx.notify();
    }

    /// Scrubs the continuous PDF viewport smoothly to center on a fractional page position
    /// (VS Code minimap-style continuous drag across the left PDF thumbnail rail).
    fn scrub_pdf_to_page_fraction(&mut self, center_page_f: f32, cx: &mut Context<Self>) {
        let Some(doc) = self.active_doc().cloned() else {
            return;
        };
        let PreviewBody::Pdf { pages, .. } = &doc.body else {
            return;
        };
        if pages.is_empty() {
            return;
        }

        let clamped = center_page_f.clamp(0.0, pages.len() as f32);
        let mut cursor_y = PDF_VIEWPORT_PAD_Y;
        let mut target_y = PDF_VIEWPORT_PAD_Y;
        for (idx, meta) in pages.iter().enumerate() {
            let card_h = pdf_page_card_height(meta, self.zoom_percent);
            if clamped <= (idx + 1) as f32 || idx + 1 == pages.len() {
                let local = (clamped - idx as f32).clamp(0.0, 1.0);
                target_y = cursor_y + local * card_h;
                break;
            }
            cursor_y += card_h + PDF_CARD_GAP_Y;
        }

        let vp_h: f32 = self.pdf_scroll_handle.bounds().size.height.into();
        let max_off: f32 = self.pdf_scroll_handle.max_offset().y.into();
        let next_scroll_y = (target_y - vp_h * 0.5).clamp(0.0, max_off.max(0.0));
        let cur_x = self.pdf_scroll_handle.offset().x;
        self.pdf_scroll_handle
            .set_offset(point(cur_x, px(-next_scroll_y)));
        self.last_pdf_scroll_y = next_scroll_y;
        self.active_pdf_page = (clamped.floor() as usize).min(pages.len().saturating_sub(1));
        self.pdf_programmatic_scroll_until = Some(Instant::now() + Duration::from_millis(120));
        cx.notify();
    }

    /// Synchronizes Code Minimap slider and PDF proportional thumbnail viewport frame at 60fps
    /// whenever the user wheel-scrolls or drags a native scrollbar.
    fn sync_scroll_visuals(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        let Some(doc) = self.active_doc().cloned() else {
            return;
        };

        let is_text_minimap = self.show_minimap
            && (matches!(doc.body, PreviewBody::Text { .. })
                || (matches!(doc.body, PreviewBody::Markdown { .. }) && self.markdown_source_mode)
                || (matches!(doc.body, PreviewBody::Html { .. })
                    && self.html_mode == HtmlViewMode::Source));
        if is_text_minimap {
            let cur_y: f32 = (-self.text_scroll_handle.offset().y).into();
            if (cur_y - self.last_text_scroll_y).abs() > 0.5 {
                self.last_text_scroll_y = cur_y;
                cx.notify();
            }
            return;
        }

        let PreviewBody::Pdf { pages, .. } = &doc.body else {
            return;
        };
        if pages.is_empty() {
            return;
        }

        let scroll_y: f32 = (-self.pdf_scroll_handle.offset().y).into();
        let nav_scroll_y: f32 = (-self.pdf_nav_scroll_handle.offset().y).into();
        let scroll_moved = (scroll_y - self.last_pdf_scroll_y).abs() > 0.5;
        let nav_moved = (nav_scroll_y - self.last_pdf_nav_scroll_y).abs() > 0.5;
        if !scroll_moved && !nav_moved {
            return;
        }
        self.last_pdf_scroll_y = scroll_y;
        self.last_pdf_nav_scroll_y = nav_scroll_y;

        if scroll_moved
            && pages.len() > 1
            && !self
                .pdf_programmatic_scroll_until
                .is_some_and(|until| Instant::now() < until)
        {
            let vp_h: f32 = self.pdf_scroll_handle.bounds().size.height.into();
            let anchor_y = scroll_y.max(0.0) + (vp_h * 0.35).max(80.0);

            let mut cursor_y = PDF_VIEWPORT_PAD_Y;
            let mut detected = pages.len().saturating_sub(1);
            for (idx, meta) in pages.iter().enumerate() {
                let card_h = pdf_page_card_height(meta, self.zoom_percent);
                let card_bottom = cursor_y + card_h;
                if anchor_y <= card_bottom + PDF_CARD_GAP_Y * 0.5 {
                    detected = idx;
                    break;
                }
                cursor_y = card_bottom + PDF_CARD_GAP_Y;
            }

            if detected != self.active_pdf_page {
                self.active_pdf_page = detected;
                if self.show_pdf_nav && self.pdf_nav_tab == PdfNavTab::Thumbnails {
                    self.pdf_nav_scroll_handle.scroll_to_item(detected);
                }
            }
        }

        cx.notify();
    }

    fn switch_pdf_page(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(doc) = self.active_doc() else {
            return;
        };
        let PreviewBody::Pdf { pages, .. } = &doc.body else {
            return;
        };
        if pages.len() <= 1 {
            return;
        }
        let next = (self.active_pdf_page as isize + delta)
            .clamp(0, pages.len().saturating_sub(1) as isize) as usize;
        self.jump_to_pdf_page(next, cx);
    }

    /// Zooms the continuous PDF stream while preserving the user's current reading position.
    fn zoom_pdf(&mut self, direction: isize, cx: &mut Context<Self>) {
        let old_max: f32 = self.pdf_scroll_handle.max_offset().y.into();
        let old_off: f32 = (-self.pdf_scroll_handle.offset().y).into();
        let ratio = if old_max > 1.0 {
            (old_off / old_max).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let current = self.zoom_percent.unwrap_or(100);
        let next = if direction > 0 {
            ZOOM_STEPS
                .iter()
                .copied()
                .find(|&step| step > current)
                .unwrap_or(*ZOOM_STEPS.last().unwrap_or(&400))
        } else {
            ZOOM_STEPS
                .iter()
                .rev()
                .copied()
                .find(|&step| step < current)
                .unwrap_or(*ZOOM_STEPS.first().unwrap_or(&25))
        };
        if next == current && self.zoom_percent.is_some() {
            return;
        }

        self.zoom_percent = Some(next);
        self.pdf_programmatic_scroll_until = Some(Instant::now() + Duration::from_millis(200));

        // Estimate the new scroll offset immediately from the exact page-card height math so
        // zooming stays anchored at the same reading ratio without jumping to the top.
        if let Some(doc) = self.active_doc()
            && let PreviewBody::Pdf { pages, .. } = &doc.body
            && !pages.is_empty()
        {
            let total_h: f32 = PDF_VIEWPORT_PAD_Y * 2.0
                + pages
                    .iter()
                    .map(|m| pdf_page_card_height(m, Some(next)))
                    .sum::<f32>()
                + PDF_CARD_GAP_Y * (pages.len().saturating_sub(1) as f32);
            let vp_h: f32 = self.pdf_scroll_handle.bounds().size.height.into();
            let est_max = (total_h - vp_h).max(0.0);
            let cur_x = self.pdf_scroll_handle.offset().x;
            self.pdf_scroll_handle
                .set_offset(point(cur_x, px(-(ratio * est_max))));
        }

        cx.notify();
    }

    /// Zooms the main image anchored at `cursor_pos` (or stage center when invoked via toolbar/keyboard).
    fn zoom_image_at(
        &mut self,
        direction: isize,
        cursor_pos: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.active_doc() else {
            return;
        };
        let (img_w, img_h) = match &doc.body {
            PreviewBody::Image { width, height, .. } => {
                (width.unwrap_or(800), height.unwrap_or(600))
            }
            PreviewBody::Pdf { .. } => {
                self.zoom_pdf(direction, cx);
                return;
            }
            _ => return,
        };

        let stage_bounds = self.image_stage_bounds.get();
        let fit_scale = fit_scale_for_stage(img_w, img_h, stage_bounds);
        let old_scale = self
            .zoom_percent
            .map(|pct| pct as f32 / 100.0)
            .unwrap_or(fit_scale);

        let cur_pct = (old_scale * 100.0).round() as u32;
        let next_pct = if direction > 0 {
            ZOOM_STEPS
                .iter()
                .copied()
                .find(|&step| step > cur_pct.saturating_add(2))
                .unwrap_or(*ZOOM_STEPS.last().unwrap_or(&800))
        } else {
            ZOOM_STEPS
                .iter()
                .rev()
                .copied()
                .find(|&step| step < cur_pct.saturating_sub(2))
                .unwrap_or(*ZOOM_STEPS.first().unwrap_or(&15))
        };

        let new_scale = next_pct as f32 / 100.0;

        if let (Some(cursor), Some(bounds)) = (cursor_pos, stage_bounds)
            && old_scale > 0.001
        {
            let center_x: f32 = (bounds.origin.x + bounds.size.width * 0.5).into();
            let center_y: f32 = (bounds.origin.y + bounds.size.height * 0.5).into();
            let cx_pos: f32 = cursor.x.into();
            let cy_pos: f32 = cursor.y.into();
            let rel_x = cx_pos - center_x;
            let rel_y = cy_pos - center_y;
            let ratio = 1.0 - (new_scale / old_scale);
            self.image_pan.0 += (rel_x - self.image_pan.0) * ratio;
            self.image_pan.1 += (rel_y - self.image_pan.1) * ratio;
        }

        self.zoom_percent = Some(next_pct);
        cx.notify();
    }

    fn zoom_lightbox_at(
        &mut self,
        direction: isize,
        cursor_pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(lb) = &mut self.lightbox else {
            return;
        };
        let stage_bounds = self.lightbox_bounds.get();
        let fit_scale = fit_scale_for_stage(lb.width, lb.height, stage_bounds);
        let old_scale = lb
            .zoom_percent
            .map(|pct| pct as f32 / 100.0)
            .unwrap_or(fit_scale);
        let cur_pct = (old_scale * 100.0).round() as u32;
        let next_pct = if direction > 0 {
            ZOOM_STEPS
                .iter()
                .copied()
                .find(|&step| step > cur_pct.saturating_add(2))
                .unwrap_or(*ZOOM_STEPS.last().unwrap_or(&800))
        } else {
            ZOOM_STEPS
                .iter()
                .rev()
                .copied()
                .find(|&step| step < cur_pct.saturating_sub(2))
                .unwrap_or(*ZOOM_STEPS.first().unwrap_or(&15))
        };
        let new_scale = next_pct as f32 / 100.0;
        if let Some(bounds) = stage_bounds
            && old_scale > 0.001
        {
            let center_x: f32 = (bounds.origin.x + bounds.size.width * 0.5).into();
            let center_y: f32 = (bounds.origin.y + bounds.size.height * 0.5).into();
            let cx_pos: f32 = cursor_pos.x.into();
            let cy_pos: f32 = cursor_pos.y.into();
            let rel_x = cx_pos - center_x;
            let rel_y = cy_pos - center_y;
            let ratio = 1.0 - (new_scale / old_scale);
            lb.pan.0 += (rel_x - lb.pan.0) * ratio;
            lb.pan.1 += (rel_y - lb.pan.1) * ratio;
        }
        lb.zoom_percent = Some(next_pct);
        cx.notify();
    }

    fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.zoom_percent = None;
        self.image_pan = (0.0, 0.0);
        self.image_dragging = false;
        cx.notify();
    }

    fn open_inline_image_lightbox(&mut self, key: String, caption: String, cx: &mut Context<Self>) {
        if let Some(loaded) = self.inline_images.get(&key) {
            self.webview.hide();
            self.lightbox = Some(LightboxState {
                image: loaded.image.clone(),
                caption,
                width: loaded.width,
                height: loaded.height,
                zoom_percent: None,
                pan: (0.0, 0.0),
                dragging: false,
                drag_origin: (0.0, 0.0),
                pan_start: (0.0, 0.0),
            });
            cx.notify();
        }
    }

    fn jump_text_minimap(&mut self, ratio: f32, cx: &mut Context<Self>) {
        let max_y: f32 = self.text_scroll_handle.max_offset().y.into();
        if max_y > 0.5 {
            let cur_x = self.text_scroll_handle.offset().x;
            self.text_scroll_handle
                .set_offset(point(cur_x, px(-(ratio.clamp(0.0, 1.0) * max_y))));
            cx.notify();
        }
    }

    fn spawn_preloader(&self) {
        if self.paths.len() <= 1 {
            return;
        }
        let mut neighbors = Vec::with_capacity(2);
        if self.current_index + 1 < self.paths.len() {
            neighbors.push(self.paths[self.current_index + 1].clone());
        }
        if self.current_index > 0 {
            neighbors.push(self.paths[self.current_index - 1].clone());
        }
        self.preload_paths(neighbors);
    }

    fn preload_paths(&self, neighbors: Vec<PathBuf>) {
        if neighbors.is_empty() {
            return;
        }
        let gen_id = self.preload_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let preload_gen = self.preload_generation.clone();
        let worker = self.preloader_worker.clone();
        let cache = self.cache.clone();

        let _ = std::thread::Builder::new()
            .name("glimpse-preloader".to_string())
            .spawn(move || {
                for path in neighbors.into_iter().take(2) {
                    if preload_gen.load(Ordering::Relaxed) != gen_id {
                        break;
                    }
                    let _ = decode_via_worker_cached(&path, &worker, &cache, 2);
                }
            });
    }

    fn install_current_plugin(&mut self, cx: &mut Context<Self>) {
        let Some(pkg_path) = self.active_display_path() else {
            return;
        };
        let plugins_dir = default_plugins_dir();
        let s = self.locale.strings();
        match install_package(&pkg_path, &plugins_dir) {
            Ok(installed) => {
                self.cache.clear();
                self.worker.reload_plugins();
                self.preloader_worker.reload_plugins();
                self.status_notice = Some(format!(
                    "{} ({} v{})",
                    s.toast_plugin_installed, installed.manifest.name, installed.manifest.version
                ));
            }
            Err(err) => {
                self.status_notice = Some(format!("{}: {err}", s.toast_plugin_failed));
            }
        }
        cx.notify();
    }

    fn navigate_delta(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc()
            && matches!(doc.body, PreviewBody::Pdf { ref pages, .. } if pages.len() > 1)
        {
            self.switch_pdf_page(delta, cx);
            return;
        }
        if self.paths.len() <= 1 {
            return;
        }
        let len = self.paths.len() as isize;
        let next = (self.current_index as isize + delta).rem_euclid(len) as usize;
        if next != self.current_index {
            self.current_index = next;
            self.load_current(window, cx);
            cx.notify();
        }
    }

    fn copy_path_to_clipboard(&mut self, path: &Path, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(
            path.to_string_lossy().into_owned(),
        ));
        self.status_notice = Some(self.locale.strings().toast_path_copied.into());
        cx.notify();
    }

    fn copy_table_selection_or_all(&mut self, mode: TableCopyMode, cx: &mut Context<Self>) {
        let Some(doc) = self.active_doc().cloned() else {
            return;
        };
        let PreviewBody::Table { sheets, .. } = &doc.body else {
            return;
        };
        let Some(sheet) = sheets.get(self.active_sheet).or_else(|| sheets.first()) else {
            return;
        };
        let s = self.locale.strings();
        match mode {
            TableCopyMode::Cell => {
                if let Some((r, c)) = self.table_selected_cell
                    && let Some(val) = sheet.rows.get(r).and_then(|row| row.get(c))
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(val.clone()));
                    self.status_notice = Some(s.toast_cell_copied.into());
                    cx.notify();
                }
            }
            TableCopyMode::Row => {
                if let Some((r, _)) = self.table_selected_cell
                    && let Some(row) = sheet.rows.get(r)
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(row.join("\t")));
                    self.status_notice = Some(s.toast_row_copied.into());
                    cx.notify();
                }
            }
            TableCopyMode::All => {
                let mut out = String::new();
                if !sheet.headers.is_empty() {
                    out.push_str(&sheet.headers.join("\t"));
                    out.push('\n');
                }
                for row in &sheet.rows {
                    out.push_str(&row.join("\t"));
                    out.push('\n');
                }
                cx.write_to_clipboard(ClipboardItem::new_string(out));
                self.status_notice = Some(s.toast_table_copied.into());
                cx.notify();
            }
        }
    }

    fn copy_selected_text(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let sel = TextSelection::selected_text(window, cx);
        if !sel.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(sel));
            self.status_notice = Some(self.locale.strings().toast_selection_copied.into());
            cx.notify();
            return true;
        }
        false
    }

    fn copy_current(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        // 1. If the user dragged a text selection, copy the exact selected text first!
        if let Some(win) = window
            && self.copy_selected_text(win, cx)
        {
            return;
        }

        // 2. If the image Lightbox is open, copy the lightbox image
        if let Some(lb) = &self.lightbox {
            cx.write_to_clipboard(ClipboardItem::new_image(lb.image.as_ref()));
            self.status_notice = Some(self.locale.strings().toast_image_copied.into());
            cx.notify();
            return;
        }

        let Some(doc) = self.active_doc().cloned() else {
            return;
        };
        let s = self.locale.strings();

        match &doc.body {
            PreviewBody::Image { .. } => {
                if let Some(img) = &self.cached_gpui_image {
                    cx.write_to_clipboard(ClipboardItem::new_image(img.as_ref()));
                    self.status_notice = Some(s.toast_image_copied.into());
                    cx.notify();
                }
            }
            PreviewBody::Pdf { .. } => {
                if let Some(img) = self
                    .cached_pdf_pages
                    .get(self.active_pdf_page)
                    .or_else(|| self.cached_pdf_pages.first())
                {
                    cx.write_to_clipboard(ClipboardItem::new_image(img.as_ref()));
                    self.status_notice = Some(s.toast_pdf_copied.into());
                    cx.notify();
                }
            }
            PreviewBody::Text { content, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_string(content.clone()));
                self.status_notice = Some(s.toast_text_copied.into());
                cx.notify();
            }
            PreviewBody::Markdown { raw_markdown, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_string(raw_markdown.clone()));
                self.status_notice = Some(s.toast_md_copied.into());
                cx.notify();
            }
            PreviewBody::Html {
                raw_html, link_url, ..
            } => {
                let txt = link_url.as_deref().unwrap_or(raw_html.as_str()).to_string();
                cx.write_to_clipboard(ClipboardItem::new_string(txt));
                self.status_notice = Some(s.toast_text_copied.into());
                cx.notify();
            }
            PreviewBody::Hex { lines, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
                self.status_notice = Some(s.toast_hex_copied.into());
                cx.notify();
            }
            PreviewBody::Table { .. } => {
                if self.table_selected_cell.is_some() {
                    self.copy_table_selection_or_all(TableCopyMode::Cell, cx);
                } else {
                    self.copy_table_selection_or_all(TableCopyMode::All, cx);
                }
            }
            _ => {
                if let Some(path) = self.active_display_path() {
                    self.copy_path_to_clipboard(&path, cx);
                }
            }
        }
    }

    fn is_any_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.search_input.focus_handle(cx).is_focused(window)
            || self.font_sample_input.focus_handle(cx).is_focused(window)
    }

    fn is_any_ime_composing(&self, cx: &App) -> bool {
        self.search_input.read(cx).is_composing() || self.font_sample_input.read(cx).is_composing()
    }

    fn rebuild_search(&mut self, cx: &mut Context<Self>) {
        self.search_matcher = SearchMatcher::compile(&self.search_query, self.search_options);
        self.active_search_match = 0;
        self.refresh_search_matches();
        self.scroll_to_active_search_match();
        cx.notify();
    }

    fn refresh_search_matches(&mut self) {
        if !self.search_matcher.is_active() {
            self.search_match_positions.clear();
            self.active_search_match = 0;
            return;
        }
        let Some(doc) = self.active_doc() else {
            self.search_match_positions.clear();
            self.active_search_match = 0;
            return;
        };

        let mut positions = Vec::new();
        let is_source_text = match &doc.body {
            PreviewBody::Text {
                content,
                highlighted_lines,
                ..
            } => Some((content.as_str(), highlighted_lines.as_deref())),
            PreviewBody::Markdown {
                raw_markdown,
                source_highlighted_lines,
                ..
            } if self.markdown_source_mode => {
                Some((raw_markdown.as_str(), source_highlighted_lines.as_deref()))
            }
            PreviewBody::Html {
                raw_html,
                source_highlighted_lines,
                ..
            } if self.html_mode == HtmlViewMode::Source => {
                Some((raw_html.as_str(), source_highlighted_lines.as_deref()))
            }
            _ => None,
        };

        if let Some((content, hl_lines)) = is_source_text {
            if let Some(lines) = hl_lines {
                for (idx, spans) in lines.iter().take(MAX_RENDERED_LINES).enumerate() {
                    let mut plain = String::new();
                    for span in spans {
                        plain.push_str(&span.text);
                    }
                    if self.search_matcher.is_match(&plain) {
                        positions.push(idx);
                    }
                }
            } else {
                for (idx, line) in content.lines().take(MAX_RENDERED_LINES).enumerate() {
                    if self.search_matcher.is_match(line) {
                        positions.push(idx);
                    }
                }
            }
        } else {
            match &doc.body {
                PreviewBody::Markdown { blocks, .. } | PreviewBody::Html { blocks, .. } => {
                    for (idx, block) in blocks.iter().enumerate() {
                        if self.search_matcher.is_match(&block.plain_text()) {
                            positions.push(idx);
                        }
                    }
                }
                PreviewBody::Folder { entries, .. } => {
                    for (idx, entry) in entries.iter().enumerate() {
                        if self.search_matcher.is_match(&entry.name) {
                            positions.push(idx);
                        }
                    }
                }
                PreviewBody::Archive { entries, .. } => {
                    for (idx, entry) in entries.iter().enumerate() {
                        if self.search_matcher.is_match(&entry.path) {
                            positions.push(idx);
                        }
                    }
                }
                PreviewBody::Table { sheets, .. } => {
                    if let Some(sheet) = sheets.get(self.active_sheet).or_else(|| sheets.first()) {
                        for (idx, row) in sheet.rows.iter().enumerate() {
                            if row.iter().any(|c| self.search_matcher.is_match(c)) {
                                positions.push(idx);
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        self.search_match_positions = positions;
        if self.search_match_positions.is_empty()
            || self.active_search_match >= self.search_match_positions.len()
        {
            self.active_search_match = 0;
        }
    }

    fn active_search_target_index(&self) -> Option<usize> {
        self.search_match_positions
            .get(self.active_search_match)
            .copied()
    }

    fn step_search_match(&mut self, delta: isize, cx: &mut Context<Self>) {
        let total = self.search_match_positions.len();
        if total == 0 {
            return;
        }
        let next =
            ((self.active_search_match as isize + delta).rem_euclid(total as isize)) as usize;
        self.active_search_match = next;
        self.scroll_to_active_search_match();
        cx.notify();
    }

    fn scroll_to_active_search_match(&self) {
        let Some(target_idx) = self.active_search_target_index() else {
            return;
        };
        let Some(doc) = self.active_doc() else {
            return;
        };

        let text_line_count = match &doc.body {
            PreviewBody::Text {
                content,
                highlighted_lines,
                ..
            } => Some(
                highlighted_lines
                    .as_ref()
                    .map(|l| l.len().min(MAX_RENDERED_LINES))
                    .unwrap_or_else(|| content.lines().take(MAX_RENDERED_LINES).count()),
            ),
            PreviewBody::Markdown {
                raw_markdown,
                source_highlighted_lines,
                ..
            } if self.markdown_source_mode => Some(
                source_highlighted_lines
                    .as_ref()
                    .map(|l| l.len().min(MAX_RENDERED_LINES))
                    .unwrap_or_else(|| raw_markdown.lines().take(MAX_RENDERED_LINES).count()),
            ),
            PreviewBody::Html {
                raw_html,
                source_highlighted_lines,
                ..
            } if self.html_mode == HtmlViewMode::Source => Some(
                source_highlighted_lines
                    .as_ref()
                    .map(|l| l.len().min(MAX_RENDERED_LINES))
                    .unwrap_or_else(|| raw_html.lines().take(MAX_RENDERED_LINES).count()),
            ),
            _ => None,
        };

        if let Some(total_lines) = text_line_count {
            let max_off: f32 = self.text_scroll_handle.max_offset().y.into();
            if max_off > 1.0 {
                let target_y = if self.word_wrap {
                    let ratio = (target_idx as f32 / total_lines.max(1) as f32).clamp(0.0, 1.0);
                    (ratio * max_off).clamp(0.0, max_off)
                } else {
                    let vp_h: f32 = self.text_scroll_handle.bounds().size.height.into();
                    (target_idx as f32 * 21.0 - vp_h * 0.30).clamp(0.0, max_off)
                };
                self.text_scroll_handle
                    .set_offset(point(self.text_scroll_handle.offset().x, px(-target_y)));
            }
            return;
        }

        if matches!(
            &doc.body,
            PreviewBody::Markdown { .. } | PreviewBody::Html { .. }
        ) {
            self.rich_scroll_handle.scroll_to_top_of_item(target_idx);
        }
    }

    fn close_search_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_search = false;
        self.search_query.clear();
        self.search_matcher = SearchMatcher::default();
        self.search_match_positions.clear();
        self.active_search_match = 0;
        self.search_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    fn on_input_escape(&mut self, _: &InputEscape, window: &mut Window, cx: &mut Context<Self>) {
        let recently_composing = self.is_any_ime_composing(cx)
            || self
                .last_ime_composing_at
                .is_some_and(|t| t.elapsed() < Duration::from_millis(160));
        if recently_composing {
            return;
        }
        if self.search_input.focus_handle(cx).is_focused(window) && self.show_search {
            self.close_search_bar(window, cx);
        } else if self.font_sample_input.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    fn on_dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.lightbox.is_some() {
            self.lightbox = None;
            cx.notify();
        } else if self.show_search {
            self.close_search_bar(window, cx);
        } else if self.split_doc.is_some() {
            self.close_split_preview(window, cx);
        } else {
            self.dismiss_or_hide(window, cx);
        }
    }

    fn on_space_dismiss(&mut self, _: &SpaceDismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_any_text_input_focused(window, cx) {
            return;
        }
        if self.lightbox.is_some() {
            self.lightbox = None;
            cx.notify();
            return;
        }
        self.dismiss_or_hide(window, cx);
    }

    fn on_open_current(&mut self, _: &OpenCurrent, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_any_text_input_focused(window, cx) {
            return;
        }
        if let Some(path) = self.active_display_path() {
            let _ = native_platform().open_with_default(&path);
            if !self.pinned {
                self.dismiss_or_hide(window, cx);
            }
        }
    }

    fn on_prev_file(&mut self, _: &PrevFile, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_any_text_input_focused(window, cx) {
            self.navigate_delta(-1, window, cx);
        }
    }

    fn on_next_file(&mut self, _: &NextFile, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_any_text_input_focused(window, cx) {
            self.navigate_delta(1, window, cx);
        }
    }

    fn on_toggle_search(&mut self, _: &ToggleSearch, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_search && self.search_input.focus_handle(cx).is_focused(window) {
            self.close_search_bar(window, cx);
        } else {
            self.show_search = true;
            self.refresh_search_matches();
            self.search_input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        }
    }

    fn on_copy_current(&mut self, _: &CopyCurrent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_any_text_input_focused(window, cx) {
            self.copy_current(Some(window), cx);
        }
    }

    fn on_select_all(&mut self, _: &SelectAllText, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_any_text_input_focused(window, cx) {
            TextSelection::select_all(window, cx);
            cx.notify();
        }
    }

    fn on_toggle_spotter(
        &mut self,
        _: &ToggleSpotter,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_spotter = !self.show_spotter;
        cx.notify();
    }

    fn on_toggle_pin(&mut self, _: &TogglePin, _window: &mut Window, cx: &mut Context<Self>) {
        self.pinned = !self.pinned;
        cx.notify();
    }

    fn on_zoom_in(&mut self, _: &ZoomIn, _window: &mut Window, cx: &mut Context<Self>) {
        self.zoom_image_at(1, None, cx);
    }

    fn on_zoom_out(&mut self, _: &ZoomOut, _window: &mut Window, cx: &mut Context<Self>) {
        self.zoom_image_at(-1, None, cx);
    }

    fn on_zoom_reset(&mut self, _: &ZoomReset, _window: &mut Window, cx: &mut Context<Self>) {
        self.reset_zoom(cx);
    }

    /// Renders a single decoded `PreviewDocument` body (shared between primary and split right pane).
    fn render_document_body(&self, doc: &PreviewDocument, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();

        match &doc.body {
            PreviewBody::Text {
                content,
                encoding,
                language_hint,
                highlighted_lines,
                truncated,
                total_bytes,
            } => {
                let bounds_cell = self.minimap_bounds.clone();
                let e_jump = cx.weak_entity();
                render_text_view(
                    content,
                    encoding,
                    language_hint.as_deref(),
                    highlighted_lines.as_deref(),
                    *truncated,
                    *total_bytes,
                    &self.search_matcher,
                    self.active_search_target_index(),
                    self.word_wrap,
                    self.show_minimap,
                    &self.text_scroll_handle,
                    &self.selection_handles,
                    self.minimap_bounds.get(),
                    s,
                    move |b| bounds_cell.set(Some(b)),
                    move |ratio, _window, cx| {
                        if let Some(view) = e_jump.upgrade() {
                            view.update(cx, |this, cx| this.jump_text_minimap(ratio, cx));
                        }
                    },
                    cx,
                )
            }
            PreviewBody::Image {
                width,
                height,
                source_note,
                ..
            } => {
                let bounds_cell = self.image_stage_bounds.clone();
                let e_wheel = cx.weak_entity();
                let e_down = cx.weak_entity();
                let e_move = cx.weak_entity();
                let e_up = cx.weak_entity();
                render_image_view(
                    self.cached_gpui_image.as_ref(),
                    *width,
                    *height,
                    self.zoom_percent,
                    self.image_pan,
                    self.image_dragging,
                    self.image_checkerboard,
                    source_note.as_deref(),
                    s,
                    move |b| bounds_cell.set(Some(b)),
                    move |ev: &ScrollEvent, _window, cx| {
                        let dy: f32 = ev.delta.pixel_delta(px(24.0)).y.into();
                        if dy.abs() > 0.1
                            && let Some(view) = e_wheel.upgrade()
                        {
                            let pos = ev.position;
                            view.update(cx, |this, cx| {
                                this.zoom_image_at(if dy > 0.0 { 1 } else { -1 }, Some(pos), cx);
                            });
                        }
                    },
                    move |ev: &MouseDownEvent, _window, cx| {
                        if let Some(view) = e_down.upgrade() {
                            view.update(cx, |this, cx| {
                                if this.zoom_percent.is_some() {
                                    this.image_dragging = true;
                                    this.image_drag_origin =
                                        (ev.position.x.into(), ev.position.y.into());
                                    this.image_pan_start = this.image_pan;
                                    cx.notify();
                                }
                            });
                        }
                    },
                    move |ev: &MouseMoveEvent, _window, cx| {
                        if let Some(view) = e_move.upgrade() {
                            view.update(cx, |this, cx| {
                                if this.image_dragging {
                                    let mx: f32 = ev.position.x.into();
                                    let my: f32 = ev.position.y.into();
                                    this.image_pan = (
                                        this.image_pan_start.0 + (mx - this.image_drag_origin.0),
                                        this.image_pan_start.1 + (my - this.image_drag_origin.1),
                                    );
                                    cx.notify();
                                }
                            });
                        }
                    },
                    move |_ev: &MouseUpEvent, _window, cx| {
                        if let Some(view) = e_up.upgrade() {
                            view.update(cx, |this, cx| {
                                if this.image_dragging {
                                    this.image_dragging = false;
                                    cx.notify();
                                }
                            });
                        }
                    },
                    cx,
                )
            }
            PreviewBody::Markdown {
                blocks,
                raw_markdown,
                source_highlighted_lines,
                truncated,
            } => {
                let e_copy = cx.weak_entity();
                let e_img = cx.weak_entity();
                let e_mermaid = cx.weak_entity();
                let e_jump = cx.weak_entity();
                let bounds_cell = self.minimap_bounds.clone();
                render_markdown_view(
                    blocks,
                    raw_markdown,
                    Some("Markdown"),
                    source_highlighted_lines.as_deref(),
                    *truncated,
                    &self.search_matcher,
                    self.active_search_target_index(),
                    self.markdown_source_mode,
                    self.word_wrap,
                    self.show_minimap,
                    self.active_heading_block,
                    &self.rich_scroll_handle,
                    &self.text_scroll_handle,
                    &self.selection_handles,
                    self.minimap_bounds.get(),
                    &self.inline_images,
                    &self.mermaid_source_blocks,
                    s,
                    |url| {
                        let _ = native_platform().open_with_default(Path::new(&url));
                    },
                    move |code, _window, cx| {
                        if let Some(view) = e_copy.upgrade() {
                            view.update(cx, |this, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(code));
                                this.status_notice =
                                    Some(this.locale.strings().toast_code_copied.into());
                                cx.notify();
                            });
                        }
                    },
                    move |key, caption, _window, cx| {
                        if let Some(view) = e_img.upgrade() {
                            view.update(cx, |this, cx| {
                                this.open_inline_image_lightbox(key, caption, cx);
                            });
                        }
                    },
                    move |block_idx, _window, cx| {
                        if let Some(view) = e_mermaid.upgrade() {
                            view.update(cx, |this, cx| {
                                if !this.mermaid_source_blocks.remove(&block_idx) {
                                    this.mermaid_source_blocks.insert(block_idx);
                                }
                                cx.notify();
                            });
                        }
                    },
                    move |b| bounds_cell.set(Some(b)),
                    move |ratio, _window, cx| {
                        if let Some(view) = e_jump.upgrade() {
                            view.update(cx, |this, cx| this.jump_text_minimap(ratio, cx));
                        }
                    },
                    cx,
                )
            }
            PreviewBody::Html {
                blocks,
                raw_html,
                source_highlighted_lines,
                link_url,
                truncated,
                ..
            } => {
                let e_copy = cx.weak_entity();
                let e_img = cx.weak_entity();
                let e_jump = cx.weak_entity();
                let mm_bounds = self.minimap_bounds.clone();
                let wv_bounds = self.webview_bounds.clone();
                render_html_view(
                    blocks,
                    raw_html,
                    source_highlighted_lines.as_deref(),
                    link_url.as_deref(),
                    *truncated,
                    &self.search_matcher,
                    self.active_search_target_index(),
                    self.html_mode,
                    self.word_wrap,
                    self.show_minimap,
                    NativeWebViewHost::is_supported(),
                    self.webview.last_error(),
                    self.active_heading_block,
                    &self.rich_scroll_handle,
                    &self.text_scroll_handle,
                    &self.selection_handles,
                    self.minimap_bounds.get(),
                    &self.inline_images,
                    s,
                    |url| {
                        let _ = native_platform().open_with_default(Path::new(&url));
                    },
                    move |code, _window, cx| {
                        if let Some(view) = e_copy.upgrade() {
                            view.update(cx, |this, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(code));
                                this.status_notice =
                                    Some(this.locale.strings().toast_code_copied.into());
                                cx.notify();
                            });
                        }
                    },
                    move |key, caption, _window, cx| {
                        if let Some(view) = e_img.upgrade() {
                            view.update(cx, |this, cx| {
                                this.open_inline_image_lightbox(key, caption, cx);
                            });
                        }
                    },
                    move |b| mm_bounds.set(Some(b)),
                    move |ratio, _window, cx| {
                        if let Some(view) = e_jump.upgrade() {
                            view.update(cx, |this, cx| this.jump_text_minimap(ratio, cx));
                        }
                    },
                    move |b| wv_bounds.set(Some(b)),
                    cx,
                )
            }
            PreviewBody::Table {
                format,
                sheets,
                truncated,
            } => {
                let sheet_tabs = if sheets.len() > 1 {
                    let mut bar = div().flex().flex_row().flex_wrap().gap_1();
                    for (idx, sheet) in sheets.iter().enumerate() {
                        let active = idx == self.active_sheet;
                        let mut btn = Button::new(ElementId::Name(format!("sheet-{idx}").into()))
                            .xsmall()
                            .label(sheet.name.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.active_sheet = idx;
                                this.table_selected_cell = None;
                                this.table_sort = None;
                                this.refresh_search_matches();
                                cx.notify();
                            }));
                        btn = if active { btn.primary() } else { btn.ghost() };
                        bar = bar.child(btn);
                    }
                    Some(bar.into_any_element())
                } else {
                    None
                };

                let e_cell = cx.weak_entity();
                let e_sort = cx.weak_entity();
                render_table_view(
                    format,
                    sheets,
                    self.active_sheet,
                    *truncated,
                    &self.search_matcher,
                    self.table_selected_cell,
                    self.table_sort,
                    &self.table_scroll_handle,
                    sheet_tabs,
                    s,
                    move |row, col, _window, cx| {
                        if let Some(view) = e_cell.upgrade() {
                            view.update(cx, |this, cx| {
                                this.table_selected_cell = Some((row, col));
                                cx.notify();
                            });
                        }
                    },
                    move |col, _window, cx| {
                        if let Some(view) = e_sort.upgrade() {
                            view.update(cx, |this, cx| {
                                this.table_sort = match this.table_sort {
                                    Some(prev) if prev.col == col && prev.ascending => {
                                        Some(TableSort {
                                            col,
                                            ascending: false,
                                        })
                                    }
                                    Some(prev) if prev.col == col => None,
                                    _ => Some(TableSort {
                                        col,
                                        ascending: true,
                                    }),
                                };
                                cx.notify();
                            });
                        }
                    },
                    cx,
                )
            }
            PreviewBody::Pdf {
                page_count,
                pages,
                truncated,
                ..
            } => {
                let e_page = cx.weak_entity();
                let e_zoom = cx.weak_entity();
                render_pdf_view(
                    *page_count,
                    pages,
                    &self.cached_pdf_pages,
                    self.active_pdf_page,
                    self.zoom_percent,
                    *truncated,
                    &self.pdf_scroll_handle,
                    s,
                    move |idx, _window, cx| {
                        if let Some(view) = e_page.upgrade() {
                            view.update(cx, |this, cx| {
                                if this.active_pdf_page != idx {
                                    this.active_pdf_page = idx;
                                    if this.show_pdf_nav
                                        && this.pdf_nav_tab == PdfNavTab::Thumbnails
                                    {
                                        this.pdf_nav_scroll_handle.scroll_to_item(idx);
                                    }
                                    cx.notify();
                                }
                            });
                        }
                    },
                    move |dir, _window, cx| {
                        if let Some(view) = e_zoom.upgrade() {
                            view.update(cx, |this, cx| {
                                this.zoom_pdf(dir, cx);
                            });
                        }
                    },
                    cx,
                )
            }
            PreviewBody::Font {
                family,
                subfamily,
                full_name,
                version,
                glyph_count,
                weight,
                is_italic,
                is_monospace,
                has_cjk,
                font_bytes,
            } => {
                let reg_key = format!(
                    "{}::{}",
                    self.active_display_path()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    full_name
                );
                let loaded = font_bytes.is_some() && self.registered_fonts.contains(&reg_key);
                render_font_view(
                    family,
                    subfamily,
                    full_name,
                    version.as_deref(),
                    *glyph_count,
                    *weight,
                    *is_italic,
                    *is_monospace,
                    *has_cjk,
                    loaded,
                    &self.font_custom_sample,
                    &self.font_sample_input,
                    &self.font_scroll_handle,
                    s,
                    cx,
                )
            }
            PreviewBody::Audio {
                format,
                title,
                artist,
                album,
                duration_secs,
                sample_rate,
                channels,
                bitrate_kbps,
                waveform,
                ..
            } => render_audio_view(
                format,
                title.as_deref(),
                artist.as_deref(),
                album.as_deref(),
                *duration_secs,
                *sample_rate,
                *channels,
                *bitrate_kbps,
                self.cached_audio_cover.as_ref(),
                waveform,
                &doc.title,
                s,
                cx,
            ),
            PreviewBody::PropertyCard { heading, summary } => {
                let can_install = doc.actions.iter().any(|a| a.id == "install_plugin");
                let mut card = div()
                    .flex()
                    .flex_col()
                    .w(px(500.0))
                    .max_w_full()
                    .p_5()
                    .gap_3()
                    .rounded_xl()
                    .bg(cx.theme().secondary.opacity(0.65))
                    .border_1()
                    .border_color(cx.theme().border.opacity(0.5))
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(heading.clone()),
                    );

                if let Some(desc) = summary {
                    card = card.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(desc.clone()),
                    );
                }

                for prop in &doc.properties {
                    card = card.child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .gap_3()
                            .text_xs()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(s.translate_property_label(&prop.label).to_string()),
                            )
                            .child(div().flex_1().text_right().child(prop.value.clone())),
                    );
                }

                if can_install {
                    card = card.child(
                        div().pt_2().child(
                            Button::new("install-plugin-card-btn")
                                .primary()
                                .small()
                                .label(s.install_plugin)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.install_current_plugin(cx);
                                })),
                        ),
                    );
                }

                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .h_full()
                    .items_center()
                    .justify_center()
                    .p_6()
                    .child(card)
                    .into_any_element()
            }
            PreviewBody::Hex {
                lines,
                inspected_bytes,
                total_bytes,
            } => {
                let mut rows = div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .p_4()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .gap_0();
                for (i, line) in lines.iter().enumerate() {
                    let el: AnyElement = if let Some(h) = self.selection_handles.get(i) {
                        crate::selectable_text::SelectableText::new(
                            h.clone(),
                            line.clone(),
                            Vec::new(),
                            i as u64,
                        )
                        .into_any_element()
                    } else {
                        div().child(line.clone()).into_any_element()
                    };
                    rows = rows.child(div().py(px(1.5)).child(el));
                }
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .w_full()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .h_full()
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_1()
                            .w_full()
                            .min_h(px(0.0))
                            .overflow_hidden()
                            .child(
                                div()
                                    .id("hex-preview-viewport")
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .w_full()
                                    .min_h(px(0.0))
                                    .h_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.text_scroll_handle)
                                    .child(rows),
                            )
                            .child(Scrollbar::vertical(&self.text_scroll_handle)),
                    )
                    .child(
                        div()
                            .px_4()
                            .py(px(5.0))
                            .flex_shrink_0()
                            .border_t_1()
                            .border_color(cx.theme().border.opacity(0.35))
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!(
                                "{} · {inspected_bytes} {} {total_bytes} B",
                                s.hex_inspection, s.hex_of
                            )),
                    )
                    .into_any_element()
            }
            PreviewBody::Unsupported { reason } => div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .h_full()
                .items_center()
                .justify_center()
                .p_6()
                .child(Label::new(reason.clone()))
                .into_any_element(),
            PreviewBody::Archive { .. }
            | PreviewBody::Folder { .. }
            | PreviewBody::Redirect { .. } => div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .h_full()
                .items_center()
                .justify_center()
                .p_6()
                .child(Label::new(doc.title.clone()))
                .into_any_element(),
        }
    }

    /// Wraps the center main preview content with an optional split-view close header and a
    /// unified right-click context menu (built-in actions + dynamic plugin `PreviewAction` items).
    fn wrap_main_preview_island(&self, content: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();
        let border = cx.theme().border.opacity(0.42);
        let muted = cx.theme().muted_foreground;

        let mut wrapper = div()
            .id("main-preview-island-inner")
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .h_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden();

        // When previewing a file inside a Folder or Archive split view, show a crisp compact bar
        // with the active file name and an explicit "Close Preview (×)" button.
        if let Some(split_doc) = &self.split_doc {
            let split_name = split_doc.title.clone();
            let split_sub = split_doc.subtitle.clone();
            wrapper = wrapper.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py(px(5.0))
                    .flex_shrink_0()
                    .bg(cx.theme().secondary.opacity(0.45))
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(render_file_icon(&split_name, false, false, cx))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(split_name),
                            )
                            .when_some(split_sub, |d, sub| {
                                d.child(div().text_xs().text_color(muted).truncate().child(sub))
                            }),
                    )
                    .child(
                        Button::new("close-split-preview-btn")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Close).w(px(13.0)).h(px(13.0)))
                            .label(s.close_preview)
                            .tooltip(s.tip_close_split)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_split_preview(window, cx);
                            })),
                    ),
            );
        }

        wrapper = wrapper.child(content);

        // Attach unified right-click Context Menu (built-ins + open plugin PreviewAction items).
        let weak = cx.weak_entity();
        wrapper
            .context_menu(move |mut menu, window, cx| {
                let Some(view) = weak.upgrade() else {
                    return menu;
                };
                let has_selection = TextSelection::has_selection(window, cx);
                let (
                    s,
                    is_text_like,
                    is_image,
                    is_table,
                    has_table_cell,
                    has_split,
                    active_path,
                    plugin_actions,
                ) = view.read_with(cx, |this, _| {
                    let doc = this.active_doc();
                    let is_text_like = matches!(
                        doc.map(|d| &d.body),
                        Some(
                            PreviewBody::Text { .. }
                                | PreviewBody::Markdown { .. }
                                | PreviewBody::Html { .. }
                                | PreviewBody::Hex { .. }
                        )
                    );
                    let is_image = matches!(doc.map(|d| &d.body), Some(PreviewBody::Image { .. }));
                    let is_table = matches!(doc.map(|d| &d.body), Some(PreviewBody::Table { .. }));
                    let plugin_actions: Vec<(String, String)> = doc
                        .map(|d| {
                            d.actions
                                .iter()
                                .filter(|a| {
                                    matches!(
                                        a.placement,
                                        ActionPlacement::ContextMenu | ActionPlacement::Both
                                    ) && !matches!(
                                        a.id.as_str(),
                                        "copy_text" | "copy_image" | "zoom_reset"
                                    )
                                })
                                .map(|a| (a.id.clone(), a.label.clone()))
                                .collect()
                        })
                        .unwrap_or_default();
                    (
                        this.locale.strings(),
                        is_text_like,
                        is_image,
                        is_table,
                        this.table_selected_cell.is_some(),
                        this.split_doc.is_some(),
                        this.active_display_path(),
                        plugin_actions,
                    )
                });

                if has_selection {
                    let v = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(s.ctx_copy_selection)
                            .icon(IconName::Copy)
                            .on_click(move |_, window, cx| {
                                v.update(cx, |this, cx| {
                                    this.copy_selected_text(window, cx);
                                });
                            }),
                    );
                }

                if is_text_like {
                    let v1 = view.clone();
                    let v2 = view.clone();
                    menu = menu
                        .item(
                            PopupMenuItem::new(s.ctx_copy_all)
                                .icon(IconName::Copy)
                                .on_click(move |_, _window, cx| {
                                    v1.update(cx, |this, cx| this.copy_current(None, cx));
                                }),
                        )
                        .item(PopupMenuItem::new(s.ctx_select_all).on_click(
                            move |_, window, cx| {
                                v2.update(cx, |this, cx| {
                                    this.on_select_all(&SelectAllText, window, cx);
                                });
                            },
                        ));
                }

                if is_image {
                    let v1 = view.clone();
                    let v2 = view.clone();
                    let v3 = view.clone();
                    let v4 = view.clone();
                    let v5 = view.clone();
                    menu = menu
                        .item(
                            PopupMenuItem::new(s.ctx_copy_image)
                                .icon(IconName::Copy)
                                .on_click(move |_, _window, cx| {
                                    v1.update(cx, |this, cx| this.copy_current(None, cx));
                                }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new(s.ctx_zoom_fit).on_click(move |_, _window, cx| {
                                v2.update(cx, |this, cx| this.reset_zoom(cx));
                            }),
                        )
                        .item(
                            PopupMenuItem::new(s.ctx_zoom_100).on_click(move |_, _window, cx| {
                                v3.update(cx, |this, cx| {
                                    this.zoom_percent = Some(100);
                                    this.image_pan = (0.0, 0.0);
                                    cx.notify();
                                });
                            }),
                        )
                        .item(
                            PopupMenuItem::new(s.ctx_rotate_90)
                                .icon(IconName::RotateCw)
                                .on_click(move |_, _window, cx| {
                                    v4.update(cx, |this, cx| this.rotate_image_cw(cx));
                                }),
                        )
                        .item(
                            PopupMenuItem::new(s.ctx_checkerboard)
                                .icon(IconName::Grid2x2)
                                .on_click(move |_, _window, cx| {
                                    v5.update(cx, |this, cx| {
                                        this.image_checkerboard = !this.image_checkerboard;
                                        cx.notify();
                                    });
                                }),
                        );
                }

                if is_table {
                    if has_table_cell {
                        let v1 = view.clone();
                        let v2 = view.clone();
                        menu = menu
                            .item(
                                PopupMenuItem::new(s.ctx_copy_cell)
                                    .icon(IconName::Copy)
                                    .on_click(move |_, _window, cx| {
                                        v1.update(cx, |this, cx| {
                                            this.copy_table_selection_or_all(
                                                TableCopyMode::Cell,
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .item(
                                PopupMenuItem::new(s.ctx_copy_row)
                                    .icon(IconName::Copy)
                                    .on_click(move |_, _window, cx| {
                                        v2.update(cx, |this, cx| {
                                            this.copy_table_selection_or_all(
                                                TableCopyMode::Row,
                                                cx,
                                            );
                                        });
                                    }),
                            );
                    }
                    let v3 = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(s.ctx_copy_table)
                            .icon(IconName::Copy)
                            .on_click(move |_, _window, cx| {
                                v3.update(cx, |this, cx| {
                                    this.copy_table_selection_or_all(TableCopyMode::All, cx);
                                });
                            }),
                    );
                }

                if let Some(path) = active_path {
                    menu = menu.separator();
                    let p_copy = path.clone();
                    let p_open = path.clone();
                    let p_reveal = path;
                    let v_copy = view.clone();
                    menu = menu
                        .item(
                            PopupMenuItem::new(s.ctx_copy_path)
                                .icon(IconName::Copy)
                                .on_click(move |_, _window, cx| {
                                    v_copy.update(cx, |this, cx| {
                                        this.copy_path_to_clipboard(&p_copy, cx);
                                    });
                                }),
                        )
                        .item(
                            PopupMenuItem::new(s.ctx_open_default)
                                .icon(IconName::ExternalLink)
                                .on_click(move |_, _window, _| {
                                    let _ = native_platform().open_with_default(&p_open);
                                }),
                        )
                        .item(
                            PopupMenuItem::new(s.ctx_reveal_folder)
                                .icon(IconName::FolderOpen)
                                .on_click(move |_, _window, _| {
                                    reveal_in_folder(&p_reveal);
                                }),
                        );
                }

                if has_split {
                    let v_close = view.clone();
                    menu = menu.separator().item(
                        PopupMenuItem::new(s.ctx_close_split)
                            .icon(IconName::Close)
                            .on_click(move |_, window, cx| {
                                v_close.update(cx, |this, cx| {
                                    this.close_split_preview(window, cx);
                                });
                            }),
                    );
                }

                // Dynamic plugin-contributed context-menu actions (open to official & community plugins!).
                if !plugin_actions.is_empty() {
                    menu = menu.separator();
                    for (act_id, act_label) in plugin_actions {
                        let v_act = view.clone();
                        menu = menu.item(PopupMenuItem::new(act_label).on_click(
                            move |_, window, cx| {
                                v_act.update(cx, |this, cx| {
                                    this.run_plugin_action(&act_id, window, cx);
                                });
                            },
                        ));
                    }
                }

                menu
            })
            .into_any_element()
    }

    /// Assembles all visible floating [`IslandPane`] cards into the universal draggable Islands workspace.
    fn render_workspace_islands(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();

        if let Some(err) = &self.error_message {
            let err_card = div()
                .flex()
                .flex_col()
                .flex_1()
                .w_full()
                .h_full()
                .items_center()
                .justify_center()
                .p_6()
                .gap_2()
                .child(Label::new(s.unable_to_preview))
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(err.clone()),
                )
                .into_any_element();
            return self.mount_islands(vec![IslandPane::center("error", err_card)], cx);
        }

        let Some(doc) = &self.document else {
            if let Some((name, size, is_dir)) = &self.loading_target {
                let mut loading_card = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .w_full()
                    .h_full()
                    .items_center()
                    .justify_center()
                    .p_6()
                    .gap_2()
                    .child(render_file_icon(name, *is_dir, false, cx))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name.clone()),
                    );
                if !is_dir {
                    loading_card = loading_card.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{} · {}", format_bytes(*size), s.loading_preview)),
                    );
                } else {
                    loading_card = loading_card.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(s.loading_preview),
                    );
                }
                return self.mount_islands(
                    vec![IslandPane::center(
                        "loading",
                        loading_card.into_any_element(),
                    )],
                    cx,
                );
            }

            let empty_card = div()
                .flex()
                .flex_col()
                .flex_1()
                .w_full()
                .h_full()
                .items_center()
                .justify_center()
                .p_6()
                .gap_2()
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Glimpse"),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(s.empty_prompt),
                )
                .into_any_element();
            return self.mount_islands(vec![IslandPane::center("empty", empty_card)], cx);
        };

        let mut panes: Vec<IslandPane> = Vec::new();
        let has_split = self.split_doc.is_some();

        // 1. Optional Left Container Tree Island (Folder or Archive in split mode, or full center if unsplit)
        match &doc.body {
            PreviewBody::Folder {
                entries,
                file_count,
                dir_count,
                total_bytes,
                truncated,
            } => {
                let root_path = self
                    .current_path()
                    .cloned()
                    .unwrap_or_else(|| PathBuf::from("."));
                let e_toggle = cx.weak_entity();
                let e_select = cx.weak_entity();
                let empty_search = SearchMatcher::default();
                let tree_search = if has_split {
                    &empty_search
                } else {
                    &self.search_matcher
                };
                let tree_el = render_folder_view(
                    &root_path,
                    entries,
                    &self.folder_children_cache,
                    &self.expanded_folder_dirs,
                    self.split_selected_file.as_deref(),
                    has_split,
                    *file_count,
                    *dir_count,
                    *total_bytes,
                    *truncated,
                    tree_search,
                    s,
                    move |dir_path| {
                        let entity = e_toggle.clone();
                        Box::new(move |_, _, cx| {
                            if let Some(view) = entity.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.toggle_folder_dir(dir_path.clone(), cx);
                                });
                            }
                        })
                    },
                    move |file_path| {
                        let entity = e_select.clone();
                        Box::new(move |_, window, cx| {
                            if let Some(view) = entity.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.open_folder_file_in_split(file_path.clone(), window, cx);
                                });
                            }
                        })
                    },
                    cx,
                );

                if !has_split {
                    panes.push(IslandPane::center("folder-full", tree_el));
                } else if self.show_tree_sidebar {
                    panes.push(IslandPane::left_sidebar(
                        PANE_FOLDER_TREE,
                        self.pane_width(PANE_FOLDER_TREE, 248.0),
                        160.0,
                        480.0,
                        tree_el,
                    ));
                }
            }
            PreviewBody::Archive {
                format,
                entries,
                total_entries,
                total_uncompressed,
                truncated,
                ..
            } => {
                let e_toggle = cx.weak_entity();
                let e_open = cx.weak_entity();
                let e_exp = cx.weak_entity();
                let e_col = cx.weak_entity();
                let empty_search = SearchMatcher::default();
                let tree_search = if has_split {
                    &empty_search
                } else {
                    &self.search_matcher
                };
                let tree_el = render_archive_view(
                    &doc.title,
                    format,
                    entries,
                    *total_entries,
                    *total_uncompressed,
                    *truncated,
                    tree_search,
                    &self.expanded_archive_dirs,
                    self.split_selected_archive_entry.as_deref(),
                    has_split,
                    s,
                    move |dir_path| {
                        let entity = e_toggle.clone();
                        Box::new(move |_, _, cx| {
                            if let Some(view) = entity.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.toggle_archive_dir(dir_path.clone(), cx);
                                });
                            }
                        })
                    },
                    move |entry_path, _row_idx| {
                        let entity = e_open.clone();
                        Box::new(move |_, window, cx| {
                            if let Some(view) = entity.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.open_archive_entry_in_split(
                                        entry_path.clone(),
                                        window,
                                        cx,
                                    );
                                });
                            }
                        })
                    },
                    move |_, _, cx| {
                        if let Some(view) = e_exp.upgrade() {
                            view.update(cx, |this, cx| this.expand_all_archive_dirs(cx));
                        }
                    },
                    move |_, _, cx| {
                        if let Some(view) = e_col.upgrade() {
                            view.update(cx, |this, cx| this.collapse_all_archive_dirs(cx));
                        }
                    },
                    cx,
                );

                if !has_split {
                    panes.push(IslandPane::center("archive-full", tree_el));
                } else if self.show_tree_sidebar {
                    panes.push(IslandPane::left_sidebar(
                        PANE_ARCHIVE_TREE,
                        self.pane_width(PANE_ARCHIVE_TREE, 256.0),
                        160.0,
                        500.0,
                        tree_el,
                    ));
                }
            }
            _ => {}
        }

        // 2. Active Document Auxiliary Islands (Markdown/HTML TOC, PDF Thumbnails/Outlines) + Main Center Island
        let active_doc_for_main = if has_split {
            self.split_doc.as_ref()
        } else if !self.is_split_container() {
            Some(doc)
        } else {
            None
        };

        if let Some(active) = active_doc_for_main {
            match &active.body {
                PreviewBody::Markdown { blocks, .. }
                    if !self.markdown_source_mode && self.show_toc =>
                {
                    let e_jump = cx.weak_entity();
                    let toc_el = render_toc_island(
                        blocks,
                        self.active_heading_block,
                        &self.toc_scroll_handle,
                        s,
                        move |block_idx| {
                            let entity = e_jump.clone();
                            Box::new(move |_, _, cx| {
                                if let Some(view) = entity.upgrade() {
                                    view.update(cx, |this, cx| {
                                        this.active_heading_block = Some(block_idx);
                                        this.rich_scroll_handle.scroll_to_top_of_item(block_idx);
                                        cx.notify();
                                    });
                                }
                            })
                        },
                        cx,
                    );
                    panes.push(IslandPane::left_sidebar(
                        PANE_MD_TOC,
                        self.pane_width(PANE_MD_TOC, 214.0),
                        150.0,
                        420.0,
                        toc_el,
                    ));
                }
                PreviewBody::Html { blocks, .. }
                    if self.html_mode == HtmlViewMode::Fast && self.show_toc =>
                {
                    let e_jump = cx.weak_entity();
                    let toc_el = render_toc_island(
                        blocks,
                        self.active_heading_block,
                        &self.toc_scroll_handle,
                        s,
                        move |block_idx| {
                            let entity = e_jump.clone();
                            Box::new(move |_, _, cx| {
                                if let Some(view) = entity.upgrade() {
                                    view.update(cx, |this, cx| {
                                        this.active_heading_block = Some(block_idx);
                                        this.rich_scroll_handle.scroll_to_top_of_item(block_idx);
                                        cx.notify();
                                    });
                                }
                            })
                        },
                        cx,
                    );
                    panes.push(IslandPane::left_sidebar(
                        PANE_MD_TOC,
                        self.pane_width(PANE_MD_TOC, 214.0),
                        150.0,
                        420.0,
                        toc_el,
                    ));
                }
                PreviewBody::Pdf {
                    pages, outlines, ..
                } if self.show_pdf_nav => {
                    let scroll_y: f32 = (-self.pdf_scroll_handle.offset().y).into();
                    let vp_h: f32 = self.pdf_scroll_handle.bounds().size.height.into();
                    let visible_range = compute_pdf_visible_page_range(
                        pages,
                        self.zoom_percent,
                        scroll_y,
                        vp_h.max(120.0),
                    );
                    let e_tab = cx.weak_entity();
                    let e_page = cx.weak_entity();
                    let e_scrub = cx.weak_entity();
                    let nav_bounds_cell = self.pdf_nav_bounds.clone();
                    let nav_el = render_pdf_nav_island(
                        pages,
                        &self.cached_pdf_pages,
                        outlines,
                        self.active_pdf_page,
                        visible_range,
                        self.pdf_nav_tab,
                        &self.pdf_nav_scroll_handle,
                        self.pdf_nav_bounds.get(),
                        s,
                        move |tab, _window, cx| {
                            if let Some(view) = e_tab.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.pdf_nav_tab = tab;
                                    cx.notify();
                                });
                            }
                        },
                        move |page_idx, _window, cx| {
                            if let Some(view) = e_page.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.jump_to_pdf_page(page_idx, cx);
                                });
                            }
                        },
                        move |bounds| {
                            nav_bounds_cell.set(Some(bounds));
                        },
                        move |page_f, _window, cx| {
                            if let Some(view) = e_scrub.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.scrub_pdf_to_page_fraction(page_f, cx);
                                });
                            }
                        },
                        cx,
                    );
                    panes.push(IslandPane::left_sidebar(
                        PANE_PDF_NAV,
                        self.pane_width(PANE_PDF_NAV, 188.0),
                        148.0,
                        360.0,
                        nav_el,
                    ));
                }
                _ => {}
            }

            let raw_body = self.render_document_body(active, cx);
            let main_island = self.wrap_main_preview_island(raw_body, cx);
            panes.push(IslandPane::center("main-preview", main_island));
        }

        // 3. Optional Right Spotter File Inspector Island
        if let Some(inspector) = self.render_spotter_island_body(cx) {
            panes.push(IslandPane::right_sidebar(
                PANE_INSPECTOR,
                self.pane_width(PANE_INSPECTOR, 260.0),
                190.0,
                460.0,
                inspector,
            ));
        }

        self.mount_islands(panes, cx)
    }

    fn mount_islands(&self, panes: Vec<IslandPane>, cx: &mut Context<Self>) -> AnyElement {
        let e_resize = cx.weak_entity();
        render_island_workspace(
            panes,
            self.active_resize.map(|r| r.pane_id),
            move |pane_id, start_w, min_w, max_w, side, start_x, _window, cx| {
                if let Some(view) = e_resize.upgrade() {
                    view.update(cx, |this, cx| {
                        this.active_resize = Some(ActivePaneResize {
                            pane_id,
                            start_x,
                            start_width: start_w,
                            min_width: min_w,
                            max_width: max_w,
                            side,
                        });
                        cx.notify();
                    });
                }
            },
            cx,
        )
    }

    fn render_spotter_island_body(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.show_spotter {
            return None;
        }
        let doc = self.active_doc()?;
        let s = self.locale.strings();
        let border = cx.theme().border.opacity(0.4);
        let muted = cx.theme().muted_foreground;

        let mut rows = div().flex().flex_col().w_full().p_3().gap_1();

        for item in &doc.properties {
            if item.label.eq_ignore_ascii_case("Path") {
                continue;
            }
            let display_val = if item.value.contains('\\') || item.value.contains('/') {
                item.value
                    .replace('\\', "\\\u{200B}")
                    .replace('/', "/\u{200B}")
            } else {
                item.value.clone()
            };
            rows = rows.child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .gap_0()
                    .py_1()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(s.translate_property_label(&item.label).to_string()),
                    )
                    .child(div().w_full().text_xs().child(display_val)),
            );
        }

        if let Some(path) = self.active_display_path() {
            let path_for_copy = path.clone();
            let display_path = path.to_string_lossy().into_owned();
            let wrappable_path = display_path
                .replace('\\', "\\\u{200B}")
                .replace('/', "/\u{200B}");

            rows = rows.child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .gap_1()
                    .py_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .w_full()
                            .child(div().text_xs().text_color(muted).child(s.prop_path))
                            .child(
                                toolbar_icon_btn(
                                    "copy-inspector-path",
                                    IconName::Copy,
                                    s.tip_copy_path,
                                    false,
                                    false,
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.copy_path_to_clipboard(&path_for_copy, cx);
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .p(px(6.0))
                            .rounded_md()
                            .bg(cx.theme().secondary.opacity(0.55))
                            .border_1()
                            .border_color(border.opacity(0.7))
                            .text_xs()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(wrappable_path),
                    ),
            );
        }

        let panel = div()
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .px_3()
                    .py_2()
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Icon::new(IconName::Info)
                            .w(px(13.0))
                            .h(px(13.0))
                            .text_color(muted),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(muted)
                            .child(s.inspector_title),
                    ),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .w_full()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .id("spotter-sidebar-viewport")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .w_full()
                            .min_h(px(0.0))
                            .h_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.inspector_scroll_handle)
                            .child(rows),
                    )
                    .child(Scrollbar::vertical(&self.inspector_scroll_handle)),
            );

        Some(panel.into_any_element())
    }
}

#[derive(Debug, Clone, Copy)]
enum TableCopyMode {
    Cell,
    Row,
    All,
}

impl Render for GlimpseViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.visible {
            // Paint a spotless empty surface while hidden so DWM never holds stale pixels
            // from the previous previewed file on the next Spacebar invocation.
            if let Some(hide_gen) = self.pending_hide_gen.take() {
                cx.on_next_frame(window, move |this, _window, cx| {
                    if this.reveal_generation == hide_gen && !this.visible {
                        native_platform().hide_overlay(this.raw_hwnd);
                        native_platform().trim_working_set();
                        #[cfg(target_os = "macos")]
                        cx.hide();
                        let _ = cx;
                    }
                });
            }
            return div()
                .size_full()
                .bg(cx.theme().background)
                .into_any_element();
        }

        if let Some(reveal_gen) = self.pending_reveal_gen.take() {
            // Armed during frame 1 render -> fires right after GPUI finishes draw+present
            // of the fresh document so reveal is guaranteed zero-flash in a single frame!
            cx.on_next_frame(window, move |this, _window, _cx| {
                if this.reveal_generation == reveal_gen && this.visible {
                    native_platform().reveal_overlay_opaque(this.raw_hwnd);
                }
            });
        }

        let s = self.locale.strings();
        let is_fullscreen = window.is_fullscreen();
        let active_doc = self.active_doc();
        let title = active_doc
            .map(|d| d.title.clone())
            .or_else(|| self.loading_target.as_ref().map(|(n, _, _)| n.clone()))
            .unwrap_or_else(|| "Glimpse".to_string());
        let subtitle = active_doc.and_then(|d| d.subtitle.clone()).or_else(|| {
            self.loading_target
                .as_ref()
                .and_then(|(_, size, is_dir)| (!is_dir).then(|| format_bytes(*size)))
        });
        let is_dir_title = match active_doc.map(|d| &d.body) {
            Some(PreviewBody::Folder { .. }) => true,
            Some(_) => false,
            None => self.loading_target.as_ref().is_some_and(|(_, _, d)| *d),
        };

        let is_image = matches!(active_doc.map(|d| &d.body), Some(PreviewBody::Image { .. }));
        let is_pdf = matches!(active_doc.map(|d| &d.body), Some(PreviewBody::Pdf { .. }));
        let is_zoomable = is_image || is_pdf;
        let is_markdown = matches!(
            active_doc.map(|d| &d.body),
            Some(PreviewBody::Markdown { .. })
        );
        let is_html = matches!(active_doc.map(|d| &d.body), Some(PreviewBody::Html { .. }));
        let is_text_or_source =
            matches!(active_doc.map(|d| &d.body), Some(PreviewBody::Text { .. }))
                || (is_markdown && self.markdown_source_mode)
                || (is_html && self.html_mode == HtmlViewMode::Source);

        let pdf_pages_len = match active_doc.map(|d| &d.body) {
            Some(PreviewBody::Pdf { pages, .. }) => pages.len(),
            _ => 0,
        };
        let has_install_action =
            active_doc.is_some_and(|d| d.actions.iter().any(|a| a.id == "install_plugin"));
        let has_split_sidebar = self.is_split_container() && self.split_doc.is_some();

        let border = cx.theme().border.opacity(0.45);
        let muted = cx.theme().muted_foreground;
        let (_, accent_fg, accent_bg) = active_accent_colors(cx);

        // ── Left cluster: Window controls + Split Tree Toggle + File Title ──────────────────────
        let mut left_cluster = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .flex_1()
            .min_w(px(0.0));

        left_cluster = left_cluster
            .child(
                toolbar_icon_btn(
                    "topmost-btn",
                    IconName::ArrowUpToLine,
                    if self.topmost {
                        s.tip_topmost_on
                    } else {
                        s.tip_topmost_off
                    },
                    self.topmost,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.topmost = !this.topmost;
                    native_platform().set_overlay_topmost(this.raw_hwnd, this.topmost);
                    cx.notify();
                })),
            )
            .child(
                toolbar_icon_btn(
                    "pin-btn",
                    if self.pinned {
                        IconName::Pin
                    } else {
                        IconName::PinOff
                    },
                    if self.pinned {
                        s.tip_pin_on
                    } else {
                        s.tip_pin_off
                    },
                    self.pinned,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.pinned = !this.pinned;
                    cx.notify();
                })),
            );

        if has_split_sidebar {
            left_cluster = left_cluster.child(toolbar_divider(cx)).child(
                toolbar_icon_btn(
                    "toggle-tree-sidebar",
                    if self.show_tree_sidebar {
                        IconName::PanelLeftClose
                    } else {
                        IconName::PanelLeftOpen
                    },
                    if self.show_tree_sidebar {
                        s.tip_toggle_tree_hide
                    } else {
                        s.tip_toggle_tree_show
                    },
                    self.show_tree_sidebar,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_tree_sidebar = !this.show_tree_sidebar;
                    cx.notify();
                })),
            );
        }

        if pdf_pages_len > 1 {
            left_cluster = left_cluster
                .child(toolbar_divider(cx))
                .child(
                    toolbar_icon_btn(
                        "prev-page",
                        IconName::ChevronLeft,
                        s.tip_prev_page,
                        false,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.switch_pdf_page(-1, cx))),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .px(px(2.0))
                        .flex_shrink_0()
                        .child(format!("{}/{pdf_pages_len}", self.active_pdf_page + 1)),
                )
                .child(
                    toolbar_icon_btn(
                        "next-page",
                        IconName::ChevronRight,
                        s.tip_next_page,
                        false,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.switch_pdf_page(1, cx))),
                );
        } else if self.paths.len() > 1 {
            left_cluster = left_cluster
                .child(toolbar_divider(cx))
                .child(
                    toolbar_icon_btn(
                        "prev-file",
                        IconName::ChevronLeft,
                        s.tip_prev_file,
                        false,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.navigate_delta(-1, window, cx);
                    })),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .px(px(2.0))
                        .flex_shrink_0()
                        .child(format!("{}/{}", self.current_index + 1, self.paths.len())),
                )
                .child(
                    toolbar_icon_btn(
                        "next-file",
                        IconName::ChevronRight,
                        s.tip_next_file,
                        false,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.navigate_delta(1, window, cx);
                    })),
                );
        }

        left_cluster = left_cluster
            .child(div().pl_2().pr_1().flex_shrink_0().child(render_file_icon(
                &title,
                is_dir_title,
                false,
                cx,
            )))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(title),
            );

        if let Some(sub) = subtitle {
            left_cluster = left_cluster.child(
                div()
                    .pl_2()
                    .text_xs()
                    .text_color(muted)
                    .truncate()
                    .child(sub),
            );
        }

        // ── Right cluster: View-Specific Controls + Global Tools + Window Controls ──────────────
        let mut right_cluster = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .flex_shrink_0();

        if let Some(notice) = &self.status_notice {
            right_cluster = right_cluster.child(
                div()
                    .px_2()
                    .py(px(2.0))
                    .mr_1()
                    .rounded_full()
                    .bg(accent_bg)
                    .text_xs()
                    .text_color(accent_fg)
                    .child(notice.clone()),
            );
        }

        // Text / Code / Source controls: Word Wrap + Minimap
        if is_text_or_source {
            right_cluster = right_cluster
                .child(
                    toolbar_icon_btn(
                        "word-wrap-toggle",
                        IconName::TextWrap,
                        s.tip_word_wrap,
                        self.word_wrap,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.word_wrap = !this.word_wrap;
                        cx.notify();
                    })),
                )
                .child(
                    toolbar_icon_btn(
                        "minimap-toggle",
                        IconName::Map,
                        s.tip_minimap,
                        self.show_minimap,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_minimap = !this.show_minimap;
                        cx.notify();
                    })),
                )
                .child(toolbar_divider(cx));
        }

        // PDF controls: Thumbnails / Outline sidebar toggle
        if is_pdf {
            right_cluster = right_cluster.child(
                toolbar_icon_btn(
                    "pdf-nav-toggle",
                    IconName::LayoutGrid,
                    s.tip_pdf_nav,
                    self.show_pdf_nav,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_pdf_nav = !this.show_pdf_nav;
                    cx.notify();
                })),
            );
        }

        // Image & PDF zoom controls
        if is_zoomable {
            let zoom_label = self
                .zoom_percent
                .map(|z| format!("{z}%"))
                .unwrap_or_else(|| s.zoom_fit.to_string());
            right_cluster = right_cluster
                .child(
                    toolbar_icon_btn(
                        "zoom-out",
                        IconName::ZoomOut,
                        s.tip_zoom_out,
                        false,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_image_at(-1, None, cx))),
                )
                .child(
                    Button::new("zoom-reset")
                        .ghost()
                        .xsmall()
                        .label(zoom_label)
                        .tooltip(s.tip_zoom_reset)
                        .on_click(cx.listener(|this, _, _, cx| this.reset_zoom(cx))),
                )
                .child(
                    toolbar_icon_btn("zoom-in", IconName::ZoomIn, s.tip_zoom_in, false, false, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.zoom_image_at(1, None, cx))),
                );

            if is_image {
                right_cluster = right_cluster
                    .child(
                        toolbar_icon_btn(
                            "rotate-image",
                            IconName::RotateCw,
                            s.tip_rotate,
                            self.image_rotation_quarters != 0,
                            false,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.rotate_image_cw(cx))),
                    )
                    .child(
                        toolbar_icon_btn(
                            "checkerboard-btn",
                            IconName::Grid2x2,
                            s.tip_checkerboard,
                            self.image_checkerboard,
                            false,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.image_checkerboard = !this.image_checkerboard;
                            cx.notify();
                        })),
                    );
            }

            right_cluster = right_cluster.child(toolbar_divider(cx));
        }

        // Markdown controls: TOC + Rendered / Source toggle
        if is_markdown {
            if !self.markdown_source_mode {
                right_cluster = right_cluster.child(
                    toolbar_icon_btn(
                        "md-toc-toggle",
                        IconName::TableOfContents,
                        s.tip_md_toc,
                        self.show_toc,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_toc = !this.show_toc;
                        cx.notify();
                    })),
                );
            }

            let seg = div()
                .flex()
                .flex_row()
                .items_center()
                .p(px(2.0))
                .rounded_md()
                .bg(cx.theme().secondary.opacity(0.75))
                .border_1()
                .border_color(border)
                .child(
                    Button::new("md-mode-rendered")
                        .xsmall()
                        .icon(Icon::new(IconName::Eye).w(px(13.0)).h(px(13.0)))
                        .label(s.md_rendered)
                        .tooltip(s.tip_md_rendered)
                        .when(!self.markdown_source_mode, |b| b.primary())
                        .when(self.markdown_source_mode, |b| b.ghost())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.markdown_source_mode = false;
                            if let Some(d) = this.active_doc().cloned() {
                                this.rebuild_selection_handles(&d, window, cx);
                            }
                            this.refresh_search_matches();
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("md-mode-source")
                        .xsmall()
                        .icon(Icon::new(IconName::Code).w(px(13.0)).h(px(13.0)))
                        .label(s.md_source)
                        .tooltip(s.tip_md_source)
                        .when(self.markdown_source_mode, |b| b.primary())
                        .when(!self.markdown_source_mode, |b| b.ghost())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.markdown_source_mode = true;
                            if let Some(d) = this.active_doc().cloned() {
                                this.rebuild_selection_handles(&d, window, cx);
                            }
                            this.refresh_search_matches();
                            cx.notify();
                        })),
                );

            right_cluster = right_cluster.child(seg).child(toolbar_divider(cx));
        }

        // HTML 3-mode switch: Fast | WebView | Source
        if is_html {
            if self.html_mode == HtmlViewMode::Fast {
                right_cluster = right_cluster.child(
                    toolbar_icon_btn(
                        "html-toc-toggle",
                        IconName::TableOfContents,
                        s.tip_md_toc,
                        self.show_toc,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_toc = !this.show_toc;
                        cx.notify();
                    })),
                );
            }

            let html_seg = div()
                .flex()
                .flex_row()
                .items_center()
                .p(px(2.0))
                .rounded_md()
                .bg(cx.theme().secondary.opacity(0.75))
                .border_1()
                .border_color(border)
                .child(
                    Button::new("html-mode-fast")
                        .xsmall()
                        .icon(Icon::new(IconName::Eye).w(px(13.0)).h(px(13.0)))
                        .label(s.html_fast)
                        .tooltip(s.tip_html_fast)
                        .when(self.html_mode == HtmlViewMode::Fast, |b| b.primary())
                        .when(self.html_mode != HtmlViewMode::Fast, |b| b.ghost())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.html_mode = HtmlViewMode::Fast;
                            this.webview.hide();
                            if let Some(d) = this.active_doc().cloned() {
                                this.rebuild_selection_handles(&d, window, cx);
                            }
                            this.refresh_search_matches();
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("html-mode-webview")
                        .xsmall()
                        .icon(Icon::new(IconName::Globe).w(px(13.0)).h(px(13.0)))
                        .label(s.html_webview)
                        .tooltip(s.tip_html_webview)
                        .when(self.html_mode == HtmlViewMode::WebView, |b| b.primary())
                        .when(self.html_mode != HtmlViewMode::WebView, |b| b.ghost())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.html_mode = HtmlViewMode::WebView;
                            this.refresh_search_matches();
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("html-mode-source")
                        .xsmall()
                        .icon(Icon::new(IconName::Code).w(px(13.0)).h(px(13.0)))
                        .label(s.html_source)
                        .tooltip(s.tip_html_source)
                        .when(self.html_mode == HtmlViewMode::Source, |b| b.primary())
                        .when(self.html_mode != HtmlViewMode::Source, |b| b.ghost())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.html_mode = HtmlViewMode::Source;
                            this.webview.hide();
                            if let Some(d) = this.active_doc().cloned() {
                                this.rebuild_selection_handles(&d, window, cx);
                            }
                            this.refresh_search_matches();
                            cx.notify();
                        })),
                );

            right_cluster = right_cluster.child(html_seg).child(toolbar_divider(cx));
        }

        if has_install_action {
            right_cluster = right_cluster.child(
                Button::new("install-plugin-hdr")
                    .primary()
                    .xsmall()
                    .label(s.install_short)
                    .tooltip(s.install_plugin)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.install_current_plugin(cx);
                    })),
            );
        }

        // Global tools
        right_cluster = right_cluster
            .child(
                toolbar_icon_btn(
                    "search-btn",
                    IconName::Search,
                    s.tip_search,
                    self.show_search,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.show_search {
                        this.close_search_bar(window, cx);
                    } else {
                        this.show_search = true;
                        this.refresh_search_matches();
                        this.search_input
                            .update(cx, |input, cx| input.focus(window, cx));
                        cx.notify();
                    }
                })),
            )
            .child(
                toolbar_icon_btn("copy-btn", IconName::Copy, s.tip_copy, false, false, cx)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.copy_current(Some(window), cx);
                    })),
            )
            .child(
                toolbar_icon_btn(
                    "spotter-btn",
                    IconName::Info,
                    s.tip_inspector,
                    self.show_spotter,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_spotter = !this.show_spotter;
                    cx.notify();
                })),
            )
            .child(
                toolbar_icon_btn(
                    "open-btn",
                    IconName::ExternalLink,
                    s.tip_open_default,
                    false,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.on_open_current(&OpenCurrent, window, cx);
                })),
            )
            .child(toolbar_divider(cx))
            .child(
                toolbar_icon_btn(
                    "fullscreen-btn",
                    if is_fullscreen {
                        IconName::Minimize2
                    } else {
                        IconName::Maximize2
                    },
                    if is_fullscreen {
                        s.tip_exit_fullscreen
                    } else {
                        s.tip_fullscreen
                    },
                    is_fullscreen,
                    false,
                    cx,
                )
                .on_click(cx.listener(|_, _, window, cx| {
                    window.toggle_fullscreen();
                    cx.notify();
                })),
            )
            .child(
                toolbar_icon_btn("close-btn", IconName::Close, s.tip_close, false, true, cx)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.dismiss_or_hide(window, cx);
                    })),
            );

        // Floating Top Toolbar Island
        let header_island = island_card(cx)
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(42.0))
            .px_3()
            .gap_2()
            .flex_shrink_0()
            .child(left_cluster)
            .child(right_cluster);

        let workspace = self.render_workspace_islands(cx);

        // Root Islands Canvas (subtle frosted backdrop + 8px island gutters + root drag-resize capture)
        let mut root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .p(px(8.0))
            .gap(px(8.0))
            .overflow_hidden()
            .bg(cx.theme().secondary.opacity(0.50))
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus_handle)
            .key_context("GlimpseViewer")
            .on_action(cx.listener(Self::on_input_escape))
            .on_action(cx.listener(Self::on_dismiss))
            .on_action(cx.listener(Self::on_space_dismiss))
            .on_action(cx.listener(Self::on_open_current))
            .on_action(cx.listener(Self::on_prev_file))
            .on_action(cx.listener(Self::on_next_file))
            .on_action(cx.listener(Self::on_toggle_search))
            .on_action(cx.listener(Self::on_copy_current))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_toggle_spotter))
            .on_action(cx.listener(Self::on_toggle_pin))
            .on_action(cx.listener(Self::on_zoom_in))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_reset))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
                if let Some(drag) = this.active_resize {
                    let cur_x: f32 = ev.position.x.into();
                    let next_w = drag.compute_width(cur_x);
                    this.pane_widths.insert(drag.pane_id, next_w);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.active_resize.is_some() {
                        this.active_resize = None;
                        cx.notify();
                    }
                }),
            )
            .child(header_island);

        if self.show_search {
            let has_regex_err = self.search_matcher.error().is_some();
            let total_matches = self.search_match_positions.len();
            let search_opts = self.search_options;
            let search_box_border = if has_regex_err {
                Hsla::from(rgb(0xDC2626)).opacity(0.85)
            } else {
                cx.theme().border.opacity(0.65)
            };

            let make_opt_btn =
                |id: &'static str, label: &'static str, tip: &'static str, active: bool| {
                    let mut btn = Button::new(id).xsmall().label(label).tooltip(tip);
                    btn = if active {
                        btn.custom(active_toggle_variant(cx))
                    } else {
                        btn.ghost()
                    };
                    btn
                };

            let opt_case = make_opt_btn(
                "search-opt-case",
                "Cc",
                s.tip_search_case,
                search_opts.case_sensitive,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.search_options.case_sensitive = !this.search_options.case_sensitive;
                this.rebuild_search(cx);
                this.search_input
                    .update(cx, |input, cx| input.focus(window, cx));
            }));

            let opt_word = make_opt_btn(
                "search-opt-word",
                "W",
                s.tip_search_whole_word,
                search_opts.whole_word,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.search_options.whole_word = !this.search_options.whole_word;
                this.rebuild_search(cx);
                this.search_input
                    .update(cx, |input, cx| input.focus(window, cx));
            }));

            let opt_regex = make_opt_btn(
                "search-opt-regex",
                ".*",
                s.tip_search_regex,
                search_opts.use_regex,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.search_options.use_regex = !this.search_options.use_regex;
                this.rebuild_search(cx);
                this.search_input
                    .update(cx, |input, cx| input.focus(window, cx));
            }));

            let search_input_box = div()
                .flex()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w(px(160.0))
                .px_2()
                .py(px(2.0))
                .gap_1()
                .rounded_lg()
                .bg(cx.theme().secondary.opacity(0.55))
                .border_1()
                .border_color(search_box_border)
                .child(
                    Icon::new(IconName::Search)
                        .w(px(14.0))
                        .h(px(14.0))
                        .flex_shrink_0()
                        .text_color(muted),
                )
                .child(
                    div().flex_1().min_w(px(0.0)).child(
                        Input::new(&self.search_input)
                            .small()
                            .appearance(false)
                            .cleanable(true),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(2.0))
                        .pl_1()
                        .border_l_1()
                        .border_color(border.opacity(0.7))
                        .flex_shrink_0()
                        .child(opt_case)
                        .child(opt_word)
                        .child(opt_regex),
                );

            let mut search_bar = island_card(cx)
                .flex_row()
                .items_center()
                .w_full()
                .px_2()
                .py(px(5.0))
                .gap_2()
                .flex_shrink_0()
                .child(search_input_box);

            if has_regex_err {
                search_bar = search_bar.child(
                    div()
                        .px_2()
                        .py(px(2.0))
                        .rounded_md()
                        .bg(Hsla::from(rgb(0xDC2626)).opacity(0.14))
                        .text_xs()
                        .text_color(Hsla::from(rgb(0xDC2626)))
                        .flex_shrink_0()
                        .child(s.search_invalid_regex),
                );
            } else if !self.search_matcher.is_empty() {
                let (badge_text, badge_color) = if total_matches > 0 {
                    (
                        format!("{} / {total_matches}", self.active_search_match + 1),
                        muted,
                    )
                } else {
                    (
                        s.search_no_matches.to_string(),
                        Hsla::from(rgb(0xDC2626)).opacity(0.85),
                    )
                };
                search_bar = search_bar.child(
                    div()
                        .px_2()
                        .py(px(2.0))
                        .text_xs()
                        .text_color(badge_color)
                        .flex_shrink_0()
                        .child(badge_text),
                );
            }

            let prev_btn = toolbar_icon_btn(
                "search-prev",
                IconName::ChevronUp,
                s.tip_search_prev,
                false,
                false,
                cx,
            )
            .disabled(total_matches == 0)
            .on_click(cx.listener(|this, _, _, cx| {
                this.step_search_match(-1, cx);
            }));

            let next_btn = toolbar_icon_btn(
                "search-next",
                IconName::ChevronDown,
                s.tip_search_next,
                false,
                false,
                cx,
            )
            .disabled(total_matches == 0)
            .on_click(cx.listener(|this, _, _, cx| {
                this.step_search_match(1, cx);
            }));

            search_bar = search_bar.child(prev_btn).child(next_btn).child(
                toolbar_icon_btn(
                    "close-search",
                    IconName::Close,
                    s.tip_close_search,
                    false,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_search_bar(window, cx);
                })),
            );

            root = root.child(search_bar);
        }

        root = root.child(workspace);

        // Optional Full-Window Image Lightbox overlay (for clicked Markdown/HTML inline images)
        if let Some(lb) = &self.lightbox {
            let lb_bounds = self.lightbox_bounds.clone();
            let e_wheel = cx.weak_entity();
            let e_down = cx.weak_entity();
            let e_move = cx.weak_entity();
            let e_up = cx.weak_entity();
            let e_copy = cx.weak_entity();
            let e_close = cx.weak_entity();

            let overlay = render_image_lightbox(
                &lb.image,
                &lb.caption,
                lb.width,
                lb.height,
                lb.zoom_percent,
                lb.pan,
                lb.dragging,
                s,
                move |b| lb_bounds.set(Some(b)),
                move |ev: &ScrollEvent, _window, cx| {
                    let dy: f32 = ev.delta.pixel_delta(px(24.0)).y.into();
                    if dy.abs() > 0.1
                        && let Some(view) = e_wheel.upgrade()
                    {
                        let pos = ev.position;
                        view.update(cx, |this, cx| {
                            this.zoom_lightbox_at(if dy > 0.0 { 1 } else { -1 }, pos, cx);
                        });
                    }
                },
                move |ev: &MouseDownEvent, _window, cx| {
                    if let Some(view) = e_down.upgrade() {
                        view.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.lightbox
                                && lb.zoom_percent.is_some()
                            {
                                lb.dragging = true;
                                lb.drag_origin = (ev.position.x.into(), ev.position.y.into());
                                lb.pan_start = lb.pan;
                                cx.notify();
                            }
                        });
                    }
                },
                move |ev: &MouseMoveEvent, _window, cx| {
                    if let Some(view) = e_move.upgrade() {
                        view.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.lightbox
                                && lb.dragging
                            {
                                let mx: f32 = ev.position.x.into();
                                let my: f32 = ev.position.y.into();
                                lb.pan = (
                                    lb.pan_start.0 + (mx - lb.drag_origin.0),
                                    lb.pan_start.1 + (my - lb.drag_origin.1),
                                );
                                cx.notify();
                            }
                        });
                    }
                },
                move |_ev: &MouseUpEvent, _window, cx| {
                    if let Some(view) = e_up.upgrade() {
                        view.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.lightbox
                                && lb.dragging
                            {
                                lb.dragging = false;
                                cx.notify();
                            }
                        });
                    }
                },
                move |_, _window, cx| {
                    if let Some(view) = e_copy.upgrade() {
                        view.update(cx, |this, cx| this.copy_current(None, cx));
                    }
                },
                move |_, _window, cx| {
                    if let Some(view) = e_close.upgrade() {
                        view.update(cx, |this, cx| {
                            this.lightbox = None;
                            cx.notify();
                        });
                    }
                },
                cx,
            );
            root = root.child(overlay);
        }

        root.into_any_element()
    }
}

fn resolve_navigation_list(initial_paths: Vec<PathBuf>) -> (Vec<PathBuf>, usize) {
    match initial_paths.len() {
        0 => (Vec::new(), 0),
        1 => {
            let target = &initial_paths[0];
            if let Ok(probe) = FileProbe::from_path(target) {
                probe.discover_siblings()
            } else {
                (initial_paths, 0)
            }
        }
        _ => (initial_paths, 0),
    }
}

/// Decodes a path through the disposable `glimpse-worker` subprocess with `PreviewCache` reuse.
fn decode_via_worker_cached(
    path: &Path,
    worker: &WorkerClient,
    cache: &PreviewCache,
    max_redirects: u8,
) -> anyhow::Result<Arc<PreviewDocument>> {
    let probe = FileProbe::from_path(path)?;
    let key = CacheKey::from_probe(&probe);
    if let Some(hit) = cache.get(&key) {
        return Ok(hit);
    }

    let doc = Arc::new(worker.decode(path, max_redirects)?);
    cache.insert(key, doc.clone());
    Ok(doc)
}

/// Returns `true` for code/config/plain-text files that benefit from an instant <=32 KiB
/// synchronous Frame 1 preview while `glimpse-worker` computes full charset/syntax highlights.
/// Rich document formats (Markdown, HTML, SVG, CSV, shortcuts, packages) skip the plain-text
/// pass and display the lightweight loading card until their structured render arrives.
fn is_fast_plain_text_candidate(probe: &FileProbe) -> bool {
    if probe.is_dir || probe.looks_binary() {
        return false;
    }
    // Skip files with a detected binary/rich MIME (e.g., images, archives, PDFs, audio, fonts).
    if let Some(mime) = probe.mime.as_deref()
        && !mime.starts_with("text/")
        && mime != "application/json"
        && mime != "application/xml"
    {
        return false;
    }

    match probe.extension.as_deref() {
        None => true,
        Some(
            "md" | "markdown" | "mdx" | "mdown" | "mkd" | "html" | "htm" | "xhtml" | "mhtml"
            | "mht" | "url" | "lnk" | "svg" | "csv" | "tsv" | "glimpseplugin" | "pdf" | "png"
            | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "tif" | "tiff" | "psd" | "zip"
            | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "rar" | "ttf" | "otf" | "ttc" | "woff"
            | "woff2" | "wav" | "flac" | "mp3" | "ogg" | "m4a" | "xlsx" | "xls" | "ods" | "xmind",
        ) => false,
        Some(_) => true,
    }
}

fn try_build_fast_text_preview(probe: &FileProbe) -> Option<PreviewDocument> {
    if !is_fast_plain_text_candidate(probe) {
        return None;
    }
    // UTF-16 BOM files are decoded accurately by the text plugin's charset detector.
    if probe.header_bytes.starts_with(&[0xFF, 0xFE])
        || probe.header_bytes.starts_with(&[0xFE, 0xFF])
    {
        return None;
    }

    let mut buf = Vec::new();
    let file = fs::File::open(&probe.path).ok()?;
    file.take(FAST_TEXT_PREVIEW_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;

    let truncated = probe.file_size > FAST_TEXT_PREVIEW_BYTES as u64;
    if truncated && let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') {
        buf.truncate(last_nl);
    }

    let raw = std::str::from_utf8(&buf).ok()?;
    let content = raw.strip_prefix('\u{FEFF}').unwrap_or(raw).to_string();
    let subtitle = format!("{} · UTF-8", format_bytes(probe.file_size));

    Some(PreviewDocument {
        title: probe.file_name.clone(),
        subtitle: Some(subtitle),
        decoder_id: "fast-text".to_string(),
        body: PreviewBody::Text {
            content,
            encoding: "UTF-8".to_string(),
            language_hint: probe.extension.clone(),
            highlighted_lines: None,
            truncated,
            total_bytes: probe.file_size,
        },
        properties: vec![
            PropertyItem::new("Size", format_bytes(probe.file_size)),
            PropertyItem::new("Encoding", "UTF-8"),
        ],
        actions: Vec::new(),
    })
}

fn spawn_viewer_ipc_listener(server: IpcServer) -> Arc<AsyncIpcQueue> {
    let queue = AsyncIpcQueue::new();
    let tx = queue.clone();
    let _ = std::thread::Builder::new()
        .name("glimpse-viewer-ipc".to_string())
        .spawn(move || {
            loop {
                let mut stream = match server.accept() {
                    Ok(s) => s,
                    Err(err) => {
                        warn!(error = %err, "viewer IPC accept error");
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                };

                match read_message::<DaemonCommand>(&mut stream) {
                    Ok(cmd) => {
                        let is_quit = matches!(cmd, DaemonCommand::Quit);
                        tx.push(cmd);
                        if is_quit {
                            tx.close();
                            break;
                        }
                    }
                    Err(err) => {
                        debug!(error = %err, "ignoring probe/EOF connection on viewer IPC");
                    }
                }
            }
        });
    queue
}

fn bind_shortcuts(cx: &mut App) {
    // Preview-level navigation & dismissal keys MUST NOT match inside focused `Input` widgets
    // so Space, Enter, Escape, Left/Right, Ctrl+A, Ctrl+C, and CJK IME work 100% natively.
    const VIEWER_NO_INPUT: Option<&str> = Some("GlimpseViewer && !Input");
    const VIEWER_ANY: Option<&str> = Some("GlimpseViewer");
    const VIEWER_IN_INPUT: Option<&str> = Some("GlimpseViewer && Input");

    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, VIEWER_NO_INPUT),
        KeyBinding::new("space", SpaceDismiss, VIEWER_NO_INPUT),
        KeyBinding::new("enter", OpenCurrent, VIEWER_NO_INPUT),
        KeyBinding::new("left", PrevFile, VIEWER_NO_INPUT),
        KeyBinding::new("right", NextFile, VIEWER_NO_INPUT),
    ]);

    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-f", ToggleSearch, VIEWER_ANY),
        KeyBinding::new("cmd-f", ToggleSearch, VIEWER_IN_INPUT),
        KeyBinding::new("cmd-c", CopyCurrent, VIEWER_NO_INPUT),
        KeyBinding::new("cmd-a", SelectAllText, VIEWER_NO_INPUT),
        KeyBinding::new("cmd-i", ToggleSpotter, VIEWER_ANY),
        KeyBinding::new("cmd-p", TogglePin, VIEWER_ANY),
        KeyBinding::new("cmd-=", ZoomIn, VIEWER_ANY),
        KeyBinding::new("cmd--", ZoomOut, VIEWER_ANY),
        KeyBinding::new("cmd-0", ZoomReset, VIEWER_ANY),
    ]);

    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-f", ToggleSearch, VIEWER_ANY),
        KeyBinding::new("ctrl-f", ToggleSearch, VIEWER_IN_INPUT),
        KeyBinding::new("ctrl-c", CopyCurrent, VIEWER_NO_INPUT),
        KeyBinding::new("ctrl-a", SelectAllText, VIEWER_NO_INPUT),
        KeyBinding::new("ctrl-i", ToggleSpotter, VIEWER_ANY),
        KeyBinding::new("ctrl-p", TogglePin, VIEWER_ANY),
        KeyBinding::new("ctrl-=", ZoomIn, VIEWER_ANY),
        KeyBinding::new("ctrl--", ZoomOut, VIEWER_ANY),
        KeyBinding::new("ctrl-0", ZoomReset, VIEWER_ANY),
    ]);
}

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "glimpse_viewer=info".into()),
        )
        .init();

    let mut serve_mode = false;
    let mut hidden_mode = false;
    let mut initial_paths = Vec::new();
    for arg in std::env::args_os().skip(1) {
        if arg == "--serve" {
            serve_mode = true;
        } else if arg == "--hidden" {
            hidden_mode = true;
        } else {
            initial_paths.push(PathBuf::from(arg));
        }
    }
    if !initial_paths.is_empty() {
        hidden_mode = false;
    }

    let ipc_queue = if serve_mode {
        let ep = viewer_endpoint();
        match IpcServer::bind(&ep) {
            Ok(server) => {
                info!(endpoint = %ep, hidden = hidden_mode, "glimpse-viewer IPC server active");
                Some(spawn_viewer_ipc_listener(server))
            }
            Err(IpcError::Io(err)) if err.kind() == ErrorKind::AddrInUse => {
                if !initial_paths.is_empty() {
                    let cmd = DaemonCommand::Preview {
                        req_id: RequestId(1),
                        paths: initial_paths,
                        neighbors: Vec::new(),
                        only_if_visible: false,
                    };
                    let _ = send_message(&ep, &cmd);
                }
                return;
            }
            Err(err) => {
                warn!(error = %err, endpoint = %ep, "failed to bind viewer IPC server; running standalone");
                serve_mode = false;
                hidden_mode = false;
                None
            }
        }
    } else {
        None
    };

    let ipc_queue_cell = std::cell::RefCell::new(ipc_queue);

    application().with_assets(GlimpseAssets).run(move |cx| {
        init(cx);
        Theme::set_scrollbar_mode(ScrollbarMode::Always, cx);
        bind_shortcuts(cx);

        let bounds = Bounds::centered(None, size(px(1040.0), px(700.0)), cx);
        let paths = initial_paths.clone();
        let queue = ipc_queue_cell.borrow_mut().take();

        #[cfg(target_os = "windows")]
        let backdrop = WindowBackgroundAppearance::MicaBackdrop;
        #[cfg(not(target_os = "windows"))]
        let backdrop = WindowBackgroundAppearance::Blurred;

        open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: None,
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                focus: false,
                show: !hidden_mode,
                is_movable: true,
                is_resizable: true,
                is_minimizable: false,
                window_background: backdrop,
                window_min_size: Some(size(px(520.0), px(360.0))),
                ..Default::default()
            },
            cx,
            move |window, cx| {
                cx.new(|cx| GlimpseViewer::new(paths, serve_mode, hidden_mode, queue, window, cx))
            },
        )
        .expect("failed to open Glimpse preview overlay");
    });
}
