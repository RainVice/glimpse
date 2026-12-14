use std::{
    collections::HashMap,
    ffi::c_void,
    path::PathBuf,
    slice,
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, bail};
use glimpse_core::{CancelToken, PluginManifest, PluginRuntime};
use glimpse_plugin_sdk::{
    GLIMPSE_NATIVE_ABI_VERSION, HostVTable, PluginRequest, PluginResponse, decode_native_response,
};
use libloading::{Library, Symbol};

use crate::InstalledPlugin;

/// Callback invoked right before entering (`true`) and upon cleanly leaving (`false`)
/// a plugin runtime invocation for crash attribution.
pub type PluginLifecycleHook = Arc<dyn Fn(&PluginManifest, bool) + Send + Sync>;

/// Callback type invoked when a native plugin calls a shared capability on the Host Bus.
pub type CapabilityCallFn<'a> = &'a dyn Fn(&str, &[u8]) -> Result<Option<Vec<u8>>, String>;

/// Borrowed host capability bus callbacks passed into native C-ABI v2 plugins.
pub struct CapabilityBusCallbacks<'a> {
    pub call_capability: CapabilityCallFn<'a>,
    pub has_capability: &'a dyn Fn(&str) -> bool,
}

type NativeAbiVersionFn = unsafe extern "C" fn() -> u32;
type NativeHandleFn =
    unsafe extern "C" fn(*const u8, usize, *const HostVTable, *mut *mut u8, *mut usize) -> i32;
type NativeFreeFn = unsafe extern "C" fn(*mut u8, usize);

struct LoadedNativeLibrary {
    _lib: Library,
    handle_fn: NativeHandleFn,
    free_fn: NativeFreeFn,
}

impl std::fmt::Debug for LoadedNativeLibrary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedNativeLibrary")
            .finish_non_exhaustive()
    }
}

struct NativeBufferGuard {
    ptr: *mut u8,
    len: usize,
    free_fn: NativeFreeFn,
}

impl Drop for NativeBufferGuard {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.len > 0 {
            unsafe { (self.free_fn)(self.ptr, self.len) };
        }
    }
}

struct PluginInvocationGuard<'a> {
    hook: Option<&'a PluginLifecycleHook>,
    manifest: &'a PluginManifest,
}

impl<'a> PluginInvocationGuard<'a> {
    fn enter(hook: Option<&'a PluginLifecycleHook>, manifest: &'a PluginManifest) -> Self {
        if let Some(cb) = hook {
            cb(manifest, true);
        }
        Self { hook, manifest }
    }
}

impl Drop for PluginInvocationGuard<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking()
            && let Some(cb) = self.hook
        {
            cb(self.manifest, false);
        }
    }
}

unsafe extern "C" fn trampoline_call_capability(
    ctx: *mut c_void,
    cap_ptr: *const u8,
    cap_len: usize,
    req_ptr: *const u8,
    req_len: usize,
    out_ptr: *mut *mut u8,
    out_len: *mut usize,
) -> i32 {
    if ctx.is_null() || cap_ptr.is_null() || out_ptr.is_null() || out_len.is_null() {
        return -1;
    }
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let bus = unsafe { &*(ctx as *const CapabilityBusCallbacks<'_>) };
        let cap_bytes = unsafe { slice::from_raw_parts(cap_ptr, cap_len) };
        let Ok(cap_name) = std::str::from_utf8(cap_bytes) else {
            return (-2, b"non-UTF-8 capability name".to_vec());
        };
        let req_bytes = if req_ptr.is_null() || req_len == 0 {
            &[][..]
        } else {
            unsafe { slice::from_raw_parts(req_ptr, req_len) }
        };
        match (bus.call_capability)(cap_name, req_bytes) {
            Ok(Some(bytes)) => (0, bytes),
            Ok(None) => (1, Vec::new()),
            Err(msg) => (-3, msg.into_bytes()),
        }
    }));

    let (code, bytes) = match res {
        Ok(pair) => pair,
        Err(_) => (-4, b"panic inside host capability callback".to_vec()),
    };

    if !bytes.is_empty() {
        let boxed: Box<[u8]> = bytes.into_boxed_slice();
        let len = boxed.len();
        let ptr = Box::into_raw(boxed) as *mut u8;
        unsafe {
            *out_ptr = ptr;
            *out_len = len;
        }
    }
    code
}

unsafe extern "C" fn trampoline_has_capability(
    ctx: *mut c_void,
    cap_ptr: *const u8,
    cap_len: usize,
) -> i32 {
    if ctx.is_null() || cap_ptr.is_null() {
        return 0;
    }
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let bus = unsafe { &*(ctx as *const CapabilityBusCallbacks<'_>) };
        let cap_bytes = unsafe { slice::from_raw_parts(cap_ptr, cap_len) };
        let Ok(cap_name) = std::str::from_utf8(cap_bytes) else {
            return 0;
        };
        i32::from((bus.has_capability)(cap_name))
    }))
    .unwrap_or(0)
}

unsafe extern "C" fn trampoline_free_buf(_ctx: *mut c_void, ptr: *mut u8, len: usize) {
    if !ptr.is_null() && len > 0 {
        let raw_slice = std::ptr::slice_from_raw_parts_mut(ptr, len);
        unsafe {
            drop(Box::from_raw(raw_slice));
        }
    }
}

/// Executes installed Glimpse v2 native dynamic libraries (`.dll` / `.dylib` / `.so`, C-ABI v2
/// with `HostVTable`) lazily on demand and caches loaded libraries inside `glimpse-worker`.
#[derive(Clone, Default)]
pub struct PluginHost {
    native_cache: Arc<Mutex<HashMap<PathBuf, Arc<LoadedNativeLibrary>>>>,
    lifecycle_hook: Option<PluginLifecycleHook>,
}

impl std::fmt::Debug for PluginHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginHost").finish_non_exhaustive()
    }
}

impl PluginHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_lifecycle_hook(mut self, hook: PluginLifecycleHook) -> Self {
        self.lifecycle_hook = Some(hook);
        self
    }

    pub fn invoke(
        &self,
        plugin: &InstalledPlugin,
        request: &PluginRequest,
        cancel: &CancelToken,
    ) -> Result<PluginResponse> {
        self.invoke_with_bus(plugin, request, None, cancel)
    }

    pub fn invoke_with_bus(
        &self,
        plugin: &InstalledPlugin,
        request: &PluginRequest,
        bus: Option<&CapabilityBusCallbacks<'_>>,
        cancel: &CancelToken,
    ) -> Result<PluginResponse> {
        let wire = self.invoke_native_raw_with_bus(plugin, request, bus, cancel)?;
        decode_native_response(&wire)
            .map_err(|msg| anyhow::anyhow!("native plugin `{}`: {msg}", plugin.manifest.id))
    }

    /// Invokes a native plugin and returns its raw C-ABI v2 wire buffer without deserializing
    /// `PluginView`, enabling zero-copy worker passthrough when no host mutation is required.
    pub fn invoke_native_raw_with_bus(
        &self,
        plugin: &InstalledPlugin,
        request: &PluginRequest,
        bus: Option<&CapabilityBusCallbacks<'_>>,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>> {
        if cancel.is_cancelled() {
            bail!("plugin invocation cancelled");
        }
        let _active_guard =
            PluginInvocationGuard::enter(self.lifecycle_hook.as_ref(), &plugin.manifest);
        match plugin.manifest.runtime {
            PluginRuntime::Native => self.run_native_wire(plugin, request, bus, cancel),
        }
    }

    fn load_native_library(&self, entry: &PathBuf) -> Result<Arc<LoadedNativeLibrary>> {
        if let Ok(guard) = self.native_cache.lock()
            && let Some(cached) = guard.get(entry)
        {
            return Ok(cached.clone());
        }

        if !entry.is_file() {
            bail!(
                "native plugin library not found: {}",
                entry.to_string_lossy()
            );
        }

        // SAFETY: Loading a native Glimpse plugin library implementing C-ABI v2.
        // We verify `glimpse_plugin_abi_version() == GLIMPSE_NATIVE_ABI_VERSION` before any call.
        let loaded = unsafe {
            let lib = Library::new(entry)
                .with_context(|| format!("failed to load native plugin: {}", entry.display()))?;
            let ver_fn: Symbol<'_, NativeAbiVersionFn> =
                lib.get(b"glimpse_plugin_abi_version\0")
                    .context("native plugin missing `glimpse_plugin_abi_version` symbol")?;
            let abi_version = ver_fn();
            if abi_version != GLIMPSE_NATIVE_ABI_VERSION {
                bail!(
                    "native plugin ABI version mismatch: expected {GLIMPSE_NATIVE_ABI_VERSION}, got {abi_version}"
                );
            }
            let handle_sym: Symbol<'_, NativeHandleFn> = lib
                .get(b"glimpse_plugin_handle\0")
                .context("native plugin missing `glimpse_plugin_handle` symbol")?;
            let free_sym: Symbol<'_, NativeFreeFn> = lib
                .get(b"glimpse_plugin_free\0")
                .context("native plugin missing `glimpse_plugin_free` symbol")?;
            let handle_fn = *handle_sym;
            let free_fn = *free_sym;
            Arc::new(LoadedNativeLibrary {
                _lib: lib,
                handle_fn,
                free_fn,
            })
        };

        if let Ok(mut guard) = self.native_cache.lock() {
            guard.insert(entry.clone(), loaded.clone());
        }
        Ok(loaded)
    }

    fn run_native_wire(
        &self,
        plugin: &InstalledPlugin,
        request: &PluginRequest,
        bus: Option<&CapabilityBusCallbacks<'_>>,
        cancel: &CancelToken,
    ) -> Result<Vec<u8>> {
        if cancel.is_cancelled() {
            bail!("native plugin cancelled");
        }
        let entry = plugin.entry_path();
        let lib = self.load_native_library(&entry)?;
        let req_bytes = serde_json::to_vec(request)?;

        let vtable = bus.map(|b| HostVTable {
            ctx: b as *const CapabilityBusCallbacks<'_> as *mut c_void,
            call_capability: trampoline_call_capability,
            has_capability: trampoline_has_capability,
            free_buf: trampoline_free_buf,
        });
        let vtable_ptr = vtable
            .as_ref()
            .map_or(std::ptr::null(), |vt| vt as *const HostVTable);

        let mut out_ptr: *mut u8 = std::ptr::null_mut();
        let mut out_len: usize = 0;

        // SAFETY: `req_bytes`, `vtable_ptr`, and out parameters remain valid across the call.
        let status = unsafe {
            (lib.handle_fn)(
                req_bytes.as_ptr(),
                req_bytes.len(),
                vtable_ptr,
                &mut out_ptr,
                &mut out_len,
            )
        };
        let _guard = NativeBufferGuard {
            ptr: out_ptr,
            len: out_len,
            free_fn: lib.free_fn,
        };

        if status != 0 {
            bail!(
                "native plugin `{}` failed with ABI status code {status}",
                plugin.manifest.id
            );
        }
        if out_ptr.is_null() || out_len == 0 {
            bail!(
                "native plugin `{}` returned empty buffer",
                plugin.manifest.id
            );
        }

        let wire_slice = unsafe { slice::from_raw_parts(out_ptr, out_len) };
        Ok(wire_slice.to_vec())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_host_respects_cancellation_and_reports_missing_library() {
        let manifest = PluginManifest::from_toml_str(
            r#"
id = "test.native"
name = "Mock Native"
version = "0.1.0"
runtime = "native"
entry = "nonexistent_plugin.so"

[[capabilities]]
name = "inspector.extract"
"#,
        )
        .unwrap();

        let plugin = InstalledPlugin {
            manifest,
            root_dir: std::env::temp_dir(),
            enabled: true,
        };
        let host = PluginHost::new();
        let req = PluginRequest::InvokeCapability {
            capability: "inspector.extract".into(),
            payload: serde_json::json!({}),
            context: glimpse_core::RenderContext::default(),
        };

        let cancelled = CancelToken::new();
        cancelled.cancel();
        let cancel_err = host.invoke(&plugin, &req, &cancelled).unwrap_err();
        assert!(cancel_err.to_string().contains("cancelled"));

        let missing_err = host.invoke(&plugin, &req, &CancelToken::new()).unwrap_err();
        assert!(missing_err.to_string().contains("not found"));
    }
}
