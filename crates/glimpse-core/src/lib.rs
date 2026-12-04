pub mod cache;
pub mod cancel;
pub mod config;
pub mod decoder;
pub mod document;
pub mod error_report;
pub mod i18n;
pub mod plugin;
pub mod probe;
pub mod util;

pub use cache::{CacheKey, PreviewCache};
pub use cancel::{CancelToken, RequestId, RequestIdGenerator};
pub use config::AppConfig;
pub use decoder::{Decoder, DecoderRegistry, priority};
pub use document::{
    ActionPlacement, ArchiveEntry, DirectoryEntry, ImageFormatKind, InlineSpan,
    MAX_HEX_PREVIEW_BYTES, MarkdownBlock, PdfOutlineItem, PdfPagePreview, PreviewAction,
    PreviewBody, PreviewDocument, PropertyItem, StyledSpan, TableAlignment, TableSheet,
    build_hex_preview_document, format_bytes, spans_plain_text,
};
pub use error_report::{
    CORE_REPO_URL, ErrorSource, IssueTarget, OFFICIAL_PLUGIN_ID_PREFIX, OFFICIAL_PLUGIN_REPO_URL,
    PreviewErrorInfo, normalize_http_url, percent_encode,
};
pub use i18n::{Locale, Strings};
pub use plugin::{ManifestError, PluginKind, PluginManifest, PluginPermission, PluginRuntime};
pub use probe::{FileProbe, PROBE_HEADER_LEN, ProbeError};
pub use util::{
    absolutize_path, configure_no_window, default_plugins_dir, extract_html_attr,
    is_likely_minified, looks_like_mermaid, normalize_language_tokens, parse_svg_dimensions,
    parse_svg_viewbox, portable_root_dir, resolve_local_asset_path, resolve_sibling_binary,
    svg_requires_browser_renderer,
};
