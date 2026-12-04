use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use glimpse_core::{DirectoryEntry, Strings, format_bytes};
use gpui_kit::{
    assets::IconName,
    component::{ActiveTheme, Icon, scroll::ScrollableElement},
    prelude::FluentBuilder as _,
    *,
};

use super::{SearchMatcher, render_file_icon};

enum FolderTreeRow {
    Entry {
        name: String,
        full_path: PathBuf,
        is_dir: bool,
        is_expanded: bool,
        depth: usize,
        size: u64,
        child_dirs: Option<u64>,
        child_files: Option<u64>,
        is_direct_match: bool,
    },
    EmptyPlaceholder {
        depth: usize,
    },
}

fn format_dir_children_summary(
    child_dirs: Option<u64>,
    child_files: Option<u64>,
    strings: &Strings,
) -> String {
    match (child_dirs, child_files) {
        (Some(0), Some(0)) => strings.folder_empty_inline.to_string(),
        (Some(d), Some(0)) => format!("{d} {}", strings.unit_folders),
        (Some(0), Some(f)) => format!("{f} {}", strings.unit_files),
        (Some(d), Some(f)) => format!("{d} {} · {f} {}", strings.unit_folders, strings.unit_files),
        _ => "—".to_string(),
    }
}

fn flatten_folder_tree(
    dir_path: &Path,
    entries: &[DirectoryEntry],
    depth: usize,
    children_cache: &HashMap<PathBuf, Vec<DirectoryEntry>>,
    expanded_dirs: &HashSet<PathBuf>,
    search: &SearchMatcher,
    out: &mut Vec<FolderTreeRow>,
) {
    for entry in entries {
        let full_path = dir_path.join(&entry.name);
        let is_expanded = entry.is_dir && expanded_dirs.contains(&full_path);
        let matches_self = !search.is_active() || search.is_match(&entry.name);

        let mut child_rows = Vec::new();
        let mut live_counts = (entry.child_dirs, entry.child_files);
        if let Some(kids) = children_cache.get(&full_path) {
            let dirs = kids.iter().filter(|k| k.is_dir).count() as u64;
            let files = kids.len() as u64 - dirs;
            live_counts = (Some(dirs), Some(files));
            if is_expanded {
                if kids.is_empty() && !search.is_active() {
                    child_rows.push(FolderTreeRow::EmptyPlaceholder { depth: depth + 1 });
                } else {
                    flatten_folder_tree(
                        &full_path,
                        kids,
                        depth + 1,
                        children_cache,
                        expanded_dirs,
                        search,
                        &mut child_rows,
                    );
                }
            }
        }

        if !matches_self && child_rows.is_empty() {
            continue;
        }

        out.push(FolderTreeRow::Entry {
            name: entry.name.clone(),
            full_path,
            is_dir: entry.is_dir,
            is_expanded,
            depth,
            size: entry.size,
            child_dirs: live_counts.0,
            child_files: live_counts.1,
            is_direct_match: search.is_active() && matches_self,
        });
        out.extend(child_rows);
    }
}

pub struct FolderViewProps<'a> {
    pub root_path: &'a Path,
    pub entries: &'a [DirectoryEntry],
    pub children_cache: &'a HashMap<PathBuf, Vec<DirectoryEntry>>,
    pub expanded_dirs: &'a HashSet<PathBuf>,
    pub selected_file: Option<&'a Path>,
    pub compact_sidebar: bool,
    pub file_count: u64,
    pub dir_count: u64,
    pub total_bytes: u64,
    pub truncated: bool,
    pub search: &'a SearchMatcher,
    pub strings: &'a Strings,
}

pub fn render_folder_view<FToggle, FSelect>(
    props: FolderViewProps<'_>,
    mut on_toggle_dir: FToggle,
    mut on_select_file: FSelect,
    cx: &App,
) -> AnyElement
where
    FToggle: FnMut(PathBuf) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    FSelect: FnMut(PathBuf) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
{
    let FolderViewProps {
        root_path,
        entries,
        children_cache,
        expanded_dirs,
        selected_file,
        compact_sidebar,
        file_count,
        dir_count,
        total_bytes,
        truncated,
        search,
        strings,
    } = props;
    let border = cx.theme().border.opacity(0.35);
    let muted = cx.theme().muted_foreground;
    let primary = cx.theme().primary;
    let even_bg = cx.theme().table_even.opacity(0.40);
    let hover_bg = cx.theme().accent.opacity(0.16);
    let active_bg = primary.opacity(0.15);
    let match_bg = primary.opacity(0.10);
    let head_bg = cx.theme().table_head.opacity(0.65);

    let mut visible_rows = Vec::new();
    flatten_folder_tree(
        root_path,
        entries,
        0,
        children_cache,
        expanded_dirs,
        search,
        &mut visible_rows,
    );

    let header = if compact_sidebar {
        let root_label = root_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("Folder")
            .to_string();
        div()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .px_3()
            .py(px(7.0))
            .gap(px(6.0))
            .bg(head_bg)
            .border_b_1()
            .border_color(border)
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(muted)
            .child(render_file_icon(&root_label, true, true, cx))
            .child(div().flex_1().truncate().child(root_label))
    } else {
        div()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .px_4()
            .py(px(7.0))
            .gap_2()
            .bg(head_bg)
            .border_b_1()
            .border_color(border)
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(muted)
            .child(div().flex_1().truncate().child(strings.split_folder_hint))
            .child(
                div()
                    .w(px(172.0))
                    .flex_shrink_0()
                    .text_right()
                    .child(strings.col_size_or_items),
            )
    };

    let mut matched_count = 0usize;
    let body: AnyElement = if entries.is_empty() {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .h_full()
            .items_center()
            .justify_center()
            .p_6()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(48.0))
                    .h(px(48.0))
                    .rounded_xl()
                    .bg(cx.theme().secondary.opacity(0.65))
                    .child(
                        Icon::new(IconName::FolderOpen)
                            .w(px(24.0))
                            .h(px(24.0))
                            .text_color(muted),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(cx.theme().foreground)
                    .child(strings.folder_empty_title),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(strings.folder_empty_hint),
            )
            .into_any_element()
    } else if visible_rows.is_empty() {
        div()
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .h_full()
            .items_center()
            .justify_center()
            .p_6()
            .gap_2()
            .child(
                Icon::new(IconName::Search)
                    .w(px(22.0))
                    .h(px(22.0))
                    .text_color(muted),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .child(strings.search_empty_tree),
            )
            .into_any_element()
    } else {
        let mut rows = div().flex().flex_col().w_full().py_1();

        for (idx, item) in visible_rows.iter().enumerate() {
            match item {
                FolderTreeRow::EmptyPlaceholder { depth } => {
                    let indent = if compact_sidebar {
                        8.0 + (*depth as f32 * 14.0) + 19.0
                    } else {
                        14.0 + (*depth as f32 * 18.0) + 19.0
                    };
                    rows = rows.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .w_full()
                            .pl(px(indent))
                            .pr_3()
                            .py(px(4.0))
                            .text_xs()
                            .text_color(muted.opacity(0.75))
                            .child(format!("({})", strings.folder_empty_inline)),
                    );
                }
                FolderTreeRow::Entry {
                    name,
                    full_path,
                    is_dir,
                    is_expanded,
                    depth,
                    size,
                    child_dirs,
                    child_files,
                    is_direct_match,
                } => {
                    if *is_direct_match {
                        matched_count += 1;
                    }
                    let is_selected = selected_file.is_some_and(|sel| sel == full_path.as_path());
                    let indent = if compact_sidebar {
                        8.0 + (*depth as f32 * 14.0)
                    } else {
                        14.0 + (*depth as f32 * 18.0)
                    };

                    let chevron_el: AnyElement = if *is_dir {
                        let icon = if *is_expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        };
                        Icon::new(icon)
                            .w(px(13.0))
                            .h(px(13.0))
                            .text_color(muted)
                            .flex_shrink_0()
                            .into_any_element()
                    } else {
                        div()
                            .w(px(13.0))
                            .h(px(13.0))
                            .flex_shrink_0()
                            .into_any_element()
                    };

                    let name_cell = div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .pl(px(indent))
                        .gap(px(6.0))
                        .child(chevron_el)
                        .child(render_file_icon(name, *is_dir, *is_expanded, cx))
                        .child(
                            div()
                                .truncate()
                                .when(*is_dir || is_selected, |d| {
                                    d.font_weight(FontWeight::MEDIUM)
                                })
                                .when(is_selected, |d| d.text_color(primary))
                                .child(name.clone()),
                        );

                    let mut row = div()
                        .id(("folder-tree-row", idx))
                        .flex()
                        .flex_row()
                        .items_center()
                        .w_full()
                        .pr_3()
                        .py(px(5.0))
                        .gap_2()
                        .text_xs()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .child(name_cell);

                    if !compact_sidebar {
                        let right_str = if *is_dir {
                            format_dir_children_summary(*child_dirs, *child_files, strings)
                        } else {
                            format_bytes(*size)
                        };
                        row = row.child(
                            div()
                                .w(px(172.0))
                                .flex_shrink_0()
                                .text_right()
                                .truncate()
                                .text_color(muted)
                                .child(right_str),
                        );
                    }

                    if is_selected {
                        row = row.bg(active_bg);
                    } else if *is_direct_match {
                        row = row.bg(match_bg);
                    } else if !compact_sidebar && idx % 2 == 1 {
                        row = row.bg(even_bg);
                    }

                    if *is_dir {
                        let handler = on_toggle_dir(full_path.clone());
                        row = row.on_click(move |ev, window, cx| handler(ev, window, cx));
                    } else {
                        let handler = on_select_file(full_path.clone());
                        row = row.on_click(move |ev, window, cx| handler(ev, window, cx));
                    }

                    rows = rows.child(row);
                }
            }
        }

        div()
            .flex_1()
            .w_full()
            .min_h(px(0.0))
            .child(rows)
            .overflow_y_scrollbar()
            .id("folder-tree-scroll")
            .into_any_element()
    };

    let mut note = format!(
        "{dir_count} {} · {file_count} {} · {}",
        strings.unit_folders,
        strings.unit_files,
        format_bytes(total_bytes)
    );
    if search.is_active() {
        note.push_str(&format!(" · {matched_count} {}", strings.unit_matches));
    } else if truncated {
        note.push_str(&format!(" · {}", strings.folder_truncated));
    }

    let root = div()
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .h_full()
        .min_w(px(0.0))
        .min_h(px(0.0));

    root.child(header)
        .child(body)
        .child(
            div()
                .px_3()
                .py(px(5.0))
                .border_t_1()
                .border_color(border)
                .text_xs()
                .truncate()
                .text_color(muted)
                .child(note),
        )
        .into_any_element()
}
