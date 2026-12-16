pub mod cache;
pub mod cancel;
pub mod capabilities;
pub mod config;
pub mod error_report;
pub mod hotkeys;
pub mod i18n;
pub mod plugin;
pub mod plugin_prefs;
pub mod probe;
pub mod ui;
pub mod updates;
pub mod util;

pub use cache::{CacheKey, PreviewCache};
pub use cancel::{CancelToken, RequestId, RequestIdGenerator};
pub use capabilities::{
    ChromeContributeRequest, ChromeContributeResponse, ContributorActionRequest,
    ContributorActionResponse, DetectLanguageRequest, DetectLanguageResponse, HighlightRequest,
    HighlightResponse, InspectorExtractRequest, InspectorExtractResponse, RenderContext,
    VirtualTextContext, VirtualTextSnapshot, cap,
};
pub use config::{AppConfig, DEFAULT_IDLE_EXIT_SECS, ThemePreference, UiDensity};
pub use error_report::{
    CORE_REPO_URL, ErrorSource, IssueTarget, PreviewErrorInfo, SystemBlockReason,
    normalize_http_url, percent_encode,
};
pub use hotkeys::{
    HotkeyConfig, HotkeyModifiers, HotkeySlot, HotkeySpec, HotkeyValidationError, MOD_BIT_ALT,
    MOD_BIT_CTRL, MOD_BIT_META, MOD_BIT_SHIFT, normalize_key_name, validate_for_slot,
};
pub use i18n::{Locale, Strings};
pub use plugin::{
    CapabilityDecl, ManifestError, PluginManifest, PluginPermission, PluginRuntime,
    RETIRED_BUILTIN_PLUGIN_IDS, TargetMatchKind, is_retired_builtin_plugin,
};
pub use plugin_prefs::{
    MAX_KEYS_PER_PLUGIN, MAX_PREF_KEY_BYTES, MAX_PREF_PLUGINS, MAX_PREF_VALUE_BYTES,
    PluginPrefsStore,
};
pub use probe::{FileProbe, PROBE_HEADER_LEN, ProbeError};
pub use ui::{
    Align, ContextMenuItem, DefaultCopy, Direction, EmbeddedTarget, EventTarget, FontAsset,
    GridCell, GridColumn, GridRow, HeaderItem, HostEffect, IconToken, ImageFormatKind, InlineSpan,
    InspectorField, InspectorSection, Justify, ListItem, MAX_HEX_PREVIEW_BYTES, MediaSource,
    PageFitMode, PageFlowItem, PluginView, SaveSource, SegmentOption, SelectOption, SidebarSlot,
    StatusAlign, StatusItem, StyledSpan, SurfaceBinding, SurfaceStateSnapshot, SurfaceStyle,
    TabItem, TableAlignment, TextSize, TextWeight, UiNode, UiTone, VectorShape, WebFrameSource,
    WidgetKind, build_hex_fallback_view, spans_plain_text,
};
pub use updates::{
    AppUpdateManifest, CURRENT_APP_VERSION, DEFAULT_APP_RELEASES_API_URL,
    DEFAULT_APP_UPDATE_MANIFEST_URL, DEFAULT_PLUGIN_INDEX_URL, PluginManagerTab,
    PluginRegistryIndex, PluginUpdateInfo, RegistryPluginEntry, ReleaseAsset, compare_semver,
    current_plugin_target_key, is_prerelease,
};
pub use util::{
    absolutize_path, configure_no_window, current_glimpse_exe, default_plugins_dir, format_bytes,
    format_epoch_utc, parse_rust_log_directive, parse_svg_dimensions, parse_svg_viewbox,
    portable_root_dir, resolve_local_asset_path, resolve_rust_log_level,
};
