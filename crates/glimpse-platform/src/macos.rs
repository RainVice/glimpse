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
}
