use std::{fs::File, io::Read, sync::OnceLock};

use anyhow::{Result, bail};
use chardetng::EncodingDetector;
use encoding_rs::Encoding;
use glimpse_core::{
    CancelToken, Decoder, FileProbe, PreviewAction, PreviewBody, PreviewDocument, PropertyItem,
    StyledSpan, format_bytes, priority,
};
use memmap2::Mmap;
use syntect::{
    easy::HighlightLines,
    highlighting::{Style, Theme, ThemeSet},
    parsing::SyntaxSet,
    util::LinesWithEndings,
};

const MAX_HIGHLIGHT_LINES: usize = 350;

const KNOWN_TEXT_EXTENSIONS: &[&str] = &[
    "txt",
    "md",
    "markdown",
    "mdx",
    "rs",
    "toml",
    "lock",
    "json",
    "jsonc",
    "jsonl",
    "ndjson",
    "jsonlines",
    "yaml",
    "yml",
    "xml",
    "svg",
    "plist",
    "xaml",
    "csproj",
    "html",
    "htm",
    "vue",
    "svelte",
    "astro",
    "css",
    "scss",
    "sass",
    "less",
    "js",
    "jsx",
    "mjs",
    "cjs",
    "ts",
    "tsx",
    "mts",
    "cts",
    "py",
    "pyi",
    "go",
    "c",
    "h",
    "cpp",
    "cc",
    "cxx",
    "hpp",
    "hxx",
    "cs",
    "java",
    "kt",
    "kts",
    "gradle",
    "swift",
    "zig",
    "lua",
    "rb",
    "php",
    "pl",
    "pm",
    "r",
    "dart",
    "scala",
    "groovy",
    "ex",
    "exs",
    "erl",
    "hs",
    "nix",
    "tf",
    "hcl",
    "proto",
    "graphql",
    "gql",
    "prisma",
    "sh",
    "bash",
    "zsh",
    "fish",
    "ps1",
    "psm1",
    "psd1",
    "bat",
    "cmd",
    "vbs",
    "sql",
    "ini",
    "cfg",
    "conf",
    "cnf",
    "inf",
    "iss",
    "env",
    "properties",
    "editorconfig",
    "reg",
    "desktop",
    "service",
    "log",
    "csv",
    "tsv",
    "diff",
    "patch",
    "cmake",
    "gitignore",
    "dockerignore",
    "gitconfig",
    "npmrc",
    "dockerfile",
    "makefile",
];

static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
static HIGHLIGHT_THEME: OnceLock<Theme> = OnceLock::new();

fn syntax_set() -> &'static SyntaxSet {
    SYNTAX_SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

fn highlight_theme() -> &'static Theme {
    HIGHLIGHT_THEME.get_or_init(|| {
        let themes = ThemeSet::load_defaults();
        themes
            .themes
            .get("InspiredGitHub")
            .or_else(|| themes.themes.get("base16-ocean.light"))
            .cloned()
            .unwrap_or_else(|| themes.themes.into_values().next().unwrap_or_default())
    })
}

pub struct TextDecoder {
    max_bytes: usize,
}

impl TextDecoder {
    pub const fn new(max_bytes: usize) -> Self {
        Self { max_bytes }
    }
}

impl Default for TextDecoder {
    fn default() -> Self {
        Self::new(512 * 1024)
    }
}

impl Decoder for TextDecoder {
    fn id(&self) -> &'static str {
        "builtin.text"
    }

    fn priority(&self) -> i32 {
        priority::TEXT
    }

    fn can_handle(&self, probe: &FileProbe) -> bool {
        if probe.is_dir {
            return false;
        }
        if let Some(ext) = probe.extension.as_deref()
            && KNOWN_TEXT_EXTENSIONS.contains(&ext)
        {
            return !probe.looks_binary();
        }
        if probe
            .mime
            .as_deref()
            .is_some_and(|m| m.starts_with("text/"))
        {
            return true;
        }
        // Handle extensionless text files (README, LICENSE, Makefile, Dockerfile, .env, etc.)
        probe.mime.is_none() && !probe.looks_binary()
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        let (raw, truncated) = read_bounded_bytes(probe, self.max_bytes, cancel)?;
        let (encoding, content) = decode_with_charset(&raw);
        let language_hint = probe.extension.clone();

        let highlighted_lines =
            highlight_source(&content, language_hint.as_deref(), &probe.file_name, cancel)?;

        let syntax_label = language_hint
            .as_deref()
            .map(str::to_ascii_uppercase)
            .unwrap_or_else(|| "TEXT".to_string());

        let subtitle = Some(format!(
            "{syntax_label} · {} · {encoding}",
            format_bytes(probe.file_size)
        ));

        let properties = vec![
            PropertyItem::new("Type", syntax_label),
            PropertyItem::new("Encoding", encoding.clone()),
            PropertyItem::new("Size", format_bytes(probe.file_size)),
            PropertyItem::new("Lines (loaded)", content.lines().count().to_string()),
        ];

        Ok(PreviewDocument {
            title: probe.file_name.clone(),
            subtitle,
            decoder_id: self.id().to_string(),
            body: PreviewBody::Text {
                content,
                encoding,
                language_hint,
                highlighted_lines,
                truncated,
                total_bytes: probe.file_size,
            },
            properties,
            actions: vec![PreviewAction::new("copy_text", "Copy").with_shortcut("Ctrl+C")],
        })
    }
}

fn read_bounded_bytes(
    probe: &FileProbe,
    max_bytes: usize,
    cancel: &CancelToken,
) -> Result<(Vec<u8>, bool)> {
    if probe.file_size == 0 {
        return Ok((Vec::new(), false));
    }
    if cancel.is_cancelled() {
        bail!("decode cancelled");
    }

    let to_read = usize::try_from(probe.file_size.min(max_bytes as u64)).unwrap_or(max_bytes);
    let truncated = probe.file_size > to_read as u64;
    let file = File::open(&probe.path)?;

    // Use memory-mapped read for larger files to avoid extra buffer copies,
    // falling back to standard `Read` if mmap is unavailable on the filesystem.
    if probe.file_size >= 64 * 1024 {
        // SAFETY: We immediately copy the bounded prefix into an owned `Vec<u8>`
        // and drop the mapping right away; no references outlive the mapping.
        if let Ok(mmap) = unsafe { Mmap::map(&file) } {
            let end = mmap.len().min(to_read);
            return Ok((mmap[..end].to_vec(), truncated));
        }
    }

    let mut raw = vec![0u8; to_read];
    let mut reader = file;
    let mut offset = 0;
    while offset < to_read {
        if cancel.is_cancelled() {
            bail!("decode cancelled");
        }
        let n = reader.read(&mut raw[offset..])?;
        if n == 0 {
            break;
        }
        offset += n;
    }
    raw.truncate(offset);
    Ok((raw, truncated))
}

/// Highlights source code or configuration text using either the dedicated native
/// semantic highlighter (for TOML, INI/CONF/ISS/ENV, JSONL, Dockerfile, PowerShell,
/// logs) or `syntect`'s full Sublime grammar bundle.
pub fn highlight_source(
    content: &str,
    ext: Option<&str>,
    file_name: &str,
    cancel: &CancelToken,
) -> Result<Option<Vec<Vec<StyledSpan>>>> {
    if let Some(native) = crate::highlight::detect_native_syntax(ext, file_name) {
        let lines =
            crate::highlight::highlight_native(content, native, MAX_HIGHLIGHT_LINES, cancel)?;
        return Ok(Some(lines));
    }

    let ss = syntax_set();
    let syntax = ext
        .and_then(|e| {
            let lower = e.to_ascii_lowercase();
            ss.find_syntax_by_extension(&lower)
                .or_else(|| ss.find_syntax_by_extension(map_extension_alias(&lower)))
                .or_else(|| ss.find_syntax_by_token(&lower))
        })
        .or_else(|| ss.find_syntax_for_file(file_name).ok().flatten());

    let Some(syntax) = syntax else {
        return Ok(None);
    };
    if syntax.name == "Plain Text" {
        return Ok(None);
    }

    let mut highlighter = HighlightLines::new(syntax, highlight_theme());
    let mut lines = Vec::new();

    for line in LinesWithEndings::from(content).take(MAX_HIGHLIGHT_LINES) {
        if cancel.is_cancelled() {
            bail!("syntax highlight cancelled");
        }
        let ranges: Vec<(Style, &str)> = highlighter.highlight_line(line, ss)?;
        let spans = ranges
            .into_iter()
            .filter_map(|(style, text)| {
                let clean = text.trim_end_matches(['\r', '\n']);
                if clean.is_empty() {
                    return None;
                }
                let c = style.foreground;
                let rgb = ((c.r as u32) << 16) | ((c.g as u32) << 8) | (c.b as u32);
                Some(StyledSpan {
                    text: clean.to_string(),
                    rgb,
                })
            })
            .collect();
        lines.push(spans);
    }

    Ok(Some(lines))
}

fn map_extension_alias(ext: &str) -> &str {
    match ext {
        "ts" | "tsx" | "mts" | "cts" | "jsx" | "mjs" | "cjs" | "typescript" | "javascript"
        | "js" | "node" => "js",
        "json5" | "arb" | "webmanifest" => "json",
        "vue" | "svelte" | "astro" | "htm" | "xhtml" => "html",
        "xaml" | "csproj" | "plist" | "svg" => "xml",
        "kts" | "gradle" => "groovy",
        "kt" | "kotlin" => "java",
        "sh" | "bash" | "zsh" | "fish" | "shell" | "shellscript" | "console" | "shellsession"
        | "bashrc" | "profile" => "sh",
        "bat" | "cmd" | "batch" | "dos" => "bat",
        "c++" | "cpp" | "cc" | "cxx" | "hpp" | "hxx" => "cpp",
        "c#" | "csharp" | "cs" => "cs",
        "rust" | "rs" => "rs",
        "python" | "python3" | "py3" | "pyi" | "py" => "py",
        "golang" | "go" => "go",
        "ruby" | "rb" => "rb",
        "yml" | "yaml" => "yaml",
        "markdown" | "mdx" | "mdown" | "mkd" | "md" => "md",
        "scss" | "sass" | "less" => "css",
        "hcl" | "tf" => "rb",
        "makefile" | "mk" => "Makefile",
        _ => ext,
    }
}

fn decode_with_charset(bytes: &[u8]) -> (String, String) {
    if let Some((bom_enc, bom_len)) = Encoding::for_bom(bytes) {
        let (cow, _, _) = bom_enc.decode(&bytes[bom_len..]);
        return (bom_enc.name().to_string(), cow.into_owned());
    }

    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return ("UTF-8".to_string(), utf8.to_string());
    }

    let mut detector = EncodingDetector::new();
    detector.feed(bytes, true);
    let encoding = detector.guess(None, true);
    let (cow, _, _) = encoding.decode(bytes);
    (encoding.name().to_string(), cow.into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn decodes_gbk_chinese_text_automatically() {
        let dir = std::env::temp_dir().join(format!("glimpse-text-gbk-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("chinese.txt");

        let original = "你好，Glimpse！中文 GBK 自动编码识别测试。";
        let (encoded, _, _) = encoding_rs::GBK.encode(original);
        fs::write(&path, encoded).unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let decoder = TextDecoder::default();
        assert!(decoder.can_handle(&probe));

        let doc = decoder.decode(&probe, &CancelToken::new()).unwrap();
        match doc.body {
            PreviewBody::Text { content, .. } => assert_eq!(content, original),
            other => panic!("expected Text body, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn highlights_rust_source_code() {
        let dir = std::env::temp_dir().join(format!("glimpse-text-rs-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("demo.rs");
        fs::write(&path, "pub fn answer() -> u32 {\n    42\n}\n").unwrap();

        let probe = FileProbe::from_path(&path).unwrap();
        let doc = TextDecoder::default()
            .decode(&probe, &CancelToken::new())
            .unwrap();
        match doc.body {
            PreviewBody::Text {
                highlighted_lines, ..
            } => {
                let lines = highlighted_lines.expect("Rust file should produce highlight spans");
                assert_eq!(lines.len(), 3);
                assert!(!lines[0].is_empty());
            }
            other => panic!("expected Text body, got {other:?}"),
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn highlights_toml_conf_iss_jsonl_and_env_files() {
        let dir = std::env::temp_dir().join(format!("glimpse-text-native-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();

        let cases: &[(&str, &str)] = &[
            (
                "Cargo.toml",
                "[package]\nname = \"glimpse\"\nversion = \"0.1.0\" # comment\n",
            ),
            (
                "nginx.conf",
                "# main config\nserver {\n    listen 8080;\n    server_name \"localhost\";\n}\n",
            ),
            (
                "glimpse.iss",
                "#define MyAppName \"Glimpse\"\n[Files]\nSource: \"Glimpse.exe\"; DestDir: \"{app}\"; Flags: ignoreversion\n",
            ),
            (
                "events.jsonl",
                "{\"level\":\"info\",\"count\":42,\"ok\":true}\n{\"level\":\"warn\",\"count\":7,\"ok\":false}\n",
            ),
            (
                "app.env",
                "# runtime env\nexport API_PORT=3000\nDEBUG=true\n",
            ),
        ];

        for &(name, body) in cases {
            let path = dir.join(name);
            fs::write(&path, body).unwrap();
            let probe = FileProbe::from_path(&path).unwrap();
            let decoder = TextDecoder::default();
            assert!(
                decoder.can_handle(&probe),
                "{name} should be handled as text"
            );
            let doc = decoder.decode(&probe, &CancelToken::new()).unwrap();
            match doc.body {
                PreviewBody::Text {
                    highlighted_lines, ..
                } => {
                    let lines = highlighted_lines
                        .unwrap_or_else(|| panic!("{name} must produce syntax highlights"));
                    assert!(!lines.is_empty(), "{name} highlight lines empty");
                    let distinct_colors: std::collections::HashSet<u32> =
                        lines.iter().flat_map(|l| l.iter().map(|s| s.rgb)).collect();
                    assert!(
                        distinct_colors.len() >= 3,
                        "{name} should have multi-color tokens, got {distinct_colors:?}"
                    );
                }
                other => panic!("expected Text body for {name}, got {other:?}"),
            }
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
