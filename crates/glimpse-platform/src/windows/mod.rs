mod autostart;
mod explorer;
mod hooks;
mod overlay;
mod tray;

use std::{path::Path, process::Command, sync::mpsc::Receiver};

use anyhow::{Result, bail};
use glimpse_core::configure_no_window;
use windows::Win32::{
    System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize},
    UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
};
use windows_core::{HSTRING, PCWSTR, w};

use crate::{HookKey, PlatformBridge, SelectionSnapshot, TrayCommand};

pub struct WindowsPlatform;

impl PlatformBridge for WindowsPlatform {
    fn platform_name(&self) -> &'static str {
        "windows"
    }

    fn is_foreground_file_manager(&self) -> bool {
        explorer::is_foreground_file_manager()
    }

    fn is_file_manager_ready(&self) -> bool {
        explorer::is_file_manager_ready()
    }

    fn start_foreground_watcher(&self) -> Result<Option<Receiver<bool>>> {
        hooks::start_foreground_watcher()
    }

    fn trim_working_set(&self) {
        // SAFETY: Passing (usize::MAX, usize::MAX) asks Windows to trim standby pages
        // from this process's working set cleanly without breaking mapped code or GPU state.
        unsafe {
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }

    fn resolve_selection(&self) -> Result<Option<SelectionSnapshot>> {
        explorer::resolve_selection()
    }

    fn open_with_default(&self, path: &Path) -> Result<()> {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", ""]).arg(path);
        configure_no_window(&mut cmd);
        cmd.spawn()?;
        Ok(())
    }

    fn open_url(&self, url: &str) -> Result<()> {
        let trimmed = url.trim();
        if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
            bail!("refusing to open non-HTTP(S) URL");
        }
        let url_wide = HSTRING::from(trimmed);
        // SAFETY: Valid null-terminated wide strings passed to Win32 ShellExecuteW.
        // Per Win32 documentation, a return HINSTANCE value > 32 indicates success.
        let res = unsafe {
            ShellExecuteW(
                None,
                w!("open"),
                &url_wide,
                PCWSTR::null(),
                PCWSTR::null(),
                SW_SHOWNORMAL,
            )
        };
        if (res.0 as isize) <= 32 {
            bail!("ShellExecuteW failed with code {}", res.0 as isize);
        }
        Ok(())
    }

    fn is_autostart_enabled(&self) -> bool {
        autostart::is_autostart_enabled()
    }

    fn set_autostart(&self, enabled: bool) -> Result<()> {
        autostart::set_autostart(enabled)
    }

    fn start_keyboard_hook(&self) -> Result<Option<Receiver<HookKey>>> {
        hooks::start_keyboard_hook()
    }

    fn run_tray_loop(&self, on_command: Box<dyn Fn(TrayCommand) + Send + 'static>) -> Result<bool> {
        tray::run_tray_loop(on_command)
    }

    fn configure_floating_overlay(&self, raw_handle: isize, topmost: bool) {
        overlay::configure_floating_overlay(raw_handle, topmost);
    }

    fn configure_floating_overlay_hidden(
        &self,
        raw_handle: isize,
        topmost: bool,
        initial_rect: Option<(i32, i32, i32, i32)>,
    ) {
        overlay::configure_floating_overlay_hidden(raw_handle, topmost, initial_rect);
    }

    fn show_overlay_prepare_transparent(&self, raw_handle: isize, topmost: bool) {
        overlay::show_overlay_prepare_transparent(raw_handle, topmost);
    }

    fn reveal_overlay_opaque(&self, raw_handle: isize) {
        overlay::reveal_overlay_opaque(raw_handle);
    }

    fn hide_overlay_prepare(&self, raw_handle: isize) {
        overlay::hide_overlay_prepare(raw_handle);
    }

    fn hide_overlay(&self, raw_handle: isize) {
        overlay::hide_overlay(raw_handle);
    }

    fn set_overlay_topmost(&self, raw_handle: isize, topmost: bool) {
        overlay::set_overlay_topmost(raw_handle, topmost);
    }
}
