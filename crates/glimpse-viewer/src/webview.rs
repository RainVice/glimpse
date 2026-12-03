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
    use super::WebViewTarget;
    use gpui_kit::{Bounds, Pixels, Window};
    use tracing::warn;
    use wry::{
        Rect, WebView, WebViewBuilder,
        dpi::{LogicalPosition, LogicalSize},
    };

    pub struct NativeWebViewHost {
        webview: Option<WebView>,
        active_target: Option<WebViewTarget>,
        last_bounds: Option<(f64, f64, f64, f64)>,
        last_error: Option<String>,
    }

    impl NativeWebViewHost {
        pub fn new() -> Self {
            Self {
                webview: None,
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

        pub fn is_active(&self) -> bool {
            self.webview.is_some()
        }

        /// Destroys the embedded child WebView immediately, releasing its browser process/RAM.
        pub fn destroy(&mut self) {
            self.webview = None;
            self.active_target = None;
            self.last_bounds = None;
            self.last_error = None;
        }

        /// Creates, navigates, or repositions the embedded child WebView to match `bounds`.
        pub fn sync(
            &mut self,
            window: &Window,
            target: Option<&WebViewTarget>,
            bounds: Bounds<Pixels>,
        ) {
            let Some(target) = target else {
                self.destroy();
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
                return;
            }

            let builder = WebViewBuilder::new().with_bounds(rect);
            let builder = match target {
                WebViewTarget::LocalFile(p) => builder.with_url(path_to_file_url(p)),
                WebViewTarget::Url(u) => builder.with_url(u.as_str()),
                WebViewTarget::Html(html) => builder.with_html(html.as_str()),
            };

            match builder.build_as_child(window) {
                Ok(wv) => {
                    self.webview = Some(wv);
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

    fn path_to_file_url(path: &str) -> String {
        super::encode_path_to_file_url(path)
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
mod native {
    use super::WebViewTarget;
    use gpui_kit::{Bounds, Pixels, Window};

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

        pub fn is_active(&self) -> bool {
            false
        }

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
