/// Opaque RGB surface color matching the GPUI checkerboard light tile (`#F5F6F8`).
pub const CHECKERBOARD_BG_RGBA: (u8, u8, u8, u8) = (0xF5, 0xF6, 0xF8, 255);

/// Converts a GPUI [`gpui_kit::Hsla`] theme surface color into an opaque `(r, g, b, 255)` tuple
/// for WebView2/WKWebView `with_background_color` and a matching CSS `#rrggbb` hex string.
pub fn hsla_to_bg_rgba_and_hex(color: gpui_kit::Hsla) -> ((u8, u8, u8, u8), String) {
    let rgb = color.to_rgb();
    let r = (rgb.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgb.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgb.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    ((r, g, b, 255), format!("#{r:02x}{g:02x}{b:02x}"))
}

/// What content the embedded native WebView should render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WebViewTarget {
    /// Local HTML file path (loaded via `file:///` so relative CSS/JS/images resolve natively).
    LocalFile(String),
    /// Remote HTTP/HTTPS URL (e.g. `.url` internet shortcut).
    Url(String),
    /// Raw HTML document string (e.g. extracted `.mhtml` or archive HTML entry).
    Html(String),
    /// Interactive lossless vector SVG stage HTML that emits `window.ipc.postMessage('glimpse:ready')`
    /// once DOM mounting and initial fit layout complete so reveal is strictly zero-flash.
    SvgHtml(String),
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
mod native {
    use std::{
        path::PathBuf,
        sync::{
            Arc,
            atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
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
        svg_zoom_pct: Arc<AtomicU32>,
        svg_zoom_dirty: Arc<AtomicBool>,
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
                svg_zoom_pct: Arc::new(AtomicU32::new(0)),
                svg_zoom_dirty: Arc::new(AtomicBool::new(false)),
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

        /// Live zoom percentage reported by the embedded WebView SVG stage (`None` = Fit).
        pub fn svg_zoom_percent(&self) -> Option<u32> {
            let pct = self.svg_zoom_pct.load(Ordering::Acquire);
            (pct > 0).then_some(pct)
        }

        /// Returns `true` once whenever WebView SVG zoom changed so the host toolbar repaints.
        pub fn take_svg_zoom_dirty(&self) -> bool {
            self.svg_zoom_dirty.swap(false, Ordering::AcqRel)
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
        /// underlying WebView2 / WKWebView process, making subsequent HTML/SVG opens instant (<30ms).
        pub fn hide(&mut self) {
            self.expecting_content.store(false, Ordering::Release);
            self.svg_zoom_pct.store(0, Ordering::Release);
            self.svg_zoom_dirty.store(false, Ordering::Release);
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
            self.svg_zoom_pct.store(0, Ordering::Release);
            self.svg_zoom_dirty.store(false, Ordering::Release);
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
                    self.svg_zoom_pct.store(0, Ordering::Release);
                    self.svg_zoom_dirty.store(true, Ordering::Release);
                    self.awaiting_ipc_ready.store(
                        matches!(target, WebViewTarget::SvgHtml(_)),
                        Ordering::Release,
                    );

                    let nav_res = match target {
                        WebViewTarget::LocalFile(p) => wv.load_url(&path_to_file_url(p)),
                        WebViewTarget::Url(u) => wv.load_url(u),
                        WebViewTarget::Html(html) | WebViewTarget::SvgHtml(html) => {
                            wv.load_html(html)
                        }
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
            self.svg_zoom_pct.store(0, Ordering::Release);
            self.svg_zoom_dirty.store(true, Ordering::Release);
            self.awaiting_ipc_ready.store(
                matches!(target, WebViewTarget::SvgHtml(_)),
                Ordering::Release,
            );

            let load_ipc = Arc::clone(&self.load_gen);
            let ready_ipc = Arc::clone(&self.ready_gen);
            let exp_ipc = Arc::clone(&self.expecting_content);
            let zoom_ipc = Arc::clone(&self.svg_zoom_pct);
            let zoom_dirty_ipc = Arc::clone(&self.svg_zoom_dirty);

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
                    let body = req.body().as_str();
                    if body == "glimpse:ready" && exp_ipc.load(Ordering::Acquire) {
                        let cur_gen = load_ipc.load(Ordering::Acquire);
                        ready_ipc.store(cur_gen, Ordering::Release);
                    } else if body == "glimpse:zoom:fit" {
                        if zoom_ipc.swap(0, Ordering::AcqRel) != 0 {
                            zoom_dirty_ipc.store(true, Ordering::Release);
                        }
                    } else if let Some(raw_pct) = body.strip_prefix("glimpse:zoom:")
                        && let Ok(pct) = raw_pct.parse::<u32>()
                    {
                        let clamped = pct.clamp(15, 1600);
                        if zoom_ipc.swap(clamped, Ordering::AcqRel) != clamped {
                            zoom_dirty_ipc.store(true, Ordering::Release);
                        }
                    }
                })
                .with_on_page_load_handler(move |event, _url| {
                    // Note: WebView2 reports `url == "about:blank"` for `NavigateToString` (`load_html`),
                    // so readiness is gated by `expecting_content` rather than filtering on URL.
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
                WebViewTarget::Html(html) | WebViewTarget::SvgHtml(html) => {
                    builder.with_html(html.as_str())
                }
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

        pub fn svg_zoom_percent(&self) -> Option<u32> {
            None
        }

        pub fn take_svg_zoom_dirty(&self) -> bool {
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

/// Builds a self-contained, browser-grade interactive SVG stage HTML document for WebView2/WKWebView.
///
/// Parses the raw SVG via `DOMParser('image/svg+xml')` so `<foreignObject>` HTML labels (Mermaid,
/// draw.io, Excalidraw), `<style>`, CSS variables, CDATA blocks, and lossless vector zooming render
/// with 100% browser fidelity while matching `bg_hex` and signaling `glimpse:ready` for zero-flash
/// reveal.
pub fn build_interactive_svg_html(svg_bytes: &[u8], checkerboard: bool, bg_hex: &str) -> String {
    let raw_svg = String::from_utf8_lossy(svg_bytes);
    let json_svg = serde_json::to_string(raw_svg.as_ref())
        .unwrap_or_else(|_| "\"\"".to_string())
        .replace("</", "<\\/")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029");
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
    background: {bg_hex};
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
    position: absolute;
    left: 0;
    top: 0;
    display: block;
    line-height: 0;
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
    const STEPS = [15, 25, 33, 50, 67, 75, 100, 125, 150, 200, 300, 400, 600, 800, 1200, 1600];
    const MIN_SCALE = 0.15;
    const MAX_SCALE = 16.0;
    const stage = document.getElementById('stage');
    const canvas = document.getElementById('canvas');
    const hud = document.getElementById('hud');

    let svgEl = null;
    let baseW = 800;
    let baseH = 600;
    let scale = 1;
    let lastRenderedScale = -1;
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

    function stripRemoteCssImports(root) {{
      const styles = root.querySelectorAll('style');
      for (let i = 0; i < styles.length; i++) {{
        const st = styles[i];
        if (st.textContent && /@import\b/i.test(st.textContent)) {{
          st.textContent = st.textContent.replace(
            /@import\s+(?:url\(\s*)?(['"]?)https?:\/\/[^;)]+\1\s*\)?[^;]*;/gi,
            ''
          );
        }}
      }}
    }}

    function notifyHostReady() {{
      // Force synchronous layout flush while WebView is still hidden (avoiding rAF throttling
      // under WebView2 SetIsVisible(FALSE)) and signal host to reveal with zero flash.
      void canvas.offsetWidth;
      if (window.ipc && typeof window.ipc.postMessage === 'function') {{
        window.ipc.postMessage('glimpse:ready');
      }}
    }}

    function mountSvg() {{
      try {{
        const doc = new DOMParser().parseFromString(RAW_SVG, 'image/svg+xml');
        const hasErr = doc.querySelector('parsererror');
        if (!hasErr && doc.documentElement && doc.documentElement.tagName.toLowerCase() === 'svg') {{
          const imported = document.importNode(doc.documentElement, true);
          stripRemoteCssImports(imported);
          svgEl = imported;
          canvas.appendChild(svgEl);
        }}
      }} catch (_) {{}}

      if (!svgEl) {{
        canvas.innerHTML = RAW_SVG.replace(
          /@import\s+(?:url\(\s*)?(['"]?)https?:\/\/[^;)]+\1\s*\)?[^;]*;/gi,
          ''
        );
        svgEl = canvas.querySelector('svg');
      }}
      if (!svgEl) {{
        notifyHostReady();
        return;
      }}

      let w = parseNum(svgEl.getAttribute('width'));
      let h = parseNum(svgEl.getAttribute('height'));
      const vbAttr = svgEl.getAttribute('viewBox');
      let hasValidViewBox = false;
      if (vbAttr) {{
        const parts = vbAttr.trim().split(/[\s,]+/).map(Number);
        if (parts.length === 4 && parts.every(Number.isFinite) && parts[2] > 0 && parts[3] > 0) {{
          hasValidViewBox = true;
          if (!w) w = parts[2];
          if (!h) h = parts[3];
        }}
      }}

      let bb = null;
      if ((!w || !h || !hasValidViewBox) && typeof svgEl.getBBox === 'function') {{
        try {{
          const box = svgEl.getBBox();
          if (box && box.width > 0 && box.height > 0) {{
            bb = box;
            if (!w) w = box.width;
            if (!h) h = box.height;
          }}
        }} catch (_) {{}}
      }}

      baseW = Math.max(16, w || 800);
      baseH = Math.max(16, h || 600);

      // Guarantee a valid viewBox so changing CSS width/height re-rasterizes vector paths
      // losslessly at exact device DPI instead of stretching a cached GPU compositor bitmap.
      if (!hasValidViewBox) {{
        if (bb && !parseNum(svgEl.getAttribute('width')) && !parseNum(svgEl.getAttribute('height'))) {{
          svgEl.setAttribute('viewBox', `${{bb.x}} ${{bb.y}} ${{bb.width}} ${{bb.height}}`);
        }} else {{
          svgEl.setAttribute('viewBox', `0 0 ${{baseW}} ${{baseH}}`);
        }}
      }}
      if (!svgEl.getAttribute('preserveAspectRatio')) {{
        svgEl.setAttribute('preserveAspectRatio', 'xMidYMid meet');
      }}
      svgEl.removeAttribute('width');
      svgEl.removeAttribute('height');
      svgEl.style.textRendering = 'geometricPrecision';
      lastRenderedScale = -1;
      fitToStage(false);
      notifyHostReady();
    }}

    function rotatedDims() {{
      const odd = (rotation % 180) !== 0;
      return odd ? [baseH, baseW] : [baseW, baseH];
    }}

    function applyTransform() {{
      if (!svgEl) return;
      const sw = stage.clientWidth || window.innerWidth || 800;
      const sh = stage.clientHeight || window.innerHeight || 600;
      const scaledW = baseW * scale;
      const scaledH = baseH * scale;
      const left = sw * 0.5 + panX - scaledW * 0.5;
      const top = sh * 0.5 + panY - scaledH * 0.5;

      if (scale !== lastRenderedScale) {{
        const wPx = scaledW + 'px';
        const hPx = scaledH + 'px';
        svgEl.style.setProperty('width', wPx, 'important');
        svgEl.style.setProperty('height', hPx, 'important');
        canvas.style.width = wPx;
        canvas.style.height = hPx;
        lastRenderedScale = scale;
      }}

      canvas.style.left = left.toFixed(2) + 'px';
      canvas.style.top = top.toFixed(2) + 'px';
      if (rotation === 0) {{
        canvas.style.transform = 'none';
      }} else {{
        canvas.style.transformOrigin = '50% 50%';
        canvas.style.transform = `rotate(${{rotation}}deg)`;
      }}
    }}

    function notifyHostZoom(val) {{
      if (window.ipc && typeof window.ipc.postMessage === 'function') {{
        window.ipc.postMessage('glimpse:zoom:' + val);
      }}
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
      notifyHostZoom('fit');
      if (announce) showHud('Fit');
    }}

    function zoomToScale(nextScale, anchorX, anchorY) {{
      const clamped = Math.max(MIN_SCALE, Math.min(MAX_SCALE, nextScale));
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
      const pct = Math.round(scale * 100);
      notifyHostZoom(String(pct));
      showHud(pct + '%');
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
      setZoomPercent: (pct) => zoomToScale(Math.max(15, Math.min(1600, pct)) / 100),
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
    use gpui_kit::{Hsla, rgb};

    use super::{build_interactive_svg_html, encode_path_to_file_url, hsla_to_bg_rgba_and_hex};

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
    fn builds_safe_lossless_zero_flash_interactive_svg_html() {
        let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 200"><foreignObject><div></script>中文</div></foreignObject></svg>"#.as_bytes();
        let html = build_interactive_svg_html(svg, true, "#16181d");
        assert!(html.contains("class=\"checkerboard\""));
        assert!(html.contains("background: #16181d;"));
        assert!(html.contains("window.__glimpseSvg"));
        assert!(html.contains("glimpse:ready"));
        assert!(html.contains("stripRemoteCssImports"));
        assert!(html.contains("<\\/script>"));
        assert!(!html.contains("<div></script>"));
        // Must NEVER promote to a scaled GPU bitmap layer (causes blurry SVG zoom in Chromium/WebKit).
        assert!(!html.contains("will-change: transform"));
        assert!(!html.contains("scale(${"));
    }
}
