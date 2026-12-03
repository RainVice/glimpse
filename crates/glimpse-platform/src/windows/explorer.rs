use std::{cell::RefCell, path::PathBuf};

use anyhow::Result;
use tracing::debug;
use windows::Win32::{
    Foundation::HWND,
    System::{
        Com::{
            CLSCTX_ALL, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance,
            CoInitializeEx, CoTaskMemFree, CoUninitialize, IServiceProvider,
        },
        Variant::VARIANT,
    },
    UI::{
        Accessibility::{
            CUIAutomation, IUIAutomation, UIA_ComboBoxControlTypeId, UIA_DocumentControlTypeId,
            UIA_EditControlTypeId,
        },
        Shell::{
            IFolderView, IShellBrowser, IShellItemArray, IShellWindows, IWebBrowserApp,
            SID_STopLevelBrowser, SIGDN_FILESYSPATH, SVGIO_SELECTION, SWC_DESKTOP,
            SWFO_NEEDDISPATCH, ShellWindows,
        },
        WindowsAndMessaging::{
            FindWindowExW, GUITHREADINFO, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo,
            GetWindowThreadProcessId,
        },
    },
};
use windows_core::{Interface, PCWSTR, w};

use crate::SelectionSnapshot;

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

pub(super) fn is_foreground_file_manager() -> bool {
    // SAFETY: Non-mutating query of current foreground HWND.
    is_file_manager_hwnd(unsafe { GetForegroundWindow() })
}

pub(super) fn is_file_manager_ready() -> bool {
    with_thread_com(|com| foreground_file_manager(com).is_some())
}

pub(super) fn resolve_selection() -> Result<Option<SelectionSnapshot>> {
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
        Ok(Some(SelectionSnapshot { selected }))
    })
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
pub(super) fn is_file_manager_hwnd(hwnd: HWND) -> bool {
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
