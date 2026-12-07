use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
};

use glimpse_core::{
    ContextMenuItem, EmbeddedTarget, EventTarget, HeaderItem, HostEffect, HotkeySlot,
    InspectorField, InspectorSection, StatusAlign, StatusItem, UiNode, UiTone, format_bytes,
};
use glimpse_platform::{NativeMenuItem, PlatformBridge, native_platform};
use gpui_kit::{
    assets::IconName as LucideIcon,
    base::{Disableable as _, Scrollbar, TextSelection},
    component::{
        ActiveTheme, Icon, IconName, Sizable,
        button::{Button, ButtonVariant, ButtonVariants},
        input::Input,
        menu::{ContextMenuExt, PopupMenuItem},
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    SelectAllText, ToggleSearch,
    header_layout::{
        HeaderLayoutPlan, HostHeaderAction, OverflowAction, OverflowMenuEntry,
        compute_header_layout, push_clean_separator,
    },
    islands::{
        ActivePaneResize, IslandPane, island_canvas_bg, island_card, island_panel_header,
        render_island_workspace,
    },
    navigation::GridCopyMode,
    state::{GlimpseViewer, PANE_INSPECTOR, SurfaceTarget, ViewSurfaceState},
    ui_runtime::{
        RenderEmbeddedFn, UiRenderCallbacks, UiRenderEnv, active_accent_colors,
        active_toggle_variant,
        controls::{
            render_custom_svg_icon, render_select, resolve_bound_bool, resolve_bound_icon,
            resolve_bound_options, resolve_bound_string,
        },
        error_panel::{ErrorPanelProps, render_error_panel},
        islands_primary_variant, map_icon, map_tone,
        media_stage::{MediaStageCallbacks, render_lightbox_overlay},
        render_ui_node,
        rich_table::render_table_modal_overlay,
        virtual_text::DEFAULT_TEXT_FONT_SIZE,
    },
    viewer_ops::{build_host_basic_fields, open_url_or_path, reveal_in_folder},
    webview::NativeWebViewHost,
};

impl GlimpseViewer {
    fn tip_with_hotkey(&self, base: &str, slot: HotkeySlot) -> String {
        let label = self.hotkeys.display_for(slot);
        if label.is_empty() {
            return base.to_string();
        }
        if base.ends_with(')')
            && let Some((prefix, _)) = base.rsplit_once(" (")
        {
            return format!("{prefix} ({label})");
        }
        if base.contains(&label) {
            base.to_string()
        } else {
            format!("{base} ({label})")
        }
    }

    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border.opacity(0.5);
        let has_embedded = !self.embedded_stack.is_empty();
        let active_target = self.active_target();
        let active_view = self.view_for(active_target);

        let (title_text, subtitle_text, title_icon) = if let Some(view) = active_view {
            let title = match active_target {
                SurfaceTarget::Embedded(depth) => self
                    .embedded_stack
                    .get(depth)
                    .and_then(|e| e.title_override.clone())
                    .unwrap_or_else(|| view.title.clone()),
                SurfaceTarget::Root => view.title.clone(),
            };
            (title, view.subtitle.clone(), view.title_icon)
        } else if let Some((name, size, is_dir)) = &self.loading_target {
            let sub = if *is_dir {
                None
            } else if *size > 0 {
                Some(format_bytes(*size))
            } else {
                None
            };
            (name.clone(), sub, None)
        } else {
            ("Glimpse".to_string(), None, None)
        };

        let has_sidebar = active_view.is_some_and(|v| v.left_sidebar.is_some());
        let pager_text = (self.paths.len() > 1)
            .then(|| format!("{}/{}", self.current_index + 1, self.paths.len()));
        let plugin_items: &[HeaderItem] = active_view
            .map(|v| v.header_items.as_slice())
            .unwrap_or(&[]);
        let viewport_w: f32 = window.viewport_size().width.into();
        let plan = compute_header_layout(
            viewport_w,
            has_sidebar,
            has_embedded,
            pager_text.as_deref(),
            plugin_items,
        );

        // 1. Left interactive controls (Sidebar toggle, Back from embedded, Topmost, Pin)
        // Always anchored on the left; strictly isolated from dragging and double-click fullscreen.
        let mut left_controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        // Standard Left Sidebar toggle appears automatically whenever the active plugin provides one.
        if let Some(view) = active_view
            && let Some(sb) = &view.left_sidebar
        {
            let is_open = self
                .surface_for(active_target)
                .sidebar_open
                .unwrap_or(sb.default_open);
            left_controls = left_controls.child(
                Button::new("hdr-toggle-sidebar")
                    .with_variant(active_toggle_variant(is_open, cx))
                    .compact()
                    .icon(LucideIcon::PanelLeft)
                    .tooltip(sb.title.clone().unwrap_or_else(|| "Sidebar".to_string()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let surf = this.active_surface_mut();
                        surf.sidebar_open = Some(!is_open);
                        cx.notify();
                    })),
            );
        }

        if has_embedded {
            left_controls = left_controls.child(
                Button::new("hdr-close-embedded")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(IconName::ChevronLeft)
                    .tooltip(s.tip_close_split)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_top_embedded_preview(window, cx);
                    })),
            );
        }

        left_controls = left_controls
            .child(
                Button::new("hdr-topmost")
                    .with_variant(active_toggle_variant(self.prefs.topmost, cx))
                    .compact()
                    .icon(LucideIcon::ArrowUpToLine)
                    .tooltip(self.tip_with_hotkey(
                        if self.prefs.topmost {
                            s.tip_topmost_on
                        } else {
                            s.tip_topmost_off
                        },
                        HotkeySlot::ToggleTopmost,
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.prefs.topmost = !this.prefs.topmost;
                        native_platform().set_overlay_topmost(this.raw_hwnd, this.prefs.topmost);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("hdr-pin")
                    .with_variant(active_toggle_variant(self.prefs.pinned, cx))
                    .compact()
                    .icon(if self.prefs.pinned {
                        LucideIcon::Pin
                    } else {
                        LucideIcon::PinOff
                    })
                    .tooltip(self.tip_with_hotkey(
                        if self.prefs.pinned {
                            s.tip_pin_on
                        } else {
                            s.tip_pin_off
                        },
                        HotkeySlot::TogglePin,
                    ))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.prefs.pinned = !this.prefs.pinned;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .w(px(1.0))
                    .h(px(16.0))
                    .mx_1()
                    .bg(border)
                    .flex_shrink_0(),
            );

        // 2. Non-interactive center title + spacer strip — the ONLY window drag / double-click region.
        let mut drag_strip = div()
            .id("hdr-drag-strip")
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .flex_1()
            .h_full()
            .min_w(px(120.0))
            .px_1()
            .overflow_hidden()
            .window_control_area(WindowControlArea::Drag);

        #[cfg(not(target_os = "windows"))]
        {
            drag_strip = drag_strip.on_mouse_down(MouseButton::Left, |ev, window, _| {
                if ev.click_count == 2 {
                    window.toggle_fullscreen();
                } else {
                    window.start_window_move();
                }
            });
        }

        if let Some(tok) = title_icon {
            drag_strip = drag_strip.child(
                Icon::new(map_icon(tok))
                    .size(px(15.0))
                    .text_color(active_accent_colors(cx).1)
                    .flex_shrink_0(),
            );
        }

        drag_strip = drag_strip.child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .truncate()
                .whitespace_nowrap()
                .child(title_text),
        );

        if plan.show_subtitle
            && let Some(sub) = subtitle_text
        {
            drag_strip = drag_strip.child(
                div()
                    .text_xs()
                    .text_color(muted)
                    .truncate()
                    .whitespace_nowrap()
                    .child(sub),
            );
        }

        // 3. Plugin & contributor standardized Header Slot (clicks isolated from window drag)
        let mut plugin_zone = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        for &idx in &plan.visible_plugin_indices {
            if let Some(item) = plugin_items.get(idx) {
                plugin_zone = plugin_zone.child(self.render_header_item(item, active_target, cx));
            }
        }

        // 4. Fixed host right-side action & window controls (clicks isolated from window drag)
        let mut right_group = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        if plan.show_pager
            && let Some(pager_lbl) = pager_text
        {
            right_group = right_group
                .child(
                    Button::new("hdr-prev-file")
                        .with_variant(ButtonVariant::Ghost)
                        .compact()
                        .icon(IconName::ChevronLeft)
                        .tooltip(s.tip_prev_file)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.navigate_delta(-1, window, cx);
                        })),
                )
                .child(div().text_xs().text_color(muted).px_1().child(pager_lbl))
                .child(
                    Button::new("hdr-next-file")
                        .with_variant(ButtonVariant::Ghost)
                        .compact()
                        .icon(IconName::ChevronRight)
                        .tooltip(s.tip_next_file)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.navigate_delta(1, window, cx);
                        })),
                );
        }

        if plan.show_search {
            right_group = right_group.child(
                Button::new("hdr-search")
                    .with_variant(active_toggle_variant(self.search.show, cx))
                    .compact()
                    .icon(IconName::Search)
                    .tooltip(self.tip_with_hotkey(s.tip_search, HotkeySlot::ToggleSearch))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.on_toggle_search(&ToggleSearch, window, cx);
                    })),
            );
        }

        if plan.show_copy {
            right_group = right_group.child(
                Button::new("hdr-copy")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(IconName::Copy)
                    .tooltip(s.tip_copy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.copy_current(Some(window), cx);
                    })),
            );
        }

        if plan.show_inspector {
            right_group = right_group.child(
                Button::new("hdr-inspector")
                    .with_variant(active_toggle_variant(self.prefs.show_spotter, cx))
                    .compact()
                    .icon(IconName::Info)
                    .tooltip(self.tip_with_hotkey(s.tip_inspector, HotkeySlot::ToggleInspector))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.prefs.show_spotter = !this.prefs.show_spotter;
                        cx.notify();
                    })),
            );
        }

        if plan.show_open_default {
            right_group = right_group.child(
                Button::new("hdr-open-default")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(IconName::ExternalLink)
                    .tooltip(self.tip_with_hotkey(s.tip_open_default, HotkeySlot::OpenDefault))
                    .on_click(cx.listener(|this, _, window, cx| {
                        if let Some(path) = this.active_display_path() {
                            let _ = native_platform().open_with_default(&path);
                            if !this.prefs.pinned {
                                this.dismiss_or_hide(window, cx);
                            }
                        }
                    })),
            );
        }

        if plan.show_fullscreen {
            right_group = right_group.child(
                Button::new("hdr-fullscreen")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(if window.is_fullscreen() {
                        LucideIcon::Minimize2
                    } else {
                        LucideIcon::Maximize2
                    })
                    .tooltip(self.tip_with_hotkey(
                        if window.is_fullscreen() {
                            s.tip_exit_fullscreen
                        } else {
                            s.tip_fullscreen
                        },
                        HotkeySlot::ToggleFullscreen,
                    ))
                    .on_click(cx.listener(|_, _, window, cx| {
                        window.toggle_fullscreen();
                        cx.notify();
                    })),
            );
        }

        if plan.has_overflow() {
            let overflow_plan = plan.clone();
            right_group = right_group.child(
                Button::new("hdr-overflow-menu")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(IconName::Ellipsis)
                    .tooltip(s.tip_more_actions)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_header_overflow_menu(&overflow_plan, active_target, window, cx);
                    })),
            );
        }

        right_group = right_group.child(
            Button::new("hdr-close")
                .with_variant(ButtonVariant::Ghost)
                .compact()
                .icon(IconName::Close)
                .tooltip(s.tip_close)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.dismiss_or_hide(window, cx);
                })),
        );

        let mut header = island_card(cx)
            .flex_row()
            .items_center()
            .gap_1()
            .px_2()
            .h(px(44.0))
            .overflow_hidden()
            .flex_shrink_0()
            .child(left_controls)
            .child(drag_strip);

        if !plan.visible_plugin_indices.is_empty() {
            header = header.child(plugin_zone).child(
                div()
                    .w(px(1.0))
                    .h(px(18.0))
                    .mx_1()
                    .bg(border)
                    .flex_shrink_0(),
            );
        }

        header.child(right_group).into_any_element()
    }

    fn open_header_overflow_menu(
        &mut self,
        plan: &HeaderLayoutPlan,
        surface_target: SurfaceTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut entries: Vec<OverflowMenuEntry> = Vec::new();
        let surf = self.surface_for(surface_target);

        if let Some(view) = self.view_for(surface_target) {
            for &idx in &plan.overflow_plugin_indices {
                let Some(item) = view.header_items.get(idx) else {
                    continue;
                };
                match item {
                    HeaderItem::Button {
                        label,
                        tooltip,
                        active,
                        disabled,
                        binding,
                        action,
                        ..
                    } => {
                        let live_active = self
                            .is_action_live_active(action, surface_target)
                            .unwrap_or_else(|| {
                                resolve_bound_bool(&surf.surface_states, binding.as_ref(), *active)
                            });
                        let text = label
                            .as_deref()
                            .or(tooltip.as_deref())
                            .unwrap_or("Action")
                            .to_string();
                        entries.push(OverflowMenuEntry {
                            item: NativeMenuItem::action_with_enabled(
                                text,
                                live_active,
                                !*disabled,
                            ),
                            action: OverflowAction::Plugin(action.clone()),
                        });
                    }
                    HeaderItem::Segmented {
                        selected, options, ..
                    } => {
                        push_clean_separator(&mut entries);
                        for opt in options {
                            entries.push(OverflowMenuEntry {
                                item: NativeMenuItem::action(&opt.label, opt.value == *selected),
                                action: OverflowAction::Plugin(opt.action.clone()),
                            });
                        }
                        push_clean_separator(&mut entries);
                    }
                    HeaderItem::Stepper {
                        label,
                        tooltip,
                        on_dec,
                        on_reset,
                        on_inc,
                        ..
                    } => {
                        push_clean_separator(&mut entries);
                        let reset_lbl = tooltip.as_deref().unwrap_or(label.as_str()).to_string();
                        entries.push(OverflowMenuEntry {
                            item: NativeMenuItem::action(format!("−  ({label})"), false),
                            action: OverflowAction::Plugin(on_dec.clone()),
                        });
                        if let Some(reset) = on_reset {
                            entries.push(OverflowMenuEntry {
                                item: NativeMenuItem::action(reset_lbl, false),
                                action: OverflowAction::Plugin(reset.clone()),
                            });
                        }
                        entries.push(OverflowMenuEntry {
                            item: NativeMenuItem::action(format!("+  ({label})"), false),
                            action: OverflowAction::Plugin(on_inc.clone()),
                        });
                        push_clean_separator(&mut entries);
                    }
                    HeaderItem::Select {
                        selected,
                        options,
                        binding,
                        on_change,
                        ..
                    } => {
                        let live_selected =
                            resolve_bound_string(&surf.surface_states, binding.as_ref(), selected);
                        let live_opts =
                            resolve_bound_options(&surf.surface_states, binding.as_ref(), options);
                        if !live_opts.is_empty() {
                            push_clean_separator(&mut entries);
                            for opt in live_opts {
                                let tgt = on_change.with_value(&opt.value);
                                entries.push(OverflowMenuEntry {
                                    item: NativeMenuItem::action(
                                        &opt.label,
                                        opt.value == live_selected,
                                    ),
                                    action: OverflowAction::Plugin(tgt),
                                });
                            }
                            push_clean_separator(&mut entries);
                        }
                    }
                    HeaderItem::Badge { text, .. } => {
                        entries.push(OverflowMenuEntry {
                            item: NativeMenuItem::action_with_enabled(text, false, false),
                            action: OverflowAction::None,
                        });
                    }
                    HeaderItem::Divider => push_clean_separator(&mut entries),
                }
            }
        }

        if !plan.overflow_host_actions.is_empty() {
            push_clean_separator(&mut entries);
            let s = self.locale.strings();
            let is_fs = window.is_fullscreen();
            for &act in &plan.overflow_host_actions {
                let (label, checked) = match act {
                    HostHeaderAction::PrevFile => (s.tip_prev_file, false),
                    HostHeaderAction::NextFile => (s.tip_next_file, false),
                    HostHeaderAction::Search => (s.tip_search, self.search.show),
                    HostHeaderAction::Copy => (s.tip_copy, false),
                    HostHeaderAction::Inspector => (s.tip_inspector, self.prefs.show_spotter),
                    HostHeaderAction::OpenDefault => (s.tip_open_default, false),
                    HostHeaderAction::Fullscreen => (
                        if is_fs {
                            s.tip_exit_fullscreen
                        } else {
                            s.tip_fullscreen
                        },
                        is_fs,
                    ),
                };
                entries.push(OverflowMenuEntry {
                    item: NativeMenuItem::action(label, checked),
                    action: OverflowAction::Host(act),
                });
            }
        }

        // Strip trailing separator if any.
        while entries
            .last()
            .is_some_and(|e| matches!(e.item, NativeMenuItem::Separator))
        {
            entries.pop();
        }
        if entries.is_empty() {
            return;
        }

        let menu_items: Vec<NativeMenuItem> = entries.iter().map(|e| e.item.clone()).collect();
        let Some(chosen) = native_platform().show_popup_menu(self.raw_hwnd, &menu_items) else {
            return;
        };
        let Some(entry) = entries.get(chosen) else {
            return;
        };
        match &entry.action {
            OverflowAction::Plugin(target) => {
                self.dispatch_event(target.clone(), surface_target, window, cx);
            }
            OverflowAction::Host(act) => match act {
                HostHeaderAction::PrevFile => self.navigate_delta(-1, window, cx),
                HostHeaderAction::NextFile => self.navigate_delta(1, window, cx),
                HostHeaderAction::Search => self.on_toggle_search(&ToggleSearch, window, cx),
                HostHeaderAction::Copy => self.copy_current(Some(window), cx),
                HostHeaderAction::Inspector => {
                    self.prefs.show_spotter = !self.prefs.show_spotter;
                    cx.notify();
                }
                HostHeaderAction::OpenDefault => {
                    if let Some(path) = self.active_display_path() {
                        let _ = native_platform().open_with_default(&path);
                        if !self.prefs.pinned {
                            self.dismiss_or_hide(window, cx);
                        }
                    }
                }
                HostHeaderAction::Fullscreen => {
                    window.toggle_fullscreen();
                    cx.notify();
                }
            },
            OverflowAction::None => {}
        }
    }

    fn render_header_item(
        &self,
        item: &HeaderItem,
        surface_target: SurfaceTarget,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let border = cx.theme().border.opacity(0.5);
        match item {
            HeaderItem::Button {
                id,
                icon,
                custom_svg,
                label,
                tooltip,
                active,
                primary,
                disabled,
                binding,
                action,
            } => {
                // Dynamically hydrate live host toggle states & SurfaceBindings.
                let surf = self.surface_for(surface_target);
                let live_active = self
                    .is_action_live_active(action, surface_target)
                    .unwrap_or_else(|| {
                        resolve_bound_bool(&surf.surface_states, binding.as_ref(), *active)
                    });
                let live_icon = resolve_bound_icon(&surf.surface_states, binding.as_ref(), *icon);

                if let Some(svg_raw) = custom_svg.as_deref() {
                    let (_, accent_fg, accent_bg) = active_accent_colors(cx);
                    let text_col = if *primary || live_active {
                        accent_fg
                    } else {
                        cx.theme().foreground
                    };
                    let bg_col = if *primary || live_active {
                        accent_bg
                    } else {
                        gpui_kit::transparent_black()
                    };
                    let hover_bg = cx.theme().secondary.opacity(0.75);
                    let mut el = div()
                        .id(ElementId::Name(format!("hdr-item-{id}").into()))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap(px(5.0))
                        .h(px(26.0))
                        .px(px(7.0))
                        .rounded_md()
                        .bg(bg_col)
                        .text_xs()
                        .text_color(text_col)
                        .flex_shrink_0();
                    if let Some(svg_el) = render_custom_svg_icon(svg_raw, 14.0, text_col, cx) {
                        el = el.child(svg_el);
                    }
                    if let Some(lbl) = label {
                        el = el.child(lbl.clone());
                    }
                    if *disabled {
                        el = el.opacity(0.45);
                    } else {
                        let target = action.clone();
                        el = el.cursor_pointer().hover(move |s| s.bg(hover_bg)).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.dispatch_event(target.clone(), surface_target, window, cx);
                            }),
                        );
                    }
                    return el.into_any_element();
                }

                let variant = if *primary {
                    islands_primary_variant(cx)
                } else {
                    active_toggle_variant(live_active, cx)
                };
                let mut btn = Button::new(ElementId::Name(format!("hdr-item-{id}").into()))
                    .with_variant(variant)
                    .compact();
                if let Some(tok) = live_icon {
                    btn = btn.icon(map_icon(tok));
                }
                if let Some(lbl) = label {
                    btn = btn.label(lbl.clone());
                }
                if let Some(tip) = tooltip {
                    btn = btn.tooltip(tip.clone());
                }
                if *disabled {
                    btn = btn.disabled(true);
                } else {
                    let target = action.clone();
                    btn = btn.on_click(cx.listener(move |this, _, window, cx| {
                        this.dispatch_event(target.clone(), surface_target, window, cx);
                    }));
                }
                btn.into_any_element()
            }

            HeaderItem::Segmented {
                id,
                selected,
                options,
            } => {
                let (_, accent_fg, accent_bg) = active_accent_colors(cx);
                let muted = cx.theme().muted_foreground;
                let hover_bg = cx.theme().secondary.opacity(0.65);

                let mut seg = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .p(px(2.0))
                    .gap(px(2.0))
                    .rounded_md()
                    .bg(cx.theme().secondary.opacity(0.5))
                    .border_1()
                    .border_color(border);

                for opt in options {
                    let is_sel = opt.value == *selected;
                    let target = opt.action.clone();
                    let mut btn = div()
                        .id(ElementId::Name(
                            format!("hdr-seg-{id}-{}", opt.value).into(),
                        ))
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .px_2()
                        .py(px(2.5))
                        .rounded(px(4.0))
                        .text_xs()
                        .cursor_pointer()
                        .font_weight(if is_sel {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if is_sel { accent_fg } else { muted })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.dispatch_event(target.clone(), surface_target, window, cx);
                        }));
                    if is_sel {
                        btn = btn.bg(accent_bg);
                    } else {
                        btn = btn.hover(move |s| s.bg(hover_bg));
                    }
                    if let Some(tok) = opt.icon {
                        btn = btn.child(
                            Icon::new(map_icon(tok))
                                .size(px(12.0))
                                .text_color(if is_sel { accent_fg } else { muted }),
                        );
                    }
                    btn = btn.child(opt.label.clone());
                    seg = seg.child(btn);
                }
                seg.into_any_element()
            }

            HeaderItem::Stepper {
                id,
                label,
                tooltip,
                dec_icon,
                inc_icon,
                on_dec,
                on_reset,
                on_inc,
            } => {
                // Live zoom percentage reflection for MediaStage & PageFlow host effects.
                let live_label = match on_dec {
                    EventTarget::Host {
                        effect: HostEffect::MediaZoom { media_id, .. },
                    } => self
                        .surface_for(surface_target)
                        .media_stages
                        .get(media_id)
                        .and_then(|st| st.zoom_percent())
                        .map(|p| format!("{p}%"))
                        .unwrap_or_else(|| label.clone()),
                    EventTarget::Host {
                        effect: HostEffect::PageFlowZoom { flow_id, .. },
                    } => self
                        .surface_for(surface_target)
                        .page_flows
                        .get(flow_id)
                        .map(|st| format!("{}%", st.effective_zoom_pct()))
                        .unwrap_or_else(|| label.clone()),
                    _ => label.clone(),
                };

                let dec_target = on_dec.clone();
                let inc_target = on_inc.clone();
                let mut row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.0))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new(ElementId::Name(format!("hdr-step-dec-{id}").into()))
                            .with_variant(ButtonVariant::Ghost)
                            .compact()
                            .icon(map_icon(*dec_icon))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.dispatch_event(dec_target.clone(), surface_target, window, cx);
                            })),
                    );

                if let Some(reset_target) = on_reset.clone() {
                    let mut reset_btn =
                        Button::new(ElementId::Name(format!("hdr-step-rst-{id}").into()))
                            .with_variant(ButtonVariant::Ghost)
                            .compact()
                            .label(live_label);
                    if let Some(tip) = tooltip {
                        reset_btn = reset_btn.tooltip(tip.clone());
                    }
                    row = row.child(reset_btn.on_click(cx.listener(move |this, _, window, cx| {
                        this.dispatch_event(reset_target.clone(), surface_target, window, cx);
                    })));
                } else {
                    row = row.child(
                        div()
                            .px_1()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(live_label),
                    );
                }

                row.child(
                    Button::new(ElementId::Name(format!("hdr-step-inc-{id}").into()))
                        .with_variant(ButtonVariant::Ghost)
                        .compact()
                        .icon(map_icon(*inc_icon))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.dispatch_event(inc_target.clone(), surface_target, window, cx);
                        })),
                )
                .into_any_element()
            }

            HeaderItem::Badge { text, tone } => {
                let color = map_tone(*tone, cx);
                div()
                    .px_2()
                    .py(px(2.0))
                    .rounded_full()
                    .bg(color.opacity(0.14))
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(color)
                    .child(text.clone())
                    .into_any_element()
            }

            HeaderItem::Select {
                id,
                icon,
                selected,
                options,
                placeholder,
                binding,
                on_change,
                ..
            } => {
                let surf = self.surface_for(surface_target);
                let live_selected =
                    resolve_bound_string(&surf.surface_states, binding.as_ref(), selected);
                let live_opts =
                    resolve_bound_options(&surf.surface_states, binding.as_ref(), options);
                let select_key = format!("hdr-{id}");
                let is_open = surf.open_select_id.as_deref() == Some(select_key.as_str());
                let entity_open = cx.entity().clone();
                let entity_disp = cx.entity().clone();
                render_select(
                    &select_key,
                    *icon,
                    &live_selected,
                    live_opts,
                    placeholder.as_deref(),
                    None,
                    false,
                    is_open,
                    on_change.clone(),
                    Rc::new(move |sid, cur, opts, tgt, window, cx| {
                        entity_open.update(cx, |this, cx| {
                            this.handle_select_open(
                                surface_target,
                                sid,
                                cur,
                                opts,
                                tgt,
                                window,
                                cx,
                            );
                        });
                    }),
                    Rc::new(move |target, window, cx| {
                        entity_disp.update(cx, |this, cx| {
                            if let Some(sf) = this.surface_mut_for(surface_target) {
                                sf.open_select_id = None;
                            }
                            this.dispatch_event(target, surface_target, window, cx);
                        });
                    }),
                    cx,
                )
            }

            HeaderItem::Divider => div()
                .w(px(1.0))
                .h(px(18.0))
                .mx_1()
                .bg(border)
                .flex_shrink_0()
                .into_any_element(),
        }
    }

    fn is_action_live_active(
        &self,
        action: &EventTarget,
        surface_target: SurfaceTarget,
    ) -> Option<bool> {
        match action {
            EventTarget::Host {
                effect: HostEffect::ToggleWordWrap,
            } => Some(self.prefs.word_wrap),
            EventTarget::Host {
                effect: HostEffect::ToggleMinimap,
            } => Some(self.prefs.show_minimap),
            EventTarget::Host {
                effect: HostEffect::MediaToggleCheckerboard { media_id },
            } => Some(
                self.surface_for(surface_target)
                    .media_checkerboards
                    .get(media_id)
                    .copied()
                    .unwrap_or(false),
            ),
            EventTarget::Host {
                effect: HostEffect::MediaFlipH { media_id },
            } => Some(
                self.surface_for(surface_target)
                    .media_transforms
                    .get(media_id)
                    .is_some_and(|t| t.flip_h),
            ),
            EventTarget::Host {
                effect: HostEffect::MediaFlipV { media_id },
            } => Some(
                self.surface_for(surface_target)
                    .media_transforms
                    .get(media_id)
                    .is_some_and(|t| t.flip_v),
            ),
            EventTarget::Host {
                effect: HostEffect::MediaZoomOneToOne { media_id },
            } => Some(
                self.surface_for(surface_target)
                    .media_stages
                    .get(media_id)
                    .is_some_and(|s| s.is_one_to_one()),
            ),
            EventTarget::Host {
                effect: HostEffect::PageFlowSetFit { flow_id, mode },
            } => Some(
                self.surface_for(surface_target)
                    .page_flows
                    .get(flow_id)
                    .is_some_and(|st| st.effective_fit() == *mode),
            ),
            EventTarget::Host {
                effect: HostEffect::PageFlowToggleDualPage { flow_id },
            } => Some(
                self.surface_for(surface_target)
                    .page_flows
                    .get(flow_id)
                    .is_some_and(|st| st.dual_page),
            ),
            EventTarget::Contributor {
                plugin_id,
                action_id,
                ..
            } => Some(
                self.surface_for(surface_target)
                    .virtual_texts
                    .values()
                    .any(|vt| {
                        vt.overlay.as_ref().is_some_and(|ov| {
                            ov.plugin_id == *plugin_id && ov.action_id == *action_id && ov.enabled
                        })
                    }),
            ),
            _ => None,
        }
    }

    /// Standardized Bottom Status Bar aggregating plugin + contributor `StatusItem`s plus live
    /// generic surface metrics (busy/active contributor pills, VirtualText line count, search, zoom).
    fn render_status_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let active_target = self.active_target();
        let view = self.view_for(active_target)?;
        let surface = self.surface_for(active_target);
        let s = self.locale.strings();
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border.opacity(0.45);
        let hover_bg = cx.theme().accent.opacity(0.16);
        let (_, accent_fg, accent_bg) = active_accent_colors(cx);

        let vt_info = view.body.find_virtual_text().map(|(vt_id, _, _, _)| {
            let vt = surface.virtual_texts.get(vt_id);
            let lines = vt
                .and_then(|v| v.prepared.as_ref())
                .map(|p| p.line_count())
                .unwrap_or(0);
            let matches = vt
                .and_then(|v| v.prepared.as_ref())
                .map(|p| p.match_count)
                .unwrap_or(0);
            let active_overlay = vt.and_then(|v| v.overlay.as_ref()).and_then(|ov| {
                if ov.enabled {
                    Some((
                        ov.plugin_id.clone(),
                        ov.capability.clone(),
                        ov.action_id.clone(),
                        ov.active_label
                            .clone()
                            .unwrap_or_else(|| s.status_active_badge.to_string()),
                    ))
                } else {
                    None
                }
            });
            (lines, matches, active_overlay)
        });

        let busy_job = surface.busy_contributor.as_ref().map(|job| {
            (
                job.plugin_id.clone(),
                job.action_id.clone(),
                job.busy_label
                    .clone()
                    .unwrap_or_else(|| s.status_working.to_string()),
            )
        });

        let page_flow_info = surface
            .page_flows
            .values()
            .next()
            .filter(|pf| pf.page_count > 1)
            .map(|pf| (pf.active_page + 1, pf.page_count));

        let has_plugin_status = !view.status_items.is_empty();
        if !has_plugin_status
            && vt_info.is_none()
            && busy_job.is_none()
            && page_flow_info.is_none()
            && !self.search.matcher.is_active()
        {
            return None;
        }

        let mut left_items: Vec<&StatusItem> = view
            .status_items
            .iter()
            .filter(|it| it.align == StatusAlign::Left)
            .collect();
        let mut right_items: Vec<&StatusItem> = view
            .status_items
            .iter()
            .filter(|it| it.align == StatusAlign::Right)
            .collect();
        left_items.sort_by_key(|it| it.priority);
        right_items.sort_by_key(|it| it.priority);

        let mut left_els: Vec<AnyElement> = Vec::new();
        let mut right_els: Vec<AnyElement> = Vec::new();

        let push_sep = |list: &mut Vec<AnyElement>| {
            if !list.is_empty() {
                list.push(
                    div()
                        .text_color(muted.opacity(0.5))
                        .child("·")
                        .into_any_element(),
                );
            }
        };

        let is_suppressed_cta = |item: &StatusItem| -> bool {
            let Some(EventTarget::Contributor {
                plugin_id,
                action_id,
                ..
            }) = &item.action
            else {
                return false;
            };
            if let Some((b_pid, b_aid, _)) = &busy_job
                && b_pid == plugin_id
                && b_aid == action_id
            {
                return true;
            }
            if let Some((_, _, Some((o_pid, _, o_aid, _)))) = &vt_info
                && o_pid == plugin_id
                && o_aid == action_id
            {
                return true;
            }
            false
        };

        for item in left_items {
            if is_suppressed_cta(item) {
                continue;
            }
            push_sep(&mut left_els);
            left_els.push(self.render_status_item(item, active_target, cx));
        }

        if let Some((_, _, busy_label)) = &busy_job {
            push_sep(&mut left_els);
            left_els.push(
                div()
                    .px(px(7.0))
                    .py(px(1.0))
                    .rounded_full()
                    .bg(accent_bg)
                    .text_color(accent_fg)
                    .child(busy_label.clone())
                    .into_any_element(),
            );
        }

        if let Some((cur_page, total_pages)) = page_flow_info {
            push_sep(&mut left_els);
            left_els.push(
                div()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded_full()
                    .bg(accent_bg)
                    .text_color(accent_fg)
                    .font_weight(FontWeight::MEDIUM)
                    .child(format!("{cur_page} / {total_pages}"))
                    .into_any_element(),
            );
        }

        if let Some((total_lines, match_count, active_overlay)) = &vt_info {
            push_sep(&mut left_els);
            let line_lbl = format!("{total_lines} {}", s.unit_lines);
            left_els.push(
                div()
                    .id("status-goto-line")
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded_sm()
                    .cursor_pointer()
                    .hover(move |st| st.bg(hover_bg))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_goto_line_bar(window, cx);
                    }))
                    .child(line_lbl)
                    .into_any_element(),
            );

            if busy_job.is_none()
                && let Some((pid, cap_name, aid, label)) = active_overlay
            {
                let pid = pid.clone();
                let cap_name = cap_name.clone();
                let aid = aid.clone();
                push_sep(&mut left_els);
                left_els.push(
                    div()
                        .id("status-active-overlay")
                        .px(px(7.0))
                        .py(px(1.0))
                        .rounded_full()
                        .bg(accent_bg)
                        .text_color(accent_fg)
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.dispatch_event(
                                EventTarget::contributor(
                                    pid.clone(),
                                    cap_name.clone(),
                                    aid.clone(),
                                ),
                                active_target,
                                window,
                                cx,
                            );
                        }))
                        .child(label.clone())
                        .into_any_element(),
                );
            }

            if self.search.matcher.error().is_some() {
                let err_color = Hsla::from(rgb(if self.dark_mode { 0xF87171 } else { 0xDC2626 }));
                push_sep(&mut left_els);
                left_els.push(
                    div()
                        .text_color(err_color)
                        .child(s.search_invalid_regex)
                        .into_any_element(),
                );
            } else if self.search.matcher.is_active() {
                push_sep(&mut left_els);
                left_els.push(
                    div()
                        .child(format!(
                            "{match_count} {} (\"{}\")",
                            s.unit_matches,
                            self.search.matcher.query()
                        ))
                        .into_any_element(),
                );
            }

            // Right-side font size zoom control for `VirtualText`
            let fs = self.prefs.text_font_size;
            let is_custom_fs = (fs - DEFAULT_TEXT_FONT_SIZE).abs() > 0.1;
            right_els.push(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.0))
                    .child(
                        div()
                            .id("status-vt-zoom-out")
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded_sm()
                            .cursor_pointer()
                            .hover(move |st| st.bg(hover_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_text_font_size(-1, cx);
                            }))
                            .child("−"),
                    )
                    .child(
                        div()
                            .id("status-vt-zoom-reset")
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded_sm()
                            .cursor_pointer()
                            .text_color(if is_custom_fs { accent_fg } else { muted })
                            .hover(move |st| st.bg(hover_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_text_font_size(0, cx);
                            }))
                            .child(format!("{}px", fs.round() as u32)),
                    )
                    .child(
                        div()
                            .id("status-vt-zoom-in")
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded_sm()
                            .cursor_pointer()
                            .hover(move |st| st.bg(hover_bg))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.adjust_text_font_size(1, cx);
                            }))
                            .child("+"),
                    )
                    .into_any_element(),
            );
        }

        for item in right_items {
            if is_suppressed_cta(item) {
                continue;
            }
            push_sep(&mut right_els);
            right_els.push(self.render_status_item(item, active_target, cx));
        }

        Some(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py(px(4.0))
                .flex_shrink_0()
                .border_t_1()
                .border_color(border)
                .text_xs()
                .text_color(muted)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .gap(px(5.0))
                        .overflow_hidden()
                        .children(left_els),
                )
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .flex_shrink_0()
                        .gap(px(5.0))
                        .children(right_els),
                )
                .into_any_element(),
        )
    }

    fn render_status_item(
        &self,
        item: &StatusItem,
        surface_target: SurfaceTarget,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let color = map_tone(item.tone, cx);
        let hover_bg = cx.theme().accent.opacity(0.16);
        let is_accent = matches!(item.tone, UiTone::Accent | UiTone::Warning | UiTone::Danger);

        let mut el = div()
            .id(ElementId::Name(format!("status-item-{}", item.id).into()))
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .text_color(color)
            .whitespace_nowrap();

        if is_accent && item.action.is_some() {
            el = el
                .px(px(7.0))
                .py(px(1.0))
                .rounded_full()
                .bg(color.opacity(0.15))
                .border_1()
                .border_color(color.opacity(0.4))
                .font_weight(FontWeight::MEDIUM);
        } else if item.action.is_some() {
            el = el.px(px(5.0)).py(px(1.0)).rounded_sm();
        }

        if let Some(tok) = item.icon {
            el = el.child(Icon::new(map_icon(tok)).size(px(11.0)).text_color(color));
        }
        el = el.child(item.text.clone());

        if let Some(target) = item.action.clone() {
            el = el
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.dispatch_event(target.clone(), surface_target, window, cx);
                }));
        }

        el.into_any_element()
    }

    /// Standardized Right Inspector Sidebar (`I` key): fixed Host Basic Info + sorted plugin sections.
    /// Every field, badge, section, and the entire panel can be copied in one click.
    fn render_inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border.opacity(0.45);
        let hover_bg = cx.theme().secondary.opacity(0.6);
        let link_fg = Hsla::from(rgb(if self.dark_mode { 0x60A5FA } else { 0x2563EB }));

        let mut sections: Vec<InspectorSection> = Vec::new();

        // 1. Fixed Host Basic Info Section (cached once per file load — zero per-frame disk IO)
        let basic_fields = if self.active_view().is_some()
            && !self.active_surface().host_basic_fields.is_empty()
        {
            Some(self.active_surface().host_basic_fields.clone())
        } else {
            self.active_display_path()
                .map(|p| build_host_basic_fields(&p))
        };
        if let Some(fields) = basic_fields {
            sections.push(InspectorSection {
                id: "host.basic".into(),
                title: s.inspector_title.into(),
                priority: 0,
                fields,
            });
        }

        // 2. Aggregated plugin + `inspector.extract` sections
        if let Some(view) = self.active_view() {
            sections.extend(view.inspector_sections.iter().cloned());
        }
        sections.sort_by_key(|sec| sec.priority);

        let format_section_text = |sec: &InspectorSection| -> String {
            let mut lines = Vec::new();
            for field in &sec.fields {
                match field {
                    InspectorField::KeyValue { label, value }
                    | InspectorField::Copyable { label, value } => {
                        let k = s.translate_property_label(label);
                        lines.push(format!("{k}: {value}"));
                    }
                    InspectorField::BadgeList { label, badges } => {
                        let k = s.translate_property_label(label);
                        let joined = badges
                            .iter()
                            .map(|(t, _)| t.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        lines.push(format!("{k}: {joined}"));
                    }
                    InspectorField::Link { label, text, url } => {
                        let k = s.translate_property_label(label);
                        if text == url {
                            lines.push(format!("{k}: {url}"));
                        } else {
                            lines.push(format!("{k}: {text} ({url})"));
                        }
                    }
                }
            }
            lines.join("\n")
        };

        let all_copy_text: String = sections
            .iter()
            .filter(|sec| !sec.fields.is_empty())
            .map(|sec| format!("[{}]\n{}", sec.title, format_section_text(sec)))
            .collect::<Vec<_>>()
            .join("\n\n");

        let panel_header = island_panel_header(cx)
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child(s.inspector_title),
            )
            .child(
                Button::new("insp-copy-all")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(IconName::Copy)
                    .label(s.inspector_copy_all)
                    .disabled(all_copy_text.is_empty())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !all_copy_text.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(all_copy_text.clone()));
                            let st = this.locale.strings();
                            this.status_notice = Some(format!(
                                "{} {}",
                                st.toast_copied_prefix, st.inspector_copy_all
                            ));
                            cx.notify();
                        }
                    })),
            );

        let mut content = div().flex().flex_col().gap_3().p_3().w_full();

        for (s_idx, sec) in sections.into_iter().enumerate() {
            if sec.fields.is_empty() {
                continue;
            }
            let sec_copy_text = format_section_text(&sec);
            let sec_title_for_toast = sec.title.clone();
            let sec_grp = SharedString::from(format!("insp-sec-grp-{s_idx}"));
            let mut sec_box = div().flex().flex_col().gap_1().child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(6.0))
                    .mb(px(2.0))
                    .group(sec_grp.clone())
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(muted)
                            .child(sec.title),
                    )
                    .child(
                        div()
                            .opacity(0.0)
                            .group_hover(sec_grp, |st| st.opacity(0.65))
                            .child(
                                Button::new(ElementId::Name(
                                    format!("insp-copy-sec-{}-{s_idx}", sec.id).into(),
                                ))
                                .with_variant(ButtonVariant::Ghost)
                                .compact()
                                .icon(IconName::Copy)
                                .tooltip(s.inspector_copy_section)
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            sec_copy_text.clone(),
                                        ));
                                        let st = this.locale.strings();
                                        this.status_notice = Some(format!(
                                            "{} {sec_title_for_toast}",
                                            st.toast_copied_prefix
                                        ));
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            );

            for (f_idx, field) in sec.fields.into_iter().enumerate() {
                let is_mono = matches!(&field, InspectorField::Copyable { .. });
                match field {
                    InspectorField::KeyValue { label, value }
                    | InspectorField::Copyable { label, value } => {
                        let tr_label = s.translate_property_label(&label).to_string();
                        let toast_label = tr_label.clone();
                        let val_copy = value.clone();
                        let row_grp = SharedString::from(format!("insp-kv-grp-{s_idx}-{f_idx}"));
                        let mut val_el = div().text_xs().text_color(fg).child(value);
                        if is_mono {
                            val_el = val_el.font_family(cx.theme().mono_font_family.clone());
                        }
                        sec_box = sec_box.child(
                            div()
                                .id(ElementId::Name(
                                    format!("insp-kv-{}-{s_idx}-{f_idx}", sec.id).into(),
                                ))
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .px(px(6.0))
                                .py(px(4.0))
                                .rounded_md()
                                .cursor_pointer()
                                .group(row_grp.clone())
                                .hover(move |st| st.bg(hover_bg))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        val_copy.clone(),
                                    ));
                                    this.status_notice = Some(format!(
                                        "{} {toast_label}",
                                        this.locale.strings().toast_copied_prefix
                                    ));
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(div().text_xs().text_color(muted).child(tr_label))
                                        .child(
                                            div()
                                                .opacity(0.0)
                                                .group_hover(row_grp, |st| st.opacity(0.55))
                                                .child(
                                                    Icon::new(IconName::Copy)
                                                        .size(px(10.0))
                                                        .text_color(muted),
                                                ),
                                        ),
                                )
                                .child(val_el),
                        );
                    }
                    InspectorField::BadgeList { label, badges } => {
                        let tr_label = s.translate_property_label(&label).to_string();
                        let toast_label = tr_label.clone();
                        let all_badges_text = badges
                            .iter()
                            .map(|(t, _)| t.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        let row_grp = SharedString::from(format!("insp-bg-grp-{s_idx}-{f_idx}"));
                        let mut badge_row = div().flex().flex_row().flex_wrap().gap_1();
                        for (b_idx, (txt, tone)) in badges.into_iter().enumerate() {
                            let col = map_tone(tone, cx);
                            let copy_txt = txt.clone();
                            badge_row = badge_row.child(
                                div()
                                    .id(ElementId::Name(
                                        format!("insp-badge-{}-{s_idx}-{f_idx}-{b_idx}", sec.id)
                                            .into(),
                                    ))
                                    .px_2()
                                    .py(px(1.0))
                                    .rounded_full()
                                    .bg(col.opacity(0.14))
                                    .text_xs()
                                    .text_color(col)
                                    .cursor_pointer()
                                    .hover(move |st| st.bg(col.opacity(0.24)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_txt.clone(),
                                        ));
                                        this.status_notice = Some(format!(
                                            "{} {copy_txt}",
                                            this.locale.strings().toast_copied_prefix
                                        ));
                                        cx.notify();
                                    }))
                                    .child(txt),
                            );
                        }
                        sec_box = sec_box.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .px(px(6.0))
                                .py(px(4.0))
                                .child(
                                    div()
                                        .id(ElementId::Name(
                                            format!("insp-badges-hdr-{}-{s_idx}-{f_idx}", sec.id)
                                                .into(),
                                        ))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .group(row_grp.clone())
                                        .hover(move |st| st.bg(hover_bg))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                all_badges_text.clone(),
                                            ));
                                            this.status_notice = Some(format!(
                                                "{} {toast_label}",
                                                this.locale.strings().toast_copied_prefix
                                            ));
                                            cx.notify();
                                        }))
                                        .child(div().text_xs().text_color(muted).child(tr_label))
                                        .child(
                                            div()
                                                .opacity(0.0)
                                                .group_hover(row_grp, |st| st.opacity(0.5))
                                                .child(
                                                    Icon::new(IconName::Copy)
                                                        .size(px(10.0))
                                                        .text_color(muted),
                                                ),
                                        ),
                                )
                                .child(badge_row),
                        );
                    }
                    InspectorField::Link { label, text, url } => {
                        let tr_label = s.translate_property_label(&label).to_string();
                        let toast_label = tr_label.clone();
                        let url_copy = url.clone();
                        let row_grp = SharedString::from(format!("insp-ln-grp-{s_idx}-{f_idx}"));
                        sec_box = sec_box.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .px(px(6.0))
                                .py(px(4.0))
                                .rounded_md()
                                .group(row_grp.clone())
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(div().text_xs().text_color(muted).child(tr_label))
                                        .child(
                                            div()
                                                .opacity(0.0)
                                                .group_hover(row_grp, |st| st.opacity(0.65))
                                                .child(
                                                    Button::new(ElementId::Name(
                                                        format!(
                                                            "insp-link-copy-{}-{s_idx}-{f_idx}",
                                                            sec.id
                                                        )
                                                        .into(),
                                                    ))
                                                    .with_variant(ButtonVariant::Ghost)
                                                    .compact()
                                                    .icon(IconName::Copy)
                                                    .tooltip(s.inspector_copy_url)
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                url_copy.clone(),
                                                            ),
                                                        );
                                                        this.status_notice = Some(format!(
                                                            "{} {toast_label}",
                                                            this.locale
                                                                .strings()
                                                                .toast_copied_prefix
                                                        ));
                                                        cx.notify();
                                                    })),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(ElementId::Name(
                                            format!("insp-link-{}-{s_idx}-{f_idx}", sec.id).into(),
                                        ))
                                        .text_xs()
                                        .text_color(link_fg)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |_, _, _, _| {
                                            open_url_or_path(&url);
                                        }))
                                        .child(text),
                                ),
                        );
                    }
                }
            }

            content = content
                .child(sec_box)
                .child(div().w_full().h(px(1.0)).bg(border));
        }

        div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(panel_header)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .size_full()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .id("inspector-scroll")
                            .flex_1()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.inspector_scroll_handle)
                            .child(content),
                    )
                    .child(Scrollbar::vertical(&self.inspector_scroll_handle)),
            )
            .into_any_element()
    }

    fn render_search_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();
        let muted = cx.theme().muted_foreground;
        let is_web = self.is_active_view_webview();
        let counter = if is_web {
            if self.search.web_error.is_some() {
                s.search_invalid_regex.to_string()
            } else if !self.search.query.is_empty() {
                if self.search.web_total == 0 {
                    s.search_no_matches.to_string()
                } else {
                    format!("{}/{}", self.search.web_active + 1, self.search.web_total)
                }
            } else {
                String::new()
            }
        } else if self.search.matcher.error().is_some() {
            s.search_invalid_regex.to_string()
        } else if !self.search.query.is_empty() {
            let total = self.search.match_positions.len();
            if total == 0 {
                s.search_no_matches.to_string()
            } else {
                format!("{}/{}", self.search.active_match + 1, total)
            }
        } else {
            String::new()
        };

        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_1()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .w(px(220.0))
                    .child(Input::new(&self.search.input).small()),
            )
            .child(
                Button::new("search-case")
                    .with_variant(active_toggle_variant(
                        self.search.options.case_sensitive,
                        cx,
                    ))
                    .compact()
                    .label("Aa")
                    .tooltip(s.tip_search_case)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.search.options.case_sensitive = !this.search.options.case_sensitive;
                        this.rebuild_search(cx);
                    })),
            )
            .child(
                Button::new("search-word")
                    .with_variant(active_toggle_variant(self.search.options.whole_word, cx))
                    .compact()
                    .label("Ab")
                    .tooltip(s.tip_search_whole_word)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.search.options.whole_word = !this.search.options.whole_word;
                        this.rebuild_search(cx);
                    })),
            )
            .child(
                Button::new("search-regex")
                    .with_variant(active_toggle_variant(self.search.options.use_regex, cx))
                    .compact()
                    .label(".*")
                    .tooltip(s.tip_search_regex)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.search.options.use_regex = !this.search.options.use_regex;
                        this.rebuild_search(cx);
                    })),
            )
            .when(!counter.is_empty(), |d| {
                d.child(div().px_1().text_xs().text_color(muted).child(counter))
            })
            .child(
                Button::new("search-prev")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(IconName::ChevronUp)
                    .tooltip(s.tip_search_prev)
                    .on_click(cx.listener(|this, _, _, cx| this.step_search_match(-1, cx))),
            )
            .child(
                Button::new("search-next")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(IconName::ChevronDown)
                    .tooltip(s.tip_search_next)
                    .on_click(cx.listener(|this, _, _, cx| this.step_search_match(1, cx))),
            )
            .child(
                Button::new("search-close")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(IconName::Close)
                    .tooltip(s.tip_close_search)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_search_bar(window, cx);
                    })),
            )
            .into_any_element()
    }

    fn render_goto_line_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();
        div()
            .flex()
            .flex_row()
            .items_center()
            .gap_2()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(cx.theme().muted_foreground)
                    .child(s.goto_line_label),
            )
            .child(
                div()
                    .w(px(140.0))
                    .child(Input::new(&self.goto_line.input).small()),
            )
            .child(
                Button::new("goto-close")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(IconName::Close)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_goto_line_bar(window, cx);
                    })),
            )
            .into_any_element()
    }

    /// Docked tool strip placed in normal flex flow between the header and workspace so OS child
    /// surfaces (`WebFrame` / `NativeSurface`) automatically shrink beneath it with zero occlusion.
    fn render_docked_tool_strip(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut bar = island_card(cx)
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .px_2()
            .py(px(5.0))
            .flex_shrink_0();

        if self.goto_line.show {
            bar = bar.child(self.render_goto_line_bar(cx));
        } else {
            bar = bar.child(div().flex_1());
        }

        if self.search.show {
            bar = bar.child(self.render_search_bar(cx));
        }

        bar.into_any_element()
    }

    fn build_render_callbacks(
        &self,
        surface_target: SurfaceTarget,
        cx: &mut Context<Self>,
    ) -> UiRenderCallbacks {
        let entity = cx.entity().clone();
        let e_disp = entity.clone();
        let e_cell = entity.clone();
        let e_res = entity.clone();
        let e_mw = entity.clone();
        let e_md = entity.clone();
        let e_mm = entity.clone();
        let e_mu = entity.clone();
        let e_pfz = entity.clone();
        let e_pfs = entity.clone();
        let e_pfd = entity.clone();
        let e_pfm = entity.clone();
        let e_pfu = entity.clone();
        let e_sld = entity.clone();
        let e_sel = entity.clone();
        let e_tbl = entity;

        UiRenderCallbacks {
            on_dispatch: Rc::new(move |target, window, cx| {
                e_disp.update(cx, |this, cx| {
                    if let Some(sf) = this.surface_mut_for(surface_target) {
                        sf.open_select_id = None;
                    }
                    this.dispatch_event(target, surface_target, window, cx);
                });
            }),
            on_open_url: Rc::new(|url, _window, _cx| {
                open_url_or_path(&url);
            }),
            on_select_cell: Rc::new(move |grid_id, r, c, _window, cx| {
                e_cell.update(cx, |this, cx| {
                    if let Some(sf) = this.surface_mut_for(surface_target) {
                        sf.grid_selections.insert(grid_id, (r, c));
                    }
                    cx.notify();
                });
            }),
            on_start_resize: Rc::new(
                move |pane_id, start_w, min_w, max_w, side, start_x, _, cx| {
                    e_res.update(cx, |this, cx| {
                        this.active_resize = Some(ActivePaneResize {
                            pane_id,
                            start_x,
                            start_width: start_w,
                            min_width: min_w,
                            max_width: max_w,
                            side,
                        });
                        cx.notify();
                    });
                },
            ),
            on_media_wheel: Rc::new(move |media_id, dir, pos, _window, cx| {
                e_mw.update(cx, |this, cx| {
                    let (w, h) = this.media_dims_for(surface_target, &media_id);
                    if let Some(sf) = this.surface_mut_for(surface_target) {
                        sf.media_stages
                            .entry(media_id)
                            .or_default()
                            .zoom_at(w, h, dir, Some(pos));
                    }
                    cx.notify();
                });
            }),
            on_media_down: Rc::new(move |media_id, pos, clicks, _window, cx| {
                e_md.update(cx, |this, cx| {
                    if let Some(sf) = this.surface_mut_for(surface_target) {
                        let st = sf.media_stages.entry(media_id).or_default();
                        if clicks >= 2 {
                            st.reset();
                        } else {
                            st.begin_drag(pos);
                        }
                    }
                    cx.notify();
                });
            }),
            on_media_move: Rc::new(move |media_id, pos, _window, cx| {
                e_mm.update(cx, |this, cx| {
                    if let Some(sf) = this.surface_mut_for(surface_target)
                        && sf
                            .media_stages
                            .get_mut(&media_id)
                            .is_some_and(|st| st.update_drag(pos))
                    {
                        cx.notify();
                    }
                });
            }),
            on_media_up: Rc::new(move |media_id, _window, cx| {
                e_mu.update(cx, |this, cx| {
                    if let Some(sf) = this.surface_mut_for(surface_target)
                        && sf
                            .media_stages
                            .get_mut(&media_id)
                            .is_some_and(|st| st.end_drag())
                    {
                        cx.notify();
                    }
                });
            }),
            on_page_flow_zoom: Rc::new(move |flow_id, dir, pos, _window, cx| {
                e_pfz.update(cx, |this, cx| {
                    this.adjust_page_flow_zoom(surface_target, &flow_id, dir, Some(pos), cx);
                });
            }),
            on_page_flow_scroll: Rc::new(move |_window, cx| {
                e_pfs.update(cx, |this, cx| {
                    this.last_scroll_activity = Some(std::time::Instant::now());
                    cx.notify();
                });
            }),
            on_page_flow_down: Rc::new(move |flow_id, pos, clicks, _window, cx| {
                e_pfd.update(cx, |this, cx| {
                    this.page_flow_mouse_down(surface_target, &flow_id, pos, clicks, cx);
                });
            }),
            on_page_flow_move: Rc::new(move |_flow_id, pos, _window, cx| {
                e_pfm.update(cx, |this, cx| {
                    this.update_active_page_flow_drag(pos, true, cx);
                });
            }),
            on_page_flow_up: Rc::new(move |_flow_id, _window, cx| {
                e_pfu.update(cx, |this, cx| {
                    this.end_all_page_flow_drags(cx);
                });
            }),
            on_slider_drag_start: Rc::new(move |drag_start, window, cx| {
                e_sld.update(cx, |this, cx| {
                    this.begin_slider_drag(surface_target, drag_start, window, cx);
                });
            }),
            on_select_open: Rc::new(move |select_id, selected, opts, target, window, cx| {
                e_sel.update(cx, |this, cx| {
                    this.handle_select_open(
                        surface_target,
                        select_id,
                        selected,
                        opts,
                        target,
                        window,
                        cx,
                    );
                });
            }),
            on_open_table_modal: Rc::new(move |headers, rows, alignments, _window, cx| {
                e_tbl.update(cx, |this, cx| {
                    this.open_table_modal(headers, rows, alignments, cx);
                });
            }),
        }
    }

    fn build_render_env<'a>(
        &'a self,
        surface: &'a ViewSurfaceState,
        callbacks: &'a UiRenderCallbacks,
        render_embedded: Option<RenderEmbeddedFn<'a>>,
        active_embedded_slot: Option<&'a str>,
        doc_order_start: u64,
    ) -> UiRenderEnv<'a> {
        UiRenderEnv {
            surface,
            pane_widths: &self.pane_widths,
            active_resize: self.active_resize.as_ref(),
            search: &self.search.matcher,
            active_match_index: self.active_search_target_index(),
            word_wrap: self.prefs.word_wrap,
            show_minimap: self.prefs.show_minimap,
            text_font_size: self.prefs.text_font_size,
            strings: self.locale.strings(),
            webview_supported: NativeWebViewHost::is_supported(),
            webview_error: self.webview.last_error(),
            webview_visible: self.webview.is_visible(),
            failed_surfaces: self.native_surface.failed_ids(),
            callbacks,
            render_embedded,
            active_embedded_slot,
            pending_hl_slices: RefCell::new(Vec::new()),
            doc_order_counter: Cell::new(doc_order_start),
            selection_cursor: Cell::new(0),
        }
    }

    #[allow(clippy::type_complexity)]
    fn render_node_in_surface(
        &self,
        node: &UiNode,
        surface_target: SurfaceTarget,
        cx: &mut Context<Self>,
    ) -> (
        AnyElement,
        Vec<(SurfaceTarget, Vec<(String, String, (usize, usize, usize))>)>,
    ) {
        let callbacks = self.build_render_callbacks(surface_target, cx);
        let child_depth = surface_target.child_depth();
        let has_child_slot = child_depth < self.embedded_stack.len();
        let child_callbacks = has_child_slot
            .then(|| self.build_render_callbacks(SurfaceTarget::Embedded(child_depth), cx));
        let child_pending_hl: RefCell<Vec<(String, String, (usize, usize, usize))>> =
            RefCell::new(Vec::new());
        let render_emb = |slot_id: &str,
                          target: &EmbeddedTarget,
                          title_override: Option<&str>,
                          app: &App| {
            if let Some(emb_cbs) = child_callbacks.as_ref() {
                let (maybe_sb, body) = render_embedded_slot_islands_at(
                    self,
                    child_depth,
                    emb_cbs,
                    &child_pending_hl,
                    slot_id,
                    target,
                    title_override,
                    app,
                );
                if let Some(sb_pane) = maybe_sb {
                    let start_resize = Rc::clone(&emb_cbs.on_start_resize);
                    render_island_workspace(
                        vec![
                            sb_pane,
                            IslandPane::center(format!("emb-{child_depth}-body-{slot_id}"), body),
                        ],
                        self.active_resize.as_ref().map(|r| r.pane_id.as_str()),
                        move |pid, w, min_w, max_w, side, sx, win, cx| {
                            start_resize(pid, w, min_w, max_w, side, sx, win, cx);
                        },
                        app,
                    )
                } else {
                    body
                }
            } else {
                div().into_any_element()
            }
        };

        let active_slot = self
            .embedded_stack
            .get(child_depth)
            .map(|e| e.slot_id.as_str());
        let doc_order_start = match surface_target {
            SurfaceTarget::Root => 0,
            SurfaceTarget::Embedded(d) => ((d + 1) as u64) * 50_000,
        };
        let env = self.build_render_env(
            self.surface_for(surface_target),
            &callbacks,
            has_child_slot.then_some(&render_emb),
            active_slot,
            doc_order_start,
        );

        let body_el = render_ui_node(node, &env, cx);
        let mut all_hl = Vec::new();
        let own_hl = env.pending_hl_slices.into_inner();
        if !own_hl.is_empty() {
            all_hl.push((surface_target, own_hl));
        }
        let sub_hl = child_pending_hl.into_inner();
        if !sub_hl.is_empty() {
            all_hl.push((SurfaceTarget::Embedded(child_depth), sub_hl));
        }
        (body_el, all_hl)
    }

    /// Clickable ancestor breadcrumb bar shown when nested depth exceeds visible wide columns
    /// (`avail_w < 920px` or `depth > 2`). Clicking any crumb closes deeper levels directly.
    fn render_nested_breadcrumb_bar(
        &self,
        up_to_level: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let fg = cx.theme().foreground;
        let hover_bg = cx.theme().secondary.opacity(0.65);

        let root_name = self
            .view
            .as_ref()
            .map(|v| v.title.clone())
            .or_else(|| {
                self.current_path()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "Root".to_string());

        let mut bar = island_panel_header(cx).gap(px(2.0)).overflow_hidden();

        for lvl in 0..=up_to_level {
            if lvl > 0 {
                bar = bar.child(
                    Icon::new(IconName::ChevronRight)
                        .size(px(11.0))
                        .text_color(muted.opacity(0.6))
                        .flex_shrink_0(),
                );
            }
            let label = if lvl == 0 {
                root_name.clone()
            } else {
                self.embedded_stack
                    .get(lvl - 1)
                    .map(|e| e.display_label())
                    .unwrap_or_else(|| "…".to_string())
            };
            let is_current = lvl == up_to_level;
            let mut crumb = div()
                .id(ElementId::Name(format!("nested-crumb-{lvl}").into()))
                .px(px(5.0))
                .py(px(1.5))
                .rounded_sm()
                .text_xs()
                .truncate()
                .max_w(px(130.0))
                .text_color(if is_current { fg } else { muted })
                .when(is_current, |d| d.font_weight(FontWeight::SEMIBOLD));
            if !is_current {
                crumb = crumb
                    .cursor_pointer()
                    .hover(move |st| st.bg(hover_bg))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_embedded_at(lvl, window, cx);
                    }));
            }
            bar = bar.child(crumb.child(label));
        }

        bar.into_any_element()
    }

    fn render_main_workspace(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();
        let muted = cx.theme().muted_foreground;

        if let Some(info) = &self.error_info {
            let info_clone = info.clone();
            let can_hex = info.can_fallback_hex;
            let has_issue_url = info.issue_url().is_some();
            let entity = cx.entity().clone();
            let e_copy = entity.clone();
            let e_issue = entity.clone();
            let e_hex = entity.clone();
            let e_retry = entity;

            let err_el = render_error_panel(
                ErrorPanelProps {
                    info: &info_clone,
                    scroll_handle: &self.error_scroll_handle,
                    strings: s,
                    on_copy_log: Box::new(move |_, cx| {
                        e_copy.update(cx, |this, cx| this.copy_error_log(cx));
                    }),
                    on_open_issue: has_issue_url.then(|| {
                        Box::new(move |_w: &mut Window, cx: &mut App| {
                            e_issue.update(cx, |this, cx| this.open_error_issue_page(cx));
                        }) as Box<dyn Fn(&mut Window, &mut App) + 'static>
                    }),
                    on_view_hex: can_hex.then(|| {
                        Box::new(move |window: &mut Window, cx: &mut App| {
                            e_hex.update(cx, |this, cx| this.open_current_as_hex(window, cx));
                        }) as Box<dyn Fn(&mut Window, &mut App) + 'static>
                    }),
                    on_retry: Box::new(move |window, cx| {
                        e_retry.update(cx, |this, cx| this.load_current(false, window, cx));
                    }),
                },
                cx,
            );
            return island_card(cx)
                .flex_1()
                .size_full()
                .min_h(px(0.0))
                .child(err_el)
                .into_any_element();
        }

        let Some(primary_view) = self.view.clone() else {
            let msg = if let Some((name, _, _)) = &self.loading_target {
                format!("{} {name}", s.loading_preview)
            } else {
                s.empty_prompt.to_string()
            };
            return island_card(cx)
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .child(div().text_sm().text_color(muted).child(msg))
                .into_any_element();
        };

        type HighlightReq = (String, String, (usize, usize, usize));
        let mut panes: Vec<IslandPane> = Vec::new();
        let mut pending_hl_batches: Vec<(SurfaceTarget, Vec<HighlightReq>)> = Vec::new();
        let stack_len = self.embedded_stack.len();

        let mut avail_w: f32 = window.viewport_size().width.into();
        if self.prefs.show_spotter {
            avail_w -= self.pane_width(PANE_INSPECTOR, 260.0) + 8.0;
        }

        let body_el = if stack_len == 0 {
            // 1. Optional standardized Left Sidebar contributed by the primary plugin
            if let Some(sb) = &primary_view.left_sidebar {
                let is_open = self.surface.sidebar_open.unwrap_or(sb.default_open);
                if is_open {
                    let callbacks = self.build_render_callbacks(SurfaceTarget::Root, cx);
                    let env = self.build_render_env(&self.surface, &callbacks, None, None, 10_000);
                    let sb_body = render_ui_node(&sb.body, &env, cx);
                    let mut sb_col = div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .size_full()
                        .min_h(px(0.0))
                        .overflow_hidden();
                    if let Some(title) = &sb.title {
                        sb_col = sb_col.child(
                            island_panel_header(cx).child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(muted)
                                    .truncate()
                                    .child(title.clone()),
                            ),
                        );
                    }
                    sb_col = sb_col.child(sb_body);
                    let width = self.pane_width(&sb.id, sb.default_width);
                    panes.push(IslandPane::left_sidebar(
                        sb.id.clone(),
                        width,
                        sb.min_width,
                        sb.max_width,
                        sb_col.into_any_element(),
                    ));
                }
            }

            // 2. Top-Level Island Flattening (`DESIGN.md`): elevate non-embedded Split left pane
            match &primary_view.body {
                UiNode::Split {
                    id,
                    left_width,
                    min_left_width,
                    max_left_width,
                    left,
                    right,
                } => match right.as_ref() {
                    UiNode::EmbeddedPreview { .. } => {
                        let (left_el, hls) =
                            self.render_node_in_surface(left, SurfaceTarget::Root, cx);
                        pending_hl_batches.extend(hls);
                        left_el
                    }
                    _ => {
                        let (left_el, hls1) =
                            self.render_node_in_surface(left, SurfaceTarget::Root, cx);
                        let (right_el, hls2) =
                            self.render_node_in_surface(right, SurfaceTarget::Root, cx);
                        pending_hl_batches.extend(hls1);
                        pending_hl_batches.extend(hls2);
                        let w = self.pane_width(id, *left_width);
                        panes.push(IslandPane::left_sidebar(
                            id.clone(),
                            w,
                            *min_left_width,
                            *max_left_width,
                            left_el,
                        ));
                        right_el
                    }
                },
                other => {
                    let (el, hls) = self.render_node_in_surface(other, SurfaceTarget::Root, cx);
                    pending_hl_batches.extend(hls);
                    el
                }
            }
        } else {
            // Recursive multi-level Islands layout (e.g. Folder | Archive | File).
            // Wide windows show up to 3 columns side-by-side; narrower windows or deeper stacks
            // show the deepest 2 columns paired with a clickable ancestor breadcrumb bar.
            let total_levels = stack_len + 1;
            let start_level = if avail_w >= 920.0 && total_levels <= 3 {
                0
            } else {
                stack_len - 1
            };

            if start_level == 0
                && let Some(sb) = &primary_view.left_sidebar
                && self.surface.sidebar_open.unwrap_or(sb.default_open)
            {
                let callbacks = self.build_render_callbacks(SurfaceTarget::Root, cx);
                let env = self.build_render_env(&self.surface, &callbacks, None, None, 10_000);
                let sb_body = render_ui_node(&sb.body, &env, cx);
                let mut sb_col = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .size_full()
                    .min_h(px(0.0))
                    .overflow_hidden();
                if let Some(title) = &sb.title {
                    sb_col = sb_col.child(
                        island_panel_header(cx).child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(muted)
                                .truncate()
                                .child(title.clone()),
                        ),
                    );
                }
                sb_col = sb_col.child(sb_body);
                let width = self.pane_width(&sb.id, sb.default_width);
                panes.push(IslandPane::left_sidebar(
                    sb.id.clone(),
                    width,
                    sb.min_width,
                    sb.max_width,
                    sb_col.into_any_element(),
                ));
            }

            for lvl in start_level..stack_len {
                let lvl_target = if lvl == 0 {
                    SurfaceTarget::Root
                } else {
                    SurfaceTarget::Embedded(lvl - 1)
                };
                let Some(lvl_view) = self.view_for(lvl_target).cloned() else {
                    continue;
                };
                let child_slot_id = self.embedded_stack[lvl].slot_id.clone();
                let (pane_id, default_w, min_w, max_w, pane_node) = match &lvl_view.body {
                    UiNode::Split {
                        id,
                        left_width,
                        min_left_width,
                        max_left_width,
                        left,
                        right,
                    } if matches!(
                        right.as_ref(),
                        UiNode::EmbeddedPreview { slot_id, .. } if *slot_id == child_slot_id
                    ) =>
                    {
                        let pid = if lvl == 0 {
                            id.clone()
                        } else {
                            format!("emb{lvl}-{id}")
                        };
                        (
                            pid,
                            *left_width,
                            *min_left_width,
                            *max_left_width,
                            left.as_ref(),
                        )
                    }
                    other => (format!("nested-pane-{lvl}"), 270.0, 200.0, 480.0, other),
                };

                let (pane_body, hls) = self.render_node_in_surface(pane_node, lvl_target, cx);
                pending_hl_batches.extend(hls);

                let mut pane_col = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .size_full()
                    .min_h(px(0.0))
                    .overflow_hidden();

                if lvl == start_level && start_level > 0 {
                    pane_col = pane_col.child(self.render_nested_breadcrumb_bar(lvl, cx));
                } else if lvl > 0 {
                    let depth = lvl - 1;
                    let title = self.embedded_stack[depth].display_label();
                    pane_col = pane_col.child(
                        island_panel_header(cx)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(muted)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                Button::new(ElementId::Name(
                                    format!("emb-pane-close-{depth}").into(),
                                ))
                                .with_variant(ButtonVariant::Ghost)
                                .compact()
                                .icon(IconName::Close)
                                .tooltip(s.tip_close_split)
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.close_embedded_at(depth, window, cx);
                                    },
                                )),
                            ),
                    );
                }

                pane_col = pane_col.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .size_full()
                        .min_h(px(0.0))
                        .overflow_hidden()
                        .child(pane_body),
                );

                let capped_default = if total_levels >= 3 && start_level == 0 {
                    default_w.min(280.0)
                } else {
                    default_w
                };
                let w = self.pane_width(&pane_id, capped_default);
                panes.push(IslandPane::left_sidebar(
                    pane_id,
                    w,
                    min_w,
                    max_w,
                    pane_col.into_any_element(),
                ));
            }

            // Deepest active leaf embedded preview
            let leaf_depth = stack_len - 1;
            let leaf_target = SurfaceTarget::Embedded(leaf_depth);
            let leaf_slot_id = self.embedded_stack[leaf_depth].slot_id.clone();
            let leaf_emb_target = self.embedded_stack[leaf_depth].target.clone();
            let leaf_title_override = self.embedded_stack[leaf_depth].title_override.clone();
            let leaf_cbs = self.build_render_callbacks(leaf_target, cx);
            let leaf_hl_cell = RefCell::new(Vec::new());
            let (maybe_leaf_sb, leaf_body) = render_embedded_slot_islands_at(
                self,
                leaf_depth,
                &leaf_cbs,
                &leaf_hl_cell,
                &leaf_slot_id,
                &leaf_emb_target,
                leaf_title_override.as_deref(),
                cx,
            );
            let leaf_hl = leaf_hl_cell.into_inner();
            if !leaf_hl.is_empty() {
                pending_hl_batches.push((leaf_target, leaf_hl));
            }
            if let Some(sb_pane) = maybe_leaf_sb {
                panes.push(sb_pane);
            }
            leaf_body
        };

        for (hl_target, slices) in pending_hl_batches {
            if !slices.is_empty() {
                self.request_viewport_highlights(hl_target, slices);
            }
        }

        let mut center_col = div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .size_full()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(body_el),
            );

        if let Some(status_bar) = self.render_status_bar(cx) {
            center_col = center_col.child(status_bar);
        }

        // Attach standardized context menu (universal host items + plugin context_menu items)
        let entity_ctx = cx.entity().clone();
        let active_target = self.active_target();
        let active_ctx_items = self
            .view_for(active_target)
            .map(|v| v.context_menu.clone())
            .unwrap_or_default();
        let has_grid_sel = !self.surface_for(active_target).grid_selections.is_empty();
        let has_vt = self
            .view_for(active_target)
            .is_some_and(|v| v.body.find_virtual_text().is_some());
        let active_path = self.active_display_path();

        let center_with_menu = center_col.context_menu(move |mut menu, window, cx| {
            let s = entity_ctx.read(cx).locale.strings();
            let has_sel = TextSelection::has_selection(window, cx);

            if has_sel {
                let e = entity_ctx.clone();
                menu = menu.item(PopupMenuItem::new(s.ctx_copy_selection).on_click(
                    move |_, window, cx| {
                        e.update(cx, |this, cx| {
                            this.copy_selected_text(window, cx);
                        });
                    },
                ));
            }
            if has_vt {
                let e = entity_ctx.clone();
                menu = menu.item(PopupMenuItem::new(s.ctx_select_all).on_click(
                    move |_, window, cx| {
                        e.update(cx, |this, cx| {
                            this.on_select_all_text(&SelectAllText, window, cx);
                        });
                    },
                ));
            }
            {
                let e = entity_ctx.clone();
                menu = menu.item(PopupMenuItem::new(s.ctx_copy_all).on_click(
                    move |_, window, cx| {
                        e.update(cx, |this, cx| this.copy_current(Some(window), cx));
                    },
                ));
            }
            if has_grid_sel {
                let e1 = entity_ctx.clone();
                let e2 = entity_ctx.clone();
                let e3 = entity_ctx.clone();
                menu = menu
                    .separator()
                    .item(
                        PopupMenuItem::new(s.ctx_copy_cell).on_click(move |_, _, cx| {
                            e1.update(cx, |this, cx| {
                                this.copy_grid_selection(GridCopyMode::Cell, cx);
                            });
                        }),
                    )
                    .item(
                        PopupMenuItem::new(s.ctx_copy_row).on_click(move |_, _, cx| {
                            e2.update(cx, |this, cx| {
                                this.copy_grid_selection(GridCopyMode::Row, cx);
                            });
                        }),
                    )
                    .item(
                        PopupMenuItem::new(s.ctx_copy_table).on_click(move |_, _, cx| {
                            e3.update(cx, |this, cx| {
                                this.copy_grid_selection(GridCopyMode::All, cx);
                            });
                        }),
                    );
            }

            if !active_ctx_items.is_empty() {
                menu = menu.separator();
                for item in &active_ctx_items {
                    match item {
                        ContextMenuItem::Separator => {
                            menu = menu.separator();
                        }
                        ContextMenuItem::Action { label, action, .. } => {
                            let target = action.clone();
                            let e = entity_ctx.clone();
                            menu = menu.item(PopupMenuItem::new(label.clone()).on_click(
                                move |_, window, cx| {
                                    e.update(cx, |this, cx| {
                                        this.dispatch_event(
                                            target.clone(),
                                            active_target,
                                            window,
                                            cx,
                                        );
                                    });
                                },
                            ));
                        }
                    }
                }
            }

            if let Some(path) = active_path.clone() {
                let p1 = path.clone();
                let p2 = path.clone();
                let p3 = path;
                let e1 = entity_ctx.clone();
                let e2 = entity_ctx.clone();
                menu = menu
                    .separator()
                    .item(
                        PopupMenuItem::new(s.ctx_copy_path).on_click(move |_, _, cx| {
                            e1.update(cx, |this, cx| this.copy_path_to_clipboard(&p1, cx));
                        }),
                    )
                    .item(
                        PopupMenuItem::new(s.ctx_open_default).on_click(move |_, window, cx| {
                            let _ = native_platform().open_with_default(&p2);
                            e2.update(cx, |this, cx| {
                                if !this.prefs.pinned {
                                    this.dismiss_or_hide(window, cx);
                                }
                            });
                        }),
                    )
                    .item(
                        PopupMenuItem::new(s.ctx_reveal_folder).on_click(move |_, _, _| {
                            reveal_in_folder(&p3);
                        }),
                    );
            }
            menu
        });

        panes.push(IslandPane::center(
            "center",
            center_with_menu.into_any_element(),
        ));

        // 3. Optional standardized Right Inspector sidebar
        if self.prefs.show_spotter {
            let insp_w = self.pane_width(PANE_INSPECTOR, 260.0);
            panes.push(IslandPane::right_sidebar(
                PANE_INSPECTOR,
                insp_w,
                210.0,
                420.0,
                self.render_inspector(cx),
            ));
        }

        let entity_res = cx.entity().clone();
        render_island_workspace(
            panes,
            self.active_resize.as_ref().map(|r| r.pane_id.as_str()),
            move |pane_id, start_w, min_w, max_w, side, start_x, _, cx| {
                entity_res.update(cx, |this, cx| {
                    this.active_resize = Some(ActivePaneResize {
                        pane_id,
                        start_x,
                        start_width: start_w,
                        min_width: min_w,
                        max_width: max_w,
                        side,
                    });
                    cx.notify();
                });
            },
            cx,
        )
    }
}

#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn render_embedded_slot_islands_at(
    viewer: &GlimpseViewer,
    depth: usize,
    callbacks: &UiRenderCallbacks,
    pending_hl_out: &RefCell<Vec<(String, String, (usize, usize, usize))>>,
    slot_id: &str,
    _target: &EmbeddedTarget,
    title_override: Option<&str>,
    cx: &App,
) -> (Option<IslandPane>, AnyElement) {
    let s = viewer.locale.strings();
    let muted = cx.theme().muted_foreground;

    let Some(emb) = viewer.embedded_stack.get(depth) else {
        return (
            None,
            div()
                .flex()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child(s.loading_preview)
                .into_any_element(),
        );
    };

    if emb.slot_id != slot_id || emb.loading {
        let name = title_override.unwrap_or("…");
        return (
            None,
            div()
                .flex()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child(format!("{} {name}", s.loading_preview))
                .into_any_element(),
        );
    }

    if let Some(err) = &emb.error {
        let is_sys = err.source.is_system_blocked();
        let err_color = Hsla::from(rgb(if is_sys {
            if viewer.dark_mode { 0xFBBF24 } else { 0xD97706 }
        } else if viewer.dark_mode {
            0xF87171
        } else {
            0xDC2626
        }));
        return (
            None,
            div()
                .flex()
                .flex_col()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .p_6()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(err_color)
                        .child(if is_sys {
                            s.error_system_blocked_title
                        } else {
                            s.unable_to_preview
                        }),
                )
                .child(
                    div()
                        .max_w(px(460.0))
                        .text_xs()
                        .text_color(muted)
                        .child(err.summary.clone()),
                )
                .into_any_element(),
        );
    }

    let Some(child_view) = emb.view.as_ref() else {
        return (None, div().into_any_element());
    };

    let doc_start = ((depth + 1) as u64) * 50_000;
    let env = viewer.build_render_env(&emb.surface, callbacks, None, None, doc_start);

    // If this leaf container declared a `Split` with an inactive `EmbeddedPreview` right pane,
    // render its `left` listing full-width cleanly instead of an empty half-pane.
    let render_root = match &child_view.body {
        UiNode::Split { left, right, .. }
            if matches!(right.as_ref(), UiNode::EmbeddedPreview { .. }) =>
        {
            left.as_ref()
        }
        other => other,
    };

    let body_el = render_ui_node(render_root, &env, cx);
    let hl = env.pending_hl_slices.into_inner();
    if !hl.is_empty() {
        pending_hl_out.borrow_mut().extend(hl);
    }

    // Elevate any standardized `left_sidebar` contributed by the embedded plugin (e.g. Markdown
    // TOC or PDF thumbnails) into its own independent floating IslandPane!
    let sb_pane = if let Some(sb) = &child_view.left_sidebar
        && emb.surface.sidebar_open.unwrap_or(sb.default_open)
    {
        let sb_env =
            viewer.build_render_env(&emb.surface, callbacks, None, None, doc_start + 10_000);
        let sb_body = render_ui_node(&sb.body, &sb_env, cx);
        let mut sb_col = div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_h(px(0.0))
            .overflow_hidden();
        if let Some(title) = &sb.title {
            sb_col = sb_col.child(
                island_panel_header(cx).child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(muted)
                        .truncate()
                        .child(title.clone()),
                ),
            );
        }
        sb_col = sb_col.child(sb_body);

        let pane_id = format!("emb{depth}-{}", sb.id);
        let default_w = sb.default_width.min(210.0).max(sb.min_width);
        let width = viewer.pane_width(&pane_id, default_w);
        Some(IslandPane::left_sidebar(
            pane_id,
            width,
            sb.min_width,
            sb.max_width,
            sb_col.into_any_element(),
        ))
    } else {
        None
    };

    (sb_pane, body_el)
}

impl Render for GlimpseViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(paint_err) = crate::crash_guard::take_pending_ui_error() {
            self.error_info = Some(paint_err);
            self.error_scroll_handle.set_offset(point(px(0.0), px(0.0)));
        }

        // Hidden standby frame: render spotless empty transparent surface and finalize hide right
        // after present so DWM holds zero stale pixels and zero idle resources.
        if !self.visible {
            if let Some(hide_gen) = self.pending_hide_gen.take() {
                let raw_hwnd = self.raw_hwnd;
                let entity = cx.entity().clone();
                window.on_next_frame(move |_, cx| {
                    let still_same =
                        entity.read(cx).reveal_generation == hide_gen && !entity.read(cx).visible;
                    if still_same {
                        native_platform().hide_overlay(raw_hwnd);
                        native_platform().trim_working_set();
                    }
                });
            }
            return div().size_full().into_any_element();
        }

        // Prepare pure-Rust SVGs & transformed raster images at exact zoom × DPI, and sync page flows.
        self.ensure_media_surfaces_prepared(window, cx);
        self.sync_page_flows(window);

        // Zero-flash post-present reveal on Windows (alpha=0 -> Frame 1 presented -> alpha=255).
        if let Some(reveal_gen) = self.pending_reveal_gen.take() {
            let raw_hwnd = self.raw_hwnd;
            let entity = cx.entity().clone();
            window.on_next_frame(move |_, cx| {
                let still_same =
                    entity.read(cx).reveal_generation == reveal_gen && entity.read(cx).visible;
                if still_same {
                    native_platform().reveal_overlay_opaque(raw_hwnd);
                }
            });
        }

        let header = self.render_header(window, cx);
        let docked_tools =
            (self.search.show || self.goto_line.show).then(|| self.render_docked_tool_strip(cx));
        let workspace = match crate::crash_guard::run_error_boundary(
            "glimpse-viewer::render",
            self.active_display_path().as_deref(),
            || self.render_main_workspace(window, cx),
        ) {
            Ok(el) => el,
            Err(err) => {
                self.error_info = Some(*err);
                self.render_main_workspace(window, cx)
            }
        };

        let mut root = div()
            .id("glimpse-viewer-root")
            .key_context("GlimpseViewer")
            .track_focus(&self.focus_handle)
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .p_2()
            .gap_2()
            .bg(island_canvas_bg(cx))
            .on_action(cx.listener(Self::on_input_escape))
            .on_action(cx.listener(Self::on_dismiss))
            .on_action(cx.listener(Self::on_space_dismiss))
            .on_action(cx.listener(Self::on_open_current))
            .on_action(cx.listener(Self::on_prev_file))
            .on_action(cx.listener(Self::on_next_file))
            .on_action(cx.listener(Self::on_toggle_search))
            .on_action(cx.listener(Self::on_goto_line))
            .on_action(cx.listener(Self::on_copy_current))
            .on_action(cx.listener(Self::on_select_all_text))
            .on_action(cx.listener(Self::on_toggle_spotter))
            .on_action(cx.listener(Self::on_toggle_pin))
            .on_action(cx.listener(Self::on_toggle_topmost))
            .on_action(cx.listener(Self::on_toggle_fullscreen))
            .on_action(cx.listener(Self::on_toggle_word_wrap))
            .on_action(cx.listener(Self::on_zoom_in))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_reset))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    let mut closed = this.surface.open_select_id.take().is_some();
                    for emb in &mut this.embedded_stack {
                        closed |= emb.surface.open_select_id.take().is_some();
                    }
                    if closed {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                let left_pressed = ev.pressed_button == Some(MouseButton::Left);
                if let Some(resize) = &this.active_resize {
                    if left_pressed {
                        let next_w = resize.compute_width(ev.position.x.into());
                        this.pane_widths.insert(resize.pane_id.clone(), next_w);
                        cx.notify();
                    } else {
                        this.active_resize = None;
                        cx.notify();
                    }
                }
                this.update_active_slider_drag(ev.position, left_pressed, window, cx);
                this.update_active_page_flow_drag(ev.position, left_pressed, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                    let changed = this.active_resize.take().is_some();
                    this.finish_active_slider_drag(Some(ev.position), window, cx);
                    if changed {
                        cx.notify();
                    }
                    this.end_all_page_flow_drags(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                    let changed = this.active_resize.take().is_some();
                    this.finish_active_slider_drag(Some(ev.position), window, cx);
                    if changed {
                        cx.notify();
                    }
                    this.end_all_page_flow_drags(cx);
                }),
            )
            .child(header);

        if let Some(tools) = docked_tools {
            root = root.child(tools);
        }

        root = root.child(workspace);

        let has_native_child =
            self.webview.is_visible() || self.native_surface.has_visible_child_view();

        if let Some(notice) = &self.status_notice {
            let notice_str = notice.clone();
            let pill = div()
                .id("glimpse-status-toast")
                .px_3()
                .py_1()
                .rounded_full()
                .bg(cx.theme().foreground.opacity(0.88))
                .text_xs()
                .text_color(cx.theme().background)
                .shadow_md()
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.status_notice = None;
                    cx.notify();
                }))
                .child(notice_str);

            if has_native_child {
                // Dock outside OS child-window z-order so WebView2 / WKWebView / mpv never hides it.
                root = root.child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .flex_shrink_0()
                        .child(pill),
                );
            } else {
                root = root.child(pill.absolute().bottom(px(18.0)).right(px(18.0)));
            }
        }

        if let Some(lb) = &self.surface.lightbox {
            let img = Arc::clone(&lb.image);
            let caption = lb.caption.clone();
            let width = lb.width;
            let height = lb.height;
            let stage = lb.stage.clone();
            let e_w = cx.entity().clone();
            let e_d = cx.entity().clone();
            let e_m = cx.entity().clone();
            let e_u = cx.entity().clone();
            let e_c = cx.entity().clone();
            let lb_el = render_lightbox_overlay(
                &img,
                &caption,
                width,
                height,
                &stage,
                MediaStageCallbacks {
                    on_wheel_zoom: Box::new(move |dir, pos, _, cx| {
                        e_w.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox {
                                lb.stage.zoom_at(lb.width, lb.height, dir, Some(pos));
                                cx.notify();
                            }
                        });
                    }),
                    on_mouse_down: Box::new(move |pos, clicks, _, cx| {
                        e_d.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox {
                                if clicks >= 2 {
                                    lb.stage.reset();
                                } else {
                                    lb.stage.begin_drag(pos);
                                }
                                cx.notify();
                            }
                        });
                    }),
                    on_mouse_move: Box::new(move |pos, _, cx| {
                        e_m.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox
                                && lb.stage.update_drag(pos)
                            {
                                cx.notify();
                            }
                        });
                    }),
                    on_mouse_up: Box::new(move |_, cx| {
                        e_u.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox
                                && lb.stage.end_drag()
                            {
                                cx.notify();
                            }
                        });
                    }),
                },
                Box::new(move |_, cx| {
                    e_c.update(cx, |this, cx| {
                        this.surface.lightbox = None;
                        cx.notify();
                    });
                }),
                self.locale.strings(),
                cx,
            );
            root = root.child(lb_el);
        }

        if let Some(modal) = &self.surface.table_modal {
            let open_url: crate::ui_runtime::rich_text::OpenUrlFn = Rc::new(|url, _, _| {
                open_url_or_path(&url);
            });
            let e_close = cx.entity().clone();
            let modal_el = render_table_modal_overlay(
                &modal.headers,
                &modal.rows,
                &modal.alignments,
                &modal.h_scroll,
                &modal.v_scroll,
                &self.search.matcher,
                self.locale.strings(),
                &open_url,
                move |_, cx| {
                    e_close.update(cx, |this, cx| {
                        this.surface.table_modal = None;
                        cx.notify();
                    });
                },
                cx,
            );
            root = root.child(modal_el);
        }

        root.into_any_element()
    }
}
