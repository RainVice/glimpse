use anyhow::{Result, bail};
use glimpse_core::{CancelToken, StyledSpan};

// Crisp GitHub-Light-harmonized semantic palette (matches syntect `InspiredGitHub`).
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeSyntax {
    Toml,
    IniConfIss,
    Jsonl,
    Dockerfile,
    PowerShell,
    Log,
}

/// Detects formats that `syntect`'s default syntax bundle omits or mis-highlights.
pub fn detect_native_syntax(ext: Option<&str>, file_name: &str) -> Option<NativeSyntax> {
    let lower_name = file_name.to_ascii_lowercase();
    if lower_name == "dockerfile" || lower_name.starts_with("dockerfile.") {
        return Some(NativeSyntax::Dockerfile);
    }
    if matches!(
        lower_name.as_str(),
        "cargo.lock" | "poetry.lock" | "pipfile" | "pyproject.toml"
    ) {
        return Some(NativeSyntax::Toml);
    }
    if matches!(
        lower_name.as_str(),
        ".env"
            | ".gitignore"
            | ".dockerignore"
            | ".editorconfig"
            | ".gitconfig"
            | ".npmrc"
            | ".htaccess"
            | "hosts"
            | "sshd_config"
            | "ssh_config"
    ) || lower_name.starts_with(".env.")
    {
        return Some(NativeSyntax::IniConfIss);
    }

    match ext?.to_ascii_lowercase().as_str() {
        "toml" => Some(NativeSyntax::Toml),
        "ini" | "dosini" | "cfg" | "conf" | "iss" | "env" | "dotenv" | "properties"
        | "editorconfig" | "reg" | "desktop" | "service" | "socket" | "timer" | "mount" | "cnf"
        | "inf" | "rc" | "npmrc" | "gitconfig" | "gitignore" | "dockerignore" => {
            Some(NativeSyntax::IniConfIss)
        }
        "jsonl" | "ndjson" | "jsonlines" | "jsonc" => Some(NativeSyntax::Jsonl),
        "dockerfile" | "docker" => Some(NativeSyntax::Dockerfile),
        "ps1" | "psm1" | "psd1" | "powershell" | "pwsh" | "ps" => Some(NativeSyntax::PowerShell),
        "log" => Some(NativeSyntax::Log),
        _ => None,
    }
}

pub fn highlight_native(
    content: &str,
    syntax: NativeSyntax,
    max_lines: usize,
    cancel: &CancelToken,
) -> Result<Vec<Vec<StyledSpan>>> {
    let mut out = Vec::new();
    for line in content.lines().take(max_lines) {
        if cancel.is_cancelled() {
            bail!("native syntax highlight cancelled");
        }
        let spans = match syntax {
            NativeSyntax::Toml => highlight_toml_line(line),
            NativeSyntax::IniConfIss => highlight_ini_conf_iss_line(line),
            NativeSyntax::Jsonl => highlight_json_line(line),
            NativeSyntax::Dockerfile => highlight_dockerfile_line(line),
            NativeSyntax::PowerShell => highlight_powershell_line(line),
            NativeSyntax::Log => highlight_log_line(line),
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

/// Highlights an expression / value slice (strings, `{vars}`, `$vars`, booleans, numbers, punctuation).
fn highlight_value_tokens(s: &str, spans: &mut Vec<StyledSpan>, highlight_braces_as_var: bool) {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let ch = s[i..].chars().next().unwrap();

        // Whitespace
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

        // Quoted string (double or single)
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

        // Inno Setup `{app}` / `{#MyAppName}` constants
        if highlight_braces_as_var && ch == '{' {
            let start = i;
            if let Some(rel_end) = s[i..].find('}') {
                i += rel_end + 1;
                push_span(spans, &s[start..i], COL_VAR);
                continue;
            }
        }

        // Shell / PowerShell `$VAR` or `${VAR}`
        if ch == '$' {
            let start = i;
            i += 1;
            if i < bytes.len() && bytes[i] == b'{' {
                if let Some(rel_end) = s[i..].find('}') {
                    i += rel_end + 1;
                } else {
                    i = bytes.len();
                }
            } else {
                while i < bytes.len() {
                    let c = s[i..].chars().next().unwrap();
                    if c.is_ascii_alphanumeric() || c == '_' || c == ':' {
                        i += c.len_utf8();
                    } else {
                        break;
                    }
                }
            }
            push_span(spans, &s[start..i], COL_VAR);
            continue;
        }

        // Punctuation
        if matches!(
            ch,
            '[' | ']' | '{' | '}' | ',' | ':' | '=' | ';' | '(' | ')'
        ) {
            push_span(spans, &s[i..i + ch.len_utf8()], COL_PUNCT);
            i += ch.len_utf8();
            continue;
        }

        // Word / Number / ISO Date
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
        let color = if matches!(
            lower.as_str(),
            "true" | "false" | "null" | "yes" | "no" | "on" | "off" | "none"
        ) {
            COL_KEYWORD
        } else if looks_like_number_or_date(tok) {
            COL_NUMBER
        } else if tok.starts_with("--") || (tok.starts_with('-') && tok.len() > 1) {
            COL_KEY
        } else {
            COL_TEXT
        };
        push_span(spans, tok, color);
    }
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

fn looks_like_number_or_date(tok: &str) -> bool {
    let s = tok.trim_start_matches(['+', '-']);
    if s.is_empty() {
        return false;
    }
    let first = s.as_bytes()[0];
    if !first.is_ascii_digit() {
        return false;
    }
    // Hex / binary / octal / decimal / float / ISO date / sizes like 512k, 64m
    s.bytes().all(|b| {
        b.is_ascii_hexdigit()
            || matches!(
                b,
                b'.' | b'_'
                    | b'-'
                    | b':'
                    | b'T'
                    | b'Z'
                    | b'x'
                    | b'o'
                    | b'b'
                    | b'e'
                    | b'E'
                    | b'k'
                    | b'K'
                    | b'm'
                    | b'M'
                    | b'g'
                    | b'G'
                    | b's'
                    | b'%'
            )
    })
}

fn highlight_toml_line(line: &str) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let (code, comment) = split_comment(line, &["#"]);
    let trimmed = code.trim();

    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        let lead_len = code.len() - code.trim_start().len();
        push_span(&mut spans, &code[..lead_len], COL_TEXT);
        push_span(&mut spans, &code[lead_len..], COL_SECTION);
    } else if let Some(eq_idx) = find_unquoted(code, '=') {
        let key_part = &code[..eq_idx];
        let val_part = &code[eq_idx + 1..];
        push_span(&mut spans, key_part, COL_KEY);
        push_span(&mut spans, "=", COL_PUNCT);
        highlight_value_tokens(val_part, &mut spans, false);
    } else {
        highlight_value_tokens(code, &mut spans, false);
    }

    push_span(&mut spans, comment, COL_COMMENT);
    spans
}

fn highlight_ini_conf_iss_line(line: &str) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let trimmed_start = line.trim_start();
    let lead_len = line.len() - trimmed_start.len();

    // Inno Setup preprocessor directives (`#define`, `#include`, `#if`, `#endif`, `#pragma`)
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

    // Full-line comments (`;`, `#`, `//`)
    if trimmed_start.starts_with(';')
        || trimmed_start.starts_with('#')
        || trimmed_start.starts_with("//")
    {
        push_span(&mut spans, line, COL_COMMENT);
        return spans;
    }

    let (code, comment) = split_comment(line, &[" #", "\t#", " //"]);
    let trimmed = code.trim();

    // `[Section]` header (INI, `.iss`, `.gitconfig`, `.editorconfig`, `.reg`)
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        push_span(&mut spans, &code[..lead_len], COL_TEXT);
        push_span(&mut spans, &code[lead_len..], COL_SECTION);
        push_span(&mut spans, comment, COL_COMMENT);
        return spans;
    }

    // Inno Setup semicolon-separated `Param: Value; Param2: Value2` lines (e.g. `[Files]`, `[Icons]`)
    if looks_like_iss_param_line(code) {
        let mut cursor = 0;
        for segment in code.split(';') {
            if cursor > 0 {
                push_span(&mut spans, ";", COL_PUNCT);
            }
            if let Some(colon) = find_unquoted(segment, ':') {
                push_span(&mut spans, &segment[..colon], COL_KEY);
                push_span(&mut spans, ":", COL_PUNCT);
                highlight_value_tokens(&segment[colon + 1..], &mut spans, true);
            } else {
                highlight_value_tokens(segment, &mut spans, true);
            }
            cursor += segment.len() + 1;
        }
        push_span(&mut spans, comment, COL_COMMENT);
        return spans;
    }

    // Standard `Key = Value` (INI / `.env` / `.properties` / `.iss` `[Setup]`)
    if let Some(eq_idx) = find_unquoted(code, '=') {
        let key_part = &code[..eq_idx];
        let val_part = &code[eq_idx + 1..];
        let trimmed_key = key_part.trim();
        if let Some(after_export) = trimmed_key.strip_prefix("export ") {
            push_span(&mut spans, &key_part[..lead_len], COL_TEXT);
            push_span(&mut spans, "export ", COL_KEYWORD);
            push_span(&mut spans, after_export, COL_KEY);
            let trail = key_part.len() - lead_len - "export ".len() - after_export.len();
            if trail > 0 {
                push_span(&mut spans, &key_part[key_part.len() - trail..], COL_TEXT);
            }
        } else {
            push_span(&mut spans, key_part, COL_KEY);
        }
        push_span(&mut spans, "=", COL_PUNCT);
        highlight_value_tokens(val_part, &mut spans, true);
        push_span(&mut spans, comment, COL_COMMENT);
        return spans;
    }

    // Space-delimited directive style (`nginx.conf`, `sshd_config`, `apache.conf`, etc.)
    if !trimmed.is_empty() {
        push_span(&mut spans, &code[..lead_len], COL_TEXT);
        let rest = &code[lead_len..];
        if let Some(ws) = rest.find(|c: char| c.is_whitespace() || c == '{' || c == ';') {
            let directive = &rest[..ws];
            if directive
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
                && !directive.is_empty()
            {
                push_span(&mut spans, directive, COL_KEY);
                highlight_value_tokens(&rest[ws..], &mut spans, true);
            } else {
                highlight_value_tokens(rest, &mut spans, true);
            }
        } else if trimmed == "}" || trimmed == "{" {
            push_span(&mut spans, rest, COL_PUNCT);
        } else {
            push_span(&mut spans, rest, COL_KEY);
        }
    }

    push_span(&mut spans, comment, COL_COMMENT);
    spans
}

fn looks_like_iss_param_line(code: &str) -> bool {
    let trimmed = code.trim_start();
    if trimmed.is_empty() || trimmed.starts_with('[') {
        return false;
    }
    let Some(colon) = find_unquoted(trimmed, ':') else {
        return false;
    };
    let before = trimmed[..colon].trim();
    if before.is_empty()
        || !before
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return false;
    }
    // Avoid mistaking `key = http://...` for `Param: Value`
    if let Some(eq) = find_unquoted(trimmed, '=')
        && eq < colon
    {
        return false;
    }
    // Avoid `http://` or `C:\`
    let after = &trimmed[colon + 1..];
    !after.starts_with("//") && !after.starts_with('\\')
}

fn highlight_json_line(line: &str) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let (code, comment) = split_comment(line, &["//"]);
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
            let next_non_ws = code[i..].trim_start();
            let is_key = next_non_ws.starts_with(':');
            push_span(
                &mut spans,
                &code[start..i],
                if is_key { COL_KEY } else { COL_STRING },
            );
            continue;
        }

        if matches!(ch, '{' | '}' | '[' | ']' | ':' | ',') {
            push_span(&mut spans, &code[i..i + 1], COL_PUNCT);
            i += 1;
            continue;
        }

        let start = i;
        while i < bytes.len() {
            let c = code[i..].chars().next().unwrap();
            if c.is_whitespace() || matches!(c, '{' | '}' | '[' | ']' | ':' | ',' | '"') {
                break;
            }
            i += c.len_utf8();
        }
        let tok = &code[start..i];
        let color = if matches!(tok, "true" | "false" | "null") {
            COL_KEYWORD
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

fn highlight_dockerfile_line(line: &str) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        push_span(&mut spans, line, COL_COMMENT);
        return spans;
    }
    let lead_len = line.len() - trimmed.len();
    push_span(&mut spans, &line[..lead_len], COL_TEXT);

    let end = trimmed
        .find(|c: char| c.is_whitespace())
        .unwrap_or(trimmed.len());
    let first = &trimmed[..end];
    let upper = first.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "FROM"
            | "RUN"
            | "CMD"
            | "LABEL"
            | "EXPOSE"
            | "ENV"
            | "ADD"
            | "COPY"
            | "ENTRYPOINT"
            | "VOLUME"
            | "USER"
            | "WORKDIR"
            | "ARG"
            | "ONBUILD"
            | "STOPSIGNAL"
            | "HEALTHCHECK"
            | "SHELL"
    ) {
        push_span(&mut spans, first, COL_KEYWORD);
        highlight_value_tokens(&trimmed[end..], &mut spans, false);
    } else {
        highlight_value_tokens(trimmed, &mut spans, false);
    }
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
