use std::{fs::File, io::Read};

use anyhow::{Context, Result, bail};
use glimpse_core::{
    Align, CancelToken, Decoder, Direction, EventTarget, FileProbe, HeaderItem, HostEffect,
    IconToken, InspectorField, InspectorSection, Justify, PluginManifest, PluginView, SurfaceStyle,
    TextSize, TextWeight, UiNode, UiTone, format_bytes,
};

/// Built-in previewer for `.glimpseplugin` packages. Displays plugin metadata,
/// declared capabilities, and requested permissions alongside a one-click Install button.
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

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PluginView> {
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

        let caps = manifest
            .capabilities
            .iter()
            .map(|c| {
                if c.extensions.is_empty() {
                    c.name.clone()
                } else {
                    format!("{} ({})", c.name, c.extensions.join(", "))
                }
            })
            .collect::<Vec<_>>()
            .join(" · ");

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
                "Native (.dll / .dylib) — Native code speed; install from trusted sources only"
            }
            glimpse_core::PluginRuntime::Wasm => "WASM — Sandboxed execution (recommended)",
            glimpse_core::PluginRuntime::Subprocess => "Subprocess — External process via JSON-RPC",
        };

        let install_target = EventTarget::host(HostEffect::InstallPluginPackage {
            path: probe.path.to_string_lossy().into_owned(),
        });

        let rows = vec![
            ("Plugin ID", manifest.id.clone()),
            ("Version", manifest.version.clone()),
            ("Capabilities", caps.clone()),
            ("Runtime", runtime_badge.to_string()),
            ("Permissions", perms.clone()),
            ("Package Size", format_bytes(probe.file_size)),
        ];

        let mut card_children = vec![
            UiNode::Text {
                text: format!("Install \"{}\"?", manifest.name),
                size: TextSize::Lg,
                weight: TextWeight::Semibold,
                tone: UiTone::Default,
                monospace: false,
                font_family: None,
                selectable: false,
                truncate: false,
            },
            UiNode::Text {
                text: if manifest.description.is_empty() {
                    runtime_badge.to_string()
                } else {
                    format!("{} · {runtime_badge}", manifest.description)
                },
                size: TextSize::Sm,
                weight: TextWeight::Normal,
                tone: UiTone::Muted,
                monospace: false,
                font_family: None,
                selectable: false,
                truncate: false,
            },
            UiNode::Divider,
        ];

        for (label, val) in &rows {
            card_children.push(UiNode::Stack {
                direction: Direction::Row,
                gap: 12.0,
                padding: 0.0,
                align: Align::Start,
                justify: Justify::Between,
                surface: SurfaceStyle::None,
                border: false,
                rounded: false,
                fill: false,
                max_width: None,
                children: vec![
                    UiNode::muted_text(*label),
                    UiNode::Text {
                        text: val.clone(),
                        size: TextSize::Xs,
                        weight: TextWeight::Normal,
                        tone: UiTone::Default,
                        monospace: false,
                        font_family: None,
                        selectable: true,
                        truncate: false,
                    },
                ],
            });
        }

        card_children.push(UiNode::Stack {
            direction: Direction::Row,
            gap: 8.0,
            padding: 4.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: vec![UiNode::Button {
                id: "install-plugin-card-btn".into(),
                label: Some("Install Plugin".into()),
                icon: Some(IconToken::Download),
                custom_svg: None,
                tooltip: None,
                primary: true,
                active: false,
                ghost: false,
                disabled: false,
                binding: None,
                action: install_target.clone(),
            }],
        });

        let body = UiNode::Stack {
            direction: Direction::Column,
            gap: 0.0,
            padding: 24.0,
            align: Align::Center,
            justify: Justify::Center,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: true,
            max_width: None,
            children: vec![UiNode::Stack {
                direction: Direction::Column,
                gap: 10.0,
                padding: 20.0,
                align: Align::Stretch,
                justify: Justify::Start,
                surface: SurfaceStyle::Card,
                border: true,
                rounded: true,
                fill: false,
                max_width: Some(520.0),
                children: card_children,
            }],
        };

        let mut view = PluginView::new(
            self.id(),
            format!("{} v{}", manifest.name, manifest.version),
            body,
        );
        view.subtitle = Some(format!("Glimpse Plugin Package · {:?}", manifest.runtime));
        view.title_icon = Some(IconToken::Package);
        view.header_items.push(HeaderItem::Button {
            id: "install-plugin-hdr".into(),
            icon: Some(IconToken::Download),
            custom_svg: None,
            label: Some("Install".into()),
            tooltip: Some("Install Plugin".into()),
            active: false,
            primary: true,
            disabled: false,
            binding: None,
            action: install_target,
        });
        view.inspector_sections.push(InspectorSection {
            id: "plugin-package".into(),
            title: "Plugin Package".into(),
            priority: 80,
            fields: rows
                .into_iter()
                .map(|(k, v)| InspectorField::kv(k, v))
                .collect(),
        });
        Ok(view)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn previews_glimpseplugin_package_with_install_header_button() {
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
runtime = "wasm"
entry = "torrent.wasm"

[[capabilities]]
name = "preview.open"
priority = 80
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
        let view = decoder.decode(&probe, &CancelToken::new()).unwrap();

        assert_eq!(view.plugin_id, "builtin.plugin_installer");
        assert!(matches!(
            view.header_items.first(),
            Some(HeaderItem::Button {
                action: EventTarget::Host {
                    effect: HostEffect::InstallPluginPackage { .. }
                },
                ..
            })
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
