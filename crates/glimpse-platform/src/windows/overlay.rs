use windows::Win32::{
    Foundation::{COLORREF, HWND},
    Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute},
    UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, LWA_ALPHA, SW_HIDE,
        SW_SHOWNOACTIVATE, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
        SWP_SHOWWINDOW, SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos,
        ShowWindowAsync, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
    },
};

pub(super) fn configure_floating_overlay(raw_handle: isize, topmost: bool) {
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

pub(super) fn configure_floating_overlay_hidden(raw_handle: isize, _topmost: bool) {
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

pub(super) fn show_overlay_prepare_transparent(raw_handle: isize, topmost: bool) {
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

pub(super) fn reveal_overlay_opaque(raw_handle: isize) {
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

pub(super) fn hide_overlay_prepare(raw_handle: isize) {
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

pub(super) fn hide_overlay(raw_handle: isize) {
    if raw_handle == 0 {
        return;
    }
    let hwnd = HWND(raw_handle as *mut core::ffi::c_void);
    // SAFETY: Hides our floating overlay cleanly without leaving a taskbar button.
    unsafe {
        let _ = ShowWindowAsync(hwnd, SW_HIDE);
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
