use std::{
    collections::HashMap,
    ffi::c_void,
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Command, Stdio},
    slice,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use glimpse_core::{CancelToken, PluginManifest, PluginRuntime, configure_no_window};
use glimpse_plugin_sdk::{
    GLIMPSE_NATIVE_ABI_VERSION, HostVTable, PluginRequest, PluginResponse, decode_native_response,
};
use libloading::{Library, Symbol};
use wasmi::{Config, Engine, Linker, Module, Store};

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

const DEFAULT_PLUGIN_TIMEOUT: Duration = Duration::from_secs(5);
const DEFAULT_WASM_FUEL: u64 = 20_000_000;
const MAX_WASM_RESPONSE_BYTES: usize = 8 * 1024 * 1024;
const MAX_SUBPROCESS_STDERR_BYTES: u64 = 4096;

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

struct LoadedWasmModule {
    engine: Engine,
    module: Module,
}

impl std::fmt::Debug for LoadedWasmModule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LoadedWasmModule").finish_non_exhaustive()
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

/// Executes installed Glimpse v2 plugins lazily on demand via:
/// - Native dynamic libraries (`.dll` / `.dylib` / `.so`, C-ABI v2 with `HostVTable`)
/// - Sandboxed WebAssembly (`wasmi`, compiled module cached)
/// - Out-of-process JSON-RPC subprocesses
#[derive(Clone)]
pub struct PluginHost {
    timeout: Duration,
    wasm_fuel: u64,
    native_cache: Arc<Mutex<HashMap<PathBuf, Arc<LoadedNativeLibrary>>>>,
    wasm_cache: Arc<Mutex<HashMap<PathBuf, Arc<LoadedWasmModule>>>>,
    lifecycle_hook: Option<PluginLifecycleHook>,
}

impl std::fmt::Debug for PluginHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginHost")
            .field("timeout", &self.timeout)
            .field("wasm_fuel", &self.wasm_fuel)
            .finish_non_exhaustive()
    }
}

impl Default for PluginHost {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_PLUGIN_TIMEOUT,
            wasm_fuel: DEFAULT_WASM_FUEL,
            native_cache: Arc::new(Mutex::new(HashMap::new())),
            wasm_cache: Arc::new(Mutex::new(HashMap::new())),
            lifecycle_hook: None,
        }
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
        if cancel.is_cancelled() {
            bail!("plugin invocation cancelled");
        }
        let _active_guard =
            PluginInvocationGuard::enter(self.lifecycle_hook.as_ref(), &plugin.manifest);
        match plugin.manifest.runtime {
            PluginRuntime::Native => self.run_native(plugin, request, bus, cancel),
            PluginRuntime::Subprocess => self.run_subprocess(plugin, request, cancel),
            PluginRuntime::Wasm => self.run_wasm(plugin, request, cancel),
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

    fn run_native(
        &self,
        plugin: &InstalledPlugin,
        request: &PluginRequest,
        bus: Option<&CapabilityBusCallbacks<'_>>,
        cancel: &CancelToken,
    ) -> Result<PluginResponse> {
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
        decode_native_response(wire_slice)
            .map_err(|msg| anyhow::anyhow!("native plugin `{}`: {msg}", plugin.manifest.id))
    }

    fn run_subprocess(
        &self,
        plugin: &InstalledPlugin,
        request: &PluginRequest,
        cancel: &CancelToken,
    ) -> Result<PluginResponse> {
        let entry = plugin.entry_path();
        if !entry.is_file() {
            bail!(
                "subprocess plugin entry not found: {}",
                entry.to_string_lossy()
            );
        }

        let mut cmd = Command::new(&entry);
        cmd.current_dir(&plugin.root_dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        configure_no_window(&mut cmd);

        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn plugin: {}", entry.display()))?;

        if let Some(mut stdin) = child.stdin.take() {
            let mut payload = serde_json::to_vec(request)?;
            payload.push(b'\n');
            stdin.write_all(&payload)?;
            stdin.flush()?;
        }

        let stderr_handle = child.stderr.take().map(|mut stderr| {
            std::thread::spawn(move || {
                let mut sample = Vec::new();
                let _ = (&mut stderr)
                    .take(MAX_SUBPROCESS_STDERR_BYTES)
                    .read_to_end(&mut sample);
                let _ = io::copy(&mut stderr, &mut io::sink());
                String::from_utf8_lossy(&sample).trim().to_string()
            })
        });

        let stdout = child
            .stdout
            .take()
            .context("plugin child process missing stdout")?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let res = reader.read_line(&mut line).map(|_| line);
            let _ = tx.send(res);
        });

        let deadline = Instant::now() + self.timeout;
        loop {
            if cancel.is_cancelled() {
                let _ = child.kill();
                let _ = child.wait();
                bail!("subprocess plugin cancelled");
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                bail!(
                    "subprocess plugin `{}` timed out after {:?}",
                    plugin.manifest.id,
                    self.timeout
                );
            }
            match rx.recv_timeout(Duration::from_millis(25)) {
                Ok(Ok(line)) => {
                    let _ = child.wait();
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        let stderr_note = stderr_handle
                            .and_then(|h| h.join().ok())
                            .filter(|s| !s.is_empty());
                        if let Some(note) = stderr_note {
                            bail!(
                                "plugin `{}` returned empty response (stderr: {note})",
                                plugin.manifest.id
                            );
                        }
                        bail!("plugin `{}` returned empty response", plugin.manifest.id);
                    }
                    let resp: PluginResponse =
                        serde_json::from_str(trimmed).with_context(|| {
                            format!("invalid JSON response from plugin `{}`", plugin.manifest.id)
                        })?;
                    return Ok(resp);
                }
                Ok(Err(io_err)) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(io_err.into());
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    let _ = child.wait();
                    bail!(
                        "plugin `{}` closed stdout without responding",
                        plugin.manifest.id
                    );
                }
            }
        }
    }

    fn load_wasm_module(&self, entry: &PathBuf) -> Result<Arc<LoadedWasmModule>> {
        if let Ok(guard) = self.wasm_cache.lock()
            && let Some(cached) = guard.get(entry)
        {
            return Ok(cached.clone());
        }

        let wasm_bytes = fs::read(entry)
            .with_context(|| format!("failed to read WASM plugin: {}", entry.display()))?;
        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, &wasm_bytes)?;
        let loaded = Arc::new(LoadedWasmModule { engine, module });

        if let Ok(mut guard) = self.wasm_cache.lock() {
            guard.insert(entry.clone(), loaded.clone());
        }
        Ok(loaded)
    }

    fn run_wasm(
        &self,
        plugin: &InstalledPlugin,
        request: &PluginRequest,
        cancel: &CancelToken,
    ) -> Result<PluginResponse> {
        let entry = plugin.entry_path();
        let compiled = self.load_wasm_module(&entry)?;
        self.execute_compiled_wasm(&compiled.engine, &compiled.module, request, cancel)
    }

    pub fn execute_wasm_bytes(
        &self,
        wasm_bytes: &[u8],
        request: &PluginRequest,
        cancel: &CancelToken,
    ) -> Result<PluginResponse> {
        if cancel.is_cancelled() {
            bail!("wasm plugin cancelled");
        }
        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, wasm_bytes)?;
        self.execute_compiled_wasm(&engine, &module, request, cancel)
    }

    fn execute_compiled_wasm(
        &self,
        engine: &Engine,
        module: &Module,
        request: &PluginRequest,
        cancel: &CancelToken,
    ) -> Result<PluginResponse> {
        if cancel.is_cancelled() {
            bail!("wasm plugin cancelled");
        }

        let mut store = Store::new(engine, ());
        store.set_fuel(self.wasm_fuel)?;

        let linker = <Linker<()>>::new(engine);
        let instance = linker.instantiate(&mut store, module)?.start(&mut store)?;

        let memory = instance
            .get_memory(&store, "memory")
            .context("WASM plugin missing required `memory` export")?;
        let alloc = instance
            .get_typed_func::<i32, i32>(&store, "glimpse_alloc")
            .context("WASM plugin missing required `glimpse_alloc(i32) -> i32` export")?;
        let handle = instance
            .get_typed_func::<(i32, i32), i64>(&store, "glimpse_handle")
            .context("WASM plugin missing required `glimpse_handle(i32, i32) -> i64` export")?;

        let req_bytes = serde_json::to_vec(request)?;
        let req_len = i32::try_from(req_bytes.len()).context("request too large for WASM")?;
        let req_ptr = alloc.call(&mut store, req_len)?;
        if req_ptr < 0 {
            bail!("WASM plugin allocation failed");
        }

        memory.write(&mut store, req_ptr as usize, &req_bytes)?;
        let packed = handle.call(&mut store, (req_ptr, req_len))? as u64;
        let resp_ptr = (packed >> 32) as usize;
        let resp_len = (packed & 0xFFFF_FFFF) as usize;

        if resp_len == 0 || resp_len > MAX_WASM_RESPONSE_BYTES {
            bail!("WASM plugin returned invalid response length: {resp_len}");
        }

        let mut resp_bytes = vec![0u8; resp_len];
        memory.read(&store, resp_ptr, &mut resp_bytes)?;
        let response: PluginResponse = serde_json::from_slice(&resp_bytes)
            .context("WASM plugin returned malformed PluginResponse JSON")?;
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_minimal_test_wasm(response_json: &[u8]) -> Vec<u8> {
        fn push_uleb(out: &mut Vec<u8>, mut val: u32) {
            loop {
                let mut byte = (val & 0x7F) as u8;
                val >>= 7;
                if val != 0 {
                    byte |= 0x80;
                }
                out.push(byte);
                if val == 0 {
                    break;
                }
            }
        }
        fn push_sleb64(out: &mut Vec<u8>, mut val: i64) {
            loop {
                let mut byte = (val & 0x7F) as u8;
                val >>= 7;
                let done = (val == 0 && (byte & 0x40) == 0) || (val == -1 && (byte & 0x40) != 0);
                if !done {
                    byte |= 0x80;
                }
                out.push(byte);
                if done {
                    break;
                }
            }
        }
        fn push_section(wasm: &mut Vec<u8>, id: u8, payload: &[u8]) {
            wasm.push(id);
            push_uleb(wasm, payload.len() as u32);
            wasm.extend_from_slice(payload);
        }

        let resp_offset: u32 = 1024;
        let resp_len: u32 = response_json.len() as u32;
        let packed: i64 = (((resp_offset as u64) << 32) | (resp_len as u64)) as i64;

        let mut wasm = vec![0x00, b'a', b's', b'm', 0x01, 0x00, 0x00, 0x00];
        push_section(
            &mut wasm,
            1,
            &[2, 0x60, 1, 0x7F, 1, 0x7F, 0x60, 2, 0x7F, 0x7F, 1, 0x7E],
        );
        push_section(&mut wasm, 3, &[2, 0, 1]);
        push_section(&mut wasm, 5, &[1, 0x00, 1]);

        let mut exp_sec = vec![3];
        for (name, kind, idx) in [
            ("memory", 0x02u8, 0u32),
            ("glimpse_alloc", 0x00u8, 0u32),
            ("glimpse_handle", 0x00u8, 1u32),
        ] {
            push_uleb(&mut exp_sec, name.len() as u32);
            exp_sec.extend_from_slice(name.as_bytes());
            exp_sec.push(kind);
            push_uleb(&mut exp_sec, idx);
        }
        push_section(&mut wasm, 7, &exp_sec);

        let f0_body = vec![0, 0x41, 0x00, 0x0B];
        let mut f1_body = vec![0, 0x42];
        push_sleb64(&mut f1_body, packed);
        f1_body.push(0x0B);

        let mut code_sec = vec![2];
        push_uleb(&mut code_sec, f0_body.len() as u32);
        code_sec.extend_from_slice(&f0_body);
        push_uleb(&mut code_sec, f1_body.len() as u32);
        code_sec.extend_from_slice(&f1_body);
        push_section(&mut wasm, 10, &code_sec);

        let mut data_sec = vec![1, 0x00, 0x41];
        push_uleb(&mut data_sec, resp_offset);
        data_sec.push(0x0B);
        push_uleb(&mut data_sec, resp_len);
        data_sec.extend_from_slice(response_json);
        push_section(&mut wasm, 11, &data_sec);
        wasm
    }

    #[test]
    fn executes_sandboxed_wasm_plugin_end_to_end() {
        let json = br#"{"status":"capability","payload":{"engine":"wasmi"}}"#;
        let wasm = build_minimal_test_wasm(json);

        let host = PluginHost::new();
        let req = PluginRequest::InvokeCapability {
            capability: "demo.cap".into(),
            payload: serde_json::json!({}),
            context: glimpse_core::RenderContext::default(),
        };
        let resp = host
            .execute_wasm_bytes(&wasm, &req, &CancelToken::new())
            .unwrap();

        match resp {
            PluginResponse::Capability { payload } => {
                assert_eq!(payload["engine"], "wasmi");
            }
            other => panic!("expected Capability response, got {other:?}"),
        }
    }

    #[test]
    fn executes_subprocess_json_rpc_plugin_and_respects_cancellation() {
        let dir = std::env::temp_dir().join(format!("glimpse-subproc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        #[cfg(target_os = "windows")]
        let entry_name = "mock-plugin.cmd";
        #[cfg(not(target_os = "windows"))]
        let entry_name = "mock-plugin.sh";

        let script_path = dir.join(entry_name);
        #[cfg(target_os = "windows")]
        fs::write(
            &script_path,
            "@echo off\r\nset /p line=\r\necho {\"status\":\"capability\",\"payload\":{\"runtime\":\"subprocess\"}}\r\n",
        )
        .unwrap();

        #[cfg(not(target_os = "windows"))]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::write(
                &script_path,
                "#!/bin/sh\nread -r _line\nprintf '%s\\n' '{\"status\":\"capability\",\"payload\":{\"runtime\":\"subprocess\"}}'\n",
            )
            .unwrap();
            let mut perms = fs::metadata(&script_path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&script_path, perms).unwrap();
        }

        let manifest = PluginManifest::from_toml_str(&format!(
            r#"
id = "test.subproc"
name = "Mock Subprocess"
version = "0.1.0"
runtime = "subprocess"
entry = "{entry_name}"

[[capabilities]]
name = "inspector.extract"
"#
        ))
        .unwrap();

        let plugin = InstalledPlugin {
            manifest,
            root_dir: dir.clone(),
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
        assert!(host.invoke(&plugin, &req, &cancelled).is_err());

        let resp = host.invoke(&plugin, &req, &CancelToken::new()).unwrap();
        match resp {
            PluginResponse::Capability { payload } => {
                assert_eq!(payload["runtime"], "subprocess");
            }
            other => panic!("expected Capability response, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
