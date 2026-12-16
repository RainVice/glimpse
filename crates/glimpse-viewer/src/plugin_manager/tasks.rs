use std::{fs, sync::Arc, time::Duration};

use glimpse_core::{AppConfig, PluginRegistryIndex, ReleaseAsset, default_plugins_dir};
use glimpse_ipc::{DaemonCommand, daemon_endpoint, send_message, viewer_endpoint};
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_ui::Context;
use glimpse_updater::{
    AppUpdateCheck, AppUpdateLaunch, RegistryFetchResult, check_current_app_update,
    download_verified_to_file, fetch_plugin_registry, launch_app_update_installer,
};
use tracing::{info, warn};

use crate::settings_view::AppUpdateUiState;

use super::{
    BatchKind, BatchProgress, ManagerAsyncResult, MutationKind, PluginManagerWindow,
    load_installed_sorted,
};

impl PluginManagerWindow {
    pub(super) fn check_app_update_manual(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.settings.app_update,
            AppUpdateUiState::Checking | AppUpdateUiState::Downloading(_)
        ) {
            return;
        }
        self.settings.app_update = AppUpdateUiState::Checking;
        let tx = self.async_tx.clone();
        let wake = Arc::clone(&self.async_wake);
        std::thread::Builder::new()
            .name("glimpse-app-update-check".to_string())
            .spawn(move || {
                let res = check_current_app_update(None).map_err(|e| e.to_string());
                let _ = tx.send(ManagerAsyncResult::AppUpdateChecked(res));
                wake.notify();
            })
            .ok();
        cx.notify();
    }

    pub(super) fn install_app_update(&mut self, cx: &mut Context<Self>) {
        let AppUpdateUiState::Available(manifest) = &self.settings.app_update else {
            return;
        };
        let manifest = *manifest.clone();
        self.settings.app_update = AppUpdateUiState::Downloading(manifest.version.clone());
        let tx = self.async_tx.clone();
        let wake = Arc::clone(&self.async_wake);
        std::thread::Builder::new()
            .name("glimpse-app-update-install".to_string())
            .spawn(move || {
                let res = launch_app_update_installer(&manifest).map_err(|e| e.to_string());
                let _ = tx.send(ManagerAsyncResult::AppUpdateLaunched(res));
                wake.notify();
            })
            .ok();
        cx.notify();
    }

    pub(super) fn refresh_catalog(&mut self, manual: bool, cx: &mut Context<Self>) {
        if self.loading_catalog {
            return;
        }
        self.loading_catalog = true;
        self.catalog_error = None;
        let tx = self.async_tx.clone();
        let wake = Arc::clone(&self.async_wake);
        let custom_url = AppConfig::load().plugin_registry_url;
        std::thread::Builder::new()
            .name("glimpse-pm-catalog".to_string())
            .spawn(move || {
                let res = match fetch_plugin_registry(custom_url.as_deref(), None) {
                    Ok(RegistryFetchResult::Updated { index, .. }) => Ok(index),
                    Ok(RegistryFetchResult::NotModified) => Ok(PluginRegistryIndex::default()),
                    Err(err) => Err(err.to_string()),
                };
                let _ = tx.send(ManagerAsyncResult::CatalogLoaded {
                    manual,
                    result: res,
                });
                wake.notify();
            })
            .ok();
        cx.notify();
    }

    pub(super) fn poll_async_results(&mut self, cx: &mut Context<Self>) {
        let was_busy = self.has_active_tasks();
        let mut changed = false;
        while let Ok(msg) = self.async_rx.try_recv() {
            changed = true;
            let s = self.locale.strings();
            match msg {
                ManagerAsyncResult::CatalogLoaded { manual, result } => {
                    self.loading_catalog = false;
                    self.installed = load_installed_sorted();
                    match result {
                        Ok(index) => {
                            self.catalog = Some(index);
                            self.catalog_error = None;
                            if manual {
                                let upd = self.count_updates();
                                if upd == 0 {
                                    self.status_notice = Some(s.pm_toast_up_to_date.to_string());
                                }
                            }
                        }
                        Err(err) => {
                            self.catalog_error = Some(err);
                        }
                    }
                }
                ManagerAsyncResult::AppUpdateChecked(result) => match result {
                    Ok(AppUpdateCheck::Available { manifest, .. }) => {
                        self.settings.app_update = AppUpdateUiState::Available(manifest);
                    }
                    Ok(AppUpdateCheck::UpToDate | AppUpdateCheck::NotModified) => {
                        self.settings.app_update = AppUpdateUiState::UpToDate;
                        self.status_notice = Some(s.settings_update_up_to_date.to_string());
                    }
                    Err(err) => {
                        self.settings.app_update = AppUpdateUiState::Error(err.clone());
                        self.status_notice =
                            Some(format!("{} {err}", s.settings_update_check_failed));
                    }
                },
                ManagerAsyncResult::AppUpdateLaunched(result) => match result {
                    Ok(AppUpdateLaunch::InstallerStarted) => {
                        self.settings.app_update = AppUpdateUiState::Launching;
                        self.status_notice = Some(s.settings_update_launching.to_string());
                    }
                    Ok(AppUpdateLaunch::OpenReleasePage(url)) => {
                        if let Err(err) = native_platform().open_url(&url) {
                            self.settings.app_update = AppUpdateUiState::Error(err.to_string());
                            self.status_notice =
                                Some(format!("{} {err}", s.notify_download_failed_title));
                        } else {
                            self.settings.app_update = AppUpdateUiState::Idle;
                        }
                    }
                    Err(err) => {
                        self.settings.app_update = AppUpdateUiState::Error(err.clone());
                        self.status_notice =
                            Some(format!("{} {err}", s.notify_download_failed_title));
                    }
                },
                ManagerAsyncResult::PluginMutated {
                    plugin_id,
                    plugin_name,
                    kind,
                    result,
                } => {
                    self.busy_plugins.remove(&plugin_id);
                    self.installed = load_installed_sorted();
                    match result {
                        Ok(ver_label) => {
                            let prefix = match kind {
                                MutationKind::Install => s.pm_toast_installed,
                                MutationKind::Update => s.pm_toast_updated,
                                MutationKind::Uninstall => s.pm_toast_uninstalled,
                            };
                            self.status_notice = Some(if ver_label.is_empty() {
                                format!("{prefix}: {plugin_name}")
                            } else {
                                format!("{prefix}: {plugin_name} v{ver_label}")
                            });
                        }
                        Err(err) => {
                            self.background_had_error = true;
                            self.status_notice = Some(format!("{} {err}", s.pm_toast_failed));
                        }
                    }
                }
                ManagerAsyncResult::BatchProgress(progress) => {
                    self.installed = load_installed_sorted();
                    self.batch_progress = Some(progress);
                }
                ManagerAsyncResult::BatchCompleted {
                    installed_count,
                    kind,
                    errors,
                } => {
                    self.batch_progress = None;
                    self.busy_plugins.clear();
                    self.installed = load_installed_sorted();
                    if errors.is_empty() {
                        let label = match kind {
                            BatchKind::CorePack => s.pm_toast_core_installed,
                            BatchKind::UpdateAll => s.pm_toast_all_updated,
                            BatchKind::CleanRetired => self.locale.tr(
                                "已移除已内置旧插件",
                                "已移除已內建舊外掛",
                                "内蔵済みの旧プラグインを削除しました",
                                "Removed retired built-in plugins",
                            ),
                        };
                        self.status_notice = Some(format!("{label} ({installed_count})"));
                    } else {
                        self.background_had_error = true;
                        self.status_notice =
                            Some(format!("{} {}", s.pm_toast_failed, errors.join("; ")));
                    }
                }
            }
        }

        // If the window was hidden to finish installs in the background and all tasks just ended,
        // send a completion notification and exit cleanly so zero background RAM stays allocated.
        if was_busy && !self.has_active_tasks() && self.hidden_for_background {
            let s = self.locale.strings();
            let body = if self.background_had_error {
                s.pm_bg_install_partial_body
            } else {
                s.pm_bg_install_done_body
            };
            let _ = send_message(
                &daemon_endpoint(),
                &DaemonCommand::Notify {
                    title: s.pm_bg_install_done_title.to_string(),
                    body: body.to_string(),
                    open_plugin_manager: self.background_had_error,
                },
            );
            cx.quit();
            return;
        }

        if changed {
            cx.notify();
        }
    }

    pub(super) fn install_or_update_plugin(
        &mut self,
        id: String,
        name: String,
        asset: ReleaseAsset,
        kind: MutationKind,
        cx: &mut Context<Self>,
    ) {
        if self.busy_plugins.contains(&id) || self.is_batch_running() {
            return;
        }
        self.busy_plugins.insert(id.clone());
        let tx = self.async_tx.clone();
        let wake = Arc::clone(&self.async_wake);
        std::thread::Builder::new()
            .name("glimpse-pm-install".to_string())
            .spawn(move || {
                let res = perform_plugin_download_and_install(&id, &asset);
                let _ = tx.send(ManagerAsyncResult::PluginMutated {
                    plugin_id: id,
                    plugin_name: name,
                    kind,
                    result: res.map_err(|e| e.to_string()),
                });
                wake.notify();
            })
            .ok();
        cx.notify();
    }

    pub(super) fn uninstall_plugin(&mut self, id: String, name: String, cx: &mut Context<Self>) {
        if self.busy_plugins.contains(&id) || self.is_batch_running() {
            return;
        }
        self.busy_plugins.insert(id.clone());
        let tx = self.async_tx.clone();
        let wake = Arc::clone(&self.async_wake);
        std::thread::Builder::new()
            .name("glimpse-pm-uninstall".to_string())
            .spawn(move || {
                let res = perform_plugin_uninstall(&id).map(|()| String::new());
                let _ = tx.send(ManagerAsyncResult::PluginMutated {
                    plugin_id: id,
                    plugin_name: name,
                    kind: MutationKind::Uninstall,
                    result: res.map_err(|e| e.to_string()),
                });
                wake.notify();
            })
            .ok();
        cx.notify();
    }

    fn run_batch_install(
        &mut self,
        targets: Vec<(String, String, ReleaseAsset)>,
        kind: BatchKind,
        cx: &mut Context<Self>,
    ) {
        if self.is_batch_running() || targets.is_empty() {
            return;
        }
        let total = targets.len();
        let first_name = targets[0].1.clone();
        self.batch_progress = Some(BatchProgress {
            done: 0,
            total,
            current_name: first_name,
            kind,
        });
        for (id, _, _) in &targets {
            self.busy_plugins.insert(id.clone());
        }
        let tx = self.async_tx.clone();
        let wake = Arc::clone(&self.async_wake);
        std::thread::Builder::new()
            .name("glimpse-pm-batch".to_string())
            .spawn(move || {
                release_preview_workers();
                let mut succeeded = 0usize;
                let mut errors = Vec::new();
                for (idx, (id, name, asset)) in targets.into_iter().enumerate() {
                    let _ = tx.send(ManagerAsyncResult::BatchProgress(BatchProgress {
                        done: idx,
                        total,
                        current_name: name,
                        kind,
                    }));
                    wake.notify();
                    match download_and_extract_single(&id, &asset) {
                        Ok(_) => succeeded += 1,
                        Err(err) => errors.push(format!("{id}: {err}")),
                    }
                }
                notify_plugins_reloaded();
                let _ = tx.send(ManagerAsyncResult::BatchCompleted {
                    installed_count: succeeded,
                    kind,
                    errors,
                });
                wake.notify();
            })
            .ok();
        cx.notify();
    }

    pub(super) fn update_all_plugins(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<(String, String, ReleaseAsset)> = self
            .build_merged_rows()
            .into_iter()
            .filter(|r| r.has_update)
            .filter_map(|r| r.download_asset.map(|a| (r.id, r.name, a)))
            .collect();
        self.run_batch_install(targets, BatchKind::UpdateAll, cx);
    }

    pub(super) fn install_core_pack(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<(String, String, ReleaseAsset)> = self
            .build_merged_rows()
            .into_iter()
            .filter(|r| r.bundled && r.installed_version.is_none())
            .filter_map(|r| r.download_asset.map(|a| (r.id, r.name, a)))
            .collect();
        self.run_batch_install(targets, BatchKind::CorePack, cx);
    }

    pub(super) fn remove_retired_builtin_plugins(&mut self, cx: &mut Context<Self>) {
        let targets: Vec<(String, String)> = self
            .installed
            .iter()
            .filter(|p| glimpse_core::is_retired_builtin_plugin(&p.manifest.id))
            .map(|p| (p.manifest.id.clone(), p.manifest.name.clone()))
            .collect();
        if self.is_batch_running() || targets.is_empty() {
            return;
        }
        let total = targets.len();
        let first_name = targets[0].1.clone();
        self.batch_progress = Some(BatchProgress {
            done: 0,
            total,
            current_name: first_name,
            kind: BatchKind::CleanRetired,
        });
        for (id, _) in &targets {
            self.busy_plugins.insert(id.clone());
        }
        let tx = self.async_tx.clone();
        let wake = Arc::clone(&self.async_wake);
        std::thread::Builder::new()
            .name("glimpse-pm-clean-retired".to_string())
            .spawn(move || {
                release_preview_workers();
                let plugins_dir = default_plugins_dir();
                let mut removed = 0usize;
                let mut errors = Vec::new();
                for (idx, (id, name)) in targets.into_iter().enumerate() {
                    let _ = tx.send(ManagerAsyncResult::BatchProgress(BatchProgress {
                        done: idx,
                        total,
                        current_name: name,
                        kind: BatchKind::CleanRetired,
                    }));
                    wake.notify();
                    match glimpse_plugin::uninstall_plugin(&id, &plugins_dir) {
                        Ok(()) => {
                            info!(id = %id, "removed retired built-in plugin");
                            removed += 1;
                        }
                        Err(err) => {
                            warn!(id = %id, error = %err, "failed to remove retired built-in plugin");
                            errors.push(format!("{id}: {err}"));
                        }
                    }
                }
                notify_plugins_reloaded();
                let _ = tx.send(ManagerAsyncResult::BatchCompleted {
                    installed_count: removed,
                    kind: BatchKind::CleanRetired,
                    errors,
                });
                wake.notify();
            })
            .ok();
        cx.notify();
    }
}

/// Signals any running preview viewer to terminate `glimpse-worker` so Windows releases `.dll` locks.
fn release_preview_workers() {
    if send_message(&viewer_endpoint(), &DaemonCommand::ReleaseWorkers).is_ok() {
        std::thread::sleep(Duration::from_millis(120));
    }
}

/// Signals the preview viewer to clear caches & reload plugins, and notifies Daemon to refresh its badge.
fn notify_plugins_reloaded() {
    let _ = send_message(&viewer_endpoint(), &DaemonCommand::ReloadPlugins);
    let _ = send_message(&daemon_endpoint(), &DaemonCommand::RefreshUpdates);
}

fn download_and_extract_single(plugin_id: &str, asset: &ReleaseAsset) -> anyhow::Result<String> {
    let dl_path = std::env::temp_dir()
        .join("GlimpsePluginDownloads")
        .join(format!("{plugin_id}.glimpseplugin"));
    download_verified_to_file(&asset.url, &dl_path, asset.sha256.as_deref())?;
    let plugins_dir = default_plugins_dir();
    let installed = glimpse_plugin::install_package(&dl_path, &plugins_dir)?;
    let _ = fs::remove_file(&dl_path);
    info!(id = %installed.manifest.id, version = %installed.manifest.version, "installed plugin from marketplace");
    Ok(installed.manifest.version)
}

fn perform_plugin_download_and_install(
    plugin_id: &str,
    asset: &ReleaseAsset,
) -> anyhow::Result<String> {
    release_preview_workers();
    let ver = download_and_extract_single(plugin_id, asset)?;
    notify_plugins_reloaded();
    Ok(ver)
}

fn perform_plugin_uninstall(plugin_id: &str) -> anyhow::Result<()> {
    release_preview_workers();
    let plugins_dir = default_plugins_dir();
    if let Err(err) = glimpse_plugin::uninstall_plugin(plugin_id, &plugins_dir) {
        warn!(id = plugin_id, error = %err, "plugin uninstall failed");
        return Err(err);
    }
    notify_plugins_reloaded();
    info!(id = plugin_id, "uninstalled plugin");
    Ok(())
}
