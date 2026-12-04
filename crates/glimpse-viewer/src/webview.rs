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

        pub fn has_instance(&self) -> bool {
            false
        }

        pub fn eval_script(&self, _script: &str) {}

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

/// Builds a self-contained, browser-grade interactive SVG stage HTML document for WebView2/WKWebView.
///
/// Parses the raw SVG via `DOMParser('image/svg+xml')` so `<foreignObject>` HTML labels (Mermaid,
/// draw.io, Excalidraw), `<style>`, CSS variables, CDATA blocks, and vector zooming render with
/// 100% browser fidelity while exposing `window.__glimpseSvg` controls to the GPUI toolbar.
pub fn build_interactive_svg_html(svg_bytes: &[u8], checkerboard: bool, is_dark: bool) -> String {
    let raw_svg = String::from_utf8_lossy(svg_bytes);
    let json_svg = serde_json::to_string(raw_svg.as_ref())
        .unwrap_or_else(|_| "\"\"".to_string())
        .replace("</", "<\\/")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
    let bg_color = if is_dark { "#16181D" } else { "#FFFFFF" };
    let body_class = if checkerboard { "checkerboard" } else { "" };

    format!(
        r##"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<style>
  html, body {{
    margin: 0;
    padding: 0;
    width: 100%;
    height: 100%;
    overflow: hidden;
    background: {bg_color};
    user-select: none;
    -webkit-user-select: none;
    font-family: system-ui, -apple-system, "Segoe UI", sans-serif;
  }}
  body.checkerboard {{
    background-color: #f5f6f8;
    background-image:
      linear-gradient(45deg, #d4d8df 25%, transparent 25%),
      linear-gradient(-45deg, #d4d8df 25%, transparent 25%),
      linear-gradient(45deg, transparent 75%, #d4d8df 75%),
      linear-gradient(-45deg, transparent 75%, #d4d8df 75%);
    background-size: 28px 28px;
    background-position: 0 0, 0 14px, 14px -14px, -14px 0;
  }}
  #stage {{
    position: fixed;
    inset: 0;
    overflow: hidden;
    cursor: grab;
    display: flex;
    align-items: center;
    justify-content: center;
  }}
  #stage.dragging {{
    cursor: grabbing;
  }}
  #canvas {{
    transform-origin: 0 0;
    will-change: transform;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }}
  #canvas > svg {{
    display: block;
    max-width: none !important;
    max-height: none !important;
  }}
  #hud {{
    position: fixed;
    right: 12px;
    bottom: 12px;
    padding: 4px 10px;
    border-radius: 999px;
    font-size: 11px;
    font-weight: 500;
    background: rgba(15, 23, 42, 0.72);
    color: #f8fafc;
    pointer-events: none;
    opacity: 0;
    transition: opacity 0.18s ease;
  }}
  #hud.show {{
    opacity: 1;
  }}
</style>
</head>
<body class="{body_class}">
  <div id="stage"><div id="canvas"></div></div>
  <div id="hud"></div>
  <script>
  (() => {{
    const RAW_SVG = {json_svg};
    const STEPS = [15, 25, 33, 50, 67, 75, 100, 125, 150, 200, 300, 400, 600, 800];
    const stage = document.getElementById('stage');
    const canvas = document.getElementById('canvas');
    const hud = document.getElementById('hud');

    let svgEl = null;
    let baseW = 800;
    let baseH = 600;
    let scale = 1;
    let fitScale = 1;
    let panX = 0;
    let panY = 0;
    let rotation = 0;
    let dragging = false;
    let dragX = 0;
    let dragY = 0;
    let panOriginX = 0;
    let panOriginY = 0;
    let hudTimer = null;

    function showHud(msg) {{
      hud.textContent = msg;
      hud.classList.add('show');
      if (hudTimer) clearTimeout(hudTimer);
      hudTimer = setTimeout(() => hud.classList.remove('show'), 900);
    }}

    function parseNum(v) {{
      if (!v) return null;
      const s = String(v).trim();
      if (!s || s.endsWith('%')) return null;
      const n = parseFloat(s);
      return Number.isFinite(n) && n > 0 ? n : null;
    }}

    function mountSvg() {{
      try {{
        const doc = new DOMParser().parseFromString(RAW_SVG, 'image/svg+xml');
        const hasErr = doc.querySelector('parsererror');
        if (!hasErr && doc.documentElement && doc.documentElement.tagName.toLowerCase() === 'svg') {{
          svgEl = document.importNode(doc.documentElement, true);
          canvas.appendChild(svgEl);
        }}
      }} catch (_) {{}}

      if (!svgEl) {{
        canvas.innerHTML = RAW_SVG;
        svgEl = canvas.querySelector('svg');
      }}
      if (!svgEl) return;

      let w = parseNum(svgEl.getAttribute('width'));
      let h = parseNum(svgEl.getAttribute('height'));
      const vb = svgEl.getAttribute('viewBox');
      if (vb) {{
        const parts = vb.trim().split(/[\s,]+/).map(Number);
        if (parts.length === 4 && parts[2] > 0 && parts[3] > 0) {{
          if (!w) w = parts[2];
          if (!h) h = parts[3];
        }}
      }}
      if ((!w || !h) && typeof svgEl.getBBox === 'function') {{
        try {{
          const bb = svgEl.getBBox();
          if (bb.width > 0 && bb.height > 0) {{
            if (!w) w = bb.width;
            if (!h) h = bb.height;
          }}
        }} catch (_) {{}}
      }}
      baseW = Math.max(16, w || 800);
      baseH = Math.max(16, h || 600);
      svgEl.setAttribute('width', String(baseW));
      svgEl.setAttribute('height', String(baseH));
      svgEl.style.width = baseW + 'px';
      svgEl.style.height = baseH + 'px';
      fitToStage(false);
    }}

    function rotatedDims() {{
      const odd = (rotation % 180) !== 0;
      return odd ? [baseH, baseW] : [baseW, baseH];
    }}

    function applyTransform() {{
      const sw = stage.clientWidth || window.innerWidth || 800;
      const sh = stage.clientHeight || window.innerHeight || 600;
      const cx = sw * 0.5 + panX;
      const cy = sh * 0.5 + panY;
      canvas.style.position = 'absolute';
      canvas.style.left = '0px';
      canvas.style.top = '0px';
      canvas.style.transform =
        `translate(${{cx}}px, ${{cy}}px) rotate(${{rotation}}deg) scale(${{scale}}) translate(${{-baseW * 0.5}}px, ${{-baseH * 0.5}}px)`;
    }}

    function fitToStage(announce) {{
      const sw = Math.max(64, (stage.clientWidth || window.innerWidth || 800) - 24);
      const sh = Math.max(64, (stage.clientHeight || window.innerHeight || 600) - 24);
      const [rw, rh] = rotatedDims();
      fitScale = Math.min(sw / rw, sh / rh, 1.0);
      if (!Number.isFinite(fitScale) || fitScale <= 0) fitScale = 1.0;
      scale = fitScale;
      panX = 0;
      panY = 0;
      applyTransform();
      if (announce) showHud('Fit');
    }}

    function zoomToScale(nextScale, anchorX, anchorY) {{
      const clamped = Math.max(0.15, Math.min(8.0, nextScale));
      const sw = stage.clientWidth || window.innerWidth || 800;
      const sh = stage.clientHeight || window.innerHeight || 600;
      if (anchorX != null && anchorY != null && scale > 0.001) {{
        const relX = anchorX - sw * 0.5;
        const relY = anchorY - sh * 0.5;
        const ratio = 1 - clamped / scale;
        panX += (relX - panX) * ratio;
        panY += (relY - panY) * ratio;
      }}
      scale = clamped;
      applyTransform();
      showHud(Math.round(scale * 100) + '%');
    }}

    function stepZoom(dir, anchorX, anchorY) {{
      const curPct = Math.round(scale * 100);
      let nextPct;
      if (dir > 0) {{
        nextPct = STEPS.find(s => s > curPct + 2) || STEPS[STEPS.length - 1];
      }} else {{
        nextPct = [...STEPS].reverse().find(s => s < curPct - 2) || STEPS[0];
      }}
      zoomToScale(nextPct / 100, anchorX, anchorY);
    }}

    stage.addEventListener('wheel', (e) => {{
      e.preventDefault();
      const factor = e.deltaY < 0 ? 1.16 : 1 / 1.16;
      zoomToScale(scale * factor, e.clientX, e.clientY);
    }}, {{ passive: false }});

    stage.addEventListener('mousedown', (e) => {{
      if (e.button !== 0) return;
      dragging = true;
      dragX = e.clientX;
      dragY = e.clientY;
      panOriginX = panX;
      panOriginY = panY;
      stage.classList.add('dragging');
    }});

    window.addEventListener('mousemove', (e) => {{
      if (!dragging) return;
      panX = panOriginX + (e.clientX - dragX);
      panY = panOriginY + (e.clientY - dragY);
      applyTransform();
    }});

    window.addEventListener('mouseup', () => {{
      if (!dragging) return;
      dragging = false;
      stage.classList.remove('dragging');
    }});

    stage.addEventListener('dblclick', () => fitToStage(true));
    window.addEventListener('resize', () => {{
      const atFit = Math.abs(scale - fitScale) < 0.005 && Math.abs(panX) < 1 && Math.abs(panY) < 1;
      if (atFit) fitToStage(false);
      else applyTransform();
    }});

    window.addEventListener('keydown', (e) => {{
      if (e.key === '+' || e.key === '=') {{ e.preventDefault(); stepZoom(1); }}
      else if (e.key === '-') {{ e.preventDefault(); stepZoom(-1); }}
      else if (e.key === '0') {{ e.preventDefault(); fitToStage(true); }}
      else if (e.key === 'r' || e.key === 'R') {{
        e.preventDefault();
        rotation = (rotation + 90) % 360;
        fitToStage(false);
        showHud(rotation + '°');
      }}
    }});

    window.__glimpseSvg = {{
      zoomBy: (dir) => stepZoom(dir),
      setZoomPercent: (pct) => zoomToScale(Math.max(15, Math.min(800, pct)) / 100),
      reset: () => fitToStage(true),
      setRotation: (deg) => {{
        rotation = ((deg % 360) + 360) % 360;
        fitToStage(false);
        showHud(rotation + '°');
      }},
      setCheckerboard: (enabled) => {{
        document.body.classList.toggle('checkerboard', !!enabled);
      }},
    }};

    mountSvg();
  }})();
  </script>
</body>
</html>"##
    )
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
    use super::{build_interactive_svg_html, encode_path_to_file_url};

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
    fn builds_safe_interactive_svg_html_escaping_script_close_tags() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 200"><foreignObject><div></script>中文</div></foreignObject></svg>"#.as_bytes();
        let html = build_interactive_svg_html(svg, true, false);
        assert!(html.contains("class=\"checkerboard\""));
        assert!(html.contains("window.__glimpseSvg"));
        assert!(html.contains("<\\/script>"));
        assert!(!html.contains("<div></script>"));
    }
}
