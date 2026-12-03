use std::{
    io::{BufReader, BufWriter},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, Stdio},
    sync::Mutex,
};

use anyhow::{Context, Result, bail};
use glimpse_core::PreviewDocument;
use glimpse_ipc::{
    IpcError, WorkerRequest, WorkerResponse, read_worker_response, write_worker_request,
};
use tracing::{debug, warn};

struct WorkerProcess {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
}

impl WorkerProcess {
    fn is_exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    fn send_and_recv(&mut self, req: &WorkerRequest) -> Result<WorkerResponse, IpcError> {
        write_worker_request(&mut self.stdin, req)?;
        read_worker_response(&mut self.stdout)
    }
}

impl Drop for WorkerProcess {
    fn drop(&mut self) {
        if !self.is_exited() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

/// Thread-safe client for a disposable out-of-process `glimpse-worker` subprocess.
///
/// Spawns the worker lazily on first decode, keeps a persistent binary-framed pipe
/// while active, and transparently respawns if the worker auto-exited after its idle
/// timeout (100% OS memory reclaim for plugin DLLs, `two-face`, PDF/image/archive heaps).
pub struct WorkerClient {
    idle_secs: u64,
    state: Mutex<Option<WorkerProcess>>,
}

impl WorkerClient {
    pub fn new(idle_secs: u64) -> Self {
        Self {
            idle_secs: idle_secs.max(1),
            state: Mutex::new(None),
        }
    }

    pub fn decode(&self, path: &Path, max_redirects: u8) -> Result<PreviewDocument> {
        let req = WorkerRequest::Decode {
            path: path.to_path_buf(),
            max_redirects,
        };
        match self.request(&req)? {
            WorkerResponse::Document { document } => Ok(*document),
            WorkerResponse::Error { message } => bail!("{message}"),
            other => bail!("unexpected worker response for decode: {other:?}"),
        }
    }

    pub fn run_action(&self, path: &Path, action_id: &str) -> Result<PreviewDocument> {
        let req = WorkerRequest::RunAction {
            path: path.to_path_buf(),
            action_id: action_id.to_string(),
        };
        match self.request(&req)? {
            WorkerResponse::Document { document } => Ok(*document),
            WorkerResponse::Error { message } => bail!("{message}"),
            other => bail!("unexpected worker response for action: {other:?}"),
        }
    }

    pub fn extract_archive_entry(&self, archive_path: &Path, entry_path: &str) -> Result<PathBuf> {
        let req = WorkerRequest::ExtractArchiveEntry {
            archive_path: archive_path.to_path_buf(),
            entry_path: entry_path.to_string(),
        };
        match self.request(&req)? {
            WorkerResponse::ExtractedFile { temp_path } => Ok(temp_path),
            WorkerResponse::Error { message } => bail!("{message}"),
            other => bail!("unexpected worker response for archive extraction: {other:?}"),
        }
    }

    /// Reloads plugin manifests if a worker process is currently alive (a fresh worker
    /// spawned later automatically scans the latest bundled + user plugin directories).
    pub fn reload_plugins(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(proc) = guard.as_mut() else {
            return;
        };
        if proc.is_exited() {
            *guard = None;
            return;
        }
        if let Err(err) = proc.send_and_recv(&WorkerRequest::ReloadPlugins) {
            warn!(error = %err, "worker reload_plugins failed; recycling worker");
            *guard = None;
        }
    }

    /// Gracefully stops any running worker subprocess and reaps its exit status.
    pub fn shutdown(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(mut proc) = guard.take() {
            if !proc.is_exited() {
                let _ = proc.send_and_recv(&WorkerRequest::Shutdown);
            }
            drop(proc);
        }
    }

    fn request(&self, req: &WorkerRequest) -> Result<WorkerResponse> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());

        for attempt in 0..2 {
            let had_existing = guard.is_some();
            if let Some(proc) = guard.as_mut()
                && proc.is_exited()
            {
                *guard = None;
            }

            if guard.is_none() {
                *guard = Some(spawn_worker_process(self.idle_secs)?);
            }

            let proc = guard.as_mut().expect("worker just spawned");
            match proc.send_and_recv(req) {
                Ok(resp) => return Ok(resp),
                Err(IpcError::Io(err)) if attempt == 0 && had_existing => {
                    // Worker likely self-exited right at its idle boundary; respawn cleanly once.
                    debug!(error = %err, "retrying request on freshly respawned glimpse-worker");
                    *guard = None;
                }
                Err(err) => {
                    *guard = None;
                    return Err(err.into());
                }
            }
        }

        bail!("glimpse-worker request failed after respawn retry")
    }
}

fn spawn_worker_process(idle_secs: u64) -> Result<WorkerProcess> {
    let bin = resolve_worker_binary();
    debug!(worker = %bin.display(), idle_secs, "spawning disposable glimpse-worker");

    let mut cmd = Command::new(&bin);
    cmd.args(["--idle-secs", &idle_secs.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());

    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to spawn glimpse-worker binary: {}", bin.display()))?;

    let stdin = child
        .stdin
        .take()
        .context("glimpse-worker stdin pipe missing")?;
    let stdout = child
        .stdout
        .take()
        .context("glimpse-worker stdout pipe missing")?;

    Ok(WorkerProcess {
        child,
        stdin: BufWriter::with_capacity(64 * 1024, stdin),
        stdout: BufReader::with_capacity(256 * 1024, stdout),
    })
}

/// Locates `glimpse-worker` next to `glimpse-viewer`:
/// 1. `<exe_dir>/glimpse-worker(.exe)` (Windows `bin/`, macOS `Contents/MacOS/`, Cargo `target/`)
/// 2. `<exe_dir>/bin/glimpse-worker(.exe)`
/// 3. `PATH` fallback
fn resolve_worker_binary() -> PathBuf {
    let name = if cfg!(target_os = "windows") {
        "glimpse-worker.exe"
    } else {
        "glimpse-worker"
    };

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(name);
        if sibling.is_file() {
            return sibling;
        }
        let in_bin = dir.join("bin").join(name);
        if in_bin.is_file() {
            return in_bin;
        }
    }

    PathBuf::from(name)
}
