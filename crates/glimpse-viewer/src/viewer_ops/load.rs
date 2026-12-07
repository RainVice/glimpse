use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use glimpse_core::{CacheKey, EmbeddedTarget, EventTarget, PluginView, PreviewErrorInfo, UiNode};
use gpui_kit::{base::TextSelection, *};

use crate::{
    ipc_queue::{open_via_worker_cached, open_via_worker_cached_cancellable},
    state::{
        EmbeddedSlotState, GlimpseViewer, MAX_EMBEDDED_DEPTH, SurfaceTarget, ViewSurfaceState,
    },
    worker_client::extract_worker_error,
};

const RAPID_NAV_BURST_WINDOW: Duration = Duration::from_millis(260);
const RAPID_NAV_DEBOUNCE: Duration = Duration::from_millis(55);

static EMBEDDED_SLOT_GEN: AtomicU64 = AtomicU64::new(1);

/// Declarative descriptor extracted from a `UiNode::EmbeddedPreview` slot.
pub struct EmbeddedSlotSpec {
    pub slot_id: String,
    pub target: EmbeddedTarget,
    pub title_override: Option<String>,
    pub on_close: Option<EventTarget>,
}

impl GlimpseViewer {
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

        self.webview.hide_and_clear();
        self.truncate_embedded_stack(0, Some(window), cx);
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
            self.ensure_cloaked_reveal_started(window, cx);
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
                        this.ensure_cloaked_reveal_started(window, cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Re-fetches active primary and/or embedded [`PluginView`]s in place after a live locale or
    /// dark/light theme change, preserving scroll position and any open embedded preview stack.
    pub fn reload_active_views_for_context(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let render_ctx = self.render_context();

        if !self.embedded_stack.is_empty() {
            for depth in 0..self.embedded_stack.len() {
                let emb_gen = EMBEDDED_SLOT_GEN.fetch_add(1, Ordering::Relaxed);
                let (slot_id, open_path) = {
                    let emb = &mut self.embedded_stack[depth];
                    emb.decode_generation = emb_gen;
                    (emb.slot_id.clone(), emb.target_path().clone())
                };
                let worker = Arc::clone(&self.worker);
                let cache = Arc::clone(&self.cache);
                let emb_ctx = render_ctx.clone();
                cx.spawn_in(window, async move |weak_self, cx| {
                    let p_bg = open_path.clone();
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            open_via_worker_cached(&p_bg, &worker, &cache, 3, &emb_ctx)
                        })
                        .await;
                    let _ = weak_self.update_in(cx, |this, window, cx| {
                        let matches_slot = this.embedded_stack.get(depth).is_some_and(|e| {
                            e.slot_id == slot_id && e.decode_generation == emb_gen
                        });
                        if !matches_slot {
                            return;
                        }
                        if let Ok(child_view) = result {
                            this.apply_embedded_view_in_place(
                                depth, child_view, &open_path, window, cx,
                            );
                        }
                    });
                })
                .detach();
            }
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
        self.persist_plugin_prefs(&view.plugin_id, &view.persist_prefs);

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

        self.active_slider = None;
        Self::release_surface_images_for(&mut self.surface, window, cx);
        self.surface = ViewSurfaceState::default();
        self.surface.sidebar_open = prev_sidebar_open;
        self.view = Some(view.clone());
        self.error_info = None;
        window.set_window_title(&format!("Glimpse — {}", view.title));

        self.prepare_view_surfaces(&view, SurfaceTarget::Root, path, window, cx);
        if !self.surface.animated_rasters.is_empty() {
            self.maintenance_wake.notify();
        }
        if !same_scroll_preserve
            || self.native_surface.live_spec() != self.surface.active_native_surface.as_ref()
        {
            self.native_surface.reset_view_state();
        }

        for (k, off) in prev_scrolls {
            if let Some(h) = self.surface.scroll_handles.get(&k) {
                h.set_offset(off);
            }
        }

        // Check if this view contains a `UiNode::EmbeddedPreview` and auto-sync depth 0.
        if let Some(slot) = find_embedded_preview(&view.body) {
            self.sync_embedded_slot_at(SurfaceTarget::Root, slot, window, cx);
        } else {
            self.truncate_embedded_stack(0, Some(window), cx);
        }

        self.sync_search_for_active_view(window, cx);
        self.maintenance_wake.notify();
        self.ensure_cloaked_reveal_started(window, cx);
        cx.notify();
    }

    /// Replaces the `PluginView` inside `embedded_stack[depth]` and recursively syncs any nested
    /// `UiNode::EmbeddedPreview` emitted by that child container (e.g. Archive inside Folder).
    pub fn apply_embedded_view(
        &mut self,
        depth: usize,
        view: Arc<PluginView>,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_embedded_view_inner(depth, view, path, true, window, cx);
    }

    fn apply_embedded_view_in_place(
        &mut self,
        depth: usize,
        view: Arc<PluginView>,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_embedded_view_inner(depth, view, path, false, window, cx);
    }

    fn apply_embedded_view_inner(
        &mut self,
        depth: usize,
        view: Arc<PluginView>,
        path: &Path,
        sync_children: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if depth >= self.embedded_stack.len() {
            return;
        }
        self.persist_plugin_prefs(&view.plugin_id, &view.persist_prefs);

        let (prev_scrolls, prev_sidebar_open) = {
            let emb = &self.embedded_stack[depth];
            let same = emb
                .view
                .as_ref()
                .is_some_and(|prev| prev.plugin_id == view.plugin_id && prev.title == view.title);
            if same {
                (
                    emb.surface
                        .scroll_handles
                        .iter()
                        .map(|(k, h)| (k.clone(), h.offset()))
                        .collect::<Vec<_>>(),
                    emb.surface.sidebar_open,
                )
            } else {
                (Vec::new(), None)
            }
        };

        {
            let emb = &mut self.embedded_stack[depth];
            Self::release_surface_images_for(&mut emb.surface, window, cx);
            emb.surface = ViewSurfaceState::default();
            emb.surface.sidebar_open = prev_sidebar_open;
            emb.loading = false;
            emb.error = None;
            emb.view = Some(view.clone());
        }

        let target = SurfaceTarget::Embedded(depth);
        self.prepare_view_surfaces(&view, target, path, window, cx);
        if let Some(emb) = self.embedded_stack.get(depth) {
            for (k, off) in prev_scrolls {
                if let Some(h) = emb.surface.scroll_handles.get(&k) {
                    h.set_offset(off);
                }
            }
        }

        if sync_children {
            if let Some(slot) = find_embedded_preview(&view.body) {
                self.sync_embedded_slot_at(target, slot, window, cx);
            } else {
                self.truncate_embedded_stack(depth + 1, Some(window), cx);
            }
        }

        self.sync_search_for_active_view(window, cx);
        self.maintenance_wake.notify();
        cx.notify();
    }

    pub fn sync_embedded_slot_at(
        &mut self,
        parent: SurfaceTarget,
        slot: EmbeddedSlotSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let EmbeddedSlotSpec {
            slot_id,
            target,
            title_override,
            on_close,
        } = slot;
        let depth = parent.child_depth();
        if depth >= MAX_EMBEDDED_DEPTH {
            self.status_notice = Some(self.locale.strings().toast_max_nested_depth.to_string());
            cx.notify();
            return;
        }
        if depth > self.embedded_stack.len() {
            return;
        }

        if let Some(existing) = self.embedded_stack.get_mut(depth)
            && existing.slot_id == slot_id
            && existing.target == target
        {
            existing.title_override = title_override;
            existing.on_close = on_close;
            return;
        }

        self.truncate_embedded_stack(depth, Some(window), cx);

        let temp_cleanup = match &target {
            EmbeddedTarget::TempFile { path, .. } => Some(path.clone()),
            EmbeddedTarget::Path { .. } => None,
        };
        let open_path = match &target {
            EmbeddedTarget::Path { path } | EmbeddedTarget::TempFile { path, .. } => path.clone(),
        };

        let gen_id = EMBEDDED_SLOT_GEN.fetch_add(1, Ordering::Relaxed);
        self.embedded_stack.push(EmbeddedSlotState {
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
                    .embedded_stack
                    .get(depth)
                    .is_some_and(|e| e.slot_id == slot_id && e.decode_generation == gen_id);
                if !matches_slot {
                    return;
                }
                match result {
                    Ok(child_view) => {
                        this.apply_embedded_view(depth, child_view, &open_path, window, cx);
                    }
                    Err(err) => {
                        let info = extract_worker_error(&err).cloned().unwrap_or_else(|| {
                            PreviewErrorInfo::from_anyhow_or_core("glimpse-viewer", &err)
                                .with_path(&open_path)
                        });
                        if let Some(emb) = this.embedded_stack.get_mut(depth) {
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
}

fn find_embedded_preview(node: &UiNode) -> Option<EmbeddedSlotSpec> {
    node.find_map(&mut |n| match n {
        UiNode::EmbeddedPreview {
            slot_id,
            target,
            title_override,
            on_close,
        } => Some(EmbeddedSlotSpec {
            slot_id: slot_id.clone(),
            target: target.clone(),
            title_override: title_override.clone(),
            on_close: on_close.clone(),
        }),
        _ => None,
    })
}
