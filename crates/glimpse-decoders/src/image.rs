use std::{fs, io::Cursor};

use anyhow::{Result, bail};
use glimpse_core::{
    CancelToken, Decoder, FileProbe, ImageFormatKind, PreviewAction, PreviewBody, PreviewDocument,
    PropertyItem, format_bytes,
};

/// Upper bound for loading an image payload into memory for preview (64 MiB).
const MAX_IMAGE_BYTES: u64 = 64 * 1024 * 1024;

pub struct ImageDecoder;

impl ImageDecoder {
    fn detect_format(probe: &FileProbe) -> Option<ImageFormatKind> {
        if let Some(mime) = probe.mime.as_deref() {
            match mime {
                "image/png" => return Some(ImageFormatKind::Png),
                "image/jpeg" => return Some(ImageFormatKind::Jpeg),
                "image/webp" => return Some(ImageFormatKind::Webp),
                "image/gif" => return Some(ImageFormatKind::Gif),
                "image/bmp" => return Some(ImageFormatKind::Bmp),
                "image/tiff" => return Some(ImageFormatKind::Tiff),
                "image/x-icon" | "image/vnd.microsoft.icon" => return Some(ImageFormatKind::Ico),
                "image/svg+xml" => return Some(ImageFormatKind::Svg),
                _ => {}
            }
        }

        match probe.extension.as_deref()? {
            "png" => Some(ImageFormatKind::Png),
            "jpg" | "jpeg" | "jpe" => Some(ImageFormatKind::Jpeg),
            "webp" => Some(ImageFormatKind::Webp),
            "gif" => Some(ImageFormatKind::Gif),
            "svg" => Some(ImageFormatKind::Svg),
            "bmp" => Some(ImageFormatKind::Bmp),
            "tif" | "tiff" => Some(ImageFormatKind::Tiff),
            "ico" => Some(ImageFormatKind::Ico),
            "pbm" | "pgm" | "ppm" | "pnm" => Some(ImageFormatKind::Pnm),
            _ => None,
        }
    }

    fn read_dimensions(format: ImageFormatKind, bytes: &[u8]) -> (Option<u32>, Option<u32>) {
        if format == ImageFormatKind::Svg {
            return parse_svg_dimensions(bytes);
        }
        let img_fmt = match format {
            ImageFormatKind::Png => image::ImageFormat::Png,
            ImageFormatKind::Jpeg => image::ImageFormat::Jpeg,
            ImageFormatKind::Webp => image::ImageFormat::WebP,
            ImageFormatKind::Gif => image::ImageFormat::Gif,
            ImageFormatKind::Bmp => image::ImageFormat::Bmp,
            ImageFormatKind::Tiff => image::ImageFormat::Tiff,
            ImageFormatKind::Ico => image::ImageFormat::Ico,
            ImageFormatKind::Pnm => image::ImageFormat::Pnm,
            ImageFormatKind::Svg => return (None, None),
        };
        match image::ImageReader::with_format(Cursor::new(bytes), img_fmt).into_dimensions() {
            Ok((w, h)) => (Some(w), Some(h)),
            Err(_) => (None, None),
        }
    }
}

impl Decoder for ImageDecoder {
    fn id(&self) -> &'static str {
        "builtin.image"
    }

    fn priority(&self) -> i32 {
        60
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        !probe.is_dir && Self::detect_format(probe).is_some()
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        if cancel.is_cancelled() {
            bail!("image decode cancelled");
        }
        let format = Self::detect_format(probe)
            .ok_or_else(|| anyhow::anyhow!("unsupported image format"))?;

        if probe.file_size > MAX_IMAGE_BYTES {
            return Ok(PreviewDocument {
                title: probe.file_name.clone(),
                subtitle: Some(format!(
                    "{} · {} (too large for instant preview)",
                    format.label(),
                    format_bytes(probe.file_size)
                )),
                decoder_id: self.id().to_string(),
                body: PreviewBody::Unsupported {
                    reason: format!(
                        "Image exceeds {} preview limit ({})",
                        format_bytes(MAX_IMAGE_BYTES),
                        format_bytes(probe.file_size)
                    ),
                },
                properties: vec![
                    PropertyItem::new("Format", format.label()),
                    PropertyItem::new("Size", format_bytes(probe.file_size)),
                ],
                actions: Vec::new(),
            });
        }

        let encoded_bytes = fs::read(&probe.path)?;
        if cancel.is_cancelled() {
            bail!("image decode cancelled");
        }

        let (width, height) = Self::read_dimensions(format, &encoded_bytes);
        let dim_label = match (width, height) {
            (Some(w), Some(h)) => format!("{w} × {h}"),
            _ => "Vector / Unknown".to_string(),
        };

        let subtitle = Some(format!(
            "{} · {} · {}",
            format.label(),
            dim_label,
            format_bytes(probe.file_size)
        ));

        let properties = vec![
            PropertyItem::new("Format", format.label()),
            PropertyItem::new("Dimensions", dim_label),
            PropertyItem::new("Size", format_bytes(probe.file_size)),
            PropertyItem::new(
                "MIME",
                probe
                    .mime
                    .clone()
                    .unwrap_or_else(|| format!("image/{}", format.label().to_ascii_lowercase())),
            ),
        ];

        Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle,
            decoder_id: self.id().to_string(),
            body: PreviewBody::Image {
                width,
                height,
                format,
                encoded_bytes,
                source_note: None,
            },
            properties,
            actions: vec![
                PreviewAction {
                    id: "copy_image".to_string(),
                    label: "Copy Image".to_string(),
                    shortcut_hint: Some("Ctrl+C".to_string()),
                },
                PreviewAction {
                    id: "zoom_reset".to_string(),
                    label: "Fit".to_string(),
                    shortcut_hint: Some("0".to_string()),
                },
            ],
        })
    }
}

/// Lightweight SVG viewBox / width / height extractor without pulling in a full XML DOM.
fn parse_svg_dimensions(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    let head_len = bytes.len().min(4096);
    let Ok(head) = std::str::from_utf8(&bytes[..head_len]) else {
        return (None, None);
    };
    if let Some(vb_pos) = head.find("viewBox=") {
        let rest = &head[vb_pos + 8..];
        let quote = rest.chars().next();
        if let Some(q @ ('"' | '\'')) = quote
            && let Some(end) = rest[1..].find(q)
        {
            let parts: Vec<f32> = rest[1..1 + end]
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse::<f32>().ok())
                .collect();
            if parts.len() == 4 && parts[2] > 0.0 && parts[3] > 0.0 {
                return (Some(parts[2].round() as u32), Some(parts[3].round() as u32));
            }
        }
    }
    (None, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};

    #[test]
    fn decodes_png_dimensions_and_payload() {
        let dir = std::env::temp_dir().join(format!("glimpse-img-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tiny.png");

        let img = ImageBuffer::from_pixel(12, 8, Rgba([255u8, 0, 128, 255]));
        img.save(&path).unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let decoder = ImageDecoder;
        assert!(decoder.can_handle(&probe));

        let doc = decoder.decode(&probe, &CancelToken::new()).unwrap();
        match doc.body {
            PreviewBody::Image {
                width,
                height,
                format,
                encoded_bytes,
                ..
            } => {
                assert_eq!(width, Some(12));
                assert_eq!(height, Some(8));
                assert_eq!(format, ImageFormatKind::Png);
                assert!(!encoded_bytes.is_empty());
            }
            other => panic!("expected Image body, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_svg_viewbox_dimensions() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 240 120"><rect/></svg>"#;
        assert_eq!(parse_svg_dimensions(svg), (Some(240), Some(120)));
    }
}
