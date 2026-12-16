use std::{
    collections::VecDeque,
    io::{BufRead, BufReader, BufWriter},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, ChildStdout, Command, ExitStatus, Stdio},
    sync::{
        Arc, Condvar, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use glimpse_core::{
    CancelToken, ErrorSource, FileProbe, HighlightRequest, HighlightResponse, HostEffect,
    PluginView, PreviewErrorInfo, RenderContext, build_hex_fallback_view, cap,
};
use glimpse_ipc::{
    IpcError, WORKER_PLUGIN_ENTER_MARKER, WORKER_PLUGIN_EXIT_MARKER, WorkerRequest, WorkerResponse,
    read_worker_response, write_worker_request,
};
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_plugin::PluginRegistry;
use tracing::{debug, info, warn};

const MAX_STDERR_LINES: usize = 80;
const MAX_STDERR_LINE_CHARS: usize = 512;
/// Maximum time a newer preview request waits for an older in-flight worker request to finish
/// cooperative cancellation before hard-replacing the disposable worker subprocess.
const COOPERATIVE_CANCEL_GRACE: Duration = Duration::from_millis(160);

/// Outcome of dispatching an interactive event to a plugin via `glimpse-worker`.
#[derive(Debug)]
pub enum WorkerDispatchResult {
    View(Box<PluginView>),
    Effects {
        effects: Vec<HostEffect>,
        session_state: Option<String>,
    },
}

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

/// Parameters for dispatching an interactive UI event to a plugin inside `glimpse-worker`.
pub struct WorkerDispatchRequest<'a> {
    pub plugin_id: &'a str,
    pub path: &'a Path,
    pub session_state: Option<&'a str>,
    pub event_id: &'a str,
    pub payload: Option<&'a str>,
    pub context: &'a RenderContext,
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
    child: Mutex<Child>,
    stdin: Mutex<BufWriter<ChildStdin>>,
    stdout: Mutex<BufReader<ChildStdout>>,
    stderr_state: Arc<Mutex<WorkerStderrState>>,
    stderr_thread: Mutex<Option<JoinHandle<()>>>,
    busy: Mutex<bool>,
    last_active: Mutex<Instant>,
    idle_cv: Condvar,
}

impl WorkerProcess {
    fn pid(&self) -> Option<u32> {
        self.child.lock().ok().map(|c| c.id())
    }

    fn is_exited(&self) -> bool {
        self.child
            .lock()
            .ok()
            .is_some_and(|mut c| matches!(c.try_wait(), Ok(Some(_))))
    }

    fn is_busy(&self) -> bool {
        *self.busy.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn touch_active(&self) {
        *self.last_active.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    fn idle_elapsed(&self) -> Duration {
        self.last_active
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .elapsed()
    }

    /// Sends a fire-and-forget cooperative cancel frame (<5µs) without blocking on stdout.
    fn send_cancel(&self) {
        if let Ok(mut stdin) = self.stdin.lock() {
            let _ = write_worker_request(&mut *stdin, &WorkerRequest::Cancel);
        }
    }

    /// Waits up to `timeout` for an in-flight request on this worker to return cleanly.
    fn wait_idle_timeout(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        while *busy {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return false;
            }
            let (next_busy, res) = self
                .idle_cv
                .wait_timeout(busy, rem)
                .unwrap_or_else(|e| e.into_inner());
            busy = next_busy;
            if res.timed_out() && *busy {
                return false;
            }
        }
        true
    }

    /// Terminates the underlying worker process immediately to unblock any stuck native decode.
    fn force_kill(&self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn send_and_recv(&self, req: &WorkerRequest) -> Result<WorkerResponse, IpcError> {
        // Hold `stdout` for the duration of the 1-to-1 request/response exchange on this worker,
        // while `stdin` is locked only for the brief write so `send_cancel()` never blocks.
        let mut stdout = self.stdout.lock().unwrap_or_else(|e| e.into_inner());
        {
            let mut busy = self.busy.lock().unwrap_or_else(|e| e.into_inner());
            *busy = true;
        }
        struct BusyGuard<'a> {
            busy: &'a Mutex<bool>,
            last_active: &'a Mutex<Instant>,
            cv: &'a Condvar,
        }
        impl Drop for BusyGuard<'_> {
            fn drop(&mut self) {
                *self.last_active.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                let mut b = self.busy.lock().unwrap_or_else(|e| e.into_inner());
                *b = false;
                self.cv.notify_all();
            }
        }
        let _guard = BusyGuard {
            busy: &self.busy,
            last_active: &self.last_active,
            cv: &self.idle_cv,
        };

        if let Ok(mut st) = self.stderr_state.lock() {
            st.reset_for_request();
        }
        {
            let mut stdin = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
            write_worker_request(&mut *stdin, req)?;
        }
        read_worker_response(&mut *stdout)
    }

    /// Reaps a dead/failed worker and drains its stderr pipe so crash attribution
    /// includes the exact exit status, active plugin (if any), and panic/backtrace output.
    fn collect_crash_diagnostics(&self) -> (Option<ExitStatus>, Option<ErrorSource>, String) {
        let status = self
            .child
            .lock()
            .ok()
            .and_then(|mut child| match child.try_wait() {
                Ok(Some(st)) => Some(st),
                _ => {
                    let _ = child.kill();
                    child.wait().ok()
                }
            });
        if let Some(handle) = self.stderr_thread.lock().ok().and_then(|mut g| g.take()) {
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
        if let Ok(mut child) = self.child.lock() {
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.kill();
            }
            let _ = child.wait();
        }
    }
}

/// Thread-safe hybrid preview client routing requests across two tiers:
/// 1. **Tier 1 (In-Process Built-in)**: Zero-IPC, zero-worker-spawn handling via `glimpse-builtin`
///    for everyday formats (~90% of daily previews) and the built-in 30-language syntax lexer.
/// 2. **Tier 2 (External Plugin Worker)**: Disposable `Glimpse --worker` subprocess for installed
///    specialized plugins (which ALWAYS take priority over built-ins when matching a file or
///    capability).
///
/// When zero external plugins are installed, `Glimpse --worker` is NEVER spawned or prewarmed.
pub struct WorkerClient {
    state: Mutex<Option<Arc<WorkerProcess>>>,
    registry: RwLock<PluginRegistry>,
}

impl Default for WorkerClient {
    fn default() -> Self {
        Self::new()
    }
}

impl WorkerClient {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(None),
            registry: RwLock::new(PluginRegistry::load_default()),
        }
    }

    /// Re-scans `default_plugins_dir()` manifests (without loading any DLL/dylib code) after
    /// plugins are installed, uninstalled, or updated.
    pub fn refresh_registry(&self) {
        let fresh = PluginRegistry::load_default();
        if let Ok(mut guard) = self.registry.write() {
            *guard = fresh;
        }
    }

    /// Returns `true` when at least one enabled external plugin manifest is installed.
    pub fn has_external_plugins(&self) -> bool {
        self.registry
            .read()
            .map(|r| r.list().iter().any(|p| p.enabled))
            .unwrap_or(false)
    }

    /// Returns `true` if any installed external plugin handles `preview.open` for `probe`
    /// (strictly exceeding `min_priority`), or contributes `inspector.extract`/`chrome.contribute`
    /// metadata that requires worker aggregation.
    fn external_handles_preview(&self, probe: &FileProbe, min_priority: i32) -> bool {
        let Ok(reg) = self.registry.read() else {
            return false;
        };
        reg.match_for_probe(probe, cap::PREVIEW_OPEN)
            .into_iter()
            .any(|(_, decl)| decl.priority > min_priority)
    }

    /// Returns `true` if an installed external plugin provides `capability_name` (e.g.
    /// `text.highlight` via `dev.glimpse.highlight`).
    pub fn has_external_capability(&self, capability_name: &str) -> bool {
        self.registry
            .read()
            .map(|r| r.has_capability(capability_name))
            .unwrap_or(false)
    }

    pub fn is_busy(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|p| p.is_busy())
    }

    /// Ensures a live `Glimpse --worker` subprocess is running ONLY when at least one external
    /// plugin is installed; with 0 external plugins this is a 0-ms no-op.
    pub fn prewarm(&self) {
        if !self.has_external_plugins() {
            return;
        }
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(proc) = guard.as_ref()
            && !proc.is_exited()
        {
            proc.touch_active();
            return;
        }
        match spawn_worker_process() {
            Ok(proc) => {
                *guard = Some(Arc::new(proc));
            }
            Err(err) => {
                warn!(error = %err, "failed to prewarm resident glimpse-worker");
            }
        }
    }

    /// Returns how long until the currently running worker should be reaped for inactivity, or
    /// `None` if no worker process is alive.
    pub fn reap_remaining(&self, max_idle: Duration) -> Option<Duration> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let proc = guard.as_ref()?;
        if proc.is_exited() {
            return None;
        }
        if proc.is_busy() {
            return Some(max_idle);
        }
        Some(max_idle.saturating_sub(proc.idle_elapsed()))
    }

    /// Detaches and gracefully shuts down an idle worker subprocess once it has been inactive for
    /// at least `max_idle`, freeing 100% of its memory without blocking the caller.
    pub fn reap_if_idle(&self, max_idle: Duration) -> bool {
        let detached = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match guard.as_ref() {
                Some(proc) if proc.is_exited() => {
                    *guard = None;
                    None
                }
                Some(proc) if !proc.is_busy() && proc.idle_elapsed() >= max_idle => guard.take(),
                _ => None,
            }
        };
        let Some(old_proc) = detached else {
            return false;
        };

        info!(
            idle_secs = max_idle.as_secs(),
            "reaping idle glimpse-worker subprocess to release memory"
        );
        let _ = std::thread::Builder::new()
            .name("glimpse-worker-reap".to_string())
            .spawn(move || {
                let _ = old_proc.send_and_recv(&WorkerRequest::Shutdown);
                old_proc.force_kill();
            });
        true
    }

    /// Checks the resident worker's OS private memory commit and, if idle and above
    /// `max_private_bytes`, gracefully shuts it down and prewarms a fresh low-memory standby.
    pub fn recycle_if_bloated(&self, max_private_bytes: u64) -> bool {
        let candidate = {
            let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.clone()
        };
        let Some(proc) = candidate else {
            return false;
        };
        if proc.is_exited() || proc.is_busy() {
            return false;
        }
        let Some(pid) = proc.pid() else {
            return false;
        };
        let Some(private_bytes) = native_platform().process_private_bytes(pid) else {
            return false;
        };
        if private_bytes <= max_private_bytes {
            return false;
        }

        // Atomically detach the bloated worker only if it is still the active idle instance.
        let detached = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard
                .as_ref()
                .is_some_and(|cur| Arc::ptr_eq(cur, &proc) && !cur.is_busy())
            {
                guard.take()
            } else {
                None
            }
        };
        let Some(old_proc) = detached else {
            return false;
        };

        info!(
            pid,
            private_mib = private_bytes / (1024 * 1024),
            threshold_mib = max_private_bytes / (1024 * 1024),
            "recycling heavy glimpse-worker after hide and prewarming fresh standby"
        );
        let _ = old_proc.send_and_recv(&WorkerRequest::Shutdown);
        old_proc.force_kill();
        self.prewarm();
        true
    }

    fn call_external_highlight(
        &self,
        req: &HighlightRequest,
        context: &RenderContext,
    ) -> Option<HighlightResponse> {
        let payload = serde_json::to_string(req).ok()?;
        let resp_json = self
            .call_worker_capability(cap::TEXT_HIGHLIGHT, None, &payload, context)
            .ok()??;
        serde_json::from_str::<HighlightResponse>(&resp_json).ok()
    }

    fn open_in_process_or_worker(
        &self,
        path: &Path,
        max_redirects: u8,
        context: &RenderContext,
        cancel_guard: Option<(u64, &AtomicU64)>,
    ) -> Result<Option<PluginView>> {
        let mut current: PathBuf = path.to_path_buf();
        let has_ext_hl = self.has_external_capability(cap::TEXT_HIGHLIGHT);

        for _ in 0..=max_redirects {
            if let Some((expected, latest)) = cancel_guard
                && latest.load(Ordering::SeqCst) != expected
            {
                return Ok(None);
            }

            let probe = match FileProbe::from_path(&current) {
                Ok(p) => p,
                Err(err) => {
                    let info = PreviewErrorInfo::core(
                        "glimpse-builtin",
                        err.to_string(),
                        format!("{err:#}"),
                    )
                    .with_path(&current);
                    return Err(WorkerClientError {
                        info: Box::new(info),
                    }
                    .into());
                }
            };

            let is_plugin_pkg =
                !probe.is_dir && probe.extension.as_deref() == Some("glimpseplugin");
            let min_priority = if is_plugin_pkg { 95 } else { i32::MIN };

            // Tier 2: Installed external plugins ALWAYS override built-in handlers.
            if self.external_handles_preview(&probe, min_priority) {
                let req = WorkerRequest::Open {
                    path: current.clone(),
                    max_redirects,
                    context: context.clone(),
                };
                return match self.request(&req, Some(&current), cancel_guard)? {
                    None | Some(WorkerResponse::Cancelled) => Ok(None),
                    Some(WorkerResponse::View { view }) => {
                        if cancel_guard
                            .is_some_and(|(exp, latest)| latest.load(Ordering::SeqCst) != exp)
                        {
                            Ok(None)
                        } else {
                            Ok(Some(*view))
                        }
                    }
                    Some(WorkerResponse::Error { message, detail }) => {
                        if cancel_guard
                            .is_some_and(|(exp, latest)| latest.load(Ordering::SeqCst) != exp)
                        {
                            Ok(None)
                        } else {
                            Err(worker_response_to_error(message, detail, Some(&current)))
                        }
                    }
                    Some(other) => bail!("unexpected worker response for open: {other:?}"),
                };
            }

            // Tier 1: Zero-IPC in-process handling (`.glimpseplugin`, built-in formats, or Hex fallback).
            let cancel = CancelToken::new();
            let view_res = if is_plugin_pkg {
                let locale = glimpse_core::Locale::from_tag(&context.locale)
                    .unwrap_or(glimpse_core::Locale::En);
                glimpse_plugin::build_plugin_package_view(&probe, locale, &cancel)
            } else if glimpse_builtin::can_handle(&probe) {
                let ext_hl_cb = |req: &HighlightRequest| self.call_external_highlight(req, context);
                let ext_hl =
                    has_ext_hl.then_some(&ext_hl_cb as glimpse_builtin::ExternalHighlightFn<'_>);
                glimpse_builtin::open(&current, context, &cancel, ext_hl)
            } else {
                build_hex_fallback_view(&probe, &cancel)
            };

            let mut view = view_res.map_err(|err| {
                let info =
                    PreviewErrorInfo::core("glimpse-builtin", err.to_string(), format!("{err:#}"))
                        .with_path(&current);
                anyhow::Error::new(WorkerClientError {
                    info: Box::new(info),
                })
            })?;

            if let Some(target) = view.redirect_path.take() {
                current = target;
                continue;
            }

            if cancel_guard.is_some_and(|(exp, latest)| latest.load(Ordering::SeqCst) != exp) {
                return Ok(None);
            }
            return Ok(Some(view));
        }

        let probe = FileProbe::from_path(&current)?;
        let cancel = CancelToken::new();
        Ok(Some(build_hex_fallback_view(&probe, &cancel)?))
    }

    pub fn open(
        &self,
        path: &Path,
        max_redirects: u8,
        context: &RenderContext,
    ) -> Result<PluginView> {
        match self.open_in_process_or_worker(path, max_redirects, context, None)? {
            Some(view) => Ok(view),
            None => bail!("preview decode cancelled"),
        }
    }

    /// Generation-aware, preemptive open used by interactive navigation (`load_current`).
    ///
    /// Returns `Ok(None)` cleanly (never an error) whenever a newer navigation generation
    /// supersedes `expected_gen` before or during decoding.
    pub fn open_cancellable(
        &self,
        path: &Path,
        max_redirects: u8,
        context: &RenderContext,
        expected_gen: u64,
        latest_gen: &AtomicU64,
    ) -> Result<Option<PluginView>> {
        self.open_in_process_or_worker(
            path,
            max_redirects,
            context,
            Some((expected_gen, latest_gen)),
        )
    }

    /// Sends a cooperative cancel signal to any currently executing request without blocking.
    pub fn cancel_in_flight(&self) {
        let current = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(proc) = current
            && proc.is_busy()
        {
            proc.send_cancel();
        }
    }

    pub fn dispatch(&self, req: WorkerDispatchRequest<'_>) -> Result<WorkerDispatchResult> {
        // Tier 1: Zero-IPC in-process dispatch for all `builtin.*` handlers.
        if glimpse_builtin::is_builtin_plugin_id(req.plugin_id) {
            let cancel = CancelToken::new();
            let has_ext_hl = self.has_external_capability(cap::TEXT_HIGHLIGHT);
            let ext_hl_cb =
                |hreq: &HighlightRequest| self.call_external_highlight(hreq, req.context);
            let ext_hl =
                has_ext_hl.then_some(&ext_hl_cb as glimpse_builtin::ExternalHighlightFn<'_>);
            return match glimpse_builtin::dispatch(
                req.plugin_id,
                req.path,
                req.session_state,
                req.event_id,
                req.payload,
                req.context,
                &cancel,
                ext_hl,
            ) {
                Ok(glimpse_builtin::BuiltinDispatchOutcome::View(view)) => {
                    Ok(WorkerDispatchResult::View(view))
                }
                Ok(glimpse_builtin::BuiltinDispatchOutcome::Effects {
                    effects,
                    session_state,
                }) => Ok(WorkerDispatchResult::Effects {
                    effects,
                    session_state,
                }),
                Err(err) => {
                    let info =
                        PreviewErrorInfo::core(req.plugin_id, err.to_string(), format!("{err:#}"))
                            .with_path(req.path);
                    Err(WorkerClientError {
                        info: Box::new(info),
                    }
                    .into())
                }
            };
        }

        // Tier 2: External plugin dispatch via worker subprocess.
        let path = req.path;
        let wire_req = WorkerRequest::Dispatch {
            plugin_id: req.plugin_id.to_string(),
            path: path.to_path_buf(),
            session_state: req.session_state.map(str::to_string),
            event_id: req.event_id.to_string(),
            payload: req.payload.map(str::to_string),
            context: req.context.clone(),
        };
        match self.request(&wire_req, Some(path), None)? {
            Some(WorkerResponse::View { view }) => Ok(WorkerDispatchResult::View(view)),
            Some(WorkerResponse::Effects {
                effects,
                session_state,
            }) => Ok(WorkerDispatchResult::Effects {
                effects,
                session_state,
            }),
            Some(WorkerResponse::Error { message, detail }) => {
                Err(worker_response_to_error(message, detail, Some(path)))
            }
            Some(WorkerResponse::Cancelled) | None => bail!("plugin dispatch cancelled"),
            Some(other) => bail!("unexpected worker response for dispatch: {other:?}"),
        }
    }

    pub fn call_capability(
        &self,
        capability: &str,
        plugin_id: Option<&str>,
        payload_json: &str,
        context: &RenderContext,
    ) -> Result<Option<String>> {
        // Tier 1: In-process built-in syntax highlighter when no external `text.highlight`
        // plugin (such as `dev.glimpse.highlight`) is installed.
        if plugin_id.is_none()
            && capability == cap::TEXT_HIGHLIGHT
            && !self.has_external_capability(cap::TEXT_HIGHLIGHT)
        {
            if let Ok(req) = serde_json::from_str::<HighlightRequest>(payload_json) {
                let resp = glimpse_builtin::highlight_request(&req);
                return Ok(serde_json::to_string(&resp).ok());
            }
            return Ok(None);
        }

        self.call_worker_capability(capability, plugin_id, payload_json, context)
    }

    fn call_worker_capability(
        &self,
        capability: &str,
        plugin_id: Option<&str>,
        payload_json: &str,
        context: &RenderContext,
    ) -> Result<Option<String>> {
        let req = WorkerRequest::CallCapability {
            capability: capability.to_string(),
            plugin_id: plugin_id.map(str::to_string),
            payload: payload_json.to_string(),
            context: context.clone(),
        };
        match self.request(&req, None, None)? {
            Some(WorkerResponse::Capability { payload }) => Ok(payload),
            Some(WorkerResponse::Error { message, detail }) => {
                Err(worker_response_to_error(message, detail, None))
            }
            Some(WorkerResponse::Cancelled) | None => Ok(None),
            Some(other) => bail!("unexpected worker response for call_capability: {other:?}"),
        }
    }

    /// Gracefully stops any running worker subprocess and reaps its exit status so Windows
    /// native plugin `.dll` handles are released immediately.
    pub fn shutdown(&self) {
        let taken = self.state.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(proc) = taken
            && !proc.is_exited()
        {
            if proc.is_busy() {
                proc.send_cancel();
                if !proc.wait_idle_timeout(COOPERATIVE_CANCEL_GRACE) {
                    proc.force_kill();
                    return;
                }
            }
            let _ = proc.send_and_recv(&WorkerRequest::Shutdown);
            proc.force_kill();
        }
    }

    fn acquire_or_preempt(
        &self,
        target_path: Option<&Path>,
        cancel_guard: Option<(u64, &AtomicU64)>,
    ) -> Result<Option<(Arc<WorkerProcess>, bool)>> {
        if let Some((expected, latest)) = cancel_guard
            && latest.load(Ordering::SeqCst) != expected
        {
            return Ok(None);
        }

        // If a previous request is busy on the active worker and this call is generation-guarded,
        // preempt it cooperatively first, then hard-replace the disposable worker if it stays stuck.
        if let Some((expected, latest)) = cancel_guard {
            let existing = self.state.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(proc) = existing
                && proc.is_busy()
            {
                proc.send_cancel();
                let became_idle = proc.wait_idle_timeout(COOPERATIVE_CANCEL_GRACE);
                if latest.load(Ordering::SeqCst) != expected {
                    return Ok(None);
                }
                if !became_idle {
                    warn!(
                        "preempting unresponsive glimpse-worker decode after {}ms to keep navigation instant",
                        COOPERATIVE_CANCEL_GRACE.as_millis()
                    );
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &proc)) {
                        *guard = None;
                    }
                    drop(guard);
                    proc.force_kill();
                }
            }
        }

        if let Some((expected, latest)) = cancel_guard
            && latest.load(Ordering::SeqCst) != expected
        {
            return Ok(None);
        }

        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let had_existing = guard.is_some();
        if let Some(proc) = guard.as_ref()
            && proc.is_exited()
        {
            *guard = None;
        }
        if let Some(proc) = guard.as_ref() {
            return Ok(Some((Arc::clone(proc), had_existing)));
        }

        let spawned = Arc::new(spawn_worker_process().map_err(|err| {
            let mut info =
                PreviewErrorInfo::core("glimpse-worker", err.to_string(), format!("{err:#}"));
            if let Some(p) = target_path {
                info = info.with_path(p);
            }
            anyhow::Error::new(WorkerClientError {
                info: Box::new(info),
            })
        })?);
        *guard = Some(Arc::clone(&spawned));
        Ok(Some((spawned, false)))
    }

    fn request(
        &self,
        req: &WorkerRequest,
        target_path: Option<&Path>,
        cancel_guard: Option<(u64, &AtomicU64)>,
    ) -> Result<Option<WorkerResponse>> {
        for attempt in 0..2 {
            let Some((proc, had_existing)) = self.acquire_or_preempt(target_path, cancel_guard)?
            else {
                return Ok(None);
            };

            match proc.send_and_recv(req) {
                Ok(resp) => return Ok(Some(resp)),
                Err(IpcError::Io(_))
                    if cancel_guard
                        .is_some_and(|(exp, latest)| latest.load(Ordering::SeqCst) != exp) =>
                {
                    // This request was intentionally superseded/preempted by a newer navigation step.
                    return Ok(None);
                }
                Err(IpcError::Io(err)) if attempt == 0 && had_existing => {
                    debug!(error = %err, "retrying request on freshly respawned glimpse-worker");
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &proc)) {
                        *guard = None;
                    }
                }
                Err(err) => {
                    let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                    if guard.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, &proc)) {
                        *guard = None;
                    }
                    drop(guard);
                    let info = build_worker_crash_error(&err, Some(&proc), target_path);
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
    dead_worker: Option<&WorkerProcess>,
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
            ErrorSource::SystemBlocked { reason } => {
                format!("OS blocked access to target file ({reason:?})")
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

fn spawn_worker_process() -> Result<WorkerProcess> {
    let bin = glimpse_core::current_glimpse_exe();
    debug!(worker = %bin.display(), "spawning resident Glimpse --worker");

    let mut cmd = Command::new(&bin);
    cmd.arg("--worker")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    glimpse_core::configure_no_window(&mut cmd);

    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to spawn Glimpse --worker: {}", bin.display()))?;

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
        child: Mutex::new(child),
        stdin: Mutex::new(BufWriter::with_capacity(64 * 1024, stdin)),
        stdout: Mutex::new(BufReader::with_capacity(256 * 1024, stdout)),
        stderr_state,
        stderr_thread: Mutex::new(stderr_thread),
        busy: Mutex::new(false),
        last_active: Mutex::new(Instant::now()),
        idle_cv: Condvar::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_worker_client_has_nothing_to_reap() {
        let client = WorkerClient::new();
        assert!(client.reap_remaining(Duration::from_secs(30)).is_none());
        assert!(!client.reap_if_idle(Duration::from_secs(30)));
    }
}
