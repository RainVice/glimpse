use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use glimpse_core::{
    AppConfig, Locale, PluginPrefsStore, PreviewCache, ThemePreference, WebFrameSource,
};
use glimpse_ipc::{DaemonCommand, daemon_endpoint, send_message};
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_ui::*;
use tracing::info;

use crate::{
    ipc_queue::{
        AsyncIpcQueue, AsyncWakeSignal, extract_raw_window_handle, resolve_navigation_list,
    },
    native_surface::NativeSurfaceHost,
    state::{
        GlimpseViewer, GoToLineState, PANE_INSPECTOR, REVEAL_GRACE_MS, SearchState,
        ViewSurfaceState, ViewerPreferences, WORKER_RECYCLE_THRESHOLD_BYTES,
    },
    ui_runtime::{SearchMatcher, SearchOptions},
    webview::{
        CHECKERBOARD_BG_DARK_RGBA, CHECKERBOARD_BG_RGBA, NativeWebViewHost, WebViewTarget,
        hsla_to_bg_rgba_and_hex,
    },
    worker_client::WorkerClient,
};

const WEBVIEW_IDLE_REAP_SECS: u64 = 60;
const WORKER_IDLE_REAP_SECS: u64 = 30;
const DELAYED_TRIM_SECS: u64 = 30;

pub(crate) fn resolve_theme_mode(pref: ThemePreference, appearance: WindowAppearance) -> ThemeMode {
    ThemeMode::from_preference(pref, appearance)
}

fn notify_daemon_viewer_visibility(visible: bool) {
    std::thread::spawn(move || {
        let _ = send_message(
            &daemon_endpoint(),
            &DaemonCommand::ViewerVisibilityChanged { visible },
        );
    });
}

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
        let config = AppConfig::load();
        let locale = Locale::from_config_or_system(&config);
        let theme_pref = config.theme;
        let hotkeys = config.hotkeys.clone();
        let plugin_prefs = PluginPrefsStore::load();
        let resolved_mode = resolve_theme_mode(theme_pref, window.appearance());
        Theme::apply_config(&config, window.appearance(), cx);
        let dark_mode = resolved_mode.is_dark();

        let s = locale.strings();
        let worker = Arc::new(WorkerClient::new());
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
            native_platform().configure_floating_overlay_hidden(
                raw_hwnd,
                prefs.topmost,
                initial_rect,
            );
            native_platform().set_overlay_dark_mode(raw_hwnd, dark_mode);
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
            native_platform().set_overlay_dark_mode(raw_hwnd, dark_mode);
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

        let appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            if this.theme_pref == ThemePreference::System {
                let mode = resolve_theme_mode(ThemePreference::System, window.appearance());
                if this.dark_mode != mode.is_dark() {
                    this.apply_theme_mode(mode, window, cx, true);
                }
            }
        });

        let bounds_sub = cx.observe_window_bounds(window, |this, _, _| {
            if this.visible {
                this.mark_scroll_activity();
            }
        });

        let (remote_img_tx, remote_img_rx) = mpsc::channel();
        let (hl_tx, hl_rx) = mpsc::channel();
        let (paths, current_index) = resolve_navigation_list(initial_paths);

        let mut pane_widths = HashMap::new();
        pane_widths.insert(PANE_INSPECTOR.to_string(), 260.0);

        let mut viewer = Self {
            focus_handle,
            raw_hwnd,
            locale,
            theme_pref,
            dark_mode,
            hotkeys,
            plugin_prefs,
            worker,
            cache,
            serve_mode,
            visible: !hidden_mode,
            in_file_manager,
            reveal_generation: 0,
            decode_generation: 0,
            decode_gen_atomic: Arc::new(AtomicU64::new(0)),
            last_nav_at: None,
            preload_generation: Arc::new(AtomicU64::new(0)),
            remote_image_gen: Arc::new(AtomicU64::new(0)),
            pending_reveal_gen: None,
            uncloak_pending_gen: None,
            reveal_window_shown: !hidden_mode && !cfg!(target_os = "windows"),
            idle_since: if hidden_mode && !in_file_manager {
                Some(Instant::now())
            } else {
                None
            },
            idle_exit_secs: config.idle_exit_secs,
            pending_delayed_trim_at: hidden_mode
                .then(|| Instant::now() + Duration::from_secs(DELAYED_TRIM_SECS)),
            last_scroll_activity: None,
            maintenance_wake: maintenance_wake.clone(),
            paths,
            current_index,
            view: None,
            loading_target: None,
            surface: ViewSurfaceState::default(),
            embedded_stack: Vec::new(),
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
            webview: NativeWebViewHost::new(maintenance_wake.clone()),
            native_surface: NativeSurfaceHost::new(),
            remote_img_tx,
            remote_img_rx,
            hl_tx,
            hl_rx,
            pane_widths,
            active_resize: None,
            active_slider: None,
            inspector_scroll_handle: ScrollHandle::new(),
            registered_fonts: Default::default(),
            last_ime_composing_at: None,
            status_notice: None,
            error_info: None,
            error_scroll_handle: ScrollHandle::new(),
            _subscriptions: vec![search_sub, goto_line_sub, appearance_sub, bounds_sub],
        };

        // Prewarm the `glimpse-worker` in the background so plugin manifests are already parsed in
        // memory before the first Spacebar trigger, then wake maintenance to arm idle reaping.
        if serve_mode || hidden_mode {
            viewer.prewarm_worker_async(cx);
        }

        let queue = ipc_queue.unwrap_or_else(AsyncIpcQueue::new);
        let esc_queue = Arc::clone(&queue);
        native_platform().set_overlay_escape_watcher(
            raw_hwnd,
            !hidden_mode,
            Some(Arc::new(move || {
                esc_queue.push(DaemonCommand::Close);
            })),
        );

        if !hidden_mode {
            viewer.reveal_generation = 1;
            if !viewer.paths.is_empty() {
                viewer.load_current(false, window, cx);
            }
            viewer.begin_cloaked_reveal(window, cx);
            notify_daemon_viewer_visibility(true);
        }

        // 1. Zero-latency IPC & Escape command receiver: wakes GPUI in <0.1ms with 0% idle CPU.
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

        // 2. Event-driven UI maintenance loop:
        //    - Wakes immediately via `maintenance_wake` on IPC, async image/highlight completion,
        //      WebView ready/emit events, scroll/wheel input, or window resize.
        //    - Uses exact timers ONLY while animations, active scrolling (<450ms), pending
        //      WebView/NativeSurface mount, NativeSurface playback polling, delayed hidden trim,
        //      or deferred worker/WebView reap & idle-exit are scheduled.
        //    - PARKS COMPLETELY (0 timers, 0.0% CPU) when hidden in standby OR on static visible views!
        cx.spawn_in(window, async move |weak_self, cx| {
            let mut next_interval = Some(if hidden_mode {
                Duration::from_secs(DELAYED_TRIM_SECS)
            } else {
                Duration::from_millis(16)
            });
            loop {
                if let Some(delay) = next_interval {
                    maintenance_wake
                        .wait_or(cx.background_executor().timer(delay))
                        .await;
                } else {
                    maintenance_wake.wait().await;
                }

                let tick = weak_self
                    .update_in(cx, |this, window, cx| {
                        this.poll_background_results(cx);
                        this.tick_animated_rasters(cx);
                        this.sync_scroll_visuals(cx);
                        this.sync_native_surface(window, cx);
                        this.sync_native_webview(window, cx);
                        this.poll_webview_events(window, cx);
                        if !this.visible && !this.in_file_manager {
                            if this
                                .pending_delayed_trim_at
                                .is_some_and(|at| Instant::now() >= at)
                            {
                                this.pending_delayed_trim_at = None;
                                this.cache.clear();
                                native_platform().trim_working_set();
                            }
                            if this
                                .worker
                                .reap_if_idle(Duration::from_secs(WORKER_IDLE_REAP_SECS))
                            {
                                native_platform().trim_working_set();
                            }
                        }
                        if this
                            .webview
                            .reap_if_idle(Duration::from_secs(WEBVIEW_IDLE_REAP_SECS))
                        {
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

    pub fn mark_scroll_activity(&mut self) {
        self.last_scroll_activity = Some(Instant::now());
        self.maintenance_wake.notify();
    }

    pub fn has_virtual_scroll(&self) -> bool {
        !self.surface.virtual_texts.is_empty()
            || !self.surface.scroll_handles.is_empty()
            || self.embedded_stack.iter().any(|e| {
                !e.surface.virtual_texts.is_empty() || !e.surface.scroll_handles.is_empty()
            })
    }

    /// Shows/raises the OS overlay while cloaked (`DWMWA_CLOAK = 1` on Windows) so Frame 1 renders
    /// invisibly before `reveal_overlay` uncloaks it atomically with zero flash.
    pub fn begin_cloaked_reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reveal_window_shown {
            return;
        }
        let reveal_gen = self.reveal_generation;
        self.reveal_window_shown = true;
        self.pending_reveal_gen = Some(reveal_gen);
        self.uncloak_pending_gen = Some(reveal_gen);
        native_platform().show_overlay_prepare_cloaked(self.raw_hwnd, self.prefs.topmost);
        // Defer `bounds_changed` until after this `GlimpseViewer` update unwinds so our
        // `observe_window_bounds` subscription never borrows `GlimpseViewer` re-entrantly.
        window.defer(cx, |window, cx| {
            window.bounds_changed(cx);
        });
        #[cfg(target_os = "macos")]
        cx.activate(true);
        #[cfg(target_os = "windows")]
        cx.spawn_in(window, async move |weak_self, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(crate::state::UNCLOAK_FAILSAFE_MS))
                .await;
            let _ = weak_self.update(cx, |this, _| {
                this.finish_pending_uncloak(reveal_gen);
            });
        })
        .detach();
        cx.notify();
    }

    /// Idempotently uncloaks the OS overlay once Frame 1 has presented (or when the 120ms safety
    /// failsafe fires), ensuring the preview window can never remain stuck cloaked.
    pub fn finish_pending_uncloak(&mut self, reveal_gen: u64) {
        if self.visible
            && self.reveal_generation == reveal_gen
            && self.uncloak_pending_gen == Some(reveal_gen)
        {
            self.uncloak_pending_gen = None;
            native_platform().reveal_overlay(self.raw_hwnd);
        }
    }

    /// Immediately reveals the overlay if we were waiting inside the 80ms pre-reveal grace window.
    pub fn ensure_cloaked_reveal_started(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.visible && !self.reveal_window_shown {
            self.begin_cloaked_reveal(window, cx);
        }
    }

    fn tick_animated_rasters(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        let now = Instant::now();
        let mut advanced = false;
        if let Some(lb) = &mut self.surface.lightbox
            && let crate::state::LightboxMedia::Animated { anim, .. } = &mut lb.media
            && anim.advance(now)
        {
            advanced = true;
        }
        for anim in self.surface.animated_rasters.values_mut() {
            if anim.advance(now) {
                advanced = true;
            }
        }
        for emb in &mut self.embedded_stack {
            for anim in emb.surface.animated_rasters.values_mut() {
                if anim.advance(now) {
                    advanced = true;
                }
            }
        }
        if advanced {
            cx.notify();
        }
    }

    fn next_animation_wait(&self) -> Option<Duration> {
        let now = Instant::now();
        let mut min_wait: Option<Duration> = None;
        if let Some(lb) = &self.surface.lightbox
            && let crate::state::LightboxMedia::Animated { anim, .. } = &lb.media
        {
            let w = anim.time_until_next_frame(now);
            min_wait = Some(w);
        }
        for anim in self.surface.animated_rasters.values() {
            let w = anim.time_until_next_frame(now);
            min_wait = Some(min_wait.map_or(w, |cur| cur.min(w)));
        }
        for emb in &self.embedded_stack {
            for anim in emb.surface.animated_rasters.values() {
                let w = anim.time_until_next_frame(now);
                min_wait = Some(min_wait.map_or(w, |cur| cur.min(w)));
            }
        }
        min_wait
    }

    fn prewarm_worker_async(&self, cx: &Context<Self>) {
        let worker = Arc::clone(&self.worker);
        let wake = Arc::clone(&self.maintenance_wake);
        cx.background_executor()
            .spawn(async move {
                worker.prewarm();
                wake.notify();
            })
            .detach();
    }

    fn schedule_delayed_trim(&mut self) {
        self.pending_delayed_trim_at =
            Some(Instant::now() + Duration::from_secs(DELAYED_TRIM_SECS));
        self.maintenance_wake.notify();
    }

    fn maintenance_interval(&self) -> Option<Duration> {
        let reap_wait = self
            .webview
            .reap_remaining(Duration::from_secs(WEBVIEW_IDLE_REAP_SECS))
            .map(|d| d.max(Duration::from_millis(50)));

        if !self.visible {
            let mut min_wait = reap_wait;
            let mut request = |d: Duration| {
                min_wait = Some(min_wait.map_or(d, |cur| cur.min(d)));
            };
            if !self.in_file_manager {
                if let Some(at) = self.pending_delayed_trim_at {
                    let rem = at.saturating_duration_since(Instant::now());
                    request(rem.max(Duration::from_millis(50)));
                }
                if let Some(worker_wait) = self
                    .worker
                    .reap_remaining(Duration::from_secs(WORKER_IDLE_REAP_SECS))
                {
                    request(worker_wait.max(Duration::from_millis(50)));
                }
                if self.serve_mode && self.idle_exit_secs > 0 && !self.prefs.pinned {
                    let limit = Duration::from_secs(self.idle_exit_secs);
                    let rem = self
                        .idle_since
                        .map_or(limit, |since| limit.saturating_sub(since.elapsed()));
                    request(rem.max(Duration::from_millis(250)));
                }
            }
            return min_wait;
        }

        let mut min_wait = self.next_animation_wait();
        let mut request = |d: Duration| {
            min_wait = Some(min_wait.map_or(d, |cur| cur.min(d)));
        };

        if let Some(rw) = reap_wait {
            request(rw);
        }

        let webframe_needs_mount =
            self.active_surface().active_webframe.is_some() && !self.webview.is_visible();
        let has_pending_surface = self
            .active_surface()
            .active_native_surface
            .as_ref()
            .is_some_and(|s| {
                !self.native_surface.is_failed(&s.id) && !self.native_surface.has_live_surface()
            });

        if webframe_needs_mount || self.webview.is_pending_reveal() || has_pending_surface {
            request(Duration::from_millis(16));
        }

        if let Some(surface_poll) = self.native_surface.poll_interval() {
            request(surface_poll.min(Duration::from_millis(100)));
        }

        if self.has_virtual_scroll()
            && self
                .last_scroll_activity
                .is_some_and(|t| t.elapsed() < Duration::from_millis(450))
        {
            request(Duration::from_millis(16));
        }

        min_wait
    }

    pub fn pane_width(&self, id: &str, default_w: f32) -> f32 {
        self.pane_widths.get(id).copied().unwrap_or(default_w)
    }

    /// Synchronizes the generic `UiNode::NativeSurface` child container & polls live `SurfaceBinding`
    /// state snapshots. Zero codec/player logic; auto-dispatches `on_fail` or mounts declarative `fallback`.
    pub fn sync_native_surface(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.visible || self.surface.lightbox.is_some() || self.surface.table_modal.is_some() {
            if self.native_surface.has_live_surface() {
                self.native_surface.destroy_all();
            }
            return;
        }

        let target = self.active_target();
        let active_surf = self.surface_for(target);
        let spec = active_surf.active_native_surface.clone();
        let bounds = active_surf.surface_bounds.get();

        if let Some(err_msg) =
            self.native_surface
                .sync(self.raw_hwnd, window, spec.as_ref(), bounds)
        {
            if let Some(failed_spec) = spec.as_ref() {
                if let Some(on_fail) = failed_spec.on_fail.clone() {
                    self.dispatch_event(on_fail.with_value(&err_msg), target, window, cx);
                } else {
                    self.activate_surface_fallback(target, &failed_spec.id);
                }
            }
            cx.notify();
            return;
        }

        if let Some((surf_id, snap)) = self.native_surface.poll_state(false)
            && let Some(sf) = self.surface_mut_for(target)
        {
            let changed = sf.surface_states.get(&surf_id) != Some(&snap);
            if changed {
                sf.surface_states.insert(surf_id, snap);
                cx.notify();
            }
        }
    }

    /// Synchronizes the optional on-demand child WebView strictly when the active surface contains
    /// a `UiNode::WebFrame`. Uses `hide_soft()` on mode switches/modals so returning to WebView
    /// for the same file is instantaneous (<1 ms, zero reload stall).
    pub fn sync_native_webview(&mut self, window: &Window, cx: &App) {
        if !self.visible {
            if self.webview.is_visible() || self.webview.is_pending_reveal() {
                self.webview.hide_and_clear();
            }
            return;
        }

        if self.surface.lightbox.is_some() || self.surface.table_modal.is_some() {
            if self.webview.is_visible() || self.webview.is_pending_reveal() {
                self.webview.hide_soft();
            }
            return;
        }

        let active_surf = self.active_surface();
        let Some(frame) = active_surf.active_webframe.clone() else {
            if self.webview.is_visible() || self.webview.is_pending_reveal() {
                self.webview.hide_soft();
            }
            return;
        };

        let Some(bounds) = active_surf.webview_bounds.get() else {
            return;
        };

        let (theme_bg_rgba, _) = hsla_to_bg_rgba_and_hex(cx.theme().background);
        let bg_rgba = if frame.checkerboard_bg {
            if self.dark_mode {
                CHECKERBOARD_BG_DARK_RGBA
            } else {
                CHECKERBOARD_BG_RGBA
            }
        } else {
            theme_bg_rgba
        };

        let target = match frame.source {
            WebFrameSource::Url { url } => WebViewTarget::Url(url),
            WebFrameSource::LocalFile { path } => WebViewTarget::LocalFile(path),
            WebFrameSource::Html { html } => WebViewTarget::Html {
                html,
                wait_ipc_ready: frame.wait_ipc_ready,
            },
        };

        let active_path = self.active_display_path();
        self.webview.sync(
            window,
            Some(&target),
            active_path.as_deref(),
            bounds,
            bg_rgba,
        );
    }

    pub fn apply_theme_mode(
        &mut self,
        mode: ThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
        reload_views: bool,
    ) {
        self.dark_mode = mode.is_dark();
        Theme::set_mode(mode, cx);
        native_platform().set_overlay_dark_mode(self.raw_hwnd, self.dark_mode);
        self.cache.clear();
        for vt in self.surface.virtual_texts.values_mut() {
            vt.viewport_hl_cache.clear();
            vt.viewport_hl_inflight.clear();
        }
        for emb in &mut self.embedded_stack {
            for vt in emb.surface.virtual_texts.values_mut() {
                vt.viewport_hl_cache.clear();
                vt.viewport_hl_inflight.clear();
            }
        }
        if reload_views && self.visible {
            self.reload_active_views_for_context(window, cx);
        }
        cx.notify();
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
                respect_pin,
                ..
            } => {
                if only_if_visible && !self.visible {
                    return true;
                }
                if respect_pin && self.prefs.pinned && self.visible {
                    return true;
                }
                if !paths.is_empty() {
                    self.show_paths(paths, only_if_visible, window, cx);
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
                    self.show_paths(paths, false, window, cx);
                }
                true
            }
            DaemonCommand::Close => {
                if self.visible
                    && !self.prefs.pinned
                    && !self.search.show
                    && !self.goto_line.show
                    && !self.is_any_text_input_focused(window, cx)
                {
                    self.dismiss_or_hide(window, cx);
                }
                true
            }
            DaemonCommand::ToggleFullscreen => {
                if self.visible {
                    window.toggle_fullscreen();
                    cx.notify();
                }
                true
            }
            DaemonCommand::TogglePin => {
                self.prefs.pinned = !self.prefs.pinned;
                if self.visible {
                    cx.notify();
                }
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
                self.cache.clear();
                self.status_notice = Some(format!(
                    "{} {}",
                    s.toast_language_switched,
                    self.locale.native_name()
                ));
                if self.visible {
                    self.reload_active_views_for_context(window, cx);
                    cx.notify();
                }
                true
            }
            DaemonCommand::SetTheme { mode } => {
                self.theme_pref = mode;
                let resolved = resolve_theme_mode(mode, window.appearance());
                let mode_changed = self.dark_mode != resolved.is_dark();
                let s = self.locale.strings();
                let label = match mode {
                    ThemePreference::System => s.tray_theme_system,
                    ThemePreference::Light => s.tray_theme_light,
                    ThemePreference::Dark => s.tray_theme_dark,
                    ThemePreference::Gray => s.tray_theme_gray,
                };
                self.apply_theme_mode(resolved, window, cx, mode_changed);
                self.status_notice = Some(format!("{} {}", s.toast_theme_switched, label));
                if self.visible {
                    cx.notify();
                }
                true
            }
            DaemonCommand::ReloadConfig => {
                let cfg = AppConfig::load();
                self.hotkeys = cfg.hotkeys.clone();
                self.plugin_prefs = PluginPrefsStore::load();
                self.idle_exit_secs = cfg.idle_exit_secs;
                crate::apply_viewer_hotkeys(cx, &self.hotkeys);

                let next_locale = Locale::from_config_or_system(&cfg);
                let locale_changed = next_locale != self.locale;
                if locale_changed {
                    self.locale = next_locale;
                    let s = self.locale.strings();
                    self.search.input.update(cx, |input, cx| {
                        input.set_placeholder(s.search_placeholder, window, cx);
                    });
                    self.goto_line.input.update(cx, |input, cx| {
                        input.set_placeholder(s.goto_line_placeholder, window, cx);
                    });
                }

                let next_theme = cfg.theme;
                let resolved = resolve_theme_mode(next_theme, window.appearance());
                let mode_changed = self.dark_mode != resolved.is_dark();
                self.theme_pref = next_theme;
                Theme::apply_config(&cfg, window.appearance(), cx);
                if mode_changed {
                    self.apply_theme_mode(resolved, window, cx, true);
                } else if locale_changed {
                    self.cache.clear();
                    if self.visible {
                        self.reload_active_views_for_context(window, cx);
                    }
                }
                if self.visible {
                    cx.notify();
                } else if !self.prefs.pinned {
                    if self.idle_exit_secs == 0 {
                        self.idle_since = None;
                    } else if !self.in_file_manager && self.idle_since.is_none() {
                        self.idle_since = Some(Instant::now());
                    }
                    self.maintenance_wake.notify();
                }
                true
            }
            DaemonCommand::SetForegroundContext { in_file_manager } => {
                self.in_file_manager = in_file_manager;
                if !self.visible && !self.prefs.pinned {
                    if in_file_manager {
                        self.idle_since = None;
                        self.pending_delayed_trim_at = None;
                        // Re-prewarm the worker if it was reaped during prolonged idle so
                        // Spacebar previews stay instant once the user returns to File Explorer.
                        self.prewarm_worker_async(cx);
                    } else {
                        // Schedule a deferred trim + cache release once the user stays away from
                        // the file manager for `DELAYED_TRIM_SECS` (30s) so quick Alt-Tabs never
                        // trigger page-fault stalls when reopening.
                        if self.idle_since.is_none() {
                            self.idle_since = Some(Instant::now());
                        }
                        self.schedule_delayed_trim();
                    }
                }
                true
            }
            DaemonCommand::ReleaseWorkers => {
                self.native_surface.destroy_all();
                self.worker.shutdown();
                self.cache.clear();
                true
            }
            DaemonCommand::ReloadPlugins => {
                self.native_surface.destroy_all();
                self.worker.shutdown();
                self.worker.refresh_registry();
                self.plugin_prefs = PluginPrefsStore::load();
                self.cache.clear();
                if self.visible {
                    self.reload_active_views_for_context(window, cx);
                } else {
                    self.prewarm_worker_async(cx);
                }
                true
            }
            DaemonCommand::OpenPluginManager { .. } => {
                if self.visible {
                    self.dismiss_or_hide(window, cx);
                }
                true
            }
            DaemonCommand::RefreshUpdates
            | DaemonCommand::Notify { .. }
            | DaemonCommand::ViewerVisibilityChanged { .. } => true,
            DaemonCommand::Quit => {
                native_platform().set_overlay_escape_watcher(self.raw_hwnd, false, None);
                self.native_surface.destroy_all();
                self.worker.shutdown();
                self.webview.destroy();
                self.truncate_embedded_stack(0, Some(window), cx);
                notify_daemon_viewer_visibility(false);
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
            native_platform().set_overlay_escape_watcher(self.raw_hwnd, false, None);
            self.native_surface.destroy_all();
            self.worker.shutdown();
            self.webview.destroy();
            self.truncate_embedded_stack(0, None, cx);
            self.cache.clear();
            notify_daemon_viewer_visibility(false);
            cx.quit();
            return false;
        }
        true
    }

    pub fn show_paths(
        &mut self,
        incoming_paths: Vec<PathBuf>,
        from_navigation: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Fast O(1) same-directory path reuse: avoids re-running `fs::read_dir` on every arrow
        // keypress or Explorer click inside large folders, and ignores duplicate selection clicks.
        let same_dir_index = if incoming_paths.len() == 1 {
            self.paths.iter().position(|p| p == &incoming_paths[0])
        } else {
            None
        };

        if let Some(pos) = same_dir_index
            && self.visible
            && pos == self.current_index
            && (self.view.is_some() || self.loading_target.is_some())
        {
            return;
        }

        let was_hidden = !self.visible;
        self.reveal_generation = self.reveal_generation.wrapping_add(1);
        let reveal_gen = self.reveal_generation;

        self.active_slider = None;
        self.native_surface.reset_view_state();
        self.webview.hide_and_clear();
        self.truncate_embedded_stack(0, Some(window), cx);

        let async_sibling_target = if let Some(pos) = same_dir_index {
            self.current_index = pos;
            None
        } else if incoming_paths.len() == 1 {
            let single = incoming_paths[0].clone();
            self.paths = incoming_paths;
            self.current_index = 0;
            Some(single)
        } else {
            self.paths = incoming_paths;
            self.current_index = 0;
            None
        };

        self.visible = true;
        if was_hidden {
            self.reveal_window_shown = false;
            native_platform().set_overlay_escape_watcher(self.raw_hwnd, true, None);
            notify_daemon_viewer_visibility(true);
        }
        self.idle_since = None;
        self.pending_delayed_trim_at = None;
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

        // Discover directory siblings off the main thread so large folders never delay Frame 1.
        if let Some(target_path) = async_sibling_target {
            cx.spawn_in(window, async move |weak_self, cx| {
                let p = target_path.clone();
                let (siblings, idx) = cx
                    .background_executor()
                    .spawn(async move { resolve_navigation_list(vec![p]) })
                    .await;
                let _ = weak_self.update(cx, |this, cx| {
                    if this.visible
                        && this.reveal_generation == reveal_gen
                        && this.current_path() == Some(&target_path)
                        && siblings.len() > 1
                    {
                        this.paths = siblings;
                        this.current_index = idx;
                        this.preload_neighbors(cx);
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        self.load_current(from_navigation, window, cx);
        self.maintenance_wake.notify();

        if !self.reveal_window_shown {
            // Fast decodes (<80ms) call `ensure_cloaked_reveal_started` directly upon finish
            // so the window uncloaks straight onto final content with zero loading-shell flash.
            // Heavy files (>80ms) reveal the loading shell cleanly once the grace window elapses.
            cx.spawn_in(window, async move |weak_self, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(REVEAL_GRACE_MS))
                    .await;
                let _ = weak_self.update_in(cx, |this, window, cx| {
                    if this.visible
                        && this.reveal_generation == reveal_gen
                        && !this.reveal_window_shown
                    {
                        this.begin_cloaked_reveal(window, cx);
                    }
                });
            })
            .detach();
        } else {
            self.pending_reveal_gen = None;
            if self.uncloak_pending_gen.take().is_some() {
                native_platform().reveal_overlay(self.raw_hwnd);
            }
            native_platform().set_overlay_topmost(self.raw_hwnd, self.prefs.topmost);
            cx.notify();
        }
    }

    pub fn dismiss_or_hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.serve_mode && !self.visible {
            return;
        }

        self.reveal_generation = self.reveal_generation.wrapping_add(1);
        let next_gen = self.decode_gen_atomic.fetch_add(1, Ordering::SeqCst) + 1;
        self.decode_generation = next_gen;
        self.worker.cancel_in_flight();
        self.preload_generation.fetch_add(1, Ordering::Relaxed);
        self.remote_image_gen.fetch_add(1, Ordering::Relaxed);
        self.pending_reveal_gen = None;
        self.uncloak_pending_gen = None;

        // Move focus back to the viewer root so any focused `InputState` blurs cleanly and stops
        // its 500ms cursor-blink timer while hidden in standby.
        window.focus(&self.focus_handle, cx);

        self.active_slider = None;
        native_platform().set_overlay_escape_watcher(self.raw_hwnd, false, None);
        self.native_surface.destroy_all();
        self.webview.hide_and_clear();
        self.loading_target = None;
        self.truncate_embedded_stack(0, Some(window), cx);
        // Keep the bounded `PreviewCache` warm across hides so re-opening recent files is instant,
        // while still freeing all heavy GPU textures immediately via `release_surface_images`.
        self.release_surface_images(window, cx);
        self.surface = ViewSurfaceState::default();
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
            self.view = None;
            self.error_info = None;
            self.status_notice = None;
            self.visible = false;
            self.reveal_window_shown = false;
            self.idle_since = if self.in_file_manager {
                None
            } else {
                Some(Instant::now())
            };
            // Hide synchronously (NEVER inside `on_next_frame` / `WM_PAINT`) and do NOT trigger
            // `cx.notify()` on a hidden HWND so Windows leaves zero dirty update region (0.0% CPU).
            native_platform().hide_overlay(self.raw_hwnd);

            let worker = Arc::clone(&self.worker);
            let in_file_manager = self.in_file_manager;
            let wake = Arc::clone(&self.maintenance_wake);
            std::thread::spawn(move || {
                let _ = send_message(
                    &daemon_endpoint(),
                    &DaemonCommand::ViewerVisibilityChanged { visible: false },
                );
                if in_file_manager && worker.recycle_if_bloated(WORKER_RECYCLE_THRESHOLD_BYTES) {
                    wake.notify();
                }
            });

            if !self.in_file_manager {
                self.schedule_delayed_trim();
            }
        } else {
            self.worker.shutdown();
            self.webview.destroy();
            notify_daemon_viewer_visibility(false);
            self.maintenance_wake.notify();
            cx.quit();
        }
    }

    /// Synchronizes all virtualized `VirtualText` / `VirtualList` / `DataGrid` viewports whenever
    /// scrolling or window resize changes their scroll offsets or bounds.
    pub fn sync_scroll_visuals(&mut self, cx: &mut Context<Self>) {
        if !self.visible {
            return;
        }
        let mut changed = sync_surface_virtual_texts(&mut self.surface);
        for emb in &mut self.embedded_stack {
            changed |= sync_surface_virtual_texts(&mut emb.surface);
        }
        if changed {
            self.last_scroll_activity = Some(Instant::now());
            cx.notify();
        }
    }
}

fn sync_surface_virtual_texts(surface: &mut ViewSurfaceState) -> bool {
    let mut changed = false;
    let vt_ids: Vec<String> = surface.virtual_texts.keys().cloned().collect();
    for id in vt_ids {
        let Some(handle) = surface.scroll_handles.get(&id) else {
            continue;
        };
        let cur_x: f32 = (-handle.offset().x).into();
        let max_x: f32 = handle.max_offset().x.into();
        let cur_y: f32 = (-handle.offset().y).into();
        let max_y: f32 = handle.max_offset().y.into();
        let bounds = handle.bounds();
        let vp_h: f32 = bounds.size.height.into();
        let vp_w: f32 = bounds.size.width.into();

        if let Some(vt) = surface.virtual_texts.get_mut(&id)
            && ((cur_x - vt.last_scroll_x).abs() > 0.5
                || (max_x - vt.last_max_scroll_x).abs() > 0.5
                || (cur_y - vt.last_scroll_y).abs() > 0.5
                || (max_y - vt.last_max_scroll_y).abs() > 0.5
                || (vp_h - vt.last_viewport_h).abs() > 0.5
                || (vp_w - vt.last_viewport_w).abs() > 0.5)
        {
            vt.last_scroll_x = cur_x;
            vt.last_max_scroll_x = max_x;
            vt.last_scroll_y = cur_y;
            vt.last_max_scroll_y = max_y;
            vt.last_viewport_h = vp_h;
            vt.last_viewport_w = vp_w;
            changed = true;
        }
    }
    changed
}
