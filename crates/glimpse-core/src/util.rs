use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// Resolves a relative path against the current working directory.
pub fn absolutize_path(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        return path;
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(&path))
        .unwrap_or(path)
}

/// Locates a sibling Glimpse executable (e.g. `"glimpse-viewer"`, `"glimpse-worker"`)
/// across all supported layouts:
/// 1. `<exe_dir>/bin/<name>` (Windows installed/portable layout: `Glimpse.exe` + `bin/*.exe`)
/// 2. `<exe_dir>/<name>` (macOS `Contents/MacOS/*` & Cargo `target/{debug,release}`)
/// 3. Bare `<name>` (PATH fallback)
pub fn resolve_sibling_binary(base_name: &str) -> PathBuf {
    let exe_name = format!("{base_name}{}", std::env::consts::EXE_SUFFIX);
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let bin_candidate = dir.join("bin").join(&exe_name);
        if bin_candidate.is_file() {
            return bin_candidate;
        }
        let sibling = dir.join(&exe_name);
        if sibling.is_file() {
            return sibling;
        }
    }
    PathBuf::from(exe_name)
}

/// Suppresses console window flashing when spawning helper subprocesses on Windows.
pub fn configure_no_window(cmd: &mut Command) {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = cmd;
}

/// Returns the portable application root directory when Glimpse is launched from a
/// self-contained Portable distribution (detected by a `portable.mode` or `.portable` marker
/// file next to `Glimpse.exe`, or one level up from `bin/glimpse-viewer.exe` / `bin/glimpse-worker.exe`).
pub fn portable_root_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;
    for candidate in [Some(exe_dir), exe_dir.parent()].into_iter().flatten() {
        if candidate.join("portable.mode").is_file() || candidate.join(".portable").is_file() {
            return Some(candidate.to_path_buf());
        }
    }
    None
}

/// Returns the single unified directory storing all active Glimpse plugins (both preinstalled
/// official plugins and user-installed `.glimpseplugin` packages):
/// - Portable builds (`portable.mode` / `.portable` present): `<portable_root>/plugins`
/// - Windows installed: `%LOCALAPPDATA%\Glimpse\plugins`
/// - macOS app bundle: `~/Library/Application Support/Glimpse/plugins`
pub fn default_plugins_dir() -> PathBuf {
    if let Some(root) = portable_root_dir() {
        return root.join("plugins");
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
            return PathBuf::from(local_app_data)
                .join("Glimpse")
                .join("plugins");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Glimpse")
                .join("plugins");
        }
    }
    std::env::temp_dir().join("glimpse").join("plugins")
}

/// Locates the root `<svg ...>` opening tag slice inside `text` (case-insensitive),
/// skipping XML prologs/comments and avoiding inner `<rect>`/`<foreignObject>` attributes.
fn extract_root_svg_open_tag(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    let mut i = 0usize;
    while i + 4 <= bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1].eq_ignore_ascii_case(&b's')
            && bytes[i + 2].eq_ignore_ascii_case(&b'v')
            && bytes[i + 3].eq_ignore_ascii_case(&b'g')
        {
            let next = bytes.get(i + 4).copied();
            if matches!(
                next,
                Some(b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/') | None
            ) {
                let mut quote: Option<u8> = None;
                let mut j = i + 4;
                while j < bytes.len() {
                    let b = bytes[j];
                    if let Some(q) = quote {
                        if b == q {
                            quote = None;
                        }
                    } else if b == b'"' || b == b'\'' {
                        quote = Some(b);
                    } else if b == b'>' {
                        return Some(&text[i..=j]);
                    }
                    j += 1;
                }
                return Some(&text[i..]);
            }
        }
        i += 1;
    }
    None
}

/// Extracts an XML attribute value (case-insensitive, word-boundary safe) from a tag slice.
fn extract_xml_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let bytes = tag.as_bytes();
    let needle = name.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;

    while i + needle.len() < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if b == b'"' || b == b'\'' {
            quote = Some(b);
            i += 1;
            continue;
        }
        let prev_ok = i > 0 && matches!(bytes[i - 1], b' ' | b'\t' | b'\r' | b'\n' | b'<');
        if prev_ok && bytes[i..i + needle.len()].eq_ignore_ascii_case(needle) {
            let mut k = i + needle.len();
            while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < bytes.len() && bytes[k] == b'=' {
                k += 1;
                while k < bytes.len() && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                if let Some(&q) = bytes.get(k)
                    && (q == b'"' || q == b'\'')
                {
                    let start = k + 1;
                    if let Some(rel_end) = bytes[start..].iter().position(|&c| c == q) {
                        return Some(&tag[start..start + rel_end]);
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// Parses an SVG numeric length (unitless, `px`, `pt`) while rejecting relative units like `%`.
fn parse_svg_length_px(raw: &str) -> Option<f32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.ends_with('%') {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let (num_str, factor) = if let Some(s) = lower.strip_suffix("px") {
        (s.trim(), 1.0_f32)
    } else if let Some(s) = lower.strip_suffix("pt") {
        (s.trim(), 96.0_f32 / 72.0_f32)
    } else if let Some(s) = lower.strip_suffix("pc") {
        (s.trim(), 16.0_f32)
    } else {
        (lower.as_str(), 1.0_f32)
    };
    let val = num_str.parse::<f32>().ok()?;
    if val.is_finite() && val > 0.0 {
        Some(val * factor)
    } else {
        None
    }
}

fn parse_style_length_px(style: &str, prop_names: &[&str]) -> Option<f32> {
    for decl in style.split(';') {
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        let key = k.trim();
        if prop_names.iter().any(|p| key.eq_ignore_ascii_case(p))
            && let Some(px) = parse_svg_length_px(v)
        {
            return Some(px);
        }
    }
    None
}

/// Extracts the root `<svg>` `viewBox` `(min_x, min_y, width, height)` in a UTF-8 safe manner.
pub fn parse_svg_viewbox(bytes: &[u8]) -> Option<(f32, f32, f32, f32)> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(32 * 1024)]);
    let tag = extract_root_svg_open_tag(&head)?;
    let vb = extract_xml_attr(tag, "viewBox")?;
    let nums: Vec<f32> = vb
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f32>().ok())
        .collect();
    if nums.len() == 4 && nums.iter().all(|v| v.is_finite()) && nums[2] > 0.0 && nums[3] > 0.0 {
        Some((nums[0], nums[1], nums[2], nums[3]))
    } else {
        None
    }
}

/// Lightweight, UTF-8 safe SVG `viewBox` / `width` / `height` / inline `style` extractor
/// scoped strictly to the root `<svg ...>` tag without pulling in a full XML DOM.
pub fn parse_svg_dimensions(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(32 * 1024)]);
    let Some(tag) = extract_root_svg_open_tag(&head) else {
        return (None, None);
    };

    let explicit_w = extract_xml_attr(tag, "width").and_then(parse_svg_length_px);
    let explicit_h = extract_xml_attr(tag, "height").and_then(parse_svg_length_px);

    if let (Some(w), Some(h)) = (explicit_w, explicit_h) {
        return (
            Some(w.round().max(1.0) as u32),
            Some(h.round().max(1.0) as u32),
        );
    }

    if let Some((_, _, vw, vh)) = parse_svg_viewbox(bytes) {
        let w = explicit_w.unwrap_or(vw);
        let h = explicit_h.unwrap_or(vh);
        return (
            Some(w.round().max(1.0) as u32),
            Some(h.round().max(1.0) as u32),
        );
    }

    let style = extract_xml_attr(tag, "style").unwrap_or_default();
    let style_w = explicit_w.or_else(|| parse_style_length_px(style, &["width", "max-width"]));
    let style_h = explicit_h.or_else(|| parse_style_length_px(style, &["height", "max-height"]));

    (
        style_w.map(|v| v.round().max(1.0) as u32),
        style_h.map(|v| v.round().max(1.0) as u32),
    )
}

fn contains_ascii_icase(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|win| win.eq_ignore_ascii_case(needle))
}

/// Returns `true` when an SVG uses HTML/CSS/SMIL features (`<foreignObject>`, `<style>`,
/// CSS custom properties `var(--...)`, `currentColor`, animations, scripts, filters, or modern
/// CSS color functions) that lightweight static rasterizers (`usvg`/`resvg`) drop or render as
/// solid black rectangles, so the viewer should use the embedded browser-engine SVG stage.
pub fn svg_needs_browser_renderer(bytes: &[u8]) -> bool {
    const COMPLEX_TOKENS: &[&[u8]] = &[
        b"<foreignobject",
        b"<style",
        b"var(--",
        b"currentcolor",
        b"<animate",
        b"<script",
        b"<filter",
        b"filter=",
        b"filter:",
        b"rgba(",
        b"hsla(",
        b"hsl(",
        b"color-mix(",
        b"@import",
        b"@font-face",
    ];
    COMPLEX_TOKENS
        .iter()
        .any(|needle| contains_ascii_icase(bytes, needle))
}

/// Returns true when the first non-comment line matches a known Mermaid diagram directive.
pub fn looks_like_mermaid(source: &str) -> bool {
    let Some(first_non_comment) = source
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("%%"))
    else {
        return false;
    };
    let head = first_non_comment
        .trim_start_matches('\u{FEFF}')
        .to_ascii_lowercase();
    [
        "flowchart ",
        "graph ",
        "sequencediagram",
        "classdiagram",
        "statediagram",
        "erdiagram",
        "gantt",
        "pie",
        "mindmap",
        "gitgraph",
        "timeline",
        "journey",
        "quadrantchart",
        "xychart",
        "sankey-beta",
        "kanban",
        "c4context",
        "c4container",
        "architecture-beta",
        "block-beta",
    ]
    .iter()
    .any(|prefix| head.starts_with(prefix))
}

/// Extracts an HTML attribute value (quoted or unquoted, case-insensitive attribute name)
/// from an HTML tag attribute slice, decoding common entities.
pub fn extract_html_attr(attrs: &str, name: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let needle = format!("{}=", name.to_ascii_lowercase());
    let pos = lower.find(&needle)?;
    let rest = attrs[pos + needle.len()..].trim_start();
    let quote = rest.chars().next()?;
    if quote == '"' || quote == '\'' {
        let end = rest[1..].find(quote)?;
        Some(
            rest[1..1 + end]
                .replace("&amp;", "&")
                .replace("&quot;", "\"")
                .replace("&#39;", "'"),
        )
    } else {
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
            .unwrap_or(rest.len());
        Some(rest[..end].replace("&amp;", "&"))
    }
}

/// Resolves a local filesystem image/asset path referenced inside Markdown or HTML documents
/// relative to `base_dir`, ignoring remote URLs (`http:`, `https:`, `data:`, `//`).
pub fn resolve_local_asset_path(src: &str, base_dir: Option<&Path>) -> Option<String> {
    let trimmed = src.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("data:")
        || trimmed.starts_with("//")
    {
        return None;
    }
    let clean = trimmed.split(['?', '#']).next().unwrap_or(trimmed);
    let candidate = if Path::new(clean).is_absolute() {
        PathBuf::from(clean)
    } else {
        base_dir?.join(clean)
    };
    if candidate.is_file() {
        Some(candidate.to_string_lossy().into_owned())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_svg_viewbox_and_dimensions() {
        let vb = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 48"></svg>"#;
        assert_eq!(parse_svg_dimensions(vb), (Some(120), Some(48)));

        let wh = br#"<svg width="200px" height="80"></svg>"#;
        assert_eq!(parse_svg_dimensions(wh), (Some(200), Some(80)));

        // Mermaid-style SVG: width="100%" with negative viewBox origin + inner <rect>
        let mermaid = br#"<svg id="mermaid-1" width="100%" xmlns="http://www.w3.org/2000/svg" style="max-width: 1240.5px;" viewBox="-8 -8 1240.5 680.2"><rect width="10" height="10"/></svg>"#;
        assert_eq!(parse_svg_dimensions(mermaid), (Some(1241), Some(680)));
        assert_eq!(
            parse_svg_viewbox(mermaid),
            Some((-8.0, -8.0, 1240.5, 680.2))
        );
    }

    #[test]
    fn parses_svg_dimensions_safely_across_utf8_chunk_boundaries() {
        // Construct an SVG whose multi-byte CJK text straddles both byte 4096 and byte 32768
        let mut svg = String::from(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="100%" viewBox="0 0 960 540"><g>"#,
        );
        while svg.len() < 4095 {
            svg.push('a');
        }
        svg.push_str("中文测试节点");
        while svg.len() < 32767 {
            svg.push('b');
        }
        svg.push_str("中文边界验证</g></svg>");
        assert_eq!(parse_svg_dimensions(svg.as_bytes()), (Some(960), Some(540)));
    }

    #[test]
    fn detects_complex_svgs_needing_browser_renderer() {
        let mermaid = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 800 400"><style>.node rect{fill:#eee}</style><foreignObject width="120" height="40"><div>Label</div></foreignObject></svg>"#;
        assert!(svg_needs_browser_renderer(mermaid));

        let css_var =
            br#"<svg viewBox="0 0 24 24"><path fill="var(--accent)" d="M0 0h24v24H0z"/></svg>"#;
        assert!(svg_needs_browser_renderer(css_var));

        let simple = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="10" fill="#2563EB"/></svg>"##;
        assert!(!svg_needs_browser_renderer(simple));
    }

    #[test]
    fn detects_mermaid_diagrams() {
        assert!(looks_like_mermaid("%% comment\nflowchart LR\n  A --> B\n"));
        assert!(looks_like_mermaid("sequenceDiagram\n  Alice->>Bob: Hi"));
        assert!(!looks_like_mermaid("fn main() {}"));
    }

    #[test]
    fn extracts_html_attributes() {
        assert_eq!(
            extract_html_attr(r#" src="img/a.png?v=1&amp;x=2" alt="Demo" "#, "src").as_deref(),
            Some("img/a.png?v=1&x=2")
        );
        assert_eq!(
            extract_html_attr(r#" ALT='Logo' "#, "alt").as_deref(),
            Some("Logo")
        );
        assert_eq!(
            extract_html_attr("href=index.html>", "href").as_deref(),
            Some("index.html")
        );
    }

    #[test]
    fn ignores_remote_urls_when_resolving_local_assets() {
        assert!(resolve_local_asset_path("https://example.com/a.png", None).is_none());
        assert!(resolve_local_asset_path("data:image/png;base64,AAA", None).is_none());
        assert!(resolve_local_asset_path("//cdn.example.com/a.png", None).is_none());
    }
}
