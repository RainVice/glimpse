use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    /// Seconds to keep the hidden viewer process warm before exiting to reclaim
    /// all GPU and allocator memory back to the OS.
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
    45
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
            idle_exit_secs: default_idle_exit_secs(),
            preloader_capacity: default_preloader_capacity(),
            max_text_preview_bytes: default_max_text_preview_bytes(),
            remember_pinned_bounds: true,
            ignored_extensions: Vec::new(),
        }
    }
}
