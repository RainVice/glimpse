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

/// Rich inline text fragment inside Markdown and HTML blocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "style", rename_all = "snake_case")]
pub enum InlineSpan {
    Plain { text: String },
    Bold { text: String },
    Italic { text: String },
    BoldItalic { text: String },
    Code { text: String },
    Strike { text: String },
    Link { text: String, url: String },
}

impl InlineSpan {
    pub fn text(&self) -> &str {
        match self {
            Self::Plain { text }
            | Self::Bold { text }
            | Self::Italic { text }
            | Self::BoldItalic { text }
            | Self::Code { text }
            | Self::Strike { text }
            | Self::Link { text, .. } => text,
        }
    }
}

/// Structured block produced by Markdown and HTML decoders for native GPUI rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MarkdownBlock {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph {
        text: String,
        #[serde(default)]
        spans: Vec<InlineSpan>,
    },
    CodeBlock {
        language: Option<String>,
        code: String,
        #[serde(default)]
        highlighted_lines: Option<Vec<Vec<StyledSpan>>>,
    },
    ListItem {
        ordered: bool,
        index: Option<u64>,
        checked: Option<bool>,
        text: String,
        #[serde(default)]
        spans: Vec<InlineSpan>,
    },
    BlockQuote {
        text: String,
        #[serde(default)]
        spans: Vec<InlineSpan>,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Image {
        alt: String,
        src: String,
        /// Optional resolved local filesystem path for inline rendering in GPUI.
        #[serde(default)]
        resolved_path: Option<String>,
    },
    Rule,
}

/// Single entry inside a compressed archive central directory.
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

/// A single rasterized page inside a PDF preview.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PdfPagePreview {
    pub page_number: usize,
    pub width: u32,
    pub height: u32,
    /// PNG-encoded raster image for zero-cost GPUI display and clipboard copy.
    pub png_bytes: Vec<u8>,
}

/// Unified, UI-agnostic intermediate representation (IR) produced by both
/// built-in core decoders and external Native/WASM/Subprocess plugins.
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
        #[serde(default)]
        source_highlighted_lines: Option<Vec<Vec<StyledSpan>>>,
        truncated: bool,
    },
    Html {
        blocks: Vec<MarkdownBlock>,
        raw_html: String,
        #[serde(default)]
        source_highlighted_lines: Option<Vec<Vec<StyledSpan>>>,
        /// Optional URL (for `.url` internet shortcuts or canonical links).
        #[serde(default)]
        link_url: Option<String>,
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
    Pdf {
        page_count: usize,
        pages: Vec<PdfPagePreview>,
        truncated: bool,
    },
    Font {
        family: String,
        subfamily: String,
        full_name: String,
        version: Option<String>,
        glyph_count: u16,
        weight: u16,
        is_italic: bool,
        is_monospace: bool,
        has_cjk: bool,
        /// Optional raw TTF/OTF/TTC font bytes registered directly into GPUI's
        /// text system so specimen samples render with the target font's real glyphs.
        #[serde(default)]
        font_bytes: Option<Vec<u8>>,
    },
    Audio {
        format: String,
        title: Option<String>,
        artist: Option<String>,
        album: Option<String>,
        duration_secs: Option<f64>,
        sample_rate: Option<u32>,
        channels: Option<u16>,
        bitrate_kbps: Option<u32>,
        cover_art: Option<(ImageFormatKind, Vec<u8>)>,
        /// Normalized 0..=100 amplitude envelope peaks for visual waveform rendering.
        waveform: Vec<u8>,
    },
    Folder {
        file_count: u64,
        dir_count: u64,
        total_bytes: u64,
        entries: Vec<DirectoryEntry>,
        truncated: bool,
    },
    /// Redirects the viewer to decode and preview another filesystem target
    /// (used by `.lnk` Windows shortcuts to transparently preview their target).
    Redirect {
        target_path: String,
        #[serde(default)]
        label: Option<String>,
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
