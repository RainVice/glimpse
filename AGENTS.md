# Glimpse Engineering Constraints & Agent Guide (`AGENTS.md`)

> This file defines non-negotiable architectural invariants, performance budgets, platform rules, and release workflows for `RainVice/glimpse`. Any contributor or AI coding agent working on this repository **MUST** obey every rule below without exception.

---

## 1. Process Architecture & Resource Budgets

Glimpse uses a strict **3-process microkernel architecture**:

| Process | Binary | Role | Idle Budget |
| :--- | :--- | :--- | :--- |
| Resident Daemon | `Glimpse.exe` (`glimpse-daemon`) | Tray icon, global keyboard hook, Explorer/Desktop foreground watcher, IPC router | **0.0% CPU**, **~1.5–3 MB RAM** |
| Floating Viewer | `bin/glimpse-viewer.exe` (`glimpse-viewer`) | GPUI floating preview overlay (resident warm standby by default: `idle_exit_secs = 0`) | **0.0% CPU**, **~3.0–4.5 MB RAM** (when hidden via `HeapCompact` + `K32EmptyWorkingSet`) |
| Disposable Worker | `bin/glimpse-worker.exe` (`glimpse-worker`) | Loads Format/Formatter/Inspector plugins + single shared `glimpse-highlight` (`two-face`) instance | Exits after 15s idle (**0 MB**) |

### Hard Rules
1. **`glimpse-daemon` MUST remain ultra-slim**:
   - **STRICTLY ZERO** dependency on `gpui-kit`, `glimpse-plugin`, `wasmi`, `zip`, `libloading`, `glimpse-highlight`, or any decoder crate.
   - Shared lightweight path/config utilities (e.g. `default_plugins_dir()`) belong in `glimpse-core`, never pulled from `glimpse-plugin`.
   - Call `native_platform().trim_working_set()` after startup settles and once after idle Explorer/tray activity settles (never in a busy polling loop).
2. **`glimpse-viewer` MUST use `gpui-fast` (NEVER `gpui-pre`), stay slim (no `wasmi`/`libloading`), evict GPUI image assets, AND embed its Windows `RT_MANIFEST`**:
   - Workspace `Cargo.toml` MUST keep `gpui-kit = { ..., default-features = false, features = ["gpui-fast", "component", "assets", "x11", "web-threads"] }`.
   - `glimpse-viewer/Cargo.toml` MUST depend on `glimpse-plugin = { path = "../glimpse-plugin", default-features = false }` (installer & manifest-only capability scanning) so `wasmi`, `libloading`, and `glimpse-plugin-sdk` are NEVER linked into `glimpse-viewer.exe`.
   - Always call `release_surface_images(window, cx)` (`window.drop_image` + `img.remove_asset(cx)` + evicting dynamically rasterized SVG `RenderImage`) before resetting `self.surface` on document switch and on `dismiss_or_hide` so GPUI never leaks decoded RGBA buffers or GPU sprite-atlas textures across previews.
   - `gpui-pre` runs an unconditional `DwmFlush()` + `RedrawWindow` VSync spin loop even while hidden (~17% CPU). `gpui-fast` parks the VSync thread on a `Condvar` (0.0% idle CPU) and provides accurate initial Win32 placement & safe nested message-pump borrows for WebView2.
   - `gpui-kit` enables `gpui-fast/windows-manifest-provided-by-host`, so **`crates/glimpse-viewer/build.rs` MUST always embed `resources/windows/glimpse-viewer.manifest.xml` declaring `Microsoft.Windows.Common-Controls` `6.0.0.0`** (plus `PerMonitorV2` DPI & `SegmentHeap`). Omitting this manifest causes Windows to load legacy `comctl32.dll` v5.82 and crash immediately on startup with `无法定位程序输入点 TaskDialogIndirect`.
   - While hidden (`!self.visible`) and not awaiting idle exit (`idle_exit_secs == 0`) or WebView reaping, the UI maintenance loop MUST park indefinitely on a Waker (`AsyncWakeSignal`) — **zero periodic timers, zero wakeups, 0% CPU**.
   - Call `native_platform().trim_working_set()` (`GetProcessHeaps` + `HeapCompact` + `SetProcessWorkingSetSize` + `K32EmptyWorkingSet` on Windows) after hiding completes, after hidden pre-warm settles, and whenever an idle WebView is reaped.
3. **Unified Single Plugin Directory (Visible, Uninstallable & Updatable Built-in Plugins)**:
   - NEVER silently shadow-load a second hidden copy of built-in plugins ahead of user deletions.
   - **Windows Installer (`glimpse.iss`)**: installs selected official plugins directly into `{localappdata}\Glimpse\plugins\dev.glimpse.*`.
   - **Windows Portable (`.zip`)**: ships `portable.mode` next to `Glimpse.exe`; `default_plugins_dir()` detects `portable.mode` and routes ALL plugin loading, installation, and tray "Open Plugins Folder" directly to `<portable_root>/plugins`.
   - **macOS (`Glimpse.app`)**: ships read-only templates in `Contents/Resources/bundled-plugins/` and seeds them once into `~/Library/Application Support/Glimpse/plugins/` tracked by `.bundled-state.json` (never resurrects user-deleted plugins; upgrades only when `bundled_version > installed_version`).
   - Source code pretty-printing lives in the standalone official `PluginKind::Formatter` plugin (`dev.glimpse.formatter` in `RainVice/glimpse-plugin`), invoked through `glimpse-worker` (`WorkerRequest::FormatSource`) so `glimpse-viewer` links zero formatter parsers.
4. **Zero Pre-Release Backward-Compatibility Baggage**:
   - Glimpse has NOT shipped a formal v1.0 release yet. **DO NOT** write backward-compatibility aliases, duplicated legacy IR fields, `#[serde(default)]` shims for old internal schemas, or old-install migration scripts.
   - Evolve `glimpse-core` IR, IPC schemas, and `RainVice/glimpse-plugin` cleanly in lockstep and delete obsolete fields/helpers immediately.

---

## 2. Rendering, Virtual Scrolling & Zero Silent Truncation

1. **NEVER silently drop file content beyond a syntax-highlighting or block cap**:
   - `glimpse-highlight::DEFAULT_MAX_HIGHLIGHT_LINES` (`2000`) and `MAX_HIGHLIGHT_LINE_BYTES` (`8 KiB`) limit only worker-side `syntect` tokenization (preventing regex hangs on multi-MB minified JSON/JS lines).
   - `PreparedTextView::build`, `refresh_search_matches`, `rebuild_selection_handles`, and `MarkdownBlock::CodeBlock` MUST always preserve **all lines** present in `content`/`code`.
   - For lines beyond `highlighted_lines.len()` AND horizontal slices of oversized lines skipped by `syntect`, run **viewport-only on-demand local lexical highlighting** (`views/viewport_highlight.rs`) strictly over the visible slice with bounded leftward context lookback (`<0.1ms/frame`, zero full-file memory bloat).
   - Markdown/HTML block caps (`MAX_BLOCKS = 4000`) MUST explicitly set `truncated = true` when reached — never silently drop trailing content.
   - Markdown & HTML tables (`headers: Vec<Vec<InlineSpan>>`, `rows: Vec<Vec<Vec<InlineSpan>>>`, `alignments`) and headings (`spans: Vec<InlineSpan>`) store rich inline spans directly as the single source of truth, with proportional column widths and nested list `depth`.
   - The only permissible content truncation is the explicit file-size byte cap in the text decoder (which sets `truncated = true` and displays a clear footer notice with total file size).
2. **TRUE 2D (Vertical + Horizontal) virtual scrolling only — NEVER fake full-DOM line caps**:
   - Never introduce a hardcoded DOM row cap like `MAX_RENDERED_LINES = 600` over a flat `flex_col`.
   - Source/text views MUST use windowed virtualization with **exact fixed-height visual rows scaled proportionally by `text_layout_metrics(font_size)`** in BOTH unwrapped and word-wrap modes:
     - In **unwrapped mode**, also apply **horizontal column virtualization** (`HorizontalTextWindow` + O(1) ASCII fast-path `slice_line_by_visual_cols`) so multi-MB single-line minified files never pass millions of glyphs to DirectWrite/CoreText.
     - In **word-wrap mode**, pre-wrap logical lines into cached UTF-8 visual row slices (`WrappedTextCache`, rebuilt only on `wrap_cols`/document/search changes), render `whitespace_nowrap()` + `overflow_hidden()` fixed-height rows with exact top/bottom spacers, and align the GPU minimap 1:1 to visual rows — **NEVER** estimate wrapped spacer heights with heuristic line-wrapping math (causes `max_offset` oscillation and violent minimap thumb jumping on multi-kilobyte JSON lines).
   - Virtualization MUST preserve 2D scrollbars, word-wrap toggle (`Alt+Z`), Go to Line (`Ctrl+G` / `Cmd+G`), font-size zoom (`Ctrl+=`/`-`/`0`), plugin-backed source pretty-print formatting (`dev.glimpse.formatter`), `Ctrl+F` search jumping to any line index, `Ctrl+A`/`Ctrl+C` full-file & drag copy, and frame-exact GPU minimap synchronization.
3. **Scroll & Minimap Safety**:
   - NEVER call `f32::clamp(min, max)` without guaranteeing `min.is_finite() && max.is_finite() && min <= max`. Always guard `remaining < MIN_SEG_W` using the exact same constant as the clamp lower bound.

---

## 3. SVG & Image Preview Requirements

1. **UTF-8 Safe SVG Parsing (`glimpse-core::parse_svg_dimensions`)**:
   - NEVER slice `&bytes[..N]` directly into `std::str::from_utf8` (splitting a multi-byte UTF-8/CJK character causes silent `(None, None)` failures). Always use `from_utf8_lossy` or char-boundary clamping, and parse specifically within the root `<svg ...>` opening tag (`viewBox`, non-percentage `width`/`height`, inline `style`).
2. **Hybrid SVG Rendering Pipeline (Route B — Pure-GPUI Dynamic `resvg` + Zero-Flash WebView Fallback)**:
   - NEVER rely on GPUI's static `Image::from_bytes(ImageFormat::Svg, ...)` (which calls `render_single_frame(..., 1.0)` and blurs on HiDPI and zoom).
   - Classify each standalone `.svg` via `glimpse_core::svg_requires_browser_renderer(bytes)`:
     - **Simple / Standard SVGs** (`!svg_requires_browser_renderer(bytes)` — icons, logos, illustrations, pure vector paths): parse once via `gpui-fast`'s built-in `cx.svg_renderer().parse_svg(...)` (zero extra crates, zero WebView2 RAM) and dynamically re-rasterize on zoom/DPI/rotation via `SvgRenderer::render_parsed(..., SvgSize::ExactSize(target_px))` (capped at 4096px) while evicting the previous `RenderImage` immediately via `window.drop_image(...)`. Instant 90°/180°/270° client-side rotation via `wrap_rotated_svg`.
     - **Complex Modern SVGs** (`<foreignObject>`, CSS `var(--`, `color-mix(`, `<animate`, `<set`, `<script`, `@import`, `@keyframes`, e.g. Mermaid diagrams): route to the embedded native WebView interactive SVG stage (when `NativeWebViewHost::is_supported()`) with:
       - **Zero-flash reveal**: ALWAYS create/reuse the native WebView hidden (`with_visible(false)` / `set_visible(false)`) with `with_background_color` / `set_background_color` matched pixel-for-pixel to the GPUI stage surface (`cx.theme().background` or checkerboard `#F5F6F8`), strip blocking remote HTTP(S) `@import` rules inside SVG `<style>` blocks before mounting, force layout flush, and reveal only after `window.ipc.postMessage('glimpse:ready')` (with a 260ms safety fallback). Never gate `glimpse:ready` on `requestAnimationFrame` while hidden (throttled under WebView2 `SetIsVisible(FALSE)`).
       - **TRUE lossless vector zoom (`15%–1600%`)**: ALWAYS ensure a valid `viewBox` and zoom by updating `<svg>` CSS `width`/`height` directly (`baseW * scale`, `baseH * scale`) — **NEVER** use `will-change: transform` or CSS `transform: scale(...)` on the SVG container (which forces Chromium/WebKit to bilinear-stretch a cached low-res GPU bitmap!).
       - Live zoom percentage synced back to the GPUI toolbar via `glimpse:zoom:<pct|fit>` IPC, left-drag pan (works even at Fit), instant 90° clockwise rotation (`window.__glimpseSvg.setRotation`), checkerboard toggle, and Fit reset.
3. **Universal Image/SVG Zoom & Pan (`image_view.rs`)**:
   - Zoom and drag-pan MUST NEVER lock up when `width` or `height` is `None`. Always fall back to stage bounds or `(800, 600)` when computing scaled dimensions.

---

## 4. Windows Floating Overlay & Cold-Start Polish

1. **Zero Transparent Mica Flash**:
   - On Windows, always create the HWND hidden (`WindowOptions::show = false`), apply `WS_EX_TOOLWINDOW | WS_EX_LAYERED` with `alpha = 0` via `configure_floating_overlay_hidden`, prepare showing at `alpha = 0` via `show_overlay_prepare_transparent`, and restore full opacity via `reveal_overlay_opaque` inside `cx.on_next_frame(...)` only after Frame 1 has presented.
   - On hide, immediately set `alpha = 0` via `hide_overlay_prepare`, paint 1 spotless blank frame so DWM holds zero stale pixels, then call `hide_overlay` + `trim_working_set()` in `on_next_frame`.
2. **Cold-Start Layout Bounds Synchronization**:
   - Whenever `SetWindowPos` / `SWP_FRAMECHANGED` is invoked on the HWND (`configure_floating_overlay_hidden` or before reveal in `show_paths`), ALWAYS call `window.bounds_changed(cx)` immediately afterward so GPUI's `viewport_size` matches the exact Win32 client rect on Frame 1 (prevents right-side header buttons from being clipped until first click).
3. **No Taskbar Entry / No Focus Steal**:
   - Preserve `WS_EX_TOOLWINDOW`, `SWP_NOACTIVATE`, and `DWMWCP_ROUND`.

---

## 5. Error Boundary, Diagnostics & Issue Routing

1. **Never Crash on Bad Files or UI Paint Bugs**:
   - Wrap document rendering and custom `canvas` paint callbacks in `crash_guard::run_error_boundary`.
   - Maintain the panic hook + crash-marker persistence so even an unrecoverable crash surfaces a structured diagnostic on next preview.
2. **Structured Error Panel (`error_view.rs`)**:
   - Display concise summary + collapsible/scrollable full error log.
   - Provide a **Copy Error Log** button (copies full Markdown report), an **Open as Hex** (`以十六进制查看原文件`) button, and a **Report Issue** button routed automatically by error origin:
     - Official plugin (`dev.glimpse.*`) → `https://github.com/RainVice/glimpse-plugin/issues/new`
     - Third-party plugin with `manifest.repository` → `<repository>/issues/new`
     - Core app / viewer / worker error → `https://github.com/RainVice/glimpse/issues/new`

---

## 6. Verification, Dual-Repo Sync & Release Packaging

1. **Mandatory Pre-Push Checks** (both `glimpse` and `glimpse-plugin`):
   ```bash
   cargo test --workspace
   cargo clippy --workspace --all-targets -- -D warnings
   ```
   Keep both 100% green with zero warnings.
2. **Dual-Repo Sync & Mandatory Plugin Packaging**:
   - `RainVice/glimpse-plugin` pins `glimpse-core` / `glimpse-plugin-sdk` / `glimpse-plugin` / `glimpse-highlight` to a specific commit `rev` of `RainVice/glimpse`.
   - `RainVice/glimpse` bundles plugins from `bundled-plugins.json` (`RainVice/glimpse-plugin` @ `main`).
   - Whenever `glimpse-core` or any plugin changes, ALWAYS execute in exact order:
     1. Commit & push `RainVice/glimpse` → wait for `CI` green.
     2. Update pinned `rev` in `glimpse-plugin/Cargo.toml` (if `glimpse-core`/SDK changed), commit & push `RainVice/glimpse-plugin` → wait for `CI` green.
     3. **ALWAYS trigger `glimpse-plugin`'s `Release Plugins` workflow** (`.github/workflows/release.yml`) so standalone `.glimpseplugin` packages + SHA256 are built and published. **Never skip packaging `glimpse-plugin`.**
     4. Trigger `glimpse`'s `Release Build` workflow (`.github/workflows/release.yml`) so the Windows installer/portable and macOS DMG ship the freshly updated binaries AND bundled plugins.
3. **Documentation Integrity**:
   - Preserve existing unrelated comments and docstrings. Keep changes clean, minimal, and unit-tested.
