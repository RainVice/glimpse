use std::path::{Path, PathBuf};

use anyhow::Result;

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
}

#[cfg(target_os = "windows")]
mod imp {
    use std::{os::windows::process::CommandExt, path::Path, process::Command};

    use anyhow::Result;

    use super::{PlatformBridge, SelectionSnapshot};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    pub struct NativePlatform;

    impl PlatformBridge for NativePlatform {
        fn platform_name(&self) -> &'static str {
            "windows"
        }

        fn resolve_selection(&self) -> Result<Option<SelectionSnapshot>> {
            // Phase 2: COM IShellWindows (Win11 ShellTabWindowClass aware) + UIA guard.
            Ok(None)
        }

        fn open_with_default(&self, path: &Path) -> Result<()> {
            Command::new("cmd")
                .args(["/C", "start", ""])
                .arg(path)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()?;
            Ok(())
        }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use std::{path::Path, process::Command};

    use anyhow::Result;

    use super::{PlatformBridge, SelectionSnapshot};

    pub struct NativePlatform;

    impl PlatformBridge for NativePlatform {
        fn platform_name(&self) -> &'static str {
            "macos"
        }

        fn resolve_selection(&self) -> Result<Option<SelectionSnapshot>> {
            // Phase 4: Apple Events / AX API Finder selection resolver.
            Ok(None)
        }

        fn open_with_default(&self, path: &Path) -> Result<()> {
            Command::new("open").arg(path).spawn()?;
            Ok(())
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod imp {
    use std::{path::Path, process::Command};

    use anyhow::Result;

    use super::{PlatformBridge, SelectionSnapshot};

    pub struct NativePlatform;

    impl PlatformBridge for NativePlatform {
        fn platform_name(&self) -> &'static str {
            "unix-stub"
        }

        fn resolve_selection(&self) -> Result<Option<SelectionSnapshot>> {
            Ok(None)
        }

        fn open_with_default(&self, path: &Path) -> Result<()> {
            Command::new("xdg-open").arg(path).spawn()?;
            Ok(())
        }
    }
}

pub fn native_platform() -> imp::NativePlatform {
    imp::NativePlatform
}
