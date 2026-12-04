mod detect;
mod lexers;

use detect::{resolve_tier1_explicit, resolve_tier2_first_line, resolve_tier3_heuristic};
use lexers::highlight_special;

use std::sync::OnceLock;

use anyhow::{Result, bail};
use glimpse_core::{
    CancelToken, FileProbe, MarkdownBlock, PreviewBody, PreviewDocument, StyledSpan, format_bytes,
};
use two_face::{
    re_exports::syntect::{
        easy::HighlightLines,
        highlighting::{Style, Theme},
        parsing::{SyntaxReference, SyntaxSet},
        util::LinesWithEndings,
    },
    theme::EmbeddedThemeName,
};

pub const DEFAULT_MAX_HIGHLIGHT_LINES: usize = 2000;
/// Maximum byte length of a single line passed into regex-based syntax highlighters.
/// Lines exceeding this limit (e.g. minified 2 MiB JSON/JS bundles) skip per-token highlighting
/// and emit an empty span list so the viewer falls back to zero-copy plain text with 2D virtual
/// scrolling instead of hanging `syntect`.
pub const MAX_HIGHLIGHT_LINE_BYTES: usize = 8 * 1024;

static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
static HIGHLIGHT_THEME: OnceLock<Theme> = OnceLock::new();

pub(crate) fn syntax_set() -> &'static SyntaxSet {
    SYNTAX_SET.get_or_init(two_face::syntax::extra_newlines)
}

fn highlight_theme() -> &'static Theme {
    HIGHLIGHT_THEME.get_or_init(|| {
        let themes = two_face::theme::extra();
        themes[EmbeddedThemeName::InspiredGithub].clone()
    })
}

/// Output of 3-tier syntax detection and highlighting.
#[derive(Debug, Clone)]
pub struct HighlightOutput {
    /// Highlighted spans per line (`None` when content is plain prose with no confident syntax match).
    pub lines: Option<Vec<Vec<StyledSpan>>>,
    /// Human-readable detected language name (e.g. `"Bash"`, `"Rust"`, `"Bash (auto)"`, `"JSON (auto)"`).
    pub language: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SpecialSyntax {
    PowerShell,
    InnoSetup,
    Log,
    Mermaid,
}

pub(crate) enum ResolvedSyntax {
    TwoFace {
        syntax: &'static SyntaxReference,
        label: String,
    },
    Special {
        kind: SpecialSyntax,
        label: String,
    },
}

/// Highlights `content` using a 3-tier language detection pipeline:
/// 1. Explicit fence token / file extension / exact filename (200+ languages via `two-face` `bat` pack
///    + specialized fallbacks for PowerShell, Inno Setup `.iss`, `.log`, and Mermaid).
/// 2. First-line signature detection (`two-face` `find_syntax_by_first_line`: shebangs `#!/bin/bash`,
///    `#!/usr/bin/env python3`, `<?xml`, `<!DOCTYPE html`, Emacs/Vim modelines, etc.).
/// 3. Fast pure-Rust content heuristic auto-detection for `.txt`, extensionless files, and unlabeled
///    Markdown fenced code blocks (labels auto-detected languages as `"<Lang> (auto)"`).
pub fn highlight_auto(
    content: &str,
    hint_ext_or_token: Option<&str>,
    file_name: &str,
    max_lines: usize,
    cancel: &CancelToken,
) -> Result<HighlightOutput> {
    if content.is_empty() {
        return Ok(HighlightOutput {
            lines: None,
            language: None,
        });
    }

    let resolved = resolve_tier1_explicit(hint_ext_or_token, file_name)
        .or_else(|| resolve_tier2_first_line(content))
        .or_else(|| resolve_tier3_heuristic(content));

    let Some(resolved) = resolved else {
        return Ok(HighlightOutput {
            lines: None,
            language: None,
        });
    };

    match resolved {
        ResolvedSyntax::Special { kind, label } => {
            let lines = highlight_special(content, kind, max_lines, cancel)?;
            Ok(HighlightOutput {
                lines: Some(lines),
                language: Some(label),
            })
        }
        ResolvedSyntax::TwoFace { syntax, label } => {
            let lines = highlight_with_two_face(content, syntax, max_lines, cancel)?;
            Ok(HighlightOutput {
                lines: Some(lines),
                language: Some(label),
            })
        }
    }
}

/// Convenience helper for callers that only need highlighted lines.
pub fn highlight_source(
    content: &str,
    hint_ext_or_token: Option<&str>,
    file_name: &str,
    cancel: &CancelToken,
) -> Result<Option<Vec<Vec<StyledSpan>>>> {
    Ok(highlight_auto(
        content,
        hint_ext_or_token,
        file_name,
        DEFAULT_MAX_HIGHLIGHT_LINES,
        cancel,
    )?
    .lines)
}

/// Centralized post-decode syntax enrichment hosted once inside the disposable `glimpse-worker`
/// process. Deduplicates `two-face` across `text`, `markdown`, `html`, and third-party plugins
/// so only ONE `SyntaxSet` ever loads in memory and 100% is reclaimed when the worker exits.
pub fn enrich_document_highlights(
    doc: &mut PreviewDocument,
    probe: &FileProbe,
    cancel: &CancelToken,
) {
    match &mut doc.body {
        PreviewBody::Text {
            content,
            encoding,
            language_hint,
            highlighted_lines,
            total_bytes,
            ..
        } => {
            if highlighted_lines.is_some() {
                return;
            }
            let hint = language_hint.as_deref().or(probe.extension.as_deref());
            if let Ok(hl) = highlight_auto(
                content,
                hint,
                &probe.file_name,
                DEFAULT_MAX_HIGHLIGHT_LINES,
                cancel,
            ) {
                if let Some(lang) = hl.language {
                    *language_hint = Some(lang.clone());
                    doc.subtitle = Some(format!(
                        "{lang} · {} · {encoding}",
                        format_bytes(*total_bytes)
                    ));
                    if let Some(prop) = doc.properties.iter_mut().find(|p| p.label == "Type") {
                        prop.value = lang;
                    }
                }
                *highlighted_lines = hl.lines;
            }
        }
        PreviewBody::Markdown {
            blocks,
            raw_markdown,
            source_highlighted_lines,
            ..
        } => {
            if source_highlighted_lines.is_none() {
                *source_highlighted_lines =
                    highlight_source(raw_markdown, Some("md"), &probe.file_name, cancel)
                        .ok()
                        .flatten();
            }
            enrich_code_blocks(blocks, cancel);
        }
        PreviewBody::Html {
            blocks,
            raw_html,
            source_highlighted_lines,
            link_url,
            ..
        } => {
            if source_highlighted_lines.is_none() && link_url.is_none() && !raw_html.is_empty() {
                *source_highlighted_lines =
                    highlight_source(raw_html, Some("html"), &probe.file_name, cancel)
                        .ok()
                        .flatten();
            }
            enrich_code_blocks(blocks, cancel);
        }
        _ => {}
    }
}

fn enrich_code_blocks(blocks: &mut [MarkdownBlock], cancel: &CancelToken) {
    for block in blocks.iter_mut() {
        if let MarkdownBlock::CodeBlock {
            language,
            code,
            highlighted_lines,
            ..
        } = block
            && highlighted_lines.is_none()
            && !code.is_empty()
            && let Ok(hl) = highlight_auto(
                code,
                language.as_deref(),
                "",
                DEFAULT_MAX_HIGHLIGHT_LINES,
                cancel,
            )
        {
            if language.is_none() {
                *language = hl.language;
            }
            *highlighted_lines = hl.lines;
        }
    }
}

fn highlight_with_two_face(
    content: &str,
    syntax: &'static SyntaxReference,
    max_lines: usize,
    cancel: &CancelToken,
) -> Result<Vec<Vec<StyledSpan>>> {
    let ss = syntax_set();
    let theme = highlight_theme();
    let mut highlighter = HighlightLines::new(syntax, theme);
    let mut lines = Vec::new();

    for raw_line in LinesWithEndings::from(content).take(max_lines) {
        if cancel.is_cancelled() {
            bail!("syntax highlight cancelled");
        }
        if raw_line.len() > MAX_HIGHLIGHT_LINE_BYTES {
            lines.push(Vec::new());
            continue;
        }
        let regions: Vec<(Style, &str)> =
            highlighter.highlight_line(raw_line, ss).unwrap_or_default();
        let mut line_spans = Vec::with_capacity(regions.len());
        for (style, text) in regions {
            let trimmed = text.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                continue;
            }
            let fg = style.foreground;
            let rgb = ((fg.r as u32) << 16) | ((fg.g as u32) << 8) | (fg.b as u32);
            push_span(&mut line_spans, trimmed, rgb);
        }
        lines.push(line_spans);
    }

    Ok(lines)
}

pub(crate) fn push_span(spans: &mut Vec<StyledSpan>, text: &str, rgb: u32) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = spans.last_mut()
        && last.rgb == rgb
    {
        last.text.push_str(text);
        return;
    }
    spans.push(StyledSpan {
        text: text.to_string(),
        rgb,
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lexers::{COL_COMMENT, COL_KEYWORD, COL_VAR};

    #[test]
    fn highlights_bash_toml_typescript_and_powershell_via_two_face_and_fallback() {
        let cancel = CancelToken::new();

        let bash = highlight_auto(
            "export FOO=\"bar\"\necho \"Hello $FOO\"\nif [ -f test.txt ]; then\n  ls -la\nfi\n",
            Some("bash"),
            "",
            100,
            &cancel,
        )
        .unwrap();
        assert_eq!(bash.language.as_deref(), Some("Bash"));
        assert!(bash.lines.as_ref().is_some_and(|l| l.len() >= 4));

        let toml = highlight_auto(
            "[package]\nname = \"glimpse\"\n",
            Some("toml"),
            "Cargo.toml",
            100,
            &cancel,
        )
        .unwrap();
        assert!(toml.lines.is_some());

        let ts = highlight_auto(
            "const n: number = 42;\n",
            Some("ts"),
            "app.ts",
            100,
            &cancel,
        )
        .unwrap();
        assert!(ts.lines.is_some());

        let ps = highlight_auto(
            "Get-ChildItem -Path $env:TEMP\n",
            Some("ps1"),
            "run.ps1",
            100,
            &cancel,
        )
        .unwrap();
        assert_eq!(ps.language.as_deref(), Some("PowerShell"));
        assert!(ps.lines.is_some());
    }

    #[test]
    fn auto_detects_shebang_and_unlabeled_snippets_in_txt_or_fences() {
        let cancel = CancelToken::new();

        // Tier 2: shebang in extensionless or .txt file
        let shebang = highlight_auto(
            "#!/usr/bin/env bash\nset -euo pipefail\necho \"hi\"\n",
            Some("txt"),
            "notes.txt",
            100,
            &cancel,
        )
        .unwrap();
        assert_eq!(shebang.language.as_deref(), Some("Bash"));
        assert!(shebang.lines.is_some());

        // Tier 3: bash commands without shebang or language tag
        let unlabeled_bash = highlight_auto(
            "export RUST_LOG=info\ncargo build --release\ngit status && echo \"done\"\n",
            None,
            "",
            100,
            &cancel,
        )
        .unwrap();
        assert_eq!(unlabeled_bash.language.as_deref(), Some("Bash (auto)"));
        assert!(unlabeled_bash.lines.is_some());

        // Tier 3: JSON in .txt
        let json_txt = highlight_auto(
            "{\n  \"name\": \"glimpse\",\n  \"fast\": true\n}\n",
            Some("txt"),
            "payload.txt",
            100,
            &cancel,
        )
        .unwrap();
        assert_eq!(json_txt.language.as_deref(), Some("JSON (auto)"));
        assert!(json_txt.lines.is_some());

        // Plain English/Chinese prose stays unhighlighted (no false positives)
        let prose = highlight_auto(
            "Hello world!\n这是一段普通笔记，用来记录今天的待办事项。\n记得买牛奶。\n",
            Some("txt"),
            "notes.txt",
            100,
            &cancel,
        )
        .unwrap();
        assert!(prose.language.is_none());
        assert!(prose.lines.is_none());
    }

    #[test]
    fn highlights_mermaid_source() {
        let cancel = CancelToken::new();
        let mmd = highlight_auto(
            "flowchart LR\n  %% comment\n  A[Start] --> B[End]\n",
            Some("mermaid"),
            "",
            100,
            &cancel,
        )
        .unwrap();
        assert_eq!(mmd.language.as_deref(), Some("Mermaid"));
        let lines = mmd.lines.unwrap();
        assert_eq!(lines.len(), 3);
        assert!(
            lines[0]
                .iter()
                .any(|s| s.text == "flowchart" && s.rgb == COL_KEYWORD)
        );
        assert!(lines[1].iter().any(|s| s.rgb == COL_COMMENT));
        assert!(lines[2].iter().any(|s| s.text == "-->" && s.rgb == COL_VAR));
    }

    #[test]
    fn enriches_text_markdown_and_html_documents() {
        use std::path::PathBuf;

        let cancel = CancelToken::new();
        let probe = FileProbe {
            path: PathBuf::from("demo.rs"),
            file_name: "demo.rs".into(),
            is_dir: false,
            file_size: 32,
            modified: None,
            extension: Some("rs".into()),
            mime: None,
            header_bytes: Vec::new(),
        };

        let mut text_doc = PreviewDocument {
            title: "demo.rs".into(),
            subtitle: None,
            decoder_id: "dev.glimpse.text".into(),
            body: PreviewBody::Text {
                content: "pub fn ok() -> bool { true }\n".into(),
                encoding: "UTF-8".into(),
                language_hint: Some("rs".into()),
                highlighted_lines: None,
                truncated: false,
                total_bytes: 29,
            },
            properties: vec![glimpse_core::PropertyItem::new("Type", "rs")],
            actions: Vec::new(),
        };
        enrich_document_highlights(&mut text_doc, &probe, &cancel);
        match &text_doc.body {
            PreviewBody::Text {
                highlighted_lines,
                language_hint,
                ..
            } => {
                assert_eq!(language_hint.as_deref(), Some("Rust"));
                assert!(highlighted_lines.as_ref().is_some_and(|l| !l.is_empty()));
            }
            other => panic!("expected Text, got {other:?}"),
        }

        let mut md_doc = PreviewDocument {
            title: "README.md".into(),
            subtitle: None,
            decoder_id: "dev.glimpse.markdown".into(),
            body: PreviewBody::Markdown {
                blocks: vec![MarkdownBlock::CodeBlock {
                    language: None,
                    code: "export APP=glimpse\ncargo build --release\ngit status && echo ok\n"
                        .into(),
                    highlighted_lines: None,
                    rendered_svg: None,
                    render_error: None,
                }],
                raw_markdown: "# Hi\n```sh\necho hi\n```\n".into(),
                source_highlighted_lines: None,
                truncated: false,
            },
            properties: Vec::new(),
            actions: Vec::new(),
        };
        let md_probe = FileProbe {
            file_name: "README.md".into(),
            extension: Some("md".into()),
            ..probe
        };
        enrich_document_highlights(&mut md_doc, &md_probe, &cancel);
        match &md_doc.body {
            PreviewBody::Markdown {
                blocks,
                source_highlighted_lines,
                ..
            } => {
                assert!(source_highlighted_lines.is_some());
                match &blocks[0] {
                    MarkdownBlock::CodeBlock {
                        language,
                        highlighted_lines,
                        ..
                    } => {
                        assert_eq!(language.as_deref(), Some("Bash (auto)"));
                        assert!(highlighted_lines.is_some());
                    }
                    other => panic!("expected CodeBlock, got {other:?}"),
                }
            }
            other => panic!("expected Markdown, got {other:?}"),
        }
    }

    #[test]
    fn skips_tokenizing_oversized_minified_lines_without_hanging() {
        let cancel = CancelToken::new();
        let minified = format!(
            "[{}]",
            r#"{"id":1,"name":"glimpse","tags":["fast","vector"]},"#.repeat(10_000)
        );
        assert!(minified.len() > 500_000);
        let started = std::time::Instant::now();
        let out = highlight_auto(&minified, Some("json"), "big.min.json", 2000, &cancel).unwrap();
        assert!(
            started.elapsed().as_millis() < 500,
            "minified JSON took too long: {:?}",
            started.elapsed()
        );
        assert_eq!(out.language.as_deref(), Some("JSON"));
        let lines = out.lines.expect("should return per-line vector");
        assert_eq!(lines.len(), 1);
        assert!(
            lines[0].is_empty(),
            "oversized minified line should emit empty span list so viewer uses zero-copy plain text"
        );
    }
}
