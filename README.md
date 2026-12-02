# Glimpse

> Ultra-lightweight, instant file previewer for **Windows** and **macOS**, built with **Rust** and **GPUI**.

## Architecture Highlights

- **Dual-Process Microkernel**:
  - `glimpse-daemon`: Pure OS-native resident process (no GPU/UI framework linked, targeting **≤ 5 MB** idle RAM).
  - `glimpse-viewer`: GPU-accelerated GPUI (`gpui-kit`) window spawned on demand and reclaimed after an idle grace window.
- **First-Class Lazy Plugin System** (`glimpse-plugin`):
  - Scans only `manifest.toml` on startup (zero eager plugin code loading).
  - Supports **Format**, **Inspector (Spotter)**, and **Action** extension points via **WASM** and **Subprocess (JSON-RPC)** runtimes.
  - `.glimpseplugin` package format for instant preview-and-install workflow.
- **Zero-UI-Dependency Core & Decoders** (`glimpse-core`, `glimpse-decoders`, `glimpse-ipc`):
  - Fully unit-testable in headless CI with clean `PreviewDocument` intermediate representation.

## Workspace Layout

```text
crates/
├── glimpse-core        # FileProbe, PreviewDocument IR, CancelToken, Config, PluginManifest
├── glimpse-ipc         # Length-prefixed Named Pipe / Unix Socket IPC protocol
├── glimpse-decoders    # Built-in fast decoders (Text, Folder, Hex/Fallback, ...)
├── glimpse-plugin      # Lazy manifest registry & plugin runtimes
├── glimpse-plugin-sdk  # Public SDK contract for community plugins
├── glimpse-platform    # Windows (windows-rs) & macOS (objc2) native bridges
├── glimpse-daemon      # Ultra-lightweight resident tray & trigger daemon
├── glimpse-cli         # Command-line entrypoint (`glimpse <path...>`)
└── glimpse-viewer      # GPUI preview window host (`gpui-kit`)
```

## Built-in Decoders (Phase 1)

| Priority | Decoder | Formats |
| :-: | :--- | :--- |
| 80 | `builtin.design_thumbnail` | Figma (`.fig`), Sketch (`.sketch`), XMind (`.xmind`), Krita (`.kra`) embedded thumbnails |
| 60 | `builtin.image` | PNG, JPEG, GIF (animated), WebP (animated), SVG, BMP, ICO, TIFF, PNM |
| 55 | `builtin.markdown` | CommonMark + GFM tables, task lists, code blocks (native GPUI rendering) |
| 55 | `builtin.table` | CSV, TSV (UTF-8/GBK auto-detect), Excel (`.xlsx`, `.xls`, `.xlsm`, `.xlsb`, `.ods` multi-sheet) |
| 50 | `builtin.archive` | ZIP, TAR, TAR.GZ / TGZ, JAR, WHL, EPUB, APK, `.glimpseplugin` (read-only directory tree) |
| 20 | `builtin.text` | Code & text with `memmap2` bounded reads, UTF-8/UTF-16/GBK detection, pure-Rust `syntect` highlighting |
| 10 | `builtin.folder` | Cancellable directory listing & summary |
| 0 | `builtin.hex_fallback` | Universal hex + ASCII binary inspector |

## Keyboard Shortcuts

- `Esc` — Close search bar, or close preview window
- `←` / `→` — Navigate selected files or adjacent directory siblings (backed by a background LRU Preloader)
- `Ctrl/Cmd + F` — Live in-preview search & row/entry filtering
- `Ctrl/Cmd + C` — Copy Anything (copies rendered image on Image view, text/Markdown/TSV/Hex otherwise)
- `Ctrl/Cmd + I` — Toggle Spotter metadata inspector sidebar
- `Ctrl/Cmd + P` — Toggle Pin mode
- `Ctrl/Cmd + =` / `-` / `0` — Image zoom in / zoom out / Fit

## Quick Start

```bash
# Run core/decoder/ipc/plugin tests
cargo test --workspace --exclude glimpse-viewer

# Probe any file from CLI
cargo run -p glimpse-cli -- --probe README.md

# Launch the GPUI preview window (requires Windows MSVC+CMake or macOS Xcode)
cargo run -p glimpse-viewer -- README.md
```

## License

Dual-licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at your option.
