use anyhow::Result;
use glimpse_core::{
    CancelToken, Decoder, FileProbe, PluginView, build_hex_fallback_view, priority,
};

/// Universal fallback decoder producing a clean hex + ASCII inspection view
/// alongside file metadata.
pub struct HexFallbackDecoder;

impl Decoder for HexFallbackDecoder {
    fn id(&self) -> &'static str {
        "builtin.hex_fallback"
    }

    fn priority(&self) -> i32 {
        priority::FALLBACK
    }

    fn can_handle(&self, _probe: &FileProbe) -> bool {
        true
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PluginView> {
        build_hex_fallback_view(probe, cancel)
    }
}
