#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use std::{
    fs,
    io::ErrorKind,
    path::PathBuf,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use glimpse_core::{AppConfig, RequestIdGenerator};
use glimpse_ipc::{
    DaemonCommand, IpcError, IpcServer, daemon_endpoint, is_endpoint_alive, read_message,
    send_message, viewer_endpoint,
};
use glimpse_platform::{HookKey, PlatformBridge, TrayCommand, native_platform};
use glimpse_plugin::{PluginRegistry, default_plugins_dir};
use tracing::{debug, info, warn};

const ARROW_DEBOUNCE: Duration = Duration::from_millis(35);
const SPACE_DEBOUNCE: Duration = Duration::from_millis(90);
const VIEWER_READY_POLL_INTERVAL: Duration = Duration::from_millis(40);
const VIEWER_READY_MAX_ATTEMPTS: usize = 75; // ~3 seconds

struct ViewerSupervisor {
    viewer_ep: String,
    spawn_lock: Mutex<()>,
}

impl ViewerSupervisor {
    fn new(viewer_ep: String) -> Self {
        Self {
            viewer_ep,
            spawn_lock: Mutex::new(()),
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
    /// when receiving `Preview` or `Toggle`.
    fn dispatch(&self, cmd: &DaemonCommand) -> Result<()> {
        if send_message(&self.viewer_ep, cmd).is_ok() {
            return Ok(());
        }

        if !matches!(
            cmd,
            DaemonCommand::Preview { .. } | DaemonCommand::Toggle { .. }
        ) {
            return Ok(());
        }

        let _guard = self.spawn_lock.lock().unwrap_or_else(|e| e.into_inner());

        // Re-check after acquiring lock in case a concurrent event just spawned the viewer.
        if send_message(&self.viewer_ep, cmd).is_ok() {
            return Ok(());
        }

        let viewer_bin = resolve_viewer_binary();
        info!(viewer = %viewer_bin.display(), "spawning glimpse-viewer on demand");
        Command::new(&viewer_bin)
            .arg("--serve")
            .spawn()
            .with_context(|| format!("failed to spawn viewer binary: {}", viewer_bin.display()))?;

        for _ in 0..VIEWER_READY_MAX_ATTEMPTS {
            std::thread::sleep(VIEWER_READY_POLL_INTERVAL);
            if send_message(&self.viewer_ep, cmd).is_ok() {
                return Ok(());
            }
        }

        anyhow::bail!(
            "timed out waiting for glimpse-viewer IPC endpoint: {}",
            self.viewer_ep
        )
    }
}

fn resolve_viewer_binary() -> PathBuf {
    let viewer_name = if cfg!(target_os = "windows") {
        "glimpse-viewer.exe"
    } else {
        "glimpse-viewer"
    };
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(viewer_name)))
        .filter(|candidate| candidate.is_file())
        .unwrap_or_else(|| PathBuf::from(viewer_name))
}

fn spawn_ipc_server(
    server: IpcServer,
    supervisor: Arc<ViewerSupervisor>,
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

                if matches!(cmd, DaemonCommand::Quit) {
                    info!("received Quit over daemon IPC");
                    let _ = supervisor.send_if_running(&DaemonCommand::Quit);
                    shutdown.store(true, Ordering::Relaxed);
                    break;
                }

                if let Err(err) = supervisor.dispatch(&cmd) {
                    warn!(error = %err, "failed to dispatch command to viewer");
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

            while !shutdown.load(Ordering::Relaxed) {
                let Ok(key) = rx.recv() else {
                    break;
                };

                match key {
                    HookKey::Space => {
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
                                    neighbors: snapshot.neighbors,
                                };
                                if let Err(err) = supervisor.dispatch(&cmd) {
                                    warn!(error = %err, "failed to toggle preview on Space");
                                }
                            }
                            Ok(_) => {}
                            Err(err) => {
                                debug!(error = %err, "selection query failed on Space");
                            }
                        }
                    }
                    HookKey::Left | HookKey::Right | HookKey::Up | HookKey::Down => {
                        if !supervisor.is_running() {
                            continue;
                        }
                        // Coalesce burst arrow navigation and allow Explorer to settle selection.
                        std::thread::sleep(ARROW_DEBOUNCE);
                        let mut latest_was_cancel = false;
                        while let Ok(next_key) = rx.try_recv() {
                            if matches!(next_key, HookKey::Escape | HookKey::Enter) {
                                latest_was_cancel = true;
                            }
                        }
                        if latest_was_cancel {
                            let _ = supervisor.send_if_running(&DaemonCommand::Close);
                            continue;
                        }

                        if let Ok(Some(snapshot)) = platform.resolve_selection()
                            && !snapshot.selected.is_empty()
                        {
                            let cmd = DaemonCommand::Preview {
                                req_id: req_gen.next_id(),
                                paths: snapshot.selected,
                                neighbors: snapshot.neighbors,
                            };
                            let _ = supervisor.send_if_running(&cmd);
                        }
                    }
                    HookKey::Escape | HookKey::Enter => {
                        let _ = supervisor.send_if_running(&DaemonCommand::Close);
                    }
                }
            }
        })?;
    Ok(())
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "glimpse_daemon=info".into()),
        )
        .init();

    let config = AppConfig::default();
    let platform = native_platform();
    let daemon_ep = daemon_endpoint();
    let viewer_ep = viewer_endpoint();

    let server = match IpcServer::bind(&daemon_ep) {
        Ok(s) => s,
        Err(IpcError::Io(err)) if err.kind() == ErrorKind::AddrInUse => {
            info!(endpoint = %daemon_ep, "glimpse-daemon is already running; exiting");
            return Ok(());
        }
        Err(err) => return Err(err.into()),
    };

    let mut plugins = PluginRegistry::new();
    let plugins_dir = default_plugins_dir();
    let plugin_count = plugins.scan_dir(&plugins_dir).unwrap_or(0);

    info!(
        platform = platform.platform_name(),
        daemon_endpoint = %daemon_ep,
        viewer_endpoint = %viewer_ep,
        idle_exit_secs = config.idle_exit_secs,
        preloader_capacity = config.preloader_capacity,
        plugins = plugin_count,
        "glimpse-daemon started"
    );

    let supervisor = Arc::new(ViewerSupervisor::new(viewer_ep));
    let shutdown = Arc::new(AtomicBool::new(false));

    let ipc_handle = spawn_ipc_server(server, supervisor.clone(), shutdown.clone())?;

    if let Some(rx) = platform.start_keyboard_hook()? {
        spawn_keyboard_worker(rx, supervisor.clone(), shutdown.clone())?;
        info!("native global keyboard hook active");
    }

    let tray_supervisor = supervisor.clone();
    let tray_shutdown = shutdown.clone();
    let ran_native_tray = platform.run_tray_loop(Box::new(move |cmd| {
        let p = native_platform();
        match cmd {
            TrayCommand::ToggleAutoStart => {
                let next = !p.is_autostart_enabled();
                if let Err(err) = p.set_autostart(next) {
                    warn!(error = %err, enabled = next, "failed to toggle autostart");
                } else {
                    info!(enabled = next, "updated autostart setting");
                }
            }
            TrayCommand::OpenPluginsFolder => {
                let dir = default_plugins_dir();
                if let Err(err) = fs::create_dir_all(&dir) {
                    warn!(error = %err, path = %dir.display(), "failed to create plugins dir");
                }
                if let Err(err) = p.open_with_default(&dir) {
                    warn!(error = %err, path = %dir.display(), "failed to open plugins dir");
                }
            }
            TrayCommand::Quit => {
                info!("tray requested quit");
                tray_shutdown.store(true, Ordering::Relaxed);
                let _ = tray_supervisor.send_if_running(&DaemonCommand::Quit);
            }
        }
    }))?;

    if !ran_native_tray {
        let _ = ipc_handle.join();
    }

    Ok(())
}
