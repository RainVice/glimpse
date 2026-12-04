use std::path::Path;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::process::Command;

use glimpse_core::{PreviewBody, format_bytes};
use glimpse_platform::{PlatformBridge, native_platform};
use gpui_kit::{
    assets::IconName,
    base::Disableable as _,
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonCustomVariant, ButtonVariants},
        input::Input,
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    OpenCurrent,
    islands::island_card,
    state::GlimpseViewer,
    views::{
        active_accent_colors, active_toggle_variant,
        html_view::HtmlViewMode,
        image_view::{ImageLightboxProps, ImageStageCallbacks, render_image_lightbox},
        render_file_icon,
    },
};

/// Crisp vector-icon toolbar button with localized hover tooltip and active/danger state.
pub fn toolbar_icon_btn(
    id: impl Into<ElementId>,
    icon: IconName,
    tooltip: &'static str,
    active: bool,
    danger_hover: bool,
    cx: &App,
) -> Button {
    let mut btn = Button::new(id)
        .icon(Icon::new(icon).w(px(15.0)).h(px(15.0)))
        .xsmall()
        .tooltip(tooltip);

    if danger_hover {
        let style = ButtonCustomVariant::new(cx)
            .color(Hsla::transparent_black())
            .foreground(cx.theme().foreground.opacity(0.76))
            .hover(Hsla::from(rgb(0xE81123)).opacity(0.92))
            .hover_foreground(Hsla::from(rgb(0xFFFFFF)))
            .active(Hsla::from(rgb(0xC50F1F)));
        btn = btn.custom(style);
    } else if active {
        btn = btn.custom(active_toggle_variant(cx));
    } else {
        btn = btn.ghost();
    }

    btn
}

pub fn toolbar_divider(cx: &App) -> Div {
    div()
        .w(px(1.0))
        .h(px(16.0))
        .mx(px(3.0))
        .flex_shrink_0()
        .bg(cx.theme().border.opacity(0.5))
}

/// Opens the containing folder and highlights `path` in Windows Explorer or macOS Finder.
pub fn reveal_in_folder(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        let _ = Command::new("explorer.exe")
            .arg(format!("/select,{}", path.display()))
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg("-R").arg(path).spawn();
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(parent) = path.parent() {
            let _ = native_platform().open_with_default(parent);
        }
    }
}

impl GlimpseViewer {
    fn render_header_island(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let s = self.locale.strings();
        let is_fullscreen = window.is_fullscreen();
        let active_doc = self.active_doc();
        let title = active_doc
            .map(|d| d.title.clone())
            .or_else(|| self.loading_target.as_ref().map(|(n, _, _)| n.clone()))
            .or_else(|| self.error_info.as_ref().and_then(|e| e.file_name.clone()))
            .unwrap_or_else(|| "Glimpse".to_string());
        let subtitle = active_doc
            .and_then(|d| match &d.body {
                PreviewBody::Folder {
                    dir_count,
                    file_count,
                    total_bytes,
                    ..
                } => Some(format!(
                    "{dir_count} {} · {file_count} {} · {}",
                    s.unit_folders,
                    s.unit_files,
                    format_bytes(*total_bytes)
                )),
                _ => d.subtitle.clone(),
            })
            .or_else(|| {
                self.loading_target
                    .as_ref()
                    .and_then(|(_, size, is_dir)| (!is_dir).then(|| format_bytes(*size)))
            })
            .or_else(|| {
                self.error_info
                    .as_ref()
                    .and_then(|e| e.file_size.map(format_bytes))
            });
        let is_dir_title = match active_doc.map(|d| &d.body) {
            Some(PreviewBody::Folder { .. }) => true,
            Some(_) => false,
            None => self.loading_target.as_ref().is_some_and(|(_, _, d)| *d),
        };

        let is_image = matches!(active_doc.map(|d| &d.body), Some(PreviewBody::Image { .. }));
        let is_pdf = matches!(active_doc.map(|d| &d.body), Some(PreviewBody::Pdf { .. }));
        let is_zoomable = is_image || is_pdf;
        let is_markdown = matches!(
            active_doc.map(|d| &d.body),
            Some(PreviewBody::Markdown { .. })
        );
        let is_html = matches!(active_doc.map(|d| &d.body), Some(PreviewBody::Html { .. }));
        let is_text_or_source = active_doc.is_some_and(|d| self.active_source_text(d).is_some());
        let can_format_source = active_doc.is_some_and(|d| self.can_format_active_source(d));

        let pdf_pages_len = match active_doc.map(|d| &d.body) {
            Some(PreviewBody::Pdf { pages, .. }) => pages.len(),
            _ => 0,
        };
        let has_install_action =
            active_doc.is_some_and(|d| d.actions.iter().any(|a| a.id == "install_plugin"));
        let has_split_sidebar = self.is_split_container() && self.split.doc.is_some();

        let border = cx.theme().border.opacity(0.45);
        let muted = cx.theme().muted_foreground;
        let (_, accent_fg, accent_bg) = active_accent_colors(cx);

        // ── Left cluster: Window controls + Split Tree Toggle + File Title ──────────────────────
        let mut left_cluster = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .flex_1()
            .min_w(px(0.0));

        left_cluster = left_cluster
            .child(
                toolbar_icon_btn(
                    "topmost-btn",
                    IconName::ArrowUpToLine,
                    if self.prefs.topmost {
                        s.tip_topmost_on
                    } else {
                        s.tip_topmost_off
                    },
                    self.prefs.topmost,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.prefs.topmost = !this.prefs.topmost;
                    native_platform().set_overlay_topmost(this.raw_hwnd, this.prefs.topmost);
                    cx.notify();
                })),
            )
            .child(
                toolbar_icon_btn(
                    "pin-btn",
                    if self.prefs.pinned {
                        IconName::Pin
                    } else {
                        IconName::PinOff
                    },
                    if self.prefs.pinned {
                        s.tip_pin_on
                    } else {
                        s.tip_pin_off
                    },
                    self.prefs.pinned,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.prefs.pinned = !this.prefs.pinned;
                    cx.notify();
                })),
            );

        if has_split_sidebar {
            left_cluster = left_cluster.child(toolbar_divider(cx)).child(
                toolbar_icon_btn(
                    "toggle-tree-sidebar",
                    if self.split.show_tree_sidebar {
                        IconName::PanelLeftClose
                    } else {
                        IconName::PanelLeftOpen
                    },
                    if self.split.show_tree_sidebar {
                        s.tip_toggle_tree_hide
                    } else {
                        s.tip_toggle_tree_show
                    },
                    self.split.show_tree_sidebar,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.split.show_tree_sidebar = !this.split.show_tree_sidebar;
                    cx.notify();
                })),
            );
        }

        if pdf_pages_len > 1 {
            left_cluster = left_cluster
                .child(toolbar_divider(cx))
                .child(
                    toolbar_icon_btn(
                        "prev-page",
                        IconName::ChevronLeft,
                        s.tip_prev_page,
                        false,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.switch_pdf_page(-1, cx))),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .px(px(2.0))
                        .flex_shrink_0()
                        .child(format!(
                            "{}/{pdf_pages_len}",
                            self.surface.pdf.active_page + 1
                        )),
                )
                .child(
                    toolbar_icon_btn(
                        "next-page",
                        IconName::ChevronRight,
                        s.tip_next_page,
                        false,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.switch_pdf_page(1, cx))),
                );
        } else if self.paths.len() > 1 {
            left_cluster = left_cluster
                .child(toolbar_divider(cx))
                .child(
                    toolbar_icon_btn(
                        "prev-file",
                        IconName::ChevronLeft,
                        s.tip_prev_file,
                        false,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.navigate_delta(-1, window, cx);
                    })),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .px(px(2.0))
                        .flex_shrink_0()
                        .child(format!("{}/{}", self.current_index + 1, self.paths.len())),
                )
                .child(
                    toolbar_icon_btn(
                        "next-file",
                        IconName::ChevronRight,
                        s.tip_next_file,
                        false,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.navigate_delta(1, window, cx);
                    })),
                );
        }

        left_cluster = left_cluster
            .child(div().pl_2().pr_1().flex_shrink_0().child(render_file_icon(
                &title,
                is_dir_title,
                false,
                cx,
            )))
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(title),
            );

        if let Some(sub) = subtitle {
            left_cluster = left_cluster.child(
                div()
                    .pl_2()
                    .text_xs()
                    .text_color(muted)
                    .truncate()
                    .child(sub),
            );
        }

        // ── Right cluster: View-Specific Controls + Global Tools + Window Controls ──────────────
        let mut right_cluster = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .flex_shrink_0();

        if let Some(notice) = &self.status_notice {
            right_cluster = right_cluster.child(
                div()
                    .px_2()
                    .py(px(2.0))
                    .mr_1()
                    .rounded_full()
                    .bg(accent_bg)
                    .text_xs()
                    .text_color(accent_fg)
                    .child(notice.clone()),
            );
        }

        if is_text_or_source {
            if can_format_source {
                let mut fmt_btn = Button::new("format-source-toggle")
                    .xsmall()
                    .icon(Icon::new(IconName::Code).w(px(13.0)).h(px(13.0)))
                    .label(if self.surface.text.formatting_in_progress {
                        s.text_formatting
                    } else {
                        s.format_short
                    })
                    .tooltip(s.tip_format_code)
                    .disabled(self.surface.text.formatting_in_progress)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_format_source(window, cx);
                    }));
                fmt_btn = if self.surface.text.format_enabled {
                    fmt_btn.custom(active_toggle_variant(cx))
                } else {
                    fmt_btn.ghost()
                };
                right_cluster = right_cluster.child(fmt_btn);
            }
            right_cluster = right_cluster
                .child(
                    toolbar_icon_btn(
                        "word-wrap-toggle",
                        IconName::TextWrap,
                        s.tip_word_wrap,
                        self.prefs.word_wrap,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.prefs.word_wrap = !this.prefs.word_wrap;
                        cx.notify();
                    })),
                )
                .child(
                    toolbar_icon_btn(
                        "minimap-toggle",
                        IconName::Map,
                        s.tip_minimap,
                        self.prefs.show_minimap,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.prefs.show_minimap = !this.prefs.show_minimap;
                        cx.notify();
                    })),
                )
                .child(toolbar_divider(cx));
        }

        if is_pdf {
            right_cluster = right_cluster.child(
                toolbar_icon_btn(
                    "pdf-nav-toggle",
                    IconName::LayoutGrid,
                    s.tip_pdf_nav,
                    self.surface.pdf.show_nav,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.surface.pdf.show_nav = !this.surface.pdf.show_nav;
                    cx.notify();
                })),
            );
        }

        if is_zoomable {
            let active_zoom = if is_pdf {
                self.surface.pdf.zoom_percent
            } else if self.surface.image.use_webview_svg {
                self.webview.svg_zoom_percent()
            } else {
                self.surface.image.stage.zoom_percent
            };
            let zoom_label = active_zoom
                .map(|z| format!("{z}%"))
                .unwrap_or_else(|| s.zoom_fit.to_string());
            right_cluster = right_cluster
                .child(
                    toolbar_icon_btn(
                        "zoom-out",
                        IconName::ZoomOut,
                        s.tip_zoom_out,
                        false,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.zoom_image_at(-1, None, cx))),
                )
                .child(
                    Button::new("zoom-reset")
                        .ghost()
                        .xsmall()
                        .label(zoom_label)
                        .tooltip(s.tip_zoom_reset)
                        .on_click(cx.listener(|this, _, _, cx| this.reset_zoom(cx))),
                )
                .child(
                    toolbar_icon_btn("zoom-in", IconName::ZoomIn, s.tip_zoom_in, false, false, cx)
                        .on_click(cx.listener(|this, _, _, cx| this.zoom_image_at(1, None, cx))),
                );

            if is_image {
                right_cluster = right_cluster
                    .child(
                        toolbar_icon_btn(
                            "rotate-image",
                            IconName::RotateCw,
                            s.tip_rotate,
                            self.surface.image.rotation_quarters != 0,
                            false,
                            cx,
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.rotate_image_cw(window, cx)),
                        ),
                    )
                    .child(
                        toolbar_icon_btn(
                            "checkerboard-btn",
                            IconName::Grid2x2,
                            s.tip_checkerboard,
                            self.prefs.image_checkerboard,
                            false,
                            cx,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.prefs.image_checkerboard = !this.prefs.image_checkerboard;
                            if this.surface.image.use_webview_svg {
                                this.webview.eval_script(&format!(
                                    "window.__glimpseSvg && window.__glimpseSvg.setCheckerboard({});",
                                    this.prefs.image_checkerboard
                                ));
                            }
                            cx.notify();
                        })),
                    );
            }

            right_cluster = right_cluster.child(toolbar_divider(cx));
        }

        if is_markdown {
            if !self.surface.rich.markdown_source_mode {
                right_cluster = right_cluster.child(
                    toolbar_icon_btn(
                        "md-toc-toggle",
                        IconName::TableOfContents,
                        s.tip_md_toc,
                        self.surface.rich.show_toc,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.surface.rich.show_toc = !this.surface.rich.show_toc;
                        cx.notify();
                    })),
                );
            }

            let seg = div()
                .flex()
                .flex_row()
                .items_center()
                .p(px(2.0))
                .rounded_md()
                .bg(cx.theme().secondary.opacity(0.75))
                .border_1()
                .border_color(border)
                .child(
                    Button::new("md-mode-rendered")
                        .xsmall()
                        .icon(Icon::new(IconName::Eye).w(px(13.0)).h(px(13.0)))
                        .label(s.md_rendered)
                        .tooltip(s.tip_md_rendered)
                        .when(!self.surface.rich.markdown_source_mode, |b| b.primary())
                        .when(self.surface.rich.markdown_source_mode, |b| b.ghost())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.surface.rich.markdown_source_mode = false;
                            if let Some(d) = this.active_doc().cloned() {
                                this.rebuild_selection_handles(&d, window, cx);
                            }
                            this.refresh_search_matches();
                            this.rebuild_prepared_text_cache();
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("md-mode-source")
                        .xsmall()
                        .icon(Icon::new(IconName::Code).w(px(13.0)).h(px(13.0)))
                        .label(s.md_source)
                        .tooltip(s.tip_md_source)
                        .when(self.surface.rich.markdown_source_mode, |b| b.primary())
                        .when(!self.surface.rich.markdown_source_mode, |b| b.ghost())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.surface.rich.markdown_source_mode = true;
                            if let Some(d) = this.active_doc().cloned() {
                                this.rebuild_selection_handles(&d, window, cx);
                            }
                            this.refresh_search_matches();
                            this.rebuild_prepared_text_cache();
                            cx.notify();
                        })),
                );

            right_cluster = right_cluster.child(seg).child(toolbar_divider(cx));
        }

        if is_html {
            if self.surface.rich.html_mode == HtmlViewMode::Fast {
                right_cluster = right_cluster.child(
                    toolbar_icon_btn(
                        "html-toc-toggle",
                        IconName::TableOfContents,
                        s.tip_md_toc,
                        self.surface.rich.show_toc,
                        false,
                        cx,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.surface.rich.show_toc = !this.surface.rich.show_toc;
                        cx.notify();
                    })),
                );
            }

            let html_seg = div()
                .flex()
                .flex_row()
                .items_center()
                .p(px(2.0))
                .rounded_md()
                .bg(cx.theme().secondary.opacity(0.75))
                .border_1()
                .border_color(border)
                .child(
                    Button::new("html-mode-fast")
                        .xsmall()
                        .icon(Icon::new(IconName::Eye).w(px(13.0)).h(px(13.0)))
                        .label(s.html_fast)
                        .tooltip(s.tip_html_fast)
                        .when(self.surface.rich.html_mode == HtmlViewMode::Fast, |b| {
                            b.primary()
                        })
                        .when(self.surface.rich.html_mode != HtmlViewMode::Fast, |b| {
                            b.ghost()
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.surface.rich.html_mode = HtmlViewMode::Fast;
                            this.surface.text.format_enabled = false;
                            this.surface.text.formatted_cache = None;
                            this.webview.hide();
                            if let Some(d) = this.active_doc().cloned() {
                                this.rebuild_selection_handles(&d, window, cx);
                            }
                            this.refresh_search_matches();
                            this.rebuild_prepared_text_cache();
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("html-mode-webview")
                        .xsmall()
                        .icon(Icon::new(IconName::Globe).w(px(13.0)).h(px(13.0)))
                        .label(s.html_webview)
                        .tooltip(s.tip_html_webview)
                        .when(self.surface.rich.html_mode == HtmlViewMode::WebView, |b| {
                            b.primary()
                        })
                        .when(self.surface.rich.html_mode != HtmlViewMode::WebView, |b| {
                            b.ghost()
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.surface.rich.html_mode = HtmlViewMode::WebView;
                            this.surface.text.format_enabled = false;
                            this.surface.text.formatted_cache = None;
                            this.refresh_search_matches();
                            this.rebuild_prepared_text_cache();
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("html-mode-source")
                        .xsmall()
                        .icon(Icon::new(IconName::Code).w(px(13.0)).h(px(13.0)))
                        .label(s.html_source)
                        .tooltip(s.tip_html_source)
                        .when(self.surface.rich.html_mode == HtmlViewMode::Source, |b| {
                            b.primary()
                        })
                        .when(self.surface.rich.html_mode != HtmlViewMode::Source, |b| {
                            b.ghost()
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.surface.rich.html_mode = HtmlViewMode::Source;
                            this.surface.text.format_enabled = false;
                            this.surface.text.formatted_cache = None;
                            this.webview.hide();
                            if let Some(d) = this.active_doc().cloned() {
                                this.rebuild_selection_handles(&d, window, cx);
                            }
                            this.refresh_search_matches();
                            this.rebuild_prepared_text_cache();
                            cx.notify();
                        })),
                );

            right_cluster = right_cluster.child(html_seg).child(toolbar_divider(cx));
        }

        if has_install_action {
            right_cluster = right_cluster.child(
                Button::new("install-plugin-hdr")
                    .primary()
                    .xsmall()
                    .label(s.install_short)
                    .tooltip(s.install_plugin)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.install_current_plugin(cx);
                    })),
            );
        }

        right_cluster = right_cluster
            .child(
                toolbar_icon_btn(
                    "search-btn",
                    IconName::Search,
                    s.tip_search,
                    self.search.show,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    if this.search.show {
                        this.close_search_bar(window, cx);
                    } else {
                        this.search.show = true;
                        this.refresh_search_matches();
                        this.search
                            .input
                            .update(cx, |input, cx| input.focus(window, cx));
                        cx.notify();
                    }
                })),
            )
            .child(
                toolbar_icon_btn("copy-btn", IconName::Copy, s.tip_copy, false, false, cx)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.copy_current(Some(window), cx);
                    })),
            )
            .child(
                toolbar_icon_btn(
                    "spotter-btn",
                    IconName::Info,
                    s.tip_inspector,
                    self.prefs.show_spotter,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.prefs.show_spotter = !this.prefs.show_spotter;
                    cx.notify();
                })),
            )
            .child(
                toolbar_icon_btn(
                    "open-btn",
                    IconName::ExternalLink,
                    s.tip_open_default,
                    false,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.on_open_current(&OpenCurrent, window, cx);
                })),
            )
            .child(toolbar_divider(cx))
            .child(
                toolbar_icon_btn(
                    "fullscreen-btn",
                    if is_fullscreen {
                        IconName::Minimize2
                    } else {
                        IconName::Maximize2
                    },
                    if is_fullscreen {
                        s.tip_exit_fullscreen
                    } else {
                        s.tip_fullscreen
                    },
                    is_fullscreen,
                    false,
                    cx,
                )
                .on_click(cx.listener(|_, _, window, cx| {
                    window.toggle_fullscreen();
                    cx.notify();
                })),
            )
            .child(
                toolbar_icon_btn("close-btn", IconName::Close, s.tip_close, false, true, cx)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.dismiss_or_hide(window, cx);
                    })),
            );

        island_card(cx)
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(42.0))
            .px_3()
            .gap_2()
            .flex_shrink_0()
            .child(left_cluster)
            .child(right_cluster)
    }

    fn render_search_bar(&self, cx: &mut Context<Self>) -> Div {
        let s = self.locale.strings();
        let border = cx.theme().border.opacity(0.45);
        let muted = cx.theme().muted_foreground;
        let has_regex_err = self.search.matcher.error().is_some();
        let total_matches = self.search.match_positions.len();
        let search_opts = self.search.options;
        let search_box_border = if has_regex_err {
            Hsla::from(rgb(0xDC2626)).opacity(0.85)
        } else {
            cx.theme().border.opacity(0.65)
        };

        let make_opt_btn =
            |id: &'static str, label: &'static str, tip: &'static str, active: bool| {
                let mut btn = Button::new(id).xsmall().label(label).tooltip(tip);
                btn = if active {
                    btn.custom(active_toggle_variant(cx))
                } else {
                    btn.ghost()
                };
                btn
            };

        let opt_case = make_opt_btn(
            "search-opt-case",
            "Cc",
            s.tip_search_case,
            search_opts.case_sensitive,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.search.options.case_sensitive = !this.search.options.case_sensitive;
            this.rebuild_search(cx);
            this.search
                .input
                .update(cx, |input, cx| input.focus(window, cx));
        }));

        let opt_word = make_opt_btn(
            "search-opt-word",
            "W",
            s.tip_search_whole_word,
            search_opts.whole_word,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.search.options.whole_word = !this.search.options.whole_word;
            this.rebuild_search(cx);
            this.search
                .input
                .update(cx, |input, cx| input.focus(window, cx));
        }));

        let opt_regex = make_opt_btn(
            "search-opt-regex",
            ".*",
            s.tip_search_regex,
            search_opts.use_regex,
        )
        .on_click(cx.listener(|this, _, window, cx| {
            this.search.options.use_regex = !this.search.options.use_regex;
            this.rebuild_search(cx);
            this.search
                .input
                .update(cx, |input, cx| input.focus(window, cx));
        }));

        let search_input_box = div()
            .flex()
            .flex_row()
            .items_center()
            .flex_1()
            .min_w(px(160.0))
            .px_2()
            .py(px(2.0))
            .gap_1()
            .rounded_lg()
            .bg(cx.theme().secondary.opacity(0.55))
            .border_1()
            .border_color(search_box_border)
            .child(
                Icon::new(IconName::Search)
                    .w(px(14.0))
                    .h(px(14.0))
                    .flex_shrink_0()
                    .text_color(muted),
            )
            .child(
                div().flex_1().min_w(px(0.0)).child(
                    Input::new(&self.search.input)
                        .small()
                        .appearance(false)
                        .cleanable(true),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(2.0))
                    .pl_1()
                    .border_l_1()
                    .border_color(border.opacity(0.7))
                    .flex_shrink_0()
                    .child(opt_case)
                    .child(opt_word)
                    .child(opt_regex),
            );

        let mut search_bar = island_card(cx)
            .flex_row()
            .items_center()
            .w_full()
            .px_2()
            .py(px(5.0))
            .gap_2()
            .flex_shrink_0()
            .child(search_input_box);

        if has_regex_err {
            search_bar = search_bar.child(
                div()
                    .px_2()
                    .py(px(2.0))
                    .rounded_md()
                    .bg(Hsla::from(rgb(0xDC2626)).opacity(0.14))
                    .text_xs()
                    .text_color(Hsla::from(rgb(0xDC2626)))
                    .flex_shrink_0()
                    .child(s.search_invalid_regex),
            );
        } else if !self.search.matcher.is_empty() {
            let (badge_text, badge_color) = if total_matches > 0 {
                (
                    format!("{} / {total_matches}", self.search.active_match + 1),
                    muted,
                )
            } else {
                (
                    s.search_no_matches.to_string(),
                    Hsla::from(rgb(0xDC2626)).opacity(0.85),
                )
            };
            search_bar = search_bar.child(
                div()
                    .px_2()
                    .py(px(2.0))
                    .text_xs()
                    .text_color(badge_color)
                    .flex_shrink_0()
                    .child(badge_text),
            );
        }

        let prev_btn = toolbar_icon_btn(
            "search-prev",
            IconName::ChevronUp,
            s.tip_search_prev,
            false,
            false,
            cx,
        )
        .disabled(total_matches == 0)
        .on_click(cx.listener(|this, _, _, cx| {
            this.step_search_match(-1, cx);
        }));

        let next_btn = toolbar_icon_btn(
            "search-next",
            IconName::ChevronDown,
            s.tip_search_next,
            false,
            false,
            cx,
        )
        .disabled(total_matches == 0)
        .on_click(cx.listener(|this, _, _, cx| {
            this.step_search_match(1, cx);
        }));

        search_bar.child(prev_btn).child(next_btn).child(
            toolbar_icon_btn(
                "close-search",
                IconName::Close,
                s.tip_close_search,
                false,
                false,
                cx,
            )
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_search_bar(window, cx);
            })),
        )
    }

    fn render_goto_line_bar(&self, cx: &mut Context<Self>) -> Div {
        let s = self.locale.strings();
        let muted = cx.theme().muted_foreground;
        let total_lines = self
            .surface
            .text
            .prepared
            .as_ref()
            .map(|p| p.line_count())
            .or_else(|| {
                self.active_doc()
                    .and_then(|d| self.active_source_text(d))
                    .map(|(c, _)| c.lines().count().max(1))
            })
            .unwrap_or(1);

        let input_box = div()
            .flex()
            .flex_row()
            .items_center()
            .w(px(220.0))
            .px_2()
            .py(px(2.0))
            .gap_1()
            .rounded_lg()
            .bg(cx.theme().secondary.opacity(0.55))
            .border_1()
            .border_color(cx.theme().border.opacity(0.65))
            .child(
                div().flex_1().min_w(px(0.0)).child(
                    Input::new(&self.goto_line.input)
                        .small()
                        .appearance(false)
                        .cleanable(true),
                ),
            );

        island_card(cx)
            .flex_row()
            .items_center()
            .justify_between()
            .w_full()
            .px_3()
            .py(px(5.0))
            .gap_2()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .child(s.goto_line_label),
                    )
                    .child(input_box)
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(format!("(1..={total_lines})")),
                    )
                    .child(
                        Button::new("goto-line-submit")
                            .primary()
                            .xsmall()
                            .label(s.goto_line_label)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_goto_line(window, cx);
                            })),
                    ),
            )
            .child(
                toolbar_icon_btn(
                    "close-goto-line",
                    IconName::Close,
                    s.tip_close,
                    false,
                    false,
                    cx,
                )
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_goto_line_bar(window, cx);
                })),
            )
    }

    fn render_lightbox_overlay(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let lb = self.surface.lightbox.as_ref()?;
        let lb_bounds = lb.stage.bounds.clone();
        let e_wheel = cx.weak_entity();
        let e_down = cx.weak_entity();
        let e_move = cx.weak_entity();
        let e_up = cx.weak_entity();
        let e_copy = cx.weak_entity();
        let e_close = cx.weak_entity();

        Some(render_image_lightbox(
            ImageLightboxProps {
                image: &lb.image,
                caption: &lb.caption,
                width: lb.width,
                height: lb.height,
                stage: &lb.stage,
                strings: self.locale.strings(),
            },
            ImageStageCallbacks {
                on_bounds: move |b| lb_bounds.set(Some(b)),
                on_wheel: move |ev: &ScrollEvent, _window, cx| {
                    let dy: f32 = ev.delta.pixel_delta(px(24.0)).y.into();
                    if dy.abs() > 0.1
                        && let Some(view) = e_wheel.upgrade()
                    {
                        let pos = ev.position;
                        view.update(cx, |this, cx| {
                            this.zoom_lightbox_at(if dy > 0.0 { 1 } else { -1 }, pos, cx);
                        });
                    }
                },
                on_drag_start: move |ev: &MouseDownEvent, _window, cx| {
                    if let Some(view) = e_down.upgrade() {
                        view.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox
                                && lb.stage.begin_drag(ev.position)
                            {
                                cx.notify();
                            }
                        });
                    }
                },
                on_drag_move: move |ev: &MouseMoveEvent, _window, cx| {
                    if let Some(view) = e_move.upgrade() {
                        view.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox
                                && lb.stage.update_drag(
                                    ev.position,
                                    ev.pressed_button == Some(MouseButton::Left),
                                )
                            {
                                cx.notify();
                            }
                        });
                    }
                },
                on_drag_end: move |_ev: &MouseUpEvent, _window, cx| {
                    if let Some(view) = e_up.upgrade() {
                        view.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox
                                && lb.stage.end_drag()
                            {
                                cx.notify();
                            }
                        });
                    }
                },
            },
            move |_, _window, cx| {
                if let Some(view) = e_copy.upgrade() {
                    view.update(cx, |this, cx| this.copy_current(None, cx));
                }
            },
            move |_, _window, cx| {
                if let Some(view) = e_close.upgrade() {
                    view.update(cx, |this, cx| {
                        this.surface.lightbox = None;
                        cx.notify();
                    });
                }
            },
            cx,
        ))
    }
}

impl Render for GlimpseViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.visible {
            // Paint a spotless empty surface while hidden so DWM never holds stale pixels
            // from the previous previewed file on the next Spacebar invocation.
            if let Some(hide_gen) = self.pending_hide_gen.take() {
                cx.on_next_frame(window, move |this, _window, cx| {
                    if this.reveal_generation == hide_gen && !this.visible {
                        native_platform().hide_overlay(this.raw_hwnd);
                        native_platform().trim_working_set();
                        #[cfg(target_os = "macos")]
                        cx.hide();
                        let _ = cx;
                    }
                });
            }
            return div()
                .size_full()
                .bg(cx.theme().background)
                .into_any_element();
        }

        if let Some(paint_err) = crate::crash_guard::take_pending_ui_error() {
            self.document = None;
            self.loading_target = None;
            self.fast_preview_path = None;
            self.error_info = Some(paint_err);
        }

        if let Some(reveal_gen) = self.pending_reveal_gen.take() {
            // Armed during frame 1 render -> fires right after GPUI finishes draw+present
            // of the fresh document so reveal is guaranteed zero-flash in a single frame!
            cx.on_next_frame(window, move |this, _window, _cx| {
                if this.reveal_generation == reveal_gen && this.visible {
                    native_platform().reveal_overlay_opaque(this.raw_hwnd);
                }
            });
        }

        let wants_webview = self.surface.lightbox.is_none()
            && (self.surface.image.use_webview_svg
                || (self.surface.rich.html_mode == HtmlViewMode::WebView
                    && matches!(
                        self.active_doc().map(|d| &d.body),
                        Some(PreviewBody::Html { .. })
                    )));
        if wants_webview && !self.webview.is_visible() && !self.webview.is_pending_reveal() {
            cx.on_next_frame(window, |this, window, cx| {
                this.sync_native_webview(window, cx);
            });
        }

        self.ensure_svg_rasterized(window, cx);

        let header_island = self.render_header_island(window, cx);
        let workspace = self.render_workspace_islands(cx);

        let mut root = div()
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .p(px(8.0))
            .gap(px(8.0))
            .overflow_hidden()
            .bg(cx.theme().secondary.opacity(0.50))
            .text_color(cx.theme().foreground)
            .track_focus(&self.focus_handle)
            .key_context("GlimpseViewer")
            .on_action(cx.listener(Self::on_input_escape))
            .on_action(cx.listener(Self::on_dismiss))
            .on_action(cx.listener(Self::on_space_dismiss))
            .on_action(cx.listener(Self::on_open_current))
            .on_action(cx.listener(Self::on_prev_file))
            .on_action(cx.listener(Self::on_next_file))
            .on_action(cx.listener(Self::on_toggle_search))
            .on_action(cx.listener(Self::on_goto_line))
            .on_action(cx.listener(Self::on_copy_current))
            .on_action(cx.listener(Self::on_select_all))
            .on_action(cx.listener(Self::on_toggle_spotter))
            .on_action(cx.listener(Self::on_toggle_pin))
            .on_action(cx.listener(Self::on_toggle_word_wrap))
            .on_action(cx.listener(Self::on_zoom_in))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_reset))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.surface.text.selected_all = false;
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _window, cx| {
                if let Some(drag) = this.active_resize {
                    let cur_x: f32 = ev.position.x.into();
                    let next_w = drag.compute_width(cur_x);
                    this.pane_widths.insert(drag.pane_id, next_w);
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.active_resize.is_some() {
                        this.active_resize = None;
                        cx.notify();
                    }
                }),
            )
            .child(header_island);

        if self.search.show {
            root = root.child(self.render_search_bar(cx));
        }

        if self.goto_line.show {
            root = root.child(self.render_goto_line_bar(cx));
        }

        root = root.child(workspace);

        if let Some(overlay) = self.render_lightbox_overlay(cx) {
            root = root.child(overlay);
        }

        root.into_any_element()
    }
}
