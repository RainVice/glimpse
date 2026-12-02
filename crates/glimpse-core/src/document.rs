use serde::{Deserialize, Serialize};

/// Key-value property entry shown in Spotter inspector or PropertyCard views.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PropertyItem {
    pub label: String,
    pub value: String,
}

impl PropertyItem {
    pub fn new(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            value: value.into(),
        }
    }
}

/// Optional control-bar action contributed by a built-in decoder or Action plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewAction {
    pub id: String,
    pub label: String,
    pub shortcut_hint: Option<String>,
}

/// Entry inside a folder or archive listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// Unified, UI-agnostic intermediate representation (IR) produced by both
/// built-in decoders and external WASM/Subprocess plugins.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreviewDocument {
    pub title: String,
    pub subtitle: Option<String>,
    pub decoder_id: String,
    pub body: PreviewBody,
    pub properties: Vec<PropertyItem>,
    pub actions: Vec<PreviewAction>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PreviewBody {
    Text {
        content: String,
        encoding: String,
        language_hint: Option<String>,
        truncated: bool,
        total_bytes: u64,
    },
    Image {
        width: u32,
        height: u32,
        format: String,
        /// Encoded image bytes (PNG/WebP/etc.) or raw RGBA when decoded in-memory.
        rgba_pixels: Vec<u8>,
    },
    Folder {
        file_count: u64,
        dir_count: u64,
        total_bytes: u64,
        entries: Vec<DirectoryEntry>,
        truncated: bool,
    },
    PropertyCard {
        heading: String,
        summary: Option<String>,
    },
    Hex {
        lines: Vec<String>,
        inspected_bytes: usize,
        total_bytes: u64,
    },
    Unsupported {
        reason: String,
    },
}

/// Human-readable byte size formatting helper (IEC units).
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024.0 && unit + 1 < UNITS.len() {
        size /= 1024.0;
        unit += 1;
    }
    format!("{size:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_byte_sizes_readably() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1024), "1.0 KiB");
        assert_eq!(format_bytes(1024 * 1024 * 5), "5.0 MiB");
    }
}
