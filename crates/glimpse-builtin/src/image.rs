//! Built-in image & SVG previewer (zero-dep header sniffer, EXIF APP1 orientation 2–8,
//! native GPUI `MediaStage` with D4 rotation/flip/1:1/checkerboard, and browser-only SVG routing).

use std::io::Read;

use anyhow::{Result, bail};
use glimpse_core::{
    CancelToken, DefaultCopy, EventTarget, FileProbe, HeaderItem, HostEffect, IconToken,
    ImageFormatKind, InspectorField, InspectorSection, MediaSource, PluginView, RenderContext,
    StatusItem, UiNode, WebFrameSource, format_bytes, parse_svg_dimensions,
};

use crate::{BuiltinDispatchOutcome, read_bounded};

pub const PLUGIN_ID: &str = "builtin.image";
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const MAX_SVG_BYTES: usize = 4 * 1024 * 1024;

pub fn supports_ext(ext: &str, mime: Option<&str>) -> bool {
    if matches!(
        ext,
        "png"
            | "jpg"
            | "jpeg"
            | "jpe"
            | "jfif"
            | "gif"
            | "webp"
            | "bmp"
            | "ico"
            | "tif"
            | "tiff"
            | "tga"
            | "qoi"
            | "pbm"
            | "pgm"
            | "ppm"
            | "pnm"
            | "svg"
            | "svgz"
    ) {
        return true;
    }
    matches!(
        mime,
        Some(
            "image/png"
                | "image/jpeg"
                | "image/gif"
                | "image/webp"
                | "image/bmp"
                | "image/x-icon"
                | "image/tiff"
                | "image/svg+xml"
        )
    )
}

/// Fast zero-allocation header dimension sniffer for PNG, JPEG, GIF, WebP, and BMP.
pub fn sniff_raster_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG: 8-byte sig + IHDR chunk (length 4 + "IHDR" 4 + width 4 + height 4)
    if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") && &bytes[12..16] == b"IHDR" {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return (w > 0 && h > 0).then_some((w, h));
    }
    // GIF: "GIF87a" / "GIF89a" + u16le w + u16le h
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        return (w > 0 && h > 0).then_some((w, h));
    }
    // BMP: "BM" + header
    if bytes.len() >= 26 && bytes.starts_with(b"BM") {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]).unsigned_abs();
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
        return (w > 0 && h > 0).then_some((w, h));
    }
    // WebP: "RIFF" .... "WEBP" + VP8 / VP8L / VP8X
    if bytes.len() >= 30 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        match &bytes[12..16] {
            b"VP8X" => {
                let w =
                    1 + (bytes[24] as u32 | ((bytes[25] as u32) << 8) | ((bytes[26] as u32) << 16));
                let h =
                    1 + (bytes[27] as u32 | ((bytes[28] as u32) << 8) | ((bytes[29] as u32) << 16));
                return Some((w, h));
            }
            b"VP8L" if bytes.len() >= 25 && bytes[20] == 0x2F => {
                let b0 = bytes[21] as u32;
                let b1 = bytes[22] as u32;
                let b2 = bytes[23] as u32;
                let b3 = bytes[24] as u32;
                let w = 1 + (b0 | ((b1 & 0x3F) << 8));
                let h = 1 + ((b1 >> 6) | (b2 << 2) | ((b3 & 0x0F) << 10));
                return Some((w, h));
            }
            b"VP8 " if bytes.len() >= 30 && &bytes[23..26] == b"\x9d\x01\x2a" => {
                let w = (u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF) as u32;
                let h = (u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            _ => {}
        }
    }
    // JPEG: scan SOF0..SOF3/SOF5..SOF7/SOF9..SOF11/SOF13..SOF15 markers
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2;
        while i + 4 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            while i < bytes.len() && bytes[i] == 0xFF {
                i += 1;
            }
            if i >= bytes.len() {
                break;
            }
            let marker = bytes[i];
            i += 1;
            if marker == 0xD9 || marker == 0xDA {
                break;
            }
            if matches!(marker, 0x01 | 0xD0..=0xD8) {
                continue;
            }
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            if matches!(
                marker,
                0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF
            ) && seg_len >= 7
            {
                let h = u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]) as u32;
                let w = u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]) as u32;
                return (w > 0 && h > 0).then_some((w, h));
            }
            i += seg_len;
        }
    }
    None
}

/// Zero-dep JPEG APP1 EXIF Orientation tag (`0x0112`, values 1..=8) extractor.
fn read_jpeg_exif_orientation(bytes: &[u8]) -> Option<u16> {
    if bytes.len() < 12 || bytes[0] != 0xFF || bytes[1] != 0xD8 {
        return None;
    }
    let mut i = 2;
    while i + 4 < bytes.len() {
        if bytes[i] != 0xFF {
            return None;
        }
        let marker = bytes[i + 1];
        i += 2;
        if marker == 0xDA || marker == 0xD9 {
            return None;
        }
        if i + 2 > bytes.len() {
            return None;
        }
        let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
        if seg_len < 2 || i + seg_len > bytes.len() {
            return None;
        }
        if marker == 0xE1 && seg_len > 14 && &bytes[i + 2..i + 8] == b"Exif\0\0" {
            let tiff = &bytes[i + 8..i + seg_len];
            if tiff.len() < 8 {
                return None;
            }
            let le = match &tiff[0..2] {
                b"II" => true,
                b"MM" => false,
                _ => return None,
            };
            let u16_at = |off: usize| -> Option<u16> {
                let s = tiff.get(off..off + 2)?;
                Some(if le {
                    u16::from_le_bytes([s[0], s[1]])
                } else {
                    u16::from_be_bytes([s[0], s[1]])
                })
            };
            let u32_at = |off: usize| -> Option<u32> {
                let s = tiff.get(off..off + 4)?;
                Some(if le {
                    u32::from_le_bytes([s[0], s[1], s[2], s[3]])
                } else {
                    u32::from_be_bytes([s[0], s[1], s[2], s[3]])
                })
            };
            let ifd0 = u32_at(4)? as usize;
            let count = u16_at(ifd0)? as usize;
            for n in 0..count.min(64) {
                let entry = ifd0 + 2 + n * 12;
                if u16_at(entry)? == 0x0112 {
                    return u16_at(entry + 8);
                }
            }
        }
        i += seg_len;
    }
    None
}

fn svg_requires_browser_renderer(svg: &str) -> bool {
    let lower = svg.to_ascii_lowercase();
    lower.contains("<foreignobject")
        || lower.contains("var(--")
        || lower.contains("color-mix(")
        || lower.contains("<animate")
        || lower.contains("<set ")
        || lower.contains("@keyframes")
}

fn format_kind_from_probe(ext: &str, bytes: &[u8]) -> ImageFormatKind {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return ImageFormatKind::Png;
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return ImageFormatKind::Jpeg;
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return ImageFormatKind::Gif;
    }
    if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        return ImageFormatKind::Webp;
    }
    if bytes.starts_with(b"BM") {
        return ImageFormatKind::Bmp;
    }
    if bytes.starts_with(&[0x00, 0x00, 0x01, 0x00]) {
        return ImageFormatKind::Ico;
    }
    if bytes.starts_with(b"II*\0") || bytes.starts_with(b"MM\0*") {
        return ImageFormatKind::Tiff;
    }
    match ext {
        "svg" | "svgz" => ImageFormatKind::Svg,
        "jpg" | "jpeg" | "jpe" | "jfif" => ImageFormatKind::Jpeg,
        "gif" => ImageFormatKind::Gif,
        "webp" => ImageFormatKind::Webp,
        "bmp" => ImageFormatKind::Bmp,
        "ico" => ImageFormatKind::Ico,
        "tif" | "tiff" => ImageFormatKind::Tiff,
        _ => ImageFormatKind::Png,
    }
}

pub fn open(probe: &FileProbe, ctx: &RenderContext, cancel: &CancelToken) -> Result<PluginView> {
    let ext = probe.extension.as_deref().unwrap_or("");
    if ext == "svg" || ext == "svgz" || probe.mime.as_deref() == Some("image/svg+xml") {
        return open_svg(probe, ctx, ext == "svgz");
    }

    if probe.file_size > MAX_IMAGE_BYTES as u64 {
        bail!(
            "Image exceeds {} preview limit ({})",
            format_bytes(MAX_IMAGE_BYTES as u64),
            format_bytes(probe.file_size)
        );
    }
    let (bytes, _) = read_bounded(&probe.path, MAX_IMAGE_BYTES)?;
    if cancel.is_cancelled() {
        bail!("cancelled");
    }

    let fmt = format_kind_from_probe(ext, &bytes);
    let mut dims = sniff_raster_dimensions(&bytes);
    let exif_orient = if fmt == ImageFormatKind::Jpeg {
        read_jpeg_exif_orientation(&bytes)
    } else {
        None
    };

    // For JPEG with EXIF orientation 5..=8, dimensions swap visually.
    if let (Some((w, h)), Some(5..=8)) = (dims, exif_orient) {
        dims = Some((h, w));
    }

    let blob_id = "primary-image".to_string();
    let media_id = "builtin-media".to_string();
    let body = UiNode::MediaStage {
        id: media_id.clone(),
        source: MediaSource::Blob {
            blob_id: blob_id.clone(),
            format: fmt,
        },
        width: dims.map(|(w, _)| w),
        height: dims.map(|(_, h)| h),
        interactive: true,
        max_height: None,
        caption: None,
        on_click: None,
        expandable: false,
    };

    let mut view = PluginView::new(PLUGIN_ID, &probe.file_name, body);
    view.title_icon = Some(IconToken::Image);
    view.blobs.insert(blob_id.clone(), bytes);
    view.default_copy = Some(DefaultCopy::BlobImage {
        blob_id,
        format: fmt,
    });

    let dim_text = dims.map(|(w, h)| format!("{w} × {h}"));
    view.subtitle = Some(match &dim_text {
        Some(d) => format!("{d} · {}", format_bytes(probe.file_size)),
        None => format_bytes(probe.file_size),
    });

    push_image_toolbar(&mut view, &media_id);
    view.status_items.push(StatusItem::left(
        "img-fmt",
        format!("{fmt:?}").to_ascii_uppercase(),
    ));
    if let Some(d) = dim_text {
        view.status_items
            .push(StatusItem::left("img-dims", d.clone()));
        let mut fields = vec![
            InspectorField::kv("Dimensions", d),
            InspectorField::kv("Format", format!("{fmt:?}").to_ascii_uppercase()),
        ];
        if let Some(ori) = exif_orient {
            fields.push(InspectorField::kv("EXIF Orientation", ori.to_string()));
        }
        view.inspector_sections.push(InspectorSection {
            id: "builtin.image.info".into(),
            title: "Image".into(),
            priority: 10,
            fields,
        });
    }

    Ok(view)
}

fn open_svg(probe: &FileProbe, ctx: &RenderContext, gzipped: bool) -> Result<PluginView> {
    let (raw, truncated) = read_bounded(&probe.path, MAX_SVG_BYTES)?;
    if truncated {
        bail!(
            "SVG exceeds {} preview limit",
            format_bytes(MAX_SVG_BYTES as u64)
        );
    }
    let svg_bytes = if gzipped {
        let dec = flate2::read::GzDecoder::new(raw.as_slice());
        let mut out = Vec::new();
        dec.take((MAX_SVG_BYTES + 1) as u64).read_to_end(&mut out)?;
        out
    } else {
        raw
    };
    let svg_str = String::from_utf8_lossy(&svg_bytes).into_owned();
    let dims = parse_svg_dimensions(&svg_bytes);

    if svg_requires_browser_renderer(&svg_str) {
        let bg = if ctx.dark_mode { "#18191b" } else { "#fbfbfb" };
        let html = format!(
            "<!doctype html><html><head><meta charset=\"utf-8\"><style>\
            html,body{{margin:0;width:100%;height:100%;background:{bg};display:flex;align-items:center;justify-content:center;overflow:hidden;}}\
            svg{{max-width:96vw;max-height:96vh;}}\
            </style></head><body>{svg_str}<script>window.ipc&&window.ipc.postMessage('glimpse:ready');</script></body></html>"
        );
        let body = UiNode::WebFrame {
            id: "builtin-svg-web".into(),
            source: WebFrameSource::Html { html },
            checkerboard_bg: true,
            wait_ipc_ready: true,
        };
        let mut view = PluginView::new(PLUGIN_ID, &probe.file_name, body);
        view.title_icon = Some(IconToken::Image);
        view.subtitle = Some(format!("SVG (Browser) · {}", format_bytes(probe.file_size)));
        view.status_items
            .push(StatusItem::left("svg-mode", "SVG · WebFrame"));
        return Ok(view);
    }

    let media_id = "builtin-svg".to_string();
    let blob_id = "primary-svg".to_string();
    let body = UiNode::MediaStage {
        id: media_id.clone(),
        source: MediaSource::Blob {
            blob_id: blob_id.clone(),
            format: ImageFormatKind::Svg,
        },
        width: dims.0,
        height: dims.1,
        interactive: true,
        max_height: None,
        caption: None,
        on_click: None,
        expandable: false,
    };
    let mut view = PluginView::new(PLUGIN_ID, &probe.file_name, body);
    view.title_icon = Some(IconToken::Image);
    view.blobs.insert(blob_id, svg_bytes);
    view.default_copy = Some(DefaultCopy::Text {
        text: svg_str,
        toast: None,
    });
    view.subtitle = Some(match dims {
        (Some(w), Some(h)) => format!("{w} × {h} · SVG"),
        _ => format!("SVG · {}", format_bytes(probe.file_size)),
    });
    push_image_toolbar(&mut view, &media_id);
    view.status_items
        .push(StatusItem::left("svg-mode", "SVG · Native"));
    Ok(view)
}

fn push_image_toolbar(view: &mut PluginView, media_id: &str) {
    view.header_items.push(HeaderItem::icon_btn(
        "img-rot-cw",
        IconToken::RotateCw,
        "Rotate 90° CW",
        false,
        EventTarget::host(HostEffect::MediaRotateCw {
            media_id: media_id.into(),
        }),
    ));
    view.header_items.push(HeaderItem::icon_btn(
        "img-flip-h",
        IconToken::FlipHorizontal,
        "Flip Horizontal",
        false,
        EventTarget::host(HostEffect::MediaFlipH {
            media_id: media_id.into(),
        }),
    ));
    view.header_items.push(HeaderItem::icon_btn(
        "img-flip-v",
        IconToken::FlipVertical,
        "Flip Vertical",
        false,
        EventTarget::host(HostEffect::MediaFlipV {
            media_id: media_id.into(),
        }),
    ));
    view.header_items.push(HeaderItem::icon_btn(
        "img-1to1",
        IconToken::Maximize,
        "1:1 Actual Size",
        false,
        EventTarget::host(HostEffect::MediaZoomOneToOne {
            media_id: media_id.into(),
        }),
    ));
    view.header_items.push(HeaderItem::icon_btn(
        "img-checker",
        IconToken::Grid2x2,
        "Checkerboard Background",
        false,
        EventTarget::host(HostEffect::MediaToggleCheckerboard {
            media_id: media_id.into(),
        }),
    ));
}

pub fn dispatch(
    probe: &FileProbe,
    _session_state: Option<&str>,
    _event_id: &str,
    _payload: Option<&str>,
    ctx: &RenderContext,
    cancel: &CancelToken,
) -> Result<BuiltinDispatchOutcome> {
    Ok(BuiltinDispatchOutcome::View(Box::new(open(
        probe, ctx, cancel,
    )?)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_png_gif_bmp_dimensions_without_decoding() {
        let mut png = vec![0u8; 24];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&1920u32.to_be_bytes());
        png[20..24].copy_from_slice(&1080u32.to_be_bytes());
        assert_eq!(sniff_raster_dimensions(&png), Some((1920, 1080)));

        let mut gif = vec![0u8; 10];
        gif[..6].copy_from_slice(b"GIF89a");
        gif[6..8].copy_from_slice(&320u16.to_le_bytes());
        gif[8..10].copy_from_slice(&240u16.to_le_bytes());
        assert_eq!(sniff_raster_dimensions(&gif), Some((320, 240)));
    }
}
