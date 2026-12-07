#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod crash_guard;
mod header_layout;
mod ipc_queue;
mod islands;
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

use std::{borrow::Cow, io::ErrorKind, path::PathBuf};

use glimpse_core::{AppConfig, HotkeyConfig, HotkeySlot, PluginManagerTab, RequestId};
use glimpse_ipc::{
    DaemonCommand, IpcError, IpcServer, manager_endpoint, send_message, viewer_endpoint,
};
use gpui_kit::{
    assets::{Assets, icon_assets},
    component::{scroll::ScrollbarMode, theme::Theme},
    *,
};
use tracing::{info, warn};

use crate::{
    ipc_queue::spawn_viewer_ipc_listener, plugin_manager::PluginManagerWindow, state::GlimpseViewer,
};

// Bundle all Lucide SVG icons used by `IconToken`, standardized host chrome, Settings, and Plugin Manager.
icon_assets!(
    ExtraIcons,
    [
        Archive,
        ArrowLeftRight,
        ArrowUpDown,
        ArrowUpToLine,
        Binary,
        BookOpen,
        Camera,
        Captions,
        Check,
        ChevronDown,
        ChevronLeft,
        ChevronRight,
        ChevronUp,
        ChevronsDownUp,
        Clock,
        Code,
        Columns2,
        Copy,
        Download,
        ExternalLink,
        Eye,
        File,
        FileText,
        Film,
        FlipHorizontal2,
        FlipVertical2,
        Folder,
        FolderOpen,
        Funnel,
        Globe,
        Grid2x2,
        Image,
        Info,
        Keyboard,
        Languages,
        LayoutGrid,
        Link,
        Lock,
        LockOpen,
        Map,
        Maximize,
        Maximize2,
        Minimize,
        Minimize2,
        Minus,
        Monitor,
        Moon,
        Music,
        Package,
        PanelLeft,
        Pause,
        Pin,
        PinOff,
        Play,
        RefreshCw,
        Repeat,
        RotateCcw,
        RotateCw,
        Save,
        Search,
        Settings,
        SkipBack,
        SkipForward,
        SlidersHorizontal,
        Sparkles,
        Sun,
        Table,
        TableOfContents,
        TextWrap,
        Trash,
        TriangleAlert,
        Type,
        Volume2,
        VolumeX,
        X,
        ZoomIn,
        ZoomOut,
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
    init(cx);
    let base: Vec<KeyBinding> = cx.key_bindings().borrow().bindings().cloned().collect();
    cx.set_global(BaseKeyBindings(base));

    let startup_cfg = AppConfig::load();
    let initial_mode = match startup_cfg.theme {
        glimpse_core::ThemePreference::System => {
            gpui_kit::component::theme::ThemeMode::from(cx.window_appearance())
        }
        glimpse_core::ThemePreference::Light => gpui_kit::component::theme::ThemeMode::Light,
        glimpse_core::ThemePreference::Dark => gpui_kit::component::theme::ThemeMode::Dark,
    };
    Theme::change(initial_mode, None, cx);
    Theme::set_scrollbar_mode(ScrollbarMode::Always, cx);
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
    application().with_assets(GlimpseAssets).run(move |cx| {
        init_gpui_theme(cx);
        let bounds = Bounds::centered(None, size(px(940.0), px(640.0)), cx);
        let queue = ipc_queue_cell.borrow_mut().take();
        let query = query_cell.borrow_mut().take();

        #[cfg(target_os = "windows")]
        let backdrop = WindowBackgroundAppearance::MicaBackdrop;
        #[cfg(not(target_os = "windows"))]
        let backdrop = WindowBackgroundAppearance::Blurred;

        open_window(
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
            cx,
            move |window, cx| {
                cx.new(|cx| PluginManagerWindow::new(initial_tab, query, queue, window, cx))
            },
        )
        .expect("failed to open Glimpse Plugin Manager window");
    });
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
    let mut plugins_mode = false;
    let mut manager_tab = PluginManagerTab::Installed;
    let mut manager_query: Option<String> = None;
    let mut initial_paths = Vec::new();
    for arg in std::env::args_os().skip(1) {
        let s = arg.to_string_lossy();
        if s == "--serve" {
            serve_mode = true;
        } else if s == "--hidden" {
            hidden_mode = true;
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
                    let cmd = DaemonCommand::Preview {
                        req_id: RequestId(1),
                        paths: initial_paths,
                        only_if_visible: false,
                        respect_pin: false,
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
                window_min_size: Some(size(px(560.0), px(380.0))),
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
