//! Built-in text, source code, diff, JSON/TOML/YAML/XML/INI, and CSV/TSV previewer.
//!
//! Features automatic charset detection (`chardetng` + `encoding_rs`), 4 MB bounded reads with
//! UTF-8 safe tail trimming, eager first-150-line syntax highlighting + lazy viewport slicing,
//! JSON pretty-print / minify toggle, and CSV/TSV virtualized `DataGrid` + Source mode toggle.

use anyhow::Result;
use glimpse_core::{
    CancelToken, DefaultCopy, EventTarget, FileProbe, GridCell, GridColumn, GridRow, HeaderItem,
    HighlightRequest, HostEffect, IconToken, InspectorField, InspectorSection, PluginView,
    RenderContext, SegmentOption, StatusItem, TableAlignment, UiNode, UiTone, cap, format_bytes,
};
use serde::{Deserialize, Serialize};

use crate::{BuiltinDispatchOutcome, ExternalHighlightFn, highlight_with_fallback, read_bounded};

pub const PLUGIN_ID: &str = "builtin.text";
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;
const INITIAL_HL_LINES: usize = 150;
const MAX_CSV_ROWS: usize = 20_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TextSession {
    /// For JSON: `"pretty"` or `"raw"`; for CSV/TSV: `"table"` or `"source"`.
    #[serde(default)]
    mode: String,
    #[serde(default)]
    sort_col: Option<usize>,
    #[serde(default = "default_true")]
    sort_asc: bool,
}

fn default_true() -> bool {
    true
}

pub fn supports_probe(probe: &FileProbe) -> bool {
    let ext = probe.extension.as_deref().unwrap_or("");
    if matches!(
        ext,
        "txt"
            | "text"
            | "log"
            | "rs"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "cxx"
            | "hpp"
            | "hh"
            | "go"
            | "java"
            | "kt"
            | "kts"
            | "cs"
            | "swift"
            | "dart"
            | "zig"
            | "js"
            | "mjs"
            | "cjs"
            | "jsx"
            | "ts"
            | "mts"
            | "cts"
            | "tsx"
            | "py"
            | "pyi"
            | "rb"
            | "php"
            | "lua"
            | "pl"
            | "r"
            | "scala"
            | "ex"
            | "exs"
            | "erl"
            | "hs"
            | "ml"
            | "clj"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "ps1"
            | "psm1"
            | "bat"
            | "cmd"
            | "sql"
            | "json"
            | "jsonc"
            | "jsonl"
            | "ndjson"
            | "toml"
            | "yml"
            | "yaml"
            | "xml"
            | "plist"
            | "xaml"
            | "csproj"
            | "ini"
            | "cfg"
            | "conf"
            | "env"
            | "properties"
            | "css"
            | "scss"
            | "sass"
            | "less"
            | "vue"
            | "svelte"
            | "diff"
            | "patch"
            | "csv"
            | "tsv"
            | "mk"
            | "cmake"
            | "gradle"
            | "proto"
            | "graphql"
            | "gql"
            | "tf"
            | "hcl"
            | "nix"
            | "vim"
            | "tex"
            | "bib"
            | "rst"
            | "adoc"
            | "org"
            | "gitignore"
            | "gitattributes"
            | "editorconfig"
            | "dockerignore"
            | "lock"
    ) {
        return true;
    }
    let lower = probe.file_name.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "readme"
            | "license"
            | "copying"
            | "notice"
            | "authors"
            | "changelog"
            | "makefile"
            | "gnumakefile"
            | "dockerfile"
            | "containerfile"
            | "cmakelists.txt"
            | "justfile"
            | "procfile"
            | "gemfile"
            | "rakefile"
            | "podfile"
            | "vagrantfile"
            | ".gitignore"
            | ".gitattributes"
            | ".editorconfig"
            | ".env"
            | ".bashrc"
            | ".zshrc"
    ) {
        return true;
    }
    if probe.mime.as_deref().is_some_and(|m| {
        m.starts_with("text/") || m == "application/json" || m == "application/xml"
    }) {
        return true;
    }
    // Sniff up to 4 KB for small extensionless / unknown files: if valid text without NUL bytes,
    // handle cleanly as text instead of Hex!
    if probe.file_size > 0
        && probe.file_size <= MAX_TEXT_BYTES as u64
        && let Ok((sample, _)) = read_bounded(&probe.path, 4096)
    {
        return looks_like_text(&sample);
    }
    probe.file_size == 0
}

fn looks_like_text(sample: &[u8]) -> bool {
    if sample.is_empty() {
        return true;
    }
    // UTF-16 BOM
    if sample.starts_with(&[0xFF, 0xFE]) || sample.starts_with(&[0xFE, 0xFF]) {
        return true;
    }
    if sample.contains(&0) {
        return false;
    }
    if std::str::from_utf8(sample).is_ok() {
        return true;
    }
    let ctrl = sample
        .iter()
        .filter(|&&b| b < 0x09 || (b > 0x0D && b < 0x20))
        .count();
    ctrl * 20 < sample.len()
}

fn trim_incomplete_utf8_tail(bytes: &[u8]) -> &[u8] {
    let mut end = bytes.len();
    let min_start = end.saturating_sub(4);
    while end > min_start && std::str::from_utf8(&bytes[..end]).is_err() {
        let b = bytes[end - 1];
        // Stop trimming if we hit an ASCII byte (earlier error is inside the body, not a split tail).
        if b < 0x80 {
            return bytes;
        }
        end -= 1;
        if (b & 0xC0) != 0x80 {
            break;
        }
    }
    &bytes[..end]
}

pub(crate) fn decode_text_bytes(raw: &[u8]) -> (String, &'static str) {
    if let Some(stripped) = raw.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        let safe = trim_incomplete_utf8_tail(stripped);
        return (String::from_utf8_lossy(safe).into_owned(), "UTF-8 BOM");
    }
    if let Some(stripped) = raw.strip_prefix(&[0xFF, 0xFE]) {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(stripped);
        return (cow.into_owned(), "UTF-16 LE");
    }
    if let Some(stripped) = raw.strip_prefix(&[0xFE, 0xFF]) {
        let (cow, _, _) = encoding_rs::UTF_16BE.decode(stripped);
        return (cow.into_owned(), "UTF-16 BE");
    }
    let safe = trim_incomplete_utf8_tail(raw);
    if let Ok(s) = std::str::from_utf8(safe) {
        return (s.to_string(), "UTF-8");
    }
    let mut detector = chardetng::EncodingDetector::new();
    detector.feed(raw, true);
    let enc = detector.guess(None, true);
    let (cow, _, _) = enc.decode(raw);
    (cow.into_owned(), enc.name())
}

pub fn open(
    probe: &FileProbe,
    ctx: &RenderContext,
    cancel: &CancelToken,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> Result<PluginView> {
    let ext = probe.extension.as_deref().unwrap_or("");
    let default_mode = match ext {
        "csv" | "tsv" => "table".to_string(),
        "json" => "pretty".to_string(),
        _ => "source".to_string(),
    };
    let session = TextSession {
        mode: default_mode,
        sort_col: None,
        sort_asc: true,
    };
    render_text(probe, &session, ctx, cancel, external_hl)
}

pub fn dispatch(
    probe: &FileProbe,
    session_state: Option<&str>,
    event_id: &str,
    payload: Option<&str>,
    ctx: &RenderContext,
    cancel: &CancelToken,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> Result<BuiltinDispatchOutcome> {
    let mut session: TextSession = session_state
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    match event_id {
        "set_mode" => {
            if let Some(m) = payload {
                session.mode = m.to_string();
            }
        }
        "sort_col" => {
            if let Some(col) = payload.and_then(|p| p.parse::<usize>().ok()) {
                if session.sort_col == Some(col) {
                    session.sort_asc = !session.sort_asc;
                } else {
                    session.sort_col = Some(col);
                    session.sort_asc = true;
                }
            }
        }
        _ => {}
    }
    let view = render_text(probe, &session, ctx, cancel, external_hl)?;
    Ok(BuiltinDispatchOutcome::View(Box::new(view)))
}

fn render_text(
    probe: &FileProbe,
    session: &TextSession,
    ctx: &RenderContext,
    cancel: &CancelToken,
    external_hl: Option<ExternalHighlightFn<'_>>,
) -> Result<PluginView> {
    let locale = crate::locale_of(ctx);
    let (bytes, truncated) = read_bounded(&probe.path, MAX_TEXT_BYTES)?;
    if cancel.is_cancelled() {
        anyhow::bail!("cancelled");
    }
    let (raw_text, encoding) = decode_text_bytes(&bytes);
    let ext = probe.extension.as_deref().unwrap_or("");

    // CSV / TSV table view
    if matches!(ext, "csv" | "tsv") && session.mode != "source" {
        return render_delimited_table(
            probe,
            &raw_text,
            encoding,
            truncated,
            ext == "tsv",
            session,
            locale,
        );
    }

    // JSON pretty-print / minify toggle
    let mut extra_status: Option<(String, UiTone)> = None;
    let display_text = if ext == "json" && !truncated {
        match serde_json::from_str::<serde_json::Value>(&raw_text) {
            Ok(val) => {
                let valid_lbl = locale
                    .tr("JSON 有效", "JSON 有效", "有効な JSON", "Valid JSON")
                    .to_string();
                if session.mode == "raw" {
                    extra_status = Some((valid_lbl, UiTone::Default));
                    serde_json::to_string(&val).unwrap_or_else(|_| raw_text.clone())
                } else {
                    extra_status = Some((valid_lbl, UiTone::Accent));
                    serde_json::to_string_pretty(&val).unwrap_or_else(|_| raw_text.clone())
                }
            }
            Err(_) => {
                extra_status = Some((
                    locale
                        .tr(
                            "JSON 格式无效",
                            "JSON 格式無效",
                            "無効な JSON",
                            "Invalid JSON",
                        )
                        .to_string(),
                    UiTone::Warning,
                ));
                raw_text.clone()
            }
        }
    } else {
        raw_text.clone()
    };

    let head = slice_first_lines(&display_text, INITIAL_HL_LINES);
    let hl_req = HighlightRequest {
        content: head.to_string(),
        language_hint: None,
        file_name: probe.file_name.clone(),
        left_context: None,
        max_lines: Some(INITIAL_HL_LINES),
        dark_mode: ctx.dark_mode,
    };
    let hl = highlight_with_fallback(&hl_req, external_hl);
    let line_count = display_text.bytes().filter(|&b| b == b'\n').count() + 1;

    let body = UiNode::VirtualText {
        id: "builtin-text-vt".into(),
        content: display_text.clone(),
        language: hl.detected_language.clone(),
        file_name: probe.file_name.clone(),
        highlighted_lines: (!hl.lines.is_empty()).then_some(hl.lines),
        show_line_numbers: true,
        allow_word_wrap: true,
        allow_minimap: true,
        highlight_capability: Some(cap::TEXT_HIGHLIGHT.to_string()),
    };

    let mut view = PluginView::new(PLUGIN_ID, &probe.file_name, body);
    view.title_icon = Some(if hl.detected_language.is_some() {
        IconToken::Code
    } else {
        IconToken::FileText
    });
    view.subtitle = Some(format_bytes(probe.file_size));
    view.session_state = serde_json::to_string(session).ok();
    view.default_copy = Some(DefaultCopy::Text {
        text: display_text,
        toast: None,
    });

    if ext == "json" {
        view.header_items.push(HeaderItem::Segmented {
            id: "json-mode".into(),
            selected: if session.mode == "raw" {
                "raw".into()
            } else {
                "pretty".into()
            },
            options: vec![
                SegmentOption {
                    value: "pretty".into(),
                    label: locale.tr("格式化", "格式化", "整形", "Pretty").into(),
                    icon: Some(IconToken::Sparkles),
                    tooltip: None,
                    action: EventTarget::plugin_with("set_mode", "pretty"),
                },
                SegmentOption {
                    value: "raw".into(),
                    label: locale.tr("压缩", "壓縮", "圧縮", "Compact").into(),
                    icon: Some(IconToken::Code),
                    tooltip: None,
                    action: EventTarget::plugin_with("set_mode", "raw"),
                },
            ],
        });
    } else if matches!(ext, "csv" | "tsv") {
        view.header_items.push(HeaderItem::Segmented {
            id: "csv-mode".into(),
            selected: "source".into(),
            options: vec![
                SegmentOption {
                    value: "table".into(),
                    label: locale.tr("表格", "表格", "テーブル", "Table").into(),
                    icon: Some(IconToken::Table),
                    tooltip: None,
                    action: EventTarget::plugin_with("set_mode", "table"),
                },
                SegmentOption {
                    value: "source".into(),
                    label: locale.tr("源码", "原始碼", "ソース", "Source").into(),
                    icon: Some(IconToken::Code),
                    tooltip: None,
                    action: EventTarget::plugin_with("set_mode", "source"),
                },
            ],
        });
    }

    view.header_items.push(HeaderItem::icon_btn(
        "vt-wrap",
        IconToken::TextWrap,
        locale.tr("自动换行", "自動換行", "折り返し", "Word Wrap"),
        false,
        EventTarget::host(HostEffect::ToggleWordWrap),
    ));
    view.header_items.push(HeaderItem::icon_btn(
        "vt-minimap",
        IconToken::Map,
        locale.tr("代码缩略图", "程式碼縮圖", "ミニマップ", "Minimap"),
        false,
        EventTarget::host(HostEffect::ToggleMinimap),
    ));

    if let Some(lang) = &hl.detected_language {
        view.status_items
            .push(StatusItem::left("lang", lang.clone()));
    }
    view.status_items
        .push(StatusItem::right("encoding", encoding));
    if let Some((txt, tone)) = extra_status {
        let mut st = StatusItem::left("json-valid", txt);
        st.tone = tone;
        view.status_items.push(st);
    }
    if truncated {
        let cap_str = format_bytes(MAX_TEXT_BYTES as u64);
        let trunc_msg = match locale {
            glimpse_core::Locale::ZhCn => format!("仅显示前 {cap_str}"),
            glimpse_core::Locale::ZhTw => format!("僅顯示前 {cap_str}"),
            glimpse_core::Locale::Ja => format!("先頭 {cap_str} のみ表示"),
            glimpse_core::Locale::En => format!("First {cap_str} shown"),
        };
        let mut st = StatusItem::left("trunc", trunc_msg);
        st.tone = UiTone::Warning;
        view.status_items.push(st);
    }

    let mut fields = vec![
        InspectorField::kv("Encoding", encoding),
        InspectorField::kv("Lines", line_count.to_string()),
    ];
    if let Some(lang) = hl.detected_language {
        fields.push(InspectorField::kv(
            locale.tr("语言", "語言", "言語", "Language"),
            lang,
        ));
    }
    view.inspector_sections.push(InspectorSection {
        id: "builtin.text.info".into(),
        title: locale.tr("文档", "文件", "ドキュメント", "Document").into(),
        priority: 10,
        fields,
    });

    Ok(view)
}

fn render_delimited_table(
    probe: &FileProbe,
    text: &str,
    encoding: &str,
    truncated: bool,
    is_tsv: bool,
    session: &TextSession,
    locale: glimpse_core::Locale,
) -> Result<PluginView> {
    let delim = if is_tsv { '\t' } else { ',' };
    let mut parsed_rows: Vec<Vec<String>> = Vec::new();
    for line in text.lines().take(MAX_CSV_ROWS + 1) {
        if line.is_empty() && parsed_rows.is_empty() {
            continue;
        }
        parsed_rows.push(parse_csv_line(line, delim));
    }

    let header_cells = if !parsed_rows.is_empty() {
        parsed_rows.remove(0)
    } else {
        Vec::new()
    };
    let col_count = header_cells
        .len()
        .max(parsed_rows.iter().map(Vec::len).max().unwrap_or(0))
        .max(1);

    let col_prefix = locale.tr("列", "欄", "列", "Col");
    let columns: Vec<GridColumn> = (0..col_count)
        .map(|i| {
            let label = header_cells
                .get(i)
                .filter(|s| !s.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| format!("{col_prefix} {}", i + 1));
            GridColumn {
                id: i.to_string(),
                label,
                width_weight: 1.0,
                min_width: 80.0,
                max_width: Some(360.0),
                align: TableAlignment::Left,
                sortable: true,
            }
        })
        .collect();

    if let Some(col) = session.sort_col {
        parsed_rows.sort_by(|a, b| {
            let va = a.get(col).map(String::as_str).unwrap_or("");
            let vb = b.get(col).map(String::as_str).unwrap_or("");
            let ord = match (va.parse::<f64>(), vb.parse::<f64>()) {
                (Ok(na), Ok(nb)) => na.total_cmp(&nb),
                _ => va.to_ascii_lowercase().cmp(&vb.to_ascii_lowercase()),
            };
            if session.sort_asc { ord } else { ord.reverse() }
        });
    }

    let row_count = parsed_rows.len();
    let rows: Vec<GridRow> = parsed_rows
        .into_iter()
        .enumerate()
        .map(|(r_idx, mut cells_raw)| {
            cells_raw.resize(col_count, String::new());
            let searchable = cells_raw.join(" ");
            GridRow {
                id: format!("r-{r_idx}"),
                depth: 0,
                selected: false,
                searchable_text: searchable,
                cells: cells_raw
                    .into_iter()
                    .map(|text| GridCell::Text { text })
                    .collect(),
                on_click: None,
            }
        })
        .collect();

    let body = UiNode::DataGrid {
        id: "builtin-csv-grid".into(),
        columns,
        rows,
        sort_col: session.sort_col,
        sort_asc: session.sort_asc,
        striped: true,
        compact: true,
        show_header: true,
        empty_message: Some(
            locale
                .tr("空表格", "空表格", "空のテーブル", "Empty table")
                .into(),
        ),
        on_sort: Some(EventTarget::plugin("sort_col")),
    };

    let rows_unit = locale.tr("行", "列", "行", "rows");
    let cols_unit = locale.tr("列", "欄", "列", "cols");
    let mut view = PluginView::new(PLUGIN_ID, &probe.file_name, body);
    view.title_icon = Some(IconToken::Table);
    view.subtitle = Some(format!("{row_count} {rows_unit} · {col_count} {cols_unit}"));
    view.session_state = serde_json::to_string(session).ok();
    view.default_copy = Some(DefaultCopy::Text {
        text: text.to_string(),
        toast: None,
    });
    view.header_items.push(HeaderItem::Segmented {
        id: "csv-mode".into(),
        selected: "table".into(),
        options: vec![
            SegmentOption {
                value: "table".into(),
                label: locale.tr("表格", "表格", "テーブル", "Table").into(),
                icon: Some(IconToken::Table),
                tooltip: None,
                action: EventTarget::plugin_with("set_mode", "table"),
            },
            SegmentOption {
                value: "source".into(),
                label: locale.tr("源码", "原始碼", "ソース", "Source").into(),
                icon: Some(IconToken::Code),
                tooltip: None,
                action: EventTarget::plugin_with("set_mode", "source"),
            },
        ],
    });
    view.status_items.push(StatusItem::left(
        "csv-stats",
        format!("{row_count} {rows_unit} × {col_count} {cols_unit}"),
    ));
    view.status_items.push(StatusItem::right("enc", encoding));
    if truncated {
        let mut st = StatusItem::left(
            "trunc",
            locale.tr("已截断", "已截斷", "省略あり", "Truncated"),
        );
        st.tone = UiTone::Warning;
        view.status_items.push(st);
    }
    Ok(view)
}

fn parse_csv_line(line: &str, delim: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    cur.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur.push(c);
            }
        } else if c == '"' && cur.is_empty() {
            in_quotes = true;
        } else if c == delim {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
    }
    out.push(cur);
    out
}

pub(crate) fn slice_first_lines(content: &str, max_lines: usize) -> &str {
    if max_lines == 0 || content.is_empty() {
        return "";
    }
    let mut lines = 0usize;
    for (idx, &b) in content.as_bytes().iter().enumerate() {
        if b == b'\n' {
            lines += 1;
            if lines >= max_lines {
                return &content[..=idx];
            }
        }
    }
    content
}
