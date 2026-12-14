use std::{path::PathBuf, process::Command};

use anyhow::{Context, Result, bail};
use clap::Parser;
use glimpse_core::{CancelToken, PluginManagerTab, RequestId, absolutize_path, format_bytes};
use glimpse_ipc::{
    DaemonCommand, daemon_endpoint, manager_endpoint, send_message, viewer_endpoint,
};
use glimpse_plugin::{PluginHost, PluginRegistry, default_plugins_dir, install_package};

fn resolve_glimpse_exe() -> PathBuf {
    let name = format!("Glimpse{}", std::env::consts::EXE_SUFFIX);
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(&name);
        if sibling.is_file() {
            return sibling;
        }
    }
    PathBuf::from(name)
}

/// Glimpse — ultra-lightweight Quick Look file previewer CLI.
#[derive(Debug, Parser)]
#[command(name = "glimpse", version, about)]
struct Cli {
    /// Files or directories to preview.
    paths: Vec<PathBuf>,

    /// Probe and open the target files headlessly without launching the GUI window.
    #[arg(long)]
    probe: bool,

    /// Emit structured JSON output (use with `--probe` or `--list-plugins`).
    #[arg(long)]
    json: bool,

    /// Open the standalone Plugin Manager & Marketplace window.
    #[arg(long)]
    plugins: bool,

    /// Install a `.glimpseplugin` package into the user's plugins directory.
    #[arg(long, value_name = "PACKAGE")]
    install_plugin: Option<PathBuf>,

    /// List all discovered plugins in the user's plugins directory.
    #[arg(long)]
    list_plugins: bool,

    /// Close the currently open preview window.
    #[arg(long)]
    close: bool,

    /// Shut down the resident `Glimpse` background service.
    #[arg(long)]
    quit_daemon: bool,
}

fn main() -> Result<()> {
    let cli = Cli::parse();

    if cli.plugins {
        let cmd = DaemonCommand::OpenPluginManager {
            tab: PluginManagerTab::Installed,
            query: None,
        };
        if send_message(&manager_endpoint(), &cmd).is_ok() {
            return Ok(());
        }
        let bin = resolve_glimpse_exe();
        Command::new(&bin)
            .arg("--plugins")
            .spawn()
            .with_context(|| format!("failed to launch Plugin Manager: {}", bin.display()))?;
        return Ok(());
    }

    if let Some(pkg_path) = &cli.install_plugin {
        let plugins_dir = default_plugins_dir();
        let _ = send_message(&viewer_endpoint(), &DaemonCommand::ReleaseWorkers);
        let installed = install_package(pkg_path, &plugins_dir)?;
        let _ = send_message(&viewer_endpoint(), &DaemonCommand::ReloadPlugins);
        let _ = send_message(&daemon_endpoint(), &DaemonCommand::RefreshUpdates);
        println!(
            "Installed plugin '{}' ({} v{}) into {}",
            installed.manifest.name,
            installed.manifest.id,
            installed.manifest.version,
            installed.root_dir.display()
        );
        return Ok(());
    }

    if cli.list_plugins {
        let plugins_dir = default_plugins_dir();
        let registry = PluginRegistry::load_default();
        if cli.json {
            let manifests: Vec<_> = registry.list().iter().map(|p| &p.manifest).collect();
            println!("{}", serde_json::to_string_pretty(&manifests)?);
        } else if registry.list().is_empty() {
            println!("No plugins installed in {}", plugins_dir.display());
        } else {
            println!("User plugins directory: {}", plugins_dir.display());
            for plugin in registry.list() {
                let m = &plugin.manifest;
                let caps = m
                    .capabilities
                    .iter()
                    .map(|c| format!("{}@{}", c.name, c.priority))
                    .collect::<Vec<_>>()
                    .join(", ");
                println!("  {} v{} [{:?}] caps=[{caps}]", m.id, m.version, m.runtime);
            }
        }
        return Ok(());
    }

    if cli.close {
        let _ = send_message(&viewer_endpoint(), &DaemonCommand::Close);
        return Ok(());
    }

    if cli.quit_daemon {
        let _ = send_message(&daemon_endpoint(), &DaemonCommand::Quit);
        let _ = send_message(&viewer_endpoint(), &DaemonCommand::Quit);
        let _ = send_message(&manager_endpoint(), &DaemonCommand::Quit);
        return Ok(());
    }

    if cli.paths.is_empty() {
        bail!("no file paths provided — run `glimpse --help` for usage");
    }

    if cli.probe {
        let plugins = PluginRegistry::load_default();
        let host = PluginHost::new();

        for path in &cli.paths {
            let cancel = CancelToken::new();
            let (probe, view) = plugins.open_with_fallback(
                &host,
                path,
                3,
                &glimpse_core::RenderContext::default(),
                &cancel,
            )?;

            if cli.json {
                println!("{}", serde_json::to_string_pretty(&view)?);
            } else {
                println!("File:    {}", probe.path.display());
                println!("Size:    {}", format_bytes(probe.file_size));
                println!(
                    "MIME:    {}",
                    probe
                        .mime
                        .as_deref()
                        .unwrap_or("unknown (text/plain or custom)")
                );
                println!("Plugin:  {}", view.plugin_id);
                println!("Title:   {}", view.title);
                if let Some(sub) = &view.subtitle {
                    println!("Summary: {sub}");
                }
            }
        }
        return Ok(());
    }

    let abs_paths: Vec<PathBuf> = cli.paths.into_iter().map(absolutize_path).collect();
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

    let bin = resolve_glimpse_exe();
    Command::new(&bin)
        .arg("--viewer")
        .args(&abs_paths)
        .spawn()
        .with_context(|| format!("failed to launch Glimpse viewer: {}", bin.display()))?;
    Ok(())
}
