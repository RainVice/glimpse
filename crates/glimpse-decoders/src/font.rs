use std::fs;

use anyhow::{Context, Result, bail};
use glimpse_core::{
    CancelToken, Decoder, FileProbe, PreviewBody, PreviewDocument, PropertyItem, format_bytes,
};
use ttf_parser::{Face, name_id};

const MAX_FONT_BYTES: u64 = 48 * 1024 * 1024;

/// Pure-Rust TrueType / OpenType / TTC font inspector powered by `ttf-parser`.
pub struct FontDecoder;

impl Decoder for FontDecoder {
    fn id(&self) -> &'static str {
        "builtin.font"
    }

    fn priority(&self) -> i32 {
        86
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        if probe.is_dir {
            return false;
        }
        matches!(
            probe.extension.as_deref(),
            Some("ttf" | "otf" | "ttc" | "otc")
        )
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        if cancel.is_cancelled() {
            bail!("font decode cancelled");
        }
        if probe.file_size > MAX_FONT_BYTES {
            bail!("font file exceeds {} limit", format_bytes(MAX_FONT_BYTES));
        }

        let data = fs::read(&probe.path)
            .with_context(|| format!("failed to read font: {}", probe.path.display()))?;
        let face = Face::parse(&data, 0)
            .map_err(|err| anyhow::anyhow!("failed to parse font face: {err}"))?;

        let family = find_name(&face, name_id::TYPOGRAPHIC_FAMILY)
            .or_else(|| find_name(&face, name_id::FAMILY))
            .unwrap_or_else(|| probe.file_name.clone());
        let subfamily = find_name(&face, name_id::TYPOGRAPHIC_SUBFAMILY)
            .or_else(|| find_name(&face, name_id::SUBFAMILY))
            .unwrap_or_else(|| "Regular".to_string());
        let full_name =
            find_name(&face, name_id::FULL_NAME).unwrap_or_else(|| format!("{family} {subfamily}"));
        let version = find_name(&face, name_id::VERSION);
        let designer = find_name(&face, name_id::DESIGNER);
        let copyright = find_name(&face, name_id::COPYRIGHT_NOTICE);

        let glyph_count = face.number_of_glyphs();
        let weight = face.weight().to_number();
        let is_italic = face.is_italic() || face.is_oblique();
        let is_monospace = face.is_monospaced();
        let has_cjk = face.glyph_index('中').is_some() || face.glyph_index('永').is_some();

        let format_label = match probe.extension.as_deref() {
            Some("otf") => "OpenType Font (OTF)",
            Some("ttc" | "otc") => "Font Collection (TTC)",
            _ => "TrueType Font (TTF)",
        };

        let mut properties = vec![
            PropertyItem::new("Format", format_label),
            PropertyItem::new("Family", family.clone()),
            PropertyItem::new("Style", subfamily.clone()),
            PropertyItem::new("Weight", weight.to_string()),
            PropertyItem::new("Glyphs", glyph_count.to_string()),
            PropertyItem::new(
                "Spacing",
                if is_monospace {
                    "Monospace"
                } else {
                    "Proportional"
                },
            ),
            PropertyItem::new("CJK Support", if has_cjk { "Yes" } else { "Latin / Basic" }),
            PropertyItem::new("Size", format_bytes(probe.file_size)),
        ];
        if let Some(v) = &version {
            properties.push(PropertyItem::new("Version", v.clone()));
        }
        if let Some(d) = designer {
            properties.push(PropertyItem::new("Designer", d));
        }
        if let Some(c) = copyright {
            properties.push(PropertyItem::new("Copyright", c));
        }

        let subtitle = format!(
            "{subfamily} · {glyph_count} glyphs · {}",
            format_bytes(probe.file_size)
        );

        const MAX_EMBED_FONT_BYTES: usize = 24 * 1024 * 1024;
        let font_bytes = if data.len() <= MAX_EMBED_FONT_BYTES {
            Some(data)
        } else {
            None
        };

        Ok(PreviewDocument {
            title: full_name.clone(),
            subtitle: Some(subtitle),
            decoder_id: self.id().to_string(),
            body: PreviewBody::Font {
                family,
                subfamily,
                full_name,
                version,
                glyph_count,
                weight,
                is_italic,
                is_monospace,
                has_cjk,
                font_bytes,
            },
            properties,
            actions: Vec::new(),
        })
    }
}

fn find_name(face: &Face<'_>, id: u16) -> Option<String> {
    face.names()
        .into_iter()
        .filter(|n| n.name_id == id && n.is_unicode())
        .find_map(|n| n.to_string())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}
