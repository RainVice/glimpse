use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicIsize, Ordering},
};

use anyhow::Result;
use glimpse_core::CURRENT_APP_VERSION;
use windows::Win32::{
    Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::{
        Shell::{
            NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NIM_MODIFY,
            NIN_BALLOONUSERCLICK, NOTIFYICONDATAW, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW,
            DefWindowProcW, DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW,
            GetCursorPos, GetMessageW, HICON, IDI_APPLICATION, LR_DEFAULTCOLOR, LoadIconW,
            MF_CHECKED, MF_DISABLED, MF_GRAYED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED,
            MSG, PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow,
            SetMenuDefaultItem, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TrackPopupMenu, TranslateMessage,
            WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY,
            WM_LBUTTONDBLCLK, WM_RBUTTONUP, WNDCLASSW,
        },
    },
};
use windows_core::{PCWSTR, w};

use super::autostart::is_autostart_enabled;
use crate::{TrayBadgeState, TrayCommand, TrayNotificationAction};

const APP_MUTEX_NAME: PCWSTR = w!("GlimpseSingleInstanceMutex");
const TRAY_ICON_PNG: &[u8] = include_bytes!("../../../../assets/glimpse-tray-32.png");
const TRAY_ICON_BADGE_PNG: &[u8] = include_bytes!("../../../../assets/glimpse-tray-32-badge.png");

const WM_TRAY_ICON: u32 = WM_APP + 1;
const WM_TRAY_SYNC_STATE: u32 = WM_APP + 2;
const WM_TRAY_NOTIFY: u32 = WM_APP + 3;

const MENU_UPDATE_APP: usize = 1000;
const MENU_AUTOSTART: usize = 1001;
const MENU_OPEN_PLUGINS: usize = 1002;
const MENU_QUIT: usize = 1003;
const MENU_PLUGIN_MANAGER: usize = 1004;
const MENU_CHECK_UPDATES: usize = 1005;
const MENU_SETTINGS: usize = 1006;
const MENU_LANG_SYSTEM: usize = 1010;
const MENU_LANG_ZH_CN: usize = 1011;
const MENU_LANG_ZH_TW: usize = 1012;
const MENU_LANG_JA: usize = 1013;
const MENU_LANG_EN: usize = 1014;
const MENU_THEME_SYSTEM: usize = 1020;
const MENU_THEME_LIGHT: usize = 1021;
const MENU_THEME_DARK: usize = 1022;

type TrayCallback = Box<dyn Fn(TrayCommand) + Send + 'static>;

#[derive(Default)]
struct TrayRuntimeState {
    badge: TrayBadgeState,
    pending_notification: Option<(String, String, TrayNotificationAction)>,
    last_notification_action: TrayNotificationAction,
    normal_icon: isize,
    badge_icon: isize,
}

static TRAY_HANDLER: OnceLock<Mutex<TrayCallback>> = OnceLock::new();
static TRAY_STATE: OnceLock<Mutex<TrayRuntimeState>> = OnceLock::new();
static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);

fn tray_state() -> &'static Mutex<TrayRuntimeState> {
    TRAY_STATE.get_or_init(|| Mutex::new(TrayRuntimeState::default()))
}

fn dispatch_tray_command(cmd: TrayCommand) {
    if let Some(handler) = TRAY_HANDLER.get()
        && let Ok(guard) = handler.lock()
    {
        guard(cmd);
    }
}

pub(super) fn update_tray_state(state: TrayBadgeState) {
    if let Ok(mut rt) = tray_state().lock() {
        rt.badge = state;
    }
    let raw = TRAY_HWND.load(Ordering::Acquire);
    if raw != 0 {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        // SAFETY: Valid hidden tray message window owned by the resident daemon.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_TRAY_SYNC_STATE, WPARAM(0), LPARAM(0));
        }
    }
}

pub(super) fn show_tray_notification(
    title: &str,
    body: &str,
    click_action: TrayNotificationAction,
) {
    if let Ok(mut rt) = tray_state().lock() {
        rt.pending_notification = Some((title.to_string(), body.to_string(), click_action));
    }
    let raw = TRAY_HWND.load(Ordering::Acquire);
    if raw != 0 {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        // SAFETY: Valid hidden tray message window owned by the resident daemon.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_TRAY_NOTIFY, WPARAM(0), LPARAM(0));
        }
    }
}

pub(super) fn stop_tray_loop() {
    let raw = TRAY_HWND.load(Ordering::Acquire);
    if raw != 0 {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        // SAFETY: Sends WM_CLOSE so tray_wnd_proc destroys the window and exits GetMessageW cleanly.
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
}

pub(super) fn run_tray_loop(on_command: Box<dyn Fn(TrayCommand) + Send + 'static>) -> Result<bool> {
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
        TRAY_HWND.store(hwnd.0 as isize, Ordering::Release);

        let (normal_icon, owns_normal) = match CreateIconFromResourceEx(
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

        let (badge_icon, owns_badge) = match CreateIconFromResourceEx(
            TRAY_ICON_BADGE_PNG,
            true,
            0x0003_0000,
            32,
            32,
            LR_DEFAULTCOLOR,
        ) {
            Ok(icon) => (icon, true),
            Err(_) => (normal_icon, false),
        };

        if let Ok(mut rt) = tray_state().lock() {
            rt.normal_icon = normal_icon.0 as isize;
            rt.badge_icon = badge_icon.0 as isize;
        }

        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_INFO,
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: normal_icon,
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

        TRAY_HWND.store(0, Ordering::Release);
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        if owns_badge {
            let _ = DestroyIcon(badge_icon);
        }
        if owns_normal {
            let _ = DestroyIcon(normal_icon);
        }
        if let Some(mutex) = app_mutex {
            let _ = CloseHandle(mutex);
        }
    }

    Ok(true)
}

fn copy_utf16_str(dst: &mut [u16], text: &str) {
    dst.fill(0);
    let max_chars = dst.len().saturating_sub(1);
    for (slot, code_unit) in dst.iter_mut().take(max_chars).zip(text.encode_utf16()) {
        *slot = code_unit;
    }
}

unsafe fn apply_tray_badge_visuals(hwnd: HWND) {
    let (badge, normal_raw, badge_raw) = match tray_state().lock() {
        Ok(rt) => (rt.badge.clone(), rt.normal_icon, rt.badge_icon),
        Err(_) => return,
    };

    let cfg = glimpse_core::AppConfig::load();
    let s = glimpse_core::Locale::from_config_or_system(&cfg).strings();
    let icon_raw = if badge.has_updates() && badge_raw != 0 {
        badge_raw
    } else {
        normal_raw
    };
    let hicon = HICON(icon_raw as *mut core::ffi::c_void);

    let tip = if let Some(ver) = &badge.app_update_version {
        if badge.plugin_update_count > 0 {
            format!(
                "{} (v{ver} · {} {})",
                s.tray_tip_updates, badge.plugin_update_count, s.tray_plugin_updates_suffix
            )
        } else {
            format!("{} (v{ver})", s.tray_tip_updates)
        }
    } else if badge.plugin_update_count > 0 {
        format!(
            "{} ({} {})",
            s.tray_tip_updates, badge.plugin_update_count, s.tray_plugin_updates_suffix
        )
    } else {
        s.tray_tip.to_string()
    };

    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_TIP,
        hIcon: hicon,
        ..Default::default()
    };
    copy_utf16_str(&mut nid.szTip, &tip);
    // SAFETY: Updates existing tray icon and tooltip on the owning UI thread.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

unsafe fn flush_pending_notification(hwnd: HWND) {
    let item = match tray_state().lock() {
        Ok(mut rt) => {
            let taken = rt.pending_notification.take();
            if let Some((_, _, action)) = &taken {
                rt.last_notification_action = *action;
            }
            taken
        }
        Err(_) => None,
    };
    let Some((title, body, _)) = item else {
        return;
    };

    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_INFO,
        dwInfoFlags: NIIF_INFO,
        ..Default::default()
    };
    copy_utf16_str(&mut nid.szInfoTitle, &title);
    copy_utf16_str(&mut nid.szInfo, &body);
    // SAFETY: Displays native Windows notification tied to our tray icon.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TRAY_ICON => {
            let ev = lparam.0 as u32;
            if ev == WM_RBUTTONUP {
                unsafe { show_tray_menu(hwnd) };
            } else if ev == WM_LBUTTONDBLCLK {
                let has_plugin_updates = tray_state()
                    .lock()
                    .map(|rt| rt.badge.plugin_update_count > 0)
                    .unwrap_or(false);
                dispatch_tray_command(TrayCommand::OpenPluginManager {
                    updates_only: has_plugin_updates,
                });
            } else if ev == NIN_BALLOONUSERCLICK {
                let action = tray_state()
                    .lock()
                    .map(|rt| rt.last_notification_action)
                    .unwrap_or(TrayNotificationAction::None);
                match action {
                    TrayNotificationAction::UpdateApp => {
                        dispatch_tray_command(TrayCommand::UpdateAppNow);
                    }
                    TrayNotificationAction::OpenPluginUpdates => {
                        dispatch_tray_command(TrayCommand::OpenPluginManager {
                            updates_only: true,
                        });
                    }
                    TrayNotificationAction::OpenPluginManager => {
                        dispatch_tray_command(TrayCommand::OpenPluginManager {
                            updates_only: false,
                        });
                    }
                    TrayNotificationAction::None => {}
                }
            }
            LRESULT(0)
        }
        WM_TRAY_SYNC_STATE => {
            unsafe { apply_tray_badge_visuals(hwnd) };
            LRESULT(0)
        }
        WM_TRAY_NOTIFY => {
            unsafe { flush_pending_notification(hwnd) };
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = wparam.0 & 0xFFFF;
            let cmd = match id {
                MENU_UPDATE_APP => Some(TrayCommand::UpdateAppNow),
                MENU_PLUGIN_MANAGER => {
                    let updates_only = tray_state()
                        .lock()
                        .map(|rt| rt.badge.plugin_update_count > 0)
                        .unwrap_or(false);
                    Some(TrayCommand::OpenPluginManager { updates_only })
                }
                MENU_SETTINGS => Some(TrayCommand::OpenSettings),
                MENU_CHECK_UPDATES => Some(TrayCommand::CheckForUpdates),
                MENU_AUTOSTART => Some(TrayCommand::ToggleAutoStart),
                MENU_OPEN_PLUGINS => Some(TrayCommand::OpenPluginsFolder),
                MENU_THEME_SYSTEM => {
                    Some(TrayCommand::SetTheme(glimpse_core::ThemePreference::System))
                }
                MENU_THEME_LIGHT => {
                    Some(TrayCommand::SetTheme(glimpse_core::ThemePreference::Light))
                }
                MENU_THEME_DARK => Some(TrayCommand::SetTheme(glimpse_core::ThemePreference::Dark)),
                MENU_LANG_SYSTEM => Some(TrayCommand::SetLanguage(None)),
                MENU_LANG_ZH_CN => Some(TrayCommand::SetLanguage(Some("zh-CN"))),
                MENU_LANG_ZH_TW => Some(TrayCommand::SetLanguage(Some("zh-TW"))),
                MENU_LANG_JA => Some(TrayCommand::SetLanguage(Some("ja"))),
                MENU_LANG_EN => Some(TrayCommand::SetLanguage(Some("en"))),
                MENU_QUIT => Some(TrayCommand::Quit),
                _ => None,
            };
            if let Some(cmd) = cmd {
                dispatch_tray_command(cmd);
                if cmd == TrayCommand::Quit {
                    unsafe { PostQuitMessage(0) };
                } else if matches!(cmd, TrayCommand::SetLanguage(_)) {
                    // Refresh tooltip immediately in the newly selected language.
                    unsafe { apply_tray_badge_visuals(hwnd) };
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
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
    let badge = tray_state()
        .lock()
        .map(|rt| rt.badge.clone())
        .unwrap_or_default();

    let autostart_flag = if is_autostart_enabled() {
        MF_CHECKED
    } else {
        MF_UNCHECKED
    };

    let cfg = glimpse_core::AppConfig::load();
    let s = glimpse_core::Locale::from_config_or_system(&cfg).strings();
    let to_wide =
        |text: &str| -> Vec<u16> { text.encode_utf16().chain(std::iter::once(0)).collect() };

    let header_text = format!("{} v{CURRENT_APP_VERSION}", s.tray_header);
    let w_header = to_wide(&header_text);

    let pm_label = if badge.plugin_update_count > 0 {
        format!(
            "● {} ({} {})",
            s.tray_plugin_manager, badge.plugin_update_count, s.tray_plugin_updates_suffix
        )
    } else {
        s.tray_plugin_manager.to_string()
    };
    let w_plugin_manager = to_wide(&pm_label);
    let w_settings = to_wide(s.tray_settings);

    let check_label = if badge.checking {
        s.tray_checking_updates
    } else {
        s.tray_check_updates
    };
    let w_check_updates = to_wide(check_label);

    let w_autostart = to_wide(s.tray_autostart);
    let w_plugins = to_wide(s.tray_plugins);
    let w_theme = to_wide(s.tray_theme);
    let w_theme_sys = to_wide(s.tray_theme_system);
    let w_theme_light = to_wide(s.tray_theme_light);
    let w_theme_dark = to_wide(s.tray_theme_dark);
    let w_language = to_wide(s.tray_language);
    let w_lang_sys = to_wide(s.tray_lang_system);
    let w_lang_zh_cn = to_wide("简体中文");
    let w_lang_zh_tw = to_wide("繁體中文");
    let w_lang_ja = to_wide("日本語");
    let w_lang_en = to_wide("English");
    let w_quit = to_wide(s.tray_quit);

    let active_theme = cfg.theme;
    let check_theme = |target: glimpse_core::ThemePreference| {
        if active_theme == target {
            MF_CHECKED
        } else {
            MF_UNCHECKED
        }
    };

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

        // Highlighted App Update item (only visible when a newer Glimpse release exists)
        if let Some(ver) = &badge.app_update_version {
            let label = if badge.downloading_app {
                s.tray_updating_app.to_string()
            } else {
                format!("● {} (v{ver})", s.tray_update_app_now)
            };
            let w_upd = to_wide(&label);
            let flags = if badge.downloading_app {
                MF_STRING | MF_DISABLED | MF_GRAYED
            } else {
                MF_STRING
            };
            let _ = AppendMenuW(menu, flags, MENU_UPDATE_APP, PCWSTR(w_upd.as_ptr()));
            if !badge.downloading_app {
                let _ = SetMenuDefaultItem(menu, MENU_UPDATE_APP as u32, 0);
            }
        }

        // Plugin Manager & Marketplace entry (shows red-dot prefix + count when plugin updates exist)
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_PLUGIN_MANAGER,
            PCWSTR(w_plugin_manager.as_ptr()),
        );
        if badge.app_update_version.is_none() && badge.plugin_update_count > 0 {
            let _ = SetMenuDefaultItem(menu, MENU_PLUGIN_MANAGER as u32, 0);
        }

        // Settings & Custom Shortcuts entry
        let _ = AppendMenuW(menu, MF_STRING, MENU_SETTINGS, PCWSTR(w_settings.as_ptr()));

        // Manual Check for Updates
        let check_flags = if badge.checking {
            MF_STRING | MF_DISABLED | MF_GRAYED
        } else {
            MF_STRING
        };
        let _ = AppendMenuW(
            menu,
            check_flags,
            MENU_CHECK_UPDATES,
            PCWSTR(w_check_updates.as_ptr()),
        );

        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        let _ = AppendMenuW(
            menu,
            MF_STRING,
            MENU_OPEN_PLUGINS,
            PCWSTR(w_plugins.as_ptr()),
        );

        if let Ok(theme_menu) = CreatePopupMenu() {
            let _ = AppendMenuW(
                theme_menu,
                MF_STRING | check_theme(glimpse_core::ThemePreference::System),
                MENU_THEME_SYSTEM,
                PCWSTR(w_theme_sys.as_ptr()),
            );
            let _ = AppendMenuW(theme_menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                theme_menu,
                MF_STRING | check_theme(glimpse_core::ThemePreference::Light),
                MENU_THEME_LIGHT,
                PCWSTR(w_theme_light.as_ptr()),
            );
            let _ = AppendMenuW(
                theme_menu,
                MF_STRING | check_theme(glimpse_core::ThemePreference::Dark),
                MENU_THEME_DARK,
                PCWSTR(w_theme_dark.as_ptr()),
            );
            let _ = AppendMenuW(
                menu,
                MF_POPUP,
                theme_menu.0 as usize,
                PCWSTR(w_theme.as_ptr()),
            );
        }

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

        let _ = AppendMenuW(
            menu,
            MF_STRING | autostart_flag,
            MENU_AUTOSTART,
            PCWSTR(w_autostart.as_ptr()),
        );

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
