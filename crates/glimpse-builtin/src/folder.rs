//! Built-in directory browser with Git branch detection, live filter bar, sortable `DataGrid`,
//! and `Split` + `EmbeddedPreview` for instant click-to-preview of child files.

use std::{fs, path::Path, time::UNIX_EPOCH};

use anyhow::Result;
use glimpse_core::{
    Align, CancelToken, Direction, EmbeddedTarget, EventTarget, FileProbe, GridCell, GridColumn,
    GridRow, HeaderItem, IconToken, InspectorField, InspectorSection, Justify, PluginView,
    RenderContext, StatusItem, SurfaceStyle, TableAlignment, TextSize, TextWeight, UiNode, UiTone,
    format_bytes, format_epoch_utc,
};
use serde::{Deserialize, Serialize};

use crate::BuiltinDispatchOutcome;

pub const PLUGIN_ID: &str = "builtin.folder";
const MAX_ENTRIES: usize = 5000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct FolderSession {
    #[serde(default)]
    filter: String,
    #[serde(default)]
    sort_col: Option<usize>,
    #[serde(default = "default_true")]
    sort_asc: bool,
    #[serde(default)]
    show_hidden: bool,
    #[serde(default)]
    selected_path: Option<String>,
}

fn default_true() -> bool {
    true
}

struct DirEntryRow {
    name: String,
    path: std::path::PathBuf,
    is_dir: bool,
    size: u64,
    modified: u64,
}

pub fn open(probe: &FileProbe, ctx: &RenderContext, cancel: &CancelToken) -> Result<PluginView> {
    render_folder(probe, &FolderSession::default(), ctx, cancel)
}

pub fn dispatch(
    probe: &FileProbe,
    session_state: Option<&str>,
    event_id: &str,
    payload: Option<&str>,
    ctx: &RenderContext,
    cancel: &CancelToken,
) -> Result<BuiltinDispatchOutcome> {
    let mut session: FolderSession = session_state
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    match event_id {
        "filter" => session.filter = payload.unwrap_or("").to_string(),
        "toggle_hidden" => session.show_hidden = !session.show_hidden,
        "select" => session.selected_path = payload.filter(|p| !p.is_empty()).map(str::to_string),
        "close_preview" => session.selected_path = None,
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
        _ => {}
    }
    Ok(BuiltinDispatchOutcome::View(Box::new(render_folder(
        probe, &session, ctx, cancel,
    )?)))
}

fn read_git_branch(dir: &Path) -> Option<String> {
    let head_path = dir.join(".git").join("HEAD");
    let head = fs::read_to_string(head_path).ok()?;
    let trimmed = head.trim();
    if let Some(branch) = trimmed.strip_prefix("ref: refs/heads/") {
        Some(branch.to_string())
    } else if trimmed.len() >= 7 {
        Some(trimmed[..7].to_string())
    } else {
        None
    }
}

fn render_folder(
    probe: &FileProbe,
    session: &FolderSession,
    ctx: &RenderContext,
    cancel: &CancelToken,
) -> Result<PluginView> {
    let locale = crate::locale_of(ctx);
    let mut entries = Vec::new();
    let mut total_size = 0u64;
    let mut dir_count = 0usize;
    let mut file_count = 0usize;

    for item in fs::read_dir(&probe.path)?.flatten().take(MAX_ENTRIES) {
        if cancel.is_cancelled() {
            anyhow::bail!("cancelled");
        }
        let name = item.file_name().to_string_lossy().into_owned();
        if !session.show_hidden && name.starts_with('.') {
            continue;
        }
        let Ok(meta) = item.metadata() else {
            continue;
        };
        let is_dir = meta.is_dir();
        let size = if is_dir { 0 } else { meta.len() };
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if is_dir {
            dir_count += 1;
        } else {
            file_count += 1;
            total_size = total_size.saturating_add(size);
        }
        entries.push(DirEntryRow {
            name,
            path: item.path(),
            is_dir,
            size,
            modified,
        });
    }

    let filter_lc = session.filter.trim().to_ascii_lowercase();
    if !filter_lc.is_empty() {
        entries.retain(|e| e.name.to_ascii_lowercase().contains(&filter_lc));
    }

    let sort_col = session.sort_col.unwrap_or(0);
    let asc = session.sort_asc;
    entries.sort_by(|a, b| {
        // Folders always appear first for familiar Explorer/Finder ergonomics
        if a.is_dir != b.is_dir {
            return b.is_dir.cmp(&a.is_dir);
        }
        let ord = match sort_col {
            1 => a.size.cmp(&b.size),
            2 => a.modified.cmp(&b.modified),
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
            label: locale.tr("名称", "名稱", "名前", "Name").into(),
            width_weight: 3.0,
            min_width: 160.0,
            max_width: None,
            align: TableAlignment::Left,
            sortable: true,
        },
        GridColumn {
            id: "1".into(),
            label: locale.tr("大小", "大小", "サイズ", "Size").into(),
            width_weight: 0.9,
            min_width: 72.0,
            max_width: Some(120.0),
            align: TableAlignment::Right,
            sortable: true,
        },
        GridColumn {
            id: "2".into(),
            label: locale
                .tr("修改时间", "修改時間", "更新日時", "Modified")
                .into(),
            width_weight: 1.3,
            min_width: 110.0,
            max_width: Some(180.0),
            align: TableAlignment::Right,
            sortable: true,
        },
    ];

    let rows: Vec<GridRow> = entries
        .into_iter()
        .enumerate()
        .map(|(idx, e)| {
            let icon = if e.is_dir {
                IconToken::Folder
            } else {
                IconToken::File
            };
            let name_node = UiNode::row(
                6.0,
                vec![
                    UiNode::Icon {
                        icon,
                        size: 14.0,
                        tone: if e.is_dir {
                            UiTone::Accent
                        } else {
                            UiTone::Muted
                        },
                    },
                    UiNode::Text {
                        text: e.name.clone(),
                        size: TextSize::Sm,
                        weight: if e.is_dir {
                            TextWeight::Medium
                        } else {
                            TextWeight::Normal
                        },
                        tone: UiTone::Default,
                        monospace: false,
                        font_family: None,
                        selectable: false,
                        truncate: true,
                    },
                ],
            );
            GridRow {
                id: format!("dir-{idx}"),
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
                        } else {
                            format_bytes(e.size)
                        },
                    },
                    GridCell::Text {
                        text: if e.modified > 0 {
                            format_epoch_utc(e.modified)
                        } else {
                            "—".into()
                        },
                    },
                ],
                on_click: Some(EventTarget::plugin_with(
                    "select",
                    e.path.to_string_lossy().into_owned(),
                )),
            }
        })
        .collect();

    let filter_bar = UiNode::Stack {
        direction: Direction::Row,
        gap: 6.0,
        padding: 6.0,
        align: Align::Center,
        justify: Justify::Start,
        surface: SurfaceStyle::PanelHeader,
        border: false,
        rounded: false,
        fill: false,
        max_width: None,
        children: vec![UiNode::Input {
            id: "folder-filter".into(),
            value: session.filter.clone(),
            placeholder: locale
                .tr(
                    "筛选文件…",
                    "篩選檔案…",
                    "ファイルを絞り込み…",
                    "Filter files…",
                )
                .into(),
            on_change: Some(EventTarget::plugin("filter")),
            on_submit: None,
        }],
    };

    let left_panel = UiNode::Stack {
        direction: Direction::Column,
        gap: 0.0,
        padding: 0.0,
        align: Align::Stretch,
        justify: Justify::Start,
        surface: SurfaceStyle::None,
        border: false,
        rounded: false,
        fill: true,
        max_width: None,
        children: vec![
            filter_bar,
            UiNode::DataGrid {
                id: "builtin-folder-grid".into(),
                columns,
                rows,
                sort_col: session.sort_col,
                sort_asc: session.sort_asc,
                striped: false,
                compact: true,
                show_header: true,
                empty_message: Some(
                    locale
                        .tr(
                            "文件夹为空",
                            "資料夾為空",
                            "フォルダは空です",
                            "Folder is empty",
                        )
                        .into(),
                ),
                on_sort: Some(EventTarget::plugin("sort")),
            },
        ],
    };

    let body = if let Some(sel) = &session.selected_path {
        let sel_path = std::path::PathBuf::from(sel);
        let title_override = sel_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        UiNode::Split {
            id: "builtin-folder-split".into(),
            left_width: 300.0,
            min_left_width: 200.0,
            max_left_width: 520.0,
            left: Box::new(left_panel),
            right: Box::new(UiNode::EmbeddedPreview {
                slot_id: "folder-preview".into(),
                target: EmbeddedTarget::Path { path: sel_path },
                title_override,
                on_close: Some(EventTarget::plugin("close_preview")),
            }),
        }
    } else {
        left_panel
    };

    let mut view = PluginView::new(PLUGIN_ID, &probe.file_name, body);
    view.title_icon = Some(IconToken::FolderOpen);
    let folders_unit = locale.tr("个文件夹", "個資料夾", "フォルダ", "folders");
    let files_unit = locale.tr("个文件", "個檔案", "ファイル", "files");
    view.subtitle = Some(format!(
        "{dir_count} {folders_unit} · {file_count} {files_unit} · {}",
        format_bytes(total_size)
    ));
    view.session_state = serde_json::to_string(session).ok();

    if let Some(branch) = read_git_branch(&probe.path) {
        view.header_items.push(HeaderItem::Badge {
            text: format!("git:{branch}"),
            tone: UiTone::Accent,
        });
    }
    view.header_items.push(HeaderItem::icon_btn(
        "folder-hidden",
        IconToken::Eye,
        locale.tr(
            "显示/隐藏隐藏文件",
            "顯示/隱藏隱藏檔案",
            "隠しファイルの表示切替",
            "Toggle Hidden Files",
        ),
        session.show_hidden,
        EventTarget::plugin("toggle_hidden"),
    ));

    view.status_items.push(StatusItem::left(
        "folder-counts",
        format!("{dir_count} {folders_unit} · {file_count} {files_unit}"),
    ));
    view.status_items
        .push(StatusItem::right("folder-size", format_bytes(total_size)));

    view.inspector_sections.push(InspectorSection {
        id: "builtin.folder.info".into(),
        title: locale.tr("文件夹", "資料夾", "フォルダ", "Folder").into(),
        priority: 10,
        fields: vec![
            InspectorField::kv("Folders", dir_count.to_string()),
            InspectorField::kv("Files", file_count.to_string()),
            InspectorField::kv("Direct Size", format_bytes(total_size)),
        ],
    });

    Ok(view)
}
