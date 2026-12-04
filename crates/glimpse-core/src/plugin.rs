use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The extension points supported by Glimpse plugins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    /// Renders or decodes a file format into a `PreviewDocument`.
    Format,
    /// Extracts deep metadata for the Spotter (`I`) inspector panel.
    Inspector,
    /// Pretty-prints or formats source code on demand inside `glimpse-worker`.
    Formatter,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRuntime {
    /// Native dynamic library (`.dll` on Windows / `.dylib` on macOS) speaking
    /// Glimpse's stable binary C-ABI v1. Open to both official & community plugins.
    Native,
    /// Cross-platform sandboxed WebAssembly module (`.wasm`).
    Wasm,
    /// Out-of-process JSON-RPC executable (any language).
    Subprocess,
}

/// Declarative permissions displayed to the user when inspecting a `.glimpseplugin`
/// package prior to installation.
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

/// Declarative plugin manifest (`manifest.toml`) loaded lazily at startup
/// without executing any plugin code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// Optional source/issue repository URL (e.g. `https://github.com/author/my-plugin`)
    /// used to direct users to the right issue tracker when this plugin reports an error.
    #[serde(default)]
    pub repository: Option<String>,
    #[serde(default = "default_plugin_kind")]
    pub kind: PluginKind,
    #[serde(default = "default_priority")]
    pub priority: i32,
    pub runtime: PluginRuntime,
    #[serde(default)]
    pub entry: String,
    /// Optional Windows-specific entry file (e.g. `glimpse_plugin_image.dll`).
    #[serde(default)]
    pub entry_windows: Option<String>,
    /// Optional macOS-specific entry file (e.g. `libglimpse_plugin_image.dylib`).
    #[serde(default)]
    pub entry_macos: Option<String>,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub mime_prefixes: Vec<String>,
    /// When true, this plugin matches directories (e.g. FolderViewer).
    #[serde(default)]
    pub match_directories: bool,
    /// When true, this plugin handles extensionless / fallback text files.
    #[serde(default)]
    pub match_extensionless: bool,
    /// When true, this plugin handles `PluginRequest::ExtractEntry` through
    /// `glimpse_plugin_handle` for on-demand archive entry extraction.
    #[serde(default)]
    pub supports_archive_extract: bool,
    #[serde(default)]
    pub permissions: Vec<PluginPermission>,
}

const fn default_plugin_kind() -> PluginKind {
    PluginKind::Format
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

        for ext in &mut self.extensions {
            *ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        }
        self.extensions.retain(|ext| !ext.is_empty());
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
    fn parses_and_normalizes_manifest() {
        let raw = r#"
id = "dev.glimpse.torrent"
name = "Torrent Viewer"
version = "0.1.0"
runtime = "wasm"
entry = "plugin.wasm"
extensions = [".TORRENT", "magnet"]
permissions = ["read_target_file"]
"#;
        let m = PluginManifest::from_toml_str(raw).unwrap();
        assert_eq!(m.kind, PluginKind::Format);
        assert_eq!(m.priority, 60);
        assert_eq!(m.extensions, vec!["torrent", "magnet"]);
    }

    #[test]
    fn parses_multiplatform_native_manifest() {
        let raw = r#"
id = "dev.glimpse.folder"
name = "Folder Viewer"
version = "0.1.0"
runtime = "native"
entry_windows = "glimpse_plugin_folder.dll"
entry_macos = "libglimpse_plugin_folder.dylib"
match_directories = true
"#;
        let m = PluginManifest::from_toml_str(raw).unwrap();
        assert_eq!(m.runtime, PluginRuntime::Native);
        assert!(m.match_directories);
    }

    #[test]
    fn rejects_path_traversal_in_entry() {
        let raw = r#"
id = "evil"
name = "Evil"
version = "0.1.0"
runtime = "wasm"
entry = "../escape.wasm"
"#;
        assert!(PluginManifest::from_toml_str(raw).is_err());
    }
}
