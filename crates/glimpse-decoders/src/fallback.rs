use std::fmt::Write as _;

use anyhow::Result;
use glimpse_core::{
    CancelToken, Decoder, FileProbe, PreviewBody, PreviewDocument, PropertyItem, format_bytes,
    priority,
};

const MAX_HEX_PREVIEW_BYTES: usize = 2048;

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

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        if probe.is_dir {
            let properties = vec![
                PropertyItem::new("Type", "Directory"),
                PropertyItem::new("Path", probe.path.to_string_lossy().into_owned()),
            ];
            return Ok(PreviewDocument {
                title: probe.file_name.clone(),
                subtitle: Some("Directory · Folder Viewer plugin not installed".to_string()),
                decoder_id: self.id().to_string(),
                body: PreviewBody::PropertyCard {
                    heading: probe.file_name.clone(),
                    summary: Some(
                        "Install or enable the official Folder Viewer plugin (dev.glimpse.folder) to browse directories as an interactive tree."
                            .to_string(),
                    ),
                },
                properties,
                actions: Vec::new(),
            });
        }

        let slice = &probe.header_bytes[..probe.header_bytes.len().min(MAX_HEX_PREVIEW_BYTES)];
        let mut lines = Vec::with_capacity(slice.len().div_ceil(16));

        for (chunk_idx, chunk) in slice.chunks(16).enumerate() {
            if cancel.is_cancelled() {
                anyhow::bail!("hex decode cancelled");
            }
            let offset = chunk_idx * 16;
            let mut line = String::with_capacity(78);
            let _ = write!(&mut line, "{offset:08X}  ");
            for i in 0..16 {
                if let Some(&b) = chunk.get(i) {
                    let _ = write!(&mut line, "{b:02X} ");
                } else {
                    line.push_str("   ");
                }
                if i == 7 {
                    line.push(' ');
                }
            }
            line.push(' ');
            for &b in chunk {
                if b.is_ascii_graphic() || b == b' ' {
                    line.push(b as char);
                } else {
                    line.push('.');
                }
            }
            lines.push(line);
        }

        let mime_label = probe
            .mime
            .clone()
            .unwrap_or_else(|| "application/octet-stream".to_string());

        let properties = vec![
            PropertyItem::new("MIME", mime_label.clone()),
            PropertyItem::new("Size", format_bytes(probe.file_size)),
            PropertyItem::new("Path", probe.path.to_string_lossy().into_owned()),
        ];

        Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle: Some(format!("{} · {mime_label}", format_bytes(probe.file_size))),
            decoder_id: self.id().to_string(),
            body: PreviewBody::Hex {
                lines,
                inspected_bytes: slice.len(),
                total_bytes: probe.file_size,
            },
            properties,
            actions: Vec::new(),
        })
    }
}
