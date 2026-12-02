use std::{fs, sync::Arc};

use anyhow::{Context, Result, bail};
use glimpse_core::{
    CancelToken, Decoder, FileProbe, PdfPagePreview, PreviewBody, PreviewDocument, PropertyItem,
    format_bytes,
};
use hayro::{
    PixmapSettings, RenderCache, RenderSettings, hayro_interpret::InterpreterSettings,
    hayro_syntax::Pdf, render, vello_cpu::color::palette::css::WHITE,
};
use image::{ColorType, ImageEncoder, codecs::png::PngEncoder};

const MAX_PDF_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RENDERED_PAGES: usize = 10;
const TARGET_MAX_EDGE_PX: f32 = 1360.0;

/// Pure-Rust PDF renderer powered by `hayro` (zero external DLLs / zero C FFI).
pub struct PdfDecoder;

impl Decoder for PdfDecoder {
    fn id(&self) -> &'static str {
        "builtin.pdf"
    }

    fn priority(&self) -> i32 {
        88
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        if probe.is_dir {
            return false;
        }
        if probe.extension.as_deref() == Some("pdf") {
            return true;
        }
        probe.header_bytes.starts_with(b"%PDF-")
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        if cancel.is_cancelled() {
            bail!("PDF decode cancelled");
        }
        if probe.file_size > MAX_PDF_BYTES {
            return Ok(PreviewDocument {
                title: probe.file_name.clone(),
                subtitle: Some(format!("PDF · {}", format_bytes(probe.file_size))),
                decoder_id: self.id().to_string(),
                body: PreviewBody::PropertyCard {
                    heading: probe.file_name.clone(),
                    summary: Some(format!(
                        "PDF exceeds {} instant-preview limit — press Enter to open in your default PDF reader.",
                        format_bytes(MAX_PDF_BYTES)
                    )),
                },
                properties: vec![
                    PropertyItem::new("Format", "PDF Document"),
                    PropertyItem::new("Size", format_bytes(probe.file_size)),
                ],
                actions: Vec::new(),
            });
        }

        let bytes = fs::read(&probe.path)
            .with_context(|| format!("failed to read PDF: {}", probe.path.display()))?;
        let pdf = Pdf::new(Arc::new(bytes))
            .map_err(|err| anyhow::anyhow!("failed to parse PDF: {err:?}"))?;

        let all_pages = pdf.pages();
        let page_count = all_pages.len();
        let render_count = page_count.min(MAX_RENDERED_PAGES);
        let truncated = page_count > render_count;

        let cache = RenderCache::new();
        let interp_settings = InterpreterSettings::default();
        let render_settings = RenderSettings::default();

        let mut pages = Vec::with_capacity(render_count);
        for (idx, page) in all_pages.iter().take(render_count).enumerate() {
            if cancel.is_cancelled() {
                bail!("PDF page rendering cancelled");
            }
            let (raw_w, raw_h) = page.render_dimensions();
            let max_dim = raw_w.max(raw_h).max(1.0);
            let scale = (TARGET_MAX_EDGE_PX / max_dim).clamp(1.0, 2.0);
            let pixmap_settings = PixmapSettings {
                x_scale: scale,
                y_scale: scale,
                bg_color: WHITE,
            };

            let pixmap = render(
                page,
                &cache,
                &interp_settings,
                &render_settings,
                &pixmap_settings,
            );
            let width = u32::from(pixmap.width());
            let height = u32::from(pixmap.height());

            // Since `bg_color` is opaque WHITE, alpha is 255 across the canvas and
            // premultiplied RGBA8 matches straight RGBA8 directly.
            let mut png_bytes = Vec::new();
            let encoder = PngEncoder::new(&mut png_bytes);
            encoder
                .write_image(
                    pixmap.data_as_u8_slice(),
                    width,
                    height,
                    ColorType::Rgba8.into(),
                )
                .context("failed to encode rendered PDF page as PNG")?;

            pages.push(PdfPagePreview {
                page_number: idx + 1,
                width,
                height,
                png_bytes,
            });
        }

        let mut properties = vec![
            PropertyItem::new("Format", "PDF Document"),
            PropertyItem::new("Pages", page_count.to_string()),
            PropertyItem::new("Size", format_bytes(probe.file_size)),
        ];
        if let Some(first) = pages.first() {
            properties.push(PropertyItem::new(
                "Rendered Page Size",
                format!("{} × {} px", first.width, first.height),
            ));
        }

        let subtitle = format!(
            "PDF · {} {} · {}",
            page_count,
            if page_count == 1 { "page" } else { "pages" },
            format_bytes(probe.file_size)
        );

        Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle: Some(subtitle),
            decoder_id: self.id().to_string(),
            body: PreviewBody::Pdf {
                page_count,
                pages,
                truncated,
            },
            properties,
            actions: Vec::new(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal valid 1-page blank PDF document for pure-Rust `hayro` render smoke testing.
    const MINIMAL_PDF: &[u8] = b"%PDF-1.4\n\
1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n\
2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 200 280] >> endobj\n\
xref\n\
0 4\n\
0000000000 65535 f \n\
0000000009 00000 n \n\
0000000058 00000 n \n\
0000000115 00000 n \n\
trailer << /Size 4 /Root 1 0 R >>\n\
startxref\n\
185\n\
%%EOF\n";

    #[test]
    fn rasterizes_pdf_page_to_png_with_hayro() {
        let path = std::env::temp_dir().join(format!("glimpse-test-{}.pdf", std::process::id()));
        fs::write(&path, MINIMAL_PDF).unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let decoder = PdfDecoder;
        assert!(decoder.can_handle(&probe));

        let doc = decoder.decode(&probe, &CancelToken::new()).unwrap();
        assert_eq!(doc.decoder_id, "builtin.pdf");
        match doc.body {
            PreviewBody::Pdf {
                page_count,
                pages,
                truncated,
            } => {
                assert_eq!(page_count, 1);
                assert!(!truncated);
                assert_eq!(pages.len(), 1);
                assert!(pages[0].png_bytes.starts_with(b"\x89PNG"));
                assert!(pages[0].width > 0 && pages[0].height > 0);
            }
            other => panic!("expected Pdf body, got {other:?}"),
        }

        let _ = fs::remove_file(&path);
    }
}
