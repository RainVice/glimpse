use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::Read,
    path::PathBuf,
};

use anyhow::Result;
use serde::{Deserialize, Serialize};

use crate::{CancelToken, FileProbe, format_bytes};

/// Maximum bytes read by the built-in Hex fallback view.
pub const MAX_HEX_PREVIEW_BYTES: usize = 64 * 1024;

const fn default_true() -> bool {
    true
}

/// Semantic tone token mapped by the host UI engine to active Light/Dark theme colors.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiTone {
    #[default]
    Default,
    Muted,
    Accent,
    Warning,
    Danger,
}

/// Semantic icon vocabulary rendered natively by the host GPUI icon library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IconToken {
    File,
    Folder,
    FolderOpen,
    Code,
    Eye,
    Globe,
    Image,
    Archive,
    Table,
    TextWrap,
    Map,
    LayoutGrid,
    TableOfContents,
    ZoomIn,
    ZoomOut,
    RotateCw,
    RotateCcw,
    FlipHorizontal,
    FlipVertical,
    Grid2x2,
    Copy,
    Search,
    Info,
    ExternalLink,
    ChevronLeft,
    ChevronRight,
    ChevronUp,
    ChevronDown,
    Close,
    Sparkles,
    Music,
    Film,
    Type,
    Package,
    Refresh,
    Download,
    Save,
    Check,
    ArrowUpDown,
    ChevronsDownUp,
    ArrowLeftRight,
    Maximize,
    Minimize,
    Play,
    Pause,
    SkipBack,
    SkipForward,
    Volume,
    VolumeMuted,
    Repeat,
    Subtitles,
    Languages,
    Lock,
    Unlock,
    Filter,
    Clock,
    Sliders,
    Columns2,
    FileText,
    Camera,
    BookOpen,
}

impl IconToken {
    /// Resolves a snake_case icon name (e.g. from a `SurfaceBinding.icon_key` value) into an [`IconToken`].
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim() {
            "file" => Some(Self::File),
            "folder" => Some(Self::Folder),
            "folder_open" => Some(Self::FolderOpen),
            "code" => Some(Self::Code),
            "eye" => Some(Self::Eye),
            "globe" => Some(Self::Globe),
            "image" => Some(Self::Image),
            "archive" => Some(Self::Archive),
            "table" => Some(Self::Table),
            "text_wrap" => Some(Self::TextWrap),
            "map" => Some(Self::Map),
            "layout_grid" => Some(Self::LayoutGrid),
            "table_of_contents" => Some(Self::TableOfContents),
            "zoom_in" => Some(Self::ZoomIn),
            "zoom_out" => Some(Self::ZoomOut),
            "rotate_cw" => Some(Self::RotateCw),
            "rotate_ccw" => Some(Self::RotateCcw),
            "flip_horizontal" => Some(Self::FlipHorizontal),
            "flip_vertical" => Some(Self::FlipVertical),
            "grid2x2" => Some(Self::Grid2x2),
            "copy" => Some(Self::Copy),
            "search" => Some(Self::Search),
            "info" => Some(Self::Info),
            "external_link" => Some(Self::ExternalLink),
            "chevron_left" => Some(Self::ChevronLeft),
            "chevron_right" => Some(Self::ChevronRight),
            "chevron_up" => Some(Self::ChevronUp),
            "chevron_down" => Some(Self::ChevronDown),
            "close" => Some(Self::Close),
            "sparkles" => Some(Self::Sparkles),
            "music" => Some(Self::Music),
            "film" => Some(Self::Film),
            "type" => Some(Self::Type),
            "package" => Some(Self::Package),
            "refresh" => Some(Self::Refresh),
            "download" => Some(Self::Download),
            "save" => Some(Self::Save),
            "check" => Some(Self::Check),
            "arrow_up_down" => Some(Self::ArrowUpDown),
            "chevrons_down_up" => Some(Self::ChevronsDownUp),
            "arrow_left_right" => Some(Self::ArrowLeftRight),
            "maximize" => Some(Self::Maximize),
            "minimize" => Some(Self::Minimize),
            "play" => Some(Self::Play),
            "pause" => Some(Self::Pause),
            "skip_back" => Some(Self::SkipBack),
            "skip_forward" => Some(Self::SkipForward),
            "volume" => Some(Self::Volume),
            "volume_muted" => Some(Self::VolumeMuted),
            "repeat" => Some(Self::Repeat),
            "subtitles" => Some(Self::Subtitles),
            "languages" => Some(Self::Languages),
            "lock" => Some(Self::Lock),
            "unlock" => Some(Self::Unlock),
            "filter" => Some(Self::Filter),
            "clock" => Some(Self::Clock),
            "sliders" => Some(Self::Sliders),
            "columns2" => Some(Self::Columns2),
            "file_text" => Some(Self::FileText),
            "camera" => Some(Self::Camera),
            "book_open" => Some(Self::BookOpen),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    Column,
    Row,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    #[default]
    Stretch,
    Start,
    Center,
    End,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Justify {
    #[default]
    Start,
    Center,
    End,
    Between,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceStyle {
    #[default]
    None,
    Secondary,
    Card,
    Code,
    /// Unified 34px translucent Islands sub-panel header (used by Style A split trees & sidebars).
    PanelHeader,
    AccentSoft,
    WarningSoft,
    DangerSoft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextSize {
    Xs,
    #[default]
    Sm,
    Md,
    Lg,
    Xl,
    H1,
    H2,
    H3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextWeight {
    #[default]
    Normal,
    Medium,
    Semibold,
    Bold,
}

/// Encoded image format understood by the host GPUI `MediaStage` widget.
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

/// Rich inline text fragment rendered by the host `RichText` and `DataGrid` widgets.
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
    Colored { text: String, rgb: u32 },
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
            | Self::Link { text, .. }
            | Self::Colored { text, .. } => text,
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

/// Column alignment inside the host `DataGrid` widget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TableAlignment {
    #[default]
    None,
    Left,
    Center,
    Right,
}

/// Target for an [`UiNode::EmbeddedPreview`] nested preview slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EmbeddedTarget {
    /// Preview an existing filesystem path via standard host plugin routing.
    Path { path: PathBuf },
    /// Preview an extracted temporary file (automatically removed when the slot closes).
    TempFile { path: PathBuf, display_name: String },
}

/// Viewport fitting policy for a paged document flow (`UiNode::PageFlow`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageFitMode {
    /// Single-page documents fit the whole page centered (`FitPage`); multi-page documents fit width (`FitWidth`).
    #[default]
    Auto,
    /// Fit page width comfortably inside the preview viewport (centered horizontally).
    FitWidth,
    /// Fit an entire page inside the preview viewport (centered horizontally and vertically).
    FitPage,
    /// Explicit user zoom factor (`50%..=300%`) controlled via Ctrl+Wheel / shortcuts / header stepper.
    Manual,
}

/// Built-in format-blind host actions executed directly inside `glimpse-viewer` without a
/// worker round-trip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum HostEffect {
    CopyText {
        text: String,
        toast: Option<String>,
    },
    CopyBlobImage {
        blob_id: String,
        format: ImageFormatKind,
    },
    OpenUrl {
        url: String,
    },
    OpenPath {
        path: String,
    },
    RevealPath {
        path: String,
    },
    OpenLightbox {
        media_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    InstallPluginPackage {
        path: String,
    },
    ScrollListTo {
        list_id: String,
        index: usize,
    },
    MediaZoom {
        media_id: String,
        delta: i8,
    },
    MediaReset {
        media_id: String,
    },
    MediaRotateCw {
        media_id: String,
    },
    MediaFlipH {
        media_id: String,
    },
    MediaFlipV {
        media_id: String,
    },
    /// Toggles between 1:1 native pixel zoom (`100%`) and fit-to-stage.
    MediaZoomOneToOne {
        media_id: String,
    },
    MediaToggleCheckerboard {
        media_id: String,
    },
    /// Adjusts zoom on a [`UiNode::PageFlow`] (`delta > 0` zoom in, `< 0` zoom out, `0` reset).
    PageFlowZoom {
        flow_id: String,
        delta: i8,
    },
    /// Switches the fitting mode (`FitWidth` / `FitPage` / `Auto`) on a [`UiNode::PageFlow`].
    PageFlowSetFit {
        flow_id: String,
        mode: PageFitMode,
    },
    /// Toggles between single-page flow and side-by-side dual-page spread on a [`UiNode::PageFlow`].
    PageFlowToggleDualPage {
        flow_id: String,
    },
    WebEval {
        frame_id: String,
        script: String,
    },
    /// Sends an opaque command to an active [`UiNode::NativeSurface`] instance.
    /// When triggered from a valued control (`Slider`, `Select`), any `{{value}}`
    /// placeholder in `payload` (or `None` payload) is substituted with the control's new value.
    SurfaceCommand {
        surface_id: String,
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        payload: Option<String>,
    },
    /// Opens the OS native Save File dialog and writes `source` to the user-selected destination.
    SaveFile {
        suggested_name: String,
        source: SaveSource,
    },
    ToggleWordWrap,
    ToggleMinimap,
    Toast {
        message: String,
    },
    /// Opens the standalone Plugin Marketplace window, optionally pre-filtered by a search query.
    OpenPluginManager {
        query: Option<String>,
    },
}

/// Source payload written by [`HostEffect::SaveFile`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SaveSource {
    /// Copies an existing file on disk (e.g. extracted archive entry or temp file).
    Path { path: String },
    /// Writes raw bytes from `PluginView::blobs[blob_id]`.
    Blob { blob_id: String },
    /// Writes UTF-8 text directly.
    Text { content: String },
}

/// Generic live-state binding connecting a host UI control (`Slider`, `Select`,
/// `DynamicText`, `Button`) to keys returned by [`UiNode::NativeSurface`] polling.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SurfaceBinding {
    pub surface_id: String,
    /// Key in `SurfaceStateSnapshot.values` providing the primary control value.
    pub value_key: String,
    /// Optional key in `SurfaceStateSnapshot.values` providing a dynamic upper bound (e.g. Slider max).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_key: Option<String>,
    /// Optional key in `SurfaceStateSnapshot.options` providing dynamic `Select` options.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options_key: Option<String>,
    /// Optional key in `SurfaceStateSnapshot.values` providing a snake_case [`IconToken`] name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_key: Option<String>,
}

/// Lightweight option entry used by [`UiNode::Select`], [`HeaderItem::Select`], and
/// dynamic [`SurfaceStateSnapshot::options`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelectOption {
    pub value: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<IconToken>,
}

impl SelectOption {
    pub fn new(value: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
            icon: None,
        }
    }
}

/// Generic JSON-serializable state snapshot polled from a live [`UiNode::NativeSurface`].
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SurfaceStateSnapshot {
    #[serde(default)]
    pub values: HashMap<String, serde_json::Value>,
    #[serde(default)]
    pub options: HashMap<String, Vec<SelectOption>>,
}

/// Universal event target attached to any interactive widget, header item, status pill, or menu entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EventTarget {
    /// Dispatch an interaction event to the active document's own plugin.
    Plugin {
        event_id: String,
        payload: Option<String>,
    },
    /// Dispatch a contributed action to any external capability plugin.
    Contributor {
        plugin_id: String,
        capability: String,
        action_id: String,
        payload: Option<String>,
        /// Optional human-readable busy indicator shown by the host while this action runs.
        #[serde(default)]
        busy_label: Option<String>,
    },
    /// Execute a host UI/OS effect directly.
    Host { effect: HostEffect },
}

fn substitute_event_payload(payload: &Option<String>, value: &str) -> Option<String> {
    match payload {
        Some(template) if template.contains("{{value}}") => {
            Some(template.replace("{{value}}", value))
        }
        Some(existing) => Some(existing.clone()),
        None => Some(value.to_string()),
    }
}

impl EventTarget {
    pub fn plugin(event_id: impl Into<String>) -> Self {
        Self::Plugin {
            event_id: event_id.into(),
            payload: None,
        }
    }

    pub fn plugin_with(event_id: impl Into<String>, payload: impl Into<String>) -> Self {
        Self::Plugin {
            event_id: event_id.into(),
            payload: Some(payload.into()),
        }
    }

    pub fn contributor(
        plugin_id: impl Into<String>,
        capability: impl Into<String>,
        action_id: impl Into<String>,
    ) -> Self {
        Self::Contributor {
            plugin_id: plugin_id.into(),
            capability: capability.into(),
            action_id: action_id.into(),
            payload: None,
            busy_label: None,
        }
    }

    pub fn contributor_with_busy(
        plugin_id: impl Into<String>,
        capability: impl Into<String>,
        action_id: impl Into<String>,
        busy_label: impl Into<String>,
    ) -> Self {
        Self::Contributor {
            plugin_id: plugin_id.into(),
            capability: capability.into(),
            action_id: action_id.into(),
            payload: None,
            busy_label: Some(busy_label.into()),
        }
    }

    pub fn host(effect: HostEffect) -> Self {
        Self::Host { effect }
    }

    /// Returns a copy of this target with a valued control's latest value injected into its
    /// payload (replacing `{{value}}` placeholders or filling an empty payload).
    pub fn with_value(&self, value: &str) -> Self {
        match self {
            Self::Plugin { event_id, payload } => Self::Plugin {
                event_id: event_id.clone(),
                payload: substitute_event_payload(payload, value),
            },
            Self::Contributor {
                plugin_id,
                capability,
                action_id,
                payload,
                busy_label,
            } => Self::Contributor {
                plugin_id: plugin_id.clone(),
                capability: capability.clone(),
                action_id: action_id.clone(),
                payload: substitute_event_payload(payload, value),
                busy_label: busy_label.clone(),
            },
            Self::Host {
                effect:
                    HostEffect::SurfaceCommand {
                        surface_id,
                        command,
                        payload,
                    },
            } => Self::Host {
                effect: HostEffect::SurfaceCommand {
                    surface_id: surface_id.clone(),
                    command: command.clone(),
                    payload: substitute_event_payload(payload, value),
                },
            },
            other => other.clone(),
        }
    }
}

// ── Standardized Chrome Slots (Header / StatusBar / Sidebar / Inspector / ContextMenu) ──────────

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentOption {
    pub value: String,
    pub icon: Option<IconToken>,
    pub label: String,
    pub tooltip: Option<String>,
    pub action: EventTarget,
}

/// Strictly constrained item types plugins may contribute to the standardized Header Bar.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HeaderItem {
    Button {
        id: String,
        icon: Option<IconToken>,
        label: Option<String>,
        tooltip: Option<String>,
        active: bool,
        primary: bool,
        disabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<SurfaceBinding>,
        action: EventTarget,
    },
    Segmented {
        id: String,
        selected: String,
        options: Vec<SegmentOption>,
    },
    Stepper {
        id: String,
        label: String,
        tooltip: Option<String>,
        dec_icon: IconToken,
        inc_icon: IconToken,
        on_dec: EventTarget,
        on_reset: Option<EventTarget>,
        on_inc: EventTarget,
    },
    Badge {
        text: String,
        tone: UiTone,
    },
    /// Compact dropdown selector in the Header Bar (supports static options or live `SurfaceBinding`).
    Select {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<IconToken>,
        selected: String,
        options: Vec<SelectOption>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tooltip: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<SurfaceBinding>,
        on_change: EventTarget,
    },
}

impl HeaderItem {
    /// Creates an icon-only header toolbar button with tooltip, active state, and target action.
    pub fn icon_btn(
        id: impl Into<String>,
        icon: IconToken,
        tooltip: impl Into<String>,
        active: bool,
        action: EventTarget,
    ) -> Self {
        Self::Button {
            id: id.into(),
            icon: Some(icon),
            label: None,
            tooltip: Some(tooltip.into()),
            active,
            primary: false,
            disabled: false,
            binding: None,
            action,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatusAlign {
    #[default]
    Left,
    Right,
}

/// Standardized Status Bar item contributed by the main plugin or any enhancing plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusItem {
    pub id: String,
    pub align: StatusAlign,
    pub icon: Option<IconToken>,
    pub text: String,
    pub tooltip: Option<String>,
    pub tone: UiTone,
    pub action: Option<EventTarget>,
    pub priority: i32,
}

impl StatusItem {
    pub fn left(id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            align: StatusAlign::Left,
            icon: None,
            text: text.into(),
            tooltip: None,
            tone: UiTone::Muted,
            action: None,
            priority: 50,
        }
    }

    pub fn right(id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            align: StatusAlign::Right,
            icon: None,
            text: text.into(),
            tooltip: None,
            tone: UiTone::Muted,
            action: None,
            priority: 50,
        }
    }
}

/// Standardized context menu entry contributed by plugins.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ContextMenuItem {
    Action {
        label: String,
        icon: Option<IconToken>,
        action: EventTarget,
    },
    Separator,
}

/// Standardized collapsible/resizable Left Sidebar contributed by any plugin.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SidebarSlot {
    pub id: String,
    pub title: Option<String>,
    pub default_width: f32,
    pub min_width: f32,
    pub max_width: f32,
    pub default_open: bool,
    pub body: Box<UiNode>,
}

/// Field inside a right-hand Inspector sidebar section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InspectorField {
    KeyValue {
        label: String,
        value: String,
    },
    Copyable {
        label: String,
        value: String,
    },
    BadgeList {
        label: String,
        badges: Vec<(String, UiTone)>,
    },
    Link {
        label: String,
        text: String,
        url: String,
    },
}

impl InspectorField {
    pub fn kv(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self::KeyValue {
            label: label.into(),
            value: value.into(),
        }
    }

    pub fn copyable(label: impl Into<String>, value: impl Into<String>) -> Self {
        Self::Copyable {
            label: label.into(),
            value: value.into(),
        }
    }
}

/// Aggregated section shown in the right-hand Inspector sidebar (`I` key).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectorSection {
    pub id: String,
    pub title: String,
    pub priority: i32,
    pub fields: Vec<InspectorField>,
}

/// Font blob registered transiently into GPUI's text system for the active view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FontAsset {
    pub family: String,
    pub blob_id: String,
}

/// Default clipboard payload copied when pressing `Ctrl+C` without an active text selection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DefaultCopy {
    Text {
        text: String,
        toast: Option<String>,
    },
    BlobImage {
        blob_id: String,
        format: ImageFormatKind,
    },
}

// ── Frozen Generic GPUI Widget Tree (`UiNode`) ──────────────────────────────────────────────────

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TabItem {
    pub id: String,
    pub label: String,
    pub icon: Option<IconToken>,
    pub on_select: Option<EventTarget>,
    pub body: UiNode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListItem {
    pub id: String,
    pub depth: u8,
    pub selected: bool,
    pub searchable_text: String,
    pub on_click: Option<EventTarget>,
    pub content: UiNode,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GridColumn {
    pub id: String,
    pub label: String,
    pub width_weight: f32,
    pub min_width: f32,
    pub max_width: Option<f32>,
    pub align: TableAlignment,
    pub sortable: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GridCell {
    Text { text: String },
    Rich { spans: Vec<InlineSpan> },
    Node { node: Box<UiNode> },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GridRow {
    pub id: String,
    pub depth: u8,
    pub selected: bool,
    pub searchable_text: String,
    pub cells: Vec<GridCell>,
    pub on_click: Option<EventTarget>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MediaSource {
    Blob {
        blob_id: String,
        format: ImageFormatKind,
    },
    FilePath {
        path: String,
    },
    RemoteUrl {
        url: String,
    },
    SvgMarkup {
        xml: String,
    },
}

/// Single rendered page inside a declarative [`UiNode::PageFlow`] document viewport.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageFlowItem {
    pub id: String,
    pub source: MediaSource,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub searchable_text: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "shape", rename_all = "snake_case")]
pub enum VectorShape {
    /// Rectangle in normalized `0.0..=1.0` coordinates (when `normalized = true`) or logical pixels.
    Rect {
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        tone: UiTone,
        opacity: f32,
        normalized: bool,
    },
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stroke_width: f32,
        tone: UiTone,
        opacity: f32,
        normalized: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WebFrameSource {
    Url { url: String },
    LocalFile { path: String },
    Html { html: String },
}

/// Format-blind, declarative GPUI UI primitive tree rendered natively by `glimpse-viewer`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "node", rename_all = "snake_case")]
pub enum UiNode {
    Stack {
        direction: Direction,
        gap: f32,
        padding: f32,
        align: Align,
        justify: Justify,
        surface: SurfaceStyle,
        border: bool,
        rounded: bool,
        fill: bool,
        max_width: Option<f32>,
        children: Vec<UiNode>,
    },
    Scroll {
        id: String,
        #[serde(default)]
        horizontal: bool,
        child: Box<UiNode>,
    },
    Split {
        id: String,
        left_width: f32,
        min_left_width: f32,
        max_left_width: f32,
        left: Box<UiNode>,
        right: Box<UiNode>,
    },
    Tabs {
        id: String,
        active: String,
        tabs: Vec<TabItem>,
    },
    Text {
        text: String,
        size: TextSize,
        weight: TextWeight,
        tone: UiTone,
        monospace: bool,
        font_family: Option<String>,
        selectable: bool,
        truncate: bool,
    },
    RichText {
        spans: Vec<InlineSpan>,
        size: TextSize,
        quote_bar: bool,
        indent_level: u8,
        prefix: Option<String>,
        checked: Option<bool>,
        /// Render spans in the host's monospace code font family (for syntax-highlighted code blocks).
        #[serde(default)]
        monospace: bool,
        /// Optional vertical spacing above this block in logical pixels.
        #[serde(default)]
        margin_top: f32,
        /// Optional vertical spacing below this block in logical pixels.
        #[serde(default)]
        margin_bottom: f32,
        /// Optional relative line-height multiplier (e.g. `1.68` for prose, `1.55` for code).
        #[serde(default)]
        line_height: Option<f32>,
        /// Draw a subtle hairline bottom divider beneath section headings.
        #[serde(default)]
        bottom_divider: bool,
    },
    VirtualText {
        id: String,
        content: String,
        language: Option<String>,
        file_name: String,
        highlighted_lines: Option<Vec<Vec<StyledSpan>>>,
        show_line_numbers: bool,
        allow_word_wrap: bool,
        allow_minimap: bool,
        /// Shared capability queried on demand for visible viewport slices (`Some("text.highlight")`).
        highlight_capability: Option<String>,
    },
    VirtualList {
        id: String,
        items: Vec<ListItem>,
        fixed_item_height: Option<f32>,
        empty_message: Option<String>,
        /// Optional max width (logical px) for centered editorial reading columns (e.g. `Some(780.0)`).
        #[serde(default)]
        max_content_width: Option<f32>,
        /// Optional horizontal page padding inside the scrollable viewport.
        #[serde(default)]
        padding_x: Option<f32>,
        /// Optional vertical page padding inside the scrollable viewport.
        #[serde(default)]
        padding_y: Option<f32>,
        /// Optional vertical gap between consecutive items.
        #[serde(default)]
        item_gap: Option<f32>,
    },
    DataGrid {
        id: String,
        columns: Vec<GridColumn>,
        rows: Vec<GridRow>,
        sort_col: Option<usize>,
        sort_asc: bool,
        striped: bool,
        compact: bool,
        /// Show the sticky column header bar (`true` by default; `false` for Style A tree panels
        /// that render a custom IDE panel header above the grid).
        #[serde(default = "default_true")]
        show_header: bool,
        empty_message: Option<String>,
        on_sort: Option<EventTarget>,
    },
    /// Format-blind editorial rich table with proportional column alignment, strict internal
    /// horizontal scrolling, and an optional hover-revealed full-window expand modal.
    RichTable {
        id: String,
        headers: Vec<Vec<InlineSpan>>,
        rows: Vec<Vec<Vec<InlineSpan>>>,
        #[serde(default)]
        alignments: Vec<TableAlignment>,
        #[serde(default = "default_true")]
        expandable: bool,
    },
    MediaStage {
        id: String,
        source: MediaSource,
        width: Option<u32>,
        height: Option<u32>,
        interactive: bool,
        max_height: Option<f32>,
        caption: Option<String>,
        on_click: Option<EventTarget>,
        #[serde(default)]
        expandable: bool,
    },
    /// Centered continuous paged document viewport (PDF, presentations, multi-page scans) with
    /// native host-side 0ms zoom (Ctrl+Wheel / FitWidth / FitPage / Manual), 2D scrolling, and
    /// bidirectional sidebar thumbnail scroll synchronization.
    PageFlow {
        id: String,
        pages: Vec<PageFlowItem>,
        #[serde(default)]
        default_fit: PageFitMode,
        /// Optional sidebar `VirtualList` ID whose active highlight & scroll offset stay synced
        /// with the currently visible page in this flow.
        #[serde(default)]
        sync_thumb_list_id: Option<String>,
        #[serde(default)]
        empty_message: Option<String>,
    },
    VectorCanvas {
        width: Option<f32>,
        height: f32,
        shapes: Vec<VectorShape>,
    },
    Button {
        id: String,
        label: Option<String>,
        icon: Option<IconToken>,
        tooltip: Option<String>,
        primary: bool,
        active: bool,
        /// Render as a sleek borderless transparent icon/action button (e.g. inside `PanelHeader`).
        #[serde(default)]
        ghost: bool,
        disabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<SurfaceBinding>,
        action: EventTarget,
    },
    /// Live text bound to a [`NativeSurface`](UiNode::NativeSurface) state key without adding
    /// overhead to static [`UiNode::Text`] cells.
    DynamicText {
        fallback: String,
        binding: SurfaceBinding,
        size: TextSize,
        weight: TextWeight,
        tone: UiTone,
        monospace: bool,
        truncate: bool,
    },
    Slider {
        id: String,
        value: f64,
        min: f64,
        max: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        step: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f32>,
        #[serde(default)]
        disabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<SurfaceBinding>,
        on_change: EventTarget,
        /// Optional event dispatched once when the user begins dragging the slider.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_drag_start: Option<Box<EventTarget>>,
        /// Optional event dispatched once with the final value when the drag commits/ends.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_commit: Option<Box<EventTarget>>,
    },
    Select {
        id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        icon: Option<IconToken>,
        selected: String,
        options: Vec<SelectOption>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placeholder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<f32>,
        #[serde(default)]
        disabled: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        binding: Option<SurfaceBinding>,
        on_change: EventTarget,
    },
    Input {
        id: String,
        value: String,
        placeholder: String,
        on_change: Option<EventTarget>,
        on_submit: Option<EventTarget>,
    },
    Badge {
        text: String,
        tone: UiTone,
    },
    Icon {
        icon: IconToken,
        size: f32,
        tone: UiTone,
    },
    Divider,
    EmbeddedPreview {
        slot_id: String,
        target: EmbeddedTarget,
        title_override: Option<String>,
        #[serde(default)]
        on_close: Option<EventTarget>,
    },
    WebFrame {
        id: String,
        source: WebFrameSource,
        checkerboard_bg: bool,
        wait_ipc_ready: bool,
    },
    /// Generic OS child view slot (`WS_CHILD` HWND / child `NSView`) rendered directly by a
    /// plugin exporting the `glimpse_surface_v1` C-ABI. The host stays 100% engine-blind.
    NativeSurface {
        id: String,
        /// Path to the shared library exporting `glimpse_surface_*`. Automatically filled with
        /// the rendering plugin's own entry library path by `glimpse-plugin` when `None`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plugin_path: Option<String>,
        /// Opaque JSON configuration forwarded to `glimpse_surface_create`.
        config_json: String,
        /// When `false` (e.g. headless audio), no visible OS child view is mounted (`parent_handle = 0`).
        #[serde(default = "default_true")]
        visible: bool,
        /// Optional state polling interval in milliseconds (`0` disables polling).
        #[serde(default)]
        poll_ms: u32,
        /// When `true` (e.g. cinema video canvas), uses a solid black backdrop while mounting;
        /// when `false` (default, e.g. document view), uses a neutral window/theme backdrop.
        #[serde(default)]
        dark_backdrop: bool,
        /// Optional lazy fallback event dispatched once with the creation error message when
        /// `glimpse_surface_create` fails, letting plugins rebuild a full fallback `PluginView`
        /// on demand without eagerly serializing heavy fallback data on the happy path.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        on_fail: Option<Box<EventTarget>>,
        /// Declarative fallback UI subtree rendered automatically if `glimpse_surface_create` fails.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        fallback: Option<Box<UiNode>>,
    },
}

impl UiNode {
    pub fn row(gap: f32, children: Vec<UiNode>) -> Self {
        Self::Stack {
            direction: Direction::Row,
            gap,
            padding: 0.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children,
        }
    }

    pub fn col(gap: f32, children: Vec<UiNode>) -> Self {
        Self::Stack {
            direction: Direction::Column,
            gap,
            padding: 0.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children,
        }
    }

    pub fn card(padding: f32, gap: f32, children: Vec<UiNode>) -> Self {
        Self::Stack {
            direction: Direction::Column,
            gap,
            padding,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::Card,
            border: true,
            rounded: true,
            fill: false,
            max_width: None,
            children,
        }
    }

    pub fn rich_para(spans: Vec<InlineSpan>) -> Self {
        Self::RichText {
            spans,
            size: TextSize::Md,
            quote_bar: false,
            indent_level: 0,
            prefix: None,
            checked: None,
            monospace: false,
            margin_top: 0.0,
            margin_bottom: 6.0,
            line_height: Some(1.66),
            bottom_divider: false,
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            size: TextSize::Sm,
            weight: TextWeight::Normal,
            tone: UiTone::Default,
            monospace: false,
            font_family: None,
            selectable: false,
            truncate: false,
        }
    }

    pub fn muted_text(text: impl Into<String>) -> Self {
        Self::Text {
            text: text.into(),
            size: TextSize::Xs,
            weight: TextWeight::Normal,
            tone: UiTone::Muted,
            monospace: false,
            font_family: None,
            selectable: false,
            truncate: true,
        }
    }

    /// Depth-first search across the active UI tree (visiting `Split::right` before `left` and
    /// only the active `Tabs` panel), returning the first non-`None` result.
    pub fn find_map<'a, T>(&'a self, f: &mut impl FnMut(&'a UiNode) -> Option<T>) -> Option<T> {
        if let Some(found) = f(self) {
            return Some(found);
        }
        match self {
            Self::Stack { children, .. } => children.iter().find_map(|c| c.find_map(f)),
            Self::Scroll { child, .. } => child.find_map(f),
            Self::Split { left, right, .. } => right.find_map(f).or_else(|| left.find_map(f)),
            Self::Tabs { active, tabs, .. } => tabs
                .iter()
                .find(|t| &t.id == active)
                .or_else(|| tabs.first())
                .and_then(|t| t.body.find_map(f)),
            Self::NativeSurface {
                fallback: Some(fb), ..
            } => fb.find_map(f),
            _ => None,
        }
    }

    /// Collects the distinct generic widget primitives present in this UI tree so external
    /// `chrome.contribute` plugins can inspect active surfaces without format-specific host hooks.
    pub fn collect_widget_kinds(&self, out: &mut Vec<WidgetKind>) {
        let mut push = |k: WidgetKind| {
            if !out.contains(&k) {
                out.push(k);
            }
        };
        match self {
            Self::VirtualText { .. } => push(WidgetKind::VirtualText),
            Self::MediaStage { .. } => push(WidgetKind::MediaStage),
            Self::PageFlow { .. } => push(WidgetKind::PageFlow),
            Self::DataGrid { .. } => push(WidgetKind::DataGrid),
            Self::VirtualList { items, .. } => {
                push(WidgetKind::VirtualList);
                for it in items {
                    it.content.collect_widget_kinds(out);
                }
            }
            Self::WebFrame { .. } => push(WidgetKind::WebFrame),
            Self::NativeSurface { fallback, .. } => {
                push(WidgetKind::NativeSurface);
                if let Some(fb) = fallback {
                    fb.collect_widget_kinds(out);
                }
            }
            Self::VectorCanvas { .. } => push(WidgetKind::VectorCanvas),
            Self::Stack { children, .. } => {
                for c in children {
                    c.collect_widget_kinds(out);
                }
            }
            Self::Scroll { child, .. } => child.collect_widget_kinds(out),
            Self::Split { left, right, .. } => {
                left.collect_widget_kinds(out);
                right.collect_widget_kinds(out);
            }
            Self::Tabs { active, tabs, .. } => {
                if let Some(tab) = tabs.iter().find(|t| &t.id == active).or(tabs.first()) {
                    tab.body.collect_widget_kinds(out);
                }
            }
            _ => {}
        }
    }

    /// Populates omitted `NativeSurface::plugin_path` fields across this UI tree with
    /// `default_plugin_path` so plugins do not need to compute their own shared-library path.
    pub fn resolve_surface_paths(&mut self, default_plugin_path: &str) {
        match self {
            Self::NativeSurface {
                plugin_path,
                fallback,
                ..
            } => {
                if plugin_path.is_none() {
                    *plugin_path = Some(default_plugin_path.to_string());
                }
                if let Some(fb) = fallback {
                    fb.resolve_surface_paths(default_plugin_path);
                }
            }
            Self::Stack { children, .. } => {
                for child in children {
                    child.resolve_surface_paths(default_plugin_path);
                }
            }
            Self::Scroll { child, .. } => child.resolve_surface_paths(default_plugin_path),
            Self::Split { left, right, .. } => {
                left.resolve_surface_paths(default_plugin_path);
                right.resolve_surface_paths(default_plugin_path);
            }
            Self::Tabs { tabs, .. } => {
                for tab in tabs {
                    tab.body.resolve_surface_paths(default_plugin_path);
                }
            }
            Self::VirtualList { items, .. } => {
                for item in items {
                    item.content.resolve_surface_paths(default_plugin_path);
                }
            }
            Self::DataGrid { rows, .. } => {
                for row in rows {
                    for cell in &mut row.cells {
                        if let GridCell::Node { node } = cell {
                            node.resolve_surface_paths(default_plugin_path);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Finds the primary `VirtualText` node in this UI tree (if any), used generically by host
    /// chrome/search/contributor/GoToLine utilities without knowing any plugin format.
    pub fn find_virtual_text(&self) -> Option<(&str, &str, Option<&str>, &str)> {
        self.find_map(&mut |node| match node {
            Self::VirtualText {
                id,
                content,
                language,
                file_name,
                ..
            } => Some((
                id.as_str(),
                content.as_str(),
                language.as_deref(),
                file_name.as_str(),
            )),
            _ => None,
        })
    }
}

/// Distinct high-level UI primitive kinds present in a rendered [`PluginView`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WidgetKind {
    VirtualText,
    MediaStage,
    PageFlow,
    DataGrid,
    VirtualList,
    WebFrame,
    NativeSurface,
    VectorCanvas,
}

/// Unified, format-blind UI document returned by any Glimpse v2 plugin (`Open` / `Dispatch`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PluginView {
    pub title: String,
    pub subtitle: Option<String>,
    pub plugin_id: String,
    pub title_icon: Option<IconToken>,
    /// Opaque plugin-owned state string echoed back on `Dispatch` events so plugins stay stateless
    /// across worker restarts.
    pub session_state: Option<String>,
    pub header_items: Vec<HeaderItem>,
    pub status_items: Vec<StatusItem>,
    pub context_menu: Vec<ContextMenuItem>,
    pub left_sidebar: Option<SidebarSlot>,
    pub inspector_sections: Vec<InspectorSection>,
    pub font_assets: Vec<FontAsset>,
    pub body: UiNode,
    /// Optional redirect path (e.g. `.lnk` shortcut transparently opening its target).
    pub redirect_path: Option<PathBuf>,
    pub default_copy: Option<DefaultCopy>,
    /// Binary attachments keyed by `blob_id`; detached into zero-copy sidecar frames over C-ABI/IPC.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub blobs: HashMap<String, Vec<u8>>,
    /// Declarative host-governed preference updates scoped strictly to [`Self::plugin_id`]
    /// (`Some(v)` sets a key, `None` deletes it). Validated and persisted by the host into
    /// `plugin_prefs.toml`; plugins never write preferences to disk directly.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub persist_prefs: BTreeMap<String, Option<String>>,
}

impl PluginView {
    pub fn new(plugin_id: impl Into<String>, title: impl Into<String>, body: UiNode) -> Self {
        Self {
            title: title.into(),
            subtitle: None,
            plugin_id: plugin_id.into(),
            title_icon: None,
            session_state: None,
            header_items: Vec::new(),
            status_items: Vec::new(),
            context_menu: Vec::new(),
            left_sidebar: None,
            inspector_sections: Vec::new(),
            font_assets: Vec::new(),
            body,
            redirect_path: None,
            default_copy: None,
            blobs: HashMap::new(),
            persist_prefs: BTreeMap::new(),
        }
    }

    /// Records a declarative preference update for the host to validate and persist into
    /// `plugin_prefs.toml` under this view's `plugin_id` namespace.
    pub fn set_persisted_pref(&mut self, key: impl Into<String>, value: Option<String>) {
        self.persist_prefs.insert(key.into(), value);
    }

    /// Populates omitted `NativeSurface::plugin_path` fields across `body` and `left_sidebar`.
    pub fn resolve_surface_paths(&mut self, default_plugin_path: &str) {
        self.body.resolve_surface_paths(default_plugin_path);
        if let Some(sidebar) = &mut self.left_sidebar {
            sidebar.body.resolve_surface_paths(default_plugin_path);
        }
    }

    /// Detaches all binary attachments from [`Self::blobs`] in deterministic key order for
    /// zero-copy sidecar framing over C-ABI v2 and Worker IPC.
    pub fn detach_blobs(&mut self) -> Vec<(String, Vec<u8>)> {
        if self.blobs.is_empty() {
            return Vec::new();
        }
        let mut pairs: Vec<(String, Vec<u8>)> = self.blobs.drain().collect();
        pairs.sort_by(|a, b| a.0.cmp(&b.0));
        pairs
    }

    /// Reattaches raw binary sidecar attachments into [`Self::blobs`].
    pub fn reattach_blobs(&mut self, blobs: Vec<(String, Vec<u8>)>) {
        self.blobs.clear();
        self.blobs.reserve(blobs.len());
        for (key, bytes) in blobs {
            self.blobs.insert(key, bytes);
        }
    }
}

/// Builds the built-in universal Hex / info fallback [`PluginView`] for unknown binary files or
/// directories when no format plugin is installed.
pub fn build_hex_fallback_view(probe: &FileProbe, cancel: &CancelToken) -> Result<PluginView> {
    let find_plugin_label = crate::Locale::from_config_or_system(&crate::AppConfig::load())
        .strings()
        .fallback_find_plugin
        .to_string();

    if probe.is_dir {
        let mut card_children = vec![
            UiNode::Text {
                text: probe.file_name.clone(),
                size: TextSize::Lg,
                weight: TextWeight::Semibold,
                tone: UiTone::Default,
                monospace: false,
                font_family: None,
                selectable: false,
                truncate: true,
            },
            UiNode::Text {
                text: "Install a folder preview plugin to browse directory trees.".to_string(),
                size: TextSize::Sm,
                weight: TextWeight::Normal,
                tone: UiTone::Muted,
                monospace: false,
                font_family: None,
                selectable: false,
                truncate: false,
            },
            UiNode::Button {
                id: "fallback-find-folder-plugin".to_string(),
                label: Some(find_plugin_label),
                icon: Some(IconToken::Package),
                tooltip: None,
                primary: true,
                active: false,
                ghost: false,
                disabled: false,
                binding: None,
                action: EventTarget::host(HostEffect::OpenPluginManager {
                    query: Some("folder".to_string()),
                }),
            },
        ];
        card_children.push(UiNode::Divider);
        card_children.push(UiNode::Text {
            text: probe.path.to_string_lossy().into_owned(),
            size: TextSize::Xs,
            weight: TextWeight::Normal,
            tone: UiTone::Muted,
            monospace: true,
            font_family: None,
            selectable: true,
            truncate: false,
        });

        let body = UiNode::Stack {
            direction: Direction::Column,
            gap: 0.0,
            padding: 24.0,
            align: Align::Center,
            justify: Justify::Center,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: true,
            max_width: None,
            children: vec![UiNode::Stack {
                direction: Direction::Column,
                gap: 10.0,
                padding: 20.0,
                align: Align::Stretch,
                justify: Justify::Start,
                surface: SurfaceStyle::Card,
                border: true,
                rounded: true,
                fill: false,
                max_width: Some(500.0),
                children: card_children,
            }],
        };

        let mut view = PluginView::new("builtin.hex_fallback", probe.file_name.clone(), body);
        view.subtitle = Some("Folder".to_string());
        view.title_icon = Some(IconToken::Folder);
        return Ok(view);
    }

    let mut file = File::open(&probe.path)?;
    let mut buf = vec![0u8; MAX_HEX_PREVIEW_BYTES.min(probe.file_size as usize)];
    let n = file.read(&mut buf)?;
    buf.truncate(n);

    let mut content = String::with_capacity((n / 16 + 1) * 78);
    for (row_idx, chunk) in buf.chunks(16).enumerate() {
        if cancel.is_cancelled() {
            anyhow::bail!("hex preview cancelled");
        }
        let offset = row_idx * 16;
        let mut hex_col = String::with_capacity(48);
        let mut ascii_col = String::with_capacity(16);
        for (i, byte) in chunk.iter().enumerate() {
            if i == 8 {
                hex_col.push(' ');
            }
            use std::fmt::Write as _;
            let _ = write!(&mut hex_col, "{byte:02X} ");
            ascii_col.push(if byte.is_ascii_graphic() || *byte == b' ' {
                *byte as char
            } else {
                '.'
            });
        }
        if !content.is_empty() {
            content.push('\n');
        }
        use std::fmt::Write as _;
        let _ = write!(&mut content, "{offset:08X}  {hex_col:<49}  |{ascii_col}|");
    }

    let body = UiNode::VirtualText {
        id: "hex-dump".to_string(),
        content: content.clone(),
        language: None,
        file_name: probe.file_name.clone(),
        highlighted_lines: None,
        show_line_numbers: false,
        allow_word_wrap: false,
        allow_minimap: false,
        highlight_capability: None,
    };

    let mut view = PluginView::new("builtin.hex_fallback", probe.file_name.clone(), body);
    view.subtitle = Some(format!(
        "{} · {}",
        probe.mime.as_deref().unwrap_or("Binary / Unknown"),
        format_bytes(probe.file_size)
    ));
    let query_ext = probe
        .extension
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .map(str::to_string);
    let btn_label = match &query_ext {
        Some(ext) => format!("{find_plugin_label} (.{ext})"),
        None => find_plugin_label,
    };
    view.header_items.push(HeaderItem::Button {
        id: "fallback-find-plugin".to_string(),
        icon: Some(IconToken::Package),
        label: Some(btn_label),
        tooltip: None,
        active: false,
        primary: true,
        disabled: false,
        binding: None,
        action: EventTarget::host(HostEffect::OpenPluginManager { query: query_ext }),
    });
    view.status_items.push(StatusItem::left(
        "hex-summary",
        format!(
            "Hex · {} / {}",
            format_bytes(n as u64),
            format_bytes(probe.file_size)
        ),
    ));
    view.default_copy = Some(DefaultCopy::Text {
        text: content,
        toast: None,
    });
    Ok(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_binary_and_directory_to_hex_fallback_views() {
        let dir = std::env::temp_dir().join(format!("glimpse-hex-fb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bin_path = dir.join("blob.bin");
        std::fs::write(&bin_path, [0x00u8, 0xFF, 0x10, 0x41, 0x42, 0x43]).unwrap();

        let bin_probe = FileProbe::from_path(&bin_path).unwrap();
        let bin_view = build_hex_fallback_view(&bin_probe, &CancelToken::new()).unwrap();
        assert_eq!(bin_view.plugin_id, "builtin.hex_fallback");
        assert!(matches!(bin_view.body, UiNode::VirtualText { .. }));

        let dir_probe = FileProbe::from_path(&dir).unwrap();
        let dir_view = build_hex_fallback_view(&dir_probe, &CancelToken::new()).unwrap();
        assert_eq!(dir_view.plugin_id, "builtin.hex_fallback");
        assert!(matches!(dir_view.body, UiNode::Stack { .. }));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detaches_and_reattaches_blobs_cleanly() {
        let mut view = PluginView::new("test.plugin", "demo.png", UiNode::text("ok"));
        view.blobs.insert("b2".into(), vec![4, 5, 6]);
        view.blobs.insert("b1".into(), vec![1, 2, 3]);

        let detached = view.detach_blobs();
        assert!(view.blobs.is_empty());
        assert_eq!(detached.len(), 2);
        assert_eq!(detached[0].0, "b1");
        assert_eq!(detached[1].0, "b2");

        view.reattach_blobs(detached);
        assert_eq!(view.blobs.get("b1").unwrap(), &vec![1, 2, 3]);
        assert_eq!(view.blobs.get("b2").unwrap(), &vec![4, 5, 6]);
    }

    #[test]
    fn resolves_icon_names_and_event_value_substitution() {
        assert_eq!(IconToken::from_name("play"), Some(IconToken::Play));
        assert_eq!(IconToken::from_name("pause"), Some(IconToken::Pause));
        assert_eq!(
            IconToken::from_name("volume_muted"),
            Some(IconToken::VolumeMuted)
        );
        assert_eq!(IconToken::from_name("nonexistent"), None);

        let cmd = EventTarget::host(HostEffect::SurfaceCommand {
            surface_id: "s1".into(),
            command: "seek".into(),
            payload: Some("pos={{value}}".into()),
        });
        assert_eq!(
            cmd.with_value("42.5"),
            EventTarget::host(HostEffect::SurfaceCommand {
                surface_id: "s1".into(),
                command: "seek".into(),
                payload: Some("pos=42.5".into()),
            })
        );

        let empty_cmd = EventTarget::host(HostEffect::SurfaceCommand {
            surface_id: "s1".into(),
            command: "set_volume".into(),
            payload: None,
        });
        assert_eq!(
            empty_cmd.with_value("80"),
            EventTarget::host(HostEffect::SurfaceCommand {
                surface_id: "s1".into(),
                command: "set_volume".into(),
                payload: Some("80".into()),
            })
        );
    }

    #[test]
    fn resolves_native_surface_paths_and_roundtrips_snapshot() {
        let mut view = PluginView::new(
            "dev.glimpse.media",
            "clip.mp4",
            UiNode::NativeSurface {
                id: "player".into(),
                plugin_path: None,
                config_json: r#"{"path":"clip.mp4"}"#.into(),
                visible: true,
                poll_ms: 100,
                dark_backdrop: true,
                on_fail: Some(Box::new(EventTarget::plugin("fallback_rust"))),
                fallback: Some(Box::new(UiNode::WebFrame {
                    id: "fb".into(),
                    source: WebFrameSource::Html {
                        html: "<video/>".into(),
                    },
                    checkerboard_bg: false,
                    wait_ipc_ready: false,
                })),
            },
        );
        view.resolve_surface_paths("/plugins/media/lib.so");
        match &view.body {
            UiNode::NativeSurface {
                plugin_path,
                dark_backdrop,
                on_fail,
                ..
            } => {
                assert_eq!(plugin_path.as_deref(), Some("/plugins/media/lib.so"));
                assert!(*dark_backdrop);
                assert_eq!(
                    on_fail.as_deref(),
                    Some(&EventTarget::plugin("fallback_rust"))
                );
            }
            other => panic!("unexpected node: {other:?}"),
        }

        let mut kinds = Vec::new();
        view.body.collect_widget_kinds(&mut kinds);
        assert!(kinds.contains(&WidgetKind::NativeSurface));
        assert!(kinds.contains(&WidgetKind::WebFrame));

        let slider = UiNode::Slider {
            id: "seek".into(),
            value: 0.0,
            min: 0.0,
            max: 100.0,
            step: None,
            width: None,
            disabled: false,
            binding: None,
            on_change: EventTarget::host(HostEffect::SurfaceCommand {
                surface_id: "media".into(),
                command: "scrub".into(),
                payload: None,
            }),
            on_drag_start: Some(Box::new(EventTarget::host(HostEffect::SurfaceCommand {
                surface_id: "media".into(),
                command: "scrub_start".into(),
                payload: None,
            }))),
            on_commit: Some(Box::new(EventTarget::host(HostEffect::SurfaceCommand {
                surface_id: "media".into(),
                command: "scrub_end".into(),
                payload: None,
            }))),
        };
        let slider_json = serde_json::to_string(&slider).unwrap();
        let slider_back: UiNode = serde_json::from_str(&slider_json).unwrap();
        match slider_back {
            UiNode::Slider {
                on_drag_start,
                on_commit,
                ..
            } => {
                assert!(on_drag_start.is_some());
                assert!(on_commit.is_some());
            }
            other => panic!("unexpected slider node: {other:?}"),
        }

        let mut snap = SurfaceStateSnapshot::default();
        snap.values
            .insert("position".into(), serde_json::json!(12.5));
        snap.options.insert(
            "audio_tracks".into(),
            vec![SelectOption::new("1", "English")],
        );
        let raw = serde_json::to_string(&snap).unwrap();
        let back: SurfaceStateSnapshot = serde_json::from_str(&raw).unwrap();
        assert_eq!(back, snap);
    }

    #[test]
    fn roundtrips_rich_table_and_persist_prefs() {
        let table = UiNode::RichTable {
            id: "tbl-1".into(),
            headers: vec![vec![InlineSpan::Bold { text: "Col".into() }]],
            rows: vec![vec![vec![InlineSpan::Plain { text: "Val".into() }]]],
            alignments: vec![TableAlignment::Center],
            expandable: true,
        };
        let mut view = PluginView::new("dev.glimpse.html", "demo.html", table);
        view.set_persisted_pref("mode", Some("webview".into()));

        let json = serde_json::to_string(&view).unwrap();
        let back: PluginView = serde_json::from_str(&json).unwrap();
        assert_eq!(
            back.persist_prefs.get("mode").and_then(|v| v.as_deref()),
            Some("webview")
        );
        match back.body {
            UiNode::RichTable {
                id,
                headers,
                rows,
                alignments,
                expandable,
            } => {
                assert_eq!(id, "tbl-1");
                assert_eq!(headers.len(), 1);
                assert_eq!(rows.len(), 1);
                assert_eq!(alignments, vec![TableAlignment::Center]);
                assert!(expandable);
            }
            other => panic!("expected RichTable, got {other:?}"),
        }
    }
}
