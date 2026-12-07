use std::{
    collections::{HashMap, HashSet},
    fs,
    sync::{Arc, mpsc},
    time::Duration,
};

use glimpse_core::{
    AppConfig, CURRENT_APP_VERSION, Locale, PluginManagerTab, PluginRegistryIndex,
    RegistryPluginEntry, ReleaseAsset, ThemePreference, compare_semver, default_plugins_dir,
    format_bytes,
};
use glimpse_ipc::{DaemonCommand, daemon_endpoint, send_message, viewer_endpoint};
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_plugin::{InstalledPlugin, PluginRegistry};
use glimpse_updater::{RegistryFetchResult, download_verified_to_file, fetch_plugin_registry};
use gpui_kit::{
    assets::IconName as LucideIcon,
    base::{Disableable as _, Scrollbar},
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariant, ButtonVariants},
        input::{Input, InputEvent, InputState},
        theme::Theme,
    },
    prelude::FluentBuilder as _,
    *,
};
use tracing::{info, warn};

use crate::{
    ipc_queue::{AsyncIpcQueue, extract_raw_window_handle},
    islands::{
        IslandPane, island_canvas_bg, island_card, island_panel_header, render_island_workspace,
    },
    settings_view::{
        KeyRecordOutcome, SettingsCallbacks, SettingsState, broadcast_reload_config,
        render_settings_panel,
    },
    ui_runtime::active_accent_colors,
    viewer_lifecycle::resolve_theme_mode,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CategoryFilter {
    All,
    Document,
    Media,
    Developer,
    Archive,
    Office,
}

impl CategoryFilter {
    const ALL: [Self; 6] = [
        Self::All,
        Self::Document,
        Self::Media,
        Self::Developer,
        Self::Archive,
        Self::Office,
    ];

    fn matches(self, raw_cat: Option<&str>) -> bool {
        if self == Self::All {
            return true;
        }
        let cat = raw_cat.unwrap_or("").trim().to_ascii_lowercase();
        match self {
            Self::All => true,
            Self::Document => matches!(cat.as_str(), "document" | "documents" | "font"),
            Self::Media => matches!(cat.as_str(), "media" | "image" | "audio"),
            Self::Developer => matches!(cat.as_str(), "developer" | "code" | "dev"),
            Self::Archive => matches!(cat.as_str(), "archive" | "files" | "folder" | "core"),
            Self::Office => matches!(cat.as_str(), "office" | "design" | "table" | "productivity"),
        }
    }

    fn label(self, s: &glimpse_core::Strings) -> &'static str {
        match self {
            Self::All => s.pm_cat_all,
            Self::Document => s.pm_cat_document,
            Self::Media => s.pm_cat_media,
            Self::Developer => s.pm_cat_developer,
            Self::Archive => s.pm_cat_archive,
            Self::Office => s.pm_cat_office,
        }
    }
}

#[derive(Debug, Clone)]
struct BatchProgress {
    done: usize,
    total: usize,
    current_name: String,
    is_core_pack: bool,
}

#[derive(Debug)]
enum ManagerAsyncResult {
    CatalogLoaded {
        manual: bool,
        result: Result<PluginRegistryIndex, String>,
    },
    PluginMutated {
        plugin_id: String,
        plugin_name: String,
        kind: MutationKind,
        result: Result<String, String>,
    },
    BatchProgress(BatchProgress),
    BatchCompleted {
        installed_count: usize,
        is_core_pack: bool,
        errors: Vec<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MutationKind {
    Install,
    Update,
    Uninstall,
}

#[derive(Clone)]
struct DisplayPluginRow {
    id: String,
    name: String,
    description: String,
    category: Option<String>,
    extensions: Vec<String>,
    homepage: Option<String>,
    bundled: bool,
    official: bool,
    installed_version: Option<String>,
    latest_version: Option<String>,
    download_asset: Option<ReleaseAsset>,
    has_update: bool,
}

/// Independent normal desktop window for managing installed plugins and browsing the Marketplace.
///
/// Launched via `glimpse-viewer --plugins` in its own process so it appears in the taskbar,
/// can be minimized, never interferes with Spacebar previews, and frees 100% RAM on close.
pub struct PluginManagerWindow {
    focus_handle: FocusHandle,
    raw_hwnd: isize,
    locale: Locale,
    theme_pref: ThemePreference,
    dark_mode: bool,
    active_tab: PluginManagerTab,
    category: CategoryFilter,
    search_input: Entity<InputState>,
    search_query: String,
    installed: Vec<InstalledPlugin>,
    catalog: Option<PluginRegistryIndex>,
    loading_catalog: bool,
    catalog_error: Option<String>,
    busy_plugins: HashSet<String>,
    batch_progress: Option<BatchProgress>,
    hidden_for_background: bool,
    background_had_error: bool,
    settings: SettingsState,
    status_notice: Option<String>,
    list_scroll_handle: ScrollHandle,
    async_tx: mpsc::Sender<ManagerAsyncResult>,
    async_rx: mpsc::Receiver<ManagerAsyncResult>,
    _subscriptions: Vec<Subscription>,
}

impl PluginManagerWindow {
    pub fn new(
        initial_tab: PluginManagerTab,
        initial_query: Option<String>,
        ipc_queue: Option<Arc<AsyncIpcQueue>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let config = AppConfig::load();
        let locale = Locale::from_config_or_system(&config);
        let theme_pref = config.theme;
        let resolved_mode = resolve_theme_mode(theme_pref, window.appearance());
        Theme::change(resolved_mode, Some(window), cx);
        let dark_mode = resolved_mode.is_dark();

        let focus_handle = cx.focus_handle();
        let raw_hwnd = extract_raw_window_handle(window);
        native_platform().configure_standard_window(raw_hwnd, dark_mode);
        native_platform().focus_standard_window(raw_hwnd);

        let s = locale.strings();
        window.set_window_title(&format!("Glimpse — {}", s.pm_window_title));

        let init_q = initial_query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(str::to_string)
            .unwrap_or_default();

        let search_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder(s.pm_search_placeholder);
            if !init_q.is_empty() {
                st.set_value(init_q.clone(), window, cx);
            }
            st
        });
        let search_sub = cx.subscribe(&search_input, |this, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.search_query = input.read(cx).value().to_string();
                cx.notify();
            }
        });

        let appearance_sub = cx.observe_window_appearance(window, |this, window, cx| {
            if this.theme_pref == ThemePreference::System {
                let mode = resolve_theme_mode(ThemePreference::System, window.appearance());
                if this.dark_mode != mode.is_dark() {
                    this.dark_mode = mode.is_dark();
                    Theme::change(mode, Some(window), cx);
                    native_platform().set_overlay_dark_mode(this.raw_hwnd, this.dark_mode);
                    cx.notify();
                }
            }
        });

        // Intercept OS window close (Alt+F4 / taskbar close): hide into background when installs
        // or updates are still running so downloads never get aborted mid-flight.
        let close_entity = cx.entity().downgrade();
        window.on_window_should_close(cx, move |_window, cx| {
            close_entity
                .update(cx, |this, cx| this.request_close(cx))
                .unwrap_or(true)
        });

        let (async_tx, async_rx) = mpsc::channel();
        let installed = load_installed_sorted();

        let mut mgr = Self {
            focus_handle,
            raw_hwnd,
            locale,
            theme_pref,
            dark_mode,
            active_tab: initial_tab,
            category: CategoryFilter::All,
            search_input,
            search_query: init_q,
            installed,
            catalog: None,
            loading_catalog: false,
            catalog_error: None,
            busy_plugins: HashSet::new(),
            batch_progress: None,
            hidden_for_background: false,
            background_had_error: false,
            settings: SettingsState::load(),
            status_notice: None,
            list_scroll_handle: ScrollHandle::new(),
            async_tx,
            async_rx,
            _subscriptions: vec![search_sub, appearance_sub],
        };

        // 1. Single-instance IPC listener (focus/tab switch, live theme/locale sync, quit).
        if let Some(queue) = ipc_queue {
            cx.spawn_in(window, async move |weak_self, cx| {
                while let Some(cmd) = queue.recv().await {
                    let keep = weak_self
                        .update_in(cx, |this, window, cx| {
                            this.handle_ipc_command(cmd, window, cx)
                        })
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                }
            })
            .detach();
        }

        // 2. Background result poller (lightweight 80ms tick while window is open).
        cx.spawn_in(window, async move |weak_self, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(80))
                    .await;
                let alive = weak_self
                    .update(cx, |this, cx| {
                        this.poll_async_results(cx);
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            }
        })
        .detach();

        mgr.refresh_catalog(false, cx);
        mgr
    }

    fn is_batch_running(&self) -> bool {
        self.batch_progress.is_some()
    }

    fn has_active_tasks(&self) -> bool {
        !self.busy_plugins.is_empty() || self.batch_progress.is_some()
    }

    /// Handles close requests from both the custom `×` button and OS window close.
    /// Returns `true` when safe to quit immediately, or `false` after hiding to background so
    /// active plugin downloads/installs finish cleanly without interruption.
    fn request_close(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.has_active_tasks() {
            cx.quit();
            return true;
        }
        self.hidden_for_background = true;
        self.background_had_error = false;
        native_platform().hide_standard_window(self.raw_hwnd);
        let s = self.locale.strings();
        let _ = send_message(
            &daemon_endpoint(),
            &DaemonCommand::Notify {
                title: "Glimpse".to_string(),
                body: s.pm_bg_install_running.to_string(),
                open_plugin_manager: true,
            },
        );
        false
    }

    fn handle_ipc_command(
        &mut self,
        cmd: DaemonCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match cmd {
            DaemonCommand::OpenPluginManager { tab, query } => {
                self.hidden_for_background = false;
                self.active_tab = tab;
                if tab == PluginManagerTab::Settings {
                    self.settings.refresh_from_disk();
                }
                if let Some(q) = query {
                    let trimmed = q.trim().to_string();
                    self.search_query = trimmed.clone();
                    self.category = CategoryFilter::All;
                    self.search_input.update(cx, |input, cx| {
                        input.set_value(trimmed, window, cx);
                    });
                }
                native_platform().focus_standard_window(self.raw_hwnd);
                #[cfg(target_os = "macos")]
                cx.activate(true);
                self.installed = load_installed_sorted();
                if self.catalog.is_none() && !self.loading_catalog {
                    self.refresh_catalog(false, cx);
                }
                cx.notify();
                true
            }
            DaemonCommand::SetLocale { tag } => {
                self.settings.language_override = tag.clone();
                self.locale = match tag.as_deref().and_then(Locale::from_tag) {
                    Some(loc) => loc,
                    None => Locale::detect_system(),
                };
                let s = self.locale.strings();
                window.set_window_title(&format!("Glimpse — {}", s.pm_window_title));
                self.search_input.update(cx, |input, cx| {
                    input.set_placeholder(s.pm_search_placeholder, window, cx);
                });
                cx.notify();
                true
            }
            DaemonCommand::SetTheme { mode } => {
                self.theme_pref = mode;
                let resolved = resolve_theme_mode(mode, window.appearance());
                self.dark_mode = resolved.is_dark();
                Theme::change(resolved, Some(window), cx);
                native_platform().set_overlay_dark_mode(self.raw_hwnd, self.dark_mode);
                cx.notify();
                true
            }
            DaemonCommand::Quit => {
                cx.quit();
                false
            }
            _ => true,
        }
    }

    fn refresh_catalog(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.loading_catalog {
            return;
        }
        self.loading_catalog = true;
        self.catalog_error = None;
        let tx = self.async_tx.clone();
        let custom_url = AppConfig::load().plugin_registry_url;
        std::thread::Builder::new()
            .name("glimpse-pm-catalog".to_string())
            .spawn(move || {
                let res = match fetch_plugin_registry(custom_url.as_deref(), None) {
                    Ok(RegistryFetchResult::Updated { index, .. }) => Ok(index),
                    Ok(RegistryFetchResult::NotModified) => Ok(PluginRegistryIndex::default()),
                    Err(err) => Err(err.to_string()),
                };
                let _ = tx.send(ManagerAsyncResult::CatalogLoaded {
                    manual,
                    result: res,
                });
            })
            .ok();
        cx.notify();
    }

    fn poll_async_results(&mut self, cx: &mut Context<Self>) {
        let was_busy = self.has_active_tasks();
        let mut changed = false;
        while let Ok(msg) = self.async_rx.try_recv() {
            changed = true;
            let s = self.locale.strings();
            match msg {
                ManagerAsyncResult::CatalogLoaded { manual, result } => {
                    self.loading_catalog = false;
                    self.installed = load_installed_sorted();
                    match result {
                        Ok(index) => {
                            self.catalog = Some(index);
                            self.catalog_error = None;
                            if manual {
                                let upd = self.count_updates();
                                if upd == 0 {
                                    self.status_notice = Some(s.pm_toast_up_to_date.to_string());
                                }
                            }
                        }
                        Err(err) => {
                            self.catalog_error = Some(err);
                        }
                    }
                }
                ManagerAsyncResult::PluginMutated {
                    plugin_id,
                    plugin_name,
                    kind,
                    result,
                } => {
                    self.busy_plugins.remove(&plugin_id);
                    self.installed = load_installed_sorted();
                    match result {
                        Ok(ver_label) => {
                            let prefix = match kind {
                                MutationKind::Install => s.pm_toast_installed,
                                MutationKind::Update => s.pm_toast_updated,
                                MutationKind::Uninstall => s.pm_toast_uninstalled,
                            };
                            self.status_notice = Some(if ver_label.is_empty() {
                                format!("{prefix}: {plugin_name}")
                            } else {
                                format!("{prefix}: {plugin_name} v{ver_label}")
                            });
                        }
                        Err(err) => {
                            self.background_had_error = true;
                            self.status_notice = Some(format!("{} {err}", s.pm_toast_failed));
                        }
                    }
                }
                ManagerAsyncResult::BatchProgress(progress) => {
                    self.installed = load_installed_sorted();
                    self.batch_progress = Some(progress);
                }
                ManagerAsyncResult::BatchCompleted {
                    installed_count,
                    is_core_pack,
                    errors,
                } => {
                    self.batch_progress = None;
                    self.busy_plugins.clear();
                    self.installed = load_installed_sorted();
                    if errors.is_empty() {
                        let label = if is_core_pack {
                            s.pm_toast_core_installed
                        } else {
                            s.pm_toast_all_updated
                        };
                        self.status_notice = Some(format!("{label} ({installed_count})"));
                    } else {
                        self.background_had_error = true;
                        self.status_notice =
                            Some(format!("{} {}", s.pm_toast_failed, errors.join("; ")));
                    }
                }
            }
        }

        // If the window was hidden to finish installs in the background and all tasks just ended,
        // send a completion notification and exit cleanly so zero background RAM stays allocated.
        if was_busy && !self.has_active_tasks() && self.hidden_for_background {
            let s = self.locale.strings();
            let body = if self.background_had_error {
                s.pm_bg_install_partial_body
            } else {
                s.pm_bg_install_done_body
            };
            let _ = send_message(
                &daemon_endpoint(),
                &DaemonCommand::Notify {
                    title: s.pm_bg_install_done_title.to_string(),
                    body: body.to_string(),
                    open_plugin_manager: self.background_had_error,
                },
            );
            cx.quit();
            return;
        }

        if changed {
            cx.notify();
        }
    }

    fn install_or_update_plugin(
        &mut self,
        id: String,
        name: String,
        asset: ReleaseAsset,
        kind: MutationKind,
        cx: &mut Context<Self>,
    ) {
        if self.busy_plugins.contains(&id) || self.is_batch_running() {
            return;
        }
        self.busy_plugins.insert(id.clone());
        let tx = self.async_tx.clone();
        std::thread::Builder::new()
            .name("glimpse-pm-install".to_string())
            .spawn(move || {
                let res = perform_plugin_download_and_install(&id, &asset);
                let _ = tx.send(ManagerAsyncResult::PluginMutated {
                    plugin_id: id,
                    plugin_name: name,
                    kind,
                    result: res.map_err(|e| e.to_string()),
                });
            })
            .ok();
        cx.notify();
    }

    fn uninstall_plugin(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        if self.busy_plugins.contains(&id) || self.is_batch_running() {
            return;
        }
        self.busy_plugins.insert(id.clone());
        let tx = self.async_tx.clone();
        std::thread::Builder::new()
            .name("glimpse-pm-uninstall".to_string())
            .spawn(move || {
                let res = perform_plugin_uninstall(&id).map(|()| String::new());
                let _ = tx.send(ManagerAsyncResult::PluginMutated {
                    plugin_id: id,
                    plugin_name: name,
                    kind: MutationKind::Uninstall,
                    result: res.map_err(|e| e.to_string()),
                });
            })
            .ok();
        cx.notify();
    }

    fn run_batch_install(
        &mut self,
        targets: Vec<(String, String, ReleaseAsset)>,
        is_core_pack: bool,
        cx: &mut Context<Self>,
    ) {
        if self.is_batch_running() || targets.is_empty() {
            return;
        }
        let total = targets.len();
        let first_name = targets[0].1.clone();
        self.batch_progress = Some(BatchProgress {
            done: 0,
            total,
            current_name: first_name,
            is_core_pack,
        });
        for (id, _, _) in &targets {
            self.busy_plugins.insert(id.clone());
        }
        let tx = self.async_tx.clone();
        std::thread::Builder::new()
            .name("glimpse-pm-batch".to_string())
            .spawn(move || {
                release_preview_workers();
                let mut succeeded = 0usize;
                let mut errors = Vec::new();
                for (idx, (id, name, asset)) in targets.into_iter().enumerate() {
                    let _ = tx.send(ManagerAsyncResult::BatchProgress(BatchProgress {
                        done: idx,
                        total,
                        current_name: name,
                        is_core_pack,
                    }));
                    match download_and_extract_single(&id, &asset) {
                        Ok(_) => succeeded += 1,
                        Err(err) => errors.push(format!("{id}: {err}")),
                    }
                }
                notify_plugins_reloaded();
                let _ = tx.send(ManagerAsyncResult::BatchCompleted {
                    installed_count: succeeded,
                    is_core_pack,
                    errors,
                });
            })
            .ok();
        cx.notify();
    }

    fn update_all_plugins(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<(String, String, ReleaseAsset)> = self
            .build_merged_rows()
            .into_iter()
            .filter(|r| r.has_update)
            .filter_map(|r| r.download_asset.map(|a| (r.id, r.name, a)))
            .collect();
        self.run_batch_install(targets, false, cx);
    }

    fn install_core_pack(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<(String, String, ReleaseAsset)> = self
            .build_merged_rows()
            .into_iter()
            .filter(|r| r.bundled && r.installed_version.is_none())
            .filter_map(|r| r.download_asset.map(|a| (r.id, r.name, a)))
            .collect();
        self.run_batch_install(targets, true, cx);
    }

    fn build_merged_rows(&self) -> Vec<DisplayPluginRow> {
        let installed_map: HashMap<&str, &InstalledPlugin> = self
            .installed
            .iter()
            .map(|p| (p.manifest.id.as_str(), p))
            .collect();
        let mut seen_ids: HashSet<String> = HashSet::new();
        let mut rows = Vec::new();

        if let Some(index) = &self.catalog {
            for entry in &index.plugins {
                seen_ids.insert(entry.id.clone());
                rows.push(row_from_registry(
                    entry,
                    installed_map.get(entry.id.as_str()).copied(),
                    self.locale,
                ));
            }
        }

        // Also include locally installed third-party plugins not present in remote index.json.
        for local in &self.installed {
            if seen_ids.contains(&local.manifest.id) {
                continue;
            }
            let exts: Vec<String> = local
                .manifest
                .capabilities
                .iter()
                .flat_map(|c| c.extensions.iter().cloned())
                .take(8)
                .collect();
            rows.push(DisplayPluginRow {
                id: local.manifest.id.clone(),
                name: local.manifest.name.clone(),
                description: local.manifest.description.clone(),
                category: None,
                extensions: exts,
                homepage: local.manifest.repository.clone(),
                bundled: false,
                official: local
                    .manifest
                    .repository
                    .as_deref()
                    .is_some_and(|r| r.contains("RainVice/glimpse-plugin")),
                installed_version: Some(local.manifest.version.clone()),
                latest_version: None,
                download_asset: None,
                has_update: false,
            });
        }

        rows.sort_by(|a, b| {
            b.has_update
                .cmp(&a.has_update)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        rows
    }

    fn count_updates(&self) -> usize {
        self.build_merged_rows()
            .into_iter()
            .filter(|r| r.has_update)
            .count()
    }

    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border.opacity(0.45);
        let (_, accent_fg, accent_bg) = active_accent_colors(cx);
        let update_count = self.count_updates();

        // Dedicated non-interactive drag strip
        let drag_strip = div()
            .id("pm-hdr-drag")
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_1()
            .h_full()
            .min_w(px(120.0))
            .pl_2()
            .overflow_hidden()
            .window_control_area(WindowControlArea::Drag)
            .child(
                div()
                    .w(px(26.0))
                    .h(px(26.0))
                    .rounded(px(8.0))
                    .bg(accent_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(
                        Icon::new(LucideIcon::Package)
                            .size(px(14.0))
                            .text_color(accent_fg),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .truncate()
                    .child(s.pm_window_title),
            )
            .child(
                div()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded_full()
                    .bg(cx.theme().secondary.opacity(0.65))
                    .text_size(px(10.5))
                    .text_color(muted)
                    .flex_shrink_0()
                    .child(format!("v{CURRENT_APP_VERSION}")),
            );

        #[cfg(not(target_os = "windows"))]
        let drag_strip = drag_strip.on_mouse_down(MouseButton::Left, |ev, window, _| {
            if ev.click_count == 2 {
                window.toggle_fullscreen();
            } else {
                window.start_window_move();
            }
        });

        // Interactive action controls (strictly isolated from window drag)
        let mut actions = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .flex_shrink_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        if self.active_tab != PluginManagerTab::Settings {
            actions = actions.child(
                div()
                    .w(px(220.0))
                    .child(Input::new(&self.search_input).small()),
            );
        }

        if update_count > 0 && self.active_tab != PluginManagerTab::Settings {
            let label = if let Some(bp) = self.batch_progress.as_ref().filter(|b| !b.is_core_pack) {
                format!(
                    "{} ({}/{}) · {}",
                    s.pm_batch_progress,
                    bp.done + 1,
                    bp.total,
                    bp.current_name
                )
            } else {
                format!("{} ({update_count})", s.pm_btn_update_all)
            };
            actions = actions.child(
                Button::new("pm-btn-update-all")
                    .with_variant(ButtonVariant::Primary)
                    .compact()
                    .icon(LucideIcon::Download)
                    .label(label)
                    .disabled(self.is_batch_running())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.update_all_plugins(cx);
                    })),
            );
        }

        if self.active_tab != PluginManagerTab::Settings {
            actions = actions
                .child(
                    Button::new("pm-btn-check")
                        .with_variant(ButtonVariant::Ghost)
                        .compact()
                        .icon(LucideIcon::RefreshCw)
                        .label(if self.loading_catalog {
                            s.pm_btn_checking
                        } else {
                            s.pm_btn_check_updates
                        })
                        .disabled(self.loading_catalog)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_catalog(true, cx);
                        })),
                )
                .child(
                    Button::new("pm-btn-open-dir")
                        .with_variant(ButtonVariant::Ghost)
                        .compact()
                        .icon(LucideIcon::FolderOpen)
                        .tooltip(s.pm_btn_open_folder)
                        .on_click(cx.listener(|_, _, _, _| {
                            let dir = default_plugins_dir();
                            let _ = fs::create_dir_all(&dir);
                            let _ = native_platform().open_with_default(&dir);
                        })),
                )
                .child(
                    div()
                        .w(px(1.0))
                        .h(px(16.0))
                        .mx(px(2.0))
                        .bg(border)
                        .flex_shrink_0(),
                );
        }

        actions = actions
            .child(
                Button::new("pm-win-min")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(LucideIcon::Minus)
                    .on_click(cx.listener(|_, _, window, _| {
                        window.minimize_window();
                    })),
            )
            .child(
                Button::new("pm-win-max")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(if window.is_maximized() {
                        LucideIcon::Minimize2
                    } else {
                        LucideIcon::Maximize2
                    })
                    .on_click(cx.listener(|_, _, window, cx| {
                        window.zoom_window();
                        cx.notify();
                    })),
            )
            .child(
                Button::new("pm-win-close")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(LucideIcon::X)
                    .tooltip(s.tip_close)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.request_close(cx);
                    })),
            );

        island_card(cx)
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .h(px(48.0))
            .flex_shrink_0()
            .child(drag_strip)
            .child(actions)
            .into_any_element()
    }

    fn render_sidebar(&self, rows: &[DisplayPluginRow], cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border.opacity(0.35);
        let hover_bg = cx.theme().secondary.opacity(0.55);
        let (_, accent_fg, accent_bg) = active_accent_colors(cx);
        let warn_bg = Hsla::from(rgb(0xEF4444)).opacity(if self.dark_mode { 0.28 } else { 0.14 });
        let warn_fg = Hsla::from(rgb(if self.dark_mode { 0xFCA5A5 } else { 0xDC2626 }));

        let installed_count = rows
            .iter()
            .filter(|r| r.installed_version.is_some())
            .count();
        let update_count = rows.iter().filter(|r| r.has_update).count();
        let market_count = self.catalog.as_ref().map(|c| c.plugins.len()).unwrap_or(0);

        let nav_item = |id: &'static str,
                        tab: PluginManagerTab,
                        icon: LucideIcon,
                        label: &'static str,
                        count: usize,
                        highlight_badge: bool,
                        cx: &mut Context<Self>| {
            let active = self.active_tab == tab;
            let badge_bg = if highlight_badge && count > 0 {
                warn_bg
            } else if active {
                accent_bg
            } else {
                cx.theme().secondary.opacity(0.55)
            };
            let badge_fg = if highlight_badge && count > 0 {
                warn_fg
            } else if active {
                accent_fg
            } else {
                muted
            };
            div()
                .id(ElementId::Name(id.into()))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .w_full()
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(8.0))
                .cursor_pointer()
                .when(active, |d| d.bg(accent_bg))
                .when(!active, |d| d.hover(move |st| st.bg(hover_bg)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.active_tab = tab;
                    if tab == PluginManagerTab::Settings {
                        this.settings.refresh_from_disk();
                    } else {
                        this.settings.recording_slot = None;
                        this.settings.validation_error = None;
                    }
                    this.list_scroll_handle.set_offset(point(px(0.0), px(0.0)));
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(icon).size(px(14.0)).text_color(if active {
                            accent_fg
                        } else {
                            muted
                        }))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if active { accent_fg } else { fg })
                                .child(label),
                        ),
                )
                .when(count > 0 || highlight_badge, |d| {
                    d.child(
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded_full()
                            .bg(badge_bg)
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(badge_fg)
                            .child(count.to_string()),
                    )
                })
        };

        let mut nav_group = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p_2()
            .child(nav_item(
                "pm-nav-installed",
                PluginManagerTab::Installed,
                LucideIcon::Check,
                s.pm_tab_installed,
                installed_count,
                false,
                cx,
            ))
            .child(nav_item(
                "pm-nav-updates",
                PluginManagerTab::Updates,
                LucideIcon::Download,
                s.pm_tab_updates,
                update_count,
                true,
                cx,
            ))
            .child(nav_item(
                "pm-nav-market",
                PluginManagerTab::Marketplace,
                LucideIcon::Globe,
                s.pm_tab_marketplace,
                market_count,
                false,
                cx,
            ))
            .child(div().w_full().h(px(1.0)).my_1().bg(border))
            .child(nav_item(
                "pm-nav-settings",
                PluginManagerTab::Settings,
                LucideIcon::Settings,
                s.pm_tab_settings,
                0,
                false,
                cx,
            ));

        if !matches!(
            self.active_tab,
            PluginManagerTab::Updates | PluginManagerTab::Settings
        ) {
            nav_group = nav_group.child(div().w_full().h(px(1.0)).my_2().bg(border));
            for cat in CategoryFilter::ALL {
                let active = self.category == cat;
                nav_group = nav_group.child(
                    div()
                        .id(ElementId::Name(format!("pm-cat-{cat:?}").into()))
                        .flex()
                        .flex_row()
                        .items_center()
                        .w_full()
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .text_xs()
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active { accent_fg } else { muted })
                        .when(active, |d| d.bg(accent_bg))
                        .when(!active, |d| d.hover(move |st| st.bg(hover_bg)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.category = cat;
                            this.list_scroll_handle.set_offset(point(px(0.0), px(0.0)));
                            cx.notify();
                        }))
                        .child(cat.label(s)),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .justify_between()
            .overflow_hidden()
            .child(nav_group)
            .child(
                div()
                    .p_3()
                    .border_t_1()
                    .border_color(border)
                    .text_size(px(11.0))
                    .text_color(muted)
                    .child(s.pm_local_install_hint),
            )
            .into_any_element()
    }

    fn render_core_pack_banner(
        &self,
        all_rows: &[DisplayPluginRow],
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let missing_core: Vec<&DisplayPluginRow> = all_rows
            .iter()
            .filter(|r| r.bundled && r.installed_version.is_none() && r.download_asset.is_some())
            .collect();
        let active_core_batch = self.batch_progress.as_ref().filter(|b| b.is_core_pack);
        if missing_core.is_empty() && active_core_batch.is_none() {
            return None;
        }

        let s = self.locale.strings();
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let (_, accent_fg, accent_bg) = active_accent_colors(cx);
        let total_size: u64 = missing_core
            .iter()
            .filter_map(|r| r.download_asset.as_ref().map(|a| a.size))
            .sum();

        let btn_label = if let Some(bp) = active_core_batch {
            format!(
                "{} ({}/{}) · {}",
                s.pm_batch_progress,
                bp.done + 1,
                bp.total,
                bp.current_name
            )
        } else if total_size > 0 {
            format!(
                "{} ({} · {})",
                s.pm_btn_install_core,
                missing_core.len(),
                format_bytes(total_size)
            )
        } else {
            format!("{} ({})", s.pm_btn_install_core, missing_core.len())
        };

        Some(
            div()
                .id("pm-core-pack-banner")
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .w_full()
                .px_3()
                .py_3()
                .rounded(px(10.0))
                .bg(accent_bg)
                .border_1()
                .border_color(accent_fg.opacity(0.28))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_start()
                        .gap_3()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            div()
                                .w(px(34.0))
                                .h(px(34.0))
                                .rounded(px(9.0))
                                .bg(accent_fg.opacity(0.16))
                                .flex()
                                .items_center()
                                .justify_center()
                                .flex_shrink_0()
                                .child(
                                    Icon::new(LucideIcon::Sparkles)
                                        .size(px(16.0))
                                        .text_color(accent_fg),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .flex_1()
                                .min_w(px(0.0))
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(fg)
                                        .child(s.pm_core_pack_title),
                                )
                                .child(
                                    div().text_xs().text_color(muted).child(s.pm_core_pack_desc),
                                ),
                        ),
                )
                .child(
                    Button::new("pm-btn-install-core-pack")
                        .with_variant(ButtonVariant::Primary)
                        .compact()
                        .icon(LucideIcon::Download)
                        .label(btn_label)
                        .disabled(self.is_batch_running())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.install_core_pack(cx);
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_plugin_list(
        &self,
        all_rows: &[DisplayPluginRow],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = self.locale.strings();
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border.opacity(0.4);
        let (_, accent_fg, accent_bg) = active_accent_colors(cx);
        let q = self.search_query.trim().to_ascii_lowercase();

        let filtered: Vec<&DisplayPluginRow> = all_rows
            .iter()
            .filter(|row| match self.active_tab {
                PluginManagerTab::Installed => row.installed_version.is_some(),
                PluginManagerTab::Updates => row.has_update,
                PluginManagerTab::Marketplace => true,
                PluginManagerTab::Settings => false,
            })
            .filter(|row| {
                self.active_tab == PluginManagerTab::Updates
                    || self.category.matches(row.category.as_deref())
            })
            .filter(|row| {
                if q.is_empty() {
                    return true;
                }
                row.name.to_ascii_lowercase().contains(&q)
                    || row.id.to_ascii_lowercase().contains(&q)
                    || row.description.to_ascii_lowercase().contains(&q)
                    || row
                        .extensions
                        .iter()
                        .any(|ext| ext.to_ascii_lowercase().contains(&q))
            })
            .collect();

        let tab_title = match self.active_tab {
            PluginManagerTab::Installed => s.pm_tab_installed,
            PluginManagerTab::Updates => s.pm_tab_updates,
            PluginManagerTab::Marketplace => s.pm_tab_marketplace,
            PluginManagerTab::Settings => s.pm_tab_settings,
        };

        let panel_hdr = island_panel_header(cx).child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(muted)
                        .child(tab_title),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(muted.opacity(0.8))
                        .child(format!("({})", filtered.len())),
                ),
        );

        let body_content: AnyElement = if self.loading_catalog
            && self.catalog.is_none()
            && self.active_tab != PluginManagerTab::Installed
        {
            div()
                .flex()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child(s.pm_loading_catalog)
                .into_any_element()
        } else if let Some(err) = &self.catalog_error
            && self.catalog.is_none()
            && self.active_tab != PluginManagerTab::Installed
        {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .gap_3()
                .p_6()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child(s.pm_catalog_error),
                )
                .child(
                    div()
                        .max_w(px(460.0))
                        .text_xs()
                        .text_color(muted)
                        .child(err.clone()),
                )
                .child(
                    Button::new("pm-retry-catalog")
                        .with_variant(ButtonVariant::Primary)
                        .compact()
                        .icon(LucideIcon::RefreshCw)
                        .label(s.pm_retry)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_catalog(true, cx);
                        })),
                )
                .into_any_element()
        } else if filtered.is_empty() {
            let empty_msg = if !q.is_empty() {
                s.pm_empty_search
            } else {
                match self.active_tab {
                    PluginManagerTab::Installed => s.pm_empty_installed,
                    PluginManagerTab::Updates => s.pm_empty_updates,
                    PluginManagerTab::Marketplace => s.pm_empty_marketplace,
                    PluginManagerTab::Settings => "",
                }
            };
            let core_banner = if self.active_tab == PluginManagerTab::Installed && q.is_empty() {
                self.render_core_pack_banner(all_rows, cx)
            } else {
                None
            };
            let mut empty_col = div()
                .flex()
                .flex_col()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .gap_4()
                .p_6()
                .child(div().text_sm().text_color(muted).child(empty_msg));
            if let Some(banner) = core_banner {
                empty_col = empty_col.child(div().w_full().max_w(px(560.0)).child(banner));
            }
            empty_col.into_any_element()
        } else {
            let mut list = div().flex().flex_col().gap_2().p_3().w_full();
            if self.active_tab == PluginManagerTab::Marketplace
                && q.is_empty()
                && self.category == CategoryFilter::All
                && let Some(banner) = self.render_core_pack_banner(all_rows, cx)
            {
                list = list.child(banner);
            }
            let card_bg = cx
                .theme()
                .secondary
                .opacity(if self.dark_mode { 0.24 } else { 0.22 });
            let hover_bg = cx
                .theme()
                .secondary
                .opacity(if self.dark_mode { 0.42 } else { 0.36 });
            let warn_fg = Hsla::from(rgb(if self.dark_mode { 0xFBBF24 } else { 0xD97706 }));
            let ok_fg = Hsla::from(rgb(if self.dark_mode { 0x34D399 } else { 0x059669 }));

            for row in filtered {
                let is_busy = self.busy_plugins.contains(&row.id);
                let icon_tok = category_icon(row.category.as_deref());

                let mut badges = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .flex_wrap();
                if row.official {
                    badges = badges.child(
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded_full()
                            .bg(accent_bg)
                            .text_size(px(10.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(accent_fg)
                            .child(s.pm_badge_official),
                    );
                }
                if row.bundled {
                    badges = badges.child(
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded_full()
                            .bg(cx.theme().secondary.opacity(0.65))
                            .text_size(px(10.0))
                            .text_color(muted)
                            .child(s.pm_badge_bundled),
                    );
                }

                let version_el =
                    if let (Some(cur), Some(lat)) = (&row.installed_version, &row.latest_version) {
                        if row.has_update {
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(warn_fg)
                                .child(format!("v{cur} → v{lat}"))
                        } else {
                            div()
                                .text_size(px(11.0))
                                .text_color(muted)
                                .child(format!("v{cur}"))
                        }
                    } else if let Some(cur) = &row.installed_version {
                        div()
                            .text_size(px(11.0))
                            .text_color(muted)
                            .child(format!("v{cur}"))
                    } else if let Some(lat) = &row.latest_version {
                        div()
                            .text_size(px(11.0))
                            .text_color(muted)
                            .child(format!("v{lat}"))
                    } else {
                        div()
                    };

                let mut meta_row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .flex_wrap();
                for ext in row.extensions.iter().take(6) {
                    meta_row = meta_row.child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(5.0))
                            .bg(cx.theme().background.opacity(0.7))
                            .border_1()
                            .border_color(border)
                            .text_size(px(10.0))
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(muted)
                            .child(format!(".{}", ext.trim_start_matches('.'))),
                    );
                }
                if let Some(asset) = &row.download_asset
                    && asset.size > 0
                {
                    meta_row = meta_row.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(muted)
                            .child(format_bytes(asset.size)),
                    );
                }

                // Right-side action buttons
                let mut btn_row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0();

                if let Some(home) = &row.homepage
                    && (home.starts_with("https://") || home.starts_with("http://"))
                {
                    let url = home.clone();
                    btn_row = btn_row.child(
                        Button::new(ElementId::Name(format!("pm-home-{}", row.id).into()))
                            .with_variant(ButtonVariant::Ghost)
                            .compact()
                            .icon(LucideIcon::ExternalLink)
                            .tooltip(s.pm_btn_homepage)
                            .on_click(cx.listener(move |_, _, _, _| {
                                let _ = native_platform().open_url(&url);
                            })),
                    );
                }

                if row.has_update
                    && let Some(asset) = row.download_asset.clone()
                {
                    let pid = row.id.clone();
                    let pname = row.name.clone();
                    btn_row = btn_row.child(
                        Button::new(ElementId::Name(format!("pm-upd-{}", row.id).into()))
                            .with_variant(ButtonVariant::Primary)
                            .compact()
                            .icon(LucideIcon::Download)
                            .label(if is_busy {
                                s.pm_btn_working
                            } else {
                                s.pm_btn_update
                            })
                            .disabled(is_busy || self.is_batch_running())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.install_or_update_plugin(
                                    pid.clone(),
                                    pname.clone(),
                                    asset.clone(),
                                    MutationKind::Update,
                                    cx,
                                );
                            })),
                    );
                } else if row.installed_version.is_some() {
                    btn_row = btn_row.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .px(px(7.0))
                            .py(px(3.0))
                            .rounded_md()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ok_fg)
                            .child(
                                Icon::new(LucideIcon::Check)
                                    .size(px(12.0))
                                    .text_color(ok_fg),
                            )
                            .child(s.pm_btn_installed),
                    );
                } else if let Some(asset) = row.download_asset.clone() {
                    let pid = row.id.clone();
                    let pname = row.name.clone();
                    btn_row = btn_row.child(
                        Button::new(ElementId::Name(format!("pm-inst-{}", row.id).into()))
                            .with_variant(ButtonVariant::Primary)
                            .compact()
                            .icon(LucideIcon::Download)
                            .label(if is_busy {
                                s.pm_btn_working
                            } else {
                                s.pm_btn_install
                            })
                            .disabled(is_busy || self.is_batch_running())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.install_or_update_plugin(
                                    pid.clone(),
                                    pname.clone(),
                                    asset.clone(),
                                    MutationKind::Install,
                                    cx,
                                );
                            })),
                    );
                }

                if row.installed_version.is_some() {
                    let pid = row.id.clone();
                    let pname = row.name.clone();
                    btn_row = btn_row.child(
                        Button::new(ElementId::Name(format!("pm-uninst-{}", row.id).into()))
                            .with_variant(ButtonVariant::Ghost)
                            .compact()
                            .icon(LucideIcon::Trash)
                            .tooltip(s.pm_btn_uninstall)
                            .disabled(is_busy || self.is_batch_running())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.uninstall_plugin(pid.clone(), pname.clone(), cx);
                            })),
                    );
                }

                let card = div()
                    .id(ElementId::Name(format!("pm-card-{}", row.id).into()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .w_full()
                    .px_3()
                    .py(px(10.0))
                    .rounded(px(10.0))
                    .bg(card_bg)
                    .border_1()
                    .border_color(border)
                    .hover(move |st| st.bg(hover_bg))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap_3()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                div()
                                    .w(px(34.0))
                                    .h(px(34.0))
                                    .rounded(px(9.0))
                                    .bg(accent_bg)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .mt(px(2.0))
                                    .child(
                                        Icon::new(icon_tok).size(px(16.0)).text_color(accent_fg),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_2()
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(fg)
                                                    .child(row.name.clone()),
                                            )
                                            .child(version_el)
                                            .child(badges),
                                    )
                                    .when(!row.description.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .text_xs()
                                                .text_color(muted)
                                                .child(row.description.clone()),
                                        )
                                    })
                                    .child(meta_row),
                            ),
                    )
                    .child(btn_row);

                list = list.child(card);
            }

            let viewport = div()
                .id("pm-list-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_y_scroll()
                .track_scroll(&self.list_scroll_handle)
                .child(list);

            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .child(viewport)
                .child(Scrollbar::vertical(&self.list_scroll_handle))
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .child(panel_hdr)
            .child(body_content)
            .into_any_element()
    }

    fn render_settings_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();
        let fg = cx.theme().foreground;
        let panel_hdr = island_panel_header(cx).child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(s.pm_tab_settings),
        );

        let e_auto = cx.entity().clone();
        let e_theme = cx.entity().clone();
        let e_lang = cx.entity().clone();
        let e_rec = cx.entity().clone();
        let e_clr = cx.entity().clone();
        let e_rst = cx.entity().clone();
        let e_rst_all = cx.entity().clone();

        let body = render_settings_panel(
            &self.settings,
            self.locale,
            self.theme_pref,
            self.dark_mode,
            SettingsCallbacks {
                on_toggle_autostart: Box::new(move |_, cx| {
                    e_auto.update(cx, |this, cx| {
                        let next = !this.settings.autostart;
                        let s = this.locale.strings();
                        match native_platform().set_autostart(next) {
                            Ok(()) => {
                                this.settings.autostart = next;
                                this.status_notice = Some(s.toast_saved.to_string());
                            }
                            Err(err) => {
                                this.status_notice = Some(format!("{} {err}", s.toast_save_failed));
                            }
                        }
                        cx.notify();
                    });
                }),
                on_set_theme: Box::new(move |mode, window, cx| {
                    e_theme.update(cx, |this, cx| {
                        let mut cfg = AppConfig::load();
                        cfg.theme = mode;
                        let s = this.locale.strings();
                        if let Err(err) = cfg.save() {
                            this.status_notice = Some(format!("{} {err}", s.toast_save_failed));
                        } else {
                            this.theme_pref = mode;
                            let resolved = resolve_theme_mode(mode, window.appearance());
                            this.dark_mode = resolved.is_dark();
                            Theme::change(resolved, Some(window), cx);
                            native_platform().set_overlay_dark_mode(this.raw_hwnd, this.dark_mode);
                            let cmd = DaemonCommand::SetTheme { mode };
                            let _ = send_message(&viewer_endpoint(), &cmd);
                            broadcast_reload_config();
                            this.status_notice = Some(s.toast_saved.to_string());
                        }
                        cx.notify();
                    });
                }),
                on_set_language: Box::new(move |tag, window, cx| {
                    e_lang.update(cx, |this, cx| {
                        let mut cfg = AppConfig::load();
                        cfg.language = tag.clone();
                        let s_prev = this.locale.strings();
                        if let Err(err) = cfg.save() {
                            this.status_notice =
                                Some(format!("{} {err}", s_prev.toast_save_failed));
                        } else {
                            this.settings.language_override = tag.clone();
                            this.locale = match tag.as_deref().and_then(Locale::from_tag) {
                                Some(loc) => loc,
                                None => Locale::detect_system(),
                            };
                            let s = this.locale.strings();
                            window.set_window_title(&format!("Glimpse — {}", s.pm_window_title));
                            this.search_input.update(cx, |input, cx| {
                                input.set_placeholder(s.pm_search_placeholder, window, cx);
                            });
                            let cmd = DaemonCommand::SetLocale { tag };
                            let _ = send_message(&viewer_endpoint(), &cmd);
                            broadcast_reload_config();
                            this.status_notice = Some(s.toast_saved.to_string());
                        }
                        cx.notify();
                    });
                }),
                on_start_record: Box::new(move |slot, window, cx| {
                    e_rec.update(cx, |this, cx| {
                        if this.settings.recording_slot == Some(slot) {
                            this.settings.recording_slot = None;
                        } else {
                            this.settings.recording_slot = Some(slot);
                            window.focus(&this.focus_handle, cx);
                        }
                        this.settings.validation_error = None;
                        cx.notify();
                    });
                }),
                on_clear_global: Box::new(move |_, cx| {
                    e_clr.update(cx, |this, cx| {
                        let s = this.locale.strings();
                        this.status_notice = this.settings.clear_global_hotkey(s);
                        cx.notify();
                    });
                }),
                on_reset_slot: Box::new(move |slot, _, cx| {
                    e_rst.update(cx, |this, cx| {
                        let s = this.locale.strings();
                        this.status_notice = this.settings.reset_slot(slot, s);
                        cx.notify();
                    });
                }),
                on_reset_all: Box::new(move |_, cx| {
                    e_rst_all.update(cx, |this, cx| {
                        let s = this.locale.strings();
                        this.status_notice = this.settings.reset_all_hotkeys(s);
                        cx.notify();
                    });
                }),
            },
            cx,
        );

        div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .child(panel_hdr)
            .child(body)
            .into_any_element()
    }
}

impl Render for PluginManagerWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let all_rows = self.build_merged_rows();
        let header = self.render_header(window, cx);
        let sidebar = self.render_sidebar(&all_rows, cx);
        let content = if self.active_tab == PluginManagerTab::Settings {
            self.render_settings_tab(cx)
        } else {
            self.render_plugin_list(&all_rows, cx)
        };

        let workspace = render_island_workspace(
            vec![
                IslandPane::left_sidebar("pm-nav", 204.0, 180.0, 260.0, sidebar),
                IslandPane::center("pm-content", content),
            ],
            None,
            |_, _, _, _, _, _, _, _| {},
            cx,
        );

        let mut root = div()
            .id("glimpse-plugin-manager-root")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                if this.active_tab == PluginManagerTab::Settings
                    && this.settings.recording_slot.is_some()
                {
                    let s = this.locale.strings();
                    if let KeyRecordOutcome::Updated { notice } =
                        this.settings.handle_key_down(ev, s)
                    {
                        if let Some(msg) = notice {
                            this.status_notice = Some(msg);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }
                }
            }))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .p_2()
            .gap_2()
            .bg(island_canvas_bg(cx))
            .child(header)
            .child(workspace);

        if let Some(notice) = &self.status_notice {
            let text = notice.clone();
            root = root.child(
                div()
                    .id("pm-status-toast")
                    .absolute()
                    .bottom(px(18.0))
                    .right(px(18.0))
                    .px_3()
                    .py_1()
                    .rounded_full()
                    .bg(cx.theme().foreground.opacity(0.9))
                    .text_xs()
                    .text_color(cx.theme().background)
                    .shadow_md()
                    .cursor_pointer()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.status_notice = None;
                        cx.notify();
                    }))
                    .child(text),
            );
        }

        root
    }
}

fn load_installed_sorted() -> Vec<InstalledPlugin> {
    let mut list = PluginRegistry::load_default().list().to_vec();
    list.sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
    list
}

fn row_from_registry(
    entry: &RegistryPluginEntry,
    local: Option<&InstalledPlugin>,
    locale: Locale,
) -> DisplayPluginRow {
    let installed_version = local.map(|p| p.manifest.version.clone());
    let latest_version = entry.latest_version.clone();
    let download_asset = entry.current_platform_asset().cloned();
    let has_update = match (&installed_version, &latest_version, &download_asset) {
        (Some(cur), Some(lat), Some(_)) => compare_semver(lat, cur).is_gt(),
        _ => false,
    };

    let mut extensions = entry.extensions.clone();
    if extensions.is_empty()
        && let Some(p) = local
    {
        extensions = p
            .manifest
            .capabilities
            .iter()
            .flat_map(|c| c.extensions.iter().cloned())
            .take(8)
            .collect();
    }

    let description = {
        let d = entry.localized_description(locale);
        if !d.is_empty() {
            d.to_string()
        } else {
            local
                .map(|p| p.manifest.description.clone())
                .unwrap_or_default()
        }
    };

    DisplayPluginRow {
        id: entry.id.clone(),
        name: entry.localized_name(locale).to_string(),
        description,
        category: entry.category.clone(),
        extensions,
        homepage: if entry.homepage.is_empty() {
            local.and_then(|p| p.manifest.repository.clone())
        } else {
            Some(entry.homepage.clone())
        },
        bundled: entry.bundled,
        official: entry.repo.eq_ignore_ascii_case("RainVice/glimpse-plugin"),
        installed_version,
        latest_version,
        download_asset,
        has_update,
    }
}

fn category_icon(category: Option<&str>) -> LucideIcon {
    match category.unwrap_or("").to_ascii_lowercase().as_str() {
        "document" | "documents" => LucideIcon::File,
        "media" => LucideIcon::Image,
        "developer" => LucideIcon::Code,
        "archive" | "files" => LucideIcon::Archive,
        "office" | "design" => LucideIcon::Table,
        _ => LucideIcon::Package,
    }
}

/// Signals any running preview viewer to terminate `glimpse-worker` so Windows releases `.dll` locks.
fn release_preview_workers() {
    if send_message(&viewer_endpoint(), &DaemonCommand::ReleaseWorkers).is_ok() {
        std::thread::sleep(Duration::from_millis(120));
    }
}

/// Signals the preview viewer to clear caches & reload plugins, and notifies Daemon to refresh its badge.
fn notify_plugins_reloaded() {
    let _ = send_message(&viewer_endpoint(), &DaemonCommand::ReloadPlugins);
    let _ = send_message(&daemon_endpoint(), &DaemonCommand::RefreshUpdates);
}

fn download_and_extract_single(plugin_id: &str, asset: &ReleaseAsset) -> anyhow::Result<String> {
    let dl_path = std::env::temp_dir()
        .join("GlimpsePluginDownloads")
        .join(format!("{plugin_id}.glimpseplugin"));
    download_verified_to_file(&asset.url, &dl_path, asset.sha256.as_deref())?;
    let plugins_dir = default_plugins_dir();
    let installed = glimpse_plugin::install_package(&dl_path, &plugins_dir)?;
    let _ = fs::remove_file(&dl_path);
    info!(id = %installed.manifest.id, version = %installed.manifest.version, "installed plugin from marketplace");
    Ok(installed.manifest.version)
}

fn perform_plugin_download_and_install(
    plugin_id: &str,
    asset: &ReleaseAsset,
) -> anyhow::Result<String> {
    release_preview_workers();
    let ver = download_and_extract_single(plugin_id, asset)?;
    notify_plugins_reloaded();
    Ok(ver)
}

fn perform_plugin_uninstall(plugin_id: &str) -> anyhow::Result<()> {
    release_preview_workers();
    let plugins_dir = default_plugins_dir();
    if let Err(err) = glimpse_plugin::uninstall_plugin(plugin_id, &plugins_dir) {
        warn!(id = plugin_id, error = %err, "plugin uninstall failed");
        return Err(err);
    }
    notify_plugins_reloaded();
    info!(id = plugin_id, "uninstalled plugin");
    Ok(())
}
