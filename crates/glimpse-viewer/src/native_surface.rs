//! Format-blind, engine-blind OS native hardware surface host (`glimpse_surface_v1`).
//!
//! Zero codec, player, or `mpv` logic lives here: this module only allocates a blank OS child
//! container (`WS_CHILD` HWND on Windows, child `NSView` on macOS, or `0` for headless audio),
//! dynamically loads a plugin library's `glimpse_surface_*` symbols, forwards geometry/commands,
//! polls generic JSON state snapshots, and strictly destroys & unloads libraries on hide/switch.

use std::{
    collections::{HashMap, HashSet},
    ffi::c_void,
    slice,
    time::{Duration, Instant},
};

use glimpse_core::{EventTarget, SurfaceStateSnapshot};
use glimpse_ui::{Bounds, Pixels, Window};
use tracing::{debug, warn};

const EXPECTED_SURFACE_ABI_VERSION: u32 = 1;
const MIN_POLL_INTERVAL_MS: u32 = 50;

/// Active `UiNode::NativeSurface` descriptor discovered during view preparation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveNativeSurface {
    pub id: String,
    pub plugin_path: String,
    pub config_json: String,
    pub visible: bool,
    pub poll_ms: u32,
    pub dark_backdrop: bool,
    pub on_fail: Option<EventTarget>,
}

type FnAbiVersion = unsafe extern "C" fn() -> u32;
type FnCreate = unsafe extern "C" fn(
    parent_handle: isize,
    width: u32,
    height: u32,
    scale_x100: u32,
    cfg_ptr: *const u8,
    cfg_len: usize,
    err_ptr: *mut *mut u8,
    err_len: *mut usize,
) -> *mut c_void;
type FnResize = unsafe extern "C" fn(inst: *mut c_void, width: u32, height: u32, scale_x100: u32);
type FnCommand = unsafe extern "C" fn(
    inst: *mut c_void,
    cmd_ptr: *const u8,
    cmd_len: usize,
    pay_ptr: *const u8,
    pay_len: usize,
) -> i32;
type FnPoll =
    unsafe extern "C" fn(inst: *mut c_void, out_ptr: *mut *mut u8, out_len: *mut usize) -> i32;
type FnDestroy = unsafe extern "C" fn(inst: *mut c_void);
type FnFree = unsafe extern "C" fn(ptr: *mut u8, len: usize);

struct LoadedSurfaceLib {
    handle: *mut c_void,
    create: FnCreate,
    resize: FnResize,
    command: FnCommand,
    poll: FnPoll,
    destroy: FnDestroy,
    free: FnFree,
}

impl LoadedSurfaceLib {
    fn load(path: &str) -> Result<Self, String> {
        let handle = os_loader::open(path)?;
        unsafe {
            let load_sym = |name: &str| -> Result<*mut c_void, String> {
                os_loader::symbol(handle, name).ok_or_else(|| {
                    format!("surface plugin `{path}` is missing required symbol `{name}`")
                })
            };

            let abi_fn: FnAbiVersion = match load_sym("glimpse_surface_abi_version") {
                Ok(ptr) => std::mem::transmute::<*mut c_void, FnAbiVersion>(ptr),
                Err(e) => {
                    os_loader::close(handle);
                    return Err(e);
                }
            };
            let abi = abi_fn();
            if abi != EXPECTED_SURFACE_ABI_VERSION {
                os_loader::close(handle);
                return Err(format!(
                    "surface ABI mismatch in `{path}`: got v{abi}, expected v{EXPECTED_SURFACE_ABI_VERSION}"
                ));
            }

            let resolve_all = || -> Result<Self, String> {
                Ok(Self {
                    handle,
                    create: std::mem::transmute::<*mut c_void, FnCreate>(load_sym(
                        "glimpse_surface_create",
                    )?),
                    resize: std::mem::transmute::<*mut c_void, FnResize>(load_sym(
                        "glimpse_surface_resize",
                    )?),
                    command: std::mem::transmute::<*mut c_void, FnCommand>(load_sym(
                        "glimpse_surface_command",
                    )?),
                    poll: std::mem::transmute::<*mut c_void, FnPoll>(load_sym(
                        "glimpse_surface_poll",
                    )?),
                    destroy: std::mem::transmute::<*mut c_void, FnDestroy>(load_sym(
                        "glimpse_surface_destroy",
                    )?),
                    free: std::mem::transmute::<*mut c_void, FnFree>(load_sym(
                        "glimpse_surface_free",
                    )?),
                })
            };

            match resolve_all() {
                Ok(lib) => Ok(lib),
                Err(err) => {
                    os_loader::close(handle);
                    Err(err)
                }
            }
        }
    }
}

impl Drop for LoadedSurfaceLib {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe { os_loader::close(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}

struct LiveSurfaceInstance {
    spec: ActiveNativeSurface,
    inst_ptr: *mut c_void,
    child_view: os_child::ChildContainer,
    last_rect: Option<(i32, i32, u32, u32, u32)>,
    last_poll: Instant,
}

/// Host manager for a single active [`UiNode::NativeSurface`] inside `GlimpseViewer`.
pub struct NativeSurfaceHost {
    libs: HashMap<String, LoadedSurfaceLib>,
    live: Option<LiveSurfaceInstance>,
    /// Surface IDs whose creation failed for the current view; rendered as `fallback` by `ui_runtime`.
    failed: HashSet<String>,
    /// Tracks which `(id, plugin_path, config_json)` already failed so we do not retry every frame.
    failed_keys: HashSet<(String, String, String)>,
}

impl NativeSurfaceHost {
    pub fn new() -> Self {
        Self {
            libs: HashMap::new(),
            live: None,
            failed: HashSet::new(),
            failed_keys: HashSet::new(),
        }
    }

    pub fn is_failed(&self, id: &str) -> bool {
        self.failed.contains(id)
    }

    pub fn failed_ids(&self) -> &HashSet<String> {
        &self.failed
    }

    pub fn has_live_surface(&self) -> bool {
        self.live.is_some()
    }

    pub fn live_spec(&self) -> Option<&ActiveNativeSurface> {
        self.live.as_ref().map(|l| &l.spec)
    }

    pub fn has_visible_child_view(&self) -> bool {
        self.live
            .as_ref()
            .is_some_and(|l| l.spec.visible && l.child_view.raw_handle() != 0)
    }

    pub fn poll_interval(&self) -> Option<Duration> {
        let live = self.live.as_ref()?;
        if live.spec.poll_ms == 0 {
            None
        } else {
            Some(Duration::from_millis(u64::from(
                live.spec.poll_ms.max(MIN_POLL_INTERVAL_MS),
            )))
        }
    }

    /// Synchronizes the active native surface with the latest layout bounds.
    /// Returns `Some(error_message)` if creation failed (requiring fallback activation or `on_fail` dispatch).
    pub fn sync(
        &mut self,
        owner_handle: isize,
        window: &Window,
        target: Option<&ActiveNativeSurface>,
        bounds: Option<Bounds<Pixels>>,
    ) -> Option<String> {
        let Some(spec) = target else {
            self.destroy_instance_only();
            return None;
        };

        let fail_key = (
            spec.id.clone(),
            spec.plugin_path.clone(),
            spec.config_json.clone(),
        );
        if self.failed_keys.contains(&fail_key) {
            return None;
        }

        let scale = window.scale_factor().max(1.0);
        let scale_x100 = (scale * 100.0).round() as u32;
        let rect = if spec.visible {
            let b = bounds?;
            let x: f32 = b.origin.x.into();
            let y: f32 = b.origin.y.into();
            let w: f32 = b.size.width.into();
            let h: f32 = b.size.height.into();
            if w < 16.0 || h < 16.0 {
                return None;
            }
            Some((
                x.round() as i32,
                y.round() as i32,
                w.round().max(1.0) as u32,
                h.round().max(1.0) as u32,
                scale_x100,
            ))
        } else {
            Some((0, 0, 0, 0, scale_x100))
        };

        let same_spec = self.live.as_ref().is_some_and(|l| &l.spec == spec);
        if same_spec {
            if let (Some(live), Some(r)) = (&mut self.live, rect)
                && live.last_rect != Some(r)
            {
                if live.spec.visible {
                    live.child_view
                        .set_frame(owner_handle, r.0, r.1, r.2, r.3, scale);
                }
                if let Some(lib) = self.libs.get(&live.spec.plugin_path) {
                    unsafe { (lib.resize)(live.inst_ptr, r.2, r.3, r.4) };
                }
                live.last_rect = Some(r);
            }
            return None;
        }

        // Spec changed -> destroy previous instance cleanly before creating the new one.
        self.destroy_instance_only();

        let (x, y, w, h, s100) = rect.unwrap_or((0, 0, 0, 0, scale_x100));
        if !self.libs.contains_key(&spec.plugin_path) {
            match LoadedSurfaceLib::load(&spec.plugin_path) {
                Ok(lib) => {
                    self.libs.insert(spec.plugin_path.clone(), lib);
                }
                Err(err) => {
                    warn!(surface = %spec.id, error = %err, "failed to load native surface plugin; activating fallback");
                    self.failed.insert(spec.id.clone());
                    self.failed_keys.insert(fail_key);
                    return Some(err);
                }
            }
        }

        let child_view = if spec.visible {
            match os_child::ChildContainer::create(
                owner_handle,
                x,
                y,
                w,
                h,
                scale,
                spec.dark_backdrop,
            ) {
                Ok(c) => c,
                Err(err) => {
                    warn!(surface = %spec.id, error = %err, "failed to create OS child surface view; activating fallback");
                    self.failed.insert(spec.id.clone());
                    self.failed_keys.insert(fail_key);
                    return Some(err);
                }
            }
        } else {
            os_child::ChildContainer::empty()
        };

        let parent_handle = if spec.visible {
            child_view.raw_handle()
        } else {
            0
        };

        let lib = self
            .libs
            .get(&spec.plugin_path)
            .expect("library inserted above");
        let mut err_ptr: *mut u8 = std::ptr::null_mut();
        let mut err_len: usize = 0;
        let inst_ptr = unsafe {
            (lib.create)(
                parent_handle,
                w,
                h,
                s100,
                spec.config_json.as_ptr(),
                spec.config_json.len(),
                &mut err_ptr,
                &mut err_len,
            )
        };

        if inst_ptr.is_null() {
            let err_msg = if !err_ptr.is_null() && err_len > 0 {
                let msg =
                    String::from_utf8_lossy(unsafe { slice::from_raw_parts(err_ptr, err_len) })
                        .into_owned();
                unsafe { (lib.free)(err_ptr, err_len) };
                msg
            } else {
                "surface create returned null".to_string()
            };
            warn!(surface = %spec.id, error = %err_msg, "native surface init failed; activating fallback");
            let _ = child_view;
            self.failed.insert(spec.id.clone());
            self.failed_keys.insert(fail_key);
            return Some(err_msg);
        }

        debug!(surface = %spec.id, visible = spec.visible, "native surface created");
        self.live = Some(LiveSurfaceInstance {
            spec: spec.clone(),
            inst_ptr,
            child_view,
            last_rect: Some((x, y, w, h, s100)),
            last_poll: Instant::now() - Duration::from_secs(1),
        });
        None
    }

    /// Sends a generic `HostEffect::SurfaceCommand` to the active surface if `surface_id` matches.
    pub fn send_command(&mut self, surface_id: &str, command: &str, payload: Option<&str>) -> bool {
        let Some(live) = &self.live else {
            return false;
        };
        if live.spec.id != surface_id {
            return false;
        }
        let Some(lib) = self.libs.get(&live.spec.plugin_path) else {
            return false;
        };
        let (pay_ptr, pay_len) = match payload {
            Some(p) => (p.as_ptr(), p.len()),
            None => (std::ptr::null(), 0),
        };
        let rc = unsafe {
            (lib.command)(
                live.inst_ptr,
                command.as_ptr(),
                command.len(),
                pay_ptr,
                pay_len,
            )
        };
        rc == 0
    }

    /// Polls the live surface immediately (when `force == true`) or when its `poll_ms` interval
    /// has elapsed, returning `Some((surface_id, SurfaceStateSnapshot))`.
    pub fn poll_state(&mut self, force: bool) -> Option<(String, SurfaceStateSnapshot)> {
        let live = self.live.as_mut()?;
        if !force {
            if live.spec.poll_ms == 0 {
                return None;
            }
            let min_wait =
                Duration::from_millis(u64::from(live.spec.poll_ms.max(MIN_POLL_INTERVAL_MS)));
            if live.last_poll.elapsed() < min_wait {
                return None;
            }
        }
        live.last_poll = Instant::now();
        let lib = self.libs.get(&live.spec.plugin_path)?;
        let mut out_ptr: *mut u8 = std::ptr::null_mut();
        let mut out_len: usize = 0;
        let rc = unsafe { (lib.poll)(live.inst_ptr, &mut out_ptr, &mut out_len) };
        if rc != 0 || out_ptr.is_null() || out_len == 0 {
            if !out_ptr.is_null() && out_len > 0 {
                unsafe { (lib.free)(out_ptr, out_len) };
            }
            return None;
        }
        let parsed = serde_json::from_slice::<SurfaceStateSnapshot>(unsafe {
            slice::from_raw_parts(out_ptr, out_len)
        })
        .ok();
        unsafe { (lib.free)(out_ptr, out_len) };
        parsed.map(|snap| (live.spec.id.clone(), snap))
    }

    /// Destroys the active surface instance & child container while keeping loaded library handles
    /// cached only until `destroy_all` (used during rapid file switching).
    fn destroy_instance_only(&mut self) {
        if let Some(live) = self.live.take()
            && let Some(lib) = self.libs.get(&live.spec.plugin_path)
        {
            unsafe { (lib.destroy)(live.inst_ptr) };
        }
    }

    /// Resets per-view failure state (called when loading a fresh view or switching files).
    pub fn reset_view_state(&mut self) {
        self.destroy_instance_only();
        self.failed.clear();
        self.failed_keys.clear();
    }

    /// Strictly destroys every active surface AND unloads all dynamic libraries (`FreeLibrary` /
    /// `dlclose`) so plugin DLLs are never locked on disk during updates, uninstalls, or hide.
    pub fn destroy_all(&mut self) {
        self.destroy_instance_only();
        self.libs.clear();
        self.failed.clear();
        self.failed_keys.clear();
    }
}

impl Drop for NativeSurfaceHost {
    fn drop(&mut self) {
        self.destroy_all();
    }
}

// ── Minimal OS Dynamic Library Loader (zero extra crates in glimpse-viewer) ─────────────────────

#[cfg(target_os = "windows")]
mod os_loader {
    use std::ffi::{CString, c_void};

    use windows::Win32::{
        Foundation::{FreeLibrary, HMODULE},
        System::LibraryLoader::{GetProcAddress, LoadLibraryW},
    };
    use windows_core::{HSTRING, PCSTR};

    pub fn open(path: &str) -> Result<*mut c_void, String> {
        let wide = HSTRING::from(path);
        let hmod = unsafe { LoadLibraryW(&wide) }
            .map_err(|e| format!("LoadLibraryW(`{path}`) failed: {e}"))?;
        Ok(hmod.0)
    }

    pub unsafe fn symbol(handle: *mut c_void, name: &str) -> Option<*mut c_void> {
        let cname = CString::new(name).ok()?;
        let proc = unsafe { GetProcAddress(HMODULE(handle), PCSTR(cname.as_ptr() as *const u8)) }?;
        Some(proc as *const () as *mut c_void)
    }

    pub unsafe fn close(handle: *mut c_void) {
        if !handle.is_null() {
            let _ = unsafe { FreeLibrary(HMODULE(handle)) };
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod os_loader {
    use std::ffi::{CStr, CString, c_char, c_int, c_void};

    const RTLD_NOW: c_int = 2;
    #[cfg(target_os = "macos")]
    const RTLD_LOCAL: c_int = 4;
    #[cfg(not(target_os = "macos"))]
    const RTLD_LOCAL: c_int = 0;

    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
        fn dlerror() -> *const c_char;
    }

    pub fn open(path: &str) -> Result<*mut c_void, String> {
        let cpath = CString::new(path).map_err(|_| "surface library path contains NUL")?;
        let handle = unsafe { dlopen(cpath.as_ptr(), RTLD_NOW | RTLD_LOCAL) };
        if handle.is_null() {
            let err = unsafe {
                let p = dlerror();
                if p.is_null() {
                    "unknown dlopen error".to_string()
                } else {
                    CStr::from_ptr(p).to_string_lossy().into_owned()
                }
            };
            return Err(format!("dlopen(`{path}`) failed: {err}"));
        }
        Ok(handle)
    }

    pub unsafe fn symbol(handle: *mut c_void, name: &str) -> Option<*mut c_void> {
        let cname = CString::new(name).ok()?;
        let ptr = unsafe { dlsym(handle, cname.as_ptr()) };
        if ptr.is_null() { None } else { Some(ptr) }
    }

    pub unsafe fn close(handle: *mut c_void) {
        if !handle.is_null() {
            unsafe { dlclose(handle) };
        }
    }
}

// ── OS Blank Child View Container (`WS_CHILD` HWND / child `NSView`) ────────────────────────────

#[cfg(target_os = "windows")]
mod os_child {
    use std::sync::Once;

    use windows::Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::{BLACK_BRUSH, COLOR_WINDOW, GetStockObject, GetSysColorBrush, HBRUSH},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SWP_NOACTIVATE,
            SWP_NOZORDER, SetWindowPos, WINDOW_EX_STYLE, WNDCLASSW, WS_CHILD, WS_CLIPCHILDREN,
            WS_CLIPSIBLINGS, WS_VISIBLE,
        },
    };
    use windows_core::{PCWSTR, w};

    const CLASS_NAME_LIGHT: PCWSTR = w!("GlimpseNativeSurfaceChild");
    const CLASS_NAME_DARK: PCWSTR = w!("GlimpseNativeSurfaceChildDark");
    static REGISTER_ONCE: Once = Once::new();

    unsafe extern "system" fn surface_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
    }

    fn ensure_window_classes() {
        REGISTER_ONCE.call_once(|| unsafe {
            let hinst = GetModuleHandleW(None).unwrap_or_default();
            let light = WNDCLASSW {
                lpfnWndProc: Some(surface_wnd_proc),
                hInstance: hinst.into(),
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                lpszClassName: CLASS_NAME_LIGHT,
                ..Default::default()
            };
            let _ = RegisterClassW(&light);
            let dark = WNDCLASSW {
                lpfnWndProc: Some(surface_wnd_proc),
                hInstance: hinst.into(),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                lpszClassName: CLASS_NAME_DARK,
                ..Default::default()
            };
            let _ = RegisterClassW(&dark);
        });
    }

    pub struct ChildContainer {
        hwnd: HWND,
    }

    impl ChildContainer {
        pub fn empty() -> Self {
            Self {
                hwnd: HWND::default(),
            }
        }

        pub fn create(
            owner_handle: isize,
            x: i32,
            y: i32,
            w: u32,
            h: u32,
            scale: f32,
            dark_backdrop: bool,
        ) -> Result<Self, String> {
            if owner_handle == 0 {
                return Err("parent window handle is null".to_string());
            }
            ensure_window_classes();
            let parent = HWND(owner_handle as *mut core::ffi::c_void);
            let px_x = (x as f32 * scale).round() as i32;
            let px_y = (y as f32 * scale).round() as i32;
            let px_w = (w as f32 * scale).round().max(1.0) as i32;
            let px_h = (h as f32 * scale).round().max(1.0) as i32;
            let hinst = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
            let class_name = if dark_backdrop {
                CLASS_NAME_DARK
            } else {
                CLASS_NAME_LIGHT
            };
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class_name,
                    PCWSTR::null(),
                    WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
                    px_x,
                    px_y,
                    px_w,
                    px_h,
                    Some(parent),
                    None,
                    Some(hinst.into()),
                    None,
                )
            }
            .map_err(|e| format!("CreateWindowExW failed: {e}"))?;
            Ok(Self { hwnd })
        }

        pub fn set_frame(&self, _owner_handle: isize, x: i32, y: i32, w: u32, h: u32, scale: f32) {
            if self.hwnd.0.is_null() {
                return;
            }
            let px_x = (x as f32 * scale).round() as i32;
            let px_y = (y as f32 * scale).round() as i32;
            let px_w = (w as f32 * scale).round().max(1.0) as i32;
            let px_h = (h as f32 * scale).round().max(1.0) as i32;
            let _ = unsafe {
                SetWindowPos(
                    self.hwnd,
                    None,
                    px_x,
                    px_y,
                    px_w,
                    px_h,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
            };
        }

        pub fn raw_handle(&self) -> isize {
            self.hwnd.0 as isize
        }
    }

    impl Drop for ChildContainer {
        fn drop(&mut self) {
            if !self.hwnd.0.is_null() {
                let _ = unsafe { DestroyWindow(self.hwnd) };
                self.hwnd = HWND::default();
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod os_child {
    use std::ffi::{c_char, c_void};

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGSize {
        width: f64,
        height: f64,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> *mut c_void;
        fn sel_registerName(name: *const c_char) -> *mut c_void;
        fn objc_msgSend();
    }

    unsafe fn msg_ptr(obj: *mut c_void, sel: *const c_char) -> *mut c_void {
        let f = unsafe {
            std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(*mut c_void, *mut c_void) -> *mut c_void,
            >(objc_msgSend as *const ())
        };
        unsafe { f(obj, sel_registerName(sel)) }
    }

    unsafe fn msg_void(obj: *mut c_void, sel: *const c_char) {
        let f = unsafe {
            std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void)>(
                objc_msgSend as *const (),
            )
        };
        unsafe { f(obj, sel_registerName(sel)) };
    }

    unsafe fn msg_void_ptr(obj: *mut c_void, sel: *const c_char, arg: *mut c_void) {
        let f = unsafe {
            std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void),
            >(objc_msgSend as *const ())
        };
        unsafe { f(obj, sel_registerName(sel), arg) };
    }

    unsafe fn msg_void_bool(obj: *mut c_void, sel: *const c_char, arg: bool) {
        let f = unsafe {
            std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void, bool)>(
                objc_msgSend as *const (),
            )
        };
        unsafe { f(obj, sel_registerName(sel), arg) };
    }

    unsafe fn msg_rect(obj: *mut c_void, sel: *const c_char) -> CGRect {
        let f = unsafe {
            std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void) -> CGRect>(
                objc_msgSend as *const (),
            )
        };
        unsafe { f(obj, sel_registerName(sel)) }
    }

    unsafe fn msg_init_with_frame(obj: *mut c_void, frame: CGRect) -> *mut c_void {
        let f = unsafe {
            std::mem::transmute::<
                *const (),
                unsafe extern "C" fn(*mut c_void, *mut c_void, CGRect) -> *mut c_void,
            >(objc_msgSend as *const ())
        };
        unsafe { f(obj, sel_registerName(c"initWithFrame:".as_ptr()), frame) }
    }

    unsafe fn msg_set_frame(obj: *mut c_void, frame: CGRect) {
        let f = unsafe {
            std::mem::transmute::<*const (), unsafe extern "C" fn(*mut c_void, *mut c_void, CGRect)>(
                objc_msgSend as *const (),
            )
        };
        unsafe { f(obj, sel_registerName(c"setFrame:".as_ptr()), frame) };
    }

    fn compute_ns_rect(parent_view: *mut c_void, x: i32, y: i32, w: u32, h: u32) -> CGRect {
        let parent_bounds = unsafe { msg_rect(parent_view, c"bounds".as_ptr()) };
        let flipped_y = (parent_bounds.size.height - f64::from(y) - f64::from(h)).max(0.0);
        CGRect {
            origin: CGPoint {
                x: f64::from(x),
                y: flipped_y,
            },
            size: CGSize {
                width: f64::from(w),
                height: f64::from(h),
            },
        }
    }

    pub struct ChildContainer {
        ns_view: *mut c_void,
    }

    impl ChildContainer {
        pub fn empty() -> Self {
            Self {
                ns_view: std::ptr::null_mut(),
            }
        }

        pub fn create(
            owner_handle: isize,
            x: i32,
            y: i32,
            w: u32,
            h: u32,
            _scale: f32,
            _dark_backdrop: bool,
        ) -> Result<Self, String> {
            if owner_handle == 0 {
                return Err("parent NSView handle is null".to_string());
            }
            let parent_view = owner_handle as *mut c_void;
            let frame = compute_ns_rect(parent_view, x, y, w, h);
            let cls = unsafe { objc_getClass(c"NSView".as_ptr()) };
            if cls.is_null() {
                return Err("ObjC class NSView not found".to_string());
            }
            let alloc = unsafe { msg_ptr(cls, c"alloc".as_ptr()) };
            let view = unsafe { msg_init_with_frame(alloc, frame) };
            if view.is_null() {
                return Err("NSView initWithFrame returned nil".to_string());
            }
            unsafe {
                msg_void_bool(view, c"setWantsLayer:".as_ptr(), true);
                msg_void_ptr(parent_view, c"addSubview:".as_ptr(), view);
            }
            Ok(Self { ns_view: view })
        }

        pub fn set_frame(&self, owner_handle: isize, x: i32, y: i32, w: u32, h: u32, _scale: f32) {
            if self.ns_view.is_null() || owner_handle == 0 {
                return;
            }
            let frame = compute_ns_rect(owner_handle as *mut c_void, x, y, w, h);
            unsafe { msg_set_frame(self.ns_view, frame) };
        }

        pub fn raw_handle(&self) -> isize {
            self.ns_view as isize
        }
    }

    impl Drop for ChildContainer {
        fn drop(&mut self) {
            if !self.ns_view.is_null() {
                unsafe {
                    msg_void(self.ns_view, c"removeFromSuperview".as_ptr());
                    msg_void(self.ns_view, c"release".as_ptr());
                }
                self.ns_view = std::ptr::null_mut();
            }
        }
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod os_child {
    pub struct ChildContainer;

    impl ChildContainer {
        pub fn empty() -> Self {
            Self
        }

        pub fn create(
            _owner_handle: isize,
            _x: i32,
            _y: i32,
            _w: u32,
            _h: u32,
            _scale: f32,
            _dark_backdrop: bool,
        ) -> Result<Self, String> {
            Ok(Self)
        }

        pub fn set_frame(
            &self,
            _owner_handle: isize,
            _x: i32,
            _y: i32,
            _w: u32,
            _h: u32,
            _scale: f32,
        ) {
        }

        pub fn raw_handle(&self) -> isize {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_missing_surface_library_as_failed_for_clean_fallback() {
        let mut host = NativeSurfaceHost::new();
        assert!(!host.has_live_surface());
        assert!(!host.is_failed("player"));

        let err = LoadedSurfaceLib::load("/nonexistent/glimpse_missing_surface.so");
        assert!(err.is_err());

        host.failed.insert("player".into());
        assert!(host.is_failed("player"));

        host.reset_view_state();
        assert!(!host.is_failed("player"));
    }
}
