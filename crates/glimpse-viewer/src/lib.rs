mod crash_guard;
mod header_layout;
mod ipc_queue;
mod native_surface;
mod navigation;
mod plugin_manager;
mod selectable_text;
mod settings_view;
mod state;
mod ui_runtime;
mod viewer_lifecycle;
mod viewer_ops;
mod viewer_render;
mod webview;
mod worker_client;

use std::{ffi::OsString, io::ErrorKind, path::PathBuf};

use glimpse_core::{AppConfig, HotkeyConfig, HotkeySlot, PluginManagerTab, RequestId};
use glimpse_ipc::{
    DaemonCommand, IpcError, IpcServer, manager_endpoint, send_message, viewer_endpoint,
};
use glimpse_ui::{gpui, *};
use tracing::{info, warn};

use crate::{
    ipc_queue::spawn_viewer_ipc_listener, plugin_manager::PluginManagerWindow, state::GlimpseViewer,
};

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
        ToggleTopmost,
        ToggleFullscreen,
        ToggleWordWrap,
        ZoomIn,
        ZoomOut,
        ZoomReset
    ]
);

/// Snapshot of `gpui-component` built-in bindings captured right after `init(cx)` so hot-reloading
/// user shortcuts via `cx.clear_key_bindings()` never strips `Input` / `List` / `Menu` keymaps.
struct BaseKeyBindings(Vec<KeyBinding>);

impl Global for BaseKeyBindings {}

/// Rebuilds all GPUI viewer keybindings live from `hotkeys` while preserving component defaults.
pub fn apply_viewer_hotkeys(cx: &mut App, hotkeys: &HotkeyConfig) {
    const VIEWER_NO_INPUT: Option<&str> = Some("GlimpseViewer && !Input");

    let base = cx
        .try_global::<BaseKeyBindings>()
        .map(|g| g.0.clone())
        .unwrap_or_default();

    cx.clear_key_bindings();
    if !base.is_empty() {
        cx.bind_keys(base);
    }

    let mut bindings = vec![
        KeyBinding::new("escape", Dismiss, VIEWER_NO_INPUT),
        KeyBinding::new("left", PrevFile, VIEWER_NO_INPUT),
        KeyBinding::new("right", NextFile, VIEWER_NO_INPUT),
    ];

    #[cfg(target_os = "macos")]
    {
        bindings.push(KeyBinding::new("cmd-c", CopyCurrent, VIEWER_NO_INPUT));
        bindings.push(KeyBinding::new("cmd-a", SelectAllText, VIEWER_NO_INPUT));
    }
    #[cfg(not(target_os = "macos"))]
    {
        bindings.push(KeyBinding::new("ctrl-c", CopyCurrent, VIEWER_NO_INPUT));
        bindings.push(KeyBinding::new("ctrl-a", SelectAllText, VIEWER_NO_INPUT));
    }

    let pred_no_input = KeyBindingContextPredicate::parse("GlimpseViewer && !Input")
        .ok()
        .map(std::rc::Rc::new);
    let pred_any = KeyBindingContextPredicate::parse("GlimpseViewer")
        .ok()
        .map(std::rc::Rc::new);
    let pred_in_input = KeyBindingContextPredicate::parse("GlimpseViewer && Input")
        .ok()
        .map(std::rc::Rc::new);

    let mut push_dynamic =
        |keystroke: &str,
         action: Box<dyn Action>,
         pred: &Option<std::rc::Rc<KeyBindingContextPredicate>>| {
            if let Ok(kb) = KeyBinding::load(keystroke, action, pred.clone(), false, None, cx) {
                bindings.push(kb);
            }
        };

    if let Some(spec) = hotkeys.parsed_global_preview() {
        push_dynamic(
            &spec.to_gpui_keystroke(),
            Box::new(SpaceDismiss),
            &pred_no_input,
        );
    }
    if let Some(spec) = hotkeys.parsed(HotkeySlot::OpenDefault) {
        push_dynamic(
            &spec.to_gpui_keystroke(),
            Box::new(OpenCurrent),
            &pred_no_input,
        );
    }
    if let Some(spec) = hotkeys.parsed(HotkeySlot::ToggleWordWrap) {
        push_dynamic(
            &spec.to_gpui_keystroke(),
            Box::new(ToggleWordWrap),
            &pred_no_input,
        );
    }
    if let Some(spec) = hotkeys.parsed(HotkeySlot::ToggleSearch) {
        let ks = spec.to_gpui_keystroke();
        push_dynamic(&ks, Box::new(ToggleSearch), &pred_any);
        push_dynamic(&ks, Box::new(ToggleSearch), &pred_in_input);
    }
    if let Some(spec) = hotkeys.parsed(HotkeySlot::GoToLine) {
        let ks = spec.to_gpui_keystroke();
        push_dynamic(&ks, Box::new(GoToLine), &pred_any);
        push_dynamic(&ks, Box::new(GoToLine), &pred_in_input);
    }
    if let Some(spec) = hotkeys.parsed(HotkeySlot::ToggleInspector) {
        push_dynamic(
            &spec.to_gpui_keystroke(),
            Box::new(ToggleSpotter),
            &pred_any,
        );
    }
    if let Some(spec) = hotkeys.parsed(HotkeySlot::TogglePin) {
        push_dynamic(&spec.to_gpui_keystroke(), Box::new(TogglePin), &pred_any);
    }
    if let Some(spec) = hotkeys.parsed(HotkeySlot::ToggleTopmost) {
        push_dynamic(
            &spec.to_gpui_keystroke(),
            Box::new(ToggleTopmost),
            &pred_any,
        );
    }
    if let Some(spec) = hotkeys.parsed(HotkeySlot::ToggleFullscreen) {
        push_dynamic(
            &spec.to_gpui_keystroke(),
            Box::new(ToggleFullscreen),
            &pred_any,
        );
    }
    if let Some(spec) = hotkeys.parsed(HotkeySlot::ZoomIn) {
        push_dynamic(&spec.to_gpui_keystroke(), Box::new(ZoomIn), &pred_any);
    }
    if let Some(spec) = hotkeys.parsed(HotkeySlot::ZoomOut) {
        push_dynamic(&spec.to_gpui_keystroke(), Box::new(ZoomOut), &pred_any);
    }
    if let Some(spec) = hotkeys.parsed(HotkeySlot::ZoomReset) {
        push_dynamic(&spec.to_gpui_keystroke(), Box::new(ZoomReset), &pred_any);
    }

    cx.bind_keys(bindings);
}

fn init_gpui_theme(cx: &mut App) {
    glimpse_ui::init(cx);
    let base: Vec<KeyBinding> = cx.key_bindings().borrow().bindings().cloned().collect();
    cx.set_global(BaseKeyBindings(base));

    let startup_cfg = AppConfig::load();
    Theme::apply_config(&startup_cfg, cx.window_appearance(), cx);
}

fn run_plugin_manager_window(initial_tab: PluginManagerTab, initial_query: Option<String>) {
    let _ = send_message(
        &viewer_endpoint(),
        &DaemonCommand::OpenPluginManager {
            tab: initial_tab,
            query: None,
        },
    );
    let ep = manager_endpoint();
    let ipc_queue = match IpcServer::bind(&ep) {
        Ok(server) => {
            info!(endpoint = %ep, "Plugin Manager single-instance IPC server active");
            Some(spawn_viewer_ipc_listener(server))
        }
        Err(IpcError::Io(err)) if err.kind() == ErrorKind::AddrInUse => {
            let _ = send_message(
                &ep,
                &DaemonCommand::OpenPluginManager {
                    tab: initial_tab,
                    query: initial_query,
                },
            );
            return;
        }
        Err(err) => {
            warn!(error = %err, "failed to bind Plugin Manager IPC server; opening standalone");
            None
        }
    };

    let ipc_queue_cell = std::cell::RefCell::new(ipc_queue);
    let query_cell = std::cell::RefCell::new(initial_query);
    application().with_assets(GlimpseIconAssets).run(move |cx| {
        init_gpui_theme(cx);
        let bounds = Bounds::centered(None, size(px(940.0), px(640.0)), cx);
        let queue = ipc_queue_cell.borrow_mut().take();
        let query = query_cell.borrow_mut().take();

        #[cfg(target_os = "windows")]
        let backdrop = WindowBackgroundAppearance::MicaBackdrop;
        #[cfg(not(target_os = "windows"))]
        let backdrop = WindowBackgroundAppearance::Blurred;

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: None,
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                focus: true,
                show: true,
                is_movable: true,
                is_resizable: true,
                is_minimizable: true,
                window_background: backdrop,
                window_min_size: Some(size(px(680.0), px(460.0))),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| PluginManagerWindow::new(initial_tab, query, queue, window, cx))
            },
        )
        .expect("failed to open Glimpse Plugin Manager window");
    });
}

pub fn run_viewer(args: &[OsString]) {
    crash_guard::install_viewer_panic_hook();

    let log_level = glimpse_core::resolve_rust_log_level("glimpse_viewer", "info")
        .parse::<tracing::level_filters::LevelFilter>()
        .unwrap_or(tracing::level_filters::LevelFilter::INFO);
    tracing_subscriber::fmt().with_max_level(log_level).init();

    let mut serve_mode = false;
    let mut hidden_mode = false;
    let mut toggle_mode = false;
    let mut plugins_mode = false;
    let mut manager_tab = PluginManagerTab::Installed;
    let mut manager_query: Option<String> = None;
    let mut initial_paths = Vec::new();
    for arg in args {
        let s = arg.to_string_lossy();
        if s == "--serve" {
            serve_mode = true;
        } else if s == "--hidden" {
            hidden_mode = true;
        } else if s == "--toggle" {
            toggle_mode = true;
        } else if s == "--plugins" {
            plugins_mode = true;
        } else if let Some(tab_val) = s.strip_prefix("--tab=") {
            manager_tab = match tab_val {
                "updates" => PluginManagerTab::Updates,
                "marketplace" => PluginManagerTab::Marketplace,
                "settings" => PluginManagerTab::Settings,
                _ => PluginManagerTab::Installed,
            };
        } else if let Some(q_val) = s.strip_prefix("--query=") {
            let trimmed = q_val.trim();
            if !trimmed.is_empty() {
                manager_query = Some(trimmed.to_string());
            }
        } else {
            initial_paths.push(PathBuf::from(arg));
        }
    }

    if plugins_mode {
        run_plugin_manager_window(manager_tab, manager_query);
        return;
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
                    let cmd = if toggle_mode {
                        DaemonCommand::Toggle {
                            req_id: RequestId(1),
                            paths: initial_paths,
                        }
                    } else {
                        DaemonCommand::Preview {
                            req_id: RequestId(1),
                            paths: initial_paths,
                            only_if_visible: false,
                            respect_pin: false,
                        }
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

    application().with_assets(GlimpseIconAssets).run(move |cx| {
        init_gpui_theme(cx);
        apply_viewer_hotkeys(cx, &AppConfig::load().hotkeys);

        let bounds = Bounds::centered(None, size(px(1040.0), px(700.0)), cx);
        let paths = initial_paths.clone();
        let queue = ipc_queue_cell.borrow_mut().take();

        #[cfg(target_os = "windows")]
        let backdrop = WindowBackgroundAppearance::MicaBackdrop;
        #[cfg(not(target_os = "windows"))]
        let backdrop = WindowBackgroundAppearance::Blurred;

        #[cfg(target_os = "windows")]
        let initial_show = false;
        #[cfg(not(target_os = "windows"))]
        let initial_show = !hidden_mode;

        cx.open_window(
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
                window_min_size: Some(size(px(560.0), px(380.0))),
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| {
                    GlimpseViewer::new(paths, serve_mode, hidden_mode, bounds, queue, window, cx)
                })
            },
        )
        .expect("failed to open Glimpse preview overlay");
    });
}
