#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod crash_guard;
mod document_ops;
mod ipc_queue;
mod islands;
mod media_loader;
mod navigation;
mod render_body;
mod render_chrome;
mod selectable_text;
mod state;
mod viewer_lifecycle;
mod views;
mod webview;
mod worker_client;

use std::{borrow::Cow, io::ErrorKind, path::PathBuf};

use glimpse_core::RequestId;
use glimpse_ipc::{DaemonCommand, IpcError, IpcServer, send_message, viewer_endpoint};
use gpui_kit::{
    assets::{Assets, icon_assets},
    component::{scroll::ScrollbarMode, theme::Theme},
    *,
};
use tracing::{info, warn};

use crate::{ipc_queue::spawn_viewer_ipc_listener, state::GlimpseViewer};

// Bundle extra Lucide SVG icons not pre-embedded in gpui_kit's default `Assets`.
icon_assets!(
    ExtraIcons,
    [
        ArrowUpToLine,
        Binary,
        Pin,
        PinOff,
        ZoomIn,
        ZoomOut,
        TableOfContents,
        Code,
        Maximize2,
        Minimize2,
        Grid2x2,
        Link,
        ChevronsDownUp,
        FileCode,
        FileArchive,
        FileImage,
        FileSpreadsheet,
        Music,
        TextWrap,
        Map,
        Globe,
        LayoutGrid,
    ]
);

struct GlimpseAssets;

impl AssetSource for GlimpseAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut items = Assets.list(path)?;
        items.extend(ExtraIcons.list(path)?);
        Ok(items)
    }
}

actions!(
    glimpse_viewer,
    [
        Dismiss,
        SpaceDismiss,
        OpenCurrent,
        PrevFile,
        NextFile,
        ToggleSearch,
        GoToLine,
        CopyCurrent,
        SelectAllText,
        ToggleSpotter,
        TogglePin,
        ToggleWordWrap,
        ZoomIn,
        ZoomOut,
        ZoomReset
    ]
);

fn bind_shortcuts(cx: &mut App) {
    // Preview-level navigation & dismissal keys MUST NOT match inside focused `Input` widgets
    // so Space, Enter, Escape, Left/Right, Ctrl+A, Ctrl+C, and CJK IME work 100% natively.
    const VIEWER_NO_INPUT: Option<&str> = Some("GlimpseViewer && !Input");
    const VIEWER_ANY: Option<&str> = Some("GlimpseViewer");
    const VIEWER_IN_INPUT: Option<&str> = Some("GlimpseViewer && Input");

    cx.bind_keys([
        KeyBinding::new("escape", Dismiss, VIEWER_NO_INPUT),
        KeyBinding::new("space", SpaceDismiss, VIEWER_NO_INPUT),
        KeyBinding::new("enter", OpenCurrent, VIEWER_NO_INPUT),
        KeyBinding::new("left", PrevFile, VIEWER_NO_INPUT),
        KeyBinding::new("right", NextFile, VIEWER_NO_INPUT),
        KeyBinding::new("alt-z", ToggleWordWrap, VIEWER_NO_INPUT),
    ]);

    #[cfg(target_os = "macos")]
    cx.bind_keys([
        KeyBinding::new("cmd-f", ToggleSearch, VIEWER_ANY),
        KeyBinding::new("cmd-f", ToggleSearch, VIEWER_IN_INPUT),
        KeyBinding::new("cmd-g", GoToLine, VIEWER_ANY),
        KeyBinding::new("cmd-g", GoToLine, VIEWER_IN_INPUT),
        KeyBinding::new("cmd-c", CopyCurrent, VIEWER_NO_INPUT),
        KeyBinding::new("cmd-a", SelectAllText, VIEWER_NO_INPUT),
        KeyBinding::new("cmd-i", ToggleSpotter, VIEWER_ANY),
        KeyBinding::new("cmd-p", TogglePin, VIEWER_ANY),
        KeyBinding::new("cmd-=", ZoomIn, VIEWER_ANY),
        KeyBinding::new("cmd--", ZoomOut, VIEWER_ANY),
        KeyBinding::new("cmd-0", ZoomReset, VIEWER_ANY),
    ]);

    #[cfg(not(target_os = "macos"))]
    cx.bind_keys([
        KeyBinding::new("ctrl-f", ToggleSearch, VIEWER_ANY),
        KeyBinding::new("ctrl-f", ToggleSearch, VIEWER_IN_INPUT),
        KeyBinding::new("ctrl-g", GoToLine, VIEWER_ANY),
        KeyBinding::new("ctrl-g", GoToLine, VIEWER_IN_INPUT),
        KeyBinding::new("ctrl-c", CopyCurrent, VIEWER_NO_INPUT),
        KeyBinding::new("ctrl-a", SelectAllText, VIEWER_NO_INPUT),
        KeyBinding::new("ctrl-i", ToggleSpotter, VIEWER_ANY),
        KeyBinding::new("ctrl-p", TogglePin, VIEWER_ANY),
        KeyBinding::new("ctrl-=", ZoomIn, VIEWER_ANY),
        KeyBinding::new("ctrl--", ZoomOut, VIEWER_ANY),
        KeyBinding::new("ctrl-0", ZoomReset, VIEWER_ANY),
    ]);
}

fn main() {
    crash_guard::install_viewer_panic_hook();

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "glimpse_viewer=info".into()),
        )
        .init();

    let mut serve_mode = false;
    let mut hidden_mode = false;
    let mut initial_paths = Vec::new();
    for arg in std::env::args_os().skip(1) {
        if arg == "--serve" {
            serve_mode = true;
        } else if arg == "--hidden" {
            hidden_mode = true;
        } else {
            initial_paths.push(PathBuf::from(arg));
        }
    }
    if !initial_paths.is_empty() {
        hidden_mode = false;
    }

    let ipc_queue = if serve_mode {
        let ep = viewer_endpoint();
        match IpcServer::bind(&ep) {
            Ok(server) => {
                info!(endpoint = %ep, hidden = hidden_mode, "glimpse-viewer IPC server active");
                Some(spawn_viewer_ipc_listener(server))
            }
            Err(IpcError::Io(err)) if err.kind() == ErrorKind::AddrInUse => {
                if !initial_paths.is_empty() {
                    let cmd = DaemonCommand::Preview {
                        req_id: RequestId(1),
                        paths: initial_paths,
                        only_if_visible: false,
                    };
                    let _ = send_message(&ep, &cmd);
                }
                return;
            }
            Err(err) => {
                warn!(error = %err, endpoint = %ep, "failed to bind viewer IPC server; running standalone");
                serve_mode = false;
                hidden_mode = false;
                None
            }
        }
    } else {
        None
    };

    let ipc_queue_cell = std::cell::RefCell::new(ipc_queue);

    application().with_assets(GlimpseAssets).run(move |cx| {
        init(cx);
        Theme::set_scrollbar_mode(ScrollbarMode::Always, cx);
        bind_shortcuts(cx);

        let bounds = Bounds::centered(None, size(px(1040.0), px(700.0)), cx);
        let paths = initial_paths.clone();
        let queue = ipc_queue_cell.borrow_mut().take();

        #[cfg(target_os = "windows")]
        let backdrop = WindowBackgroundAppearance::MicaBackdrop;
        #[cfg(not(target_os = "windows"))]
        let backdrop = WindowBackgroundAppearance::Blurred;

        // On Windows, keep the HWND hidden during creation even for cold visible launches so
        // DWM never flashes an empty transparent Mica frame before GPUI presents Frame 1.
        #[cfg(target_os = "windows")]
        let initial_show = false;
        #[cfg(not(target_os = "windows"))]
        let initial_show = !hidden_mode;

        open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: None,
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                focus: false,
                show: initial_show,
                is_movable: true,
                is_resizable: true,
                is_minimizable: false,
                window_background: backdrop,
                window_min_size: Some(size(px(520.0), px(360.0))),
                ..Default::default()
            },
            cx,
            move |window, cx| {
                cx.new(|cx| {
                    GlimpseViewer::new(paths, serve_mode, hidden_mode, bounds, queue, window, cx)
                })
            },
        )
        .expect("failed to open Glimpse preview overlay");
    });
}
