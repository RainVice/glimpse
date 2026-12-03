use two_face::re_exports::syntect::parsing::SyntaxReference;

use crate::{ResolvedSyntax, SpecialSyntax, syntax_set};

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

pub(crate) fn resolve_tier1_explicit(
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

pub(crate) fn resolve_tier2_first_line(content: &str) -> Option<ResolvedSyntax> {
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

pub(crate) fn resolve_tier3_heuristic(content: &str) -> Option<ResolvedSyntax> {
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

    // 1. Mermaid diagram header (shared canonical detector from glimpse-core)
    if glimpse_core::looks_like_mermaid(content) {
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
