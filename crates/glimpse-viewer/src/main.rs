#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod views;

use std::{
    collections::HashSet,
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
    AppConfig, CacheKey, CancelToken, DecoderRegistry, FileProbe, Locale, MarkdownBlock,
    PreviewBody, PreviewCache, PreviewDocument, RequestId, format_bytes,
};
use glimpse_decoders::{default_registry, extract_archive_entry_to_temp};
use glimpse_ipc::{
    DaemonCommand, IpcError, IpcServer, read_message, send_message, viewer_endpoint,
};
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_plugin::{PluginHost, PluginRegistry, default_plugins_dir, install_package};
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
    fn load(&self, path: &str) -> Result<Option<std::borrow::Cow<'static, [u8]>>> {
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

fn load_plugin_registry() -> Arc<PluginRegistry> {
    let mut reg = PluginRegistry::new();
    let dir = default_plugins_dir();
    match reg.scan_dir(&dir) {
        Ok(count) if count > 0 => {
            info!(count, dir = %dir.display(), "loaded user plugin manifests lazily");
        }
        Ok(_) => {}
        Err(err) => {
            warn!(error = %err, dir = %dir.display(), "failed to scan plugins directory");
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
    /// Tracks drilled-down navigation from inside Folder previews so Back/Esc steps out cleanly.
    folder_nav_stack: Vec<PathBuf>,
    drilled_path: Option<PathBuf>,
    document: Option<Arc<PreviewDocument>>,
    cached_gpui_image: Option<Arc<Image>>,
    cached_pdf_page_image: Option<Arc<Image>>,
    cached_audio_cover: Option<Arc<Image>>,
    active_pdf_page: usize,
    /// When previewing a file extracted from inside an archive, tracks `(archive_path, entry_path)`.
    nested_origin: Option<(PathBuf, String)>,
    nested_temp_file: Option<PathBuf>,
    /// Expanded directory paths inside the collapsible archive tree view.
    expanded_archive_dirs: HashSet<String>,
    /// Markdown view state: Rendered vs Source toggle + collapsible TOC outline.
    md_source_mode: bool,
    show_md_toc: bool,
    active_md_heading: Option<usize>,
    md_scroll_handle: ScrollHandle,
    error_message: Option<String>,
    pinned: bool,
    show_spotter: bool,
    show_search: bool,
    search_input: Entity<InputState>,
    search_query: String,
    active_sheet: usize,
    zoom_percent: Option<u32>,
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
        let config = AppConfig::default();
        let locale = Locale::detect_system();
        let strings = locale.strings();
        let registry = Arc::new(default_registry(&config));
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

        // Configure native QuickLook-style floating overlay: hidden from taskbar,
        // Win11 rounded corners, always on top, and NEVER steals focus from Explorer.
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
            folder_nav_stack: Vec::new(),
            drilled_path: None,
            document: None,
            cached_gpui_image: None,
            cached_pdf_page_image: None,
            cached_audio_cover: None,
            active_pdf_page: 0,
            nested_origin: None,
            nested_temp_file: None,
            expanded_archive_dirs: HashSet::new(),
            md_source_mode: false,
            show_md_toc: false,
            active_md_heading: None,
            md_scroll_handle: ScrollHandle::new(),
            error_message: None,
            pinned: false,
            show_spotter: false,
            show_search: false,
            search_input,
            search_query: String::new(),
            active_sheet: 0,
            zoom_percent: None,
            status_notice: None,
            _subscriptions: vec![subscription],
        };

        viewer.load_current(Some(window));
        // Set GPUI internal focus handle without activating the OS window.
        window.focus(&viewer.focus_handle, cx);

        if let Some(rx) = ipc_rx {
            viewer.start_ipc_poller(rx, window, cx);
        }

        viewer
    }

    fn cycle_locale(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.locale = self.locale.next();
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
                            viewer.clear_nested_temp();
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
                if let Some(path) = self.active_display_path().cloned() {
                    let _ = native_platform().open_with_default(&path);
                    if !self.pinned {
                        self.dismiss_or_hide(window, cx);
                    }
                }
            }
            DaemonCommand::Quit => {
                self.clear_nested_temp();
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
        self.clear_nested_temp();
        self.folder_nav_stack.clear();
        self.drilled_path = None;
        let (paths, current_index) = resolve_navigation_list(incoming_paths);
        self.paths = paths;
        self.current_index = current_index;
        self.visible = true;
        self.idle_since = None;
        self.show_search = false;
        self.search_query.clear();

        self.load_current(Some(window));
        if !neighbors.is_empty() {
            self.preload_paths(neighbors);
        }

        // Float above Explorer WITHOUT stealing keyboard focus!
        native_platform().show_overlay_no_activate(self.raw_hwnd, self.topmost);
        cx.notify();
    }

    fn dismiss_or_hide(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        self.clear_nested_temp();
        self.folder_nav_stack.clear();
        self.drilled_path = None;
        self.cache.clear();
        self.cached_gpui_image = None;
        self.cached_pdf_page_image = None;
        self.cached_audio_cover = None;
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

    fn clear_nested_temp(&mut self) {
        self.nested_origin = None;
        if let Some(tmp) = self.nested_temp_file.take() {
            let _ = fs::remove_file(tmp);
        }
    }

    fn current_path(&self) -> Option<&PathBuf> {
        self.paths.get(self.current_index)
    }

    fn active_display_path(&self) -> Option<&PathBuf> {
        self.nested_temp_file
            .as_ref()
            .or(self.drilled_path.as_ref())
            .or_else(|| self.current_path())
    }

    fn can_go_back(&self) -> bool {
        self.nested_origin.is_some() || !self.folder_nav_stack.is_empty()
    }

    fn plugin_snapshot(&self) -> Arc<PluginRegistry> {
        self.plugins
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn prepare_document_surfaces(&mut self, doc: &PreviewDocument) {
        self.cached_gpui_image = None;
        self.cached_pdf_page_image = None;
        self.cached_audio_cover = None;
        self.active_pdf_page = 0;
        self.md_source_mode = false;
        self.active_md_heading = None;
        self.md_scroll_handle = ScrollHandle::new();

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
            PreviewBody::Archive { entries, .. } => {
                self.expanded_archive_dirs = default_expanded_archive_dirs(entries);
            }
            PreviewBody::Markdown { blocks, .. } => {
                let heading_count = blocks
                    .iter()
                    .filter(|b| matches!(b, MarkdownBlock::Heading { level, .. } if *level <= 4))
                    .count();
                self.show_md_toc = heading_count >= 2;
            }
            _ => {}
        }
    }

    fn load_current(&mut self, window: Option<&mut Window>) {
        self.clear_nested_temp();
        self.folder_nav_stack.clear();
        self.drilled_path = None;
        self.active_sheet = 0;
        self.zoom_percent = None;
        self.status_notice = None;

        let Some(path) = self.current_path().cloned() else {
            self.document = None;
            self.error_message = None;
            return;
        };

        self.load_path_into_view(&path, window, true);
    }

    fn load_path_into_view(&mut self, path: &Path, window: Option<&mut Window>, preload: bool) {
        let plugins = self.plugin_snapshot();
        match decode_with_cache(
            path,
            &self.registry,
            &plugins,
            &self.plugin_host,
            &self.cache,
        ) {
            Ok(doc) => {
                self.prepare_document_surfaces(&doc);
                if let Some(w) = window {
                    w.set_window_title(&format!("Glimpse — {}", doc.title));
                }
                self.document = Some(doc);
                self.error_message = None;
                if preload {
                    self.spawn_preloader();
                }
            }
            Err(err) => {
                self.document = None;
                self.error_message = Some(err.to_string());
            }
        }
    }

    fn open_folder_child(
        &mut self,
        child_name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(base_dir) = self.active_display_path().cloned() else {
            return;
        };
        let next_path = base_dir.join(child_name);
        if !next_path.exists() {
            return;
        }
        self.folder_nav_stack.push(base_dir);
        self.drilled_path = Some(next_path.clone());
        self.active_sheet = 0;
        self.zoom_percent = None;
        self.search_query.clear();
        self.status_notice = None;
        self.load_path_into_view(&next_path, Some(window), false);
        cx.notify();
    }

    fn open_archive_entry(
        &mut self,
        entry_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(archive_path) = self
            .drilled_path
            .clone()
            .or_else(|| self.current_path().cloned())
        else {
            return;
        };
        match extract_archive_entry_to_temp(&archive_path, &entry_path) {
            Ok(temp_path) => {
                self.clear_nested_temp();
                self.nested_origin = Some((archive_path, entry_path));
                self.nested_temp_file = Some(temp_path.clone());
                self.active_sheet = 0;
                self.zoom_percent = None;
                self.status_notice = None;
                self.load_path_into_view(&temp_path, Some(window), false);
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

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((archive_path, _)) = self.nested_origin.clone() {
            self.clear_nested_temp();
            self.active_sheet = 0;
            self.zoom_percent = None;
            self.status_notice = None;
            self.load_path_into_view(&archive_path, Some(window), false);
            cx.notify();
            return;
        }
        if let Some(prev_dir) = self.folder_nav_stack.pop() {
            self.drilled_path = if self.folder_nav_stack.is_empty() {
                None
            } else {
                Some(prev_dir.clone())
            };
            self.active_sheet = 0;
            self.zoom_percent = None;
            self.search_query.clear();
            self.status_notice = None;
            self.load_path_into_view(&prev_dir, Some(window), false);
            cx.notify();
        }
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

    fn switch_pdf_page(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(doc) = &self.document else {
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
            self.active_pdf_page = next;
            let img = Image::from_bytes(ImageFormat::Png, pages[next].png_bytes.clone());
            self.cached_pdf_page_image = Some(Arc::new(img));
            cx.notify();
        }
    }

    /// Background Yazi-style preloader warming adjacent sibling files into the
    /// bounded LRU cache so `Left` / `Right` navigation feels instantaneous.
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
                let _ = decode_with_cache(&neighbor, &registry, &plugins, &plugin_host, &cache);
            }
        });
    }

    fn install_current_plugin(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.active_display_path().cloned() else {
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
            self.document.as_ref().map(|d| &d.body),
            Some(PreviewBody::Pdf { pages, .. }) if pages.len() > 1
        ) && self.paths.len() <= 1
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
            self.load_current(Some(window));
            cx.notify();
        }
    }

    fn copy_current(&mut self, cx: &mut Context<Self>) {
        let Some(doc) = &self.document else {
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
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        path.to_string_lossy().into_owned(),
                    ));
                    self.status_notice = Some(s.toast_path_copied.into());
                    cx.notify();
                }
            }
        }
    }

    fn adjust_zoom(&mut self, direction: isize, cx: &mut Context<Self>) {
        if !matches!(
            self.document.as_ref().map(|d| &d.body),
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

    fn on_dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_search {
            self.show_search = false;
            self.search_query.clear();
            window.focus(&self.focus_handle, cx);
            cx.notify();
        } else if self.can_go_back() {
            self.go_back(window, cx);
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
            && let Some(path) = self.active_display_path().cloned()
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
        self.zoom_percent = None;
        cx.notify();
    }

    fn render_sheet_tabs(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let doc = self.document.as_ref()?;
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

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();

        if let Some(err) = &self.error_message {
            return div()
                .flex()
                .flex_col()
                .flex_1()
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

        let sheet_tabs = self.render_sheet_tabs(cx);
        let can_install_plugin = doc.actions.iter().any(|a| a.id == "install_plugin");

        match &doc.body {
            PreviewBody::Image {
                width,
                height,
                source_note,
                ..
            } => render_image_view(
                self.cached_gpui_image.as_ref(),
                *width,
                *height,
                self.zoom_percent,
                source_note.as_deref(),
                s,
                cx,
            ),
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
                    self.md_source_mode,
                    self.show_md_toc,
                    self.active_md_heading,
                    &self.md_scroll_handle,
                    s,
                    move |block_idx| {
                        let entity = entity.clone();
                        Box::new(move |_ev, _window, app| {
                            if let Some(view) = entity.upgrade() {
                                view.update(app, |this, cx| {
                                    this.active_md_heading = Some(block_idx);
                                    this.md_scroll_handle.scroll_to_top_of_item(block_idx);
                                    cx.notify();
                                });
                            }
                        })
                    },
                    cx,
                )
            }
            PreviewBody::Archive {
                format,
                entries,
                total_entries,
                total_uncompressed,
                truncated,
                ..
            } => {
                let entity_toggle = cx.weak_entity();
                let entity_open = cx.weak_entity();
                let entity_expand = cx.weak_entity();
                let entity_collapse = cx.weak_entity();
                render_archive_view(
                    format,
                    entries,
                    *total_entries,
                    *total_uncompressed,
                    *truncated,
                    &self.search_query,
                    &self.expanded_archive_dirs,
                    s,
                    move |dir_path| {
                        let entity = entity_toggle.clone();
                        Box::new(move |_ev, _window, app| {
                            if let Some(view) = entity.upgrade() {
                                let path = dir_path.clone();
                                view.update(app, |this, cx| {
                                    this.toggle_archive_dir(path, cx);
                                });
                            }
                        })
                    },
                    move |entry_path, _idx| {
                        let entity = entity_open.clone();
                        Box::new(move |_ev, window, app| {
                            if let Some(view) = entity.upgrade() {
                                let path = entry_path.clone();
                                view.update(app, |this, cx| {
                                    this.open_archive_entry(path, window, cx);
                                });
                            }
                        })
                    },
                    move |_ev, _window, app| {
                        if let Some(view) = entity_expand.upgrade() {
                            view.update(app, |this, cx| this.expand_all_archive_dirs(cx));
                        }
                    },
                    move |_ev, _window, app| {
                        if let Some(view) = entity_collapse.upgrade() {
                            view.update(app, |this, cx| this.collapse_all_archive_dirs(cx));
                        }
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
            PreviewBody::Folder {
                entries,
                file_count,
                dir_count,
                total_bytes,
                truncated,
            } => {
                let entity = cx.weak_entity();
                render_folder_view(
                    entries,
                    *file_count,
                    *dir_count,
                    *total_bytes,
                    *truncated,
                    &self.search_query,
                    s,
                    move |entry_name, _is_dir| {
                        let entity = entity.clone();
                        Box::new(move |_ev, window, app| {
                            if let Some(view) = entity.upgrade() {
                                let name = entry_name.clone();
                                view.update(app, |this, cx| {
                                    this.open_folder_child(name, window, cx);
                                });
                            }
                        })
                    },
                    cx,
                )
            }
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
                    .size_full()
                    .min_h(px(0.0))
                    .bg(cx.theme().background.opacity(0.76))
                    .child(
                        div()
                            .flex_1()
                            .size_full()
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
                                .py_1()
                                .border_b_1()
                                .border_color(border)
                                .text_xs()
                                .child(
                                    div()
                                        .text_color(muted)
                                        .child(s.translate_property_label(&item.label).to_string()),
                                )
                                .child(div().child(item.value.clone())),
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
                    .items_center()
                    .justify_center()
                    .p_6()
                    .child(card)
                    .into_any_element()
            }
            PreviewBody::Unsupported { reason } => div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .p_6()
                .child(Label::new(reason.clone()))
                .into_any_element(),
        }
    }

    fn render_spotter_sidebar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        if !self.show_spotter {
            return None;
        }
        let doc = self.document.as_ref()?;
        let s = self.locale.strings();
        let border = cx.theme().border.opacity(0.4);
        let muted = cx.theme().muted_foreground;

        let mut rows = div().flex().flex_col().w_full().p_3().gap_1();

        for item in &doc.properties {
            rows = rows.child(
                div()
                    .flex()
                    .flex_col()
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
                    .child(div().text_xs().truncate().child(item.value.clone())),
            );
        }

        if let Some(path) = self.active_display_path() {
            rows = rows.child(
                div()
                    .flex()
                    .flex_col()
                    .py_1()
                    .child(div().text_xs().text_color(muted).child(s.prop_path))
                    .child(div().text_xs().child(path.to_string_lossy().into_owned())),
            );
        }

        let panel = div()
            .flex()
            .flex_col()
            .w(px(250.0))
            .flex_shrink_0()
            .h_full()
            .min_h(px(0.0))
            .bg(cx.theme().secondary.opacity(0.72))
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
                    .size_full()
                    .min_h(px(0.0))
                    .child(rows)
                    .overflow_y_scrollbar()
                    .id("spotter-sidebar-scroll"),
            );

        Some(panel.into_any_element())
    }
}

impl Render for GlimpseViewer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let s = self.locale.strings();

        let title = match (&self.nested_origin, &self.document) {
            (Some((_, entry)), _) => entry.clone(),
            (None, Some(d)) => d.title.clone(),
            (None, None) => "Glimpse".to_string(),
        };
        let subtitle = self
            .document
            .as_ref()
            .and_then(|d| d.subtitle.clone())
            .unwrap_or_default();

        let is_folder_doc = matches!(
            self.document.as_ref().map(|d| &d.body),
            Some(PreviewBody::Folder { .. })
        );
        let is_markdown_doc = matches!(
            self.document.as_ref().map(|d| &d.body),
            Some(PreviewBody::Markdown { .. })
        );
        let is_zoomable = matches!(
            self.document.as_ref().map(|d| &d.body),
            Some(PreviewBody::Image { .. } | PreviewBody::Pdf { .. })
        );
        let is_searchable = matches!(
            self.document.as_ref().map(|d| &d.body),
            Some(
                PreviewBody::Text { .. }
                    | PreviewBody::Markdown { .. }
                    | PreviewBody::Table { .. }
                    | PreviewBody::Archive { .. }
                    | PreviewBody::Folder { .. }
            )
        );
        let pdf_pages_count = match self.document.as_ref().map(|d| &d.body) {
            Some(PreviewBody::Pdf { pages, .. }) => pages.len(),
            _ => 0,
        };
        let can_install_plugin = self
            .document
            .as_ref()
            .is_some_and(|d| d.actions.iter().any(|a| a.id == "install_plugin"));
        let open_path = self.active_display_path().cloned();

        let border = cx.theme().border.opacity(0.42);
        let muted = cx.theme().muted_foreground;
        let header_bg = cx.theme().secondary.opacity(0.58);

        // Left header cluster: [Topmost] [Pin] + optional [← Back]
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

        if self.can_go_back() {
            left_controls = left_controls.child(toolbar_divider(cx)).child(
                toolbar_icon_btn("nav-back", IconName::ArrowLeft, s.tip_back, true, false, cx)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.go_back(window, cx);
                    })),
            );
        }

        // Right icon toolbar with semantic SVG icons, hover tooltips, and hairline cluster dividers.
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
        } else if self.paths.len() > 1 && !self.can_go_back() {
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
                            this.zoom_percent = None;
                            cx.notify();
                        })),
                )
                .child(
                    toolbar_icon_btn("zoom-in", IconName::ZoomIn, s.tip_zoom_in, false, false, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.adjust_zoom(1, cx))),
                );
        }

        if is_markdown_doc {
            has_context_tools = true;
            // Collapsible TOC toggle + Rendered/Source segmented switch
            if !self.md_source_mode {
                right_controls = right_controls.child(
                    toolbar_icon_btn(
                        "toggle-md-toc",
                        IconName::TableOfContents,
                        s.tip_md_toc,
                        self.show_md_toc,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_md_toc = !this.show_md_toc;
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

            let mut rendered_btn = Button::new("md-mode-rendered")
                .xsmall()
                .compact()
                .icon(Icon::new(IconName::Eye))
                .label(s.md_rendered)
                .tooltip(s.tip_md_rendered)
                .tooltip_show_delay(TOOLTIP_DELAY)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.md_source_mode = false;
                    cx.notify();
                }));
            rendered_btn = if !self.md_source_mode {
                rendered_btn.custom(active_seg)
            } else {
                rendered_btn.ghost()
            };

            let mut source_btn = Button::new("md-mode-source")
                .xsmall()
                .compact()
                .icon(Icon::new(IconName::Code))
                .label(s.md_source)
                .tooltip(s.tip_md_source)
                .tooltip_show_delay(TOOLTIP_DELAY)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.md_source_mode = true;
                    cx.notify();
                }));
            source_btn = if self.md_source_mode {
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

        if has_context_tools && (is_searchable || self.document.is_some()) {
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

        if self.document.is_some() {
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
        } else if self.document.is_some() {
            right_controls = right_controls.child(
                toolbar_icon_btn(
                    "open-default",
                    IconName::ExternalLink,
                    s.tip_open_default,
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
                Button::new("cycle-locale")
                    .ghost()
                    .xsmall()
                    .compact()
                    .icon(Icon::new(IconName::Globe))
                    .tooltip(format!(
                        "{} ({})",
                        s.tip_language,
                        self.locale.native_name()
                    ))
                    .tooltip_show_delay(TOOLTIP_DELAY)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.cycle_locale(window, cx);
                    })),
            )
            .child(
                toolbar_icon_btn(
                    "toggle-fullscreen",
                    IconName::Maximize2,
                    s.tip_fullscreen,
                    false,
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

        // Draggable 40px translucent title area with file-type SVG icon + filename + metadata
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

        if self.document.is_some() {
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
            .size_full()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(self.render_body(cx));

        if let Some(sidebar) = self.render_spotter_sidebar(cx) {
            main_area = main_area.child(sidebar);
        }

        // Whisper-quiet floating toast pill bottom-right only when a notice is active.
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
            .bg(cx.theme().background.opacity(0.68))
            .text_color(cx.theme().foreground)
            .border_1()
            .border_color(border)
            .child(
                // Sleek 40px floating QuickLook-style translucent header bar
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
    let builtin_prio = registry
        .match_decoder(&probe)
        .map(|d| d.priority())
        .unwrap_or(i32::MIN);

    let mut doc = if let Some(plugin_doc) =
        plugins.try_render_format(plugin_host, &probe, builtin_prio + 1, &cancel)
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

        let bounds = Bounds::centered(None, size(px(940.0), px(650.0)), cx);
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
