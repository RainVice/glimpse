use std::{fs::File, io::Read};

use anyhow::{Context, Result, bail};
use glimpse_core::{
    Align, CancelToken, Direction, EventTarget, FileProbe, HeaderItem, HostEffect, IconToken,
    InspectorField, InspectorSection, Justify, Locale, PluginManifest, PluginView, SurfaceStyle,
    TextSize, TextWeight, UiNode, UiTone, format_bytes,
};

/// Built-in previewer for `.glimpseplugin` packages. Displays plugin metadata,
/// declared capabilities, and requested permissions alongside a one-click Install button.
pub fn build_plugin_package_view(
    probe: &FileProbe,
    locale: Locale,
    cancel: &CancelToken,
) -> Result<PluginView> {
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
        locale
            .tr("未声明", "未宣告", "宣言なし", "None declared")
            .to_string()
    } else {
        manifest
            .permissions
            .iter()
            .map(|p| format!("{p:?}"))
            .collect::<Vec<_>>()
            .join(", ")
    };

    let runtime_badge = locale.tr(
        "原生 (.dll / .dylib / .so) — 原生性能；仅从可信来源安装",
        "原生 (.dll / .dylib / .so) — 原生效能；僅從可信來源安裝",
        "ネイティブ (.dll / .dylib / .so) — 高速動作；信頼できる配布元のみインストール",
        "Native (.dll / .dylib / .so) — Native code speed; install from trusted sources only",
    );

    let install_target = EventTarget::host(HostEffect::InstallPluginPackage {
        path: probe.path.to_string_lossy().into_owned(),
    });

    let rows = vec![
        (
            locale.tr("插件 ID", "外掛 ID", "プラグイン ID", "Plugin ID"),
            manifest.id.clone(),
        ),
        (
            locale.tr("版本", "版本", "バージョン", "Version"),
            manifest.version.clone(),
        ),
        (locale.tr("能力", "能力", "機能", "Capabilities"), caps),
        (
            locale.tr("运行时", "執行時期", "ランタイム", "Runtime"),
            runtime_badge.to_string(),
        ),
        (locale.tr("权限", "權限", "権限", "Permissions"), perms),
        (
            locale.tr(
                "安装包大小",
                "安裝套件大小",
                "パッケージサイズ",
                "Package Size",
            ),
            format_bytes(probe.file_size),
        ),
    ];

    let title_prompt = match locale {
        Locale::ZhCn => format!("安装「{}」？", manifest.name),
        Locale::ZhTw => format!("安裝「{}」？", manifest.name),
        Locale::Ja => format!("「{}」をインストールしますか？", manifest.name),
        Locale::En => format!("Install \"{}\"?", manifest.name),
    };
    let install_plugin_lbl = locale.tr(
        "安装插件",
        "安裝外掛",
        "プラグインをインストール",
        "Install Plugin",
    );

    let mut card_children = vec![
        UiNode::Text {
            text: title_prompt,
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
            label: Some(install_plugin_lbl.into()),
            icon: Some(IconToken::Download),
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
        "builtin.plugin_installer",
        format!("{} v{}", manifest.name, manifest.version),
        body,
    );
    view.subtitle = Some(
        locale
            .tr(
                "Glimpse 插件安装包 · 原生",
                "Glimpse 外掛安裝套件 · 原生",
                "Glimpse プラグインパッケージ · ネイティブ",
                "Glimpse Plugin Package · Native",
            )
            .to_string(),
    );
    view.title_icon = Some(IconToken::Package);
    view.header_items.push(HeaderItem::Button {
        id: "install-plugin-hdr".into(),
        icon: Some(IconToken::Download),
        label: Some(locale.tr("安装", "安裝", "インストール", "Install").into()),
        tooltip: Some(install_plugin_lbl.into()),
        active: false,
        primary: true,
        disabled: false,
        binding: None,
        action: install_target,
    });
    view.inspector_sections.push(InspectorSection {
        id: "plugin-package".into(),
        title: locale
            .tr(
                "插件包",
                "外掛套件",
                "プラグインパッケージ",
                "Plugin Package",
            )
            .into(),
        priority: 80,
        fields: rows
            .into_iter()
            .map(|(k, v)| InspectorField::kv(k, v))
            .collect(),
    });
    Ok(view)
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
runtime = "native"
entry = "libtorrent.so"

[[capabilities]]
name = "preview.open"
priority = 80
extensions = ["torrent"]
"#,
            )
            .unwrap();
            zip.start_file("libtorrent.so", opts).unwrap();
            zip.write_all(b"\x7FELF").unwrap();
            zip.finish().unwrap();
        }

        let probe = FileProbe::from_path(&pkg_path).unwrap();
        let view = build_plugin_package_view(&probe, Locale::En, &CancelToken::new()).unwrap();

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
