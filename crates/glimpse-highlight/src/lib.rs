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

pub const DEFAULT_MAX_HIGHLIGHT_LINES: usize = 400;

// GitHub-Light-harmonized semantic palette for specialized fallbacks (PowerShell, Inno Setup, Log, Mermaid).
const COL_TEXT: u32 = 0x24292F;
const COL_COMMENT: u32 = 0x6A737D;
const COL_SECTION: u32 = 0x6F42C1;
const COL_KEY: u32 = 0x005CC5;
const COL_KEYWORD: u32 = 0xCF222E;
const COL_STRING: u32 = 0x116329;
const COL_NUMBER: u32 = 0x953800;
const COL_VAR: u32 = 0x8250DF;
const COL_PUNCT: u32 = 0x57606A;
const COL_WARN: u32 = 0x9A6700;

static SYNTAX_SET: OnceLock<SyntaxSet> = OnceLock::new();
static HIGHLIGHT_THEME: OnceLock<Theme> = OnceLock::new();

fn syntax_set() -> &'static SyntaxSet {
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
enum SpecialSyntax {
    PowerShell,
    InnoSetup,
    Log,
    Mermaid,
}

enum ResolvedSyntax {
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

fn friendly_syntax_name(name: &str) -> String {
    match name {
        "Bourne Again Shell (bash)" | "Shell-Unix-Generic" => "Bash".to_string(),
        "JavaScript (Babel)" => "JavaScript".to_string(),
        "C++" => "C++".to_string(),
        other => other.to_string(),
    }
}

fn is_plain_text_syntax(syntax: &SyntaxReference) -> bool {
    syntax.name.eq_ignore_ascii_case("Plain Text")
}

fn normalize_token(raw: &str) -> &str {
    let token = raw.trim().trim_start_matches('.');
    match token.to_ascii_lowercase().as_str() {
        // Shell family — ensure bash/sh/zsh/shell/console/shellsession ALWAYS resolve crisply!
        "sh" | "bash" | "zsh" | "ksh" | "ash" | "shell" | "shellscript" | "shell-script"
        | "console" | "shellsession" | "terminal" => "sh",
        "js" | "javascript" | "mjs" | "cjs" => "js",
        "jsx" => "jsx",
        "ts" | "typescript" | "mts" | "cts" => "ts",
        "tsx" => "tsx",
        "py" | "python" | "python3" | "pyi" => "py",
        "rs" | "rust" => "rs",
        "rb" | "ruby" => "rb",
        "cs" | "csharp" | "c#" => "cs",
        "cpp" | "c++" | "cxx" | "cc" | "hpp" | "hxx" => "cpp",
        "yml" | "yaml" => "yaml",
        "jsonl" | "ndjson" | "jsonlines" | "jsonc" | "json5" => "json",
        "md" | "markdown" | "mdx" | "mdown" | "mkd" => "md",
        "htm" | "xhtml" => "html",
        "xaml" | "csproj" | "plist" | "svg" => "xml",
        "docker" | "dockerfile" => "Dockerfile",
        "make" | "makefile" => "Makefile",
        "dosini" | "cfg" | "conf" | "cnf" | "env" | "dotenv" | "editorconfig" | "gitconfig"
        | "npmrc" | "properties" | "service" | "socket" | "timer" | "desktop" | "inf" | "reg" => {
            "ini"
        }
        "batch" | "cmd" | "bat" => "bat",
        "patch" | "diff" => "diff",
        "gql" => "graphql",
        "tf" => "hcl",
        "kts" | "gradle" => "kt",
        _ => token,
    }
}

fn resolve_tier1_explicit(
    hint_ext_or_token: Option<&str>,
    file_name: &str,
) -> Option<ResolvedSyntax> {
    let ss = syntax_set();
    let lower_name = file_name.to_ascii_lowercase();
    let raw_hint = hint_ext_or_token.map(str::trim).filter(|s| !s.is_empty());

    // Skip explicit `.txt` / `"text"` / `"plaintext"` so Tier 2/3 can auto-detect embedded code!
    if let Some(h) = raw_hint
        && matches!(
            h.to_ascii_lowercase().as_str(),
            "txt" | "text" | "plain" | "plaintext"
        )
    {
        return None;
    }

    // Specialized fallbacks (excluded in two-face fancy mode or specialized syntax).
    if let Some(h) = raw_hint {
        match h.to_ascii_lowercase().as_str() {
            "ps1" | "psm1" | "psd1" | "powershell" | "pwsh" | "ps" => {
                return Some(ResolvedSyntax::Special {
                    kind: SpecialSyntax::PowerShell,
                    label: "PowerShell".to_string(),
                });
            }
            "iss" | "innosetup" => {
                return Some(ResolvedSyntax::Special {
                    kind: SpecialSyntax::InnoSetup,
                    label: "Inno Setup".to_string(),
                });
            }
            "log" => {
                return Some(ResolvedSyntax::Special {
                    kind: SpecialSyntax::Log,
                    label: "Log".to_string(),
                });
            }
            "mermaid" | "mmd" => {
                return Some(ResolvedSyntax::Special {
                    kind: SpecialSyntax::Mermaid,
                    label: "Mermaid".to_string(),
                });
            }
            _ => {}
        }
    }

    // Exact well-known filenames (Dockerfile, Makefile, .bashrc, Cargo.lock, .env, etc.)
    if !lower_name.is_empty() {
        if (lower_name == "dockerfile" || lower_name.starts_with("dockerfile."))
            && let Some(syn) = ss
                .find_syntax_by_name("Dockerfile")
                .or_else(|| ss.find_syntax_by_token("Dockerfile"))
        {
            return Some(ResolvedSyntax::TwoFace {
                syntax: syn,
                label: "Dockerfile".to_string(),
            });
        }
        if matches!(
            lower_name.as_str(),
            "cargo.lock" | "poetry.lock" | "pipfile"
        ) && let Some(syn) = ss.find_syntax_by_extension("toml")
        {
            return Some(ResolvedSyntax::TwoFace {
                syntax: syn,
                label: "TOML".to_string(),
            });
        }
        if matches!(
            lower_name.as_str(),
            ".bashrc" | ".zshrc" | ".profile" | ".bash_profile" | ".bash_aliases" | "gradlew"
        ) && let Some(syn) = ss.find_syntax_by_extension("sh")
        {
            return Some(ResolvedSyntax::TwoFace {
                syntax: syn,
                label: "Bash".to_string(),
            });
        }
        if (lower_name == ".env" || lower_name.starts_with(".env."))
            && let Some(syn) = ss.find_syntax_by_extension("ini")
        {
            return Some(ResolvedSyntax::TwoFace {
                syntax: syn,
                label: "Dotenv".to_string(),
            });
        }
        if !lower_name.ends_with(".txt")
            && let Ok(Some(syn)) = ss.find_syntax_for_file(file_name)
            && !is_plain_text_syntax(syn)
        {
            return Some(ResolvedSyntax::TwoFace {
                syntax: syn,
                label: friendly_syntax_name(&syn.name),
            });
        }
    }

    // Lookup by normalized extension or token across two-face's 200+ bundled syntaxes.
    if let Some(h) = raw_hint {
        let norm = normalize_token(h);
        let found = ss
            .find_syntax_by_extension(norm)
            .or_else(|| ss.find_syntax_by_token(norm))
            .or_else(|| ss.find_syntax_by_extension(h))
            .or_else(|| ss.find_syntax_by_token(h));
        if let Some(syn) = found
            && !is_plain_text_syntax(syn)
        {
            return Some(ResolvedSyntax::TwoFace {
                syntax: syn,
                label: friendly_syntax_name(&syn.name),
            });
        }
    }

    None
}

fn resolve_tier2_first_line(content: &str) -> Option<ResolvedSyntax> {
    let first_line = content.lines().next()?.trim_start_matches('\u{FEFF}');
    if first_line.is_empty() {
        return None;
    }

    let lower = first_line.to_ascii_lowercase();
    if lower.starts_with("#!") && (lower.contains("pwsh") || lower.contains("powershell")) {
        return Some(ResolvedSyntax::Special {
            kind: SpecialSyntax::PowerShell,
            label: "PowerShell (shebang)".to_string(),
        });
    }

    let ss = syntax_set();
    if let Some(syn) = ss.find_syntax_by_first_line(first_line)
        && !is_plain_text_syntax(syn)
    {
        return Some(ResolvedSyntax::TwoFace {
            syntax: syn,
            label: friendly_syntax_name(&syn.name),
        });
    }

    None
}

fn resolve_tier3_heuristic(content: &str) -> Option<ResolvedSyntax> {
    let sample_end = content
        .char_indices()
        .take_while(|(i, _)| *i < 4096)
        .last()
        .map(|(i, ch)| i + ch.len_utf8())
        .unwrap_or(0);
    let sample = &content[..sample_end];

    let lines: Vec<&str> = sample
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .take(40)
        .collect();
    if lines.is_empty() {
        return None;
    }

    let first = lines[0].trim_start_matches('\u{FEFF}');

    // 1. Mermaid diagram header
    let first_non_comment = lines
        .iter()
        .copied()
        .find(|l| !l.starts_with("%%"))
        .unwrap_or(first);
    let mmd_head = first_non_comment.to_ascii_lowercase();
    if [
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
    .any(|p| mmd_head.starts_with(p))
    {
        return Some(ResolvedSyntax::Special {
            kind: SpecialSyntax::Mermaid,
            label: "Mermaid (auto)".to_string(),
        });
    }

    // 2. Diff / unified patch
    if lines.iter().any(|l| l.starts_with("diff --git "))
        || (lines.iter().any(|l| l.starts_with("--- "))
            && lines.iter().any(|l| l.starts_with("+++ "))
            && lines.iter().any(|l| l.starts_with("@@ ")))
    {
        return resolve_two_face_auto("diff", "Diff");
    }

    // 3. JSON object / array
    if (first.starts_with('{') || first.starts_with('['))
        && sample.contains("\":")
        && (sample.trim_end().ends_with('}')
            || sample.trim_end().ends_with(']')
            || lines.len() >= 2)
    {
        return resolve_two_face_auto("json", "JSON");
    }

    // 4. HTML / XML
    let lower_sample = sample.to_ascii_lowercase();
    if lower_sample.contains("<!doctype html")
        || lower_sample.contains("<html")
        || (lower_sample.contains("<head>") && lower_sample.contains("<body>"))
        || (lower_sample.contains("<div") && lower_sample.contains("</div>"))
    {
        return resolve_two_face_auto("html", "HTML");
    }
    if first.starts_with("<?xml")
        || (first.starts_with('<') && first.ends_with('>') && sample.contains("</"))
    {
        return resolve_two_face_auto("xml", "XML");
    }

    // 5. Dockerfile
    if lines.iter().any(|l| l.starts_with("FROM "))
        && lines.iter().any(|l| {
            l.starts_with("RUN ")
                || l.starts_with("COPY ")
                || l.starts_with("WORKDIR ")
                || l.starts_with("CMD ")
                || l.starts_with("ENTRYPOINT ")
        })
    {
        return resolve_two_face_auto("Dockerfile", "Dockerfile");
    }

    // 6. Score-based detection across common languages
    let mut score_bash = 0i32;
    let mut score_ps = 0i32;
    let mut score_sql = 0i32;
    let mut score_rust = 0i32;
    let mut score_py = 0i32;
    let mut score_ts = 0i32;
    let mut score_js = 0i32;
    let mut score_go = 0i32;
    let mut score_cpp = 0i32;
    let mut score_toml = 0i32;
    let mut score_yaml = 0i32;
    let mut score_ini = 0i32;
    let mut score_log = 0i32;

    for &line in &lines {
        let low = line.to_ascii_lowercase();

        // Bash / POSIX shell
        if line.starts_with("export ")
            || line.starts_with("set -")
            || line.starts_with("if [")
            || line.starts_with("if [[")
            || line.starts_with("echo ")
            || line.starts_with("mkdir ")
            || line.starts_with("chmod ")
            || line.starts_with("curl ")
            || line.starts_with("sudo ")
            || line.starts_with("apt-get ")
            || line.starts_with("cargo ")
            || line.starts_with("git ")
            || line.starts_with("docker ")
            || line.starts_with("npm ")
            || line.starts_with("pnpm ")
            || line.starts_with("cd ")
            || line.starts_with("rm -")
            || line.starts_with("cp ")
            || line.starts_with("mv ")
            || line.starts_with("grep ")
            || line.starts_with("sed ")
            || line.starts_with("awk ")
            || line == "fi"
            || line == "done"
            || line == "then"
            || line.ends_with("; then")
            || line.ends_with("; do")
        {
            score_bash += 2;
        }
        if line.contains("$(")
            || line.contains("${")
            || line.contains(" | ")
            || line.contains(" && ")
        {
            score_bash += 1;
        }

        // PowerShell
        if low.contains("write-host")
            || low.contains("get-childitem")
            || low.contains("new-item")
            || low.contains("copy-item")
            || low.contains("set-location")
            || low.contains("invoke-webrequest")
            || low.contains("$env:")
            || low.contains("param(")
        {
            score_ps += 3;
        }

        // SQL
        if (low.starts_with("select ")
            && (low.contains(" from ")
                || lines
                    .iter()
                    .any(|x| x.to_ascii_lowercase().starts_with("from "))))
            || low.starts_with("create table ")
            || low.starts_with("insert into ")
            || low.starts_with("alter table ")
            || low.starts_with("delete from ")
            || low.starts_with("drop table ")
            || low.starts_with("update ")
        {
            score_sql += 3;
        }

        // Rust
        if line.starts_with("fn ")
            || line.starts_with("pub fn ")
            || line.starts_with("pub struct ")
            || line.starts_with("struct ")
            || line.starts_with("impl ")
            || line.starts_with("use std::")
            || line.starts_with("#[derive(")
            || line.contains("let mut ")
        {
            score_rust += 3;
        }

        // Python
        if (line.starts_with("def ") && line.ends_with(':'))
            || (line.starts_with("class ") && line.ends_with(':'))
            || line.starts_with("from ") && line.contains(" import ")
            || line.starts_with("import ") && !line.contains('{') && !line.ends_with(';')
            || line.starts_with("elif ")
            || line.starts_with("if __name__ ==")
        {
            score_py += 3;
        }

        // TypeScript / JavaScript
        if line.starts_with("interface ")
            || (line.starts_with("type ") && line.contains(" = "))
            || line.contains(": string")
            || line.contains(": number")
            || line.contains(": boolean")
        {
            score_ts += 3;
        }
        if line.starts_with("const ")
            || line.starts_with("export default ")
            || line.starts_with("export function ")
            || line.starts_with("function ")
            || line.starts_with("import {")
            || line.contains("console.log(")
            || line.contains(" => {")
        {
            score_js += 2;
            score_ts += 1;
        }

        // Go
        if line.starts_with("package ")
            || line.starts_with("func ")
            || line.contains("fmt.Println")
            || line.contains(" := ")
        {
            score_go += 3;
        }

        // C / C++
        if line.starts_with("#include <")
            || line.starts_with("#include \"")
            || line.contains("std::")
            || line.contains("int main(")
            || line.contains("printf(")
        {
            score_cpp += 3;
        }

        // TOML vs INI vs YAML
        if line.starts_with('[') && line.ends_with(']') && !line.contains(' ') {
            score_toml += 2;
            score_ini += 2;
        }
        if let Some((k, v)) = line.split_once(" = ")
            && !k.contains(' ')
            && (v.starts_with('"') || v.starts_with('[') || v == "true" || v == "false")
        {
            score_toml += 2;
        }
        if line.starts_with(';') {
            score_ini += 2;
        }
        if let Some((k, v)) = line.split_once(": ")
            && !k.is_empty()
            && !k.contains(' ')
            && !k.starts_with('"')
            && !v.ends_with(';')
            && !v.ends_with('{')
        {
            score_yaml += 1;
        }

        // Structured log lines
        if line.contains("[ERROR]")
            || line.contains("[WARN]")
            || line.contains("[INFO]")
            || line.contains("[DEBUG]")
            || (line.len() > 20
                && line.as_bytes().get(4) == Some(&b'-')
                && line.as_bytes().get(7) == Some(&b'-')
                && (line.contains(" INFO ") || line.contains(" WARN ") || line.contains(" ERROR ")))
        {
            score_log += 2;
        }
    }

    let candidates = [
        (score_rust, "rs", "Rust"),
        (score_py, "py", "Python"),
        (score_ts, "ts", "TypeScript"),
        (score_js, "js", "JavaScript"),
        (score_go, "go", "Go"),
        (score_cpp, "cpp", "C++"),
        (score_sql, "sql", "SQL"),
        (score_ps, "__ps__", "PowerShell"),
        (score_bash, "sh", "Bash"),
        (score_toml, "toml", "TOML"),
        (score_ini, "ini", "INI"),
        (score_yaml, "yaml", "YAML"),
        (score_log, "__log__", "Log"),
    ];

    let (best_score, ext, label) = candidates.into_iter().max_by_key(|(score, _, _)| *score)?;

    // Require strong confidence (>= 3, or >= 4 for YAML/Bash to prevent prose false positives)
    let threshold = match ext {
        "yaml" => 4,
        _ => 3,
    };
    if best_score < threshold {
        return None;
    }

    match ext {
        "__ps__" => Some(ResolvedSyntax::Special {
            kind: SpecialSyntax::PowerShell,
            label: format!("{label} (auto)"),
        }),
        "__log__" => Some(ResolvedSyntax::Special {
            kind: SpecialSyntax::Log,
            label: format!("{label} (auto)"),
        }),
        other => resolve_two_face_auto(other, label),
    }
}

fn resolve_two_face_auto(token: &str, label: &str) -> Option<ResolvedSyntax> {
    let ss = syntax_set();
    let syn = ss
        .find_syntax_by_extension(token)
        .or_else(|| ss.find_syntax_by_token(token))
        .or_else(|| ss.find_syntax_by_name(token))?;
    if is_plain_text_syntax(syn) {
        return None;
    }
    Some(ResolvedSyntax::TwoFace {
        syntax: syn,
        label: format!("{label} (auto)"),
    })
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

fn highlight_special(
    content: &str,
    kind: SpecialSyntax,
    max_lines: usize,
    cancel: &CancelToken,
) -> Result<Vec<Vec<StyledSpan>>> {
    let mut out = Vec::new();
    for line in content.lines().take(max_lines) {
        if cancel.is_cancelled() {
            bail!("special syntax highlight cancelled");
        }
        let spans = match kind {
            SpecialSyntax::PowerShell => highlight_powershell_line(line),
            SpecialSyntax::InnoSetup => highlight_inno_setup_line(line),
            SpecialSyntax::Log => highlight_log_line(line),
            SpecialSyntax::Mermaid => highlight_mermaid_line(line),
        };
        out.push(spans);
    }
    Ok(out)
}

fn push_span(spans: &mut Vec<StyledSpan>, text: &str, rgb: u32) {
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

fn find_unquoted(s: &str, needle: char) -> Option<usize> {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        match ch {
            '"' => in_double = true,
            '\'' => in_single = true,
            c if c == needle => return Some(idx),
            _ => {}
        }
    }
    None
}

fn split_comment<'a>(line: &'a str, markers: &[&str]) -> (&'a str, &'a str) {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
            continue;
        }
        if in_single {
            if ch == '\'' {
                in_single = false;
            }
            continue;
        }
        if ch == '"' {
            in_double = true;
            continue;
        }
        if ch == '\'' {
            in_single = true;
            continue;
        }
        let rest = &line[idx..];
        for &m in markers {
            if rest.starts_with(m) {
                return (&line[..idx], rest);
            }
        }
    }
    (line, "")
}

fn looks_like_number_or_date(tok: &str) -> bool {
    let s = tok.trim_start_matches(['+', '-']);
    if s.is_empty() || !s.as_bytes()[0].is_ascii_digit() {
        return false;
    }
    s.bytes().all(|b| {
        b.is_ascii_hexdigit()
            || matches!(
                b,
                b'.' | b'_' | b'-' | b':' | b'T' | b'Z' | b'x' | b'o' | b'b' | b'e' | b'E' | b'%'
            )
    })
}

fn highlight_string_with_braces(quoted: &str, spans: &mut Vec<StyledSpan>) {
    let mut pos = 0;
    while pos < quoted.len() {
        if let Some(rel_open) = quoted[pos..].find('{') {
            let open = pos + rel_open;
            if open > pos {
                push_span(spans, &quoted[pos..open], COL_STRING);
            }
            if let Some(rel_close) = quoted[open..].find('}') {
                let close = open + rel_close + 1;
                push_span(spans, &quoted[open..close], COL_VAR);
                pos = close;
            } else {
                push_span(spans, &quoted[open..], COL_STRING);
                break;
            }
        } else {
            push_span(spans, &quoted[pos..], COL_STRING);
            break;
        }
    }
}

fn highlight_value_tokens(s: &str, spans: &mut Vec<StyledSpan>, highlight_braces_as_var: bool) {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = s[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            let start = i;
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = s[i..].chars().next().unwrap();
                if c.is_whitespace() {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            push_span(spans, &s[start..i], COL_TEXT);
            continue;
        }
        if ch == '"' || ch == '\'' {
            let quote = ch;
            let start = i;
            i += 1;
            let mut esc = false;
            while i < bytes.len() {
                let c = s[i..].chars().next().unwrap();
                i += c.len_utf8();
                if esc {
                    esc = false;
                } else if c == '\\' && quote == '"' {
                    esc = true;
                } else if c == quote {
                    break;
                }
            }
            let quoted = &s[start..i];
            if highlight_braces_as_var && quoted.contains('{') {
                highlight_string_with_braces(quoted, spans);
            } else {
                push_span(spans, quoted, COL_STRING);
            }
            continue;
        }
        if highlight_braces_as_var && ch == '{' {
            let start = i;
            if let Some(rel_end) = s[i..].find('}') {
                i += rel_end + 1;
                push_span(spans, &s[start..i], COL_VAR);
                continue;
            }
        }
        if matches!(
            ch,
            '[' | ']' | '{' | '}' | ',' | ':' | '=' | ';' | '(' | ')'
        ) {
            push_span(spans, &s[i..i + 1], COL_PUNCT);
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() {
            let c = s[i..].chars().next().unwrap();
            if c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\'' | '[' | ']' | '{' | '}' | ',' | ';' | '(' | ')' | '='
                )
            {
                break;
            }
            i += c.len_utf8();
        }
        let tok = &s[start..i];
        let lower = tok.to_ascii_lowercase();
        let color = if matches!(lower.as_str(), "true" | "false" | "yes" | "no" | "null") {
            COL_KEYWORD
        } else if looks_like_number_or_date(tok) {
            COL_NUMBER
        } else {
            COL_TEXT
        };
        push_span(spans, tok, color);
    }
}

fn highlight_inno_setup_line(line: &str) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let trimmed_start = line.trim_start();
    let lead_len = line.len() - trimmed_start.len();

    if let Some(after_hash) = trimmed_start.strip_prefix('#') {
        let directive_end = after_hash
            .find(|c: char| c.is_whitespace())
            .unwrap_or(after_hash.len());
        let directive = &after_hash[..directive_end];
        if matches!(
            directive.to_ascii_lowercase().as_str(),
            "define" | "include" | "if" | "ifdef" | "ifndef" | "else" | "elif" | "endif" | "pragma"
        ) {
            push_span(&mut spans, &line[..lead_len], COL_TEXT);
            push_span(&mut spans, &trimmed_start[..1 + directive_end], COL_KEYWORD);
            highlight_value_tokens(&trimmed_start[1 + directive_end..], &mut spans, true);
            return spans;
        }
    }

    if trimmed_start.starts_with(';') || trimmed_start.starts_with("//") {
        push_span(&mut spans, line, COL_COMMENT);
        return spans;
    }

    let trimmed = trimmed_start.trim_end();
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        push_span(&mut spans, &line[..lead_len], COL_TEXT);
        push_span(&mut spans, &line[lead_len..], COL_SECTION);
        return spans;
    }

    if let Some(colon) = find_unquoted(trimmed_start, ':')
        && find_unquoted(trimmed_start, '=').is_none_or(|eq| colon < eq)
        && trimmed_start[..colon]
            .trim()
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !trimmed_start[..colon].trim().is_empty()
    {
        push_span(&mut spans, &line[..lead_len], COL_TEXT);
        for (idx, seg) in trimmed_start.split(';').enumerate() {
            if idx > 0 {
                push_span(&mut spans, ";", COL_PUNCT);
            }
            if let Some(c) = find_unquoted(seg, ':') {
                push_span(&mut spans, &seg[..c], COL_KEY);
                push_span(&mut spans, ":", COL_PUNCT);
                highlight_value_tokens(&seg[c + 1..], &mut spans, true);
            } else {
                highlight_value_tokens(seg, &mut spans, true);
            }
        }
        return spans;
    }

    if let Some(eq) = find_unquoted(line, '=') {
        push_span(&mut spans, &line[..eq], COL_KEY);
        push_span(&mut spans, "=", COL_PUNCT);
        highlight_value_tokens(&line[eq + 1..], &mut spans, true);
        return spans;
    }

    highlight_value_tokens(line, &mut spans, true);
    spans
}

fn highlight_powershell_line(line: &str) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let (code, comment) = split_comment(line, &["#"]);
    let bytes = code.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let ch = code[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            let start = i;
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = code[i..].chars().next().unwrap();
                if c.is_whitespace() {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            push_span(&mut spans, &code[start..i], COL_TEXT);
            continue;
        }
        if ch == '"' || ch == '\'' {
            let q = ch;
            let start = i;
            i += 1;
            let mut esc = false;
            while i < bytes.len() {
                let c = code[i..].chars().next().unwrap();
                i += c.len_utf8();
                if esc {
                    esc = false;
                } else if c == '`' && q == '"' {
                    esc = true;
                } else if c == q {
                    break;
                }
            }
            push_span(&mut spans, &code[start..i], COL_STRING);
            continue;
        }
        if ch == '$' {
            let start = i;
            i += 1;
            while i < bytes.len() {
                let c = code[i..].chars().next().unwrap();
                if c.is_ascii_alphanumeric() || matches!(c, '_' | ':') {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            push_span(&mut spans, &code[start..i], COL_VAR);
            continue;
        }
        if matches!(
            ch,
            '{' | '}' | '(' | ')' | '[' | ']' | '|' | ',' | ';' | '='
        ) {
            push_span(&mut spans, &code[i..i + 1], COL_PUNCT);
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() {
            let c = code[i..].chars().next().unwrap();
            if c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\'' | '$' | '{' | '}' | '(' | ')' | '[' | ']' | '|' | ',' | ';' | '='
                )
            {
                break;
            }
            i += c.len_utf8();
        }
        let tok = &code[start..i];
        let lower = tok.to_ascii_lowercase();
        let color = if matches!(
            lower.as_str(),
            "function"
                | "param"
                | "if"
                | "else"
                | "elseif"
                | "foreach"
                | "for"
                | "while"
                | "switch"
                | "try"
                | "catch"
                | "finally"
                | "return"
                | "throw"
                | "class"
                | "using"
                | "begin"
                | "process"
                | "end"
        ) {
            COL_KEYWORD
        } else if tok.starts_with('-') && tok.len() > 1 {
            COL_KEY
        } else if tok.contains('-')
            && tok.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
            && tok.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        {
            COL_SECTION
        } else if looks_like_number_or_date(tok) {
            COL_NUMBER
        } else {
            COL_TEXT
        };
        push_span(&mut spans, tok, color);
    }

    push_span(&mut spans, comment, COL_COMMENT);
    spans
}

fn highlight_log_line(line: &str) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let mut i = 0;
    let bytes = line.as_bytes();
    while i < bytes.len() {
        let ch = line[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            let start = i;
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = line[i..].chars().next().unwrap();
                if c.is_whitespace() {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            push_span(&mut spans, &line[start..i], COL_TEXT);
            continue;
        }
        if ch == '['
            && let Some(rel_end) = line[i..].find(']')
        {
            let tag = &line[i..i + rel_end + 1];
            let upper = tag.to_ascii_uppercase();
            let color = if upper.contains("ERROR") || upper.contains("FATAL") {
                COL_KEYWORD
            } else if upper.contains("WARN") {
                COL_WARN
            } else if upper.contains("INFO") {
                COL_KEY
            } else if upper.contains("DEBUG") || upper.contains("TRACE") {
                COL_COMMENT
            } else {
                COL_SECTION
            };
            push_span(&mut spans, tag, color);
            i += rel_end + 1;
            continue;
        }
        if ch == '"' {
            let start = i;
            i += 1;
            let mut esc = false;
            while i < bytes.len() {
                let c = line[i..].chars().next().unwrap();
                i += c.len_utf8();
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    break;
                }
            }
            push_span(&mut spans, &line[start..i], COL_STRING);
            continue;
        }
        let start = i;
        while i < bytes.len() {
            let c = line[i..].chars().next().unwrap();
            if c.is_whitespace() || c == '[' || c == '"' {
                break;
            }
            i += c.len_utf8();
        }
        let tok = &line[start..i];
        let upper = tok.trim_end_matches(':').to_ascii_uppercase();
        let color = match upper.as_str() {
            "ERROR" | "FATAL" | "PANIC" | "FAIL" | "FAILED" => COL_KEYWORD,
            "WARN" | "WARNING" => COL_WARN,
            "INFO" | "OK" => COL_KEY,
            "DEBUG" | "TRACE" => COL_COMMENT,
            _ if looks_like_number_or_date(tok) => COL_NUMBER,
            _ => COL_TEXT,
        };
        push_span(&mut spans, tok, color);
    }
    spans
}

fn highlight_mermaid_line(line: &str) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let (code, comment) = split_comment(line, &["%%"]);
    let bytes = code.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        let ch = code[i..].chars().next().unwrap();
        if ch.is_whitespace() {
            let start = i;
            i += ch.len_utf8();
            while i < bytes.len() {
                let c = code[i..].chars().next().unwrap();
                if c.is_whitespace() {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            push_span(&mut spans, &code[start..i], COL_TEXT);
            continue;
        }
        if ch == '"' {
            let start = i;
            i += 1;
            let mut esc = false;
            while i < bytes.len() {
                let c = code[i..].chars().next().unwrap();
                i += c.len_utf8();
                if esc {
                    esc = false;
                } else if c == '\\' {
                    esc = true;
                } else if c == '"' {
                    break;
                }
            }
            push_span(&mut spans, &code[start..i], COL_STRING);
            continue;
        }
        // Arrows & connectors (`-->`, `-.->`, `==>`, `-->>`, `->>`, `---`, `<-->`)
        let rest = &code[i..];
        let arrow = [
            "-.->", "<-->", "-->>", "==>", "-->", "->>", "---", "-.-", "==", ":::",
        ]
        .iter()
        .copied()
        .find(|a| rest.starts_with(a));
        if let Some(a) = arrow {
            push_span(&mut spans, a, COL_VAR);
            i += a.len();
            continue;
        }
        if matches!(ch, '[' | ']' | '(' | ')' | '{' | '}' | '|' | ':' | ';') {
            push_span(&mut spans, &code[i..i + 1], COL_PUNCT);
            i += 1;
            continue;
        }
        let start = i;
        while i < bytes.len() {
            let c = code[i..].chars().next().unwrap();
            if c.is_whitespace()
                || matches!(
                    c,
                    '"' | '['
                        | ']'
                        | '('
                        | ')'
                        | '{'
                        | '}'
                        | '|'
                        | ':'
                        | ';'
                        | '-'
                        | '='
                        | '<'
                        | '>'
                )
            {
                break;
            }
            i += c.len_utf8();
        }
        if start == i {
            push_span(&mut spans, &code[i..i + ch.len_utf8()], COL_PUNCT);
            i += ch.len_utf8();
            continue;
        }
        let tok = &code[start..i];
        let lower = tok.to_ascii_lowercase();
        let color = if matches!(
            lower.as_str(),
            "flowchart"
                | "graph"
                | "sequencediagram"
                | "classdiagram"
                | "statediagram"
                | "statediagram-v2"
                | "erdiagram"
                | "gantt"
                | "pie"
                | "mindmap"
                | "gitgraph"
                | "timeline"
                | "journey"
                | "subgraph"
                | "end"
                | "participant"
                | "actor"
                | "loop"
                | "alt"
                | "else"
                | "opt"
                | "note"
                | "over"
                | "activate"
                | "deactivate"
                | "class"
                | "classdef"
                | "style"
                | "linkstyle"
                | "click"
                | "direction"
                | "section"
                | "title"
                | "state"
        ) {
            COL_KEYWORD
        } else if matches!(tok, "TD" | "TB" | "BT" | "RL" | "LR") {
            COL_SECTION
        } else if looks_like_number_or_date(tok) {
            COL_NUMBER
        } else {
            COL_KEY
        };
        push_span(&mut spans, tok, color);
    }

    push_span(&mut spans, comment, COL_COMMENT);
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
