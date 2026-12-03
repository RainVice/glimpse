use std::{fs::File, io::Read};

use anyhow::{Context, Result, bail};
use glimpse_core::{
    CancelToken, Decoder, FileProbe, PluginManifest, PreviewAction, PreviewBody, PreviewDocument,
    PropertyItem, format_bytes,
};

/// Built-in previewer for `.glimpseplugin` packages. Displays plugin metadata,
/// handled extensions, and requested permissions alongside a one-click Install action.
pub struct PluginPackageDecoder;

impl Decoder for PluginPackageDecoder {
    fn id(&self) -> &'static str {
        "builtin.plugin_installer"
    }

    fn priority(&self) -> i32 {
        95
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        !probe.is_dir && probe.extension.as_deref() == Some("glimpseplugin")
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        if cancel.is_cancelled() {
            bail!("plugin package inspection cancelled");
        }

        let file = File::open(&probe.path)?;
        let mut archive = zip::ZipArchive::new(file)?;
        let raw = {
            let mut manifest_entry = archive
                .by_name("manifest.toml")
                .context("missing `manifest.toml` in .glimpseplugin archive")?;
            let mut buf = String::new();
            manifest_entry.read_to_string(&mut buf)?;
            buf
        };
        let manifest = PluginManifest::from_toml_str(&raw)?;

        let exts = if manifest.extensions.is_empty() {
            "(MIME / catch-all)".to_string()
        } else {
            manifest
                .extensions
                .iter()
                .map(|e| format!(".{e}"))
                .collect::<Vec<_>>()
                .join(", ")
        };

        let perms = if manifest.permissions.is_empty() {
            "None (pure sandbox)".to_string()
        } else {
            manifest
                .permissions
                .iter()
                .map(|p| format!("{p:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        };

        let runtime_badge = match manifest.runtime {
            glimpse_core::PluginRuntime::Native => {
                "Native (.dll / .dylib) — Native code speed & host permissions; install from trusted sources only"
            }
            glimpse_core::PluginRuntime::Wasm => "WASM — Sandboxed execution (recommended)",
            glimpse_core::PluginRuntime::Subprocess => "Subprocess — External process via JSON-RPC",
        };

        let summary = if manifest.description.is_empty() {
            runtime_badge.to_string()
        } else {
            format!("{} · {runtime_badge}", manifest.description)
        };

        let properties = vec![
            PropertyItem::new("Plugin ID", manifest.id.clone()),
            PropertyItem::new("Version", manifest.version.clone()),
            PropertyItem::new("Extension Point", format!("{:?}", manifest.kind)),
            PropertyItem::new("Runtime", runtime_badge),
            PropertyItem::new("Priority", manifest.priority.to_string()),
            PropertyItem::new("Extensions", exts),
            PropertyItem::new("Permissions", perms),
            PropertyItem::new("Package Size", format_bytes(probe.file_size)),
        ];

        Ok(PreviewDocument {
            title: format!("{} v{}", manifest.name, manifest.version),
            subtitle: Some(format!("Glimpse Plugin Package · {:?}", manifest.runtime)),
            decoder_id: self.id().to_string(),
            body: PreviewBody::PropertyCard {
                heading: format!("Install \"{}\"?", manifest.name),
                summary: Some(summary),
            },
            properties,
            actions: vec![PreviewAction {
                id: "install_plugin".to_string(),
                label: "Install Plugin".to_string(),
                shortcut_hint: None,
            }],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn previews_glimpseplugin_package_with_install_action() {
        let dir = std::env::temp_dir().join(format!("glimpse-pkg-dec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let pkg_path = dir.join("sample-torrent.glimpseplugin");
        {
            let file = File::create(&pkg_path).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let opts = zip::write::SimpleFileOptions::default();
            zip.start_file("manifest.toml", opts).unwrap();
            zip.write_all(
                br#"
id = "community.torrent"
name = "Torrent Inspector"
version = "0.2.0"
description = "Preview BitTorrent metadata and file trees."
kind = "format"
runtime = "wasm"
priority = 80
entry = "torrent.wasm"
extensions = ["torrent"]
"#,
            )
            .unwrap();
            zip.start_file("torrent.wasm", opts).unwrap();
            zip.write_all(b"\0asm").unwrap();
            zip.finish().unwrap();
        }

        let probe = FileProbe::from_path(&pkg_path).unwrap();
        let decoder = PluginPackageDecoder;
        assert!(decoder.can_handle(&probe));
        let doc = decoder.decode(&probe, &CancelToken::new()).unwrap();

        assert_eq!(doc.decoder_id, "builtin.plugin_installer");
        assert!(doc.actions.iter().any(|a| a.id == "install_plugin"));
        assert!(matches!(doc.body, PreviewBody::PropertyCard { .. }));
        assert!(
            doc.properties
                .iter()
                .any(|p| p.label == "Plugin ID" && p.value == "community.torrent")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
