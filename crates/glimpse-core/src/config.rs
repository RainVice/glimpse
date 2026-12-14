use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use serde::{Deserialize, Serialize};

use crate::hotkeys::HotkeyConfig;

static ATOMIC_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Persisted UI color theme preference (`system` follows the host OS Light/Dark mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
    Gray,
}

/// Interface spacing & row density (Arke-inspired compact / standard / comfortable).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiDensity {
    Compact,
    #[default]
    Standard,
    Comfortable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    /// Optional UI language override (`"zh-CN"`, `"zh-TW"`, `"ja"`, `"en"`).
    /// `None` follows the host OS display language automatically.
    #[serde(default)]
    pub language: Option<String>,
    /// Color theme preference (`system`, `light`, `dark`, or `gray`).
    #[serde(default)]
    pub theme: ThemePreference,
    /// Optional custom hex signal accent color (e.g. `"#c2410c"`). `None` uses the default accent.
    #[serde(default)]
    pub accent_color: Option<String>,
    /// Interface spacing density (`compact`, `standard`, `comfortable`).
    #[serde(default)]
    pub density: UiDensity,
    /// Interface scale percentage (`80..=150`, default `100`).
    #[serde(default = "default_ui_scale")]
    pub ui_scale: u32,
    /// Seconds to keep the hidden viewer process alive after the user leaves the
    /// OS file manager (Explorer/Desktop) before exiting (`120` by default for low
    /// idle memory with automatic Explorer prewarming; `0` = permanent resident standby).
    #[serde(default = "default_idle_exit_secs")]
    pub idle_exit_secs: u64,
    /// Number of adjacent sibling files cached by the background preloader.
    #[serde(default = "default_preloader_capacity")]
    pub preloader_capacity: usize,
    /// Automatically check for Glimpse and plugin updates in the background.
    #[serde(default = "default_auto_check_updates")]
    pub auto_check_updates: bool,
    /// Optional custom plugin marketplace `index.json` URL override.
    #[serde(default)]
    pub plugin_registry_url: Option<String>,
    /// Customizable global preview trigger & viewer keyboard shortcuts.
    #[serde(default)]
    pub hotkeys: HotkeyConfig,
}

/// Default idle timeout (in seconds) before a hidden viewer outside the OS file manager exits.
pub const DEFAULT_IDLE_EXIT_SECS: u64 = 120;

const fn default_ui_scale() -> u32 {
    100
}

const fn default_idle_exit_secs() -> u64 {
    DEFAULT_IDLE_EXIT_SECS
}

const fn default_preloader_capacity() -> usize {
    4
}

const fn default_auto_check_updates() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            language: None,
            theme: ThemePreference::System,
            accent_color: None,
            density: UiDensity::Standard,
            ui_scale: default_ui_scale(),
            idle_exit_secs: default_idle_exit_secs(),
            preloader_capacity: default_preloader_capacity(),
            auto_check_updates: default_auto_check_updates(),
            plugin_registry_url: None,
            hotkeys: HotkeyConfig::default(),
        }
    }
}

impl AppConfig {
    /// Returns the single per-user Glimpse configuration directory managed exclusively by the host.
    pub fn config_dir() -> PathBuf {
        #[cfg(target_os = "windows")]
        {
            if let Ok(appdata) = std::env::var("APPDATA") {
                return PathBuf::from(appdata).join("Glimpse");
            }
        }
        #[cfg(target_os = "macos")]
        {
            if let Ok(home) = std::env::var("HOME") {
                return PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("Glimpse");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(".config").join("glimpse");
        }
        std::env::temp_dir().join("glimpse")
    }

    /// Returns the per-user Glimpse core config file path (`config.toml`).
    pub fn config_path() -> PathBuf {
        Self::config_dir().join("config.toml")
    }

    /// Loads persisted configuration from disk, falling back cleanly to defaults.
    pub fn load() -> Self {
        let path = Self::config_path();
        let Ok(raw) = fs::read_to_string(&path) else {
            return Self::default();
        };
        toml::from_str(&raw).unwrap_or_default()
    }

    /// Saves configuration to disk atomically (creating parent directories as needed).
    pub fn save(&self) -> io::Result<()> {
        write_toml_atomic(&Self::config_path(), self)
    }
}

/// Atomically serializes `value` as pretty TOML and replaces `path` via a sibling temp file.
pub(crate) fn write_toml_atomic<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let body = toml::to_string_pretty(value)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;

    let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("glimpse");
    let tmp_path = path.with_file_name(format!(".{file_name}.{}.{seq}.tmp", std::process::id()));

    let write_res = (|| -> io::Result<()> {
        let mut f = File::create(&tmp_path)?;
        f.write_all(body.as_bytes())?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    match fs::rename(&tmp_path, path) {
        Ok(()) => Ok(()),
        Err(rename_err) => {
            // Windows `MoveFile` may refuse overwrite when destination exists; fallback safely.
            #[cfg(target_os = "windows")]
            {
                let _ = fs::remove_file(path);
                if fs::rename(&tmp_path, path).is_ok() {
                    return Ok(());
                }
            }
            let _ = fs::remove_file(&tmp_path);
            Err(rename_err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserializes_partial_config_with_default_hotkeys_and_idle_exit() {
        let cfg: AppConfig = toml::from_str("theme = \"dark\"\n").unwrap();
        assert_eq!(cfg.theme, ThemePreference::Dark);
        assert_eq!(cfg.idle_exit_secs, DEFAULT_IDLE_EXIT_SECS);
        assert_eq!(cfg.hotkeys, HotkeyConfig::default());

        let resident: AppConfig = toml::from_str("idle_exit_secs = 0\n").unwrap();
        assert_eq!(resident.idle_exit_secs, 0);
    }
}
