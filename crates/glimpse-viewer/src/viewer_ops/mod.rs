mod dispatch;
mod effects;
mod load;
mod page_flow;
mod surfaces;

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use glimpse_core::{
    CancelToken, FileProbe, InlineSpan, InspectorField, PluginView, RenderContext, TableAlignment,
    build_hex_fallback_view, format_bytes, format_epoch_utc,
};
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_ui::*;

use crate::{
    ipc_queue::open_via_worker_cached_cancellable,
    state::{
        EmbeddedSlotState, GlimpseViewer, LightboxMedia, LightboxState, SurfaceTarget,
        TableModalState, ViewSurfaceState,
    },
};

pub(crate) use surfaces::find_primary_interactive_media;
use surfaces::{find_media_dims, rebuild_vt_caches_for};

impl GlimpseViewer {
    /// Builds the universal locale + appearance context forwarded to plugins and capabilities.
    /// Plugin-scoped preferences are injected exclusively by `glimpse-plugin` from `plugin_prefs.toml`.
    pub fn render_context(&self) -> RenderContext {
        RenderContext::new(self.locale.to_config_tag(), self.dark_mode)
    }

    pub fn current_path(&self) -> Option<&PathBuf> {
        self.paths.get(self.current_index)
    }

    /// Returns the deepest loaded surface target (walking from top of `embedded_stack` down to `Root`).
    pub fn active_target(&self) -> SurfaceTarget {
        for (idx, emb) in self.embedded_stack.iter().enumerate().rev() {
            if emb.view.is_some() {
                return SurfaceTarget::Embedded(idx);
            }
        }
        SurfaceTarget::Root
    }

    /// Returns the filesystem path associated with `target`.
    pub fn path_for(&self, target: SurfaceTarget) -> Option<PathBuf> {
        match target {
            SurfaceTarget::Root => self.current_path().cloned(),
            SurfaceTarget::Embedded(depth) => self
                .embedded_stack
                .get(depth)
                .map(|e| e.target_path().clone()),
        }
    }

    /// Returns the path of the active previewed target (deepest loaded embedded slot, else primary).
    pub fn active_display_path(&self) -> Option<PathBuf> {
        self.path_for(self.active_target())
    }

    /// Returns the currently focused [`PluginView`] (deepest loaded embedded child view, else primary).
    pub fn active_view(&self) -> Option<&Arc<PluginView>> {
        self.view_for(self.active_target())
    }

    pub fn active_surface(&self) -> &ViewSurfaceState {
        self.surface_for(self.active_target())
    }

    pub fn active_surface_mut(&mut self) -> &mut ViewSurfaceState {
        let target = self.active_target();
        self.surface_mut_for(target).expect("active surface exists")
    }

    pub fn view_for(&self, target: SurfaceTarget) -> Option<&Arc<PluginView>> {
        match target {
            SurfaceTarget::Root => self.view.as_ref(),
            SurfaceTarget::Embedded(depth) => {
                self.embedded_stack.get(depth).and_then(|e| e.view.as_ref())
            }
        }
    }

    pub fn surface_opt(&self, target: SurfaceTarget) -> Option<&ViewSurfaceState> {
        match target {
            SurfaceTarget::Root => Some(&self.surface),
            SurfaceTarget::Embedded(depth) => self.embedded_stack.get(depth).map(|e| &e.surface),
        }
    }

    pub fn surface_for(&self, target: SurfaceTarget) -> &ViewSurfaceState {
        self.surface_opt(target).unwrap_or(&self.surface)
    }

    pub fn surface_mut_for(&mut self, target: SurfaceTarget) -> Option<&mut ViewSurfaceState> {
        match target {
            SurfaceTarget::Root => Some(&mut self.surface),
            SurfaceTarget::Embedded(depth) => {
                self.embedded_stack.get_mut(depth).map(|e| &mut e.surface)
            }
        }
    }

    /// Applies and atomically persists a host-governed `plugin_prefs.toml` patch for `plugin_id`.
    pub fn persist_plugin_prefs(
        &mut self,
        plugin_id: &str,
        patch: &BTreeMap<String, Option<String>>,
    ) {
        if patch.is_empty() || plugin_id.trim().is_empty() {
            return;
        }
        if self.plugin_prefs.apply_patch(plugin_id, patch) {
            let _ = self.plugin_prefs.save();
            self.cache.clear();
        }
    }

    /// Opens the full-window table preview modal over the current preview workspace.
    pub fn open_table_modal(
        &mut self,
        headers: Vec<Vec<InlineSpan>>,
        rows: Vec<Vec<Vec<InlineSpan>>>,
        alignments: Vec<TableAlignment>,
        cx: &mut Context<Self>,
    ) {
        self.webview.hide_soft();
        self.surface.table_modal = Some(TableModalState {
            headers,
            rows,
            alignments,
            h_scroll: ScrollHandle::new(),
            v_scroll: ScrollHandle::new(),
        });
        cx.notify();
    }

    /// Releases GPU textures owned exclusively by `lb` (never evicting shared surface `Arc<Image>`s).
    pub fn drop_lightbox_images(lb: LightboxState, window: &mut Window) {
        match lb.media {
            LightboxMedia::Raster { transformed, .. } => {
                if let Some((render_img, _)) = transformed {
                    let _ = window.drop_image(render_img);
                }
            }
            LightboxMedia::Svg { rendered, .. } => {
                if let Some(slice) = rendered {
                    let _ = window.drop_image(slice.image);
                }
            }
            LightboxMedia::Animated { anim, .. } => {
                if !Arc::ptr_eq(&anim.active, &anim.base) {
                    let _ = window.drop_image(anim.active);
                }
            }
        }
    }

    /// Closes the full-window Lightbox modal and immediately frees any Lightbox-owned GPU textures.
    pub fn close_lightbox(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(lb) = self.surface.lightbox.take() {
            Self::drop_lightbox_images(lb, window);
            cx.notify();
        }
    }

    /// Releases all GPU image textures & SVG `RenderImage`s owned by `surface` immediately via
    /// `window.drop_image` + `remove_asset` so switching files or hiding never accumulates VRAM/RAM.
    pub fn release_surface_images_for(
        surface: &mut ViewSurfaceState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (_, slice) in surface.rendered_svgs.drain() {
            let _ = window.drop_image(slice.image);
        }
        for (_, (render_img, _)) in surface.transformed_rasters.drain() {
            let _ = window.drop_image(render_img);
        }
        for (_, anim) in surface.animated_rasters.drain() {
            if !Arc::ptr_eq(&anim.active, &anim.base) {
                let _ = window.drop_image(anim.active);
            }
            let _ = window.drop_image(anim.base);
        }
        if let Some(lb) = surface.lightbox.take() {
            Self::drop_lightbox_images(lb, window);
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
        surface.table_modal = None;
        surface.svg_sources.clear();
        surface.parsed_svgs.clear();
        surface.media_sources.clear();
        surface.media_dims.clear();
    }

    pub fn release_surface_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        Self::release_surface_images_for(&mut self.surface, window, cx);
        for emb in &mut self.embedded_stack {
            Self::release_surface_images_for(&mut emb.surface, window, cx);
        }
    }

    /// Truncates the recursive embedded preview stack starting at `from_depth`, releasing GPU
    /// textures and deleting any temporary extracted files owned by removed slots.
    pub fn truncate_embedded_stack(
        &mut self,
        from_depth: usize,
        mut window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        if from_depth >= self.embedded_stack.len() {
            return;
        }
        let removed: Vec<EmbeddedSlotState> = self.embedded_stack.drain(from_depth..).collect();
        for mut emb in removed {
            if let Some(win) = window.as_deref_mut() {
                Self::release_surface_images_for(&mut emb.surface, win, cx);
            }
            if let Some(tmp) = emb.temp_file_to_cleanup.take() {
                let _ = fs::remove_file(tmp);
            }
        }
        self.webview.hide_and_clear();
    }

    /// Closes the embedded preview slot at `depth` (and any deeper descendants) immediately,
    /// dispatching its parent plugin's declarative `on_close` event if declared.
    pub fn close_embedded_at(&mut self, depth: usize, window: &mut Window, cx: &mut Context<Self>) {
        if depth >= self.embedded_stack.len() {
            return;
        }
        let parent_target = if depth == 0 {
            SurfaceTarget::Root
        } else {
            SurfaceTarget::Embedded(depth - 1)
        };
        let on_close = self.embedded_stack[depth].on_close.take();
        self.truncate_embedded_stack(depth, Some(window), cx);
        if let Some(target) = on_close {
            self.dispatch_event(target, parent_target, window, cx);
        }
        self.sync_search_for_active_view(window, cx);
        cx.notify();
    }

    /// Closes the deepest active embedded preview slot (used by `Esc` and header Back button).
    pub fn close_top_embedded_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(last) = self.embedded_stack.len().checked_sub(1) {
            self.close_embedded_at(last, window, cx);
        }
    }

    pub fn media_dims_for(&self, target: SurfaceTarget, media_id: &str) -> (u32, u32) {
        if let Some(sf) = self.surface_opt(target) {
            if let Some(&(w, h)) = sf.media_dims.get(media_id) {
                return (w.max(1), h.max(1));
            }
            if let Some(src) = sf.media_sources.get(media_id) {
                match src {
                    glimpse_core::MediaSource::FilePath { path } => {
                        if let Some((_, w, h)) = sf.file_images.get(path) {
                            return ((*w).max(1), (*h).max(1));
                        }
                    }
                    glimpse_core::MediaSource::RemoteUrl { url } => {
                        if let Some((_, w, h)) = sf.remote_images.get(url) {
                            return ((*w).max(1), (*h).max(1));
                        }
                        if let Some(&(w, h)) = sf.media_dims.get(url) {
                            return (w.max(1), h.max(1));
                        }
                    }
                    _ => {}
                }
            }
        }
        if let Some(v) = self.view_for(target)
            && let Some((w, h)) = find_media_dims(&v.body, media_id)
        {
            return (w.unwrap_or(800).max(1), h.unwrap_or(600).max(1));
        }
        (800, 600)
    }

    /// Returns media dimensions adjusted for active 90°/270° rotation so zoom math stays accurate.
    pub fn effective_media_dims_for(&self, target: SurfaceTarget, media_id: &str) -> (u32, u32) {
        let (w, h) = self.media_dims_for(target, media_id);
        let swaps = self
            .surface_opt(target)
            .and_then(|sf| sf.media_transforms.get(media_id))
            .is_some_and(|tf| tf.swaps_axes());
        if swaps { (h, w) } else { (w, h) }
    }

    /// Continues any active Lightbox or `MediaStage` pan drag at window level so pointer motion
    /// stays smooth even when crossing outside the stage container.
    pub fn update_active_media_drags(
        &mut self,
        pos: Point<Pixels>,
        left_pressed: bool,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        let mut step = |st: &mut crate::ui_runtime::media_stage::ImageStageState| {
            if st.drag_origin.is_some() {
                changed |= if left_pressed {
                    st.update_drag(pos)
                } else {
                    st.end_drag()
                };
            }
        };
        if let Some(lb) = &mut self.surface.lightbox {
            step(&mut lb.stage);
        }
        for st in self.surface.media_stages.values_mut() {
            step(st);
        }
        for emb in &mut self.embedded_stack {
            for st in emb.surface.media_stages.values_mut() {
                step(st);
            }
        }
        if changed {
            cx.notify();
        }
    }

    /// Terminates any active Lightbox or `MediaStage` pan drag on mouse release (including out-of-window).
    pub fn end_all_media_drags(&mut self, cx: &mut Context<Self>) {
        let mut changed = false;
        if let Some(lb) = &mut self.surface.lightbox {
            changed |= lb.stage.end_drag();
        }
        for st in self.surface.media_stages.values_mut() {
            changed |= st.end_drag();
        }
        for emb in &mut self.embedded_stack {
            for st in emb.surface.media_stages.values_mut() {
                changed |= st.end_drag();
            }
        }
        if changed {
            cx.notify();
        }
    }

    pub fn rebuild_prepared_text_caches(&mut self) {
        let search = self.search.matcher.clone();
        if let Some(view) = self.view.clone() {
            rebuild_vt_caches_for(&view.body, &mut self.surface, &search);
        }
        for emb in &mut self.embedded_stack {
            if let Some(view) = emb.view.clone() {
                rebuild_vt_caches_for(&view.body, &mut emb.surface, &search);
            }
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
        match glimpse_plugin::install_package(&pkg_path, &plugins_dir) {
            Ok(installed) => {
                self.cache.clear();
                let worker = Arc::clone(&self.worker);
                std::thread::spawn(move || {
                    let _ = glimpse_ipc::send_message(
                        &glimpse_ipc::daemon_endpoint(),
                        &glimpse_ipc::DaemonCommand::RefreshUpdates,
                    );
                    worker.prewarm();
                });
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

    pub fn preload_neighbors(&self, _cx: &Context<Self>) {
        if self.paths.len() <= 1 {
            return;
        }
        let gen_id = self.preload_generation.fetch_add(1, Ordering::Relaxed) + 1;
        let expected_decode_gen = self.decode_generation;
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

        let worker = Arc::clone(&self.worker);
        let cache = Arc::clone(&self.cache);
        let gen_ref = Arc::clone(&self.preload_generation);
        let decode_gen_ref = Arc::clone(&self.decode_gen_atomic);
        let render_ctx = self.render_context();

        std::thread::spawn(move || {
            // Wait until rapid keyboard/mouse switching settles before spending disk/CPU on neighbors.
            std::thread::sleep(Duration::from_millis(260));
            for p in neighbors {
                if gen_ref.load(Ordering::Relaxed) != gen_id
                    || decode_gen_ref.load(Ordering::SeqCst) != expected_decode_gen
                    || worker.is_busy()
                {
                    break;
                }
                let _ = open_via_worker_cached_cancellable(
                    &p,
                    &worker,
                    &cache,
                    2,
                    &render_ctx,
                    expected_decode_gen,
                    &decode_gen_ref,
                );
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

/// Builds the host Basic Info inspector fields once per file load so 60fps renders do zero disk IO.
pub fn build_host_basic_fields(path: &Path) -> Vec<InspectorField> {
    let mut fields = Vec::new();
    if let Ok(probe) = FileProbe::from_path(path) {
        fields.push(InspectorField::kv("Name", probe.file_name));
        if !probe.is_dir {
            fields.push(InspectorField::kv("Size", format_bytes(probe.file_size)));
        }
        if let Some(mime) = probe.mime {
            fields.push(InspectorField::kv("Type", mime));
        }
        if let Some(mtime) = probe.modified
            && let Ok(dur) = mtime.duration_since(std::time::UNIX_EPOCH)
        {
            fields.push(InspectorField::kv(
                "Modified",
                format_epoch_utc(dur.as_secs()),
            ));
        }
    }
    fields.push(InspectorField::copyable(
        "Path",
        path.to_string_lossy().into_owned(),
    ));
    fields
}
