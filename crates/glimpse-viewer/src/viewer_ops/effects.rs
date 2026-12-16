use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use glimpse_core::{EventTarget, HostEffect, ImageFormatKind, MediaSource, SaveSource, UiNode};
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_ui::*;

use crate::{
    state::{
        ActiveSliderDrag, ActiveWebFrame, GlimpseViewer, LightboxMedia, LightboxState,
        SurfaceTarget,
    },
    ui_runtime::{
        controls::{SelectOpenRequest, SliderDragStart, slider_value_from_pointer},
        media_stage::{
            AnimatedRasterState, ImageStageState, ImageTransform, encode_render_image_to_png,
            to_gpui_image_format,
        },
        svg_viewport::{parse_svg_tree, rasterize_full_svg_to_png, svg_tree_display_dims},
    },
    webview::decode_base64,
};

use super::{open_url_or_path, reveal_in_folder, surfaces::find_media_caption};

const SLIDER_LIVE_THROTTLE: Duration = Duration::from_millis(50);

impl GlimpseViewer {
    pub fn execute_host_effect(
        &mut self,
        effect: HostEffect,
        target: SurfaceTarget,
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
                if let Some(img) = self
                    .surface_opt(target)
                    .and_then(|sf| sf.blob_images.get(&blob_id))
                {
                    cx.write_to_clipboard(ClipboardItem::new_image(img.as_ref()));
                    self.status_notice = Some(s.toast_image_copied.into());
                } else if let Some(bytes) =
                    self.view_for(target).and_then(|v| v.blobs.get(&blob_id))
                {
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
            HostEffect::OpenLightbox { media_id, caption } => {
                self.open_lightbox_for_media(target, &media_id, caption, window, cx);
            }
            HostEffect::InstallPluginPackage { path } => {
                self.install_plugin_package(PathBuf::from(path), cx);
            }
            HostEffect::ScrollListTo { list_id, index } => {
                if let Some(sf) = self.surface_mut_for(target) {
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
                        self.mark_scroll_activity();
                        cx.notify();
                    } else if let Some(handle) = sf.scroll_handles.get(&list_id) {
                        handle.scroll_to_top_of_item(index);
                        self.mark_scroll_activity();
                        cx.notify();
                    }
                }
            }
            HostEffect::PageFlowZoom { flow_id, delta } => {
                self.adjust_page_flow_zoom(target, &flow_id, delta as isize, None, cx);
            }
            HostEffect::PageFlowSetFit { flow_id, mode } => {
                self.set_page_flow_fit(target, &flow_id, mode, cx);
            }
            HostEffect::PageFlowToggleDualPage { flow_id } => {
                self.toggle_page_flow_dual_page(target, &flow_id, cx);
            }
            HostEffect::MediaZoom { media_id, delta } => {
                let (w, h) = self.effective_media_dims_for(target, &media_id);
                if let Some(sf) = self.surface_mut_for(target) {
                    sf.media_stages.entry(media_id).or_default().zoom_at(
                        w,
                        h,
                        delta as isize,
                        None,
                    );
                }
                cx.notify();
            }
            HostEffect::MediaReset { media_id } => {
                if let Some(sf) = self.surface_mut_for(target) {
                    if let Some(stage) = sf.media_stages.get_mut(&media_id) {
                        stage.reset();
                    }
                    sf.media_transforms.remove(&media_id);
                    if let Some((old_img, _)) = sf.transformed_rasters.remove(&media_id) {
                        let _ = window.drop_image(old_img);
                    }
                }
                cx.notify();
            }
            HostEffect::MediaRotateCw { media_id } => {
                if let Some(sf) = self.surface_mut_for(target) {
                    sf.media_transforms.entry(media_id).or_default().rotate_cw();
                }
                cx.notify();
            }
            HostEffect::MediaFlipH { media_id } => {
                if let Some(sf) = self.surface_mut_for(target) {
                    sf.media_transforms
                        .entry(media_id)
                        .or_default()
                        .flip_horizontal();
                }
                cx.notify();
            }
            HostEffect::MediaFlipV { media_id } => {
                if let Some(sf) = self.surface_mut_for(target) {
                    sf.media_transforms
                        .entry(media_id)
                        .or_default()
                        .flip_vertical();
                }
                cx.notify();
            }
            HostEffect::MediaZoomOneToOne { media_id } => {
                if let Some(sf) = self.surface_mut_for(target) {
                    sf.media_stages
                        .entry(media_id)
                        .or_default()
                        .toggle_one_to_one();
                }
                cx.notify();
            }
            HostEffect::MediaToggleCheckerboard { media_id } => {
                let next_val = if let Some(sf) = self.surface_mut_for(target) {
                    let entry = sf.media_checkerboards.entry(media_id).or_insert(false);
                    *entry = !*entry;
                    Some(*entry)
                } else {
                    None
                };
                if let Some(enabled) = next_val
                    && let Some(plugin_id) = self.view_for(target).map(|v| v.plugin_id.clone())
                {
                    let mut patch = BTreeMap::new();
                    patch.insert(
                        "checkerboard".to_string(),
                        Some(if enabled { "true" } else { "false" }.to_string()),
                    );
                    self.persist_plugin_prefs(&plugin_id, &patch);
                }
                cx.notify();
            }
            HostEffect::WebEval { script, .. } => {
                self.webview.eval_script(&script);
                cx.notify();
            }
            HostEffect::SurfaceCommand {
                surface_id,
                command,
                payload,
            } => {
                if self
                    .native_surface
                    .send_command(&surface_id, &command, payload.as_deref())
                    && let Some((sid, snap)) = self.native_surface.poll_state(true)
                    && let Some(sf) = self.surface_mut_for(target)
                {
                    sf.surface_states.insert(sid, snap);
                    cx.notify();
                }
            }
            HostEffect::SaveFile {
                suggested_name,
                source,
            } => {
                self.execute_save_file(suggested_name, source, target, cx);
            }
            HostEffect::ToggleWordWrap => {
                self.prefs.word_wrap = !self.prefs.word_wrap;
                cx.notify();
            }
            HostEffect::ToggleMinimap => {
                self.prefs.show_minimap = !self.prefs.show_minimap;
                cx.notify();
            }
            HostEffect::Toast { message } => {
                self.status_notice = Some(message);
                cx.notify();
            }
            HostEffect::OpenPluginManager { query } => {
                let cmd = glimpse_ipc::DaemonCommand::OpenPluginManager {
                    tab: glimpse_core::PluginManagerTab::Marketplace,
                    query: query.clone(),
                };
                if glimpse_ipc::send_message(&glimpse_ipc::daemon_endpoint(), &cmd).is_err()
                    && glimpse_ipc::send_message(&glimpse_ipc::manager_endpoint(), &cmd).is_err()
                    && let Ok(exe) = std::env::current_exe()
                {
                    let mut proc = std::process::Command::new(exe);
                    proc.args(["--plugins", "--tab=marketplace"]);
                    if let Some(q) = query.as_deref().map(str::trim).filter(|q| !q.is_empty()) {
                        proc.arg(format!("--query={q}"));
                    }
                    let _ = proc.spawn();
                }
                self.dismiss_or_hide(window, cx);
            }
        }
    }

    fn execute_save_file(
        &mut self,
        suggested_name: String,
        source: SaveSource,
        target: SurfaceTarget,
        cx: &mut Context<Self>,
    ) {
        enum ResolvedSave {
            CopyFrom(PathBuf),
            Bytes(Vec<u8>),
        }

        let payload = match source {
            SaveSource::Path { path } => ResolvedSave::CopyFrom(PathBuf::from(path)),
            SaveSource::Text { content } => ResolvedSave::Bytes(content.into_bytes()),
            SaveSource::Blob { blob_id } => {
                let Some(bytes) = self
                    .view_for(target)
                    .and_then(|v| v.blobs.get(&blob_id))
                    .cloned()
                else {
                    self.status_notice = Some(self.locale.strings().toast_save_failed.into());
                    cx.notify();
                    return;
                };
                ResolvedSave::Bytes(bytes)
            }
        };

        let owner = self.raw_hwnd;
        cx.spawn(async move |weak_self, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Some(dest) =
                        native_platform().pick_save_file_path(owner, &suggested_name)?
                    else {
                        return Ok::<Option<PathBuf>, anyhow::Error>(None);
                    };
                    if let Some(parent) = dest.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    let tmp =
                        dest.with_extension(format!("glimpse-save-{}.tmp", std::process::id()));
                    let write_res = match payload {
                        ResolvedSave::CopyFrom(src) => fs::copy(&src, &tmp).map(|_| ()),
                        ResolvedSave::Bytes(bytes) => fs::write(&tmp, &bytes),
                    };
                    match write_res {
                        Ok(()) => {
                            if fs::rename(&tmp, &dest).is_err() {
                                let _ = fs::copy(&tmp, &dest)?;
                                let _ = fs::remove_file(&tmp);
                            }
                            Ok(Some(dest))
                        }
                        Err(err) => {
                            let _ = fs::remove_file(&tmp);
                            Err(err.into())
                        }
                    }
                })
                .await;

            let _ = weak_self.update(cx, |this, cx| {
                let s = this.locale.strings();
                match result {
                    Ok(Some(dest)) => {
                        let name = dest
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or_default();
                        this.status_notice = Some(format!("{} {name}", s.toast_saved));
                        cx.notify();
                    }
                    Ok(None) => {}
                    Err(err) => {
                        this.status_notice = Some(format!("{}: {err}", s.toast_save_failed));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Opens the full-window interactive Lightbox for any prepared `UiNode::MediaStage`
    /// (`SvgMarkup`, `Blob`, `FilePath`, `RemoteUrl`, or animated GIF/APNG/WebP).
    pub fn open_lightbox_for_media(
        &mut self,
        target: SurfaceTarget,
        media_id: &str,
        caption_override: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(sf) = self.surface_opt(target) else {
            return;
        };
        let source = sf.media_sources.get(media_id).cloned();
        let (mut width, mut height) = self.media_dims_for(target, media_id);

        let media = if let Some(svg_bytes) =
            sf.svg_sources
                .get(media_id)
                .cloned()
                .or_else(|| match source.as_ref() {
                    Some(MediaSource::RemoteUrl { url }) => sf.svg_sources.get(url).cloned(),
                    Some(MediaSource::SvgMarkup { xml }) => Some(xml.as_bytes().to_vec()),
                    _ => None,
                }) {
            let parsed = sf
                .parsed_svgs
                .get(media_id)
                .cloned()
                .or_else(|| parse_svg_tree(&svg_bytes));
            if let Some(tree) = parsed.as_deref() {
                let (w, h) = svg_tree_display_dims(tree);
                width = w;
                height = h;
            } else if let (Some(w), Some(h)) = glimpse_core::parse_svg_dimensions(&svg_bytes) {
                width = w.max(1);
                height = h.max(1);
            }
            Some(LightboxMedia::Svg {
                raw_bytes: svg_bytes,
                parsed,
                rendered: None,
            })
        } else if let Some(anim) =
            sf.animated_rasters
                .get(media_id)
                .or_else(|| match source.as_ref() {
                    Some(MediaSource::Blob { blob_id, .. }) => sf.animated_rasters.get(blob_id),
                    Some(MediaSource::FilePath { path }) => sf.animated_rasters.get(path),
                    Some(MediaSource::RemoteUrl { url }) => sf.animated_rasters.get(url),
                    _ => None,
                })
        {
            let (raw_bytes, fmt) = match source.as_ref() {
                Some(MediaSource::Blob { blob_id, format }) => (
                    self.view_for(target)
                        .and_then(|v| v.blobs.get(blob_id))
                        .cloned(),
                    *format,
                ),
                Some(MediaSource::FilePath { path }) => (
                    sf.file_images
                        .get(path)
                        .map(|(img, _, _)| img.bytes().to_vec()),
                    ImageFormatKind::Gif,
                ),
                Some(MediaSource::RemoteUrl { url }) => (
                    sf.remote_images
                        .get(url)
                        .map(|(img, _, _)| img.bytes().to_vec()),
                    ImageFormatKind::Gif,
                ),
                _ => (None, ImageFormatKind::Gif),
            };
            Some(LightboxMedia::Animated {
                anim: AnimatedRasterState::new(Arc::clone(&anim.base)),
                raw_bytes,
                format: fmt,
            })
        } else {
            let img_opt = match source.as_ref() {
                Some(MediaSource::Blob { blob_id, format }) => {
                    sf.blob_images.get(blob_id).cloned().or_else(|| {
                        self.view_for(target)
                            .and_then(|v| v.blobs.get(blob_id))
                            .map(|bytes| {
                                Arc::new(Image::from_bytes(
                                    to_gpui_image_format(*format),
                                    bytes.clone(),
                                ))
                            })
                    })
                }
                Some(MediaSource::FilePath { path }) => {
                    sf.file_images.get(path).map(|(img, w, h)| {
                        width = (*w).max(1);
                        height = (*h).max(1);
                        Arc::clone(img)
                    })
                }
                Some(MediaSource::RemoteUrl { url }) => {
                    sf.remote_images.get(url).map(|(img, w, h)| {
                        width = (*w).max(1);
                        height = (*h).max(1);
                        Arc::clone(img)
                    })
                }
                _ => None,
            };
            img_opt.map(|image| LightboxMedia::Raster {
                image,
                transformed: None,
            })
        };

        let Some(media) = media else {
            return;
        };
        let is_vector = matches!(media, LightboxMedia::Svg { .. });

        let caption = caption_override
            .filter(|c| !c.trim().is_empty())
            .or_else(|| {
                self.view_for(target)
                    .and_then(|v| find_media_caption(&v.body, media_id))
                    .filter(|c| !c.trim().is_empty())
            })
            .unwrap_or_default();

        if let Some(old) = self.surface.lightbox.take() {
            Self::drop_lightbox_images(old, window);
        }
        self.webview.hide_soft();
        self.surface.lightbox = Some(LightboxState {
            media,
            caption,
            width: width.max(1),
            height: height.max(1),
            stage: ImageStageState {
                is_vector,
                ..Default::default()
            },
            transform: ImageTransform::default(),
            checkerboard: false,
        });
        cx.notify();
    }

    /// Copies the currently displayed Lightbox image or vector diagram (encoded as crisp PNG)
    /// to the OS clipboard.
    pub fn copy_lightbox_media(&mut self, cx: &mut Context<Self>) {
        let Some(lb) = &self.surface.lightbox else {
            return;
        };
        let encoded_png = match &lb.media {
            LightboxMedia::Raster { image, transformed } => {
                if let Some((render_img, _)) = transformed {
                    encode_render_image_to_png(render_img, 0)
                } else {
                    cx.write_to_clipboard(ClipboardItem::new_image(image.as_ref()));
                    self.status_notice = Some(self.locale.strings().toast_image_copied.into());
                    cx.notify();
                    return;
                }
            }
            LightboxMedia::Svg {
                parsed, rendered, ..
            } => parsed
                .as_deref()
                .and_then(|tree| rasterize_full_svg_to_png(tree, lb.transform))
                .or_else(|| {
                    rendered
                        .as_ref()
                        .and_then(|slice| encode_render_image_to_png(&slice.image, 0))
                }),
            LightboxMedia::Animated { anim, .. } => {
                encode_render_image_to_png(&anim.active, anim.frame_index)
            }
        };
        if let Some(png) = encoded_png {
            let img = Image::from_bytes(ImageFormat::Png, png);
            cx.write_to_clipboard(ClipboardItem::new_image(&img));
            self.status_notice = Some(self.locale.strings().toast_image_copied.into());
            cx.notify();
        }
    }

    /// Opens the OS Save File dialog for the currently displayed Lightbox media (`.svg` for vector
    /// diagrams, original raster format for images).
    pub fn save_lightbox_media(&mut self, cx: &mut Context<Self>) {
        let Some(lb) = &self.surface.lightbox else {
            return;
        };
        let raw_stem = if lb.caption.trim().is_empty() {
            "preview"
        } else {
            lb.caption.trim()
        };
        let stem: String = raw_stem
            .chars()
            .map(|c| {
                if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                    '_'
                } else {
                    c
                }
            })
            .take(64)
            .collect();
        let stem = stem.trim().trim_matches('.');
        let stem = if stem.is_empty() { "preview" } else { stem };

        let (ext, bytes) = match &lb.media {
            LightboxMedia::Svg { raw_bytes, .. } => ("svg", raw_bytes.clone()),
            LightboxMedia::Raster { image, .. } => {
                let ext = match image.format() {
                    ImageFormat::Png => "png",
                    ImageFormat::Jpeg => "jpg",
                    ImageFormat::Webp => "webp",
                    ImageFormat::Gif => "gif",
                    ImageFormat::Svg => "svg",
                    ImageFormat::Bmp => "bmp",
                    ImageFormat::Tiff => "tiff",
                    ImageFormat::Ico => "ico",
                    ImageFormat::Pnm => "pnm",
                };
                (ext, image.bytes().to_vec())
            }
            LightboxMedia::Animated {
                anim,
                raw_bytes,
                format,
            } => {
                if let Some(raw) = raw_bytes {
                    let ext = match format {
                        ImageFormatKind::Png => "png",
                        ImageFormatKind::Webp => "webp",
                        _ => "gif",
                    };
                    (ext, raw.clone())
                } else if let Some(png) = encode_render_image_to_png(&anim.active, anim.frame_index)
                {
                    ("png", png)
                } else {
                    return;
                }
            }
        };
        let suggested = if stem.to_ascii_lowercase().ends_with(&format!(".{ext}")) {
            stem.to_string()
        } else {
            format!("{stem}.{ext}")
        };
        self.save_raw_bytes(suggested, bytes, cx);
    }

    pub fn save_raw_bytes(
        &mut self,
        suggested_name: String,
        bytes: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        let owner = self.raw_hwnd;
        cx.spawn(async move |weak_self, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Some(dest) =
                        native_platform().pick_save_file_path(owner, &suggested_name)?
                    else {
                        return Ok::<Option<PathBuf>, anyhow::Error>(None);
                    };
                    if let Some(parent) = dest.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    fs::write(&dest, &bytes)?;
                    Ok(Some(dest))
                })
                .await;

            let _ = weak_self.update(cx, |this, cx| {
                let s = this.locale.strings();
                match result {
                    Ok(Some(dest)) => {
                        let name = dest
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or_default();
                        this.status_notice = Some(format!("{} {name}", s.toast_saved));
                        cx.notify();
                    }
                    Ok(None) => {}
                    Err(err) => {
                        this.status_notice = Some(format!("{}: {err}", s.toast_save_failed));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Formats a slider value compactly for `EventTarget::with_value`.
    fn format_slider_value(value: f64) -> String {
        if (value - value.round()).abs() < 1e-4 {
            format!("{:.0}", value.round())
        } else {
            format!("{value:.3}")
        }
    }

    /// Starts a window-captured slider drag on pointer down, firing optional `on_drag_start`
    /// immediately followed by the initial live `on_change` for instant click-to-seek.
    pub fn begin_slider_drag(
        &mut self,
        target: SurfaceTarget,
        start: SliderDragStart,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let initial = slider_value_from_pointer(
            Some(start.bounds),
            start.pointer,
            start.min,
            start.max,
            start.step,
        );
        if let Some(sf) = self.surface_mut_for(target) {
            sf.slider_drags.insert(start.slider_id.clone(), initial);
        }
        let formatted = Self::format_slider_value(initial);
        self.active_slider = Some(ActiveSliderDrag {
            target,
            slider_id: start.slider_id,
            bounds: start.bounds,
            min: start.min,
            max: start.max,
            step: start.step,
            on_change: start.on_change.clone(),
            on_commit: start.on_commit,
            last_value: initial,
            last_dispatch_at: Instant::now(),
        });

        if let Some(drag_start_target) = start.on_drag_start {
            self.dispatch_event(drag_start_target.with_value(&formatted), target, window, cx);
        }
        let resolved_change = start.on_change.with_value(&formatted);
        if matches!(resolved_change, EventTarget::Host { .. }) {
            self.dispatch_event(resolved_change, target, window, cx);
        } else {
            cx.notify();
        }
    }

    /// Updates an active slider drag at full frame rate while throttling live host commands to 20 Hz.
    pub fn update_active_slider_drag(
        &mut self,
        pos: Point<Pixels>,
        left_pressed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_slider.is_none() {
            return;
        }
        if !left_pressed {
            self.finish_active_slider_drag(Some(pos), window, cx);
            return;
        }
        let (target, slider_id, next, dispatch_target) = {
            let Some(drag) = self.active_slider.as_mut() else {
                return;
            };
            let next =
                slider_value_from_pointer(Some(drag.bounds), pos, drag.min, drag.max, drag.step);
            let value_changed = (next - drag.last_value).abs() > 1e-6;
            drag.last_value = next;
            let should_dispatch = value_changed
                && matches!(drag.on_change, EventTarget::Host { .. })
                && drag.last_dispatch_at.elapsed() >= SLIDER_LIVE_THROTTLE;
            let evt = if should_dispatch {
                drag.last_dispatch_at = Instant::now();
                Some(drag.on_change.with_value(&Self::format_slider_value(next)))
            } else {
                None
            };
            (drag.target, drag.slider_id.clone(), next, evt)
        };

        if let Some(sf) = self.surface_mut_for(target) {
            sf.slider_drags.insert(slider_id, next);
        }
        if let Some(evt) = dispatch_target {
            self.dispatch_event(evt, target, window, cx);
        } else {
            cx.notify();
        }
    }

    /// Commits the final slider value on pointer release (inside or outside the window) and clears drag state.
    pub fn finish_active_slider_drag(
        &mut self,
        pos: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.active_slider.take() else {
            return;
        };
        let final_val = match pos {
            Some(p) => {
                slider_value_from_pointer(Some(drag.bounds), p, drag.min, drag.max, drag.step)
            }
            None => drag.last_value,
        };
        if let Some(sf) = self.surface_mut_for(drag.target) {
            sf.slider_drags.remove(&drag.slider_id);
        }
        let formatted = Self::format_slider_value(final_val);
        let final_target = drag
            .on_commit
            .unwrap_or(drag.on_change)
            .with_value(&formatted);
        self.dispatch_event(final_target, drag.target, window, cx);
    }

    /// Opens a `Select` dropdown via OS-native popup menu when an OS child surface (`NativeSurface` /
    /// `WebFrame`) sits on screen (preventing z-order occlusion), or as a pure-GPUI Islands popover.
    pub fn handle_select_open(
        &mut self,
        target: SurfaceTarget,
        req: SelectOpenRequest,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let SelectOpenRequest {
            select_id,
            selected,
            options,
            on_change,
        } = req;
        if options.is_empty() {
            return;
        }
        let has_native_child =
            self.native_surface.has_visible_child_view() || self.webview.is_visible();
        if has_native_child {
            let menu_items: Vec<glimpse_platform::NativeMenuItem> = options
                .iter()
                .map(|o| glimpse_platform::NativeMenuItem::action(&o.label, o.value == selected))
                .collect();
            if let Some(idx) = native_platform().show_popup_menu(self.raw_hwnd, &menu_items)
                && let Some(chosen) = options.get(idx)
            {
                let evt = on_change.with_value(&chosen.value);
                self.dispatch_event(evt, target, window, cx);
                return;
            }
            // On Windows/macOS where the native popup handles dismissal directly, stop here
            // instead of flashing an occluded GPUI popover beneath the native child view.
            #[cfg(any(target_os = "windows", target_os = "macos"))]
            return;
        }

        if let Some(sf) = self.surface_mut_for(target) {
            if sf.open_select_id.as_deref() == Some(select_id.as_str()) {
                sf.open_select_id = None;
            } else {
                sf.open_select_id = Some(select_id);
            }
        }
        cx.notify();
    }

    /// Activates the declarative `fallback` subtree of a failed `UiNode::NativeSurface` (e.g.
    /// wiring its nested `UiNode::WebFrame` strictly after native surface initialization fails).
    pub fn activate_surface_fallback(&mut self, target: SurfaceTarget, surface_id: &str) {
        let Some(view) = self.view_for(target).cloned() else {
            return;
        };
        let fallback_wf = view.body.find_map(&mut |node| match node {
            UiNode::NativeSurface {
                id,
                fallback: Some(fb),
                ..
            } if id == surface_id => fb.find_map(&mut |inner| match inner {
                UiNode::WebFrame {
                    id,
                    source,
                    checkerboard_bg,
                    wait_ipc_ready,
                } => Some(ActiveWebFrame {
                    id: id.clone(),
                    source: source.clone(),
                    checkerboard_bg: *checkerboard_bg,
                    wait_ipc_ready: *wait_ipc_ready,
                }),
                _ => None,
            }),
            _ => None,
        });
        if let Some(wf) = fallback_wf
            && let Some(sf) = self.surface_mut_for(target)
        {
            sf.active_webframe = Some(wf);
        }
    }

    /// Drains bidirectional events emitted from a live WebView via `window.glimpse.emit(...)`.
    pub fn poll_webview_events(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let events = self.webview.drain_events();
        if events.is_empty() {
            return;
        }
        let target = self.active_target();
        for (event_id, payload) in events {
            match event_id.as_str() {
                "__save_base64__" => {
                    if let Some(raw) = payload
                        && let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw)
                        && let Some(name) = val.get("name").and_then(|v| v.as_str())
                        && let Some(b64) = val.get("base64").and_then(|v| v.as_str())
                        && let Some(bytes) = decode_base64(b64)
                    {
                        self.save_raw_bytes(name.to_string(), bytes, cx);
                    }
                }
                "__copy_text__" => {
                    if let Some(text) = payload {
                        self.execute_host_effect(
                            HostEffect::CopyText { text, toast: None },
                            target,
                            window,
                            cx,
                        );
                    }
                }
                _ => {
                    self.dispatch_plugin_event(target, event_id, payload, window, cx);
                }
            }
        }
    }
}
