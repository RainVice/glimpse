/// What content the embedded native WebView should render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebViewTarget {
    /// Local HTML file path (loaded via `file:///` so relative CSS/JS/images resolve natively).
    LocalFile(String),
    /// Remote HTTP/HTTPS URL (e.g. `.url` internet shortcut).
    Url(String),
    /// Raw HTML document string (e.g. extracted `.mhtml` or archive HTML entry).
    Html(String),
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod native {
    use std::{
        path::PathBuf,
        time::{Duration, Instant},
    };

    use gpui_kit::{Bounds, Pixels, Window};
    use tracing::warn;
    use wry::{
        Rect, WebContext, WebView, WebViewBuilder,
        dpi::{LogicalPosition, LogicalSize},
    };

    use super::WebViewTarget;

    pub struct NativeWebViewHost {
        webview: Option<WebView>,
        web_context: WebContext,
        visible: bool,
        hidden_since: Option<Instant>,
        active_target: Option<WebViewTarget>,
        last_bounds: Option<(f64, f64, f64, f64)>,
        last_error: Option<String>,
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
                last_error: None,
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

        /// Hides the warm child WebView and clears its DOM to `about:blank` without killing the
        /// underlying WebView2 / WKWebView process, making subsequent HTML opens instant (<30ms).
        pub fn hide(&mut self) {
            if let Some(wv) = &self.webview
                && self.visible
            {
                let _ = wv.set_visible(false);
                let _ = wv.load_url("about:blank");
                self.visible = false;
                self.active_target = None;
                self.hidden_since = Some(Instant::now());
            }
        }

        /// Releases the hidden WebView process & RAM once idle longer than `max_idle`.
        pub fn reap_if_idle(&mut self, max_idle: Duration) {
            if !self.visible
                && self.webview.is_some()
                && self.hidden_since.is_some_and(|t| t.elapsed() >= max_idle)
            {
                self.destroy();
            }
        }

        /// Destroys the embedded child WebView immediately, releasing its browser process/RAM.
        pub fn destroy(&mut self) {
            self.webview = None;
            self.visible = false;
            self.hidden_since = None;
            self.active_target = None;
            self.last_bounds = None;
            self.last_error = None;
        }

        /// Creates, reuses, navigates, or repositions the embedded child WebView to match `bounds`.
        pub fn sync(
            &mut self,
            window: &Window,
            target: Option<&WebViewTarget>,
            bounds: Bounds<Pixels>,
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

            if let Some(wv) = &self.webview {
                if self.last_bounds != Some(rect_tuple) {
                    let _ = wv.set_bounds(rect);
                    self.last_bounds = Some(rect_tuple);
                }
                if self.active_target.as_ref() != Some(target) {
                    let nav_res = match target {
                        WebViewTarget::LocalFile(p) => wv.load_url(&path_to_file_url(p)),
                        WebViewTarget::Url(u) => wv.load_url(u),
                        WebViewTarget::Html(html) => wv.load_html(html),
                    };
                    if let Err(err) = nav_res {
                        warn!(error = %err, "failed to navigate native WebView");
                        self.last_error = Some(err.to_string());
                    } else {
                        self.active_target = Some(target.clone());
                        self.last_error = None;
                    }
                }
                if !self.visible {
                    let _ = wv.set_visible(true);
                    self.visible = true;
                    self.hidden_since = None;
                }
                return;
            }

            let builder =
                WebViewBuilder::new_with_web_context(&mut self.web_context).with_bounds(rect);
            let builder = match target {
                WebViewTarget::LocalFile(p) => builder.with_url(path_to_file_url(p)),
                WebViewTarget::Url(u) => builder.with_url(u.as_str()),
                WebViewTarget::Html(html) => builder.with_html(html.as_str()),
            };

            match builder.build_as_child(window) {
                Ok(wv) => {
                    self.webview = Some(wv);
                    self.visible = true;
                    self.hidden_since = None;
                    self.active_target = Some(target.clone());
                    self.last_bounds = Some(rect_tuple);
                    self.last_error = None;
                }
                Err(err) => {
                    warn!(error = %err, "failed to create native child WebView");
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

        pub fn hide(&mut self) {}

        pub fn reap_if_idle(&mut self, _max_idle: Duration) {}

        pub fn destroy(&mut self) {}

        pub fn sync(
            &mut self,
            _window: &Window,
            _target: Option<&WebViewTarget>,
            _bounds: Bounds<Pixels>,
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
    use super::encode_path_to_file_url;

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
}
