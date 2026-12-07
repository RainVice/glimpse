use std::{collections::BTreeMap, path::PathBuf};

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

/// Universal host rendering context propagated to all plugins (`Open`, `Dispatch`, `InvokeCapability`)
/// so every official and third-party plugin can localize UI copy and adapt colors to Light/Dark themes
/// without any plugin strings or format logic inside the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderContext {
    /// Active BCP-47 locale tag (e.g. `"zh-CN"`, `"zh-TW"`, `"ja"`, `"en"`).
    #[serde(default = "default_locale_tag")]
    pub locale: String,
    /// `true` when the active host UI theme is Dark Mode.
    #[serde(default)]
    pub dark_mode: bool,
    /// Absolute installation directory of the currently invoked plugin (populated by the host).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin_dir: Option<String>,
    /// Host-governed persisted preferences scoped strictly to the currently invoked plugin ID
    /// (loaded from `plugin_prefs.toml`; plugins never see other plugins' namespaces).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plugin_prefs: BTreeMap<String, String>,
}

fn default_locale_tag() -> String {
    "en".to_string()
}

impl Default for RenderContext {
    fn default() -> Self {
        Self {
            locale: default_locale_tag(),
            dark_mode: false,
            plugin_dir: None,
            plugin_prefs: BTreeMap::new(),
        }
    }
}

impl RenderContext {
    pub fn new(locale: impl Into<String>, dark_mode: bool) -> Self {
        Self {
            locale: locale.into(),
            dark_mode,
            plugin_dir: None,
            plugin_prefs: BTreeMap::new(),
        }
    }

    pub fn with_plugin_dir(mut self, dir: impl Into<String>) -> Self {
        self.plugin_dir = Some(dir.into());
        self
    }

    pub fn with_plugin_prefs(mut self, prefs: BTreeMap<String, String>) -> Self {
        self.plugin_prefs = prefs;
        self
    }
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
    /// `true` when syntax tokens will be rendered on a Dark Mode surface.
    #[serde(default)]
    pub dark_mode: bool,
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

// ── Universal Contributor Action (`EventTarget::Contributor`) ──────────────────────────────────

/// Generic snapshot of the primary `VirtualText` widget in the active view (if present).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualTextSnapshot {
    pub node_id: String,
    pub content: String,
    pub language_hint: Option<String>,
    pub file_name: String,
}

/// Generic payload passed by the host when invoking any external contributor capability via
/// [`crate::EventTarget::Contributor`]. Works identically for text transformers, image filters,
/// data exporters, and third-party capabilities without host-side special cases.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContributorActionRequest {
    pub action_id: String,
    pub path: PathBuf,
    pub file_name: String,
    #[serde(default)]
    pub payload: Option<String>,
    /// Populated generically whenever the active view contains a primary `VirtualText` widget.
    #[serde(default)]
    pub virtual_text: Option<VirtualTextSnapshot>,
}

/// Generic patch / effect returned by any contributor capability invoked via
/// [`crate::EventTarget::Contributor`].
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContributorActionResponse {
    /// Apply a reversible text/highlight overlay onto a `VirtualText` node (clicking the active
    /// button or status badge again toggles back to the original content in 0 ms).
    ReplaceVirtualText {
        node_id: String,
        content: String,
        #[serde(default)]
        highlighted_lines: Option<Vec<Vec<StyledSpan>>>,
        /// Concise status badge text declared by the contributor while this overlay is active.
        #[serde(default)]
        active_label: Option<String>,
    },
    /// Replace the active [`crate::PluginView`] with a newly generated declarative view.
    ReplaceView { view: Box<crate::PluginView> },
    /// Execute one or more host UI/OS effects (Toast, CopyText, OpenLightbox, OpenUrl, etc.).
    Effects { effects: Vec<crate::HostEffect> },
}

// ── `chrome.contribute` ─────────────────────────────────────────────────────────────────────────

/// Bounded context about the active view's primary `VirtualText` widget (up to 16 KiB UTF-8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualTextContext {
    pub node_id: String,
    pub language_hint: Option<String>,
    pub sample: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChromeContributeRequest {
    pub path: PathBuf,
    pub file_name: String,
    pub extension: Option<String>,
    /// Distinct generic widget primitives present in the active view's UI tree.
    #[serde(default)]
    pub active_widgets: Vec<crate::WidgetKind>,
    /// Populated generically when `active_widgets` includes [`crate::WidgetKind::VirtualText`].
    #[serde(default)]
    pub virtual_text: Option<VirtualTextContext>,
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
