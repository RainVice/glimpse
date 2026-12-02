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
    "rs",
    "toml",
    "json",
    "jsonc",
    "yaml",
    "yml",
    "xml",
    "html",
    "htm",
    "css",
    "scss",
    "js",
    "jsx",
    "ts",
    "tsx",
    "py",
    "go",
    "c",
    "h",
    "cpp",
    "hpp",
    "cs",
    "java",
    "kt",
    "swift",
    "sh",
    "bash",
    "zsh",
    "ps1",
    "bat",
    "cmd",
    "sql",
    "ini",
    "cfg",
    "conf",
    "env",
    "log",
    "csv",
    "tsv",
    "gitignore",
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
            .get("base16-ocean.dark")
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
        // Handle extensionless text files (README, LICENSE, Makefile, etc.)
        probe.mime.is_none() && !probe.looks_binary()
    }

    fn decode(&self, probe: &FileProbe, cancel: &CancelToken) -> Result<PreviewDocument> {
        let (raw, truncated) = read_bounded_bytes(probe, self.max_bytes, cancel)?;
        let (encoding, content) = decode_with_charset(&raw);
        let language_hint = probe.extension.clone();

        let highlighted_lines =
            highlight_content(&content, language_hint.as_deref(), &probe.file_name, cancel)?;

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
            actions: vec![PreviewAction {
                id: "copy_text".to_string(),
                label: "Copy".to_string(),
                shortcut_hint: Some("Ctrl+C".to_string()),
            }],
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

fn highlight_content(
    content: &str,
    ext: Option<&str>,
    file_name: &str,
    cancel: &CancelToken,
) -> Result<Option<Vec<Vec<StyledSpan>>>> {
    let ss = syntax_set();
    let syntax = ext
        .and_then(|e| ss.find_syntax_by_extension(e))
        .or_else(|| ss.find_syntax_by_extension(map_extension_alias(ext.unwrap_or(""))))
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
        "ts" | "tsx" | "mts" | "cts" => "js",
        "jsx" | "mjs" | "cjs" => "js",
        "toml" | "ini" | "cfg" => "ini",
        "jsonc" => "json",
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
}
