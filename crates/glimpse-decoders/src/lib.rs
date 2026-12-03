pub mod fallback;
pub mod plugin_package;

use glimpse_core::DecoderRegistry;

pub use fallback::HexFallbackDecoder;
pub use plugin_package::PluginPackageDecoder;

/// Minimal microkernel core registry bundled inside `glimpse-viewer`:
/// contains ONLY `.glimpseplugin` package installation preview and the
/// unknown-file Hex/Info fallback. All format viewers live in the independent
/// `RainVice/glimpse-plugin` repository and run as native/WASM plugins discovered at runtime.
pub fn core_registry() -> DecoderRegistry {
    let mut registry = DecoderRegistry::new();
    registry.register(PluginPackageDecoder);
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
        let registry = core_registry();
        let doc = registry.decode(&probe, &CancelToken::new()).unwrap();
        assert_eq!(doc.decoder_id, "builtin.hex_fallback");
        assert!(matches!(doc.body, PreviewBody::Hex { .. }));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn routes_directory_without_folder_plugin_to_helpful_card() {
        let dir = std::env::temp_dir().join(format!("glimpse-dir-fb-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        let probe = FileProbe::from_path(&dir).unwrap();
        let registry = core_registry();
        let doc = registry.decode(&probe, &CancelToken::new()).unwrap();
        assert_eq!(doc.decoder_id, "builtin.hex_fallback");
        assert!(matches!(doc.body, PreviewBody::PropertyCard { .. }));

        let _ = fs::remove_dir_all(&dir);
    }
}
