#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use std::{
    path::{Path, PathBuf},
    sync::mpsc::Receiver,
};

use anyhow::Result;

/// Global keystrokes intercepted by the lightweight resident daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HookKey {
    Space,
    Escape,
    Enter,
    Left,
    Right,
    Up,
    Down,
}

/// Actions triggered from the native OS tray / menu bar icon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ToggleAutoStart,
    OpenPluginsFolder,
    Quit,
}

/// Result of querying the active OS file manager for the user's current selection.
#[derive(Debug, Clone, Default)]
pub struct SelectionSnapshot {
    /// Selected file or directory paths (supports multi-select preview).
    pub selected: Vec<PathBuf>,
    /// Adjacent sibling paths in the same folder for background preloading.
    pub neighbors: Vec<PathBuf>,
}

/// Platform-specific native integration boundary.
pub trait PlatformBridge: Send + Sync {
    fn platform_name(&self) -> &'static str;
    fn resolve_selection(&self) -> Result<Option<SelectionSnapshot>>;
    fn open_with_default(&self, path: &Path) -> Result<()>;
    fn is_autostart_enabled(&self) -> bool;
    fn set_autostart(&self, enabled: bool) -> Result<()>;
    fn start_keyboard_hook(&self) -> Result<Option<Receiver<HookKey>>>;
    fn run_tray_loop(&self, on_command: Box<dyn Fn(TrayCommand) + Send + 'static>) -> Result<bool>;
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
