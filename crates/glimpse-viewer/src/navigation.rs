use std::{
    path::Path,
    time::{Duration, Instant},
};

use glimpse_core::PreviewBody;
use glimpse_platform::{PlatformBridge, native_platform};
use gpui_kit::{base::TextSelection, component::input::Escape as InputEscape, *};

use crate::{
    CopyCurrent, Dismiss, GoToLine, NextFile, OpenCurrent, PrevFile, SelectAllText, SpaceDismiss,
    TogglePin, ToggleSearch, ToggleSpotter, ToggleWordWrap, ZoomIn, ZoomOut, ZoomReset,
    state::{GlimpseViewer, LightboxState, TableCopyMode},
    views::{
        SearchMatcher,
        image_view::{IMAGE_ZOOM_STEPS, ImageStageState, to_gpui_image_format},
        pdf_view::{PDF_CARD_GAP_Y, PDF_VIEWPORT_PAD_Y, PdfNavTab, pdf_page_card_height},
        text_view::{
            DEFAULT_TEXT_FONT_SIZE, MAX_TEXT_FONT_SIZE, MIN_TEXT_FONT_SIZE, TEXT_FONT_ZOOM_STEP,
            TEXT_LIST_PAD_Y, text_layout_metrics,
        },
    },
};

impl GlimpseViewer {
    pub fn jump_to_pdf_page(&mut self, page_idx: usize, cx: &mut Context<Self>) {
        let Some(doc) = self.active_doc() else {
            return;
        };
        let PreviewBody::Pdf { pages, .. } = &doc.body else {
            return;
        };
        if pages.is_empty() {
            return;
        }
        let clamped = page_idx.min(pages.len().saturating_sub(1));
        self.surface.pdf.active_page = clamped;
        self.surface.pdf.programmatic_scroll_until =
            Some(Instant::now() + Duration::from_millis(250));
        self.surface
            .pdf
            .scroll_handle
            .scroll_to_top_of_item(clamped);
        if self.surface.pdf.show_nav && self.surface.pdf.nav_tab == PdfNavTab::Thumbnails {
            self.surface.pdf.nav_scroll_handle.scroll_to_item(clamped);
        }
        self.last_scroll_activity = Some(Instant::now());
        cx.notify();
    }

    /// Scrubs the continuous PDF viewport smoothly to center on a fractional page position
    /// (VS Code minimap-style continuous drag across the left PDF thumbnail rail).
    pub fn scrub_pdf_to_page_fraction(&mut self, center_page_f: f32, cx: &mut Context<Self>) {
        let Some(doc) = self.active_doc().cloned() else {
            return;
        };
        let PreviewBody::Pdf { pages, .. } = &doc.body else {
            return;
        };
        if pages.is_empty() {
            return;
        }

        let clamped = center_page_f.clamp(0.0, pages.len() as f32);
        let mut cursor_y = PDF_VIEWPORT_PAD_Y;
        let mut target_y = PDF_VIEWPORT_PAD_Y;
        for (idx, meta) in pages.iter().enumerate() {
            let card_h = pdf_page_card_height(meta, self.surface.pdf.zoom_percent);
            if clamped <= (idx + 1) as f32 || idx + 1 == pages.len() {
                let local = (clamped - idx as f32).clamp(0.0, 1.0);
                target_y = cursor_y + local * card_h;
                break;
            }
            cursor_y += card_h + PDF_CARD_GAP_Y;
        }

        let vp_h: f32 = self.surface.pdf.scroll_handle.bounds().size.height.into();
        let max_off: f32 = self.surface.pdf.scroll_handle.max_offset().y.into();
        let next_scroll_y = (target_y - vp_h * 0.5).clamp(0.0, max_off.max(0.0));
        let cur_x = self.surface.pdf.scroll_handle.offset().x;
        self.surface
            .pdf
            .scroll_handle
            .set_offset(point(cur_x, px(-next_scroll_y)));
        self.surface.pdf.last_scroll_y = next_scroll_y;
        self.surface.pdf.active_page =
            (clamped.floor() as usize).min(pages.len().saturating_sub(1));
        self.surface.pdf.programmatic_scroll_until =
            Some(Instant::now() + Duration::from_millis(120));
        self.last_scroll_activity = Some(Instant::now());
        cx.notify();
    }

    pub fn switch_pdf_page(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(doc) = self.active_doc() else {
            return;
        };
        let PreviewBody::Pdf { pages, .. } = &doc.body else {
            return;
        };
        if pages.len() <= 1 {
            return;
        }
        let next = (self.surface.pdf.active_page as isize + delta)
            .clamp(0, pages.len().saturating_sub(1) as isize) as usize;
        self.jump_to_pdf_page(next, cx);
    }

    /// Zooms the continuous PDF stream while preserving the user's current reading position.
    pub fn zoom_pdf(&mut self, direction: isize, cx: &mut Context<Self>) {
        let old_max: f32 = self.surface.pdf.scroll_handle.max_offset().y.into();
        let old_off: f32 = (-self.surface.pdf.scroll_handle.offset().y).into();
        let ratio = if old_max > 1.0 {
            (old_off / old_max).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let current = self.surface.pdf.zoom_percent.unwrap_or(100);
        let next = if direction > 0 {
            IMAGE_ZOOM_STEPS
                .iter()
                .copied()
                .find(|&step| step > current)
                .unwrap_or(*IMAGE_ZOOM_STEPS.last().unwrap_or(&400))
        } else {
            IMAGE_ZOOM_STEPS
                .iter()
                .rev()
                .copied()
                .find(|&step| step < current)
                .unwrap_or(*IMAGE_ZOOM_STEPS.first().unwrap_or(&25))
        };
        if next == current && self.surface.pdf.zoom_percent.is_some() {
            return;
        }

        self.surface.pdf.zoom_percent = Some(next);
        self.surface.pdf.programmatic_scroll_until =
            Some(Instant::now() + Duration::from_millis(200));

        if let Some(doc) = self.active_doc()
            && let PreviewBody::Pdf { pages, .. } = &doc.body
            && !pages.is_empty()
        {
            let total_h: f32 = PDF_VIEWPORT_PAD_Y * 2.0
                + pages
                    .iter()
                    .map(|m| pdf_page_card_height(m, Some(next)))
                    .sum::<f32>()
                + PDF_CARD_GAP_Y * (pages.len().saturating_sub(1) as f32);
            let vp_h: f32 = self.surface.pdf.scroll_handle.bounds().size.height.into();
            let est_max = (total_h - vp_h).max(0.0);
            let cur_x = self.surface.pdf.scroll_handle.offset().x;
            self.surface
                .pdf
                .scroll_handle
                .set_offset(point(cur_x, px(-(ratio * est_max))));
        }

        cx.notify();
    }

    /// Zooms the main image (or PDF) anchored at `cursor_pos` using the shared [`ImageStageState`].
    pub fn zoom_image_at(
        &mut self,
        direction: isize,
        cursor_pos: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let Some(doc) = self.active_doc() else {
            return;
        };
        let (raw_w, raw_h) = match &doc.body {
            PreviewBody::Image { width, height, .. } => {
                (width.unwrap_or(800), height.unwrap_or(600))
            }
            PreviewBody::Pdf { .. } => {
                self.zoom_pdf(direction, cx);
                return;
            }
            _ => return,
        };
        let (img_w, img_h) = if self.surface.image.parsed_svg.is_some()
            && self.surface.image.rotation_quarters % 2 == 1
        {
            (raw_h, raw_w)
        } else {
            (raw_w, raw_h)
        };

        if self.surface.image.use_webview_svg {
            self.webview.eval_script(&format!(
                "window.__glimpseSvg && window.__glimpseSvg.zoomBy({direction});"
            ));
            cx.notify();
            return;
        }
        self.surface
            .image
            .stage
            .zoom_at(img_w, img_h, direction, cursor_pos);
        cx.notify();
    }

    pub fn zoom_lightbox_at(
        &mut self,
        direction: isize,
        cursor_pos: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(lb) = &mut self.surface.lightbox else {
            return;
        };
        lb.stage
            .zoom_at(lb.width, lb.height, direction, Some(cursor_pos));
        cx.notify();
    }

    pub fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.surface.image.stage.reset();
        self.surface.pdf.zoom_percent = None;
        if self.surface.image.use_webview_svg {
            self.webview
                .eval_script("window.__glimpseSvg && window.__glimpseSvg.reset();");
        }
        cx.notify();
    }

    /// Adjusts source-text font size (`delta == 0` resets to `DEFAULT_TEXT_FONT_SIZE`) while
    /// preserving the current vertical reading offset proportionally across row-height changes.
    pub fn adjust_text_font_size(&mut self, delta: i8, cx: &mut Context<Self>) {
        let old_size = self.prefs.text_font_size;
        let next_size = if delta == 0 {
            DEFAULT_TEXT_FONT_SIZE
        } else {
            (old_size + (delta as f32) * TEXT_FONT_ZOOM_STEP)
                .clamp(MIN_TEXT_FONT_SIZE, MAX_TEXT_FONT_SIZE)
        };
        if (next_size - old_size).abs() < 0.01 {
            return;
        }
        let (old_row_h, _, _) = text_layout_metrics(old_size);
        let (new_row_h, _, _) = text_layout_metrics(next_size);
        let old_y: f32 = (-self.surface.text.scroll_handle.offset().y).into();
        let new_y = ((old_y - TEXT_LIST_PAD_Y).max(0.0) * (new_row_h / old_row_h)
            + TEXT_LIST_PAD_Y)
            .max(0.0);
        self.prefs.text_font_size = next_size;
        self.surface.text.scroll_handle.set_offset(point(
            self.surface.text.scroll_handle.offset().x,
            px(-new_y),
        ));
        self.surface.text.last_scroll_y = new_y;
        self.last_scroll_activity = Some(Instant::now());
        cx.notify();
    }

    pub fn open_inline_image_lightbox(
        &mut self,
        key: String,
        caption: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(loaded) = self.surface.rich.inline_images.get(&key) {
            self.webview.hide();
            self.surface.lightbox = Some(LightboxState {
                image: loaded.image.clone(),
                caption,
                width: loaded.width,
                height: loaded.height,
                stage: ImageStageState::default(),
            });
            cx.notify();
        }
    }

    pub fn navigate_delta(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(doc) = self.active_doc()
            && matches!(doc.body, PreviewBody::Pdf { ref pages, .. } if pages.len() > 1)
        {
            self.switch_pdf_page(delta, cx);
            return;
        }
        if self.paths.len() <= 1 {
            return;
        }
        let len = self.paths.len() as isize;
        let next = (self.current_index as isize + delta).rem_euclid(len) as usize;
        if next != self.current_index {
            self.current_index = next;
            self.load_current(window, cx);
            cx.notify();
        }
    }

    pub fn copy_path_to_clipboard(&mut self, path: &Path, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(
            path.to_string_lossy().into_owned(),
        ));
        self.status_notice = Some(self.locale.strings().toast_path_copied.into());
        cx.notify();
    }

    pub fn copy_table_selection_or_all(&mut self, mode: TableCopyMode, cx: &mut Context<Self>) {
        let Some(doc) = self.active_doc().cloned() else {
            return;
        };
        let PreviewBody::Table { sheets, .. } = &doc.body else {
            return;
        };
        let Some(sheet) = sheets
            .get(self.surface.table.active_sheet)
            .or_else(|| sheets.first())
        else {
            return;
        };
        let s = self.locale.strings();
        match mode {
            TableCopyMode::Cell => {
                if let Some((r, c)) = self.surface.table.selected_cell
                    && let Some(val) = sheet.rows.get(r).and_then(|row| row.get(c))
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(val.clone()));
                    self.status_notice = Some(s.toast_cell_copied.into());
                    cx.notify();
                }
            }
            TableCopyMode::Row => {
                if let Some((r, _)) = self.surface.table.selected_cell
                    && let Some(row) = sheet.rows.get(r)
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(row.join("\t")));
                    self.status_notice = Some(s.toast_row_copied.into());
                    cx.notify();
                }
            }
            TableCopyMode::All => {
                let mut out = String::new();
                if !sheet.headers.is_empty() {
                    out.push_str(&sheet.headers.join("\t"));
                    out.push('\n');
                }
                for row in &sheet.rows {
                    out.push_str(&row.join("\t"));
                    out.push('\n');
                }
                cx.write_to_clipboard(ClipboardItem::new_string(out));
                self.status_notice = Some(s.toast_table_copied.into());
                cx.notify();
            }
        }
    }

    pub fn copy_selected_text(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let sel = TextSelection::selected_text(window, cx);
        if !sel.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(sel));
            self.status_notice = Some(self.locale.strings().toast_selection_copied.into());
            cx.notify();
            return true;
        }
        false
    }

    pub fn copy_current(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        // 1. If user triggered Ctrl+A on a virtualized source text document, copy the full text
        //    rather than only the currently mounted virtual viewport lines.
        if self.surface.text.selected_all
            && let Some(doc) = self.active_doc().cloned()
            && let Some((content, _)) = self.active_source_text(&doc)
        {
            cx.write_to_clipboard(ClipboardItem::new_string(content.to_string()));
            self.status_notice = Some(self.locale.strings().toast_text_copied.into());
            cx.notify();
            return;
        }

        // 2. If the user dragged a text selection, copy the exact selected text first!
        if let Some(win) = window
            && self.copy_selected_text(win, cx)
        {
            return;
        }

        // 3. If the image Lightbox is open, copy the lightbox image
        if let Some(lb) = &self.surface.lightbox {
            cx.write_to_clipboard(ClipboardItem::new_image(lb.image.as_ref()));
            self.status_notice = Some(self.locale.strings().toast_image_copied.into());
            cx.notify();
            return;
        }

        // 4. If the Error Diagnostic Panel is displayed, copy the Markdown diagnostic report
        if self.error_info.is_some() {
            self.copy_error_log(cx);
            return;
        }

        let Some(doc) = self.active_doc().cloned() else {
            return;
        };
        let s = self.locale.strings();

        match &doc.body {
            PreviewBody::Image {
                format,
                encoded_bytes,
                ..
            } => {
                if let Some(img) = &self.surface.image.cached_image {
                    cx.write_to_clipboard(ClipboardItem::new_image(img.as_ref()));
                } else {
                    let img =
                        Image::from_bytes(to_gpui_image_format(*format), encoded_bytes.clone());
                    cx.write_to_clipboard(ClipboardItem::new_image(&img));
                }
                self.status_notice = Some(s.toast_image_copied.into());
                cx.notify();
            }
            PreviewBody::Pdf { .. } => {
                if let Some(img) = self
                    .surface
                    .pdf
                    .cached_pages
                    .get(self.surface.pdf.active_page)
                    .or_else(|| self.surface.pdf.cached_pages.first())
                {
                    cx.write_to_clipboard(ClipboardItem::new_image(img.as_ref()));
                    self.status_notice = Some(s.toast_pdf_copied.into());
                    cx.notify();
                }
            }
            PreviewBody::Text { content, .. } => {
                let txt = self
                    .active_source_text(&doc)
                    .map(|(t, _)| t.to_string())
                    .unwrap_or_else(|| content.clone());
                cx.write_to_clipboard(ClipboardItem::new_string(txt));
                self.status_notice = Some(s.toast_text_copied.into());
                cx.notify();
            }
            PreviewBody::Markdown { raw_markdown, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_string(raw_markdown.clone()));
                self.status_notice = Some(s.toast_md_copied.into());
                cx.notify();
            }
            PreviewBody::Html {
                raw_html, link_url, ..
            } => {
                let txt = self
                    .active_source_text(&doc)
                    .map(|(t, _)| t.to_string())
                    .unwrap_or_else(|| {
                        link_url.as_deref().unwrap_or(raw_html.as_str()).to_string()
                    });
                cx.write_to_clipboard(ClipboardItem::new_string(txt));
                self.status_notice = Some(s.toast_text_copied.into());
                cx.notify();
            }
            PreviewBody::Hex { lines, .. } => {
                cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")));
                self.status_notice = Some(s.toast_hex_copied.into());
                cx.notify();
            }
            PreviewBody::Table { .. } => {
                if self.surface.table.selected_cell.is_some() {
                    self.copy_table_selection_or_all(TableCopyMode::Cell, cx);
                } else {
                    self.copy_table_selection_or_all(TableCopyMode::All, cx);
                }
            }
            _ => {
                if let Some(path) = self.active_display_path() {
                    self.copy_path_to_clipboard(&path, cx);
                }
            }
        }
    }

    pub fn is_any_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        self.search.input.focus_handle(cx).is_focused(window)
            || self.goto_line.input.focus_handle(cx).is_focused(window)
            || self.font_sample_input.focus_handle(cx).is_focused(window)
    }

    pub fn is_any_ime_composing(&self, cx: &App) -> bool {
        self.search.input.read(cx).is_composing()
            || self.goto_line.input.read(cx).is_composing()
            || self.font_sample_input.read(cx).is_composing()
    }

    pub fn rebuild_search(&mut self, cx: &mut Context<Self>) {
        self.search.matcher = SearchMatcher::compile(&self.search.query, self.search.options);
        self.search.active_match = 0;
        self.refresh_search_matches();
        self.rebuild_prepared_text_cache();
        self.scroll_to_active_search_match();
        cx.notify();
    }

    pub fn refresh_search_matches(&mut self) {
        if !self.search.matcher.is_active() {
            self.search.match_positions.clear();
            self.search.active_match = 0;
            return;
        }
        let Some(doc) = self.active_doc() else {
            self.search.match_positions.clear();
            self.search.active_match = 0;
            return;
        };

        let mut positions = Vec::new();
        if let Some((content, _)) = self.active_source_text(doc) {
            for (idx, line) in content.lines().enumerate() {
                if self.search.matcher.is_match(line) {
                    positions.push(idx);
                }
            }
        } else {
            match &doc.body {
                PreviewBody::Markdown { blocks, .. } | PreviewBody::Html { blocks, .. } => {
                    for (idx, block) in blocks.iter().enumerate() {
                        if self.search.matcher.is_match(&block.plain_text()) {
                            positions.push(idx);
                        }
                    }
                }
                PreviewBody::Folder { entries, .. } => {
                    for (idx, entry) in entries.iter().enumerate() {
                        if self.search.matcher.is_match(&entry.name) {
                            positions.push(idx);
                        }
                    }
                }
                PreviewBody::Archive { entries, .. } => {
                    for (idx, entry) in entries.iter().enumerate() {
                        if self.search.matcher.is_match(&entry.path) {
                            positions.push(idx);
                        }
                    }
                }
                PreviewBody::Table { sheets, .. } => {
                    if let Some(sheet) = sheets
                        .get(self.surface.table.active_sheet)
                        .or_else(|| sheets.first())
                    {
                        for (idx, row) in sheet.rows.iter().enumerate() {
                            if row.iter().any(|c| self.search.matcher.is_match(c)) {
                                positions.push(idx);
                            }
                        }
                    }
                }
                _ => {}
            }
        }

        self.search.match_positions = positions;
        if self.search.match_positions.is_empty()
            || self.search.active_match >= self.search.match_positions.len()
        {
            self.search.active_match = 0;
        }
    }

    pub fn active_search_target_index(&self) -> Option<usize> {
        self.search
            .match_positions
            .get(self.search.active_match)
            .copied()
    }

    pub fn step_search_match(&mut self, delta: isize, cx: &mut Context<Self>) {
        let total = self.search.match_positions.len();
        if total == 0 {
            return;
        }
        let next =
            ((self.search.active_match as isize + delta).rem_euclid(total as isize)) as usize;
        self.search.active_match = next;
        self.scroll_to_active_search_match();
        cx.notify();
    }

    pub fn scroll_to_active_search_match(&self) {
        let Some(target_idx) = self.active_search_target_index() else {
            return;
        };
        let Some(doc) = self.active_doc() else {
            return;
        };

        if self.active_source_text(doc).is_some() {
            let max_off: f32 = self.surface.text.scroll_handle.max_offset().y.into();
            if max_off > 1.0 {
                let vp_h: f32 = self.surface.text.scroll_handle.bounds().size.height.into();
                let (row_h, _, _) = text_layout_metrics(self.prefs.text_font_size);
                let visual_idx = if self.prefs.word_wrap {
                    self.surface
                        .text
                        .prepared
                        .as_ref()
                        .and_then(|p| p.visual_row_for_logical_line(target_idx))
                        .unwrap_or(target_idx)
                } else {
                    target_idx
                };
                let exact_y = TEXT_LIST_PAD_Y + (visual_idx as f32 + 0.5) * row_h;
                let target_y = (exact_y - vp_h * 0.35).clamp(0.0, max_off);
                self.surface.text.scroll_handle.set_offset(point(
                    self.surface.text.scroll_handle.offset().x,
                    px(-target_y),
                ));
            }
            return;
        }

        if matches!(
            &doc.body,
            PreviewBody::Markdown { .. } | PreviewBody::Html { .. }
        ) {
            self.surface
                .rich
                .rich_scroll_handle
                .scroll_to_top_of_item(target_idx);
        }
    }

    pub fn close_search_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.show = false;
        self.search.query.clear();
        self.search.matcher = SearchMatcher::default();
        self.search.match_positions.clear();
        self.search.active_match = 0;
        self.rebuild_prepared_text_cache();
        self.search
            .input
            .update(cx, |input, cx| input.set_value("", window, cx));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub fn open_goto_line_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self
            .active_doc()
            .is_some_and(|doc| self.active_source_text(doc).is_some())
        {
            return;
        }
        self.goto_line.show = true;
        self.goto_line.input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    pub fn close_goto_line_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.goto_line.show = false;
        self.goto_line
            .input
            .update(cx, |input, cx| input.set_value("", window, cx));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub fn submit_goto_line(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.goto_line.input.read(cx).value().to_string();
        let digits = raw.trim().trim_start_matches(':');
        if let Ok(line_no) = digits.parse::<usize>()
            && line_no > 0
        {
            self.jump_to_text_line(line_no, cx);
            self.close_goto_line_bar(window, cx);
        }
    }

    pub fn jump_to_text_line(&mut self, line_one_based: usize, cx: &mut Context<Self>) {
        let Some(doc) = self.active_doc() else {
            return;
        };
        let Some((content, _)) = self.active_source_text(doc) else {
            return;
        };
        let total_lines = self
            .surface
            .text
            .prepared
            .as_ref()
            .map(|p| p.line_count())
            .unwrap_or_else(|| content.lines().count().max(1));
        let line_idx = line_one_based
            .saturating_sub(1)
            .min(total_lines.saturating_sub(1));

        let (row_h, _, _) = text_layout_metrics(self.prefs.text_font_size);
        let visual_idx = if self.prefs.word_wrap {
            self.surface
                .text
                .prepared
                .as_ref()
                .and_then(|p| p.visual_row_for_logical_line(line_idx))
                .unwrap_or(line_idx)
        } else {
            line_idx
        };
        let vp_h: f32 = self.surface.text.scroll_handle.bounds().size.height.into();
        let max_off: f32 = self.surface.text.scroll_handle.max_offset().y.into();
        let exact_y = TEXT_LIST_PAD_Y + (visual_idx as f32 + 0.5) * row_h;
        let target_y = if max_off > 1.0 {
            (exact_y - vp_h * 0.35).clamp(0.0, max_off)
        } else {
            (exact_y - vp_h * 0.35).max(0.0)
        };
        self.surface
            .text
            .scroll_handle
            .set_offset(point(px(0.0), px(-target_y)));
        self.surface.text.last_scroll_x = 0.0;
        self.surface.text.last_scroll_y = target_y;
        self.surface.text.highlighted_jump_line = Some(line_idx);
        self.last_scroll_activity = Some(Instant::now());
        cx.notify();
    }

    // ── Keyboard Action Handlers ────────────────────────────────────────────────────────────────

    pub fn on_input_escape(
        &mut self,
        _: &InputEscape,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let recently_composing = self.is_any_ime_composing(cx)
            || self
                .last_ime_composing_at
                .is_some_and(|t| t.elapsed() < Duration::from_millis(160));
        if recently_composing {
            return;
        }
        if self.goto_line.input.focus_handle(cx).is_focused(window) && self.goto_line.show {
            self.close_goto_line_bar(window, cx);
        } else if self.search.input.focus_handle(cx).is_focused(window) && self.search.show {
            self.close_search_bar(window, cx);
        } else if self.font_sample_input.focus_handle(cx).is_focused(window) {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    pub fn on_dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.surface.lightbox.is_some() {
            self.surface.lightbox = None;
            cx.notify();
        } else if self.goto_line.show {
            self.close_goto_line_bar(window, cx);
        } else if self.search.show {
            self.close_search_bar(window, cx);
        } else if self.split.doc.is_some() {
            self.close_split_preview(window, cx);
        } else {
            self.dismiss_or_hide(window, cx);
        }
    }

    pub fn on_space_dismiss(
        &mut self,
        _: &SpaceDismiss,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_any_text_input_focused(window, cx) {
            return;
        }
        if self.surface.lightbox.is_some() {
            self.surface.lightbox = None;
            cx.notify();
            return;
        }
        self.dismiss_or_hide(window, cx);
    }

    pub fn on_open_current(
        &mut self,
        _: &OpenCurrent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_any_text_input_focused(window, cx) {
            return;
        }
        if let Some(path) = self.active_display_path() {
            let _ = native_platform().open_with_default(&path);
            if !self.prefs.pinned {
                self.dismiss_or_hide(window, cx);
            }
        }
    }

    pub fn on_prev_file(&mut self, _: &PrevFile, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_any_text_input_focused(window, cx) {
            self.navigate_delta(-1, window, cx);
        }
    }

    pub fn on_next_file(&mut self, _: &NextFile, window: &mut Window, cx: &mut Context<Self>) {
        if !self.is_any_text_input_focused(window, cx) {
            self.navigate_delta(1, window, cx);
        }
    }

    pub fn on_toggle_search(
        &mut self,
        _: &ToggleSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search.show && self.search.input.focus_handle(cx).is_focused(window) {
            self.close_search_bar(window, cx);
        } else {
            self.search.show = true;
            self.refresh_search_matches();
            self.search
                .input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        }
    }

    pub fn on_goto_line(&mut self, _: &GoToLine, window: &mut Window, cx: &mut Context<Self>) {
        if self.goto_line.show && self.goto_line.input.focus_handle(cx).is_focused(window) {
            self.close_goto_line_bar(window, cx);
        } else {
            self.open_goto_line_bar(window, cx);
        }
    }

    pub fn on_copy_current(
        &mut self,
        _: &CopyCurrent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_any_text_input_focused(window, cx) {
            self.copy_current(Some(window), cx);
        }
    }

    pub fn on_select_all(
        &mut self,
        _: &SelectAllText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_any_text_input_focused(window, cx) {
            if self
                .active_doc()
                .is_some_and(|doc| self.active_source_text(doc).is_some())
            {
                self.surface.text.selected_all = true;
            }
            TextSelection::select_all(window, cx);
            cx.notify();
        }
    }

    pub fn on_toggle_spotter(
        &mut self,
        _: &ToggleSpotter,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prefs.show_spotter = !self.prefs.show_spotter;
        cx.notify();
    }

    pub fn on_toggle_pin(&mut self, _: &TogglePin, _window: &mut Window, cx: &mut Context<Self>) {
        self.prefs.pinned = !self.prefs.pinned;
        cx.notify();
    }

    pub fn on_toggle_word_wrap(
        &mut self,
        _: &ToggleWordWrap,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .active_doc()
            .is_some_and(|doc| self.active_source_text(doc).is_some())
        {
            self.prefs.word_wrap = !self.prefs.word_wrap;
            cx.notify();
        }
    }

    pub fn on_zoom_in(&mut self, _: &ZoomIn, _window: &mut Window, cx: &mut Context<Self>) {
        if self
            .active_doc()
            .is_some_and(|doc| self.active_source_text(doc).is_some())
        {
            self.adjust_text_font_size(1, cx);
        } else {
            self.zoom_image_at(1, None, cx);
        }
    }

    pub fn on_zoom_out(&mut self, _: &ZoomOut, _window: &mut Window, cx: &mut Context<Self>) {
        if self
            .active_doc()
            .is_some_and(|doc| self.active_source_text(doc).is_some())
        {
            self.adjust_text_font_size(-1, cx);
        } else {
            self.zoom_image_at(-1, None, cx);
        }
    }

    pub fn on_zoom_reset(&mut self, _: &ZoomReset, _window: &mut Window, cx: &mut Context<Self>) {
        if self
            .active_doc()
            .is_some_and(|doc| self.active_source_text(doc).is_some())
        {
            self.adjust_text_font_size(0, cx);
        } else {
            self.reset_zoom(cx);
        }
    }
}
