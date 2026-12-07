use std::rc::Rc;

use glimpse_core::{EventTarget, HeaderItem, HostEffect, HotkeySlot, format_bytes};
use glimpse_platform::{NativeMenuItem, PlatformBridge, native_platform};
use gpui_kit::{
    assets::IconName as LucideIcon,
    base::Disableable as _,
    component::{
        ActiveTheme, Icon, IconName,
        button::{Button, ButtonVariant, ButtonVariants},
    },
    *,
};

use crate::{
    ToggleSearch,
    header_layout::{
        HeaderLayoutPlan, HostHeaderAction, OverflowAction, OverflowMenuEntry,
        compute_header_layout, push_clean_separator,
    },
    islands::island_card,
    state::{GlimpseViewer, SurfaceTarget},
    ui_runtime::{
        active_accent_colors, active_toggle_variant,
        controls::{
            SelectProps, render_select, resolve_bound_bool, resolve_bound_icon,
            resolve_bound_options, resolve_bound_string,
        },
        islands_primary_variant, map_icon, map_tone,
    },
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

    pub(super) fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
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
                    SelectProps {
                        id: &select_key,
                        icon: *icon,
                        selected: &live_selected,
                        options: live_opts,
                        placeholder: placeholder.as_deref(),
                        width: None,
                        disabled: false,
                        is_open,
                        on_change: on_change.clone(),
                    },
                    Rc::new(move |req, window, cx| {
                        entity_open.update(cx, |this, cx| {
                            this.handle_select_open(surface_target, req, window, cx);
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
}
