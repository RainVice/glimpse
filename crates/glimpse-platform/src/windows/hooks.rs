use std::sync::{
    OnceLock,
    atomic::{AtomicBool, AtomicU32, Ordering},
    mpsc::{self, Receiver, SyncSender},
};

use anyhow::Result;
use glimpse_core::{HotkeySpec, MOD_BIT_ALT, MOD_BIT_CTRL, MOD_BIT_META, MOD_BIT_SHIFT};
use tracing::warn;
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::Threading::GetCurrentThreadId,
    UI::{
        Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent},
        Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_CONTROL, VK_DOWN, VK_ESCAPE, VK_LEFT, VK_LWIN, VK_MENU, VK_RETURN,
            VK_RIGHT, VK_RWIN, VK_SHIFT, VK_SPACE, VK_UP,
        },
        WindowsAndMessaging::{
            CallNextHookEx, DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GetForegroundWindow,
            GetMessageW, HHOOK, KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE, PeekMessageW,
            PostThreadMessageW, SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx,
            WH_KEYBOARD_LL, WH_MOUSE_LL, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS, WM_APP,
            WM_KEYDOWN, WM_LBUTTONUP, WM_SYSKEYDOWN,
        },
    },
};

use super::explorer::is_file_manager_hwnd;
use crate::HookKey;

const WM_TOGGLE_MOUSE_HOOK: u32 = WM_APP + 1;

static HOOK_SENDER: OnceLock<SyncSender<HookKey>> = OnceLock::new();
static FG_SENDER: OnceLock<SyncSender<bool>> = OnceLock::new();
static FG_LAST_IN_FILE_MANAGER: AtomicBool = AtomicBool::new(false);
/// Lock-free packed `(mod_bits << 16) | vk` for the global preview trigger (`0` = disabled).
static GLOBAL_TRIGGER_PACKED: AtomicU32 = AtomicU32::new(VK_SPACE.0 as u32);
static HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
static MOUSE_HOOK_WANTED: AtomicBool = AtomicBool::new(false);

pub(super) fn set_global_preview_hotkey(spec: Option<&HotkeySpec>) {
    let packed = spec.and_then(HotkeySpec::to_win32_packed).unwrap_or(0);
    GLOBAL_TRIGGER_PACKED.store(packed, Ordering::Release);
}

pub(super) fn set_mouse_follow_enabled(enabled: bool) {
    let prev = MOUSE_HOOK_WANTED.swap(enabled, Ordering::AcqRel);
    if prev == enabled {
        return;
    }
    let tid = HOOK_THREAD_ID.load(Ordering::Acquire);
    if tid != 0 {
        // SAFETY: Posts a thread message to our own `glimpse-ll-hook` message loop so
        // `SetWindowsHookExW` / `UnhookWindowsHookEx` runs on the hook-owning thread.
        let _ = unsafe {
            PostThreadMessageW(
                tid,
                WM_TOGGLE_MOUSE_HOOK,
                WPARAM(usize::from(enabled)),
                LPARAM(0),
            )
        };
    }
}

pub(super) fn start_foreground_watcher() -> Result<Option<Receiver<bool>>> {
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

fn sync_mouse_hook(mouse_hook: &mut Option<HHOOK>) {
    let want = MOUSE_HOOK_WANTED.load(Ordering::Acquire);
    if want && mouse_hook.is_none() {
        // SAFETY: Installed on the active hook message-loop thread only while preview is visible.
        match unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(ll_mouse_proc), None, 0) } {
            Ok(h) => *mouse_hook = Some(h),
            Err(err) => warn!(error = %err, "failed to install on-demand WH_MOUSE_LL hook"),
        }
    } else if !want && let Some(h) = mouse_hook.take() {
        // SAFETY: Unhooks the mouse hook owned by this thread immediately when preview hides.
        let _ = unsafe { UnhookWindowsHookEx(h) };
    }
}

pub(super) fn start_keyboard_hook() -> Result<Option<Receiver<HookKey>>> {
    let (tx, rx) = mpsc::sync_channel::<HookKey>(64);
    if HOOK_SENDER.set(tx).is_err() {
        warn!("keyboard hook sender already initialized");
    }

    std::thread::Builder::new()
        .name("glimpse-ll-hook".to_string())
        .spawn(|| {
            // SAFETY: Installs lightweight WH_KEYBOARD_LL on this message-loop thread;
            // WH_MOUSE_LL is attached dynamically only while the preview overlay is visible.
            let kb_hook: HHOOK =
                match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_keyboard_proc), None, 0) }
                {
                    Ok(h) => h,
                    Err(err) => {
                        warn!(error = %err, "failed to install WH_KEYBOARD_LL hook");
                        return;
                    }
                };
            let tid = unsafe { GetCurrentThreadId() };
            HOOK_THREAD_ID.store(tid, Ordering::Release);

            let mut mouse_hook: Option<HHOOK> = None;
            sync_mouse_hook(&mut mouse_hook);

            let mut msg = MSG::default();
            while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                if msg.hwnd.0.is_null() && msg.message == WM_TOGGLE_MOUSE_HOOK {
                    sync_mouse_hook(&mut mouse_hook);
                    continue;
                }
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }

            HOOK_THREAD_ID.store(0, Ordering::Release);
            unsafe {
                if let Some(mh) = mouse_hook {
                    let _ = UnhookWindowsHookEx(mh);
                }
                let _ = UnhookWindowsHookEx(kb_hook);
            }
        })?;

    Ok(Some(rx))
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

/// Ultra-fast low-level keyboard hook callback (< 30µs, ZERO locks/alloc/COM/IO).
unsafe extern "system" fn ll_keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let msg = wparam.0 as u32;
    if code >= 0 && (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN) {
        // SAFETY: `lparam` points to `KBDLLHOOKSTRUCT` for WH_KEYBOARD_LL.
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let mut mod_bits = 0u32;
        unsafe {
            if GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 {
                mod_bits |= MOD_BIT_CTRL;
            }
            if GetAsyncKeyState(VK_MENU.0 as i32) < 0 {
                mod_bits |= MOD_BIT_ALT;
            }
            if GetAsyncKeyState(VK_SHIFT.0 as i32) < 0 {
                mod_bits |= MOD_BIT_SHIFT;
            }
            if GetAsyncKeyState(VK_LWIN.0 as i32) < 0 || GetAsyncKeyState(VK_RWIN.0 as i32) < 0 {
                mod_bits |= MOD_BIT_META;
            }
        }

        let vk = kb.vkCode & 0xFFFF;
        let packed = (mod_bits << 16) | vk;
        let target = GLOBAL_TRIGGER_PACKED.load(Ordering::Acquire);

        let mapped = if target != 0 && packed == target {
            Some(HookKey::TriggerPreview)
        } else if mod_bits == 0 {
            match vk as u16 {
                v if v == VK_ESCAPE.0 => Some(HookKey::Escape),
                v if v == VK_RETURN.0 => Some(HookKey::Enter),
                v if v == VK_LEFT.0 => Some(HookKey::Left),
                v if v == VK_RIGHT.0 => Some(HookKey::Right),
                v if v == VK_UP.0 => Some(HookKey::Up),
                v if v == VK_DOWN.0 => Some(HookKey::Down),
                _ => None,
            }
        } else {
            None
        };

        if let (Some(key), Some(tx)) = (mapped, HOOK_SENDER.get()) {
            let _ = tx.try_send(key);
        }
    }

    // SAFETY: Always chain to the next hook immediately.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Ultra-fast low-level mouse hook callback (< 20µs, ZERO COM/UIA/IO).
/// Emits `HookKey::MouseClick` on left-button release so daemon can live-follow Explorer/Desktop clicks.
unsafe extern "system" fn ll_mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0
        && (wparam.0 as u32) == WM_LBUTTONUP
        && let Some(tx) = HOOK_SENDER.get()
    {
        let _ = tx.try_send(HookKey::MouseClick);
    }

    // SAFETY: Always chain to the next hook immediately.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

const WM_TOGGLE_ESC_HOOK: u32 = WM_APP + 2;
const WM_ESC_FIRED: u32 = WM_APP + 3;

static ESC_THREAD_ONCE: std::sync::Once = std::sync::Once::new();
static ESC_HOOK_THREAD_ID: AtomicU32 = AtomicU32::new(0);
static ESC_HOOK_WANTED: AtomicBool = AtomicBool::new(false);
static ESC_VIEWER_HWND: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);
static ESC_CALLBACK: OnceLock<std::sync::Arc<dyn Fn() + Send + Sync>> = OnceLock::new();

fn sync_escape_hook(esc_hook: &mut Option<HHOOK>) {
    let want = ESC_HOOK_WANTED.load(Ordering::Acquire);
    if want && esc_hook.is_none() {
        // SAFETY: Installed on our dedicated message-loop thread only while overlay is visible.
        match unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(ll_escape_proc), None, 0) } {
            Ok(h) => *esc_hook = Some(h),
            Err(err) => warn!(error = %err, "failed to install visibility-scoped Escape hook"),
        }
    } else if !want && let Some(h) = esc_hook.take() {
        // SAFETY: Unhooks the Escape hook owned by this thread immediately when overlay hides.
        let _ = unsafe { UnhookWindowsHookEx(h) };
    }
}

/// Attaches or detaches a non-swallowing `VK_ESCAPE` hook strictly while the floating preview
/// overlay is visible so pressing `Esc` in Arke, Explorer, or any other foreground app dismisses
/// the unpinned overlay without needing to click the preview window first.
pub(super) fn set_overlay_escape_watcher(
    viewer_hwnd: isize,
    enabled: bool,
    on_escape: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
) {
    if viewer_hwnd != 0 {
        ESC_VIEWER_HWND.store(viewer_hwnd, Ordering::Release);
    }
    if let Some(cb) = on_escape {
        let _ = ESC_CALLBACK.set(cb);
    }
    let prev = ESC_HOOK_WANTED.swap(enabled, Ordering::AcqRel);
    if !enabled && !prev {
        return;
    }

    if enabled {
        ESC_THREAD_ONCE.call_once(|| {
            let _ = std::thread::Builder::new()
                .name("glimpse-esc-hook".to_string())
                .spawn(|| {
                    let mut msg = MSG::default();
                    // SAFETY: Force-creates this thread's Win32 message queue before publishing
                    // its thread ID so `PostThreadMessageW` can never race with queue creation.
                    unsafe {
                        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
                    }
                    let tid = unsafe { GetCurrentThreadId() };
                    ESC_HOOK_THREAD_ID.store(tid, Ordering::Release);

                    let mut esc_hook: Option<HHOOK> = None;
                    sync_escape_hook(&mut esc_hook);

                    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                        if msg.hwnd.0.is_null() {
                            if msg.message == WM_TOGGLE_ESC_HOOK {
                                sync_escape_hook(&mut esc_hook);
                                continue;
                            }
                            if msg.message == WM_ESC_FIRED {
                                if let Some(cb) = ESC_CALLBACK.get() {
                                    cb();
                                }
                                continue;
                            }
                        }
                        unsafe {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }

                    ESC_HOOK_THREAD_ID.store(0, Ordering::Release);
                    if let Some(h) = esc_hook {
                        let _ = unsafe { UnhookWindowsHookEx(h) };
                    }
                });
        });
    }

    let tid = ESC_HOOK_THREAD_ID.load(Ordering::Acquire);
    if tid != 0 {
        // SAFETY: Posts a thread message to our own `glimpse-esc-hook` loop so hook attachment and
        // detachment always happen on the hook-owning thread.
        let _ = unsafe { PostThreadMessageW(tid, WM_TOGGLE_ESC_HOOK, WPARAM(0), LPARAM(0)) };
    }
}

/// Lock-free, zero-allocation low-level Escape hook (<10µs, never swallows the keystroke).
unsafe extern "system" fn ll_escape_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let msg = wparam.0 as u32;
    if code >= 0 && (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN) {
        // SAFETY: `lparam` points to `KBDLLHOOKSTRUCT` for WH_KEYBOARD_LL.
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        if (kb.vkCode & 0xFFFF) == VK_ESCAPE.0 as u32 {
            let no_mods = unsafe {
                GetAsyncKeyState(VK_CONTROL.0 as i32) >= 0
                    && GetAsyncKeyState(VK_MENU.0 as i32) >= 0
                    && GetAsyncKeyState(VK_SHIFT.0 as i32) >= 0
                    && GetAsyncKeyState(VK_LWIN.0 as i32) >= 0
                    && GetAsyncKeyState(VK_RWIN.0 as i32) >= 0
            };
            let viewer_hwnd = ESC_VIEWER_HWND.load(Ordering::Acquire);
            if no_mods && viewer_hwnd != 0 {
                let fg = unsafe { GetForegroundWindow() };
                // Only dismiss via hook when another window (e.g. Arke / Explorer) holds focus;
                // when Glimpse itself is focused, GPUI's own `Dismiss` handles Search/Lightbox/Esc.
                if fg.0 as isize != viewer_hwnd {
                    let tid = ESC_HOOK_THREAD_ID.load(Ordering::Acquire);
                    if tid != 0 {
                        let _ =
                            unsafe { PostThreadMessageW(tid, WM_ESC_FIRED, WPARAM(0), LPARAM(0)) };
                    }
                }
            }
        }
    }

    // SAFETY: Always chain to the next hook immediately.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}
