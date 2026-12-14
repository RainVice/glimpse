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
    Quit,
}

/// Live update status reflected in the system tray icon badge (red dot), tooltip, and context menu.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrayBadgeState {
    pub app_update_version: Option<String>,
    pub plugin_update_count: usize,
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
    /// working set (used once after hiding or hidden pre-warming, zero polling overhead).
    fn trim_working_set(&self) {}
    /// Returns private/resident memory usage in bytes for `pid`, used to deterministically
    /// recycle the background worker subprocess after unusually heavy files (e.g. giant PSD/PDF).
    fn process_private_bytes(&self, _pid: u32) -> Option<u64> {
        None
    }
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
    /// Dynamically attaches or detaches the OS low-level mouse hook so mouse movement incurs
    /// 0 callbacks whenever the preview overlay is hidden.
    fn set_mouse_follow_enabled(&self, _enabled: bool) {}
    /// Dynamically attaches or detaches a lightweight, non-swallowing Escape key watcher on
    /// Windows strictly while the floating preview overlay is visible (`SWP_NOACTIVATE`), invoking
    /// `on_escape` only when another window (e.g. Arke / Explorer) holds foreground focus.
    fn set_overlay_escape_watcher(
        &self,
        _viewer_hwnd: isize,
        _enabled: bool,
        _on_escape: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    ) {
    }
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

    /// Toggles native maximized/restored state for a standard desktop window.
    /// Returns `true` when handled directly by the OS platform bridge.
    fn toggle_maximize_window(&self, _raw_handle: isize) -> bool {
        false
    }

    /// Configures a preview window as a hidden floating overlay (toolwindow + rounded corners +
    /// hidden-paint guard, WITHOUT showing or activating it) and optionally positions it to
    /// `initial_rect` `(x, y, width, height)` in physical screen pixels before Frame 1 renders.
    fn configure_floating_overlay_hidden(
        &self,
        _raw_handle: isize,
        _topmost: bool,
        _initial_rect: Option<(i32, i32, i32, i32)>,
    ) {
    }

    /// Shows/raises the overlay while cloaked (`DWMWA_CLOAK = 1` on Windows) so GPUI renders and
    /// presents Frame 1 invisibly without mutating `WS_EX_LAYERED` or flashing stale pixels.
    fn show_overlay_prepare_cloaked(&self, _raw_handle: isize, _topmost: bool) {}

    /// Atomically uncloaks the prepared overlay once GPUI has presented Frame 1.
    fn reveal_overlay(&self, _raw_handle: isize) {}

    /// Synchronously hides the floating overlay (clearing any pending update region cleanly so
    /// hidden windows incur 0.0% CPU) while keeping the warm process alive.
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

        fn process_private_bytes(&self, pid: u32) -> Option<u64> {
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
            parse_linux_proc_status_private_bytes(&status)
        }
    }

    pub(super) fn parse_linux_proc_status_private_bytes(status: &str) -> Option<u64> {
        let mut rss_anon_kb = None;
        let mut vm_swap_kb = None;
        let mut vm_rss_kb = None;
        for line in status.lines() {
            let Some((key, rest)) = line.split_once(':') else {
                continue;
            };
            let kb = || {
                rest.split_whitespace()
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
            };
            match key {
                "RssAnon" => rss_anon_kb = kb(),
                "VmSwap" => vm_swap_kb = kb(),
                "VmRSS" => vm_rss_kb = kb(),
                _ => {}
            }
        }
        if let Some(anon) = rss_anon_kb {
            Some(
                anon.saturating_add(vm_swap_kb.unwrap_or(0))
                    .saturating_mul(1024),
            )
        } else {
            vm_rss_kb.map(|rss| rss.saturating_mul(1024))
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

    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    #[test]
    fn parses_linux_proc_status_private_bytes() {
        let sample =
            "Name:\tglimpse-worker\nVmRSS:\t24576 kB\nRssAnon:\t16384 kB\nVmSwap:\t1024 kB\n";
        assert_eq!(
            unsupported::parse_linux_proc_status_private_bytes(sample),
            Some((16384 + 1024) * 1024)
        );
        assert_eq!(
            unsupported::parse_linux_proc_status_private_bytes("VmRSS:\t8192 kB\n"),
            Some(8192 * 1024)
        );
        assert!(
            native_platform()
                .process_private_bytes(std::process::id())
                .is_some()
        );
    }
}
