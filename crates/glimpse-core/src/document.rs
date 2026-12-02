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

/// Entry inside a folder listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// UI-agnostic image format enumeration corresponding to GPUI-renderable encoded formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormatKind {
    Png,
    Jpeg,
    Webp,
    Gif,
    Svg,
    Bmp,
    Tiff,
    Ico,
    Pnm,
}

impl ImageFormatKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Png => "PNG",
            Self::Jpeg => "JPEG",
            Self::Webp => "WebP",
            Self::Gif => "GIF",
            Self::Svg => "SVG",
            Self::Bmp => "BMP",
            Self::Tiff => "TIFF",
            Self::Ico => "ICO",
            Self::Pnm => "PNM",
        }
    }
}

/// A syntax-highlighted text fragment carrying a 24-bit RGB foreground color (`0xRRGGBB`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StyledSpan {
    pub text: String,
    pub rgb: u32,
}

/// Structured block produced by the Markdown decoder for native GPUI rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MarkdownBlock {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph {
        text: String,
    },
    CodeBlock {
        language: Option<String>,
        code: String,
    },
    ListItem {
        ordered: bool,
        index: Option<u64>,
        checked: Option<bool>,
        text: String,
    },
    BlockQuote {
        text: String,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Rule,
}

/// Single entry inside a ZIP/TAR archive central directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArchiveEntry {
    pub path: String,
    pub is_dir: bool,
    pub uncompressed_size: u64,
    pub compressed_size: u64,
}

/// A single sheet inside a CSV, TSV, or Excel workbook preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TableSheet {
    pub name: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
    pub total_rows: usize,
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
        highlighted_lines: Option<Vec<Vec<StyledSpan>>>,
        truncated: bool,
        total_bytes: u64,
    },
    Image {
        width: Option<u32>,
        height: Option<u32>,
        format: ImageFormatKind,
        /// Encoded image payload (PNG/JPEG/WebP/GIF/SVG/etc.) so GPUI preserves
        /// animated frames, crisp SVG vector scaling, and direct clipboard image copy.
        encoded_bytes: Vec<u8>,
        source_note: Option<String>,
    },
    Markdown {
        blocks: Vec<MarkdownBlock>,
        raw_markdown: String,
        truncated: bool,
    },
    Archive {
        format: String,
        entries: Vec<ArchiveEntry>,
        total_entries: usize,
        total_uncompressed: u64,
        total_compressed: u64,
        truncated: bool,
    },
    Table {
        format: String,
        sheets: Vec<TableSheet>,
        truncated: bool,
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
