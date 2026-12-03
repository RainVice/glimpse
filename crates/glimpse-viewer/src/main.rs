#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod views;

use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

use glimpse_core::{
    AppConfig, CacheKey, CancelToken, DecoderRegistry, DirectoryEntry, FileProbe, Locale,
    MarkdownBlock, PreviewBody, PreviewCache, PreviewDocument, RequestId, format_bytes,
};
use glimpse_decoders::core_registry;
use glimpse_ipc::{
    DaemonCommand, IpcError, IpcServer, read_message, send_message, viewer_endpoint,
};
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_plugin::{
    PluginHost, PluginRegistry, bundled_plugins_dirs, default_plugins_dir, install_package,
};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable, Theme,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::{Input, InputEvent, InputState},
        label::Label,
        scroll::{ScrollableElement, ScrollbarMode},
    },
    *,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tracing::{debug, info, warn};

use crate::views::{
    archive_view::{collect_all_archive_dirs, default_expanded_archive_dirs, render_archive_view},
    audio_view::render_audio_view,
    folder_view::render_folder_view,
    font_view::render_font_view,
    html_view::render_html_view,
    image_view::{render_image_view, to_gpui_image_format},
    markdown_view::render_markdown_view,
    pdf_view::render_pdf_view,
    render_file_icon,
    table_view::render_table_view,
    text_view::render_text_view,
};

// Bundle only the extra Lucide icons used by Glimpse beyond gpui-component's default 106 icons.
gpui_kit::assets::icon_assets!(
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
    ]
);

struct GlimpseAssets;

impl AssetSource for GlimpseAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

actions!(
    glimpse,
    [
        Dismiss,
        SpaceDismiss,
        OpenCurrent,
        PrevFile,
        NextFile,
        ToggleSearch,
        CopyCurrent,
        ToggleSpotter,
        TogglePin,
        ZoomIn,
        ZoomOut,
        ZoomReset
    ]
);

const ZOOM_STEPS: &[u32] = &[25, 50, 75, 100, 125, 150, 200, 300, 400];
const IPC_POLL_INTERVAL: Duration = Duration::from_millis(25);
const TOOLTIP_DELAY: Duration = Duration::from_millis(220);

type SharedPluginRegistry = Arc<RwLock<Arc<PluginRegistry>>>;

/// Loads official bundled plugins first, then user-installed plugins (user plugins override).
fn load_plugin_registry() -> Arc<PluginRegistry> {
    let mut reg = PluginRegistry::new();
    for dir in bundled_plugins_dirs() {
        match reg.scan_dir(&dir) {
            Ok(count) if count > 0 => {
                info!(count, dir = %dir.display(), "loaded bundled official plugin manifests");
            }
            Ok(_) => {}
            Err(err) => {
                warn!(error = %err, dir = %dir.display(), "failed to scan bundled plugins directory");
            }
        }
    }

    let user_dir = default_plugins_dir();
    match reg.scan_dir(&user_dir) {
        Ok(count) if count > 0 => {
            info!(count, dir = %user_dir.display(), "loaded user plugin manifests lazily");
        }
        Ok(_) => {}
        Err(err) => {
            warn!(error = %err, dir = %user_dir.display(), "failed to scan user plugins directory");
        }
    }
    Arc::new(reg)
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
        .xsmall()
        .compact()
        .icon(Icon::new(icon))
        .tooltip(tooltip)
        .tooltip_show_delay(TOOLTIP_DELAY);

    if danger_hover {
        let style = ButtonCustomVariant::new(cx)
            .color(cx.theme().transparent)
            .foreground(cx.theme().foreground.opacity(0.76))
            .hover(Hsla::from(rgb(0xE81123)).opacity(0.92))
            .hover_foreground(Hsla::from(rgb(0xFFFFFF)))
            .active(Hsla::from(rgb(0xC50F1F)));
        btn = btn.custom(style);
    } else if active {
        let style = ButtonCustomVariant::new(cx)
            .color(cx.theme().primary)
            .foreground(cx.theme().primary)
            .hover(cx.theme().primary.opacity(0.24))
            .hover_foreground(cx.theme().primary)
            .active(cx.theme().primary.opacity(0.32));
        btn = btn.custom(style);
    } else {
        btn = btn.ghost();
    }

    btn
}

/// Hairline vertical divider separating logical toolbar button clusters.
fn toolbar_divider(cx: &App) -> Div {
    div()
        .w(px(1.0))
        .h(px(16.0))
        .mx(px(3.0))
        .flex_shrink_0()
        .bg(cx.theme().border.opacity(0.5))
}

fn gpui_format_for_path(path: &Path) -> Option<ImageFormat> {
    match path
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" | "jpe" => Some(ImageFormat::Jpeg),
        "webp" => Some(ImageFormat::Webp),
        "gif" => Some(ImageFormat::Gif),
        "svg" => Some(ImageFormat::Svg),
        "bmp" => Some(ImageFormat::Bmp),
        "tif" | "tiff" => Some(ImageFormat::Tiff),
        "ico" => Some(ImageFormat::Ico),
        _ => None,
    }
}

struct GlimpseViewer {
    focus_handle: FocusHandle,
    raw_hwnd: isize,
    locale: Locale,
    registry: Arc<DecoderRegistry>,
    plugins: SharedPluginRegistry,
    plugin_host: Arc<PluginHost>,
    cache: Arc<PreviewCache>,
    serve_mode: bool,
    visible: bool,
    topmost: bool,
    idle_since: Option<Instant>,
    idle_exit_secs: u64,
    paths: Vec<PathBuf>,
    current_index: usize,
    /// Primary document for the currently selected Explorer/Finder path.
    document: Option<Arc<PreviewDocument>>,
    /// IDE split-pane right preview document when a file is clicked inside a Folder or Archive tree.
    split_doc: Option<Arc<PreviewDocument>>,
    split_selected_file: Option<PathBuf>,
    split_selected_archive_entry: Option<String>,
    split_temp_file: Option<PathBuf>,
    show_tree_sidebar: bool,
    /// Lazily loaded subdirectories for the collapsible Folder tree.
    folder_children_cache: HashMap<PathBuf, Vec<DirectoryEntry>>,
    expanded_folder_dirs: HashSet<PathBuf>,
    /// Expanded directory paths inside the collapsible Archive tree.
    expanded_archive_dirs: HashSet<String>,
    /// Cached GPU image surfaces & inline document images for the active view.
    cached_gpui_image: Option<Arc<Image>>,
    cached_pdf_page_image: Option<Arc<Image>>,
    cached_audio_cover: Option<Arc<Image>>,
    inline_images: HashMap<String, Arc<Image>>,
    /// Tracks font families dynamically registered via `TextSystem::add_fonts`.
    registered_fonts: HashSet<String>,
    active_pdf_page: usize,
    /// Image viewer interactive state (wheel zoom, drag pan, 90° rotation, checkerboard).
    zoom_percent: Option<u32>,
    image_pan: (f32, f32),
    image_dragging: bool,
    image_drag_origin: (f32, f32),
    image_pan_start: (f32, f32),
    image_rotation_quarters: u8,
    image_checkerboard: bool,
    /// Markdown & HTML viewer state: Rendered vs Source toggle + collapsible TOC outline.
    rich_source_mode: bool,
    show_toc: bool,
    active_heading_block: Option<usize>,
    rich_scroll_handle: ScrollHandle,
    error_message: Option<String>,
    pinned: bool,
    show_spotter: bool,
    show_search: bool,
    search_input: Entity<InputState>,
    search_query: String,
    active_sheet: usize,
    status_notice: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl GlimpseViewer {
    fn new(
        initial_paths: Vec<PathBuf>,
        serve_mode: bool,
        ipc_rx: Option<Receiver<DaemonCommand>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = AppConfig::load();
        let locale = Locale::from_config_or_system(&config);
        let strings = locale.strings();
        let registry = Arc::new(core_registry());
        let plugins: SharedPluginRegistry = Arc::new(RwLock::new(load_plugin_registry()));
        let plugin_host = Arc::new(PluginHost::new());
        let cache = Arc::new(PreviewCache::new(config.preloader_capacity));
        let focus_handle = cx.focus_handle();
        let raw_hwnd = extract_raw_window_handle(window);

        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(strings.search_placeholder));
        let subscription = cx.subscribe_in(&search_input, window, |this, state, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = state.read(cx).value().to_string();
                cx.notify();
            }
        });

        let (paths, current_index) = resolve_navigation_list(initial_paths);
        let starts_visible = !serve_mode || !paths.is_empty();
        let topmost = true;

        native_platform().configure_floating_overlay(raw_hwnd, topmost);
        if !starts_visible {
            native_platform().hide_overlay(raw_hwnd);
        }

        let mut viewer = Self {
            focus_handle,
            raw_hwnd,
            locale,
            registry,
            plugins,
            plugin_host,
            cache,
            serve_mode,
            visible: starts_visible,
            topmost,
            idle_since: if starts_visible {
                None
            } else {
                Some(Instant::now())
            },
            idle_exit_secs: config.idle_exit_secs,
            paths,
            current_index,
            document: None,
            split_doc: None,
            split_selected_file: None,
            split_selected_archive_entry: None,
            split_temp_file: None,
            show_tree_sidebar: true,
            folder_children_cache: HashMap::new(),
            expanded_folder_dirs: HashSet::new(),
            expanded_archive_dirs: HashSet::new(),
            cached_gpui_image: None,
            cached_pdf_page_image: None,
            cached_audio_cover: None,
            inline_images: HashMap::new(),
            registered_fonts: HashSet::new(),
            active_pdf_page: 0,
            zoom_percent: None,
            image_pan: (0.0, 0.0),
            image_dragging: false,
            image_drag_origin: (0.0, 0.0),
            image_pan_start: (0.0, 0.0),
            image_rotation_quarters: 0,
            image_checkerboard: false,
            rich_source_mode: false,
            show_toc: false,
            active_heading_block: None,
            rich_scroll_handle: ScrollHandle::new(),
            error_message: None,
            pinned: false,
            show_spotter: false,
            show_search: false,
            search_input,
            search_query: String::new(),
            active_sheet: 0,
            status_notice: None,
            _subscriptions: vec![subscription],
        };

        viewer.load_current(Some(window), cx);
        window.focus(&viewer.focus_handle, cx);

        if let Some(rx) = ipc_rx {
            viewer.start_ipc_poller(rx, window, cx);
        }

        viewer
    }

    fn apply_locale_tag(
        &mut self,
        tag: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.locale = tag
            .as_deref()
            .and_then(Locale::from_tag)
            .unwrap_or_else(Locale::detect_system);
        let s = self.locale.strings();
        let new_input = cx.new(|cx| InputState::new(window, cx).placeholder(s.search_placeholder));
        let sub = cx.subscribe_in(&new_input, window, |this, state, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = state.read(cx).value().to_string();
                cx.notify();
            }
        });
        self.search_input = new_input;
        self._subscriptions = vec![sub];
        self.status_notice = Some(format!(
            "{} {}",
            s.toast_language_switched,
            self.locale.native_name()
        ));
        cx.notify();
    }

    fn start_ipc_poller(
        &self,
        rx: Receiver<DaemonCommand>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(IPC_POLL_INTERVAL).await;

                let mut pending = Vec::new();
                while let Ok(cmd) = rx.try_recv() {
                    pending.push(cmd);
                }

                let should_continue = cx.update(|window, app| {
                    let Some(entity) = this.upgrade() else {
                        return false;
                    };
                    entity.update(app, |viewer, cx| {
                        for cmd in pending {
                            viewer.handle_daemon_command(cmd, window, cx);
                        }

                        if viewer.serve_mode
                            && !viewer.visible
                            && let Some(since) = viewer.idle_since
                            && since.elapsed() >= Duration::from_secs(viewer.idle_exit_secs)
                        {
                            info!(
                                idle_secs = viewer.idle_exit_secs,
                                "idle grace period elapsed; exiting warm viewer to reclaim memory"
                            );
                            viewer.clear_split_preview();
                            viewer.cache.clear();
                            cx.quit();
                            return false;
                        }
                        true
                    })
                });

                if !matches!(should_continue, Ok(true)) {
                    break;
                }
            }
        })
        .detach();
    }

    fn handle_daemon_command(
        &mut self,
        cmd: DaemonCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match cmd {
            DaemonCommand::Preview {
                paths,
                neighbors,
                only_if_visible,
                ..
            } => {
                if only_if_visible && !self.visible {
                    return;
                }
                if !paths.is_empty() {
                    self.show_paths(paths, neighbors, window, cx);
                }
            }
            DaemonCommand::Toggle {
                paths, neighbors, ..
            } => {
                let same_target = self.visible
                    && !self.pinned
                    && !paths.is_empty()
                    && paths.first() == self.current_path();
                if same_target {
                    self.dismiss_or_hide(window, cx);
                } else if !paths.is_empty() {
                    self.show_paths(paths, neighbors, window, cx);
                }
            }
            DaemonCommand::Close => {
                if !self.pinned {
                    self.dismiss_or_hide(window, cx);
                }
            }
            DaemonCommand::ToggleFullscreen => {
                window.toggle_fullscreen();
            }
            DaemonCommand::TogglePin => {
                self.pinned = !self.pinned;
                cx.notify();
            }
            DaemonCommand::OpenDefault => {
                if let Some(path) = self.active_display_path() {
                    let _ = native_platform().open_with_default(&path);
                    if !self.pinned {
                        self.dismiss_or_hide(window, cx);
                    }
                }
            }
            DaemonCommand::SetLocale { tag } => {
                self.apply_locale_tag(tag, window, cx);
            }
            DaemonCommand::Quit => {
                self.clear_split_preview();
                self.cache.clear();
                cx.quit();
            }
        }
    }

    fn show_paths(
        &mut self,
        incoming_paths: Vec<PathBuf>,
        neighbors: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_split_preview();
        let (paths, current_index) = resolve_navigation_list(incoming_paths);
        self.paths = paths;
        self.current_index = current_index;
        self.visible = true;
        self.idle_since = None;
        self.show_search = false;
        self.search_query.clear();

        self.load_current(Some(window), cx);
        if !neighbors.is_empty() {
            self.preload_paths(neighbors);
        }

        native_platform().show_overlay_no_activate(self.raw_hwnd, self.topmost);
        cx.notify();
    }

    fn dismiss_or_hide(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.clear_split_preview();
        self.folder_children_cache.clear();
        self.expanded_folder_dirs.clear();
        self.cache.clear();
        self.cached_gpui_image = None;
        self.cached_pdf_page_image = None;
        self.cached_audio_cover = None;
        self.inline_images.clear();
        if self.serve_mode {
            self.document = None;
            self.error_message = None;
            self.status_notice = None;
            self.visible = false;
            self.idle_since = Some(Instant::now());
            native_platform().hide_overlay(self.raw_hwnd);
            #[cfg(target_os = "macos")]
            cx.hide();
            cx.notify();
        } else {
            cx.quit();
        }
    }

    fn clear_split_preview(&mut self) {
        self.split_doc = None;
        self.split_selected_file = None;
        self.split_selected_archive_entry = None;
        if let Some(tmp) = self.split_temp_file.take() {
            let _ = fs::remove_file(tmp);
        }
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

    fn plugin_snapshot(&self) -> Arc<PluginRegistry> {
        self.plugins
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn prepare_document_surfaces(&mut self, doc: &PreviewDocument, cx: &mut App) {
        self.cached_gpui_image = None;
        self.cached_pdf_page_image = None;
        self.cached_audio_cover = None;
        self.inline_images.clear();
        self.active_pdf_page = 0;
        self.zoom_percent = None;
        self.image_pan = (0.0, 0.0);
        self.image_dragging = false;
        self.image_rotation_quarters = 0;
        self.rich_source_mode = false;
        self.active_heading_block = None;
        self.rich_scroll_handle = ScrollHandle::new();

        match &doc.body {
            PreviewBody::Image {
                format,
                encoded_bytes,
                ..
            } => {
                let img = Image::from_bytes(to_gpui_image_format(*format), encoded_bytes.clone());
                self.cached_gpui_image = Some(Arc::new(img));
            }
            PreviewBody::Pdf { pages, .. } => {
                if let Some(first) = pages.first() {
                    let img = Image::from_bytes(ImageFormat::Png, first.png_bytes.clone());
                    self.cached_pdf_page_image = Some(Arc::new(img));
                }
            }
            PreviewBody::Audio {
                cover_art: Some((fmt, bytes)),
                ..
            } => {
                let img = Image::from_bytes(to_gpui_image_format(*fmt), bytes.clone());
                self.cached_audio_cover = Some(Arc::new(img));
            }
            PreviewBody::Font {
                family,
                font_bytes: Some(bytes),
                ..
            } => {
                if !self.registered_fonts.contains(family) {
                    match cx.text_system().add_fonts(vec![Cow::Owned(bytes.clone())]) {
                        Ok(()) => {
                            self.registered_fonts.insert(family.clone());
                        }
                        Err(err) => {
                            warn!(family = %family, error = %err, "failed to register live font bytes");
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

                // Preload local inline images referenced inside the Markdown/HTML document
                for block in blocks {
                    if let MarkdownBlock::Image {
                        resolved_path: Some(local_path),
                        ..
                    } = block
                        && !self.inline_images.contains_key(local_path)
                    {
                        let p = Path::new(local_path);
                        if let Some(fmt) = gpui_format_for_path(p)
                            && let Ok(bytes) = fs::read(p)
                            && bytes.len() <= 16 * 1024 * 1024
                        {
                            self.inline_images.insert(
                                local_path.clone(),
                                Arc::new(Image::from_bytes(fmt, bytes)),
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn load_current(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.clear_split_preview();
        self.folder_children_cache.clear();
        self.expanded_folder_dirs.clear();
        self.show_tree_sidebar = true;
        self.active_sheet = 0;
        self.status_notice = None;

        let Some(path) = self.current_path().cloned() else {
            self.document = None;
            self.error_message = None;
            return;
        };

        let plugins = self.plugin_snapshot();
        match decode_with_redirects(
            &path,
            &self.registry,
            &plugins,
            &self.plugin_host,
            &self.cache,
            3,
        ) {
            Ok(doc) => {
                if let PreviewBody::Archive { entries, .. } = &doc.body {
                    self.expanded_archive_dirs = default_expanded_archive_dirs(entries);
                }
                self.prepare_document_surfaces(&doc, cx);
                if let Some(w) = window {
                    w.set_window_title(&format!("Glimpse — {}", doc.title));
                }
                self.document = Some(doc);
                self.error_message = None;
                self.spawn_preloader();
            }
            Err(err) => {
                self.document = None;
                self.error_message = Some(err.to_string());
            }
        }
    }

    /// Toggles a subfolder in the IDE Folder tree, lazily invoking the Folder plugin to load children.
    fn toggle_folder_tree_dir(&mut self, dir_path: PathBuf, cx: &mut Context<Self>) {
        if self.expanded_folder_dirs.remove(&dir_path) {
            cx.notify();
            return;
        }
        if !self.folder_children_cache.contains_key(&dir_path) {
            let plugins = self.plugin_snapshot();
            if let Ok(doc) = decode_with_redirects(
                &dir_path,
                &self.registry,
                &plugins,
                &self.plugin_host,
                &self.cache,
                1,
            ) && let PreviewBody::Folder { entries, .. } = &doc.body
            {
                self.folder_children_cache
                    .insert(dir_path.clone(), entries.clone());
            }
        }
        self.expanded_folder_dirs.insert(dir_path);
        cx.notify();
    }

    /// Opens a file from the IDE Folder tree directly in the right split preview pane,
    /// routing through the unified plugin pipeline.
    fn select_folder_file(
        &mut self,
        file_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let plugins = self.plugin_snapshot();
        match decode_with_redirects(
            &file_path,
            &self.registry,
            &plugins,
            &self.plugin_host,
            &self.cache,
            3,
        ) {
            Ok(doc) => {
                self.clear_split_preview();
                self.split_selected_file = Some(file_path);
                self.active_sheet = 0;
                self.status_notice = None;
                self.prepare_document_surfaces(&doc, cx);
                window.set_window_title(&format!("Glimpse — {}", doc.title));
                self.split_doc = Some(doc);
            }
            Err(err) => {
                self.status_notice = Some(err.to_string());
            }
        }
        cx.notify();
    }

    /// Extracts and previews an Archive entry in the right IDE split pane via the Archive plugin
    /// + unified plugin pipeline.
    fn select_archive_entry(
        &mut self,
        entry_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(archive_path) = self.current_path().cloned() else {
            return;
        };
        let plugins = self.plugin_snapshot();
        match plugins.try_extract_archive_entry(
            &self.plugin_host,
            &archive_path,
            &entry_path,
            &CancelToken::new(),
        ) {
            Ok(temp_path) => {
                match decode_with_redirects(
                    &temp_path,
                    &self.registry,
                    &plugins,
                    &self.plugin_host,
                    &self.cache,
                    2,
                ) {
                    Ok(doc) => {
                        self.clear_split_preview();
                        self.split_selected_archive_entry = Some(entry_path);
                        self.split_temp_file = Some(temp_path);
                        self.active_sheet = 0;
                        self.status_notice = None;
                        self.prepare_document_surfaces(&doc, cx);
                        window.set_window_title(&format!("Glimpse — {}", doc.title));
                        self.split_doc = Some(doc);
                    }
                    Err(err) => {
                        let _ = fs::remove_file(&temp_path);
                        self.status_notice = Some(format!(
                            "{}: {err}",
                            self.locale.strings().toast_archive_error
                        ));
                    }
                }
            }
            Err(err) => {
                self.status_notice = Some(format!(
                    "{}: {err}",
                    self.locale.strings().toast_archive_error
                ));
            }
        }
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

    fn rotate_current_image(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.active_display_path() else {
            return;
        };
        let Ok(probe) = FileProbe::from_path(&path) else {
            return;
        };
        let next_q = (self.image_rotation_quarters + 1) % 4;
        let action_id = match next_q {
            1 => "rotate_90",
            2 => "rotate_180",
            3 => "rotate_270",
            _ => "rotate_0",
        };
        let plugins = self.plugin_snapshot();
        if let Some(rotated_doc) =
            plugins.try_run_format_action(&self.plugin_host, &probe, action_id, &CancelToken::new())
        {
            let doc = Arc::new(rotated_doc);
            if let PreviewBody::Image {
                format,
                encoded_bytes,
                ..
            } = &doc.body
            {
                let img = Image::from_bytes(to_gpui_image_format(*format), encoded_bytes.clone());
                self.cached_gpui_image = Some(Arc::new(img));
            }
            self.image_rotation_quarters = next_q;
            self.image_pan = (0.0, 0.0);
            if self.split_doc.is_some() {
                self.split_doc = Some(doc);
            } else {
                self.document = Some(doc);
            }
            cx.notify();
        }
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
        if next != self.active_pdf_page {
            let png_bytes = pages[next].png_bytes.clone();
            self.active_pdf_page = next;
            let img = Image::from_bytes(ImageFormat::Png, png_bytes);
            self.cached_pdf_page_image = Some(Arc::new(img));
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
        let registry = self.registry.clone();
        let plugins = self.plugin_snapshot();
        let plugin_host = self.plugin_host.clone();
        let cache = self.cache.clone();
        std::thread::spawn(move || {
            for neighbor in neighbors {
                let _ =
                    decode_with_redirects(&neighbor, &registry, &plugins, &plugin_host, &cache, 2);
            }
        });
    }

    fn install_current_plugin(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.active_display_path() else {
            return;
        };
        let s = self.locale.strings();
        let plugins_dir = default_plugins_dir();
        match install_package(&path, &plugins_dir) {
            Ok(installed) => {
                let fresh = load_plugin_registry();
                if let Ok(mut guard) = self.plugins.write() {
                    *guard = fresh;
                }
                self.cache.clear();
                self.status_notice = Some(format!(
                    "{} v{} — {}",
                    installed.manifest.name, installed.manifest.version, s.toast_plugin_installed
                ));
                info!(
                    id = %installed.manifest.id,
                    version = %installed.manifest.version,
                    "installed plugin package from preview"
                );
            }
            Err(err) => {
                self.status_notice = Some(format!("{}: {err}", s.toast_plugin_failed));
                warn!(error = %err, path = %path.display(), "plugin package install failed");
            }
        }
        cx.notify();
    }

    fn navigate_delta(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(
            self.active_doc().map(|d| &d.body),
            Some(PreviewBody::Pdf { pages, .. }) if pages.len() > 1
        ) && (self.paths.len() <= 1 || self.split_doc.is_some())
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
            self.load_current(Some(window), cx);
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

    fn copy_current(&mut self, cx: &mut Context<Self>) {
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
                if let Some(img) = &self.cached_pdf_page_image {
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
            PreviewBody::Table { sheets, .. } => {
                if let Some(sheet) = sheets.get(self.active_sheet).or_else(|| sheets.first()) {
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
            _ => {
                if let Some(path) = self.active_display_path() {
                    self.copy_path_to_clipboard(&path, cx);
                }
            }
        }
    }

    fn adjust_zoom(&mut self, direction: isize, cx: &mut Context<Self>) {
        if !matches!(
            self.active_doc().map(|d| &d.body),
            Some(PreviewBody::Image { .. } | PreviewBody::Pdf { .. })
        ) {
            return;
        }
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
        self.zoom_percent = Some(next);
        cx.notify();
    }

    fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.zoom_percent = None;
        self.image_pan = (0.0, 0.0);
        self.image_dragging = false;
        cx.notify();
    }

    fn on_dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_search {
            self.show_search = false;
            self.search_query.clear();
            window.focus(&self.focus_handle, cx);
            cx.notify();
        } else if self.split_doc.is_some() {
            self.clear_split_preview();
            self.show_tree_sidebar = true;
            if let Some(doc) = &self.document {
                window.set_window_title(&format!("Glimpse — {}", doc.title));
            }
            cx.notify();
        } else {
            self.dismiss_or_hide(window, cx);
        }
    }

    fn on_space_dismiss(&mut self, _: &SpaceDismiss, window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_search {
            self.dismiss_or_hide(window, cx);
        }
    }

    fn on_open_current(&mut self, _: &OpenCurrent, window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_search
            && let Some(path) = self.active_display_path()
        {
            let _ = native_platform().open_with_default(&path);
            if !self.pinned {
                self.dismiss_or_hide(window, cx);
            }
        }
    }

    fn on_prev_file(&mut self, _: &PrevFile, window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_search {
            self.navigate_delta(-1, window, cx);
        }
    }

    fn on_next_file(&mut self, _: &NextFile, window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_search {
            self.navigate_delta(1, window, cx);
        }
    }

    fn on_toggle_search(&mut self, _: &ToggleSearch, window: &mut Window, cx: &mut Context<Self>) {
        self.show_search = !self.show_search;
        if self.show_search {
            self.search_input
                .update(cx, |input, cx| input.focus(window, cx));
        } else {
            self.search_query.clear();
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    fn on_copy_current(&mut self, _: &CopyCurrent, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.show_search {
            self.copy_current(cx);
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
        self.adjust_zoom(1, cx);
    }

    fn on_zoom_out(&mut self, _: &ZoomOut, _window: &mut Window, cx: &mut Context<Self>) {
        self.adjust_zoom(-1, cx);
    }

    fn on_zoom_reset(&mut self, _: &ZoomReset, _window: &mut Window, cx: &mut Context<Self>) {
        self.reset_zoom(cx);
    }

    fn render_sheet_tabs(
        &self,
        doc: &PreviewDocument,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let PreviewBody::Table { sheets, .. } = &doc.body else {
            return None;
        };
        if sheets.len() <= 1 {
            return None;
        }
        let mut bar = div().flex().flex_row().items_center().gap_1();
        for (idx, sheet) in sheets.iter().enumerate() {
            let active = idx == self.active_sheet;
            let bg = if active {
                cx.theme().primary.opacity(0.18)
            } else {
                cx.theme().background.opacity(0.0)
            };
            let fg = if active {
                cx.theme().primary
            } else {
                cx.theme().muted_foreground
            };
            let tab = div()
                .id(("sheet-tab", idx))
                .px_2()
                .py(px(3.0))
                .rounded_md()
                .bg(bg)
                .text_xs()
                .text_color(fg)
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.active_sheet = idx;
                    cx.notify();
                }))
                .child(sheet.name.clone());
            bar = bar.child(tab);
        }
        Some(bar.into_any_element())
    }

    /// Renders a single PreviewDocument body (used for both standalone view and IDE right split pane).
    fn render_document_body(&self, doc: &PreviewDocument, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();
        let sheet_tabs = self.render_sheet_tabs(doc, cx);
        let can_install_plugin = doc.actions.iter().any(|a| a.id == "install_plugin");

        match &doc.body {
            PreviewBody::Image {
                width,
                height,
                source_note,
                ..
            } => {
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
                    move |ev, _window, app| {
                        let dy = match ev.delta {
                            ScrollDelta::Lines(pt) => pt.y,
                            ScrollDelta::Pixels(pt) => f32::from(pt.y),
                        };
                        if dy.abs() > 0.01
                            && let Some(view) = e_wheel.upgrade()
                        {
                            view.update(app, |this, cx| {
                                this.adjust_zoom(if dy > 0.0 { 1 } else { -1 }, cx);
                            });
                        }
                    },
                    move |ev, _window, app| {
                        if let Some(view) = e_down.upgrade() {
                            view.update(app, |this, cx| {
                                if this.zoom_percent.is_some() {
                                    this.image_dragging = true;
                                    this.image_drag_origin =
                                        (f32::from(ev.position.x), f32::from(ev.position.y));
                                    this.image_pan_start = this.image_pan;
                                    cx.notify();
                                }
                            });
                        }
                    },
                    move |ev, _window, app| {
                        if let Some(view) = e_move.upgrade() {
                            view.update(app, |this, cx| {
                                if this.image_dragging {
                                    let dx = f32::from(ev.position.x) - this.image_drag_origin.0;
                                    let dy = f32::from(ev.position.y) - this.image_drag_origin.1;
                                    this.image_pan =
                                        (this.image_pan_start.0 + dx, this.image_pan_start.1 + dy);
                                    cx.notify();
                                }
                            });
                        }
                    },
                    move |_ev, _window, app| {
                        if let Some(view) = e_up.upgrade() {
                            view.update(app, |this, cx| {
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
            PreviewBody::Text {
                content,
                encoding,
                highlighted_lines,
                truncated,
                total_bytes,
                ..
            } => render_text_view(
                content,
                encoding,
                highlighted_lines.as_deref(),
                *truncated,
                *total_bytes,
                &self.search_query,
                s,
                cx,
            ),
            PreviewBody::Markdown {
                blocks,
                raw_markdown,
                source_highlighted_lines,
                truncated,
            } => {
                let entity = cx.weak_entity();
                render_markdown_view(
                    blocks,
                    raw_markdown,
                    source_highlighted_lines.as_deref(),
                    *truncated,
                    &self.search_query,
                    self.rich_source_mode,
                    self.show_toc,
                    self.active_heading_block,
                    &self.rich_scroll_handle,
                    &self.inline_images,
                    s,
                    move |block_idx| {
                        let entity = entity.clone();
                        Box::new(move |_ev, _window, app| {
                            if let Some(view) = entity.upgrade() {
                                view.update(app, |this, cx| {
                                    this.active_heading_block = Some(block_idx);
                                    this.rich_scroll_handle.scroll_to_top_of_item(block_idx);
                                    cx.notify();
                                });
                            }
                        })
                    },
                    move |url| {
                        let _ = native_platform().open_with_default(Path::new(&url));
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
            } => {
                let entity = cx.weak_entity();
                render_html_view(
                    blocks,
                    raw_html,
                    source_highlighted_lines.as_deref(),
                    link_url.as_deref(),
                    *truncated,
                    &self.search_query,
                    self.rich_source_mode,
                    self.show_toc,
                    self.active_heading_block,
                    &self.rich_scroll_handle,
                    &self.inline_images,
                    s,
                    move |block_idx| {
                        let entity = entity.clone();
                        Box::new(move |_ev, _window, app| {
                            if let Some(view) = entity.upgrade() {
                                view.update(app, |this, cx| {
                                    this.active_heading_block = Some(block_idx);
                                    this.rich_scroll_handle.scroll_to_top_of_item(block_idx);
                                    cx.notify();
                                });
                            }
                        })
                    },
                    move |url| {
                        let _ = native_platform().open_with_default(Path::new(&url));
                    },
                    cx,
                )
            }
            PreviewBody::Table {
                format,
                sheets,
                truncated,
            } => render_table_view(
                format,
                sheets,
                self.active_sheet,
                *truncated,
                &self.search_query,
                sheet_tabs,
                s,
                cx,
            ),
            PreviewBody::Pdf {
                page_count,
                pages,
                truncated,
            } => render_pdf_view(
                *page_count,
                pages,
                self.active_pdf_page,
                self.cached_pdf_page_image.as_ref(),
                self.zoom_percent,
                *truncated,
                s,
                cx,
            ),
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
                ..
            } => render_font_view(
                family,
                subfamily,
                full_name,
                version.as_deref(),
                *glyph_count,
                *weight,
                *is_italic,
                *is_monospace,
                *has_cjk,
                self.registered_fonts.contains(family),
                s,
                cx,
            ),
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
            PreviewBody::Hex {
                lines,
                inspected_bytes,
                total_bytes,
            } => {
                let dump = lines[..lines.len().min(64)].join("\n");
                let mono = cx.theme().mono_font_family.clone();
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .h_full()
                    .bg(cx.theme().background.opacity(0.76))
                    .child(
                        div()
                            .flex_1()
                            .w_full()
                            .min_w(px(0.0))
                            .min_h(px(0.0))
                            .p_4()
                            .font_family(mono)
                            .text_xs()
                            .child(dump)
                            .overflow_scrollbar()
                            .id("hex-view-scroll"),
                    )
                    .child(
                        div()
                            .px_4()
                            .py(px(5.0))
                            .border_t_1()
                            .border_color(cx.theme().border.opacity(0.35))
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!(
                                "{}: {} {} {}",
                                s.hex_inspection,
                                format_bytes(*inspected_bytes as u64),
                                s.hex_of,
                                format_bytes(*total_bytes)
                            )),
                    )
                    .into_any_element()
            }
            PreviewBody::PropertyCard { heading, summary } => {
                let border = cx.theme().border.opacity(0.45);
                let muted = cx.theme().muted_foreground;
                let mut card = div()
                    .flex()
                    .flex_col()
                    .w(px(500.0))
                    .max_w_full()
                    .p_6()
                    .gap_3()
                    .rounded_xl()
                    .border_1()
                    .border_color(border)
                    .bg(cx.theme().secondary.opacity(0.68))
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(heading.clone()),
                    );

                if let Some(summary_text) = summary {
                    card = card.child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child(summary_text.clone()),
                    );
                }

                if !doc.properties.is_empty() {
                    let mut list = div().flex().flex_col().gap_1().pt_2();
                    for item in &doc.properties {
                        list = list.child(
                            div()
                                .flex()
                                .flex_row()
                                .justify_between()
                                .gap_3()
                                .py_1()
                                .border_b_1()
                                .border_color(border)
                                .text_xs()
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_color(muted)
                                        .child(s.translate_property_label(&item.label).to_string()),
                                )
                                .child(div().min_w(px(0.0)).child(item.value.clone())),
                        );
                    }
                    card = card.child(list);
                }

                if can_install_plugin {
                    card = card.child(
                        div().flex().flex_row().justify_end().pt_2().child(
                            Button::new("install-plugin-card")
                                .primary()
                                .label(s.install_plugin)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.install_current_plugin(cx);
                                })),
                        ),
                    );
                }

                div()
                    .flex()
                    .flex_col()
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

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();

        if let Some(err) = &self.error_message {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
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
        }

        let Some(doc) = &self.document else {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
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
        };

        // IDE Master-Detail Split View for Folder and Archive containers
        match &doc.body {
            PreviewBody::Folder {
                entries,
                file_count,
                dir_count,
                total_bytes,
                truncated,
            } => {
                let has_right_preview = self.split_doc.is_some();
                let root_path = self
                    .current_path()
                    .cloned()
                    .unwrap_or_else(|| PathBuf::from("."));

                let mut container = div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .h_full()
                    .overflow_hidden();

                if !has_right_preview || self.show_tree_sidebar {
                    let e_toggle = cx.weak_entity();
                    let e_select = cx.weak_entity();
                    let tree_search = if has_right_preview {
                        ""
                    } else {
                        self.search_query.as_str()
                    };
                    let tree = render_folder_view(
                        &root_path,
                        entries,
                        &self.folder_children_cache,
                        &self.expanded_folder_dirs,
                        self.split_selected_file.as_deref(),
                        has_right_preview,
                        *file_count,
                        *dir_count,
                        *total_bytes,
                        *truncated,
                        tree_search,
                        s,
                        move |dir_path| {
                            let e = e_toggle.clone();
                            Box::new(move |_ev, _window, app| {
                                if let Some(view) = e.upgrade() {
                                    let p = dir_path.clone();
                                    view.update(app, |this, cx| this.toggle_folder_tree_dir(p, cx));
                                }
                            })
                        },
                        move |file_path| {
                            let e = e_select.clone();
                            Box::new(move |_ev, window, app| {
                                if let Some(view) = e.upgrade() {
                                    let p = file_path.clone();
                                    view.update(app, |this, cx| {
                                        this.select_folder_file(p, window, cx)
                                    });
                                }
                            })
                        },
                        cx,
                    );
                    container = container.child(tree);
                }

                if let Some(right_doc) = &self.split_doc {
                    container = container.child(self.render_document_body(right_doc, cx));
                }

                container.into_any_element()
            }
            PreviewBody::Archive {
                format,
                entries,
                total_entries,
                total_uncompressed,
                truncated,
                ..
            } => {
                let has_right_preview = self.split_doc.is_some();

                let mut container = div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .h_full()
                    .overflow_hidden();

                if !has_right_preview || self.show_tree_sidebar {
                    let e_toggle = cx.weak_entity();
                    let e_open = cx.weak_entity();
                    let e_expand = cx.weak_entity();
                    let e_collapse = cx.weak_entity();
                    let tree_search = if has_right_preview {
                        ""
                    } else {
                        self.search_query.as_str()
                    };
                    let tree = render_archive_view(
                        &doc.title,
                        format,
                        entries,
                        *total_entries,
                        *total_uncompressed,
                        *truncated,
                        tree_search,
                        &self.expanded_archive_dirs,
                        self.split_selected_archive_entry.as_deref(),
                        has_right_preview,
                        s,
                        move |dir_path| {
                            let e = e_toggle.clone();
                            Box::new(move |_ev, _window, app| {
                                if let Some(view) = e.upgrade() {
                                    let p = dir_path.clone();
                                    view.update(app, |this, cx| this.toggle_archive_dir(p, cx));
                                }
                            })
                        },
                        move |entry_path, _idx| {
                            let e = e_open.clone();
                            Box::new(move |_ev, window, app| {
                                if let Some(view) = e.upgrade() {
                                    let p = entry_path.clone();
                                    view.update(app, |this, cx| {
                                        this.select_archive_entry(p, window, cx)
                                    });
                                }
                            })
                        },
                        move |_ev, _window, app| {
                            if let Some(view) = e_expand.upgrade() {
                                view.update(app, |this, cx| this.expand_all_archive_dirs(cx));
                            }
                        },
                        move |_ev, _window, app| {
                            if let Some(view) = e_collapse.upgrade() {
                                view.update(app, |this, cx| this.collapse_all_archive_dirs(cx));
                            }
                        },
                        cx,
                    );
                    container = container.child(tree);
                }

                if let Some(right_doc) = &self.split_doc {
                    container = container.child(self.render_document_body(right_doc, cx));
                }

                container.into_any_element()
            }
            _ => self.render_document_body(doc, cx),
        }
    }

    fn render_spotter_sidebar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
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
            // Insert soft wrap opportunities after path separators so long Windows paths
            // wrap cleanly inside the 260px panel instead of getting clipped off-screen.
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
                            .bg(cx.theme().background.opacity(0.65))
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
            .w(px(260.0))
            .flex_shrink_0()
            .h_full()
            .min_h(px(0.0))
            .overflow_hidden()
            .bg(cx.theme().secondary.opacity(0.76))
            .border_l_1()
            .border_color(border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .px_3()
                    .py_2()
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
                    .flex_1()
                    .w_full()
                    .min_h(px(0.0))
                    .child(rows)
                    .overflow_y_scrollbar()
                    .id("spotter-sidebar-scroll"),
            );

        Some(panel.into_any_element())
    }
}

impl Render for GlimpseViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.locale.strings();
        let is_fullscreen = window.is_fullscreen();

        let active_doc = self.active_doc().cloned();
        let title = match (&self.split_selected_archive_entry, &active_doc) {
            (Some(entry), _) => entry.clone(),
            (None, Some(d)) => d.title.clone(),
            (None, None) => "Glimpse".to_string(),
        };
        let subtitle = active_doc
            .as_ref()
            .and_then(|d| d.subtitle.clone())
            .unwrap_or_default();

        let is_folder_doc = matches!(
            active_doc.as_ref().map(|d| &d.body),
            Some(PreviewBody::Folder { .. })
        );
        let is_image_doc = matches!(
            active_doc.as_ref().map(|d| &d.body),
            Some(PreviewBody::Image { .. })
        );
        let is_markdown_doc = matches!(
            active_doc.as_ref().map(|d| &d.body),
            Some(PreviewBody::Markdown { .. })
        );
        let is_html_doc = matches!(
            active_doc.as_ref().map(|d| &d.body),
            Some(PreviewBody::Html { .. })
        );
        let is_zoomable = matches!(
            active_doc.as_ref().map(|d| &d.body),
            Some(PreviewBody::Image { .. } | PreviewBody::Pdf { .. })
        );
        let is_searchable = matches!(
            active_doc.as_ref().map(|d| &d.body),
            Some(
                PreviewBody::Text { .. }
                    | PreviewBody::Markdown { .. }
                    | PreviewBody::Html { .. }
                    | PreviewBody::Table { .. }
                    | PreviewBody::Archive { .. }
                    | PreviewBody::Folder { .. }
            )
        );
        let pdf_pages_count = match active_doc.as_ref().map(|d| &d.body) {
            Some(PreviewBody::Pdf { pages, .. }) => pages.len(),
            _ => 0,
        };
        let can_install_plugin = active_doc
            .as_ref()
            .is_some_and(|d| d.actions.iter().any(|a| a.id == "install_plugin"));
        let open_path = self.active_display_path();

        let border = cx.theme().border.opacity(0.42);
        let muted = cx.theme().muted_foreground;
        let header_bg = cx.theme().secondary.opacity(0.58);

        // Left header cluster: [Topmost] [Pin] + optional [Toggle Tree Sidebar]
        let mut left_controls = div().flex().flex_row().items_center().gap(px(2.0));
        left_controls = left_controls
            .child(
                toolbar_icon_btn(
                    "toggle-topmost",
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
                    "toggle-pin",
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

        if self.is_split_container() && self.split_doc.is_some() {
            left_controls = left_controls.child(toolbar_divider(cx)).child(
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

        // Right toolbar controls
        let mut right_controls = div().flex().flex_row().items_center().gap(px(2.0));
        let mut has_context_tools = false;

        if pdf_pages_count > 1 {
            has_context_tools = true;
            right_controls = right_controls
                .child(
                    toolbar_icon_btn(
                        "pdf-prev",
                        IconName::ChevronLeft,
                        s.tip_prev_page,
                        false,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.switch_pdf_page(-1, cx))),
                )
                .child(div().px_1().text_xs().text_color(muted).child(format!(
                    "{}/{}",
                    self.active_pdf_page + 1,
                    pdf_pages_count
                )))
                .child(
                    toolbar_icon_btn(
                        "pdf-next",
                        IconName::ChevronRight,
                        s.tip_next_page,
                        false,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.switch_pdf_page(1, cx))),
                );
        } else if self.paths.len() > 1 && self.split_doc.is_none() {
            has_context_tools = true;
            right_controls = right_controls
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
                .child(div().px_1().text_xs().text_color(muted).child(format!(
                    "{}/{}",
                    self.current_index + 1,
                    self.paths.len()
                )))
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

        if is_zoomable {
            has_context_tools = true;
            let zoom_label = self
                .zoom_percent
                .map(|p| format!("{p}%"))
                .unwrap_or_else(|| s.zoom_fit.to_string());
            right_controls = right_controls
                .child(
                    toolbar_icon_btn(
                        "zoom-out",
                        IconName::ZoomOut,
                        s.tip_zoom_out,
                        false,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.adjust_zoom(-1, cx))),
                )
                .child(
                    Button::new("zoom-reset")
                        .ghost()
                        .xsmall()
                        .compact()
                        .label(zoom_label)
                        .tooltip(s.tip_zoom_reset)
                        .tooltip_show_delay(TOOLTIP_DELAY)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.reset_zoom(cx);
                        })),
                )
                .child(
                    toolbar_icon_btn("zoom-in", IconName::ZoomIn, s.tip_zoom_in, false, false, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.adjust_zoom(1, cx))),
                );
        }

        if is_image_doc {
            has_context_tools = true;
            right_controls = right_controls
                .child(
                    toolbar_icon_btn(
                        "image-rotate",
                        IconName::RotateCw,
                        s.tip_rotate,
                        self.image_rotation_quarters != 0,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.rotate_current_image(cx))),
                )
                .child(
                    toolbar_icon_btn(
                        "image-checkerboard",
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

        if is_markdown_doc || is_html_doc {
            has_context_tools = true;
            if !self.rich_source_mode {
                right_controls = right_controls.child(
                    toolbar_icon_btn(
                        "toggle-rich-toc",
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

            let active_seg = ButtonCustomVariant::new(cx)
                .color(cx.theme().primary)
                .foreground(cx.theme().primary)
                .hover(cx.theme().primary.opacity(0.24))
                .hover_foreground(cx.theme().primary)
                .active(cx.theme().primary.opacity(0.32));

            let (lbl_render, lbl_src, tip_render, tip_src) = if is_html_doc {
                (
                    s.html_rendered,
                    s.html_source,
                    s.tip_html_rendered,
                    s.tip_html_source,
                )
            } else {
                (
                    s.md_rendered,
                    s.md_source,
                    s.tip_md_rendered,
                    s.tip_md_source,
                )
            };

            let mut rendered_btn = Button::new("rich-mode-rendered")
                .xsmall()
                .compact()
                .icon(Icon::new(IconName::Eye))
                .label(lbl_render)
                .tooltip(tip_render)
                .tooltip_show_delay(TOOLTIP_DELAY)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.rich_source_mode = false;
                    cx.notify();
                }));
            rendered_btn = if !self.rich_source_mode {
                rendered_btn.custom(active_seg)
            } else {
                rendered_btn.ghost()
            };

            let mut source_btn = Button::new("rich-mode-source")
                .xsmall()
                .compact()
                .icon(Icon::new(IconName::Code))
                .label(lbl_src)
                .tooltip(tip_src)
                .tooltip_show_delay(TOOLTIP_DELAY)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.rich_source_mode = true;
                    cx.notify();
                }));
            source_btn = if self.rich_source_mode {
                source_btn.custom(active_seg)
            } else {
                source_btn.ghost()
            };

            right_controls = right_controls.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .p(px(1.5))
                    .gap(px(1.0))
                    .rounded_md()
                    .bg(cx.theme().background.opacity(0.45))
                    .border_1()
                    .border_color(border.opacity(0.6))
                    .child(rendered_btn)
                    .child(source_btn),
            );
        }

        if has_context_tools && (is_searchable || active_doc.is_some()) {
            right_controls = right_controls.child(toolbar_divider(cx));
        }

        if is_searchable {
            right_controls = right_controls.child(
                toolbar_icon_btn(
                    "toggle-search",
                    IconName::Search,
                    s.tip_search,
                    self.show_search,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.on_toggle_search(&ToggleSearch, window, cx);
                })),
            );
        }

        if active_doc.is_some() {
            right_controls = right_controls
                .child(
                    toolbar_icon_btn("copy-current", IconName::Copy, s.tip_copy, false, false, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.copy_current(cx))),
                )
                .child(
                    toolbar_icon_btn(
                        "toggle-info",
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
                );
        }

        if can_install_plugin {
            right_controls = right_controls.child(
                Button::new("install-plugin-bar")
                    .primary()
                    .xsmall()
                    .label(s.install_short)
                    .tooltip(s.install_plugin)
                    .tooltip_show_delay(TOOLTIP_DELAY)
                    .on_click(cx.listener(|this, _, _, cx| this.install_current_plugin(cx))),
            );
        } else if active_doc.is_some() {
            right_controls = right_controls.child(
                toolbar_icon_btn(
                    "open-default",
                    IconName::ExternalLink,
                    if is_html_doc {
                        s.tip_open_browser
                    } else {
                        s.tip_open_default
                    },
                    false,
                    false,
                    cx,
                )
                .on_click(move |_, _, _| {
                    if let Some(p) = &open_path {
                        let _ = native_platform().open_with_default(p);
                    }
                }),
            );
        }

        right_controls = right_controls
            .child(toolbar_divider(cx))
            .child(
                toolbar_icon_btn(
                    "toggle-fullscreen",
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
                .on_click(|_, window, _| window.toggle_fullscreen()),
            )
            .child(
                toolbar_icon_btn(
                    "close-window",
                    IconName::Close,
                    s.tip_close,
                    false,
                    true,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dismiss_or_hide(window, cx);
                })),
            );

        // Draggable 40px translucent title area
        let mut title_row = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_1()
            .h_full()
            .min_w(px(0.0))
            .px_2()
            .gap(px(7.0))
            .window_control_area(WindowControlArea::Drag);

        if active_doc.is_some() {
            title_row = title_row.child(render_file_icon(&title, is_folder_doc, false, cx));
        }
        title_row = title_row.child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .truncate()
                .child(title),
        );
        if !subtitle.is_empty() {
            title_row =
                title_row.child(div().text_xs().truncate().text_color(muted).child(subtitle));
        }

        let mut main_area = div()
            .relative()
            .flex()
            .flex_row()
            .flex_1()
            .w_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .child(self.render_body(cx));

        if let Some(sidebar) = self.render_spotter_sidebar(cx) {
            main_area = main_area.child(sidebar);
        }

        if let Some(notice) = &self.status_notice {
            main_area = main_area.child(
                div()
                    .absolute()
                    .bottom_3()
                    .right_3()
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(cx.theme().secondary.opacity(0.94))
                    .border_1()
                    .border_color(border)
                    .text_xs()
                    .child(notice.clone()),
            );
        }

        let mut root = div()
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_dismiss))
            .on_action(cx.listener(Self::on_space_dismiss))
            .on_action(cx.listener(Self::on_open_current))
            .on_action(cx.listener(Self::on_prev_file))
            .on_action(cx.listener(Self::on_next_file))
            .on_action(cx.listener(Self::on_toggle_search))
            .on_action(cx.listener(Self::on_copy_current))
            .on_action(cx.listener(Self::on_toggle_spotter))
            .on_action(cx.listener(Self::on_toggle_pin))
            .on_action(cx.listener(Self::on_zoom_in))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_reset))
            .flex()
            .flex_col()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .bg(cx.theme().background.opacity(0.68))
            .text_color(cx.theme().foreground)
            .border_1()
            .border_color(border)
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .w_full()
                    .h(px(40.0))
                    .flex_shrink_0()
                    .px_2()
                    .gap_1()
                    .bg(header_bg)
                    .border_b_1()
                    .border_color(border)
                    .child(left_controls)
                    .child(title_row)
                    .child(right_controls),
            );

        if self.show_search {
            root = root.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .px_3()
                    .py(px(5.0))
                    .gap_2()
                    .bg(header_bg)
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Icon::new(IconName::Search)
                            .w(px(14.0))
                            .h(px(14.0))
                            .text_color(muted),
                    )
                    .child(div().flex_1().child(Input::new(&self.search_input)))
                    .child(
                        toolbar_icon_btn(
                            "close-search",
                            IconName::Close,
                            s.tip_close_search,
                            false,
                            false,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.on_dismiss(&Dismiss, window, cx);
                        })),
                    ),
            );
        }

        root.child(main_area)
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

/// Decodes a path through the unified plugin pipeline, following `PreviewBody::Redirect`
/// (e.g. `.lnk` Windows shortcuts) up to `max_redirects` hops.
fn decode_with_redirects(
    path: &Path,
    registry: &DecoderRegistry,
    plugins: &PluginRegistry,
    plugin_host: &PluginHost,
    cache: &PreviewCache,
    max_redirects: u8,
) -> anyhow::Result<Arc<PreviewDocument>> {
    let mut current_path = path.to_path_buf();
    for _ in 0..=max_redirects {
        let doc = decode_with_cache(&current_path, registry, plugins, plugin_host, cache)?;
        if let PreviewBody::Redirect { target_path, .. } = &doc.body {
            let next = PathBuf::from(target_path);
            if next.exists() && next != current_path {
                current_path = next;
                continue;
            }
        }
        return Ok(doc);
    }
    decode_with_cache(&current_path, registry, plugins, plugin_host, cache)
}

fn decode_with_cache(
    path: &Path,
    registry: &DecoderRegistry,
    plugins: &PluginRegistry,
    plugin_host: &PluginHost,
    cache: &PreviewCache,
) -> anyhow::Result<Arc<PreviewDocument>> {
    let probe = FileProbe::from_path(path)?;
    let key = CacheKey::from_probe(&probe);
    if let Some(hit) = cache.get(&key) {
        return Ok(hit);
    }

    let cancel = CancelToken::new();
    let core_prio = registry
        .match_decoder(&probe)
        .map(|d| d.priority())
        .unwrap_or(i32::MIN);

    let mut doc = if let Some(plugin_doc) =
        plugins.try_render_format(plugin_host, &probe, core_prio.saturating_add(1), &cancel)
    {
        plugin_doc
    } else {
        registry.decode(&probe, &cancel)?
    };

    let extra_props = plugins.collect_inspector_properties(plugin_host, &probe, &cancel);
    if !extra_props.is_empty() {
        doc.properties.extend(extra_props);
    }

    let doc = Arc::new(doc);
    cache.insert(key, doc.clone());
    Ok(doc)
}

fn spawn_viewer_ipc_listener(server: IpcServer) -> Receiver<DaemonCommand> {
    let (tx, rx) = mpsc::channel();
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
                        if tx.send(cmd).is_err() || is_quit {
                            break;
                        }
                    }
                    Err(err) => {
                        debug!(error = %err, "ignoring probe/EOF connection on viewer IPC");
                    }
                }
            }
        });
    rx
}

fn bind_shortcuts(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, None),
        KeyBinding::new("space", SpaceDismiss, None),
        KeyBinding::new("enter", OpenCurrent, None),
        KeyBinding::new("left", PrevFile, None),
        KeyBinding::new("right", NextFile, None),
    ]);

    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-f", ToggleSearch, None),
        KeyBinding::new("cmd-c", CopyCurrent, None),
        KeyBinding::new("cmd-i", ToggleSpotter, None),
        KeyBinding::new("cmd-p", TogglePin, None),
        KeyBinding::new("cmd-=", ZoomIn, None),
        KeyBinding::new("cmd--", ZoomOut, None),
        KeyBinding::new("cmd-0", ZoomReset, None),
    ]);

    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-f", ToggleSearch, None),
        KeyBinding::new("ctrl-c", CopyCurrent, None),
        KeyBinding::new("ctrl-i", ToggleSpotter, None),
        KeyBinding::new("ctrl-p", TogglePin, None),
        KeyBinding::new("ctrl-=", ZoomIn, None),
        KeyBinding::new("ctrl--", ZoomOut, None),
        KeyBinding::new("ctrl-0", ZoomReset, None),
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
    let mut initial_paths = Vec::new();
    for arg in std::env::args_os().skip(1) {
        if arg == "--serve" {
            serve_mode = true;
        } else {
            initial_paths.push(PathBuf::from(arg));
        }
    }

    let ipc_rx = if serve_mode {
        let ep = viewer_endpoint();
        match IpcServer::bind(&ep) {
            Ok(server) => {
                info!(endpoint = %ep, "glimpse-viewer IPC server active");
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
                None
            }
        }
    } else {
        None
    };

    let ipc_rx_cell = std::cell::RefCell::new(ipc_rx);

    application().with_assets(GlimpseAssets).run(move |cx| {
        init(cx);
        Theme::set_scrollbar_mode(ScrollbarMode::Always, cx);
        bind_shortcuts(cx);

        let bounds = Bounds::centered(None, size(px(960.0), px(660.0)), cx);
        let paths = initial_paths.clone();
        let rx = ipc_rx_cell.borrow_mut().take();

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
                show: true,
                is_movable: true,
                is_resizable: true,
                is_minimizable: false,
                window_background: backdrop,
                window_min_size: Some(size(px(480.0), px(340.0))),
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| GlimpseViewer::new(paths, serve_mode, rx, window, cx)),
        )
        .expect("failed to open Glimpse preview overlay");
    });
}
