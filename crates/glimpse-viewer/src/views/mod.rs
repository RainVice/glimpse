pub mod archive_view;
pub mod audio_view;
pub mod folder_view;
pub mod font_view;
pub mod html_view;
pub mod image_view;
pub mod markdown_view;
pub mod pdf_view;
pub mod table_view;
pub mod text_view;

use gpui_kit::{
    assets::IconName,
    component::{ActiveTheme, Icon},
    *,
};

/// Case-insensitive substring matcher used across all views for `Ctrl+F` filtering.
pub fn contains_ci(haystack: &str, query: &str) -> bool {
    if query.is_empty() {
        return false;
    }
    haystack
        .to_ascii_lowercase()
        .contains(&query.to_ascii_lowercase())
}

/// Maps a file or directory name to a consistent Lucide SVG icon and semantic tint.
pub fn file_icon_spec(name: &str, is_dir: bool, is_expanded: bool, cx: &App) -> (IconName, Hsla) {
    if is_dir {
        let icon = if is_expanded {
            IconName::FolderOpen
        } else {
            IconName::Folder
        };
        return (icon, Hsla::from(rgb(0xD97706)));
    }

    let lower = name.to_ascii_lowercase();
    if lower == "dockerfile" || lower.starts_with("dockerfile.") || lower == "makefile" {
        return (IconName::FileCode, Hsla::from(rgb(0x2563EB)));
    }

    let ext = lower.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "rs" | "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "py" | "pyi"
        | "go" | "c" | "h" | "cpp" | "cc" | "cxx" | "hpp" | "hxx" | "cs" | "java" | "kt"
        | "kts" | "gradle" | "swift" | "zig" | "lua" | "rb" | "php" | "sh" | "bash" | "zsh"
        | "ps1" | "bat" | "cmd" | "sql" | "html" | "htm" | "xhtml" | "mhtml" | "mht" | "css"
        | "scss" | "vue" | "svelte" | "xml" | "xaml" | "csproj" | "json" | "jsonc" | "jsonl"
        | "ndjson" | "yaml" | "yml" | "toml" | "ini" | "cfg" | "conf" | "iss" | "env"
        | "properties" | "editorconfig" | "reg" | "lock" | "cmake" | "proto" | "graphql" => {
            (IconName::FileCode, Hsla::from(rgb(0x2563EB)))
        }
        "zip" | "7z" | "rar" | "tar" | "gz" | "tgz" | "bz2" | "tbz2" | "xz" | "txz" | "zst"
        | "tzst" | "zstd" | "glimpseplugin" | "qlplugin" => {
            (IconName::FileArchive, Hsla::from(rgb(0x7C3AED)))
        }
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "svg" | "bmp" | "ico" | "tif" | "tiff"
        | "psd" | "ai" | "sketch" | "fig" | "qoi" | "tga" | "hdr" | "dds" => {
            (IconName::FileImage, Hsla::from(rgb(0x059669)))
        }
        "csv" | "tsv" | "xls" | "xlsx" | "xlsm" | "ods" => {
            (IconName::FileSpreadsheet, Hsla::from(rgb(0x0D9488)))
        }
        "wav" | "flac" | "mp3" | "m4a" | "ogg" | "aac" | "opus" => {
            (IconName::Music, Hsla::from(rgb(0xDB2777)))
        }
        "url" | "lnk" => (IconName::Link, Hsla::from(rgb(0x0284C7))),
        "md" | "markdown" | "mdx" | "txt" | "log" | "pdf" | "rtf" | "doc" | "docx" => {
            (IconName::FileText, Hsla::from(rgb(0x475569)))
        }
        _ => (IconName::File, cx.theme().muted_foreground),
    }
}

/// Renders a crisp 15x15 Lucide SVG icon for a file or folder entry.
pub fn render_file_icon(name: &str, is_dir: bool, is_expanded: bool, cx: &App) -> Icon {
    let (icon_name, color) = file_icon_spec(name, is_dir, is_expanded, cx);
    Icon::new(icon_name)
        .w(px(15.0))
        .h(px(15.0))
        .text_color(color)
        .flex_shrink_0()
}

/// Sniffs GPUI [`ImageFormat`] and natural pixel dimensions `(width, height)` from raw image bytes
/// in pure Rust without pulling the heavy `image` crate into the `glimpse-viewer` microkernel.
pub fn sniff_image_format_and_dims(bytes: &[u8]) -> Option<(ImageFormat, u32, u32)> {
    // PNG
    if bytes.len() >= 24 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
        let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
        return Some((ImageFormat::Png, w.max(1), h.max(1)));
    }
    // GIF
    if bytes.len() >= 10 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        let w = u32::from(u16::from_le_bytes([bytes[6], bytes[7]]));
        let h = u32::from(u16::from_le_bytes([bytes[8], bytes[9]]));
        return Some((ImageFormat::Gif, w.max(1), h.max(1)));
    }
    // WebP (RIFF....WEBP)
    if bytes.len() >= 30 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let chunk = &bytes[12..16];
        if chunk == b"VP8X" {
            let w = 1
                + (u32::from(bytes[24])
                    | (u32::from(bytes[25]) << 8)
                    | (u32::from(bytes[26]) << 16));
            let h = 1
                + (u32::from(bytes[27])
                    | (u32::from(bytes[28]) << 8)
                    | (u32::from(bytes[29]) << 16));
            return Some((ImageFormat::Webp, w, h));
        }
        if chunk == b"VP8 " && bytes.len() >= 30 {
            let w = u32::from(u16::from_le_bytes([bytes[26], bytes[27]]) & 0x3FFF);
            let h = u32::from(u16::from_le_bytes([bytes[28], bytes[29]]) & 0x3FFF);
            return Some((ImageFormat::Webp, w.max(1), h.max(1)));
        }
        if chunk == b"VP8L" && bytes.len() >= 25 {
            let bits = u32::from_le_bytes([bytes[21], bytes[22], bytes[23], bytes[24]]);
            let w = (bits & 0x3FFF) + 1;
            let h = ((bits >> 14) & 0x3FFF) + 1;
            return Some((ImageFormat::Webp, w, h));
        }
        return Some((ImageFormat::Webp, 640, 360));
    }
    // JPEG SOF0..SOF2
    if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
        let mut i = 2usize;
        while i + 4 <= bytes.len() {
            if bytes[i] != 0xFF {
                break;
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
            if i + 2 > bytes.len() {
                break;
            }
            let seg_len = u16::from_be_bytes([bytes[i], bytes[i + 1]]) as usize;
            if seg_len < 2 || i + seg_len > bytes.len() {
                break;
            }
            if matches!(marker, 0xC0..=0xC3) && seg_len >= 7 {
                let h = u32::from(u16::from_be_bytes([bytes[i + 3], bytes[i + 4]]));
                let w = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
                return Some((ImageFormat::Jpeg, w.max(1), h.max(1)));
            }
            i += seg_len;
        }
        return Some((ImageFormat::Jpeg, 640, 400));
    }
    // BMP
    if bytes.len() >= 26 && bytes.starts_with(b"BM") {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]).unsigned_abs();
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
        return Some((ImageFormat::Bmp, w.max(1), h.max(1)));
    }
    // SVG
    let head = std::str::from_utf8(&bytes[..bytes.len().min(2048)]).unwrap_or("");
    let trimmed = head.trim_start();
    if trimmed.contains("<svg") {
        let (w, h) = parse_svg_dims_fast(trimmed).unwrap_or((320, 80));
        return Some((ImageFormat::Svg, w, h));
    }
    None
}

fn parse_svg_dims_fast(head: &str) -> Option<(u32, u32)> {
    if let Some(pos) = head.find("viewBox=") {
        let rest = &head[pos + 8..];
        let q = rest.chars().next()?;
        if (q == '"' || q == '\'')
            && let Some(end) = rest[1..].find(q)
        {
            let nums: Vec<f32> = rest[1..1 + end]
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse::<f32>().ok())
                .collect();
            if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
                return Some((nums[2].round() as u32, nums[3].round() as u32));
            }
        }
    }
    let parse_attr = |name: &str| -> Option<u32> {
        let needle = format!("{name}=");
        let pos = head.find(&needle)?;
        let rest = head[pos + needle.len()..].trim_start();
        let q = rest.chars().next()?;
        if q == '"' || q == '\'' {
            let end = rest[1..].find(q)?;
            let val = rest[1..1 + end].trim().trim_end_matches("px");
            val.parse::<f32>().ok().map(|v| v.round().max(1.0) as u32)
        } else {
            None
        }
    };
    if let (Some(w), Some(h)) = (parse_attr("width"), parse_attr("height")) {
        return Some((w, h));
    }
    None
}
