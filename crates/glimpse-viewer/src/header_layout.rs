use glimpse_core::{EventTarget, HeaderItem};
use glimpse_platform::NativeMenuItem;

/// Root `.p_2()` (16) + header `.px_2()` (16) + border (2) + inter-section `.gap_1()` (16) + margin.
const OUTER_CHROME_W: f32 = 52.0;
/// `gpui-component` icon-only `Button` (`Size::Medium` -> `size_8()` = 32px) + `gap_1` (4px).
const ICON_BTN_W: f32 = 36.0;
/// `1px` rule + `mx_1` (8px) + `gap_1` (4px).
const DIVIDER_W: f32 = 13.0;
/// Minimum guaranteed width for the title drag strip (slightly above `min_w(120px)` for safety).
const MIN_TITLE_W: f32 = 128.0;
const SUBTITLE_MIN_EXTRA_W: f32 = 120.0;

/// Right-side host header actions that can fold into the native `⋯` overflow menu when narrow.
/// Left-side window controls (Sidebar, Back, Topmost, Pin) always remain anchored on the left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostHeaderAction {
    PrevFile,
    NextFile,
    Search,
    Copy,
    Inspector,
    OpenDefault,
    Fullscreen,
}

/// Dispatch target bound to an entry in the native `⋯` overflow popup menu.
#[derive(Debug, Clone)]
pub enum OverflowAction {
    Host(HostHeaderAction),
    Plugin(EventTarget),
    None,
}

/// Paired OS-native menu item and its dispatch action.
#[derive(Debug, Clone)]
pub struct OverflowMenuEntry {
    pub item: NativeMenuItem,
    pub action: OverflowAction,
}

/// Deterministic responsive layout plan for the viewer's top header bar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeaderLayoutPlan {
    pub show_subtitle: bool,
    pub show_pager: bool,
    pub show_search: bool,
    pub show_copy: bool,
    pub show_inspector: bool,
    pub show_open_default: bool,
    pub show_fullscreen: bool,
    pub visible_plugin_indices: Vec<usize>,
    pub overflow_plugin_indices: Vec<usize>,
    pub overflow_host_actions: Vec<HostHeaderAction>,
}

impl HeaderLayoutPlan {
    pub fn has_overflow(&self) -> bool {
        !self.overflow_plugin_indices.is_empty() || !self.overflow_host_actions.is_empty()
    }
}

/// Conservative character-width estimate in logical pixels so buttons never clip horizontally.
pub fn estimate_text_px(text: &str, font_px: f32) -> f32 {
    text.chars()
        .map(|c| {
            if c.is_ascii() {
                font_px * 0.62
            } else {
                font_px * 1.05
            }
        })
        .sum()
}

/// Estimates the rendered width (including trailing flex gap) of a single plugin [`HeaderItem`].
pub fn estimate_header_item_width(item: &HeaderItem) -> f32 {
    match item {
        HeaderItem::Button {
            icon,
            custom_svg,
            label,
            ..
        } => {
            let has_icon = icon.is_some() || custom_svg.is_some();
            let text_w = label
                .as_deref()
                .map(|l| estimate_text_px(l, 14.0))
                .unwrap_or(0.0);
            let inner = match (has_icon, label.is_some()) {
                (true, true) => 16.0 + 6.0 + text_w + 18.0,
                (false, true) => text_w + 18.0,
                _ => 32.0,
            };
            inner.max(32.0) + 4.0
        }
        HeaderItem::Segmented { options, .. } => {
            let opts_w: f32 = options
                .iter()
                .map(|opt| {
                    let icon_w = if opt.icon.is_some() { 17.0 } else { 0.0 };
                    icon_w + estimate_text_px(&opt.label, 12.0) + 16.0
                })
                .sum();
            (opts_w + 8.0).max(48.0) + 4.0
        }
        HeaderItem::Stepper { label, .. } => {
            let lbl_w = (estimate_text_px(label, 14.0) + 18.0).max(36.0);
            32.0 + 32.0 + lbl_w + 8.0
        }
        HeaderItem::Badge { text, .. } => estimate_text_px(text, 12.0) + 18.0 + 4.0,
        HeaderItem::Select {
            selected,
            options,
            placeholder,
            ..
        } => {
            let active_lbl = options
                .iter()
                .find(|o| o.value == *selected)
                .map(|o| o.label.as_str())
                .or(placeholder.as_deref())
                .unwrap_or(selected.as_str());
            (estimate_text_px(active_lbl, 12.0).min(120.0) + 38.0).max(64.0) + 4.0
        }
        HeaderItem::Divider => DIVIDER_W,
    }
}

fn estimate_pager_width(pager_text: Option<&str>) -> f32 {
    pager_text
        .map(|txt| 32.0 + 32.0 + estimate_text_px(txt, 12.0) + 20.0)
        .unwrap_or(0.0)
}

/// Computes which right-side header controls stay inline and which fold cleanly into `⋯`.
///
/// Guarantees:
/// - Left window controls (Sidebar toggle, Back, Topmost, Pin) always stay visible on the left;
/// - Filename drag strip always keeps at least `MIN_TITLE_W` logical pixels (with ellipsis);
/// - Close button (`×`) is never clipped or folded;
/// - Only right-side controls (plugin toolbar items, pager, and right host actions) fold into `⋯`;
/// - No dangling leading, trailing, or consecutive `HeaderItem::Divider` entries remain visible.
pub fn compute_header_layout(
    viewport_width: f32,
    has_sidebar: bool,
    has_embedded: bool,
    pager_text: Option<&str>,
    plugin_items: &[HeaderItem],
) -> HeaderLayoutPlan {
    let inner_w = (viewport_width - OUTER_CHROME_W).max(200.0);

    // Always-visible slots:
    // - Left: [Sidebar] [Back] [Topmost] [Pin] [|]
    // - Center: title drag strip floor
    // - Far right: [Close ×]
    let core_left_w = ICON_BTN_W * 2.0
        + DIVIDER_W
        + if has_sidebar { ICON_BTN_W } else { 0.0 }
        + if has_embedded { ICON_BTN_W } else { 0.0 };
    let core_w = core_left_w + MIN_TITLE_W + ICON_BTN_W;
    let available = (inner_w - core_w).max(0.0);

    let pager_w = estimate_pager_width(pager_text);
    let host_optional_w = pager_w + ICON_BTN_W * 5.0; // pager + 5 right-side host icons
    let plugin_widths: Vec<f32> = plugin_items
        .iter()
        .map(estimate_header_item_width)
        .collect();
    let plugin_total_w: f32 = if plugin_items.is_empty() {
        0.0
    } else {
        plugin_widths.iter().sum::<f32>() + DIVIDER_W
    };

    // Fast path: everything fits inline with zero overflow button needed.
    if host_optional_w + plugin_total_w <= available {
        let leftover = available - host_optional_w - plugin_total_w;
        return HeaderLayoutPlan {
            show_subtitle: leftover >= SUBTITLE_MIN_EXTRA_W,
            show_pager: pager_text.is_some(),
            show_search: true,
            show_copy: true,
            show_inspector: true,
            show_open_default: true,
            show_fullscreen: true,
            visible_plugin_indices: (0..plugin_items.len()).collect(),
            overflow_plugin_indices: Vec::new(),
            overflow_host_actions: Vec::new(),
        };
    }

    // Overflow path: reserve `⋯` button width up front, then allocate right-side slots by priority:
    // 1. Plugin toolbar items -> 2. File pager -> 3. Right host actions (OpenDefault, Fullscreen, Search, Copy, Inspector).
    let mut budget = (available - ICON_BTN_W).max(0.0);

    let mut visible_plugin_indices = Vec::new();
    let mut overflow_plugin_indices = Vec::new();
    let mut plugin_divider_charged = false;

    for (idx, item) in plugin_items.iter().enumerate() {
        if matches!(item, HeaderItem::Divider) {
            if visible_plugin_indices
                .last()
                .is_some_and(|&prev| !matches!(plugin_items[prev], HeaderItem::Divider))
                && DIVIDER_W <= budget
            {
                budget -= DIVIDER_W;
                visible_plugin_indices.push(idx);
            }
            continue;
        }

        let need = plugin_widths[idx]
            + if plugin_divider_charged {
                0.0
            } else {
                DIVIDER_W
            };
        if overflow_plugin_indices.is_empty() && need <= budget {
            budget -= need;
            plugin_divider_charged = true;
            visible_plugin_indices.push(idx);
        } else {
            overflow_plugin_indices.push(idx);
        }
    }

    // Trim any trailing divider left at the end of visible plugin items and refund its budget.
    while visible_plugin_indices
        .last()
        .is_some_and(|&last| matches!(plugin_items[last], HeaderItem::Divider))
    {
        visible_plugin_indices.pop();
        budget += DIVIDER_W;
    }

    let mut show_pager = false;
    let mut overflow_host_actions = Vec::new();
    if pager_text.is_some() {
        if pager_w <= budget {
            budget -= pager_w;
            show_pager = true;
        } else {
            overflow_host_actions.push(HostHeaderAction::PrevFile);
            overflow_host_actions.push(HostHeaderAction::NextFile);
        }
    }

    let alloc_host = |budget: &mut f32| -> bool {
        if ICON_BTN_W <= *budget {
            *budget -= ICON_BTN_W;
            true
        } else {
            false
        }
    };

    let show_open_default = alloc_host(&mut budget);
    let show_fullscreen = alloc_host(&mut budget);
    let show_search = alloc_host(&mut budget);
    let show_copy = alloc_host(&mut budget);
    let show_inspector = alloc_host(&mut budget);

    // Order overflowed right-side host actions consistently inside the popup menu.
    if !show_search {
        overflow_host_actions.push(HostHeaderAction::Search);
    }
    if !show_copy {
        overflow_host_actions.push(HostHeaderAction::Copy);
    }
    if !show_inspector {
        overflow_host_actions.push(HostHeaderAction::Inspector);
    }
    if !show_open_default {
        overflow_host_actions.push(HostHeaderAction::OpenDefault);
    }
    if !show_fullscreen {
        overflow_host_actions.push(HostHeaderAction::Fullscreen);
    }

    HeaderLayoutPlan {
        show_subtitle: false,
        show_pager,
        show_search,
        show_copy,
        show_inspector,
        show_open_default,
        show_fullscreen,
        visible_plugin_indices,
        overflow_plugin_indices,
        overflow_host_actions,
    }
}

/// Pushes a separator only when the menu already has items and does not end with a separator.
pub fn push_clean_separator(entries: &mut Vec<OverflowMenuEntry>) {
    if entries
        .last()
        .is_some_and(|e| !matches!(e.item, NativeMenuItem::Separator))
    {
        entries.push(OverflowMenuEntry {
            item: NativeMenuItem::Separator,
            action: OverflowAction::None,
        });
    }
}

#[cfg(test)]
mod tests {
    use glimpse_core::{EventTarget, HeaderItem, IconToken, SegmentOption};

    use super::{
        DIVIDER_W, HeaderLayoutPlan, HostHeaderAction, ICON_BTN_W, MIN_TITLE_W, OUTER_CHROME_W,
        compute_header_layout, estimate_header_item_width, estimate_pager_width,
    };

    fn office_toggle() -> HeaderItem {
        HeaderItem::Segmented {
            id: "office-mode".into(),
            selected: "native".into(),
            options: vec![
                SegmentOption {
                    value: "native".into(),
                    icon: Some(IconToken::Eye),
                    label: "原版排版".into(),
                    tooltip: None,
                    action: EventTarget::plugin_with("mode", "native"),
                },
                SegmentOption {
                    value: "rust".into(),
                    icon: Some(IconToken::FileText),
                    label: "纯净速览".into(),
                    tooltip: None,
                    action: EventTarget::plugin_with("mode", "rust"),
                },
            ],
        }
    }

    fn icon_button(id: &str) -> HeaderItem {
        HeaderItem::Button {
            id: id.into(),
            icon: Some(IconToken::RotateCw),
            custom_svg: None,
            label: None,
            tooltip: Some(id.into()),
            active: false,
            primary: false,
            disabled: false,
            binding: None,
            action: EventTarget::plugin(id),
        }
    }

    fn total_rendered_width(
        plan: &HeaderLayoutPlan,
        has_sidebar: bool,
        has_embedded: bool,
        pager_text: Option<&str>,
        plugin_items: &[HeaderItem],
    ) -> f32 {
        let left_w = ICON_BTN_W * 2.0
            + DIVIDER_W
            + if has_sidebar { ICON_BTN_W } else { 0.0 }
            + if has_embedded { ICON_BTN_W } else { 0.0 };
        let plugin_w = if plan.visible_plugin_indices.is_empty() {
            0.0
        } else {
            plan.visible_plugin_indices
                .iter()
                .map(|&idx| estimate_header_item_width(&plugin_items[idx]))
                .sum::<f32>()
                + DIVIDER_W
        };
        let host_right_count = usize::from(plan.show_search)
            + usize::from(plan.show_copy)
            + usize::from(plan.show_inspector)
            + usize::from(plan.show_open_default)
            + usize::from(plan.show_fullscreen)
            + usize::from(plan.has_overflow())
            + 1; // Close ×
        let pager_w = if plan.show_pager {
            estimate_pager_width(pager_text)
        } else {
            0.0
        };
        OUTER_CHROME_W
            + left_w
            + MIN_TITLE_W
            + plugin_w
            + pager_w
            + host_right_count as f32 * ICON_BTN_W
    }

    #[test]
    fn wide_window_fits_all_controls_without_overflow() {
        let items = vec![office_toggle()];
        let plan = compute_header_layout(1040.0, false, false, Some("266/314"), &items);
        assert!(!plan.has_overflow());
        assert!(plan.show_subtitle);
        assert!(
            plan.show_pager
                && plan.show_open_default
                && plan.show_fullscreen
                && plan.show_search
                && plan.show_copy
                && plan.show_inspector
        );
        assert_eq!(plan.visible_plugin_indices, vec![0]);
    }

    #[test]
    fn min_width_560_folder_keeps_left_controls_folds_right_secondary_and_never_clips() {
        let items = vec![icon_button("refresh")];
        let plan = compute_header_layout(560.0, false, false, Some("129/314"), &items);
        assert!(plan.has_overflow());
        assert!(!plan.show_subtitle);
        assert_eq!(plan.visible_plugin_indices, vec![0]);
        assert!(plan.show_pager);
        assert!(plan.show_open_default);
        assert!(!plan.show_inspector);
        assert!(
            plan.overflow_host_actions
                .contains(&HostHeaderAction::Inspector)
        );
        assert!(
            total_rendered_width(&plan, false, false, Some("129/314"), &items) <= 560.0,
            "560px folder header must never clip the right Close button"
        );
    }

    #[test]
    fn min_width_560_office_preserves_mode_toggle_and_never_clips() {
        let items = vec![office_toggle()];
        let plan = compute_header_layout(560.0, false, false, Some("266/314"), &items);
        assert!(plan.has_overflow());
        assert_eq!(plan.visible_plugin_indices, vec![0]);
        assert!(plan.overflow_plugin_indices.is_empty());
        assert!(
            total_rendered_width(&plan, false, false, Some("266/314"), &items) <= 560.0,
            "560px Office header must never clip the right Close button"
        );
    }

    #[test]
    fn heavy_plugin_toolbar_folds_excess_items_strips_dangling_dividers_and_never_clips() {
        let items = vec![
            office_toggle(),
            HeaderItem::Divider,
            icon_button("a"),
            icon_button("b"),
            HeaderItem::Divider,
            icon_button("c"),
            icon_button("d"),
            icon_button("e"),
        ];
        for width in [560.0, 640.0, 760.0, 960.0] {
            for has_sidebar in [false, true] {
                let plan = compute_header_layout(width, has_sidebar, false, Some("1/10"), &items);
                if let Some(&first) = plan.visible_plugin_indices.first() {
                    assert!(!matches!(items[first], HeaderItem::Divider));
                }
                if let Some(&last) = plan.visible_plugin_indices.last() {
                    assert!(!matches!(items[last], HeaderItem::Divider));
                }
                let rendered =
                    total_rendered_width(&plan, has_sidebar, false, Some("1/10"), &items);
                assert!(
                    rendered <= width,
                    "width={width} sidebar={has_sidebar}: rendered {rendered} exceeded viewport"
                );
            }
        }
    }
}
