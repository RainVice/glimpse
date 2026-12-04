# Glimpse Engineering Constraints & Agent Guide (`AGENTS.md`)

> This file defines non-negotiable architectural invariants, performance budgets, platform rules, and release workflows for `RainVice/glimpse`. Any contributor or AI coding agent working on this repository **MUST** obey every rule below without exception.

---

## 1. True Microkernel Process Architecture & Resource Budgets

Glimpse v2 uses a strict **3-process true microkernel architecture** with **0 format-specific views** inside `glimpse-viewer`:

| Process | Binary | Role | Idle Budget |
| :--- | :--- | :--- | :--- |
| Resident Daemon | `Glimpse.exe` (`glimpse-daemon`) | Tray icon, global keyboard hook, Explorer/Desktop foreground watcher, IPC router | **0.0% CPU**, **~1.5–3 MB RAM** |
| Floating Viewer | `bin/glimpse-viewer.exe` (`glimpse-viewer`) | Pure format-blind GPUI declarative widget engine (`ui_runtime/`) + standardized Chrome slots (resident warm standby by default: `idle_exit_secs = 0`) | **0.0% CPU**, **~3.0–4.5 MB RAM** (when hidden via `HeapCompact` + `K32EmptyWorkingSet`) |
| Disposable Worker | `bin/glimpse-worker.exe` (`glimpse-worker`) | Loads capability plugins + routes C-ABI v2 `HostVTable` Capability Bus calls (`Open` / `Dispatch` / `CallCapability`) | Exits after 15s idle (**0 MB**) |

### Hard Rules
1. **`glimpse-viewer` MUST remain 100% format-blind (0 format views, 0 plugin hardcoding)**:
   - **NEVER** add format-specific view modules (`markdown_view`, `pdf_view`, `image_view`, `folder_view`, `archive_view`, `table_view`, `audio_view`, `font_view`, `html_view`) or format-specific IR/branches (`if is_markdown`, `PluginKind`, `dev.glimpse.*` checks) inside `RainVice/glimpse`.
   - All plugins emit declarative GPUI `PluginView` trees built from the frozen generic `UiNode` vocabulary (`Stack`, `Scroll`, `Split`, `Tabs`, `Text`, `RichText`, `VirtualText`, `VirtualList`, `DataGrid`, `MediaStage`, `VectorCanvas`, `Button`, `Input`, `Badge`, `Icon`, `Divider`, `EmbeddedPreview`, `WebFrame`) plus standardized Chrome slots (`header_items`, `status_items`, `left_sidebar`, `inspector_sections`, `context_menu`).
   - Cross-plugin capabilities (`text.highlight`, `text.detect_language`, `text.transform`, `chrome.contribute`, `inspector.extract`, plus arbitrary third-party capability names) are invoked exclusively via the C-ABI v2 `HostVTable` Capability Bus (max recursion depth 4, cycle detection).
   - Syntax highlighting (`two-face` / `syntect`) lives completely outside the core repository as an independent official plugin (`dev.glimpse.highlight` in `RainVice/glimpse-plugin`), selectable at install time and uninstallable in the unified plugins folder.
2. **`glimpse-daemon` MUST remain ultra-slim**:
   - **STRICTLY ZERO** dependency on `gpui-kit`, `glimpse-plugin`, `wasmi`, `zip`, `libloading`, or any decoder/highlighter crate.
   - Shared lightweight path/config utilities (e.g. `default_plugins_dir()`) belong in `glimpse-core`.
   - Call `native_platform().trim_working_set()` after startup settles and once after idle Explorer/tray activity settles (never in a busy polling loop).
3. **`glimpse-viewer` MUST use `gpui-fast` (NEVER `gpui-pre`), stay slim (no `wasmi`/`libloading`), evict GPUI image assets, AND embed its Windows `RT_MANIFEST`**:
   - Workspace `Cargo.toml` MUST keep `gpui-kit = { ..., default-features = false, features = ["gpui-fast", "component", "assets", "x11", "web-threads"] }`.
   - `glimpse-viewer/Cargo.toml` MUST depend on `glimpse-plugin = { path = "../glimpse-plugin", default-features = false }` (installer-only) so `wasmi`, `libloading`, and `glimpse-plugin-sdk` are NEVER linked into `glimpse-viewer.exe`.
   - Always call `release_surface_images(window, cx)` (`cx.drop_image` + `window.drop_image` on SVG `RenderImage`) before resetting `ViewSurfaceState` on switch/hide so GPUI never leaks decoded RGBA buffers or GPU sprite-atlas textures.
   - `gpui-kit` enables `gpui-fast/windows-manifest-provided-by-host`, so **`crates/glimpse-viewer/build.rs` MUST always embed `resources/windows/glimpse-viewer.manifest.xml` declaring `Microsoft.Windows.Common-Controls` `6.0.0.0`** (plus `PerMonitorV2` DPI & `SegmentHeap`).
   - While hidden (`!self.visible`) and not awaiting idle exit (`idle_exit_secs == 0`) or WebView reaping, the UI maintenance loop MUST park indefinitely on `AsyncWakeSignal` — **zero periodic timers, zero wakeups, 0% CPU**.
   - Call `native_platform().trim_working_set()` after hiding completes, after hidden pre-warm settles, and whenever an idle WebView is reaped.
4. **Unified Single Plugin Directory (Visible, Uninstallable & Updatable Built-in Plugins)**:
   - NEVER silently shadow-load a second hidden copy of built-in plugins ahead of user deletions.
   - **Windows Installer (`glimpse.iss`)**: installs selected official plugins (including selectable `dev.glimpse.highlight` and `dev.glimpse.formatter`) directly into `{localappdata}\Glimpse\plugins\dev.glimpse.*`.
   - **Windows Portable (`.zip`)**: ships `portable.mode` next to `Glimpse.exe`; `default_plugins_dir()` routes ALL plugin loading, installation, and tray "Open Plugins Folder" directly to `<portable_root>/plugins`.
   - **macOS (`Glimpse.app`)**: ships read-only templates in `Contents/Resources/bundled-plugins/` and seeds them once into `~/Library/Application Support/Glimpse/plugins/` tracked by `.bundled-state.json`.
5. **Zero Pre-Release Backward-Compatibility Baggage**:
   - Glimpse has NOT shipped a formal v1.0 release yet. **DO NOT** write backward-compatibility aliases, duplicated legacy IR fields, `#[serde(default)]` shims for old internal schemas, or old-install migration scripts.
   - Evolve `glimpse-core` IR, C-ABI v2, IPC schemas, and `RainVice/glimpse-plugin` cleanly in lockstep and delete obsolete fields/helpers immediately.

---

## 2. Rendering, 2D Virtual Scrolling & Capability-Driven Highlighting

1. **NEVER silently drop file content beyond a syntax-highlighting cap**:
   - `PreparedTextView::build` MUST always preserve **all lines** present in `content`.
   - For lines beyond pre-highlighted `highlighted_lines.len()` AND horizontal slices of oversized lines, `ui_runtime/virtual_text.rs` requests on-demand syntax highlighting strictly for visible slices asynchronously via `worker.call_capability("text.highlight", ...)` (with 512-byte `left_context` for mid-line slices) and caches them in a bounded LRU map (`MAX_VIEWPORT_HL_CACHE_ENTRIES = 512`).
2. **TRUE 2D (Vertical + Horizontal) virtual scrolling only — NEVER fake full-DOM line caps**:
   - `ui_runtime/virtual_text.rs` uses windowed virtualization with **exact fixed-height visual rows scaled proportionally by `text_layout_metrics(font_size)`** in BOTH unwrapped and word-wrap modes:
     - In **unwrapped mode**, applies **horizontal column virtualization** (`HorizontalTextWindow` + O(1) ASCII fast-path `slice_line_by_visual_cols`) so multi-MB single-line minified JSON/JS never hands millions of glyphs to DirectWrite/CoreText.
     - In **word-wrap mode**, pre-wraps logical lines into cached UTF-8 visual row slices (`WrappedTextCache`), renders `whitespace_nowrap()` + `overflow_hidden()` fixed-height rows with exact top/bottom spacers, and aligns the GPU minimap 1:1 to visual rows — zero `max_offset` oscillation and rock-steady minimap tracking.
   - `ui_runtime/virtual_list.rs` and `ui_runtime/data_grid.rs` use O(1) fixed-height windowing for massive trees, archives, folders, and spreadsheets.
3. **Scroll & Minimap Safety**:
   - NEVER call `f32::clamp(min, max)` without guaranteeing `min.is_finite() && max.is_finite() && min <= max`. Always guard `remaining < MIN_SEG_W` using the exact same constant as the clamp lower bound.

---

## 3. Native GPUI `MediaStage` & Optional Generic `WebFrame`

1. **Default 0 WebView**:
   - All normal plugins render 100% natively in GPUI (`MediaStage`, `RichText`, `DataGrid`, `VirtualList`, `VirtualText`, `VectorCanvas`) with 0 WebView processes and millisecond startup.
   - Simple SVGs rendered via `UiNode::MediaStage` use `gpui-fast`'s built-in pure-Rust `cx.svg_renderer().parse_svg(...)` + dynamic zoom×DPI `render_parsed` (capped at 4096px) with immediate `window.drop_image` eviction and 90° rotation (`wrap_rotated_svg`).
2. **Optional Generic `UiNode::WebFrame`**:
   - Created lazily ONLY when a plugin emits `UiNode::WebFrame` (e.g. full `.html` web pages or complex `<foreignObject>`/`var(--)` SVGs) and automatically reaped after 60 seconds idle + `trim_working_set()`.
   - Zero-flash reveal: created/navigated strictly hidden with background matched pixel-for-pixel to the GPUI stage; reveals on `glimpse:ready` IPC (when `wait_ipc_ready == true`) or `PageLoadEvent::Finished` (with a 260ms safety fallback).
3. **UTF-8 Safe SVG Parsing (`glimpse-core::parse_svg_dimensions`)**:
   - Always use `from_utf8_lossy` or char-boundary clamping and parse strictly within the root `<svg ...>` tag.

---

## 4. Windows Floating Overlay & Cold-Start Polish

1. **Zero Transparent Mica Flash**:
   - On Windows, create the HWND hidden (`WindowOptions::show = false`), apply `WS_EX_TOOLWINDOW | WS_EX_LAYERED` with `alpha = 0` via `configure_floating_overlay_hidden`, prepare showing at `alpha = 0` via `show_overlay_prepare_transparent`, and commit full opacity via `show_overlay_commit_visible` inside `window.on_next_frame(...)` only after Frame 1 has presented.
   - On hide, immediately set `alpha = 0` via `hide_overlay_prepare`, paint 1 spotless blank frame so DWM holds zero stale pixels, then call `hide_overlay` + `trim_working_set()` in `on_next_frame`.
2. **Cold-Start Layout Bounds Synchronization**:
   - Whenever `SetWindowPos` / `SWP_FRAMECHANGED` is invoked on the HWND, ALWAYS call `window.bounds_changed(cx)` immediately afterward so GPUI's `viewport_size` matches the exact Win32 client rect on Frame 1.
3. **No Taskbar Entry / No Focus Steal**:
   - Preserve `WS_EX_TOOLWINDOW`, `SWP_NOACTIVATE`, and `DWMWCP_ROUND`.

---

## 5. Error Boundary, Diagnostics & Uniform Issue Routing

1. **Never Crash on Bad Files or UI Paint Bugs**:
   - Wrap workspace rendering and custom `canvas` paint callbacks in `crash_guard::run_error_boundary`.
   - Maintain the panic hook + crash-marker persistence so even an unrecoverable crash surfaces a structured diagnostic on next preview.
2. **Uniform Issue Routing (`ui_runtime/error_panel.rs`)**:
   - Official and third-party plugins are treated 100% identically via `manifest.repository` (`IssueTarget::{CoreRepo, PluginRepo, PluginNoRepo}` — zero hardcoded plugin IDs or URLs in core).
   - Provide **Copy Error Log**, **Open as Hex**, **Report Issue**, and **Retry**.

---

## 6. Verification, Dual-Repo Sync & Release Packaging

1. **Mandatory Pre-Push Checks** (both `glimpse` and `glimpse-plugin`):
   ```bash
   cargo fmt --all -- --check
   cargo check -p glimpse-plugin --no-default-features   # in glimpse repo
   cargo test --workspace
   cargo clippy --workspace --all-targets -- -D warnings
   ```
   Keep all checks 100% green with zero warnings.
2. **Dual-Repo Sync & Mandatory Plugin Packaging**:
   - `RainVice/glimpse-plugin` pins `glimpse-core` / `glimpse-plugin-sdk` / `glimpse-plugin` to a specific commit `rev` of `RainVice/glimpse`.
   - `RainVice/glimpse` bundles plugins from `bundled-plugins.json` (`RainVice/glimpse-plugin` @ `main`).
   - Whenever `glimpse-core` or any plugin changes, ALWAYS execute in exact order:
     1. Commit & push `RainVice/glimpse` → wait for `CI` green.
     2. Update pinned `rev` in `glimpse-plugin/Cargo.toml`, commit & push `RainVice/glimpse-plugin` → wait for `CI` green.
     3. **ALWAYS trigger `glimpse-plugin`'s `Release Plugins` workflow** (`.github/workflows/release.yml`) so standalone `.glimpseplugin` packages + SHA256 are built and published.
     4. Trigger `glimpse`'s `Release Build` workflow (`.github/workflows/release.yml`) so the Windows installer (`Glimpse-Setup-x64.exe`), Windows portable (`Glimpse-Portable-x64.zip`), macOS DMG (`Glimpse-macos-arm64.dmg`), `.sha256` files, and `update-manifest.json` are uploaded as **separate** top-level Release assets (never bundled together inside a single archive).
3. **Documentation Integrity**:
   - Preserve existing unrelated comments and docstrings. Keep changes clean, minimal, and unit-tested.

---

## 7. Permanent JetBrains Islands UI Contract (`DESIGN.md`)

1. **Strict Floating Islands Aesthetic**:
   - All native GPUI interfaces (preview overlay, split views, sidebars, inspector, and standalone Plugin Manager window) MUST follow [`DESIGN.md`](DESIGN.md): independent `12px`-rounded floating `island_card` surfaces resting on `island_canvas_bg`, separated by `8px` gaps with draggable pill splitters.
   - **NEVER** replace floating island cards with flat 1px internal divider lines inside one giant card, and **NEVER** nest an `island_card` inside another `island_card`. Top-level `UiNode::Split` and active `EmbeddedPreview` (including embedded `left_sidebar`s such as Markdown TOC / PDF thumbnails) MUST be flattened into sibling top-level `IslandPane` entries.
   - Every sub-panel header (`DataGrid`, Sidebar TOC, Style A Split Tree `SurfaceStyle::PanelHeader`, Right Inspector) MUST share the unified `34px` height (`ISLAND_PANEL_HEADER_HEIGHT`) and restrained translucent surface.
2. **Standalone Tool Windows (`--plugins`)**:
   - Administrative tool UIs such as Plugin Manager & Marketplace MUST run as independent normal desktop windows (`glimpse-viewer --plugins` in its own single-instance process via `manager_endpoint()`), visible in the taskbar, minimizable, non-topmost, unaffected by QuickLook Space/Arrow shortcuts, and exiting cleanly on close to return 100% RAM to the OS.

