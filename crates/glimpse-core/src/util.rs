use std::{
    path::{Path, PathBuf},
    process::Command,
};

/// Formats a byte size into a compact human-readable label (e.g. `1.42 MB`).
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut val = bytes as f64;
    let mut unit = 0usize;
    while val >= 1024.0 && unit + 1 < UNITS.len() {
        val /= 1024.0;
        unit += 1;
    }
    format!("{val:.2} {}", UNITS[unit])
}

/// Pure zero-dependency UTC `YYYY-MM-DD HH:MM` formatter using Howard Hinnant's civil-from-days formula.
pub fn format_epoch_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

/// Resolves a relative path against the current working directory.
pub fn absolutize_path(path: PathBuf) -> PathBuf {
    if path.is_absolute() {
        return path;
    }
    std::env::current_dir()
        .map(|cwd| cwd.join(&path))
        .unwrap_or(path)
}

/// Returns the path to the currently running unified `Glimpse` executable for spawning
/// isolated sub-roles (`--viewer`, `--plugins`, `--worker`).
pub fn current_glimpse_exe() -> PathBuf {
    std::env::current_exe()
        .unwrap_or_else(|_| PathBuf::from(format!("Glimpse{}", std::env::consts::EXE_SUFFIX)))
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
/// `Glimpse.exe` or its parent directory).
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

/// Resolves a relative/local asset reference against `base_dir`, ignoring HTTP(S) / data URIs.
pub fn resolve_local_asset_path(base_dir: &Path, src: &str) -> Option<String> {
    let trimmed = src.trim();
    if trimmed.is_empty()
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
        || trimmed.starts_with("data:")
        || trimmed.starts_with('#')
    {
        return None;
    }
    let clean = trimmed
        .split(['?', '#'])
        .next()
        .unwrap_or(trimmed)
        .strip_prefix("file://")
        .unwrap_or(trimmed);
    let candidate = Path::new(clean);
    let joined = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        base_dir.join(candidate)
    };
    joined
        .is_file()
        .then(|| joined.to_string_lossy().into_owned())
}

// ── Generic Vector SVG Canvas Utilities (used by host `MediaStage` and media plugins) ───────────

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

fn parse_style_length_px(style: &str, prop: &str) -> Option<f32> {
    for decl in style.split(';') {
        let Some((k, v)) = decl.split_once(':') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case(prop) {
            return parse_svg_length_px(v);
        }
    }
    None
}

/// Parses the root `<svg viewBox="minX minY width height">` tuple safely across UTF-8 chunks.
pub fn parse_svg_viewbox(bytes: &[u8]) -> Option<(f32, f32, f32, f32)> {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(65_536)]);
    let tag = extract_root_svg_open_tag(&head)?;
    let vb = extract_xml_attr(tag, "viewBox")?;
    let nums: Vec<f32> = vb
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f32>().ok())
        .collect();
    if nums.len() >= 4
        && nums[2].is_finite()
        && nums[3].is_finite()
        && nums[2] > 0.0
        && nums[3] > 0.0
    {
        Some((nums[0], nums[1], nums[2], nums[3]))
    } else {
        None
    }
}

/// Extracts intrinsic SVG width & height pixels safely from the root `<svg ...>` tag.
pub fn parse_svg_dimensions(bytes: &[u8]) -> (Option<u32>, Option<u32>) {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(65_536)]);
    let Some(tag) = extract_root_svg_open_tag(&head) else {
        return (None, None);
    };

    let attr_w = extract_xml_attr(tag, "width").and_then(parse_svg_length_px);
    let attr_h = extract_xml_attr(tag, "height").and_then(parse_svg_length_px);

    let style = extract_xml_attr(tag, "style");
    let style_w = style.and_then(|s| {
        parse_style_length_px(s, "width").or_else(|| parse_style_length_px(s, "max-width"))
    });
    let style_h = style.and_then(|s| {
        parse_style_length_px(s, "height").or_else(|| parse_style_length_px(s, "max-height"))
    });

    let vb = parse_svg_viewbox(bytes);
    let w = attr_w
        .or(style_w)
        .or_else(|| vb.map(|(_, _, vw, _)| vw))
        .map(|v| v.round().clamp(1.0, 65_535.0) as u32);
    let h = attr_h
        .or(style_h)
        .or_else(|| vb.map(|(_, _, _, vh)| vh))
        .map(|v| v.round().clamp(1.0, 65_535.0) as u32);
    (w, h)
}

/// Zero-dependency `RUST_LOG` directive parser replacing `tracing-subscriber`'s regex-heavy
/// `EnvFilter` (~1 MiB saved per executable).
///
/// Supports global levels (`"debug"`) and crate-scoped directives (`"glimpse_viewer=trace,warn"`),
/// returning a normalized lowercase level name (`"off"`, `"error"`, `"warn"`, `"info"`, `"debug"`,
/// `"trace"`).
pub fn resolve_rust_log_level(crate_name: &str, default_level: &'static str) -> &'static str {
    let Ok(raw) = std::env::var("RUST_LOG") else {
        return default_level;
    };
    parse_rust_log_directive(&raw, crate_name, default_level)
}

fn normalize_log_level(token: &str) -> Option<&'static str> {
    match token.trim().to_ascii_lowercase().as_str() {
        "off" => Some("off"),
        "error" => Some("error"),
        "warn" | "warning" => Some("warn"),
        "info" => Some("info"),
        "debug" => Some("debug"),
        "trace" => Some("trace"),
        _ => None,
    }
}

/// Parses a `RUST_LOG` string for `crate_name`, falling back to `default_level`.
pub fn parse_rust_log_directive(
    raw: &str,
    crate_name: &str,
    default_level: &'static str,
) -> &'static str {
    let mut global_level: Option<&'static str> = None;
    let mut crate_level: Option<&'static str> = None;
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((target, lvl)) = part.split_once('=') {
            let target = target.trim();
            if (target == crate_name || target.starts_with(&format!("{crate_name}::")))
                && let Some(norm) = normalize_log_level(lvl)
            {
                crate_level = Some(norm);
            }
        } else if let Some(norm) = normalize_log_level(part) {
            global_level = Some(norm);
        }
    }
    crate_level.or(global_level).unwrap_or(default_level)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_bytes_and_utc_epochs() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.50 KB");
        assert_eq!(format_epoch_utc(0), "1970-01-01 00:00");
        assert_eq!(format_epoch_utc(1_704_067_200), "2024-01-01 00:00");
    }

    #[test]
    fn parses_svg_dimensions_from_viewbox() {
        let simple = br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M2 2h20" fill="#2563eb"/></svg>"##;
        assert_eq!(parse_svg_dimensions(simple), (Some(24), Some(24)));

        let styled = br#"<svg viewBox="0 0 400 200"><rect width="400" height="200"/></svg>"#;
        assert_eq!(parse_svg_dimensions(styled), (Some(400), Some(200)));
    }

    #[test]
    fn parses_rust_log_directives_without_regex() {
        assert_eq!(
            parse_rust_log_directive("debug", "glimpse_daemon", "info"),
            "debug"
        );
        assert_eq!(
            parse_rust_log_directive("warn,glimpse_viewer=trace", "glimpse_viewer", "info"),
            "trace"
        );
        assert_eq!(
            parse_rust_log_directive("warn,glimpse_viewer=trace", "glimpse_daemon", "info"),
            "warn"
        );
        assert_eq!(
            parse_rust_log_directive("invalid_garbage", "glimpse_worker", "warn"),
            "warn"
        );
    }
}
