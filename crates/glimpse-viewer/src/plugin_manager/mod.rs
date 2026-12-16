mod cards;
mod tasks;

use std::{
    collections::{HashMap, HashSet},
    fs,
    sync::{Arc, mpsc},
};

use glimpse_core::{
    AppConfig, CURRENT_APP_VERSION, Locale, PluginManagerTab, PluginRegistryIndex,
    RegistryPluginEntry, ReleaseAsset, ThemePreference, compare_semver, default_plugins_dir,
};
use glimpse_ipc::{DaemonCommand, daemon_endpoint, send_message};
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_plugin::{InstalledPlugin, PluginRegistry};
use glimpse_ui::{IconName as LucideIcon, *};

use crate::{
    ipc_queue::{AsyncIpcQueue, AsyncWakeSignal, extract_raw_window_handle},
    settings_view::{KeyRecordOutcome, SettingsState},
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BatchKind {
    CorePack,
    UpdateAll,
    CleanRetired,
}

#[derive(Debug, Clone)]
struct BatchProgress {
    done: usize,
    total: usize,
    current_name: String,
    kind: BatchKind,
}

#[derive(Debug)]
enum ManagerAsyncResult {
    CatalogLoaded {
        manual: bool,
        result: Result<PluginRegistryIndex, String>,
    },
    AppUpdateChecked(Result<glimpse_updater::AppUpdateCheck, String>),
    AppUpdateLaunched(Result<glimpse_updater::AppUpdateLaunch, String>),
    PluginMutated {
        plugin_id: String,
        plugin_name: String,
        kind: MutationKind,
        result: Result<String, String>,
    },
    BatchProgress(BatchProgress),
    BatchCompleted {
        installed_count: usize,
        kind: BatchKind,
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
    retired_builtin: bool,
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
    async_wake: Arc<AsyncWakeSignal>,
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
        Theme::apply_config(&config, window.appearance(), cx);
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
                    Theme::set_mode(mode, cx);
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
        let async_wake = AsyncWakeSignal::new();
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
            async_wake: async_wake.clone(),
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

        // 2. Event-driven background result receiver (0 timers, 0% idle CPU).
        cx.spawn_in(window, async move |weak_self, cx| {
            loop {
                async_wake.wait().await;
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
        !self.busy_plugins.is_empty()
            || self.batch_progress.is_some()
            || matches!(
                self.settings.app_update,
                crate::settings_view::AppUpdateUiState::Downloading(_)
            )
    }

    /// Handles close requests from both the custom `×` button and OS window close.
    /// Hides the OS window immediately (<1ms) so close feels instantaneous even while GPU/DWM
    /// teardown finishes or background plugin installs continue cleanly.
    fn request_close(&mut self, cx: &mut Context<Self>) -> bool {
        native_platform().hide_standard_window(self.raw_hwnd);
        if !self.has_active_tasks() {
            cx.quit();
            return true;
        }
        self.hidden_for_background = true;
        self.background_had_error = false;
        let body = self.locale.strings().pm_bg_install_running.to_string();
        std::thread::spawn(move || {
            let _ = send_message(
                &daemon_endpoint(),
                &DaemonCommand::Notify {
                    title: "Glimpse".to_string(),
                    body,
                    open_plugin_manager: true,
                },
            );
        });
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
                Theme::set_mode(resolved, cx);
                native_platform().set_overlay_dark_mode(self.raw_hwnd, self.dark_mode);
                cx.notify();
                true
            }
            DaemonCommand::Quit => {
                native_platform().hide_standard_window(self.raw_hwnd);
                cx.quit();
                false
            }
            _ => true,
        }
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
                if glimpse_core::is_retired_builtin_plugin(&entry.id) {
                    continue;
                }
                seen_ids.insert(entry.id.clone());
                rows.push(row_from_registry(
                    entry,
                    installed_map.get(entry.id.as_str()).copied(),
                    self.locale,
                ));
            }
        }

        // Also include locally installed third-party or retired built-in plugins not in remote index.json.
        for local in &self.installed {
            if seen_ids.contains(&local.manifest.id) {
                continue;
            }
            let retired_builtin = glimpse_core::is_retired_builtin_plugin(&local.manifest.id);
            let exts: Vec<String> = local
                .manifest
                .capabilities
                .iter()
                .flat_map(|c| c.extensions.iter().cloned())
                .take(8)
                .collect();
            let description = if retired_builtin {
                self.locale
                    .tr(
                        "该格式现已内置于 Glimpse 主程序，此旧版外部插件已自动停用，可直接卸载释放空间。",
                        "該格式現已內建於 Glimpse 主程式，此舊版外部外掛已自動停用，可直接解除安裝釋放空間。",
                        "この形式は Glimpse 本体に内蔵済みのため旧プラグインは自動無効化されています。安全に削除できます。",
                        "Now built directly into Glimpse core. This legacy external plugin is disabled automatically and can be safely uninstalled.",
                    )
                    .to_string()
            } else {
                local.manifest.description.clone()
            };
            rows.push(DisplayPluginRow {
                id: local.manifest.id.clone(),
                name: local.manifest.name.clone(),
                description,
                category: None,
                extensions: exts,
                homepage: local.manifest.repository.clone(),
                bundled: false,
                official: retired_builtin
                    || local
                        .manifest
                        .repository
                        .as_deref()
                        .is_some_and(|r| r.contains("RainVice/glimpse-plugin")),
                retired_builtin,
                installed_version: Some(local.manifest.version.clone()),
                latest_version: None,
                download_asset: None,
                has_update: false,
            });
        }

        rows.sort_by(|a, b| {
            b.has_update
                .cmp(&a.has_update)
                .then_with(|| b.retired_builtin.cmp(&a.retired_builtin))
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
        let is_settings = self.active_tab == PluginManagerTab::Settings;
        let update_count = self.count_updates();
        let has_update_btn = update_count > 0 && !is_settings;
        let viewport_w: f32 = window.viewport_size().width.into();
        let layout = PluginManagerHeaderLayout::compute(viewport_w, is_settings, has_update_btn);

        // Zone 1: Dedicated non-interactive drag strip (shrinks cleanly; hides version badge when narrow)
        let mut drag_strip = div()
            .id("pm-hdr-drag")
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_1()
            .h_full()
            .min_w(px(72.0))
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
                    .min_w(px(0.0))
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .truncate()
                    .child(s.pm_window_title),
            );

        if layout.show_version_badge {
            drag_strip = drag_strip.child(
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
        }

        #[cfg(not(target_os = "windows"))]
        let drag_strip = drag_strip.on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                if ev.click_count == 2 {
                    if !native_platform().toggle_maximize_window(this.raw_hwnd) {
                        window.zoom_window();
                    }
                    cx.notify();
                } else {
                    window.start_window_move();
                }
            }),
        );

        // Zone 2: Responsive middle toolbar (strictly bounded so it never squeezes window controls)
        let toolbar = if !is_settings {
            let mut bar = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w(px(layout.search_width))
                        .min_w(px(110.0))
                        .flex_shrink(1.0)
                        .child(Input::new(&self.search_input).small()),
                );

            if has_update_btn {
                let (label, tooltip) = if let Some(bp) = self
                    .batch_progress
                    .as_ref()
                    .filter(|b| b.kind == BatchKind::UpdateAll)
                {
                    let compact = format!("{} ({}/{})", s.pm_batch_progress, bp.done + 1, bp.total);
                    let full = format!("{compact} · {}", bp.current_name);
                    (compact, Some(full))
                } else {
                    (format!("{} ({update_count})", s.pm_btn_update_all), None)
                };
                let mut btn = Button::new("pm-btn-update-all")
                    .with_variant(ButtonVariant::Primary)
                    .compact()
                    .icon(LucideIcon::Download)
                    .label(label)
                    .disabled(self.is_batch_running())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.update_all_plugins(cx);
                    }));
                if let Some(tip) = tooltip {
                    btn = btn.tooltip(tip);
                }
                bar = bar.child(div().flex_shrink_0().child(btn));
            }

            let check_text = if self.loading_catalog {
                s.pm_btn_checking
            } else {
                s.pm_btn_check_updates
            };
            let mut check_btn = Button::new("pm-btn-check")
                .with_variant(ButtonVariant::Ghost)
                .compact()
                .icon(LucideIcon::RefreshCw)
                .disabled(self.loading_catalog)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.refresh_catalog(true, cx);
                }));
            if layout.show_check_label {
                check_btn = check_btn.label(check_text);
            } else {
                check_btn = check_btn.tooltip(check_text);
            }

            bar = bar.child(div().flex_shrink_0().child(check_btn)).child(
                div().flex_shrink_0().child(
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
                ),
            );
            Some(bar)
        } else {
            None
        };

        // Zone 3: Pinned window controls (physically isolated with `flex_shrink_0` — never clipped)
        let mut window_controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .flex_shrink_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        if !is_settings {
            window_controls = window_controls.child(
                div()
                    .w(px(1.0))
                    .h(px(16.0))
                    .mx(px(2.0))
                    .bg(border)
                    .flex_shrink_0(),
            );
        }

        window_controls = window_controls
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
                    .on_click(cx.listener(|this, _, window, cx| {
                        if !native_platform().toggle_maximize_window(this.raw_hwnd) {
                            window.zoom_window();
                        }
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

        let mut header_bar = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .px_2()
            .h(cx.theme().bar_height())
            .flex_shrink_0()
            .child(drag_strip);
        if let Some(bar) = toolbar {
            header_bar = header_bar.child(bar);
        }
        header_bar.child(window_controls).into_any_element()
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

        let workspace = render_framed_workspace(
            FrameStyle::FramePaper,
            vec![
                WorkspacePane::frame_rail("pm-nav", 204.0, sidebar),
                WorkspacePane::center("pm-content", content),
            ],
            None,
            |_, _, _, _, _, _, _, _| {},
            cx,
        );

        let gap = cx.theme().paper_gap();
        let mut root = frame_root(cx)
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
            .px(gap)
            .pb(gap)
            .gap(gap)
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
        retired_builtin: false,
        installed_version,
        latest_version,
        download_asset,
        has_update,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct PluginManagerHeaderLayout {
    show_version_badge: bool,
    show_check_label: bool,
    search_width: f32,
}

impl PluginManagerHeaderLayout {
    fn compute(viewport_w: f32, is_settings: bool, has_update_btn: bool) -> Self {
        let w = if viewport_w.is_finite() && viewport_w > 0.0 {
            viewport_w
        } else {
            940.0
        };
        if is_settings {
            return Self {
                show_version_badge: w >= 720.0,
                show_check_label: false,
                search_width: 0.0,
            };
        }
        let show_version_badge = if has_update_btn {
            w >= 920.0
        } else {
            w >= 800.0
        };
        let show_check_label = if has_update_btn {
            w >= 960.0
        } else {
            w >= 840.0
        };
        let search_width = if w >= 980.0 {
            200.0
        } else if w >= 840.0 {
            156.0
        } else {
            124.0
        };
        Self {
            show_version_badge,
            show_check_label,
            search_width,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PluginManagerHeaderLayout;

    #[test]
    fn header_layout_fits_min_window_width_without_clipping_window_controls() {
        let narrow = PluginManagerHeaderLayout::compute(680.0, false, true);
        assert!(!narrow.show_version_badge);
        assert!(!narrow.show_check_label);
        assert!(narrow.search_width <= 130.0);

        // Conservative worst-case pixel budget at 680px viewport (648px inner card width):
        // drag_strip(72) + toolbar(search + update_btn(120) + check_icon(28) + folder(28) + gaps(18))
        // + window_controls(96) + outer gaps(16) must stay comfortably below 648px.
        let worst_case_px = 72.0 + (narrow.search_width + 120.0 + 28.0 + 28.0 + 18.0) + 96.0 + 16.0;
        assert!(
            worst_case_px < 648.0,
            "narrow header budget exceeded card width: {worst_case_px}px"
        );
    }

    #[test]
    fn header_layout_expands_labels_on_wide_viewports() {
        let wide = PluginManagerHeaderLayout::compute(1080.0, false, true);
        assert!(wide.show_version_badge);
        assert!(wide.show_check_label);
        assert_eq!(wide.search_width, 200.0);

        let settings = PluginManagerHeaderLayout::compute(740.0, true, false);
        assert!(settings.show_version_badge);
        assert!(!settings.show_check_label);
    }
}
