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

use std::ops::Range;

use gpui_kit::{
    assets::IconName,
    component::{ActiveTheme, Icon, button::ButtonCustomVariant},
    *,
};
use regex::{Regex, RegexBuilder};

/// High-contrast semantic accent palette `(base, fg, tint_bg)` for active toggle buttons,
/// search flags (`Cc`/`W`/`.+`), and active segmented controls across both Light and Dark themes.
///
/// Using a vivid blue accent instead of `theme.primary` guarantees unmistakable visual distinction
/// in Light mode (where `theme.primary` is near-black `#18181B` and fades into pale gray at low alpha).
pub fn active_accent_colors(cx: &App) -> (Hsla, Hsla, Hsla) {
    if cx.theme().is_dark() {
        let base = Hsla::from(rgb(0x60A5FA));
        let fg = Hsla::from(rgb(0xBFDBFE));
        let tint_bg = Hsla::from(rgb(0x3B82F6)).opacity(0.28);
        (base, fg, tint_bg)
    } else {
        let base = Hsla::from(rgb(0x2563EB));
        let fg = Hsla::from(rgb(0x1D4ED8));
        let tint_bg = Hsla::from(rgb(0x2563EB)).opacity(0.18);
        (base, fg, tint_bg)
    }
}

/// High-contrast `ButtonCustomVariant` for active toggle buttons (crisp blue tint fill + clear border + vivid icon/text).
pub fn active_toggle_variant(cx: &App) -> ButtonCustomVariant {
    let (base, fg, _) = active_accent_colors(cx);
    // Note: `gpui-component` renders `color` at 20% fill and 100% border, so passing a strong
    // opaque/near-opaque accent yields a crisp unmistakable active toggle in both themes!
    ButtonCustomVariant::new(cx)
        .color(base.opacity(0.90))
        .foreground(fg)
        .hover(base.opacity(0.28))
        .hover_foreground(fg)
        .active(base.opacity(0.38))
}

/// Toggleable search flags displayed inside the preview search bar (`Cc` / `W` / `.*`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
}

/// Compiled preview search matcher shared across Text/Code, Markdown, HTML, Folder, Archive, and Table views.
#[derive(Debug, Clone, Default)]
pub struct SearchMatcher {
    query: String,
    regex: Option<Regex>,
    error: Option<String>,
}

impl SearchMatcher {
    pub fn compile(query: &str, options: SearchOptions) -> Self {
        if query.is_empty() {
            return Self {
                query: String::new(),
                regex: None,
                error: None,
            };
        }

        let pattern = if options.use_regex {
            if options.whole_word {
                format!(r"\b(?:{query})\b")
            } else {
                query.to_string()
            }
        } else {
            let escaped = regex::escape(query);
            if options.whole_word {
                let prefix = if query.chars().next().is_some_and(is_word_char) {
                    r"\b"
                } else {
                    ""
                };
                let suffix = if query.chars().next_back().is_some_and(is_word_char) {
                    r"\b"
                } else {
                    ""
                };
                format!("{prefix}{escaped}{suffix}")
            } else {
                escaped
            }
        };

        match RegexBuilder::new(&pattern)
            .case_insensitive(!options.case_sensitive)
            .size_limit(2 * 1024 * 1024)
            .build()
        {
            Ok(re) => Self {
                query: query.to_string(),
                regex: Some(re),
                error: None,
            },
            Err(err) => Self {
                query: query.to_string(),
                regex: None,
                error: Some(err.to_string()),
            },
        }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn is_empty(&self) -> bool {
        self.query.is_empty()
    }

    pub fn is_active(&self) -> bool {
        self.regex.is_some()
    }

    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub fn is_match(&self, haystack: &str) -> bool {
        self.regex
            .as_ref()
            .is_some_and(|re| re.find_iter(haystack).any(|m| m.start() < m.end()))
    }

    pub fn find_ranges(&self, haystack: &str) -> Vec<Range<usize>> {
        let Some(re) = &self.regex else {
            return Vec::new();
        };
        re.find_iter(haystack)
            .filter(|m| m.start() < m.end())
            .map(|m| m.start()..m.end())
            .collect()
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

/// Overlays search match background highlights onto existing sorted, non-overlapping
/// syntax or rich-text highlight spans without breaking GPUI `StyledText` run invariants.
pub fn merge_search_highlights(
    base: Vec<(Range<usize>, HighlightStyle)>,
    matches: &[Range<usize>],
    match_bg: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if matches.is_empty() {
        return base;
    }
    if base.is_empty() {
        return matches
            .iter()
            .cloned()
            .map(|r| {
                (
                    r,
                    HighlightStyle {
                        background_color: Some(match_bg),
                        ..Default::default()
                    },
                )
            })
            .collect();
    }

    let mut points = Vec::with_capacity((base.len() + matches.len()) * 2);
    for (r, _) in &base {
        if r.start < r.end {
            points.push(r.start);
            points.push(r.end);
        }
    }
    for m in matches {
        if m.start < m.end {
            points.push(m.start);
            points.push(m.end);
        }
    }
    points.sort_unstable();
    points.dedup();

    let mut out = Vec::with_capacity(points.len());
    let mut bi = 0usize;
    let mut mi = 0usize;

    for pair in points.windows(2) {
        let start = pair[0];
        let end = pair[1];
        if start >= end {
            continue;
        }
        while bi < base.len() && base[bi].0.end <= start {
            bi += 1;
        }
        while mi < matches.len() && matches[mi].end <= start {
            mi += 1;
        }

        let in_base = base
            .get(bi)
            .filter(|(r, _)| r.start <= start && r.end >= end);
        let in_match = matches
            .get(mi)
            .is_some_and(|m| m.start <= start && m.end >= end);

        match (in_base, in_match) {
            (Some((_, style)), true) => {
                let mut merged = *style;
                merged.background_color = Some(match_bg);
                out.push((start..end, merged));
            }
            (Some((_, style)), false) => {
                out.push((start..end, *style));
            }
            (None, true) => {
                out.push((
                    start..end,
                    HighlightStyle {
                        background_color: Some(match_bg),
                        ..Default::default()
                    },
                ));
            }
            (None, false) => {}
        }
    }
    out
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

#[cfg(test)]
mod tests {
    use super::{SearchMatcher, SearchOptions, merge_search_highlights};
    use gpui_kit::{HighlightStyle, Hsla, rgb};

    #[test]
    fn search_matcher_supports_case_whole_word_spaces_cjk_and_regex() {
        // Default: case-insensitive literal substring (including spaces and CJK)
        let m = SearchMatcher::compile("hello world", SearchOptions::default());
        assert!(m.is_active());
        assert!(m.is_match("Say HELLO WORLD!"));
        assert_eq!(m.find_ranges("Say HELLO WORLD!"), vec![4..15]);

        let cjk = SearchMatcher::compile("搜索 预览", SearchOptions::default());
        assert!(cjk.is_match("测试搜索 预览内容"));

        // Case sensitive (Cc)
        let cs = SearchMatcher::compile(
            "Glimpse",
            SearchOptions {
                case_sensitive: true,
                ..Default::default()
            },
        );
        assert!(cs.is_match("Glimpse viewer"));
        assert!(!cs.is_match("glimpse viewer"));

        // Whole word (W)
        let ww = SearchMatcher::compile(
            "foo",
            SearchOptions {
                whole_word: true,
                ..Default::default()
            },
        );
        assert!(!ww.is_match("foobar foo_bar"));
        assert_eq!(ww.find_ranges("foobar foo(1)"), vec![7..10]);

        // Regex (.*) + Whole word
        let re = SearchMatcher::compile(
            r"v\d+\.\d+",
            SearchOptions {
                whole_word: true,
                use_regex: true,
                ..Default::default()
            },
        );
        assert_eq!(re.find_ranges("release v1.2 and dev1.2"), vec![8..12]);

        // Invalid regex degrades safely without panicking
        let bad = SearchMatcher::compile(
            "[unclosed",
            SearchOptions {
                use_regex: true,
                ..Default::default()
            },
        );
        assert!(!bad.is_active());
        assert!(bad.error().is_some());
        assert!(!bad.is_match("[unclosed"));
    }

    #[test]
    fn merge_search_highlights_preserves_sorted_non_overlapping_spans() {
        let base = vec![
            (
                0..6,
                HighlightStyle {
                    color: Some(Hsla::from(rgb(0xFF0000))),
                    ..Default::default()
                },
            ),
            (
                6..12,
                HighlightStyle {
                    color: Some(Hsla::from(rgb(0x00FF00))),
                    ..Default::default()
                },
            ),
        ];
        let bg = Hsla::from(rgb(0xF59E0B));
        let match_range = 3..9;
        let merged = merge_search_highlights(base, std::slice::from_ref(&match_range), bg);
        assert_eq!(merged.len(), 4);
        assert_eq!(merged[0].0, 0..3);
        assert!(merged[0].1.background_color.is_none());
        assert_eq!(merged[1].0, 3..6);
        assert_eq!(merged[1].1.background_color, Some(bg));
        assert_eq!(merged[1].1.color, Some(Hsla::from(rgb(0xFF0000))));
        assert_eq!(merged[2].0, 6..9);
        assert_eq!(merged[2].1.background_color, Some(bg));
        assert_eq!(merged[2].1.color, Some(Hsla::from(rgb(0x00FF00))));
        assert_eq!(merged[3].0, 9..12);
        assert!(merged[3].1.background_color.is_none());
    }
}
