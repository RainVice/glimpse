use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::{HeaderItem, InspectorSection, StatusItem, StyledSpan};

/// Standard well-known capability names shared across Glimpse plugins via the Capability Bus.
/// Third-party plugins may also define arbitrary custom capability names (`"vendor.domain.op"`).
pub mod cap {
    /// Opens a filesystem target and returns a [`crate::PluginView`].
    pub const PREVIEW_OPEN: &str = "preview.open";
    /// Syntax-highlights text or a visible viewport slice into [`StyledSpan`] lines.
    pub const TEXT_HIGHLIGHT: &str = "text.highlight";
    /// Detects programming/markup language name from filename, hint, and content sample.
    pub const TEXT_DETECT_LANGUAGE: &str = "text.detect_language";
    /// Transforms source text on demand (e.g. pretty-print, decode, convert).
    pub const TEXT_TRANSFORM: &str = "text.transform";
    /// Contributes standardized Header / StatusBar actions for an active view.
    pub const CHROME_CONTRIBUTE: &str = "chrome.contribute";
    /// Contributes extra [`InspectorSection`] metadata sections for a target path.
    pub const INSPECTOR_EXTRACT: &str = "inspector.extract";
}

// ── `text.highlight` ────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HighlightRequest {
    pub content: String,
    pub language_hint: Option<String>,
    pub file_name: String,
    /// Optional leftward context prefix prepended strictly for tokenizer state warm-up (bytes
    /// belonging to `left_context` are excluded from the returned spans).
    #[serde(default)]
    pub left_context: Option<String>,
    /// Maximum number of lines to tokenize (`None` = default cap inside provider).
    #[serde(default)]
    pub max_lines: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HighlightResponse {
    pub detected_language: Option<String>,
    pub lines: Vec<Vec<StyledSpan>>,
}

// ── `text.detect_language` ──────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectLanguageRequest {
    pub file_name: String,
    pub language_hint: Option<String>,
    pub sample: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DetectLanguageResponse {
    pub language: Option<String>,
}

// ── `text.transform` ────────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextTransformRequest {
    pub action_id: String,
    pub content: String,
    pub language_hint: Option<String>,
    pub file_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextTransformResponse {
    pub content: String,
    pub highlighted_lines: Option<Vec<Vec<StyledSpan>>>,
    /// Optional concise active badge text displayed in the status bar while the transform is on.
    pub active_status_label: Option<String>,
}

// ── `chrome.contribute` ─────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChromeContributeRequest {
    pub path: PathBuf,
    pub file_name: String,
    pub extension: Option<String>,
    pub language_hint: Option<String>,
    /// Bounded UTF-8 prefix sample (up to 16 KiB) of the primary `VirtualText` if present.
    pub text_sample: Option<String>,
    pub has_virtual_text: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ChromeContributeResponse {
    pub header_items: Vec<HeaderItem>,
    pub status_items: Vec<StatusItem>,
}

// ── `inspector.extract` ─────────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectorExtractRequest {
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct InspectorExtractResponse {
    pub sections: Vec<InspectorSection>,
}
