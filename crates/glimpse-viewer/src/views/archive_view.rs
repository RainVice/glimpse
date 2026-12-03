use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use glimpse_core::{ArchiveEntry, Strings, format_bytes};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
        scroll::ScrollableElement,
    },
    prelude::FluentBuilder as _,
    *,
};

use super::{contains_ci, render_file_icon};

#[derive(Default)]
struct ArchiveTreeNode {
    name: String,
    full_path: String,
    is_dir: bool,
    uncompressed_size: u64,
    compressed_size: u64,
    file_count: usize,
    children: BTreeMap<String, ArchiveTreeNode>,
}

impl ArchiveTreeNode {
    fn insert(&mut self, entry: &ArchiveEntry) {
        let normalized = entry.path.replace('\\', "/");
        let trimmed = normalized.trim_matches('/');
        if trimmed.is_empty() {
            return;
        }
        let parts: Vec<&str> = trimmed.split('/').filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            return;
        }

        let mut cur = self;
        let mut prefix = String::new();
        for (i, part) in parts.iter().enumerate() {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            let is_last = i + 1 == parts.len();
            let node_is_dir = if is_last { entry.is_dir } else { true };

            cur = cur
                .children
                .entry((*part).to_string())
                .or_insert_with(|| ArchiveTreeNode {
                    name: (*part).to_string(),
                    full_path: if is_last && !entry.is_dir {
                        entry.path.clone()
                    } else {
                        prefix.clone()
                    },
                    is_dir: node_is_dir,
                    ..Default::default()
                });

            if is_last {
                if !entry.is_dir {
                    cur.is_dir = false;
                    cur.full_path = entry.path.clone();
                    cur.uncompressed_size = entry.uncompressed_size;
                    cur.compressed_size = entry.compressed_size;
                }
            } else {
                cur.is_dir = true;
            }
        }
    }

    fn compute_totals(&mut self) -> (u64, u64, usize) {
        if !self.is_dir {
            return (self.uncompressed_size, self.compressed_size, 1);
        }
        let mut total_uncomp = 0u64;
        let mut total_comp = 0u64;
        let mut total_files = 0usize;
        for child in self.children.values_mut() {
            let (u, c, f) = child.compute_totals();
            total_uncomp = total_uncomp.saturating_add(u);
            total_comp = total_comp.saturating_add(c);
            total_files += f;
        }
        self.uncompressed_size = total_uncomp;
        self.compressed_size = total_comp;
        self.file_count = total_files;
        (total_uncomp, total_comp, total_files)
    }

    fn matches_search(&self, query: &str) -> bool {
        if query.is_empty() {
            return true;
        }
        if contains_ci(&self.name, query) || contains_ci(&self.full_path, query) {
            return true;
        }
        self.children.values().any(|c| c.matches_search(query))
    }
}

struct VisibleRow {
    name: String,
    full_path: String,
    is_dir: bool,
    is_expanded: bool,
    depth: usize,
    uncompressed_size: u64,
    compressed_size: u64,
    file_count: usize,
    is_direct_match: bool,
}

fn flatten_tree(
    node: &ArchiveTreeNode,
    depth: usize,
    expanded_dirs: &HashSet<String>,
    search_query: &str,
    out: &mut Vec<VisibleRow>,
) {
    let mut children: Vec<&ArchiveTreeNode> = node
        .children
        .values()
        .filter(|c| c.matches_search(search_query))
        .collect();
    children.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });

    for child in children {
        let is_expanded = if !search_query.is_empty() {
            child.is_dir
        } else {
            child.is_dir && expanded_dirs.contains(&child.full_path)
        };
        let is_direct_match = !search_query.is_empty() && contains_ci(&child.name, search_query);

        out.push(VisibleRow {
            name: child.name.clone(),
            full_path: child.full_path.clone(),
            is_dir: child.is_dir,
            is_expanded,
            depth,
            uncompressed_size: child.uncompressed_size,
            compressed_size: child.compressed_size,
            file_count: child.file_count,
            is_direct_match,
        });

        if is_expanded {
            flatten_tree(child, depth + 1, expanded_dirs, search_query, out);
        }
    }
}

/// Returns the set of every synthesized and explicit directory path in an archive.
pub fn collect_all_archive_dirs(entries: &[ArchiveEntry]) -> HashSet<String> {
    let mut dirs = HashSet::new();
    for entry in entries {
        let normalized = entry.path.replace('\\', "/");
        let trimmed = normalized.trim_matches('/');
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split('/').filter(|p| !p.is_empty()).collect();
        let limit = if entry.is_dir {
            parts.len()
        } else {
            parts.len().saturating_sub(1)
        };
        let mut prefix = String::new();
        for part in parts.iter().take(limit) {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            dirs.insert(prefix.clone());
        }
    }
    dirs
}

/// Auto-expands top-level directories when an archive has a clean root layout (<= 4 root folders).
pub fn default_expanded_archive_dirs(entries: &[ArchiveEntry]) -> HashSet<String> {
    let mut root_dirs = HashSet::new();
    for entry in entries {
        let normalized = entry.path.replace('\\', "/");
        let trimmed = normalized.trim_matches('/');
        if let Some((first, _)) = trimmed.split_once('/') {
            root_dirs.insert(first.to_string());
        } else if entry.is_dir && !trimmed.is_empty() {
            root_dirs.insert(trimmed.to_string());
        }
    }
    if root_dirs.len() <= 4 {
        root_dirs
    } else {
        HashSet::new()
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_archive_view<FToggle, FOpen, FExpandAll, FCollapseAll>(
    archive_title: &str,
    format: &str,
    entries: &[ArchiveEntry],
    total_entries: usize,
    total_uncompressed: u64,
    truncated: bool,
    search_query: &str,
    expanded_dirs: &HashSet<String>,
    selected_entry: Option<&str>,
    compact_sidebar: bool,
    strings: &Strings,
    mut on_toggle_dir: FToggle,
    mut on_open_entry: FOpen,
    on_expand_all: FExpandAll,
    on_collapse_all: FCollapseAll,
    cx: &App,
) -> AnyElement
where
    FToggle: FnMut(String) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    FOpen: FnMut(String, usize) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    FExpandAll: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    FCollapseAll: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    let border = cx.theme().border.opacity(0.35);
    let muted = cx.theme().muted_foreground;
    let primary = cx.theme().primary;
    let even_bg = cx.theme().table_even.opacity(0.42);
    let hover_bg = cx.theme().accent.opacity(0.16);
    let active_bg = primary.opacity(0.15);
    let match_bg = primary.opacity(0.11);
    let surface_bg = if compact_sidebar {
        cx.theme().secondary.opacity(0.54)
    } else {
        cx.theme().background.opacity(0.74)
    };
    let head_bg = cx.theme().table_head.opacity(0.65);

    let mut root = ArchiveTreeNode {
        is_dir: true,
        ..Default::default()
    };
    for entry in entries {
        root.insert(entry);
    }
    root.compute_totals();

    let mut visible_rows = Vec::new();
    flatten_tree(&root, 0, expanded_dirs, search_query, &mut visible_rows);

    let has_dirs = entries
        .iter()
        .any(|e| e.is_dir || e.path.contains('/') || e.path.contains('\\'));

    let mut header = div()
        .flex()
        .flex_row()
        .items_center()
        .w_full()
        .px_3()
        .py(px(6.0))
        .gap_2()
        .bg(head_bg)
        .border_b_1()
        .border_color(border)
        .text_xs()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(muted)
        .child(div().flex_1().truncate().child(if compact_sidebar {
            archive_title.to_string()
        } else {
            strings.col_archive_hint.to_string()
        }));

    if has_dirs {
        header = header.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .child(
                    Button::new("archive-expand-all")
                        .ghost()
                        .xsmall()
                        .compact()
                        .icon(Icon::new(IconName::ChevronsUpDown))
                        .tooltip(strings.tip_expand_all)
                        .tooltip_show_delay(Duration::from_millis(220))
                        .on_click(on_expand_all),
                )
                .child(
                    Button::new("archive-collapse-all")
                        .ghost()
                        .xsmall()
                        .compact()
                        .icon(Icon::new(IconName::ChevronsDownUp))
                        .tooltip(strings.tip_collapse_all)
                        .tooltip_show_delay(Duration::from_millis(220))
                        .on_click(on_collapse_all),
                ),
        );
    }

    if !compact_sidebar {
        header = header
            .child(
                div()
                    .w(px(84.0))
                    .flex_shrink_0()
                    .text_right()
                    .child(strings.col_size),
            )
            .child(
                div()
                    .w(px(84.0))
                    .flex_shrink_0()
                    .text_right()
                    .child(strings.col_packed),
            );
    }

    let mut rows = div().flex().flex_col().w_full().py_1();
    let mut matched_files = 0usize;

    for (idx, item) in visible_rows.iter().enumerate() {
        if item.is_direct_match {
            matched_files += 1;
        }
        let is_selected = !item.is_dir && selected_entry.is_some_and(|s| s == item.full_path);

        let indent = if compact_sidebar {
            8.0 + (item.depth as f32 * 14.0)
        } else {
            12.0 + (item.depth as f32 * 18.0)
        };

        let chevron_el: AnyElement = if item.is_dir {
            let chevron = if item.is_expanded {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            };
            Icon::new(chevron)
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

        let mut name_cell = div()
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

        if item.is_dir && item.file_count > 0 && !compact_sidebar {
            name_cell = name_cell.child(
                div()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded_full()
                    .bg(cx.theme().secondary.opacity(0.8))
                    .text_color(muted)
                    .text_size(px(10.0))
                    .flex_shrink_0()
                    .child(format!("{}", item.file_count)),
            );
        }

        let mut row = div()
            .id(("archive-tree-row", idx))
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .pr_3()
            .py(px(5.0))
            .gap_2()
            .text_xs()
            .cursor_pointer()
            .hover(move |style| style.bg(hover_bg))
            .child(name_cell);

        if !compact_sidebar {
            let size_str = format_bytes(item.uncompressed_size);
            let packed_str = if item.compressed_size == 0 {
                "—".to_string()
            } else {
                format_bytes(item.compressed_size)
            };
            row = row
                .child(
                    div()
                        .w(px(84.0))
                        .flex_shrink_0()
                        .text_right()
                        .text_color(muted)
                        .child(size_str),
                )
                .child(
                    div()
                        .w(px(84.0))
                        .flex_shrink_0()
                        .text_right()
                        .text_color(muted)
                        .child(packed_str),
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
            let handler = on_open_entry(item.full_path.clone(), idx);
            row = row.on_click(move |ev, window, cx| handler(ev, window, cx));
        }

        rows = rows.child(row);
    }

    let mut summary = format!(
        "{format} · {total_entries} {} · {} {}",
        strings.unit_items,
        format_bytes(total_uncompressed),
        strings.unit_uncompressed
    );
    if !search_query.is_empty() {
        summary.push_str(&format!(" · {matched_files} {}", strings.unit_matches));
    } else if truncated {
        summary.push_str(&format!(" · {}", strings.archive_truncated));
    }

    let mut container = div()
        .flex()
        .flex_col()
        .h_full()
        .min_h(px(0.0))
        .bg(surface_bg);

    if compact_sidebar {
        container = container
            .w(px(256.0))
            .flex_shrink_0()
            .border_r_1()
            .border_color(border);
    } else {
        container = container.flex_1().min_w(px(0.0));
    }

    container
        .child(header)
        .child(
            div()
                .flex_1()
                .w_full()
                .min_h(px(0.0))
                .child(rows)
                .overflow_y_scrollbar()
                .id("archive-tree-scroll"),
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
                .child(summary),
        )
        .into_any_element()
}
