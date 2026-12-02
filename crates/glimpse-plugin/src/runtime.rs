use std::{
    fs,
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use glimpse_core::{CancelToken, PluginRuntime};
use glimpse_plugin_sdk::{PluginRequest, PluginResponse};
use wasmi::{Config, Engine, Linker, Module, Store};

use crate::InstalledPlugin;

/// Maximum wall-clock runtime allowed for a single plugin invocation.
const DEFAULT_PLUGIN_TIMEOUT: Duration = Duration::from_secs(5);
/// Deterministic instruction budget for sandboxed WASM plugin execution.
const DEFAULT_WASM_FUEL: u64 = 20_000_000;
/// Maximum response bytes accepted from a WASM plugin.
const MAX_WASM_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Executes installed Glimpse plugins lazily on demand via either the
/// sandboxed WASM runtime (`wasmi`) or the isolated Subprocess JSON-RPC runtime.
#[derive(Debug, Clone)]
pub struct PluginHost {
    timeout: Duration,
    wasm_fuel: u64,
}

impl Default for PluginHost {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_PLUGIN_TIMEOUT,
            wasm_fuel: DEFAULT_WASM_FUEL,
        }
    }
}

impl PluginHost {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn invoke(
        &self,
        plugin: &InstalledPlugin,
        request: &PluginRequest,
        cancel: &CancelToken,
    ) -> Result<PluginResponse> {
        if cancel.is_cancelled() {
            bail!("plugin invocation cancelled");
        }
        match plugin.manifest.runtime {
            PluginRuntime::Subprocess => self.run_subprocess(plugin, request, cancel),
            PluginRuntime::Wasm => self.run_wasm(plugin, request, cancel),
        }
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

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("failed to spawn plugin: {}", entry.display()))?;

        // Send single-line JSON request and close stdin to signal EOF.
        if let Some(mut stdin) = child.stdin.take() {
            let mut payload = serde_json::to_vec(request)?;
            payload.push(b'\n');
            stdin.write_all(&payload)?;
            stdin.flush()?;
        }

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

    /// Executes a sandboxed Glimpse WASM plugin (ABI v1):
    ///
    /// Required WASM exports:
    /// - `memory`: linear WebAssembly memory
    /// - `glimpse_alloc(len: i32) -> i32`: allocates `len` bytes in guest memory
    /// - `glimpse_handle(req_ptr: i32, req_len: i32) -> i64`: processes the UTF-8
    ///   JSON `PluginRequest` and returns packed `(resp_ptr << 32) | resp_len`.
    fn run_wasm(
        &self,
        plugin: &InstalledPlugin,
        request: &PluginRequest,
        cancel: &CancelToken,
    ) -> Result<PluginResponse> {
        let entry = plugin.entry_path();
        let wasm_bytes = fs::read(&entry)
            .with_context(|| format!("failed to read WASM plugin: {}", entry.display()))?;
        self.execute_wasm_bytes(&wasm_bytes, request, cancel)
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

        let mut store = Store::new(&engine, ());
        store.set_fuel(self.wasm_fuel)?;

        let linker = <Linker<()>>::new(&engine);
        let instance = linker.instantiate(&mut store, &module)?.start(&mut store)?;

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
    use std::path::PathBuf;

    /// Builds a minimal valid WebAssembly binary implementing Glimpse WASM ABI v1
    /// (`memory`, `glimpse_alloc`, `glimpse_handle`) returning a static JSON `Properties` response.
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

        // Type section (id=1): 2 func types: (i32)->i32, (i32,i32)->i64
        let type_sec = vec![
            2, 0x60, 1, 0x7F, 1, 0x7F, // type 0: (i32) -> i32
            0x60, 2, 0x7F, 0x7F, 1, 0x7E, // type 1: (i32, i32) -> i64
        ];
        push_section(&mut wasm, 1, &type_sec);

        // Function section (id=3): func 0 -> type 0, func 1 -> type 1
        push_section(&mut wasm, 3, &[2, 0, 1]);

        // Memory section (id=5): 1 memory, min 1 page
        push_section(&mut wasm, 5, &[1, 0x00, 1]);

        // Export section (id=7): memory, glimpse_alloc, glimpse_handle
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

        // Code section (id=10)
        // func 0 (glimpse_alloc): return constant offset 0
        let f0_body = vec![0, 0x41, 0x00, 0x0B];
        // func 1 (glimpse_handle): return packed i64.const
        let mut f1_body = vec![0, 0x42];
        push_sleb64(&mut f1_body, packed);
        f1_body.push(0x0B);

        let mut code_sec = vec![2];
        push_uleb(&mut code_sec, f0_body.len() as u32);
        code_sec.extend_from_slice(&f0_body);
        push_uleb(&mut code_sec, f1_body.len() as u32);
        code_sec.extend_from_slice(&f1_body);
        push_section(&mut wasm, 10, &code_sec);

        // Data section (id=11): active segment at offset 1024 with response_json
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
        let json = br#"{"status":"properties","properties":[{"label":"Engine","value":"wasmi"}]}"#;
        let wasm = build_minimal_test_wasm(json);

        let host = PluginHost::new();
        let req = PluginRequest::InspectProperties {
            protocol_version: glimpse_plugin_sdk::PLUGIN_PROTOCOL_VERSION,
            path: PathBuf::from("sample.bin"),
        };
        let resp = host
            .execute_wasm_bytes(&wasm, &req, &CancelToken::new())
            .unwrap();

        match resp {
            PluginResponse::Properties { properties } => {
                assert_eq!(properties.len(), 1);
                assert_eq!(properties[0].label, "Engine");
                assert_eq!(properties[0].value, "wasmi");
            }
            other => panic!("expected Properties response, got {other:?}"),
        }
    }

    #[test]
    fn executes_subprocess_json_rpc_plugin_and_respects_cancellation() {
        use glimpse_core::PluginManifest;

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
            "@echo off\r\nset /p line=\r\necho {\"status\":\"properties\",\"properties\":[{\"label\":\"Runtime\",\"value\":\"subprocess\"}]}\r\n",
        )
        .unwrap();

        #[cfg(not(target_os = "windows"))]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::write(
                &script_path,
                "#!/bin/sh\nread -r _line\nprintf '%s\\n' '{\"status\":\"properties\",\"properties\":[{\"label\":\"Runtime\",\"value\":\"subprocess\"}]}'\n",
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
kind = "inspector"
runtime = "subprocess"
entry = "{entry_name}"
"#
        ))
        .unwrap();

        let plugin = InstalledPlugin {
            manifest,
            root_dir: dir.clone(),
            enabled: true,
        };
        let host = PluginHost::new();
        let req = PluginRequest::InspectProperties {
            protocol_version: glimpse_plugin_sdk::PLUGIN_PROTOCOL_VERSION,
            path: PathBuf::from("demo.txt"),
        };

        // Cancelled token must short-circuit immediately.
        let cancelled = CancelToken::new();
        cancelled.cancel();
        assert!(host.invoke(&plugin, &req, &cancelled).is_err());

        // Active invocation must exchange JSON-RPC line cleanly.
        let resp = host.invoke(&plugin, &req, &CancelToken::new()).unwrap();
        match resp {
            PluginResponse::Properties { properties } => {
                assert_eq!(properties.len(), 1);
                assert_eq!(properties[0].label, "Runtime");
                assert_eq!(properties[0].value, "subprocess");
            }
            other => panic!("expected Properties response, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
