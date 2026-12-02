pub mod fallback;
pub mod folder;
pub mod text;

use glimpse_core::{AppConfig, DecoderRegistry};

pub use fallback::HexFallbackDecoder;
pub use folder::FolderDecoder;
pub use text::TextDecoder;

/// Builds the default registry of built-in Glimpse decoders.
pub fn default_registry(config: &AppConfig) -> DecoderRegistry {
    let mut registry = DecoderRegistry::new();
    registry.register(TextDecoder::new(config.max_text_preview_bytes));
    registry.register(FolderDecoder);
    registry.register(HexFallbackDecoder);
    registry
}

#[cfg(test)]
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
}
