use std::{collections::HashMap, sync::Arc};

use glimpse_core::{MarkdownBlock, Strings, StyledSpan};
use gpui_kit::{
    assets::IconName,
    component::{
        ActiveTheme, Icon,
        button::{Button, ButtonVariants},
    },
    *,
};

use super::markdown_view::render_markdown_view;

#[allow(clippy::too_many_arguments)]
pub fn render_html_view<FJump, FOpenUrl>(
    blocks: &[MarkdownBlock],
    raw_html: &str,
    source_highlighted_lines: Option<&[Vec<StyledSpan>]>,
    link_url: Option<&str>,
    truncated: bool,
    search_query: &str,
    source_mode: bool,
    show_toc: bool,
    active_heading_block: Option<usize>,
    scroll_handle: &ScrollHandle,
    inline_images: &HashMap<String, Arc<Image>>,
    strings: &Strings,
    on_select_heading: FJump,
    on_open_url: FOpenUrl,
    cx: &App,
) -> AnyElement
where
    FJump: FnMut(usize) -> Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>,
    FOpenUrl: Fn(String) + Clone + 'static,
{
    // Dedicated clean link card for `.url` Internet Shortcuts (when not in source mode)
    if let Some(url) = link_url
        && !source_mode
    {
        let border = cx.theme().border.opacity(0.45);
        let muted = cx.theme().muted_foreground;
        let url_owned = url.to_string();
        let open_cb = on_open_url.clone();

        return div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .h_full()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w(px(500.0))
                    .max_w_full()
                    .p_6()
                    .gap_4()
                    .rounded_xl()
                    .border_1()
                    .border_color(border)
                    .bg(cx.theme().secondary.opacity(0.68))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                Icon::new(IconName::Link)
                                    .w(px(18.0))
                                    .h(px(18.0))
                                    .text_color(cx.theme().primary),
                            )
                            .child(
                                div()
                                    .text_base()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(strings.open_in_browser),
                            ),
                    )
                    .child(
                        div()
                            .p_3()
                            .rounded_md()
                            .bg(cx.theme().background.opacity(0.75))
                            .border_1()
                            .border_color(border)
                            .text_xs()
                            .text_color(muted)
                            .child(url_owned.clone()),
                    )
                    .child(
                        div().flex().flex_row().justify_end().child(
                            Button::new("open-url-shortcut")
                                .primary()
                                .icon(Icon::new(IconName::ExternalLink))
                                .label(strings.open_in_browser)
                                .on_click(move |_, _, _| {
                                    open_cb(url_owned.clone());
                                }),
                        ),
                    ),
            )
            .into_any_element();
    }

    render_markdown_view(
        blocks,
        raw_html,
        source_highlighted_lines,
        truncated,
        search_query,
        source_mode,
        show_toc,
        active_heading_block,
        scroll_handle,
        inline_images,
        strings,
        on_select_heading,
        on_open_url,
        cx,
    )
}
