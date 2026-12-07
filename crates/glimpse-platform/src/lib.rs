#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::{
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
};

use anyhow::Result;

/// Global keystrokes and mouse-click selection triggers intercepted by the resident daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookKey {
    /// Configurable global preview toggle shortcut (default `Space` on Windows).
    TriggerPreview,
    Escape,
    Enter,
    Left,
    Right,
    Up,
    Down,
    /// Left mouse button release; daemon checks whether Explorer/Desktop selection changed while preview is open.
    MouseClick,
}

/// Actions triggered from the native OS tray / menu bar icon or notification clicks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    /// Download and install the available Glimpse core update immediately.
    UpdateAppNow,
    /// Open the standalone Plugin Manager & Marketplace window (`updates_only` focuses the Updates tab).
    OpenPluginManager {
        updates_only: bool,
    },
    /// Open the Settings & Custom Shortcuts tab in the standalone manager window.
    OpenSettings,
    /// Manually trigger a check for both Glimpse core and plugin updates.
    CheckForUpdates,
    ToggleAutoStart,
    OpenPluginsFolder,
    /// Updates UI color scheme preference (Follow System / Light / Dark).
    SetTheme(glimpse_core::ThemePreference),
    /// `None` = follow OS display language; `Some("zh-CN" | "zh-TW" | "ja" | "en")` = explicit override.
    SetLanguage(Option<&'static str>),
    Quit,
}

/// Live update status reflected in the system tray icon badge (red dot), tooltip, and context menu.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayBadgeState {
    pub app_update_version: Option<String>,
    pub plugin_update_count: usize,
    pub checking: bool,
    pub downloading_app: bool,
}

impl TrayBadgeState {
    pub fn has_updates(&self) -> bool {
        self.app_update_version.is_some() || self.plugin_update_count > 0
    }
}

/// Action executed when the user clicks an OS update notification toast.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TrayNotificationAction {
    #[default]
    None,
    UpdateApp,
    OpenPluginUpdates,
    OpenPluginManager,
}

/// Item entry for OS-native popup menus rendered above hardware child surfaces (`NativeSurface`/`WebFrame`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeMenuItem {
    Action {
        label: String,
        checked: bool,
        enabled: bool,
    },
    Separator,
}

impl NativeMenuItem {
    pub fn action(label: impl Into<String>, checked: bool) -> Self {
        Self::Action {
            label: label.into(),
            checked,
            enabled: true,
        }
    }

    pub fn action_with_enabled(label: impl Into<String>, checked: bool, enabled: bool) -> Self {
        Self::Action {
            label: label.into(),
            checked,
            enabled,
        }
    }
}

/// Result of querying the active OS file manager for the user's current selection.
#[derive(Debug, Clone, Default)]
pub struct SelectionSnapshot {
    /// Selected file or directory paths (supports multi-select preview).
    pub selected: Vec<PathBuf>,
}

/// Platform-specific native integration boundary.
pub trait PlatformBridge: Send + Sync {
    fn platform_name(&self) -> &'static str;
    /// Fast, zero-COM check for whether the foreground window is an OS file manager
    /// (Explorer or Desktop) regardless of whether a child text control has focus.
    fn is_foreground_file_manager(&self) -> bool {
        false
    }
    /// Returns `true` only when the OS file manager (Explorer/Desktop/Finder) is the active
    /// foreground window and NOT focused inside a text input / rename / IME control.
    fn is_file_manager_ready(&self) -> bool {
        false
    }
    /// Starts an event-driven OS foreground window watcher (zero polling) that emits `true`
    /// when the user enters Explorer/Desktop and `false` when they switch to another app.
    fn start_foreground_watcher(&self) -> Result<Option<Receiver<bool>>> {
        Ok(None)
    }
    /// Advises the OS virtual memory manager to trim standby pages from this process's
    /// working set (used immediately after hiding or hidden pre-warming).
    fn trim_working_set(&self) {}
    fn resolve_selection(&self) -> Result<Option<SelectionSnapshot>>;
    fn open_with_default(&self, path: &Path) -> Result<()>;
    /// Opens an HTTP(S) URL safely in the user's default web browser (using `ShellExecuteW`
    /// on Windows so query strings containing `&` are never split by `cmd.exe`).
    fn open_url(&self, url: &str) -> Result<()>;
    fn is_autostart_enabled(&self) -> bool;
    fn set_autostart(&self, enabled: bool) -> Result<()>;
    fn start_keyboard_hook(&self) -> Result<Option<Receiver<HookKey>>>;
    /// Atomically updates the global preview trigger shortcut matched by the OS keyboard hook
    /// (`None` disables global trigger interception while keeping arrow/Esc/Enter follow intact).
    fn set_global_preview_hotkey(&self, _spec: Option<&glimpse_core::HotkeySpec>) {}
    fn run_tray_loop(&self, on_command: Box<dyn Fn(TrayCommand) + Send + 'static>) -> Result<bool>;
    /// Updates the system tray icon badge (red dot), tooltip, and dynamic menu state.
    fn update_tray_state(&self, _state: TrayBadgeState) {}
    /// Displays a native OS notification tied to the tray icon with an optional click action.
    fn show_tray_notification(
        &self,
        _title: &str,
        _body: &str,
        _click_action: TrayNotificationAction,
    ) {
    }
    /// Requests the running system tray loop to exit cleanly (removing its tray icon immediately).
    fn stop_tray_loop(&self) {}

    /// Configures a native preview window as a QuickLook-style floating overlay
    /// (hidden from taskbar, rounded corners, topmost without stealing focus).
    fn configure_floating_overlay(&self, _raw_handle: isize, _topmost: bool) {}

    /// Configures a standalone normal desktop tool window (visible in taskbar, rounded corners,
    /// DWM dark frame sync — used by the independent Plugin Manager window).
    fn configure_standard_window(&self, _raw_handle: isize, _dark: bool) {}

    /// Restores (if minimized) and reliably brings a standard desktop window to the foreground
    /// without leaving always-on-top active afterwards.
    fn focus_standard_window(&self, _raw_handle: isize) {}

    /// Hides a standard desktop window cleanly without terminating its process (used when the
    /// Plugin Manager continues running background installs after the user closes the window).
    fn hide_standard_window(&self, _raw_handle: isize) {}

    /// Configures a preview window as a hidden floating overlay (toolwindow + rounded corners +
    /// alpha=0, WITHOUT showing or activating it) and optionally positions it to `initial_rect`
    /// `(x, y, width, height)` in physical screen pixels before Frame 1 renders.
    fn configure_floating_overlay_hidden(
        &self,
        _raw_handle: isize,
        _topmost: bool,
        _initial_rect: Option<(i32, i32, i32, i32)>,
    ) {
    }

    /// Shows/raises the overlay at alpha=0 (visually invisible, yet presentable so GPUI renders
    /// frame 1 of the new document without flashing the previous file's stale GPU backbuffer).
    fn show_overlay_prepare_transparent(&self, _raw_handle: isize, _topmost: bool) {}

    /// Reveals the prepared overlay at full opacity once GPUI has presented the fresh frame.
    fn reveal_overlay_opaque(&self, _raw_handle: isize) {}

    /// Makes the overlay instantly transparent (`alpha=0`) while keeping it presentable for 1 frame
    /// so GPUI paints a clean empty frame over the DWM swapchain before [`Self::hide_overlay`].
    fn hide_overlay_prepare(&self, _raw_handle: isize) {}

    /// Hides the floating overlay cleanly (no taskbar stub) while keeping the warm process alive.
    fn hide_overlay(&self, _raw_handle: isize) {}

    /// Toggles always-on-top z-order without stealing focus.
    fn set_overlay_topmost(&self, _raw_handle: isize, _topmost: bool) {}

    /// Opens the OS native Save File dialog (`IFileSaveDialog` on Windows, native Save Panel on
    /// macOS) and returns the destination path, or `Ok(None)` if the user cancelled.
    fn pick_save_file_path(
        &self,
        _owner_handle: isize,
        _suggested_name: &str,
    ) -> Result<Option<PathBuf>> {
        Ok(None)
    }

    /// Displays an OS-native popup menu at the current pointer position so dropdown & overflow
    /// menus stay visible above hardware-accelerated `WS_CHILD` / `NSView` surfaces.
    /// Returns `Some(index)` into `items` when an action is selected, or `None` when cancelled.
    fn show_popup_menu(&self, _owner_handle: isize, _items: &[NativeMenuItem]) -> Option<usize> {
        None
    }

    /// Synchronizes OS window chrome/DWM dark mode (e.g. Windows 11 Mica/border dark tint).
    fn set_overlay_dark_mode(&self, _raw_handle: isize, _dark: bool) {}
}

/// Strips directory separators, NULs, and OS-disallowed characters from a suggested save filename.
pub fn sanitize_suggested_filename(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(name)
        .trim();
    let cleaned: String = base
        .chars()
        .filter(|&c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "untitled".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(target_os = "windows")]
pub fn native_platform() -> windows::WindowsPlatform {
    windows::WindowsPlatform
}

#[cfg(target_os = "macos")]
pub fn native_platform() -> macos::MacOsPlatform {
    macos::MacOsPlatform
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod unsupported {
    use std::{path::Path, sync::mpsc::Receiver};

    use anyhow::{Result, bail};

    use super::{HookKey, PlatformBridge, SelectionSnapshot, TrayCommand};

    pub struct UnsupportedPlatform;

    impl PlatformBridge for UnsupportedPlatform {
        fn platform_name(&self) -> &'static str {
            "unsupported"
        }

        fn resolve_selection(&self) -> Result<Option<SelectionSnapshot>> {
            Ok(None)
        }

        fn open_with_default(&self, _path: &Path) -> Result<()> {
            bail!("Glimpse only supports Windows and macOS")
        }

        fn open_url(&self, _url: &str) -> Result<()> {
            bail!("Glimpse only supports Windows and macOS")
        }

        fn is_autostart_enabled(&self) -> bool {
            false
        }

        fn set_autostart(&self, _enabled: bool) -> Result<()> {
            bail!("Glimpse only supports Windows and macOS")
        }

        fn start_keyboard_hook(&self) -> Result<Option<Receiver<HookKey>>> {
            Ok(None)
        }

        fn run_tray_loop(
            &self,
            _on_command: Box<dyn Fn(TrayCommand) + Send + 'static>,
        ) -> Result<bool> {
            Ok(false)
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
pub fn native_platform() -> unsupported::UnsupportedPlatform {
    unsupported::UnsupportedPlatform
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_suggested_filenames_safely() {
        assert_eq!(sanitize_suggested_filename("cover.jpg"), "cover.jpg");
        assert_eq!(sanitize_suggested_filename("../../evil/a:b?.png"), "ab.png");
        assert_eq!(sanitize_suggested_filename("   ...  "), "untitled");
    }
}
