use glimpse_core::StyledSpan;

const MAX_LIGHTWEIGHT_HL_LINES: usize = 2000;
const MAX_LIGHTWEIGHT_HL_LINE_BYTES: usize = 8 * 1024;
const MAX_INDENT_DEPTH: usize = 64;

// GitHub-Light-harmonized semantic palette matching `glimpse-highlight`.
const COL_TEXT: u32 = 0x24292F;
const COL_COMMENT: u32 = 0x6A737D;
const COL_KEY: u32 = 0x005CC5;
const COL_TAG: u32 = 0x116329;
const COL_ATTR: u32 = 0x6F42C1;
const COL_KEYWORD: u32 = 0xCF222E;
const COL_STRING: u32 = 0x116329;
const COL_NUMBER: u32 = 0x953800;
const COL_PUNCT: u32 = 0x57606A;

/// Source document family supported by Glimpse's built-in streaming pretty-printer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormatKind {
    Json,
    Xml,
    Css,
}

/// Detects whether a text/source preview can be pretty-printed by the streaming formatter.
pub fn detect_format_kind(
    language_hint: Option<&str>,
    file_name: &str,
    content: &str,
) -> Option<FormatKind> {
    if content.trim().is_empty() {
        return None;
    }

    let hint_lower = language_hint
        .map(|h| h.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let ext_lower = file_name
        .rsplit('.')
        .next()
        .filter(|_| file_name.contains('.'))
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    for token in [hint_lower.as_str(), ext_lower.as_str()] {
        if token.is_empty() {
            continue;
        }
        if matches!(
            token,
            "json"
                | "json (auto)"
                | "jsonc"
                | "jsonl"
                | "ndjson"
                | "jsonlines"
                | "webmanifest"
                | "arb"
        ) {
            return Some(FormatKind::Json);
        }
        if matches!(
            token,
            "xml"
                | "xml (auto)"
                | "svg"
                | "html"
                | "html (auto)"
                | "htm"
                | "xhtml"
                | "plist"
                | "xaml"
                | "axaml"
                | "csproj"
                | "fsproj"
                | "vbproj"
                | "props"
                | "targets"
                | "pom"
                | "config"
        ) {
            return Some(FormatKind::Xml);
        }
        if matches!(token, "css" | "scss" | "less") {
            return Some(FormatKind::Css);
        }
    }

    // Content sniff fallback for `.txt` / extensionless files.
    let trimmed = content.trim_start();
    if trimmed.starts_with('{') || trimmed.starts_with('[') {
        let probe = &trimmed[..trimmed.floor_char_boundary(trimmed.len().min(512))];
        if probe.contains('"') {
            return Some(FormatKind::Json);
        }
    }
    if trimmed.starts_with("<?xml")
        || trimmed.starts_with("<!DOCTYPE")
        || trimmed.starts_with("<!doctype")
        || trimmed.starts_with("<svg")
        || trimmed.starts_with("<html")
    {
        return Some(FormatKind::Xml);
    }
    None
}

/// Returns `true` when `content` looks like a minified/compressed single-line file that would
/// strongly benefit from clicking the Format button.
pub fn is_likely_minified(content: &str) -> bool {
    if content.len() < 1024 {
        return false;
    }
    let mut long_early_line = false;
    let mut line_count = 0usize;
    for line in content.lines().take(8) {
        line_count += 1;
        if line.len() >= 1024 {
            long_early_line = true;
            break;
        }
    }
    long_early_line || (content.len() >= 2048 && line_count <= 3)
}

/// Formats `content` using a linear-time streaming pretty-printer (works seamlessly even on
/// truncated multi-MB prefixes) and produces lightweight syntax highlights for the first 2,000 lines.
pub fn format_source(
    content: &str,
    kind: FormatKind,
) -> Option<(String, Option<Vec<Vec<StyledSpan>>>)> {
    let formatted = match kind {
        FormatKind::Json => format_json_streaming(content),
        FormatKind::Xml => format_xml_streaming(content),
        FormatKind::Css => format_css_streaming(content),
    };
    if formatted.is_empty() {
        return None;
    }
    let highlights = highlight_formatted(&formatted, kind);
    Some((formatted, Some(highlights)))
}

fn push_indent(out: &mut String, depth: usize) {
    let spaces = depth.min(MAX_INDENT_DEPTH) * 2;
    for _ in 0..spaces {
        out.push(' ');
    }
}

/// Zero-AST streaming JSON / JSONC / JSONL pretty-printer.
///
/// Runs in O(N) with ~2x output allocation (vs ~20x for `serde_json::Value`), preserves exact
/// key order and arbitrary-precision numeric literals, and formats truncated prefixes cleanly.
pub fn format_json_streaming(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len.saturating_add(len / 4).min(16 * 1024 * 1024));
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    let mut need_record_sep = false;

    while i < len {
        let b = bytes[i];

        if in_string {
            let start = i;
            while i < len {
                let c = bytes[i];
                if escaped {
                    escaped = false;
                    i += 1;
                    continue;
                }
                if c == b'\\' {
                    escaped = true;
                    i += 1;
                    continue;
                }
                i += 1;
                if c == b'"' {
                    in_string = false;
                    break;
                }
            }
            out.push_str(&input[start..i]);
            continue;
        }

        // Preserve JSONC comments cleanly without mangling their contents.
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'/' {
            let start = i;
            i += 2;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            if !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') {
                out.push(' ');
            }
            out.push_str(input[start..i].trim_end_matches('\r'));
            out.push('\n');
            push_indent(&mut out, depth);
            continue;
        }
        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            out.push_str(&input[start..i]);
            out.push('\n');
            push_indent(&mut out, depth);
            continue;
        }

        match b {
            b' ' | b'\t' | b'\r' | b'\n' => {
                i += 1;
            }
            b'"' => {
                if need_record_sep {
                    out.push('\n');
                    need_record_sep = false;
                }
                in_string = true;
                out.push('"');
                i += 1;
            }
            b'{' | b'[' => {
                if need_record_sep {
                    out.push_str("\n\n");
                    need_record_sep = false;
                }
                let closer = if b == b'{' { b'}' } else { b']' };
                out.push(b as char);
                i += 1;
                // Peek next non-whitespace byte: keep empty `{}` / `[]` compact on one line.
                let mut peek = i;
                while peek < len && bytes[peek].is_ascii_whitespace() {
                    peek += 1;
                }
                if peek < len && bytes[peek] == closer {
                    out.push(closer as char);
                    i = peek + 1;
                    if depth == 0 {
                        need_record_sep = true;
                    }
                } else {
                    depth = depth.saturating_add(1);
                    out.push('\n');
                    push_indent(&mut out, depth);
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                push_indent(&mut out, depth);
                out.push(b as char);
                i += 1;
                if depth == 0 {
                    need_record_sep = true;
                }
            }
            b',' => {
                out.push(',');
                out.push('\n');
                push_indent(&mut out, depth);
                i += 1;
            }
            b':' => {
                out.push_str(": ");
                i += 1;
            }
            _ => {
                if need_record_sep {
                    out.push('\n');
                    need_record_sep = false;
                }
                // Copy contiguous non-structural literal (numbers, true/false/null, UTF-8 text).
                let start = i;
                i += 1;
                while i < len {
                    let c = bytes[i];
                    if matches!(
                        c,
                        b' ' | b'\t'
                            | b'\r'
                            | b'\n'
                            | b'"'
                            | b'{'
                            | b'}'
                            | b'['
                            | b']'
                            | b','
                            | b':'
                    ) || (c == b'/'
                        && i + 1 < len
                        && (bytes[i + 1] == b'/' || bytes[i + 1] == b'*'))
                    {
                        break;
                    }
                    i += 1;
                }
                out.push_str(&input[start..i]);
            }
        }
    }

    out.trim_end().to_string()
}

/// Streaming tag-aware XML / SVG / HTML source indenter.
pub fn format_xml_streaming(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len.saturating_add(len / 5).min(16 * 1024 * 1024));
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut tokens: Vec<(bool, &str)> = Vec::new(); // (is_tag, slice)

    while i < len {
        if bytes[i] == b'<' {
            let start = i;
            if input[i..].starts_with("<!--") {
                if let Some(end) = input[i + 4..].find("-->") {
                    i = i + 4 + end + 3;
                } else {
                    i = len;
                }
                tokens.push((true, &input[start..i]));
                continue;
            }
            if input[i..].starts_with("<![CDATA[") {
                if let Some(end) = input[i + 9..].find("]]>") {
                    i = i + 9 + end + 3;
                } else {
                    i = len;
                }
                tokens.push((true, &input[start..i]));
                continue;
            }
            let mut quote: u8 = 0;
            i += 1;
            while i < len {
                let c = bytes[i];
                if quote != 0 {
                    if c == quote {
                        quote = 0;
                    }
                    i += 1;
                } else if c == b'"' || c == b'\'' {
                    quote = c;
                    i += 1;
                } else if c == b'>' {
                    i += 1;
                    break;
                } else {
                    i += 1;
                }
            }
            tokens.push((true, &input[start..i]));
        } else {
            let start = i;
            while i < len && bytes[i] != b'<' {
                i += 1;
            }
            let text = input[start..i].trim();
            if !text.is_empty() {
                tokens.push((false, text));
            }
        }
    }

    let mut idx = 0usize;
    while idx < tokens.len() {
        let (is_tag, tok) = tokens[idx];
        if !is_tag {
            push_indent(&mut out, depth);
            out.push_str(tok);
            out.push('\n');
            idx += 1;
            continue;
        }

        let is_closing = tok.starts_with("</");
        let is_special = tok.starts_with("<?") || tok.starts_with("<!");
        let is_self_closing = tok.ends_with("/>") || is_html_void_tag(tok);

        if is_closing {
            depth = depth.saturating_sub(1);
            push_indent(&mut out, depth);
            out.push_str(tok);
            out.push('\n');
            idx += 1;
        } else if is_special || is_self_closing {
            push_indent(&mut out, depth);
            out.push_str(tok);
            out.push('\n');
            idx += 1;
        } else {
            // Keep short leaf elements (`<tag>text</tag>`) compact on a single line.
            if idx + 2 < tokens.len()
                && !tokens[idx + 1].0
                && tokens[idx + 2].0
                && tokens[idx + 2].1.starts_with("</")
                && tokens[idx + 1].1.len() <= 120
                && !tokens[idx + 1].1.contains('\n')
            {
                push_indent(&mut out, depth);
                out.push_str(tok);
                out.push_str(tokens[idx + 1].1);
                out.push_str(tokens[idx + 2].1);
                out.push('\n');
                idx += 3;
                continue;
            }
            // Keep empty `<tag></tag>` compact on one line.
            if idx + 1 < tokens.len()
                && tokens[idx + 1].0
                && tokens[idx + 1].1.starts_with("</")
                && xml_tag_name(tok)
                    .zip(xml_tag_name(tokens[idx + 1].1))
                    .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
            {
                push_indent(&mut out, depth);
                out.push_str(tok);
                out.push_str(tokens[idx + 1].1);
                out.push('\n');
                idx += 2;
                continue;
            }

            push_indent(&mut out, depth);
            out.push_str(tok);
            out.push('\n');
            depth = depth.saturating_add(1);
            idx += 1;
        }
    }

    out.trim_end().to_string()
}

fn xml_tag_name(tag: &str) -> Option<&str> {
    let inner = tag
        .strip_prefix("</")
        .or_else(|| tag.strip_prefix('<'))?
        .trim_end_matches(['>', '/']);
    inner
        .split(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
        .next()
        .filter(|s| !s.is_empty())
}

fn is_html_void_tag(tag: &str) -> bool {
    let Some(name) = xml_tag_name(tag) else {
        return false;
    };
    matches!(
        name.to_ascii_lowercase().as_str(),
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

/// Streaming CSS / SCSS / Less pretty-printer respecting quotes, comments, and parentheses.
pub fn format_css_streaming(input: &str) -> String {
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len.saturating_add(len / 5).min(16 * 1024 * 1024));
    let mut i = 0usize;
    let mut depth = 0usize;
    let mut paren_depth = 0usize;
    let mut quote: u8 = 0;
    let mut escaped = false;

    while i < len {
        let b = bytes[i];
        if quote != 0 {
            out.push(b as char);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == quote {
                quote = 0;
            }
            i += 1;
            continue;
        }

        if b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            if !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') {
                out.push('\n');
                push_indent(&mut out, depth);
            }
            out.push_str(&input[start..i]);
            out.push('\n');
            push_indent(&mut out, depth);
            continue;
        }

        match b {
            b'"' | b'\'' => {
                quote = b;
                out.push(b as char);
                i += 1;
            }
            b'(' => {
                paren_depth += 1;
                out.push('(');
                i += 1;
            }
            b')' => {
                paren_depth = paren_depth.saturating_sub(1);
                out.push(')');
                i += 1;
            }
            b'{' => {
                while out.ends_with(' ') || out.ends_with('\t') {
                    out.pop();
                }
                out.push_str(" {\n");
                depth = depth.saturating_add(1);
                push_indent(&mut out, depth);
                i += 1;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                while out.ends_with(' ') || out.ends_with('\t') {
                    out.pop();
                }
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                push_indent(&mut out, depth);
                out.push_str("}\n");
                if depth == 0 {
                    out.push('\n');
                } else {
                    push_indent(&mut out, depth);
                }
                i += 1;
            }
            b';' if paren_depth == 0 => {
                out.push_str(";\n");
                push_indent(&mut out, depth);
                i += 1;
            }
            b':' if depth > 0 && paren_depth == 0 => {
                out.push_str(": ");
                i += 1;
                while i < len && (bytes[i] == b' ' || bytes[i] == b'\t') {
                    i += 1;
                }
            }
            b' ' | b'\t' | b'\r' | b'\n' => {
                if !out.is_empty() && !out.ends_with('\n') && !out.ends_with(' ') {
                    out.push(' ');
                }
                i += 1;
            }
            _ => {
                // Copy UTF-8 character safely.
                let ch = input[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }

    out.trim_end().to_string()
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

fn highlight_formatted(formatted: &str, kind: FormatKind) -> Vec<Vec<StyledSpan>> {
    let mut lines = Vec::new();
    for line in formatted.lines().take(MAX_LIGHTWEIGHT_HL_LINES) {
        if line.len() > MAX_LIGHTWEIGHT_HL_LINE_BYTES {
            lines.push(Vec::new());
            continue;
        }
        let spans = match kind {
            FormatKind::Json => highlight_json_line(line),
            FormatKind::Xml => highlight_xml_line(line),
            FormatKind::Css => highlight_css_line(line),
        };
        lines.push(spans);
    }
    lines
}

fn highlight_json_line(line: &str) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        let b = bytes[i];
        if b == b'/' && i + 1 < len && (bytes[i + 1] == b'/' || bytes[i + 1] == b'*') {
            push_span(&mut spans, &line[i..], COL_COMMENT);
            break;
        }
        if b == b'"' {
            let start = i;
            i += 1;
            let mut esc = false;
            while i < len {
                let c = bytes[i];
                if esc {
                    esc = false;
                    i += 1;
                    continue;
                }
                if c == b'\\' {
                    esc = true;
                    i += 1;
                    continue;
                }
                i += 1;
                if c == b'"' {
                    break;
                }
            }
            let mut peek = i;
            while peek < len && bytes[peek].is_ascii_whitespace() {
                peek += 1;
            }
            let color = if peek < len && bytes[peek] == b':' {
                COL_KEY
            } else {
                COL_STRING
            };
            push_span(&mut spans, &line[start..i], color);
            continue;
        }
        if matches!(b, b'{' | b'}' | b'[' | b']' | b':' | b',') {
            push_span(&mut spans, &line[i..i + 1], COL_PUNCT);
            i += 1;
            continue;
        }
        if b == b'-' || b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_digit()
                    || matches!(bytes[i], b'.' | b'e' | b'E' | b'+' | b'-'))
            {
                i += 1;
            }
            push_span(&mut spans, &line[start..i], COL_NUMBER);
            continue;
        }
        if line[i..].starts_with("true") {
            push_span(&mut spans, "true", COL_KEYWORD);
            i += 4;
            continue;
        }
        if line[i..].starts_with("false") {
            push_span(&mut spans, "false", COL_KEYWORD);
            i += 5;
            continue;
        }
        if line[i..].starts_with("null") {
            push_span(&mut spans, "null", COL_KEYWORD);
            i += 4;
            continue;
        }
        let ch = line[i..].chars().next().unwrap();
        push_span(&mut spans, &line[i..i + ch.len_utf8()], COL_TEXT);
        i += ch.len_utf8();
    }

    spans
}

fn highlight_xml_line(line: &str) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;

    while i < len {
        if bytes[i] == b'<' {
            if line[i..].starts_with("<!--") {
                let end = line[i..].find("-->").map_or(len, |p| i + p + 3);
                push_span(&mut spans, &line[i..end], COL_COMMENT);
                i = end;
                continue;
            }
            let open_end = if line[i..].starts_with("</") {
                i + 2
            } else {
                i + 1
            };
            push_span(&mut spans, &line[i..open_end], COL_PUNCT);
            i = open_end;

            let name_start = i;
            while i < len && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'>' | b'/') {
                i += 1;
            }
            push_span(&mut spans, &line[name_start..i], COL_TAG);

            while i < len {
                let b = bytes[i];
                if b == b'>' {
                    push_span(&mut spans, ">", COL_PUNCT);
                    i += 1;
                    break;
                }
                if b == b'/' && i + 1 < len && bytes[i + 1] == b'>' {
                    push_span(&mut spans, "/>", COL_PUNCT);
                    i += 2;
                    break;
                }
                if b == b'"' || b == b'\'' {
                    let q = b;
                    let start = i;
                    i += 1;
                    while i < len && bytes[i] != q {
                        i += 1;
                    }
                    if i < len {
                        i += 1;
                    }
                    push_span(&mut spans, &line[start..i], COL_KEY);
                    continue;
                }
                if b == b'=' {
                    push_span(&mut spans, "=", COL_PUNCT);
                    i += 1;
                    continue;
                }
                if b.is_ascii_whitespace() {
                    let start = i;
                    while i < len && bytes[i].is_ascii_whitespace() {
                        i += 1;
                    }
                    push_span(&mut spans, &line[start..i], COL_TEXT);
                    continue;
                }
                let start = i;
                while i < len
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'=' | b'>' | b'/' | b'"' | b'\'')
                {
                    i += 1;
                }
                push_span(&mut spans, &line[start..i], COL_ATTR);
            }
        } else {
            let start = i;
            while i < len && bytes[i] != b'<' {
                i += 1;
            }
            push_span(&mut spans, &line[start..i], COL_TEXT);
        }
    }

    spans
}

fn highlight_css_line(line: &str) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let trimmed = line.trim_start();
    let indent_len = line.len() - trimmed.len();
    if indent_len > 0 {
        push_span(&mut spans, &line[..indent_len], COL_TEXT);
    }
    if trimmed.starts_with("/*") {
        push_span(&mut spans, trimmed, COL_COMMENT);
        return spans;
    }
    if let Some(colon) = trimmed.find(':')
        && !trimmed.ends_with('{')
    {
        push_span(&mut spans, &trimmed[..colon], COL_KEY);
        push_span(&mut spans, ":", COL_PUNCT);
        let rest = &trimmed[colon + 1..];
        if let Some(val) = rest.strip_suffix(';') {
            push_span(&mut spans, val, COL_STRING);
            push_span(&mut spans, ";", COL_PUNCT);
        } else {
            push_span(&mut spans, rest, COL_STRING);
        }
        return spans;
    }
    if let Some(sel) = trimmed.strip_suffix('{') {
        push_span(&mut spans, sel, COL_ATTR);
        push_span(&mut spans, "{", COL_PUNCT);
    } else if trimmed == "}" {
        push_span(&mut spans, "}", COL_PUNCT);
    } else {
        push_span(&mut spans, trimmed, COL_TEXT);
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_2mb_minified_json_quickly_with_unicode_and_escapes() {
        let item = r#"{"id":42,"label":"中文 \"quoted\" {braces}","ok":true,"empty":{},"arr":[]}"#;
        let minified = format!("[{}]", vec![item; 28_000].join(","));
        assert!(minified.len() > 2_000_000);
        assert!(is_likely_minified(&minified));

        let started = std::time::Instant::now();
        let (pretty, hl) = format_source(&minified, FormatKind::Json).unwrap();
        assert!(
            started.elapsed().as_millis() < 500,
            "2MB JSON format took {:?}",
            started.elapsed()
        );
        assert!(pretty.contains("  \"label\": \"中文 \\\"quoted\\\" {braces}\","));
        assert!(pretty.contains("  \"empty\": {},"));
        assert!(pretty.contains("  \"arr\": []"));
        assert!(pretty.lines().count() > 150_000);
        assert_eq!(hl.unwrap().len(), MAX_LIGHTWEIGHT_HL_LINES);
    }

    #[test]
    fn formats_truncated_json_prefix_cleanly_without_failing() {
        let truncated = r#"{"items":[{"name":"alpha","nested":{"x":1,"y":2}},{"name":"beta"#;
        let pretty = format_json_streaming(truncated);
        assert!(pretty.contains("  \"items\": ["));
        assert!(pretty.contains("      \"name\": \"alpha\","));
        assert!(pretty.contains("        \"x\": 1,"));
    }

    #[test]
    fn formats_minified_xml_and_css() {
        let xml = r#"<?xml version="1.0"?><root><item id="1">Hello</item><empty/><nested><child>中文</child></nested></root>"#;
        let pretty_xml = format_xml_streaming(xml);
        assert!(pretty_xml.contains("  <item id=\"1\">Hello</item>"));
        assert!(pretty_xml.contains("  <empty/>"));
        assert!(pretty_xml.contains("    <child>中文</child>"));

        let css = "body{margin:0;padding:8px;font-family:\"Segoe UI\",sans-serif}.card{color:#fff}";
        let pretty_css = format_css_streaming(css);
        assert!(pretty_css.contains("body {\n  margin: 0;\n  padding: 8px;"));
        assert!(pretty_css.contains(".card {\n  color: #fff\n}"));
    }
}
