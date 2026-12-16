mod en;
mod ja;
mod zh_cn;
mod zh_tw;

use std::sync::OnceLock;

/// Supported UI locales. Defaults to matching the host OS display language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Locale {
    ZhCn,
    ZhTw,
    Ja,
    En,
}

impl Locale {
    /// Parses a BCP-47 / POSIX locale tag (e.g. `"zh-CN"`, `"zh_Hant_TW"`, `"ja_JP.UTF-8"`, `"en-US"`).
    pub fn from_tag(tag: &str) -> Option<Self> {
        let norm = tag.trim().to_ascii_lowercase().replace('_', "-");
        if norm.is_empty() || norm == "c" || norm == "posix" {
            return None;
        }
        if norm.starts_with("zh") {
            if norm.contains("hant")
                || norm.contains("-tw")
                || norm.contains("-hk")
                || norm.contains("-mo")
            {
                return Some(Self::ZhTw);
            }
            return Some(Self::ZhCn);
        }
        if norm.starts_with("ja") {
            return Some(Self::Ja);
        }
        if norm.starts_with("en") {
            return Some(Self::En);
        }
        None
    }

    /// Detects the active system UI locale (cached once per process).
    /// Respects `GLIMPSE_LANG` override when set.
    pub fn detect_system() -> Self {
        if let Ok(override_tag) = std::env::var("GLIMPSE_LANG")
            && let Some(locale) = Self::from_tag(&override_tag)
        {
            return locale;
        }

        static SYSTEM_LOCALE: OnceLock<Locale> = OnceLock::new();
        *SYSTEM_LOCALE.get_or_init(detect_os_locale)
    }

    /// Resolves active locale from persisted config override (or OS display language when `None`).
    pub fn from_config_or_system(config: &crate::AppConfig) -> Self {
        if let Some(tag) = config.language.as_deref()
            && let Some(locale) = Self::from_tag(tag)
        {
            return locale;
        }
        Self::detect_system()
    }

    /// Canonical BCP-47 tag saved into `config.toml`.
    pub const fn to_config_tag(self) -> &'static str {
        match self {
            Self::ZhCn => "zh-CN",
            Self::ZhTw => "zh-TW",
            Self::Ja => "ja",
            Self::En => "en",
        }
    }

    /// Native display name of this locale.
    pub const fn native_name(self) -> &'static str {
        match self {
            Self::ZhCn => "简体中文",
            Self::ZhTw => "繁體中文",
            Self::Ja => "日本語",
            Self::En => "English",
        }
    }

    /// Concise 4-locale selector (`zh-CN`, `zh-TW`, `ja`, `en`).
    #[inline]
    pub const fn tr(
        self,
        zh_cn: &'static str,
        zh_tw: &'static str,
        ja: &'static str,
        en: &'static str,
    ) -> &'static str {
        match self {
            Self::ZhCn => zh_cn,
            Self::ZhTw => zh_tw,
            Self::Ja => ja,
            Self::En => en,
        }
    }

    /// Returns the static localized string table for this locale.
    pub const fn strings(self) -> &'static Strings {
        match self {
            Self::ZhCn => &zh_cn::ZH_CN,
            Self::ZhTw => &zh_tw::ZH_TW,
            Self::Ja => &ja::JA,
            Self::En => &en::EN,
        }
    }
}

fn detect_os_locale() -> Locale {
    #[cfg(target_os = "windows")]
    {
        if let Some(locale) = detect_windows_ui_locale() {
            return locale;
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(locale) = detect_macos_ui_locale() {
            return locale;
        }
    }

    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(val) = std::env::var(var)
            && let Some(locale) = Locale::from_tag(&val)
        {
            return locale;
        }
    }

    Locale::En
}

#[cfg(target_os = "windows")]
fn detect_windows_ui_locale() -> Option<Locale> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }

    // SAFETY: Standard Win32 kernel32 query taking no arguments.
    let lang_id = unsafe { GetUserDefaultUILanguage() };
    let primary = lang_id & 0x03FF;
    let sublang = (lang_id >> 10) & 0x3F;

    match primary {
        0x04 => match sublang {
            0x02 | 0x04 => Some(Locale::ZhCn),
            _ => Some(Locale::ZhTw),
        },
        0x11 => Some(Locale::Ja),
        0x09 => Some(Locale::En),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
fn detect_macos_ui_locale() -> Option<Locale> {
    let output = std::process::Command::new("defaults")
        .args(["read", "-g", "AppleLanguages"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    for line in text.lines() {
        let trimmed = line.trim().trim_matches(|c| c == '"' || c == ',');
        if let Some(locale) = Locale::from_tag(trimmed) {
            return Some(locale);
        }
    }
    None
}

/// Complete localized UI string catalog for Glimpse (host viewer chrome + tray).
pub struct Strings {
    // Host header & panel button tooltips
    pub tip_topmost_on: &'static str,
    pub tip_topmost_off: &'static str,
    pub tip_pin_on: &'static str,
    pub tip_pin_off: &'static str,
    pub tip_prev_file: &'static str,
    pub tip_next_file: &'static str,
    pub tip_copy: &'static str,
    pub tip_inspector: &'static str,
    pub tip_open_default: &'static str,
    pub tip_fullscreen: &'static str,
    pub tip_exit_fullscreen: &'static str,
    pub tip_close: &'static str,
    pub tip_close_search: &'static str,
    pub tip_close_split: &'static str,
    pub tip_more_actions: &'static str,

    // General host labels, search/jump bars & generic widget messages
    pub search_placeholder: &'static str,
    pub goto_line_placeholder: &'static str,
    pub goto_line_label: &'static str,
    pub tip_search_case: &'static str,
    pub tip_search_whole_word: &'static str,
    pub tip_search_regex: &'static str,
    pub tip_search_prev: &'static str,
    pub tip_search_next: &'static str,
    pub search_no_matches: &'static str,
    pub search_invalid_regex: &'static str,
    pub zoom_fit: &'static str,
    pub empty_prompt: &'static str,
    pub unable_to_preview: &'static str,
    pub loading_preview: &'static str,
    pub inspector_title: &'static str,
    pub webview_loading: &'static str,
    pub webview_unavailable: &'static str,
    pub lightbox_hint: &'static str,
    pub image_prepare_error: &'static str,

    // Generic host context menu items
    pub ctx_copy_selection: &'static str,
    pub ctx_copy_all: &'static str,
    pub ctx_select_all: &'static str,
    pub ctx_copy_path: &'static str,
    pub ctx_open_default: &'static str,
    pub ctx_reveal_folder: &'static str,
    pub ctx_copy_cell: &'static str,
    pub ctx_copy_row: &'static str,
    pub ctx_copy_table: &'static str,

    // Generic status bar units & contributor action status
    pub unit_matches: &'static str,
    pub unit_lines: &'static str,
    pub status_working: &'static str,
    pub status_active_badge: &'static str,

    // Toast notices
    pub toast_image_copied: &'static str,
    pub toast_text_copied: &'static str,
    pub toast_selection_copied: &'static str,
    pub toast_table_copied: &'static str,
    pub toast_cell_copied: &'static str,
    pub toast_row_copied: &'static str,
    pub toast_path_copied: &'static str,
    pub toast_plugin_installed: &'static str,
    pub toast_plugin_failed: &'static str,
    pub toast_action_failed: &'static str,
    pub toast_language_switched: &'static str,
    pub toast_theme_switched: &'static str,
    pub toast_copied_prefix: &'static str,
    pub toast_error_log_copied: &'static str,
    pub toast_open_issue_failed: &'static str,

    // Inspector copy actions
    pub inspector_copy_all: &'static str,
    pub inspector_copy_section: &'static str,
    pub inspector_copy_field: &'static str,
    pub inspector_copy_url: &'static str,

    // Error diagnostic panel & issue routing
    pub error_recovered_title: &'static str,
    pub error_system_blocked_title: &'static str,
    pub error_source_core: &'static str,
    pub error_source_third_party_plugin: &'static str,
    pub error_source_system_antivirus: &'static str,
    pub error_source_system_permission: &'static str,
    pub error_source_system_locked: &'static str,
    pub error_source_system_not_found: &'static str,
    pub error_guide_core: &'static str,
    pub error_guide_third_party: &'static str,
    pub error_guide_third_party_no_repo: &'static str,
    pub error_guide_antivirus: &'static str,
    pub error_guide_permission: &'static str,
    pub error_guide_locked: &'static str,
    pub error_guide_not_found: &'static str,
    pub error_log_label: &'static str,
    pub error_btn_copy_log: &'static str,
    pub error_btn_issue_core: &'static str,
    pub error_btn_issue_plugin: &'static str,
    pub error_btn_view_hex: &'static str,
    pub error_btn_retry: &'static str,

    // Standard Inspector property key translations
    pub prop_type: &'static str,
    pub prop_encoding: &'static str,
    pub prop_size: &'static str,
    pub prop_direct_size: &'static str,
    pub prop_lines: &'static str,
    pub prop_headings: &'static str,
    pub prop_blocks: &'static str,
    pub prop_dimensions: &'static str,
    pub prop_format: &'static str,
    pub prop_entries: &'static str,
    pub prop_uncompressed: &'static str,
    pub prop_compressed: &'static str,
    pub prop_sheets: &'static str,
    pub prop_pages: &'static str,
    pub prop_family: &'static str,
    pub prop_style: &'static str,
    pub prop_glyphs: &'static str,
    pub prop_weight: &'static str,
    pub prop_title: &'static str,
    pub prop_artist: &'static str,
    pub prop_album: &'static str,
    pub prop_duration: &'static str,
    pub prop_sample_rate: &'static str,
    pub prop_channels: &'static str,
    pub prop_bitrate: &'static str,
    pub prop_folders: &'static str,
    pub prop_files: &'static str,
    pub prop_path: &'static str,
    pub prop_name: &'static str,
    pub prop_modified: &'static str,

    // System tray & shared option labels
    pub tray_header: &'static str,
    pub tray_tip: &'static str,
    pub tray_tip_updates: &'static str,
    pub tray_ready_title: &'static str,
    pub tray_ready_body: &'static str,
    pub tray_update_app_now: &'static str,
    pub tray_updating_app: &'static str,
    pub tray_plugin_manager: &'static str,
    pub tray_plugin_updates_suffix: &'static str,
    pub tray_theme_system: &'static str,
    pub tray_theme_light: &'static str,
    pub tray_theme_dark: &'static str,
    pub tray_theme_gray: &'static str,
    pub settings_density_title: &'static str,
    pub settings_density_desc: &'static str,
    pub settings_density_compact: &'static str,
    pub settings_density_standard: &'static str,
    pub settings_density_comfortable: &'static str,
    pub tray_lang_system: &'static str,
    pub tray_quit: &'static str,

    // Native update notifications
    pub notify_app_update_title: &'static str,
    pub notify_app_update_body: &'static str,
    pub notify_plugin_update_title: &'static str,
    pub notify_plugin_update_body: &'static str,
    pub notify_combined_update_title: &'static str,
    pub notify_combined_update_body: &'static str,
    pub notify_downloading_title: &'static str,
    pub notify_downloading_body: &'static str,
    pub notify_download_failed_title: &'static str,

    // Standalone Plugin Manager & Marketplace window
    pub pm_window_title: &'static str,
    pub pm_tab_installed: &'static str,
    pub pm_tab_updates: &'static str,
    pub pm_tab_marketplace: &'static str,
    pub pm_search_placeholder: &'static str,
    pub pm_btn_check_updates: &'static str,
    pub pm_btn_checking: &'static str,
    pub pm_btn_update_all: &'static str,
    pub pm_btn_install: &'static str,
    pub pm_btn_update: &'static str,
    pub pm_btn_uninstall: &'static str,
    pub pm_btn_installed: &'static str,
    pub pm_btn_working: &'static str,
    pub pm_btn_open_folder: &'static str,
    pub pm_btn_homepage: &'static str,
    pub pm_cat_all: &'static str,
    pub pm_cat_document: &'static str,
    pub pm_cat_media: &'static str,
    pub pm_cat_developer: &'static str,
    pub pm_cat_archive: &'static str,
    pub pm_cat_office: &'static str,
    pub pm_badge_official: &'static str,
    pub pm_badge_bundled: &'static str,
    pub pm_empty_installed: &'static str,
    pub pm_empty_updates: &'static str,
    pub pm_empty_marketplace: &'static str,
    pub pm_empty_search: &'static str,
    pub pm_loading_catalog: &'static str,
    pub pm_catalog_error: &'static str,
    pub pm_retry: &'static str,
    pub pm_toast_installed: &'static str,
    pub pm_toast_updated: &'static str,
    pub pm_toast_uninstalled: &'static str,
    pub pm_toast_all_updated: &'static str,
    pub pm_toast_up_to_date: &'static str,
    pub pm_toast_failed: &'static str,
    pub pm_local_install_hint: &'static str,
    pub pm_core_pack_title: &'static str,
    pub pm_core_pack_desc: &'static str,
    pub pm_btn_install_core: &'static str,
    pub pm_batch_progress: &'static str,
    pub pm_toast_core_installed: &'static str,
    pub fallback_find_plugin: &'static str,
    pub toast_saved: &'static str,
    pub toast_save_failed: &'static str,

    // Settings tab, app updates, custom hotkeys, background install, table zoom & multi-level preview
    pub tray_settings: &'static str,
    pub pm_tab_settings: &'static str,
    pub pm_bg_install_running: &'static str,
    pub pm_bg_install_done_title: &'static str,
    pub pm_bg_install_done_body: &'static str,
    pub pm_bg_install_partial_body: &'static str,
    pub settings_section_general: &'static str,
    pub settings_autostart_title: &'static str,
    pub settings_autostart_desc: &'static str,
    pub settings_idle_exit_title: &'static str,
    pub settings_idle_exit_desc: &'static str,
    pub settings_theme_title: &'static str,
    pub settings_theme_desc: &'static str,
    pub settings_language_title: &'static str,
    pub settings_language_desc: &'static str,
    pub settings_section_updates: &'static str,
    pub settings_current_version: &'static str,
    pub settings_auto_check_title: &'static str,
    pub settings_auto_check_desc: &'static str,
    pub settings_btn_check_update: &'static str,
    pub settings_btn_checking_update: &'static str,
    pub settings_btn_update_now: &'static str,
    pub settings_btn_updating: &'static str,
    pub settings_update_up_to_date: &'static str,
    pub settings_update_available_prefix: &'static str,
    pub settings_update_check_failed: &'static str,
    pub settings_update_launching: &'static str,
    pub settings_section_shortcuts: &'static str,
    pub settings_shortcuts_desc: &'static str,
    pub settings_shortcuts_reset_all: &'static str,
    pub settings_shortcut_recording: &'static str,
    pub settings_shortcut_disabled: &'static str,
    pub settings_shortcut_clear: &'static str,
    pub settings_shortcut_reset: &'static str,
    pub settings_shortcut_reserved: &'static str,
    pub settings_shortcut_needs_mod: &'static str,
    pub settings_shortcut_conflict_prefix: &'static str,
    pub settings_global_macos_note: &'static str,
    pub hk_global_preview: &'static str,
    pub hk_toggle_search: &'static str,
    pub hk_goto_line: &'static str,
    pub hk_toggle_inspector: &'static str,
    pub hk_toggle_pin: &'static str,
    pub hk_toggle_topmost: &'static str,
    pub hk_toggle_fullscreen: &'static str,
    pub hk_open_default: &'static str,
    pub hk_toggle_word_wrap: &'static str,
    pub hk_zoom_in: &'static str,
    pub hk_zoom_out: &'static str,
    pub hk_zoom_reset: &'static str,
    pub tip_expand_table: &'static str,
    pub table_modal_title: &'static str,
    pub table_modal_hint: &'static str,
    pub tip_expand_media: &'static str,
    pub tip_rotate_cw: &'static str,
    pub tip_checkerboard: &'static str,
    pub tip_one_to_one: &'static str,
    pub tip_save: &'static str,
    pub lightbox_default_title: &'static str,
    pub toast_max_nested_depth: &'static str,
    pub tip_sidebar: &'static str,
    pub fallback_action: &'static str,
    pub loading_image: &'static str,
    pub empty_items: &'static str,
    pub empty_pages: &'static str,
    pub native_surface_unavailable: &'static str,
    pub fallback_folder_hint: &'static str,
    pub fallback_folder_subtitle: &'static str,
    pub fallback_binary_subtitle: &'static str,
}

impl Strings {
    /// Translates known English property keys emitted by decoders into the active locale.
    pub fn translate_property_label<'a>(&self, key: &'a str) -> &'a str {
        match key {
            "Type" => self.prop_type,
            "Encoding" => self.prop_encoding,
            "Size" => self.prop_size,
            "Direct Size" => self.prop_direct_size,
            "Lines (loaded)" | "Lines" => self.prop_lines,
            "Headings" => self.prop_headings,
            "Blocks" => self.prop_blocks,
            "Dimensions" => self.prop_dimensions,
            "Format" => self.prop_format,
            "Entries" => self.prop_entries,
            "Uncompressed" => self.prop_uncompressed,
            "Compressed" => self.prop_compressed,
            "Sheets" => self.prop_sheets,
            "Pages" => self.prop_pages,
            "Family" => self.prop_family,
            "Style" | "Subfamily" => self.prop_style,
            "Glyphs" => self.prop_glyphs,
            "Weight" => self.prop_weight,
            "Title" => self.prop_title,
            "Artist" => self.prop_artist,
            "Album" => self.prop_album,
            "Duration" => self.prop_duration,
            "Sample Rate" => self.prop_sample_rate,
            "Channels" => self.prop_channels,
            "Bitrate" => self.prop_bitrate,
            "Folders" => self.prop_folders,
            "Files" => self.prop_files,
            "Path" => self.prop_path,
            "Name" => self.prop_name,
            "Modified" => self.prop_modified,
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_bcp47_and_posix_tags() {
        assert_eq!(Locale::from_tag("zh-CN"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_tag("zh_Hans_CN.UTF-8"), Some(Locale::ZhCn));
        assert_eq!(Locale::from_tag("zh-TW"), Some(Locale::ZhTw));
        assert_eq!(Locale::from_tag("zh-Hant-HK"), Some(Locale::ZhTw));
        assert_eq!(Locale::from_tag("ja_JP.UTF-8"), Some(Locale::Ja));
        assert_eq!(Locale::from_tag("en-US"), Some(Locale::En));
        assert_eq!(Locale::from_tag("C"), None);
    }

    #[test]
    fn translates_known_property_labels() {
        let zh = Locale::ZhCn.strings();
        assert_eq!(zh.translate_property_label("Encoding"), "编码");
        assert_eq!(zh.translate_property_label("SHA-256"), "SHA-256");
    }
}
