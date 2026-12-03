#[cfg(feature = "archive")]
pub mod archive;
#[cfg(feature = "audio")]
pub mod audio;
pub mod fallback;
#[cfg(feature = "folder")]
pub mod folder;
#[cfg(feature = "font")]
pub mod font;
#[cfg(feature = "text")]
pub mod highlight;
#[cfg(feature = "html")]
pub mod html;
#[cfg(feature = "image")]
pub mod image;
#[cfg(feature = "markdown")]
pub mod markdown;
#[cfg(feature = "pdf")]
pub mod pdf;
pub mod plugin_package;
#[cfg(feature = "table")]
pub mod table;
#[cfg(feature = "text")]
pub mod text;
#[cfg(feature = "design")]
pub mod thumbnail;

use glimpse_core::{AppConfig, DecoderRegistry};

#[cfg(feature = "archive")]
pub use archive::{ArchiveDecoder, extract_archive_entry_to_temp};
#[cfg(feature = "audio")]
pub use audio::AudioDecoder;
pub use fallback::HexFallbackDecoder;
#[cfg(feature = "folder")]
pub use folder::FolderDecoder;
#[cfg(feature = "font")]
pub use font::FontDecoder;
#[cfg(feature = "html")]
pub use html::HtmlDecoder;
#[cfg(feature = "image")]
pub use image::{ImageDecoder, decode_rotated_image};
#[cfg(feature = "markdown")]
pub use markdown::MarkdownDecoder;
#[cfg(feature = "pdf")]
pub use pdf::PdfDecoder;
pub use plugin_package::PluginPackageDecoder;
#[cfg(feature = "table")]
pub use table::TableDecoder;
#[cfg(feature = "text")]
pub use text::TextDecoder;
#[cfg(feature = "design")]
pub use thumbnail::DesignThumbnailDecoder;

/// Minimal microkernel core registry bundled inside `glimpse-viewer`:
/// contains ONLY `.glimpseplugin` package installation preview and the
/// unknown-file Hex/Info fallback. All 11 format viewers run as independent
/// native `.dll`/`.dylib` plugins discovered at runtime.
pub fn core_registry() -> DecoderRegistry {
    let mut registry = DecoderRegistry::new();
    registry.register(PluginPackageDecoder);
    registry.register(HexFallbackDecoder);
    registry
}

/// Builds a registry containing all enabled decoders (used for tests and CLI fallback).
pub fn default_registry(config: &AppConfig) -> DecoderRegistry {
    let mut registry = core_registry();
    let _ = config;

    #[cfg(feature = "design")]
    registry.register(DesignThumbnailDecoder);
    #[cfg(feature = "pdf")]
    registry.register(PdfDecoder);
    #[cfg(feature = "font")]
    registry.register(FontDecoder);
    #[cfg(feature = "audio")]
    registry.register(AudioDecoder);
    #[cfg(feature = "image")]
    registry.register(ImageDecoder);
    #[cfg(feature = "html")]
    registry.register(HtmlDecoder);
    #[cfg(feature = "markdown")]
    registry.register(MarkdownDecoder);
    #[cfg(feature = "table")]
    registry.register(TableDecoder);
    #[cfg(feature = "archive")]
    registry.register(ArchiveDecoder);
    #[cfg(feature = "text")]
    registry.register(TextDecoder::new(config.max_text_preview_bytes));
    #[cfg(feature = "folder")]
    registry.register(FolderDecoder);

    registry
}

#[cfg(all(test, feature = "all"))]
mod tests {
    use super::*;
    use glimpse_core::{CancelToken, FileProbe, PreviewBody};
    use std::fs;

    #[test]
    fn routes_binary_file_to_hex_fallback() {
        let dir = std::env::temp_dir().join(format!("glimpse-decoders-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let bin_path = dir.join("blob.bin");
        fs::write(&bin_path, [0x00u8, 0xFF, 0x10, 0x41, 0x42, 0x43]).unwrap();

        let probe = FileProbe::from_path(&bin_path).unwrap();
        let registry = default_registry(&AppConfig::default());
        let doc = registry.decode(&probe, &CancelToken::new()).unwrap();
        assert_eq!(doc.decoder_id, "builtin.hex_fallback");
        assert!(matches!(doc.body, PreviewBody::Hex { .. }));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn routes_directory_to_folder_decoder() {
        let dir = std::env::temp_dir().join(format!("glimpse-folder-{}", std::process::id()));
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("note.txt"), "hi").unwrap();

        let probe = FileProbe::from_path(&dir).unwrap();
        let registry = default_registry(&AppConfig::default());
        let doc = registry.decode(&probe, &CancelToken::new()).unwrap();
        assert_eq!(doc.decoder_id, "builtin.folder");
        match doc.body {
            PreviewBody::Folder {
                file_count,
                dir_count,
                ..
            } => {
                assert_eq!(file_count, 1);
                assert_eq!(dir_count, 1);
            }
            other => panic!("expected Folder body, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn routes_markdown_ahead_of_plain_text() {
        let dir = std::env::temp_dir().join(format!("glimpse-md-route-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let md_path = dir.join("notes.md");
        fs::write(&md_path, "# Title\n\nParagraph text.\n").unwrap();

        let probe = FileProbe::from_path(&md_path).unwrap();
        let registry = default_registry(&AppConfig::default());
        let doc = registry.decode(&probe, &CancelToken::new()).unwrap();
        assert_eq!(doc.decoder_id, "builtin.markdown");
        assert!(matches!(doc.body, PreviewBody::Markdown { .. }));

        let _ = fs::remove_dir_all(&dir);
    }
}
