use glimpse_core::{ErrorSource, IssueTarget, PreviewErrorInfo, Strings, format_bytes};
use gpui_kit::{
    base::Scrollbar,
    component::{
        ActiveTheme, Icon, IconName,
        button::{Button, ButtonVariant, ButtonVariants},
    },
    prelude::FluentBuilder as _,
    *,
};

type ActionCb = Box<dyn Fn(&mut Window, &mut App) + 'static>;

pub struct ErrorPanelProps<'a> {
    pub info: &'a PreviewErrorInfo,
    pub scroll_handle: &'a ScrollHandle,
    pub strings: &'a Strings,
    pub on_copy_log: ActionCb,
    pub on_open_issue: Option<ActionCb>,
    pub on_view_hex: Option<ActionCb>,
    pub on_retry: ActionCb,
}

/// Renders an in-window Error Diagnostic Panel whenever a plugin fails/crashes or a UI paint
/// error boundary catches an unexpected panic, routing issue links uniformly via `manifest.repository`.
pub fn render_error_panel(props: ErrorPanelProps<'_>, cx: &App) -> AnyElement {
    let ErrorPanelProps {
        info,
        scroll_handle,
        strings,
        on_copy_log,
        on_open_issue,
        on_view_hex,
        on_retry,
    } = props;

    let is_dark = cx.theme().background.l < 0.5;
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border;
    let danger = Hsla::from(rgb(if is_dark { 0xF87171 } else { 0xDC2626 }));
    let danger_soft = danger.opacity(0.14);
    let warn_amber = Hsla::from(rgb(if is_dark { 0xFBBF24 } else { 0xD97706 }));

    let is_system_blocked = info.source.is_system_blocked();
    let (source_badge, badge_color, guidance, issue_btn_label) = match info.issue_target() {
        IssueTarget::CoreRepo { .. } => {
            let component = match &info.source {
                ErrorSource::Core { component } => component.as_str(),
                _ => "core",
            };
            (
                format!("{} · {component}", strings.error_source_core),
                danger,
                strings.error_guide_core.to_string(),
                Some(strings.error_btn_issue_core.to_string()),
            )
        }
        IssueTarget::PluginRepo {
            plugin_id,
            plugin_name,
            ..
        } => (
            format!(
                "{} · {plugin_name} ({plugin_id})",
                strings.error_source_third_party_plugin
            ),
            warn_amber,
            strings.error_guide_third_party.to_string(),
            Some(strings.error_btn_issue_plugin.to_string()),
        ),
        IssueTarget::PluginNoRepo {
            plugin_id,
            plugin_name,
        } => (
            format!(
                "{} · {plugin_name} ({plugin_id})",
                strings.error_source_third_party_plugin
            ),
            warn_amber,
            strings.error_guide_third_party_no_repo.to_string(),
            None,
        ),
        IssueTarget::SystemBlocked { reason } => {
            use glimpse_core::SystemBlockReason;
            let (badge, guide) = match reason {
                SystemBlockReason::AntivirusBlocked => (
                    strings.error_source_system_antivirus,
                    strings.error_guide_antivirus,
                ),
                SystemBlockReason::PermissionDenied => (
                    strings.error_source_system_permission,
                    strings.error_guide_permission,
                ),
                SystemBlockReason::FileLocked => (
                    strings.error_source_system_locked,
                    strings.error_guide_locked,
                ),
                SystemBlockReason::NotFound => (
                    strings.error_source_system_not_found,
                    strings.error_guide_not_found,
                ),
            };
            (badge.to_string(), warn_amber, guide.to_string(), None)
        }
    };

    let icon_color = if is_system_blocked {
        warn_amber
    } else {
        danger
    };
    let icon_bg = icon_color.opacity(0.14);
    let _ = danger_soft;

    let heading = if info.recovered_from_crash {
        strings.error_recovered_title
    } else if is_system_blocked {
        strings.error_system_blocked_title
    } else {
        strings.unable_to_preview
    };

    let file_meta = info.file_name.as_ref().map(|name| {
        let size_text = info
            .file_size
            .map(|sz| format!(" · {}", format_bytes(sz)))
            .unwrap_or_default();
        format!("{name}{size_text}")
    });

    let mut action_row = div().flex().flex_row().flex_wrap().items_center().gap_2();

    if is_system_blocked {
        action_row = action_row
            .child(
                Button::new("err-retry")
                    .with_variant(ButtonVariant::Primary)
                    .compact()
                    .label(strings.error_btn_retry)
                    .on_click(move |_, window, cx| on_retry(window, cx)),
            )
            .child(
                Button::new("err-copy-log")
                    .with_variant(ButtonVariant::Secondary)
                    .compact()
                    .icon(IconName::Copy)
                    .label(strings.error_btn_copy_log)
                    .on_click(move |_, window, cx| on_copy_log(window, cx)),
            );
    } else {
        action_row = action_row.child(
            Button::new("err-copy-log")
                .with_variant(ButtonVariant::Primary)
                .compact()
                .icon(IconName::Copy)
                .label(strings.error_btn_copy_log)
                .on_click(move |_, window, cx| on_copy_log(window, cx)),
        );

        if let (Some(label), Some(open_issue)) = (issue_btn_label, on_open_issue) {
            action_row = action_row.child(
                Button::new("err-open-issue")
                    .with_variant(ButtonVariant::Secondary)
                    .compact()
                    .icon(IconName::ExternalLink)
                    .label(label)
                    .on_click(move |_, window, cx| open_issue(window, cx)),
            );
        }

        if let Some(view_hex) = on_view_hex {
            action_row = action_row.child(
                Button::new("err-view-hex")
                    .with_variant(ButtonVariant::Secondary)
                    .compact()
                    .icon(IconName::FileText)
                    .label(strings.error_btn_view_hex)
                    .on_click(move |_, window, cx| view_hex(window, cx)),
            );
        }

        action_row = action_row.child(
            Button::new("err-retry")
                .with_variant(ButtonVariant::Ghost)
                .compact()
                .label(strings.error_btn_retry)
                .on_click(move |_, window, cx| on_retry(window, cx)),
        );
    }

    let log_text = info.display_log_text();
    let log_box = div()
        .relative()
        .flex_1()
        .min_h(px(120.0))
        .max_h(px(280.0))
        .w_full()
        .rounded_lg()
        .bg(cx.theme().secondary.opacity(0.65))
        .border_1()
        .border_color(border.opacity(0.75))
        .overflow_hidden()
        .child(
            div()
                .id("error-panel-log-scroll")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(scroll_handle)
                .p_3()
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .text_color(fg.opacity(0.88))
                .child(log_text),
        )
        .child(Scrollbar::vertical(scroll_handle));

    let mut card = div()
        .flex()
        .flex_col()
        .gap_3()
        .w_full()
        .max_w(px(680.0))
        .p_5()
        .rounded(px(14.0))
        .bg(cx.theme().background)
        .border_1()
        .border_color(border.opacity(0.85))
        .shadow_sm()
        .child(
            div()
                .flex()
                .flex_row()
                .items_start()
                .gap_3()
                .child(
                    div()
                        .size(px(36.0))
                        .rounded_lg()
                        .bg(icon_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .size(px(18.0))
                                .text_color(icon_color),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            div()
                                .flex()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .text_base()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(fg)
                                        .child(heading),
                                )
                                .child(
                                    div()
                                        .px_2()
                                        .py(px(1.5))
                                        .rounded_full()
                                        .bg(badge_color.opacity(0.14))
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(badge_color)
                                        .child(source_badge),
                                ),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(fg.opacity(0.88))
                                .child(info.summary.clone()),
                        )
                        .when_some(file_meta, |d, meta| {
                            d.child(div().text_xs().text_color(muted).child(meta))
                        }),
                ),
        )
        .child(
            div()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(cx.theme().secondary.opacity(0.45))
                .text_xs()
                .text_color(muted)
                .child(guidance),
        )
        .child(action_row)
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(muted)
                        .child(strings.error_log_label),
                )
                .child(log_box),
        );

    card = card.on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

    div()
        .flex()
        .flex_1()
        .size_full()
        .items_center()
        .justify_center()
        .p_6()
        .child(card)
        .into_any_element()
}
