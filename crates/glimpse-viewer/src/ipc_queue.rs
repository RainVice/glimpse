use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    task::{Poll, Waker},
    time::Duration,
};

use glimpse_core::{CacheKey, FileProbe, PluginView, PreviewCache};
use glimpse_ipc::{DaemonCommand, IpcServer, read_message};
use glimpse_ui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tracing::{debug, warn};

use crate::worker_client::WorkerClient;

pub fn extract_raw_window_handle(window: &Window) -> isize {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return 0;
    };
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => win32.hwnd.get(),
        RawWindowHandle::AppKit(appkit) => appkit.ns_view.as_ptr() as isize,
        _ => 0,
    }
}

/// Zero-dependency Waker-driven IPC command queue: wakes GPUI in <0.1ms on Spacebar
/// with 0% CPU polling overhead while the pre-warmed viewer sits hidden in standby.
pub struct AsyncIpcQueue {
    state: Mutex<(VecDeque<DaemonCommand>, Option<Waker>, bool)>,
}

impl AsyncIpcQueue {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new((VecDeque::new(), None, false)),
        })
    }

    pub fn push(&self, cmd: DaemonCommand) {
        let waker = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.0.push_back(cmd);
            guard.1.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    pub fn close(&self) {
        let waker = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.2 = true;
            guard.1.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    pub async fn recv(&self) -> Option<DaemonCommand> {
        std::future::poll_fn(|cx| {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(mut cmd) = guard.0.pop_front() {
                if matches!(cmd, DaemonCommand::Preview { .. }) {
                    while let Some(DaemonCommand::Preview { .. }) = guard.0.front() {
                        if let Some(newer) = guard.0.pop_front() {
                            cmd = newer;
                        }
                    }
                }
                Poll::Ready(Some(cmd))
            } else if guard.2 {
                Poll::Ready(None)
            } else {
                guard.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
    }
}

/// Zero-dependency Waker-driven wake signal allowing the UI maintenance task to park
/// indefinitely with 0 timers and 0.0% CPU while the viewer sits hidden in standby.
pub struct AsyncWakeSignal {
    state: Mutex<(bool, Option<Waker>)>,
}

impl AsyncWakeSignal {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new((false, None)),
        })
    }

    pub fn notify(&self) {
        let waker = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.0 = true;
            guard.1.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    pub async fn wait(&self) {
        std::future::poll_fn(|cx| {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.0 {
                guard.0 = false;
                Poll::Ready(())
            } else {
                guard.1 = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
    }

    /// Waits until either `self.notify()` fires or `timer` completes, whichever happens first.
    pub async fn wait_or<F: std::future::Future<Output = ()>>(&self, timer: F) {
        let mut timer = std::pin::pin!(timer);
        std::future::poll_fn(|cx| {
            {
                let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if guard.0 {
                    guard.0 = false;
                    return Poll::Ready(());
                }
                guard.1 = Some(cx.waker().clone());
            }
            if timer.as_mut().poll(cx).is_ready() {
                return Poll::Ready(());
            }
            Poll::Pending
        })
        .await;
    }
}

pub fn spawn_viewer_ipc_listener(server: IpcServer) -> Arc<AsyncIpcQueue> {
    let queue = AsyncIpcQueue::new();
    let tx = queue.clone();
    let _ = std::thread::Builder::new()
        .name("glimpse-viewer-ipc".to_string())
        .spawn(move || {
            loop {
                let mut stream = match server.accept() {
                    Ok(s) => s,
                    Err(err) => {
                        warn!(error = %err, "viewer IPC accept error");
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                };

                match read_message::<DaemonCommand>(&mut stream) {
                    Ok(cmd) => {
                        let is_quit = matches!(cmd, DaemonCommand::Quit);
                        tx.push(cmd);
                        if is_quit {
                            tx.close();
                            break;
                        }
                    }
                    Err(err) => {
                        debug!(error = %err, "ignoring probe/EOF connection on viewer IPC");
                    }
                }
            }
        });
    queue
}

pub fn resolve_navigation_list(initial_paths: Vec<PathBuf>) -> (Vec<PathBuf>, usize) {
    match initial_paths.len() {
        0 => (Vec::new(), 0),
        1 => {
            let target = &initial_paths[0];
            if let Ok(probe) = FileProbe::from_path(target) {
                probe.discover_siblings()
            } else {
                (initial_paths, 0)
            }
        }
        _ => (initial_paths, 0),
    }
}

/// Opens a path through the disposable `glimpse-worker` subprocess with `PreviewCache` reuse.
pub fn open_via_worker_cached(
    path: &Path,
    worker: &WorkerClient,
    cache: &PreviewCache,
    max_redirects: u8,
    context: &glimpse_core::RenderContext,
) -> anyhow::Result<Arc<PluginView>> {
    let cache_key = CacheKey::from_path_metadata(path).map(|(k, _, _)| k);
    if let Some(key) = &cache_key
        && let Some(hit) = cache.get(key)
    {
        return Ok(hit);
    }

    let view = Arc::new(worker.open(path, max_redirects, context)?);
    if let Some(key) = cache_key {
        cache.insert(key, Arc::clone(&view));
    }
    Ok(view)
}

/// Generation-aware, preemptible cached open for interactive keyboard & mouse navigation.
pub fn open_via_worker_cached_cancellable(
    path: &Path,
    worker: &WorkerClient,
    cache: &PreviewCache,
    max_redirects: u8,
    context: &glimpse_core::RenderContext,
    expected_gen: u64,
    latest_gen: &std::sync::atomic::AtomicU64,
) -> anyhow::Result<Option<Arc<PluginView>>> {
    if latest_gen.load(std::sync::atomic::Ordering::SeqCst) != expected_gen {
        return Ok(None);
    }
    let cache_key = CacheKey::from_path_metadata(path).map(|(k, _, _)| k);
    if let Some(key) = &cache_key
        && let Some(hit) = cache.get(key)
    {
        return Ok(Some(hit));
    }

    let Some(view) =
        worker.open_cancellable(path, max_redirects, context, expected_gen, latest_gen)?
    else {
        return Ok(None);
    };
    let view = Arc::new(view);
    if let Some(key) = cache_key {
        cache.insert(key, Arc::clone(&view));
    }
    Ok(Some(view))
}
