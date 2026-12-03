use std::{
    collections::{HashMap, HashSet},
    fs,
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use glimpse_core::{
    CancelToken, Decoder, FileProbe, PdfOutlineItem, PdfPagePreview, PreviewBody, PreviewDocument,
    PropertyItem, format_bytes,
};
use hayro::{
    PixmapSettings, RenderCache, RenderSettings,
    hayro_interpret::InterpreterSettings,
    hayro_syntax::{
        Pdf,
        object::{Array, Dict, Name, ObjRef, Object, String as PdfString},
    },
    render,
    vello_cpu::color::palette::css::WHITE,
};
use image::{ColorType, ImageEncoder, codecs::png::PngEncoder};

const MAX_PDF_BYTES: u64 = 64 * 1024 * 1024;
const MAX_RENDERED_PAGES: usize = 32;
const TARGET_MAX_EDGE_PX: f32 = 1240.0;
const MAX_OUTLINE_ITEMS: usize = 300;

/// Pure-Rust PDF renderer powered by `hayro` (zero external DLLs / zero C FFI)
/// with continuous multi-page rendering and `/Outlines` bookmark extraction.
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

        let outlines = extract_pdf_outlines(&pdf);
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
            let scale = (TARGET_MAX_EDGE_PX / max_dim).clamp(1.0, 1.85);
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
        if !outlines.is_empty() {
            properties.push(PropertyItem::new("Bookmarks", outlines.len().to_string()));
        }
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
                outlines,
                truncated,
            },
            properties,
            actions: Vec::new(),
        })
    }
}

/// Pure-Rust PDF `/Outlines` bookmark tree extractor using `hayro-syntax`.
fn extract_pdf_outlines(pdf: &Pdf) -> Vec<PdfOutlineItem> {
    let xref = pdf.xref();
    let Some(root) = xref.get::<Dict<'_>>(xref.root_id()) else {
        return Vec::new();
    };
    let Some(outlines_dict) = root.get::<Dict<'_>>(b"Outlines") else {
        return Vec::new();
    };
    let Some(first_ref) = outlines_dict.get_ref(b"First") else {
        return Vec::new();
    };

    // Build page ObjRef -> 1-based page number index by walking `/Pages` -> `/Kids`.
    let mut page_map: HashMap<ObjRef, usize> = HashMap::new();
    if let Some(pages_ref) = root.get_ref(b"Pages") {
        let mut next_page = 1usize;
        let mut visited_pages = HashSet::new();
        collect_page_refs(
            xref,
            pages_ref,
            &mut next_page,
            &mut page_map,
            &mut visited_pages,
        );
    }

    let mut items = Vec::new();
    let mut visited = HashSet::new();
    walk_outline_siblings(
        xref,
        Some(first_ref),
        0,
        &page_map,
        &mut visited,
        &mut items,
    );
    items
}

fn collect_page_refs(
    xref: &hayro::hayro_syntax::xref::XRef,
    node_ref: ObjRef,
    next_page: &mut usize,
    page_map: &mut HashMap<ObjRef, usize>,
    visited: &mut HashSet<ObjRef>,
) {
    if !visited.insert(node_ref) {
        return;
    }
    let Some(dict) = xref.get::<Dict<'_>>(node_ref.into()) else {
        return;
    };
    let node_type = dict.get::<Name<'_>>(b"Type");
    if node_type.as_deref() == Some(b"Page".as_slice()) {
        page_map.insert(node_ref, *next_page);
        *next_page += 1;
        return;
    }
    if let Some(kids) = dict.get::<Array<'_>>(b"Kids") {
        for raw_kid in kids.raw_iter() {
            if let Some(kid_ref) = raw_kid.as_obj_ref() {
                collect_page_refs(xref, kid_ref, next_page, page_map, visited);
            }
        }
    }
}

fn walk_outline_siblings(
    xref: &hayro::hayro_syntax::xref::XRef,
    mut current: Option<ObjRef>,
    level: u8,
    page_map: &HashMap<ObjRef, usize>,
    visited: &mut HashSet<ObjRef>,
    out: &mut Vec<PdfOutlineItem>,
) {
    while let Some(item_ref) = current {
        if out.len() >= MAX_OUTLINE_ITEMS || !visited.insert(item_ref) {
            break;
        }
        let Some(dict) = xref.get::<Dict<'_>>(item_ref.into()) else {
            break;
        };

        if let Some(title_str) = dict.get::<PdfString<'_>>(b"Title") {
            let title = decode_pdf_text_string(title_str.as_bytes());
            if !title.is_empty() {
                let page_number = resolve_outline_page(&dict, page_map).unwrap_or(1);
                out.push(PdfOutlineItem {
                    title,
                    page_number,
                    level,
                });
            }
        }

        if let Some(child_ref) = dict.get_ref(b"First") {
            walk_outline_siblings(
                xref,
                Some(child_ref),
                level.saturating_add(1),
                page_map,
                visited,
                out,
            );
        }

        current = dict.get_ref(b"Next");
    }
}

fn resolve_outline_page(dict: &Dict<'_>, page_map: &HashMap<ObjRef, usize>) -> Option<usize> {
    if let Some(dest) = dict.get::<Array<'_>>(b"Dest")
        && let Some(page) = dest_array_to_page(&dest, page_map)
    {
        return Some(page);
    }
    if let Some(action) = dict.get::<Dict<'_>>(b"A")
        && let Some(dest) = action.get::<Array<'_>>(b"D")
        && let Some(page) = dest_array_to_page(&dest, page_map)
    {
        return Some(page);
    }
    None
}

fn dest_array_to_page(dest: &Array<'_>, page_map: &HashMap<ObjRef, usize>) -> Option<usize> {
    let first = dest.raw_iter().next()?;
    if let Some(page_ref) = first.as_obj_ref()
        && let Some(&page_num) = page_map.get(&page_ref)
    {
        return Some(page_num);
    }
    if let hayro::hayro_syntax::object::MaybeRef::NotRef(Object::Number(n)) = first {
        let idx = n.as_f32().max(0.0) as usize;
        return Some(idx + 1);
    }
    None
}

fn decode_pdf_text_string(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let units: Vec<u16> = bytes[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_be_bytes(*c))
            .collect();
        return String::from_utf16_lossy(&units).trim().to_string();
    }
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).trim().to_string();
    }
    String::from_utf8_lossy(bytes).trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_valid_pdf() -> Vec<u8> {
        let mut pdf = Vec::new();
        pdf.extend_from_slice(b"%PDF-1.4\n");
        let mut offsets = Vec::new();

        offsets.push(pdf.len());
        pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

        offsets.push(pdf.len());
        pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");

        offsets.push(pdf.len());
        pdf.extend_from_slice(
            b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 120] /Contents 4 0 R >>\nendobj\n",
        );

        let stream = b"0.1 0.4 0.9 rg 20 20 160 80 re f\n";
        offsets.push(pdf.len());
        pdf.extend_from_slice(
            format!("4 0 obj\n<< /Length {} >>\nstream\n", stream.len()).as_bytes(),
        );
        pdf.extend_from_slice(stream);
        pdf.extend_from_slice(b"endstream\nendobj\n");

        let xref_offset = pdf.len();
        pdf.extend_from_slice(format!("xref\n0 {}\n", offsets.len() + 1).as_bytes());
        pdf.extend_from_slice(b"0000000000 65535 f \n");
        for off in offsets {
            pdf.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n")
                .as_bytes(),
        );
        pdf
    }

    #[test]
    fn rasterizes_pdf_page_to_png_with_hayro() {
        let dir = std::env::temp_dir().join(format!("glimpse-pdf-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.pdf");
        fs::write(&path, minimal_valid_pdf()).unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let decoder = PdfDecoder;
        assert!(decoder.can_handle(&probe));

        let doc = decoder.decode(&probe, &CancelToken::new()).unwrap();
        match doc.body {
            PreviewBody::Pdf {
                page_count,
                pages,
                truncated,
                ..
            } => {
                assert_eq!(page_count, 1);
                assert!(!truncated);
                assert_eq!(pages.len(), 1);
                assert!(pages[0].png_bytes.starts_with(b"\x89PNG"));
                assert!(pages[0].width > 100);
            }
            other => panic!("expected Pdf body, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
