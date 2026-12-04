use std::{
    cmp::Ordering,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FolderSortBy {
    #[default]
    Name,
    Size,
    Modified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FolderSort {
    pub by: FolderSortBy,
    pub ascending: bool,
}

impl Default for FolderSort {
    fn default() -> Self {
        Self {
            by: FolderSortBy::Name,
            ascending: true,
        }
    }
}

impl FolderSort {
    /// Toggles sort direction when clicking the active column, or switches columns cleanly
    /// (defaulting Name to ascending and Size/Modified to descending so largest/newest show first).
    pub fn toggle(self, column: FolderSortBy) -> Self {
        if self.by == column {
            Self {
                by: column,
                ascending: !self.ascending,
            }
        } else {
            Self {
                by: column,
                ascending: matches!(column, FolderSortBy::Name),
            }
        }
    }
}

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
        modified_epoch: Option<u64>,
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

/// Pure zero-dependency UTC `YYYY-MM-DD HH:MM` formatter using Howard Hinnant's civil-from-days formula.
pub fn format_modified_epoch(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}")
}

fn sort_directory_entries(entries: &[DirectoryEntry], sort: FolderSort) -> Vec<&DirectoryEntry> {
    let mut sorted: Vec<&DirectoryEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| {
        // Always keep folders grouped above files for predictable IDE tree navigation.
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            let name_cmp = || {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            };
            let primary = match sort.by {
                FolderSortBy::Name => name_cmp(),
                FolderSortBy::Size => {
                    if a.is_dir && b.is_dir {
                        let ca = a.child_dirs.unwrap_or(0) + a.child_files.unwrap_or(0);
                        let cb = b.child_dirs.unwrap_or(0) + b.child_files.unwrap_or(0);
                        ca.cmp(&cb)
                    } else {
                        a.size.cmp(&b.size)
                    }
                }
                FolderSortBy::Modified => a
                    .modified_epoch
                    .unwrap_or(0)
                    .cmp(&b.modified_epoch.unwrap_or(0)),
            };
            let ordered = if sort.ascending {
                primary
            } else {
                primary.reverse()
            };
            if ordered == Ordering::Equal {
                name_cmp()
            } else {
                ordered
            }
        })
    });
    sorted
}

#[allow(clippy::too_many_arguments)]
fn flatten_folder_tree(
    dir_path: &Path,
    entries: &[DirectoryEntry],
    depth: usize,
    children_cache: &HashMap<PathBuf, Vec<DirectoryEntry>>,
    expanded_dirs: &HashSet<PathBuf>,
    sort: FolderSort,
    search: &SearchMatcher,
    out: &mut Vec<FolderTreeRow>,
) {
    for entry in sort_directory_entries(entries, sort) {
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
                        sort,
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
            modified_epoch: entry.modified_epoch,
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
    pub sort: FolderSort,
    pub file_count: u64,
    pub dir_count: u64,
    pub total_bytes: u64,
    pub truncated: bool,
    pub search: &'a SearchMatcher,
    pub strings: &'a Strings,
}

pub fn render_folder_view<FToggle, FSelect, FSort>(
    props: FolderViewProps<'_>,
    mut on_toggle_dir: FToggle,
    mut on_select_file: FSelect,
    on_sort: FSort,
    cx: &App,
) -> AnyElement
where
    FToggle: FnMut(PathBuf) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    FSelect: FnMut(PathBuf) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    FSort: Fn(FolderSortBy, &mut Window, &mut App) + Clone + 'static,
{
    let FolderViewProps {
        root_path,
        entries,
        children_cache,
        expanded_dirs,
        selected_file,
        compact_sidebar,
        sort,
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
        sort,
        search,
        &mut visible_rows,
    );

    let sort_marker = |col: FolderSortBy| -> &'static str {
        if sort.by == col {
            if sort.ascending { " ▲" } else { " ▼" }
        } else {
            ""
        }
    };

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
        let sort_name = on_sort.clone();
        let sort_mod = on_sort.clone();
        let sort_size = on_sort;
        div()
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .px_4()
            .py(px(6.0))
            .gap_2()
            .bg(head_bg)
            .border_b_1()
            .border_color(border)
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(muted)
            .child(
                div()
                    .id("folder-sort-name")
                    .flex_1()
                    .min_w(px(0.0))
                    .truncate()
                    .cursor_pointer()
                    .rounded_sm()
                    .px_1()
                    .py(px(1.0))
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, window, cx| sort_name(FolderSortBy::Name, window, cx))
                    .child(format!(
                        "{}{}",
                        strings.col_name,
                        sort_marker(FolderSortBy::Name)
                    )),
            )
            .child(
                div()
                    .id("folder-sort-modified")
                    .w(px(126.0))
                    .flex_shrink_0()
                    .text_right()
                    .cursor_pointer()
                    .rounded_sm()
                    .px_1()
                    .py(px(1.0))
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, window, cx| sort_mod(FolderSortBy::Modified, window, cx))
                    .child(format!(
                        "{}{}",
                        strings.col_modified,
                        sort_marker(FolderSortBy::Modified)
                    )),
            )
            .child(
                div()
                    .id("folder-sort-size")
                    .w(px(152.0))
                    .flex_shrink_0()
                    .text_right()
                    .cursor_pointer()
                    .rounded_sm()
                    .px_1()
                    .py(px(1.0))
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(move |_, window, cx| sort_size(FolderSortBy::Size, window, cx))
                    .child(format!(
                        "{}{}",
                        strings.col_size_or_items,
                        sort_marker(FolderSortBy::Size)
                    )),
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
                    modified_epoch,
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
                        .pr_4()
                        .py(px(5.0))
                        .gap_2()
                        .text_xs()
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .child(name_cell);

                    if !compact_sidebar {
                        let mod_str = modified_epoch
                            .map(format_modified_epoch)
                            .unwrap_or_else(|| "—".to_string());
                        let right_str = if *is_dir {
                            format_dir_children_summary(*child_dirs, *child_files, strings)
                        } else {
                            format_bytes(*size)
                        };
                        row = row
                            .child(
                                div()
                                    .w(px(126.0))
                                    .flex_shrink_0()
                                    .text_right()
                                    .truncate()
                                    .text_color(muted.opacity(0.85))
                                    .child(mod_str),
                            )
                            .child(
                                div()
                                    .w(px(152.0))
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

#[cfg(test)]
mod tests {
    use glimpse_core::DirectoryEntry;

    use super::{FolderSort, FolderSortBy, format_modified_epoch, sort_directory_entries};

    #[test]
    fn formats_epoch_timestamps_and_sorts_directories_before_files() {
        assert_eq!(format_modified_epoch(0), "1970-01-01 00:00");
        assert_eq!(format_modified_epoch(1_704_067_200), "2024-01-01 00:00");

        let entries = vec![
            DirectoryEntry {
                name: "b.txt".into(),
                is_dir: false,
                size: 100,
                child_dirs: None,
                child_files: None,
                modified_epoch: Some(200),
            },
            DirectoryEntry {
                name: "a.txt".into(),
                is_dir: false,
                size: 500,
                child_dirs: None,
                child_files: None,
                modified_epoch: Some(100),
            },
            DirectoryEntry {
                name: "sub".into(),
                is_dir: true,
                size: 0,
                child_dirs: Some(1),
                child_files: Some(2),
                modified_epoch: Some(50),
            },
        ];

        let by_size_desc = sort_directory_entries(
            &entries,
            FolderSort {
                by: FolderSortBy::Size,
                ascending: false,
            },
        );
        assert_eq!(by_size_desc[0].name, "sub");
        assert_eq!(by_size_desc[1].name, "a.txt");
        assert_eq!(by_size_desc[2].name, "b.txt");

        let by_mod_desc = sort_directory_entries(
            &entries,
            FolderSort {
                by: FolderSortBy::Modified,
                ascending: false,
            },
        );
        assert_eq!(by_mod_desc[0].name, "sub");
        assert_eq!(by_mod_desc[1].name, "b.txt");
        assert_eq!(by_mod_desc[2].name, "a.txt");
    }
}
