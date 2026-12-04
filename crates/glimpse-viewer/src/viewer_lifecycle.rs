use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use glimpse_core::{AppConfig, Locale, PreviewBody, PreviewCache};
use glimpse_ipc::DaemonCommand;
use glimpse_platform::{PlatformBridge, native_platform};
use gpui_kit::{
    base::TextSelection,
    component::{
        ActiveTheme,
        input::{InputEvent, InputState},
    },
    *,
};
use tracing::info;

use crate::{
    ipc_queue::{
        AsyncIpcQueue, AsyncWakeSignal, extract_raw_window_handle, resolve_navigation_list,
    },
    state::{
        ContainerTreeState, DocumentSurfaceState, GlimpseViewer, GoToLineState, PANE_ARCHIVE_TREE,
        PANE_FOLDER_TREE, PANE_INSPECTOR, PANE_MD_TOC, PANE_PDF_NAV, PRELOADER_WORKER_IDLE_SECS,
        PRIMARY_WORKER_IDLE_SECS, SearchState, SplitPreviewState, ViewerPreferences,
    },
    views::{
        SearchMatcher, SearchOptions,
        html_view::HtmlViewMode,
        pdf_view::{PDF_CARD_GAP_Y, PDF_VIEWPORT_PAD_Y, PdfNavTab, pdf_page_card_height},
    },
    webview::{NativeWebViewHost, WebViewTarget},
    worker_client::WorkerClient,
};

impl GlimpseViewer {
    pub fn new(
        initial_paths: Vec<PathBuf>,
        serve_mode: bool,
        hidden_mode: bool,
        initial_bounds: Bounds<Pixels>,
        ipc_queue: Option<Arc<AsyncIpcQueue>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let _ = glimpse_plugin::sync_bundled_plugins_default();
        let formatter_caps =
            glimpse_plugin::scan_formatter_capabilities(&glimpse_plugin::default_plugins_dir());
        let config = AppConfig::load();
        let locale = Locale::from_config_or_system(&config);
        let s = locale.strings();
        let worker = Arc::new(WorkerClient::new(PRIMARY_WORKER_IDLE_SECS));
        let preloader_worker = Arc::new(WorkerClient::new(PRELOADER_WORKER_IDLE_SECS));
        let cache = Arc::new(PreviewCache::new(config.preloader_capacity));
        let focus_handle = cx.focus_handle();
        let raw_hwnd = extract_raw_window_handle(window);
        let prefs = ViewerPreferences::default();
        let in_file_manager = native_platform().is_foreground_file_manager();
        let maintenance_wake = AsyncWakeSignal::new();

        let scale = window.scale_factor();
        let bx: f32 = initial_bounds.origin.x.into();
        let by: f32 = initial_bounds.origin.y.into();
        let bw: f32 = initial_bounds.size.width.into();
        let bh: f32 = initial_bounds.size.height.into();
        let initial_rect = Some((
            (bx * scale).round() as i32,
            (by * scale).round() as i32,
            (bw * scale).round() as i32,
            (bh * scale).round() as i32,
        ));

        #[cfg(target_os = "windows")]
        {
            // Always start hidden at alpha=0 with exact centered bounds; cold visible launches
            // reveal atomically right after Frame 1 presents (eliminating the Mica flash).
            native_platform().configure_floating_overlay_hidden(
                raw_hwnd,
                prefs.topmost,
                initial_rect,
            );
            // Synchronize GPUI's cached viewport_size immediately after Win32 SetWindowPos /
            // SWP_FRAMECHANGED so Frame 1 lays out to exact client bounds (zero right-edge clipping).
            window.bounds_changed(cx);
        }
        #[cfg(not(target_os = "windows"))]
        {
            if hidden_mode {
                native_platform().configure_floating_overlay_hidden(
                    raw_hwnd,
                    prefs.topmost,
                    initial_rect,
                );
                window.bounds_changed(cx);
            } else {
                native_platform().configure_floating_overlay(raw_hwnd, prefs.topmost);
            }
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
                    this.search.query = input.read(cx).value().to_string();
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

        let goto_line_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(s.goto_line_placeholder));
        let goto_line_sub = cx.subscribe_in(
            &goto_line_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_goto_line(window, cx);
                }
            },
        );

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
            formatter_caps,
            serve_mode,
            visible: !hidden_mode,
            in_file_manager,
            reveal_generation: 0,
            decode_generation: 0,
            preload_generation: Arc::new(AtomicU64::new(0)),
            remote_image_gen: Arc::new(AtomicU64::new(0)),
            pending_reveal_gen: None,
            pending_hide_gen: None,
            idle_since: if hidden_mode && !in_file_manager {
                Some(Instant::now())
            } else {
                None
            },
            idle_exit_secs: config.idle_exit_secs,
            last_scroll_activity: None,
            maintenance_wake: maintenance_wake.clone(),
            paths,
            current_index,
            document: None,
            loading_target: None,
            fast_preview_path: None,
            surface: DocumentSurfaceState::default(),
            split: SplitPreviewState::default(),
            container: ContainerTreeState::default(),
            search: SearchState {
                show: false,
                input: search_input,
                query: String::new(),
                options: SearchOptions::default(),
                matcher: SearchMatcher::default(),
                match_positions: Vec::new(),
                active_match: 0,
            },
            goto_line: GoToLineState {
                show: false,
                input: goto_line_input,
            },
            prefs,
            webview: NativeWebViewHost::new(),
            remote_img_tx,
            remote_img_rx,
            pane_widths,
            active_resize: None,
            inspector_scroll_handle: ScrollHandle::new(),
            registered_fonts: Default::default(),
            font_sample_input,
            font_custom_sample: String::new(),
            last_ime_composing_at: None,
            status_notice: None,
            error_info: None,
            error_scroll_handle: ScrollHandle::new(),
            _subscriptions: vec![search_sub, goto_line_sub, font_sub],
        };

        if !hidden_mode {
            if !viewer.paths.is_empty() {
                viewer.load_current(window, cx);
            }
            #[cfg(target_os = "windows")]
            {
                viewer.reveal_generation = 1;
                viewer.pending_reveal_gen = Some(1);
                native_platform()
                    .show_overlay_prepare_transparent(viewer.raw_hwnd, viewer.prefs.topmost);
                window.bounds_changed(cx);
                cx.notify();
            }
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

        // 2. Adaptive UI maintenance loop:
        //    - 16ms during active scrolling, WebView layout sync, or in-flight remote images
        //    - 50ms when stationary on virtualized text/PDF views (snaps back to 16ms on scroll delta)
        //    - 250ms on static visible views (Image, Font, Audio, Table, Hex, Folder, Archive)
        //    - 500ms while hidden ONLY when awaiting WebView idle reap or optional idle_exit_secs
        //    - PARKED INDEFINITELY (0 timers, 0% CPU) while hidden in resident standby!
        cx.spawn_in(window, async move |weak_self, cx| {
            let mut next_interval = if hidden_mode && config.idle_exit_secs == 0 {
                None
            } else {
                Some(Duration::from_millis(if hidden_mode { 500 } else { 50 }))
            };
            loop {
                if let Some(delay) = next_interval {
                    cx.background_executor().timer(delay).await;
                } else {
                    maintenance_wake.wait().await;
                }

                let tick = weak_self
                    .update_in(cx, |this, window, cx| {
                        this.poll_remote_images(cx);
                        this.sync_scroll_visuals(cx);
                        this.sync_native_webview(window, cx);
                        if this.webview.take_svg_zoom_dirty() {
                            cx.notify();
                        }
                        if this.webview.reap_if_idle(Duration::from_secs(60)) {
                            native_platform().trim_working_set();
                        }
                        let keep = this.check_idle_exit(cx);
                        (keep, this.maintenance_interval())
                    })
                    .unwrap_or((false, None));

                if !tick.0 {
                    break;
                }
                next_interval = tick.1;
            }
        })
        .detach();

        viewer
    }

    /// Computes the optimal UI maintenance timer cadence for the current view state so static
    /// views avoid wasteful 60Hz wakeups while hidden resident standby sleeps with 0 timers / 0% CPU.
    fn maintenance_interval(&self) -> Option<Duration> {
        if !self.visible {
            let needs_hidden_timer = self.webview.has_instance()
                || (self.serve_mode && self.idle_exit_secs > 0 && !self.prefs.pinned);
            return needs_hidden_timer.then_some(Duration::from_millis(500));
        }
        if self.surface.rich.pending_remote_images > 0
            || self.webview.is_visible()
            || self.webview.is_pending_reveal()
            || self.surface.image.use_webview_svg
        {
            return Some(Duration::from_millis(16));
        }
        let active_doc = self.active_doc();
        let needs_scroll_sync = active_doc.is_some_and(|doc| {
            self.active_source_text(doc).is_some()
                || matches!(doc.body, PreviewBody::Pdf { .. })
                || (matches!(doc.body, PreviewBody::Html { .. })
                    && self.surface.rich.html_mode == HtmlViewMode::WebView)
        });
        if needs_scroll_sync {
            let recently_scrolled = self
                .last_scroll_activity
                .is_some_and(|t| t.elapsed() < Duration::from_millis(450));
            Some(Duration::from_millis(if recently_scrolled {
                16
            } else {
                50
            }))
        } else {
            Some(Duration::from_millis(250))
        }
    }

    pub fn pane_width(&self, id: &'static str, default_w: f32) -> f32 {
        self.pane_widths.get(id).copied().unwrap_or(default_w)
    }

    pub fn sync_native_webview(&mut self, window: &Window, cx: &App) {
        if !self.visible || self.surface.lightbox.is_some() {
            if self.webview.is_visible() || self.webview.is_pending_reveal() {
                self.webview.hide();
            }
            return;
        }

        let (theme_bg_rgba, _) = crate::webview::hsla_to_bg_rgba_and_hex(cx.theme().background);

        // 1. Lossless vector SVG interactive browser stage (all standalone `.svg` previews)
        if self.surface.image.use_webview_svg
            && matches!(
                self.active_doc().map(|d| &d.body),
                Some(PreviewBody::Image { .. })
            )
        {
            if let (Some(bounds), Some(html)) = (
                self.surface.image.stage.bounds.get(),
                self.surface.image.webview_svg_html.as_ref(),
            ) {
                let target = WebViewTarget::SvgHtml(html.clone());
                let bg_rgba = if self.prefs.image_checkerboard {
                    crate::webview::CHECKERBOARD_BG_RGBA
                } else {
                    theme_bg_rgba
                };
                self.webview.sync(window, Some(&target), bounds, bg_rgba);
            }
            return;
        }

        // 2. HTML / MHTML / .url WebView mode
        let should_show_html = self.surface.rich.html_mode == HtmlViewMode::WebView
            && matches!(
                self.active_doc().map(|d| &d.body),
                Some(PreviewBody::Html { .. })
            );

        if !should_show_html {
            if self.webview.is_visible() || self.webview.is_pending_reveal() {
                self.webview.hide();
            }
            return;
        }

        let Some(bounds) = self.surface.rich.webview_bounds.get() else {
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

        self.webview
            .sync(window, target.as_ref(), bounds, theme_bg_rgba);
    }

    pub fn handle_daemon_command(
        &mut self,
        cmd: DaemonCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match cmd {
            DaemonCommand::Preview {
                paths,
                only_if_visible,
                ..
            } => {
                if only_if_visible && !self.visible {
                    return true;
                }
                if !paths.is_empty() {
                    self.show_paths(paths, window, cx);
                }
                true
            }
            DaemonCommand::Toggle { paths, .. } => {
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
                    self.show_paths(paths, window, cx);
                }
                true
            }
            DaemonCommand::Close => {
                if !self.prefs.pinned
                    && !self.search.show
                    && !self.goto_line.show
                    && !self.is_any_text_input_focused(window, cx)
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
                self.prefs.pinned = !self.prefs.pinned;
                cx.notify();
                true
            }
            DaemonCommand::OpenDefault => {
                if self.visible
                    && let Some(path) = self.active_display_path()
                {
                    let _ = native_platform().open_with_default(&path);
                    if !self.prefs.pinned {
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
                self.search.input.update(cx, |input, cx| {
                    input.set_placeholder(s.search_placeholder, window, cx);
                });
                self.goto_line.input.update(cx, |input, cx| {
                    input.set_placeholder(s.goto_line_placeholder, window, cx);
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
                if !self.visible && !self.prefs.pinned {
                    if in_file_manager {
                        self.idle_since = None;
                    } else if self.idle_since.is_none() {
                        self.idle_since = Some(Instant::now());
                        if self.idle_exit_secs > 0 {
                            self.maintenance_wake.notify();
                        }
                    }
                }
                true
            }
            DaemonCommand::Quit => {
                self.worker.shutdown();
                self.preloader_worker.shutdown();
                self.webview.destroy();
                self.clear_split_preview();
                self.maintenance_wake.notify();
                cx.quit();
                false
            }
        }
    }

    pub fn check_idle_exit(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.serve_mode || self.visible || self.prefs.pinned || self.idle_exit_secs == 0 {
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

    pub fn show_paths(
        &mut self,
        incoming_paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_hidden = !self.visible;
        if was_hidden {
            self.formatter_caps =
                glimpse_plugin::scan_formatter_capabilities(&glimpse_plugin::default_plugins_dir());
        }
        self.reveal_generation = self.reveal_generation.wrapping_add(1);
        let reveal_gen = self.reveal_generation;
        self.pending_hide_gen = None;

        self.webview.hide();
        self.clear_split_preview();
        let (paths, current_index) = resolve_navigation_list(incoming_paths);
        self.paths = paths;
        self.current_index = current_index;
        self.visible = true;
        self.idle_since = None;
        self.search.show = false;
        self.search.query.clear();
        self.search.matcher = SearchMatcher::default();
        self.search.match_positions.clear();
        self.search.active_match = 0;
        self.search
            .input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.goto_line.show = false;
        self.goto_line
            .input
            .update(cx, |input, cx| input.set_value("", window, cx));

        self.load_current(window, cx);
        self.maintenance_wake.notify();

        if was_hidden {
            // Show window at alpha=0 first; `Render::render` arms a single post-present reveal
            // callback so frame 1 of the new document is guaranteed drawn before alpha=255.
            self.pending_reveal_gen = Some(reveal_gen);
            native_platform().show_overlay_prepare_transparent(self.raw_hwnd, self.prefs.topmost);
            window.bounds_changed(cx);
            #[cfg(target_os = "macos")]
            cx.activate(true);
            cx.notify();
        } else {
            self.pending_reveal_gen = None;
            native_platform().set_overlay_topmost(self.raw_hwnd, self.prefs.topmost);
            cx.notify();
        }
    }

    pub fn dismiss_or_hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reveal_generation = self.reveal_generation.wrapping_add(1);
        self.decode_generation = self.decode_generation.wrapping_add(1);
        self.preload_generation.fetch_add(1, Ordering::Relaxed);
        self.remote_image_gen.fetch_add(1, Ordering::Relaxed);
        let reveal_gen = self.reveal_generation;
        self.pending_reveal_gen = None;

        self.webview.hide();
        self.loading_target = None;
        self.fast_preview_path = None;
        self.clear_split_preview();
        self.container = ContainerTreeState::default();
        self.cache.clear();
        self.release_surface_images(window, cx);
        self.surface = DocumentSurfaceState::default();
        self.paths = Vec::new();
        self.current_index = 0;
        self.search.show = false;
        self.search.query = String::new();
        self.search.match_positions = Vec::new();
        self.search.active_match = 0;
        self.goto_line.show = false;
        self.goto_line
            .input
            .update(cx, |input, cx| input.set_value("", window, cx));
        crate::crash_guard::clear_pending_ui_error();
        crate::crash_guard::set_active_preview_target(None);
        TextSelection::clear(window, cx);

        if self.serve_mode {
            self.document = None;
            self.error_info = None;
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
            if self.webview.has_instance() || self.idle_exit_secs > 0 {
                self.maintenance_wake.notify();
            }
            cx.notify();
        } else {
            self.worker.shutdown();
            self.preloader_worker.shutdown();
            self.webview.destroy();
            self.maintenance_wake.notify();
            cx.quit();
        }
    }

    pub fn clear_split_preview(&mut self) {
        self.split.decode_generation = self.split.decode_generation.wrapping_add(1);
        self.webview.hide();
        self.surface.lightbox = None;
        self.split.doc = None;
        self.split.selected_file = None;
        self.split.selected_archive_entry = None;
        if let Some(tmp) = self.split.temp_file.take() {
            let _ = fs::remove_file(tmp);
        }
    }

    pub fn close_split_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.split.doc.is_none() {
            return;
        }
        self.clear_split_preview();
        self.split.show_tree_sidebar = true;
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

    /// Synchronizes virtualized text window, Code Minimap slider, and PDF proportional thumbnail
    /// viewport frame whenever the user scrolls, resizes, or drags a native scrollbar.
    pub fn sync_scroll_visuals(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        let Some(doc) = self.active_doc().cloned() else {
            return;
        };

        if self.active_source_text(&doc).is_some() {
            let cur_x: f32 = (-self.surface.text.scroll_handle.offset().x).into();
            let max_x: f32 = self.surface.text.scroll_handle.max_offset().x.into();
            let cur_y: f32 = (-self.surface.text.scroll_handle.offset().y).into();
            let max_y: f32 = self.surface.text.scroll_handle.max_offset().y.into();
            let bounds = self.surface.text.scroll_handle.bounds();
            let vp_h: f32 = bounds.size.height.into();
            let vp_w: f32 = bounds.size.width.into();
            if (cur_x - self.surface.text.last_scroll_x).abs() > 0.5
                || (max_x - self.surface.text.last_max_scroll_x).abs() > 0.5
                || (cur_y - self.surface.text.last_scroll_y).abs() > 0.5
                || (max_y - self.surface.text.last_max_scroll_y).abs() > 0.5
                || (vp_h - self.surface.text.last_viewport_h).abs() > 0.5
                || (vp_w - self.surface.text.last_viewport_w).abs() > 0.5
            {
                self.surface.text.last_scroll_x = cur_x;
                self.surface.text.last_max_scroll_x = max_x;
                self.surface.text.last_scroll_y = cur_y;
                self.surface.text.last_max_scroll_y = max_y;
                self.surface.text.last_viewport_h = vp_h;
                self.surface.text.last_viewport_w = vp_w;
                self.last_scroll_activity = Some(Instant::now());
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

        let scroll_y: f32 = (-self.surface.pdf.scroll_handle.offset().y).into();
        let nav_scroll_y: f32 = (-self.surface.pdf.nav_scroll_handle.offset().y).into();
        let scroll_moved = (scroll_y - self.surface.pdf.last_scroll_y).abs() > 0.5;
        let nav_moved = (nav_scroll_y - self.surface.pdf.last_nav_scroll_y).abs() > 0.5;
        if !scroll_moved && !nav_moved {
            return;
        }
        self.surface.pdf.last_scroll_y = scroll_y;
        self.surface.pdf.last_nav_scroll_y = nav_scroll_y;
        self.last_scroll_activity = Some(Instant::now());

        if scroll_moved
            && pages.len() > 1
            && !self
                .surface
                .pdf
                .programmatic_scroll_until
                .is_some_and(|until| Instant::now() < until)
        {
            let vp_h: f32 = self.surface.pdf.scroll_handle.bounds().size.height.into();
            let anchor_y = scroll_y.max(0.0) + (vp_h * 0.35).max(80.0);

            let mut cursor_y = PDF_VIEWPORT_PAD_Y;
            let mut detected = pages.len().saturating_sub(1);
            for (idx, meta) in pages.iter().enumerate() {
                let card_h = pdf_page_card_height(meta, self.surface.pdf.zoom_percent);
                let card_bottom = cursor_y + card_h;
                if anchor_y <= card_bottom + PDF_CARD_GAP_Y * 0.5 {
                    detected = idx;
                    break;
                }
                cursor_y = card_bottom + PDF_CARD_GAP_Y;
            }

            if detected != self.surface.pdf.active_page {
                self.surface.pdf.active_page = detected;
                if self.surface.pdf.show_nav && self.surface.pdf.nav_tab == PdfNavTab::Thumbnails {
                    self.surface.pdf.nav_scroll_handle.scroll_to_item(detected);
                }
            }
        }

        cx.notify();
    }
}
