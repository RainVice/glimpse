use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, BufWriter},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::{Arc, Mutex},
    thread::JoinHandle,
};

use anyhow::{Context, Result, bail};
use glimpse_core::{ErrorSource, PreviewDocument, PreviewErrorInfo};
use glimpse_ipc::{
    IpcError, WORKER_PLUGIN_ENTER_MARKER, WORKER_PLUGIN_EXIT_MARKER, WorkerRequest, WorkerResponse,
    read_worker_response, write_worker_request,
};
use tracing::{debug, warn};

const MAX_STDERR_LINES: usize = 80;
const MAX_STDERR_LINE_CHARS: usize = 512;

/// Structured worker/plugin error returned by [`WorkerClient`] so the viewer UI can
/// render full diagnostic details and route issues to the right repository.
#[derive(Debug, Clone)]
pub struct WorkerClientError {
    pub info: Box<PreviewErrorInfo>,
}

impl std::fmt::Display for WorkerClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.info.summary)
    }
}

impl std::error::Error for WorkerClientError {}

/// Extracts a structured [`PreviewErrorInfo`] from an error returned by [`WorkerClient`].
pub fn extract_worker_error(err: &anyhow::Error) -> Option<&PreviewErrorInfo> {
    err.downcast_ref::<WorkerClientError>()
        .map(|e| e.info.as_ref())
}

#[derive(Default)]
struct WorkerStderrState {
    lines: VecDeque<String>,
    active_plugin: Option<ErrorSource>,
}

impl WorkerStderrState {
    fn reset_for_request(&mut self) {
        self.lines.clear();
        self.active_plugin = None;
    }

    fn ingest_line(&mut self, line: &str) {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if let Some(json) = trimmed.strip_prefix(WORKER_PLUGIN_ENTER_MARKER) {
            if let Ok(source) = serde_json::from_str::<ErrorSource>(json) {
                self.active_plugin = Some(source);
            }
            return;
        }
        if trimmed == WORKER_PLUGIN_EXIT_MARKER {
            self.active_plugin = None;
            return;
        }
        if trimmed.is_empty() {
            return;
        }
        let clipped: String = trimmed.chars().take(MAX_STDERR_LINE_CHARS).collect();
        if self.lines.len() >= MAX_STDERR_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(clipped);
    }

    fn snapshot(&self) -> (Option<ErrorSource>, String) {
        let joined = self.lines.iter().cloned().collect::<Vec<_>>().join("\n");
        (self.active_plugin.clone(), joined)
    }
}

struct WorkerProcess {
    child: Child,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    stderr_state: Arc<Mutex<WorkerStderrState>>,
    stderr_thread: Option<JoinHandle<()>>,
}

impl WorkerProcess {
    fn is_exited(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(Some(_)))
    }

    fn send_and_recv(&mut self, req: &WorkerRequest) -> Result<WorkerResponse, IpcError> {
        if let Ok(mut st) = self.stderr_state.lock() {
            st.reset_for_request();
        }
        write_worker_request(&mut self.stdin, req)?;
        read_worker_response(&mut self.stdout)
    }

    /// Reaps a dead/failed worker and drains its stderr pipe so crash attribution
    /// includes the exact exit status, active plugin (if any), and panic/backtrace output.
    fn collect_crash_diagnostics(mut self) -> (Option<ExitStatus>, Option<ErrorSource>, String) {
        let status = match self.child.try_wait() {
            Ok(Some(st)) => Some(st),
            _ => {
                let _ = self.child.kill();
                self.child.wait().ok()
            }
        };
        if let Some(handle) = self.stderr_thread.take() {
            let _ = handle.join();
        }
        let (active_plugin, stderr_text) = self
            .stderr_state
            .lock()
            .map(|st| st.snapshot())
            .unwrap_or_default();
        (status, active_plugin, stderr_text)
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
/// while active, captures stderr + active-plugin crash attribution markers, and
/// transparently respawns if the worker auto-exited after its idle timeout.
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
        match self.request(&req, Some(path))? {
            WorkerResponse::Document { document } => Ok(*document),
            WorkerResponse::Error { message, detail } => {
                Err(worker_response_to_error(message, detail, Some(path)))
            }
            other => bail!("unexpected worker response for decode: {other:?}"),
        }
    }

    pub fn run_action(&self, path: &Path, action_id: &str) -> Result<PreviewDocument> {
        let req = WorkerRequest::RunAction {
            path: path.to_path_buf(),
            action_id: action_id.to_string(),
        };
        match self.request(&req, Some(path))? {
            WorkerResponse::Document { document } => Ok(*document),
            WorkerResponse::Error { message, detail } => {
                Err(worker_response_to_error(message, detail, Some(path)))
            }
            other => bail!("unexpected worker response for action: {other:?}"),
        }
    }

    pub fn extract_archive_entry(&self, archive_path: &Path, entry_path: &str) -> Result<PathBuf> {
        let req = WorkerRequest::ExtractArchiveEntry {
            archive_path: archive_path.to_path_buf(),
            entry_path: entry_path.to_string(),
        };
        match self.request(&req, Some(archive_path))? {
            WorkerResponse::ExtractedFile { temp_path } => Ok(temp_path),
            WorkerResponse::Error { message, detail } => Err(worker_response_to_error(
                message,
                detail,
                Some(archive_path),
            )),
            other => bail!("unexpected worker response for archive extraction: {other:?}"),
        }
    }

    pub fn format_source(
        &self,
        content: &str,
        language_hint: Option<&str>,
        file_name: &str,
    ) -> Result<(String, Option<Vec<Vec<glimpse_core::StyledSpan>>>)> {
        let req = WorkerRequest::FormatSource {
            content: content.to_string(),
            language_hint: language_hint.map(str::to_string),
            file_name: file_name.to_string(),
        };
        match self.request(&req, None)? {
            WorkerResponse::FormattedSource {
                content,
                highlighted_lines,
            } => Ok((content, highlighted_lines)),
            WorkerResponse::Error { message, detail } => {
                Err(worker_response_to_error(message, detail, None))
            }
            other => bail!("unexpected worker response for format_source: {other:?}"),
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

    fn request(&self, req: &WorkerRequest, target_path: Option<&Path>) -> Result<WorkerResponse> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());

        for attempt in 0..2 {
            let had_existing = guard.is_some();
            if let Some(proc) = guard.as_mut()
                && proc.is_exited()
            {
                *guard = None;
            }

            if guard.is_none() {
                *guard = Some(spawn_worker_process(self.idle_secs).map_err(|err| {
                    let mut info = PreviewErrorInfo::core(
                        "glimpse-worker",
                        err.to_string(),
                        format!("{err:#}"),
                    );
                    if let Some(p) = target_path {
                        info = info.with_path(p);
                    }
                    anyhow::Error::new(WorkerClientError {
                        info: Box::new(info),
                    })
                })?);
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
                    let dead = guard.take();
                    let info = build_worker_crash_error(&err, dead, target_path);
                    return Err(WorkerClientError {
                        info: Box::new(info),
                    }
                    .into());
                }
            }
        }

        let mut info = PreviewErrorInfo::core(
            "glimpse-worker",
            "glimpse-worker request failed after respawn retry",
            "Worker subprocess failed twice consecutively.",
        );
        if let Some(p) = target_path {
            info = info.with_path(p);
        }
        Err(WorkerClientError {
            info: Box::new(info),
        }
        .into())
    }
}

fn worker_response_to_error(
    message: String,
    detail: Option<Box<PreviewErrorInfo>>,
    target_path: Option<&Path>,
) -> anyhow::Error {
    let mut info = match detail {
        Some(d) => *d,
        None => PreviewErrorInfo::core("glimpse-worker", message.clone(), message),
    };
    if info.target_path.is_none()
        && let Some(path) = target_path
    {
        info = info.with_path(path);
    }
    WorkerClientError {
        info: Box::new(info),
    }
    .into()
}

fn build_worker_crash_error(
    ipc_err: &IpcError,
    dead_worker: Option<WorkerProcess>,
    target_path: Option<&Path>,
) -> PreviewErrorInfo {
    let (status, active_plugin, stderr_text) = dead_worker
        .map(WorkerProcess::collect_crash_diagnostics)
        .unwrap_or((None, None, String::new()));

    let status_desc = status
        .map(|s| format!("{s}"))
        .unwrap_or_else(|| "unknown exit status".to_string());

    let mut details = format!("IPC error: {ipc_err}\nWorker exit: {status_desc}");
    if !stderr_text.is_empty() {
        details.push_str("\n\nWorker stderr:\n");
        details.push_str(&stderr_text);
    }

    let mut info = if let Some(source) = active_plugin {
        let summary = match &source {
            ErrorSource::Plugin { name, id, .. } => {
                format!("Plugin `{name}` ({id}) crashed the preview worker ({status_desc})")
            }
            ErrorSource::Core { component } => {
                format!("{component} terminated unexpectedly ({status_desc})")
            }
        };
        let mut err = PreviewErrorInfo::core("glimpse-worker", summary, details);
        err.source = source;
        err
    } else {
        PreviewErrorInfo::core(
            "glimpse-worker",
            format!("Preview worker exited unexpectedly ({status_desc}): {ipc_err}"),
            details,
        )
    };

    if let Some(path) = target_path {
        info = info.with_path(path);
    }
    info
}

fn spawn_worker_process(idle_secs: u64) -> Result<WorkerProcess> {
    let bin = glimpse_core::resolve_sibling_binary("glimpse-worker");
    debug!(worker = %bin.display(), idle_secs, "spawning disposable glimpse-worker");

    let mut cmd = Command::new(&bin);
    cmd.args(["--idle-secs", &idle_secs.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    glimpse_core::configure_no_window(&mut cmd);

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
    let stderr = child.stderr.take();

    let stderr_state = Arc::new(Mutex::new(WorkerStderrState::default()));
    let stderr_thread = stderr.and_then(|pipe| {
        let state = Arc::clone(&stderr_state);
        std::thread::Builder::new()
            .name("glimpse-worker-stderr".to_string())
            .spawn(move || {
                let mut reader = BufReader::new(pipe);
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            if let Ok(mut st) = state.lock() {
                                st.ingest_line(&line);
                            }
                        }
                    }
                }
            })
            .ok()
    });

    Ok(WorkerProcess {
        child,
        stdin: BufWriter::with_capacity(64 * 1024, stdin),
        stdout: BufReader::with_capacity(256 * 1024, stdout),
        stderr_state,
        stderr_thread,
    })
}
