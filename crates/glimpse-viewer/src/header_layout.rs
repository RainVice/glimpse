use glimpse_core::{EventTarget, HeaderItem};
use glimpse_platform::NativeMenuItem;

const OUTER_CHROME_W: f32 = 32.0;
const ICON_BTN_W: f32 = 30.0;
const DIVIDER_W: f32 = 10.0;
const MIN_TITLE_W: f32 = 124.0;
const SUBTITLE_MIN_EXTRA_W: f32 = 120.0;

/// Secondary host header actions that can fold into the native `⋯` overflow menu when narrow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostHeaderAction {
    Topmost,
    Pin,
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
    pub show_topmost: bool,
    pub show_pin: bool,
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
                .map(|l| estimate_text_px(l, 12.0))
                .unwrap_or(0.0);
            let inner = match (has_icon, label.is_some()) {
                (true, true) => 16.0 + 4.0 + text_w + 16.0,
                (false, true) => text_w + 16.0,
                _ => 26.0,
            };
            inner.max(26.0) + 4.0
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
            let lbl_w = estimate_text_px(label, 12.0).max(32.0) + 12.0;
            26.0 + 26.0 + lbl_w + 12.0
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
        .map(|txt| 26.0 + 26.0 + estimate_text_px(txt, 12.0) + 20.0)
        .unwrap_or(0.0)
}

/// Computes which header controls stay inline and which fold cleanly into the `⋯` overflow menu.
///
/// Guarantees:
/// - Filename drag strip always keeps at least `MIN_TITLE_W` logical pixels (with ellipsis);
/// - Close button (`×`) is never clipped or folded;
/// - When overflow occurs, space for the `⋯` trigger button is reserved before allocating items;
/// - No dangling leading, trailing, or consecutive `HeaderItem::Divider` entries remain visible.
pub fn compute_header_layout(
    viewport_width: f32,
    has_sidebar: bool,
    has_embedded: bool,
    pager_text: Option<&str>,
    plugin_items: &[HeaderItem],
) -> HeaderLayoutPlan {
    let inner_w = (viewport_width - OUTER_CHROME_W).max(200.0);

    // Core always-visible slots: sidebar toggle, embedded back button, title floor, close button.
    let core_left_w =
        if has_sidebar { ICON_BTN_W } else { 0.0 } + if has_embedded { ICON_BTN_W } else { 0.0 };
    let core_w = core_left_w + MIN_TITLE_W + ICON_BTN_W;
    let available = (inner_w - core_w).max(0.0);

    let pager_w = estimate_pager_width(pager_text);
    let host_optional_w = pager_w + ICON_BTN_W * 7.0 + DIVIDER_W; // left divider + 7 host icons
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
            show_topmost: true,
            show_pin: true,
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

    // Overflow path: reserve `⋯` button width up front, then allocate strictly by priority.
    let mut budget = (available - ICON_BTN_W).max(0.0);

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

    // Plugin items get priority right after pager so format-specific mode toggles stay reachable.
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

    // Allocate host secondary buttons in descending priority order.
    let alloc_host = |budget: &mut f32, extra_div: bool| -> bool {
        let cost = ICON_BTN_W + if extra_div { DIVIDER_W } else { 0.0 };
        if cost <= *budget {
            *budget -= cost;
            true
        } else {
            false
        }
    };

    let show_fullscreen = alloc_host(&mut budget, false);
    let show_search = alloc_host(&mut budget, false);
    let show_copy = alloc_host(&mut budget, false);
    let show_open_default = alloc_host(&mut budget, false);
    let show_inspector = alloc_host(&mut budget, false);
    let need_left_div = !(has_sidebar || has_embedded);
    let show_pin = alloc_host(&mut budget, need_left_div);
    let show_topmost = alloc_host(&mut budget, need_left_div && !show_pin);

    // Order overflowed host actions logically inside the popup menu.
    if !show_topmost {
        overflow_host_actions.push(HostHeaderAction::Topmost);
    }
    if !show_pin {
        overflow_host_actions.push(HostHeaderAction::Pin);
    }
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
        show_topmost,
        show_pin,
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

    use super::{HostHeaderAction, compute_header_layout};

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

    #[test]
    fn wide_window_fits_all_controls_without_overflow() {
        let items = vec![office_toggle()];
        let plan = compute_header_layout(1040.0, false, false, Some("266/314"), &items);
        assert!(!plan.has_overflow());
        assert!(plan.show_subtitle);
        assert!(plan.show_topmost && plan.show_pin && plan.show_pager && plan.show_fullscreen);
        assert_eq!(plan.visible_plugin_indices, vec![0]);
    }

    #[test]
    fn min_width_560_preserves_title_office_toggle_pager_and_folds_secondary_host_actions() {
        let items = vec![office_toggle()];
        let plan = compute_header_layout(560.0, false, false, Some("266/314"), &items);
        assert!(plan.has_overflow());
        assert!(!plan.show_subtitle);
        assert!(plan.show_pager);
        assert_eq!(plan.visible_plugin_indices, vec![0]);
        assert!(plan.overflow_plugin_indices.is_empty());
        assert!(
            plan.overflow_host_actions
                .contains(&HostHeaderAction::Topmost)
        );
        assert!(plan.overflow_host_actions.contains(&HostHeaderAction::Pin));
    }

    #[test]
    fn heavy_plugin_toolbar_folds_excess_items_and_strips_dangling_dividers() {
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
        let plan = compute_header_layout(560.0, true, false, Some("1/10"), &items);
        assert!(plan.has_overflow());
        assert!(!plan.overflow_plugin_indices.is_empty());
        // Visible list must never start or end with a divider.
        if let Some(&first) = plan.visible_plugin_indices.first() {
            assert!(!matches!(items[first], HeaderItem::Divider));
        }
        if let Some(&last) = plan.visible_plugin_indices.last() {
            assert!(!matches!(items[last], HeaderItem::Divider));
        }
    }
}
