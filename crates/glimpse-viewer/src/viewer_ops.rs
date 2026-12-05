use std::{
    borrow::Cow,
    collections::HashSet,
    fs,
    ops::Range,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use glimpse_core::{
    CacheKey, CancelToken, ContributorActionRequest, ContributorActionResponse, EmbeddedTarget,
    EventTarget, FileProbe, HighlightRequest, HighlightResponse, HostEffect, ImageFormatKind,
    MediaSource, PageFitMode, PluginView, PreviewErrorInfo, RenderContext, UiNode,
    VirtualTextSnapshot, build_hex_fallback_view,
};
use glimpse_platform::{PlatformBridge, native_platform};
use gpui_kit::{
    base::{TextSelection, TextSelectionHandle},
    component::input::{InputEvent, InputState},
    *,
};

use crate::{
    ipc_queue::{open_via_worker_cached, open_via_worker_cached_cancellable},
    state::{
        ActiveWebFrame, BusyContributorJob, EmbeddedSlotState, GlimpseViewer, LightboxState,
        MAX_VIEWPORT_HL_CACHE_ENTRIES, ViewSurfaceState, ViewportHighlightResult,
        VirtualTextOverlay, VirtualTextSurface,
    },
    ui_runtime::{
        media_stage::{
            ImageStageState, sniff_image_format_and_dims, to_gpui_image_format, wrap_rotated_svg,
        },
        page_flow::{PAGE_FLOW_MAX_ZOOM, PAGE_FLOW_MIN_ZOOM, PageFlowState},
        virtual_text::{MAX_TEXT_SELECTION_POOL, PreparedTextView, ViewportSliceKey},
    },
    worker_client::{WorkerDispatchResult, extract_worker_error},
};

const MAX_SVG_RASTER_DIM: u32 = 4096;
const VIEWPORT_HL_LEFT_CONTEXT_BYTES: usize = 512;
const RAPID_NAV_BURST_WINDOW: Duration = Duration::from_millis(260);
const RAPID_NAV_DEBOUNCE: Duration = Duration::from_millis(55);

impl GlimpseViewer {
    /// Builds the universal locale + appearance context forwarded to plugins and capabilities.
    pub fn render_context(&self) -> RenderContext {
        RenderContext {
            locale: self.locale.to_config_tag().to_string(),
            dark_mode: self.dark_mode,
        }
    }

    pub fn current_path(&self) -> Option<&PathBuf> {
        self.paths.get(self.current_index)
    }

    /// Returns the path of the active previewed target (embedded slot target if open, else primary).
    pub fn active_display_path(&self) -> Option<PathBuf> {
        if let Some(emb) = &self.embedded
            && emb.view.is_some()
        {
            return Some(emb.target_path().clone());
        }
        self.current_path().cloned()
    }

    /// Returns the currently focused [`PluginView`] (embedded child view if open, else primary view).
    pub fn active_view(&self) -> Option<&Arc<PluginView>> {
        if let Some(emb) = &self.embedded
            && let Some(view) = &emb.view
        {
            return Some(view);
        }
        self.view.as_ref()
    }

    pub fn active_surface(&self) -> &ViewSurfaceState {
        if self.embedded.as_ref().is_some_and(|e| e.view.is_some()) {
            &self.embedded.as_ref().unwrap().surface
        } else {
            &self.surface
        }
    }

    pub fn active_surface_mut(&mut self) -> &mut ViewSurfaceState {
        if self.embedded.as_ref().is_some_and(|e| e.view.is_some()) {
            &mut self.embedded.as_mut().unwrap().surface
        } else {
            &mut self.surface
        }
    }

    /// Releases all GPU image textures & SVG `RenderImage`s owned by `surface` immediately via
    /// `window.drop_image` + `remove_asset` so switching files or hiding never accumulates VRAM/RAM.
    pub fn release_surface_images_for(
        surface: &mut ViewSurfaceState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (_, (render_img, _)) in surface.rendered_svgs.drain() {
            let _ = window.drop_image(render_img);
        }
        let mut drop_img = |img: Arc<Image>| {
            if let Some(render_img) = img.clone().get_render_image(window, cx) {
                let _ = window.drop_image(render_img);
            }
            img.remove_asset(cx);
        };
        for (_, img) in surface.blob_images.drain() {
            drop_img(img);
        }
        for (_, (img, _, _)) in surface.file_images.drain() {
            drop_img(img);
        }
        for (_, (img, _, _)) in surface.remote_images.drain() {
            drop_img(img);
        }
        if let Some(lb) = surface.lightbox.take() {
            drop_img(lb.image);
        }
        surface.svg_sources.clear();
        surface.parsed_svgs.clear();
    }

    pub fn release_surface_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        Self::release_surface_images_for(&mut self.surface, window, cx);
        if let Some(emb) = &mut self.embedded {
            Self::release_surface_images_for(&mut emb.surface, window, cx);
        }
    }

    pub fn clear_embedded_slot(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        if let Some(mut emb) = self.embedded.take() {
            if let Some(win) = window {
                Self::release_surface_images_for(&mut emb.surface, win, cx);
            }
            if let Some(tmp) = emb.temp_file_to_cleanup.take() {
                let _ = fs::remove_file(tmp);
            }
            self.webview.hide();
        }
    }

    /// Closes the active embedded preview slot immediately (collapsing its split on the current
    /// frame) and dispatches the parent plugin's declarative `on_close` event, if declared.
    pub fn close_embedded_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on_close = self.embedded.as_mut().and_then(|emb| emb.on_close.take());
        self.clear_embedded_slot(Some(window), cx);
        if let Some(target) = on_close {
            self.dispatch_event(target, false, window, cx);
        }
        cx.notify();
    }

    pub fn load_current(
        &mut self,
        from_navigation: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let generation = self.decode_gen_atomic.fetch_add(1, Ordering::SeqCst) + 1;
        self.decode_generation = generation;
        // Abort any obsolete in-flight decode or neighbor preload immediately.
        self.preload_generation.fetch_add(1, Ordering::Relaxed);
        self.remote_image_gen.fetch_add(1, Ordering::Relaxed);
        self.worker.cancel_in_flight();

        let now = Instant::now();
        let rapid_burst = from_navigation
            && self
                .last_nav_at
                .is_some_and(|prev| now.duration_since(prev) < RAPID_NAV_BURST_WINDOW);
        self.last_nav_at = Some(now);

        self.webview.hide();
        self.clear_embedded_slot(Some(window), cx);
        self.status_notice = None;
        self.error_info = None;
        crate::crash_guard::clear_pending_ui_error();
        TextSelection::clear(window, cx);

        let Some(path) = self.current_path().cloned() else {
            self.view = None;
            self.loading_target = None;
            crate::crash_guard::set_active_preview_target(None);
            return;
        };

        crate::crash_guard::set_active_preview_target(Some(path.clone()));

        if let Some(crash_report) = PreviewErrorInfo::take_matching_crash_report(&path) {
            self.view = None;
            self.loading_target = None;
            self.error_info = Some(crash_report);
            self.error_scroll_handle.set_offset(point(px(0.0), px(0.0)));
            window.set_window_title(&format!(
                "Glimpse — {}",
                path.file_name().and_then(|n| n.to_str()).unwrap_or("Error")
            ));
            cx.notify();
            return;
        }

        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());

        // Metadata-only cache lookup (NEVER opens the file / reads 8KB on the GPUI main thread!).
        if let Some((key, file_size, is_dir)) = CacheKey::from_path_metadata(&path) {
            if let Some(hit) = self.cache.get(&key) {
                self.apply_primary_view(hit, &path, window, cx);
                self.preload_neighbors(cx);
                return;
            }
            self.loading_target = Some((name.clone(), file_size, is_dir));
        } else {
            self.loading_target = Some((name.clone(), 0, false));
        }
        self.view = None;
        window.set_window_title(&format!("Glimpse — {name}"));

        let worker = Arc::clone(&self.worker);
        let cache = Arc::clone(&self.cache);
        let decode_gen_atomic = Arc::clone(&self.decode_gen_atomic);
        let target_path = path.clone();
        let render_ctx = self.render_context();

        cx.spawn_in(window, async move |weak_self, cx| {
            if rapid_burst {
                cx.background_executor().timer(RAPID_NAV_DEBOUNCE).await;
                if decode_gen_atomic.load(Ordering::SeqCst) != generation {
                    return;
                }
            }

            let path_for_bg = target_path.clone();
            let gen_for_bg = Arc::clone(&decode_gen_atomic);
            let result = cx
                .background_executor()
                .spawn(async move {
                    open_via_worker_cached_cancellable(
                        &path_for_bg,
                        &worker,
                        &cache,
                        3,
                        &render_ctx,
                        generation,
                        &gen_for_bg,
                    )
                })
                .await;

            let _ = weak_self.update_in(cx, |this, window, cx| {
                if this.decode_generation != generation {
                    return;
                }
                match result {
                    Ok(Some(view)) => {
                        this.loading_target = None;
                        this.apply_primary_view(view, &target_path, window, cx);
                        this.preload_neighbors(cx);
                    }
                    Ok(None) => {
                        // Cleanly cancelled/superseded by a newer navigation step.
                    }
                    Err(err) => {
                        this.loading_target = None;
                        this.view = None;
                        let info = extract_worker_error(&err).cloned().unwrap_or_else(|| {
                            PreviewErrorInfo::from_anyhow_or_core("glimpse-viewer", &err)
                                .with_path(&target_path)
                        });
                        this.error_info = Some(info);
                        this.error_scroll_handle.set_offset(point(px(0.0), px(0.0)));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Re-fetches active primary and/or embedded [`PluginView`]s in place after a live locale or
    /// dark/light theme change, preserving scroll position and any open embedded preview file.
    pub fn reload_active_views_for_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let render_ctx = self.render_context();

        // If an embedded preview is currently open (e.g. a file inside a folder or archive),
        // refresh the embedded view in place without deleting its backing temp file.
        if let Some(emb) = &mut self.embedded {
            emb.decode_generation = emb.decode_generation.wrapping_add(1);
            let emb_gen = emb.decode_generation;
            let slot_id = emb.slot_id.clone();
            let open_path = emb.target_path().clone();
            let worker = Arc::clone(&self.worker);
            let cache = Arc::clone(&self.cache);
            let emb_ctx = render_ctx.clone();
            cx.spawn_in(window, async move |weak_self, cx| {
                let p_bg = open_path.clone();
                let result = cx
                    .background_executor()
                    .spawn(
                        async move { open_via_worker_cached(&p_bg, &worker, &cache, 3, &emb_ctx) },
                    )
                    .await;
                let _ = weak_self.update_in(cx, |this, window, cx| {
                    let matches_slot = this
                        .embedded
                        .as_ref()
                        .is_some_and(|e| e.slot_id == slot_id && e.decode_generation == emb_gen);
                    if !matches_slot {
                        return;
                    }
                    if let Ok(child_view) = result {
                        if let Some(emb) = &mut this.embedded {
                            Self::release_surface_images_for(&mut emb.surface, window, cx);
                            emb.surface = ViewSurfaceState::default();
                            emb.loading = false;
                            emb.error = None;
                            emb.view = Some(child_view.clone());
                        }
                        this.prepare_view_surfaces(
                            &child_view,
                            true,
                            open_path.parent(),
                            window,
                            cx,
                        );
                        this.refresh_search_matches();
                        this.maintenance_wake.notify();
                        cx.notify();
                    }
                });
            })
            .detach();
            return;
        }

        let Some(target_path) = self.current_path().cloned() else {
            return;
        };
        self.decode_generation = self.decode_generation.wrapping_add(1);
        let generation = self.decode_generation;
        let worker = Arc::clone(&self.worker);
        let cache = Arc::clone(&self.cache);
        cx.spawn_in(window, async move |weak_self, cx| {
            let p_bg = target_path.clone();
            let result = cx
                .background_executor()
                .spawn(
                    async move { open_via_worker_cached(&p_bg, &worker, &cache, 3, &render_ctx) },
                )
                .await;
            let _ = weak_self.update_in(cx, |this, window, cx| {
                if this.decode_generation != generation {
                    return;
                }
                if let Ok(view) = result {
                    this.apply_primary_view(view, &target_path, window, cx);
                }
            });
        })
        .detach();
    }

    pub fn apply_primary_view(
        &mut self,
        view: Arc<PluginView>,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same_scroll_preserve = self
            .view
            .as_ref()
            .is_some_and(|prev| prev.plugin_id == view.plugin_id && prev.title == view.title);
        let prev_scrolls: Vec<(String, Point<Pixels>)> = if same_scroll_preserve {
            self.surface
                .scroll_handles
                .iter()
                .map(|(k, h)| (k.clone(), h.offset()))
                .collect()
        } else {
            Vec::new()
        };
        let prev_sidebar_open = if same_scroll_preserve {
            self.surface.sidebar_open
        } else {
            None
        };

        Self::release_surface_images_for(&mut self.surface, window, cx);
        self.surface = ViewSurfaceState::default();
        self.surface.sidebar_open = prev_sidebar_open;
        self.view = Some(view.clone());
        self.error_info = None;
        window.set_window_title(&format!("Glimpse — {}", view.title));

        self.prepare_view_surfaces(&view, false, path.parent(), window, cx);

        for (k, off) in prev_scrolls {
            if let Some(h) = self.surface.scroll_handles.get(&k) {
                h.set_offset(off);
            }
        }

        // Check if this view contains a `UiNode::EmbeddedPreview` and auto-sync its nested slot.
        if let Some((slot_id, target, title_override, on_close)) = find_embedded_preview(&view.body)
        {
            self.sync_embedded_slot(slot_id, target, title_override, on_close, window, cx);
        } else {
            self.clear_embedded_slot(Some(window), cx);
        }

        self.refresh_search_matches();
        self.maintenance_wake.notify();
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn sync_embedded_slot(
        &mut self,
        slot_id: String,
        target: EmbeddedTarget,
        title_override: Option<String>,
        on_close: Option<EventTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(existing) = &mut self.embedded
            && existing.slot_id == slot_id
            && existing.target == target
        {
            existing.title_override = title_override;
            existing.on_close = on_close;
            return;
        }
        self.clear_embedded_slot(Some(window), cx);

        let temp_cleanup = match &target {
            EmbeddedTarget::TempFile { path, .. } => Some(path.clone()),
            EmbeddedTarget::Path { .. } => None,
        };
        let open_path = match &target {
            EmbeddedTarget::Path { path } | EmbeddedTarget::TempFile { path, .. } => path.clone(),
        };

        let gen_id = self.decode_generation.wrapping_add(1);
        self.embedded = Some(EmbeddedSlotState {
            slot_id: slot_id.clone(),
            target,
            title_override,
            on_close,
            view: None,
            loading: true,
            error: None,
            temp_file_to_cleanup: temp_cleanup,
            surface: ViewSurfaceState::default(),
            decode_generation: gen_id,
        });

        let worker = Arc::clone(&self.worker);
        let cache = Arc::clone(&self.cache);
        let render_ctx = self.render_context();
        cx.spawn_in(window, async move |weak_self, cx| {
            let p_bg = open_path.clone();
            let result = cx
                .background_executor()
                .spawn(
                    async move { open_via_worker_cached(&p_bg, &worker, &cache, 3, &render_ctx) },
                )
                .await;

            let _ = weak_self.update_in(cx, |this, window, cx| {
                let matches_slot = this
                    .embedded
                    .as_ref()
                    .is_some_and(|e| e.slot_id == slot_id && e.decode_generation == gen_id);
                if !matches_slot {
                    return;
                }
                match result {
                    Ok(child_view) => {
                        if let Some(emb) = &mut this.embedded {
                            emb.loading = false;
                            emb.error = None;
                            emb.view = Some(child_view.clone());
                        }
                        this.prepare_view_surfaces(
                            &child_view,
                            true,
                            open_path.parent(),
                            window,
                            cx,
                        );
                        this.refresh_search_matches();
                        this.maintenance_wake.notify();
                        cx.notify();
                    }
                    Err(err) => {
                        let info = extract_worker_error(&err).cloned().unwrap_or_else(|| {
                            PreviewErrorInfo::from_anyhow_or_core("glimpse-viewer", &err)
                                .with_path(&open_path)
                        });
                        if let Some(emb) = &mut this.embedded {
                            emb.loading = false;
                            emb.error = Some(info);
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Walks ANY [`PluginView`] tree generically to prepare GPUI images, parsed SVGs, font blobs,
    /// scroll handles, virtual-text caches, input entities, selection handle pools, and WebFrame metadata.
    pub fn prepare_view_surfaces(
        &mut self,
        view: &PluginView,
        is_embedded: bool,
        base_dir: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // 1. Register any declared transient FontAssets into GPUI's text system once per family.
        for font_asset in &view.font_assets {
            if !self.registered_fonts.contains(&font_asset.family)
                && let Some(bytes) = view.blobs.get(&font_asset.blob_id)
            {
                let _ = cx.text_system().add_fonts(vec![Cow::Owned(bytes.clone())]);
                self.registered_fonts.insert(font_asset.family.clone());
            }
        }

        let mut remote_urls: Vec<String> = Vec::new();
        let mut input_specs: Vec<InputSpec> = Vec::new();
        let mut selectable_count = 0usize;
        let mut has_virtual_text = false;

        let search = self.search.matcher.clone();
        let surface = if is_embedded {
            &mut self
                .embedded
                .as_mut()
                .expect("embedded slot active")
                .surface
        } else {
            &mut self.surface
        };

        let mut roots = vec![&view.body];
        if let Some(sb) = &view.left_sidebar {
            roots.push(&sb.body);
        }

        for root in roots {
            collect_node_surfaces(
                root,
                view,
                surface,
                &search,
                base_dir,
                &mut remote_urls,
                &mut input_specs,
                &mut selectable_count,
                &mut has_virtual_text,
                cx,
            );
        }

        // Allocate reusable TextSelectionHandle pool (bounded to MAX_TEXT_SELECTION_POOL).
        let needed_handles = if has_virtual_text {
            MAX_TEXT_SELECTION_POOL
        } else {
            selectable_count.min(MAX_TEXT_SELECTION_POOL)
        };
        let mut handles = Vec::with_capacity(needed_handles);
        let mut subs = Vec::with_capacity(needed_handles);
        for _ in 0..needed_handles {
            let h = TextSelectionHandle::new("", cx);
            let sub = h.refresh_window_on_change(window, cx);
            handles.push(h);
            subs.push(sub);
        }
        surface.selection_handles = handles;
        surface.selection_subscriptions = subs;

        // Create `InputState` entities for any `UiNode::Input` widgets declared by the plugin.
        for (input_id, initial_val, placeholder, on_change, on_submit) in input_specs {
            let val_clone = initial_val.clone();
            let ph_clone = placeholder.clone();
            let entity = cx.new(|cx| {
                let mut st = InputState::new(window, cx).placeholder(ph_clone);
                if !val_clone.is_empty() {
                    st.set_value(val_clone, window, cx);
                }
                st
            });
            let id_for_sub = input_id.clone();
            let sub = cx.subscribe_in(
                &entity,
                window,
                move |this, input, event: &InputEvent, window, cx| {
                    if input.read(cx).is_composing() {
                        this.last_ime_composing_at = Some(Instant::now());
                    }
                    let val = input.read(cx).value().to_string();
                    let surf = if is_embedded {
                        this.embedded.as_mut().map(|e| &mut e.surface)
                    } else {
                        Some(&mut this.surface)
                    };
                    if let Some(s) = surf
                        && let Some((_, stored)) = s.text_inputs.get_mut(&id_for_sub)
                    {
                        *stored = val.clone();
                    }
                    match event {
                        InputEvent::Change => {
                            if let Some(target) = &on_change {
                                let t = inject_event_payload(target, val);
                                this.dispatch_event(t, is_embedded, window, cx);
                            } else {
                                cx.notify();
                            }
                        }
                        InputEvent::PressEnter { .. } => {
                            if let Some(target) = &on_submit {
                                let t = inject_event_payload(target, val);
                                this.dispatch_event(t, is_embedded, window, cx);
                            }
                        }
                        _ => {}
                    }
                },
            );
            let target_surface = if is_embedded {
                &mut self.embedded.as_mut().unwrap().surface
            } else {
                &mut self.surface
            };
            target_surface
                .text_inputs
                .insert(input_id, (entity, initial_val));
            target_surface.input_subscriptions.push(sub);
        }

        // Spawn bounded background fetches for any `MediaSource::RemoteUrl` references.
        if !remote_urls.is_empty() {
            let mut seen = HashSet::new();
            let unique_urls: Vec<String> = remote_urls
                .into_iter()
                .filter(|u| seen.insert(u.clone()))
                .take(16)
                .collect();
            let img_gen = self.remote_image_gen.load(Ordering::Relaxed);
            let tx = self.remote_img_tx.clone();
            let target_surface = if is_embedded {
                &mut self.embedded.as_mut().unwrap().surface
            } else {
                &mut self.surface
            };
            target_surface.pending_remote_images = unique_urls.len();

            for url in unique_urls {
                let tx_one = tx.clone();
                let gen_ref = Arc::clone(&self.remote_image_gen);
                std::thread::spawn(move || {
                    if gen_ref.load(Ordering::Relaxed) != img_gen {
                        return;
                    }
                    if let Some(bytes) = fetch_remote_image_bytes(&url) {
                        let _ = tx_one.send((img_gen, is_embedded, url, bytes));
                    }
                });
            }
        }
    }

    /// Dynamically rasterizes all pure-Rust `ParsedSvg`s at exact zoom × DPI (max 4096px),
    /// immediately evicting obsolete GPU `RenderImage`s via `window.drop_image`.
    pub fn ensure_svgs_rasterized(&mut self, window: &mut Window, cx: &App) {
        let scale_factor = window.scale_factor().max(1.0);
        Self::rasterize_surface_svgs(&mut self.surface, scale_factor, window, cx);
        if let Some(emb) = &mut self.embedded {
            Self::rasterize_surface_svgs(&mut emb.surface, scale_factor, window, cx);
        }
    }

    fn rasterize_surface_svgs(
        surface: &mut ViewSurfaceState,
        scale_factor: f32,
        window: &mut Window,
        cx: &App,
    ) {
        let media_ids: Vec<String> = surface.svg_sources.keys().cloned().collect();
        for media_id in media_ids {
            let rot = surface.media_rotations.get(&media_id).copied().unwrap_or(0) % 4;
            let Some(raw_bytes) = surface.svg_sources.get(&media_id).cloned() else {
                continue;
            };
            let needs_reparse = surface
                .parsed_svgs
                .get(&media_id)
                .is_none_or(|(_, r)| *r != rot);
            if needs_reparse {
                let rotated = wrap_rotated_svg(&raw_bytes, rot);
                if let Ok(parsed) = cx.svg_renderer().parse_svg(&rotated) {
                    surface
                        .parsed_svgs
                        .insert(media_id.clone(), (Arc::new(parsed), rot));
                }
            }

            let Some((parsed, parsed_rot)) = surface.parsed_svgs.get(&media_id).cloned() else {
                continue;
            };
            let (raw_w, raw_h) = glimpse_core::parse_svg_dimensions(&raw_bytes);
            let nat_w = raw_w.unwrap_or(800).max(1);
            let nat_h = raw_h.unwrap_or(600).max(1);
            let (eff_w, eff_h) = if parsed_rot % 2 == 1 {
                (nat_h, nat_w)
            } else {
                (nat_w, nat_h)
            };
            let zoom = surface
                .media_stages
                .get(&media_id)
                .map(|st| st.effective_scale(eff_w, eff_h))
                .unwrap_or(1.0);

            let mut dev_w = (eff_w as f32 * zoom * scale_factor).round().max(16.0);
            let mut dev_h = (eff_h as f32 * zoom * scale_factor).round().max(16.0);
            let max_dim = dev_w.max(dev_h);
            if max_dim > MAX_SVG_RASTER_DIM as f32 {
                let ratio = MAX_SVG_RASTER_DIM as f32 / max_dim;
                dev_w = (dev_w * ratio).round().max(16.0);
                dev_h = (dev_h * ratio).round().max(16.0);
            }
            let key = (dev_w as u32, dev_h as u32, parsed_rot);
            if surface
                .rendered_svgs
                .get(&media_id)
                .is_some_and(|(_, (pw, ph, pr))| {
                    *pr == key.2 && pw.abs_diff(key.0) <= 4 && ph.abs_diff(key.1) <= 4
                })
            {
                continue;
            }

            let target_size = Size::new(DevicePixels(key.0 as i32), DevicePixels(key.1 as i32));
            if let Ok(render_img) = cx
                .svg_renderer()
                .render_parsed(&parsed, SvgSize::ExactSize(target_size))
                && let Some((old_img, _)) =
                    surface.rendered_svgs.insert(media_id, (render_img, key))
            {
                let _ = window.drop_image(old_img);
            }
        }
    }

    /// Polls background remote-image downloads and async viewport highlight batches.
    pub fn poll_background_results(&mut self, cx: &mut Context<Self>) {
        let cur_img_gen = self.remote_image_gen.load(Ordering::Relaxed);
        let mut changed = false;

        while let Ok((img_gen, is_embedded, url, bytes)) = self.remote_img_rx.try_recv() {
            if img_gen != cur_img_gen {
                continue;
            }
            let surf = if is_embedded {
                self.embedded.as_mut().map(|e| &mut e.surface)
            } else {
                Some(&mut self.surface)
            };
            if let Some(surface) = surf {
                surface.pending_remote_images = surface.pending_remote_images.saturating_sub(1);
                if let Some((fmt, w, h)) = sniff_image_format_and_dims(&bytes) {
                    if fmt == ImageFormatKind::Svg {
                        surface.svg_sources.insert(url.clone(), bytes);
                    } else {
                        let image = Arc::new(Image::from_bytes(to_gpui_image_format(fmt), bytes));
                        surface.remote_images.insert(url, (image, w, h));
                    }
                    changed = true;
                }
            }
        }

        while let Ok(res) = self.hl_rx.try_recv() {
            if res.generation != self.decode_generation {
                continue;
            }
            let surf = if res.is_embedded {
                self.embedded.as_mut().map(|e| &mut e.surface)
            } else {
                Some(&mut self.surface)
            };
            if let Some(surface) = surf
                && let Some(vt) = surface.virtual_texts.get_mut(&res.node_id)
            {
                if vt.viewport_hl_cache.len() + res.entries.len() > MAX_VIEWPORT_HL_CACHE_ENTRIES {
                    vt.viewport_hl_cache.clear();
                }
                for (key, spans) in res.entries {
                    vt.viewport_hl_inflight.remove(&key);
                    vt.viewport_hl_cache.insert(key, spans);
                }
                changed = true;
            }
        }

        if changed {
            cx.notify();
        }
    }

    /// Dispatches one batched background `worker.call_capability("text.highlight", ...)` call
    /// for all newly visible unhighlighted `VirtualText` slices (using 512B left context for
    /// mid-line horizontal slices of minified multi-MB files).
    pub fn request_viewport_highlights(
        &mut self,
        is_embedded: bool,
        requests: Vec<(String, String, ViewportSliceKey)>,
    ) {
        if requests.is_empty() {
            return;
        }
        let view_opt = if is_embedded {
            self.embedded.as_ref().and_then(|e| e.view.clone())
        } else {
            self.view.clone()
        };
        let Some(view) = view_opt else {
            return;
        };

        let dark_mode = self.dark_mode;
        let base_render_ctx = self.render_context();

        let mut grouped: std::collections::HashMap<(String, String), Vec<ViewportSliceKey>> =
            std::collections::HashMap::new();
        let surf = if is_embedded {
            match self.embedded.as_mut() {
                Some(e) => &mut e.surface,
                None => return,
            }
        } else {
            &mut self.surface
        };

        for (node_id, cap_name, key) in requests {
            let vt = surf.virtual_texts.entry(node_id.clone()).or_default();
            if vt.viewport_hl_cache.contains_key(&key) || !vt.viewport_hl_inflight.insert(key) {
                continue;
            }
            grouped.entry((node_id, cap_name)).or_default().push(key);
        }

        for ((node_id, cap_name), keys) in grouped {
            let Some((_, _, lang_hint, file_name)) = find_virtual_text_by_id(&view.body, &node_id)
            else {
                continue;
            };
            let Some(prepared) = surf
                .virtual_texts
                .get(&node_id)
                .and_then(|vt| vt.prepared.as_ref())
            else {
                continue;
            };

            let mut jobs: Vec<(ViewportSliceKey, String, Option<String>)> =
                Vec::with_capacity(keys.len());
            for key in keys {
                let (line_idx, start, end) = key;
                if let Some(line) = prepared.lines.get(line_idx)
                    && start < end
                    && end <= line.plain.len()
                    && line.plain.is_char_boundary(start)
                    && line.plain.is_char_boundary(end)
                {
                    let slice = line.plain[start..end].to_string();
                    let left_ctx = if start > 0 {
                        let mut ctx_start = start.saturating_sub(VIEWPORT_HL_LEFT_CONTEXT_BYTES);
                        while ctx_start < start && !line.plain.is_char_boundary(ctx_start) {
                            ctx_start += 1;
                        }
                        Some(line.plain[ctx_start..start].to_string())
                    } else {
                        None
                    };
                    jobs.push((key, slice, left_ctx));
                }
            }
            if jobs.is_empty() {
                continue;
            }

            let worker = Arc::clone(&self.worker);
            let tx = self.hl_tx.clone();
            let generation = self.decode_generation;
            let lang = lang_hint.map(str::to_string);
            let fname = file_name.to_string();
            let render_ctx = base_render_ctx.clone();

            std::thread::spawn(move || {
                let mut results = Vec::with_capacity(jobs.len());
                // Batch contiguous whole-line slices (left_context == None) into a single IPC call
                // and run mid-line horizontal slices individually with `left_context`.
                let mut whole_line_keys = Vec::new();
                let mut whole_line_buf = String::new();
                let mut contextual_jobs = Vec::new();

                for (key, slice, left_ctx) in jobs {
                    if left_ctx.is_none() {
                        if !whole_line_buf.is_empty() {
                            whole_line_buf.push('\n');
                        }
                        whole_line_buf.push_str(&slice);
                        whole_line_keys.push(key);
                    } else {
                        contextual_jobs.push((key, slice, left_ctx));
                    }
                }

                if !whole_line_keys.is_empty() {
                    let req = HighlightRequest {
                        content: whole_line_buf,
                        language_hint: lang.clone(),
                        file_name: fname.clone(),
                        left_context: None,
                        max_lines: Some(whole_line_keys.len() + 4),
                        dark_mode,
                    };
                    if let Ok(req_json) = serde_json::to_string(&req)
                        && let Ok(Some(resp_json)) =
                            worker.call_capability(&cap_name, None, &req_json, &render_ctx)
                        && let Ok(resp) = serde_json::from_str::<HighlightResponse>(&resp_json)
                    {
                        for (idx, key) in whole_line_keys.into_iter().enumerate() {
                            let styles = resp
                                .lines
                                .get(idx)
                                .map(|spans| styled_spans_to_highlights(spans))
                                .unwrap_or_default();
                            results.push((key, styles));
                        }
                    }
                }

                for (key, slice, left_ctx) in contextual_jobs {
                    let req = HighlightRequest {
                        content: slice,
                        language_hint: lang.clone(),
                        file_name: fname.clone(),
                        left_context: left_ctx,
                        max_lines: Some(4),
                        dark_mode,
                    };
                    if let Ok(req_json) = serde_json::to_string(&req)
                        && let Ok(Some(resp_json)) =
                            worker.call_capability(&cap_name, None, &req_json, &render_ctx)
                        && let Ok(resp) = serde_json::from_str::<HighlightResponse>(&resp_json)
                    {
                        let styles = resp
                            .lines
                            .first()
                            .map(|spans| styled_spans_to_highlights(spans))
                            .unwrap_or_default();
                        results.push((key, styles));
                    }
                }

                if !results.is_empty() {
                    let _ = tx.send(ViewportHighlightResult {
                        generation,
                        is_embedded,
                        node_id,
                        entries: results,
                    });
                }
            });
        }
    }

    /// Universal event dispatcher for ALL header items, status pills, buttons, rows, tabs, and menus.
    pub fn dispatch_event(
        &mut self,
        target: EventTarget,
        is_embedded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match target {
            EventTarget::Host { effect } => {
                self.execute_host_effect(effect, is_embedded, window, cx);
            }
            EventTarget::Plugin { event_id, payload } => {
                self.dispatch_plugin_event(is_embedded, event_id, payload, window, cx);
            }
            EventTarget::Contributor {
                plugin_id,
                capability,
                action_id,
                payload,
                busy_label,
            } => {
                self.dispatch_contributor_event(
                    is_embedded,
                    plugin_id,
                    capability,
                    action_id,
                    payload,
                    busy_label,
                    window,
                    cx,
                );
            }
        }
    }

    pub fn execute_host_effect(
        &mut self,
        effect: HostEffect,
        is_embedded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let s = self.locale.strings();
        match effect {
            HostEffect::CopyText { text, toast } => {
                cx.write_to_clipboard(ClipboardItem::new_string(text));
                self.status_notice = Some(toast.unwrap_or_else(|| s.toast_text_copied.into()));
                cx.notify();
            }
            HostEffect::CopyBlobImage { blob_id, format } => {
                let view = if is_embedded {
                    self.embedded.as_ref().and_then(|e| e.view.as_ref())
                } else {
                    self.view.as_ref()
                };
                let surf = if is_embedded {
                    self.embedded.as_ref().map(|e| &e.surface)
                } else {
                    Some(&self.surface)
                };
                if let Some(img) = surf.and_then(|sf| sf.blob_images.get(&blob_id)) {
                    cx.write_to_clipboard(ClipboardItem::new_image(img.as_ref()));
                    self.status_notice = Some(s.toast_image_copied.into());
                } else if let Some(bytes) = view.and_then(|v| v.blobs.get(&blob_id)) {
                    let img = Image::from_bytes(to_gpui_image_format(format), bytes.clone());
                    cx.write_to_clipboard(ClipboardItem::new_image(&img));
                    self.status_notice = Some(s.toast_image_copied.into());
                }
                cx.notify();
            }
            HostEffect::OpenUrl { url } => {
                open_url_or_path(&url);
            }
            HostEffect::OpenPath { path } => {
                let _ = native_platform().open_with_default(Path::new(&path));
            }
            HostEffect::RevealPath { path } => {
                reveal_in_folder(Path::new(&path));
            }
            HostEffect::OpenLightbox {
                blob_id,
                format,
                width,
                height,
                caption,
            } => {
                let img_opt = {
                    let surf = if is_embedded {
                        self.embedded.as_ref().map(|e| &e.surface)
                    } else {
                        Some(&self.surface)
                    };
                    if let Some(cached) = surf.and_then(|sf| sf.blob_images.get(&blob_id)).cloned()
                    {
                        Some(cached)
                    } else {
                        let view = if is_embedded {
                            self.embedded.as_ref().and_then(|e| e.view.as_ref())
                        } else {
                            self.view.as_ref()
                        };
                        view.and_then(|v| v.blobs.get(&blob_id)).map(|bytes| {
                            Arc::new(Image::from_bytes(
                                to_gpui_image_format(format),
                                bytes.clone(),
                            ))
                        })
                    }
                };
                if let Some(image) = img_opt {
                    self.webview.hide();
                    self.surface.lightbox = Some(LightboxState {
                        image,
                        caption,
                        width: width.max(1),
                        height: height.max(1),
                        stage: ImageStageState::default(),
                    });
                    cx.notify();
                }
            }
            HostEffect::InstallPluginPackage { path } => {
                self.install_plugin_package(PathBuf::from(path), cx);
            }
            HostEffect::OpenEmbeddedPreview { slot_id, target } => {
                self.sync_embedded_slot(slot_id, target, None, None, window, cx);
            }
            HostEffect::CloseEmbeddedPreview { .. } => {
                self.clear_embedded_slot(Some(window), cx);
                cx.notify();
            }
            HostEffect::ScrollListTo { list_id, index } => {
                let surf = if is_embedded {
                    self.embedded.as_mut().map(|e| &mut e.surface)
                } else {
                    Some(&mut self.surface)
                };
                if let Some(sf) = surf {
                    if let Some(flow) = sf.page_flows.get_mut(&list_id) {
                        let clamped = index.min(flow.page_count.saturating_sub(1));
                        flow.active_page = clamped;
                        flow.pending_jump_page = Some(clamped);
                        if let Some(handle) = sf.scroll_handles.get(&list_id) {
                            let bounds = handle.bounds().size;
                            flow.recompute_layout(bounds.width.into(), bounds.height.into());
                            let target_y = flow.scroll_y_for_page(clamped);
                            handle.set_offset(point(handle.offset().x, px(-target_y)));
                        }
                        if let Some(thumb_id) = flow.sync_thumb_list_id.clone() {
                            flow.last_synced_thumb = Some(clamped);
                            sf.synced_list_active.insert(thumb_id.clone(), clamped);
                            if let Some(th) = sf.scroll_handles.get(&thumb_id) {
                                th.scroll_to_item(clamped);
                            }
                        }
                        self.last_scroll_activity = Some(Instant::now());
                        cx.notify();
                    } else if let Some(handle) = sf.scroll_handles.get(&list_id) {
                        handle.scroll_to_top_of_item(index);
                        self.last_scroll_activity = Some(Instant::now());
                        cx.notify();
                    }
                }
            }
            HostEffect::PageFlowZoom { flow_id, delta } => {
                self.adjust_page_flow_zoom(is_embedded, &flow_id, delta as isize, None, cx);
            }
            HostEffect::PageFlowSetFit { flow_id, mode } => {
                self.set_page_flow_fit(is_embedded, &flow_id, mode, cx);
            }
            HostEffect::MediaZoom { media_id, delta } => {
                let (w, h) = self.media_dims_for(is_embedded, &media_id);
                let surf = if is_embedded {
                    self.embedded.as_mut().map(|e| &mut e.surface)
                } else {
                    Some(&mut self.surface)
                };
                if let Some(sf) = surf {
                    let stage = sf.media_stages.entry(media_id).or_default();
                    stage.zoom_at(w, h, delta as isize, None);
                }
                cx.notify();
            }
            HostEffect::MediaReset { media_id } => {
                let surf = if is_embedded {
                    self.embedded.as_mut().map(|e| &mut e.surface)
                } else {
                    Some(&mut self.surface)
                };
                if let Some(sf) = surf
                    && let Some(stage) = sf.media_stages.get_mut(&media_id)
                {
                    stage.reset();
                }
                cx.notify();
            }
            HostEffect::MediaRotateCw { media_id } => {
                let surf = if is_embedded {
                    self.embedded.as_mut().map(|e| &mut e.surface)
                } else {
                    Some(&mut self.surface)
                };
                if let Some(sf) = surf {
                    let entry = sf.media_rotations.entry(media_id).or_insert(0);
                    *entry = (*entry + 1) % 4;
                }
                cx.notify();
            }
            HostEffect::MediaToggleCheckerboard { media_id } => {
                let surf = if is_embedded {
                    self.embedded.as_mut().map(|e| &mut e.surface)
                } else {
                    Some(&mut self.surface)
                };
                if let Some(sf) = surf {
                    let entry = sf.media_checkerboards.entry(media_id).or_insert(false);
                    *entry = !*entry;
                }
                cx.notify();
            }
            HostEffect::WebEval { script, .. } => {
                self.webview.eval_script(&script);
                cx.notify();
            }
            HostEffect::ToggleWordWrap => {
                self.prefs.word_wrap = !self.prefs.word_wrap;
                cx.notify();
            }
            HostEffect::ToggleMinimap => {
                self.prefs.show_minimap = !self.prefs.show_minimap;
                cx.notify();
            }
            HostEffect::OpenGoToLine => {
                self.open_goto_line_bar(window, cx);
            }
            HostEffect::AdjustTextZoom { delta } => {
                self.adjust_text_font_size(delta, cx);
            }
            HostEffect::Toast { message } => {
                self.status_notice = Some(message);
                cx.notify();
            }
        }
    }

    fn dispatch_plugin_event(
        &mut self,
        is_embedded: bool,
        event_id: String,
        payload: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (plugin_id, path, session_state) = if is_embedded {
            let Some(emb) = &self.embedded else {
                return;
            };
            let Some(v) = &emb.view else {
                return;
            };
            (
                v.plugin_id.clone(),
                emb.target_path().clone(),
                v.session_state.clone(),
            )
        } else {
            let Some(v) = &self.view else {
                return;
            };
            let Some(p) = self.current_path().cloned() else {
                return;
            };
            (v.plugin_id.clone(), p, v.session_state.clone())
        };

        let worker = Arc::clone(&self.worker);
        let gen_id = self.decode_generation;
        let render_ctx = self.render_context();

        cx.spawn_in(window, async move |weak_self, cx| {
            let p_bg = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    worker.dispatch(
                        &plugin_id,
                        &p_bg,
                        session_state.as_deref(),
                        &event_id,
                        payload.as_deref(),
                        &render_ctx,
                    )
                })
                .await;

            let _ = weak_self.update_in(cx, |this, window, cx| {
                if this.decode_generation != gen_id {
                    return;
                }
                match result {
                    Ok(WorkerDispatchResult::View(new_view)) => {
                        let arc_view: Arc<PluginView> = Arc::from(new_view);
                        if is_embedded {
                            if let Some(emb) = &mut this.embedded {
                                Self::release_surface_images_for(&mut emb.surface, window, cx);
                                emb.surface = ViewSurfaceState::default();
                                emb.view = Some(arc_view.clone());
                            }
                            this.prepare_view_surfaces(&arc_view, true, path.parent(), window, cx);
                            cx.notify();
                        } else {
                            this.apply_primary_view(arc_view, &path, window, cx);
                        }
                    }
                    Ok(WorkerDispatchResult::Effects {
                        effects,
                        session_state: next_session,
                    }) => {
                        if let Some(next_st) = next_session {
                            if is_embedded {
                                if let Some(emb) = &mut this.embedded
                                    && let Some(v) = &mut emb.view
                                {
                                    let mut cloned = (**v).clone();
                                    cloned.session_state = Some(next_st);
                                    *v = Arc::new(cloned);
                                }
                            } else if let Some(v) = &mut this.view {
                                let mut cloned = (**v).clone();
                                cloned.session_state = Some(next_st);
                                *v = Arc::new(cloned);
                            }
                        }
                        for eff in effects {
                            this.execute_host_effect(eff, is_embedded, window, cx);
                        }
                    }
                    Err(err) => {
                        this.status_notice = Some(format!("Action failed: {err}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    #[allow(clippy::too_many_arguments)]
    fn dispatch_contributor_event(
        &mut self,
        is_embedded: bool,
        plugin_id: String,
        capability: String,
        action_id: String,
        payload: Option<String>,
        busy_label: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (view, target_path) = if is_embedded {
            let Some(emb) = &self.embedded else {
                return;
            };
            let Some(v) = emb.view.clone() else {
                return;
            };
            (v, emb.target_path().clone())
        } else {
            let Some(v) = self.view.clone() else {
                return;
            };
            let Some(p) = self.current_path().cloned() else {
                return;
            };
            (v, p)
        };

        let surf = if is_embedded {
            &mut self.embedded.as_mut().unwrap().surface
        } else {
            &mut self.surface
        };

        // 1. Instant 0 ms toggle if a reversible `VirtualTextOverlay` already exists for this action.
        let matching_vt_id = surf.virtual_texts.iter().find_map(|(id, vt)| {
            vt.overlay.as_ref().and_then(|ov| {
                (ov.plugin_id == plugin_id && ov.action_id == action_id && !ov.content.is_empty())
                    .then(|| id.clone())
            })
        });
        if let Some(node_id) = matching_vt_id {
            let search = self.search.matcher.clone();
            let raw_orig = find_virtual_text_by_id(&view.body, &node_id)
                .map(|(_, content, _, _)| content.to_string());
            let orig_hl = find_virtual_text_hl_by_id(&view.body, &node_id);
            let surf = if is_embedded {
                &mut self.embedded.as_mut().unwrap().surface
            } else {
                &mut self.surface
            };
            if let Some(vt) = surf.virtual_texts.get_mut(&node_id)
                && let Some(ov) = &mut vt.overlay
            {
                ov.enabled = !ov.enabled;
                vt.viewport_hl_cache.clear();
                vt.viewport_hl_inflight.clear();
                if ov.enabled {
                    vt.prepared = Some(PreparedTextView::build(
                        &ov.content,
                        ov.highlighted_lines.as_deref(),
                        &search,
                    ));
                } else if let Some(raw) = raw_orig {
                    vt.prepared = Some(PreparedTextView::build(&raw, orig_hl, &search));
                }
            }
            self.refresh_search_matches();
            cx.notify();
            return;
        }

        // Prevent duplicate concurrent contributor calls on the same surface.
        if surf.busy_contributor.is_some() {
            return;
        }
        surf.busy_contributor = Some(BusyContributorJob {
            plugin_id: plugin_id.clone(),
            action_id: action_id.clone(),
            busy_label,
        });
        cx.notify();

        let file_name = target_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let virtual_text =
            view.body
                .find_virtual_text()
                .map(
                    |(node_id, content, lang_hint, vt_fname)| VirtualTextSnapshot {
                        node_id: node_id.to_string(),
                        content: content.to_string(),
                        language_hint: lang_hint.map(str::to_string),
                        file_name: vt_fname.to_string(),
                    },
                );

        let req = ContributorActionRequest {
            action_id: action_id.clone(),
            path: target_path.clone(),
            file_name,
            payload,
            virtual_text,
        };

        let worker = Arc::clone(&self.worker);
        let gen_id = self.decode_generation;
        let pid_bg = plugin_id.clone();
        let cap_bg = capability.clone();
        let render_ctx = self.render_context();

        cx.spawn_in(window, async move |weak_self, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let req_json = serde_json::to_string(&req)?;
                    let resp_json = worker
                        .call_capability(&cap_bg, Some(&pid_bg), &req_json, &render_ctx)?
                        .ok_or_else(|| {
                            anyhow::anyhow!("capability provider `{pid_bg}` unavailable")
                        })?;
                    let resp: ContributorActionResponse = serde_json::from_str(&resp_json)?;
                    Ok::<_, anyhow::Error>(resp)
                })
                .await;

            let _ = weak_self.update_in(cx, |this, window, cx| {
                if this.decode_generation != gen_id {
                    return;
                }
                if is_embedded {
                    if let Some(emb) = &mut this.embedded {
                        emb.surface.busy_contributor = None;
                    }
                } else {
                    this.surface.busy_contributor = None;
                }

                match result {
                    Ok(ContributorActionResponse::ReplaceVirtualText {
                        node_id,
                        content,
                        highlighted_lines,
                        active_label,
                    }) => {
                        let search = this.search.matcher.clone();
                        let surf = if is_embedded {
                            this.embedded.as_mut().map(|e| &mut e.surface)
                        } else {
                            Some(&mut this.surface)
                        };
                        if let Some(vt) = surf.map(|s| s.virtual_texts.entry(node_id).or_default())
                        {
                            vt.viewport_hl_cache.clear();
                            vt.viewport_hl_inflight.clear();
                            vt.prepared = Some(PreparedTextView::build(
                                &content,
                                highlighted_lines.as_deref(),
                                &search,
                            ));
                            vt.overlay = Some(VirtualTextOverlay {
                                plugin_id,
                                capability,
                                action_id,
                                enabled: true,
                                content,
                                highlighted_lines,
                                active_label,
                            });
                        }
                        this.refresh_search_matches();
                        cx.notify();
                    }
                    Ok(ContributorActionResponse::ReplaceView { view: new_view }) => {
                        let arc_view: Arc<PluginView> = Arc::from(new_view);
                        if is_embedded {
                            if let Some(emb) = &mut this.embedded {
                                Self::release_surface_images_for(&mut emb.surface, window, cx);
                                emb.surface = ViewSurfaceState::default();
                                emb.view = Some(arc_view.clone());
                            }
                            this.prepare_view_surfaces(
                                &arc_view,
                                true,
                                target_path.parent(),
                                window,
                                cx,
                            );
                            cx.notify();
                        } else {
                            this.apply_primary_view(arc_view, &target_path, window, cx);
                        }
                    }
                    Ok(ContributorActionResponse::Effects { effects }) => {
                        for eff in effects {
                            this.execute_host_effect(eff, is_embedded, window, cx);
                        }
                        cx.notify();
                    }
                    Err(err) => {
                        this.status_notice = Some(format!(
                            "{}: {err}",
                            this.locale.strings().toast_action_failed
                        ));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub fn media_dims_for(&self, is_embedded: bool, media_id: &str) -> (u32, u32) {
        let view = if is_embedded {
            self.embedded.as_ref().and_then(|e| e.view.as_ref())
        } else {
            self.view.as_ref()
        };
        if let Some(v) = view
            && let Some((w, h)) = find_media_dims(&v.body, media_id)
        {
            return (w.unwrap_or(800).max(1), h.unwrap_or(600).max(1));
        }
        (800, 600)
    }

    pub fn rebuild_prepared_text_caches(&mut self) {
        let search = self.search.matcher.clone();
        if let Some(view) = self.view.clone() {
            rebuild_vt_caches_for(&view.body, &mut self.surface, &search);
        }
        if let Some(emb) = &mut self.embedded
            && let Some(view) = emb.view.clone()
        {
            rebuild_vt_caches_for(&view.body, &mut emb.surface, &search);
        }
    }

    pub fn open_current_as_hex(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self
            .error_info
            .as_ref()
            .and_then(|e| e.target_path.clone())
            .or_else(|| self.current_path().cloned())
        else {
            return;
        };
        if let Ok(probe) = FileProbe::from_path(&path)
            && let Ok(hex_view) = build_hex_fallback_view(&probe, &CancelToken::new())
        {
            self.apply_primary_view(Arc::new(hex_view), &path, window, cx);
        }
    }

    pub fn install_plugin_package(&mut self, pkg_path: PathBuf, cx: &mut Context<Self>) {
        let s = self.locale.strings();
        let plugins_dir = glimpse_plugin::default_plugins_dir();
        // Release any loaded Windows native `.dll` plugin handles before atomic replacement.
        self.worker.shutdown();
        self.preloader_worker.shutdown();
        match glimpse_plugin::install_package(&pkg_path, &plugins_dir) {
            Ok(installed) => {
                self.cache.clear();
                let _ = glimpse_ipc::send_message(
                    &glimpse_ipc::daemon_endpoint(),
                    &glimpse_ipc::DaemonCommand::RefreshUpdates,
                );
                self.status_notice = Some(format!(
                    "{}: {} v{}",
                    s.toast_plugin_installed, installed.manifest.name, installed.manifest.version
                ));
            }
            Err(err) => {
                self.status_notice = Some(format!("{}: {err}", s.toast_plugin_failed));
            }
        }
        cx.notify();
    }

    pub fn copy_error_log(&mut self, cx: &mut Context<Self>) {
        if let Some(info) = &self.error_info {
            cx.write_to_clipboard(ClipboardItem::new_string(info.to_markdown_report()));
            self.status_notice = Some(self.locale.strings().toast_error_log_copied.into());
            cx.notify();
        }
    }

    pub fn open_error_issue_page(&mut self, cx: &mut Context<Self>) {
        if let Some(info) = &self.error_info
            && let Some(url) = info.issue_url()
            && native_platform().open_url(&url).is_err()
        {
            self.status_notice = Some(self.locale.strings().toast_open_issue_failed.into());
            cx.notify();
        }
    }

    /// Estimates the exact logical `(width, height)` of the primary or embedded preview canvas
    /// synchronously from `window.viewport_size()` before GPUI paints Frame-1 bounds.
    pub fn estimate_content_viewport(&self, window: &Window, is_embedded: bool) -> (f32, f32) {
        let win_sz = window.viewport_size();
        let raw_w: f32 = win_sz.width.into();
        let raw_h: f32 = win_sz.height.into();
        if !raw_w.is_finite() || !raw_h.is_finite() || raw_w < 200.0 || raw_h < 160.0 {
            return (800.0, 640.0);
        }

        // Root `p_2` (16px) + header (~44px) + `gap_2` (8px) + status bar (~26px) + card border (2px).
        let mut w = raw_w - 18.0;
        let h = (raw_h - 96.0).max(200.0);

        if let Some(primary) = &self.view {
            if let Some(sb) = &primary.left_sidebar
                && self.surface.sidebar_open.unwrap_or(sb.default_open)
            {
                let sb_w = self
                    .pane_widths
                    .get(&sb.id)
                    .copied()
                    .unwrap_or(sb.default_width);
                w -= sb_w + 8.0;
            }
            if is_embedded && let UiNode::Split { id, left_width, .. } = &primary.body {
                let left_w = self.pane_widths.get(id).copied().unwrap_or(*left_width);
                w -= left_w + 8.0;
            }
        }

        if is_embedded
            && let Some(emb) = &self.embedded
            && let Some(emb_view) = &emb.view
            && let Some(sb) = &emb_view.left_sidebar
            && emb.surface.sidebar_open.unwrap_or(sb.default_open)
        {
            let sb_w = self
                .pane_widths
                .get(&sb.id)
                .copied()
                .unwrap_or(sb.default_width);
            w -= sb_w + 8.0;
        }

        if self.prefs.show_spotter {
            let insp_w = self
                .pane_widths
                .get(crate::state::PANE_INSPECTOR)
                .copied()
                .unwrap_or(260.0);
            w -= insp_w + 8.0;
        }

        (w.max(240.0), h)
    }

    /// Synchronizes all active `UiNode::PageFlow` & `ImageStage` viewports with real/estimated
    /// bounds and linked sidebar thumbnails right before rendering.
    pub fn sync_page_flows(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let primary_est = self.estimate_content_viewport(window, false);
        let mut need_post_measure_check =
            Self::sync_surface_viewports(&mut self.surface, primary_est);
        if self.embedded.is_some() {
            let emb_est = self.estimate_content_viewport(window, true);
            if let Some(emb) = &mut self.embedded {
                need_post_measure_check |= Self::sync_surface_viewports(&mut emb.surface, emb_est);
            }
        }

        // If any PageFlow/MediaStage painted with a Frame-1 estimate before GPUI populated real
        // bounds, check immediately after Frame 1 prepaint and re-render only if actual bounds
        // differed (e.g. nested split pane), avoiding the 50ms maintenance timer lag.
        if need_post_measure_check {
            let entity = cx.entity().clone();
            window.on_next_frame(move |_, cx| {
                let needs_refresh = {
                    let this = entity.read(cx);
                    Self::surface_bounds_diverged(&this.surface)
                        || this
                            .embedded
                            .as_ref()
                            .is_some_and(|e| Self::surface_bounds_diverged(&e.surface))
                };
                if needs_refresh {
                    entity.update(cx, |_, cx| cx.notify());
                }
            });
        }
    }

    fn surface_bounds_diverged(surface: &ViewSurfaceState) -> bool {
        for (flow_id, flow) in &surface.page_flows {
            if !flow.has_measured_bounds
                && let Some(h) = surface.scroll_handles.get(flow_id)
            {
                let b = h.bounds().size;
                let rw: f32 = b.width.into();
                let rh: f32 = b.height.into();
                if rw > 64.0
                    && rh > 64.0
                    && ((rw - flow.last_viewport_w).abs() > 2.0
                        || (rh - flow.last_viewport_h).abs() > 2.0)
                {
                    return true;
                }
            }
        }
        for stage in surface.media_stages.values() {
            if let (Some(b), Some((ew, eh))) = (stage.bounds.get(), stage.fallback_size) {
                let rw: f32 = b.size.width.into();
                let rh: f32 = b.size.height.into();
                if rw > 64.0 && rh > 64.0 && ((rw - ew).abs() > 2.0 || (rh - eh).abs() > 2.0) {
                    return true;
                }
            }
        }
        false
    }

    fn sync_surface_viewports(surface: &mut ViewSurfaceState, est_vp: (f32, f32)) -> bool {
        let mut had_unmeasured = false;
        for stage in surface.media_stages.values_mut() {
            if stage.bounds.get().is_none() {
                stage.seed_viewport_hint(est_vp.0, est_vp.1);
                had_unmeasured = true;
            } else {
                stage.fallback_size = None;
            }
        }

        let flow_ids: Vec<String> = surface.page_flows.keys().cloned().collect();
        for flow_id in flow_ids {
            let Some(handle) = surface.scroll_handles.get(&flow_id).cloned() else {
                continue;
            };
            let bounds = handle.bounds().size;
            let raw_w: f32 = bounds.width.into();
            let raw_h: f32 = bounds.height.into();
            let measured = raw_w.is_finite() && raw_w > 64.0 && raw_h.is_finite() && raw_h > 64.0;
            let scroll_y: f32 = (-handle.offset().y).into();

            let (active_page, thumb_to_scroll) = {
                let Some(flow) = surface.page_flows.get_mut(&flow_id) else {
                    continue;
                };
                if measured {
                    flow.has_measured_bounds = true;
                    flow.recompute_layout(raw_w, raw_h);
                } else {
                    flow.seed_viewport_hint(est_vp.0, est_vp.1);
                    flow.recompute_layout(flow.last_viewport_w, flow.last_viewport_h);
                    had_unmeasured = true;
                }
                if let Some(jump_idx) = flow.pending_jump_page.take() {
                    let clamped = jump_idx.min(flow.page_count.saturating_sub(1));
                    flow.active_page = clamped;
                    let target_y = flow.scroll_y_for_page(clamped);
                    handle.set_offset(point(handle.offset().x, px(-target_y)));
                } else if flow.page_count > 0 {
                    flow.active_page = flow.page_at_scroll(scroll_y, flow.last_viewport_h);
                }

                let mut scroll_thumb = None;
                if let Some(thumb_id) = flow.sync_thumb_list_id.clone() {
                    if flow.last_synced_thumb != Some(flow.active_page) {
                        flow.last_synced_thumb = Some(flow.active_page);
                        scroll_thumb = Some((thumb_id.clone(), flow.active_page));
                    }
                    surface
                        .synced_list_active
                        .insert(thumb_id, flow.active_page);
                }
                (flow.active_page, scroll_thumb)
            };

            let _ = active_page;
            if let Some((thumb_id, page_idx)) = thumb_to_scroll
                && let Some(th) = surface.scroll_handles.get(&thumb_id)
            {
                th.scroll_to_item(page_idx);
            }
        }
        had_unmeasured
    }

    /// Adjusts zoom directly inside a `UiNode::PageFlow` viewport (`delta == 0` resets to Auto fit),
    /// anchoring the exact 2D document point under `cursor_pos` (or viewport center when `None`)
    /// with zero plugin worker re-rendering.
    pub fn adjust_page_flow_zoom(
        &mut self,
        is_embedded: bool,
        flow_id: &str,
        delta: isize,
        cursor_pos: Option<Point<Pixels>>,
        cx: &mut Context<Self>,
    ) {
        let surf = if is_embedded {
            self.embedded.as_mut().map(|e| &mut e.surface)
        } else {
            Some(&mut self.surface)
        };
        let Some(sf) = surf else {
            return;
        };
        let handle = sf.scroll_handles.get(flow_id).cloned();
        let Some(flow) = sf.page_flows.get_mut(flow_id) else {
            return;
        };

        let (bounds_opt, vp_w, vp_h, old_scroll_x, old_scroll_y) = if let Some(h) = &handle {
            let b = h.bounds();
            let bw: f32 = b.size.width.into();
            let bh: f32 = b.size.height.into();
            (
                (bw.is_finite() && bw > 64.0 && bh.is_finite() && bh > 64.0).then_some(b),
                bw,
                bh,
                (-h.offset().x).into(),
                (-h.offset().y).into(),
            )
        } else {
            (None, flow.last_viewport_w, flow.last_viewport_h, 0.0, 0.0)
        };

        let (old_cw, old_th) = flow.recompute_layout(vp_w, vp_h);
        let eff_vp_w = flow.last_viewport_w;
        let eff_vp_h = flow.last_viewport_h;
        let old_offsets = flow.layout_offsets.clone();
        let old_ratio = flow.effective_zoom_ratio();

        let (rel_x, rel_y) = if let (Some(pos), Some(b)) = (cursor_pos, bounds_opt) {
            let bx: f32 = b.origin.x.into();
            let by: f32 = b.origin.y.into();
            let mx: f32 = pos.x.into();
            let my: f32 = pos.y.into();
            (
                (mx - bx).clamp(0.0, eff_vp_w),
                (my - by).clamp(0.0, eff_vp_h),
            )
        } else {
            (eff_vp_w * 0.5, eff_vp_h * 0.40)
        };

        flow.drag_origin = None;
        if delta == 0 {
            flow.fit_mode = PageFitMode::Auto;
            flow.zoom = 1.0;
        } else {
            let factor = if delta > 0 { 1.18f32 } else { 1.0 / 1.18f32 };
            let next = (old_ratio * factor).clamp(PAGE_FLOW_MIN_ZOOM, PAGE_FLOW_MAX_ZOOM);
            // Snap cleanly near 100% for crisp tactile feel.
            let snapped = if (next - 1.0).abs() < 0.035 {
                1.0
            } else {
                next
            };
            flow.fit_mode = PageFitMode::Manual;
            flow.zoom = snapped;
        }

        let (new_cw, new_th) = flow.recompute_layout(vp_w, vp_h);
        let new_ratio = flow.effective_zoom_ratio();
        if let Some(h) = &handle {
            let (new_sx, new_sy) = PageFlowState::compute_anchored_scroll(
                old_cw,
                old_th,
                &old_offsets,
                old_ratio,
                old_scroll_x,
                old_scroll_y,
                eff_vp_w,
                eff_vp_h,
                rel_x,
                rel_y,
                new_cw,
                new_th,
                &flow.layout_offsets,
                new_ratio,
            );
            h.set_offset(point(px(-new_sx), px(-new_sy)));
        }
        self.last_scroll_activity = Some(Instant::now());
        cx.notify();
    }

    /// Handles left-button press inside a `PageFlow` viewport: single click starts 2D drag-pan,
    /// double click toggles comfortably between fit mode and cursor-anchored 175% magnification.
    pub fn page_flow_mouse_down(
        &mut self,
        is_embedded: bool,
        flow_id: &str,
        pos: Point<Pixels>,
        click_count: usize,
        cx: &mut Context<Self>,
    ) {
        let surf = if is_embedded {
            self.embedded.as_mut().map(|e| &mut e.surface)
        } else {
            Some(&mut self.surface)
        };
        let Some(sf) = surf else {
            return;
        };
        let handle = sf.scroll_handles.get(flow_id).cloned();
        let Some(flow) = sf.page_flows.get_mut(flow_id) else {
            return;
        };

        if click_count >= 2 {
            let is_zoomed_in =
                flow.effective_fit() == PageFitMode::Manual || flow.effective_zoom_ratio() > 1.15;
            if is_zoomed_in {
                self.adjust_page_flow_zoom(is_embedded, flow_id, 0, Some(pos), cx);
            } else {
                let (bounds_opt, vp_w, vp_h, old_sx, old_sy) = if let Some(h) = &handle {
                    let b = h.bounds();
                    let bw: f32 = b.size.width.into();
                    let bh: f32 = b.size.height.into();
                    (
                        (bw.is_finite() && bw > 64.0 && bh.is_finite() && bh > 64.0).then_some(b),
                        bw,
                        bh,
                        (-h.offset().x).into(),
                        (-h.offset().y).into(),
                    )
                } else {
                    (None, flow.last_viewport_w, flow.last_viewport_h, 0.0, 0.0)
                };
                let (old_cw, old_th) = flow.recompute_layout(vp_w, vp_h);
                let eff_vp_w = flow.last_viewport_w;
                let eff_vp_h = flow.last_viewport_h;
                let old_offsets = flow.layout_offsets.clone();
                let old_ratio = flow.effective_zoom_ratio();
                let (rel_x, rel_y) = if let Some(b) = bounds_opt {
                    let bx: f32 = b.origin.x.into();
                    let by: f32 = b.origin.y.into();
                    let mx: f32 = pos.x.into();
                    let my: f32 = pos.y.into();
                    (
                        (mx - bx).clamp(0.0, eff_vp_w),
                        (my - by).clamp(0.0, eff_vp_h),
                    )
                } else {
                    (eff_vp_w * 0.5, eff_vp_h * 0.40)
                };
                flow.drag_origin = None;
                flow.fit_mode = PageFitMode::Manual;
                flow.zoom = 1.75;
                let (new_cw, new_th) = flow.recompute_layout(vp_w, vp_h);
                let new_ratio = flow.effective_zoom_ratio();
                if let Some(h) = &handle {
                    let (new_sx, new_sy) = PageFlowState::compute_anchored_scroll(
                        old_cw,
                        old_th,
                        &old_offsets,
                        old_ratio,
                        old_sx,
                        old_sy,
                        eff_vp_w,
                        eff_vp_h,
                        rel_x,
                        rel_y,
                        new_cw,
                        new_th,
                        &flow.layout_offsets,
                        new_ratio,
                    );
                    h.set_offset(point(px(-new_sx), px(-new_sy)));
                }
                self.last_scroll_activity = Some(Instant::now());
                cx.notify();
            }
            return;
        }

        if let Some(h) = &handle {
            let b = h.bounds().size;
            flow.recompute_layout(b.width.into(), b.height.into());
            let sx: f32 = (-h.offset().x).into();
            let sy: f32 = (-h.offset().y).into();
            flow.begin_drag(pos, sx, sy);
            cx.notify();
        }
    }

    /// Updates any active `PageFlow` drag-pan across primary and embedded surfaces (also auto-cancels
    /// if the left mouse button was released outside the window).
    pub fn update_active_page_flow_drag(
        &mut self,
        pos: Point<Pixels>,
        left_pressed: bool,
        cx: &mut Context<Self>,
    ) {
        let mut changed = Self::update_surface_page_flow_drag(&mut self.surface, pos, left_pressed);
        if let Some(emb) = &mut self.embedded {
            changed |= Self::update_surface_page_flow_drag(&mut emb.surface, pos, left_pressed);
        }
        if changed {
            if left_pressed {
                self.last_scroll_activity = Some(Instant::now());
            }
            cx.notify();
        }
    }

    fn update_surface_page_flow_drag(
        surface: &mut ViewSurfaceState,
        pos: Point<Pixels>,
        left_pressed: bool,
    ) -> bool {
        let mut changed = false;
        let flow_ids: Vec<String> = surface.page_flows.keys().cloned().collect();
        for flow_id in flow_ids {
            let Some(flow) = surface.page_flows.get_mut(&flow_id) else {
                continue;
            };
            if flow.drag_origin.is_none() {
                continue;
            }
            if !left_pressed {
                flow.end_drag();
                changed = true;
                continue;
            }
            if let Some((sx, sy)) = flow.drag_target_scroll(pos)
                && let Some(h) = surface.scroll_handles.get(&flow_id)
            {
                let cur_x: f32 = (-h.offset().x).into();
                let cur_y: f32 = (-h.offset().y).into();
                if (sx - cur_x).abs() > 0.25 || (sy - cur_y).abs() > 0.25 {
                    h.set_offset(point(px(-sx), px(-sy)));
                    changed = true;
                }
            }
        }
        changed
    }

    pub fn end_all_page_flow_drags(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        for flow in self.surface.page_flows.values_mut() {
            changed |= flow.end_drag();
        }
        if let Some(emb) = &mut self.embedded {
            for flow in emb.surface.page_flows.values_mut() {
                changed |= flow.end_drag();
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Switches fit mode (`FitWidth` / `FitPage` / `Auto`) on a `UiNode::PageFlow` in place.
    pub fn set_page_flow_fit(
        &mut self,
        is_embedded: bool,
        flow_id: &str,
        mode: PageFitMode,
        cx: &mut Context<Self>,
    ) {
        let surf = if is_embedded {
            self.embedded.as_mut().map(|e| &mut e.surface)
        } else {
            Some(&mut self.surface)
        };
        let Some(sf) = surf else {
            return;
        };
        let handle = sf.scroll_handles.get(flow_id).cloned();
        let Some(flow) = sf.page_flows.get_mut(flow_id) else {
            return;
        };

        let cur_page = flow.active_page;
        flow.drag_origin = None;
        flow.fit_mode = mode;
        flow.zoom = 1.0;
        flow.pending_jump_page = Some(cur_page);
        if let Some(h) = &handle {
            let b = h.bounds().size;
            flow.recompute_layout(b.width.into(), b.height.into());
            let target_y = flow.scroll_y_for_page(cur_page);
            h.set_offset(point(px(0.0), px(-target_y)));
        }
        self.last_scroll_activity = Some(Instant::now());
        cx.notify();
    }

    pub fn preload_neighbors(&self, _cx: &Context<Self>) {
        if self.paths.len() <= 1 {
            return;
        }
        let gen_id = self.preload_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let len = self.paths.len();
        let next_idx = (self.current_index + 1) % len;
        let prev_idx = (self.current_index + len - 1) % len;
        let mut neighbors = Vec::new();
        if next_idx != self.current_index {
            neighbors.push(self.paths[next_idx].clone());
        }
        if prev_idx != self.current_index && prev_idx != next_idx {
            neighbors.push(self.paths[prev_idx].clone());
        }

        let worker = Arc::clone(&self.preloader_worker);
        let cache = Arc::clone(&self.cache);
        let gen_ref = Arc::clone(&self.preload_generation);
        let render_ctx = self.render_context();

        std::thread::spawn(move || {
            // Wait until rapid keyboard/mouse switching settles before spending disk/CPU on neighbors.
            std::thread::sleep(Duration::from_millis(260));
            for p in neighbors {
                if gen_ref.load(Ordering::Relaxed) != gen_id {
                    break;
                }
                let _ = open_via_worker_cached(&p, &worker, &cache, 2, &render_ctx);
            }
        });
    }
}

/// Safely opens an HTTP(S) URL in the user's browser or a filesystem path in the default OS app.
pub fn open_url_or_path(target: &str) {
    if target.starts_with("https://") || target.starts_with("http://") {
        let _ = native_platform().open_url(target);
    } else {
        let _ = native_platform().open_with_default(Path::new(target));
    }
}

/// Reveals a local file or directory inside Explorer / Finder / the OS file manager.
pub fn reveal_in_folder(path: &Path) {
    #[cfg(target_os = "windows")]
    {
        let _ = std::process::Command::new("explorer.exe")
            .arg(format!("/select,{}", path.display()))
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg("-R")
            .arg(path)
            .spawn();
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(parent) = path.parent() {
            let _ = native_platform().open_with_default(parent);
        }
    }
}

// ── Generic `UiNode` Tree Walkers (100% Format-Blind) ───────────────────────────────────────────

type InputSpec = (
    String,
    String,
    String,
    Option<EventTarget>,
    Option<EventTarget>,
);

#[allow(clippy::too_many_arguments)]
fn collect_node_surfaces(
    node: &UiNode,
    view: &PluginView,
    surface: &mut ViewSurfaceState,
    search: &crate::ui_runtime::SearchMatcher,
    base_dir: Option<&Path>,
    remote_urls: &mut Vec<String>,
    input_specs: &mut Vec<InputSpec>,
    selectable_count: &mut usize,
    has_virtual_text: &mut bool,
    cx: &App,
) {
    match node {
        UiNode::Stack { children, .. } => {
            for c in children {
                collect_node_surfaces(
                    c,
                    view,
                    surface,
                    search,
                    base_dir,
                    remote_urls,
                    input_specs,
                    selectable_count,
                    has_virtual_text,
                    cx,
                );
            }
        }
        UiNode::Scroll { id, child, .. } => {
            surface.scroll_handles.entry(id.clone()).or_default();
            collect_node_surfaces(
                child,
                view,
                surface,
                search,
                base_dir,
                remote_urls,
                input_specs,
                selectable_count,
                has_virtual_text,
                cx,
            );
        }
        UiNode::Split { left, right, .. } => {
            collect_node_surfaces(
                left,
                view,
                surface,
                search,
                base_dir,
                remote_urls,
                input_specs,
                selectable_count,
                has_virtual_text,
                cx,
            );
            collect_node_surfaces(
                right,
                view,
                surface,
                search,
                base_dir,
                remote_urls,
                input_specs,
                selectable_count,
                has_virtual_text,
                cx,
            );
        }
        UiNode::Tabs { tabs, .. } => {
            for tab in tabs {
                collect_node_surfaces(
                    &tab.body,
                    view,
                    surface,
                    search,
                    base_dir,
                    remote_urls,
                    input_specs,
                    selectable_count,
                    has_virtual_text,
                    cx,
                );
            }
        }
        UiNode::Text { selectable, .. } => {
            if *selectable {
                *selectable_count += 1;
            }
        }
        UiNode::RichText { .. } => {
            *selectable_count += 1;
        }
        UiNode::VirtualText {
            id,
            content,
            highlighted_lines,
            ..
        } => {
            *has_virtual_text = true;
            surface.scroll_handles.entry(id.clone()).or_default();
            let vt = VirtualTextSurface {
                prepared: Some(PreparedTextView::build(
                    content,
                    highlighted_lines.as_deref(),
                    search,
                )),
                ..Default::default()
            };
            surface.virtual_texts.insert(id.clone(), vt);
        }
        UiNode::VirtualList { id, items, .. } => {
            surface.scroll_handles.entry(id.clone()).or_default();
            for item in items {
                collect_node_surfaces(
                    &item.content,
                    view,
                    surface,
                    search,
                    base_dir,
                    remote_urls,
                    input_specs,
                    selectable_count,
                    has_virtual_text,
                    cx,
                );
            }
        }
        UiNode::DataGrid { id, rows, .. } => {
            surface.scroll_handles.entry(id.clone()).or_default();
            for row in rows {
                for cell in &row.cells {
                    if let glimpse_core::GridCell::Node { node: cell_node } = cell {
                        collect_node_surfaces(
                            cell_node,
                            view,
                            surface,
                            search,
                            base_dir,
                            remote_urls,
                            input_specs,
                            selectable_count,
                            has_virtual_text,
                            cx,
                        );
                    }
                }
            }
        }
        UiNode::MediaStage {
            id,
            source,
            interactive,
            ..
        } => {
            if *interactive {
                surface.media_stages.entry(id.clone()).or_default();
            }
            match source {
                MediaSource::Blob { blob_id, format } => {
                    if let Some(bytes) = view.blobs.get(blob_id) {
                        if *format == ImageFormatKind::Svg {
                            surface.svg_sources.insert(id.clone(), bytes.clone());
                            if let Ok(parsed) = cx.svg_renderer().parse_svg(bytes) {
                                surface
                                    .parsed_svgs
                                    .insert(id.clone(), (Arc::new(parsed), 0));
                            }
                        } else if !surface.blob_images.contains_key(blob_id) {
                            let img = Arc::new(Image::from_bytes(
                                to_gpui_image_format(*format),
                                bytes.clone(),
                            ));
                            surface.blob_images.insert(blob_id.clone(), img);
                        }
                    }
                }
                MediaSource::SvgMarkup { xml } => {
                    let bytes = xml.as_bytes().to_vec();
                    if let Ok(parsed) = cx.svg_renderer().parse_svg(&bytes) {
                        surface
                            .parsed_svgs
                            .insert(id.clone(), (Arc::new(parsed), 0));
                    }
                    surface.svg_sources.insert(id.clone(), bytes);
                }
                MediaSource::FilePath { path } => {
                    if !surface.file_images.contains_key(path) {
                        let resolved = Path::new(path);
                        let full = if resolved.is_absolute() {
                            resolved.to_path_buf()
                        } else if let Some(base) = base_dir {
                            base.join(resolved)
                        } else {
                            resolved.to_path_buf()
                        };
                        if let Ok(bytes) = fs::read(&full)
                            && let Some((fmt, w, h)) = sniff_image_format_and_dims(&bytes)
                        {
                            if fmt == ImageFormatKind::Svg {
                                if let Ok(parsed) = cx.svg_renderer().parse_svg(&bytes) {
                                    surface
                                        .parsed_svgs
                                        .insert(id.clone(), (Arc::new(parsed), 0));
                                }
                                surface.svg_sources.insert(id.clone(), bytes);
                            } else {
                                let img =
                                    Arc::new(Image::from_bytes(to_gpui_image_format(fmt), bytes));
                                surface.file_images.insert(path.clone(), (img, w, h));
                            }
                        }
                    }
                }
                MediaSource::RemoteUrl { url } => {
                    if url.starts_with("https://") || url.starts_with("http://") {
                        remote_urls.push(url.clone());
                    }
                }
            }
        }
        UiNode::PageFlow {
            id,
            pages,
            default_fit,
            sync_thumb_list_id,
            ..
        } => {
            surface.scroll_handles.entry(id.clone()).or_default();
            let mut dims = Vec::with_capacity(pages.len());
            for page in pages {
                dims.push((page.width, page.height));
                match &page.source {
                    MediaSource::Blob { blob_id, format } => {
                        if let Some(bytes) = view.blobs.get(blob_id) {
                            if *format == ImageFormatKind::Svg {
                                surface.svg_sources.insert(page.id.clone(), bytes.clone());
                                if let Ok(parsed) = cx.svg_renderer().parse_svg(bytes) {
                                    surface
                                        .parsed_svgs
                                        .insert(page.id.clone(), (Arc::new(parsed), 0));
                                }
                            } else if !surface.blob_images.contains_key(blob_id) {
                                let img = Arc::new(Image::from_bytes(
                                    to_gpui_image_format(*format),
                                    bytes.clone(),
                                ));
                                surface.blob_images.insert(blob_id.clone(), img);
                            }
                        }
                    }
                    MediaSource::FilePath { path } => {
                        if !surface.file_images.contains_key(path) {
                            let resolved = Path::new(path);
                            let full = if resolved.is_absolute() {
                                resolved.to_path_buf()
                            } else if let Some(base) = base_dir {
                                base.join(resolved)
                            } else {
                                resolved.to_path_buf()
                            };
                            if let Ok(bytes) = fs::read(&full)
                                && let Some((fmt, w, h)) = sniff_image_format_and_dims(&bytes)
                                && fmt != ImageFormatKind::Svg
                            {
                                let img =
                                    Arc::new(Image::from_bytes(to_gpui_image_format(fmt), bytes));
                                surface.file_images.insert(path.clone(), (img, w, h));
                            }
                        }
                    }
                    MediaSource::SvgMarkup { xml } => {
                        let bytes = xml.as_bytes().to_vec();
                        if let Ok(parsed) = cx.svg_renderer().parse_svg(&bytes) {
                            surface
                                .parsed_svgs
                                .insert(page.id.clone(), (Arc::new(parsed), 0));
                        }
                        surface.svg_sources.insert(page.id.clone(), bytes);
                    }
                    MediaSource::RemoteUrl { url } => {
                        if url.starts_with("https://") || url.starts_with("http://") {
                            remote_urls.push(url.clone());
                        }
                    }
                }
            }
            if let Some(thumb_id) = sync_thumb_list_id {
                surface
                    .synced_list_active
                    .entry(thumb_id.clone())
                    .or_insert(0);
            }
            surface.page_flows.entry(id.clone()).or_insert_with(|| {
                PageFlowState::new(*default_fit, sync_thumb_list_id.clone(), dims)
            });
        }
        UiNode::Input {
            id,
            value,
            placeholder,
            on_change,
            on_submit,
        } => {
            input_specs.push((
                id.clone(),
                value.clone(),
                placeholder.clone(),
                on_change.clone(),
                on_submit.clone(),
            ));
        }
        UiNode::WebFrame {
            id,
            source,
            checkerboard_bg,
            wait_ipc_ready,
        } => {
            if surface.active_webframe.is_none() {
                surface.active_webframe = Some(ActiveWebFrame {
                    id: id.clone(),
                    source: source.clone(),
                    checkerboard_bg: *checkerboard_bg,
                    wait_ipc_ready: *wait_ipc_ready,
                });
            }
        }
        UiNode::VectorCanvas { .. }
        | UiNode::Button { .. }
        | UiNode::Badge { .. }
        | UiNode::Icon { .. }
        | UiNode::Divider
        | UiNode::EmbeddedPreview { .. } => {}
    }
}

#[allow(clippy::type_complexity)]
fn find_embedded_preview(
    node: &UiNode,
) -> Option<(String, EmbeddedTarget, Option<String>, Option<EventTarget>)> {
    match node {
        UiNode::EmbeddedPreview {
            slot_id,
            target,
            title_override,
            on_close,
        } => Some((
            slot_id.clone(),
            target.clone(),
            title_override.clone(),
            on_close.clone(),
        )),
        UiNode::Stack { children, .. } => children.iter().find_map(find_embedded_preview),
        UiNode::Scroll { child, .. } => find_embedded_preview(child),
        UiNode::Split { left, right, .. } => {
            find_embedded_preview(right).or_else(|| find_embedded_preview(left))
        }
        UiNode::Tabs { active, tabs, .. } => tabs
            .iter()
            .find(|t| &t.id == active)
            .or_else(|| tabs.first())
            .and_then(|t| find_embedded_preview(&t.body)),
        _ => None,
    }
}

fn find_virtual_text_by_id<'a>(
    node: &'a UiNode,
    target_id: &str,
) -> Option<(&'a str, &'a str, Option<&'a str>, &'a str)> {
    match node {
        UiNode::VirtualText {
            id,
            content,
            language,
            file_name,
            ..
        } if id == target_id => Some((
            id.as_str(),
            content.as_str(),
            language.as_deref(),
            file_name.as_str(),
        )),
        UiNode::Stack { children, .. } => children
            .iter()
            .find_map(|c| find_virtual_text_by_id(c, target_id)),
        UiNode::Scroll { child, .. } => find_virtual_text_by_id(child, target_id),
        UiNode::Split { left, right, .. } => find_virtual_text_by_id(right, target_id)
            .or_else(|| find_virtual_text_by_id(left, target_id)),
        UiNode::Tabs { active, tabs, .. } => tabs
            .iter()
            .find(|t| &t.id == active)
            .or_else(|| tabs.first())
            .and_then(|t| find_virtual_text_by_id(&t.body, target_id)),
        _ => None,
    }
}

fn find_virtual_text_hl_by_id<'a>(
    node: &'a UiNode,
    target_id: &str,
) -> Option<&'a [Vec<glimpse_core::StyledSpan>]> {
    match node {
        UiNode::VirtualText {
            id,
            highlighted_lines,
            ..
        } if id == target_id => highlighted_lines.as_deref(),
        UiNode::Stack { children, .. } => children
            .iter()
            .find_map(|c| find_virtual_text_hl_by_id(c, target_id)),
        UiNode::Scroll { child, .. } => find_virtual_text_hl_by_id(child, target_id),
        UiNode::Split { left, right, .. } => find_virtual_text_hl_by_id(right, target_id)
            .or_else(|| find_virtual_text_hl_by_id(left, target_id)),
        UiNode::Tabs { active, tabs, .. } => tabs
            .iter()
            .find(|t| &t.id == active)
            .or_else(|| tabs.first())
            .and_then(|t| find_virtual_text_hl_by_id(&t.body, target_id)),
        _ => None,
    }
}

fn find_media_dims(node: &UiNode, target_id: &str) -> Option<(Option<u32>, Option<u32>)> {
    match node {
        UiNode::MediaStage {
            id, width, height, ..
        } if id == target_id => Some((*width, *height)),
        UiNode::Stack { children, .. } => {
            children.iter().find_map(|c| find_media_dims(c, target_id))
        }
        UiNode::Scroll { child, .. } => find_media_dims(child, target_id),
        UiNode::Split { left, right, .. } => {
            find_media_dims(right, target_id).or_else(|| find_media_dims(left, target_id))
        }
        UiNode::Tabs { active, tabs, .. } => tabs
            .iter()
            .find(|t| &t.id == active)
            .or_else(|| tabs.first())
            .and_then(|t| find_media_dims(&t.body, target_id)),
        _ => None,
    }
}

fn rebuild_vt_caches_for(
    node: &UiNode,
    surface: &mut ViewSurfaceState,
    search: &crate::ui_runtime::SearchMatcher,
) {
    match node {
        UiNode::VirtualText {
            id,
            content,
            highlighted_lines,
            ..
        } => {
            if let Some(vt) = surface.virtual_texts.get_mut(id) {
                let (eff_txt, eff_hl) = match vt.active_overlay_content() {
                    Some((t, hl)) => (t.to_string(), hl.map(|s| s.to_vec())),
                    None => (content.clone(), highlighted_lines.clone()),
                };
                vt.prepared = Some(PreparedTextView::build(&eff_txt, eff_hl.as_deref(), search));
            }
        }
        UiNode::Stack { children, .. } => {
            for c in children {
                rebuild_vt_caches_for(c, surface, search);
            }
        }
        UiNode::Scroll { child, .. } => rebuild_vt_caches_for(child, surface, search),
        UiNode::Split { left, right, .. } => {
            rebuild_vt_caches_for(left, surface, search);
            rebuild_vt_caches_for(right, surface, search);
        }
        UiNode::Tabs { tabs, .. } => {
            for t in tabs {
                rebuild_vt_caches_for(&t.body, surface, search);
            }
        }
        _ => {}
    }
}

fn styled_spans_to_highlights(
    spans: &[glimpse_core::StyledSpan],
) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut out = Vec::with_capacity(spans.len());
    let mut offset = 0usize;
    for sp in spans {
        let len = sp.text.len();
        if len > 0 {
            out.push((
                offset..offset + len,
                HighlightStyle {
                    color: Some(Hsla::from(rgb(sp.rgb))),
                    ..Default::default()
                },
            ));
            offset += len;
        }
    }
    out
}

fn inject_event_payload(target: &EventTarget, payload: String) -> EventTarget {
    match target {
        EventTarget::Plugin { event_id, .. } => EventTarget::Plugin {
            event_id: event_id.clone(),
            payload: Some(payload),
        },
        EventTarget::Contributor {
            plugin_id,
            capability,
            action_id,
            busy_label,
            ..
        } => EventTarget::Contributor {
            plugin_id: plugin_id.clone(),
            capability: capability.clone(),
            action_id: action_id.clone(),
            payload: Some(payload),
            busy_label: busy_label.clone(),
        },
        EventTarget::Host { effect } => EventTarget::Host {
            effect: effect.clone(),
        },
    }
}

fn fetch_remote_image_bytes(url: &str) -> Option<Vec<u8>> {
    glimpse_updater::fetch_bytes(url, 8 * 1024 * 1024).ok()
}
