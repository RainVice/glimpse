#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod views;

use std::{
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{
        Arc, RwLock,
        mpsc::{self, Receiver},
    },
    time::{Duration, Instant},
};

use glimpse_core::{
    AppConfig, CacheKey, CancelToken, DecoderRegistry, FileProbe, PreviewBody, PreviewCache,
    PreviewDocument, RequestId, format_bytes,
};
use glimpse_decoders::default_registry;
use glimpse_ipc::{
    DaemonCommand, IpcError, IpcServer, read_message, send_message, viewer_endpoint,
};
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_plugin::{PluginHost, PluginRegistry, default_plugins_dir, install_package};
use gpui_kit::component::{
    ActiveTheme,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState},
    label::Label,
};
use gpui_kit::*;
use tracing::{debug, info, warn};

use crate::views::{
    archive_view::render_archive_view,
    folder_view::render_folder_view,
    image_view::{render_image_view, to_gpui_image_format},
    markdown_view::render_markdown_view,
    table_view::render_table_view,
    text_view::render_text_view,
};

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

struct GlimpseViewer {
    focus_handle: FocusHandle,
    registry: Arc<DecoderRegistry>,
    plugins: SharedPluginRegistry,
    plugin_host: Arc<PluginHost>,
    cache: Arc<PreviewCache>,
    serve_mode: bool,
    visible: bool,
    idle_since: Option<Instant>,
    idle_exit_secs: u64,
    paths: Vec<PathBuf>,
    current_index: usize,
    document: Option<Arc<PreviewDocument>>,
    cached_gpui_image: Option<Arc<Image>>,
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
        let registry = Arc::new(default_registry(&config));
        let plugins: SharedPluginRegistry = Arc::new(RwLock::new(load_plugin_registry()));
        let plugin_host = Arc::new(PluginHost::new());
        let cache = Arc::new(PreviewCache::new(config.preloader_capacity));
        let focus_handle = cx.focus_handle();

        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Find in preview... (Esc)"));
        let subscription = cx.subscribe_in(&search_input, window, |this, state, event, _, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = state.read(cx).value().to_string();
                cx.notify();
            }
        });

        let (paths, current_index) = resolve_navigation_list(initial_paths);
        let starts_visible = !serve_mode || !paths.is_empty();

        let mut viewer = Self {
            focus_handle,
            registry,
            plugins,
            plugin_host,
            cache,
            serve_mode,
            visible: starts_visible,
            idle_since: if starts_visible {
                None
            } else {
                Some(Instant::now())
            },
            idle_exit_secs: config.idle_exit_secs,
            paths,
            current_index,
            document: None,
            cached_gpui_image: None,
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
        window.focus(&viewer.focus_handle, cx);

        if let Some(rx) = ipc_rx {
            viewer.start_ipc_poller(rx, window, cx);
        }

        viewer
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
                paths, neighbors, ..
            } => {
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
                if let Some(path) = self.current_path().cloned() {
                    let _ = native_platform().open_with_default(&path);
                    if !self.pinned {
                        self.dismiss_or_hide(window, cx);
                    }
                }
            }
            DaemonCommand::Quit => {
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

        window.activate_window();
        window.focus(&self.focus_handle, cx);
        cx.activate(true);
        cx.notify();
    }

    fn dismiss_or_hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.cache.clear();
        self.cached_gpui_image = None;
        if self.serve_mode {
            self.document = None;
            self.error_message = None;
            self.status_notice = None;
            self.visible = false;
            self.idle_since = Some(Instant::now());
            window.minimize_window();
            cx.hide();
            cx.notify();
        } else {
            cx.quit();
        }
    }

    fn current_path(&self) -> Option<&PathBuf> {
        self.paths.get(self.current_index)
    }

    fn plugin_snapshot(&self) -> Arc<PluginRegistry> {
        self.plugins
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn load_current(&mut self, window: Option<&mut Window>) {
        self.active_sheet = 0;
        self.zoom_percent = None;
        self.status_notice = None;
        self.cached_gpui_image = None;

        let Some(path) = self.current_path().cloned() else {
            self.document = None;
            self.error_message = None;
            return;
        };

        let plugins = self.plugin_snapshot();
        match decode_with_cache(
            &path,
            &self.registry,
            &plugins,
            &self.plugin_host,
            &self.cache,
        ) {
            Ok(doc) => {
                if let PreviewBody::Image {
                    format,
                    encoded_bytes,
                    ..
                } = &doc.body
                {
                    let img =
                        Image::from_bytes(to_gpui_image_format(*format), encoded_bytes.clone());
                    self.cached_gpui_image = Some(Arc::new(img));
                }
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
        let Some(path) = self.current_path().cloned() else {
            return;
        };
        let plugins_dir = default_plugins_dir();
        match install_package(&path, &plugins_dir) {
            Ok(installed) => {
                let fresh = load_plugin_registry();
                if let Ok(mut guard) = self.plugins.write() {
                    *guard = fresh;
                }
                self.cache.clear();
                self.status_notice = Some(format!(
                    "Installed plugin '{}' v{} — ready immediately",
                    installed.manifest.name, installed.manifest.version
                ));
                info!(
                    id = %installed.manifest.id,
                    version = %installed.manifest.version,
                    "installed plugin package from preview"
                );
            }
            Err(err) => {
                self.status_notice = Some(format!("Plugin install failed: {err}"));
                warn!(error = %err, path = %path.display(), "plugin package install failed");
            }
        }
        cx.notify();
    }

    fn navigate_delta(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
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

        match &doc.body {
            PreviewBody::Image { .. } => {
                if let Some(img) = &self.cached_gpui_image {
                    cx.write_to_clipboard(ClipboardItem::new_image(img.as_ref()));
                    self.status_notice = Some("Image copied to clipboard".into());
                    cx.notify();
                }
            }
            PreviewBody::Text { content, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_string(content.clone()));
                self.status_notice = Some("Text copied to clipboard".into());
                cx.notify();
            }
            PreviewBody::Markdown { raw_markdown, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_string(raw_markdown.clone()));
                self.status_notice = Some("Markdown copied to clipboard".into());
                cx.notify();
            }
            PreviewBody::Hex { lines, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
                self.status_notice = Some("Hex dump copied to clipboard".into());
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
                    self.status_notice = Some("Table copied as TSV".into());
                    cx.notify();
                }
            }
            _ => {
                if let Some(path) = self.current_path() {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        path.to_string_lossy().into_owned(),
                    ));
                    self.status_notice = Some("File path copied".into());
                    cx.notify();
                }
            }
        }
    }

    fn adjust_zoom(&mut self, direction: isize, cx: &mut Context<Self>) {
        if !matches!(
            self.document.as_ref().map(|d| &d.body),
            Some(PreviewBody::Image { .. })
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
            && let Some(path) = self.current_path().cloned()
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
            let mut btn = Button::new(("sheet-tab", idx)).label(sheet.name.clone());
            if idx == self.active_sheet {
                btn = btn.primary();
            }
            btn = btn.on_click(cx.listener(move |this, _, _, cx| {
                this.active_sheet = idx;
                cx.notify();
            }));
            bar = bar.child(btn);
        }
        Some(bar.into_any_element())
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        if let Some(err) = &self.error_message {
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .p_6()
                .gap_2()
                .child(Label::new("Failed to preview file"))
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
                .child(Label::new("Glimpse"))
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("Select any file in File Explorer and press Space to preview."),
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
                cx,
            ),
            PreviewBody::Markdown {
                blocks, truncated, ..
            } => render_markdown_view(blocks, *truncated, &self.search_query, cx),
            PreviewBody::Archive {
                format,
                entries,
                total_entries,
                total_uncompressed,
                truncated,
                ..
            } => render_archive_view(
                format,
                entries,
                *total_entries,
                *total_uncompressed,
                *truncated,
                &self.search_query,
                cx,
            ),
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
                cx,
            ),
            PreviewBody::Folder {
                entries,
                file_count,
                dir_count,
                total_bytes,
                truncated,
            } => render_folder_view(
                entries,
                *file_count,
                *dir_count,
                *total_bytes,
                *truncated,
                &self.search_query,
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
                    .size_full()
                    .min_h(px(0.0))
                    .p_3()
                    .gap_2()
                    .child(
                        div()
                            .id("hex-scroll")
                            .flex_1()
                            .size_full()
                            .overflow_scroll()
                            .p_3()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .font_family(mono)
                            .text_xs()
                            .child(dump),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!(
                                "Hex inspection: {} of {}",
                                format_bytes(*inspected_bytes as u64),
                                format_bytes(*total_bytes)
                            )),
                    )
                    .into_any_element()
            }
            PreviewBody::PropertyCard { heading, summary } => {
                let border = cx.theme().border;
                let muted = cx.theme().muted_foreground;
                let mut card = div()
                    .flex()
                    .flex_col()
                    .w(px(520.0))
                    .p_6()
                    .gap_3()
                    .rounded_lg()
                    .border_1()
                    .border_color(border)
                    .bg(cx.theme().secondary)
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(heading.clone()),
                    );

                if let Some(s) = summary {
                    card = card.child(div().text_sm().text_color(muted).child(s.clone()));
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
                                .child(div().text_color(muted).child(item.label.clone()))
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
                                .label("Install Plugin")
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
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;

        let mut panel = div()
            .flex()
            .flex_col()
            .w(px(260.0))
            .flex_shrink_0()
            .h_full()
            .p_3()
            .gap_2()
            .bg(cx.theme().secondary)
            .border_l_1()
            .border_color(border)
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child("INSPECTOR (SPOTTER)"),
            );

        for item in &doc.properties {
            panel = panel.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0()
                    .py_1()
                    .border_b_1()
                    .border_color(border)
                    .child(div().text_xs().text_color(muted).child(item.label.clone()))
                    .child(div().text_xs().truncate().child(item.value.clone())),
            );
        }

        if let Some(path) = self.current_path() {
            panel = panel.child(
                div()
                    .flex()
                    .flex_col()
                    .py_1()
                    .child(div().text_xs().text_color(muted).child("Path"))
                    .child(div().text_xs().child(path.to_string_lossy().into_owned())),
            );
        }

        Some(panel.into_any_element())
    }
}

impl Render for GlimpseViewer {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self
            .document
            .as_ref()
            .map(|d| d.title.clone())
            .unwrap_or_else(|| "Glimpse".to_string());
        let subtitle = self
            .document
            .as_ref()
            .and_then(|d| d.subtitle.clone())
            .unwrap_or_default();
        let decoder_id = self
            .document
            .as_ref()
            .map(|d| d.decoder_id.clone())
            .unwrap_or_else(|| "idle".to_string());
        let plugin_count = self.plugin_snapshot().all().len();

        let is_image = matches!(
            self.document.as_ref().map(|d| &d.body),
            Some(PreviewBody::Image { .. })
        );
        let can_install_plugin = self
            .document
            .as_ref()
            .is_some_and(|d| d.actions.iter().any(|a| a.id == "install_plugin"));
        let open_path = self.current_path().cloned();
        let pin_label = if self.pinned { "Pinned" } else { "Pin" };
        let info_label = if self.show_spotter {
            "Hide Info"
        } else {
            "Info"
        };
        let zoom_label = self
            .zoom_percent
            .map(|p| format!("{p}%"))
            .unwrap_or_else(|| "Fit".to_string());

        let mut controls = div().flex().flex_row().items_center().gap_1();

        if self.paths.len() > 1 {
            controls = controls
                .child(Button::new("prev-file").label("<").on_click(cx.listener(
                    |this, _, window, cx| {
                        this.navigate_delta(-1, window, cx);
                    },
                )))
                .child(
                    div()
                        .px_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{}/{}", self.current_index + 1, self.paths.len())),
                )
                .child(Button::new("next-file").label(">").on_click(cx.listener(
                    |this, _, window, cx| {
                        this.navigate_delta(1, window, cx);
                    },
                )));
        }

        if is_image {
            controls = controls
                .child(
                    Button::new("zoom-out")
                        .label("-")
                        .on_click(cx.listener(|this, _, _, cx| this.adjust_zoom(-1, cx))),
                )
                .child(
                    Button::new("zoom-reset")
                        .label(zoom_label)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.zoom_percent = None;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("zoom-in")
                        .label("+")
                        .on_click(cx.listener(|this, _, _, cx| this.adjust_zoom(1, cx))),
                );
        } else if self.document.is_some() {
            controls = controls.child(Button::new("toggle-search").label("Find").on_click(
                cx.listener(|this, _, window, cx| {
                    this.on_toggle_search(&ToggleSearch, window, cx);
                }),
            ));
        }

        controls = controls
            .child(
                Button::new("copy-current")
                    .label("Copy")
                    .on_click(cx.listener(|this, _, _, cx| this.copy_current(cx))),
            )
            .child(
                Button::new("toggle-info")
                    .label(info_label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_spotter = !this.show_spotter;
                        cx.notify();
                    })),
            )
            .child(
                Button::new("toggle-pin")
                    .label(pin_label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pinned = !this.pinned;
                        cx.notify();
                    })),
            );

        if can_install_plugin {
            controls = controls.child(
                Button::new("install-plugin-bar")
                    .primary()
                    .label("Install Plugin")
                    .on_click(cx.listener(|this, _, _, cx| this.install_current_plugin(cx))),
            );
        } else {
            controls = controls.child(
                Button::new("open-default")
                    .primary()
                    .label("Open")
                    .on_click(move |_, _, _| {
                        if let Some(p) = &open_path {
                            let _ = native_platform().open_with_default(p);
                        }
                    }),
            );
        }

        controls = controls.child(Button::new("close-window").label("Close").on_click(
            cx.listener(|this, _, window, cx| {
                this.dismiss_or_hide(window, cx);
            }),
        ));

        let mut main_area = div()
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

        let footer_right = self.status_notice.clone().unwrap_or_else(|| {
            "Space/Esc: Close · ←/→: Switch · Enter: Open · Ctrl/Cmd+F: Find".into()
        });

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
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                // Top control bar
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px_4()
                    .py_2()
                    .gap_3()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(Label::new(title))
                            .child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(subtitle),
                            ),
                    )
                    .child(controls),
            );

        if self.show_search {
            root = root.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .px_4()
                    .py_2()
                    .gap_2()
                    .bg(cx.theme().secondary)
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(div().flex_1().child(Input::new(&self.search_input)))
                    .child(
                        Button::new("close-search")
                            .label("Done")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.on_dismiss(&Dismiss, window, cx);
                            })),
                    ),
            );
        }

        root.child(main_area).child(
            // Footer status bar
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .px_4()
                .py_1()
                .border_t_1()
                .border_color(cx.theme().border)
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(format!(
                    "Decoder: {decoder_id} · Preloader: {} · Plugins: {plugin_count}",
                    self.cache.len()
                ))
                .child(footer_right),
        )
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

    application().with_assets(assets::Assets).run(move |cx| {
        init(cx);
        bind_shortcuts(cx);

        let bounds = Bounds::centered(None, size(px(960.0), px(680.0)), cx);
        let paths = initial_paths.clone();
        let rx = ipc_rx_cell.borrow_mut().take();
        open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..Default::default()
            },
            cx,
            move |window, cx| cx.new(|cx| GlimpseViewer::new(paths, serve_mode, rx, window, cx)),
        )
        .expect("failed to open Glimpse preview window");
        if !serve_mode || !initial_paths.is_empty() {
            cx.activate(true);
        }
    });
}
