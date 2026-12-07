#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod updater;

use std::{
    fs,
    io::ErrorKind,
    path::PathBuf,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use glimpse_core::{
    AppConfig, PluginManagerTab, RequestId, RequestIdGenerator, absolutize_path,
    default_plugins_dir, resolve_sibling_binary,
};
use glimpse_ipc::{
    DaemonCommand, IpcError, IpcServer, daemon_endpoint, is_endpoint_alive, manager_endpoint,
    read_message, send_message, viewer_endpoint,
};
use glimpse_platform::{HookKey, PlatformBridge, TrayCommand, native_platform};
use tracing::{debug, info, warn};

use crate::updater::UpdateCoordinator;

const ARROW_DEBOUNCE: Duration = Duration::from_millis(35);
const SPACE_DEBOUNCE: Duration = Duration::from_millis(90);
const FOREGROUND_PREWARM_DEBOUNCE: Duration = Duration::from_millis(120);
const VIEWER_SPAWN_COOLDOWN: Duration = Duration::from_millis(1500);
const WORKSET_TRIM_IDLE_DELAY: Duration = Duration::from_secs(3);

struct ViewerSupervisor {
    viewer_ep: String,
    spawn_state: Mutex<Option<Instant>>,
}

impl ViewerSupervisor {
    fn new(viewer_ep: String) -> Self {
        Self {
            viewer_ep,
            spawn_state: Mutex::new(None),
        }
    }

    fn is_running(&self) -> bool {
        is_endpoint_alive(&self.viewer_ep)
    }

    /// Sends a command only if a viewer instance is already listening.
    fn send_if_running(&self, cmd: &DaemonCommand) -> bool {
        send_message(&self.viewer_ep, cmd).is_ok()
    }

    /// Delivers `cmd` to an active viewer, spawning `glimpse-viewer --serve` on demand
    /// with the target paths passed directly so frame 1 displays immediately.
    fn dispatch(&self, cmd: &DaemonCommand) -> Result<()> {
        if send_message(&self.viewer_ep, cmd).is_ok() {
            return Ok(());
        }

        let initial_paths: &[PathBuf] = match cmd {
            DaemonCommand::Preview { paths, .. } | DaemonCommand::Toggle { paths, .. } => paths,
            _ => return Ok(()),
        };
        if initial_paths.is_empty() {
            return Ok(());
        }

        let mut last_spawn = self.spawn_state.lock().unwrap_or_else(|e| e.into_inner());

        // Re-check after acquiring lock in case a concurrent event just spawned the viewer.
        if send_message(&self.viewer_ep, cmd).is_ok() {
            return Ok(());
        }

        let viewer_bin = resolve_sibling_binary("glimpse-viewer");
        info!(viewer = %viewer_bin.display(), "spawning glimpse-viewer on demand");
        Command::new(&viewer_bin)
            .arg("--serve")
            .args(initial_paths)
            .spawn()
            .with_context(|| format!("failed to spawn viewer binary: {}", viewer_bin.display()))?;
        *last_spawn = Some(Instant::now());

        Ok(())
    }

    /// Pre-warms `glimpse-viewer --serve --hidden` in the background when the user enters
    /// File Explorer or Desktop so Spacebar popup hits a hot GPU/GPUI window (<40ms).
    fn prewarm(&self) {
        if self.is_running() {
            return;
        }
        let mut last_spawn = self.spawn_state.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_running() {
            return;
        }
        if last_spawn.is_some_and(|t| t.elapsed() < VIEWER_SPAWN_COOLDOWN) {
            return;
        }
        let viewer_bin = resolve_sibling_binary("glimpse-viewer");
        info!(viewer = %viewer_bin.display(), "pre-warming glimpse-viewer for file manager session");
        match Command::new(&viewer_bin)
            .args(["--serve", "--hidden"])
            .spawn()
        {
            Ok(_) => {
                *last_spawn = Some(Instant::now());
            }
            Err(err) => {
                warn!(error = %err, viewer = %viewer_bin.display(), "failed to pre-warm glimpse-viewer");
            }
        }
    }
}

const BOOTSTRAP_MARKER_FILE: &str = ".bootstrap-prompted";

/// Returns true exactly once on a fresh install when no plugins are installed yet and the user has
/// never been prompted before, writing a marker file so subsequent launches stay silent.
fn should_trigger_first_run_bootstrap(plugins_dir: &std::path::Path) -> bool {
    let marker = plugins_dir.join(BOOTSTRAP_MARKER_FILE);
    if marker.exists() {
        return false;
    }
    if let Ok(entries) = fs::read_dir(plugins_dir) {
        let has_any_plugin = entries
            .flatten()
            .any(|e| e.path().is_dir() && e.path().join("manifest.toml").is_file());
        if has_any_plugin {
            return false;
        }
    }
    if fs::create_dir_all(plugins_dir).is_ok() {
        let _ = fs::write(&marker, "prompted\n");
    }
    true
}

/// Opens or focuses the standalone Plugin Manager & Marketplace window (`glimpse-viewer --plugins`),
/// closing any active floating preview overlay first so the topmost preview never obscures it.
fn open_plugin_manager_window(tab: PluginManagerTab, query: Option<&str>) {
    let clean_query = query.map(str::trim).filter(|q| !q.is_empty());
    let cmd = DaemonCommand::OpenPluginManager {
        tab,
        query: clean_query.map(str::to_string),
    };
    let _ = send_message(&viewer_endpoint(), &cmd);
    let mgr_ep = manager_endpoint();
    if send_message(&mgr_ep, &cmd).is_ok() {
        return;
    }

    let tab_arg = match tab {
        PluginManagerTab::Installed => "--tab=installed",
        PluginManagerTab::Updates => "--tab=updates",
        PluginManagerTab::Marketplace => "--tab=marketplace",
        PluginManagerTab::Settings => "--tab=settings",
    };
    let viewer_bin = resolve_sibling_binary("glimpse-viewer");
    info!(viewer = %viewer_bin.display(), tab = tab_arg, query = ?clean_query, "launching standalone Plugin Manager window");
    let mut cmd = Command::new(&viewer_bin);
    cmd.args(["--plugins", tab_arg]);
    if let Some(q) = clean_query {
        cmd.arg(format!("--query={q}"));
    }
    if let Err(err) = cmd.spawn() {
        warn!(error = %err, "failed to launch Plugin Manager window");
    }
}

/// Gracefully requests any running Glimpse daemon, preview viewer, and plugin manager to exit.
/// Used by the Windows installer (`Glimpse.exe --quit`) before overwrite installation/uninstall.
fn send_graceful_quit_and_wait() {
    let daemon_ep = daemon_endpoint();
    let _ = send_message(&daemon_ep, &DaemonCommand::Quit);
    let _ = send_message(&viewer_endpoint(), &DaemonCommand::Quit);
    let _ = send_message(&manager_endpoint(), &DaemonCommand::Quit);

    let deadline = Instant::now() + Duration::from_millis(1800);
    while Instant::now() < deadline {
        if !is_endpoint_alive(&daemon_ep) && !is_endpoint_alive(&viewer_endpoint()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn spawn_ipc_server(
    server: IpcServer,
    supervisor: Arc<ViewerSupervisor>,
    updater: UpdateCoordinator,
    shutdown: Arc<AtomicBool>,
) -> Result<std::thread::JoinHandle<()>> {
    let handle = std::thread::Builder::new()
        .name("glimpse-daemon-ipc".to_string())
        .spawn(move || {
            while !shutdown.load(Ordering::Relaxed) {
                let mut stream = match server.accept() {
                    Ok(s) => s,
                    Err(err) => {
                        warn!(error = %err, "daemon IPC accept error");
                        std::thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                };

                let cmd = match read_message::<DaemonCommand>(&mut stream) {
                    Ok(cmd) => cmd,
                    Err(err) => {
                        debug!(error = %err, "ignoring empty/invalid daemon IPC connection");
                        continue;
                    }
                };

                match cmd {
                    DaemonCommand::Quit => {
                        info!("received Quit over daemon IPC");
                        shutdown.store(true, Ordering::Relaxed);
                        updater.shutdown();
                        let _ = supervisor.send_if_running(&DaemonCommand::Quit);
                        let _ = send_message(&manager_endpoint(), &DaemonCommand::Quit);
                        native_platform().stop_tray_loop();
                        break;
                    }
                    DaemonCommand::OpenPluginManager { tab, query } => {
                        open_plugin_manager_window(tab, query.as_deref());
                    }
                    DaemonCommand::RefreshUpdates => {
                        updater.refresh_local_plugins();
                    }
                    DaemonCommand::ReloadConfig => {
                        let cfg = AppConfig::load();
                        native_platform().set_global_preview_hotkey(
                            cfg.hotkeys.parsed_global_preview().as_ref(),
                        );
                        let _ = supervisor.send_if_running(&DaemonCommand::ReloadConfig);
                    }
                    DaemonCommand::Notify {
                        title,
                        body,
                        open_plugin_manager,
                    } => {
                        let action = if open_plugin_manager {
                            glimpse_platform::TrayNotificationAction::OpenPluginManager
                        } else {
                            glimpse_platform::TrayNotificationAction::None
                        };
                        native_platform().show_tray_notification(&title, &body, action);
                    }
                    other => {
                        if let Err(err) = supervisor.dispatch(&other) {
                            warn!(error = %err, "failed to dispatch command to viewer");
                        }
                    }
                }
            }
        })?;
    Ok(handle)
}

fn spawn_keyboard_worker(
    rx: Receiver<HookKey>,
    supervisor: Arc<ViewerSupervisor>,
    shutdown: Arc<AtomicBool>,
) -> Result<()> {
    std::thread::Builder::new()
        .name("glimpse-hook-worker".to_string())
        .spawn(move || {
            let platform = native_platform();
            let req_gen = RequestIdGenerator::new();
            let mut last_space: Option<Instant> = None;
            let mut needs_trim = false;

            while !shutdown.load(Ordering::Relaxed) {
                let key = if needs_trim {
                    match rx.recv_timeout(WORKSET_TRIM_IDLE_DELAY) {
                        Ok(k) => k,
                        Err(RecvTimeoutError::Timeout) => {
                            platform.trim_working_set();
                            needs_trim = false;
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    match rx.recv() {
                        Ok(k) => k,
                        Err(_) => break,
                    }
                };
                needs_trim = true;

                match key {
                    HookKey::TriggerPreview => {
                        let now = Instant::now();
                        if last_space.is_some_and(|prev| now.duration_since(prev) < SPACE_DEBOUNCE)
                        {
                            continue;
                        }
                        last_space = Some(now);

                        match platform.resolve_selection() {
                            Ok(Some(snapshot)) if !snapshot.selected.is_empty() => {
                                let cmd = DaemonCommand::Toggle {
                                    req_id: req_gen.next_id(),
                                    paths: snapshot.selected,
                                };
                                if let Err(err) = supervisor.dispatch(&cmd) {
                                    warn!(error = %err, "failed to toggle preview on trigger hotkey");
                                }
                            }
                            Ok(_) => {}
                            Err(err) => {
                                debug!(error = %err, "selection query failed on trigger hotkey");
                            }
                        }
                    }
                    HookKey::Left | HookKey::Right | HookKey::Up | HookKey::Down => {
                        if !supervisor.is_running() || !platform.is_file_manager_ready() {
                            continue;
                        }
                        follow_explorer_selection(
                            ARROW_DEBOUNCE,
                            false,
                            &rx,
                            &platform,
                            &supervisor,
                            &req_gen,
                        );
                    }
                    HookKey::MouseClick => {
                        if !supervisor.is_running() || !platform.is_foreground_file_manager() {
                            continue;
                        }
                        follow_explorer_selection(
                            Duration::from_millis(55),
                            true,
                            &rx,
                            &platform,
                            &supervisor,
                            &req_gen,
                        );
                    }
                    HookKey::Escape | HookKey::Enter => {
                        if platform.is_file_manager_ready() {
                            let _ = supervisor.send_if_running(&DaemonCommand::Close);
                        }
                    }
                }
            }
        })?;
    Ok(())
}

fn follow_explorer_selection(
    debounce: Duration,
    preserve_space: bool,
    rx: &Receiver<HookKey>,
    platform: &dyn PlatformBridge,
    supervisor: &ViewerSupervisor,
    req_gen: &RequestIdGenerator,
) {
    std::thread::sleep(debounce);
    let mut saw_space = false;
    let mut saw_cancel = false;
    while let Ok(next_key) = rx.try_recv() {
        match next_key {
            HookKey::TriggerPreview if preserve_space => saw_space = true,
            HookKey::Escape | HookKey::Enter => saw_cancel = true,
            _ => {}
        }
    }
    if saw_cancel {
        if platform.is_file_manager_ready() {
            let _ = supervisor.send_if_running(&DaemonCommand::Close);
        }
        return;
    }
    if saw_space {
        if let Ok(Some(snapshot)) = platform.resolve_selection()
            && !snapshot.selected.is_empty()
        {
            let cmd = DaemonCommand::Toggle {
                req_id: req_gen.next_id(),
                paths: snapshot.selected,
            };
            let _ = supervisor.dispatch(&cmd);
        }
        return;
    }
    if preserve_space && !platform.is_file_manager_ready() {
        return;
    }
    if let Ok(Some(snapshot)) = platform.resolve_selection()
        && !snapshot.selected.is_empty()
    {
        let cmd = DaemonCommand::Preview {
            req_id: req_gen.next_id(),
            paths: snapshot.selected,
            only_if_visible: true,
            respect_pin: true,
        };
        let _ = supervisor.send_if_running(&cmd);
    }
}

fn spawn_foreground_worker(
    rx: Receiver<bool>,
    supervisor: Arc<ViewerSupervisor>,
    shutdown: Arc<AtomicBool>,
) -> Result<()> {
    std::thread::Builder::new()
        .name("glimpse-fg-worker".to_string())
        .spawn(move || {
            let platform = native_platform();
            let mut needs_trim = false;

            while !shutdown.load(Ordering::Relaxed) {
                let mut in_file_manager = if needs_trim {
                    match rx.recv_timeout(WORKSET_TRIM_IDLE_DELAY) {
                        Ok(v) => v,
                        Err(RecvTimeoutError::Timeout) => {
                            platform.trim_working_set();
                            needs_trim = false;
                            continue;
                        }
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                } else {
                    match rx.recv() {
                        Ok(v) => v,
                        Err(_) => break,
                    }
                };
                needs_trim = true;

                while let Ok(newer) = rx.try_recv() {
                    in_file_manager = newer;
                }

                if in_file_manager {
                    if supervisor.is_running() {
                        let _ = supervisor.send_if_running(&DaemonCommand::SetForegroundContext {
                            in_file_manager: true,
                        });
                    } else {
                        std::thread::sleep(FOREGROUND_PREWARM_DEBOUNCE);
                        while let Ok(newer) = rx.try_recv() {
                            in_file_manager = newer;
                        }
                        if in_file_manager && !shutdown.load(Ordering::Relaxed) {
                            supervisor.prewarm();
                        }
                    }
                } else {
                    let _ = supervisor.send_if_running(&DaemonCommand::SetForegroundContext {
                        in_file_manager: false,
                    });
                }
            }
        })?;
    Ok(())
}

fn dispatch_direct_files(paths: Vec<PathBuf>) -> Result<()> {
    let abs_paths: Vec<PathBuf> = paths.into_iter().map(absolutize_path).collect();
    let cmd = DaemonCommand::Preview {
        req_id: RequestId(1),
        paths: abs_paths.clone(),
        only_if_visible: false,
        respect_pin: false,
    };

    if send_message(&viewer_endpoint(), &cmd).is_ok() {
        return Ok(());
    }
    if send_message(&daemon_endpoint(), &cmd).is_ok() {
        return Ok(());
    }

    let viewer_bin = resolve_sibling_binary("glimpse-viewer");
    Command::new(&viewer_bin)
        .arg("--serve")
        .args(&abs_paths)
        .spawn()
        .with_context(|| format!("failed to launch viewer binary: {}", viewer_bin.display()))?;
    Ok(())
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "glimpse_daemon=info".into()),
        )
        .init();

    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    if raw_args.iter().any(|a| a == "--quit") {
        send_graceful_quit_and_wait();
        return Ok(());
    }
    if raw_args.iter().any(|a| a == "--plugins") {
        open_plugin_manager_window(PluginManagerTab::Installed, None);
        return Ok(());
    }

    // Support direct file invocation (drag-and-drop onto Glimpse.exe, "Open with Glimpse",
    // or double-clicking a `.glimpseplugin` package) without spawning a console window.
    let direct_paths: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .filter(|arg| !arg.to_string_lossy().starts_with("--"))
        .map(PathBuf::from)
        .collect();
    if !direct_paths.is_empty() {
        return dispatch_direct_files(direct_paths);
    }

    let config = AppConfig::load();
    let platform = native_platform();
    let daemon_ep = daemon_endpoint();
    let viewer_ep = viewer_endpoint();

    let server = match IpcServer::bind(&daemon_ep) {
        Ok(s) => s,
        Err(IpcError::Io(err)) if err.kind() == ErrorKind::AddrInUse => {
            info!(endpoint = %daemon_ep, "Glimpse is already running in the system tray");
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };

    info!(
        platform = platform.platform_name(),
        daemon_endpoint = %daemon_ep,
        viewer_endpoint = %viewer_ep,
        idle_exit_secs = config.idle_exit_secs,
        preloader_capacity = config.preloader_capacity,
        auto_check_updates = config.auto_check_updates,
        "Glimpse resident service started"
    );

    let supervisor = Arc::new(ViewerSupervisor::new(viewer_ep));
    let shutdown = Arc::new(AtomicBool::new(false));
    let updater = UpdateCoordinator::start(shutdown.clone());

    let ipc_handle = spawn_ipc_server(
        server,
        supervisor.clone(),
        updater.clone(),
        shutdown.clone(),
    )?;

    platform.set_global_preview_hotkey(config.hotkeys.parsed_global_preview().as_ref());

    if let Some(rx) = platform.start_keyboard_hook()? {
        spawn_keyboard_worker(rx, supervisor.clone(), shutdown.clone())?;
        info!("native global keyboard hook active");
    }

    if let Some(fg_rx) = platform.start_foreground_watcher()? {
        spawn_foreground_worker(fg_rx, supervisor.clone(), shutdown.clone())?;
        info!("context-aware foreground watcher active");
    }

    // On a fresh install with zero plugins, guide the user once into the Marketplace
    // so they can install the Official Core Preview Pack with one click.
    if should_trigger_first_run_bootstrap(&default_plugins_dir()) {
        info!("fresh install detected with no plugins; opening Plugin Marketplace");
        open_plugin_manager_window(PluginManagerTab::Marketplace, None);
    }

    // Release one-time startup/tray initialization pages back to the OS once settled.
    let trim_shutdown = shutdown.clone();
    let _ = std::thread::Builder::new()
        .name("glimpse-startup-trim".to_string())
        .spawn(move || {
            std::thread::sleep(Duration::from_millis(1500));
            if !trim_shutdown.load(Ordering::Relaxed) {
                native_platform().trim_working_set();
            }
        });

    let tray_supervisor = supervisor.clone();
    let tray_updater = updater.clone();
    let tray_shutdown = shutdown.clone();
    let ran_native_tray = platform.run_tray_loop(Box::new(move |cmd| {
        let p = native_platform();
        match cmd {
            TrayCommand::UpdateAppNow => {
                tray_updater.start_app_update();
            }
            TrayCommand::OpenPluginManager { updates_only } => {
                let tab = if updates_only {
                    PluginManagerTab::Updates
                } else {
                    PluginManagerTab::Installed
                };
                open_plugin_manager_window(tab, None);
                p.trim_working_set();
            }
            TrayCommand::OpenSettings => {
                open_plugin_manager_window(PluginManagerTab::Settings, None);
                p.trim_working_set();
            }
            TrayCommand::CheckForUpdates => {
                tray_updater.trigger_manual_check();
            }
            TrayCommand::ToggleAutoStart => {
                let next = !p.is_autostart_enabled();
                if let Err(err) = p.set_autostart(next) {
                    warn!(error = %err, enabled = next, "failed to toggle autostart");
                } else {
                    info!(enabled = next, "updated autostart setting");
                }
                p.trim_working_set();
            }
            TrayCommand::OpenPluginsFolder => {
                let dir = default_plugins_dir();
                if let Err(err) = fs::create_dir_all(&dir) {
                    warn!(error = %err, path = %dir.display(), "failed to create plugins dir");
                }
                if let Err(err) = p.open_with_default(&dir) {
                    warn!(error = %err, path = %dir.display(), "failed to open plugins dir");
                }
                p.trim_working_set();
            }
            TrayCommand::SetTheme(mode) => {
                let mut cfg = AppConfig::load();
                cfg.theme = mode;
                if let Err(err) = cfg.save() {
                    warn!(error = %err, "failed to persist theme config");
                } else {
                    info!(theme = ?cfg.theme, "updated Glimpse appearance preference");
                }
                let cmd = DaemonCommand::SetTheme { mode };
                let _ = tray_supervisor.send_if_running(&cmd);
                let _ = send_message(&manager_endpoint(), &cmd);
                p.trim_working_set();
            }
            TrayCommand::SetLanguage(lang_tag) => {
                let mut cfg = AppConfig::load();
                cfg.language = lang_tag.map(str::to_string);
                if let Err(err) = cfg.save() {
                    warn!(error = %err, "failed to persist language config");
                } else {
                    info!(language = ?cfg.language, "updated Glimpse UI language preference");
                }
                let cmd = DaemonCommand::SetLocale { tag: cfg.language };
                let _ = tray_supervisor.send_if_running(&cmd);
                let _ = send_message(&manager_endpoint(), &cmd);
                p.trim_working_set();
            }
            TrayCommand::Quit => {
                info!("tray requested quit");
                tray_shutdown.store(true, Ordering::Relaxed);
                tray_updater.shutdown();
                let _ = tray_supervisor.send_if_running(&DaemonCommand::Quit);
                let _ = send_message(&manager_endpoint(), &DaemonCommand::Quit);
            }
        }
    }))?;

    if !ran_native_tray {
        let _ = ipc_handle.join();
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_run_bootstrap_prompts_once_for_empty_dir_and_skips_when_plugins_exist() {
        let base = std::env::temp_dir().join(format!("glimpse-bootstrap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);

        // 1. Fresh empty directory triggers bootstrap once and writes marker
        let fresh = base.join("fresh");
        assert!(should_trigger_first_run_bootstrap(&fresh));
        assert!(fresh.join(BOOTSTRAP_MARKER_FILE).is_file());
        // 2. Second launch does not prompt again even if user skipped installing
        assert!(!should_trigger_first_run_bootstrap(&fresh));

        // 3. Directory already containing an installed plugin never prompts
        let existing = base.join("existing");
        let plugin_dir = existing.join("dev.glimpse.text");
        fs::create_dir_all(&plugin_dir).unwrap();
        fs::write(
            plugin_dir.join("manifest.toml"),
            "id = \"dev.glimpse.text\"",
        )
        .unwrap();
        assert!(!should_trigger_first_run_bootstrap(&existing));

        let _ = fs::remove_dir_all(&base);
    }
}
