use std::{
    cell::RefCell,
    ffi::OsStr,
    os::windows::{ffi::OsStrExt, process::CommandExt},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
};

use anyhow::{Result, bail};
use tracing::{debug, warn};
use windows::Win32::{
    Foundation::{COLORREF, CloseHandle, HWND, LPARAM, LRESULT, POINT, WPARAM},
    Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute},
    System::{
        Com::{
            CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance,
            CoInitializeEx, CoTaskMemFree, CoUninitialize, IServiceProvider,
        },
        LibraryLoader::GetModuleHandleW,
        Registry::{
            HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey,
            RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
        },
        Threading::{CreateMutexW, GetCurrentProcess, SetProcessWorkingSetSize},
        Variant::VARIANT,
    },
    UI::{
        Accessibility::{
            CUIAutomation, HWINEVENTHOOK, IUIAutomation, SetWinEventHook,
            UIA_ComboBoxControlTypeId, UIA_DocumentControlTypeId, UIA_EditControlTypeId,
            UnhookWinEvent,
        },
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_LWIN, VK_MENU, VK_RETURN,
            VK_RIGHT, VK_RWIN, VK_SPACE, VK_UP,
        },
        Shell::{
            IFolderView, IShellBrowser, IShellItemArray, IShellWindows, IWebBrowserApp, NIF_ICON,
            NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
            SID_STopLevelBrowser, SIGDN_FILESYSPATH, SVGIO_SELECTION, SWC_DESKTOP,
            SWFO_NEEDDISPATCH, Shell_NotifyIconW, ShellWindows,
        },
        WindowsAndMessaging::{
            AppendMenuW, CallNextHookEx, CreateIconFromResourceEx, CreatePopupMenu,
            CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DispatchMessageW,
            EVENT_SYSTEM_FOREGROUND, FindWindowExW, GUITHREADINFO, GWL_EXSTYLE, GetClassNameW,
            GetCursorPos, GetForegroundWindow, GetGUIThreadInfo, GetMessageW, GetWindowLongPtrW,
            GetWindowThreadProcessId, HHOOK, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST,
            IDI_APPLICATION, KBDLLHOOKSTRUCT, LR_DEFAULTCOLOR, LWA_ALPHA, LoadIconW, MF_CHECKED,
            MF_DISABLED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
            PostQuitMessage, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_FRAMECHANGED,
            SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
            SetForegroundWindow, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos,
            SetWindowsHookExW, ShowWindowAsync, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TrackPopupMenu,
            TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WINDOW_EX_STYLE, WINDOW_STYLE,
            WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP, WM_COMMAND, WM_DESTROY,
            WM_KEYDOWN, WM_RBUTTONUP, WNDCLASSW, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
        },
    },
};
use windows_core::{Interface, PCWSTR, w};

use crate::{HookKey, PlatformBridge, SelectionSnapshot, TrayCommand};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const RUN_KEY_PATH: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_VALUE_NAME: PCWSTR = w!("Glimpse");
const APP_MUTEX_NAME: PCWSTR = w!("GlimpseSingleInstanceMutex");
const TRAY_ICON_PNG: &[u8] = include_bytes!("../../../assets/glimpse-tray-32.png");

const WM_TRAY_ICON: u32 = WM_APP + 1;
const MENU_AUTOSTART: usize = 1001;
const MENU_OPEN_PLUGINS: usize = 1002;
const MENU_QUIT: usize = 1003;
const MENU_LANG_SYSTEM: usize = 1010;
const MENU_LANG_ZH_CN: usize = 1011;
const MENU_LANG_ZH_TW: usize = 1012;
const MENU_LANG_JA: usize = 1013;
const MENU_LANG_EN: usize = 1014;

static HOOK_SENDER: OnceLock<SyncSender<HookKey>> = OnceLock::new();
static FG_SENDER: OnceLock<SyncSender<bool>> = OnceLock::new();
static FG_LAST_IN_FILE_MANAGER: AtomicBool = AtomicBool::new(false);
type TrayCallback = Box<dyn Fn(TrayCommand) + Send + 'static>;
static TRAY_HANDLER: OnceLock<Mutex<TrayCallback>> = OnceLock::new();

pub struct WindowsPlatform;

/// Per-thread cached COM STA + `IUIAutomation` + `IShellWindows` handles.
/// Eliminates repeated `CoInitializeEx` / `CoCreateInstance` overhead on every Spacebar press.
struct ThreadComContext {
    should_uninit: bool,
    uia: Option<IUIAutomation>,
    shell_windows: Option<IShellWindows>,
}

impl ThreadComContext {
    fn new() -> Self {
        // SAFETY: Initializes COM STA once on the calling worker thread.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self {
            should_uninit: hr.is_ok(),
            uia: None,
            shell_windows: None,
        }
    }

    fn uia(&mut self) -> Option<IUIAutomation> {
        if self.uia.is_none() {
            self.uia = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok();
        }
        self.uia.clone()
    }

    fn shell_windows(&mut self) -> windows_core::Result<IShellWindows> {
        if let Some(sw) = &self.shell_windows {
            return Ok(sw.clone());
        }
        let sw: IShellWindows = unsafe { CoCreateInstance(&ShellWindows, None, CLSCTX_ALL) }?;
        self.shell_windows = Some(sw.clone());
        Ok(sw)
    }
}

impl Drop for ThreadComContext {
    fn drop(&mut self) {
        // Always release COM interface proxies BEFORE calling CoUninitialize.
        self.uia = None;
        self.shell_windows = None;
        if self.should_uninit {
            // SAFETY: Balanced with `CoInitializeEx` on the same thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

thread_local! {
    static THREAD_COM: RefCell<Option<ThreadComContext>> = const { RefCell::new(None) };
}

fn with_thread_com<R>(f: impl FnOnce(&mut ThreadComContext) -> R) -> R {
    THREAD_COM.with(|cell| {
        let mut slot = cell.borrow_mut();
        let ctx = slot.get_or_insert_with(ThreadComContext::new);
        f(ctx)
    })
}

impl PlatformBridge for WindowsPlatform {
    fn platform_name(&self) -> &'static str {
        "windows"
    }

    fn is_foreground_file_manager(&self) -> bool {
        // SAFETY: Non-mutating query of current foreground HWND.
        is_file_manager_hwnd(unsafe { GetForegroundWindow() })
    }

    fn is_file_manager_ready(&self) -> bool {
        with_thread_com(|com| foreground_file_manager(com).is_some())
    }

    fn start_foreground_watcher(&self) -> Result<Option<Receiver<bool>>> {
        let (tx, rx) = mpsc::sync_channel::<bool>(16);
        if FG_SENDER.set(tx).is_err() {
            warn!("foreground watcher sender already initialized");
        }

        std::thread::Builder::new()
            .name("glimpse-fg-watch".to_string())
            .spawn(|| {
                // SAFETY: Event-driven OS foreground hook (zero polling, out-of-context).
                let hook = unsafe {
                    SetWinEventHook(
                        EVENT_SYSTEM_FOREGROUND,
                        EVENT_SYSTEM_FOREGROUND,
                        None,
                        Some(fg_event_proc),
                        0,
                        0,
                        WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                    )
                };
                if hook.is_invalid() {
                    warn!("failed to install EVENT_SYSTEM_FOREGROUND hook");
                    return;
                }

                // Emit initial foreground state once so daemon reacts if launched inside Explorer.
                let initial = is_file_manager_hwnd(unsafe { GetForegroundWindow() });
                FG_LAST_IN_FILE_MANAGER.store(initial, Ordering::Relaxed);
                if initial && let Some(tx) = FG_SENDER.get() {
                    let _ = tx.try_send(true);
                }

                let mut msg = MSG::default();
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }

                unsafe {
                    let _ = UnhookWinEvent(hook);
                }
            })?;

        Ok(Some(rx))
    }

    fn trim_working_set(&self) {
        // SAFETY: Passing (usize::MAX, usize::MAX) asks Windows to trim standby pages
        // from this process's working set cleanly without breaking mapped code or GPU state.
        unsafe {
            let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
        }
    }

    fn resolve_selection(&self) -> Result<Option<SelectionSnapshot>> {
        with_thread_com(|com| {
            let Some((fg, is_desktop)) = foreground_file_manager(com) else {
                return Ok(None);
            };

            let selected = if is_desktop {
                query_desktop_selection(com)?
            } else {
                query_explorer_selection(com, fg)?
            };

            if selected.is_empty() {
                return Ok(None);
            }

            // Do not block the Spacebar IPC hot path scanning large directories;
            // the viewer resolves sorted siblings fast and preloads asynchronously.
            Ok(Some(SelectionSnapshot {
                selected,
                neighbors: Vec::new(),
            }))
        })
    }

    fn open_with_default(&self, path: &Path) -> Result<()> {
        Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(path)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        Ok(())
    }

    fn is_autostart_enabled(&self) -> bool {
        let mut hkey = HKEY::default();
        // SAFETY: Read-only check under HKCU\...\Run.
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                RUN_KEY_PATH,
                None,
                KEY_QUERY_VALUE,
                &mut hkey,
            )
        };
        if status.is_err() {
            return false;
        }
        let exists =
            unsafe { RegQueryValueExW(hkey, RUN_VALUE_NAME, None, None, None, None).is_ok() };
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        exists
    }

    fn set_autostart(&self, enabled: bool) -> Result<()> {
        let mut hkey = HKEY::default();
        // SAFETY: Writes or removes HKCU\...\Run\Glimpse for current user only.
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                RUN_KEY_PATH,
                None,
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if status.is_err() {
            bail!("failed to open HKCU Run registry key: {status:?}");
        }

        let res = if enabled {
            let exe = std::env::current_exe()?;
            let quoted = format!("\"{}\"", exe.display());
            let wide: Vec<u16> = OsStr::new(&quoted)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            let bytes =
                unsafe { std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2) };
            unsafe { RegSetValueExW(hkey, RUN_VALUE_NAME, None, REG_SZ, Some(bytes)) }
        } else {
            unsafe { RegDeleteValueW(hkey, RUN_VALUE_NAME) }
        };

        unsafe {
            let _ = RegCloseKey(hkey);
        }

        if res.is_err() {
            bail!("failed to update autostart registry value: {res:?}");
        }
        Ok(())
    }

    fn start_keyboard_hook(&self) -> Result<Option<Receiver<HookKey>>> {
        let (tx, rx) = mpsc::sync_channel::<HookKey>(64);
        if HOOK_SENDER.set(tx).is_err() {
            warn!("keyboard hook sender already initialized");
        }

        std::thread::Builder::new()
            .name("glimpse-ll-hook".to_string())
            .spawn(|| {
                // SAFETY: Installs a lightweight WH_KEYBOARD_LL hook on a dedicated Win32 message loop.
                let hook: HHOOK = match unsafe {
                    SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0)
                } {
                    Ok(h) => h,
                    Err(err) => {
                        warn!(error = %err, "failed to install WH_KEYBOARD_LL hook");
                        return;
                    }
                };

                let mut msg = MSG::default();
                while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }

                unsafe {
                    let _ = UnhookWindowsHookEx(hook);
                }
            })?;

        Ok(Some(rx))
    }

    fn run_tray_loop(&self, on_command: Box<dyn Fn(TrayCommand) + Send + 'static>) -> Result<bool> {
        let _ = TRAY_HANDLER.set(Mutex::new(on_command));

        // SAFETY: Standard Win32 named mutex + hidden message window + Shell_NotifyIconW tray lifecycle.
        unsafe {
            let app_mutex = CreateMutexW(None, false, APP_MUTEX_NAME).ok();
            let hmodule = GetModuleHandleW(None)?;
            let hinstance = hmodule.into();
            let class_name = w!("GlimpseDaemonTrayWindow");

            let wc = WNDCLASSW {
                lpfnWndProc: Some(tray_wnd_proc),
                hInstance: hinstance,
                lpszClassName: class_name,
                ..Default::default()
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                class_name,
                w!("Glimpse Tray"),
                WINDOW_STYLE::default(),
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance),
                None,
            )?;

            let (tray_icon, owns_icon) = match CreateIconFromResourceEx(
                TRAY_ICON_PNG,
                true,
                0x0003_0000,
                32,
                32,
                LR_DEFAULTCOLOR,
            ) {
                Ok(icon) => (icon, true),
                Err(_) => (LoadIconW(None, IDI_APPLICATION).unwrap_or_default(), false),
            };

            let mut nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_INFO,
                uCallbackMessage: WM_TRAY_ICON,
                hIcon: tray_icon,
                dwInfoFlags: NIIF_INFO,
                ..Default::default()
            };

            let cfg = glimpse_core::AppConfig::load();
            let s = glimpse_core::Locale::from_config_or_system(&cfg).strings();
            copy_utf16_str(&mut nid.szTip, s.tray_tip);
            copy_utf16_str(&mut nid.szInfoTitle, s.tray_ready_title);
            copy_utf16_str(&mut nid.szInfo, s.tray_ready_body);

            let _ = Shell_NotifyIconW(NIM_ADD, &nid);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            if owns_icon {
                let _ = DestroyIcon(tray_icon);
            }
            if let Some(mutex) = app_mutex {
                let _ = CloseHandle(mutex);
            }
        }

        Ok(true)
    }

    fn configure_floating_overlay(&self, raw_handle: isize, topmost: bool) {
        if raw_handle == 0 {
            return;
        }
        let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
        // SAFETY: Valid Win32 HWND owned by the active GPUI preview window.
        unsafe {
            // Hide from the Windows taskbar (`ShowInTaskbar = false`) like QuickLook.
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let next_ex = (ex & !(WS_EX_APPWINDOW.0 as isize)) | (WS_EX_TOOLWINDOW.0 as isize);
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_ex);

            // Enable native Windows 11 rounded corners and soft DWM drop shadow.
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const corner).cast(),
                std::mem::size_of_val(&corner) as u32,
            );

            // Place above Explorer WITHOUT stealing focus (`SWP_NOACTIVATE` + `SW_SHOWNOACTIVATE`).
            let insert_after = if topmost { HWND_TOPMOST } else { HWND_TOP };
            let _ = SetWindowPos(
                hwnd,
                Some(insert_after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED | SWP_SHOWWINDOW,
            );
            let _ = ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE);
        }
    }

    fn configure_floating_overlay_hidden(&self, raw_handle: isize, _topmost: bool) {
        if raw_handle == 0 {
            return;
        }
        let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
        // SAFETY: Configures toolwindow + rounded corners + alpha=0 WITHOUT showing or activating,
        // keeping pre-warmed background viewers 100% invisible with zero taskbar icon or flash.
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let next_ex = (ex & !(WS_EX_APPWINDOW.0 as isize))
                | (WS_EX_TOOLWINDOW.0 as isize)
                | (WS_EX_LAYERED.0 as isize);
            if next_ex != ex {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_ex);
            }
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);

            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const corner).cast(),
                std::mem::size_of_val(&corner) as u32,
            );
        }
    }

    fn show_overlay_prepare_transparent(&self, raw_handle: isize, topmost: bool) {
        if raw_handle == 0 {
            return;
        }
        let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
        // SAFETY: Sets WS_EX_LAYERED alpha=0 BEFORE showing the HWND so DWM never flashes the
        // previous file's stale GPU swapchain while GPUI renders frame 1 of the new document.
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let next_ex = (ex & !(WS_EX_APPWINDOW.0 as isize))
                | (WS_EX_TOOLWINDOW.0 as isize)
                | (WS_EX_LAYERED.0 as isize);
            if next_ex != ex {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_ex);
            }
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);

            let insert_after = if topmost { HWND_TOPMOST } else { HWND_TOP };
            let _ = ShowWindowAsync(hwnd, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(
                hwnd,
                Some(insert_after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }

    fn reveal_overlay_opaque(&self, raw_handle: isize) {
        if raw_handle == 0 {
            return;
        }
        let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
        // SAFETY: Restores full opacity and strips WS_EX_LAYERED so Windows 11 Mica/ClearType
        // compositing runs natively once GPUI has presented the fresh frame.
        unsafe {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let next_ex = ex & !(WS_EX_LAYERED.0 as isize);
            if next_ex != ex {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_ex);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
    }

    fn hide_overlay_prepare(&self, raw_handle: isize) {
        if raw_handle == 0 {
            return;
        }
        let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
        // SAFETY: Instantly hides pixels via alpha=0 while keeping IsWindowVisible(hwnd) true for
        // one frame so GPUI flushes a clean blank frame over the DWM swapchain before SW_HIDE.
        unsafe {
            let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
            let next_ex = ex | (WS_EX_LAYERED.0 as isize);
            if next_ex != ex {
                SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_ex);
            }
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
        }
    }

    fn hide_overlay(&self, raw_handle: isize) {
        if raw_handle == 0 {
            return;
        }
        let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
        // SAFETY: Hides our floating overlay cleanly without leaving a taskbar button.
        unsafe {
            let _ = ShowWindowAsync(hwnd, SW_HIDE);
        }
    }

    fn set_overlay_topmost(&self, raw_handle: isize, topmost: bool) {
        if raw_handle == 0 {
            return;
        }
        let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
        // SAFETY: Updates Z-order without altering size, position, or keyboard focus.
        unsafe {
            let insert_after = if topmost {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            };
            let _ = SetWindowPos(
                hwnd,
                Some(insert_after),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

fn copy_utf16_str(dst: &mut [u16], text: &str) {
    let max_chars = dst.len().saturating_sub(1);
    for (slot, code_unit) in dst.iter_mut().take(max_chars).zip(text.encode_utf16()) {
        *slot = code_unit;
    }
}

/// Ultra-fast low-level keyboard hook callback (< 50µs, ZERO COM/UIA/IO).
unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && (wparam.0 as u32) == WM_KEYDOWN {
        // SAFETY: `lparam` points to `KBDLLHOOKSTRUCT` for WH_KEYBOARD_LL.
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let has_modifier = unsafe {
            GetAsyncKeyState(VK_CONTROL.0 as i32) < 0
                || GetAsyncKeyState(VK_MENU.0 as i32) < 0
                || GetAsyncKeyState(VK_LWIN.0 as i32) < 0
                || GetAsyncKeyState(VK_RWIN.0 as i32) < 0
        };

        if !has_modifier {
            let mapped = match kb.vkCode as u16 {
                v if v == VK_SPACE.0 => Some(HookKey::Space),
                v if v == VK_ESCAPE.0 => Some(HookKey::Escape),
                v if v == VK_RETURN.0 => Some(HookKey::Enter),
                v if v == VK_LEFT.0 => Some(HookKey::Left),
                v if v == VK_RIGHT.0 => Some(HookKey::Right),
                v if v == VK_UP.0 => Some(HookKey::Up),
                v if v == VK_DOWN.0 => Some(HookKey::Down),
                _ => None,
            };
            if let (Some(key), Some(tx)) = (mapped, HOOK_SENDER.get()) {
                let _ = tx.try_send(key);
            }
        }
    }

    // SAFETY: Always chain to the next hook immediately.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY_ICON => {
            if (lparam.0 as u32) == WM_RBUTTONUP {
                unsafe { show_tray_menu(hwnd) };
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let cmd = match id {
                MENU_AUTOSTART => Some(TrayCommand::ToggleAutoStart),
                MENU_OPEN_PLUGINS => Some(TrayCommand::OpenPluginsFolder),
                MENU_LANG_SYSTEM => Some(TrayCommand::SetLanguage(None)),
                MENU_LANG_ZH_CN => Some(TrayCommand::SetLanguage(Some("zh-CN"))),
                MENU_LANG_ZH_TW => Some(TrayCommand::SetLanguage(Some("zh-TW"))),
                MENU_LANG_JA => Some(TrayCommand::SetLanguage(Some("ja"))),
                MENU_LANG_EN => Some(TrayCommand::SetLanguage(Some("en"))),
                MENU_QUIT => Some(TrayCommand::Quit),
                _ => None,
            };
            if let Some(cmd) = cmd {
                if let Some(handler) = TRAY_HANDLER.get()
                    && let Ok(guard) = handler.lock()
                {
                    guard(cmd);
                }
                if cmd == TrayCommand::Quit {
                    unsafe { PostQuitMessage(0) };
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe fn show_tray_menu(hwnd: HWND) {
    let Ok(menu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };
    let autostart_flag = if WindowsPlatform.is_autostart_enabled() {
        MF_CHECKED
    } else {
        MF_UNCHECKED
    };

    let cfg = glimpse_core::AppConfig::load();
    let s = glimpse_core::Locale::from_config_or_system(&cfg).strings();
    let to_wide =
        |text: &str| -> Vec<u16> { text.encode_utf16().chain(std::iter::once(0)).collect() };
    let w_header = to_wide(s.tray_header);
    let w_autostart = to_wide(s.tray_autostart);
    let w_plugins = to_wide(s.tray_plugins);
    let w_language = to_wide(s.tray_language);
    let w_lang_sys = to_wide(s.tray_lang_system);
    let w_lang_zh_cn = to_wide("简体中文");
    let w_lang_zh_tw = to_wide("繁體中文");
    let w_lang_ja = to_wide("日本語");
    let w_lang_en = to_wide("English");
    let w_quit = to_wide(s.tray_quit);

    let active_tag = cfg.language.as_deref();
    let check_for = |target: Option<&str>| {
        if active_tag == target {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        }
    };

    unsafe {
        let _ = AppendMenuW(
            menu,
            MF_STRING | MF_DISABLED | MF_GRAYED,
            0,
            PCWSTR(w_header.as_ptr()),
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING | autostart_flag,
            MENU_AUTOSTART,
            PCWSTR(w_autostart.as_ptr()),
        );
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_OPEN_PLUGINS,
            PCWSTR(w_plugins.as_ptr()),
        );

        if let Ok(lang_menu) = CreatePopupMenu() {
            let _ = AppendMenuW(
                lang_menu,
                MF_STRING | check_for(None),
                MENU_LANG_SYSTEM,
                PCWSTR(w_lang_sys.as_ptr()),
            );
            let _ = AppendMenuW(lang_menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                lang_menu,
                MF_STRING | check_for(Some("zh-CN")),
                MENU_LANG_ZH_CN,
                PCWSTR(w_lang_zh_cn.as_ptr()),
            );
            let _ = AppendMenuW(
                lang_menu,
                MF_STRING | check_for(Some("zh-TW")),
                MENU_LANG_ZH_TW,
                PCWSTR(w_lang_zh_tw.as_ptr()),
            );
            let _ = AppendMenuW(
                lang_menu,
                MF_STRING | check_for(Some("ja")),
                MENU_LANG_JA,
                PCWSTR(w_lang_ja.as_ptr()),
            );
            let _ = AppendMenuW(
                lang_menu,
                MF_STRING | check_for(Some("en")),
                MENU_LANG_EN,
                PCWSTR(w_lang_en.as_ptr()),
            );
            let _ = AppendMenuW(
                menu,
                MF_POPUP,
                lang_menu.0 as usize,
                PCWSTR(w_language.as_ptr()),
            );
        }

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(menu, MF_STRING, MENU_QUIT, PCWSTR(w_quit.as_ptr()));

        let mut pt = POINT::default();
        if GetCursorPos(&mut pt).is_ok() {
            let _ = SetForegroundWindow(hwnd);
            let _ = TrackPopupMenu(
                menu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                pt.x,
                pt.y,
                None,
                hwnd,
                None,
            );
        }
        let _ = DestroyMenu(menu);
    }
}

fn window_class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    // SAFETY: Valid buffer slice for GetClassNameW.
    let len = unsafe { GetClassNameW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

fn has_child_class(parent: HWND, class_name: PCWSTR) -> bool {
    // SAFETY: Non-mutating lookup of child window class.
    unsafe { FindWindowExW(Some(parent), None, class_name, PCWSTR::null()) }
        .is_ok_and(|h| !h.is_invalid())
}

/// Fast, zero-COM check for whether `hwnd` belongs to Windows File Explorer or the Desktop.
fn is_file_manager_hwnd(hwnd: HWND) -> bool {
    if hwnd.is_invalid() {
        return false;
    }
    let class_name = window_class_name(hwnd);
    if class_name == "CabinetWClass" || class_name == "ExploreWClass" {
        return true;
    }
    (class_name == "WorkerW" || class_name == "Progman")
        && has_child_class(hwnd, w!("SHELLDLL_DefView"))
}

/// Out-of-context WinEvent callback fired by Windows whenever foreground focus changes.
unsafe extern "system" fn fg_event_proc(
    _hook: HWINEVENTHOOK,
    _event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _id_event_thread: u32,
    _dwms_event_time: u32,
) {
    let in_fm = is_file_manager_hwnd(hwnd);
    let prev = FG_LAST_IN_FILE_MANAGER.swap(in_fm, Ordering::Relaxed);
    if in_fm != prev
        && let Some(tx) = FG_SENDER.get()
    {
        let _ = tx.try_send(in_fm);
    }
}

fn foreground_file_manager(com: &mut ThreadComContext) -> Option<(HWND, bool)> {
    // SAFETY: Standard Win32 query of current foreground window.
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_invalid() {
        return None;
    }

    let class_name = window_class_name(fg);
    let is_explorer = class_name == "CabinetWClass" || class_name == "ExploreWClass";
    let is_desktop = (class_name == "WorkerW" || class_name == "Progman")
        && has_child_class(fg, w!("SHELLDLL_DefView"));

    if !is_explorer && !is_desktop {
        return None;
    }

    // Anti-false-trigger guard: reject when typing in rename box, search box, address bar, or IME.
    if is_text_input_focused(com, fg) {
        debug!(class = %class_name, "ignoring trigger while text input / caret is active");
        return None;
    }

    Some((fg, is_desktop))
}

fn is_text_input_focused(com: &mut ThreadComContext, fg_hwnd: HWND) -> bool {
    // 1. Fast caret check via GetGUIThreadInfo (blocks F2 rename & search box typing).
    let thread_id = unsafe { GetWindowThreadProcessId(fg_hwnd, None) };
    if thread_id != 0 {
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if unsafe { GetGUIThreadInfo(thread_id, &mut info) }.is_ok() && !info.hwndCaret.is_invalid()
        {
            return true;
        }
    }

    // 2. UI Automation focused control check (blocks Win11 Explorer search/address Edit controls).
    if let Some(uia) = com.uia() {
        match unsafe { uia.GetFocusedElement() } {
            Ok(elem) => {
                if let Ok(ctrl_type) = unsafe { elem.CurrentControlType() } {
                    return ctrl_type == UIA_EditControlTypeId
                        || ctrl_type == UIA_ComboBoxControlTypeId
                        || ctrl_type == UIA_DocumentControlTypeId;
                }
            }
            Err(_) => {
                // Reset cached UIA handle if Explorer / RPC restarted.
                com.uia = None;
            }
        }
    }

    false
}

/// Resolves selected paths in Windows Explorer with explicit Windows 11 multi-tab
/// (`ShellTabWindowClass`) disambiguation.
fn query_explorer_selection(com: &mut ThreadComContext, fg_hwnd: HWND) -> Result<Vec<PathBuf>> {
    // On Win11 tabbed Explorer, the first `ShellTabWindowClass` child is the active visible tab.
    let active_tab_hwnd = unsafe {
        FindWindowExW(
            Some(fg_hwnd),
            None,
            w!("ShellTabWindowClass"),
            PCWSTR::null(),
        )
    }
    .ok()
    .filter(|h| !h.is_invalid());

    let shell_windows = com.shell_windows()?;
    let count = match unsafe { shell_windows.Count() } {
        Ok(c) => c,
        Err(_) => {
            com.shell_windows = None;
            let fresh = com.shell_windows()?;
            unsafe { fresh.Count() }?
        }
    };
    let shell_windows = com.shell_windows()?;

    for i in 0..count {
        let index = VARIANT::from(i);
        let Ok(disp) = (unsafe { shell_windows.Item(&index) }) else {
            continue;
        };
        let Ok(web) = disp.cast::<IWebBrowserApp>() else {
            continue;
        };
        let Ok(hwnd_ptr) = (unsafe { web.HWND() }) else {
            continue;
        };
        if hwnd_ptr.0 != fg_hwnd.0 as isize {
            continue;
        }

        let Ok(sp) = web.cast::<IServiceProvider>() else {
            continue;
        };
        let Ok(browser) = (unsafe { sp.QueryService::<IShellBrowser>(&SID_STopLevelBrowser) })
        else {
            continue;
        };

        if let Some(tab_hwnd) = active_tab_hwnd
            && let Ok(browser_hwnd) = (unsafe { browser.GetWindow() })
            && browser_hwnd != tab_hwnd
        {
            continue;
        }

        if let Ok(paths) = extract_paths_from_browser(&browser)
            && !paths.is_empty()
        {
            return Ok(paths);
        }
    }

    Ok(Vec::new())
}

fn query_desktop_selection(com: &mut ThreadComContext) -> Result<Vec<PathBuf>> {
    let shell_windows = com.shell_windows()?;
    let empty = VARIANT::default();
    let mut desktop_hwnd = 0i32;

    let disp = match unsafe {
        shell_windows.FindWindowSW(
            &empty,
            &empty,
            SWC_DESKTOP,
            &mut desktop_hwnd,
            SWFO_NEEDDISPATCH,
        )
    } {
        Ok(d) => d,
        Err(_) => {
            com.shell_windows = None;
            let fresh = com.shell_windows()?;
            unsafe {
                fresh.FindWindowSW(
                    &empty,
                    &empty,
                    SWC_DESKTOP,
                    &mut desktop_hwnd,
                    SWFO_NEEDDISPATCH,
                )
            }?
        }
    };
    let sp: IServiceProvider = disp.cast()?;
    let browser: IShellBrowser = unsafe { sp.QueryService(&SID_STopLevelBrowser) }?;
    extract_paths_from_browser(&browser)
}

fn extract_paths_from_browser(browser: &IShellBrowser) -> Result<Vec<PathBuf>> {
    let view = unsafe { browser.QueryActiveShellView() }?;
    let folder_view: IFolderView = view.cast()?;
    let items: IShellItemArray = unsafe { folder_view.Items(SVGIO_SELECTION) }?;
    let count = unsafe { items.GetCount() }?;

    let mut paths = Vec::with_capacity(count as usize);
    for idx in 0..count {
        let item = unsafe { items.GetItemAt(idx) }?;
        let Ok(pwstr) = (unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }) else {
            continue;
        };
        let path_str = unsafe { pwstr.to_string() }.unwrap_or_default();
        unsafe {
            CoTaskMemFree(Some(pwstr.0.cast()));
        }
        if !path_str.is_empty() {
            paths.push(PathBuf::from(path_str));
        }
    }
    Ok(paths)
}
