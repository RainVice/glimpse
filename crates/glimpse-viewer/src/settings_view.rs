use glimpse_core::{
    AppConfig, AppUpdateManifest, CURRENT_APP_VERSION, DEFAULT_IDLE_EXIT_SECS, HotkeyConfig,
    HotkeyModifiers, HotkeySlot, HotkeySpec, HotkeyValidationError, Locale, Strings,
    ThemePreference, UiDensity, normalize_key_name, validate_for_slot,
};
use glimpse_ipc::{DaemonCommand, daemon_endpoint, send_message, viewer_endpoint};
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_ui::{IconName as LucideIcon, prelude::FluentBuilder as _, *};

use crate::ui_runtime::{active_accent_colors, primary_accent_variant};

/// Live state of manual Glimpse core update checks & installs inside the Settings tab.
#[derive(Debug, Clone, Default)]
pub enum AppUpdateUiState {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available(Box<AppUpdateManifest>),
    Downloading(String),
    Launching,
    Error(String),
}

/// State owned by [`crate::plugin_manager::PluginManagerWindow`] for the Settings tab.
pub struct SettingsState {
    pub autostart: bool,
    pub idle_exit_secs: u64,
    pub auto_check_updates: bool,
    pub app_update: AppUpdateUiState,
    pub hotkeys: HotkeyConfig,
    pub language_override: Option<String>,
    pub ui_density: UiDensity,
    pub recording_slot: Option<HotkeySlot>,
    pub validation_error: Option<String>,
    pub scroll_handle: ScrollHandle,
}

pub enum KeyRecordOutcome {
    Ignored,
    Updated { notice: Option<String> },
}

pub(crate) fn next_idle_exit_secs(current: u64) -> u64 {
    if current > 0 {
        0
    } else {
        DEFAULT_IDLE_EXIT_SECS
    }
}

fn persist_config_and_broadcast(
    mutate: impl FnOnce(&mut AppConfig),
    s: &Strings,
) -> Result<String, String> {
    let mut cfg = AppConfig::load();
    mutate(&mut cfg);
    match cfg.save() {
        Ok(()) => {
            broadcast_reload_config();
            Ok(s.toast_saved.to_string())
        }
        Err(err) => Err(format!("{} {err}", s.toast_save_failed)),
    }
}

impl SettingsState {
    pub fn load() -> Self {
        let cfg = AppConfig::load();
        Self {
            autostart: native_platform().is_autostart_enabled(),
            idle_exit_secs: cfg.idle_exit_secs,
            auto_check_updates: cfg.auto_check_updates,
            app_update: AppUpdateUiState::Idle,
            hotkeys: cfg.hotkeys,
            language_override: cfg.language,
            ui_density: cfg.density,
            recording_slot: None,
            validation_error: None,
            scroll_handle: ScrollHandle::new(),
        }
    }

    pub fn refresh_from_disk(&mut self) {
        let cfg = AppConfig::load();
        self.autostart = native_platform().is_autostart_enabled();
        self.idle_exit_secs = cfg.idle_exit_secs;
        self.auto_check_updates = cfg.auto_check_updates;
        self.hotkeys = cfg.hotkeys;
        self.language_override = cfg.language;
        self.ui_density = cfg.density;
        self.recording_slot = None;
        self.validation_error = None;
    }

    pub fn idle_exit_enabled(&self) -> bool {
        self.idle_exit_secs > 0
    }

    pub fn toggle_idle_exit(&mut self, s: &Strings) -> Option<String> {
        let next = next_idle_exit_secs(self.idle_exit_secs);
        match persist_config_and_broadcast(|cfg| cfg.idle_exit_secs = next, s) {
            Ok(msg) => {
                self.idle_exit_secs = next;
                Some(msg)
            }
            Err(msg) => Some(msg),
        }
    }

    pub fn toggle_auto_check_updates(&mut self, s: &Strings) -> Option<String> {
        let next = !self.auto_check_updates;
        match persist_config_and_broadcast(|cfg| cfg.auto_check_updates = next, s) {
            Ok(msg) => {
                self.auto_check_updates = next;
                Some(msg)
            }
            Err(msg) => Some(msg),
        }
    }

    /// Processes a root-level `KeyDownEvent` while a shortcut pill is actively recording.
    pub fn handle_key_down(&mut self, ev: &KeyDownEvent, s: &Strings) -> KeyRecordOutcome {
        let Some(slot) = self.recording_slot else {
            return KeyRecordOutcome::Ignored;
        };

        let ks = &ev.keystroke;
        let mods = HotkeyModifiers {
            ctrl: ks.modifiers.control,
            alt: ks.modifiers.alt,
            shift: ks.modifiers.shift,
            meta: ks.modifiers.platform,
        };

        // Bare Escape cancels recording immediately.
        if mods.is_empty() && ks.key.eq_ignore_ascii_case("escape") {
            self.recording_slot = None;
            self.validation_error = None;
            return KeyRecordOutcome::Updated { notice: None };
        }

        // Bare Backspace clears the global trigger shortcut (disabling the global hook).
        if slot == HotkeySlot::GlobalPreview
            && mods.is_empty()
            && ks.key.eq_ignore_ascii_case("backspace")
        {
            self.hotkeys.set(slot, None);
            self.recording_slot = None;
            self.validation_error = None;
            let notice = self.persist_hotkeys_and_broadcast(s);
            return KeyRecordOutcome::Updated { notice };
        }

        // Ignore lone modifier presses (Shift/Ctrl/Alt/Meta).
        let Some(norm_key) = normalize_key_name(&ks.key) else {
            return KeyRecordOutcome::Updated { notice: None };
        };

        let spec = HotkeySpec {
            modifiers: mods,
            key: norm_key,
        };

        if let Err(err) = validate_for_slot(slot, &spec) {
            self.validation_error = Some(match err {
                HotkeyValidationError::Reserved => s.settings_shortcut_reserved.to_string(),
                HotkeyValidationError::NeedsModifier => s.settings_shortcut_needs_mod.to_string(),
            });
            return KeyRecordOutcome::Updated { notice: None };
        }

        if let Some(conflict) = self.hotkeys.find_conflict(slot, &spec) {
            self.validation_error = Some(format!(
                "{}{}",
                s.settings_shortcut_conflict_prefix,
                slot_label(s, conflict)
            ));
            return KeyRecordOutcome::Updated { notice: None };
        }

        self.hotkeys.set(slot, Some(&spec));
        self.recording_slot = None;
        self.validation_error = None;
        let notice = self.persist_hotkeys_and_broadcast(s);
        KeyRecordOutcome::Updated { notice }
    }

    pub fn clear_global_hotkey(&mut self, s: &Strings) -> Option<String> {
        self.hotkeys.set(HotkeySlot::GlobalPreview, None);
        self.recording_slot = None;
        self.validation_error = None;
        self.persist_hotkeys_and_broadcast(s)
    }

    pub fn reset_slot(&mut self, slot: HotkeySlot, s: &Strings) -> Option<String> {
        self.hotkeys.reset_slot(slot);
        if self.recording_slot == Some(slot) {
            self.recording_slot = None;
        }
        self.validation_error = None;
        self.persist_hotkeys_and_broadcast(s)
    }

    pub fn reset_all_hotkeys(&mut self, s: &Strings) -> Option<String> {
        self.hotkeys = HotkeyConfig::default();
        self.recording_slot = None;
        self.validation_error = None;
        self.persist_hotkeys_and_broadcast(s)
    }

    fn persist_hotkeys_and_broadcast(&self, s: &Strings) -> Option<String> {
        let hotkeys = self.hotkeys.clone();
        Some(
            persist_config_and_broadcast(|cfg| cfg.hotkeys = hotkeys, s)
                .unwrap_or_else(std::convert::identity),
        )
    }
}

pub fn broadcast_reload_config() {
    let _ = send_message(&daemon_endpoint(), &DaemonCommand::ReloadConfig);
    let _ = send_message(&viewer_endpoint(), &DaemonCommand::ReloadConfig);
}

pub fn slot_label(s: &Strings, slot: HotkeySlot) -> &'static str {
    match slot {
        HotkeySlot::GlobalPreview => s.hk_global_preview,
        HotkeySlot::ToggleSearch => s.hk_toggle_search,
        HotkeySlot::GoToLine => s.hk_goto_line,
        HotkeySlot::ToggleInspector => s.hk_toggle_inspector,
        HotkeySlot::TogglePin => s.hk_toggle_pin,
        HotkeySlot::ToggleTopmost => s.hk_toggle_topmost,
        HotkeySlot::ToggleFullscreen => s.hk_toggle_fullscreen,
        HotkeySlot::OpenDefault => s.hk_open_default,
        HotkeySlot::ToggleWordWrap => s.hk_toggle_word_wrap,
        HotkeySlot::ZoomIn => s.hk_zoom_in,
        HotkeySlot::ZoomOut => s.hk_zoom_out,
        HotkeySlot::ZoomReset => s.hk_zoom_reset,
    }
}

pub type WindowActionCb = Box<dyn Fn(&mut Window, &mut App) + 'static>;
pub type ThemeChangeCb = Box<dyn Fn(ThemePreference, &mut Window, &mut App) + 'static>;
pub type DensityChangeCb = Box<dyn Fn(UiDensity, &mut Window, &mut App) + 'static>;
pub type LanguageChangeCb = Box<dyn Fn(Option<String>, &mut Window, &mut App) + 'static>;
pub type HotkeySlotCb = Box<dyn Fn(HotkeySlot, &mut Window, &mut App) + 'static>;

pub struct SettingsCallbacks {
    pub on_toggle_autostart: WindowActionCb,
    pub on_toggle_idle_exit: WindowActionCb,
    pub on_toggle_auto_check: WindowActionCb,
    pub on_check_app_update: WindowActionCb,
    pub on_install_app_update: WindowActionCb,
    pub on_set_theme: ThemeChangeCb,
    pub on_set_density: DensityChangeCb,
    pub on_set_language: LanguageChangeCb,
    pub on_start_record: HotkeySlotCb,
    pub on_clear_global: WindowActionCb,
    pub on_reset_slot: HotkeySlotCb,
    pub on_reset_all: WindowActionCb,
}

/// Renders the Settings tab (General + Software Updates + Custom Shortcuts) inside the manager pane.
pub fn render_settings_panel(
    state: &SettingsState,
    locale: Locale,
    theme_pref: ThemePreference,
    dark_mode: bool,
    cbs: SettingsCallbacks,
    cx: &App,
) -> AnyElement {
    let s = locale.strings();
    let t = cx.theme();
    let fg = t.ink;
    let muted = t.subtle;
    let border = t.line;
    let card_bg = t.wash;
    let hover_bg = t.wash_strong;
    let (accent_base, accent_fg, accent_bg) = active_accent_colors(cx);
    let ok_fg = t.ok;
    let warn_bg = t.danger_surface;
    let warn_fg = t.danger;
    let _ = dark_mode;

    let on_toggle_autostart = std::rc::Rc::new(cbs.on_toggle_autostart);
    let on_toggle_idle_exit = std::rc::Rc::new(cbs.on_toggle_idle_exit);
    let on_toggle_auto_check = std::rc::Rc::new(cbs.on_toggle_auto_check);
    let on_check_app_update = std::rc::Rc::new(cbs.on_check_app_update);
    let on_install_app_update = std::rc::Rc::new(cbs.on_install_app_update);
    let on_set_theme = std::rc::Rc::new(cbs.on_set_theme);
    let on_set_density = std::rc::Rc::new(cbs.on_set_density);
    let on_set_language = std::rc::Rc::new(cbs.on_set_language);
    let on_start_record = std::rc::Rc::new(cbs.on_start_record);
    let on_clear_global = std::rc::Rc::new(cbs.on_clear_global);
    let on_reset_slot = std::rc::Rc::new(cbs.on_reset_slot);
    let on_reset_all = std::rc::Rc::new(cbs.on_reset_all);

    let toggle_off_bg = t.wash_strong;
    let render_toggle = |id: &'static str, enabled: bool, cb: std::rc::Rc<WindowActionCb>| {
        div()
            .id(id)
            .flex()
            .flex_row()
            .items_center()
            .w(px(40.0))
            .h(px(22.0))
            .p(px(2.0))
            .rounded_full()
            .bg(if enabled { accent_base } else { toggle_off_bg })
            .cursor_pointer()
            .when(enabled, |d| d.justify_end())
            .when(!enabled, |d| d.justify_start())
            .on_click(move |_, window, cx| cb(window, cx))
            .child(
                div()
                    .w(px(18.0))
                    .h(px(18.0))
                    .rounded_full()
                    .bg(if enabled { t.on_signal } else { t.overlay })
                    .shadow_sm(),
            )
    };

    // ── Card 1: General Settings ────────────────────────────────────────────────────────────────
    let autostart_switch = render_toggle(
        "settings-autostart-switch",
        state.autostart,
        on_toggle_autostart,
    );
    let idle_exit_switch = render_toggle(
        "settings-idle-exit-switch",
        state.idle_exit_enabled(),
        on_toggle_idle_exit,
    );

    let theme_options = [
        (
            ThemePreference::System,
            s.tray_theme_system,
            LucideIcon::Monitor,
        ),
        (ThemePreference::Light, s.tray_theme_light, LucideIcon::Sun),
        (ThemePreference::Dark, s.tray_theme_dark, LucideIcon::Moon),
        (ThemePreference::Gray, s.tray_theme_gray, LucideIcon::Eye),
    ];
    let mut theme_seg = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(px(8.0))
        .bg(t.wash)
        .border_1()
        .border_color(border);
    for (pref, lbl, icon) in theme_options {
        let active = theme_pref == pref;
        let cb = on_set_theme.clone();
        theme_seg = theme_seg.child(
            div()
                .id(ElementId::Name(format!("settings-theme-{pref:?}").into()))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(5.0))
                .px(px(9.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .text_xs()
                .text_color(if active { accent_fg } else { fg })
                .when(active, |d| {
                    d.bg(accent_bg).font_weight(FontWeight::SEMIBOLD)
                })
                .when(!active, |d| d.hover(move |st| st.bg(hover_bg)))
                .on_click(move |_, window, cx| cb(pref, window, cx))
                .child(Icon::new(icon).size(px(12.0)).text_color(if active {
                    accent_fg
                } else {
                    muted
                }))
                .child(lbl),
        );
    }

    let density_options = [
        (UiDensity::Compact, s.settings_density_compact),
        (UiDensity::Standard, s.settings_density_standard),
        (UiDensity::Comfortable, s.settings_density_comfortable),
    ];
    let mut density_seg = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .p(px(2.0))
        .rounded(px(8.0))
        .bg(t.wash)
        .border_1()
        .border_color(border);
    for (dens, lbl) in density_options {
        let active = state.ui_density == dens;
        let cb = on_set_density.clone();
        density_seg = density_seg.child(
            div()
                .id(ElementId::Name(format!("settings-density-{dens:?}").into()))
                .px(px(9.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .text_xs()
                .text_color(if active { accent_fg } else { fg })
                .when(active, |d| {
                    d.bg(accent_bg).font_weight(FontWeight::SEMIBOLD)
                })
                .when(!active, |d| d.hover(move |st| st.bg(hover_bg)))
                .on_click(move |_, window, cx| cb(dens, window, cx))
                .child(lbl),
        );
    }

    let lang_options: [(Option<&'static str>, &'static str); 5] = [
        (None, s.tray_lang_system),
        (Some("zh-CN"), "简体中文"),
        (Some("zh-TW"), "繁體中文"),
        (Some("ja"), "日本語"),
        (Some("en"), "English"),
    ];
    let mut lang_pills = div()
        .flex()
        .flex_row()
        .items_center()
        .flex_wrap()
        .gap(px(4.0));
    for (tag, lbl) in lang_options {
        let active = state.language_override.as_deref() == tag;
        let cb = on_set_language.clone();
        let next_tag = tag.map(str::to_string);
        lang_pills = lang_pills.child(
            div()
                .id(ElementId::Name(
                    format!("settings-lang-{}", tag.unwrap_or("system")).into(),
                ))
                .px(px(9.0))
                .py(px(4.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(if active {
                    accent_base.opacity(0.6)
                } else {
                    border
                })
                .cursor_pointer()
                .text_xs()
                .text_color(if active { accent_fg } else { fg })
                .when(active, |d| {
                    d.bg(accent_bg).font_weight(FontWeight::SEMIBOLD)
                })
                .when(!active, |d| d.hover(move |st| st.bg(hover_bg)))
                .on_click(move |_, window, cx| cb(next_tag.clone(), window, cx))
                .child(lbl),
        );
    }

    let setting_row = |title: &'static str, desc: &'static str, control: AnyElement| {
        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_4()
            .w_full()
            .py(px(10.0))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(fg)
                            .child(title),
                    )
                    .child(div().text_xs().text_color(muted).child(desc)),
            )
            .child(div().flex_shrink_0().child(control))
    };

    let general_card = div()
        .flex()
        .flex_col()
        .w_full()
        .px_4()
        .py_3()
        .rounded(px(8.0))
        .bg(card_bg)
        .border_1()
        .border_color(border)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .pb_2()
                .border_b_1()
                .border_color(border)
                .child(
                    Icon::new(LucideIcon::Settings)
                        .size(px(14.0))
                        .text_color(accent_fg),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child(s.settings_section_general),
                ),
        )
        .child(setting_row(
            s.settings_autostart_title,
            s.settings_autostart_desc,
            autostart_switch.into_any_element(),
        ))
        .child(div().w_full().h(px(1.0)).bg(border))
        .child(setting_row(
            s.settings_idle_exit_title,
            s.settings_idle_exit_desc,
            idle_exit_switch.into_any_element(),
        ))
        .child(div().w_full().h(px(1.0)).bg(border))
        .child(setting_row(
            s.settings_theme_title,
            s.settings_theme_desc,
            theme_seg.into_any_element(),
        ))
        .child(div().w_full().h(px(1.0)).bg(border))
        .child(setting_row(
            s.settings_density_title,
            s.settings_density_desc,
            density_seg.into_any_element(),
        ))
        .child(div().w_full().h(px(1.0)).bg(border))
        .child(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .w_full()
                .pt(px(10.0))
                .pb(px(4.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(fg)
                                .child(s.settings_language_title),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(s.settings_language_desc),
                        ),
                )
                .child(lang_pills),
        );

    // ── Card 2: Software Updates ────────────────────────────────────────────────────────────────
    let auto_check_switch = render_toggle(
        "settings-autocheck-switch",
        state.auto_check_updates,
        on_toggle_auto_check,
    );
    let (status_text, status_color) = match &state.app_update {
        AppUpdateUiState::Idle => (format!("v{CURRENT_APP_VERSION}"), muted),
        AppUpdateUiState::Checking => (s.settings_btn_checking_update.to_string(), muted),
        AppUpdateUiState::UpToDate => (
            format!("v{CURRENT_APP_VERSION} · {}", s.settings_update_up_to_date),
            ok_fg,
        ),
        AppUpdateUiState::Available(manifest) => (
            format!(
                "v{CURRENT_APP_VERSION} · {} v{}",
                s.settings_update_available_prefix, manifest.version
            ),
            accent_fg,
        ),
        AppUpdateUiState::Downloading(ver) => {
            (format!("{} (v{ver})", s.settings_btn_updating), accent_fg)
        }
        AppUpdateUiState::Launching => (s.settings_update_launching.to_string(), ok_fg),
        AppUpdateUiState::Error(err) => {
            (format!("{} {err}", s.settings_update_check_failed), warn_fg)
        }
    };
    let is_checking = matches!(state.app_update, AppUpdateUiState::Checking);
    let is_downloading = matches!(
        state.app_update,
        AppUpdateUiState::Downloading(_) | AppUpdateUiState::Launching
    );

    let mut update_actions = div()
        .flex()
        .flex_row()
        .items_center()
        .gap_2()
        .flex_shrink_0();
    match &state.app_update {
        AppUpdateUiState::Available(manifest) => {
            let inst_cb = on_install_app_update.clone();
            update_actions = update_actions.child(
                Button::new("settings-update-now")
                    .with_variant(primary_accent_variant(cx))
                    .compact()
                    .icon(LucideIcon::Download)
                    .label(format!(
                        "{} (v{})",
                        s.settings_btn_update_now, manifest.version
                    ))
                    .on_click(move |_, window, cx| inst_cb(window, cx)),
            );
        }
        AppUpdateUiState::Downloading(_) | AppUpdateUiState::Launching => {
            update_actions = update_actions.child(
                Button::new("settings-update-now")
                    .with_variant(primary_accent_variant(cx))
                    .compact()
                    .icon(LucideIcon::Download)
                    .label(s.settings_btn_updating)
                    .disabled(true),
            );
        }
        _ => {}
    }
    let chk_cb = on_check_app_update.clone();
    update_actions = update_actions.child(
        Button::new("settings-check-update")
            .with_variant(ButtonVariant::Ghost)
            .compact()
            .icon(LucideIcon::RefreshCw)
            .label(if is_checking {
                s.settings_btn_checking_update
            } else {
                s.settings_btn_check_update
            })
            .disabled(is_checking || is_downloading)
            .on_click(move |_, window, cx| chk_cb(window, cx)),
    );

    let updates_card = div()
        .flex()
        .flex_col()
        .w_full()
        .px_4()
        .py_3()
        .rounded(px(10.0))
        .bg(card_bg)
        .border_1()
        .border_color(border)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .pb_2()
                .border_b_1()
                .border_color(border)
                .child(
                    Icon::new(LucideIcon::RefreshCw)
                        .size(px(14.0))
                        .text_color(accent_fg),
                )
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child(s.settings_section_updates),
                ),
        )
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_4()
                .w_full()
                .py(px(10.0))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(fg)
                                .child(s.settings_current_version),
                        )
                        .child(div().text_xs().text_color(status_color).child(status_text)),
                )
                .child(update_actions),
        )
        .child(div().w_full().h(px(1.0)).bg(border))
        .child(setting_row(
            s.settings_auto_check_title,
            s.settings_auto_check_desc,
            auto_check_switch.into_any_element(),
        ));

    // ── Card 3: Keyboard Shortcuts ──────────────────────────────────────────────────────────────
    let any_modified = HotkeySlot::ALL_SLOTS
        .iter()
        .any(|&slot| state.hotkeys.is_modified(slot));

    let reset_all_cb = on_reset_all.clone();
    let mut shortcuts_card = div()
        .flex()
        .flex_col()
        .w_full()
        .px_4()
        .py_3()
        .rounded(px(10.0))
        .bg(card_bg)
        .border_1()
        .border_color(border)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .pb_2()
                .border_b_1()
                .border_color(border)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    Icon::new(LucideIcon::Keyboard)
                                        .size(px(14.0))
                                        .text_color(accent_fg),
                                )
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(fg)
                                        .child(s.settings_section_shortcuts),
                                ),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(s.settings_shortcuts_desc),
                        ),
                )
                .child(
                    Button::new("settings-reset-all-hk")
                        .with_variant(ButtonVariant::Ghost)
                        .compact()
                        .icon(LucideIcon::RotateCcw)
                        .label(s.settings_shortcuts_reset_all)
                        .disabled(!any_modified)
                        .on_click(move |_, window, cx| reset_all_cb(window, cx)),
                ),
        );

    if let Some(err) = &state.validation_error {
        shortcuts_card = shortcuts_card.child(
            div()
                .mt_2()
                .px_3()
                .py(px(6.0))
                .rounded(px(6.0))
                .bg(warn_bg)
                .text_xs()
                .text_color(warn_fg)
                .child(err.clone()),
        );
    }

    let render_slot_row = |slot: HotkeySlot, subtitle: Option<&'static str>| {
        let recording = state.recording_slot == Some(slot);
        let display = state.hotkeys.display_for(slot);
        let modified = state.hotkeys.is_modified(slot);
        let pill_text = if recording {
            s.settings_shortcut_recording.to_string()
        } else if display.is_empty() {
            s.settings_shortcut_disabled.to_string()
        } else {
            display
        };

        let rec_cb = on_start_record.clone();
        let pill = div()
            .id(ElementId::Name(format!("hk-pill-{slot:?}").into()))
            .px(px(10.0))
            .py(px(4.0))
            .min_w(px(110.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(if recording { accent_base } else { border })
            .bg(if recording {
                accent_bg
            } else {
                cx.theme().background.opacity(0.65)
            })
            .cursor_pointer()
            .text_center()
            .text_xs()
            .font_weight(if recording {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(if recording {
                accent_fg
            } else if state.hotkeys.parsed(slot).is_none() {
                muted
            } else {
                fg
            })
            .hover(move |st| st.bg(if recording { accent_bg } else { hover_bg }))
            .on_click(move |_, window, cx| rec_cb(slot, window, cx))
            .child(pill_text);

        let mut right_controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .child(pill);

        if slot == HotkeySlot::GlobalPreview && state.hotkeys.parsed(slot).is_some() {
            let clr_cb = on_clear_global.clone();
            right_controls = right_controls.child(
                Button::new("hk-clear-global")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(LucideIcon::X)
                    .tooltip(s.settings_shortcut_clear)
                    .on_click(move |_, window, cx| clr_cb(window, cx)),
            );
        }

        if modified {
            let rst_cb = on_reset_slot.clone();
            right_controls = right_controls.child(
                Button::new(ElementId::Name(format!("hk-reset-{slot:?}").into()))
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(LucideIcon::RotateCcw)
                    .tooltip(s.settings_shortcut_reset)
                    .on_click(move |_, window, cx| rst_cb(slot, window, cx)),
            );
        }

        let mut left_col = div()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .flex_1()
            .min_w(px(0.0))
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(fg)
                    .child(slot_label(s, slot)),
            );
        if let Some(sub) = subtitle {
            left_col = left_col.child(div().text_size(px(11.0)).text_color(muted).child(sub));
        }

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .w_full()
            .py(px(7.0))
            .child(left_col)
            .child(right_controls)
    };

    #[cfg(target_os = "macos")]
    let global_sub = Some(s.settings_global_macos_note);
    #[cfg(not(target_os = "macos"))]
    let global_sub: Option<&'static str> = None;

    shortcuts_card = shortcuts_card.child(render_slot_row(HotkeySlot::GlobalPreview, global_sub));
    shortcuts_card = shortcuts_card.child(div().w_full().h(px(1.0)).my_1().bg(border));

    for (idx, &slot) in HotkeySlot::VIEWER_SLOTS.iter().enumerate() {
        if idx > 0 {
            shortcuts_card =
                shortcuts_card.child(div().w_full().h(px(1.0)).bg(border.opacity(0.45)));
        }
        shortcuts_card = shortcuts_card.child(render_slot_row(slot, None));
    }

    let body_stack = div()
        .flex()
        .flex_col()
        .gap_3()
        .w_full()
        .p_3()
        .child(general_card)
        .child(updates_card)
        .child(shortcuts_card);

    let viewport = div()
        .id("pm-settings-scroll")
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_y_scroll()
        .track_scroll(&state.scroll_handle)
        .child(body_stack);

    div()
        .relative()
        .flex()
        .flex_col()
        .flex_1()
        .size_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .overflow_hidden()
        .child(viewport)
        .child(Scrollbar::vertical(&state.scroll_handle))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use glimpse_core::DEFAULT_IDLE_EXIT_SECS;

    use super::next_idle_exit_secs;

    #[test]
    fn idle_exit_toggle_switches_between_resident_and_default_timeout() {
        assert_eq!(next_idle_exit_secs(0), DEFAULT_IDLE_EXIT_SECS);
        assert_eq!(next_idle_exit_secs(DEFAULT_IDLE_EXIT_SECS), 0);
        assert_eq!(next_idle_exit_secs(45), 0);
    }
}
