use std::{path::Path, process::Command, sync::mpsc::Receiver};

use anyhow::Result;

use crate::{HookKey, PlatformBridge, SelectionSnapshot, TrayCommand};

pub struct MacOsPlatform;

impl PlatformBridge for MacOsPlatform {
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

    fn open_url(&self, url: &str) -> Result<()> {
        let trimmed = url.trim();
        if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
            anyhow::bail!("refusing to open non-HTTP(S) URL");
        }
        Command::new("open").arg(trimmed).spawn()?;
        Ok(())
    }

    fn is_autostart_enabled(&self) -> bool {
        false
    }

    fn set_autostart(&self, _enabled: bool) -> Result<()> {
        Ok(())
    }

    fn start_keyboard_hook(&self) -> Result<Option<Receiver<HookKey>>> {
        // Phase 4: CGEventTap Option+Space trigger with Accessibility onboarding.
        Ok(None)
    }

    fn run_tray_loop(
        &self,
        _on_command: Box<dyn Fn(TrayCommand) + Send + 'static>,
    ) -> Result<bool> {
        Ok(false)
    }

    fn show_tray_notification(
        &self,
        title: &str,
        body: &str,
        _click_action: crate::TrayNotificationAction,
    ) {
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!(
            "display notification \"{}\" with title \"{}\"",
            esc(body),
            esc(title)
        );
        let _ = Command::new("osascript").args(["-e", &script]).spawn();
    }

    fn pick_save_file_path(
        &self,
        _owner_handle: isize,
        suggested_name: &str,
    ) -> Result<Option<std::path::PathBuf>> {
        let clean = crate::sanitize_suggested_filename(suggested_name);
        let esc = clean.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!("POSIX path of (choose file name default name \"{esc}\")");
        let output = Command::new("osascript").args(["-e", &script]).output()?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.contains("(-128)") || stderr.contains("User canceled") {
                return Ok(None);
            }
            anyhow::bail!("macOS save dialog failed: {}", stderr.trim());
        }
        let chosen = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if chosen.is_empty() {
            Ok(None)
        } else {
            Ok(Some(std::path::PathBuf::from(chosen)))
        }
    }
}
