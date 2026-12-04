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
/// self-contained Portable distribution (detected by a `portable.mode` marker file next to
/// `Glimpse.exe`, or one level up from `bin/glimpse-viewer.exe` / `bin/glimpse-worker.exe`).
pub fn portable_root_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe_dir = exe.parent()?;
    for candidate in [Some(exe_dir), exe_dir.parent()].into_iter().flatten() {
        if candidate.join("portable.mode").is_file() {
            return Some(candidate.to_path_buf());
        }
    }
    None
}

/// Returns the single unified directory storing all active Glimpse plugins (both preinstalled
/// official plugins and user-installed `.glimpseplugin` packages):
/// - Portable builds (`portable.mode` present): `<portable_root>/plugins`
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

/// Zero-allocation case-insensitive ASCII substring search over arbitrary bytes.
fn bytes_contains_ascii_ci(haystack: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() || haystack.len() < needle_lower.len() {
        return false;
    }
    let first = needle_lower[0];
    let last_start = haystack.len() - needle_lower.len();
    let mut i = 0usize;
    while i <= last_start {
        if haystack[i].to_ascii_lowercase() == first
            && haystack[i..i + needle_lower.len()].eq_ignore_ascii_case(needle_lower)
        {
            return true;
        }
        i += 1;
    }
    false
}

/// Classifies whether an SVG requires a full browser engine (WebView2 / WKWebView) instead of
/// pure-Rust `resvg` dynamic rasterization.
///
/// Returns `true` for modern/interactive SVGs containing HTML `<foreignObject>` (Mermaid, draw.io,
/// Excalidraw), CSS custom properties (`var(--`), `color-mix(`, SMIL/CSS animations, `<script>`,
/// or CSS `@import` rules. Simple vector icons, logos, illustrations, and charts return `false`
/// and render natively inside GPUI with zero WebView overhead and zero flash.
pub fn svg_requires_browser_renderer(bytes: &[u8]) -> bool {
    const BROWSER_FEATURES: &[&[u8]] = &[
        b"<foreignobject",
        b"var(--",
        b"color-mix(",
        b"<animate",
        b"<set ",
        b"<set\t",
        b"<set\n",
        b"<set\r",
        b"<script",
        b"@import",
        b"@keyframes",
    ];
    BROWSER_FEATURES
        .iter()
        .any(|needle| bytes_contains_ascii_ci(bytes, needle))
}

/// Returns `true` when `content` looks like a minified/compressed single-line file that would
/// strongly benefit from pretty-printing via a Formatter plugin.
pub fn is_likely_minified(content: &str) -> bool {
    if content.len() < 1024 {
        return false;
    }
    let mut long_early_line = false;
    let mut line_count = 0usize;
    for line in content.lines().take(8) {
        line_count += 1;
        if line.len() >= 1024 {
            long_early_line = true;
            break;
        }
    }
    long_early_line || (content.len() >= 2048 && line_count <= 3)
}

/// Maps a syntax highlighter language label or file extension to canonical lowercase extension
/// tokens used for matching `PluginKind::Formatter` plugins.
pub fn normalize_language_tokens(
    language_hint: Option<&str>,
    file_name: &str,
    content: &str,
) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut push_unique = |tok: &str| {
        let clean = tok.trim().trim_start_matches('.').to_ascii_lowercase();
        if !clean.is_empty() && !tokens.iter().any(|t| t == &clean) {
            tokens.push(clean);
        }
    };

    if let Some(ext) = file_name
        .rsplit('.')
        .next()
        .filter(|_| file_name.contains('.'))
    {
        push_unique(ext);
    }

    if let Some(hint) = language_hint {
        let stripped = hint
            .trim()
            .strip_suffix("(auto)")
            .unwrap_or(hint)
            .trim()
            .to_ascii_lowercase();
        if !stripped.is_empty() {
            push_unique(&stripped);
            match stripped.as_str() {
                "javascript" | "javascript (babel)" | "ecmascript" => push_unique("js"),
                "typescript" => push_unique("ts"),
                "typescriptreact" | "tsx" => {
                    push_unique("tsx");
                    push_unique("ts");
                }
                "jsx" => {
                    push_unique("jsx");
                    push_unique("js");
                }
                "rust" => push_unique("rs"),
                "json with comments" | "jsonc" => {
                    push_unique("jsonc");
                    push_unique("json");
                }
                "json lines" | "ndjson" | "jsonl" => {
                    push_unique("jsonl");
                    push_unique("json");
                }
                "xml" | "svg" => push_unique("xml"),
                "html" | "xhtml" => push_unique("html"),
                "scss" | "sass" => push_unique("scss"),
                "less" => push_unique("less"),
                "css" => push_unique("css"),
                "sql" | "postgresql" | "mysql" | "sqlite" | "tsql" => push_unique("sql"),
                "toml" => push_unique("toml"),
                _ => {}
            }
        }
    }

    // Content sniff fallback for `.txt` or extensionless payloads containing raw JSON/XML.
    let trimmed = content.trim_start();
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && trimmed[..trimmed.floor_char_boundary(trimmed.len().min(512))].contains('"')
    {
        push_unique("json");
    } else if trimmed.starts_with("<?xml")
        || trimmed.starts_with("<!DOCTYPE")
        || trimmed.starts_with("<!doctype")
        || trimmed.starts_with("<svg")
        || trimmed.starts_with("<html")
    {
        push_unique("xml");
    }

    tokens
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
    fn classifies_simple_vs_complex_svgs_for_hybrid_pipeline() {
        let simple_icon = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M2 2h20v20H2z" fill="#2563eb"/></svg>"##;
        assert!(!svg_requires_browser_renderer(simple_icon));

        let mermaid_foreign = br#"<svg xmlns="http://www.w3.org/2000/svg"><foreignObject width="100" height="24"><div>Node</div></foreignObject></svg>"#;
        assert!(svg_requires_browser_renderer(mermaid_foreign));

        let css_var_svg =
            br#"<svg xmlns="http://www.w3.org/2000/svg"><style>path{fill:var(--accent)}</style></svg>"#;
        assert!(svg_requires_browser_renderer(css_var_svg));

        let color_mix_svg =
            br#"<svg><rect style="fill: color-mix(in srgb, red 40%, blue)"/></svg>"#;
        assert!(svg_requires_browser_renderer(color_mix_svg));

        let animated_svg =
            br#"<svg><rect><animate attributeName="x" from="0" to="10"/></rect></svg>"#;
        assert!(svg_requires_browser_renderer(animated_svg));
    }

    #[test]
    fn detects_minified_and_normalizes_language_tokens() {
        let minified = format!(r#"{{"items":[{}]}}"#, r#"{"k":"value"},"#.repeat(120));
        assert!(is_likely_minified(&minified));
        assert!(!is_likely_minified("{\n  \"a\": 1\n}\n"));

        let tokens = normalize_language_tokens(Some("JavaScript (auto)"), "bundle.txt", "var a=1;");
        assert!(tokens.iter().any(|t| t == "js"));
        assert!(tokens.iter().any(|t| t == "javascript"));

        let sniffed = normalize_language_tokens(None, "payload.txt", r#"{"hello":"world"}"#);
        assert!(sniffed.iter().any(|t| t == "json"));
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
