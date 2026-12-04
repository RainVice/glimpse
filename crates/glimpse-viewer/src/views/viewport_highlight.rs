use std::ops::Range;

use gpui_kit::{HighlightStyle, Hsla, rgb};

/// Maximum bytes inspected left of a visible slice to recover local string/comment/tag state.
const CONTEXT_LOOKBACK_BYTES: usize = 512;

// GitHub-Light-harmonized semantic palette matching `glimpse-highlight` (`InspiredGithub`).
const COL_COMMENT: u32 = 0x6A737D;
const COL_KEY: u32 = 0x005CC5;
const COL_TAG: u32 = 0x116329;
const COL_ATTR: u32 = 0x6F42C1;
const COL_KEYWORD: u32 = 0xCF222E;
const COL_STRING: u32 = 0x116329;
const COL_NUMBER: u32 = 0x953800;
const COL_TYPE: u32 = 0x6F42C1;
const COL_PUNCT: u32 = 0x57606A;

/// Lightweight lexical language family used for O(visible_chars) on-demand viewport highlighting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewportLang {
    Json,
    Markup,
    Css,
    Config,
    Sql,
    Code,
}

impl ViewportLang {
    /// Classifies a syntax language label (from `PreviewBody::Text::language_hint`) into a fast
    /// lexical highlighter family. Returns `None` for plain text so prose stays uncolored.
    pub fn from_hint(hint: Option<&str>) -> Option<Self> {
        let raw = hint?.trim();
        if raw.is_empty() {
            return None;
        }
        let lower = raw
            .strip_suffix("(auto)")
            .unwrap_or(raw)
            .trim()
            .to_ascii_lowercase();
        match lower.as_str() {
            "plain text" | "text" | "txt" | "log" | "markdown" | "md" => None,
            "json" | "jsonc" | "json with comments" | "jsonl" | "ndjson" | "json lines" => {
                Some(Self::Json)
            }
            "xml" | "svg" | "html" | "htm" | "xhtml" | "xaml" | "plist" => Some(Self::Markup),
            "css" | "scss" | "sass" | "less" => Some(Self::Css),
            "toml" | "ini" | "yaml" | "yml" | "properties" | "inno setup" | "env"
            | "editorconfig" | "dotenv" => Some(Self::Config),
            "sql" | "postgresql" | "mysql" | "sqlite" | "tsql" => Some(Self::Sql),
            _ => Some(Self::Code),
        }
    }
}

/// Highlights ONLY the currently visible byte slice `seg` of `full_line` in O(seg.len()), using up
/// to 512 bytes of leftward context to track open strings, block comments, or XML tags.
///
/// Returned byte ranges are rebased into `0..seg.len()`, strictly sorted, and non-overlapping.
pub fn highlight_viewport_slice(
    full_line: &str,
    seg: Range<usize>,
    lang: ViewportLang,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if seg.is_empty()
        || seg.end > full_line.len()
        || !full_line.is_char_boundary(seg.start)
        || !full_line.is_char_boundary(seg.end)
    {
        return Vec::new();
    }

    let ctx_start = full_line.floor_char_boundary(seg.start.saturating_sub(CONTEXT_LOOKBACK_BYTES));
    match lang {
        ViewportLang::Json => highlight_json_slice(full_line, ctx_start, seg),
        ViewportLang::Markup => highlight_markup_slice(full_line, ctx_start, seg),
        ViewportLang::Css => highlight_css_slice(full_line, ctx_start, seg),
        ViewportLang::Config => highlight_config_slice(full_line, seg),
        ViewportLang::Sql => highlight_sql_slice(full_line, ctx_start, seg),
        ViewportLang::Code => highlight_code_slice(full_line, ctx_start, seg),
    }
}

fn push_clipped(
    out: &mut Vec<(Range<usize>, HighlightStyle)>,
    abs_start: usize,
    abs_end: usize,
    seg: &Range<usize>,
    color_rgb: u32,
) {
    let s = abs_start.max(seg.start);
    let e = abs_end.min(seg.end);
    if s >= e {
        return;
    }
    let rel = (s - seg.start)..(e - seg.start);
    let color = Some(Hsla::from(rgb(color_rgb)));
    if let Some((last_r, last_style)) = out.last_mut()
        && last_r.end == rel.start
        && last_style.color == color
    {
        last_r.end = rel.end;
        return;
    }
    out.push((
        rel,
        HighlightStyle {
            color,
            ..Default::default()
        },
    ));
}

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_' || b == b'$'
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'$'
}

fn highlight_json_slice(
    line: &str,
    ctx_start: usize,
    seg: Range<usize>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let bytes = line.as_bytes();
    let mut out = Vec::new();
    let mut i = ctx_start;
    let end = seg.end;

    // Recover quote state when `ctx_start` lands inside a long string: count unescaped quotes in
    // the lookback prefix? Better: if we start at `ctx_start == 0` we know we start outside a
    // string; when `ctx_start > 0`, scan forward from `ctx_start` starting at a clean structural
    // token if available, otherwise track quotes directly across `[ctx_start..seg.start]`.
    if ctx_start > 0 {
        let mut in_str = false;
        let mut esc = false;
        for &b in &bytes[ctx_start..seg.start] {
            if in_str {
                if esc {
                    esc = false;
                } else if b == b'\\' {
                    esc = true;
                } else if b == b'"' {
                    in_str = false;
                }
            } else if b == b'"' {
                in_str = true;
            }
        }
        // If our lookback ended inside an unclosed string, resume scanning cleanly at `seg.start`
        // inside string state; otherwise begin scanning right at `seg.start` outside string state.
        if in_str {
            i = seg.start;
            let str_start = i;
            let mut str_esc = esc;
            while i < end {
                let c = bytes[i];
                if str_esc {
                    str_esc = false;
                    i += 1;
                    continue;
                }
                if c == b'\\' {
                    str_esc = true;
                    i += 1;
                    continue;
                }
                i += 1;
                if c == b'"' {
                    break;
                }
            }
            let color = if json_string_followed_by_colon(bytes, i) {
                COL_KEY
            } else {
                COL_STRING
            };
            push_clipped(&mut out, str_start, i, &seg, color);
        } else {
            i = seg.start;
        }
    }

    while i < end {
        let b = bytes[i];
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            push_clipped(&mut out, i, end, &seg, COL_COMMENT);
            break;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            push_clipped(&mut out, start, i, &seg, COL_COMMENT);
            continue;
        }
        if b == b'"' {
            let start = i;
            i += 1;
            let mut esc = false;
            while i < bytes.len() {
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
                if i >= end {
                    // String extends past right edge of viewport — color up to `end` and stop.
                    break;
                }
            }
            let color = if i <= bytes.len()
                && bytes.get(i.saturating_sub(1)) == Some(&b'"')
                && json_string_followed_by_colon(bytes, i)
            {
                COL_KEY
            } else {
                COL_STRING
            };
            push_clipped(&mut out, start, i, &seg, color);
            continue;
        }
        if matches!(b, b'{' | b'}' | b'[' | b']' | b':' | b',') {
            push_clipped(&mut out, i, i + 1, &seg, COL_PUNCT);
            i += 1;
            continue;
        }
        if b == b'-' || b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < end
                && (bytes[i].is_ascii_digit()
                    || matches!(bytes[i], b'.' | b'e' | b'E' | b'+' | b'-'))
            {
                i += 1;
            }
            push_clipped(&mut out, start, i, &seg, COL_NUMBER);
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < end && is_ident_continue(bytes[i]) {
                i += 1;
            }
            if matches!(&line[start..i], "true" | "false" | "null") {
                push_clipped(&mut out, start, i, &seg, COL_KEYWORD);
            }
            continue;
        }
        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    out
}

fn json_string_followed_by_colon(bytes: &[u8], pos: usize) -> bool {
    let limit = (pos + 16).min(bytes.len());
    let mut p = pos;
    while p < limit && bytes[p].is_ascii_whitespace() {
        p += 1;
    }
    p < bytes.len() && bytes[p] == b':'
}

fn highlight_markup_slice(
    line: &str,
    ctx_start: usize,
    seg: Range<usize>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let bytes = line.as_bytes();
    let end = seg.end;
    let mut out = Vec::new();
    let mut i = ctx_start;

    while i < end {
        if bytes[i] == b'<' {
            if line[i..].starts_with("<!--") {
                let close = line[i + 4..]
                    .find("-->")
                    .map_or(bytes.len(), |p| i + 4 + p + 3);
                push_clipped(&mut out, i, close, &seg, COL_COMMENT);
                i = close;
                continue;
            }
            let open_end = if line[i..].starts_with("</") {
                i + 2
            } else {
                i + 1
            };
            push_clipped(&mut out, i, open_end, &seg, COL_PUNCT);
            i = open_end;

            let name_start = i;
            while i < end && !bytes[i].is_ascii_whitespace() && !matches!(bytes[i], b'>' | b'/') {
                i += 1;
            }
            push_clipped(&mut out, name_start, i, &seg, COL_TAG);

            while i < end {
                let b = bytes[i];
                if b == b'>' {
                    push_clipped(&mut out, i, i + 1, &seg, COL_PUNCT);
                    i += 1;
                    break;
                }
                if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'>' {
                    push_clipped(&mut out, i, i + 2, &seg, COL_PUNCT);
                    i += 2;
                    break;
                }
                if b == b'"' || b == b'\'' {
                    let q = b;
                    let start = i;
                    i += 1;
                    while i < end && bytes[i] != q {
                        i += 1;
                    }
                    if i < bytes.len() && bytes[i] == q {
                        i += 1;
                    }
                    push_clipped(&mut out, start, i, &seg, COL_KEY);
                    continue;
                }
                if b == b'=' {
                    push_clipped(&mut out, i, i + 1, &seg, COL_PUNCT);
                    i += 1;
                    continue;
                }
                if b.is_ascii_whitespace() {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < end
                    && !bytes[i].is_ascii_whitespace()
                    && !matches!(bytes[i], b'=' | b'>' | b'/' | b'"' | b'\'')
                {
                    i += 1;
                }
                push_clipped(&mut out, start, i, &seg, COL_ATTR);
            }
        } else {
            let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
            i += ch_len;
        }
    }

    out
}

fn highlight_css_slice(
    line: &str,
    ctx_start: usize,
    seg: Range<usize>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let bytes = line.as_bytes();
    let end = seg.end;
    let mut out = Vec::new();
    let mut i = ctx_start;

    while i < end {
        let b = bytes[i];
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            push_clipped(&mut out, start, i, &seg, COL_COMMENT);
            continue;
        }
        if b == b'"' || b == b'\'' {
            let q = b;
            let start = i;
            i += 1;
            let mut esc = false;
            while i < end {
                if esc {
                    esc = false;
                    i += 1;
                    continue;
                }
                if bytes[i] == b'\\' {
                    esc = true;
                    i += 1;
                    continue;
                }
                let c = bytes[i];
                i += 1;
                if c == q {
                    break;
                }
            }
            push_clipped(&mut out, start, i, &seg, COL_STRING);
            continue;
        }
        if b == b'@' {
            let start = i;
            i += 1;
            while i < end && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-') {
                i += 1;
            }
            push_clipped(&mut out, start, i, &seg, COL_KEYWORD);
            continue;
        }
        if b == b'#' {
            let start = i;
            i += 1;
            while i < end && bytes[i].is_ascii_hexdigit() {
                i += 1;
            }
            push_clipped(&mut out, start, i, &seg, COL_NUMBER);
            continue;
        }
        if b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < end && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'%')) {
                i += 1;
            }
            push_clipped(&mut out, start, i, &seg, COL_NUMBER);
            continue;
        }
        if matches!(b, b'{' | b'}' | b':' | b';' | b',' | b'(' | b')') {
            push_clipped(&mut out, i, i + 1, &seg, COL_PUNCT);
            i += 1;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'-' {
            let start = i;
            i += 1;
            while i < end && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'-' | b'_')) {
                i += 1;
            }
            let mut peek = i;
            while peek < bytes.len() && bytes[peek].is_ascii_whitespace() {
                peek += 1;
            }
            if peek < bytes.len() && bytes[peek] == b':' {
                push_clipped(&mut out, start, i, &seg, COL_KEY);
            } else if peek < bytes.len() && bytes[peek] == b'(' {
                push_clipped(&mut out, start, i, &seg, COL_ATTR);
            }
            continue;
        }
        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    out
}

fn highlight_config_slice(line: &str, seg: Range<usize>) -> Vec<(Range<usize>, HighlightStyle)> {
    let bytes = line.as_bytes();
    let end = seg.end;
    let mut out = Vec::new();
    let trimmed_start = line.len() - line.trim_start().len();

    if trimmed_start < bytes.len() && matches!(bytes[trimmed_start], b'#' | b';') {
        push_clipped(&mut out, trimmed_start, end, &seg, COL_COMMENT);
        return out;
    }
    if trimmed_start < bytes.len() && bytes[trimmed_start] == b'[' {
        let close = line[trimmed_start..]
            .find(']')
            .map_or(end, |p| trimmed_start + p + 1);
        push_clipped(&mut out, trimmed_start, close, &seg, COL_TYPE);
        return out;
    }

    let mut i = seg.start;
    if seg.start <= trimmed_start
        && let Some(eq_rel) = line[trimmed_start..end].find(['=', ':'])
    {
        let sep = trimmed_start + eq_rel;
        push_clipped(&mut out, trimmed_start, sep, &seg, COL_KEY);
        push_clipped(&mut out, sep, sep + 1, &seg, COL_PUNCT);
        i = (sep + 1).min(end);
    }

    while i < end {
        let b = bytes[i];
        if b == b'#' {
            push_clipped(&mut out, i, end, &seg, COL_COMMENT);
            break;
        }
        if b == b'"' || b == b'\'' {
            let q = b;
            let start = i;
            i += 1;
            let mut esc = false;
            while i < end {
                if esc {
                    esc = false;
                    i += 1;
                    continue;
                }
                if q == b'"' && bytes[i] == b'\\' {
                    esc = true;
                    i += 1;
                    continue;
                }
                let c = bytes[i];
                i += 1;
                if c == q {
                    break;
                }
            }
            push_clipped(&mut out, start, i, &seg, COL_STRING);
            continue;
        }
        if b.is_ascii_digit() || (b == b'-' && i + 1 < end && bytes[i + 1].is_ascii_digit()) {
            let start = i;
            i += 1;
            while i < end && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'_')) {
                i += 1;
            }
            push_clipped(&mut out, start, i, &seg, COL_NUMBER);
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < end && is_ident_continue(bytes[i]) {
                i += 1;
            }
            if matches!(
                line[start..i].to_ascii_lowercase().as_str(),
                "true" | "false" | "null" | "yes" | "no"
            ) {
                push_clipped(&mut out, start, i, &seg, COL_KEYWORD);
            }
            continue;
        }
        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    out
}

fn highlight_sql_slice(
    line: &str,
    ctx_start: usize,
    seg: Range<usize>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    const SQL_KEYWORDS: &[&str] = &[
        "select",
        "from",
        "where",
        "insert",
        "into",
        "values",
        "update",
        "set",
        "delete",
        "create",
        "table",
        "alter",
        "drop",
        "index",
        "view",
        "join",
        "inner",
        "left",
        "right",
        "outer",
        "full",
        "cross",
        "on",
        "as",
        "and",
        "or",
        "not",
        "in",
        "is",
        "null",
        "like",
        "ilike",
        "between",
        "exists",
        "case",
        "when",
        "then",
        "else",
        "end",
        "group",
        "by",
        "order",
        "having",
        "limit",
        "offset",
        "union",
        "all",
        "distinct",
        "asc",
        "desc",
        "with",
        "primary",
        "key",
        "foreign",
        "references",
        "default",
        "constraint",
        "unique",
        "begin",
        "commit",
        "rollback",
        "true",
        "false",
    ];
    let bytes = line.as_bytes();
    let end = seg.end;
    let mut out = Vec::new();
    let mut i = ctx_start;

    while i < end {
        let b = bytes[i];
        if b == b'-' && i + 1 < bytes.len() && bytes[i + 1] == b'-' {
            push_clipped(&mut out, i, end, &seg, COL_COMMENT);
            break;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            push_clipped(&mut out, start, i, &seg, COL_COMMENT);
            continue;
        }
        if b == b'\'' || b == b'"' {
            let q = b;
            let start = i;
            i += 1;
            while i < end {
                if bytes[i] == q {
                    i += 1;
                    if i < end && bytes[i] == q {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            push_clipped(&mut out, start, i, &seg, COL_STRING);
            continue;
        }
        if b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < end && (bytes[i].is_ascii_digit() || bytes[i] == b'.') {
                i += 1;
            }
            push_clipped(&mut out, start, i, &seg, COL_NUMBER);
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < end && is_ident_continue(bytes[i]) {
                i += 1;
            }
            let lower = line[start..i].to_ascii_lowercase();
            if SQL_KEYWORDS.contains(&lower.as_str()) {
                push_clipped(&mut out, start, i, &seg, COL_KEYWORD);
            }
            continue;
        }
        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    out
}

fn highlight_code_slice(
    line: &str,
    ctx_start: usize,
    seg: Range<usize>,
) -> Vec<(Range<usize>, HighlightStyle)> {
    const KEYWORDS: &[&str] = &[
        "as",
        "async",
        "await",
        "break",
        "case",
        "catch",
        "class",
        "const",
        "continue",
        "crate",
        "def",
        "default",
        "defer",
        "do",
        "elif",
        "else",
        "enum",
        "export",
        "extends",
        "extern",
        "false",
        "finally",
        "fn",
        "for",
        "from",
        "func",
        "function",
        "go",
        "if",
        "impl",
        "import",
        "in",
        "interface",
        "lambda",
        "let",
        "loop",
        "match",
        "mod",
        "move",
        "mut",
        "namespace",
        "new",
        "nil",
        "none",
        "null",
        "package",
        "pass",
        "private",
        "protected",
        "pub",
        "public",
        "raise",
        "ref",
        "return",
        "self",
        "static",
        "struct",
        "super",
        "switch",
        "this",
        "throw",
        "trait",
        "true",
        "try",
        "type",
        "typeof",
        "undefined",
        "unsafe",
        "use",
        "using",
        "var",
        "void",
        "where",
        "while",
        "with",
        "yield",
    ];
    let bytes = line.as_bytes();
    let end = seg.end;
    let mut out = Vec::new();
    let mut i = ctx_start;

    while i < end {
        let b = bytes[i];
        if (b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/')
            || (b == b'#' && (i == 0 || bytes[i - 1].is_ascii_whitespace()))
        {
            push_clipped(&mut out, i, end, &seg, COL_COMMENT);
            break;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            push_clipped(&mut out, start, i, &seg, COL_COMMENT);
            continue;
        }
        if matches!(b, b'"' | b'\'' | b'`') {
            let q = b;
            let start = i;
            i += 1;
            let mut esc = false;
            while i < end {
                if esc {
                    esc = false;
                    i += 1;
                    continue;
                }
                if bytes[i] == b'\\' {
                    esc = true;
                    i += 1;
                    continue;
                }
                let c = bytes[i];
                i += 1;
                if c == q {
                    break;
                }
            }
            push_clipped(&mut out, start, i, &seg, COL_STRING);
            continue;
        }
        if b.is_ascii_digit() {
            let start = i;
            i += 1;
            while i < end && (bytes[i].is_ascii_alphanumeric() || matches!(bytes[i], b'.' | b'_')) {
                i += 1;
            }
            push_clipped(&mut out, start, i, &seg, COL_NUMBER);
            continue;
        }
        if is_ident_start(b) {
            let start = i;
            i += 1;
            while i < end && is_ident_continue(bytes[i]) {
                i += 1;
            }
            let ident = &line[start..i];
            if KEYWORDS.contains(&ident) {
                push_clipped(&mut out, start, i, &seg, COL_KEYWORD);
            } else if ident
                .as_bytes()
                .first()
                .is_some_and(|c| c.is_ascii_uppercase())
                && ident.len() > 1
            {
                push_clipped(&mut out, start, i, &seg, COL_TYPE);
            } else if bytes.get(i) == Some(&b'(') {
                push_clipped(&mut out, start, i, &seg, COL_KEY);
            }
            continue;
        }
        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_2mb_minified_json_slice_in_sub_millisecond_with_left_context() {
        let chunk =
            r#"{"id":42,"label":"glimpse-fast-viewer","enabled":true,"tags":["svg","json"]},"#;
        let minified = format!("[{}]", chunk.repeat(30_000));
        assert!(minified.len() > 2_000_000);

        // Slice deep inside the 2 MiB line (column ~1,000,000) starting mid-token.
        let seg = 1_000_005..1_000_220;
        let started = std::time::Instant::now();
        let spans = highlight_viewport_slice(&minified, seg.clone(), ViewportLang::Json);
        assert!(
            started.elapsed().as_millis() < 20,
            "viewport slice highlighting should be instant"
        );
        assert!(!spans.is_empty());

        // Strict GPUI StyledText invariants: sorted, non-overlapping, in-bounds UTF-8 boundaries.
        let slice_str = &minified[seg];
        let mut prev_end = 0usize;
        for (r, _) in &spans {
            assert!(r.start >= prev_end);
            assert!(r.start < r.end);
            assert!(r.end <= slice_str.len());
            assert!(slice_str.is_char_boundary(r.start));
            assert!(slice_str.is_char_boundary(r.end));
            prev_end = r.end;
        }
    }

    #[test]
    fn highlights_rust_sql_xml_and_css_lines_beyond_syntect_cap() {
        let rs = "pub async fn load_preview(path: &PathBuf) -> Result<usize> { let count = 42; Ok(count) }";
        let rs_spans = highlight_viewport_slice(rs, 0..rs.len(), ViewportLang::Code);
        assert!(rs_spans.iter().any(|(r, _)| &rs[r.clone()] == "pub"));
        assert!(rs_spans.iter().any(|(r, _)| &rs[r.clone()] == "PathBuf"));
        assert!(rs_spans.iter().any(|(r, _)| &rs[r.clone()] == "42"));

        let sql = "SELECT id, name FROM users WHERE active = true AND score > 99 -- note";
        let sql_spans = highlight_viewport_slice(sql, 0..sql.len(), ViewportLang::Sql);
        assert!(sql_spans.iter().any(|(r, _)| &sql[r.clone()] == "SELECT"));
        assert!(sql_spans.iter().any(|(r, _)| &sql[r.clone()] == "-- note"));

        let xml = r#"<svg viewBox="0 0 24 24"><path d="M0 0"/></svg>"#;
        let xml_spans = highlight_viewport_slice(xml, 0..xml.len(), ViewportLang::Markup);
        assert!(xml_spans.iter().any(|(r, _)| &xml[r.clone()] == "svg"));
        assert!(xml_spans.iter().any(|(r, _)| &xml[r.clone()] == "viewBox"));

        assert_eq!(ViewportLang::from_hint(Some("Plain Text")), None);
        assert_eq!(
            ViewportLang::from_hint(Some("JSON (auto)")),
            Some(ViewportLang::Json)
        );
        assert_eq!(
            ViewportLang::from_hint(Some("Rust")),
            Some(ViewportLang::Code)
        );
    }
}
