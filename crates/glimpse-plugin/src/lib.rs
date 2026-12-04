pub mod installer;
#[cfg(feature = "runtime")]
pub mod runtime;

#[cfg(feature = "runtime")]
use std::collections::HashMap;
use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

#[cfg(feature = "runtime")]
use anyhow::{Result, bail};
#[cfg(feature = "runtime")]
use glimpse_core::{
    CancelToken, DecoderRegistry, FileProbe, PreviewBody, PreviewDocument, PreviewErrorInfo,
    PropertyItem,
};
use glimpse_core::{PluginKind, PluginManifest, normalize_language_tokens};
#[cfg(feature = "runtime")]
use glimpse_plugin_sdk::{PluginRequest, PluginResponse};
#[cfg(feature = "runtime")]
use tracing::{debug, warn};

pub use installer::{
    bundled_template_dirs, default_plugins_dir, inspect_package, install_package,
    sync_bundled_plugins_default, sync_bundled_plugins_into, uninstall_plugin,
};
#[cfg(feature = "runtime")]
pub use runtime::{PluginHost, PluginLifecycleHook};

/// Lightweight manifest-only summary of installed [`PluginKind::Formatter`] plugins so slim
/// `glimpse-viewer` knows which source files can be formatted without loading `wasmi`/`libloading`.
#[derive(Debug, Clone, Default)]
pub struct FormatterCapabilities {
    pub extensions: HashSet<String>,
    pub has_catch_all: bool,
}

impl FormatterCapabilities {
    /// Returns `true` when at least one installed formatter plugin declares support for the
    /// active document's extension, detected language, or sniffed syntax.
    pub fn supports(&self, language_hint: Option<&str>, file_name: &str, content: &str) -> bool {
        if content.trim().is_empty() {
            return false;
        }
        if self.has_catch_all {
            return true;
        }
        if self.extensions.is_empty() {
            return false;
        }
        normalize_language_tokens(language_hint, file_name, content)
            .iter()
            .any(|tok| self.extensions.contains(tok))
    }
}

/// Scans `plugins_dir` manifests purely on disk (zero plugin code loaded) to discover all source
/// extensions supported by installed [`PluginKind::Formatter`] plugins.
pub fn scan_formatter_capabilities(plugins_dir: &Path) -> FormatterCapabilities {
    let mut caps = FormatterCapabilities::default();
    let Ok(entries) = fs::read_dir(plugins_dir) else {
        return caps;
    };
    for entry in entries.flatten() {
        let root_dir = entry.path();
        if !root_dir.is_dir() {
            continue;
        }
        let manifest_path = root_dir.join("manifest.toml");
        if !manifest_path.is_file() {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&manifest_path) else {
            continue;
        };
        let Ok(manifest) = PluginManifest::from_toml_str(&raw) else {
            continue;
        };
        if manifest.kind != PluginKind::Formatter {
            continue;
        }
        if manifest.extensions.is_empty() {
            caps.has_catch_all = true;
        } else {
            for ext in manifest.extensions {
                caps.extensions.insert(ext);
            }
        }
    }
    caps
}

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

/// Structured error emitted when an installed plugin explicitly fails to decode, extract,
/// or execute an action on a matched file, preserving exact plugin attribution.
#[cfg(feature = "runtime")]
#[derive(Debug, Clone)]
pub struct PluginDecodeError {
    pub info: Box<PreviewErrorInfo>,
}

#[cfg(feature = "runtime")]
impl std::fmt::Display for PluginDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.info.summary)
    }
}

#[cfg(feature = "runtime")]
impl std::error::Error for PluginDecodeError {}

/// Extracts a structured [`PreviewErrorInfo`] from an `anyhow::Error` if it originated
/// from a [`PluginDecodeError`].
#[cfg(feature = "runtime")]
pub fn extract_plugin_error(err: &anyhow::Error) -> Option<&PreviewErrorInfo> {
    err.downcast_ref::<PluginDecodeError>()
        .map(|e| e.info.as_ref())
}

/// Lazy plugin registry supporting Format and Inspector plugins across
/// Native (`.dll`/`.dylib`), WASM, and Subprocess runtimes.
#[cfg(feature = "runtime")]
#[derive(Debug, Default)]
pub struct PluginRegistry {
    plugins: Vec<InstalledPlugin>,
    by_extension: HashMap<String, Vec<usize>>,
}

#[cfg(feature = "runtime")]
impl PluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Seeds any unseeded bundled plugin templates (e.g. macOS `Resources/bundled-plugins`)
    /// into the single unified plugins directory (`default_plugins_dir()`) while respecting
    /// prior user deletions via `.bundled-state.json`, then scans ONLY `default_plugins_dir()`.
    pub fn load_default() -> Self {
        let mut reg = Self::new();
        let user_dir = default_plugins_dir();
        let template_dirs = bundled_template_dirs();

        let seed_err = if !template_dirs.is_empty() {
            match sync_bundled_plugins_into(&template_dirs, &user_dir) {
                Ok(synced) => {
                    if synced > 0 {
                        debug!(synced, dir = %user_dir.display(), "seeded bundled plugins into user plugins directory");
                    }
                    None
                }
                Err(err) => {
                    warn!(error = %err, dir = %user_dir.display(), "failed to seed bundled plugins into user directory");
                    Some(err)
                }
            }
        } else {
            None
        };

        match reg.scan_dir(&user_dir) {
            Ok(count) if count > 0 => {
                debug!(count, dir = %user_dir.display(), "loaded plugin manifests from unified plugins dir");
            }
            Ok(_) => {}
            Err(err) => {
                warn!(error = %err, dir = %user_dir.display(), "failed to scan unified plugins dir");
            }
        }

        // Read-only filesystem fallback: only if seeding failed AND user_dir has zero plugins.
        if reg.plugins.is_empty() && seed_err.is_some() {
            for dir in &template_dirs {
                let _ = reg.scan_dir(dir);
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
    ///
    /// When a matching Format plugin explicitly fails, the structured [`PluginDecodeError`]
    /// is propagated so the viewer can attribute the failure to that plugin and offer an
    /// explicit "View raw file as Hex" action rather than silently swallowing the error.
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

            let mut doc =
                match self.try_render_format(host, &probe, core_prio.saturating_add(1), cancel) {
                    Ok(Some(plugin_doc)) => plugin_doc,
                    Ok(None) => core_registry.decode(&probe, cancel)?,
                    Err(plugin_err) => return Err(PluginDecodeError { info: plugin_err }.into()),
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
    ///
    /// - Returns `Ok(Some(doc))` when a matching plugin succeeds.
    /// - Returns `Ok(None)` when no eligible plugin matched (allowing core fallback).
    /// - Returns `Err(PreviewErrorInfo)` when all matching eligible plugins failed,
    ///   preserving exact plugin attribution for the diagnostic panel.
    pub fn try_render_format(
        &self,
        host: &PluginHost,
        probe: &FileProbe,
        min_priority: i32,
        cancel: &CancelToken,
    ) -> std::result::Result<Option<PreviewDocument>, Box<PreviewErrorInfo>> {
        let req = PluginRequest::RenderFormat {
            path: probe.path.clone(),
            extension: probe.extension.clone(),
            mime: probe.mime.clone(),
        };

        let mut last_error: Option<PreviewErrorInfo> = None;

        for plugin in self.match_plugins(probe, PluginKind::Format) {
            if plugin.manifest.priority < min_priority {
                break;
            }
            match host.invoke(plugin, &req, cancel) {
                Ok(PluginResponse::Document { document }) => return Ok(Some(*document)),
                Ok(PluginResponse::Error { message }) => {
                    warn!(plugin = %plugin.manifest.id, error = %message, "format plugin returned error");
                    last_error = Some(
                        PreviewErrorInfo::from_plugin(
                            &plugin.manifest,
                            message.clone(),
                            format!(
                                "Plugin `{}` ({} v{}) returned error while decoding:\n{message}",
                                plugin.manifest.name, plugin.manifest.id, plugin.manifest.version
                            ),
                        )
                        .with_probe(probe),
                    );
                }
                Ok(_) => {}
                Err(err) => {
                    warn!(plugin = %plugin.manifest.id, error = %err, "format plugin invocation failed");
                    last_error = Some(
                        PreviewErrorInfo::from_plugin(
                            &plugin.manifest,
                            err.to_string(),
                            format!("{err:#}"),
                        )
                        .with_probe(probe),
                    );
                }
            }
        }
        if let Some(info) = last_error {
            return Err(Box::new(info));
        }
        Ok(None)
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
                Ok(PluginResponse::Error { message }) => {
                    let info = PreviewErrorInfo::from_plugin(
                        &plugin.manifest,
                        message.clone(),
                        format!(
                            "Archive plugin `{}` ({} v{}) failed to extract `{entry_path}`:\n{message}",
                            plugin.manifest.name, plugin.manifest.id, plugin.manifest.version
                        ),
                    )
                    .with_probe(&probe);
                    return Err(PluginDecodeError {
                        info: Box::new(info),
                    }
                    .into());
                }
                Ok(_) => {}
                Err(err) => {
                    let info = PreviewErrorInfo::from_plugin(
                        &plugin.manifest,
                        err.to_string(),
                        format!(
                            "Archive plugin `{}` failed extracting `{entry_path}`:\n{err:#}",
                            plugin.manifest.id
                        ),
                    )
                    .with_probe(&probe);
                    return Err(PluginDecodeError {
                        info: Box::new(info),
                    }
                    .into());
                }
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
    ) -> Result<Option<PreviewDocument>> {
        let req = PluginRequest::RunAction {
            action_id: action_id.to_string(),
            path: probe.path.clone(),
        };
        let mut last_error: Option<PreviewErrorInfo> = None;
        for plugin in self.match_plugins(probe, PluginKind::Format) {
            match host.invoke(plugin, &req, cancel) {
                Ok(PluginResponse::Document { document }) => return Ok(Some(*document)),
                Ok(PluginResponse::Error { message }) => {
                    last_error = Some(
                        PreviewErrorInfo::from_plugin(
                            &plugin.manifest,
                            message.clone(),
                            format!(
                                "Plugin `{}` ({}) action `{action_id}` failed:\n{message}",
                                plugin.manifest.name, plugin.manifest.id
                            ),
                        )
                        .with_probe(probe),
                    );
                }
                Ok(_) => {}
                Err(err) => {
                    last_error = Some(
                        PreviewErrorInfo::from_plugin(
                            &plugin.manifest,
                            err.to_string(),
                            format!(
                                "Plugin `{}` action `{action_id}` failed:\n{err:#}",
                                plugin.manifest.id
                            ),
                        )
                        .with_probe(probe),
                    );
                }
            }
        }
        if let Some(info) = last_error {
            return Err(PluginDecodeError {
                info: Box::new(info),
            }
            .into());
        }
        Ok(None)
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

    /// Returns enabled [`PluginKind::Formatter`] plugins matching the given language hint,
    /// filename, or sniffed source content, ordered by descending priority.
    pub fn match_formatters(
        &self,
        language_hint: Option<&str>,
        file_name: &str,
        content: &str,
    ) -> Vec<&InstalledPlugin> {
        let tokens = normalize_language_tokens(language_hint, file_name, content);
        let mut matches: Vec<&InstalledPlugin> = self
            .plugins
            .iter()
            .filter(|plugin| {
                plugin.enabled
                    && plugin.manifest.kind == PluginKind::Formatter
                    && (plugin.manifest.extensions.is_empty()
                        || tokens
                            .iter()
                            .any(|tok| plugin.manifest.extensions.contains(tok)))
            })
            .collect();
        matches.sort_by_key(|plugin| std::cmp::Reverse(plugin.manifest.priority));
        matches
    }

    /// Formats `content` using the highest-priority matching [`PluginKind::Formatter`] plugin.
    pub fn try_format_source(
        &self,
        host: &PluginHost,
        content: &str,
        language_hint: Option<&str>,
        file_name: &str,
        cancel: &CancelToken,
    ) -> Result<Option<String>> {
        let req = PluginRequest::FormatSource {
            content: content.to_string(),
            language_hint: language_hint.map(str::to_string),
            file_name: file_name.to_string(),
        };
        let mut last_error: Option<PreviewErrorInfo> = None;

        for plugin in self.match_formatters(language_hint, file_name, content) {
            match host.invoke(plugin, &req, cancel) {
                Ok(PluginResponse::FormattedSource { content }) => return Ok(Some(content)),
                Ok(PluginResponse::Error { message }) => {
                    warn!(plugin = %plugin.manifest.id, error = %message, "formatter plugin returned error");
                    last_error = Some(PreviewErrorInfo::from_plugin(
                        &plugin.manifest,
                        message.clone(),
                        format!(
                            "Formatter plugin `{}` ({} v{}) failed formatting `{file_name}`:\n{message}",
                            plugin.manifest.name, plugin.manifest.id, plugin.manifest.version
                        ),
                    ));
                }
                Ok(_) => {}
                Err(err) => {
                    warn!(plugin = %plugin.manifest.id, error = %err, "formatter plugin invocation failed");
                    last_error = Some(PreviewErrorInfo::from_plugin(
                        &plugin.manifest,
                        err.to_string(),
                        format!(
                            "Formatter plugin `{}` failed formatting `{file_name}`:\n{err:#}",
                            plugin.manifest.id
                        ),
                    ));
                }
            }
        }
        if let Some(info) = last_error {
            return Err(PluginDecodeError {
                info: Box::new(info),
            }
            .into());
        }
        Ok(None)
    }

    pub fn list(&self) -> &[InstalledPlugin] {
        &self.plugins
    }
}

#[cfg(all(test, feature = "runtime"))]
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

    #[test]
    fn preserves_plugin_error_attribution_while_unknown_formats_fall_back() {
        use glimpse_core::{ErrorSource, IssueTarget, build_hex_preview_document};

        struct TestHexDecoder;
        impl glimpse_core::Decoder for TestHexDecoder {
            fn id(&self) -> &'static str {
                "builtin.hex_fallback"
            }
            fn priority(&self) -> i32 {
                glimpse_core::priority::FALLBACK
            }
            fn can_handle(&self, _probe: &FileProbe) -> bool {
                true
            }
            fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
                build_hex_preview_document(probe, cancel)
            }
        }

        let root = std::env::temp_dir().join(format!("glimpse-plug-err-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let pdir = root.join("broken-plugin");
        fs::create_dir_all(&pdir).unwrap();

        #[cfg(target_os = "windows")]
        let entry_name = "broken.cmd";
        #[cfg(not(target_os = "windows"))]
        let entry_name = "broken.sh";

        let script_path = pdir.join(entry_name);
        #[cfg(target_os = "windows")]
        fs::write(
            &script_path,
            "@echo off\r\nset /p line=\r\necho {\"status\":\"error\",\"message\":\"corrupt test payload\"}\r\n",
        )
        .unwrap();
        #[cfg(not(target_os = "windows"))]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::write(
                &script_path,
                "#!/bin/sh\nread -r _line\nprintf '%s\\n' '{\"status\":\"error\",\"message\":\"corrupt test payload\"}'\n",
            )
            .unwrap();
            let mut perms = fs::metadata(&script_path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&script_path, perms).unwrap();
        }

        fs::write(
            pdir.join("manifest.toml"),
            format!(
                r#"
id = "com.example.broken"
name = "Broken Viewer"
version = "1.2.3"
repository = "https://github.com/example/broken-plugin"
runtime = "subprocess"
entry = "{entry_name}"
extensions = ["brk"]
"#
            ),
        )
        .unwrap();

        let mut reg = PluginRegistry::new();
        assert_eq!(reg.scan_dir(&root).unwrap(), 1);

        let mut core = DecoderRegistry::new();
        core.register(TestHexDecoder);
        let host = PluginHost::new();

        // 1. Matched plugin returning an explicit error MUST surface structured attribution
        let brk_file = root.join("sample.brk");
        fs::write(&brk_file, b"\x00\x01\x02hello").unwrap();
        let err = reg
            .decode_with_fallback(
                &host,
                &core,
                &brk_file,
                2,
                &CancelToken::new(),
                |_, _, _| {},
            )
            .unwrap_err();
        let info = extract_plugin_error(&err).expect("must preserve PluginDecodeError");
        assert_eq!(info.summary, "corrupt test payload");
        assert!(info.can_fallback_hex);
        assert!(matches!(
            info.source,
            ErrorSource::Plugin { ref id, .. } if id == "com.example.broken"
        ));
        assert_eq!(
            info.issue_target(),
            IssueTarget::ThirdPartyRepo {
                url: "https://github.com/example/broken-plugin".into(),
                plugin_name: "Broken Viewer".into(),
            }
        );

        // 2. Unmatched unknown extension MUST still fall back cleanly to HexFallbackDecoder
        let bin_file = root.join("unknown.bin");
        fs::write(&bin_file, b"\xDE\xAD\xBE\xEF").unwrap();
        let (_, doc) = reg
            .decode_with_fallback(
                &host,
                &core,
                &bin_file,
                2,
                &CancelToken::new(),
                |_, _, _| {},
            )
            .unwrap();
        assert_eq!(doc.decoder_id, "builtin.hex_fallback");
        assert!(matches!(doc.body, PreviewBody::Hex { .. }));

        let _ = fs::remove_dir_all(&root);
    }
}
