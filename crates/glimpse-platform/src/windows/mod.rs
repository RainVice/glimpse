mod autostart;
mod explorer;
mod hooks;
mod overlay;
mod tray;

use std::{path::Path, process::Command, sync::mpsc::Receiver};

use anyhow::{Result, bail};
use glimpse_core::configure_no_window;
use windows::Win32::{
    Foundation::HANDLE,
    System::{
        Memory::{GetProcessHeaps, HEAP_FLAGS, HeapCompact},
        ProcessStatus::K32EmptyWorkingSet,
        Threading::{GetCurrentProcess, SetProcessWorkingSetSize},
    },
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
        // SAFETY: Compact all process heaps so deallocated Rust/CRT/D2D/DirectWrite segments are
        // decommitted back to the OS, then trim standby pages from the process working set while
        // keeping the hidden window and GPU device warm for instant (<15ms) reopen.
        unsafe {
            let mut stack_heaps = [HANDLE::default(); 32];
            let count = GetProcessHeaps(&mut stack_heaps) as usize;
            if count > 0 && count <= stack_heaps.len() {
                for &heap in &stack_heaps[..count] {
                    if !heap.is_invalid() {
                        let _ = HeapCompact(heap, HEAP_FLAGS(0));
                    }
                }
            } else if count > stack_heaps.len() {
                let mut dyn_heaps = vec![HANDLE::default(); count];
                let filled = (GetProcessHeaps(&mut dyn_heaps) as usize).min(dyn_heaps.len());
                for &heap in &dyn_heaps[..filled] {
                    if !heap.is_invalid() {
                        let _ = HeapCompact(heap, HEAP_FLAGS(0));
                    }
                }
            }
            let proc = GetCurrentProcess();
            let _ = SetProcessWorkingSetSize(proc, usize::MAX, usize::MAX);
            let _ = K32EmptyWorkingSet(proc);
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

    fn update_tray_state(&self, state: crate::TrayBadgeState) {
        tray::update_tray_state(state);
    }

    fn show_tray_notification(
        &self,
        title: &str,
        body: &str,
        click_action: crate::TrayNotificationAction,
    ) {
        tray::show_tray_notification(title, body, click_action);
    }

    fn stop_tray_loop(&self) {
        tray::stop_tray_loop();
    }

    fn configure_floating_overlay(&self, raw_handle: isize, topmost: bool) {
        overlay::configure_floating_overlay(raw_handle, topmost);
    }

    fn configure_standard_window(&self, raw_handle: isize, dark: bool) {
        overlay::configure_standard_window(raw_handle, dark);
    }

    fn focus_standard_window(&self, raw_handle: isize) {
        overlay::focus_standard_window(raw_handle);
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

    fn set_overlay_dark_mode(&self, raw_handle: isize, dark: bool) {
        overlay::set_overlay_dark_mode(raw_handle, dark);
    }
}
