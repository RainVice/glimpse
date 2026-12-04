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

use super::{SearchMatcher, render_file_icon};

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

    fn matches_search(&self, search: &SearchMatcher) -> bool {
        if !search.is_active() {
            return true;
        }
        if search.is_match(&self.name) || search.is_match(&self.full_path) {
            return true;
        }
        self.children.values().any(|c| c.matches_search(search))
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
    search: &SearchMatcher,
    out: &mut Vec<VisibleRow>,
) {
    let mut children: Vec<&ArchiveTreeNode> = node
        .children
        .values()
        .filter(|c| c.matches_search(search))
        .collect();
    children.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        })
    });

    for child in children {
        let is_expanded = if search.is_active() {
            child.is_dir
        } else {
            child.is_dir && expanded_dirs.contains(&child.full_path)
        };
        let is_direct_match = search.is_active() && search.is_match(&child.name);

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
            flatten_tree(child, depth + 1, expanded_dirs, search, out);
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

/// Pre-built archive directory tree with aggregated folder totals, constructed once on document
/// load so hover/resize frames never rebuild the entire `BTreeMap` hierarchy.
pub struct CachedArchiveTree {
    root: ArchiveTreeNode,
    has_dirs: bool,
}

impl CachedArchiveTree {
    pub fn from_entries(entries: &[ArchiveEntry]) -> Self {
        let mut root = ArchiveTreeNode {
            is_dir: true,
            ..Default::default()
        };
        for entry in entries {
            root.insert(entry);
        }
        root.compute_totals();
        let has_dirs = entries
            .iter()
            .any(|e| e.is_dir || e.path.contains('/') || e.path.contains('\\'));
        Self { root, has_dirs }
    }
}

pub struct ArchiveViewProps<'a> {
    pub archive_title: &'a str,
    pub format: &'a str,
    pub entries: &'a [ArchiveEntry],
    pub cached_tree: Option<&'a CachedArchiveTree>,
    pub total_entries: usize,
    pub total_uncompressed: u64,
    pub truncated: bool,
    pub search: &'a SearchMatcher,
    pub expanded_dirs: &'a HashSet<String>,
    pub selected_entry: Option<&'a str>,
    pub compact_sidebar: bool,
    pub strings: &'a Strings,
}

pub struct ArchiveCallbacks<FToggle, FOpen, FExpandAll, FCollapseAll>
where
    FToggle: FnMut(String) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    FOpen: FnMut(String, usize) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    FExpandAll: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    FCollapseAll: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    pub on_toggle_dir: FToggle,
    pub on_open_entry: FOpen,
    pub on_expand_all: FExpandAll,
    pub on_collapse_all: FCollapseAll,
}

pub fn render_archive_view<FToggle, FOpen, FExpandAll, FCollapseAll>(
    props: ArchiveViewProps<'_>,
    callbacks: ArchiveCallbacks<FToggle, FOpen, FExpandAll, FCollapseAll>,
    cx: &App,
) -> AnyElement
where
    FToggle: FnMut(String) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    FOpen: FnMut(String, usize) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    FExpandAll: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    FCollapseAll: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    let ArchiveViewProps {
        archive_title,
        format,
        entries,
        cached_tree,
        total_entries,
        total_uncompressed,
        truncated,
        search,
        expanded_dirs,
        selected_entry,
        compact_sidebar,
        strings,
    } = props;
    let ArchiveCallbacks {
        mut on_toggle_dir,
        mut on_open_entry,
        on_expand_all,
        on_collapse_all,
    } = callbacks;

    let border = cx.theme().border.opacity(0.35);
    let muted = cx.theme().muted_foreground;
    let primary = cx.theme().primary;
    let even_bg = cx.theme().table_even.opacity(0.42);
    let hover_bg = cx.theme().accent.opacity(0.16);
    let active_bg = primary.opacity(0.15);
    let match_bg = primary.opacity(0.11);
    let head_bg = cx.theme().table_head.opacity(0.65);

    let fallback_tree;
    let tree = match cached_tree {
        Some(cached) => cached,
        None => {
            fallback_tree = CachedArchiveTree::from_entries(entries);
            &fallback_tree
        }
    };

    let mut visible_rows = Vec::new();
    flatten_tree(&tree.root, 0, expanded_dirs, search, &mut visible_rows);

    let has_dirs = tree.has_dirs;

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
    if search.is_active() {
        summary.push_str(&format!(" · {matched_files} {}", strings.unit_matches));
    } else if truncated {
        summary.push_str(&format!(" · {}", strings.archive_truncated));
    }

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
                Icon::new(IconName::FileArchive)
                    .w(px(24.0))
                    .h(px(24.0))
                    .text_color(muted),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(cx.theme().foreground)
                    .child(strings.archive_empty_title),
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
        div()
            .flex_1()
            .w_full()
            .min_h(px(0.0))
            .child(rows)
            .overflow_y_scrollbar()
            .id("archive-tree-scroll")
            .into_any_element()
    };

    let container = div()
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .h_full()
        .min_w(px(0.0))
        .min_h(px(0.0));

    container
        .child(header)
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
                .child(summary),
        )
        .into_any_element()
}
