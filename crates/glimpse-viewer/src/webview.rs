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
    /// Raw HTML string. When `wait_ipc_ready` is `true`, reveal waits until the document emits
    /// `window.ipc.postMessage('glimpse:ready')` (with a 260ms safety fallback).
    Html { html: String, wait_ipc_ready: bool },
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod native {
    use std::{
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicU64, Ordering},
        },
        time::{Duration, Instant},
    };

    use gpui_kit::{Bounds, Pixels, Window};
    use tracing::warn;
    use wry::{
        PageLoadEvent, Rect, WebContext, WebView, WebViewBuilder,
        dpi::{LogicalPosition, LogicalSize},
    };

    use super::WebViewTarget;

    /// Safety cap before revealing a hidden WebView even if an IPC/navigation callback never fires.
    const WEBVIEW_REVEAL_FALLBACK: Duration = Duration::from_millis(260);

    pub struct NativeWebViewHost {
        webview: Option<WebView>,
        web_context: WebContext,
        visible: bool,
        hidden_since: Option<Instant>,
        active_target: Option<WebViewTarget>,
        last_bounds: Option<(f64, f64, f64, f64)>,
        last_bg: Option<(u8, u8, u8, u8)>,
        last_error: Option<String>,
        load_gen: Arc<AtomicU64>,
        ready_gen: Arc<AtomicU64>,
        expecting_content: Arc<AtomicBool>,
        awaiting_ipc_ready: Arc<AtomicBool>,
        pending_reveal_since: Option<Instant>,
    }

    impl NativeWebViewHost {
        pub fn new() -> Self {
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
                last_bounds: None,
                last_bg: None,
                last_error: None,
                load_gen: Arc::new(AtomicU64::new(0)),
                ready_gen: Arc::new(AtomicU64::new(0)),
                expecting_content: Arc::new(AtomicBool::new(false)),
                awaiting_ipc_ready: Arc::new(AtomicBool::new(false)),
                pending_reveal_since: None,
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

        /// Executes a short JavaScript snippet in the active embedded WebView (no-op when hidden).
        pub fn eval_script(&self, script: &str) {
            if let Some(wv) = &self.webview
                && self.visible
                && let Err(err) = wv.evaluate_script(script)
            {
                warn!(error = %err, "failed to evaluate script in native WebView");
            }
        }

        /// Hides the warm child WebView and clears its DOM to `about:blank` without killing the
        /// underlying WebView2 / WKWebView process, making subsequent WebFrame opens instant (<30ms).
        pub fn hide(&mut self) {
            self.expecting_content.store(false, Ordering::Release);
            self.pending_reveal_since = None;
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
            self.webview = None;
            self.visible = false;
            self.hidden_since = None;
            self.active_target = None;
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
            bounds: Bounds<Pixels>,
            bg_rgba: (u8, u8, u8, u8),
        ) {
            let Some(target) = target else {
                self.hide();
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

            if let Some(wv) = &self.webview {
                if self.last_bounds != Some(rect_tuple) {
                    let _ = wv.set_bounds(rect);
                    self.last_bounds = Some(rect_tuple);
                }
                if self.last_bg != Some(bg_rgba) {
                    let _ = wv.set_background_color(bg_rgba);
                    self.last_bg = Some(bg_rgba);
                }

                if self.active_target.as_ref() != Some(target) {
                    if self.visible {
                        let _ = wv.set_visible(false);
                        self.visible = false;
                    }
                    self.load_gen.fetch_add(1, Ordering::AcqRel);
                    self.expecting_content.store(true, Ordering::Release);
                    self.awaiting_ipc_ready.store(wait_ipc, Ordering::Release);

                    let nav_res = match target {
                        WebViewTarget::LocalFile(p) => wv.load_url(&path_to_file_url(p)),
                        WebViewTarget::Url(u) => wv.load_url(u),
                        WebViewTarget::Html { html, .. } => wv.load_html(html),
                    };
                    if let Err(err) = nav_res {
                        warn!(error = %err, "failed to navigate native WebView");
                        self.expecting_content.store(false, Ordering::Release);
                        self.pending_reveal_since = None;
                        self.last_error = Some(err.to_string());
                    } else {
                        self.active_target = Some(target.clone());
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
                    if ready || fallback_elapsed {
                        let _ = wv.set_visible(true);
                        self.visible = true;
                        self.hidden_since = None;
                        self.pending_reveal_since = None;
                    }
                }
                return;
            }

            self.load_gen.fetch_add(1, Ordering::AcqRel);
            self.expecting_content.store(true, Ordering::Release);
            self.awaiting_ipc_ready.store(wait_ipc, Ordering::Release);

            let load_ipc = Arc::clone(&self.load_gen);
            let ready_ipc = Arc::clone(&self.ready_gen);
            let exp_ipc = Arc::clone(&self.expecting_content);

            let load_nav = Arc::clone(&self.load_gen);
            let ready_nav = Arc::clone(&self.ready_gen);
            let exp_nav = Arc::clone(&self.expecting_content);
            let ipc_only_nav = Arc::clone(&self.awaiting_ipc_ready);

            let builder = WebViewBuilder::new_with_web_context(&mut self.web_context)
                .with_bounds(rect)
                .with_visible(false)
                .with_focused(false)
                .with_background_color(bg_rgba)
                .with_ipc_handler(move |req| {
                    if req.body().as_str() == "glimpse:ready" && exp_ipc.load(Ordering::Acquire) {
                        let cur_gen = load_ipc.load(Ordering::Acquire);
                        ready_ipc.store(cur_gen, Ordering::Release);
                    }
                })
                .with_on_page_load_handler(move |event, _url| {
                    if matches!(event, PageLoadEvent::Finished)
                        && exp_nav.load(Ordering::Acquire)
                        && !ipc_only_nav.load(Ordering::Acquire)
                    {
                        let cur_gen = load_nav.load(Ordering::Acquire);
                        ready_nav.store(cur_gen, Ordering::Release);
                    }
                });

            let builder = match target {
                WebViewTarget::LocalFile(p) => builder.with_url(path_to_file_url(p)),
                WebViewTarget::Url(u) => builder.with_url(u.as_str()),
                WebViewTarget::Html { html, .. } => builder.with_html(html.as_str()),
            };

            match builder.build_as_child(window) {
                Ok(wv) => {
                    self.webview = Some(wv);
                    self.visible = false;
                    self.hidden_since = None;
                    self.active_target = Some(target.clone());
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
    use std::time::Duration;

    use gpui_kit::{Bounds, Pixels, Window};

    use super::WebViewTarget;

    pub struct NativeWebViewHost;

    impl NativeWebViewHost {
        pub fn new() -> Self {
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

        pub fn eval_script(&self, _script: &str) {}

        pub fn hide(&mut self) {}

        pub fn reap_if_idle(&mut self, _max_idle: Duration) -> bool {
            false
        }

        pub fn destroy(&mut self) {}

        pub fn sync(
            &mut self,
            _window: &Window,
            _target: Option<&WebViewTarget>,
            _bounds: Bounds<Pixels>,
            _bg_rgba: (u8, u8, u8, u8),
        ) {
        }
    }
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
    use gpui_kit::{Hsla, rgb};

    use super::{encode_path_to_file_url, hsla_to_bg_rgba_and_hex};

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
}
