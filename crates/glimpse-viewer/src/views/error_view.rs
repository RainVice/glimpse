use glimpse_core::{ErrorSource, IssueTarget, PreviewErrorInfo, Strings, format_bytes};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
        scroll::Scrollbar,
    },
    *,
};

/// Click handler callback type for actions on the Error Diagnostic Panel.
pub type ErrorActionHandler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Callbacks wired from [`crate::state::GlimpseViewer`] into the Error Diagnostic Panel.
pub struct ErrorPanelCallbacks {
    pub on_copy_log: ErrorActionHandler,
    pub on_open_issue: Option<ErrorActionHandler>,
    pub on_view_hex: Option<ErrorActionHandler>,
    pub on_retry: Option<ErrorActionHandler>,
}

/// Renders the structured Error Diagnostic Panel inside the center preview island,
/// displaying source attribution (Glimpse Core vs Official Plugin vs Third-Party Plugin),
/// scrollable diagnostic logs, one-click log copy, repository-routed issue creation,
/// and an optional "View Raw File as Hex" fallback action.
pub fn render_error_panel(
    err: &PreviewErrorInfo,
    scroll_handle: &ScrollHandle,
    s: &'static Strings,
    callbacks: ErrorPanelCallbacks,
    cx: &App,
) -> AnyElement {
    let is_dark = cx.theme().is_dark();
    let border = cx.theme().border.opacity(0.65);
    let muted = cx.theme().muted_foreground;
    let issue_target = err.issue_target();

    // Semantic palette per error origin:
    // - Glimpse Core: crisp crimson/rose
    // - Official Plugin: warm amber
    // - Third-Party Plugin: violet
    let (badge_label, badge_sub, accent_fg, accent_bg, accent_border) = match &err.source {
        ErrorSource::Core { component } => (
            s.error_source_core,
            component.clone(),
            if is_dark {
                Hsla::from(rgb(0xFCA5A5))
            } else {
                Hsla::from(rgb(0xB91C1C))
            },
            Hsla::from(rgb(0xEF4444)).opacity(if is_dark { 0.16 } else { 0.10 }),
            Hsla::from(rgb(0xEF4444)).opacity(if is_dark { 0.38 } else { 0.28 }),
        ),
        ErrorSource::Plugin {
            id, name, version, ..
        } if err.source.is_official_plugin() => (
            s.error_source_official_plugin,
            format!("{name} ({id} v{version})"),
            if is_dark {
                Hsla::from(rgb(0xFCD34D))
            } else {
                Hsla::from(rgb(0xB45309))
            },
            Hsla::from(rgb(0xF59E0B)).opacity(if is_dark { 0.16 } else { 0.11 }),
            Hsla::from(rgb(0xF59E0B)).opacity(if is_dark { 0.40 } else { 0.30 }),
        ),
        ErrorSource::Plugin {
            id, name, version, ..
        } => (
            s.error_source_third_party_plugin,
            format!("{name} ({id} v{version})"),
            if is_dark {
                Hsla::from(rgb(0xC4B5FD))
            } else {
                Hsla::from(rgb(0x6D28D9))
            },
            Hsla::from(rgb(0x8B5CF6)).opacity(if is_dark { 0.18 } else { 0.10 }),
            Hsla::from(rgb(0x8B5CF6)).opacity(if is_dark { 0.40 } else { 0.28 }),
        ),
    };

    let (guide_text, issue_btn_label, repo_hint) = match &issue_target {
        IssueTarget::CoreRepo { url } => (s.error_guide_core, s.error_btn_issue_core, Some(url)),
        IssueTarget::OfficialPluginRepo { url, .. } => (
            s.error_guide_official_plugin,
            s.error_btn_issue_plugin,
            Some(url),
        ),
        IssueTarget::ThirdPartyRepo { url, .. } => (
            s.error_guide_third_party,
            s.error_btn_issue_plugin,
            Some(url),
        ),
        IssueTarget::ThirdPartyNoRepo { .. } => (
            s.error_guide_third_party_no_repo,
            s.error_btn_issue_plugin,
            None,
        ),
    };

    let heading = if err.recovered_from_crash {
        s.error_recovered_title
    } else {
        s.unable_to_preview
    };

    // Header row: status icon + heading + source badge pill
    let header_row = div()
        .flex()
        .flex_row()
        .items_start()
        .justify_between()
        .gap_3()
        .w_full()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_3()
                .min_w(px(0.0))
                .flex_1()
                .child(
                    div()
                        .w(px(36.0))
                        .h(px(36.0))
                        .rounded_lg()
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .bg(accent_bg)
                        .border_1()
                        .border_color(accent_border)
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .w(px(18.0))
                                .h(px(18.0))
                                .text_color(accent_fg),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .min_w(px(0.0))
                        .child(
                            div()
                                .text_base()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(cx.theme().foreground)
                                .child(heading),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(format!("{badge_label} · {badge_sub}")),
                        ),
                ),
        )
        .child(
            div()
                .px(px(8.0))
                .py(px(3.0))
                .rounded_md()
                .flex_shrink_0()
                .bg(accent_bg)
                .border_1()
                .border_color(accent_border)
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .text_color(accent_fg)
                .child(badge_label),
        );

    // Summary & issue routing guidance block
    let mut summary_block = div()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .w_full()
        .p(px(12.0))
        .rounded_lg()
        .bg(cx.theme().secondary.opacity(0.45))
        .border_1()
        .border_color(border)
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .text_color(cx.theme().foreground)
                .child(err.summary.clone()),
        )
        .child(div().text_xs().text_color(muted).child(guide_text));

    if let Some(repo_url) = repo_hint {
        summary_block = summary_block.child(
            div()
                .text_xs()
                .font_family(cx.theme().mono_font_family.clone())
                .text_color(accent_fg)
                .child(repo_url.clone()),
        );
    }

    // Metadata strip for the diagnostic log box
    let mut meta_parts = vec![format!("v{} ({}/{})", err.app_version, err.os, err.arch)];
    if let Some(name) = &err.file_name {
        let label = match err.file_size {
            Some(sz) => format!("{name} · {}", format_bytes(sz)),
            None => name.clone(),
        };
        meta_parts.insert(0, label);
    }
    let meta_summary = meta_parts.join("  |  ");

    // Scrollable monospace diagnostic log viewport
    let log_text = err.display_log_text();
    let log_box = div()
        .flex()
        .flex_col()
        .w_full()
        .flex_1()
        .min_h(px(120.0))
        .max_h(px(280.0))
        .rounded_lg()
        .border_1()
        .border_color(border)
        .bg(cx
            .theme()
            .background
            .opacity(if is_dark { 0.72 } else { 0.85 }))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py(px(6.0))
                .border_b_1()
                .border_color(border.opacity(0.75))
                .bg(cx.theme().secondary.opacity(0.45))
                .flex_shrink_0()
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(muted)
                        .child(s.error_log_label),
                )
                .child(
                    div()
                        .text_xs()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_color(muted)
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(meta_summary),
                ),
        )
        .child(
            div()
                .relative()
                .flex()
                .flex_1()
                .w_full()
                .min_h(px(0.0))
                .overflow_hidden()
                .child(
                    div()
                        .id("error-diagnostic-log-scroll")
                        .flex()
                        .flex_col()
                        .flex_1()
                        .w_full()
                        .h_full()
                        .min_h(px(0.0))
                        .p_3()
                        .overflow_y_scroll()
                        .track_scroll(scroll_handle)
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_xs()
                        .text_color(cx.theme().foreground.opacity(0.88))
                        .child(log_text),
                )
                .child(Scrollbar::vertical(scroll_handle)),
        );

    // Action bar: Report Issue | Copy Log | View as Hex | Retry
    let mut actions = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .w_full()
        .flex_shrink_0();

    if let Some(on_open_issue) = callbacks.on_open_issue {
        actions = actions.child(
            Button::new("error-report-issue-btn")
                .primary()
                .small()
                .icon(Icon::new(IconName::ExternalLink).w(px(14.0)).h(px(14.0)))
                .label(issue_btn_label)
                .on_click(move |ev, window, cx| on_open_issue(ev, window, cx)),
        );
    }

    let on_copy = callbacks.on_copy_log;
    actions = actions.child(
        Button::new("error-copy-log-btn")
            .small()
            .icon(Icon::new(IconName::Copy).w(px(14.0)).h(px(14.0)))
            .label(s.error_btn_copy_log)
            .on_click(move |ev, window, cx| on_copy(ev, window, cx)),
    );

    if let Some(on_view_hex) = callbacks.on_view_hex {
        actions = actions.child(
            Button::new("error-view-hex-btn")
                .small()
                .icon(Icon::new(IconName::Binary).w(px(14.0)).h(px(14.0)))
                .label(s.error_btn_view_hex)
                .on_click(move |ev, window, cx| on_view_hex(ev, window, cx)),
        );
    }

    if let Some(on_retry) = callbacks.on_retry {
        actions = actions.child(
            Button::new("error-retry-btn")
                .ghost()
                .small()
                .icon(Icon::new(IconName::RefreshCw).w(px(14.0)).h(px(14.0)))
                .label(s.error_btn_retry)
                .on_click(move |ev, window, cx| on_retry(ev, window, cx)),
        );
    }

    let container = div()
        .flex()
        .flex_col()
        .w_full()
        .max_w(px(720.0))
        .max_h_full()
        .min_h(px(0.0))
        .gap_3()
        .child(header_row)
        .child(summary_block)
        .child(log_box)
        .child(actions);

    div()
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .h_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .items_center()
        .justify_center()
        .p_6()
        .overflow_hidden()
        .child(container)
        .into_any_element()
}
