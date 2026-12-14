mod autostart;
mod explorer;
mod hooks;
mod overlay;
mod tray;

use std::{path::Path, process::Command, sync::mpsc::Receiver};

use anyhow::{Result, bail};
use glimpse_core::configure_no_window;
use windows::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::{
        Memory::{GetProcessHeaps, HEAP_FLAGS, HeapCompact},
        ProcessStatus::{
            K32EmptyWorkingSet, K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
            PROCESS_MEMORY_COUNTERS_EX,
        },
        Threading::{
            GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            SetProcessWorkingSetSize,
        },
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
        // SAFETY: Compacts process heaps and trims standby working-set pages once after hiding or
        // hidden prewarm settles, keeping the warm overlay & GPU device hot for <30ms reopen.
        unsafe {
            let mut stack_heaps = [HANDLE::default(); 32];
            let mut dyn_heaps = Vec::new();
            let count = GetProcessHeaps(&mut stack_heaps) as usize;
            let heaps: &[HANDLE] = if count <= stack_heaps.len() {
                &stack_heaps[..count]
            } else {
                dyn_heaps.resize(count, HANDLE::default());
                let filled = (GetProcessHeaps(&mut dyn_heaps) as usize).min(dyn_heaps.len());
                &dyn_heaps[..filled]
            };
            for &heap in heaps {
                if !heap.is_invalid() {
                    let _ = HeapCompact(heap, HEAP_FLAGS(0));
                }
            }
            let proc = GetCurrentProcess();
            let _ = SetProcessWorkingSetSize(proc, usize::MAX, usize::MAX);
            let _ = K32EmptyWorkingSet(proc);
        }
    }

    fn process_private_bytes(&self, pid: u32) -> Option<u64> {
        if pid == 0 {
            return None;
        }
        // SAFETY: Opens a limited query-only handle to our child worker process and reads its
        // commit/private byte counter before closing the handle.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut counters = PROCESS_MEMORY_COUNTERS_EX {
                cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
                ..Default::default()
            };
            let ok = K32GetProcessMemoryInfo(
                handle,
                (&raw mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
                counters.cb,
            )
            .as_bool();
            let _ = CloseHandle(handle);
            ok.then_some(counters.PrivateUsage as u64)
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

    fn set_global_preview_hotkey(&self, spec: Option<&glimpse_core::HotkeySpec>) {
        hooks::set_global_preview_hotkey(spec);
    }

    fn set_mouse_follow_enabled(&self, enabled: bool) {
        hooks::set_mouse_follow_enabled(enabled);
    }

    fn set_overlay_escape_watcher(
        &self,
        viewer_hwnd: isize,
        enabled: bool,
        on_escape: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
    ) {
        hooks::set_overlay_escape_watcher(viewer_hwnd, enabled, on_escape);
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

    fn hide_standard_window(&self, raw_handle: isize) {
        overlay::hide_overlay(raw_handle);
    }

    fn toggle_maximize_window(&self, raw_handle: isize) -> bool {
        overlay::toggle_maximize_window(raw_handle)
    }

    fn configure_floating_overlay_hidden(
        &self,
        raw_handle: isize,
        topmost: bool,
        initial_rect: Option<(i32, i32, i32, i32)>,
    ) {
        overlay::configure_floating_overlay_hidden(raw_handle, topmost, initial_rect);
    }

    fn show_overlay_prepare_cloaked(&self, raw_handle: isize, topmost: bool) {
        overlay::show_overlay_prepare_cloaked(raw_handle, topmost);
    }

    fn reveal_overlay(&self, raw_handle: isize) {
        overlay::reveal_overlay(raw_handle);
    }

    fn hide_overlay(&self, raw_handle: isize) {
        overlay::hide_overlay(raw_handle);
    }

    fn set_overlay_topmost(&self, raw_handle: isize, topmost: bool) {
        overlay::set_overlay_topmost(raw_handle, topmost);
    }

    fn pick_save_file_path(
        &self,
        owner_handle: isize,
        suggested_name: &str,
    ) -> Result<Option<std::path::PathBuf>> {
        use windows::Win32::{
            Foundation::{ERROR_CANCELLED, HWND},
            System::Com::{
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
                CoTaskMemFree, CoUninitialize,
            },
            UI::Shell::{
                FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FileSaveDialog, IFileSaveDialog,
                SIGDN_FILESYSPATH,
            },
        };

        struct ComGuard(bool);
        impl Drop for ComGuard {
            fn drop(&mut self) {
                if self.0 {
                    // SAFETY: Balanced with CoInitializeEx on the same thread.
                    unsafe { CoUninitialize() };
                }
            }
        }

        let _com = ComGuard(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok());
        let dialog: IFileSaveDialog =
            unsafe { CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER) }?;
        let opts = unsafe { dialog.GetOptions()? };
        unsafe { dialog.SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM)? };

        let clean_name = crate::sanitize_suggested_filename(suggested_name);
        let wide_name = HSTRING::from(clean_name);
        unsafe { dialog.SetFileName(&wide_name)? };

        let owner = (owner_handle != 0).then_some(HWND(owner_handle as *mut core::ffi::c_void));
        match unsafe { dialog.Show(owner) } {
            Ok(()) => {}
            Err(err) if err.code() == ERROR_CANCELLED.to_hresult() => return Ok(None),
            Err(err) => return Err(err.into()),
        }

        let item = unsafe { dialog.GetResult()? };
        let pwstr = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH)? };
        let path_str = unsafe { pwstr.to_string() };
        unsafe { CoTaskMemFree(Some(pwstr.0 as *const core::ffi::c_void)) };
        Ok(Some(std::path::PathBuf::from(path_str?)))
    }

    fn show_popup_menu(
        &self,
        owner_handle: isize,
        items: &[crate::NativeMenuItem],
    ) -> Option<usize> {
        use windows::Win32::{
            Foundation::{HWND, POINT},
            UI::WindowsAndMessaging::{
                AppendMenuW, CreatePopupMenu, DestroyMenu, GetCursorPos, MF_CHECKED, MF_GRAYED,
                MF_SEPARATOR, MF_STRING, TPM_LEFTBUTTON, TPM_NONOTIFY, TPM_RETURNCMD,
                TrackPopupMenuEx,
            },
        };

        if items.is_empty() || owner_handle == 0 {
            return None;
        }
        let hmenu = unsafe { CreatePopupMenu().ok()? };
        for (idx, item) in items.iter().enumerate() {
            match item {
                crate::NativeMenuItem::Separator => {
                    let _ = unsafe { AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null()) };
                }
                crate::NativeMenuItem::Action {
                    label,
                    checked,
                    enabled,
                } => {
                    let mut flags = MF_STRING;
                    if *checked {
                        flags |= MF_CHECKED;
                    }
                    if !*enabled {
                        flags |= MF_GRAYED;
                    }
                    let wide = HSTRING::from(label.as_str());
                    let _ = unsafe { AppendMenuW(hmenu, flags, idx + 1, &wide) };
                }
            }
        }
        let mut pt = POINT::default();
        let _ = unsafe { GetCursorPos(&mut pt) };
        let hwnd = HWND(owner_handle as *mut core::ffi::c_void);
        let chosen = unsafe {
            TrackPopupMenuEx(
                hmenu,
                (TPM_RETURNCMD | TPM_NONOTIFY | TPM_LEFTBUTTON).0,
                pt.x,
                pt.y,
                hwnd,
                None,
            )
        };
        let _ = unsafe { DestroyMenu(hmenu) };
        if chosen.0 > 0 {
            Some((chosen.0 as usize).saturating_sub(1))
        } else {
            None
        }
    }

    fn set_overlay_dark_mode(&self, raw_handle: isize, dark: bool) {
        overlay::set_overlay_dark_mode(raw_handle, dark);
    }
}
