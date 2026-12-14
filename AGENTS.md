# Glimpse Engineering Constraints & Agent Guide (`AGENTS.md`)

> This file defines non-negotiable architectural invariants, performance budgets, platform rules, and release workflows for `RainVice/glimpse`. Any contributor or AI coding agent working on this repository **MUST** obey every rule below without exception.

---

## 1. Hybrid Single-Binary Multi-Call Architecture & Resource Budgets

Glimpse ships as **one unified multi-call native binary** (`Glimpse.exe` on Windows, `Glimpse.app/Contents/MacOS/Glimpse` on macOS) dispatching cleanly across isolated OS processes via CLI mode flags, paired with a **two-tier hybrid preview engine**:

| Process Mode | Invocation | Role | Idle Budget |
| :--- | :--- | :--- | :--- |
| Resident Daemon | `Glimpse` (default) | Tray icon, global keyboard hook, Explorer/Desktop foreground watcher, IPC router | **0.0% CPU**, **~1.5–3 MB RAM** |
| Floating Viewer | `Glimpse --viewer` | Declarative GPUI widget engine (`glimpse-ui` + `ui_runtime/`) + in-process `glimpse-builtin` (~90% of daily formats, 0 IPC) | **0.0% CPU**, **~3.0–5.0 MB RAM** (when hidden; delayed trim after 30s outside file manager) |
| Standalone Manager | `Glimpse --plugins` | Independent normal desktop window for Plugin Manager & Settings (exits cleanly on close) | **0 MB** when closed |
| Disposable Worker | `Glimpse --worker` | Spawned **ONLY** when matching external `.glimpseplugin` extensions are installed; hosts C-ABI v2 `HostVTable` Capability Bus & raw zero-copy `GW02` wire passthrough | **0 MB** (never spawned if 0 external plugins; exits after 30s idle) |

### Hard Rules
1. **Two-Tier Hybrid Routing (`glimpse-builtin` + Format-Blind `glimpse-viewer`)**:
   - `crates/glimpse-viewer` remains **100% format-blind** — all views (both built-in and external) emit the exact same declarative `PluginView` + generic `UiNode` vocabulary (`Stack`, `Scroll`, `Split`, `Tabs`, `Text`, `DynamicText`, `RichText`, `RichTable`, `VirtualText`, `VirtualList`, `DataGrid`, `MediaStage`, `PageFlow`, `VectorCanvas`, `Button`, `Slider`, `Select`, `Input`, `Badge`, `Icon`, `Divider`, `EmbeddedPreview`, `WebFrame`, `NativeSurface`).
   - `crates/glimpse-builtin` handles everyday formats directly in-process with **0 IPC / 0 worker spawn**:
     - Folders (Git branch badge, live filter, sortable `DataGrid`, `Split` `EmbeddedPreview`)
     - Text, source code, diff, JSON (pretty/compact), CSV/TSV (virtualized `DataGrid` + Source)
     - Built-in pure-Rust 30-language syntax lexer (`crates/glimpse-builtin/src/highlight.rs`)
     - Images & SVG (zero-dep header sniffer, JPEG EXIF orientation, animated GIF/WebP/APNG, native GPUI D4 transforms, browser-only complex SVG fallback)
     - Markdown (`pulldown-cmark` -> `RichText` / `RichTable` + clickable TOC sidebar)
     - Common archives (`zip`, `tar`, `tar.gz`/`tgz`, `gz` with Zip-Bomb-safe entry preview)
     - HTML (0 WebView source default + opt-in `WebFrame`), `.url`/`.webloc`, `.lnk` redirect
     - Fonts (`.ttf`, `.otf`, `.ttc`, `.otc`, `.woff` via `ttf-parser` + `flate2` WOFF1)
     - OS-native PDF (`Windows.Data.Pdf` on Windows, `CoreGraphics CGPDFDocument` on macOS, pure-Rust metadata fallback on Linux)
   - **External plugins ALWAYS take priority**: whenever an external plugin installed in `default_plugins_dir()` declares `preview.open` matching a file (or `text.highlight` via `dev.glimpse.highlight` for 200+ languages), `WorkerClient` transparently routes to `Glimpse --worker`.
2. **Slim Dependency Discipline**:
   - **ZERO** `gpui-kit` / `gpui-component` / `gpui-base` / `gpui-kit-assets` — `crates/glimpse-ui` builds directly on `gpui-fast` + `gpui-fast-platform` with curated Lucide SVG icons (~78 icons).
   - **ZERO** `ureq` / `rustls` / `ring` / `webpki-roots` — `crates/glimpse-updater` uses OS-native HTTP (`WinHTTP` on Windows, `/usr/bin/curl` on macOS/Linux).
   - **ZERO** `zopfli` / `zlib-rs` — `zip` uses `deflate-flate2` + `flate2/rust_backend`.
   - **ZERO** `tracing-subscriber/env-filter` (`regex-automata` avoided in daemon/worker; lightweight `resolve_rust_log_level` in `glimpse-core`).
   - `glimpse-viewer/Cargo.toml` keeps `glimpse-plugin = { path = "../glimpse-plugin", default-features = false }` (manifest-only, zero `libloading` in viewer code); `glimpse-app` links all modes into one LTO-deduplicated binary with `build.rs` embedding `resources/windows/glimpse.manifest.xml` (`Common-Controls 6.0`, `PerMonitorV2`, `SegmentHeap`).
   - Release profiles MUST keep `panic = "unwind"` because `crash_guard::run_error_boundary` and C-ABI plugin boundaries depend on `std::panic::catch_unwind`.
3. **GPU Asset Eviction & Deferred Working-Set Trimming**:
   - Always call `release_surface_images(window, cx)` before resetting `ViewSurfaceState` on switch/hide so GPUI never leaks decoded RGBA buffers or GPU sprite-atlas textures.
   - While hidden (`!self.visible`) and not awaiting idle exit, delayed trim, or WebView/worker reaping, the UI maintenance loop parks indefinitely on `AsyncWakeSignal` — **0 timers, 0% CPU**.
   - Delay `trim_working_set()` by `30s` after leaving the file manager (skipped while active inside Explorer/Finder) so rapid reopen/navigation never triggers hard page-fault stalls.
4. **Unified Single Plugin Directory & Out-of-the-Box Experience**:
   - **Windows Installer (`installer/windows/glimpse.iss`)** & **macOS (`Glimpse.app`)**: ship a single `Glimpse` binary; plugins live exclusively in `%LOCALAPPDATA%\Glimpse\plugins` (Windows) or `~/Library/Application Support/Glimpse/plugins` (macOS).
   - **Windows Portable (`.zip`)**: ships `portable.mode` next to `Glimpse.exe`; `default_plugins_dir()` routes directly to `<portable_root>/plugins`.
   - Never force a first-run Marketplace popup — everyday formats work immediately out-of-the-box via `glimpse-builtin`, and Hex fallback previews expose a direct "Find Plugin" button pre-filtered by file extension.
5. **Zero Pre-Release Backward-Compatibility Baggage**:
   - Evolve `glimpse-core` IR, C-ABI v2, IPC schemas, and `RainVice/glimpse-plugin` cleanly without keeping legacy aliases or obsolete shims.

---

## 2. Rendering, 2D Virtual Scrolling & Zero-Copy Worker IPC

1. **NEVER silently drop file content beyond a syntax-highlighting cap**:
   - `PreparedTextView::build` always preserves **all lines** present in `content`.
   - Visible lines beyond eager highlight AND horizontal slices of oversized lines request on-demand highlighting asynchronously via `WorkerClient::call_capability("text.highlight", ...)` (in-process built-in lexer when no external highlighter is installed, or external `dev.glimpse.highlight` via Capability Bus), cached in a bounded LRU map (`MAX_VIEWPORT_HL_CACHE_ENTRIES = 512`).
2. **TRUE 2D (Vertical + Horizontal) virtual scrolling**:
   - `ui_runtime/virtual_text.rs` uses fixed-height visual rows in both unwrapped (horizontal column virtualization) and word-wrap (`WrappedTextCache`) modes with 1:1 GPU minimap alignment.
   - Always guard `f32::clamp(min, max)` with `min.is_finite() && max.is_finite() && min <= max`.
3. **Zero-Copy Worker Raw Passthrough (`GW02`)**:
   - When an external native plugin returns a plain `PluginResponse::View` requiring no host mutation, `glimpse-worker` forwards the raw C-ABI v2 wire bytes directly without double JSON deserialization/re-serialization.

---

## 3. Native GPUI `MediaStage`, Generic `NativeSurface` & Optional `WebFrame`

1. **Default 0 WebView**:
   - Everyday plugins and built-ins render natively in GPUI (`MediaStage`, `PageFlow`, `RichText`, `RichTable`, `DataGrid`, `VirtualList`, `VirtualText`, `VectorCanvas`).
   - `UiNode::WebFrame` is created lazily ONLY on explicit user opt-in (HTML WebView mode) or browser-only rendering (complex SVG, `.url`/`.webloc`, 3D WebGL, `NativeSurface` fallback) and reaped after 60s idle.
2. **Engine-Blind Generic `UiNode::NativeSurface` (`glimpse_surface_v1`)**:
   - `crates/glimpse-viewer/src/native_surface.rs` stays 100% codec-blind and engine-blind.
   - `hide_overlay`, `ReleaseWorkers`, `ReloadPlugins`, idle exit, and `Quit` MUST immediately call `native_surface.destroy_all()` (destroying instances + unloading DLL/dylib handles so audio stops immediately and Windows plugin updates never hit file locks).

---

## 4. Windows Floating Overlay & Cold-Start Polish

1. **Zero Transparent Mica Flash**:
   - Create HWND hidden (`WindowOptions::show = false`), apply `WS_EX_TOOLWINDOW | WS_EX_LAYERED` (`alpha = 0`), prepare showing transparently, and commit full opacity inside `window.on_next_frame(...)` after Frame 1 presents.
2. **Cold-Start Layout Bounds Synchronization**:
   - Immediately call `window.bounds_changed(cx)` after `SetWindowPos` / `SWP_FRAMECHANGED`.
3. **No Taskbar Entry / No Focus Steal**:
   - Preserve `WS_EX_TOOLWINDOW`, `SWP_NOACTIVATE`, and `DWMWCP_ROUND`.

---

## 5. Error Boundary, Diagnostics & Uniform Issue Routing

1. Wrap workspace rendering and custom `canvas` paint callbacks in `crash_guard::run_error_boundary`.
2. Route issues uniformly via `manifest.repository` (`IssueTarget::{CoreRepo, PluginRepo, PluginNoRepo}`), offering **Copy Error Log**, **Open as Hex**, **Report Issue**, and **Retry**.

---

## 6. Verification & Release Packaging

1. **Mandatory Pre-Push Checks**:
   ```bash
   cargo fmt --all -- --check
   cargo check -p glimpse-plugin --no-default-features
   cargo test --workspace
   cargo clippy --workspace --all-targets -- -D warnings
   ```
   All checks MUST pass with zero warnings.
2. **Packaging**:
   - Windows Installer (`installer/windows/glimpse.iss`, Inno Setup 6) ships the single `Glimpse.exe`.
   - macOS release packages `Glimpse.app/Contents/MacOS/Glimpse` into an LZMA-compressed DMG (`-format ULMO`).
   - Windows Portable zips `Glimpse.exe` + `portable.mode` with `-CompressionLevel Optimal`.

---

## 7. Permanent Arke Frame + Surface/Paper UI Contract (`DESIGN.md`)

1. **Native Frame + Surface/Paper Aesthetic**:
   - All native GPUI interfaces MUST follow [`DESIGN.md`](DESIGN.md) via `crates/glimpse-ui`:
     - **Quick Look Preview Overlay** (`FrameStyle::Unified`): flush panes separated strictly by `1px` hairline borders (`line`) with draggable `1px` splitters — zero floating island cards, zero 8px outer canvas gaps, and native OS right-click menus (`show_popup_menu`).
     - **Standalone Tool Windows (`--plugins`)** (`FrameStyle::FramePaper`): translucent Frame top bar + rail sidebar (`ground`) framing a rounded elevated Paper workspace (`surface`).
   - Support 4 cohesive theme palettes (`System`, `Light`, `Dark`, `Gray`), 3 UI densities (`Compact`, `Standard`, `Comfortable`), optional custom accent color, and tabular numerals (`tnum`).
