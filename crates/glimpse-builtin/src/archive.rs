//! Built-in common archive browser (`zip`, `tar`, `tgz`, `tar.gz`, `gz`) with Zip-Bomb-safe
//! single-entry extraction for instant `EmbeddedPreview`.
//!
//! Exotic formats (`7z`, `rar`, `iso`, `asar`, `xz`, `bz2`, `zst`) remain in the optional
//! external `dev.glimpse.archive` plugin (which takes priority automatically when installed).

use std::{
    fs::{self, File},
    io::{BufReader, Read},
    path::{Path, PathBuf},
};

use anyhow::{Result, bail};
use flate2::read::GzDecoder;
use glimpse_core::{
    CancelToken, EmbeddedTarget, EventTarget, FileProbe, GridCell, GridColumn, GridRow, IconToken,
    InspectorField, InspectorSection, PluginView, RenderContext, StatusItem, TableAlignment,
    TextSize, TextWeight, UiNode, UiTone, format_bytes,
};
use serde::{Deserialize, Serialize};

use crate::BuiltinDispatchOutcome;

pub const PLUGIN_ID: &str = "builtin.archive";
const MAX_LIST_ENTRIES: usize = 5000;
const MAX_EXTRACT_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ArchiveSession {
    #[serde(default)]
    sort_col: Option<usize>,
    #[serde(default = "default_true")]
    sort_asc: bool,
    #[serde(default)]
    selected_entry: Option<String>,
    #[serde(default)]
    extracted_path: Option<String>,
}

fn default_true() -> bool {
    true
}

struct ArchiveEntryMeta {
    name: String,
    is_dir: bool,
    size: u64,
    compressed: Option<u64>,
}

pub fn supports_ext(ext: &str, file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        return true;
    }
    matches!(ext, "zip" | "tar" | "gz" | "jar" | "war" | "whl")
}

pub fn open(probe: &FileProbe, ctx: &RenderContext, cancel: &CancelToken) -> Result<PluginView> {
    render_archive(probe, &ArchiveSession::default(), ctx, cancel)
}

pub fn dispatch(
    probe: &FileProbe,
    session_state: Option<&str>,
    event_id: &str,
    payload: Option<&str>,
    ctx: &RenderContext,
    cancel: &CancelToken,
) -> Result<BuiltinDispatchOutcome> {
    let mut session: ArchiveSession = session_state
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();

    match event_id {
        "sort" => {
            if let Some(c) = payload.and_then(|p| p.parse::<usize>().ok()) {
                if session.sort_col == Some(c) {
                    session.sort_asc = !session.sort_asc;
                } else {
                    session.sort_col = Some(c);
                    session.sort_asc = true;
                }
            }
        }
        "preview_entry" => {
            let entry_name = payload.unwrap_or("");
            if entry_name.is_empty() {
                bail!("missing archive entry name");
            }
            let extracted = extract_entry_to_temp(&probe.path, &probe.file_name, entry_name)?;
            session.selected_entry = Some(entry_name.to_string());
            session.extracted_path = Some(extracted.to_string_lossy().into_owned());
        }
        "close_preview" => {
            session.selected_entry = None;
            session.extracted_path = None;
        }
        _ => {}
    }
    Ok(BuiltinDispatchOutcome::View(Box::new(render_archive(
        probe, &session, ctx, cancel,
    )?)))
}

fn list_entries(
    path: &Path,
    file_name: &str,
    cancel: &CancelToken,
) -> Result<Vec<ArchiveEntryMeta>> {
    let lower = file_name.to_ascii_lowercase();
    if lower.ends_with(".zip")
        || lower.ends_with(".jar")
        || lower.ends_with(".war")
        || lower.ends_with(".whl")
    {
        let file = File::open(path)?;
        let mut archive = zip::ZipArchive::new(BufReader::new(file))?;
        let mut out = Vec::with_capacity(archive.len().min(MAX_LIST_ENTRIES));
        for i in 0..archive.len().min(MAX_LIST_ENTRIES) {
            if cancel.is_cancelled() {
                bail!("cancelled");
            }
            let Ok(entry) = archive.by_index_raw(i) else {
                continue;
            };
            let name = entry
                .name()
                .map(|c| c.into_owned())
                .unwrap_or_else(|_| format!("entry-{i}"));
            out.push(ArchiveEntryMeta {
                name,
                is_dir: entry.is_dir(),
                size: entry.size(),
                compressed: Some(entry.compressed_size()),
            });
        }
        return Ok(out);
    }

    if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let file = File::open(path)?;
        let gz = GzDecoder::new(BufReader::new(file));
        return list_tar_entries(gz, cancel);
    }

    if lower.ends_with(".tar") {
        let file = File::open(path)?;
        return list_tar_entries(BufReader::new(file), cancel);
    }

    if lower.ends_with(".gz") {
        let inner_name = file_name
            .strip_suffix(".gz")
            .or_else(|| file_name.strip_suffix(".GZ"))
            .unwrap_or("payload");
        return Ok(vec![ArchiveEntryMeta {
            name: inner_name.to_string(),
            is_dir: false,
            size: 0,
            compressed: Some(fs::metadata(path).map(|m| m.len()).unwrap_or(0)),
        }]);
    }

    bail!("unsupported built-in archive format: {file_name}")
}

fn list_tar_entries<R: Read>(reader: R, cancel: &CancelToken) -> Result<Vec<ArchiveEntryMeta>> {
    let mut tar = tar::Archive::new(reader);
    let mut out = Vec::new();
    for entry in tar.entries()?.take(MAX_LIST_ENTRIES) {
        if cancel.is_cancelled() {
            bail!("cancelled");
        }
        let Ok(e) = entry else {
            continue;
        };
        let name = e
            .path()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let is_dir = e.header().entry_type().is_dir();
        let size = e.header().size().unwrap_or(0);
        out.push(ArchiveEntryMeta {
            name,
            is_dir,
            size,
            compressed: None,
        });
    }
    Ok(out)
}

fn extract_entry_to_temp(
    archive_path: &Path,
    file_name: &str,
    entry_name: &str,
) -> Result<PathBuf> {
    let lower = file_name.to_ascii_lowercase();
    let safe_leaf = entry_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("entry")
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect::<String>();
    let out_dir = std::env::temp_dir().join("glimpse-builtin-archive");
    fs::create_dir_all(&out_dir)?;
    let dst = out_dir.join(format!("{}-{safe_leaf}", std::process::id()));

    let mut data = Vec::new();
    if lower.ends_with(".zip")
        || lower.ends_with(".jar")
        || lower.ends_with(".war")
        || lower.ends_with(".whl")
    {
        let file = File::open(archive_path)?;
        let mut zip = zip::ZipArchive::new(BufReader::new(file))?;
        let entry = zip.by_name(entry_name)?;
        if entry.size() > MAX_EXTRACT_BYTES {
            bail!(
                "Archive entry exceeds {} preview cap",
                format_bytes(MAX_EXTRACT_BYTES)
            );
        }
        entry.take(MAX_EXTRACT_BYTES + 1).read_to_end(&mut data)?;
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let file = File::open(archive_path)?;
        let mut tar = tar::Archive::new(GzDecoder::new(BufReader::new(file)));
        for entry in tar.entries()?.flatten() {
            if entry
                .path()
                .ok()
                .is_some_and(|p| p.to_string_lossy() == entry_name)
            {
                entry.take(MAX_EXTRACT_BYTES + 1).read_to_end(&mut data)?;
                break;
            }
        }
    } else if lower.ends_with(".tar") {
        let file = File::open(archive_path)?;
        let mut tar = tar::Archive::new(BufReader::new(file));
        for entry in tar.entries()?.flatten() {
            if entry
                .path()
                .ok()
                .is_some_and(|p| p.to_string_lossy() == entry_name)
            {
                entry.take(MAX_EXTRACT_BYTES + 1).read_to_end(&mut data)?;
                break;
            }
        }
    } else if lower.ends_with(".gz") {
        let file = File::open(archive_path)?;
        let gz = GzDecoder::new(BufReader::new(file));
        gz.take(MAX_EXTRACT_BYTES + 1).read_to_end(&mut data)?;
    } else {
        bail!("unsupported archive extraction");
    }

    if data.len() as u64 > MAX_EXTRACT_BYTES {
        bail!(
            "Decompressed entry exceeds {} safety limit (Zip-Bomb guard)",
            format_bytes(MAX_EXTRACT_BYTES)
        );
    }
    fs::write(&dst, &data)?;
    Ok(dst)
}

fn render_archive(
    probe: &FileProbe,
    session: &ArchiveSession,
    ctx: &RenderContext,
    cancel: &CancelToken,
) -> Result<PluginView> {
    let locale = crate::locale_of(ctx);
    let mut entries = list_entries(&probe.path, &probe.file_name, cancel)?;
    let total_uncompressed: u64 = entries.iter().map(|e| e.size).sum();
    let entry_count = entries.len();

    let sort_col = session.sort_col.unwrap_or(0);
    let asc = session.sort_asc;
    entries.sort_by(|a, b| {
        let ord = match sort_col {
            1 => a.size.cmp(&b.size),
            _ => a
                .name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase()),
        };
        if asc { ord } else { ord.reverse() }
    });

    let columns = vec![
        GridColumn {
            id: "0".into(),
            label: locale.tr("路径", "路徑", "パス", "Path").into(),
            width_weight: 3.5,
            min_width: 180.0,
            max_width: None,
            align: TableAlignment::Left,
            sortable: true,
        },
        GridColumn {
            id: "1".into(),
            label: locale.tr("大小", "大小", "サイズ", "Size").into(),
            width_weight: 1.0,
            min_width: 76.0,
            max_width: Some(120.0),
            align: TableAlignment::Right,
            sortable: true,
        },
    ];

    let rows: Vec<GridRow> = entries
        .into_iter()
        .enumerate()
        .map(|(idx, e)| {
            let name_node = UiNode::row(
                6.0,
                vec![
                    UiNode::Icon {
                        icon: if e.is_dir {
                            IconToken::Folder
                        } else {
                            IconToken::File
                        },
                        size: 13.0,
                        tone: if e.is_dir {
                            UiTone::Accent
                        } else {
                            UiTone::Muted
                        },
                    },
                    UiNode::Text {
                        text: e.name.clone(),
                        size: TextSize::Sm,
                        weight: TextWeight::Normal,
                        tone: UiTone::Default,
                        monospace: false,
                        font_family: None,
                        selectable: false,
                        truncate: true,
                    },
                ],
            );
            GridRow {
                id: format!("arc-{idx}"),
                depth: 0,
                selected: false,
                searchable_text: e.name.clone(),
                cells: vec![
                    GridCell::Node {
                        node: Box::new(name_node),
                    },
                    GridCell::Text {
                        text: if e.is_dir {
                            "—".into()
                        } else if e.size > 0 {
                            format_bytes(e.size)
                        } else if let Some(c) = e.compressed {
                            format_bytes(c)
                        } else {
                            "0 B".into()
                        },
                    },
                ],
                on_click: (!e.is_dir).then(|| EventTarget::plugin_with("preview_entry", e.name)),
            }
        })
        .collect();

    let grid = UiNode::DataGrid {
        id: "builtin-archive-grid".into(),
        columns,
        rows,
        sort_col: session.sort_col,
        sort_asc: session.sort_asc,
        striped: true,
        compact: true,
        show_header: true,
        empty_message: Some(
            locale
                .tr(
                    "压缩包为空",
                    "壓縮檔為空",
                    "アーカイブは空です",
                    "Archive is empty",
                )
                .into(),
        ),
        on_sort: Some(EventTarget::plugin("sort")),
    };

    let body = if let (Some(entry_name), Some(ext_path)) =
        (&session.selected_entry, &session.extracted_path)
    {
        let display_name = entry_name
            .rsplit('/')
            .next()
            .unwrap_or(entry_name)
            .to_string();
        UiNode::Split {
            id: "builtin-archive-split".into(),
            left_width: 340.0,
            min_left_width: 220.0,
            max_left_width: 560.0,
            left: Box::new(grid),
            right: Box::new(UiNode::EmbeddedPreview {
                slot_id: "archive-preview".into(),
                target: EmbeddedTarget::TempFile {
                    path: PathBuf::from(ext_path),
                    display_name: display_name.clone(),
                },
                title_override: Some(display_name),
                on_close: Some(EventTarget::plugin("close_preview")),
            }),
        }
    } else {
        grid
    };

    let mut view = PluginView::new(PLUGIN_ID, &probe.file_name, body);
    view.title_icon = Some(IconToken::Archive);
    let items_unit = locale.tr("项", "項", "項目", "items");
    let entries_unit = locale.tr("个条目", "個項目", "件", "entries");
    view.subtitle = Some(format!(
        "{entry_count} {items_unit} · {}",
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(session).ok();
    view.status_items.push(StatusItem::left(
        "arc-items",
        format!("{entry_count} {entries_unit}"),
    ));
    if total_uncompressed > 0 {
        view.status_items.push(StatusItem::right(
            "arc-uncomp",
            format!(
                "{} {}",
                locale.tr("解压后", "解壓後", "展開後", "Uncompressed"),
                format_bytes(total_uncompressed)
            ),
        ));
    }
    view.inspector_sections.push(InspectorSection {
        id: "builtin.archive.info".into(),
        title: locale
            .tr("压缩包", "壓縮檔", "アーカイブ", "Archive")
            .into(),
        priority: 10,
        fields: vec![
            InspectorField::kv("Entries", entry_count.to_string()),
            InspectorField::kv("Compressed", format_bytes(probe.file_size)),
            InspectorField::kv("Uncompressed", format_bytes(total_uncompressed)),
        ],
    });
    Ok(view)
}
