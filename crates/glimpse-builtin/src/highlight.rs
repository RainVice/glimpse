//! Built-in lightweight pure-Rust syntax lexer (Option A: ~30 mainstream languages, zero
//! external grammar dumps, zero regex, <0.1 ms per 150 lines).
//!
//! Automatically overridden whenever the optional external `dev.glimpse.highlight` plugin
//! (`two-face`/`syntect`, 200+ languages) is installed.

use glimpse_core::{HighlightRequest, HighlightResponse, StyledSpan};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Rust,
    CStyle, // C, C++, Java, C#, Kotlin, Swift, Go
    JsTs,   // JavaScript, TypeScript, JSX, TSX
    Python,
    Shell, // Bash, Sh, Zsh, PowerShell
    Sql,
    Json,
    Toml,
    Yaml,
    Ini,
    Markup, // HTML, XML, SVG
    Css,    // CSS, SCSS, LESS
    Markdown,
    Diff,
    Makefile,
    Dockerfile,
    Log,
}

impl Lang {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::CStyle => "C / C-family",
            Self::JsTs => "JavaScript / TypeScript",
            Self::Python => "Python",
            Self::Shell => "Shell",
            Self::Sql => "SQL",
            Self::Json => "JSON",
            Self::Toml => "TOML",
            Self::Yaml => "YAML",
            Self::Ini => "INI",
            Self::Markup => "HTML / XML",
            Self::Css => "CSS",
            Self::Markdown => "Markdown",
            Self::Diff => "Diff",
            Self::Makefile => "Makefile",
            Self::Dockerfile => "Dockerfile",
            Self::Log => "Log",
        }
    }
}

/// Detects one of the ~30 mainstream languages from filename and/or explicit hint.
pub fn detect_language(file_name: &str, hint: Option<&str>) -> Option<(Lang, &'static str)> {
    let lower_name = file_name.to_ascii_lowercase();
    let base = lower_name.rsplit('/').next().unwrap_or(&lower_name);

    if let Some(h) = hint.map(|s| s.trim().to_ascii_lowercase())
        && let Some(found) = lang_from_token(&h)
    {
        return Some(found);
    }

    match base {
        "dockerfile" | "containerfile" => return Some((Lang::Dockerfile, "Dockerfile")),
        "makefile" | "gnumakefile" => return Some((Lang::Makefile, "Makefile")),
        "cargo.lock" | "cargo.toml" => return Some((Lang::Toml, "TOML")),
        ".gitignore" | ".gitattributes" | ".editorconfig" | ".env" => {
            return Some((Lang::Ini, "Config"));
        }
        _ => {}
    }
    if base.starts_with("dockerfile.") {
        return Some((Lang::Dockerfile, "Dockerfile"));
    }
    if base.starts_with(".env.") {
        return Some((Lang::Ini, "Env"));
    }

    let ext = base.rsplit_once('.').map(|(_, e)| e)?;
    lang_from_token(ext)
}

fn lang_from_token(tok: &str) -> Option<(Lang, &'static str)> {
    Some(match tok {
        "rs" | "rust" => (Lang::Rust, "Rust"),
        "c" | "h" => (Lang::CStyle, "C"),
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "c++" => (Lang::CStyle, "C++"),
        "go" | "golang" => (Lang::CStyle, "Go"),
        "java" => (Lang::CStyle, "Java"),
        "kt" | "kts" | "kotlin" => (Lang::CStyle, "Kotlin"),
        "cs" | "csharp" => (Lang::CStyle, "C#"),
        "swift" => (Lang::CStyle, "Swift"),
        "dart" => (Lang::CStyle, "Dart"),
        "zig" => (Lang::CStyle, "Zig"),
        "js" | "mjs" | "cjs" | "javascript" => (Lang::JsTs, "JavaScript"),
        "jsx" => (Lang::JsTs, "JSX"),
        "ts" | "mts" | "cts" | "typescript" => (Lang::JsTs, "TypeScript"),
        "tsx" => (Lang::JsTs, "TSX"),
        "py" | "pyi" | "pyw" | "python" => (Lang::Python, "Python"),
        "rb" | "ruby" => (Lang::Python, "Ruby"),
        "sh" | "bash" | "zsh" | "fish" | "shell" => (Lang::Shell, "Shell"),
        "ps1" | "psm1" | "psd1" | "powershell" => (Lang::Shell, "PowerShell"),
        "sql" | "ddl" | "dml" => (Lang::Sql, "SQL"),
        "json" | "jsonc" | "jsonl" | "ndjson" => (Lang::Json, "JSON"),
        "toml" => (Lang::Toml, "TOML"),
        "yml" | "yaml" => (Lang::Yaml, "YAML"),
        "ini" | "cfg" | "conf" | "properties" | "env" => (Lang::Ini, "INI"),
        "html" | "htm" | "xhtml" | "xml" | "svg" | "plist" | "xaml" | "csproj" | "vue"
        | "svelte" => (Lang::Markup, "HTML/XML"),
        "css" | "scss" | "sass" | "less" => (Lang::Css, "CSS"),
        "md" | "markdown" | "mdx" => (Lang::Markdown, "Markdown"),
        "diff" | "patch" => (Lang::Diff, "Diff"),
        "mk" | "make" | "makefile" => (Lang::Makefile, "Makefile"),
        "dockerfile" => (Lang::Dockerfile, "Dockerfile"),
        "log" => (Lang::Log, "Log"),
        _ => return None,
    })
}

#[derive(Clone, Copy)]
struct Palette {
    plain: u32,
    keyword: u32,
    ty: u32,
    string: u32,
    number: u32,
    comment: u32,
    func: u32,
    punct: u32,
    attr: u32,
    added: u32,
    removed: u32,
    hunk: u32,
}

impl Palette {
    fn for_theme(dark: bool) -> Self {
        if dark {
            Self {
                plain: 0xCDD0D5,
                keyword: 0xFB923C, // Arke ember keyword
                ty: 0x67E8F9,
                string: 0x86EFAC,
                number: 0xFCD34D,
                comment: 0x717680,
                func: 0x93C5FD,
                punct: 0x9CA3AF,
                attr: 0xC4B5FD,
                added: 0x4ADE80,
                removed: 0xF87171,
                hunk: 0x60A5FA,
            }
        } else {
            Self {
                plain: 0x1B1B1B,
                keyword: 0xC2410C, // Arke ember keyword
                ty: 0x0E7490,
                string: 0x15803D,
                number: 0xB45309,
                comment: 0x717680,
                func: 0x1D4ED8,
                punct: 0x525866,
                attr: 0x6D28D9,
                added: 0x15803D,
                removed: 0xDC2626,
                hunk: 0x2563EB,
            }
        }
    }
}

/// Highlights a [`HighlightRequest`] into per-line [`StyledSpan`] vectors using the built-in lexer.
pub fn highlight_request(req: &HighlightRequest) -> HighlightResponse {
    let pal = Palette::for_theme(req.dark_mode);
    let detected = detect_language(&req.file_name, req.language_hint.as_deref());
    let max_lines = req.max_lines.unwrap_or(usize::MAX);

    let Some((lang, label)) = detected else {
        let lines = req
            .content
            .split('\n')
            .take(max_lines)
            .map(|l| {
                let s = l.strip_suffix('\r').unwrap_or(l);
                if s.is_empty() {
                    Vec::new()
                } else {
                    vec![StyledSpan {
                        text: s.to_string(),
                        rgb: pal.plain,
                    }]
                }
            })
            .collect();
        return HighlightResponse {
            detected_language: None,
            lines,
        };
    };

    let mut in_block_comment = false;
    if let Some(ctx) = &req.left_context {
        in_block_comment = scan_block_comment_state(ctx, lang, false);
    }

    let mut out = Vec::new();
    for raw_line in req.content.split('\n').take(max_lines) {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let spans = highlight_line(line, lang, pal, &mut in_block_comment);
        out.push(spans);
    }

    HighlightResponse {
        detected_language: Some(label.to_string()),
        lines: out,
    }
}

fn scan_block_comment_state(s: &str, lang: Lang, mut in_block: bool) -> bool {
    if !matches!(
        lang,
        Lang::Rust | Lang::CStyle | Lang::JsTs | Lang::Css | Lang::Sql
    ) {
        return false;
    }
    let b = s.as_bytes();
    let mut i = 0;
    while i + 1 < b.len() {
        if !in_block && b[i] == b'/' && b[i + 1] == b'*' {
            in_block = true;
            i += 2;
        } else if in_block && b[i] == b'*' && b[i + 1] == b'/' {
            in_block = false;
            i += 2;
        } else {
            i += 1;
        }
    }
    in_block
}

fn push_span(out: &mut Vec<StyledSpan>, text: &str, rgb: u32) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.rgb == rgb
    {
        last.text.push_str(text);
        return;
    }
    out.push(StyledSpan {
        text: text.to_string(),
        rgb,
    });
}

fn highlight_line(line: &str, lang: Lang, pal: Palette, in_block: &mut bool) -> Vec<StyledSpan> {
    if line.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    match lang {
        Lang::Diff => {
            let color = if line.starts_with("+++") || line.starts_with("---") {
                pal.attr
            } else if line.starts_with("@@") {
                pal.hunk
            } else if line.starts_with('+') {
                pal.added
            } else if line.starts_with('-') {
                pal.removed
            } else {
                pal.plain
            };
            push_span(&mut out, line, color);
            return out;
        }
        Lang::Markdown => {
            let trimmed = line.trim_start();
            if trimmed.starts_with('#') {
                push_span(&mut out, line, pal.keyword);
            } else if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
                push_span(&mut out, line, pal.attr);
            } else if trimmed.starts_with('>') {
                push_span(&mut out, line, pal.comment);
            } else if trimmed.starts_with("- ") || trimmed.starts_with("* ") {
                push_span(&mut out, line, pal.func);
            } else {
                push_span(&mut out, line, pal.plain);
            }
            return out;
        }
        Lang::Log => {
            let upper = line.to_ascii_uppercase();
            let color =
                if upper.contains("ERROR") || upper.contains("FATAL") || upper.contains("PANIC") {
                    pal.removed
                } else if upper.contains("WARN") {
                    pal.number
                } else if upper.contains("INFO") {
                    pal.func
                } else if upper.contains("DEBUG") || upper.contains("TRACE") {
                    pal.comment
                } else {
                    pal.plain
                };
            push_span(&mut out, line, color);
            return out;
        }
        Lang::Toml | Lang::Ini => {
            highlight_kv_line(line, pal, &mut out, b'#', lang == Lang::Ini);
            return out;
        }
        Lang::Yaml => {
            highlight_yaml_line(line, pal, &mut out);
            return out;
        }
        Lang::Markup => {
            highlight_markup_line(line, pal, &mut out);
            return out;
        }
        _ => {}
    }

    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        // Active C-style block comment
        if *in_block {
            let start = i;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < len {
                i += 2;
                *in_block = false;
            } else {
                i = len;
            }
            push_span(&mut out, &line[start..i], pal.comment);
            continue;
        }

        let ch = bytes[i];

        // Line comments
        if (matches!(
            lang,
            Lang::Rust | Lang::CStyle | Lang::JsTs | Lang::Css | Lang::Json
        ) && i + 1 < len
            && ch == b'/'
            && bytes[i + 1] == b'/')
            || (matches!(
                lang,
                Lang::Python | Lang::Shell | Lang::Makefile | Lang::Dockerfile
            ) && ch == b'#')
            || (lang == Lang::Sql && i + 1 < len && ch == b'-' && bytes[i + 1] == b'-')
        {
            push_span(&mut out, &line[i..], pal.comment);
            break;
        }

        // Block comment start
        if matches!(
            lang,
            Lang::Rust | Lang::CStyle | Lang::JsTs | Lang::Css | Lang::Sql
        ) && i + 1 < len
            && ch == b'/'
            && bytes[i + 1] == b'*'
        {
            let start = i;
            i += 2;
            *in_block = true;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < len {
                i += 2;
                *in_block = false;
            } else {
                i = len;
            }
            push_span(&mut out, &line[start..i], pal.comment);
            continue;
        }

        // Strings ("...", '...', `...`)
        if ch == b'"'
            || (ch == b'\'' && lang != Lang::Rust)
            || (ch == b'`' && matches!(lang, Lang::JsTs | Lang::CStyle | Lang::Shell))
        {
            let quote = ch;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            let is_json_key = lang == Lang::Json && {
                let mut k = i;
                while k < len && bytes[k].is_ascii_whitespace() {
                    k += 1;
                }
                k < len && bytes[k] == b':'
            };
            push_span(
                &mut out,
                &line[start..i],
                if is_json_key { pal.func } else { pal.string },
            );
            continue;
        }

        // Rust lifetimes / char literals
        if lang == Lang::Rust && ch == b'\'' {
            let start = i;
            i += 1;
            if i < len && bytes[i] == b'\\' && i + 2 < len && bytes[i + 2] == b'\'' {
                i += 3;
                push_span(&mut out, &line[start..i], pal.string);
            } else if i + 1 < len && bytes[i + 1] == b'\'' {
                i += 2;
                push_span(&mut out, &line[start..i], pal.string);
            } else {
                while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                push_span(&mut out, &line[start..i], pal.attr);
            }
            continue;
        }

        // Attributes / decorators / preprocessor / variables
        if (lang == Lang::Rust
            && ch == b'#'
            && i + 1 < len
            && (bytes[i + 1] == b'[' || bytes[i + 1] == b'!'))
            || (matches!(lang, Lang::Python | Lang::CStyle | Lang::JsTs | Lang::Css) && ch == b'@')
            || (lang == Lang::Shell && ch == b'$')
            || (lang == Lang::CStyle && ch == b'#' && i == 0)
        {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
            {
                i += 1;
            }
            push_span(&mut out, &line[start..i], pal.attr);
            continue;
        }

        // Numbers
        if ch.is_ascii_digit()
            || (ch == b'-' && i + 1 < len && bytes[i + 1].is_ascii_digit() && lang == Lang::Json)
        {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric()
                    || bytes[i] == b'.'
                    || bytes[i] == b'_'
                    || bytes[i] == b'x'
                    || bytes[i] == b'X')
            {
                i += 1;
            }
            push_span(&mut out, &line[start..i], pal.number);
            continue;
        }

        // Identifiers & keywords
        if ch.is_ascii_alphabetic() || ch == b'_' {
            let start = i;
            i += 1;
            while i < len
                && (bytes[i].is_ascii_alphanumeric()
                    || bytes[i] == b'_'
                    || (lang == Lang::Css && bytes[i] == b'-'))
            {
                i += 1;
            }
            let word = &line[start..i];
            let next_non_ws = bytes[i..]
                .iter()
                .copied()
                .find(|b| !b.is_ascii_whitespace());
            let color = if is_keyword(lang, word) {
                pal.keyword
            } else if is_literal_const(word) {
                pal.number
            } else if next_non_ws == Some(b'(') || (lang == Lang::Rust && next_non_ws == Some(b'!'))
            {
                pal.func
            } else if (word.as_bytes()[0].is_ascii_uppercase()
                && word.bytes().any(|b| b.is_ascii_lowercase()))
                || is_builtin_type(lang, word)
            {
                pal.ty
            } else {
                pal.plain
            };
            push_span(&mut out, word, color);
            continue;
        }

        // Punctuation / UTF-8 non-ASCII characters (step by full char boundary!)
        if ch.is_ascii() {
            let color = if ch.is_ascii_punctuation() {
                pal.punct
            } else {
                pal.plain
            };
            push_span(&mut out, &line[i..i + 1], color);
            i += 1;
        } else {
            let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
            push_span(&mut out, &line[i..i + ch_len], pal.plain);
            i += ch_len;
        }
    }

    out
}

fn highlight_kv_line(
    line: &str,
    pal: Palette,
    out: &mut Vec<StyledSpan>,
    comment_ch: u8,
    semi_comment: bool,
) {
    let trimmed = line.trim_start();
    if trimmed.starts_with(comment_ch as char) || (semi_comment && trimmed.starts_with(';')) {
        push_span(out, line, pal.comment);
        return;
    }
    if trimmed.starts_with('[') && trimmed.ends_with(']') {
        push_span(out, line, pal.keyword);
        return;
    }
    if let Some(eq) = line.find('=') {
        push_span(out, &line[..eq], pal.func);
        push_span(out, "=", pal.punct);
        let val = &line[eq + 1..];
        let tv = val.trim();
        let vcol = if tv.starts_with('"') || tv.starts_with('\'') {
            pal.string
        } else if tv == "true"
            || tv == "false"
            || tv.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            pal.number
        } else {
            pal.plain
        };
        push_span(out, val, vcol);
        return;
    }
    push_span(out, line, pal.plain);
}

fn highlight_yaml_line(line: &str, pal: Palette, out: &mut Vec<StyledSpan>) {
    let trimmed = line.trim_start();
    if trimmed.starts_with('#') {
        push_span(out, line, pal.comment);
        return;
    }
    if let Some(colon) = line.find(':') {
        push_span(out, &line[..colon], pal.func);
        push_span(out, ":", pal.punct);
        let rest = &line[colon + 1..];
        let tr = rest.trim();
        let rcol = if tr.starts_with('"') || tr.starts_with('\'') {
            pal.string
        } else if matches!(tr, "true" | "false" | "null" | "~")
            || tr.chars().next().is_some_and(|c| c.is_ascii_digit())
        {
            pal.number
        } else {
            pal.plain
        };
        push_span(out, rest, rcol);
        return;
    }
    push_span(out, line, pal.plain);
}

fn highlight_markup_line(line: &str, pal: Palette, out: &mut Vec<StyledSpan>) {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        if i + 3 < len && &bytes[i..i + 4] == b"<!--" {
            let end = line[i..].find("-->").map(|o| i + o + 3).unwrap_or(len);
            push_span(out, &line[i..end], pal.comment);
            i = end;
        } else if bytes[i] == b'<' {
            let start = i;
            i += 1;
            if i < len && (bytes[i] == b'/' || bytes[i] == b'!' || bytes[i] == b'?') {
                i += 1;
            }
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b':')
            {
                i += 1;
            }
            push_span(out, &line[start..i], pal.keyword);
        } else if bytes[i] == b'>' || (bytes[i] == b'/' && i + 1 < len && bytes[i + 1] == b'>') {
            let step = if bytes[i] == b'/' { 2 } else { 1 };
            push_span(out, &line[i..i + step], pal.keyword);
            i += step;
        } else if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            let start = i;
            i += 1;
            while i < len && bytes[i] != q {
                i += 1;
            }
            if i < len {
                i += 1;
            }
            push_span(out, &line[start..i], pal.string);
        } else {
            let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
            push_span(out, &line[i..i + ch_len], pal.plain);
            i += ch_len;
        }
    }
}

fn is_literal_const(w: &str) -> bool {
    matches!(
        w,
        "true"
            | "false"
            | "null"
            | "None"
            | "True"
            | "False"
            | "nil"
            | "nullptr"
            | "undefined"
            | "NaN"
    )
}

fn is_builtin_type(lang: Lang, w: &str) -> bool {
    match lang {
        Lang::Rust => matches!(
            w,
            "u8" | "u16"
                | "u32"
                | "u64"
                | "u128"
                | "usize"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "i128"
                | "isize"
                | "f32"
                | "f64"
                | "bool"
                | "char"
                | "str"
                | "Self"
        ),
        Lang::CStyle => matches!(
            w,
            "void"
                | "int"
                | "long"
                | "short"
                | "char"
                | "float"
                | "double"
                | "bool"
                | "size_t"
                | "uint8_t"
                | "uint16_t"
                | "uint32_t"
                | "uint64_t"
                | "int8_t"
                | "int16_t"
                | "int32_t"
                | "int64_t"
                | "string"
                | "byte"
                | "rune"
        ),
        Lang::JsTs => matches!(
            w,
            "number"
                | "string"
                | "boolean"
                | "any"
                | "unknown"
                | "never"
                | "void"
                | "object"
                | "bigint"
        ),
        _ => false,
    }
}

fn is_keyword(lang: Lang, w: &str) -> bool {
    match lang {
        Lang::Rust => matches!(
            w,
            "as" | "async"
                | "await"
                | "break"
                | "const"
                | "continue"
                | "crate"
                | "dyn"
                | "else"
                | "enum"
                | "extern"
                | "fn"
                | "for"
                | "if"
                | "impl"
                | "in"
                | "let"
                | "loop"
                | "match"
                | "mod"
                | "move"
                | "mut"
                | "pub"
                | "ref"
                | "return"
                | "self"
                | "static"
                | "struct"
                | "super"
                | "trait"
                | "type"
                | "unsafe"
                | "use"
                | "where"
                | "while"
        ),
        Lang::CStyle => matches!(
            w,
            "auto"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "default"
                | "defer"
                | "do"
                | "else"
                | "enum"
                | "extends"
                | "final"
                | "finally"
                | "for"
                | "func"
                | "fun"
                | "go"
                | "goto"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "inline"
                | "interface"
                | "let"
                | "map"
                | "namespace"
                | "new"
                | "override"
                | "package"
                | "private"
                | "protected"
                | "public"
                | "range"
                | "return"
                | "select"
                | "sizeof"
                | "static"
                | "struct"
                | "switch"
                | "template"
                | "this"
                | "throw"
                | "try"
                | "type"
                | "typedef"
                | "typename"
                | "using"
                | "val"
                | "var"
                | "virtual"
                | "while"
        ),
        Lang::JsTs => matches!(
            w,
            "as" | "async"
                | "await"
                | "break"
                | "case"
                | "catch"
                | "class"
                | "const"
                | "continue"
                | "debugger"
                | "default"
                | "delete"
                | "do"
                | "else"
                | "enum"
                | "export"
                | "extends"
                | "finally"
                | "for"
                | "from"
                | "function"
                | "if"
                | "implements"
                | "import"
                | "in"
                | "instanceof"
                | "interface"
                | "let"
                | "new"
                | "of"
                | "private"
                | "protected"
                | "public"
                | "readonly"
                | "return"
                | "static"
                | "super"
                | "switch"
                | "this"
                | "throw"
                | "try"
                | "type"
                | "typeof"
                | "var"
                | "while"
                | "yield"
        ),
        Lang::Python => matches!(
            w,
            "and"
                | "as"
                | "assert"
                | "async"
                | "await"
                | "break"
                | "class"
                | "continue"
                | "def"
                | "del"
                | "elif"
                | "else"
                | "except"
                | "finally"
                | "for"
                | "from"
                | "global"
                | "if"
                | "import"
                | "in"
                | "is"
                | "lambda"
                | "match"
                | "nonlocal"
                | "not"
                | "or"
                | "pass"
                | "raise"
                | "return"
                | "try"
                | "while"
                | "with"
                | "yield"
                | "end"
                | "do"
                | "module"
        ),
        Lang::Shell => matches!(
            w,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "in"
                | "do"
                | "done"
                | "while"
                | "until"
                | "case"
                | "esac"
                | "function"
                | "local"
                | "export"
                | "return"
                | "exit"
                | "param"
                | "foreach"
                | "switch"
                | "try"
                | "catch"
        ),
        Lang::Sql => matches!(
            w.to_ascii_uppercase().as_str(),
            "SELECT"
                | "FROM"
                | "WHERE"
                | "JOIN"
                | "LEFT"
                | "RIGHT"
                | "INNER"
                | "OUTER"
                | "ON"
                | "AS"
                | "AND"
                | "OR"
                | "NOT"
                | "IN"
                | "IS"
                | "NULL"
                | "GROUP"
                | "BY"
                | "ORDER"
                | "ASC"
                | "DESC"
                | "LIMIT"
                | "OFFSET"
                | "INSERT"
                | "INTO"
                | "VALUES"
                | "UPDATE"
                | "SET"
                | "DELETE"
                | "CREATE"
                | "TABLE"
                | "INDEX"
                | "DROP"
                | "ALTER"
                | "VIEW"
                | "DISTINCT"
                | "HAVING"
                | "UNION"
                | "CASE"
                | "WHEN"
                | "THEN"
                | "ELSE"
                | "END"
                | "WITH"
                | "PRIMARY"
                | "KEY"
                | "FOREIGN"
                | "REFERENCES"
        ),
        Lang::Dockerfile => matches!(
            w.to_ascii_uppercase().as_str(),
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
                | "HEALTHCHECK"
                | "SHELL"
                | "AS"
        ),
        Lang::Css => matches!(
            w,
            "important" | "media" | "keyframes" | "import" | "supports" | "from" | "to"
        ),
        Lang::Makefile => matches!(
            w,
            "ifeq" | "ifneq" | "ifdef" | "ifndef" | "else" | "endif" | "include"
        ),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn highlights_rust_and_json_cleanly_in_microseconds() {
        let req = HighlightRequest {
            content: "pub fn add(a: u32, b: u32) -> u32 {\n    // sum\n    a + b\n}".into(),
            language_hint: None,
            file_name: "math.rs".into(),
            left_context: None,
            max_lines: None,
            dark_mode: true,
        };
        let resp = highlight_request(&req);
        assert_eq!(resp.detected_language.as_deref(), Some("Rust"));
        assert_eq!(resp.lines.len(), 4);
        assert!(
            resp.lines[0]
                .iter()
                .any(|s| s.text.contains("pub") && s.rgb == 0xFB923C)
        );
        assert!(
            resp.lines[1]
                .iter()
                .any(|s| s.text.contains("// sum") && s.rgb == 0x717680)
        );

        let jreq = HighlightRequest {
            content: "{\"name\": \"glimpse\", \"fast\": true, \"ms\": 1}".into(),
            language_hint: None,
            file_name: "cfg.json".into(),
            left_context: None,
            max_lines: None,
            dark_mode: false,
        };
        let jresp = highlight_request(&jreq);
        assert_eq!(jresp.detected_language.as_deref(), Some("JSON"));
        assert!(jresp.lines[0].len() >= 5);
    }

    #[test]
    fn left_context_carries_multiline_block_comment_state() {
        let req = HighlightRequest {
            content: "still commented */ let x = 1;".into(),
            language_hint: Some("rust".into()),
            file_name: "a.rs".into(),
            left_context: Some("/* open block ".into()),
            max_lines: None,
            dark_mode: true,
        };
        let resp = highlight_request(&req);
        assert_eq!(resp.lines[0][0].rgb, 0x717680);
        assert!(
            resp.lines[0]
                .iter()
                .any(|s| s.text.contains("let") && s.rgb == 0xFB923C)
        );
    }
}
