use glimpse_core::{EventTarget, StatusAlign, StatusItem, UiTone};
use gpui_kit::{
    component::{ActiveTheme, Icon},
    *,
};

use crate::{
    state::{GlimpseViewer, SurfaceTarget},
    ui_runtime::{active_accent_colors, map_icon, map_tone, virtual_text::DEFAULT_TEXT_FONT_SIZE},
};

impl GlimpseViewer {
    /// Standardized Bottom Status Bar aggregating plugin + contributor `StatusItem`s plus live
    /// generic surface metrics (busy/active contributor pills, VirtualText line count, search, zoom).
    pub(super) fn render_status_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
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
}
