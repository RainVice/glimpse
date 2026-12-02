use std::{fs::File, io::Read};

use anyhow::Result;
use chardetng::EncodingDetector;
use encoding_rs::Encoding;
use glimpse_core::{
    CancelToken, Decoder, FileProbe, PreviewAction, PreviewBody, PreviewDocument, PropertyItem,
    format_bytes, priority,
};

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
        let mut raw = Vec::new();
        let mut truncated = false;

        if probe.file_size > 0 {
            let mut file = File::open(&probe.path)?;
            let to_read = usize::try_from(probe.file_size.min(self.max_bytes as u64))
                .unwrap_or(self.max_bytes);
            truncated = probe.file_size > to_read as u64;
            raw.resize(to_read, 0);
            let mut offset = 0;
            while offset < to_read {
                if cancel.is_cancelled() {
                    anyhow::bail!("decode cancelled");
                }
                let n = file.read(&mut raw[offset..])?;
                if n == 0 {
                    break;
                }
                offset += n;
            }
            raw.truncate(offset);
        }

        let (encoding, content) = decode_with_charset(&raw);
        let language_hint = probe.extension.clone();
        let subtitle = Some(format!("{} · {}", format_bytes(probe.file_size), encoding));

        let properties = vec![
            PropertyItem::new("Type", "Text"),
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
}
