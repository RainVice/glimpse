use std::{fs, path::PathBuf};

use serde::{Deserialize, Serialize};

/// Persisted UI color theme preference (`system` follows the host OS Light/Dark mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    /// Optional UI language override (`"zh-CN"`, `"zh-TW"`, `"ja"`, `"en"`).
    /// `None` follows the host OS display language automatically.
    #[serde(default)]
    pub language: Option<String>,
    /// Color theme preference (`system`, `light`, or `dark`).
    #[serde(default)]
    pub theme: ThemePreference,
    /// Seconds to keep the hidden viewer process alive after the user leaves the
    /// OS file manager (Explorer/Desktop) before exiting (`0` = keep resident in
    /// low-power 0%-CPU standby for instant Spacebar previews).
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
}

const fn default_idle_exit_secs() -> u64 {
    0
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
            idle_exit_secs: default_idle_exit_secs(),
            preloader_capacity: default_preloader_capacity(),
            auto_check_updates: default_auto_check_updates(),
            plugin_registry_url: None,
        }
    }
}

impl AppConfig {
    /// Returns the per-user Glimpse config file path (`config.toml`).
    pub fn config_path() -> PathBuf {
        #[cfg(target_os = "windows")]
        {
            if let Ok(appdata) = std::env::var("APPDATA") {
                return PathBuf::from(appdata).join("Glimpse").join("config.toml");
            }
        }
        #[cfg(target_os = "macos")]
        {
            if let Ok(home) = std::env::var("HOME") {
                return PathBuf::from(home)
                    .join("Library")
                    .join("Application Support")
                    .join("Glimpse")
                    .join("config.toml");
            }
        }
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join(".config")
                .join("glimpse")
                .join("config.toml");
        }
        std::env::temp_dir().join("glimpse").join("config.toml")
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
    pub fn save(&self) -> std::io::Result<()> {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let body = toml::to_string_pretty(self)
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
        fs::write(&path, body)
    }
}
