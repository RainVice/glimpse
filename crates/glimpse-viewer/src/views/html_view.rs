use std::collections::{HashMap, HashSet};

use glimpse_core::{MarkdownBlock, Strings, StyledSpan};
use gpui_kit::{
    assets::IconName,
    base::TextSelectionHandle,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
    },
    *,
};

use super::{
    SearchMatcher,
    markdown_view::{
        LoadedInlineImage, MarkdownCallbacks, MarkdownViewProps, render_markdown_view,
    },
    text_view::PreparedTextView,
};

/// Three-way view mode for HTML files (Fast pure-Rust preview / Native WebView / Highlighted Source).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HtmlViewMode {
    Fast,
    WebView,
    Source,
}

pub struct HtmlViewProps<'a> {
    pub blocks: &'a [MarkdownBlock],
    pub raw_html: &'a str,
    pub source_highlighted_lines: Option<&'a [Vec<StyledSpan>]>,
    pub prepared_source: Option<&'a PreparedTextView>,
    pub link_url: Option<&'a str>,
    pub truncated: bool,
    pub search: &'a SearchMatcher,
    pub active_match_index: Option<usize>,
    pub mode: HtmlViewMode,
    pub word_wrap: bool,
    pub show_minimap: bool,
    pub webview_supported: bool,
    pub webview_error: Option<&'a str>,
    pub active_heading_block: Option<usize>,
    pub scroll_handle: &'a ScrollHandle,
    pub text_scroll_handle: &'a ScrollHandle,
    pub selection_handles: &'a [TextSelectionHandle],
    pub minimap_bounds: Option<Bounds<Pixels>>,
    pub inline_images: &'a HashMap<String, LoadedInlineImage>,
    pub strings: &'a Strings,
}

pub struct HtmlCallbacks<
    FOpenUrl,
    FCopyCode,
    FOpenImage,
    FMinimapBounds,
    FMinimapJump,
    FWebViewBounds,
> where
    FOpenUrl: Fn(String) + Clone + 'static,
    FCopyCode: Fn(String, &mut Window, &mut App) + Clone + 'static,
    FOpenImage: Fn(String, String, &mut Window, &mut App) + Clone + 'static,
    FMinimapBounds: Fn(Bounds<Pixels>) + Clone + 'static,
    FMinimapJump: Fn(f32, &mut Window, &mut App) + Clone + 'static,
    FWebViewBounds: Fn(Bounds<Pixels>) + 'static,
{
    pub on_open_url: FOpenUrl,
    pub on_copy_code: FCopyCode,
    pub on_open_image: FOpenImage,
    pub on_minimap_bounds: FMinimapBounds,
    pub on_minimap_jump: FMinimapJump,
    pub on_webview_bounds: FWebViewBounds,
}

/// Renders HTML / MHTML / `.url` internet shortcut previews in Fast, Native WebView, or Source mode.
pub fn render_html_view<
    FOpenUrl,
    FCopyCode,
    FOpenImage,
    FMinimapBounds,
    FMinimapJump,
    FWebViewBounds,
>(
    props: HtmlViewProps<'_>,
    callbacks: HtmlCallbacks<
        FOpenUrl,
        FCopyCode,
        FOpenImage,
        FMinimapBounds,
        FMinimapJump,
        FWebViewBounds,
    >,
    cx: &App,
) -> AnyElement
where
    FOpenUrl: Fn(String) + Clone + 'static,
    FCopyCode: Fn(String, &mut Window, &mut App) + Clone + 'static,
    FOpenImage: Fn(String, String, &mut Window, &mut App) + Clone + 'static,
    FMinimapBounds: Fn(Bounds<Pixels>) + Clone + 'static,
    FMinimapJump: Fn(f32, &mut Window, &mut App) + Clone + 'static,
    FWebViewBounds: Fn(Bounds<Pixels>) + 'static,
{
    let HtmlViewProps {
        blocks,
        raw_html,
        source_highlighted_lines,
        prepared_source,
        link_url,
        truncated,
        search,
        active_match_index,
        mode,
        word_wrap,
        show_minimap,
        webview_supported,
        webview_error,
        active_heading_block,
        scroll_handle,
        text_scroll_handle,
        selection_handles,
        minimap_bounds,
        inline_images,
        strings,
    } = props;
    let HtmlCallbacks {
        on_open_url,
        on_copy_code,
        on_open_image,
        on_minimap_bounds,
        on_minimap_jump,
        on_webview_bounds,
    } = callbacks;

    let border = cx.theme().border.opacity(0.45);
    let muted = cx.theme().muted_foreground;
    let primary = cx.theme().primary;

    let mut root = div()
        .flex()
        .flex_col()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .overflow_hidden();

    if let Some(url) = link_url
        && mode != HtmlViewMode::Source
    {
        let open_cb = on_open_url.clone();
        let url_owned = url.to_string();
        root = root.child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_3()
                .px_4()
                .py_2()
                .flex_shrink_0()
                .bg(cx.theme().secondary.opacity(0.65))
                .border_b_1()
                .border_color(border)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(
                            Icon::new(IconName::Link)
                                .w(px(14.0))
                                .h(px(14.0))
                                .flex_shrink_0()
                                .text_color(primary),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(primary)
                                .truncate()
                                .child(url.to_string()),
                        ),
                )
                .child(
                    Button::new("html-open-url-btn")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::ExternalLink).w(px(13.0)).h(px(13.0)))
                        .label(strings.open_in_browser)
                        .tooltip(strings.tip_open_browser)
                        .on_click(move |_, _, _| {
                            open_cb(url_owned.clone());
                        }),
                ),
        );
    }

    if mode == HtmlViewMode::WebView {
        let bounds_probe = canvas(
            move |bounds, _window, _cx| {
                on_webview_bounds(bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();

        let status_msg = if !webview_supported {
            strings.webview_unavailable.to_string()
        } else if let Some(err) = webview_error {
            format!("{} ({err})", strings.webview_unavailable)
        } else {
            strings.webview_loading.to_string()
        };

        return root
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .w_full()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .items_center()
                    .justify_center()
                    .p_6()
                    .child(bounds_probe)
                    .child(div().text_xs().text_color(muted).child(status_msg)),
            )
            .into_any_element();
    }

    let empty_mermaid_source = HashSet::new();
    let body = render_markdown_view(
        MarkdownViewProps {
            blocks,
            raw_source: raw_html,
            source_language_hint: Some("HTML"),
            source_highlighted_lines,
            prepared_source,
            truncated,
            search,
            active_match_index,
            source_mode: mode == HtmlViewMode::Source,
            word_wrap,
            show_minimap,
            active_heading_block,
            scroll_handle,
            text_scroll_handle,
            selection_handles,
            minimap_bounds,
            inline_images,
            mermaid_source_blocks: &empty_mermaid_source,
            strings,
        },
        MarkdownCallbacks {
            on_open_url,
            on_copy_code,
            on_open_image,
            on_toggle_mermaid: |_, _, _| {},
            on_minimap_bounds,
            on_minimap_jump,
        },
        cx,
    );

    root.child(body).into_any_element()
}
