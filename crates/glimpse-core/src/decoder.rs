use std::sync::Arc;

use anyhow::Result;

use crate::{CancelToken, FileProbe, PreviewDocument};

/// Priority tiers for built-in decoders and external plugins.
pub mod priority {
    pub const SPECIALIZED: i32 = 100;
    pub const PLUGIN_DEFAULT: i32 = 60;
    pub const STANDARD: i32 = 50;
    pub const TEXT: i32 = 20;
    pub const FOLDER: i32 = 10;
    pub const FALLBACK: i32 = 0;
}

/// Core decoding contract implemented by built-in decoders and plugin adapters.
pub trait Decoder: Send + Sync {
    fn id(&self) -> &'static str;
    fn priority(&self) -> i32;
    fn can_handle(&self, probe: &FileProbe) -> bool;
    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument>;
}

/// Priority-ordered registry of decoders.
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

    pub fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        if let Some(decoder) = self.match_decoder(probe) {
            return decoder.decode(probe, cancel);
        }
        Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle: probe.mime.clone(),
            decoder_id: "none".to_string(),
            body: crate::PreviewBody::Unsupported {
                reason: "No matching decoder registered".to_string(),
            },
            properties: Vec::new(),
            actions: Vec::new(),
        })
    }

    pub fn len(&self) -> usize {
        self.decoders.len()
    }

    pub fn is_empty(&self) -> bool {
        self.decoders.is_empty()
    }
}
