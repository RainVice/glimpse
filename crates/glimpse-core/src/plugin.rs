use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The three extension points supported by Glimpse plugins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginKind {
    /// Renders or decodes a file format into a `PreviewDocument`.
    Format,
    /// Extracts deep metadata for the Spotter (`I`) inspector panel.
    Inspector,
    /// Contributes quick actions to the preview control bar.
    Action,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginRuntime {
    /// Cross-platform sandboxed WebAssembly module (`.wasm`).
    Wasm,
    /// Out-of-process JSON-RPC executable (any language).
    Subprocess,
}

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
    #[serde(default = "default_plugin_kind")]
    pub kind: PluginKind,
    #[serde(default = "default_priority")]
    pub priority: i32,
    pub runtime: PluginRuntime,
    pub entry: String,
    #[serde(default)]
    pub extensions: Vec<String>,
    #[serde(default)]
    pub mime_prefixes: Vec<String>,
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

    pub fn normalize_and_validate(&mut self) -> Result<(), ManifestError> {
        if self.id.trim().is_empty() {
            return Err(ManifestError::Validation("`id` must not be empty".into()));
        }
        if self.name.trim().is_empty() {
            return Err(ManifestError::Validation("`name` must not be empty".into()));
        }
        if self.entry.trim().is_empty() {
            return Err(ManifestError::Validation(
                "`entry` must not be empty".into(),
            ));
        }
        if self.entry.contains("..") {
            return Err(ManifestError::Validation(
                "`entry` must not contain parent path traversal (`..`)".into(),
            ));
        }
        for ext in &mut self.extensions {
            *ext = ext.trim().trim_start_matches('.').to_ascii_lowercase();
        }
        self.extensions.retain(|ext| !ext.is_empty());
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
