use std::{path::PathBuf, process::Command};

use anyhow::{Context, Result, bail};
use clap::Parser;
use glimpse_core::{AppConfig, CancelToken, FileProbe, RequestId, format_bytes};
use glimpse_decoders::default_registry;
use glimpse_ipc::{DaemonCommand, daemon_endpoint, send_message, viewer_endpoint};
use glimpse_plugin::{PluginHost, PluginRegistry, default_plugins_dir, install_package};

#[derive(Debug, Parser)]
#[command(
    name = "glimpse",
    version,
    about = "Ultra-lightweight instant file previewer (Rust + GPUI)"
)]
struct Cli {
    /// Print file probe metadata and matched decoder without opening the GUI window.
    #[arg(long)]
    probe: bool,

    /// Emit JSON output when used with `--probe` or `--list-plugins`.
    #[arg(long)]
    json: bool,

    /// List installed plugins from the user plugins directory (manifest-only, zero execution).
    #[arg(long)]
    list_plugins: bool,

    /// Install a `.glimpseplugin` package into the user plugins directory.
    #[arg(long, value_name = "PACKAGE")]
    install_plugin: Option<PathBuf>,

    /// Close an active preview window without terminating the resident daemon.
    #[arg(long)]
    close: bool,

    /// Stop the resident `glimpse-daemon` and any warm viewer instance.
    #[arg(long)]
    quit_daemon: bool,

    /// One or more file or folder paths to preview.
    paths: Vec<PathBuf>,
}

fn absolutize(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        return path;
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(&path))
        .unwrap_or(path)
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

fn main() -> Result<()> {
    let cli = Cli::parse();
    let config = AppConfig::default();

    if let Some(pkg_path) = &cli.install_plugin {
        let plugins_dir = default_plugins_dir();
        let installed = install_package(pkg_path, &plugins_dir)?;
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
        let mut registry = PluginRegistry::new();
        let _ = registry.scan_dir(&plugins_dir);
        if cli.json {
            let manifests: Vec<_> = registry.all().iter().map(|p| &p.manifest).collect();
            println!("{}", serde_json::to_string_pretty(&manifests)?);
        } else if registry.all().is_empty() {
            println!("No plugins installed in {}", plugins_dir.display());
        } else {
            println!("Plugins directory: {}", plugins_dir.display());
            for plugin in registry.all() {
                let m = &plugin.manifest;
                println!(
                    "  {} v{} [{:?}/{:?}] prio={} exts=[{}]",
                    m.id,
                    m.version,
                    m.kind,
                    m.runtime,
                    m.priority,
                    m.extensions.join(", ")
                );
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
        return Ok(());
    }

    if cli.paths.is_empty() {
        bail!("no file paths provided — run `glimpse --help` for usage");
    }

    if cli.probe {
        let registry = default_registry(&config);
        let mut plugins = PluginRegistry::new();
        let _ = plugins.scan_dir(default_plugins_dir());
        let host = PluginHost::new();

        for path in &cli.paths {
            let probe = FileProbe::from_path(path)?;
            let cancel = CancelToken::new();
            let builtin_prio = registry
                .match_decoder(&probe)
                .map(|d| d.priority())
                .unwrap_or(i32::MIN);

            let mut doc = if let Some(plugin_doc) =
                plugins.try_render_format(&host, &probe, builtin_prio + 1, &cancel)
            {
                plugin_doc
            } else {
                registry.decode(&probe, &cancel)?
            };
            let extra_props = plugins.collect_inspector_properties(&host, &probe, &cancel);
            doc.properties.extend(extra_props);

            if cli.json {
                println!("{}", serde_json::to_string_pretty(&doc)?);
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
                println!("Decoder: {}", doc.decoder_id);
                if let Some(sub) = &doc.subtitle {
                    println!("Summary: {sub}");
                }
            }
        }
        return Ok(());
    }

    let abs_paths: Vec<PathBuf> = cli.paths.into_iter().map(absolutize).collect();
    let cmd = DaemonCommand::Preview {
        req_id: RequestId(1),
        paths: abs_paths.clone(),
        neighbors: Vec::new(),
        only_if_visible: false,
    };

    // Fast path 1: hot-switch an already-warm `glimpse-viewer --serve`.
    if send_message(&viewer_endpoint(), &cmd).is_ok() {
        return Ok(());
    }

    // Fast path 2: forward through resident `glimpse-daemon`.
    if send_message(&daemon_endpoint(), &cmd).is_ok() {
        return Ok(());
    }

    // Cold path: launch sibling `glimpse-viewer --serve <paths...>` directly.
    let viewer_bin = resolve_viewer_binary();
    Command::new(&viewer_bin)
        .arg("--serve")
        .args(&abs_paths)
        .spawn()
        .with_context(|| format!("failed to launch viewer binary: {}", viewer_bin.display()))?;

    Ok(())
}
