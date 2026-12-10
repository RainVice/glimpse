use std::{
    borrow::Cow,
    cell::Cell,
    collections::HashSet,
    fs,
    ops::Range,
    path::Path,
    rc::Rc,
    sync::{Arc, atomic::Ordering},
    time::Instant,
};

use glimpse_core::{
    EventTarget, HighlightRequest, HighlightResponse, ImageFormatKind, MediaSource, PluginView,
    UiNode,
};
use gpui_kit::{
    base::TextSelectionHandle,
    component::input::{InputEvent, InputState},
    *,
};

use crate::{
    native_surface::ActiveNativeSurface,
    state::{
        ActiveWebFrame, GlimpseViewer, LightboxMedia, LightboxState, MAX_VIEWPORT_HL_CACHE_ENTRIES,
        SurfaceTarget, ViewSurfaceState, ViewportHighlightResult, VirtualTextSurface,
    },
    ui_runtime::{
        media_stage::{
            AnimatedRasterState, decode_apng_render_image, sniff_image_format_and_dims,
            to_gpui_image_format, transform_render_image, wrap_transformed_svg,
        },
        page_flow::PageFlowState,
        virtual_text::{MAX_TEXT_SELECTION_POOL, PreparedTextView, ViewportSliceKey},
    },
};

use super::build_host_basic_fields;

const MAX_SVG_RASTER_DIM: u32 = 4096;
const VIEWPORT_HL_LEFT_CONTEXT_BYTES: usize = 512;

impl GlimpseViewer {
    /// Walks ANY [`PluginView`] tree generically to prepare GPUI images, parsed SVGs, font blobs,
    /// scroll handles, virtual-text caches, input entities, selection handle pools, and WebFrame metadata.
    pub fn prepare_view_surfaces(
        &mut self,
        view: &PluginView,
        target: SurfaceTarget,
        target_path: &Path,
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

        let base_dir = target_path.parent();
        let search = self.search.matcher.clone();
        let default_checkerboard = self
            .plugin_prefs
            .for_plugin(&view.plugin_id)
            .get("checkerboard")
            .is_some_and(|v| v == "true");
        let surface = self.surface_mut_for(target).expect("target surface active");
        surface.host_basic_fields = build_host_basic_fields(target_path);

        let mut roots = vec![&view.body];
        if let Some(sb) = &view.left_sidebar {
            roots.push(&sb.body);
        }

        let mut collector = SurfaceCollector {
            view,
            surface,
            search: &search,
            base_dir,
            default_checkerboard,
            remote_urls: &mut remote_urls,
            input_specs: &mut input_specs,
            selectable_count: &mut selectable_count,
            has_virtual_text: &mut has_virtual_text,
        };
        for root in roots {
            collector.collect(root, cx);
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
                    if let Some(s) = this.surface_mut_for(target)
                        && let Some((_, stored)) = s.text_inputs.get_mut(&id_for_sub)
                    {
                        *stored = val.clone();
                    }
                    match event {
                        InputEvent::Change => {
                            if let Some(evt) = &on_change {
                                let t = inject_event_payload(evt, val);
                                this.dispatch_event(t, target, window, cx);
                            } else {
                                cx.notify();
                            }
                        }
                        InputEvent::PressEnter { .. } => {
                            if let Some(evt) = &on_submit {
                                let t = inject_event_payload(evt, val);
                                this.dispatch_event(t, target, window, cx);
                            }
                        }
                        _ => {}
                    }
                },
            );
            let target_surface = self.surface_mut_for(target).unwrap();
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
            let wake_base = Arc::clone(&self.maintenance_wake);
            self.surface_mut_for(target).unwrap().pending_remote_images = unique_urls.len();

            for url in unique_urls {
                let tx_one = tx.clone();
                let gen_ref = Arc::clone(&self.remote_image_gen);
                let wake = Arc::clone(&wake_base);
                std::thread::spawn(move || {
                    if gen_ref.load(Ordering::Relaxed) != img_gen {
                        return;
                    }
                    let bytes = fetch_remote_image_bytes(&url);
                    let _ = tx_one.send((img_gen, target, url, bytes));
                    wake.notify();
                });
            }
        }
    }

    /// Dynamically rasterizes pure-Rust `ParsedSvg`s at exact zoom × DPI (max 4096px) AND
    /// materializes transformed raster `RenderImage`s when rotated/flipped, immediately evicting
    /// obsolete GPU textures via `window.drop_image`.
    pub fn ensure_media_surfaces_prepared(&mut self, window: &mut Window, cx: &App) {
        let scale_factor = window.scale_factor().max(1.0);
        Self::prepare_surface_media(&mut self.surface, scale_factor, window, cx);
        if let Some(lb) = self.surface.lightbox.as_mut() {
            Self::prepare_lightbox_media(lb, scale_factor, window, cx);
        }
        for emb in &mut self.embedded_stack {
            Self::prepare_surface_media(&mut emb.surface, scale_factor, window, cx);
        }
    }

    fn prepare_lightbox_media(
        lb: &mut LightboxState,
        scale_factor: f32,
        window: &mut Window,
        cx: &App,
    ) {
        let tf = lb.transform;
        let code = tf.canonical_code();
        match &mut lb.media {
            LightboxMedia::Svg {
                raw_bytes,
                parsed,
                rendered,
            } => {
                if parsed.as_ref().is_none_or(|(_, c)| *c != code) {
                    let transformed = wrap_transformed_svg(raw_bytes, tf);
                    if let Ok(tree) = cx.svg_renderer().parse_svg(&transformed) {
                        *parsed = Some((Arc::new(tree), code));
                    }
                }
                let Some((tree, parsed_code)) = parsed.as_ref() else {
                    return;
                };
                let (eff_w, eff_h) = if tf.swaps_axes() {
                    (lb.height.max(1), lb.width.max(1))
                } else {
                    (lb.width.max(1), lb.height.max(1))
                };
                let key = svg_raster_key(
                    eff_w,
                    eff_h,
                    lb.stage.effective_scale(eff_w, eff_h),
                    scale_factor,
                    *parsed_code,
                );
                if svg_key_matches(rendered.as_ref().map(|(_, k)| *k), key) {
                    return;
                }
                let target_size = Size::new(DevicePixels(key.0 as i32), DevicePixels(key.1 as i32));
                if let Ok(render_img) = cx
                    .svg_renderer()
                    .render_parsed(tree, SvgSize::ExactSize(target_size))
                    && let Some((old_img, _)) = rendered.replace((render_img, key))
                {
                    let _ = window.drop_image(old_img);
                }
            }
            LightboxMedia::Raster { image, transformed } => {
                if tf.is_identity() {
                    if let Some((old_img, _)) = transformed.take() {
                        let _ = window.drop_image(old_img);
                    }
                    return;
                }
                if transformed.as_ref().is_some_and(|(_, c)| *c == code) {
                    return;
                }
                if let Ok(decoded) = image.to_image_data(cx.svg_renderer())
                    && let Some(next_img) = transform_render_image(&decoded, tf)
                    && let Some((old_img, _)) = transformed.replace((next_img, code))
                {
                    let _ = window.drop_image(old_img);
                }
            }
            LightboxMedia::Animated { anim, .. } => update_animated_transform(anim, tf, window),
        }
    }

    fn prepare_surface_media(
        surface: &mut ViewSurfaceState,
        scale_factor: f32,
        window: &mut Window,
        cx: &App,
    ) {
        // 1. SVG dynamic zoom × DPI rasterization with full D4 transform (rotate + flip)
        let media_ids: Vec<String> = surface.svg_sources.keys().cloned().collect();
        for media_id in media_ids {
            let tf = surface
                .media_transforms
                .get(&media_id)
                .copied()
                .unwrap_or_default();
            let code = tf.canonical_code();
            let Some(raw_bytes) = surface.svg_sources.get(&media_id).cloned() else {
                continue;
            };
            if surface
                .parsed_svgs
                .get(&media_id)
                .is_none_or(|(_, c)| *c != code)
            {
                let transformed = wrap_transformed_svg(&raw_bytes, tf);
                if let Ok(parsed) = cx.svg_renderer().parse_svg(&transformed) {
                    surface
                        .parsed_svgs
                        .insert(media_id.clone(), (Arc::new(parsed), code));
                }
            }

            let Some((parsed, parsed_code)) = surface.parsed_svgs.get(&media_id).cloned() else {
                continue;
            };
            let (nat_w, nat_h) = surface
                .media_dims
                .get(&media_id)
                .copied()
                .unwrap_or_else(|| {
                    let (rw, rh) = glimpse_core::parse_svg_dimensions(&raw_bytes);
                    (rw.unwrap_or(800), rh.unwrap_or(600))
                });
            let (eff_w, eff_h) = if tf.swaps_axes() {
                (nat_h.max(1), nat_w.max(1))
            } else {
                (nat_w.max(1), nat_h.max(1))
            };
            let zoom = surface
                .media_stages
                .get(&media_id)
                .map(|st| st.effective_scale(eff_w, eff_h))
                .unwrap_or(1.0);
            let key = svg_raster_key(eff_w, eff_h, zoom, scale_factor, parsed_code);
            if svg_key_matches(surface.rendered_svgs.get(&media_id).map(|(_, k)| *k), key) {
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

        // 2A. Animated multi-frame GIF/APNG/WebP D4 transforms (preserve frame index & delays)
        let anim_keys: Vec<String> = surface.animated_rasters.keys().cloned().collect();
        for key in anim_keys {
            let tf = surface
                .media_transforms
                .get(&key)
                .copied()
                .unwrap_or_default();
            if let Some(anim) = surface.animated_rasters.get_mut(&key) {
                update_animated_transform(anim, tf, window);
            }
        }

        // 2B. Static raster image D4 transforms (PNG/JPEG/WebP/GIF/BMP/TIFF/ICO)
        let transformed_ids: Vec<(String, crate::ui_runtime::media_stage::ImageTransform)> =
            surface
                .media_transforms
                .iter()
                .map(|(k, &tf)| (k.clone(), tf))
                .collect();
        for (media_id, tf) in transformed_ids {
            if surface.svg_sources.contains_key(&media_id)
                || surface.animated_rasters.contains_key(&media_id)
            {
                continue;
            }
            if tf.is_identity() {
                if let Some((old_img, _)) = surface.transformed_rasters.remove(&media_id) {
                    let _ = window.drop_image(old_img);
                }
                continue;
            }
            let code = tf.canonical_code();
            if surface
                .transformed_rasters
                .get(&media_id)
                .is_some_and(|(_, c)| *c == code)
            {
                continue;
            }
            let base_image = surface
                .media_sources
                .get(&media_id)
                .and_then(|src| match src {
                    MediaSource::Blob { blob_id, .. } => surface.blob_images.get(blob_id).cloned(),
                    MediaSource::FilePath { path } => surface
                        .file_images
                        .get(path)
                        .map(|(img, _, _)| Arc::clone(img)),
                    MediaSource::RemoteUrl { url } => surface
                        .remote_images
                        .get(url)
                        .map(|(img, _, _)| Arc::clone(img)),
                    MediaSource::SvgMarkup { .. } => None,
                });
            let Some(base_img) = base_image else {
                continue;
            };
            if let Ok(decoded) = base_img.to_image_data(cx.svg_renderer())
                && let Some(transformed) = transform_render_image(&decoded, tf)
                && let Some((old_img, _)) = surface
                    .transformed_rasters
                    .insert(media_id, (transformed, code))
            {
                let _ = window.drop_image(old_img);
            }
        }
    }

    /// Polls background remote-image downloads and async viewport highlight batches.
    pub fn poll_background_results(&mut self, cx: &mut Context<Self>) {
        let cur_img_gen = self.remote_image_gen.load(Ordering::Relaxed);
        let mut changed = false;

        while let Ok((img_gen, target, url, bytes_opt)) = self.remote_img_rx.try_recv() {
            if img_gen != cur_img_gen {
                continue;
            }
            if let Some(surface) = self.surface_mut_for(target) {
                surface.pending_remote_images = surface.pending_remote_images.saturating_sub(1);
                if let Some(bytes) = bytes_opt
                    && let Some((fmt, w, h)) = sniff_image_format_and_dims(&bytes)
                {
                    if fmt == ImageFormatKind::Svg {
                        surface.media_dims.insert(url.clone(), (w, h));
                        surface.svg_sources.insert(url.clone(), bytes);
                    } else {
                        maybe_prepare_animated_raster(&url, fmt, &bytes, surface, cx);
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
            if let Some(surface) = self.surface_mut_for(res.target)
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
        target: SurfaceTarget,
        requests: Vec<(String, String, ViewportSliceKey)>,
    ) {
        if requests.is_empty() {
            return;
        }
        let Some(view) = self.view_for(target).cloned() else {
            return;
        };

        let dark_mode = self.dark_mode;
        let base_render_ctx = self.render_context();
        let base_worker = Arc::clone(&self.worker);
        let base_tx = self.hl_tx.clone();
        let base_wake = Arc::clone(&self.maintenance_wake);
        let generation = self.decode_generation;

        let mut grouped: std::collections::HashMap<(String, String), Vec<ViewportSliceKey>> =
            std::collections::HashMap::new();
        let Some(surf) = self.surface_mut_for(target) else {
            return;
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

            let worker = Arc::clone(&base_worker);
            let tx = base_tx.clone();
            let wake = Arc::clone(&base_wake);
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
                    let resp_lines = serde_json::to_string(&req)
                        .ok()
                        .and_then(|req_json| {
                            worker
                                .call_capability(&cap_name, None, &req_json, &render_ctx)
                                .ok()
                                .flatten()
                        })
                        .and_then(|resp_json| {
                            serde_json::from_str::<HighlightResponse>(&resp_json).ok()
                        })
                        .map(|r| r.lines);
                    for (idx, key) in whole_line_keys.into_iter().enumerate() {
                        let styles = resp_lines
                            .as_ref()
                            .and_then(|lines| lines.get(idx))
                            .map(|spans| styled_spans_to_highlights(spans))
                            .unwrap_or_default();
                        results.push((key, styles));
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
                    let styles = serde_json::to_string(&req)
                        .ok()
                        .and_then(|req_json| {
                            worker
                                .call_capability(&cap_name, None, &req_json, &render_ctx)
                                .ok()
                                .flatten()
                        })
                        .and_then(|resp_json| {
                            serde_json::from_str::<HighlightResponse>(&resp_json).ok()
                        })
                        .and_then(|resp| {
                            resp.lines
                                .first()
                                .map(|spans| styled_spans_to_highlights(spans))
                        })
                        .unwrap_or_default();
                    results.push((key, styles));
                }

                if !results.is_empty() {
                    let _ = tx.send(ViewportHighlightResult {
                        generation,
                        target,
                        node_id,
                        entries: results,
                    });
                    wake.notify();
                }
            });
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

struct SurfaceCollector<'a> {
    view: &'a PluginView,
    surface: &'a mut ViewSurfaceState,
    search: &'a crate::ui_runtime::SearchMatcher,
    base_dir: Option<&'a Path>,
    default_checkerboard: bool,
    remote_urls: &'a mut Vec<String>,
    input_specs: &'a mut Vec<InputSpec>,
    selectable_count: &'a mut usize,
    has_virtual_text: &'a mut bool,
}

impl SurfaceCollector<'_> {
    fn collect(&mut self, node: &UiNode, cx: &App) {
        match node {
            UiNode::Stack { children, .. } => {
                for c in children {
                    self.collect(c, cx);
                }
            }
            UiNode::Scroll { id, child, .. } => {
                self.surface.scroll_handles.entry(id.clone()).or_default();
                self.collect(child, cx);
            }
            UiNode::Split { left, right, .. } => {
                self.collect(left, cx);
                self.collect(right, cx);
            }
            UiNode::Tabs { tabs, .. } => {
                for tab in tabs {
                    self.collect(&tab.body, cx);
                }
            }
            UiNode::Text { selectable, .. } => {
                if *selectable {
                    *self.selectable_count += 1;
                }
            }
            UiNode::RichText { .. } => {
                *self.selectable_count += 1;
            }
            UiNode::RichTable { id, .. } => {
                self.surface.scroll_handles.entry(id.clone()).or_default();
            }
            UiNode::VirtualText {
                id,
                content,
                highlighted_lines,
                ..
            } => {
                *self.has_virtual_text = true;
                self.surface.scroll_handles.entry(id.clone()).or_default();
                let vt = VirtualTextSurface {
                    prepared: Some(PreparedTextView::build(
                        content,
                        highlighted_lines.as_deref(),
                        self.search,
                    )),
                    ..Default::default()
                };
                self.surface.virtual_texts.insert(id.clone(), vt);
            }
            UiNode::VirtualList { id, items, .. } => {
                self.surface.scroll_handles.entry(id.clone()).or_default();
                for item in items {
                    self.collect(&item.content, cx);
                }
            }
            UiNode::DataGrid { id, rows, .. } => {
                self.surface.scroll_handles.entry(id.clone()).or_default();
                for row in rows {
                    for cell in &row.cells {
                        if let glimpse_core::GridCell::Node { node: cell_node } = cell {
                            self.collect(cell_node, cx);
                        }
                    }
                }
            }
            UiNode::MediaStage {
                id,
                source,
                width,
                height,
                interactive,
                ..
            } => {
                self.surface
                    .media_sources
                    .insert(id.clone(), source.clone());
                if let (Some(w), Some(h)) = (*width, *height)
                    && w > 0
                    && h > 0
                {
                    self.surface.media_dims.insert(id.clone(), (w, h));
                }
                if *interactive {
                    self.surface.media_stages.entry(id.clone()).or_default();
                    if self.default_checkerboard {
                        self.surface
                            .media_checkerboards
                            .entry(id.clone())
                            .or_insert(true);
                    }
                }
                prepare_media_source(
                    id,
                    source,
                    self.view,
                    self.surface,
                    self.base_dir,
                    self.remote_urls,
                    cx,
                );
            }
            UiNode::PageFlow {
                id,
                pages,
                default_fit,
                sync_thumb_list_id,
                ..
            } => {
                self.surface.scroll_handles.entry(id.clone()).or_default();
                let mut dims = Vec::with_capacity(pages.len());
                for page in pages {
                    dims.push((page.width, page.height));
                    prepare_media_source(
                        &page.id,
                        &page.source,
                        self.view,
                        self.surface,
                        self.base_dir,
                        self.remote_urls,
                        cx,
                    );
                }
                if let Some(thumb_id) = sync_thumb_list_id {
                    self.surface
                        .synced_list_active
                        .entry(thumb_id.clone())
                        .or_insert(0);
                }
                self.surface
                    .page_flows
                    .entry(id.clone())
                    .or_insert_with(|| {
                        PageFlowState::new(*default_fit, sync_thumb_list_id.clone(), dims)
                    });
            }
            UiNode::Slider { id, .. } => {
                self.surface
                    .slider_bounds
                    .entry(id.clone())
                    .or_insert_with(|| Rc::new(Cell::new(None)));
            }
            UiNode::Input {
                id,
                value,
                placeholder,
                on_change,
                on_submit,
            } => {
                self.input_specs.push((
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
                if self.surface.active_webframe.is_none() {
                    self.surface.active_webframe = Some(ActiveWebFrame {
                        id: id.clone(),
                        source: source.clone(),
                        checkerboard_bg: *checkerboard_bg,
                        wait_ipc_ready: *wait_ipc_ready,
                    });
                }
            }
            UiNode::NativeSurface {
                id,
                plugin_path,
                config_json,
                visible,
                poll_ms,
                dark_backdrop,
                on_fail,
                ..
            } => {
                if self.surface.active_native_surface.is_none()
                    && let Some(path) = plugin_path
                {
                    self.surface.active_native_surface = Some(ActiveNativeSurface {
                        id: id.clone(),
                        plugin_path: path.clone(),
                        config_json: config_json.clone(),
                        visible: *visible,
                        poll_ms: *poll_ms,
                        dark_backdrop: *dark_backdrop,
                        on_fail: on_fail.as_deref().cloned(),
                    });
                }
            }
            UiNode::VectorCanvas { .. }
            | UiNode::Button { .. }
            | UiNode::DynamicText { .. }
            | UiNode::Select { .. }
            | UiNode::Badge { .. }
            | UiNode::Icon { .. }
            | UiNode::Divider
            | UiNode::EmbeddedPreview { .. } => {}
        }
    }
}

/// Detects multi-frame GIF, APNG, and animated WebP payloads and registers a native
/// GPU `AnimatedRasterState` (zero WebView, zero overhead for single-frame images).
fn maybe_prepare_animated_raster(
    key: &str,
    format: ImageFormatKind,
    bytes: &[u8],
    surface: &mut ViewSurfaceState,
    cx: &App,
) {
    if surface.animated_rasters.contains_key(key) {
        return;
    }
    let decoded = match format {
        ImageFormatKind::Png => decode_apng_render_image(bytes),
        ImageFormatKind::Gif | ImageFormatKind::Webp => {
            Image::from_bytes(to_gpui_image_format(format), bytes.to_vec())
                .to_image_data(cx.svg_renderer())
                .ok()
                .filter(|render_img| render_img.frame_count() > 1)
        }
        _ => None,
    };
    if let Some(render_img) = decoded {
        surface
            .animated_rasters
            .insert(key.to_string(), AnimatedRasterState::new(render_img));
    }
}

fn prepare_media_source(
    media_key: &str,
    source: &MediaSource,
    view: &PluginView,
    surface: &mut ViewSurfaceState,
    base_dir: Option<&Path>,
    remote_urls: &mut Vec<String>,
    cx: &App,
) {
    match source {
        MediaSource::Blob { blob_id, format } => {
            if let Some(bytes) = view.blobs.get(blob_id) {
                if *format == ImageFormatKind::Svg {
                    if !surface.media_dims.contains_key(media_key)
                        && let (Some(w), Some(h)) = glimpse_core::parse_svg_dimensions(bytes)
                    {
                        surface.media_dims.insert(media_key.to_string(), (w, h));
                    }
                    surface
                        .svg_sources
                        .insert(media_key.to_string(), bytes.clone());
                    if let Ok(parsed) = cx.svg_renderer().parse_svg(bytes) {
                        surface
                            .parsed_svgs
                            .insert(media_key.to_string(), (Arc::new(parsed), 0));
                    }
                } else {
                    if !surface.media_dims.contains_key(media_key)
                        && let Some((_, w, h)) = sniff_image_format_and_dims(bytes)
                    {
                        surface.media_dims.insert(media_key.to_string(), (w, h));
                    }
                    maybe_prepare_animated_raster(media_key, *format, bytes, surface, cx);
                    if !surface.blob_images.contains_key(blob_id) {
                        let img = Arc::new(Image::from_bytes(
                            to_gpui_image_format(*format),
                            bytes.clone(),
                        ));
                        surface.blob_images.insert(blob_id.clone(), img);
                    }
                }
            }
        }
        MediaSource::SvgMarkup { xml } => {
            let bytes = xml.as_bytes().to_vec();
            if !surface.media_dims.contains_key(media_key)
                && let (Some(w), Some(h)) = glimpse_core::parse_svg_dimensions(&bytes)
            {
                surface.media_dims.insert(media_key.to_string(), (w, h));
            }
            if let Ok(parsed) = cx.svg_renderer().parse_svg(&bytes) {
                surface
                    .parsed_svgs
                    .insert(media_key.to_string(), (Arc::new(parsed), 0));
            }
            surface.svg_sources.insert(media_key.to_string(), bytes);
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
                    surface
                        .media_dims
                        .entry(media_key.to_string())
                        .or_insert((w, h));
                    if fmt == ImageFormatKind::Svg {
                        if let Ok(parsed) = cx.svg_renderer().parse_svg(&bytes) {
                            surface
                                .parsed_svgs
                                .insert(media_key.to_string(), (Arc::new(parsed), 0));
                        }
                        surface.svg_sources.insert(media_key.to_string(), bytes);
                    } else {
                        maybe_prepare_animated_raster(media_key, fmt, &bytes, surface, cx);
                        let img = Arc::new(Image::from_bytes(to_gpui_image_format(fmt), bytes));
                        surface.file_images.insert(path.clone(), (img, w, h));
                    }
                }
            } else if let Some(&(_, w, h)) = surface.file_images.get(path) {
                surface
                    .media_dims
                    .entry(media_key.to_string())
                    .or_insert((w, h));
            }
        }
        MediaSource::RemoteUrl { url } => {
            if url.starts_with("https://") || url.starts_with("http://") {
                remote_urls.push(url.clone());
            }
        }
    }
}

fn svg_raster_key(
    eff_w: u32,
    eff_h: u32,
    zoom: f32,
    scale_factor: f32,
    transform_code: u8,
) -> (u32, u32, u8) {
    let mut dev_w = (eff_w as f32 * zoom * scale_factor).round().max(16.0);
    let mut dev_h = (eff_h as f32 * zoom * scale_factor).round().max(16.0);
    let max_dim = dev_w.max(dev_h);
    if max_dim > MAX_SVG_RASTER_DIM as f32 {
        let ratio = MAX_SVG_RASTER_DIM as f32 / max_dim;
        dev_w = (dev_w * ratio).round().max(16.0);
        dev_h = (dev_h * ratio).round().max(16.0);
    }
    (dev_w as u32, dev_h as u32, transform_code)
}

fn svg_key_matches(prev: Option<(u32, u32, u8)>, next: (u32, u32, u8)) -> bool {
    prev.is_some_and(|(pw, ph, pc)| {
        pc == next.2 && pw.abs_diff(next.0) <= 4 && ph.abs_diff(next.1) <= 4
    })
}

fn update_animated_transform(
    anim: &mut AnimatedRasterState,
    tf: crate::ui_runtime::media_stage::ImageTransform,
    window: &mut Window,
) {
    let code = tf.canonical_code();
    if anim.transform_code == code {
        return;
    }
    let next_active = if code == 0 {
        Arc::clone(&anim.base)
    } else if let Some(transformed) = transform_render_image(&anim.base, tf) {
        transformed
    } else {
        return;
    };
    let old_active = std::mem::replace(&mut anim.active, next_active);
    if !Arc::ptr_eq(&old_active, &anim.base) {
        let _ = window.drop_image(old_active);
    }
    anim.transform_code = code;
}

pub(super) fn find_virtual_text_by_id<'a>(
    node: &'a UiNode,
    target_id: &str,
) -> Option<(&'a str, &'a str, Option<&'a str>, &'a str)> {
    node.find_map(&mut |n| match n {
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
        _ => None,
    })
}

pub(super) fn find_virtual_text_hl_by_id<'a>(
    node: &'a UiNode,
    target_id: &str,
) -> Option<&'a [Vec<glimpse_core::StyledSpan>]> {
    node.find_map(&mut |n| match n {
        UiNode::VirtualText {
            id,
            highlighted_lines,
            ..
        } if id == target_id => highlighted_lines.as_deref(),
        _ => None,
    })
}

pub(super) fn find_media_dims(
    node: &UiNode,
    target_id: &str,
) -> Option<(Option<u32>, Option<u32>)> {
    node.find_map(&mut |n| match n {
        UiNode::MediaStage {
            id, width, height, ..
        } if id == target_id => Some((*width, *height)),
        _ => None,
    })
}

pub(super) fn find_media_caption(node: &UiNode, target_id: &str) -> Option<String> {
    node.find_map(&mut |n| match n {
        UiNode::MediaStage { id, caption, .. } if id == target_id => caption.clone(),
        _ => None,
    })
}

/// Returns the ID of a full-window primary interactive `MediaStage` (`max_height: None`),
/// ignoring inline interactive figures embedded inside scrollable documents.
pub(crate) fn find_primary_interactive_media(node: &UiNode) -> Option<String> {
    node.find_map(&mut |n| match n {
        UiNode::MediaStage {
            id,
            interactive: true,
            max_height: None,
            ..
        } => Some(id.clone()),
        _ => None,
    })
}

pub(super) fn rebuild_vt_caches_for(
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
