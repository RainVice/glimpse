#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

use anyhow::Result;
use glimpse_core::AppConfig;
use glimpse_ipc::default_endpoint;
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_plugin::PluginRegistry;
use tracing::info;

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "glimpse_daemon=info".into()),
        )
        .init();

    let config = AppConfig::default();
    let platform = native_platform();
    let endpoint = default_endpoint();
    let plugins = PluginRegistry::new();

    info!(
        platform = platform.platform_name(),
        endpoint = %endpoint,
        idle_exit_secs = config.idle_exit_secs,
        preloader_capacity = config.preloader_capacity,
        plugins = plugins.all().len(),
        "glimpse-daemon initialized (Phase 0 skeleton)"
    );

    // Phase 2 will attach the system tray, WH_KEYBOARD_LL / CGEventTap hook loop,
    // Named Pipe / Unix Socket single-instance server, and viewer supervisor here.
    Ok(())
}
