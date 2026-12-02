use std::{path::PathBuf, process::Command};

use anyhow::{Context, Result};
use clap::Parser;
use glimpse_core::{AppConfig, CancelToken, FileProbe, format_bytes};
use glimpse_decoders::default_registry;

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

    /// Emit JSON output when used with `--probe`.
    #[arg(long)]
    json: bool,

    /// One or more file or folder paths to preview.
    #[arg(required = true)]
    paths: Vec<PathBuf>,
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let config = AppConfig::default();

    if cli.probe {
        let registry = default_registry(&config);
        for path in &cli.paths {
            let probe = FileProbe::from_path(path)?;
            let doc = registry.decode(&probe, &CancelToken::new())?;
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

    // Locate sibling `glimpse-viewer` binary next to `glimpse`, falling back to PATH.
    let viewer_name = if cfg!(target_os = "windows") {
        "glimpse-viewer.exe"
    } else {
        "glimpse-viewer"
    };
    let viewer_bin = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(viewer_name)))
        .filter(|candidate| candidate.is_file())
        .unwrap_or_else(|| PathBuf::from(viewer_name));

    Command::new(&viewer_bin)
        .args(&cli.paths)
        .spawn()
        .with_context(|| format!("failed to launch viewer binary: {}", viewer_bin.display()))?;

    Ok(())
}
