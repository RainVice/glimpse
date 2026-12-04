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

/// Where a plugin-contributed [`PreviewAction`] is exposed in the viewer UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionPlacement {
    Toolbar,
    ContextMenu,
    Both,
}

/// Interactive action contributed by a core decoder or Format/Action plugin.
/// Exposed automatically in the toolbar and/or right-click context menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewAction {
    pub id: String,
    pub label: String,
    pub shortcut_hint: Option<String>,
    pub placement: ActionPlacement,
}

impl PreviewAction {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            shortcut_hint: None,
            placement: ActionPlacement::Both,
        }
    }

    pub fn with_shortcut(mut self, hint: impl Into<String>) -> Self {
        self.shortcut_hint = Some(hint.into());
        self
    }

    pub fn with_placement(mut self, placement: ActionPlacement) -> Self {
        self.placement = placement;
        self
    }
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

/// Concatenates plain text from a slice of [`InlineSpan`] items.
pub fn spans_plain_text(spans: &[InlineSpan]) -> String {
    let mut out = String::new();
    for s in spans {
        out.push_str(s.text());
    }
    out
}

/// Column text alignment inside a Markdown or HTML table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableAlignment {
    #[default]
    None,
    Left,
    Center,
    Right,
}

/// Structured block produced by Markdown and HTML decoders for native GPUI rendering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MarkdownBlock {
    Heading {
        level: u8,
        /// Clean plain heading text used for TOC navigation & search (no raw Markdown markers).
        text: String,
        /// Optional rich inline spans (`code`, `bold`, `italic`, `strike`, `link`) inside the heading.
        #[serde(default)]
        spans: Vec<InlineSpan>,
    },
    Paragraph {
        spans: Vec<InlineSpan>,
    },
    CodeBlock {
        language: Option<String>,
        code: String,
        highlighted_lines: Option<Vec<Vec<StyledSpan>>>,
        /// Optional pre-rendered SVG diagram markup (e.g. pure-Rust `mermaid-svg` output).
        rendered_svg: Option<String>,
        /// Optional diagnostic when diagram rendering fails (allows fallback to highlighted source).
        render_error: Option<String>,
    },
    ListItem {
        ordered: bool,
        index: Option<u64>,
        checked: Option<bool>,
        /// Nesting depth (`0` = top-level list item, `1+` = nested sub-list item).
        #[serde(default)]
        depth: u8,
        spans: Vec<InlineSpan>,
    },
    BlockQuote {
        spans: Vec<InlineSpan>,
    },
    Table {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
        /// Optional per-column alignments parsed from GFM delimiter rows.
        #[serde(default)]
        alignments: Vec<TableAlignment>,
        /// Optional rich inline spans for each header cell (backward-compatible with legacy plugins).
        #[serde(default)]
        header_spans: Vec<Vec<InlineSpan>>,
        /// Optional rich inline spans for each body cell (backward-compatible with legacy plugins).
        #[serde(default)]
        row_spans: Vec<Vec<Vec<InlineSpan>>>,
    },
    Image {
        alt: String,
        src: String,
        /// Optional resolved local filesystem path for immediate inline rendering in GPUI.
        resolved_path: Option<String>,
    },
    Rule,
}

impl MarkdownBlock {
    /// Extracts plain searchable/copyable text from this block.
    pub fn plain_text(&self) -> String {
        match self {
            Self::Heading { text, .. } => text.clone(),
            Self::Paragraph { spans }
            | Self::ListItem { spans, .. }
            | Self::BlockQuote { spans } => spans_plain_text(spans),
            Self::CodeBlock { code, .. } => code.clone(),
            Self::Table { headers, rows, .. } => {
                let mut out = headers.join("\t");
                for row in rows {
                    if !out.is_empty() {
                        out.push('\n');
                    }
                    out.push_str(&row.join("\t"));
                }
                out
            }
            Self::Image { alt, src, .. } => {
                if alt.is_empty() {
                    src.clone()
                } else {
                    format!("{alt} ({src})")
                }
            }
            Self::Rule => String::new(),
        }
    }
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

/// Bookmark / table-of-contents entry inside a PDF document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PdfOutlineItem {
    pub title: String,
    /// 1-based page number when resolved.
    pub page_number: usize,
    /// Nesting depth (0 = top-level bookmark).
    pub level: u8,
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
        source_highlighted_lines: Option<Vec<Vec<StyledSpan>>>,
        truncated: bool,
    },
    Html {
        blocks: Vec<MarkdownBlock>,
        raw_html: String,
        source_highlighted_lines: Option<Vec<Vec<StyledSpan>>>,
        /// Optional external URL (for `.url` internet shortcuts or canonical links).
        link_url: Option<String>,
        /// Optional local filesystem path of the HTML file for native WebView2 / WKWebView loading.
        source_path: Option<String>,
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
        outlines: Vec<PdfOutlineItem>,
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

impl PreviewDocument {
    /// Hoists heavy binary payloads (`Image`, `Font`, `Pdf` pages, `Audio` cover art) out of
    /// the document so the metadata can be serialized compactly as JSON while raw bytes travel
    /// as zero-JSON-overhead binary sidecar blobs across plugin C-ABI and worker IPC pipes.
    pub fn detach_binary_blobs(&mut self) -> Vec<Vec<u8>> {
        let mut blobs = Vec::new();
        match &mut self.body {
            PreviewBody::Image { encoded_bytes, .. } => {
                blobs.push(std::mem::take(encoded_bytes));
            }
            PreviewBody::Font {
                font_bytes: Some(bytes),
                ..
            } => {
                blobs.push(std::mem::take(bytes));
            }
            PreviewBody::Pdf { pages, .. } => {
                blobs.reserve(pages.len());
                for page in pages.iter_mut() {
                    blobs.push(std::mem::take(&mut page.png_bytes));
                }
            }
            PreviewBody::Audio {
                cover_art: Some((_, bytes)),
                ..
            } => {
                blobs.push(std::mem::take(bytes));
            }
            _ => {}
        }
        blobs
    }

    /// Reattaches raw sidecar binary blobs previously produced by [`Self::detach_binary_blobs`],
    /// strictly verifying that the blob count matches the document structure.
    pub fn reattach_binary_blobs(&mut self, blobs: Vec<Vec<u8>>) -> Result<(), String> {
        let mut iter = blobs.into_iter();
        let next_blob =
            |it: &mut std::vec::IntoIter<Vec<u8>>, ctx: &str| -> Result<Vec<u8>, String> {
                it.next()
                    .ok_or_else(|| format!("missing binary sidecar blob for {ctx}"))
            };

        match &mut self.body {
            PreviewBody::Image { encoded_bytes, .. } => {
                *encoded_bytes = next_blob(&mut iter, "Image")?;
            }
            PreviewBody::Font {
                font_bytes: Some(bytes),
                ..
            } => {
                *bytes = next_blob(&mut iter, "Font")?;
            }
            PreviewBody::Pdf { pages, .. } => {
                for page in pages.iter_mut() {
                    page.png_bytes = next_blob(&mut iter, "Pdf page")?;
                }
            }
            PreviewBody::Audio {
                cover_art: Some((_, bytes)),
                ..
            } => {
                *bytes = next_blob(&mut iter, "Audio cover art")?;
            }
            _ => {}
        }

        if iter.next().is_some() {
            return Err("unexpected extra binary sidecar blob in document envelope".to_string());
        }
        Ok(())
    }
}

/// Human-readable byte size formatting helper (IEC units).
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit_idx = 0;
    while value >= 1024.0 && unit_idx < UNITS.len() - 1 {
        value /= 1024.0;
        unit_idx += 1;
    }
    format!("{value:.1} {}", UNITS[unit_idx])
}

/// Maximum leading bytes rendered in a universal hex + ASCII inspection document.
pub const MAX_HEX_PREVIEW_BYTES: usize = 2048;

/// Builds a universal hex + ASCII inspection [`PreviewDocument`] from a [`FileProbe`].
/// Shared between `HexFallbackDecoder` and the viewer's "View raw file as Hex" fallback action.
pub fn build_hex_preview_document(
    probe: &crate::FileProbe,
    cancel: &crate::CancelToken,
) -> anyhow::Result<PreviewDocument> {
    use std::fmt::Write as _;

    if probe.is_dir {
        let properties = vec![
            PropertyItem::new("Type", "Directory"),
            PropertyItem::new("Path", probe.path.to_string_lossy().into_owned()),
        ];
        return Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle: Some("Directory · Folder Viewer plugin not installed".to_string()),
            decoder_id: "builtin.hex_fallback".to_string(),
            body: PreviewBody::PropertyCard {
                heading: probe.file_name.clone(),
                summary: Some(
                    "Install or enable the official Folder Viewer plugin (dev.glimpse.folder) to browse directories as an interactive tree."
                        .to_string(),
                ),
            },
            properties,
            actions: Vec::new(),
        });
    }

    let slice = &probe.header_bytes[..probe.header_bytes.len().min(MAX_HEX_PREVIEW_BYTES)];
    let mut lines = Vec::with_capacity(slice.len().div_ceil(16));

    for (chunk_idx, chunk) in slice.chunks(16).enumerate() {
        if cancel.is_cancelled() {
            anyhow::bail!("hex decode cancelled");
        }
        let offset = chunk_idx * 16;
        let mut line = String::with_capacity(78);
        let _ = write!(&mut line, "{offset:08X}  ");
        for i in 0..16 {
            if let Some(&b) = chunk.get(i) {
                let _ = write!(&mut line, "{b:02X} ");
            } else {
                line.push_str("   ");
            }
            if i == 7 {
                line.push(' ');
            }
        }
        line.push(' ');
        for &b in chunk {
            if b.is_ascii_graphic() || b == b' ' {
                line.push(b as char);
            } else {
                line.push('.');
            }
        }
        lines.push(line);
    }

    let mime_label = probe
        .mime
        .clone()
        .unwrap_or_else(|| "application/octet-stream".to_string());

    let properties = vec![
        PropertyItem::new("MIME", mime_label.clone()),
        PropertyItem::new("Size", format_bytes(probe.file_size)),
        PropertyItem::new("Path", probe.path.to_string_lossy().into_owned()),
    ];

    Ok(PreviewDocument {
        title: probe.file_name.clone(),
        subtitle: Some(format!("{} · {mime_label}", format_bytes(probe.file_size))),
        decoder_id: "builtin.hex_fallback".to_string(),
        body: PreviewBody::Hex {
            lines,
            inspected_bytes: slice.len(),
            total_bytes: probe.file_size,
        },
        properties,
        actions: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_byte_sizes_readably() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MiB");
    }

    #[test]
    fn detaches_and_reattaches_binary_blobs_with_strict_validation() {
        let mut doc = PreviewDocument {
            title: "demo.pdf".into(),
            subtitle: None,
            decoder_id: "dev.glimpse.pdf".into(),
            body: PreviewBody::Pdf {
                page_count: 2,
                pages: vec![
                    PdfPagePreview {
                        page_number: 1,
                        width: 100,
                        height: 200,
                        png_bytes: vec![1, 2, 3],
                    },
                    PdfPagePreview {
                        page_number: 2,
                        width: 100,
                        height: 200,
                        png_bytes: vec![4, 5, 6, 7],
                    },
                ],
                outlines: Vec::new(),
                truncated: false,
            },
            properties: Vec::new(),
            actions: Vec::new(),
        };

        let blobs = doc.detach_binary_blobs();
        assert_eq!(blobs, vec![vec![1, 2, 3], vec![4, 5, 6, 7]]);
        // Missing blob must fail cleanly
        assert!(doc.reattach_binary_blobs(vec![vec![1]]).is_err());
        // Extra blob must fail cleanly
        assert!(
            doc.reattach_binary_blobs(vec![vec![1], vec![2], vec![3]])
                .is_err()
        );
        // Exact count succeeds
        doc.reattach_binary_blobs(blobs).unwrap();
        match doc.body {
            PreviewBody::Pdf { pages, .. } => {
                assert_eq!(pages[0].png_bytes, vec![1, 2, 3]);
                assert_eq!(pages[1].png_bytes, vec![4, 5, 6, 7]);
            }
            _ => unreachable!(),
        }
    }

    #[test]
    fn deserializes_legacy_markdown_blocks_without_new_optional_fields() {
        let legacy_table: MarkdownBlock =
            serde_json::from_str(r#"{"kind":"table","headers":["A","B"],"rows":[["1","2"]]}"#)
                .unwrap();
        match legacy_table {
            MarkdownBlock::Table {
                headers,
                rows,
                alignments,
                header_spans,
                row_spans,
            } => {
                assert_eq!(headers, vec!["A", "B"]);
                assert_eq!(rows, vec![vec!["1", "2"]]);
                assert!(alignments.is_empty());
                assert!(header_spans.is_empty());
                assert!(row_spans.is_empty());
            }
            other => panic!("expected Table, got {other:?}"),
        }

        let legacy_heading: MarkdownBlock =
            serde_json::from_str(r#"{"kind":"heading","level":2,"text":"Title"}"#).unwrap();
        match legacy_heading {
            MarkdownBlock::Heading { level, text, spans } => {
                assert_eq!(level, 2);
                assert_eq!(text, "Title");
                assert!(spans.is_empty());
            }
            other => panic!("expected Heading, got {other:?}"),
        }

        let legacy_item: MarkdownBlock = serde_json::from_str(
            r#"{"kind":"list_item","ordered":false,"index":null,"checked":null,"spans":[]}"#,
        )
        .unwrap();
        match legacy_item {
            MarkdownBlock::ListItem { depth, .. } => assert_eq!(depth, 0),
            other => panic!("expected ListItem, got {other:?}"),
        }
    }
}
