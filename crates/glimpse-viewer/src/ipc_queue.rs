use std::{
    collections::VecDeque,
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    task::{Poll, Waker},
    time::Duration,
};

use glimpse_core::{
    CacheKey, DefaultCopy, FileProbe, IconToken, InspectorField, InspectorSection, PluginView,
    PreviewCache, StatusItem, UiNode, cap, format_bytes,
};
use glimpse_ipc::{DaemonCommand, IpcServer, read_message};
use gpui_kit::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use tracing::{debug, warn};

use crate::worker_client::WorkerClient;

pub const FAST_TEXT_PREVIEW_BYTES: usize = 32 * 1024;

pub fn extract_raw_window_handle(window: &Window) -> isize {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return 0;
    };
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => win32.hwnd.get(),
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
            if let Some(cmd) = guard.0.pop_front() {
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
) -> anyhow::Result<Arc<PluginView>> {
    let probe = FileProbe::from_path(path)?;
    let key = CacheKey::from_probe(&probe);
    if let Some(hit) = cache.get(&key) {
        return Ok(hit);
    }

    let view = Arc::new(worker.open(path, max_redirects)?);
    cache.insert(key, view.clone());
    Ok(view)
}

/// Returns `true` for plain UTF-8 source/config files that benefit from an instant <=32 KiB
/// synchronous Frame 1 `UiNode::VirtualText` preview while `glimpse-worker` runs full plugins.
fn is_fast_plain_text_candidate(probe: &FileProbe) -> bool {
    if probe.is_dir || probe.looks_binary() {
        return false;
    }
    if let Some(mime) = probe.mime.as_deref()
        && !mime.starts_with("text/")
        && mime != "application/json"
        && mime != "application/xml"
    {
        return false;
    }

    match probe.extension.as_deref() {
        None => true,
        Some(
            "md" | "markdown" | "mdx" | "mdown" | "mkd" | "html" | "htm" | "xhtml" | "mhtml"
            | "mht" | "url" | "lnk" | "svg" | "csv" | "tsv" | "glimpseplugin" | "pdf" | "png"
            | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "ico" | "tif" | "tiff" | "psd" | "zip"
            | "7z" | "tar" | "gz" | "bz2" | "xz" | "zst" | "rar" | "ttf" | "otf" | "ttc" | "woff"
            | "woff2" | "wav" | "flac" | "mp3" | "ogg" | "m4a" | "xlsx" | "xls" | "ods" | "xmind",
        ) => false,
        Some(_) => true,
    }
}

/// Builds a pure v2 [`PluginView`] with a `UiNode::VirtualText` for instant Frame 1 display.
pub fn try_build_fast_text_preview(probe: &FileProbe) -> Option<PluginView> {
    if !is_fast_plain_text_candidate(probe) {
        return None;
    }
    if probe.header_bytes.starts_with(&[0xFF, 0xFE])
        || probe.header_bytes.starts_with(&[0xFE, 0xFF])
    {
        return None;
    }

    let mut buf = Vec::new();
    let file = fs::File::open(&probe.path).ok()?;
    file.take(FAST_TEXT_PREVIEW_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;

    let truncated = probe.file_size > FAST_TEXT_PREVIEW_BYTES as u64;
    if truncated && let Some(last_nl) = buf.iter().rposition(|&b| b == b'\n') {
        buf.truncate(last_nl);
    }

    let raw = std::str::from_utf8(&buf).ok()?;
    let content = raw.strip_prefix('\u{FEFF}').unwrap_or(raw).to_string();

    let body = UiNode::VirtualText {
        id: "main".to_string(),
        content: content.clone(),
        language: probe.extension.clone(),
        file_name: probe.file_name.clone(),
        highlighted_lines: None,
        show_line_numbers: true,
        allow_word_wrap: true,
        allow_minimap: true,
        highlight_capability: Some(cap::TEXT_HIGHLIGHT.to_string()),
    };

    let mut view = PluginView::new("fast-text", probe.file_name.clone(), body);
    view.subtitle = Some(format!("{} · UTF-8", format_bytes(probe.file_size)));
    view.title_icon = Some(IconToken::Code);
    view.status_items
        .push(StatusItem::left("encoding", "UTF-8"));
    view.inspector_sections.push(InspectorSection {
        id: "fast-text-info".into(),
        title: "Text".into(),
        priority: 30,
        fields: vec![
            InspectorField::kv("Encoding", "UTF-8"),
            InspectorField::kv("Size", format_bytes(probe.file_size)),
        ],
    });
    view.default_copy = Some(DefaultCopy::Text {
        text: content,
        toast: None,
    });
    Some(view)
}
