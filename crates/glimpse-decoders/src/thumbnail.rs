use std::{fs::File, io::Read};

use anyhow::{Result, bail};
use glimpse_core::{
    CancelToken, Decoder, FileProbe, ImageFormatKind, PreviewBody, PreviewDocument, PropertyItem,
    format_bytes,
};

/// Extracts embedded preview thumbnails from ZIP-based design files
/// (Figma `.fig`, Sketch `.sketch`, XMind `.xmind`, Krita `.kra`) without
/// launching any heavy design software.
pub struct DesignThumbnailDecoder;

const DESIGN_EXTENSIONS: &[(&str, &str, &[&str])] = &[
    ("fig", "Figma Design", &["thumbnail.png", "canvas.png"]),
    (
        "sketch",
        "Sketch Document",
        &["previews/preview.png", "preview.png"],
    ),
    (
        "xmind",
        "XMind Mind Map",
        &["Thumbnails/thumbnail.png", "thumbnail.png"],
    ),
    ("kra", "Krita Document", &["mergedimage.png", "preview.png"]),
];

impl DesignThumbnailDecoder {
    fn spec(probe: &FileProbe) -> Option<(&'static str, &'static [&'static str])> {
        let ext = probe.extension.as_deref()?;
        DESIGN_EXTENSIONS
            .iter()
            .find(|(e, _, _)| *e == ext)
            .map(|(_, label, candidates)| (*label, *candidates))
    }
}

impl Decoder for DesignThumbnailDecoder {
    fn id(&self) -> &'static str {
        "builtin.design_thumbnail"
    }

    fn priority(&self) -> i32 {
        80
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        !probe.is_dir && Self::spec(probe).is_some()
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        if cancel.is_cancelled() {
            bail!("thumbnail decode cancelled");
        }
        let (kind_label, candidates) =
            Self::spec(probe).ok_or_else(|| anyhow::anyhow!("unsupported design file"))?;

        let file = File::open(&probe.path)?;
        let mut archive = zip::ZipArchive::new(file)?;

        let mut extracted: Option<(String, Vec<u8>)> = None;
        for &candidate in candidates {
            if let Ok(mut entry) = archive.by_name(candidate) {
                let mut bytes = Vec::with_capacity(entry.size().min(16 * 1024 * 1024) as usize);
                entry.read_to_end(&mut bytes)?;
                extracted = Some((candidate.to_string(), bytes));
                break;
            }
        }

        let Some((entry_name, encoded_bytes)) = extracted else {
            return Ok(PreviewDocument {
                title: probe.file_name.clone(),
                subtitle: Some(format!("{kind_label} · {}", format_bytes(probe.file_size))),
                decoder_id: self.id().to_string(),
                body: PreviewBody::PropertyCard {
                    heading: kind_label.to_string(),
                    summary: Some("No embedded preview thumbnail found inside package.".into()),
                },
                properties: vec![
                    PropertyItem::new("Format", kind_label),
                    PropertyItem::new("Size", format_bytes(probe.file_size)),
                    PropertyItem::new("Package Entries", archive.len().to_string()),
                ],
                actions: Vec::new(),
            });
        };

        let format = if encoded_bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            ImageFormatKind::Jpeg
        } else {
            ImageFormatKind::Png
        };

        let dims = image::ImageReader::new(std::io::Cursor::new(&encoded_bytes))
            .with_guessed_format()
            .ok()
            .and_then(|r| r.into_dimensions().ok());

        Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle: Some(format!(
                "{kind_label} · Embedded Preview · {}",
                format_bytes(probe.file_size)
            )),
            decoder_id: self.id().to_string(),
            body: PreviewBody::Image {
                width: dims.map(|d| d.0),
                height: dims.map(|d| d.1),
                format,
                encoded_bytes,
                source_note: Some(format!("Extracted from {entry_name}")),
            },
            properties: vec![
                PropertyItem::new("Format", kind_label),
                PropertyItem::new("Thumbnail Source", entry_name),
                PropertyItem::new("File Size", format_bytes(probe.file_size)),
                PropertyItem::new("Package Entries", archive.len().to_string()),
            ],
            actions: Vec::new(),
        })
    }
}
