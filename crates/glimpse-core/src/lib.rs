pub mod cache;
pub mod cancel;
pub mod config;
pub mod decoder;
pub mod document;
pub mod i18n;
pub mod plugin;
pub mod probe;
pub mod util;

pub use cache::{CacheKey, PreviewCache};
pub use cancel::{CancelToken, RequestId, RequestIdGenerator};
pub use config::AppConfig;
pub use decoder::{Decoder, DecoderRegistry, priority};
pub use document::{
    ActionPlacement, ArchiveEntry, DirectoryEntry, ImageFormatKind, InlineSpan, MarkdownBlock,
    PdfOutlineItem, PdfPagePreview, PreviewAction, PreviewBody, PreviewDocument, PropertyItem,
    StyledSpan, TableSheet, format_bytes, spans_plain_text,
};
pub use i18n::{Locale, Strings};
pub use plugin::{ManifestError, PluginKind, PluginManifest, PluginPermission, PluginRuntime};
pub use probe::{FileProbe, PROBE_HEADER_LEN, ProbeError};
pub use util::{
    absolutize_path, configure_no_window, extract_html_attr, looks_like_mermaid,
    parse_svg_dimensions, resolve_local_asset_path, resolve_sibling_binary,
};
