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

/// Lightweight SVG `viewBox` / `width` / `height` extractor without pulling in a full XML DOM.
pub fn parse_svg_dimensions(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    let head_len = bytes.len().min(4096);
    let Ok(head) = std::str::from_utf8(&bytes[..head_len]) else {
        return (None, None);
    };

    if let Some(vb_pos) = head.find("viewBox=") {
        let rest = &head[vb_pos + 8..];
        if let Some(quote) = rest.chars().next()
            && (quote == '"' || quote == '\'')
            && let Some(end) = rest[1..].find(quote)
        {
            let nums: Vec<f32> = rest[1..1 + end]
                .split(|c: char| c.is_ascii_whitespace() || c == ',')
                .filter(|s| !s.is_empty())
                .filter_map(|s| s.parse::<f32>().ok())
                .collect();
            if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
                return (
                    Some(nums[2].round().max(1.0) as u32),
                    Some(nums[3].round().max(1.0) as u32),
                );
            }
        }
    }

    let parse_attr = |name: &str| -> Option<u32> {
        let needle = format!("{name}=");
        let pos = head.find(&needle)?;
        let rest = head[pos + needle.len()..].trim_start();
        let quote = rest.chars().next()?;
        if quote == '"' || quote == '\'' {
            let end = rest[1..].find(quote)?;
            let raw = rest[1..1 + end].trim().trim_end_matches("px");
            raw.parse::<f32>().ok().map(|v| v.round().max(1.0) as u32)
        } else {
            None
        }
    };

    (parse_attr("width"), parse_attr("height"))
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
