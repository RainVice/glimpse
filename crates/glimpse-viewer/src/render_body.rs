use std::path::{Path, PathBuf};

use glimpse_core::{
    ActionPlacement, MarkdownBlock, PreviewBody, PreviewDocument, PreviewErrorInfo, format_bytes,
};
use glimpse_platform::{PlatformBridge, native_platform};
use gpui_kit::{
    assets::IconName,
    base::{Scrollbar, TextSelection},
    component::{
        ActiveTheme, Icon, Sizable,
        button::{Button, ButtonVariants},
        label::Label,
        menu::{ContextMenuExt, PopupMenuItem},
    },
    prelude::FluentBuilder as _,
    *,
};

use crate::{
    SelectAllText,
    islands::{ActivePaneResize, IslandPane, render_island_workspace},
    render_chrome::{reveal_in_folder, toolbar_icon_btn},
    state::{
        GlimpseViewer, PANE_ARCHIVE_TREE, PANE_FOLDER_TREE, PANE_INSPECTOR, PANE_MD_TOC,
        PANE_PDF_NAV, TableCopyMode,
    },
    views::{
        SearchMatcher,
        archive_view::{ArchiveCallbacks, ArchiveViewProps, render_archive_view},
        audio_view::{AudioViewProps, render_audio_view},
        error_view::{ErrorActionHandler, ErrorPanelCallbacks, render_error_panel},
        folder_view::{FolderViewProps, render_folder_view},
        font_view::{FontViewProps, render_font_view},
        html_view::{HtmlCallbacks, HtmlViewMode, HtmlViewProps, render_html_view},
        image_view::{ImageStageCallbacks, ImageViewProps, PreparedImageRef, render_image_view},
        markdown_view::{
            MarkdownCallbacks, MarkdownViewProps, render_markdown_view, render_toc_island,
        },
        pdf_view::{
            PdfNavCallbacks, PdfNavProps, PdfViewProps, compute_pdf_visible_page_range,
            render_pdf_nav_island, render_pdf_view,
        },
        render_file_icon,
        table_view::{TableSort, TableViewProps, render_table_view},
        text_view::{TextViewProps, render_text_view},
    },
    webview::NativeWebViewHost,
};

impl GlimpseViewer {
    /// Shared source-code renderer used uniformly by `PreviewBody::Text`, Markdown Source mode,
    /// and HTML Source mode (zero redundant prop forwarding across views).
    #[allow(clippy::too_many_arguments)]
    fn render_source_text_view(
        &self,
        doc: &PreviewDocument,
        content: &str,
        encoding: &str,
        language_hint: Option<&str>,
        highlighted_lines: Option<&[Vec<glimpse_core::StyledSpan>]>,
        truncated: bool,
        total_bytes: u64,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = self.locale.strings();
        let (display_content, display_hl) = self
            .active_source_text(doc)
            .unwrap_or((content, highlighted_lines));
        let e_fmt = cx.weak_entity();
        let e_goto = cx.weak_entity();
        let e_zoom = cx.weak_entity();

        render_text_view(
            TextViewProps {
                content: display_content,
                encoding,
                language_hint,
                highlighted_lines: display_hl,
                prepared: self.surface.text.prepared.as_ref(),
                truncated,
                total_bytes,
                format_active: self.surface.text.format_enabled,
                formatting_in_progress: self.surface.text.formatting_in_progress,
                is_minified: self.is_active_source_minified(doc),
                can_format: self.can_format_active_source(doc),
                font_size: self.prefs.text_font_size,
                highlighted_jump_line: self.surface.text.highlighted_jump_line,
                search: &self.search.matcher,
                active_match_line: self.active_search_target_index(),
                word_wrap: self.prefs.word_wrap,
                show_minimap: self.prefs.show_minimap,
                scroll_handle: &self.surface.text.scroll_handle,
                selection_handles: &self.surface.selection_handles,
                minimap_drag_grab_y: &self.surface.text.minimap_drag_grab_y,
                on_toggle_format: Some(Box::new(move |_, window, cx| {
                    if let Some(view) = e_fmt.upgrade() {
                        view.update(cx, |this, cx| this.toggle_format_source(window, cx));
                    }
                })),
                on_open_goto_line: Some(Box::new(move |_, window, cx| {
                    if let Some(view) = e_goto.upgrade() {
                        view.update(cx, |this, cx| this.open_goto_line_bar(window, cx));
                    }
                })),
                on_text_zoom: Some(Box::new(move |delta, _window, cx| {
                    if let Some(view) = e_zoom.upgrade() {
                        view.update(cx, |this, cx| this.adjust_text_font_size(delta, cx));
                    }
                })),
                strings: s,
            },
            cx,
        )
    }

    /// Renders a single decoded `PreviewDocument` body (shared between primary and split right pane),
    /// protected by a panic-catching UI Error Boundary so unexpected view bugs display the
    /// Error Diagnostic Panel instead of terminating the preview window.
    pub fn render_document_body(
        &self,
        doc: &PreviewDocument,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let target = self.active_display_path();
        match crate::crash_guard::run_error_boundary("glimpse-viewer", target.as_deref(), || {
            self.render_document_body_inner(doc, cx)
        }) {
            Ok(el) => el,
            Err(err) => {
                crate::crash_guard::report_paint_error((*err).clone());
                self.render_error_panel_for(&err, cx)
            }
        }
    }

    fn render_document_body_inner(
        &self,
        doc: &PreviewDocument,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = self.locale.strings();

        match &doc.body {
            PreviewBody::Text {
                content,
                encoding,
                language_hint,
                highlighted_lines,
                truncated,
                total_bytes,
            } => self.render_source_text_view(
                doc,
                content,
                encoding,
                language_hint.as_deref(),
                highlighted_lines.as_deref(),
                *truncated,
                *total_bytes,
                cx,
            ),
            PreviewBody::Image {
                width,
                height,
                source_note,
                ..
            } => {
                let bounds_cell = self.surface.image.stage.bounds.clone();
                let e_wheel = cx.weak_entity();
                let e_down = cx.weak_entity();
                let e_move = cx.weak_entity();
                let e_up = cx.weak_entity();
                let (eff_w, eff_h) = if self.surface.image.parsed_svg.is_some()
                    && self.surface.image.rotation_quarters % 2 == 1
                {
                    (*height, *width)
                } else {
                    (*width, *height)
                };
                let prepared_img = self
                    .surface
                    .image
                    .rendered_svg
                    .as_ref()
                    .map(PreparedImageRef::Rendered)
                    .or_else(|| {
                        self.surface
                            .image
                            .cached_image
                            .as_ref()
                            .map(PreparedImageRef::Encoded)
                    });
                render_image_view(
                    ImageViewProps {
                        cached_image: prepared_img,
                        width: eff_w,
                        height: eff_h,
                        stage: &self.surface.image.stage,
                        show_checkerboard: self.prefs.image_checkerboard,
                        use_webview_svg: self.surface.image.use_webview_svg,
                        webview_error: self.webview.last_error(),
                        source_note: source_note.as_deref(),
                        strings: s,
                    },
                    ImageStageCallbacks {
                        on_bounds: move |b| bounds_cell.set(Some(b)),
                        on_wheel: move |ev: &ScrollEvent, _window, cx| {
                            let dy: f32 = ev.delta.pixel_delta(px(24.0)).y.into();
                            if dy.abs() > 0.1
                                && let Some(view) = e_wheel.upgrade()
                            {
                                let pos = ev.position;
                                view.update(cx, |this, cx| {
                                    this.zoom_image_at(
                                        if dy > 0.0 { 1 } else { -1 },
                                        Some(pos),
                                        cx,
                                    );
                                });
                            }
                        },
                        on_drag_start: move |ev: &MouseDownEvent, _window, cx| {
                            if let Some(view) = e_down.upgrade() {
                                view.update(cx, |this, cx| {
                                    if this.surface.image.stage.begin_drag(ev.position) {
                                        cx.notify();
                                    }
                                });
                            }
                        },
                        on_drag_move: move |ev: &MouseMoveEvent, _window, cx| {
                            if let Some(view) = e_move.upgrade() {
                                view.update(cx, |this, cx| {
                                    if this.surface.image.stage.update_drag(
                                        ev.position,
                                        ev.pressed_button == Some(MouseButton::Left),
                                    ) {
                                        cx.notify();
                                    }
                                });
                            }
                        },
                        on_drag_end: move |_ev: &MouseUpEvent, _window, cx| {
                            if let Some(view) = e_up.upgrade() {
                                view.update(cx, |this, cx| {
                                    if this.surface.image.stage.end_drag() {
                                        cx.notify();
                                    }
                                });
                            }
                        },
                    },
                    cx,
                )
            }
            PreviewBody::Markdown {
                blocks,
                raw_markdown,
                source_highlighted_lines,
                truncated,
            } => {
                if self.surface.rich.markdown_source_mode {
                    return self.render_source_text_view(
                        doc,
                        raw_markdown,
                        "UTF-8",
                        Some("Markdown"),
                        source_highlighted_lines.as_deref(),
                        *truncated,
                        raw_markdown.len() as u64,
                        cx,
                    );
                }
                let e_copy = cx.weak_entity();
                let e_img = cx.weak_entity();
                let e_mermaid = cx.weak_entity();
                render_markdown_view(
                    MarkdownViewProps {
                        blocks,
                        truncated: *truncated,
                        search: &self.search.matcher,
                        active_match_index: self.active_search_target_index(),
                        active_heading_block: self.surface.rich.active_heading_block,
                        scroll_handle: &self.surface.rich.rich_scroll_handle,
                        selection_handles: &self.surface.selection_handles,
                        inline_images: &self.surface.rich.inline_images,
                        mermaid_source_blocks: &self.surface.rich.mermaid_source_blocks,
                        strings: s,
                    },
                    MarkdownCallbacks {
                        on_open_url: |url| {
                            if url.starts_with("https://") || url.starts_with("http://") {
                                let _ = native_platform().open_url(&url);
                            } else {
                                let _ = native_platform().open_with_default(Path::new(&url));
                            }
                        },
                        on_copy_code: move |code, _window, cx| {
                            if let Some(view) = e_copy.upgrade() {
                                view.update(cx, |this, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(code));
                                    this.status_notice =
                                        Some(this.locale.strings().toast_code_copied.into());
                                    cx.notify();
                                });
                            }
                        },
                        on_open_image: move |key, caption, _window, cx| {
                            if let Some(view) = e_img.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.open_inline_image_lightbox(key, caption, cx);
                                });
                            }
                        },
                        on_toggle_mermaid: move |block_idx, _window, cx| {
                            if let Some(view) = e_mermaid.upgrade() {
                                view.update(cx, |this, cx| {
                                    if !this.surface.rich.mermaid_source_blocks.remove(&block_idx) {
                                        this.surface.rich.mermaid_source_blocks.insert(block_idx);
                                    }
                                    cx.notify();
                                });
                            }
                        },
                    },
                    cx,
                )
            }
            PreviewBody::Html {
                blocks,
                raw_html,
                source_highlighted_lines,
                link_url,
                truncated,
                ..
            } => {
                if self.surface.rich.html_mode == HtmlViewMode::Source {
                    return self.render_source_text_view(
                        doc,
                        raw_html,
                        "UTF-8",
                        Some("HTML"),
                        source_highlighted_lines.as_deref(),
                        *truncated,
                        raw_html.len() as u64,
                        cx,
                    );
                }
                let e_copy = cx.weak_entity();
                let e_img = cx.weak_entity();
                let wv_bounds = self.surface.rich.webview_bounds.clone();
                render_html_view(
                    HtmlViewProps {
                        blocks,
                        link_url: link_url.as_deref(),
                        truncated: *truncated,
                        search: &self.search.matcher,
                        active_match_index: self.active_search_target_index(),
                        mode: self.surface.rich.html_mode,
                        webview_supported: NativeWebViewHost::is_supported(),
                        webview_error: self.webview.last_error(),
                        active_heading_block: self.surface.rich.active_heading_block,
                        scroll_handle: &self.surface.rich.rich_scroll_handle,
                        selection_handles: &self.surface.selection_handles,
                        inline_images: &self.surface.rich.inline_images,
                        strings: s,
                    },
                    HtmlCallbacks {
                        on_open_url: |url| {
                            if url.starts_with("https://") || url.starts_with("http://") {
                                let _ = native_platform().open_url(&url);
                            } else {
                                let _ = native_platform().open_with_default(Path::new(&url));
                            }
                        },
                        on_copy_code: move |code, _window, cx| {
                            if let Some(view) = e_copy.upgrade() {
                                view.update(cx, |this, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(code));
                                    this.status_notice =
                                        Some(this.locale.strings().toast_code_copied.into());
                                    cx.notify();
                                });
                            }
                        },
                        on_open_image: move |key, caption, _window, cx| {
                            if let Some(view) = e_img.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.open_inline_image_lightbox(key, caption, cx);
                                });
                            }
                        },
                        on_webview_bounds: move |b| wv_bounds.set(Some(b)),
                    },
                    cx,
                )
            }
            PreviewBody::Table {
                format,
                sheets,
                truncated,
            } => {
                let sheet_tabs = if sheets.len() > 1 {
                    let mut bar = div().flex().flex_row().flex_wrap().gap_1();
                    for (idx, sheet) in sheets.iter().enumerate() {
                        let active = idx == self.surface.table.active_sheet;
                        let mut btn = Button::new(ElementId::Name(format!("sheet-{idx}").into()))
                            .xsmall()
                            .label(sheet.name.clone())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.surface.table.active_sheet = idx;
                                this.surface.table.selected_cell = None;
                                this.surface.table.sort = None;
                                this.refresh_search_matches();
                                cx.notify();
                            }));
                        btn = if active { btn.primary() } else { btn.ghost() };
                        bar = bar.child(btn);
                    }
                    Some(bar.into_any_element())
                } else {
                    None
                };

                let e_cell = cx.weak_entity();
                let e_sort = cx.weak_entity();
                render_table_view(
                    TableViewProps {
                        format,
                        sheets,
                        active_sheet: self.surface.table.active_sheet,
                        truncated: *truncated,
                        search: &self.search.matcher,
                        selected_cell: self.surface.table.selected_cell,
                        sort: self.surface.table.sort,
                        scroll_handle: &self.surface.table.scroll_handle,
                        sheet_tabs,
                        strings: s,
                    },
                    move |row, col, _window, cx| {
                        if let Some(view) = e_cell.upgrade() {
                            view.update(cx, |this, cx| {
                                this.surface.table.selected_cell = Some((row, col));
                                cx.notify();
                            });
                        }
                    },
                    move |col, _window, cx| {
                        if let Some(view) = e_sort.upgrade() {
                            view.update(cx, |this, cx| {
                                this.surface.table.sort = match this.surface.table.sort {
                                    Some(prev) if prev.col == col && prev.ascending => {
                                        Some(TableSort {
                                            col,
                                            ascending: false,
                                        })
                                    }
                                    Some(prev) if prev.col == col => None,
                                    _ => Some(TableSort {
                                        col,
                                        ascending: true,
                                    }),
                                };
                                cx.notify();
                            });
                        }
                    },
                    cx,
                )
            }
            PreviewBody::Pdf {
                page_count,
                pages,
                truncated,
                ..
            } => {
                let e_page = cx.weak_entity();
                let e_zoom = cx.weak_entity();
                render_pdf_view(
                    PdfViewProps {
                        page_count: *page_count,
                        pages,
                        cached_pages: &self.surface.pdf.cached_pages,
                        active_page: self.surface.pdf.active_page,
                        zoom_percent: self.surface.pdf.zoom_percent,
                        truncated: *truncated,
                        scroll_handle: &self.surface.pdf.scroll_handle,
                        strings: s,
                    },
                    move |idx, _window, cx| {
                        if let Some(view) = e_page.upgrade() {
                            view.update(cx, |this, cx| {
                                if this.surface.pdf.active_page != idx {
                                    this.surface.pdf.active_page = idx;
                                    if this.surface.pdf.show_nav
                                        && this.surface.pdf.nav_tab
                                            == crate::views::pdf_view::PdfNavTab::Thumbnails
                                    {
                                        this.surface.pdf.nav_scroll_handle.scroll_to_item(idx);
                                    }
                                    cx.notify();
                                }
                            });
                        }
                    },
                    move |dir, _window, cx| {
                        if let Some(view) = e_zoom.upgrade() {
                            view.update(cx, |this, cx| {
                                this.zoom_pdf(dir, cx);
                            });
                        }
                    },
                    cx,
                )
            }
            PreviewBody::Font {
                family,
                subfamily,
                full_name,
                version,
                glyph_count,
                weight,
                is_italic,
                is_monospace,
                has_cjk,
                font_bytes,
            } => {
                let reg_key = format!(
                    "{}::{}",
                    self.active_display_path()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    full_name
                );
                let loaded = font_bytes.is_some() && self.registered_fonts.contains(&reg_key);
                render_font_view(
                    FontViewProps {
                        family,
                        subfamily,
                        full_name,
                        version: version.as_deref(),
                        glyph_count: *glyph_count,
                        weight: *weight,
                        is_italic: *is_italic,
                        is_monospace: *is_monospace,
                        has_cjk: *has_cjk,
                        registered_font_loaded: loaded,
                        custom_sample: &self.font_custom_sample,
                        font_sample_input: &self.font_sample_input,
                        scroll_handle: &self.surface.font_scroll_handle,
                        strings: s,
                    },
                    cx,
                )
            }
            PreviewBody::Audio {
                format,
                title,
                artist,
                album,
                duration_secs,
                sample_rate,
                channels,
                bitrate_kbps,
                waveform,
                ..
            } => render_audio_view(
                AudioViewProps {
                    format,
                    title: title.as_deref(),
                    artist: artist.as_deref(),
                    album: album.as_deref(),
                    duration_secs: *duration_secs,
                    sample_rate: *sample_rate,
                    channels: *channels,
                    bitrate_kbps: *bitrate_kbps,
                    cached_cover: self.surface.cached_audio_cover.as_ref(),
                    waveform,
                    fallback_name: &doc.title,
                    strings: s,
                },
                cx,
            ),
            PreviewBody::PropertyCard { heading, summary } => {
                let can_install = doc.actions.iter().any(|a| a.id == "install_plugin");
                let mut card = div()
                    .flex()
                    .flex_col()
                    .w(px(500.0))
                    .max_w_full()
                    .p_5()
                    .gap_3()
                    .rounded_xl()
                    .bg(cx.theme().secondary.opacity(0.65))
                    .border_1()
                    .border_color(cx.theme().border.opacity(0.5))
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(heading.clone()),
                    );

                if let Some(desc) = summary {
                    card = card.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(desc.clone()),
                    );
                }

                for prop in &doc.properties {
                    card = card.child(
                        div()
                            .flex()
                            .flex_row()
                            .justify_between()
                            .gap_3()
                            .text_xs()
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(s.translate_property_label(&prop.label).to_string()),
                            )
                            .child(div().flex_1().text_right().child(prop.value.clone())),
                    );
                }

                if can_install {
                    card = card.child(
                        div().pt_2().child(
                            Button::new("install-plugin-card-btn")
                                .primary()
                                .small()
                                .label(s.install_plugin)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.install_current_plugin(cx);
                                })),
                        ),
                    );
                }

                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .h_full()
                    .items_center()
                    .justify_center()
                    .p_6()
                    .child(card)
                    .into_any_element()
            }
            PreviewBody::Hex {
                lines,
                inspected_bytes,
                total_bytes,
            } => {
                let mut rows = div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .p_4()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_xs()
                    .gap_0();
                for (i, line) in lines.iter().enumerate() {
                    let el: AnyElement = if let Some(h) = self.surface.selection_handles.get(i) {
                        crate::selectable_text::SelectableText::new(
                            h.clone(),
                            line.clone(),
                            Vec::new(),
                            i as u64,
                        )
                        .into_any_element()
                    } else {
                        div().child(line.clone()).into_any_element()
                    };
                    rows = rows.child(div().py(px(1.5)).child(el));
                }
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .w_full()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .h_full()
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
                                    .id("hex-preview-viewport")
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .w_full()
                                    .min_h(px(0.0))
                                    .h_full()
                                    .overflow_y_scroll()
                                    .track_scroll(&self.surface.text.scroll_handle)
                                    .child(rows),
                            )
                            .child(Scrollbar::vertical(&self.surface.text.scroll_handle)),
                    )
                    .child(
                        div()
                            .px_4()
                            .py(px(5.0))
                            .flex_shrink_0()
                            .border_t_1()
                            .border_color(cx.theme().border.opacity(0.35))
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!(
                                "{} · {inspected_bytes} {} {total_bytes} B",
                                s.hex_inspection, s.hex_of
                            )),
                    )
                    .into_any_element()
            }
            PreviewBody::Unsupported { reason } => div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .h_full()
                .items_center()
                .justify_center()
                .p_6()
                .child(Label::new(reason.clone()))
                .into_any_element(),
            PreviewBody::Archive { .. }
            | PreviewBody::Folder { .. }
            | PreviewBody::Redirect { .. } => div()
                .flex()
                .flex_1()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .h_full()
                .items_center()
                .justify_center()
                .p_6()
                .child(Label::new(doc.title.clone()))
                .into_any_element(),
        }
    }

    /// Wraps the center main preview content with an optional split-view close header and a
    /// unified right-click context menu (built-in actions + dynamic plugin `PreviewAction` items).
    pub fn wrap_main_preview_island(
        &self,
        content: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = self.locale.strings();
        let border = cx.theme().border.opacity(0.42);
        let muted = cx.theme().muted_foreground;

        let mut wrapper = div()
            .id("main-preview-island-inner")
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .h_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden();

        if let Some(split_doc) = &self.split.doc {
            let split_name = split_doc.title.clone();
            let split_sub = split_doc.subtitle.clone();
            wrapper = wrapper.child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py(px(5.0))
                    .flex_shrink_0()
                    .bg(cx.theme().secondary.opacity(0.45))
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
                            .child(render_file_icon(&split_name, false, false, cx))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .truncate()
                                    .child(split_name),
                            )
                            .when_some(split_sub, |d, sub| {
                                d.child(div().text_xs().text_color(muted).truncate().child(sub))
                            }),
                    )
                    .child(
                        Button::new("close-split-preview-btn")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Close).w(px(13.0)).h(px(13.0)))
                            .label(s.close_preview)
                            .tooltip(s.tip_close_split)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_split_preview(window, cx);
                            })),
                    ),
            );
        }

        wrapper = wrapper.child(content);

        let weak = cx.weak_entity();
        wrapper
            .context_menu(move |mut menu, window, cx| {
                let Some(view) = weak.upgrade() else {
                    return menu;
                };
                let has_selection = TextSelection::has_selection(window, cx);
                let (
                    s,
                    is_text_like,
                    is_image,
                    is_table,
                    has_table_cell,
                    has_split,
                    active_path,
                    plugin_actions,
                ) = view.read_with(cx, |this, _| {
                    let doc = this.active_doc();
                    let is_text_like = matches!(
                        doc.map(|d| &d.body),
                        Some(
                            PreviewBody::Text { .. }
                                | PreviewBody::Markdown { .. }
                                | PreviewBody::Html { .. }
                                | PreviewBody::Hex { .. }
                        )
                    );
                    let is_image = matches!(doc.map(|d| &d.body), Some(PreviewBody::Image { .. }));
                    let is_table = matches!(doc.map(|d| &d.body), Some(PreviewBody::Table { .. }));
                    let plugin_actions: Vec<(String, String)> = doc
                        .map(|d| {
                            d.actions
                                .iter()
                                .filter(|a| {
                                    matches!(
                                        a.placement,
                                        ActionPlacement::ContextMenu | ActionPlacement::Both
                                    ) && !matches!(
                                        a.id.as_str(),
                                        "copy_text" | "copy_image" | "zoom_reset"
                                    )
                                })
                                .map(|a| (a.id.clone(), a.label.clone()))
                                .collect()
                        })
                        .unwrap_or_default();
                    (
                        this.locale.strings(),
                        is_text_like,
                        is_image,
                        is_table,
                        this.surface.table.selected_cell.is_some(),
                        this.split.doc.is_some(),
                        this.active_display_path(),
                        plugin_actions,
                    )
                });

                if has_selection {
                    let v = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(s.ctx_copy_selection)
                            .icon(IconName::Copy)
                            .on_click(move |_, window, cx| {
                                v.update(cx, |this, cx| {
                                    this.copy_selected_text(window, cx);
                                });
                            }),
                    );
                }

                if is_text_like {
                    let v1 = view.clone();
                    let v2 = view.clone();
                    menu = menu
                        .item(
                            PopupMenuItem::new(s.ctx_copy_all)
                                .icon(IconName::Copy)
                                .on_click(move |_, _window, cx| {
                                    v1.update(cx, |this, cx| this.copy_current(None, cx));
                                }),
                        )
                        .item(PopupMenuItem::new(s.ctx_select_all).on_click(
                            move |_, window, cx| {
                                v2.update(cx, |this, cx| {
                                    this.on_select_all(&SelectAllText, window, cx);
                                });
                            },
                        ));
                }

                if is_image {
                    let v1 = view.clone();
                    let v2 = view.clone();
                    let v3 = view.clone();
                    let v4 = view.clone();
                    let v5 = view.clone();
                    menu = menu
                        .item(
                            PopupMenuItem::new(s.ctx_copy_image)
                                .icon(IconName::Copy)
                                .on_click(move |_, _window, cx| {
                                    v1.update(cx, |this, cx| this.copy_current(None, cx));
                                }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new(s.ctx_zoom_fit).on_click(move |_, _window, cx| {
                                v2.update(cx, |this, cx| this.reset_zoom(cx));
                            }),
                        )
                        .item(
                            PopupMenuItem::new(s.ctx_zoom_100).on_click(move |_, _window, cx| {
                                v3.update(cx, |this, cx| {
                                    if this.surface.image.use_webview_svg {
                                        this.webview.eval_script(
                                            "window.__glimpseSvg && window.__glimpseSvg.setZoomPercent(100);",
                                        );
                                    } else {
                                        this.surface.image.stage.zoom_percent = Some(100);
                                        this.surface.image.stage.pan = (0.0, 0.0);
                                    }
                                    cx.notify();
                                });
                            }),
                        )
                        .item(
                            PopupMenuItem::new(s.ctx_rotate_90)
                                .icon(IconName::RotateCw)
                                .on_click(move |_, window, cx| {
                                    v4.update(cx, |this, cx| this.rotate_image_cw(window, cx));
                                }),
                        )
                        .item(
                            PopupMenuItem::new(s.ctx_checkerboard)
                                .icon(IconName::Grid2x2)
                                .on_click(move |_, _window, cx| {
                                    v5.update(cx, |this, cx| {
                                        this.prefs.image_checkerboard =
                                            !this.prefs.image_checkerboard;
                                        if this.surface.image.use_webview_svg {
                                            this.webview.eval_script(&format!(
                                                "window.__glimpseSvg && window.__glimpseSvg.setCheckerboard({});",
                                                this.prefs.image_checkerboard
                                            ));
                                        }
                                        cx.notify();
                                    });
                                }),
                        );
                }

                if is_table {
                    if has_table_cell {
                        let v1 = view.clone();
                        let v2 = view.clone();
                        menu = menu
                            .item(
                                PopupMenuItem::new(s.ctx_copy_cell)
                                    .icon(IconName::Copy)
                                    .on_click(move |_, _window, cx| {
                                        v1.update(cx, |this, cx| {
                                            this.copy_table_selection_or_all(
                                                TableCopyMode::Cell,
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .item(
                                PopupMenuItem::new(s.ctx_copy_row)
                                    .icon(IconName::Copy)
                                    .on_click(move |_, _window, cx| {
                                        v2.update(cx, |this, cx| {
                                            this.copy_table_selection_or_all(
                                                TableCopyMode::Row,
                                                cx,
                                            );
                                        });
                                    }),
                            );
                    }
                    let v3 = view.clone();
                    menu = menu.item(
                        PopupMenuItem::new(s.ctx_copy_table)
                            .icon(IconName::Copy)
                            .on_click(move |_, _window, cx| {
                                v3.update(cx, |this, cx| {
                                    this.copy_table_selection_or_all(TableCopyMode::All, cx);
                                });
                            }),
                    );
                }

                if let Some(path) = active_path {
                    menu = menu.separator();
                    let p_copy = path.clone();
                    let p_open = path.clone();
                    let p_reveal = path;
                    let v_copy = view.clone();
                    menu = menu
                        .item(
                            PopupMenuItem::new(s.ctx_copy_path)
                                .icon(IconName::Copy)
                                .on_click(move |_, _window, cx| {
                                    v_copy.update(cx, |this, cx| {
                                        this.copy_path_to_clipboard(&p_copy, cx);
                                    });
                                }),
                        )
                        .item(
                            PopupMenuItem::new(s.ctx_open_default)
                                .icon(IconName::ExternalLink)
                                .on_click(move |_, _window, _| {
                                    let _ = native_platform().open_with_default(&p_open);
                                }),
                        )
                        .item(
                            PopupMenuItem::new(s.ctx_reveal_folder)
                                .icon(IconName::FolderOpen)
                                .on_click(move |_, _window, _| {
                                    reveal_in_folder(&p_reveal);
                                }),
                        );
                }

                if has_split {
                    let v_close = view.clone();
                    menu = menu.separator().item(
                        PopupMenuItem::new(s.ctx_close_split)
                            .icon(IconName::Close)
                            .on_click(move |_, window, cx| {
                                v_close.update(cx, |this, cx| {
                                    this.close_split_preview(window, cx);
                                });
                            }),
                    );
                }

                if !plugin_actions.is_empty() {
                    menu = menu.separator();
                    for (act_id, act_label) in plugin_actions {
                        let v_act = view.clone();
                        menu = menu.item(PopupMenuItem::new(act_label).on_click(
                            move |_, window, cx| {
                                v_act.update(cx, |this, cx| {
                                    this.run_plugin_action(&act_id, window, cx);
                                });
                            },
                        ));
                    }
                }

                menu
            })
            .into_any_element()
    }

    fn build_toc_sidebar_pane(
        &self,
        blocks: &[MarkdownBlock],
        cx: &mut Context<Self>,
    ) -> IslandPane {
        let e_jump = cx.weak_entity();
        let toc_el = render_toc_island(
            blocks,
            self.surface.rich.active_heading_block,
            &self.surface.rich.toc_scroll_handle,
            self.locale.strings(),
            move |block_idx| {
                let entity = e_jump.clone();
                Box::new(move |_, _, cx| {
                    if let Some(view) = entity.upgrade() {
                        view.update(cx, |this, cx| {
                            this.surface.rich.active_heading_block = Some(block_idx);
                            this.surface
                                .rich
                                .rich_scroll_handle
                                .scroll_to_top_of_item(block_idx);
                            cx.notify();
                        });
                    }
                })
            },
            cx,
        );
        IslandPane::left_sidebar(
            PANE_MD_TOC,
            self.pane_width(PANE_MD_TOC, 214.0),
            150.0,
            420.0,
            toc_el,
        )
    }

    fn render_error_panel_for(&self, err: &PreviewErrorInfo, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();
        let err_for_copy = err.clone();
        let e_copy = cx.weak_entity();
        let on_copy_log: ErrorActionHandler = Box::new(move |_, _window, cx| {
            if let Some(view) = e_copy.upgrade() {
                view.update(cx, |this, cx| {
                    if this.error_info.is_some() {
                        this.copy_error_log(cx);
                    } else {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            err_for_copy.to_markdown_report(),
                        ));
                        this.status_notice =
                            Some(this.locale.strings().toast_error_log_copied.into());
                        cx.notify();
                    }
                });
            }
        });

        let on_open_issue = err.issue_url().map(|url| {
            let e_issue = cx.weak_entity();
            let cb: ErrorActionHandler = Box::new(move |_, _window, cx| {
                if let Some(view) = e_issue.upgrade() {
                    view.update(cx, |this, cx| {
                        if this.error_info.is_some() {
                            this.open_error_issue_url(cx);
                        } else if native_platform().open_url(&url).is_err() {
                            this.status_notice =
                                Some(this.locale.strings().toast_open_issue_failed.into());
                            cx.notify();
                        }
                    });
                }
            });
            cb
        });

        let can_hex = err.can_fallback_hex
            && err
                .target_path
                .as_ref()
                .or_else(|| self.current_path())
                .is_some_and(|p| p.is_file());
        let on_view_hex = can_hex.then(|| {
            let e_hex = cx.weak_entity();
            let cb: ErrorActionHandler = Box::new(move |_, window, cx| {
                if let Some(view) = e_hex.upgrade() {
                    view.update(cx, |this, cx| {
                        this.open_current_as_hex(window, cx);
                    });
                }
            });
            cb
        });

        let has_retry_target = err
            .target_path
            .as_ref()
            .or_else(|| self.current_path())
            .is_some();
        let on_retry = has_retry_target.then(|| {
            let e_retry = cx.weak_entity();
            let cb: ErrorActionHandler = Box::new(move |_, window, cx| {
                if let Some(view) = e_retry.upgrade() {
                    view.update(cx, |this, cx| {
                        this.load_current(window, cx);
                        cx.notify();
                    });
                }
            });
            cb
        });

        render_error_panel(
            err,
            &self.error_scroll_handle,
            s,
            ErrorPanelCallbacks {
                on_copy_log,
                on_open_issue,
                on_view_hex,
                on_retry,
            },
            cx,
        )
    }

    /// Assembles all visible floating [`IslandPane`] cards into the universal draggable Islands workspace.
    pub fn render_workspace_islands(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();

        if let Some(err) = &self.error_info {
            let err_card = self.render_error_panel_for(err, cx);
            return self.mount_islands(vec![IslandPane::center("error", err_card)], cx);
        }

        let Some(doc) = &self.document else {
            if let Some((name, size, is_dir)) = &self.loading_target {
                let mut loading_card = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .w_full()
                    .h_full()
                    .items_center()
                    .justify_center()
                    .p_6()
                    .gap_2()
                    .child(render_file_icon(name, *is_dir, false, cx))
                    .child(
                        div()
                            .text_base()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name.clone()),
                    );
                if !is_dir {
                    loading_card = loading_card.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{} · {}", format_bytes(*size), s.loading_preview)),
                    );
                } else {
                    loading_card = loading_card.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(s.loading_preview),
                    );
                }
                return self.mount_islands(
                    vec![IslandPane::center(
                        "loading",
                        loading_card.into_any_element(),
                    )],
                    cx,
                );
            }

            let empty_card = div()
                .flex()
                .flex_col()
                .flex_1()
                .w_full()
                .h_full()
                .items_center()
                .justify_center()
                .p_6()
                .gap_2()
                .child(
                    div()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Glimpse"),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(s.empty_prompt),
                )
                .into_any_element();
            return self.mount_islands(vec![IslandPane::center("empty", empty_card)], cx);
        };

        let mut panes: Vec<IslandPane> = Vec::new();
        let has_split = self.split.doc.is_some();

        // 1. Optional Left Container Tree Island (Folder or Archive)
        match &doc.body {
            PreviewBody::Folder {
                entries,
                file_count,
                dir_count,
                total_bytes,
                truncated,
            } => {
                let root_path = self
                    .current_path()
                    .cloned()
                    .unwrap_or_else(|| PathBuf::from("."));
                let e_toggle = cx.weak_entity();
                let e_select = cx.weak_entity();
                let e_sort = cx.weak_entity();
                let empty_search = SearchMatcher::default();
                let tree_search = if has_split {
                    &empty_search
                } else {
                    &self.search.matcher
                };
                let tree_el = render_folder_view(
                    FolderViewProps {
                        root_path: &root_path,
                        entries,
                        children_cache: &self.container.folder_children_cache,
                        expanded_dirs: &self.container.expanded_folder_dirs,
                        selected_file: self.split.selected_file.as_deref(),
                        compact_sidebar: has_split,
                        sort: self.container.folder_sort,
                        file_count: *file_count,
                        dir_count: *dir_count,
                        total_bytes: *total_bytes,
                        truncated: *truncated,
                        search: tree_search,
                        strings: s,
                    },
                    move |dir_path| {
                        let entity = e_toggle.clone();
                        Box::new(move |_, window, cx| {
                            if let Some(view) = entity.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.toggle_folder_dir(dir_path.clone(), window, cx);
                                });
                            }
                        })
                    },
                    move |file_path| {
                        let entity = e_select.clone();
                        Box::new(move |_, window, cx| {
                            if let Some(view) = entity.upgrade() {
                                view.update(cx, |this, cx| {
                                    this.open_folder_file_in_split(file_path.clone(), window, cx);
                                });
                            }
                        })
                    },
                    move |col, _window, cx| {
                        if let Some(view) = e_sort.upgrade() {
                            view.update(cx, |this, cx| {
                                this.container.folder_sort = this.container.folder_sort.toggle(col);
                                cx.notify();
                            });
                        }
                    },
                    cx,
                );

                if !has_split {
                    panes.push(IslandPane::center("folder-full", tree_el));
                } else if self.split.show_tree_sidebar {
                    panes.push(IslandPane::left_sidebar(
                        PANE_FOLDER_TREE,
                        self.pane_width(PANE_FOLDER_TREE, 248.0),
                        160.0,
                        480.0,
                        tree_el,
                    ));
                }
            }
            PreviewBody::Archive {
                format,
                entries,
                total_entries,
                total_uncompressed,
                truncated,
                ..
            } => {
                let e_toggle = cx.weak_entity();
                let e_open = cx.weak_entity();
                let e_exp = cx.weak_entity();
                let e_col = cx.weak_entity();
                let empty_search = SearchMatcher::default();
                let tree_search = if has_split {
                    &empty_search
                } else {
                    &self.search.matcher
                };
                let tree_el = render_archive_view(
                    ArchiveViewProps {
                        archive_title: &doc.title,
                        format,
                        entries,
                        cached_tree: self.container.cached_archive_tree.as_ref(),
                        total_entries: *total_entries,
                        total_uncompressed: *total_uncompressed,
                        truncated: *truncated,
                        search: tree_search,
                        expanded_dirs: &self.container.expanded_archive_dirs,
                        selected_entry: self.split.selected_archive_entry.as_deref(),
                        compact_sidebar: has_split,
                        strings: s,
                    },
                    ArchiveCallbacks {
                        on_toggle_dir: move |dir_path| {
                            let entity = e_toggle.clone();
                            Box::new(move |_, _, cx| {
                                if let Some(view) = entity.upgrade() {
                                    view.update(cx, |this, cx| {
                                        this.toggle_archive_dir(dir_path.clone(), cx);
                                    });
                                }
                            })
                        },
                        on_open_entry: move |entry_path, _row_idx| {
                            let entity = e_open.clone();
                            Box::new(move |_, window, cx| {
                                if let Some(view) = entity.upgrade() {
                                    view.update(cx, |this, cx| {
                                        this.open_archive_entry_in_split(
                                            entry_path.clone(),
                                            window,
                                            cx,
                                        );
                                    });
                                }
                            })
                        },
                        on_expand_all: move |_, _, cx| {
                            if let Some(view) = e_exp.upgrade() {
                                view.update(cx, |this, cx| this.expand_all_archive_dirs(cx));
                            }
                        },
                        on_collapse_all: move |_, _, cx| {
                            if let Some(view) = e_col.upgrade() {
                                view.update(cx, |this, cx| this.collapse_all_archive_dirs(cx));
                            }
                        },
                    },
                    cx,
                );

                if !has_split {
                    panes.push(IslandPane::center("archive-full", tree_el));
                } else if self.split.show_tree_sidebar {
                    panes.push(IslandPane::left_sidebar(
                        PANE_ARCHIVE_TREE,
                        self.pane_width(PANE_ARCHIVE_TREE, 256.0),
                        160.0,
                        500.0,
                        tree_el,
                    ));
                }
            }
            _ => {}
        }

        // 2. Active Document Auxiliary Islands (Markdown/HTML TOC, PDF Thumbnails/Outlines) + Main Center Island
        let active_doc_for_main = if has_split {
            self.split.doc.as_ref()
        } else if !self.is_split_container() {
            Some(doc)
        } else {
            None
        };

        if let Some(active) = active_doc_for_main {
            match &active.body {
                PreviewBody::Markdown { blocks, .. }
                    if !self.surface.rich.markdown_source_mode && self.surface.rich.show_toc =>
                {
                    panes.push(self.build_toc_sidebar_pane(blocks, cx));
                }
                PreviewBody::Html { blocks, .. }
                    if self.surface.rich.html_mode == HtmlViewMode::Fast
                        && self.surface.rich.show_toc =>
                {
                    panes.push(self.build_toc_sidebar_pane(blocks, cx));
                }
                PreviewBody::Pdf {
                    pages, outlines, ..
                } if self.surface.pdf.show_nav => {
                    let scroll_y: f32 = (-self.surface.pdf.scroll_handle.offset().y).into();
                    let vp_h: f32 = self.surface.pdf.scroll_handle.bounds().size.height.into();
                    let visible_range = compute_pdf_visible_page_range(
                        pages,
                        self.surface.pdf.zoom_percent,
                        scroll_y,
                        vp_h.max(120.0),
                    );
                    let e_tab = cx.weak_entity();
                    let e_page = cx.weak_entity();
                    let e_scrub = cx.weak_entity();
                    let nav_bounds_cell = self.surface.pdf.nav_bounds.clone();
                    let nav_el = render_pdf_nav_island(
                        PdfNavProps {
                            pages,
                            cached_pages: &self.surface.pdf.cached_pages,
                            outlines,
                            active_page: self.surface.pdf.active_page,
                            visible_page_range: visible_range,
                            nav_tab: self.surface.pdf.nav_tab,
                            nav_scroll_handle: &self.surface.pdf.nav_scroll_handle,
                            nav_bounds: self.surface.pdf.nav_bounds.get(),
                            strings: s,
                        },
                        PdfNavCallbacks {
                            on_select_tab: move |tab, _window, cx| {
                                if let Some(view) = e_tab.upgrade() {
                                    view.update(cx, |this, cx| {
                                        this.surface.pdf.nav_tab = tab;
                                        cx.notify();
                                    });
                                }
                            },
                            on_select_page: move |page_idx, _window, cx| {
                                if let Some(view) = e_page.upgrade() {
                                    view.update(cx, |this, cx| {
                                        this.jump_to_pdf_page(page_idx, cx);
                                    });
                                }
                            },
                            on_nav_bounds: move |bounds| {
                                nav_bounds_cell.set(Some(bounds));
                            },
                            on_scrub_page_fraction: move |page_f, _window, cx| {
                                if let Some(view) = e_scrub.upgrade() {
                                    view.update(cx, |this, cx| {
                                        this.scrub_pdf_to_page_fraction(page_f, cx);
                                    });
                                }
                            },
                        },
                        cx,
                    );
                    panes.push(IslandPane::left_sidebar(
                        PANE_PDF_NAV,
                        self.pane_width(PANE_PDF_NAV, 188.0),
                        148.0,
                        360.0,
                        nav_el,
                    ));
                }
                _ => {}
            }

            let raw_body = self.render_document_body(active, cx);
            let main_island = self.wrap_main_preview_island(raw_body, cx);
            panes.push(IslandPane::center("main-preview", main_island));
        }

        // 3. Optional Right Spotter File Inspector Island
        if let Some(inspector) = self.render_spotter_island_body(cx) {
            panes.push(IslandPane::right_sidebar(
                PANE_INSPECTOR,
                self.pane_width(PANE_INSPECTOR, 260.0),
                190.0,
                460.0,
                inspector,
            ));
        }

        self.mount_islands(panes, cx)
    }

    pub fn mount_islands(&self, panes: Vec<IslandPane>, cx: &mut Context<Self>) -> AnyElement {
        let e_resize = cx.weak_entity();
        render_island_workspace(
            panes,
            self.active_resize.map(|r| r.pane_id),
            move |pane_id, start_w, min_w, max_w, side, start_x, _window, cx| {
                if let Some(view) = e_resize.upgrade() {
                    view.update(cx, |this, cx| {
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
                }
            },
            cx,
        )
    }

    pub fn render_spotter_island_body(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.prefs.show_spotter {
            return None;
        }
        let doc = self.active_doc()?;
        let s = self.locale.strings();
        let border = cx.theme().border.opacity(0.4);
        let muted = cx.theme().muted_foreground;

        let mut rows = div().flex().flex_col().w_full().p_3().gap_1();

        for item in &doc.properties {
            if item.label.eq_ignore_ascii_case("Path") {
                continue;
            }
            let display_val = if item.value.contains('\\') || item.value.contains('/') {
                item.value
                    .replace('\\', "\\\u{200B}")
                    .replace('/', "/\u{200B}")
            } else {
                item.value.clone()
            };
            rows = rows.child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .gap_0()
                    .py_1()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(s.translate_property_label(&item.label).to_string()),
                    )
                    .child(div().w_full().text_xs().child(display_val)),
            );
        }

        if let Some(path) = self.active_display_path() {
            let path_for_copy = path.clone();
            let display_path = path.to_string_lossy().into_owned();
            let wrappable_path = display_path
                .replace('\\', "\\\u{200B}")
                .replace('/', "/\u{200B}");

            rows = rows.child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .gap_1()
                    .py_1()
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .w_full()
                            .child(div().text_xs().text_color(muted).child(s.prop_path))
                            .child(
                                toolbar_icon_btn(
                                    "copy-inspector-path",
                                    IconName::Copy,
                                    s.tip_copy_path,
                                    false,
                                    false,
                                    cx,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.copy_path_to_clipboard(&path_for_copy, cx);
                                    },
                                )),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .p(px(6.0))
                            .rounded_md()
                            .bg(cx.theme().secondary.opacity(0.55))
                            .border_1()
                            .border_color(border.opacity(0.7))
                            .text_xs()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(wrappable_path),
                    ),
            );
        }

        let panel = div()
            .flex()
            .flex_col()
            .w_full()
            .h_full()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .px_3()
                    .py_2()
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Icon::new(IconName::Info)
                            .w(px(13.0))
                            .h(px(13.0))
                            .text_color(muted),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(muted)
                            .child(s.inspector_title),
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
                            .id("spotter-sidebar-viewport")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .w_full()
                            .min_h(px(0.0))
                            .h_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.inspector_scroll_handle)
                            .child(rows),
                    )
                    .child(Scrollbar::vertical(&self.inspector_scroll_handle)),
            );

        Some(panel.into_any_element())
    }
}
