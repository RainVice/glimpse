use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::config::{AppConfig, write_toml_atomic};

/// Hard host-governed quotas protecting `plugin_prefs.toml` from abuse or bloat.
pub const MAX_PREF_PLUGINS: usize = 64;
pub const MAX_KEYS_PER_PLUGIN: usize = 32;
pub const MAX_PREF_KEY_BYTES: usize = 64;
pub const MAX_PREF_VALUE_BYTES: usize = 256;

/// Host-owned persistent per-plugin preference store persisted separately from `config.toml`
/// in `<config_dir>/plugin_prefs.toml`.
///
/// Plugins NEVER read or write this file directly:
/// - On `Open` / `Dispatch`, the host injects only the invoked plugin's own namespace into
///   `RenderContext::plugin_prefs`.
/// - Plugins request updates declaratively via `PluginView::persist_prefs`; the host validates
///   quotas and characters before writing atomically.
/// - Uninstalling a plugin automatically removes its namespace via [`Self::remove_plugin_and_save`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginPrefsStore {
    #[serde(flatten)]
    plugins: BTreeMap<String, BTreeMap<String, String>>,
}

impl PluginPrefsStore {
    /// Canonical host-managed path (`<config_dir>/plugin_prefs.toml`).
    pub fn prefs_path() -> PathBuf {
        AppConfig::config_dir().join("plugin_prefs.toml")
    }

    /// Loads and sanitizes the persisted store from disk (missing or corrupted files degrade cleanly).
    pub fn load() -> Self {
        Self::load_from(&Self::prefs_path())
    }

    /// Loads and sanitizes a preference store from an explicit path (useful for unit tests).
    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = fs::read_to_string(path) else {
            return Self::default();
        };
        let parsed: Self = toml::from_str(&raw).unwrap_or_default();
        parsed.sanitized()
    }

    /// Atomically persists the store to disk; removes the file cleanly when completely empty.
    pub fn save(&self) -> io::Result<()> {
        self.save_to(&Self::prefs_path())
    }

    /// Atomically persists the store to `path` (deleting `path` when empty so no empty stub lingers).
    pub fn save_to(&self, path: &Path) -> io::Result<()> {
        if self.plugins.is_empty() {
            match fs::remove_file(path) {
                Ok(()) => return Ok(()),
                Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(err) => return Err(err),
            }
        }
        write_toml_atomic(path, self)
    }

    /// Returns an isolated copy of preferences belonging strictly to `plugin_id`.
    pub fn for_plugin(&self, plugin_id: &str) -> BTreeMap<String, String> {
        self.plugins.get(plugin_id).cloned().unwrap_or_default()
    }

    /// Applies a validated declarative patch emitted by `plugin_id`.
    /// Returns `true` if any stored key was inserted, updated, or deleted.
    pub fn apply_patch(
        &mut self,
        plugin_id: &str,
        patch: &BTreeMap<String, Option<String>>,
    ) -> bool {
        if patch.is_empty() || !validate_identifier(plugin_id) {
            return false;
        }
        if !self.plugins.contains_key(plugin_id) && self.plugins.len() >= MAX_PREF_PLUGINS {
            return false;
        }

        let mut changed = false;
        let mut entry = self.plugins.remove(plugin_id).unwrap_or_default();

        for (key, maybe_val) in patch {
            if !validate_identifier(key) {
                continue;
            }
            match maybe_val {
                None => {
                    if entry.remove(key).is_some() {
                        changed = true;
                    }
                }
                Some(val) => {
                    if !validate_value(val) {
                        continue;
                    }
                    if !entry.contains_key(key) && entry.len() >= MAX_KEYS_PER_PLUGIN {
                        continue;
                    }
                    if entry.get(key).map(String::as_str) != Some(val.as_str()) {
                        entry.insert(key.clone(), val.clone());
                        changed = true;
                    }
                }
            }
        }

        if !entry.is_empty() {
            self.plugins.insert(plugin_id.to_string(), entry);
        }
        changed
    }

    /// Removes all preferences owned by `plugin_id`. Returns `true` if an entry existed.
    pub fn remove_plugin(&mut self, plugin_id: &str) -> bool {
        self.plugins.remove(plugin_id).is_some()
    }

    /// Removes `plugin_id`'s persisted preferences from disk (invoked on plugin uninstall).
    pub fn remove_plugin_and_save(plugin_id: &str) -> io::Result<bool> {
        Self::remove_plugin_and_save_at(&Self::prefs_path(), plugin_id)
    }

    /// Path-parameterized helper for uninstall cleanup (used in tests).
    pub fn remove_plugin_and_save_at(path: &Path, plugin_id: &str) -> io::Result<bool> {
        let mut store = Self::load_from(path);
        if !store.remove_plugin(plugin_id) {
            return Ok(false);
        }
        store.save_to(path)?;
        Ok(true)
    }

    fn sanitized(self) -> Self {
        let mut out = BTreeMap::new();
        for (pid, map) in self.plugins {
            if out.len() >= MAX_PREF_PLUGINS || !validate_identifier(&pid) {
                continue;
            }
            let mut clean_map = BTreeMap::new();
            for (k, v) in map {
                if clean_map.len() >= MAX_KEYS_PER_PLUGIN {
                    break;
                }
                if validate_identifier(&k) && validate_value(&v) {
                    clean_map.insert(k, v);
                }
            }
            if !clean_map.is_empty() {
                out.insert(pid, clean_map);
            }
        }
        Self { plugins: out }
    }
}

fn validate_identifier(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= MAX_PREF_KEY_BYTES
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn validate_value(raw: &str) -> bool {
    raw.len() <= MAX_PREF_VALUE_BYTES && !raw.chars().any(char::is_control)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_prefs_path(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("glimpse-prefs-test-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("plugin_prefs.toml")
    }

    #[test]
    fn isolates_namespaces_persists_atomically_and_cleans_up_on_remove() {
        let path = temp_prefs_path("roundtrip");
        let mut store = PluginPrefsStore::default();

        let mut patch = BTreeMap::new();
        patch.insert("mode".to_string(), Some("webview".to_string()));
        assert!(store.apply_patch("dev.glimpse.html", &patch));
        assert!(!store.apply_patch("dev.glimpse.html", &patch));

        store.save_to(&path).unwrap();
        assert!(path.is_file());

        let reloaded = PluginPrefsStore::load_from(&path);
        assert_eq!(
            reloaded
                .for_plugin("dev.glimpse.html")
                .get("mode")
                .map(String::as_str),
            Some("webview")
        );
        assert!(reloaded.for_plugin("dev.glimpse.markdown").is_empty());

        // Removing the last plugin deletes the file cleanly so no empty file remains.
        assert!(PluginPrefsStore::remove_plugin_and_save_at(&path, "dev.glimpse.html").unwrap());
        assert!(!path.exists());

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn enforces_character_and_quota_limits() {
        let mut store = PluginPrefsStore::default();
        let mut bad = BTreeMap::new();
        bad.insert("bad key!".to_string(), Some("ok".to_string()));
        bad.insert("ctrl_val".to_string(), Some("line1\nline2".to_string()));
        bad.insert(
            "too_long".to_string(),
            Some("x".repeat(MAX_PREF_VALUE_BYTES + 1)),
        );
        assert!(!store.apply_patch("dev.glimpse.html", &bad));
        assert!(!store.apply_patch(
            "../escape",
            &BTreeMap::from([("k".into(), Some("v".into()))])
        ));

        let mut many = BTreeMap::new();
        for i in 0..(MAX_KEYS_PER_PLUGIN + 5) {
            many.insert(format!("k{i:02}"), Some("v".to_string()));
        }
        assert!(store.apply_patch("dev.glimpse.html", &many));
        assert_eq!(
            store.for_plugin("dev.glimpse.html").len(),
            MAX_KEYS_PER_PLUGIN
        );
    }
}
