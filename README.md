# Glimpse

> Ultra-lightweight, instant file previewer for **Windows** and **macOS**, built with **Rust** and **GPUI**.

## Architecture Highlights

- **Pure Microkernel Core (`RainVice/glimpse`)**:
  - `glimpse-daemon`: Pure OS-native resident process (no GPU/UI framework linked, targeting **≤ 5 MB** idle RAM).
  - `glimpse-viewer`: GPU-accelerated GPUI (`gpui-kit`) floating Islands UI window with zero format-decoder crates linked directly into the core binary.
  - Built-in microkernel decoders cover ONLY `.glimpseplugin` package installation previews and the universal Hex/Info fallback.
- **Independent Plugin Ecosystem ([`RainVice/glimpse-plugin`](https://github.com/RainVice/glimpse-plugin))**:
  - All 23 official format previewers (Folder, Text/Code, Highlight, Formatter, Markdown + LaTeX/Diagrams, PDF, Office, Table, E-Book/Comic, Image, Video, Audio, MediaInfo, Archive, HTML, Font, Design, Database, Mail, 3D Model, Package, Binary, Utility) live independently in `RainVice/glimpse-plugin`.
  - Scans only `manifest.toml` on startup (zero eager plugin code loading) and supports **Native C-ABI v2**, **WASM**, and **Subprocess (JSON-RPC)** runtimes.
  - **Zero-bundled thin core**: Glimpse ships only the 3-process microkernel; on first run (or on demand from the Hex fallback button), the built-in Plugin Marketplace offers one-click installation of the **Official Core Preview Pack** (with SHA-256 verification) so plugins update independently without rebuilding the main app.
  - Drop or Spacebar-preview any `.glimpseplugin` package for offline one-click installation.

## Workspace Layout

```text
crates/
├── glimpse-core        # FileProbe, UiNode IR, CancelToken, Config, i18n, SemVer & update models
├── glimpse-ipc         # Length-prefixed Named Pipe / Unix Socket IPC protocol
├── glimpse-decoders    # Microkernel decoders (.glimpseplugin installer preview & Hex fallback)
├── glimpse-plugin      # Lazy manifest registry, .glimpseplugin installer & Native/WASM/RPC host
├── glimpse-plugin-sdk  # Public SDK & C-ABI v2 contract for official and community plugins
├── glimpse-platform    # Windows (windows-rs) & macOS native bridges (tray badge, notifications, hooks)
├── glimpse-updater     # Pure-Rust HTTPS (ureq) + SHA-256 updater & plugin marketplace client
├── glimpse-worker      # Disposable out-of-process plugin execution sandbox
├── glimpse-daemon      # Ultra-lightweight resident tray, global hooks & auto-update scheduler
├── glimpse-cli         # Command-line entrypoint (`glimpse <path...>`)
└── glimpse-viewer      # GPUI floating Islands UI overlay & standalone Plugin Manager (`--plugins`)
DESIGN.md               # Permanent JetBrains Islands UI & window separation contract
```

## Keyboard Shortcuts

- `Space` / `Esc` — Toggle or close preview window (closes Lightbox / Search / Split preview first)
- `←` / `→` — Navigate sibling files or PDF pages (backed by background LRU Preloader)
- `Ctrl/Cmd + F` — Live in-preview search with `Cc` (case), `W` (whole word), and `.*` (regex) toggles
- `Ctrl/Cmd + C` — Copy selected text, active image/PDF page, or full content
- `Ctrl/Cmd + A` — Select all text in text/code/Markdown/HTML/hex views
- `Ctrl/Cmd + I` — Toggle Spotter file inspector island
- `Ctrl/Cmd + P` — Pin preview window (prevent auto-hide)
- `Ctrl/Cmd + =` / `-` / `0` / `Ctrl+Wheel` — Zoom image or PDF view / Reset to fit
- `Enter` — Open active file with system default application

## Quick Start

```bash
# Run workspace checks and tests
cargo test --workspace --exclude glimpse-viewer

# Probe any file from CLI
cargo run -p glimpse-cli -- --probe README.md

# Launch the GPUI preview window (Windows or macOS)
cargo run -p glimpse-viewer -- README.md
```

## License

Dual-licensed under either [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) at your option.
