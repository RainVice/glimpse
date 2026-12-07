use gpui_kit::{
    component::{
        ActiveTheme, IconName, Sizable,
        button::{Button, ButtonVariant, ButtonVariants},
        input::Input,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::{islands::island_card, state::GlimpseViewer, ui_runtime::active_toggle_variant};

impl GlimpseViewer {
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
    pub(super) fn render_docked_tool_strip(&self, cx: &mut Context<Self>) -> AnyElement {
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

}
