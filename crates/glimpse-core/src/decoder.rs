use std::sync::Arc;

use anyhow::Result;

use crate::{CancelToken, FileProbe, PluginView, UiNode};

/// Priority tiers for built-in core fallbacks and external plugins.
pub mod priority {
    pub const SPECIALIZED: i32 = 100;
    pub const PLUGIN_DEFAULT: i32 = 60;
    pub const STANDARD: i32 = 50;
    pub const TEXT: i32 = 20;
    pub const FOLDER: i32 = 10;
    pub const FALLBACK: i32 = 0;
}

/// Core fallback decoder contract implemented ONLY by the two built-in microkernel fallbacks
/// (`.glimpseplugin` package installer preview and unknown-file Hex inspection).
pub trait Decoder: Send + Sync {
    fn id(&self) -> &'static str;
    fn priority(&self) -> i32;
    fn can_handle(&self, probe: &FileProbe) -> bool;
    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PluginView>;
}

/// Priority-ordered registry of core fallback decoders.
#[derive(Default)]
pub struct DecoderRegistry {
    decoders: Vec<Arc<dyn Decoder>>,
}

impl DecoderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register<D: Decoder + 'static>(&mut self, decoder: D) {
        self.decoders.push(Arc::new(decoder));
        self.decoders
            .sort_by_key(|decoder| std::cmp::Reverse(decoder.priority()));
    }

    pub fn match_decoder(&self, probe: &FileProbe) -> Option<Arc<dyn Decoder>> {
        self.decoders
            .iter()
            .find(|decoder| decoder.can_handle(probe))
            .cloned()
    }

    pub fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PluginView> {
        if let Some(decoder) = self.match_decoder(probe) {
            return decoder.decode(probe, cancel);
        }
        Ok(PluginView::new(
            "none",
            probe.file_name.clone(),
            UiNode::muted_text("No matching plugin or fallback registered"),
        ))
    }

    pub fn len(&self) -> usize {
        self.decoders.len()
    }

    pub fn is_empty(&self) -> bool {
        self.decoders.is_empty()
    }
}
