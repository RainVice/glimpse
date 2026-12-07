/// Opaque RGB surface color matching the GPUI checkerboard light tile (`#F5F6F8`).
pub const CHECKERBOARD_BG_RGBA: (u8, u8, u8, u8) = (0xF5, 0xF6, 0xF8, 255);
/// Opaque RGB surface color matching the GPUI checkerboard dark tile (`#1E2025`).
pub const CHECKERBOARD_BG_DARK_RGBA: (u8, u8, u8, u8) = (0x1E, 0x20, 0x25, 255);

/// Converts a GPUI [`gpui_kit::Hsla`] theme surface color into an opaque `(r, g, b, 255)` tuple
/// for WebView2/WKWebView `with_background_color` and a matching CSS `#rrggbb` hex string.
pub fn hsla_to_bg_rgba_and_hex(color: gpui_kit::Hsla) -> ((u8, u8, u8, u8), String) {
    let rgb = color.to_rgb();
    let r = (rgb.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgb.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgb.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    ((r, g, b, 255), format!("#{r:02x}{g:02x}{b:02x}"))
}

/// Format-blind content target mounted by `UiNode::WebFrame`.
///
/// The WebView subprocess is created strictly on demand when a plugin emits `UiNode::WebFrame`
/// and automatically reaped after 60 seconds idle so normal GPUI views consume 0 WebView RAM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebViewTarget {
    /// Local HTML file path (loaded via `file:///` so relative CSS/JS/images resolve natively).
    LocalFile(String),
    /// Remote HTTP/HTTPS URL.
    Url(String),
    /// Raw HTML string served same-origin under `glimpse-local://` so `<video>`, `<audio>`,
    /// Web Audio `AnalyserNode`, and 3D `fetch()` can stream `/target` and `/sibling/*` safely.
    Html { html: String, wait_ipc_ready: bool },
}

#[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
mod local_protocol {
    use std::{
        fs::File,
        io::{Read, Seek, SeekFrom},
        path::{Component, Path, PathBuf},
    };

    /// Maximum bytes returned for a single `Range` streaming slice (2 MiB).
    pub const MAX_RANGE_CHUNK_BYTES: u64 = 2 * 1024 * 1024;
    /// Maximum bytes returned for a full non-range fetch (64 MiB, e.g. large `.glb` / `.gif`).
    const MAX_FULL_ASSET_BYTES: u64 = 64 * 1024 * 1024;

    #[derive(Debug)]
    pub struct LocalResponse {
        pub status: u16,
        pub content_type: &'static str,
        pub content_length: Option<u64>,
        pub content_range: Option<String>,
        pub accept_ranges: bool,
        pub body: Vec<u8>,
    }

    impl LocalResponse {
        fn empty(status: u16) -> Self {
            Self {
                status,
                content_type: "text/plain; charset=utf-8",
                content_length: Some(0),
                content_range: None,
                accept_ranges: false,
                body: Vec::new(),
            }
        }
    }

    /// Maximum payload size accepted from `window.glimpse.emit(...)` (16 MiB, e.g. 4K PNG screenshot).
    pub const MAX_WEBVIEW_IPC_BYTES: usize = 16 * 1024 * 1024;
    pub const WEBVIEW_EMIT_PREFIX: &str = "glimpse:emit:";

    /// Parses a `glimpse:emit:<json>` IPC message sent via `window.glimpse.emit(eventId, payload)`.
    pub fn parse_webview_ipc_emit(body: &str) -> Option<(String, Option<String>)> {
        if body.len() > MAX_WEBVIEW_IPC_BYTES {
            return None;
        }
        let json_str = body.strip_prefix(WEBVIEW_EMIT_PREFIX)?;
        let val: serde_json::Value = serde_json::from_str(json_str).ok()?;
        let event_id = val.get("event_id")?.as_str()?.trim();
        if event_id.is_empty() || event_id.len() > 128 {
            return None;
        }
        let payload = val.get("payload").and_then(|p| match p {
            serde_json::Value::Null => None,
            serde_json::Value::String(s) => Some(s.clone()),
            other => Some(other.to_string()),
        });
        Some((event_id.to_string(), payload))
    }

    pub fn inject_local_bridge_script(html: &str, gen_id: u64) -> String {
        let snippet = format!(
            r#"<script>window.__GLIMPSE_TARGET_URL__="/target?v={gen_id}";window.__GLIMPSE_BASE_URL__="/sibling/";window.glimpse={{emit:function(e,p){{try{{window.ipc&&window.ipc.postMessage("{WEBVIEW_EMIT_PREFIX}"+JSON.stringify({{event_id:String(e),payload:p==null?null:String(p)}}));}}catch(_){{}}}}}};</script>"#
        );
        if let Some(pos) = html.find("<head>") {
            let insert_at = pos + "<head>".len();
            let mut out = String::with_capacity(html.len() + snippet.len());
            out.push_str(&html[..insert_at]);
            out.push_str(&snippet);
            out.push_str(&html[insert_at..]);
            out
        } else if let Some(pos) = html.find("<HEAD>") {
            let insert_at = pos + "<HEAD>".len();
            let mut out = String::with_capacity(html.len() + snippet.len());
            out.push_str(&html[..insert_at]);
            out.push_str(&snippet);
            out.push_str(&html[insert_at..]);
            out
        } else {
            format!("{snippet}{html}")
        }
    }

    pub fn parse_byte_range(header: &str, file_len: u64) -> Option<(u64, u64)> {
        if file_len == 0 {
            return None;
        }
        let spec = header.trim().strip_prefix("bytes=")?;
        let first = spec.split(',').next()?.trim();
        let (start_s, end_s) = first.split_once('-')?;
        if start_s.is_empty() {
            let suffix: u64 = end_s.trim().parse().ok()?;
            if suffix == 0 {
                return None;
            }
            let take = suffix.min(file_len).min(MAX_RANGE_CHUNK_BYTES);
            return Some((file_len - take, file_len - 1));
        }
        let start: u64 = start_s.trim().parse().ok()?;
        if start >= file_len {
            return None;
        }
        let requested_end = if end_s.trim().is_empty() {
            file_len - 1
        } else {
            end_s.trim().parse::<u64>().ok()?.min(file_len - 1)
        };
        if requested_end < start {
            return None;
        }
        let capped_end = requested_end.min(start.saturating_add(MAX_RANGE_CHUNK_BYTES - 1));
        Some((start, capped_end))
    }

    fn percent_decode_path(raw: &str) -> String {
        let bytes = raw.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'%'
                && i + 2 < bytes.len()
                && let (Some(h), Some(l)) = (
                    (bytes[i + 1] as char).to_digit(16),
                    (bytes[i + 2] as char).to_digit(16),
                )
            {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    pub fn resolve_sibling_path(active_asset: &Path, raw_rel: &str) -> Option<PathBuf> {
        let decoded = percent_decode_path(raw_rel);
        if decoded.is_empty() || decoded.starts_with('/') || decoded.starts_with('\\') {
            return None;
        }
        let rel_path = Path::new(&decoded);
        for comp in rel_path.components() {
            match comp {
                Component::Normal(_) | Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
            }
        }
        let base_dir = if active_asset.is_dir() {
            active_asset.to_path_buf()
        } else {
            active_asset.parent()?.to_path_buf()
        };
        let canon_base = base_dir.canonicalize().ok()?;
        let canon_target = canon_base.join(rel_path).canonicalize().ok()?;
        if !canon_target.starts_with(&canon_base) || !canon_target.is_file() {
            return None;
        }
        Some(canon_target)
    }

    fn mime_for_path(path: &Path) -> &'static str {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "mp4" | "m4v" => "video/mp4",
            "webm" => "video/webm",
            "mkv" => "video/x-matroska",
            "mov" => "video/quicktime",
            "avi" => "video/x-msvideo",
            "ogv" => "video/ogg",
            "flv" => "video/x-flv",
            "ts" => "video/mp2t",
            "wmv" => "video/x-ms-wmv",
            "mp3" => "audio/mpeg",
            "wav" => "audio/wav",
            "flac" => "audio/flac",
            "ogg" | "oga" | "opus" => "audio/ogg",
            "m4a" | "aac" => "audio/mp4",
            "png" | "apng" => "image/png",
            "jpg" | "jpeg" | "jpe" => "image/jpeg",
            "gif" => "image/gif",
            "webp" => "image/webp",
            "svg" => "image/svg+xml",
            "avif" => "image/avif",
            "heic" | "heif" => "image/heic",
            "bmp" => "image/bmp",
            "ico" => "image/x-icon",
            "glb" | "vrm" => "model/gltf-binary",
            "gltf" => "model/gltf+json",
            "stl" | "obj" | "ply" | "fbx" | "3mf" | "dae" | "dxf" | "bin" => {
                "application/octet-stream"
            }
            "html" | "htm" | "xhtml" => "text/html; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            "js" | "mjs" => "application/javascript; charset=utf-8",
            "json" => "application/json; charset=utf-8",
            "xml" => "application/xml; charset=utf-8",
            "woff2" => "font/woff2",
            "woff" => "font/woff",
            "ttf" => "font/ttf",
            "otf" => "font/otf",
            _ => "application/octet-stream",
        }
    }

    fn serve_file_response(
        path: &Path,
        range_header: Option<&str>,
        head_only: bool,
    ) -> LocalResponse {
        let Ok(mut file) = File::open(path) else {
            return LocalResponse::empty(404);
        };
        let Ok(meta) = file.metadata() else {
            return LocalResponse::empty(404);
        };
        if !meta.is_file() {
            return LocalResponse::empty(403);
        }
        let file_len = meta.len();
        let content_type = mime_for_path(path);

        if let Some(range_hdr) = range_header {
            let Some((start, end)) = parse_byte_range(range_hdr, file_len) else {
                return LocalResponse {
                    status: 416,
                    content_type: "text/plain; charset=utf-8",
                    content_length: Some(0),
                    content_range: Some(format!("bytes */{file_len}")),
                    accept_ranges: true,
                    body: Vec::new(),
                };
            };
            let len = end - start + 1;
            let mut body = if head_only {
                Vec::new()
            } else {
                vec![0u8; len as usize]
            };
            if !head_only {
                if file.seek(SeekFrom::Start(start)).is_err() {
                    return LocalResponse::empty(500);
                }
                if file.read_exact(&mut body).is_err() {
                    return LocalResponse::empty(500);
                }
            }
            return LocalResponse {
                status: 206,
                content_type,
                content_length: Some(len),
                content_range: Some(format!("bytes {start}-{end}/{file_len}")),
                accept_ranges: true,
                body,
            };
        }

        if file_len > MAX_FULL_ASSET_BYTES {
            return LocalResponse::empty(413);
        }
        let mut body = Vec::new();
        if !head_only {
            body.reserve(file_len as usize);
            if file.read_to_end(&mut body).is_err() {
                return LocalResponse::empty(500);
            }
        }
        LocalResponse {
            status: 200,
            content_type,
            content_length: Some(file_len),
            content_range: None,
            accept_ranges: true,
            body,
        }
    }

    pub fn handle_local_request(
        method: &str,
        uri_path: &str,
        range_header: Option<&str>,
        active_html: &str,
        active_asset: Option<&Path>,
    ) -> LocalResponse {
        if method.eq_ignore_ascii_case("OPTIONS") {
            return LocalResponse::empty(204);
        }
        let head_only = method.eq_ignore_ascii_case("HEAD");
        if uri_path == "/__page" || uri_path == "/" {
            let bytes = active_html.as_bytes();
            return LocalResponse {
                status: 200,
                content_type: "text/html; charset=utf-8",
                content_length: Some(bytes.len() as u64),
                content_range: None,
                accept_ranges: false,
                body: if head_only {
                    Vec::new()
                } else {
                    bytes.to_vec()
                },
            };
        }
        let Some(asset) = active_asset else {
            return LocalResponse::empty(404);
        };
        if uri_path == "/target" {
            return serve_file_response(asset, range_header, head_only);
        }
        if let Some(rel) = uri_path.strip_prefix("/sibling/") {
            let Some(sibling) = resolve_sibling_path(asset, rel) else {
                return LocalResponse::empty(403);
            };
            return serve_file_response(&sibling, range_header, head_only);
        }
        LocalResponse::empty(404)
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod native {
    use std::{
        borrow::Cow,
        collections::VecDeque,
        path::{Path, PathBuf},
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, AtomicU64, Ordering},
        },
        time::{Duration, Instant},
    };

    use gpui_kit::{Bounds, Pixels, Window};
    use tracing::warn;
    use wry::{
        PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder,
        dpi::{LogicalPosition, LogicalSize},
        http::{Response, header},
    };

    use super::{
        WebViewTarget,
        local_protocol::{
            handle_local_request, inject_local_bridge_script, parse_webview_ipc_emit,
        },
    };
    use crate::ipc_queue::AsyncWakeSignal;

    /// Safety cap before revealing a hidden WebView even if an IPC/navigation callback never fires.
    const WEBVIEW_REVEAL_FALLBACK: Duration = Duration::from_millis(260);
    const MAX_QUEUED_IPC_EVENTS: usize = 64;
    const LOCAL_SCHEME: &str = "glimpse-local";

    fn local_page_url(gen_id: u64) -> String {
        #[cfg(target_os = "windows")]
        {
            format!("http://{LOCAL_SCHEME}.localhost/__page?v={gen_id}")
        }
        #[cfg(target_os = "macos")]
        {
            format!("{LOCAL_SCHEME}://localhost/__page?v={gen_id}")
        }
    }

    type WebViewEventQueue = Arc<Mutex<VecDeque<(String, Option<String>)>>>;

    pub struct NativeWebViewHost {
        webview: Option<WebView>,
        web_context: WebContext,
        visible: bool,
        hidden_since: Option<Instant>,
        active_target: Option<WebViewTarget>,
        last_asset_path: Option<PathBuf>,
        last_bounds: Option<(f64, f64, f64, f64)>,
        last_bg: Option<(u8, u8, u8, u8)>,
        last_error: Option<String>,
        load_gen: Arc<AtomicU64>,
        ready_gen: Arc<AtomicU64>,
        expecting_content: Arc<AtomicBool>,
        awaiting_ipc_ready: Arc<AtomicBool>,
        pending_reveal_since: Option<Instant>,
        shared_html: Arc<Mutex<String>>,
        shared_asset: Arc<Mutex<Option<PathBuf>>>,
        pending_events: WebViewEventQueue,
        wake: Arc<AsyncWakeSignal>,
    }

    impl NativeWebViewHost {
        pub fn new(wake: Arc<AsyncWakeSignal>) -> Self {
            let data_dir = persistent_webview_data_dir();
            if let Some(dir) = &data_dir {
                let _ = std::fs::create_dir_all(dir);
            }
            Self {
                webview: None,
                web_context: WebContext::new(data_dir),
                visible: false,
                hidden_since: None,
                active_target: None,
                last_asset_path: None,
                last_bounds: None,
                last_bg: None,
                last_error: None,
                load_gen: Arc::new(AtomicU64::new(0)),
                ready_gen: Arc::new(AtomicU64::new(0)),
                expecting_content: Arc::new(AtomicBool::new(false)),
                awaiting_ipc_ready: Arc::new(AtomicBool::new(false)),
                pending_reveal_since: None,
                shared_html: Arc::new(Mutex::new(String::new())),
                shared_asset: Arc::new(Mutex::new(None)),
                pending_events: Arc::new(Mutex::new(VecDeque::new())),
                wake,
            }
        }

        pub const fn is_supported() -> bool {
            true
        }

        pub fn last_error(&self) -> Option<&str> {
            self.last_error.as_deref()
        }

        pub fn is_visible(&self) -> bool {
            self.webview.is_some() && self.visible
        }

        /// Returns `true` while a hidden WebView is loading a target and waiting for its ready
        /// signal before revealing (keeps the 16ms UI sync loop active until revealed).
        pub fn is_pending_reveal(&self) -> bool {
            self.webview.is_some() && !self.visible && self.pending_reveal_since.is_some()
        }

        pub fn has_instance(&self) -> bool {
            self.webview.is_some()
        }

        /// Returns remaining wait time before a hidden WebView instance should be reaped,
        /// or `None` if no hidden idle WebView is waiting for reap.
        pub fn reap_remaining(&self, max_idle: Duration) -> Option<Duration> {
            if !self.visible && self.pending_reveal_since.is_none() && self.webview.is_some() {
                let since = self.hidden_since?;
                Some(max_idle.saturating_sub(since.elapsed()))
            } else {
                None
            }
        }

        /// Drains pending events emitted from the WebView via `window.glimpse.emit(eventId, payload)`.
        pub fn drain_events(&self) -> Vec<(String, Option<String>)> {
            let Ok(mut guard) = self.pending_events.lock() else {
                return Vec::new();
            };
            guard.drain(..).collect()
        }

        /// Executes a short JavaScript snippet in the active embedded WebView (no-op when hidden).
        pub fn eval_script(&self, script: &str) {
            if let Some(wv) = &self.webview
                && self.visible
                && let Err(err) = wv.evaluate_script(script)
            {
                warn!(error = %err, "failed to evaluate script in native WebView");
            }
        }

        /// Hides the child WebView immediately (`< 1ms`) while preserving its loaded DOM/page
        /// state so toggling modes within the same file (e.g. WebView <-> Source) never stalls
        /// the UI thread or reloads the page when switching back.
        pub fn hide_soft(&mut self) {
            self.pending_reveal_since = None;
            if let Some(wv) = &self.webview
                && self.visible
            {
                let _ = wv.set_visible(false);
                self.visible = false;
                self.hidden_since = Some(Instant::now());
            }
        }

        /// Hides the warm child WebView and clears its DOM to `about:blank` without killing the
        /// underlying WebView2 / WKWebView process (used when switching files or closing preview).
        pub fn hide_and_clear(&mut self) {
            self.expecting_content.store(false, Ordering::Release);
            self.pending_reveal_since = None;
            if let Ok(mut guard) = self.shared_html.lock() {
                guard.clear();
            }
            if let Ok(mut guard) = self.shared_asset.lock() {
                *guard = None;
            }
            if let Ok(mut guard) = self.pending_events.lock() {
                guard.clear();
            }
            self.last_asset_path = None;
            if let Some(wv) = &self.webview
                && (self.visible || self.active_target.is_some())
            {
                let _ = wv.set_visible(false);
                let _ = wv.load_url("about:blank");
                self.visible = false;
                self.active_target = None;
                self.hidden_since = Some(Instant::now());
            }
        }

        /// Releases the hidden WebView process & RAM once idle longer than `max_idle`.
        pub fn reap_if_idle(&mut self, max_idle: Duration) -> bool {
            if !self.visible
                && self.pending_reveal_since.is_none()
                && self.webview.is_some()
                && self.hidden_since.is_some_and(|t| t.elapsed() >= max_idle)
            {
                self.destroy();
                return true;
            }
            false
        }

        /// Destroys the embedded child WebView immediately, releasing its browser process/RAM.
        pub fn destroy(&mut self) {
            self.expecting_content.store(false, Ordering::Release);
            if let Ok(mut guard) = self.shared_html.lock() {
                guard.clear();
            }
            if let Ok(mut guard) = self.shared_asset.lock() {
                *guard = None;
            }
            if let Ok(mut guard) = self.pending_events.lock() {
                guard.clear();
            }
            self.webview = None;
            self.visible = false;
            self.hidden_since = None;
            self.active_target = None;
            self.last_asset_path = None;
            self.last_bounds = None;
            self.last_bg = None;
            self.last_error = None;
            self.pending_reveal_since = None;
        }

        /// Creates, reuses, navigates, or repositions the embedded child WebView to match `bounds`,
        /// keeping the child surface strictly hidden with matched `bg_rgba` until the document
        /// signals ready (preventing white `about:blank` / default-surface flashes).
        pub fn sync(
            &mut self,
            window: &Window,
            target: Option<&WebViewTarget>,
            active_asset: Option<&Path>,
            bounds: Bounds<Pixels>,
            bg_rgba: (u8, u8, u8, u8),
        ) {
            let Some(target) = target else {
                self.hide_soft();
                return;
            };

            let x: f32 = bounds.origin.x.into();
            let y: f32 = bounds.origin.y.into();
            let w: f32 = bounds.size.width.into();
            let h: f32 = bounds.size.height.into();
            if w < 24.0 || h < 24.0 {
                return;
            }
            let rect_tuple = (f64::from(x), f64::from(y), f64::from(w), f64::from(h));
            let rect = Rect {
                position: LogicalPosition::new(rect_tuple.0, rect_tuple.1).into(),
                size: LogicalSize::new(rect_tuple.2, rect_tuple.3).into(),
            };
            let wait_ipc = matches!(
                target,
                WebViewTarget::Html {
                    wait_ipc_ready: true,
                    ..
                }
            );
            let target_changed = self.active_target.as_ref() != Some(target)
                || self.last_asset_path.as_deref() != active_asset;

            if let Some(wv) = &self.webview {
                if self.last_bounds != Some(rect_tuple) {
                    let _ = wv.set_bounds(rect);
                    self.last_bounds = Some(rect_tuple);
                }
                if self.last_bg != Some(bg_rgba) {
                    let _ = wv.set_background_color(bg_rgba);
                    self.last_bg = Some(bg_rgba);
                }

                if target_changed {
                    if self.visible {
                        let _ = wv.set_visible(false);
                        self.visible = false;
                    }
                    if let Ok(mut guard) = self.pending_events.lock() {
                        guard.clear();
                    }
                    let gen_id = self.load_gen.fetch_add(1, Ordering::AcqRel) + 1;
                    self.expecting_content.store(true, Ordering::Release);
                    self.awaiting_ipc_ready.store(wait_ipc, Ordering::Release);
                    self.stage_local_state(target, active_asset, gen_id);

                    let nav_res = match target {
                        WebViewTarget::LocalFile(p) => wv.load_url(&path_to_file_url(p)),
                        WebViewTarget::Url(u) => wv.load_url(u),
                        WebViewTarget::Html { .. } => wv.load_url(&local_page_url(gen_id)),
                    };
                    if let Err(err) = nav_res {
                        warn!(error = %err, "failed to navigate native WebView");
                        self.expecting_content.store(false, Ordering::Release);
                        self.pending_reveal_since = None;
                        self.last_error = Some(err.to_string());
                    } else {
                        self.active_target = Some(target.clone());
                        self.last_asset_path = active_asset.map(Path::to_path_buf);
                        self.last_error = None;
                        self.hidden_since = None;
                        self.pending_reveal_since = Some(Instant::now());
                    }
                    return;
                }

                if !self.visible {
                    let cur_gen = self.load_gen.load(Ordering::Acquire);
                    let ready = self.ready_gen.load(Ordering::Acquire) == cur_gen;
                    let fallback_elapsed = self
                        .pending_reveal_since
                        .is_some_and(|since| since.elapsed() >= WEBVIEW_REVEAL_FALLBACK);
                    if ready || fallback_elapsed || self.pending_reveal_since.is_none() {
                        let _ = wv.set_visible(true);
                        self.visible = true;
                        self.hidden_since = None;
                        self.pending_reveal_since = None;
                    }
                }
                return;
            }

            let gen_id = self.load_gen.fetch_add(1, Ordering::AcqRel) + 1;
            self.expecting_content.store(true, Ordering::Release);
            self.awaiting_ipc_ready.store(wait_ipc, Ordering::Release);
            self.stage_local_state(target, active_asset, gen_id);

            let load_ipc = Arc::clone(&self.load_gen);
            let ready_ipc = Arc::clone(&self.ready_gen);
            let exp_ipc = Arc::clone(&self.expecting_content);
            let events_ipc = Arc::clone(&self.pending_events);
            let wake_ipc = Arc::clone(&self.wake);

            let load_nav = Arc::clone(&self.load_gen);
            let ready_nav = Arc::clone(&self.ready_gen);
            let exp_nav = Arc::clone(&self.expecting_content);
            let ipc_only_nav = Arc::clone(&self.awaiting_ipc_ready);
            let wake_nav = Arc::clone(&self.wake);

            let proto_html = Arc::clone(&self.shared_html);
            let proto_asset = Arc::clone(&self.shared_asset);

            let builder = WebViewBuilder::new_with_web_context(&mut self.web_context)
                .with_bounds(rect)
                .with_visible(false)
                .with_focused(false)
                .with_background_color(bg_rgba)
                .with_initialization_script(super::WEBVIEW_FIND_INIT_SCRIPT)
                .with_custom_protocol(LOCAL_SCHEME.to_string(), move |_id, req| {
                    let method = req.method().as_str();
                    let uri_path = req.uri().path();
                    let range_hdr = req
                        .headers()
                        .get(header::RANGE)
                        .and_then(|v| v.to_str().ok());
                    let html = proto_html.lock().map(|g| g.clone()).unwrap_or_default();
                    let asset = proto_asset.lock().ok().and_then(|g| g.clone());
                    let res =
                        handle_local_request(method, uri_path, range_hdr, &html, asset.as_deref());
                    let mut rb = Response::builder()
                        .status(res.status)
                        .header(header::CONTENT_TYPE, res.content_type)
                        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                        .header(header::ACCESS_CONTROL_ALLOW_METHODS, "GET, HEAD, OPTIONS")
                        .header(header::ACCESS_CONTROL_ALLOW_HEADERS, "Range, Content-Type")
                        .header(
                            header::ACCESS_CONTROL_EXPOSE_HEADERS,
                            "Content-Range, Accept-Ranges, Content-Length, Content-Type",
                        )
                        .header(header::CACHE_CONTROL, "no-store");
                    if let Some(len) = res.content_length {
                        rb = rb.header(header::CONTENT_LENGTH, len.to_string());
                    }
                    if res.accept_ranges {
                        rb = rb.header(header::ACCEPT_RANGES, "bytes");
                    }
                    if let Some(cr) = res.content_range {
                        rb = rb.header(header::CONTENT_RANGE, cr);
                    }
                    rb.body(Cow::Owned(res.body))
                        .unwrap_or_else(|_| Response::new(Cow::Borrowed(&[][..])))
                })
                .with_ipc_handler(move |req| {
                    let body = req.body().as_str();
                    if body == "glimpse:ready" {
                        if exp_ipc.load(Ordering::Acquire) {
                            let cur_gen = load_ipc.load(Ordering::Acquire);
                            ready_ipc.store(cur_gen, Ordering::Release);
                            wake_ipc.notify();
                        }
                    } else if let Some(ev) = parse_webview_ipc_emit(body)
                        && let Ok(mut queue) = events_ipc.lock()
                    {
                        if queue.len() >= MAX_QUEUED_IPC_EVENTS {
                            queue.pop_front();
                        }
                        queue.push_back(ev);
                        wake_ipc.notify();
                    }
                })
                .with_on_page_load_handler(move |event, _url| {
                    if matches!(event, PageLoadEvent::Finished)
                        && exp_nav.load(Ordering::Acquire)
                        && !ipc_only_nav.load(Ordering::Acquire)
                    {
                        let cur_gen = load_nav.load(Ordering::Acquire);
                        ready_nav.store(cur_gen, Ordering::Release);
                        wake_nav.notify();
                    }
                });

            let builder = match target {
                WebViewTarget::LocalFile(p) => builder.with_url(path_to_file_url(p)),
                WebViewTarget::Url(u) => builder.with_url(u.as_str()),
                WebViewTarget::Html { .. } => builder.with_url(local_page_url(gen_id)),
            };

            match builder.build_as_child(window) {
                Ok(wv) => {
                    self.webview = Some(wv);
                    self.visible = false;
                    self.hidden_since = None;
                    self.active_target = Some(target.clone());
                    self.last_asset_path = active_asset.map(Path::to_path_buf);
                    self.last_bounds = Some(rect_tuple);
                    self.last_bg = Some(bg_rgba);
                    self.last_error = None;
                    self.pending_reveal_since = Some(Instant::now());
                }
                Err(err) => {
                    warn!(error = %err, "failed to create native child WebView");
                    self.expecting_content.store(false, Ordering::Release);
                    self.pending_reveal_since = None;
                    self.last_error = Some(err.to_string());
                }
            }
        }

        fn stage_local_state(
            &self,
            target: &WebViewTarget,
            active_asset: Option<&Path>,
            gen_id: u64,
        ) {
            if let Ok(mut guard) = self.shared_asset.lock() {
                *guard = active_asset.map(Path::to_path_buf);
            }
            if let Ok(mut guard) = self.shared_html.lock() {
                match target {
                    WebViewTarget::Html { html, .. } => {
                        *guard = inject_local_bridge_script(html, gen_id);
                    }
                    _ => guard.clear(),
                }
            }
        }
    }

    fn persistent_webview_data_dir() -> Option<PathBuf> {
        #[cfg(target_os = "windows")]
        {
            std::env::var_os("LOCALAPPDATA")
                .map(|dir| PathBuf::from(dir).join("Glimpse").join("webview2"))
        }
        #[cfg(target_os = "macos")]
        {
            std::env::var_os("HOME").map(|dir| {
                PathBuf::from(dir)
                    .join("Library")
                    .join("Caches")
                    .join("dev.glimpse")
                    .join("webview")
            })
        }
    }

    fn path_to_file_url(path: &str) -> String {
        super::encode_path_to_file_url(path)
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod native {
    use std::{path::Path, sync::Arc, time::Duration};

    use gpui_kit::{Bounds, Pixels, Window};

    use super::WebViewTarget;
    use crate::ipc_queue::AsyncWakeSignal;

    pub struct NativeWebViewHost;

    impl NativeWebViewHost {
        pub fn new(_wake: Arc<AsyncWakeSignal>) -> Self {
            Self
        }

        pub const fn is_supported() -> bool {
            false
        }

        pub fn last_error(&self) -> Option<&str> {
            None
        }

        pub fn is_visible(&self) -> bool {
            false
        }

        pub fn is_pending_reveal(&self) -> bool {
            false
        }

        pub fn has_instance(&self) -> bool {
            false
        }

        pub fn reap_remaining(&self, _max_idle: Duration) -> Option<Duration> {
            None
        }

        pub fn drain_events(&self) -> Vec<(String, Option<String>)> {
            Vec::new()
        }

        pub fn eval_script(&self, _script: &str) {}

        pub fn hide_soft(&mut self) {}

        pub fn hide_and_clear(&mut self) {}

        pub fn reap_if_idle(&mut self, _max_idle: Duration) -> bool {
            false
        }

        pub fn destroy(&mut self) {}

        pub fn sync(
            &mut self,
            _window: &Window,
            _target: Option<&WebViewTarget>,
            _active_asset: Option<&Path>,
            _bounds: Bounds<Pixels>,
            _bg_rgba: (u8, u8, u8, u8),
        ) {
        }
    }
}

/// Non-destructive CSS Custom Highlight API find-in-page script injected into every WebView page
/// (`LocalFile`, `Html`, `Url`). Supports case sensitivity, whole word, regex, Shadow DOM, live
/// match counters over `window.ipc.postMessage`, and intercepts `Ctrl/Cmd+F` to open Glimpse's
/// native docked search bar instead of the browser popup.
#[cfg_attr(not(any(target_os = "windows", target_os = "macos")), allow(dead_code))]
pub const WEBVIEW_FIND_INIT_SCRIPT: &str = r#"(function(){
if (window.__glimpseFindInstalled) return;
window.__glimpseFindInstalled = true;
const SKIP_TAGS = new Set(['SCRIPT','STYLE','NOSCRIPT','TEMPLATE','TITLE','HEAD']);
const MAX_MATCHES = 2000;
let ranges = [];
let activeIdx = 0;
let lastQuery = '';

function postEmit(id, payload) {
  try {
    if (window.ipc && typeof window.ipc.postMessage === 'function') {
      const obj = payload === undefined ? { event_id: id } : { event_id: id, payload: String(payload) };
      window.ipc.postMessage('glimpse:emit:' + JSON.stringify(obj));
    }
  } catch (_) {}
}

function ensureStyle() {
  if (document.getElementById('__glimpse_find_style')) return;
  const st = document.createElement('style');
  st.id = '__glimpse_find_style';
  st.textContent = '::highlight(glimpse-find){background:rgba(250,204,21,0.42);color:inherit;}' +
    '::highlight(glimpse-find-active){background:rgba(249,115,22,0.78);color:#fff;}';
  (document.head || document.documentElement).appendChild(st);
}

function isHidden(el) {
  if (!el || el.nodeType !== 1) return false;
  const tag = el.tagName;
  if (SKIP_TAGS.has(tag)) return true;
  if (el.hidden) return true;
  try {
    const cs = window.getComputedStyle(el);
    if (cs && (cs.display === 'none' || cs.visibility === 'hidden')) return true;
  } catch (_) {}
  return false;
}

function collectTextNodes(root, out) {
  if (!root) return;
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
  let node = walker.nextNode();
  while (node) {
    if (node.nodeType === 1) {
      if (isHidden(node)) {
        // Skip subtree
        let next = node.nextSibling;
        let cur = node;
        while (!next && cur && cur !== root) {
          cur = cur.parentNode;
          next = cur ? cur.nextSibling : null;
        }
        if (!next) break;
        walker.currentNode = next;
        node = next;
        continue;
      }
      if (node.shadowRoot) collectTextNodes(node.shadowRoot, out);
    } else if (node.nodeType === 3) {
      const parent = node.parentElement;
      if (node.nodeValue && node.nodeValue.trim().length > 0 && (!parent || !isHidden(parent))) {
        out.push(node);
      }
    }
    node = walker.nextNode();
  }
}

function escapeRe(s) {
  return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function applyHighlights() {
  if (typeof CSS !== 'undefined' && CSS.highlights && typeof Highlight !== 'undefined') {
    ensureStyle();
    if (ranges.length === 0) {
      CSS.highlights.delete('glimpse-find');
      CSS.highlights.delete('glimpse-find-active');
      return;
    }
    CSS.highlights.set('glimpse-find', new Highlight(...ranges));
    const act = ranges[activeIdx];
    if (act) {
      CSS.highlights.set('glimpse-find-active', new Highlight(act));
    }
  } else {
    try {
      const sel = window.getSelection && window.getSelection();
      if (sel) {
        sel.removeAllRanges();
        if (ranges[activeIdx]) sel.addRange(ranges[activeIdx]);
      }
    } catch (_) {}
  }
}

function scrollToActive() {
  const r = ranges[activeIdx];
  if (!r) return;
  try {
    const rect = r.getBoundingClientRect();
    if (rect && (rect.width > 0 || rect.height > 0)) {
      const targetY = window.scrollY + rect.top - window.innerHeight * 0.4;
      window.scrollTo(0, Math.max(0, targetY));
      return;
    }
  } catch (_) {}
  try {
    const el = r.startContainer && r.startContainer.parentElement;
    if (el && typeof el.scrollIntoView === 'function') {
      el.scrollIntoView({ block: 'center', inline: 'nearest' });
    }
  } catch (_) {}
}

function report(err) {
  postEmit('__web_find_state__', JSON.stringify({
    total: ranges.length,
    active: ranges.length > 0 ? activeIdx : 0,
    error: err || null
  }));
}

window.__glimpseFindClear = function() {
  ranges = [];
  activeIdx = 0;
  lastQuery = '';
  if (typeof CSS !== 'undefined' && CSS.highlights) {
    CSS.highlights.delete('glimpse-find');
    CSS.highlights.delete('glimpse-find-active');
  } else {
    try {
      const sel = window.getSelection && window.getSelection();
      if (sel) sel.removeAllRanges();
    } catch (_) {}
  }
  report(null);
};

window.__glimpseFind = function(query, opts) {
  opts = opts || {};
  lastQuery = query || '';
  ranges = [];
  activeIdx = 0;
  if (!lastQuery) {
    window.__glimpseFindClear();
    return;
  }
  let pat = opts.useRegex ? lastQuery : escapeRe(lastQuery);
  if (opts.wholeWord) pat = '\\b(?:' + pat + ')\\b';
  let re;
  try {
    re = new RegExp(pat, opts.caseSensitive ? 'g' : 'gi');
  } catch (e) {
    applyHighlights();
    report(String(e && e.message ? e.message : e));
    return;
  }
  const nodes = [];
  collectTextNodes(document.body || document.documentElement, nodes);
  for (let i = 0; i < nodes.length && ranges.length < MAX_MATCHES; i++) {
    const tn = nodes[i];
    const txt = tn.nodeValue || '';
    re.lastIndex = 0;
    let m;
    while ((m = re.exec(txt)) !== null && ranges.length < MAX_MATCHES) {
      if (m[0].length === 0) {
        re.lastIndex++;
        continue;
      }
      const r = document.createRange();
      r.setStart(tn, m.index);
      r.setEnd(tn, m.index + m[0].length);
      ranges.push(r);
    }
  }
  applyHighlights();
  scrollToActive();
  report(null);
};

window.__glimpseFindStep = function(delta) {
  if (ranges.length === 0) {
    return;
  }
  activeIdx = ((activeIdx + (delta || 1)) % ranges.length + ranges.length) % ranges.length;
  applyHighlights();
  scrollToActive();
  report(null);
};

window.addEventListener('keydown', function(e) {
  if ((e.ctrlKey || e.metaKey) && !e.altKey && (e.key === 'f' || e.key === 'F')) {
    e.preventDefault();
    e.stopPropagation();
    postEmit('__open_search__');
  } else if (e.key === 'Escape' && lastQuery) {
    postEmit('__close_search__');
  }
}, true);
})();"#;

/// Safely builds a JS invocation for `window.__glimpseFind(query, opts)` using JSON serialization.
pub fn build_webview_find_script(
    query: &str,
    case_sensitive: bool,
    whole_word: bool,
    use_regex: bool,
) -> String {
    let q_json = serde_json::to_string(query).unwrap_or_else(|_| "\"\"".to_string());
    format!(
        "window.__glimpseFind && window.__glimpseFind({q_json}, {{caseSensitive:{case_sensitive},wholeWord:{whole_word},useRegex:{use_regex}}});"
    )
}

/// Safely builds a JS invocation to step WebView search matches forward or backward.
pub fn build_webview_find_step_script(delta: isize) -> String {
    format!("window.__glimpseFindStep && window.__glimpseFindStep({delta});")
}

/// Safely builds a JS invocation to clear all WebView search highlights.
pub const WEBVIEW_FIND_CLEAR_SCRIPT: &str =
    "window.__glimpseFindClear && window.__glimpseFindClear();";

/// Zero-dependency RFC 4648 Base64 decoder used for `__save_base64__` WebView screenshot exports.
pub fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let raw = input.split_once(",").map_or(input, |(_, b64)| b64);
    let mut vals = Vec::with_capacity(raw.len());
    let mut padding = 0usize;
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' => vals.push(b - b'A'),
            b'a'..=b'z' => vals.push(b - b'a' + 26),
            b'0'..=b'9' => vals.push(b - b'0' + 52),
            b'+' | b'-' => vals.push(62),
            b'/' | b'_' => vals.push(63),
            b'=' => {
                padding += 1;
                vals.push(0);
            }
            b' ' | b'\n' | b'\r' | b'\t' => continue,
            _ => return None,
        }
    }
    if !vals.len().is_multiple_of(4) || padding > 2 {
        return None;
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for chunk in vals.as_chunks::<4>().0 {
        let n = ((chunk[0] as u32) << 18)
            | ((chunk[1] as u32) << 12)
            | ((chunk[2] as u32) << 6)
            | (chunk[3] as u32);
        out.push(((n >> 16) & 0xFF) as u8);
        out.push(((n >> 8) & 0xFF) as u8);
        out.push((n & 0xFF) as u8);
    }
    for _ in 0..padding {
        out.pop();
    }
    Some(out)
}

#[cfg(any(target_os = "windows", target_os = "macos", test))]
fn encode_path_to_file_url(path: &str) -> String {
    use std::fmt::Write;

    let normalized = path.replace('\\', "/");
    let mut encoded = String::with_capacity(normalized.len() + 24);
    if normalized.starts_with('/') {
        encoded.push_str("file://");
    } else {
        encoded.push_str("file:///");
    }
    for byte in normalized.bytes() {
        let unreserved =
            byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b':' | b'-' | b'_' | b'.' | b'~');
        if unreserved {
            encoded.push(byte as char);
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

pub use native::NativeWebViewHost;

#[cfg(test)]
mod tests {
    use std::fs;

    use gpui_kit::{Hsla, rgb};

    use super::{
        WEBVIEW_FIND_CLEAR_SCRIPT, build_webview_find_script, build_webview_find_step_script,
        decode_base64, encode_path_to_file_url, hsla_to_bg_rgba_and_hex,
        local_protocol::{
            MAX_RANGE_CHUNK_BYTES, handle_local_request, inject_local_bridge_script,
            parse_byte_range, parse_webview_ipc_emit, resolve_sibling_path,
        },
    };

    #[test]
    fn encodes_windows_and_unicode_paths_to_valid_file_urls() {
        assert_eq!(
            encode_path_to_file_url(r"C:\Users\Demo\测试 page#1.html"),
            "file:///C:/Users/Demo/%E6%B5%8B%E8%AF%95%20page%231.html"
        );
        assert_eq!(
            encode_path_to_file_url("/Users/demo/docs/index.html"),
            "file:///Users/demo/docs/index.html"
        );
    }

    #[test]
    fn converts_hsla_theme_color_to_opaque_rgba_and_css_hex() {
        let (rgba, hex) = hsla_to_bg_rgba_and_hex(Hsla::from(rgb(0x18181B)));
        assert_eq!(rgba, (0x18, 0x18, 0x1B, 255));
        assert_eq!(hex, "#18181b");

        let (white_rgba, white_hex) = hsla_to_bg_rgba_and_hex(Hsla::from(rgb(0xFFFFFF)));
        assert_eq!(white_rgba, (255, 255, 255, 255));
        assert_eq!(white_hex, "#ffffff");
    }

    #[test]
    fn parses_http_byte_ranges_and_caps_large_open_ended_slices() {
        assert_eq!(parse_byte_range("bytes=0-1023", 4096), Some((0, 1023)));
        assert_eq!(parse_byte_range("bytes=1024-", 4096), Some((1024, 4095)));
        assert_eq!(parse_byte_range("bytes=-512", 4096), Some((3584, 4095)));
        assert_eq!(
            parse_byte_range("bytes=0-", 50_000_000),
            Some((0, MAX_RANGE_CHUNK_BYTES - 1))
        );
        assert_eq!(parse_byte_range("bytes=5000-6000", 4096), None);
        assert_eq!(parse_byte_range("bytes=100-50", 4096), None);
        assert_eq!(parse_byte_range("bytes=0-0", 0), None);
    }

    #[test]
    fn local_protocol_streams_ranges_and_blocks_sibling_traversal() {
        let dir = std::env::temp_dir().join(format!("glimpse-wv-proto-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        let target = dir.join("clip.mp4");
        let sibling = dir.join("sub").join("tex 1.png");
        fs::write(&target, b"0123456789abcdef").unwrap();
        fs::write(&sibling, b"PNGDATA").unwrap();

        let r206 = handle_local_request("GET", "/target", Some("bytes=4-9"), "", Some(&target));
        assert_eq!(r206.status, 206);
        assert_eq!(r206.content_type, "video/mp4");
        assert_eq!(r206.content_length, Some(6));
        assert_eq!(r206.content_range.as_deref(), Some("bytes 4-9/16"));
        assert!(r206.accept_ranges);
        assert_eq!(r206.body, b"456789");

        let head = handle_local_request("HEAD", "/target", None, "", Some(&target));
        assert_eq!(head.status, 200);
        assert_eq!(head.content_length, Some(16));
        assert!(head.accept_ranges);
        assert!(head.body.is_empty());

        let r416 = handle_local_request("GET", "/target", Some("bytes=99-120"), "", Some(&target));
        assert_eq!(r416.status, 416);

        let rsib = handle_local_request("GET", "/sibling/sub/tex%201.png", None, "", Some(&target));
        assert_eq!(rsib.status, 200);
        assert_eq!(rsib.content_type, "image/png");
        assert_eq!(rsib.body, b"PNGDATA");

        assert!(resolve_sibling_path(&target, "../etc/passwd").is_none());
        let r403 = handle_local_request("GET", "/sibling/../secret", None, "", Some(&target));
        assert_eq!(r403.status, 403);

        let page = handle_local_request("GET", "/__page", None, "<h1>ok</h1>", Some(&target));
        assert_eq!(page.status, 200);
        assert_eq!(page.content_length, Some(11));
        assert_eq!(page.body, b"<h1>ok</h1>");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn injects_local_bridge_script_and_parses_bidirectional_ipc_events() {
        let out = inject_local_bridge_script("<html><head><title>x</title></head></html>", 42);
        assert!(out.contains(r#"window.__GLIMPSE_TARGET_URL__="/target?v=42""#));
        assert!(out.contains(r#"window.__GLIMPSE_BASE_URL__="/sibling/""#));
        assert!(out.contains("window.glimpse={emit:"));
        assert!(out.starts_with("<html><head><script>"));

        let parsed = parse_webview_ipc_emit(
            r#"glimpse:emit:{"event_id":"__save_base64__","payload":"{\"name\":\"shot.png\"}"}"#,
        );
        assert_eq!(
            parsed,
            Some((
                "__save_base64__".to_string(),
                Some(r#"{"name":"shot.png"}"#.to_string())
            ))
        );
        assert_eq!(parse_webview_ipc_emit("glimpse:ready"), None);
        assert_eq!(
            parse_webview_ipc_emit(r#"glimpse:emit:{"event_id":"   "}"#),
            None
        );
    }

    #[test]
    fn decodes_standard_and_data_url_base64() {
        assert_eq!(
            decode_base64("SGVsbG8h").as_deref(),
            Some(b"Hello!".as_slice())
        );
        assert_eq!(
            decode_base64("data:image/png;base64,SGVsbG8=").as_deref(),
            Some(b"Hello".as_slice())
        );
        assert_eq!(decode_base64("not!valid!b64"), None);
    }

    #[test]
    fn builds_safe_webview_find_and_step_scripts() {
        let find_js = build_webview_find_script("hello \"world\"", true, false, true);
        assert!(find_js.contains("__glimpseFind"));
        assert!(find_js.contains(r#""hello \"world\"""#));
        assert!(find_js.contains("caseSensitive:true,wholeWord:false,useRegex:true"));

        let step_js = build_webview_find_step_script(-1);
        assert!(step_js.contains("__glimpseFindStep"));
        assert!(step_js.contains("-1"));
        assert!(WEBVIEW_FIND_CLEAR_SCRIPT.contains("__glimpseFindClear"));
    }
}
