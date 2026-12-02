use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::Result;
use glimpse_core::{FileProbe, PluginKind, PluginManifest};
use tracing::warn;

/// Metadata record for an installed plugin discovered purely by reading its
/// `manifest.toml` — no plugin code is loaded or executed during discovery.
#[derive(Debug, Clone)]
pub struct InstalledPlugin {
    pub manifest: PluginManifest,
    pub root_dir: PathBuf,
    pub enabled: bool,
}

impl InstalledPlugin {
    pub fn entry_path(&self) -> PathBuf {
        self.root_dir.join(&self.manifest.entry)
    }
}

/// Lazy plugin registry supporting Format, Inspector, and Action plugins.
#[derive(Debug, Default)]
pub struct PluginRegistry {
    plugins: Vec<InstalledPlugin>,
    by_extension: HashMap<String, Vec<usize>>,
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Scans subdirectories under `plugins_dir` for `manifest.toml` files
    /// without executing any plugin binaries or WASM modules.
    pub fn scan_dir(&mut self, plugins_dir: impl AsRef<Path>) -> Result<usize> {
        let dir = plugins_dir.as_ref();
        if !dir.exists() {
            return Ok(0);
        }

        let mut loaded = 0;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let root_dir = entry.path();
            if !root_dir.is_dir() {
                continue;
            }
            let manifest_path = root_dir.join("manifest.toml");
            if !manifest_path.is_file() {
                continue;
            }
            match fs::read_to_string(&manifest_path)
                .map_err(anyhow::Error::from)
                .and_then(|raw| Ok(PluginManifest::from_toml_str(&raw)?))
            {
                Ok(manifest) => {
                    self.register(InstalledPlugin {
                        manifest,
                        root_dir,
                        enabled: true,
                    });
                    loaded += 1;
                }
                Err(err) => {
                    warn!(path = %manifest_path.display(), error = %err, "skipping invalid plugin manifest");
                }
            }
        }
        Ok(loaded)
    }

    pub fn register(&mut self, plugin: InstalledPlugin) {
        self.plugins.push(plugin);
        self.rebuild_index();
    }

    fn rebuild_index(&mut self) {
        self.plugins
            .sort_by_key(|plugin| std::cmp::Reverse(plugin.manifest.priority));
        self.by_extension.clear();
        for (idx, plugin) in self.plugins.iter().enumerate() {
            if !plugin.enabled {
                continue;
            }
            for ext in &plugin.manifest.extensions {
                self.by_extension.entry(ext.clone()).or_default().push(idx);
            }
        }
    }

    /// Returns candidate plugins matching a probed file and requested extension point,
    /// ordered by descending priority.
    pub fn match_plugins(&self, probe: &FileProbe, kind: PluginKind) -> Vec<&InstalledPlugin> {
        let mut matches = Vec::new();

        if let Some(ext) = probe.extension.as_deref()
            && let Some(indices) = self.by_extension.get(ext)
        {
            for &idx in indices {
                let plugin = &self.plugins[idx];
                if plugin.enabled && plugin.manifest.kind == kind {
                    matches.push(plugin);
                }
            }
        }

        // Also match wildcard plugins (empty extension list + matching MIME prefix or catch-all)
        for plugin in &self.plugins {
            if !plugin.enabled || plugin.manifest.kind != kind {
                continue;
            }
            if matches.iter().any(|m| m.manifest.id == plugin.manifest.id) {
                continue;
            }
            let mime_matched = probe.mime.as_deref().is_some_and(|mime| {
                plugin
                    .manifest
                    .mime_prefixes
                    .iter()
                    .any(|prefix| mime.starts_with(prefix))
            });
            if mime_matched {
                matches.push(plugin);
            }
        }

        matches.sort_by_key(|plugin| std::cmp::Reverse(plugin.manifest.priority));
        matches
    }

    pub fn all(&self) -> &[InstalledPlugin] {
        &self.plugins
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn scans_manifests_lazily_and_routes_by_priority() {
        let base = std::env::temp_dir().join(format!("glimpse-plugins-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let p1 = base.join("torrent-low");
        let p2 = base.join("torrent-high");
        fs::create_dir_all(&p1).unwrap();
        fs::create_dir_all(&p2).unwrap();

        fs::write(
            p1.join("manifest.toml"),
            r#"
id = "demo.low"
name = "Low"
version = "1.0.0"
priority = 50
runtime = "wasm"
entry = "low.wasm"
extensions = ["torrent"]
"#,
        )
        .unwrap();

        fs::write(
            p2.join("manifest.toml"),
            r#"
id = "demo.high"
name = "High"
version = "1.0.0"
priority = 90
runtime = "subprocess"
entry = "high.exe"
extensions = [".torrent"]
"#,
        )
        .unwrap();

        let sample = base.join("ubuntu.torrent");
        let mut f = fs::File::create(&sample).unwrap();
        writeln!(f, "d8:announce").unwrap();

        let mut registry = PluginRegistry::new();
        assert_eq!(registry.scan_dir(&base).unwrap(), 2);

        let probe = FileProbe::from_path(&sample).unwrap();
        let matched = registry.match_plugins(&probe, PluginKind::Format);
        assert_eq!(matched.len(), 2);
        assert_eq!(matched[0].manifest.id, "demo.high");
        assert_eq!(matched[1].manifest.id, "demo.low");

        let _ = fs::remove_dir_all(&base);
    }
}
