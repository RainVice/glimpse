pub mod installer;
pub mod runtime;

use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};
use glimpse_core::{
    CancelToken, DecoderRegistry, FileProbe, PluginKind, PluginManifest, PreviewBody,
    PreviewDocument, PropertyItem,
};
use glimpse_plugin_sdk::{PluginRequest, PluginResponse};
use tracing::{debug, warn};

pub use installer::{
    bundled_plugins_dirs, default_plugins_dir, inspect_package, install_package, uninstall_plugin,
};
pub use runtime::PluginHost;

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
        self.root_dir.join(self.manifest.resolved_entry().as_ref())
    }
}

/// Lazy plugin registry supporting Format and Inspector plugins across
/// Native (`.dll`/`.dylib`), WASM, and Subprocess runtimes.
#[derive(Debug, Default)]
pub struct PluginRegistry {
    plugins: Vec<InstalledPlugin>,
    by_extension: HashMap<String, Vec<usize>>,
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Scans both official bundled plugin directories and the per-user plugins directory
    /// (with user-installed plugins cleanly overriding bundled plugins of the same ID).
    pub fn load_default() -> Self {
        let mut reg = Self::new();
        for dir in bundled_plugins_dirs() {
            match reg.scan_dir(&dir) {
                Ok(count) if count > 0 => {
                    debug!(count, dir = %dir.display(), "loaded bundled plugin manifests");
                }
                Ok(_) => {}
                Err(err) => {
                    warn!(error = %err, dir = %dir.display(), "failed to scan bundled plugins");
                }
            }
        }

        let user_dir = default_plugins_dir();
        match reg.scan_dir(&user_dir) {
            Ok(count) if count > 0 => {
                debug!(count, dir = %user_dir.display(), "loaded user plugin manifests");
            }
            Ok(_) => {}
            Err(err) => {
                warn!(error = %err, dir = %user_dir.display(), "failed to scan user plugins");
            }
        }
        reg
    }

    /// Scans subdirectories under `plugins_dir` for `manifest.toml` files
    /// without executing any plugin binaries or dynamic libraries.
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

    /// Registers (or replaces by `manifest.id`) an installed plugin so user-installed
    /// plugins cleanly override bundled plugins with the same ID.
    pub fn register(&mut self, plugin: InstalledPlugin) {
        if let Some(existing) = self
            .plugins
            .iter_mut()
            .find(|p| p.manifest.id == plugin.manifest.id)
        {
            *existing = plugin;
        } else {
            self.plugins.push(plugin);
        }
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

    /// Returns candidate plugins matching a probed file or directory and requested
    /// extension point, ordered by descending priority.
    pub fn match_plugins(&self, probe: &FileProbe, kind: PluginKind) -> Vec<&InstalledPlugin> {
        let mut matches = Vec::new();

        if probe.is_dir {
            for plugin in &self.plugins {
                if plugin.enabled
                    && plugin.manifest.kind == kind
                    && plugin.manifest.match_directories
                {
                    matches.push(plugin);
                }
            }
            matches.sort_by_key(|plugin| std::cmp::Reverse(plugin.manifest.priority));
            return matches;
        }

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

        // Also match compound extensions (e.g. `.tar.gz`, `.tar.bz2`, `.tar.xz`, `.tar.zst`)
        let lower_name = probe.file_name.to_ascii_lowercase();
        for compound in ["tar.gz", "tar.bz2", "tar.xz", "tar.zst"] {
            if lower_name.ends_with(&format!(".{compound}"))
                && let Some(indices) = self.by_extension.get(compound)
            {
                for &idx in indices {
                    let plugin = &self.plugins[idx];
                    if plugin.enabled
                        && plugin.manifest.kind == kind
                        && !matches.iter().any(|m| m.manifest.id == plugin.manifest.id)
                    {
                        matches.push(plugin);
                    }
                }
            }
        }

        // Also match wildcard plugins (MIME prefix, extensionless text, or catch-all empty lists)
        for plugin in &self.plugins {
            if !plugin.enabled || plugin.manifest.kind != kind {
                continue;
            }
            if plugin.manifest.match_directories
                && plugin.manifest.extensions.is_empty()
                && plugin.manifest.mime_prefixes.is_empty()
            {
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
            let extensionless_matched = plugin.manifest.match_extensionless
                && probe.mime.is_none()
                && !probe.looks_binary();
            let is_catch_all = plugin.manifest.extensions.is_empty()
                && plugin.manifest.mime_prefixes.is_empty()
                && !plugin.manifest.match_directories
                && !plugin.manifest.match_extensionless;
            if mime_matched || extensionless_matched || is_catch_all {
                matches.push(plugin);
            }
        }

        matches.sort_by_key(|plugin| std::cmp::Reverse(plugin.manifest.priority));
        matches
    }

    /// Unified document decoding pipeline shared by `glimpse-worker` and `glimpse-cli`:
    /// resolves `.lnk` redirects (up to `max_redirects`), compares plugin vs core priority,
    /// invokes `enrich` (e.g. host syntax highlighting), and appends Inspector properties.
    pub fn decode_with_fallback(
        &self,
        host: &PluginHost,
        core_registry: &DecoderRegistry,
        path: &Path,
        max_redirects: u8,
        cancel: &CancelToken,
        mut enrich: impl FnMut(&mut PreviewDocument, &FileProbe, &CancelToken),
    ) -> Result<(FileProbe, PreviewDocument)> {
        let mut current_path = path.to_path_buf();
        for step in 0..=max_redirects {
            let probe = FileProbe::from_path(&current_path)?;
            let core_prio = core_registry
                .match_decoder(&probe)
                .map(|d| d.priority())
                .unwrap_or(i32::MIN);

            let mut doc = if let Some(plugin_doc) =
                self.try_render_format(host, &probe, core_prio.saturating_add(1), cancel)
            {
                plugin_doc
            } else {
                core_registry.decode(&probe, cancel)?
            };

            if step < max_redirects
                && let PreviewBody::Redirect { target_path, .. } = &doc.body
            {
                let next = PathBuf::from(target_path);
                if next.exists() && next != current_path {
                    current_path = next;
                    continue;
                }
            }

            enrich(&mut doc, &probe, cancel);
            let extra_props = self.collect_inspector_properties(host, &probe, cancel);
            if !extra_props.is_empty() {
                doc.properties.extend(extra_props);
            }
            return Ok((probe, doc));
        }

        // Unreachable because the final iteration always returns, kept as a clear fallback.
        let probe = FileProbe::from_path(&current_path)?;
        let doc = core_registry.decode(&probe, cancel)?;
        Ok((probe, doc))
    }

    /// Attempts to decode `probe` using the highest-priority matching Format plugin
    /// whose priority beats `min_priority`.
    pub fn try_render_format(
        &self,
        host: &PluginHost,
        probe: &FileProbe,
        min_priority: i32,
        cancel: &CancelToken,
    ) -> Option<PreviewDocument> {
        let req = PluginRequest::RenderFormat {
            path: probe.path.clone(),
            extension: probe.extension.clone(),
            mime: probe.mime.clone(),
        };

        for plugin in self.match_plugins(probe, PluginKind::Format) {
            if plugin.manifest.priority < min_priority {
                break;
            }
            match host.invoke(plugin, &req, cancel) {
                Ok(PluginResponse::Document { document }) => return Some(*document),
                Ok(PluginResponse::Error { message }) => {
                    warn!(plugin = %plugin.manifest.id, error = %message, "format plugin returned error");
                }
                Ok(_) => {}
                Err(err) => {
                    warn!(plugin = %plugin.manifest.id, error = %err, "format plugin invocation failed");
                }
            }
        }
        None
    }

    /// Extracts a single file entry from an archive via the matching archive plugin's
    /// `ExtractEntry` handler (supports `.zip`, `.7z`, `.tar.*`, `.bz2`, `.xz`, `.zst`, etc.).
    pub fn try_extract_archive_entry(
        &self,
        host: &PluginHost,
        archive_path: &Path,
        entry_path: &str,
        cancel: &CancelToken,
    ) -> Result<PathBuf> {
        let probe = FileProbe::from_path(archive_path)?;
        let req = PluginRequest::ExtractEntry {
            archive_path: archive_path.to_path_buf(),
            entry_path: entry_path.to_string(),
        };

        for plugin in self.match_plugins(&probe, PluginKind::Format) {
            if !plugin.manifest.supports_archive_extract {
                continue;
            }
            match host.invoke(plugin, &req, cancel) {
                Ok(PluginResponse::ExtractedFile { temp_path }) => return Ok(temp_path),
                Ok(PluginResponse::Error { message }) => bail!("{message}"),
                Ok(_) => {}
                Err(err) => return Err(err),
            }
        }
        bail!("no installed archive plugin supports extracting `{entry_path}`")
    }

    /// Invokes a custom action (such as `rotate_90`) on the matching Format plugin.
    pub fn try_run_format_action(
        &self,
        host: &PluginHost,
        probe: &FileProbe,
        action_id: &str,
        cancel: &CancelToken,
    ) -> Option<PreviewDocument> {
        let req = PluginRequest::RunAction {
            action_id: action_id.to_string(),
            path: probe.path.clone(),
        };
        for plugin in self.match_plugins(probe, PluginKind::Format) {
            if let Ok(PluginResponse::Document { document }) = host.invoke(plugin, &req, cancel) {
                return Some(*document);
            }
        }
        None
    }

    /// Collects extra Spotter metadata properties from all matching Inspector plugins.
    pub fn collect_inspector_properties(
        &self,
        host: &PluginHost,
        probe: &FileProbe,
        cancel: &CancelToken,
    ) -> Vec<PropertyItem> {
        let req = PluginRequest::InspectProperties {
            path: probe.path.clone(),
        };
        let mut extra = Vec::new();
        for plugin in self.match_plugins(probe, PluginKind::Inspector) {
            if cancel.is_cancelled() {
                break;
            }
            if let Ok(PluginResponse::Properties { properties }) = host.invoke(plugin, &req, cancel)
            {
                extra.extend(properties);
            }
        }
        extra
    }

    pub fn list(&self) -> &[InstalledPlugin] {
        &self.plugins
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glimpse_core::PluginRuntime;

    #[test]
    fn scans_manifests_lazily_and_routes_by_priority() {
        let root = std::env::temp_dir().join(format!("glimpse-plug-reg-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);

        let p1 = root.join("low-prio");
        let p2 = root.join("high-prio");
        fs::create_dir_all(&p1).unwrap();
        fs::create_dir_all(&p2).unwrap();

        fs::write(
            p1.join("manifest.toml"),
            r#"
id = "dev.glimpse.low"
name = "Low"
version = "0.1.0"
priority = 40
runtime = "wasm"
entry = "low.wasm"
extensions = ["foo"]
"#,
        )
        .unwrap();

        fs::write(
            p2.join("manifest.toml"),
            r#"
id = "dev.glimpse.high"
name = "High"
version = "0.1.0"
priority = 90
runtime = "subprocess"
entry = "high.exe"
extensions = ["foo"]
"#,
        )
        .unwrap();

        let mut reg = PluginRegistry::new();
        assert_eq!(reg.scan_dir(&root).unwrap(), 2);

        let sample = root.join("demo.foo");
        fs::write(&sample, "abc").unwrap();
        let probe = FileProbe::from_path(&sample).unwrap();

        let matched = reg.match_plugins(&probe, PluginKind::Format);
        assert_eq!(matched.len(), 2);
        assert_eq!(matched[0].manifest.id, "dev.glimpse.high");
        assert_eq!(matched[0].manifest.runtime, PluginRuntime::Subprocess);
        assert_eq!(matched[1].manifest.id, "dev.glimpse.low");

        let _ = fs::remove_dir_all(&root);
    }
}
