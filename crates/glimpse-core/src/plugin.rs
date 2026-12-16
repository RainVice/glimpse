use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::FileProbe;

/// Official early-v2 plugins whose everyday formats are now built directly into `glimpse-builtin`.
/// Locally installed legacy copies are automatically disabled during routing so they never shadow
/// built-in previews, while remaining visible in Plugin Manager for user-initiated cleanup.
pub const RETIRED_BUILTIN_PLUGIN_IDS: &[&str] = &[
    "dev.glimpse.folder",
    "dev.glimpse.font",
    "dev.glimpse.formatter",
    "dev.glimpse.html",
    "dev.glimpse.image",
    "dev.glimpse.markdown",
    "dev.glimpse.pdf",
    "dev.glimpse.text",
];

/// Returns `true` if `plugin_id` is one of the 8 retired official plugins built into Glimpse core.
pub fn is_retired_builtin_plugin(plugin_id: &str) -> bool {
    RETIRED_BUILTIN_PLUGIN_IDS.contains(&plugin_id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRuntime {
    /// Native dynamic library (`.dll` on Windows / `.dylib` on macOS / `.so` on Linux) speaking
    /// Glimpse's binary C-ABI v2 with `HostVTable` cross-plugin capability callbacks.
    Native,
}

/// Declarative permission metadata displayed to the user when inspecting a `.glimpseplugin`
/// package. Native plugins execute in-process inside `glimpse-worker` without OS sandboxing, so
/// these entries document declared intent rather than enforcing kernel-level isolation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginPermission {
    /// Read-only access to the currently previewed file path.
    ReadTargetFile,
    /// Read-only access to sibling files in the same directory.
    ReadSiblingFiles,
    /// Allowed to spawn a host CLI tool declared by the plugin.
    ExecSubprocess,
}

/// Filesystem target category matched by a [`CapabilityDecl`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetMatchKind {
    #[default]
    File,
    Directory,
    Any,
}

/// Declarative capability exported by a plugin (`[[capabilities]]` in `manifest.toml`).
///
/// Replaces all legacy format-specific manifest flags (`kind`, `match_directories`,
/// `match_extensionless`, `supports_archive_extract`) with a single uniform, extensible contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityDecl {
    /// Capability identifier, e.g. `"preview.open"`, `"text.highlight"`, `"text.transform"`,
    /// `"chrome.contribute"`, `"inspector.extract"`, or any custom third-party capability.
    pub name: String,
    #[serde(default = "default_priority")]
    pub priority: i32,
    #[serde(default)]
    pub target: TargetMatchKind,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub mime_prefixes: Vec<String>,
    /// When true, also matches files without an extension or unrecognized MIME as a fallback.
    #[serde(default)]
    pub fallback: bool,
}

impl CapabilityDecl {
    /// Returns `true` when this capability declaration matches `probe` for filesystem targets.
    pub fn matches_probe(&self, probe: &FileProbe) -> bool {
        match self.target {
            TargetMatchKind::Directory => return probe.is_dir,
            TargetMatchKind::File if probe.is_dir => return false,
            TargetMatchKind::File | TargetMatchKind::Any => {}
        }

        // Capabilities with no extension/MIME filter match all targets of `self.target`
        // (e.g. generic `inspector.extract` or catch-all `text.highlight`).
        if self.extensions.is_empty() && self.mime_prefixes.is_empty() {
            return true;
        }

        if let Some(ext) = probe.extension.as_deref()
            && self.extensions.iter().any(|e| e == ext)
        {
            return true;
        }

        if let Some(mime) = probe.mime.as_deref()
            && self
                .mime_prefixes
                .iter()
                .any(|prefix| mime.starts_with(prefix))
        {
            return true;
        }

        self.fallback
            && (probe.extension.is_none() || (probe.mime.is_none() && !probe.looks_binary()))
    }

    /// Returns `true` when this capability matches an optional file extension or language token.
    pub fn matches_extension_or_any(&self, extension: Option<&str>) -> bool {
        if self.extensions.is_empty() {
            return true;
        }
        extension.is_some_and(|ext| {
            let norm = ext.trim().trim_start_matches('.').to_ascii_lowercase();
            self.extensions.iter().any(|e| e == &norm)
        })
    }
}

/// Declarative plugin manifest (`manifest.toml`) loaded lazily at startup without executing code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// Source / issue repository URL (e.g. `https://github.com/author/my-plugin`) used uniformly
    /// by the Error Diagnostic Panel for both official and community plugins.
    #[serde(default)]
    pub repository: Option<String>,
    pub runtime: PluginRuntime,
    #[serde(default)]
    pub entry: String,
    #[serde(default)]
    pub entry_windows: Option<String>,
    #[serde(default)]
    pub entry_macos: Option<String>,
    #[serde(default)]
    pub capabilities: Vec<CapabilityDecl>,
    #[serde(default)]
    pub permissions: Vec<PluginPermission>,
}

const fn default_priority() -> i32 {
    60
}

#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("failed to parse plugin manifest TOML: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("invalid plugin manifest: {0}")]
    Validation(String),
}

impl PluginManifest {
    pub fn from_toml_str(input: &str) -> Result<Self, ManifestError> {
        let mut manifest: Self = toml::from_str(input)?;
        manifest.normalize_and_validate()?;
        Ok(manifest)
    }

    /// Returns all non-empty entry filenames declared in this manifest.
    pub fn declared_entries(&self) -> Vec<&str> {
        [
            Some(self.entry.as_str()),
            self.entry_windows.as_deref(),
            self.entry_macos.as_deref(),
        ]
        .into_iter()
        .flatten()
        .filter(|e| !e.trim().is_empty())
        .collect()
    }

    /// Resolves the platform-specific entry filename for the current host OS.
    pub fn resolved_entry(&self) -> Cow<'_, str> {
        #[cfg(target_os = "windows")]
        if let Some(win) = self.entry_windows.as_deref()
            && !win.trim().is_empty()
        {
            return Cow::Borrowed(win);
        }
        #[cfg(target_os = "macos")]
        if let Some(mac) = self.entry_macos.as_deref()
            && !mac.trim().is_empty()
        {
            return Cow::Borrowed(mac);
        }
        #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
        {
            if let Some(mac) = self.entry_macos.as_deref()
                && let Some(stem) = mac.strip_suffix(".dylib")
            {
                return Cow::Owned(format!("{stem}.so"));
            }
            if let Some(win) = self.entry_windows.as_deref()
                && let Some(stem) = win.strip_suffix(".dll")
            {
                return Cow::Owned(format!("lib{stem}.so"));
            }
        }
        Cow::Borrowed(&self.entry)
    }

    /// Returns all capabilities with name `capability_name`.
    pub fn capabilities_named<'a>(
        &'a self,
        capability_name: &'a str,
    ) -> impl Iterator<Item = &'a CapabilityDecl> {
        self.capabilities
            .iter()
            .filter(move |c| c.name == capability_name)
    }

    pub fn normalize_and_validate(&mut self) -> Result<(), ManifestError> {
        if self.id.trim().is_empty() {
            return Err(ManifestError::Validation("`id` must not be empty".into()));
        }
        if self.name.trim().is_empty() {
            return Err(ManifestError::Validation("`name` must not be empty".into()));
        }

        let entries = self.declared_entries();
        if entries.is_empty() {
            return Err(ManifestError::Validation(
                "at least one of `entry`, `entry_windows`, or `entry_macos` must be set".into(),
            ));
        }

        for candidate in entries {
            if candidate.contains("..") {
                return Err(ManifestError::Validation(
                    "plugin entry must not contain parent path traversal (`..`)".into(),
                ));
            }
        }

        if self.capabilities.is_empty() {
            return Err(ManifestError::Validation(
                "plugin manifest must declare at least one `[[capabilities]]` entry".into(),
            ));
        }

        for cap in &mut self.capabilities {
            cap.name = cap.name.trim().to_ascii_lowercase();
            if cap.name.is_empty() {
                return Err(ManifestError::Validation(
                    "capability `name` must not be empty".into(),
                ));
            }
            for ext in &mut cap.extensions {
                *ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
            }
            cap.extensions.retain(|e| !e.is_empty());
        }

        if let Some(repo) = &mut self.repository {
            let trimmed = repo.trim().to_string();
            if trimmed.is_empty() {
                self.repository = None;
            } else {
                *repo = trimmed;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_normalizes_v2_capability_manifest() {
        let raw = r#"
id = "community.torrent"
name = "Torrent Viewer"
version = "0.2.0"
repository = "https://github.com/example/glimpse-torrent"
runtime = "native"
entry = "libtorrent.so"
permissions = ["read_target_file"]

[[capabilities]]
name = "preview.open"
priority = 80
extensions = [".TORRENT", "magnet"]
"#;
        let m = PluginManifest::from_toml_str(raw).unwrap();
        assert_eq!(m.capabilities.len(), 1);
        assert_eq!(m.capabilities[0].name, "preview.open");
        assert_eq!(m.capabilities[0].priority, 80);
        assert_eq!(m.capabilities[0].extensions, vec!["torrent", "magnet"]);
    }

    #[test]
    fn parses_directory_and_shared_capability_manifests() {
        let raw = r#"
id = "dev.glimpse.folder"
name = "Folder Browser"
version = "0.2.0"
repository = "https://github.com/RainVice/glimpse-plugin"
runtime = "native"
entry_windows = "glimpse_plugin_folder.dll"
entry_macos = "libglimpse_plugin_folder.dylib"

[[capabilities]]
name = "preview.open"
priority = 90
target = "directory"
"#;
        let m = PluginManifest::from_toml_str(raw).unwrap();
        assert_eq!(m.runtime, PluginRuntime::Native);
        assert_eq!(m.capabilities[0].target, TargetMatchKind::Directory);
    }

    #[test]
    fn rejects_manifest_without_capabilities_or_with_traversal() {
        let missing_caps = r#"
id = "bad"
name = "Bad"
version = "0.1.0"
runtime = "native"
entry = "libbad.so"
"#;
        assert!(PluginManifest::from_toml_str(missing_caps).is_err());

        let traversal = r#"
id = "evil"
name = "Evil"
version = "0.1.0"
runtime = "native"
entry = "../escape.so"

[[capabilities]]
name = "preview.open"
"#;
        assert!(PluginManifest::from_toml_str(traversal).is_err());
    }

    #[test]
    fn fallback_capability_matches_unknown_extension_text_but_rejects_binary() {
        let decl = CapabilityDecl {
            name: "preview.open".into(),
            priority: 20,
            target: TargetMatchKind::File,
            extensions: vec!["txt".into()],
            mime_prefixes: vec!["text/".into()],
            fallback: true,
        };

        let sample_conf = FileProbe {
            path: std::path::PathBuf::from("nginx.conf.sample"),
            file_name: "nginx.conf.sample".into(),
            is_dir: false,
            file_size: 42,
            modified: None,
            extension: Some("sample".into()),
            mime: None,
            header_bytes: b"server { listen 80; }\n".to_vec(),
        };
        assert!(decl.matches_probe(&sample_conf));

        let bin_unknown = FileProbe {
            path: std::path::PathBuf::from("blob.custombin"),
            file_name: "blob.custombin".into(),
            is_dir: false,
            file_size: 16,
            modified: None,
            extension: Some("custombin".into()),
            mime: None,
            header_bytes: vec![0x7F, 0x00, 0x01, 0x02, 0x00, 0x03],
        };
        assert!(!decl.matches_probe(&bin_unknown));

        let zip_mime = FileProbe {
            path: std::path::PathBuf::from("pkg.custom"),
            file_name: "pkg.custom".into(),
            is_dir: false,
            file_size: 100,
            modified: None,
            extension: Some("custom".into()),
            mime: Some("application/zip".into()),
            header_bytes: b"PK\x03\x04".to_vec(),
        };
        assert!(!decl.matches_probe(&zip_mime));
    }
}
