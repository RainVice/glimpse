#[cfg(target_os = "windows")]
use std::process::Command;
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
    },
    time::Duration,
};

use glimpse_core::{
    AppConfig, AppUpdateManifest, CORE_REPO_URL, Locale, PluginRegistryIndex, PluginUpdateInfo,
    portable_root_dir,
};
use glimpse_platform::{PlatformBridge, TrayBadgeState, TrayNotificationAction, native_platform};
#[cfg(target_os = "windows")]
use glimpse_updater::download_verified_to_file;
use glimpse_updater::{
    AppUpdateCheck, RegistryFetchResult, check_current_app_update, compute_plugin_updates,
    fetch_plugin_registry, scan_default_installed_manifests,
};
use tracing::{info, warn};

const STARTUP_CHECK_DELAY: Duration = Duration::from_secs(18);
const PERIODIC_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, Clone, Copy)]
enum UpdateSignal {
    ManualCheck,
    RefreshLocalPlugins,
    StartAppUpdate,
    Shutdown,
}

#[derive(Default)]
struct UpdateState {
    app_manifest: Option<AppUpdateManifest>,
    app_etag: Option<String>,
    plugin_index: Option<PluginRegistryIndex>,
    plugin_etag: Option<String>,
    plugin_updates: Vec<PluginUpdateInfo>,
    notified_app_ver: Option<String>,
    notified_plugin_sig: Option<String>,
    checking: bool,
    downloading_app: bool,
}

impl UpdateState {
    fn to_badge(&self) -> TrayBadgeState {
        TrayBadgeState {
            app_update_version: self.app_manifest.as_ref().map(|m| m.version.clone()),
            plugin_update_count: self.plugin_updates.len(),
            checking: self.checking,
            downloading_app: self.downloading_app,
        }
    }

    fn plugin_signature(&self) -> Option<String> {
        if self.plugin_updates.is_empty() {
            return None;
        }
        Some(
            self.plugin_updates
                .iter()
                .map(|u| format!("{}@{}", u.id, u.latest_version))
                .collect::<Vec<_>>()
                .join(","),
        )
    }
}

/// Lightweight background coordinator managing automatic & manual Glimpse + plugin update checks,
/// tray badge synchronization, native OS notifications, and verified one-click self-updates.
#[derive(Clone)]
pub struct UpdateCoordinator {
    tx: Sender<UpdateSignal>,
}

impl UpdateCoordinator {
    pub fn start(shutdown: Arc<AtomicBool>) -> Self {
        let (tx, rx) = mpsc::channel();
        let state = Arc::new(Mutex::new(UpdateState::default()));

        let worker_state = Arc::clone(&state);
        let worker_shutdown = Arc::clone(&shutdown);
        let _ = std::thread::Builder::new()
            .name("glimpse-updater".to_string())
            .spawn(move || {
                let mut next_timeout = STARTUP_CHECK_DELAY;
                while !worker_shutdown.load(Ordering::Relaxed) {
                    match rx.recv_timeout(next_timeout) {
                        Ok(UpdateSignal::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                        Ok(UpdateSignal::ManualCheck) => {
                            run_check(&worker_state, true);
                            next_timeout = PERIODIC_CHECK_INTERVAL;
                        }
                        Ok(UpdateSignal::RefreshLocalPlugins) => {
                            refresh_local_plugins(&worker_state);
                        }
                        Ok(UpdateSignal::StartAppUpdate) => {
                            let st = Arc::clone(&worker_state);
                            let _ = std::thread::Builder::new()
                                .name("glimpse-app-download".to_string())
                                .spawn(move || perform_app_update(&st));
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            if AppConfig::load().auto_check_updates {
                                run_check(&worker_state, false);
                            }
                            next_timeout = PERIODIC_CHECK_INTERVAL;
                        }
                    }
                }
            });

        Self { tx }
    }

    pub fn trigger_manual_check(&self) {
        let _ = self.tx.send(UpdateSignal::ManualCheck);
    }

    pub fn refresh_local_plugins(&self) {
        let _ = self.tx.send(UpdateSignal::RefreshLocalPlugins);
    }

    pub fn start_app_update(&self) {
        let _ = self.tx.send(UpdateSignal::StartAppUpdate);
    }

    pub fn shutdown(&self) {
        let _ = self.tx.send(UpdateSignal::Shutdown);
    }
}

fn sync_tray(state: &Mutex<UpdateState>) {
    if let Ok(guard) = state.lock() {
        native_platform().update_tray_state(guard.to_badge());
    }
}

fn refresh_local_plugins(state: &Mutex<UpdateState>) {
    let cfg = AppConfig::load();
    let locale = Locale::from_config_or_system(&cfg);
    let installed = scan_default_installed_manifests();

    if let Ok(mut guard) = state.lock() {
        if let Some(index) = guard.plugin_index.as_ref() {
            guard.plugin_updates = compute_plugin_updates(&installed, index, locale);
        } else {
            guard.plugin_updates.clear();
        }
        if guard.plugin_updates.is_empty() {
            guard.notified_plugin_sig = None;
        }
        native_platform().update_tray_state(guard.to_badge());
    }
    native_platform().trim_working_set();
}

fn run_check(state: &Mutex<UpdateState>, manual: bool) {
    let (app_etag, plugin_etag) = {
        let Ok(mut guard) = state.lock() else {
            return;
        };
        if guard.checking {
            return;
        }
        guard.checking = true;
        native_platform().update_tray_state(guard.to_badge());
        // Manual checks bypass ETag so the user always gets fresh authoritative results.
        if manual {
            (None, None)
        } else {
            (guard.app_etag.clone(), guard.plugin_etag.clone())
        }
    };

    let cfg = AppConfig::load();
    let locale = Locale::from_config_or_system(&cfg);
    let s = locale.strings();

    let app_res = check_current_app_update(app_etag.as_deref());
    let reg_res = fetch_plugin_registry(cfg.plugin_registry_url.as_deref(), plugin_etag.as_deref());
    let installed = scan_default_installed_manifests();

    let mut app_err: Option<String> = None;
    let mut reg_err: Option<String> = None;

    let notification: Option<(String, String, TrayNotificationAction)> = {
        let Ok(mut guard) = state.lock() else {
            return;
        };
        guard.checking = false;

        match app_res {
            Ok(AppUpdateCheck::Available { manifest, etag }) => {
                info!(version = %manifest.version, "discovered newer Glimpse core release");
                guard.app_manifest = Some(*manifest);
                if etag.is_some() {
                    guard.app_etag = etag;
                }
            }
            Ok(AppUpdateCheck::UpToDate) => {
                guard.app_manifest = None;
                guard.notified_app_ver = None;
            }
            Ok(AppUpdateCheck::NotModified) => {}
            Err(err) => {
                warn!(error = %err, "failed to check Glimpse core updates");
                app_err = Some(err.to_string());
            }
        }

        match reg_res {
            Ok(RegistryFetchResult::Updated { index, etag }) => {
                guard.plugin_updates = compute_plugin_updates(&installed, &index, locale);
                guard.plugin_index = Some(index);
                if etag.is_some() {
                    guard.plugin_etag = etag;
                }
            }
            Ok(RegistryFetchResult::NotModified) => {
                if let Some(index) = guard.plugin_index.as_ref() {
                    guard.plugin_updates = compute_plugin_updates(&installed, index, locale);
                }
            }
            Err(err) => {
                warn!(error = %err, "failed to fetch plugin marketplace index");
                reg_err = Some(err.to_string());
            }
        }

        native_platform().update_tray_state(guard.to_badge());

        let app_ver = guard.app_manifest.as_ref().map(|m| m.version.clone());
        let plugin_count = guard.plugin_updates.len();
        let plugin_sig = guard.plugin_signature();

        let has_new_app = app_ver
            .as_ref()
            .is_some_and(|v| manual || guard.notified_app_ver.as_deref() != Some(v.as_str()));
        let has_new_plugins = plugin_sig.as_ref().is_some_and(|sig| {
            manual || guard.notified_plugin_sig.as_deref() != Some(sig.as_str())
        });

        let notif = if app_ver.is_some() && plugin_count > 0 && (has_new_app || has_new_plugins) {
            let v = app_ver.as_deref().unwrap_or("");
            Some((
                format!("{} (v{v} · {plugin_count})", s.notify_combined_update_title),
                s.notify_combined_update_body.to_string(),
                TrayNotificationAction::OpenPluginUpdates,
            ))
        } else if let Some(v) = app_ver.as_deref()
            && has_new_app
        {
            Some((
                format!("{} (v{v})", s.notify_app_update_title),
                s.notify_app_update_body.to_string(),
                TrayNotificationAction::UpdateApp,
            ))
        } else if plugin_count > 0 && has_new_plugins {
            let sample_names: String = guard
                .plugin_updates
                .iter()
                .take(3)
                .map(|u| u.name.as_str())
                .collect::<Vec<_>>()
                .join("、");
            let body = if sample_names.is_empty() {
                s.notify_plugin_update_body.to_string()
            } else {
                format!("{sample_names} — {}", s.notify_plugin_update_body)
            };
            Some((
                format!("{} ({plugin_count})", s.notify_plugin_update_title),
                body,
                TrayNotificationAction::OpenPluginUpdates,
            ))
        } else if manual {
            if let (Some(ae), Some(_)) = (app_err, reg_err) {
                Some((
                    s.notify_update_check_failed_title.to_string(),
                    ae,
                    TrayNotificationAction::None,
                ))
            } else {
                Some((
                    s.notify_up_to_date_title.to_string(),
                    s.notify_up_to_date_body.to_string(),
                    TrayNotificationAction::None,
                ))
            }
        } else {
            None
        };

        if app_ver.is_some() && (has_new_app || manual) {
            guard.notified_app_ver = app_ver;
        }
        if plugin_sig.is_some() && (has_new_plugins || manual) {
            guard.notified_plugin_sig = plugin_sig;
        }

        notif
    };

    if let Some((title, body, action)) = notification {
        native_platform().show_tray_notification(&title, &body, action);
    }
    native_platform().trim_working_set();
}

fn perform_app_update(state: &Mutex<UpdateState>) {
    let cfg = AppConfig::load();
    let s = Locale::from_config_or_system(&cfg).strings();

    let manifest = {
        let Ok(mut guard) = state.lock() else {
            return;
        };
        if guard.downloading_app {
            return;
        }
        let Some(m) = guard.app_manifest.clone() else {
            return;
        };
        guard.downloading_app = true;
        native_platform().update_tray_state(guard.to_badge());
        m
    };

    let release_page = manifest
        .notes_url
        .clone()
        .unwrap_or_else(|| format!("{CORE_REPO_URL}/releases"));

    let outcome = launch_app_update(&manifest, &release_page, s);

    if let Ok(mut guard) = state.lock() {
        guard.downloading_app = false;
    }
    sync_tray(state);

    if let Err(err) = outcome {
        warn!(error = %err, "failed to download or launch Glimpse update");
        native_platform().show_tray_notification(
            s.notify_download_failed_title,
            &err.to_string(),
            TrayNotificationAction::None,
        );
    }
    native_platform().trim_working_set();
}

fn launch_app_update(
    manifest: &AppUpdateManifest,
    release_page: &str,
    s: &glimpse_core::Strings,
) -> anyhow::Result<()> {
    #[cfg(target_os = "windows")]
    {
        // Installed Windows build: download verified Inno Setup installer & run silent overwrite update.
        if portable_root_dir().is_none()
            && let Some(installer) = &manifest.windows_x64_installer
        {
            native_platform().show_tray_notification(
                s.notify_downloading_title,
                s.notify_downloading_body,
                TrayNotificationAction::None,
            );
            let dest = std::env::temp_dir()
                .join("GlimpseUpdate")
                .join(format!("Glimpse-Setup-v{}-x64.exe", manifest.version));
            download_verified_to_file(&installer.url, &dest, installer.sha256.as_deref())?;
            info!(installer = %dest.display(), "launching verified Glimpse updater");
            Command::new(&dest)
                .args(["/SILENT", "/NORESTART", "/GLIMPSE_UPDATE=1"])
                .spawn()?;
            return Ok(());
        }
    }

    // Portable Windows build or macOS: open official release page for clean user download.
    let _ = (manifest, s, portable_root_dir());
    native_platform().open_url(release_page)
}
