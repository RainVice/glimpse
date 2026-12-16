use std::{path::Path, time::Duration};

use glimpse_core::{DefaultCopy, GridCell, UiNode, spans_plain_text};
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_ui::*;

use crate::{
    CopyCurrent, Dismiss, GoToLine, NextFile, OpenCurrent, PrevFile, SelectAllText, SpaceDismiss,
    ToggleFullscreen, TogglePin, ToggleSearch, ToggleSpotter, ToggleTopmost, ToggleWordWrap,
    ZoomIn, ZoomOut, ZoomReset,
    state::GlimpseViewer,
    ui_runtime::{
        SearchMatcher,
        media_stage::to_gpui_image_format,
        virtual_text::{
            DEFAULT_TEXT_FONT_SIZE, MAX_TEXT_FONT_SIZE, MIN_TEXT_FONT_SIZE, TEXT_FONT_ZOOM_STEP,
            TEXT_LIST_PAD_Y, text_layout_metrics,
        },
    },
};

#[derive(Debug, Clone, Copy)]
pub enum GridCopyMode {
    Cell,
    Row,
    All,
}

impl GlimpseViewer {
    /// Adjusts `VirtualText` font size (`delta == 0` resets to `DEFAULT_TEXT_FONT_SIZE`) while
    /// preserving vertical reading position across row-height changes.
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
        self.prefs.text_font_size = next_size;

        let surf = self.active_surface_mut();
        let vt_ids: Vec<String> = surf.virtual_texts.keys().cloned().collect();
        for id in vt_ids {
            if let Some(handle) = surf.scroll_handles.get(&id) {
                let old_y: f32 = (-handle.offset().y).into();
                let new_y = ((old_y - TEXT_LIST_PAD_Y).max(0.0) * (new_row_h / old_row_h)
                    + TEXT_LIST_PAD_Y)
                    .max(0.0);
                handle.set_offset(point(handle.offset().x, px(-new_y)));
                if let Some(vt) = surf.virtual_texts.get_mut(&id) {
                    vt.last_scroll_y = new_y;
                }
            }
        }
        self.mark_scroll_activity();
        cx.notify();
    }

    pub fn zoom_active_surface(&mut self, direction: i8, cx: &mut Context<Self>) {
        if let Some(lb) = &mut self.surface.lightbox {
            if direction == 0 {
                lb.stage.reset();
            } else {
                let (ew, eh) = if lb.transform.swaps_axes() {
                    (lb.height, lb.width)
                } else {
                    (lb.width, lb.height)
                };
                lb.stage.zoom_at(ew, eh, direction as isize, None);
            }
            cx.notify();
            return;
        }

        // If a PageFlow document viewport exists in the active surface, zoom it directly.
        let target = self.active_target();
        let first_flow_id = self.active_surface().page_flows.keys().next().cloned();
        if let Some(flow_id) = first_flow_id {
            self.adjust_page_flow_zoom(target, &flow_id, direction as isize, None, cx);
            return;
        }

        // If a primary full-window interactive MediaStage exists, zoom it (skipping inline figures).
        let primary_media_id = self
            .view_for(target)
            .and_then(|v| crate::viewer_ops::find_primary_interactive_media(&v.body));
        if let Some(media_id) = primary_media_id {
            let (w, h) = self.effective_media_dims_for(target, &media_id);
            let surf = self.active_surface_mut();
            if let Some(stage) = surf.media_stages.get_mut(&media_id) {
                if direction == 0 {
                    stage.reset();
                } else {
                    stage.zoom_at(w, h, direction as isize, None);
                }
            }
            cx.notify();
            return;
        }

        // If an interactive WebFrame (e.g. browser-rendered SVG) is visible, forward zoom shortcuts.
        if self.webview.is_visible() {
            let script = if direction == 0 {
                "window.__glimpseReset&&window.__glimpseReset()".to_string()
            } else {
                format!("window.__glimpseZoom&&window.__glimpseZoom({direction})")
            };
            self.webview.eval_script(&script);
            return;
        }

        // Otherwise adjust `VirtualText` font size if present.
        if !self.active_surface().virtual_texts.is_empty() {
            self.adjust_text_font_size(direction, cx);
        }
    }

    pub fn navigate_delta(&mut self, delta: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.paths.len() <= 1 {
            return;
        }
        let len = self.paths.len() as isize;
        let next = (self.current_index as isize + delta).rem_euclid(len) as usize;
        if next != self.current_index {
            self.current_index = next;
            self.load_current(true, window, cx);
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

    pub fn copy_grid_selection(&mut self, mode: GridCopyMode, cx: &mut Context<Self>) -> bool {
        let Some(view) = self.active_view().cloned() else {
            return false;
        };
        let Some((grid_id, columns, rows)) = find_primary_data_grid(&view.body) else {
            return false;
        };
        let sel = self.active_surface().grid_selections.get(grid_id).copied();
        let s = self.locale.strings();
        match mode {
            GridCopyMode::Cell => {
                if let Some((r, c)) = sel
                    && let Some(cell) = rows.get(r).and_then(|row| row.cells.get(c))
                {
                    cx.write_to_clipboard(ClipboardItem::new_string(grid_cell_plain_text(cell)));
                    self.status_notice = Some(s.toast_cell_copied.into());
                    cx.notify();
                    return true;
                }
                false
            }
            GridCopyMode::Row => {
                if let Some((r, _)) = sel
                    && let Some(row) = rows.get(r)
                {
                    let line = row
                        .cells
                        .iter()
                        .map(grid_cell_plain_text)
                        .collect::<Vec<_>>()
                        .join("\t");
                    cx.write_to_clipboard(ClipboardItem::new_string(line));
                    self.status_notice = Some(s.toast_row_copied.into());
                    cx.notify();
                    return true;
                }
                false
            }
            GridCopyMode::All => {
                let mut out = String::new();
                if !columns.is_empty() {
                    let hdr = columns
                        .iter()
                        .map(|c| c.label.as_str())
                        .collect::<Vec<_>>()
                        .join("\t");
                    out.push_str(&hdr);
                    out.push('\n');
                }
                for row in rows {
                    let line = row
                        .cells
                        .iter()
                        .map(grid_cell_plain_text)
                        .collect::<Vec<_>>()
                        .join("\t");
                    out.push_str(&line);
                    out.push('\n');
                }
                cx.write_to_clipboard(ClipboardItem::new_string(out));
                self.status_notice = Some(s.toast_table_copied.into());
                cx.notify();
                true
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
        // 1. If user triggered Ctrl+A on a virtualized VirtualText, copy full text (including active transform).
        if let Some(full_txt) = self.selected_all_virtual_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(full_txt));
            self.status_notice = Some(self.locale.strings().toast_text_copied.into());
            cx.notify();
            return;
        }

        // 2. If user dragged a text selection, copy exact selected text first.
        if let Some(win) = window
            && self.copy_selected_text(win, cx)
        {
            return;
        }

        // 3. If Lightbox is open, copy lightbox image/diagram.
        if self.surface.lightbox.is_some() {
            self.copy_lightbox_media(cx);
            return;
        }

        // 4. If Error Panel is open, copy Markdown diagnostic report.
        if self.error_info.is_some() {
            self.copy_error_log(cx);
            return;
        }

        // 5. If a DataGrid cell is selected, copy that cell.
        if self.copy_grid_selection(GridCopyMode::Cell, cx) {
            return;
        }

        // 6. Execute plugin-declared `default_copy` (with active text transform override when active).
        let Some(view) = self.active_view().cloned() else {
            return;
        };
        let s = self.locale.strings();

        if let Some((vt_id, _, _, _)) = view.body.find_virtual_text()
            && let Some(vt) = self.active_surface().virtual_texts.get(vt_id)
            && let Some((txt, _)) = vt.active_overlay_content()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(txt.to_string()));
            self.status_notice = Some(s.toast_text_copied.into());
            cx.notify();
            return;
        }

        match &view.default_copy {
            Some(DefaultCopy::Text { text, toast }) => {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                self.status_notice =
                    Some(toast.clone().unwrap_or_else(|| s.toast_text_copied.into()));
                cx.notify();
            }
            Some(DefaultCopy::BlobImage { blob_id, format }) => {
                if let Some(img) = self.active_surface().blob_images.get(blob_id) {
                    cx.write_to_clipboard(ClipboardItem::new_image(img.as_ref()));
                    self.status_notice = Some(s.toast_image_copied.into());
                    cx.notify();
                } else if let Some(bytes) = view.blobs.get(blob_id) {
                    let img = Image::from_bytes(to_gpui_image_format(*format), bytes.clone());
                    cx.write_to_clipboard(ClipboardItem::new_image(&img));
                    self.status_notice = Some(s.toast_image_copied.into());
                    cx.notify();
                }
            }
            None => {
                if let Some(path) = self.active_display_path() {
                    self.copy_path_to_clipboard(&path, cx);
                }
            }
        }
    }

    fn selected_all_virtual_text(&self) -> Option<String> {
        let view = self.active_view()?;
        let (vt_id, raw, _, _) = view.body.find_virtual_text()?;
        let vt = self.active_surface().virtual_texts.get(vt_id)?;
        if !vt.selected_all {
            return None;
        }
        Some(
            vt.active_overlay_content()
                .map(|(t, _)| t.to_string())
                .unwrap_or_else(|| raw.to_string()),
        )
    }

    pub fn is_any_text_input_focused(&self, window: &Window, cx: &App) -> bool {
        if self.search.input.focus_handle(cx).is_focused(window)
            || self.goto_line.input.focus_handle(cx).is_focused(window)
        {
            return true;
        }
        if self
            .surface
            .text_inputs
            .values()
            .any(|(ent, _)| ent.focus_handle(cx).is_focused(window))
        {
            return true;
        }
        self.embedded_stack.iter().any(|emb| {
            emb.surface
                .text_inputs
                .values()
                .any(|(ent, _)| ent.focus_handle(cx).is_focused(window))
        })
    }

    pub fn is_any_ime_composing(&self, cx: &App) -> bool {
        if self.search.input.read(cx).is_composing() || self.goto_line.input.read(cx).is_composing()
        {
            return true;
        }
        if self
            .surface
            .text_inputs
            .values()
            .any(|(ent, _)| ent.read(cx).is_composing())
        {
            return true;
        }
        self.embedded_stack.iter().any(|emb| {
            emb.surface
                .text_inputs
                .values()
                .any(|(ent, _)| ent.read(cx).is_composing())
        })
    }

    /// Returns `true` when the active view is a native GPUI surface with searchable text content
    /// (excludes error panels, WebViews which have native browser Ctrl+F, pure images, and media).
    pub fn can_search_active_view(&self) -> bool {
        if self.error_info.is_some() || self.active_surface().active_webframe.is_some() {
            return false;
        }
        self.active_view()
            .is_some_and(|view| node_is_searchable(&view.body))
    }

    /// Auto-closes an open search bar if the active view became non-searchable; otherwise refreshes matches.
    pub fn sync_search_for_active_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.show && !self.can_search_active_view() {
            self.close_search_bar(window, cx);
        } else {
            self.refresh_search_matches();
        }
    }

    pub fn rebuild_search(&mut self, cx: &mut Context<Self>) {
        self.search.matcher = SearchMatcher::compile(&self.search.query, self.search.options);
        self.search.active_match = 0;
        self.refresh_search_matches();
        self.rebuild_prepared_text_caches();
        self.scroll_to_active_search_match();
        cx.notify();
    }

    pub fn refresh_search_matches(&mut self) {
        if !self.search.matcher.is_active() || !self.can_search_active_view() {
            self.search.match_positions.clear();
            self.search.active_match = 0;
            return;
        }
        let Some(view) = self.active_view().cloned() else {
            self.search.match_positions.clear();
            self.search.active_match = 0;
            return;
        };

        let mut positions = Vec::new();
        if let Some((vt_id, raw, _, _)) = view.body.find_virtual_text() {
            let text = self
                .active_surface()
                .virtual_texts
                .get(vt_id)
                .and_then(|vt| vt.active_overlay_content().map(|(t, _)| t))
                .unwrap_or(raw);
            for (idx, line) in text.lines().enumerate() {
                if self.search.matcher.is_match(line) {
                    positions.push(idx);
                }
            }
        } else if let Some((_, _, rows)) = find_primary_data_grid(&view.body) {
            for (idx, row) in rows.iter().enumerate() {
                if self.search.matcher.is_match(&row.searchable_text) {
                    positions.push(idx);
                }
            }
        } else if let Some((_, items)) = find_primary_virtual_list(&view.body) {
            for (idx, item) in items.iter().enumerate() {
                if self.search.matcher.is_match(&item.searchable_text) {
                    positions.push(idx);
                }
            }
        } else {
            collect_rich_text_matches(&view.body, &self.search.matcher, &mut positions, &mut 0);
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
        let Some(view) = self.active_view() else {
            return;
        };
        let surface = self.active_surface();

        if let Some((vt_id, _, _, _)) = view.body.find_virtual_text() {
            if let Some(handle) = surface.scroll_handles.get(vt_id) {
                let max_off: f32 = handle.max_offset().y.into();
                if max_off > 1.0 {
                    let vp_h: f32 = handle.bounds().size.height.into();
                    let (row_h, _, _) = text_layout_metrics(self.prefs.text_font_size);
                    let visual_idx = if self.prefs.word_wrap {
                        surface
                            .virtual_texts
                            .get(vt_id)
                            .and_then(|vt| vt.prepared.as_ref())
                            .and_then(|p| p.visual_row_for_logical_line(target_idx))
                            .unwrap_or(target_idx)
                    } else {
                        target_idx
                    };
                    let exact_y = TEXT_LIST_PAD_Y + (visual_idx as f32 + 0.5) * row_h;
                    let target_y = (exact_y - vp_h * 0.35).clamp(0.0, max_off);
                    handle.set_offset(point(handle.offset().x, px(-target_y)));
                }
            }
            return;
        }

        if let Some((grid_id, _, _)) = find_primary_data_grid(&view.body)
            && let Some(handle) = surface.scroll_handles.get(grid_id)
        {
            let target_y = (target_idx as f32 * 30.0).max(0.0);
            let max_off: f32 = handle.max_offset().y.into();
            handle.set_offset(point(px(0.0), px(-target_y.min(max_off.max(0.0)))));
            return;
        }

        if let Some((list_id, _)) = find_primary_virtual_list(&view.body)
            && let Some(handle) = surface.scroll_handles.get(list_id)
        {
            handle.scroll_to_top_of_item(target_idx);
        }
    }

    pub fn close_search_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.show = false;
        self.search.query.clear();
        self.search.matcher = SearchMatcher::default();
        self.search.match_positions.clear();
        self.search.active_match = 0;
        self.rebuild_prepared_text_caches();
        self.search
            .input
            .update(cx, |input, cx| input.set_value("", window, cx));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    pub fn open_goto_line_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .active_view()
            .is_none_or(|v| v.body.find_virtual_text().is_none())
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
        let Some(view) = self.active_view().cloned() else {
            return;
        };
        let Some((vt_id, raw, _, _)) = view.body.find_virtual_text() else {
            return;
        };
        let vt_id = vt_id.to_string();
        let (row_h, _, _) = text_layout_metrics(self.prefs.text_font_size);
        let word_wrap = self.prefs.word_wrap;

        let surf = self.active_surface_mut();
        let total_lines = surf
            .virtual_texts
            .get(&vt_id)
            .and_then(|vt| vt.prepared.as_ref())
            .map(|p| p.line_count())
            .unwrap_or_else(|| raw.lines().count().max(1));
        let line_idx = line_one_based
            .saturating_sub(1)
            .min(total_lines.saturating_sub(1));
        let visual_idx = if word_wrap {
            surf.virtual_texts
                .get(&vt_id)
                .and_then(|vt| vt.prepared.as_ref())
                .and_then(|p| p.visual_row_for_logical_line(line_idx))
                .unwrap_or(line_idx)
        } else {
            line_idx
        };

        if let Some(handle) = surf.scroll_handles.get(&vt_id) {
            let vp_h: f32 = handle.bounds().size.height.into();
            let max_off: f32 = handle.max_offset().y.into();
            let exact_y = TEXT_LIST_PAD_Y + (visual_idx as f32 + 0.5) * row_h;
            let target_y = if max_off > 1.0 {
                (exact_y - vp_h * 0.35).clamp(0.0, max_off)
            } else {
                (exact_y - vp_h * 0.35).max(0.0)
            };
            handle.set_offset(point(px(0.0), px(-target_y)));
            if let Some(vt) = surf.virtual_texts.get_mut(&vt_id) {
                vt.last_scroll_x = 0.0;
                vt.last_scroll_y = target_y;
                vt.highlighted_jump_line = Some(line_idx);
            }
        }
        self.mark_scroll_activity();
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
        } else {
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    pub fn on_dismiss(&mut self, _: &Dismiss, window: &mut Window, cx: &mut Context<Self>) {
        if self.surface.table_modal.is_some() {
            self.surface.table_modal = None;
            cx.notify();
        } else if self.surface.lightbox.is_some() {
            self.close_lightbox(window, cx);
        } else if self.goto_line.show {
            self.close_goto_line_bar(window, cx);
        } else if self.search.show {
            self.close_search_bar(window, cx);
        } else if !self.embedded_stack.is_empty() {
            self.close_top_embedded_preview(window, cx);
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
        if self.surface.table_modal.is_some() {
            self.surface.table_modal = None;
            cx.notify();
            return;
        }
        if self.surface.lightbox.is_some() {
            self.close_lightbox(window, cx);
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
        if self.is_any_text_input_focused(window, cx) {
            return;
        }
        self.navigate_delta(-1, window, cx);
    }

    pub fn on_next_file(&mut self, _: &NextFile, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_any_text_input_focused(window, cx) {
            return;
        }
        self.navigate_delta(1, window, cx);
    }

    pub fn on_toggle_search(
        &mut self,
        _: &ToggleSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search.show {
            self.close_search_bar(window, cx);
        } else if self.can_search_active_view() {
            self.search.show = true;
            self.search
                .input
                .update(cx, |input, cx| input.focus(window, cx));
            cx.notify();
        }
    }

    pub fn on_goto_line(&mut self, _: &GoToLine, window: &mut Window, cx: &mut Context<Self>) {
        if self.goto_line.show {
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
        if self.is_any_text_input_focused(window, cx) {
            return;
        }
        self.copy_current(Some(window), cx);
    }

    pub fn on_select_all_text(
        &mut self,
        _: &SelectAllText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_any_text_input_focused(window, cx) {
            return;
        }
        if let Some(view) = self.active_view().cloned()
            && let Some((vt_id, _, _, _)) = view.body.find_virtual_text()
            && let Some(vt) = self.active_surface_mut().virtual_texts.get_mut(vt_id)
        {
            vt.selected_all = true;
        }
        TextSelection::select_all(window, cx);
        cx.notify();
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

    pub fn on_toggle_topmost(
        &mut self,
        _: &ToggleTopmost,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prefs.topmost = !self.prefs.topmost;
        native_platform().set_overlay_topmost(self.raw_hwnd, self.prefs.topmost);
        cx.notify();
    }

    pub fn on_toggle_fullscreen(
        &mut self,
        _: &ToggleFullscreen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.toggle_fullscreen();
        cx.notify();
    }

    pub fn on_toggle_word_wrap(
        &mut self,
        _: &ToggleWordWrap,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.prefs.word_wrap = !self.prefs.word_wrap;
        cx.notify();
    }

    pub fn on_zoom_in(&mut self, _: &ZoomIn, _window: &mut Window, cx: &mut Context<Self>) {
        self.zoom_active_surface(1, cx);
    }

    pub fn on_zoom_out(&mut self, _: &ZoomOut, _window: &mut Window, cx: &mut Context<Self>) {
        self.zoom_active_surface(-1, cx);
    }

    pub fn on_zoom_reset(&mut self, _: &ZoomReset, _window: &mut Window, cx: &mut Context<Self>) {
        self.zoom_active_surface(0, cx);
    }
}

// ── Generic Search & Copy Tree Helpers ──────────────────────────────────────────────────────────

fn find_primary_data_grid(
    node: &UiNode,
) -> Option<(&str, &[glimpse_core::GridColumn], &[glimpse_core::GridRow])> {
    match node {
        UiNode::DataGrid {
            id, columns, rows, ..
        } => Some((id.as_str(), columns.as_slice(), rows.as_slice())),
        UiNode::Stack { children, .. } => children.iter().find_map(find_primary_data_grid),
        UiNode::Scroll { child, .. } => find_primary_data_grid(child),
        UiNode::Split { left, right, .. } => {
            find_primary_data_grid(right).or_else(|| find_primary_data_grid(left))
        }
        UiNode::Tabs { active, tabs, .. } => tabs
            .iter()
            .find(|t| &t.id == active)
            .or_else(|| tabs.first())
            .and_then(|t| find_primary_data_grid(&t.body)),
        _ => None,
    }
}

fn find_primary_virtual_list(node: &UiNode) -> Option<(&str, &[glimpse_core::ListItem])> {
    match node {
        UiNode::VirtualList { id, items, .. } => Some((id.as_str(), items.as_slice())),
        UiNode::Stack { children, .. } => children.iter().find_map(find_primary_virtual_list),
        UiNode::Scroll { child, .. } => find_primary_virtual_list(child),
        UiNode::Split { left, right, .. } => {
            find_primary_virtual_list(right).or_else(|| find_primary_virtual_list(left))
        }
        UiNode::Tabs { active, tabs, .. } => tabs
            .iter()
            .find(|t| &t.id == active)
            .or_else(|| tabs.first())
            .and_then(|t| find_primary_virtual_list(&t.body)),
        _ => None,
    }
}

fn collect_rich_text_matches(
    node: &UiNode,
    matcher: &SearchMatcher,
    out: &mut Vec<usize>,
    cursor: &mut usize,
) {
    match node {
        UiNode::RichText { spans, .. } => {
            if matcher.is_match(&spans_plain_text(spans)) {
                out.push(*cursor);
            }
            *cursor += 1;
        }
        UiNode::RichTable { headers, rows, .. } => {
            for cell in headers {
                if matcher.is_match(&spans_plain_text(cell)) {
                    out.push(*cursor);
                }
                *cursor += 1;
            }
            for row in rows {
                for cell in row {
                    if matcher.is_match(&spans_plain_text(cell)) {
                        out.push(*cursor);
                    }
                    *cursor += 1;
                }
            }
        }
        UiNode::Text { text, .. } => {
            if matcher.is_match(text) {
                out.push(*cursor);
            }
            *cursor += 1;
        }
        UiNode::Stack { children, .. } => {
            for c in children {
                collect_rich_text_matches(c, matcher, out, cursor);
            }
        }
        UiNode::Scroll { child, .. } => collect_rich_text_matches(child, matcher, out, cursor),
        UiNode::Split { left, right, .. } => {
            collect_rich_text_matches(left, matcher, out, cursor);
            collect_rich_text_matches(right, matcher, out, cursor);
        }
        UiNode::Tabs { active, tabs, .. } => {
            if let Some(tab) = tabs
                .iter()
                .find(|t| &t.id == active)
                .or_else(|| tabs.first())
            {
                collect_rich_text_matches(&tab.body, matcher, out, cursor);
            }
        }
        _ => {}
    }
}

fn grid_cell_plain_text(cell: &GridCell) -> String {
    match cell {
        GridCell::Text { text } => text.clone(),
        GridCell::Rich { spans } => spans_plain_text(spans),
        GridCell::Node { node } => node_plain_text(node),
    }
}

fn node_is_searchable(node: &UiNode) -> bool {
    match node {
        UiNode::VirtualText { .. }
        | UiNode::DataGrid { .. }
        | UiNode::VirtualList { .. }
        | UiNode::RichText { .. }
        | UiNode::RichTable { .. }
        | UiNode::Text { .. } => true,
        UiNode::Stack { children, .. } => children.iter().any(node_is_searchable),
        UiNode::Scroll { child, .. } => node_is_searchable(child),
        UiNode::Split { left, right, .. } => node_is_searchable(right) || node_is_searchable(left),
        UiNode::Tabs { active, tabs, .. } => tabs
            .iter()
            .find(|t| &t.id == active)
            .or_else(|| tabs.first())
            .is_some_and(|t| node_is_searchable(&t.body)),
        _ => false,
    }
}

fn node_plain_text(node: &UiNode) -> String {
    match node {
        UiNode::Text { text, .. } => text.clone(),
        UiNode::RichText { spans, .. } => spans_plain_text(spans),
        UiNode::Badge { text, .. } => text.clone(),
        UiNode::Stack { children, .. } => children
            .iter()
            .map(node_plain_text)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        _ => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use glimpse_core::{MediaSource, UiNode, WebFrameSource};

    use super::node_is_searchable;

    #[test]
    fn identifies_searchable_native_gpui_views_and_excludes_media_and_webframes() {
        assert!(node_is_searchable(&UiNode::text("hello")));

        let web_node = UiNode::WebFrame {
            id: "html".into(),
            source: WebFrameSource::LocalFile {
                path: "demo.html".into(),
            },
            checkerboard_bg: false,
            wait_ipc_ready: false,
        };
        assert!(!node_is_searchable(&web_node));

        let media_node = UiNode::MediaStage {
            id: "img".into(),
            source: MediaSource::FilePath {
                path: "photo.png".into(),
            },
            width: Some(800),
            height: Some(600),
            interactive: true,
            max_height: None,
            caption: None,
            on_click: None,
            expandable: false,
        };
        assert!(!node_is_searchable(&media_node));
    }
}
