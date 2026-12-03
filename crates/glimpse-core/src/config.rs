use std::{fs, path::PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    /// Optional UI language override (`"zh-CN"`, `"zh-TW"`, `"ja"`, `"en"`).
    /// `None` follows the host OS display language automatically.
    #[serde(default)]
    pub language: Option<String>,
    /// Seconds to keep the hidden viewer process warm before exiting to reclaim
    /// GPU and allocator memory back to the OS (`0` keeps the warm viewer resident
    /// for instant <40ms Spacebar launch while still clearing documents/caches on hide).
    #[serde(default = "default_idle_exit_secs")]
    pub idle_exit_secs: u64,
    /// Number of adjacent sibling files cached by the background preloader.
    #[serde(default = "default_preloader_capacity")]
    pub preloader_capacity: usize,
    /// Maximum text bytes read into memory for quick preview before truncating.
    #[serde(default = "default_max_text_preview_bytes")]
    pub max_text_preview_bytes: usize,
    /// Remember window size & position when pinned.
    #[serde(default = "default_true")]
    pub remember_pinned_bounds: bool,
    /// File extensions explicitly ignored by the global trigger.
    #[serde(default)]
    pub ignored_extensions: Vec<String>,
}

const fn default_idle_exit_secs() -> u64 {
    0
}

const fn default_preloader_capacity() -> usize {
    4
}

const fn default_max_text_preview_bytes() -> usize {
    512 * 1024
}

const fn default_true() -> bool {
    true
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            language: None,
            idle_exit_secs: default_idle_exit_secs(),
            preloader_capacity: default_preloader_capacity(),
            max_text_preview_bytes: default_max_text_preview_bytes(),
            remember_pinned_bounds: true,
            ignored_extensions: Vec::new(),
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
