use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    Graphics::{
        Dwm::{
            DWMWA_CLOAK, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
            DWMWCP_ROUND, DwmSetWindowAttribute,
        },
        Gdi::{BeginPaint, EndPaint, GetUpdateRect, PAINTSTRUCT, ValidateRect},
    },
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            GWL_EXSTYLE, GetWindowLongPtrW, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST,
            IsWindowVisible, IsZoomed, SW_HIDE, SW_MAXIMIZE, SW_RESTORE, SW_SHOWNOACTIVATE,
            SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW,
            SetWindowLongPtrW, SetWindowPos, ShowWindow, WM_NCDESTROY, WM_PAINT, WS_EX_APPWINDOW,
            WS_EX_TOOLWINDOW,
        },
    },
};
use windows_core::BOOL;

/// Distinct Win32 subclass ID ("GLPS") for the hidden-overlay `WM_PAINT` guard.
const OVERLAY_PAINT_GUARD_SUBCLASS_ID: usize = 0x474C_5053;

/// Subclass guard that neutralizes hidden-window `WM_PAINT` loops on Windows.
///
/// Upstream `gpui-fast-windows` validates `WM_PAINT` via `ValidateRect(hwnd, NULL)`, which
/// Windows' `xxxRedrawWindow` turns into a no-op whenever `!IsWindowVisible(hwnd)`. If a hidden
/// overlay ever retains a dirty update region, `GetMessageW` re-delivers `WM_PAINT` in an
/// infinite 100%-CPU kernel syscall loop. Calling `BeginPaint`/`EndPaint` while hidden
/// unconditionally clears both `hrgnUpdate` and `WFINTERNALPAINT`, guaranteeing 0.0% idle CPU.
unsafe extern "system" fn hidden_paint_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    _ref_data: usize,
) -> LRESULT {
    if msg == WM_PAINT && !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        let mut ps = PAINTSTRUCT::default();
        unsafe {
            let _ = BeginPaint(hwnd, &mut ps);
            let _ = EndPaint(hwnd, &ps);
        }
        return LRESULT(0);
    }
    if msg == WM_NCDESTROY {
        unsafe {
            let _ = RemoveWindowSubclass(hwnd, Some(hidden_paint_subclass_proc), uid_subclass);
        }
    }
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

unsafe fn install_hidden_paint_guard(hwnd: HWND) {
    // Idempotent per `(pfnSubclass, uIdSubclass)`: updates ref data if already attached.
    let _ = unsafe {
        SetWindowSubclass(
            hwnd,
            Some(hidden_paint_subclass_proc),
            OVERLAY_PAINT_GUARD_SUBCLASS_ID,
            0,
        )
    };
}

unsafe fn set_window_cloaked(hwnd: HWND, cloaked: bool) {
    let enabled = BOOL::from(cloaked);
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_CLOAK,
            (&raw const enabled).cast(),
            std::mem::size_of_val(&enabled) as u32,
        )
    };
}

unsafe fn drain_update_region(hwnd: HWND) {
    if unsafe { GetUpdateRect(hwnd, None, false) }.as_bool() {
        let mut ps = PAINTSTRUCT::default();
        unsafe {
            let _ = BeginPaint(hwnd, &mut ps);
            let _ = EndPaint(hwnd, &ps);
        }
    }
}

unsafe fn apply_toolwindow_and_round_corners(hwnd: HWND) {
    // Hide from the Windows taskbar (`ShowInTaskbar = false`) without ever touching `WS_EX_LAYERED`
    // (which conflicts with GPUI's `WS_EX_NOREDIRECTIONBITMAP` DirectComposition surface).
    let ex = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) };
    let next_ex = (ex & !(WS_EX_APPWINDOW.0 as isize)) | (WS_EX_TOOLWINDOW.0 as isize);
    if next_ex != ex {
        unsafe { SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next_ex) };
    }

    let corner = DWMWCP_ROUND;
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            std::mem::size_of_val(&corner) as u32,
        )
    };
}

pub(super) fn configure_floating_overlay(raw_handle: isize, topmost: bool) {
    if raw_handle == 0 {
        return;
    }
    let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
    // SAFETY: Valid Win32 HWND owned by the active GPUI preview window.
    unsafe {
        apply_toolwindow_and_round_corners(hwnd);
        install_hidden_paint_guard(hwnd);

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
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

pub(super) fn configure_floating_overlay_hidden(
    raw_handle: isize,
    _topmost: bool,
    initial_rect: Option<(i32, i32, i32, i32)>,
) {
    if raw_handle == 0 {
        return;
    }
    let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
    // SAFETY: Configures toolwindow + rounded corners + hidden-paint guard WITHOUT showing or
    // activating, and applies exact centered window bounds while hidden (since GPUI defers
    // SetWindowPlacement when `WindowOptions::show` is false).
    unsafe {
        apply_toolwindow_and_round_corners(hwnd);
        install_hidden_paint_guard(hwnd);

        if let Some((x, y, w, h)) = initial_rect
            && w > 0
            && h > 0
        {
            let _ = SetWindowPos(
                hwnd,
                None,
                x,
                y,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
            );
        }
        drain_update_region(hwnd);
    }
}

pub(super) fn show_overlay_prepare_cloaked(raw_handle: isize, topmost: bool) {
    if raw_handle == 0 {
        return;
    }
    let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
    // SAFETY: Uses native `DWMWA_CLOAK = 1` (fully compatible with DirectComposition / Mica)
    // before showing the HWND so GPUI renders Frame 1 invisibly with zero stale-frame flash.
    unsafe {
        apply_toolwindow_and_round_corners(hwnd);
        install_hidden_paint_guard(hwnd);
        set_window_cloaked(hwnd, true);

        let insert_after = if topmost { HWND_TOPMOST } else { HWND_TOP };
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

pub(super) fn reveal_overlay(raw_handle: isize) {
    if raw_handle == 0 {
        return;
    }
    let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
    // SAFETY: Atomically uncloaks the DWM surface once GPUI has presented the fresh frame.
    unsafe {
        set_window_cloaked(hwnd, false);
    }
}

pub(super) fn hide_overlay(raw_handle: isize) {
    if raw_handle == 0 {
        return;
    }
    let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
    // SAFETY: Clears cloak and validates any pending update region while still visible, hides the
    // HWND synchronously, then drains any residual update region via BeginPaint/EndPaint so the
    // hidden window enters deep idle with 0.0% CPU.
    unsafe {
        set_window_cloaked(hwnd, false);
        let _ = ValidateRect(Some(hwnd), None);
        let _ = ShowWindow(hwnd, SW_HIDE);
        drain_update_region(hwnd);
    }
}

pub(super) fn set_overlay_topmost(raw_handle: isize, topmost: bool) {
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

pub(super) fn set_overlay_dark_mode(raw_handle: isize, dark: bool) {
    if raw_handle == 0 {
        return;
    }
    let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
    let enabled: i32 = i32::from(dark);
    // SAFETY: Standard Windows 10/11 DWM attribute toggle for immersive dark window frame / Mica.
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const enabled).cast(),
            std::mem::size_of_val(&enabled) as u32,
        );
    }
}

pub(super) fn configure_standard_window(raw_handle: isize, dark: bool) {
    if raw_handle == 0 {
        return;
    }
    let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
    // SAFETY: Standard top-level desktop window: keeps taskbar visibility, applies Windows 11
    // rounded corners + DWM dark frame sync, without WS_EX_TOOLWINDOW or topmost forcing.
    unsafe {
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const corner).cast(),
            std::mem::size_of_val(&corner) as u32,
        );
    }
    set_overlay_dark_mode(raw_handle, dark);
}

pub(super) fn toggle_maximize_window(raw_handle: isize) -> bool {
    if raw_handle == 0 {
        return false;
    }
    let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
    // SAFETY: Properly toggles maximized <-> normal state (working around upstream
    // `gpui-fast-windows` `WindowsWindow::zoom()` which unconditionally calls `SW_MAXIMIZE`).
    unsafe {
        let cmd = if IsZoomed(hwnd).as_bool() {
            SW_RESTORE
        } else {
            SW_MAXIMIZE
        };
        let _ = ShowWindow(hwnd, cmd);
    }
    true
}

pub(super) fn focus_standard_window(raw_handle: isize) {
    if raw_handle == 0 {
        return;
    }
    let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
    // SAFETY: Restores minimized window and reliably brings a standard desktop window to the
    // foreground even when spawned/signaled from a background daemon process, without leaving
    // WS_EX_TOPMOST set afterwards.
    unsafe {
        use windows::Win32::{
            System::Threading::{AttachThreadInput, GetCurrentThreadId},
            UI::WindowsAndMessaging::{
                BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, IsIconic, SW_SHOW,
                SetForegroundWindow,
            },
        };

        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        } else {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }

        // Transient topmost bounce lifts cleanly above background windows without keeping topmost.
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW;
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
        let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
        let _ = BringWindowToTop(hwnd);

        let fg = GetForegroundWindow();
        let fg_tid = if fg.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, None)
        };
        let cur_tid = GetCurrentThreadId();
        let attached =
            fg_tid != 0 && fg_tid != cur_tid && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
        let _ = SetForegroundWindow(hwnd);
        if attached {
            let _ = AttachThreadInput(cur_tid, fg_tid, false);
        }
    }
}
