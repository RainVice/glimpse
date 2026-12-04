use anyhow::{Result, bail};
use glimpse_core::{CancelToken, StyledSpan};

use crate::{SpecialSyntax, push_span};

// GitHub-Light-harmonized semantic palette for specialized fallbacks (PowerShell, Inno Setup, Log, Mermaid).
pub(crate) const COL_TEXT: u32 = 0x24292F;
pub(crate) const COL_COMMENT: u32 = 0x6A737D;
pub(crate) const COL_SECTION: u32 = 0x6F42C1;
pub(crate) const COL_KEY: u32 = 0x005CC5;
pub(crate) const COL_KEYWORD: u32 = 0xCF222E;
pub(crate) const COL_STRING: u32 = 0x116329;
pub(crate) const COL_NUMBER: u32 = 0x953800;
pub(crate) const COL_VAR: u32 = 0x8250DF;
pub(crate) const COL_PUNCT: u32 = 0x57606A;
pub(crate) const COL_WARN: u32 = 0x9A6700;

pub(crate) fn highlight_special(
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
        if line.len() > crate::MAX_HIGHLIGHT_LINE_BYTES {
            out.push(Vec::new());
            continue;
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
