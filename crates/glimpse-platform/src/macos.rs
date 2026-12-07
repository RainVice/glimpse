use std::{path::Path, process::Command, sync::mpsc::Receiver};

use anyhow::Result;

use crate::{HookKey, PlatformBridge, SelectionSnapshot, TrayCommand};

pub struct MacOsPlatform;

impl PlatformBridge for MacOsPlatform {
    fn platform_name(&self) -> &'static str {
        "macos"
    }

    fn resolve_selection(&self) -> Result<Option<SelectionSnapshot>> {
        // Phase 4: Apple Events / AX API Finder selection resolver.
        Ok(None)
    }

    fn open_with_default(&self, path: &Path) -> Result<()> {
        Command::new("open").arg(path).spawn()?;
        Ok(())
    }

    fn open_url(&self, url: &str) -> Result<()> {
        let trimmed = url.trim();
        if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
            anyhow::bail!("refusing to open non-HTTP(S) URL");
        }
        Command::new("open").arg(trimmed).spawn()?;
        Ok(())
    }

    fn is_autostart_enabled(&self) -> bool {
        macos_launch_agent_path().is_some_and(|p| p.is_file())
    }

    fn set_autostart(&self, enabled: bool) -> Result<()> {
        let Some(plist_path) = macos_launch_agent_path() else {
            anyhow::bail!("HOME directory is not available for LaunchAgents");
        };
        if !enabled {
            match std::fs::remove_file(&plist_path) {
                Ok(()) => return Ok(()),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(err) => return Err(err.into()),
            }
        }
        let exe = std::env::current_exe()?;
        let exe_str = exe.to_string_lossy();
        let escaped = exe_str
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        if let Some(parent) = plist_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let plist = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>dev.glimpse.app</string>
    <key>ProgramArguments</key>
    <array>
        <string>{escaped}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
</dict>
</plist>
"#
        );
        std::fs::write(&plist_path, plist)?;
        Ok(())
    }

    fn start_keyboard_hook(&self) -> Result<Option<Receiver<HookKey>>> {
        // Phase 4: CGEventTap Option+Space trigger with Accessibility onboarding.
        Ok(None)
    }

    fn run_tray_loop(
        &self,
        _on_command: Box<dyn Fn(TrayCommand) + Send + 'static>,
    ) -> Result<bool> {
        Ok(false)
    }

    fn show_tray_notification(
        &self,
        title: &str,
        body: &str,
        _click_action: crate::TrayNotificationAction,
    ) {
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!(
            "display notification \"{}\" with title \"{}\"",
            esc(body),
            esc(title)
        );
        let _ = Command::new("osascript").args(["-e", &script]).spawn();
    }

    fn pick_save_file_path(
        &self,
        _owner_handle: isize,
        suggested_name: &str,
    ) -> Result<Option<std::path::PathBuf>> {
        let clean = crate::sanitize_suggested_filename(suggested_name);
        let esc = clean.replace('\\', "\\\\").replace('"', "\\\"");
        let script = format!("POSIX path of (choose file name default name \"{esc}\")");
        let output = Command::new("osascript").args(["-e", &script]).output()?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.contains("(-128)") || stderr.contains("User canceled") {
                return Ok(None);
            }
            anyhow::bail!("macOS save dialog failed: {}", stderr.trim());
        }
        let chosen = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if chosen.is_empty() {
            Ok(None)
        } else {
            Ok(Some(std::path::PathBuf::from(chosen)))
        }
    }

    fn process_private_bytes(&self, pid: u32) -> Option<u64> {
        macos_process_phys_footprint(pid)
    }

    fn focus_standard_window(&self, raw_handle: isize) {
        macos_appkit::focus_standard_window(raw_handle);
    }

    fn hide_standard_window(&self, raw_handle: isize) {
        macos_appkit::hide_standard_window(raw_handle);
    }

    fn show_popup_menu(
        &self,
        owner_handle: isize,
        items: &[crate::NativeMenuItem],
    ) -> Option<usize> {
        macos_appkit::show_popup_menu(owner_handle, items)
    }
}

fn macos_process_phys_footprint(pid: u32) -> Option<u64> {
    use std::ffi::{c_int, c_void};

    const RUSAGE_INFO_V2: c_int = 2;

    #[repr(C)]
    struct RusageInfoV2 {
        ri_uuid: [u8; 16],
        ri_user_time: u64,
        ri_system_time: u64,
        ri_pkg_idle_wkups: u64,
        ri_interrupt_wkups: u64,
        ri_pageins: u64,
        ri_wired_size: u64,
        ri_resident_size: u64,
        ri_phys_footprint: u64,
        ri_proc_start_abstime: u64,
        ri_proc_exit_abstime: u64,
        ri_child_user_time: u64,
        ri_child_system_time: u64,
        ri_child_pkg_idle_wkups: u64,
        ri_child_interrupt_wkups: u64,
        ri_child_pageins: u64,
        ri_child_elapsed_abstime: u64,
        ri_diskio_bytesread: u64,
        ri_diskio_byteswritten: u64,
    }

    unsafe extern "C" {
        fn proc_pid_rusage(pid: c_int, flavor: c_int, buffer: *mut c_void) -> c_int;
    }

    let pid_i32 = c_int::try_from(pid).ok()?;
    if pid_i32 <= 0 {
        return None;
    }
    let mut info = std::mem::MaybeUninit::<RusageInfoV2>::zeroed();
    // SAFETY: Valid RUSAGE_INFO_V2 buffer passed to Darwin's libproc `proc_pid_rusage`.
    let rc = unsafe { proc_pid_rusage(pid_i32, RUSAGE_INFO_V2, info.as_mut_ptr().cast()) };
    if rc == 0 {
        Some(unsafe { info.assume_init().ri_phys_footprint })
    } else {
        None
    }
}

fn macos_launch_agent_path() -> Option<std::path::PathBuf> {
    std::env::var_os("HOME").map(|h| {
        std::path::PathBuf::from(h)
            .join("Library")
            .join("LaunchAgents")
            .join("dev.glimpse.app.plist")
    })
}

mod macos_appkit {
    use std::{
        cell::Cell,
        ffi::{CString, c_char, c_void},
        mem::transmute,
        ptr,
        sync::OnceLock,
    };

    use crate::NativeMenuItem;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NsPoint {
        x: f64,
        y: f64,
    }

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {}

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
        fn objc_allocateClassPair(
            superclass: *mut c_void,
            name: *const c_char,
            extra_bytes: usize,
        ) -> *mut c_void;
        fn objc_registerClassPair(cls: *mut c_void);
        fn class_addMethod(
            cls: *mut c_void,
            sel: *mut c_void,
            imp: *const c_void,
            types: *const c_char,
        ) -> i8;
    }

    thread_local! {
        static PICKED_TAG: Cell<isize> = const { Cell::new(-1) };
    }

    unsafe fn sel(name: &str) -> *mut c_void {
        let c = CString::new(name).expect("valid objc selector");
        unsafe { sel_registerName(c.as_ptr()) }
    }

    unsafe fn cls(name: &str) -> *mut c_void {
        let c = CString::new(name).expect("valid objc class");
        unsafe { objc_getClass(c.as_ptr()) }
    }

    unsafe fn msg0(obj: *mut c_void, s: *mut c_void) -> *mut c_void {
        let f = unsafe {
            transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void>(
                objc_msgSend as *const (),
            )
        };
        unsafe { f(obj, s) }
    }

    unsafe fn msg1_ptr(obj: *mut c_void, s: *mut c_void, a1: *mut c_void) -> *mut c_void {
        let f = unsafe {
            transmute::<
                *const (),
                unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> *mut c_void,
            >(objc_msgSend as *const ())
        };
        unsafe { f(obj, s, a1) }
    }

    unsafe fn msg1_bool(obj: *mut c_void, s: *mut c_void, flag: i8) {
        let f = unsafe {
            transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void, i8)>(
                objc_msgSend as *const (),
            )
        };
        unsafe { f(obj, s, flag) };
    }

    unsafe fn msg1_isize(obj: *mut c_void, s: *mut c_void, val: isize) {
        let f = unsafe {
            transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void, isize)>(
                objc_msgSend as *const (),
            )
        };
        unsafe { f(obj, s, val) };
    }

    unsafe fn ns_string(text: &str) -> *mut c_void {
        let clean = text.replace('\0', " ");
        let Ok(cstr) = CString::new(clean) else {
            return ptr::null_mut();
        };
        let ns_str_cls = unsafe { cls("NSString") };
        let f = unsafe {
            transmute::<
                *const (),
                unsafe extern "C" fn(*mut c_void, *mut c_void, *const c_char) -> *mut c_void,
            >(objc_msgSend as *const ())
        };
        unsafe { f(ns_str_cls, sel("stringWithUTF8String:"), cstr.as_ptr()) }
    }

    unsafe extern "C" fn on_menu_pick(_this: *mut c_void, _cmd: *mut c_void, sender: *mut c_void) {
        if sender.is_null() {
            return;
        }
        let get_tag = unsafe {
            transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void) -> isize>(
                objc_msgSend as *const (),
            )
        };
        let tag = unsafe { get_tag(sender, sel("tag")) };
        PICKED_TAG.with(|cell| cell.set(tag));
    }

    fn popup_target_class() -> *mut c_void {
        static TARGET_CLS: OnceLock<usize> = OnceLock::new();
        *TARGET_CLS.get_or_init(|| unsafe {
            let name = CString::new("GlimpseNativePopupTarget").unwrap();
            let existing = objc_getClass(name.as_ptr());
            if !existing.is_null() {
                return existing as usize;
            }
            let super_cls = cls("NSObject");
            let pair = objc_allocateClassPair(super_cls, name.as_ptr(), 0);
            if pair.is_null() {
                return 0;
            }
            let types = CString::new("v@:@").unwrap();
            let _ = class_addMethod(
                pair,
                sel("onMenuPick:"),
                on_menu_pick as *const () as *const c_void,
                types.as_ptr(),
            );
            objc_registerClassPair(pair);
            pair as usize
        }) as *mut c_void
    }

    pub(super) fn focus_standard_window(raw_handle: isize) {
        unsafe {
            let app = msg0(cls("NSApplication"), sel("sharedApplication"));
            if !app.is_null() {
                msg1_bool(app, sel("activateIgnoringOtherApps:"), 1);
            }
            if raw_handle != 0 {
                let ns_view = raw_handle as *mut c_void;
                let win = msg0(ns_view, sel("window"));
                if !win.is_null() {
                    let _ = msg1_ptr(win, sel("deminiaturize:"), ptr::null_mut());
                    let _ = msg1_ptr(win, sel("makeKeyAndOrderFront:"), ptr::null_mut());
                }
            }
        }
    }

    pub(super) fn hide_standard_window(raw_handle: isize) {
        if raw_handle == 0 {
            return;
        }
        unsafe {
            let ns_view = raw_handle as *mut c_void;
            let win = msg0(ns_view, sel("window"));
            if !win.is_null() {
                let _ = msg1_ptr(win, sel("orderOut:"), ptr::null_mut());
            }
        }
    }

    pub(super) fn show_popup_menu(_owner_handle: isize, items: &[NativeMenuItem]) -> Option<usize> {
        if items.is_empty() {
            return None;
        }
        let target_cls = popup_target_class();
        if target_cls.is_null() {
            return None;
        }

        PICKED_TAG.with(|cell| cell.set(-1));
        unsafe {
            let target = msg0(msg0(target_cls, sel("alloc")), sel("init"));
            let menu_alloc = msg0(cls("NSMenu"), sel("alloc"));
            let empty = ns_string("");
            let menu = msg1_ptr(menu_alloc, sel("initWithTitle:"), empty);
            if target.is_null() || menu.is_null() {
                if !target.is_null() {
                    let _ = msg0(target, sel("release"));
                }
                if !menu.is_null() {
                    let _ = msg0(menu, sel("release"));
                }
                return None;
            }
            msg1_bool(menu, sel("setAutoenablesItems:"), 0);

            let pick_sel = sel("onMenuPick:");
            let init_item = transmute::<
                *const (),
                unsafe extern "C" fn(
                    *mut c_void,
                    *mut c_void,
                    *mut c_void,
                    *mut c_void,
                    *mut c_void,
                ) -> *mut c_void,
            >(objc_msgSend as *const ());

            for (idx, item) in items.iter().enumerate() {
                match item {
                    NativeMenuItem::Separator => {
                        let sep = msg0(cls("NSMenuItem"), sel("separatorItem"));
                        if !sep.is_null() {
                            let _ = msg1_ptr(menu, sel("addItem:"), sep);
                        }
                    }
                    NativeMenuItem::Action {
                        label,
                        checked,
                        enabled,
                    } => {
                        let title = ns_string(label);
                        let alloc = msg0(cls("NSMenuItem"), sel("alloc"));
                        let mi = init_item(
                            alloc,
                            sel("initWithTitle:action:keyEquivalent:"),
                            title,
                            pick_sel,
                            empty,
                        );
                        if !mi.is_null() {
                            let _ = msg1_ptr(mi, sel("setTarget:"), target);
                            msg1_isize(mi, sel("setTag:"), idx as isize);
                            msg1_isize(mi, sel("setState:"), isize::from(*checked));
                            msg1_bool(mi, sel("setEnabled:"), i8::from(*enabled));
                            let _ = msg1_ptr(menu, sel("addItem:"), mi);
                            let _ = msg0(mi, sel("release"));
                        }
                    }
                }
            }

            let mouse_loc = transmute::<
                *const (),
                unsafe extern "C" fn(*mut c_void, *mut c_void) -> NsPoint,
            >(objc_msgSend as *const ());
            let loc = mouse_loc(cls("NSEvent"), sel("mouseLocation"));

            let pop_fn = transmute::<
                *const (),
                unsafe extern "C" fn(
                    *mut c_void,
                    *mut c_void,
                    *mut c_void,
                    NsPoint,
                    *mut c_void,
                ) -> i8,
            >(objc_msgSend as *const ());
            let picked = pop_fn(
                menu,
                sel("popUpMenuPositioningItem:atLocation:inView:"),
                ptr::null_mut(),
                loc,
                ptr::null_mut(),
            );

            let _ = msg0(menu, sel("release"));
            let _ = msg0(target, sel("release"));

            if picked != 0 {
                let tag = PICKED_TAG.with(|cell| cell.get());
                usize::try_from(tag).ok()
            } else {
                None
            }
        }
    }
}
