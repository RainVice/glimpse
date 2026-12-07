use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError, Sender},
    },
    time::Duration,
};

use glimpse_core::{AppConfig, AppUpdateManifest, Locale, PluginRegistryIndex, PluginUpdateInfo};
use glimpse_platform::{PlatformBridge, TrayBadgeState, TrayNotificationAction, native_platform};
use glimpse_updater::{
    AppUpdateCheck, AppUpdateLaunch, RegistryFetchResult, check_current_app_update,
    compute_plugin_updates, fetch_plugin_registry, launch_app_update_installer,
    scan_default_installed_manifests,
};
use tracing::{info, warn};

const STARTUP_CHECK_DELAY: Duration = Duration::from_secs(18);
const PERIODIC_CHECK_INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);

#[derive(Debug, Clone, Copy)]
enum UpdateSignal {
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

/// Lightweight background coordinator managing automatic Glimpse + plugin update checks,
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
                                run_background_check(&worker_state);
                            }
                            next_timeout = PERIODIC_CHECK_INTERVAL;
                        }
                    }
                }
            });

        Self { tx }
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
}

fn run_background_check(state: &Mutex<UpdateState>) {
    let (app_etag, plugin_etag) = {
        let Ok(mut guard) = state.lock() else {
            return;
        };
        if guard.checking {
            return;
        }
        guard.checking = true;
        (guard.app_etag.clone(), guard.plugin_etag.clone())
    };

    let cfg = AppConfig::load();
    let locale = Locale::from_config_or_system(&cfg);
    let s = locale.strings();

    let app_res = check_current_app_update(app_etag.as_deref());
    let reg_res = fetch_plugin_registry(cfg.plugin_registry_url.as_deref(), plugin_etag.as_deref());
    let installed = scan_default_installed_manifests();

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
            }
        }

        native_platform().update_tray_state(guard.to_badge());

        let app_ver = guard.app_manifest.as_ref().map(|m| m.version.clone());
        let plugin_count = guard.plugin_updates.len();
        let plugin_sig = guard.plugin_signature();

        let has_new_app = app_ver
            .as_ref()
            .is_some_and(|v| guard.notified_app_ver.as_deref() != Some(v.as_str()));
        let has_new_plugins = plugin_sig
            .as_ref()
            .is_some_and(|sig| guard.notified_plugin_sig.as_deref() != Some(sig.as_str()));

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
        } else {
            None
        };

        if app_ver.is_some() && has_new_app {
            guard.notified_app_ver = app_ver;
        }
        if plugin_sig.is_some() && has_new_plugins {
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

    #[cfg(target_os = "windows")]
    if glimpse_core::portable_root_dir().is_none() && manifest.windows_x64_installer.is_some() {
        native_platform().show_tray_notification(
            s.notify_downloading_title,
            s.notify_downloading_body,
            TrayNotificationAction::None,
        );
    }

    let outcome = match launch_app_update_installer(&manifest) {
        Ok(AppUpdateLaunch::InstallerStarted) => {
            info!(version = %manifest.version, "launched detached Glimpse updater");
            Ok(())
        }
        Ok(AppUpdateLaunch::OpenReleasePage(url)) => native_platform().open_url(&url),
        Err(err) => Err(err),
    };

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
