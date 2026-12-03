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

use super::{contains_ci, render_file_icon};

struct FolderTreeRow {
    name: String,
    full_path: PathBuf,
    is_dir: bool,
    is_expanded: bool,
    depth: usize,
    size: u64,
    is_direct_match: bool,
}

fn flatten_folder_tree(
    dir_path: &Path,
    entries: &[DirectoryEntry],
    depth: usize,
    children_cache: &HashMap<PathBuf, Vec<DirectoryEntry>>,
    expanded_dirs: &HashSet<PathBuf>,
    search_query: &str,
    out: &mut Vec<FolderTreeRow>,
) {
    for entry in entries {
        let full_path = dir_path.join(&entry.name);
        let is_expanded = entry.is_dir && expanded_dirs.contains(&full_path);
        let matches_self = search_query.is_empty() || contains_ci(&entry.name, search_query);

        let mut child_rows = Vec::new();
        if is_expanded && let Some(kids) = children_cache.get(&full_path) {
            flatten_folder_tree(
                &full_path,
                kids,
                depth + 1,
                children_cache,
                expanded_dirs,
                search_query,
                &mut child_rows,
            );
        }

        if !matches_self && child_rows.is_empty() {
            continue;
        }

        out.push(FolderTreeRow {
            name: entry.name.clone(),
            full_path,
            is_dir: entry.is_dir,
            is_expanded,
            depth,
            size: entry.size,
            is_direct_match: !search_query.is_empty() && matches_self,
        });
        out.extend(child_rows);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_folder_view<FToggle, FSelect>(
    root_path: &Path,
    entries: &[DirectoryEntry],
    children_cache: &HashMap<PathBuf, Vec<DirectoryEntry>>,
    expanded_dirs: &HashSet<PathBuf>,
    selected_file: Option<&Path>,
    compact_sidebar: bool,
    file_count: u64,
    dir_count: u64,
    total_bytes: u64,
    truncated: bool,
    search_query: &str,
    strings: &Strings,
    mut on_toggle_dir: FToggle,
    mut on_select_file: FSelect,
    cx: &App,
) -> AnyElement
where
    FToggle: FnMut(PathBuf) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    FSelect: FnMut(PathBuf) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
{
    let border = cx.theme().border.opacity(0.35);
    let muted = cx.theme().muted_foreground;
    let primary = cx.theme().primary;
    let even_bg = cx.theme().table_even.opacity(0.40);
    let hover_bg = cx.theme().accent.opacity(0.16);
    let active_bg = primary.opacity(0.15);
    let match_bg = primary.opacity(0.10);
    let surface_bg = if compact_sidebar {
        cx.theme().secondary.opacity(0.54)
    } else {
        cx.theme().background.opacity(0.74)
    };
    let head_bg = cx.theme().table_head.opacity(0.65);

    let mut visible_rows = Vec::new();
    flatten_folder_tree(
        root_path,
        entries,
        0,
        children_cache,
        expanded_dirs,
        search_query,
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
                    .w(px(96.0))
                    .flex_shrink_0()
                    .text_right()
                    .child(strings.col_size),
            )
    };

    let mut rows = div().flex().flex_col().w_full().py_1();
    let mut matched_count = 0usize;

    for (idx, item) in visible_rows.iter().enumerate() {
        if item.is_direct_match {
            matched_count += 1;
        }
        let is_selected = selected_file.is_some_and(|sel| sel == item.full_path.as_path());
        let indent = if compact_sidebar {
            8.0 + (item.depth as f32 * 14.0)
        } else {
            14.0 + (item.depth as f32 * 18.0)
        };

        let chevron_el: AnyElement = if item.is_dir {
            let icon = if item.is_expanded {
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
            .child(render_file_icon(
                &item.name,
                item.is_dir,
                item.is_expanded,
                cx,
            ))
            .child(
                div()
                    .truncate()
                    .when(item.is_dir || is_selected, |d| {
                        d.font_weight(FontWeight::MEDIUM)
                    })
                    .when(is_selected, |d| d.text_color(primary))
                    .child(item.name.clone()),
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
            let size_str = if item.is_dir {
                "—".to_string()
            } else {
                format_bytes(item.size)
            };
            row = row.child(
                div()
                    .w(px(96.0))
                    .flex_shrink_0()
                    .text_right()
                    .text_color(muted)
                    .child(size_str),
            );
        }

        if is_selected {
            row = row.bg(active_bg);
        } else if item.is_direct_match {
            row = row.bg(match_bg);
        } else if !compact_sidebar && idx % 2 == 1 {
            row = row.bg(even_bg);
        }

        if item.is_dir {
            let handler = on_toggle_dir(item.full_path.clone());
            row = row.on_click(move |ev, window, cx| handler(ev, window, cx));
        } else {
            let handler = on_select_file(item.full_path.clone());
            row = row.on_click(move |ev, window, cx| handler(ev, window, cx));
        }

        rows = rows.child(row);
    }

    let mut note = format!(
        "{dir_count} {} · {file_count} {} · {}",
        strings.unit_folders,
        strings.unit_files,
        format_bytes(total_bytes)
    );
    if !search_query.is_empty() {
        note.push_str(&format!(" · {matched_count} {}", strings.unit_matches));
    } else if truncated {
        note.push_str(&format!(" · {}", strings.folder_truncated));
    }

    let mut root = div()
        .flex()
        .flex_col()
        .h_full()
        .min_h(px(0.0))
        .bg(surface_bg);

    if compact_sidebar {
        root = root
            .w(px(252.0))
            .flex_shrink_0()
            .border_r_1()
            .border_color(border);
    } else {
        root = root.flex_1().min_w(px(0.0));
    }

    root.child(header)
        .child(
            div()
                .flex_1()
                .w_full()
                .min_h(px(0.0))
                .child(rows)
                .overflow_y_scrollbar()
                .id("folder-tree-scroll"),
        )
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
