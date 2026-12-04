use std::sync::{Mutex, OnceLock};

use anyhow::Result;
use windows::Win32::{
    Foundation::{CloseHandle, HWND, LPARAM, LRESULT, POINT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::{
        Shell::{
            NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
            NOTIFYICONDATAW, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW,
            DefWindowProcW, DestroyIcon, DestroyMenu, DispatchMessageW, GetCursorPos, GetMessageW,
            IDI_APPLICATION, LR_DEFAULTCOLOR, LoadIconW, MF_CHECKED, MF_DISABLED, MF_GRAYED,
            MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PostQuitMessage, RegisterClassW,
            SetForegroundWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TrackPopupMenu, TranslateMessage,
            WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_COMMAND, WM_DESTROY, WM_RBUTTONUP, WNDCLASSW,
        },
    },
};
use windows_core::{PCWSTR, w};

use super::autostart::is_autostart_enabled;
use crate::TrayCommand;

const APP_MUTEX_NAME: PCWSTR = w!("GlimpseSingleInstanceMutex");
const TRAY_ICON_PNG: &[u8] = include_bytes!("../../../../assets/glimpse-tray-32.png");

const WM_TRAY_ICON: u32 = WM_APP + 1;
const MENU_AUTOSTART: usize = 1001;
const MENU_OPEN_PLUGINS: usize = 1002;
const MENU_QUIT: usize = 1003;
const MENU_LANG_SYSTEM: usize = 1010;
const MENU_LANG_ZH_CN: usize = 1011;
const MENU_LANG_ZH_TW: usize = 1012;
const MENU_LANG_JA: usize = 1013;
const MENU_LANG_EN: usize = 1014;
const MENU_THEME_SYSTEM: usize = 1020;
const MENU_THEME_LIGHT: usize = 1021;
const MENU_THEME_DARK: usize = 1022;

type TrayCallback = Box<dyn Fn(TrayCommand) + Send + 'static>;
static TRAY_HANDLER: OnceLock<Mutex<TrayCallback>> = OnceLock::new();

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

fn copy_utf16_str(dst: &mut [u16], text: &str) {
    let max_chars = dst.len().saturating_sub(1);
    for (slot, code_unit) in dst.iter_mut().take(max_chars).zip(text.encode_utf16()) {
        *slot = code_unit;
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
    let autostart_flag = if is_autostart_enabled() {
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
