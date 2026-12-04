use std::{
    borrow::Cow,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
};

use glimpse_core::{
    CacheKey, FileProbe, ImageFormatKind, MarkdownBlock, PreviewBody, PreviewDocument, StyledSpan,
};
use glimpse_plugin::{default_plugins_dir, install_package};
use gpui_kit::{
    base::{TextSelection, TextSelectionHandle},
    component::ActiveTheme,
    *,
};
use tracing::warn;

use crate::{
    ipc_queue::{decode_via_worker_cached, try_build_fast_text_preview},
    state::{ContainerTreeState, DocumentSurfaceState, GlimpseViewer},
    views::{
        archive_view::{
            CachedArchiveTree, collect_all_archive_dirs, default_expanded_archive_dirs,
        },
        html_view::HtmlViewMode,
        image_view::to_gpui_image_format,
        markdown_view::count_markdown_selection_handles,
        pdf_view::PdfNavTab,
        text_view::{MAX_TEXT_SELECTION_POOL, PreparedTextView},
    },
    webview::{NativeWebViewHost, build_interactive_svg_html},
};

impl GlimpseViewer {
    pub fn current_path(&self) -> Option<&PathBuf> {
        self.paths.get(self.current_index)
    }

    pub fn active_doc(&self) -> Option<&Arc<PreviewDocument>> {
        self.split.doc.as_ref().or(self.document.as_ref())
    }

    pub fn active_display_path(&self) -> Option<PathBuf> {
        self.split
            .selected_file
            .clone()
            .or_else(|| self.split.temp_file.clone())
            .or_else(|| self.current_path().cloned())
    }

    pub fn is_split_container(&self) -> bool {
        matches!(
            self.document.as_ref().map(|d| &d.body),
            Some(PreviewBody::Folder { .. } | PreviewBody::Archive { .. })
        )
    }

    /// Returns the raw (unformatted) source text & highlights when `doc` is currently displaying
    /// source code (`PreviewBody::Text`, `Markdown` in source mode, or `Html` in source mode).
    pub fn raw_source_text<'a>(
        &self,
        doc: &'a PreviewDocument,
    ) -> Option<(&'a str, Option<&'a [Vec<StyledSpan>]>)> {
        match &doc.body {
            PreviewBody::Text {
                content,
                highlighted_lines,
                ..
            } => Some((content.as_str(), highlighted_lines.as_deref())),
            PreviewBody::Markdown {
                raw_markdown,
                source_highlighted_lines,
                ..
            } if self.surface.rich.markdown_source_mode => {
                Some((raw_markdown.as_str(), source_highlighted_lines.as_deref()))
            }
            PreviewBody::Html {
                raw_html,
                source_highlighted_lines,
                ..
            } if self.surface.rich.html_mode == HtmlViewMode::Source => {
                Some((raw_html.as_str(), source_highlighted_lines.as_deref()))
            }
            _ => None,
        }
    }

    /// Single source of truth determining whether `doc` is currently displaying plain/highlighted
    /// source text (returns formatted view when `self.surface.text.format_enabled` is active).
    pub fn active_source_text<'a>(
        &'a self,
        doc: &'a PreviewDocument,
    ) -> Option<(&'a str, Option<&'a [Vec<StyledSpan>]>)> {
        let raw = self.raw_source_text(doc)?;
        if self.surface.text.format_enabled
            && let Some((formatted, hl)) = &self.surface.text.formatted_cache
        {
            return Some((formatted.as_str(), hl.as_deref()));
        }
        Some(raw)
    }

    /// Returns the streaming formatter kind when the active source view supports pretty-printing.
    pub fn active_format_kind(
        &self,
        doc: &PreviewDocument,
    ) -> Option<crate::formatter::FormatKind> {
        let (raw, _) = self.raw_source_text(doc)?;
        let lang_hint = match &doc.body {
            PreviewBody::Text { language_hint, .. } => language_hint.as_deref(),
            PreviewBody::Html { .. } => Some("html"),
            _ => None,
        };
        crate::formatter::detect_format_kind(lang_hint, &doc.title, raw)
    }

    /// Returns `true` when the active source view looks like minified single-line content that can
    /// be pretty-printed.
    pub fn is_active_source_minified(&self, doc: &PreviewDocument) -> bool {
        self.active_format_kind(doc).is_some()
            && self
                .raw_source_text(doc)
                .is_some_and(|(raw, _)| crate::formatter::is_likely_minified(raw))
    }

    /// Toggles streaming pretty-print formatting for JSON / XML / HTML / CSS source previews.
    pub fn toggle_format_source(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(doc) = self.active_doc().cloned() else {
            return;
        };
        let Some(kind) = self.active_format_kind(&doc) else {
            return;
        };

        if self.surface.text.format_enabled {
            self.surface.text.format_enabled = false;
        } else {
            if self.surface.text.formatted_cache.is_none()
                && let Some((raw, _)) = self.raw_source_text(&doc)
            {
                self.surface.text.formatted_cache = crate::formatter::format_source(raw, kind);
            }
            if self.surface.text.formatted_cache.is_some() {
                self.surface.text.format_enabled = true;
            }
        }

        self.surface
            .text
            .scroll_handle
            .set_offset(point(px(0.0), px(0.0)));
        self.surface.text.last_scroll_x = 0.0;
        self.surface.text.last_scroll_y = 0.0;
        self.rebuild_selection_handles(&doc, window, cx);
        self.refresh_search_matches();
        self.rebuild_prepared_text_cache();
        cx.notify();
    }

    /// Rebuilds the cached [`PreparedTextView`] when the active document, source mode, or search
    /// matcher changes, eliminating per-frame string/highlight/regex work during 60fps scrolling.
    pub fn rebuild_prepared_text_cache(&mut self) {
        let built = self.active_doc().and_then(|doc| {
            let (content, hl_lines) = self.active_source_text(doc)?;
            Some(PreparedTextView::build(
                content,
                hl_lines,
                &self.search.matcher,
            ))
        });
        self.surface.text.prepared = built;
    }

    /// Evicts all GPUI-decoded `Image` assets & GPU sprite atlas textures owned by the current
    /// document surface so switching files or hiding to resident standby leaks zero RAM/VRAM.
    pub fn release_surface_images(&mut self, window: &mut Window, cx: &mut App) {
        let mut drop_rendered = |img: Arc<Image>| {
            if let Some(render_img) = img.clone().get_render_image(window, cx) {
                let _ = window.drop_image(render_img);
            }
            img.remove_asset(cx);
        };

        if let Some(img) = self.surface.image.cached_image.take() {
            drop_rendered(img);
        }
        if let Some(img) = self.surface.cached_audio_cover.take() {
            drop_rendered(img);
        }
        if let Some(lb) = self.surface.lightbox.take() {
            drop_rendered(lb.image);
        }
        for (_, loaded) in self.surface.rich.inline_images.drain() {
            drop_rendered(loaded.image);
        }
        // Evict every PDF page from GPUI's asset cache without decoding unrendered pages,
        // and explicitly release GPU textures around the active viewport.
        let active = self.surface.pdf.active_page;
        for (idx, page) in self.surface.pdf.cached_pages.drain(..).enumerate() {
            if idx.abs_diff(active) <= 3
                && let Some(render_img) = page.clone().get_render_image(window, cx)
            {
                let _ = window.drop_image(render_img);
            }
            page.remove_asset(cx);
        }
    }

    /// Rebuilds stable `TextSelectionHandle` instances for every selectable line/block/table-cell
    /// of the active view and subscribes each handle to refresh the window live while dragging.
    pub fn rebuild_selection_handles(
        &mut self,
        doc: &PreviewDocument,
        window: &mut Window,
        cx: &mut App,
    ) {
        let count = if let Some((content, _)) = self.active_source_text(doc) {
            content.lines().take(MAX_TEXT_SELECTION_POOL).count()
        } else {
            match &doc.body {
                PreviewBody::Markdown { blocks, .. } | PreviewBody::Html { blocks, .. } => {
                    count_markdown_selection_handles(blocks)
                }
                PreviewBody::Hex { lines, .. } => lines.len(),
                _ => 0,
            }
        };

        self.surface.selection_handles.clear();
        self.surface.selection_subscriptions.clear();
        self.surface.text.selected_all = false;
        TextSelection::clear(window, cx);

        self.surface.selection_handles.reserve(count);
        self.surface.selection_subscriptions.reserve(count);
        for _ in 0..count {
            let handle = TextSelectionHandle::new("", cx);
            // Critical: mouse-move drags mutate `WindowSelectionState` without triggering a view
            // render on their own; subscribing each handle makes selection highlight live at 60-120fps!
            let sub = handle.refresh_window_on_change(window, cx);
            self.surface.selection_handles.push(handle);
            self.surface.selection_subscriptions.push(sub);
        }
    }

    pub fn prepare_document_surfaces(
        &mut self,
        doc: &PreviewDocument,
        source_path: Option<&Path>,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.webview.hide();
        self.remote_image_gen.fetch_add(1, Ordering::Relaxed);
        self.release_surface_images(window, cx);
        self.surface = DocumentSurfaceState::default();

        match &doc.body {
            PreviewBody::Image {
                format,
                encoded_bytes,
                ..
            } => {
                if *format == ImageFormatKind::Svg && NativeWebViewHost::is_supported() {
                    let (_, bg_hex) =
                        crate::webview::hsla_to_bg_rgba_and_hex(cx.theme().background);
                    self.surface.image.use_webview_svg = true;
                    self.surface.image.webview_svg_html = Some(build_interactive_svg_html(
                        encoded_bytes,
                        self.prefs.image_checkerboard,
                        &bg_hex,
                    ));
                } else {
                    let img =
                        Image::from_bytes(to_gpui_image_format(*format), encoded_bytes.clone());
                    self.surface.image.cached_image = Some(Arc::new(img));
                }
            }
            PreviewBody::Pdf {
                pages, outlines, ..
            } => {
                self.surface.pdf.cached_pages = pages
                    .iter()
                    .map(|p| Arc::new(Image::from_bytes(ImageFormat::Png, p.png_bytes.clone())))
                    .collect();
                self.surface.pdf.show_nav = pages.len() > 1 || !outlines.is_empty();
                self.surface.pdf.nav_tab = if !outlines.is_empty() {
                    PdfNavTab::Outline
                } else {
                    PdfNavTab::Thumbnails
                };
            }
            PreviewBody::Audio {
                cover_art: Some((fmt, bytes)),
                ..
            } => {
                let img = Image::from_bytes(to_gpui_image_format(*fmt), bytes.clone());
                self.surface.cached_audio_cover = Some(Arc::new(img));
            }
            PreviewBody::Font {
                full_name,
                font_bytes: Some(bytes),
                ..
            } => {
                // Key registration by file path + full_name so Bold/Italic faces of the same family
                // are NEVER skipped after viewing Regular!
                let reg_key = format!(
                    "{}::{}",
                    source_path
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    full_name
                );
                if !self.registered_fonts.contains(&reg_key) {
                    match cx.text_system().add_fonts(vec![Cow::Owned(bytes.clone())]) {
                        Ok(()) => {
                            self.registered_fonts.insert(reg_key);
                        }
                        Err(err) => {
                            warn!(full_name = %full_name, error = %err, "failed to register live font bytes");
                        }
                    }
                }
            }
            PreviewBody::Markdown { blocks, .. } | PreviewBody::Html { blocks, .. } => {
                let heading_count = blocks
                    .iter()
                    .filter(|b| matches!(b, MarkdownBlock::Heading { level, .. } if *level <= 4))
                    .count();
                self.surface.rich.show_toc = heading_count >= 2;
                self.load_inline_images(blocks, cx);
            }
            _ => {}
        }

        self.rebuild_selection_handles(doc, window, cx);
    }

    pub fn apply_loaded_document(
        &mut self,
        doc: Arc<PreviewDocument>,
        path: &Path,
        preserve_text_scroll: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let saved_text_offset = if preserve_text_scroll {
            Some(self.surface.text.scroll_handle.offset())
        } else {
            None
        };
        window.set_window_title(&format!("Glimpse — {}", doc.title));
        if let PreviewBody::Archive { entries, .. } = &doc.body {
            self.container.expanded_archive_dirs = default_expanded_archive_dirs(entries);
            self.container.cached_archive_tree = Some(CachedArchiveTree::from_entries(entries));
        } else {
            self.container.cached_archive_tree = None;
        }
        self.prepare_document_surfaces(&doc, Some(path), window, cx);
        if let Some(offset) = saved_text_offset {
            self.surface.text.scroll_handle.set_offset(offset);
            self.surface.text.last_scroll_y = (-offset.y).into();
        }
        self.document = Some(doc);
        self.refresh_search_matches();
        self.rebuild_prepared_text_cache();
    }

    pub fn load_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.decode_generation = self.decode_generation.wrapping_add(1);
        let gen_id = self.decode_generation;

        self.clear_split_preview();
        self.container = ContainerTreeState::default();
        self.split.show_tree_sidebar = true;
        self.error_info = None;
        self.status_notice = None;
        self.loading_target = None;
        self.fast_preview_path = None;
        crate::crash_guard::clear_pending_ui_error();

        let Some(path) = self.current_path().cloned() else {
            self.document = None;
            crate::crash_guard::set_active_preview_target(None);
            return;
        };

        crate::crash_guard::set_active_preview_target(Some(path.clone()));

        if let Some(crash_report) =
            glimpse_core::PreviewErrorInfo::take_matching_crash_report(&path)
        {
            self.document = None;
            if let Some(name) = &crash_report.file_name {
                window.set_window_title(&format!("Glimpse — {name}"));
            }
            self.error_info = Some(crash_report);
            return;
        }

        let probe = match FileProbe::from_path(&path) {
            Ok(p) => p,
            Err(err) => {
                self.document = None;
                let info = glimpse_core::PreviewErrorInfo::core(
                    "glimpse-viewer",
                    err.to_string(),
                    format!("{err:#}"),
                )
                .with_path(&path);
                self.error_info = Some(info);
                return;
            }
        };

        let cache_key = CacheKey::from_probe(&probe);
        if let Some(hit) = self.cache.get(&cache_key) {
            self.apply_loaded_document(hit, &path, false, window, cx);
            self.spawn_preloader(cx);
            return;
        }

        // Progressive First Frame: render readable plain text (<32 KiB) or a crisp loading card
        // synchronously in <15ms while disposable `glimpse-worker` runs full plugin/syntax decode.
        if let Some(fast_doc) = try_build_fast_text_preview(&probe) {
            self.fast_preview_path = Some(path.clone());
            self.apply_loaded_document(Arc::new(fast_doc), &path, false, window, cx);
        } else {
            self.document = None;
            self.loading_target = Some((probe.file_name.clone(), probe.file_size, probe.is_dir));
            window.set_window_title(&format!("Glimpse — {}", probe.file_name));
        }

        let worker = self.worker.clone();
        let cache = self.cache.clone();
        let path_bg = path.clone();

        cx.spawn_in(window, async move |weak_self, cx| {
            let decoded = cx
                .background_executor()
                .spawn(async move {
                    let doc = worker.decode(&path_bg, 3)?;
                    let arc = Arc::new(doc);
                    cache.insert(cache_key, arc.clone());
                    Ok::<Arc<PreviewDocument>, anyhow::Error>(arc)
                })
                .await;

            let _ = weak_self.update_in(cx, |this, window, cx| {
                if this.decode_generation != gen_id || !this.visible {
                    return;
                }
                this.loading_target = None;
                match decoded {
                    Ok(doc) => {
                        let preserve_scroll =
                            this.fast_preview_path.take().as_deref() == Some(path.as_path());
                        this.apply_loaded_document(doc, &path, preserve_scroll, window, cx);
                        this.spawn_preloader(cx);
                    }
                    Err(err) => {
                        this.document = None;
                        this.fast_preview_path = None;
                        let info = crate::worker_client::extract_worker_error(&err)
                            .cloned()
                            .unwrap_or_else(|| {
                                glimpse_core::PreviewErrorInfo::core(
                                    "glimpse-worker",
                                    err.to_string(),
                                    format!("{err:#}"),
                                )
                                .with_path(&path)
                            });
                        this.error_info = Some(info);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Copies the active Error Diagnostic Panel's full Markdown bug report to the clipboard.
    pub fn copy_error_log(&mut self, cx: &mut Context<Self>) {
        let Some(err) = &self.error_info else {
            return;
        };
        cx.write_to_clipboard(ClipboardItem::new_string(err.to_markdown_report()));
        self.status_notice = Some(self.locale.strings().toast_error_log_copied.into());
        cx.notify();
    }

    /// Opens the pre-filled issue submission URL for the repository responsible for the active error.
    pub fn open_error_issue_url(&mut self, cx: &mut Context<Self>) {
        let Some(url) = self.error_info.as_ref().and_then(|e| e.issue_url()) else {
            return;
        };
        use glimpse_platform::{PlatformBridge, native_platform};
        if let Err(err) = native_platform().open_url(&url) {
            warn!(error = %err, "failed to launch browser for issue URL");
            self.status_notice = Some(self.locale.strings().toast_open_issue_failed.into());
            cx.notify();
        }
    }

    /// Explicitly loads the current target file via the built-in Hex inspection view so users
    /// can still inspect raw file bytes even after a plugin or renderer error.
    pub fn open_current_as_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self
            .error_info
            .as_ref()
            .and_then(|e| e.target_path.clone())
            .or_else(|| self.current_path().cloned())
        else {
            return;
        };

        self.decode_generation = self.decode_generation.wrapping_add(1);
        self.loading_target = None;
        self.fast_preview_path = None;
        crate::crash_guard::clear_pending_ui_error();

        let probe = match FileProbe::from_path(&path) {
            Ok(p) => p,
            Err(err) => {
                self.error_info = Some(
                    glimpse_core::PreviewErrorInfo::core(
                        "glimpse-viewer",
                        err.to_string(),
                        format!("{err:#}"),
                    )
                    .with_path(&path),
                );
                cx.notify();
                return;
            }
        };

        match glimpse_core::build_hex_preview_document(&probe, &glimpse_core::CancelToken::new()) {
            Ok(hex_doc) => {
                self.error_info = None;
                self.status_notice = None;
                self.apply_loaded_document(Arc::new(hex_doc), &path, false, window, cx);
                cx.notify();
            }
            Err(err) => {
                self.error_info = Some(
                    glimpse_core::PreviewErrorInfo::core(
                        "glimpse-viewer",
                        err.to_string(),
                        format!("{err:#}"),
                    )
                    .with_probe(&probe),
                );
                cx.notify();
            }
        }
    }

    /// Toggles a subdirectory inside the IDE Folder tree, lazily loading children asynchronously
    /// via `glimpse-worker` without blocking the GPUI UI thread.
    pub fn toggle_folder_dir(
        &mut self,
        dir_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.container.expanded_folder_dirs.contains(&dir_path) {
            self.container.expanded_folder_dirs.remove(&dir_path);
            cx.notify();
            return;
        }

        if self.container.folder_children_cache.contains_key(&dir_path) {
            self.container.expanded_folder_dirs.insert(dir_path);
            cx.notify();
            return;
        }

        let gen_id = self.decode_generation;
        let worker = self.worker.clone();
        let cache = self.cache.clone();
        let dir_bg = dir_path.clone();

        cx.spawn_in(window, async move |weak_self, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { decode_via_worker_cached(&dir_bg, &worker, &cache, 1).ok() })
                .await;

            let _ = weak_self.update(cx, |this, cx| {
                if this.decode_generation != gen_id || !this.visible {
                    return;
                }
                if let Some(doc) = loaded
                    && let PreviewBody::Folder { entries, .. } = &doc.body
                {
                    this.container
                        .folder_children_cache
                        .insert(dir_path.clone(), entries.clone());
                }
                this.container.expanded_folder_dirs.insert(dir_path);
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens a file from the Folder tree inside the right-hand IDE split preview pane.
    pub fn open_folder_file_in_split(
        &mut self,
        file_path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_split_preview();
        self.status_notice = None;
        let split_gen = self.split.decode_generation;

        if let Ok(probe) = FileProbe::from_path(&file_path) {
            let key = CacheKey::from_probe(&probe);
            if let Some(hit) = self.cache.get(&key) {
                window.set_window_title(&format!("Glimpse — {}", hit.title));
                self.split.selected_file = Some(file_path.clone());
                self.prepare_document_surfaces(&hit, Some(&file_path), window, cx);
                self.split.doc = Some(hit);
                self.refresh_search_matches();
                self.rebuild_prepared_text_cache();
                cx.notify();
                return;
            }
        }

        self.split.selected_file = Some(file_path.clone());
        let worker = self.worker.clone();
        let cache = self.cache.clone();
        let path_bg = file_path.clone();

        cx.spawn_in(window, async move |weak_self, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { decode_via_worker_cached(&path_bg, &worker, &cache, 3) })
                .await;

            let _ = weak_self.update_in(cx, |this, window, cx| {
                if this.split.decode_generation != split_gen || !this.visible {
                    return;
                }
                match result {
                    Ok(doc) => {
                        window.set_window_title(&format!("Glimpse — {}", doc.title));
                        this.split.selected_file = Some(file_path.clone());
                        this.prepare_document_surfaces(&doc, Some(&file_path), window, cx);
                        this.split.doc = Some(doc);
                        this.refresh_search_matches();
                        this.rebuild_prepared_text_cache();
                    }
                    Err(err) => {
                        this.split.selected_file = None;
                        this.status_notice = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Extracts an inner archive file via the Archive plugin in `glimpse-worker` and opens it
    /// in the right-hand IDE split preview pane.
    pub fn open_archive_entry_in_split(
        &mut self,
        entry_path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(archive_path) = self.current_path().cloned() else {
            return;
        };
        self.clear_split_preview();
        self.status_notice = None;
        let split_gen = self.split.decode_generation;
        self.split.selected_archive_entry = Some(entry_path.clone());

        let worker = self.worker.clone();
        let cache = self.cache.clone();
        let entry_bg = entry_path.clone();

        cx.spawn_in(window, async move |weak_self, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let temp_file = worker.extract_archive_entry(&archive_path, &entry_bg)?;
                    match decode_via_worker_cached(&temp_file, &worker, &cache, 2) {
                        Ok(doc) => Ok((temp_file, doc)),
                        Err(err) => {
                            let _ = fs::remove_file(&temp_file);
                            Err(err)
                        }
                    }
                })
                .await;

            let _ = weak_self.update_in(cx, |this, window, cx| {
                if this.split.decode_generation != split_gen || !this.visible {
                    if let Ok((tmp, _)) = result {
                        let _ = fs::remove_file(tmp);
                    }
                    return;
                }
                match result {
                    Ok((temp_file, mut doc)) => {
                        let clean_name = entry_path
                            .rsplit(['/', '\\'])
                            .next()
                            .unwrap_or(&entry_path)
                            .to_string();
                        Arc::make_mut(&mut doc).title = clean_name.clone();
                        window.set_window_title(&format!("Glimpse — {clean_name}"));
                        this.split.selected_archive_entry = Some(entry_path);
                        this.split.temp_file = Some(temp_file.clone());
                        this.prepare_document_surfaces(&doc, Some(&temp_file), window, cx);
                        this.split.doc = Some(doc);
                        this.refresh_search_matches();
                        this.rebuild_prepared_text_cache();
                    }
                    Err(err) => {
                        this.split.selected_archive_entry = None;
                        this.status_notice = Some(format!(
                            "{}: {err}",
                            this.locale.strings().toast_archive_error
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn toggle_archive_dir(&mut self, dir_path: String, cx: &mut Context<Self>) {
        if !self.container.expanded_archive_dirs.remove(&dir_path) {
            self.container.expanded_archive_dirs.insert(dir_path);
        }
        cx.notify();
    }

    pub fn expand_all_archive_dirs(&mut self, cx: &mut Context<Self>) {
        if let Some(doc) = &self.document
            && let PreviewBody::Archive { entries, .. } = &doc.body
        {
            self.container.expanded_archive_dirs = collect_all_archive_dirs(entries);
            cx.notify();
        }
    }

    pub fn collapse_all_archive_dirs(&mut self, cx: &mut Context<Self>) {
        self.container.expanded_archive_dirs.clear();
        cx.notify();
    }

    /// Rotates the active image clockwise (instant JS transform for WebView SVGs; async worker
    /// decode for raster & GPUI-rendered images).
    pub fn rotate_image_cw(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_q = (self.surface.image.rotation_quarters + 1) % 4;
        if self.surface.image.use_webview_svg {
            self.surface.image.rotation_quarters = next_q;
            self.surface.image.stage.reset();
            self.webview.eval_script(&format!(
                "window.__glimpseSvg && window.__glimpseSvg.setRotation({});",
                u32::from(next_q) * 90
            ));
            cx.notify();
            return;
        }
        let Some(target_path) = self.active_display_path() else {
            return;
        };
        let action_id = match next_q {
            1 => "rotate_90",
            2 => "rotate_180",
            3 => "rotate_270",
            _ => "rotate_0",
        };
        let gen_id = self.decode_generation;
        let split_gen = self.split.decode_generation;
        let worker = self.worker.clone();

        cx.spawn_in(window, async move |weak_self, cx| {
            let rotated = cx
                .background_executor()
                .spawn(async move { worker.run_action(&target_path, action_id) })
                .await;

            let _ = weak_self.update(cx, |this, cx| {
                if this.decode_generation != gen_id
                    || this.split.decode_generation != split_gen
                    || !this.visible
                {
                    return;
                }
                if let Ok(rotated_doc) = rotated {
                    this.surface.image.rotation_quarters = next_q;
                    this.surface.image.stage.pan = (0.0, 0.0);
                    if let PreviewBody::Image {
                        format,
                        encoded_bytes,
                        ..
                    } = &rotated_doc.body
                    {
                        this.surface.image.cached_image = Some(Arc::new(Image::from_bytes(
                            to_gpui_image_format(*format),
                            encoded_bytes.clone(),
                        )));
                    }
                    let arc_doc = Arc::new(rotated_doc);
                    if this.split.doc.is_some() {
                        this.split.doc = Some(arc_doc);
                    } else {
                        this.document = Some(arc_doc);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Executes a plugin-contributed action asynchronously off the GPUI UI thread.
    pub fn run_plugin_action(
        &mut self,
        action_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action_id == "install_plugin" {
            self.install_current_plugin(cx);
            return;
        }
        let Some(path) = self.active_display_path() else {
            return;
        };
        let gen_id = self.decode_generation;
        let split_gen = self.split.decode_generation;
        let worker = self.worker.clone();
        let action_owned = action_id.to_string();
        let path_bg = path.clone();

        cx.spawn_in(window, async move |weak_self, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { worker.run_action(&path_bg, &action_owned) })
                .await;

            let _ = weak_self.update_in(cx, |this, window, cx| {
                if this.decode_generation != gen_id
                    || this.split.decode_generation != split_gen
                    || !this.visible
                {
                    return;
                }
                if let Ok(updated_doc) = result {
                    window.set_window_title(&format!("Glimpse — {}", updated_doc.title));
                    this.prepare_document_surfaces(&updated_doc, Some(&path), window, cx);
                    let arc_doc = Arc::new(updated_doc);
                    if this.split.doc.is_some() {
                        this.split.doc = Some(arc_doc);
                    } else {
                        this.document = Some(arc_doc);
                    }
                    this.refresh_search_matches();
                    this.rebuild_prepared_text_cache();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn install_current_plugin(&mut self, cx: &mut Context<Self>) {
        let Some(pkg_path) = self.active_display_path() else {
            return;
        };
        let plugins_dir = default_plugins_dir();
        let s = self.locale.strings();
        match install_package(&pkg_path, &plugins_dir) {
            Ok(installed) => {
                self.cache.clear();
                self.worker.reload_plugins();
                self.preloader_worker.reload_plugins();
                self.status_notice = Some(format!(
                    "{} ({} v{})",
                    s.toast_plugin_installed, installed.manifest.name, installed.manifest.version
                ));
            }
            Err(err) => {
                self.status_notice = Some(format!("{}: {err}", s.toast_plugin_failed));
            }
        }
        cx.notify();
    }
}
