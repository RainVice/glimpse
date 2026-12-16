use std::rc::Rc;

use glimpse_core::{MediaSource, TextWeight, UiNode, UiTone};
use glimpse_ui::*;

use crate::selectable_text::SelectableText;

use super::{
    UiRenderEnv, active_accent_colors, active_toggle_variant,
    controls::{
        SelectProps, SliderProps, render_select, render_slider, resolve_bound_bool,
        resolve_bound_f64, resolve_bound_icon, resolve_bound_max, resolve_bound_options,
        resolve_bound_string,
    },
    map_icon, map_tone,
    media_stage::{
        InlineMediaProps, InteractiveMediaProps, MediaStageCallbacks, PreparedMediaSurface,
        render_inline_media, render_interactive_media_stage,
    },
    page_flow::{PageFlowCallbacks, PageFlowProps, PageFlowState, render_page_flow},
    primary_accent_variant,
    rich_text::{RichTextStyleOpts, apply_text_size, render_rich_text},
    virtual_text::{VirtualTextProps, render_virtual_text},
};

pub(super) fn render_text_node(node: &UiNode, env: &UiRenderEnv<'_>, cx: &App) -> AnyElement {
    let UiNode::Text {
        text,
        size,
        weight,
        tone,
        monospace,
        font_family,
        selectable,
        truncate,
    } = node
    else {
        unreachable!();
    };
    let color = map_tone(*tone, cx);
    let mut el = apply_text_size(div().min_w(px(0.0)).text_color(color), *size);
    el = match weight {
        TextWeight::Normal => el,
        TextWeight::Medium => el.font_weight(FontWeight::MEDIUM),
        TextWeight::Semibold => el.font_weight(FontWeight::SEMIBOLD),
        TextWeight::Bold => el.font_weight(FontWeight::BOLD),
    };
    if let Some(family) = font_family {
        el = el.font_family(SharedString::from(family.clone()));
    } else if *monospace {
        el = el.font_family(cx.theme().mono_font_family.clone());
    }
    if *truncate {
        el = el.truncate().whitespace_nowrap();
    }
    if *selectable && let Some(handle) = env.next_selection_handle() {
        let order = env.next_doc_order();
        el.child(SelectableText::new(handle, text.clone(), Vec::new(), order))
            .into_any_element()
    } else {
        el.child(text.clone()).into_any_element()
    }
}

pub(super) fn render_rich_text_node(node: &UiNode, env: &UiRenderEnv<'_>, cx: &App) -> AnyElement {
    let UiNode::RichText {
        spans,
        size,
        quote_bar,
        indent_level,
        prefix,
        checked,
        monospace,
        margin_top,
        margin_bottom,
        line_height,
        bottom_divider,
    } = node
    else {
        unreachable!();
    };
    let order = env.next_doc_order();
    let selection = env.next_selection_handle().map(|h| (h, order));
    render_rich_text(
        spans,
        *size,
        RichTextStyleOpts {
            quote_bar: *quote_bar,
            indent_level: *indent_level,
            prefix: prefix.as_deref(),
            checked: *checked,
            monospace: *monospace,
            margin_top: (*margin_top > 0.0).then_some(*margin_top),
            margin_bottom: (*margin_bottom > 0.0).then_some(*margin_bottom),
            line_height: *line_height,
            bottom_divider: *bottom_divider,
            is_active_match: false,
        },
        env.search,
        selection,
        Some(Rc::clone(&env.callbacks.on_open_url)),
        cx,
    )
}

pub(super) fn render_virtual_text_node(
    node: &UiNode,
    env: &UiRenderEnv<'_>,
    cx: &App,
) -> AnyElement {
    let UiNode::VirtualText {
        id,
        content,
        highlighted_lines,
        show_line_numbers,
        allow_word_wrap,
        allow_minimap,
        highlight_capability,
        ..
    } = node
    else {
        unreachable!();
    };
    let handle = env
        .surface
        .scroll_handles
        .get(id)
        .cloned()
        .unwrap_or_else(ScrollHandle::new);
    let vt_state = env.surface.virtual_texts.get(id);
    let empty_hl_cache = std::collections::HashMap::new();
    let fallback_grab = Rc::new(std::cell::Cell::new(None));

    // If an external contributor applied a reversible text overlay on this node, render it.
    let active_overlay = vt_state.and_then(|s| s.active_overlay_content());
    let (eff_content, eff_hl) = match active_overlay {
        Some((txt, hl)) => (txt, hl),
        None => (content.as_str(), highlighted_lines.as_deref()),
    };

    let mut missing = Vec::new();
    let el = render_virtual_text(
        VirtualTextProps {
            id,
            content: eff_content,
            highlighted_lines: eff_hl,
            prepared: vt_state.and_then(|s| s.prepared.as_ref()),
            viewport_highlights: vt_state
                .map(|s| &s.viewport_hl_cache)
                .unwrap_or(&empty_hl_cache),
            has_highlight_capability: highlight_capability.is_some(),
            show_line_numbers: *show_line_numbers,
            font_size: env.text_font_size,
            highlighted_jump_line: vt_state.and_then(|s| s.highlighted_jump_line),
            search: env.search,
            active_match_line: env.active_match_index,
            word_wrap: *allow_word_wrap && env.word_wrap,
            show_minimap: *allow_minimap && env.show_minimap,
            scroll_handle: &handle,
            selection_handles: &env.surface.selection_handles,
            minimap_drag_grab_y: vt_state
                .map(|s| &s.minimap_drag_grab_y)
                .unwrap_or(&fallback_grab),
        },
        &mut missing,
        cx,
    );

    if !missing.is_empty()
        && let Some(cap) = highlight_capability
    {
        let mut sink = env.pending_hl_slices.borrow_mut();
        for slice_key in missing {
            sink.push((id.clone(), cap.clone(), slice_key));
        }
    }
    el
}

pub(super) fn render_media_stage_node(
    node: &UiNode,
    env: &UiRenderEnv<'_>,
    cx: &App,
) -> AnyElement {
    let UiNode::MediaStage {
        id,
        source,
        width,
        height,
        interactive,
        max_height,
        caption,
        on_click,
        expandable,
    } = node
    else {
        unreachable!();
    };
    let (prepared_surface, inferred_w, inferred_h) = resolve_media_surface(id, source, env);
    let eff_w = width.or(inferred_w).unwrap_or(800);
    let eff_h = height.or(inferred_h).unwrap_or(600);

    if *interactive {
        let stage = env
            .surface
            .media_stages
            .get(id)
            .cloned()
            .unwrap_or_default();
        let transform = env
            .surface
            .media_transforms
            .get(id)
            .copied()
            .unwrap_or_default();
        let checkerboard = env
            .surface
            .media_checkerboards
            .get(id)
            .copied()
            .unwrap_or(false);

        let mid_w = id.clone();
        let cb_wheel = Rc::clone(&env.callbacks.on_media_wheel);
        let mid_p = id.clone();
        let cb_pinch = Rc::clone(&env.callbacks.on_media_pinch);
        let mid_d = id.clone();
        let cb_down = Rc::clone(&env.callbacks.on_media_down);
        let mid_m = id.clone();
        let cb_move = Rc::clone(&env.callbacks.on_media_move);
        let mid_u = id.clone();
        let cb_up = Rc::clone(&env.callbacks.on_media_up);

        render_interactive_media_stage(
            InteractiveMediaProps {
                id,
                surface: prepared_surface,
                raw_width: eff_w,
                raw_height: eff_h,
                stage: &stage,
                transform,
                checkerboard,
                embedded_max_height: *max_height,
            },
            MediaStageCallbacks {
                on_wheel_zoom: Box::new(move |dir, pos, w, cx| {
                    cb_wheel(mid_w.clone(), dir, pos, w, cx);
                }),
                on_pinch_zoom: Box::new(move |factor, pos, w, cx| {
                    cb_pinch(mid_p.clone(), factor, pos, w, cx);
                }),
                on_mouse_down: Box::new(move |pos, clicks, w, cx| {
                    cb_down(mid_d.clone(), pos, clicks, w, cx);
                }),
                on_mouse_move: Box::new(move |pos, w, cx| {
                    cb_move(mid_m.clone(), pos, w, cx);
                }),
                on_mouse_up: Box::new(move |w, cx| {
                    cb_up(mid_u.clone(), w, cx);
                }),
            },
            env.strings,
            cx,
        )
    } else {
        let click_cb = on_click.clone().map(|target| {
            let dispatch = Rc::clone(&env.callbacks.on_dispatch);
            Box::new(move |w: &mut Window, cx: &mut App| {
                dispatch(target.clone(), w, cx);
            }) as Box<dyn Fn(&mut Window, &mut App) + 'static>
        });
        let expand_cb = (*expandable).then(|| {
            let dispatch = Rc::clone(&env.callbacks.on_dispatch);
            let target = glimpse_core::EventTarget::host(glimpse_core::HostEffect::OpenLightbox {
                media_id: id.clone(),
                caption: caption.clone(),
            });
            Box::new(move |w: &mut Window, cx: &mut App| {
                dispatch(target.clone(), w, cx);
            }) as Box<dyn Fn(&mut Window, &mut App) + 'static>
        });
        render_inline_media(
            InlineMediaProps {
                id,
                surface: prepared_surface,
                width: width.or(inferred_w),
                height: height.or(inferred_h),
                max_height: *max_height,
                caption: caption.as_deref(),
                expandable: *expandable,
                strings: env.strings,
            },
            click_cb,
            expand_cb,
            cx,
        )
    }
}

pub(super) fn render_page_flow_node(node: &UiNode, env: &UiRenderEnv<'_>, cx: &App) -> AnyElement {
    let UiNode::PageFlow {
        id,
        pages,
        default_fit,
        sync_thumb_list_id,
        empty_message,
    } = node
    else {
        unreachable!();
    };
    let handle = env
        .surface
        .scroll_handles
        .get(id)
        .cloned()
        .unwrap_or_else(ScrollHandle::new);
    let fallback_state;
    let state = if let Some(st) = env.surface.page_flows.get(id) {
        st
    } else {
        let dims = pages.iter().map(|p| (p.width, p.height)).collect();
        fallback_state = PageFlowState::new(*default_fit, sync_thumb_list_id.clone(), dims);
        &fallback_state
    };

    let fid_z = id.clone();
    let fid_d = id.clone();
    let fid_m = id.clone();
    let fid_u = id.clone();
    let cb_zoom = Rc::clone(&env.callbacks.on_page_flow_zoom);
    let cb_scroll = Rc::clone(&env.callbacks.on_page_flow_scroll);
    let cb_down = Rc::clone(&env.callbacks.on_page_flow_down);
    let cb_move = Rc::clone(&env.callbacks.on_page_flow_move);
    let cb_up = Rc::clone(&env.callbacks.on_page_flow_up);

    render_page_flow(
        PageFlowProps {
            id,
            pages,
            state,
            empty_message: Some(empty_message.as_deref().unwrap_or(env.strings.empty_pages)),
            active_match_idx: env.active_match_index,
        },
        &handle,
        env.search,
        |page| resolve_media_surface(&page.id, &page.source, env).0,
        PageFlowCallbacks {
            on_wheel_zoom: Box::new(move |dir, pos, w, cx| cb_zoom(fid_z.clone(), dir, pos, w, cx)),
            on_scroll_activity: Box::new(move |w, cx| cb_scroll(w, cx)),
            on_mouse_down: Box::new(move |pos, clicks, w, cx| {
                cb_down(fid_d.clone(), pos, clicks, w, cx)
            }),
            on_mouse_move: Box::new(move |pos, w, cx| cb_move(fid_m.clone(), pos, w, cx)),
            on_mouse_up: Box::new(move |w, cx| cb_up(fid_u.clone(), w, cx)),
        },
        cx,
    )
}

pub(super) fn render_button_node(node: &UiNode, env: &UiRenderEnv<'_>, cx: &App) -> AnyElement {
    let UiNode::Button {
        id,
        label,
        icon,
        tooltip,
        primary,
        active,
        ghost,
        disabled,
        binding,
        action,
    } = node
    else {
        unreachable!();
    };
    let live_active = resolve_bound_bool(&env.surface.surface_states, binding.as_ref(), *active);
    let live_icon = resolve_bound_icon(&env.surface.surface_states, binding.as_ref(), *icon);

    let variant = if *primary {
        primary_accent_variant(cx)
    } else if live_active {
        active_toggle_variant(true, cx)
    } else if *ghost {
        ButtonVariant::Ghost
    } else {
        ButtonVariant::Secondary
    };
    let mut btn = Button::new(ElementId::Name(format!("ui-btn-{id}").into())).with_variant(variant);
    btn = if *ghost && label.is_none() {
        btn.xsmall()
    } else {
        btn.compact()
    };
    let live_label = match action {
        glimpse_core::EventTarget::Host {
            effect: glimpse_core::HostEffect::MediaReset { media_id },
        } => env
            .surface
            .media_stages
            .get(media_id)
            .and_then(|st| st.zoom_percent())
            .map(|p| format!("{p}%"))
            .or_else(|| label.clone()),
        _ => label.clone(),
    };
    if let Some(tok) = live_icon {
        btn = btn.icon(map_icon(tok));
    }
    if let Some(lbl) = live_label {
        btn = btn.label(lbl);
    }
    if let Some(tip) = tooltip {
        btn = btn.tooltip(tip.clone());
    }
    if *disabled {
        btn = btn.disabled(true);
    } else {
        let target = action.clone();
        let dispatch = Rc::clone(&env.callbacks.on_dispatch);
        btn = btn.on_click(move |_, window, cx| {
            dispatch(target.clone(), window, cx);
        });
    }
    btn.into_any_element()
}

pub(super) fn render_dynamic_text_node(
    node: &UiNode,
    env: &UiRenderEnv<'_>,
    cx: &App,
) -> AnyElement {
    let UiNode::DynamicText {
        fallback,
        binding,
        size,
        weight,
        tone,
        monospace,
        truncate,
    } = node
    else {
        unreachable!();
    };
    let live_text = resolve_bound_string(&env.surface.surface_states, Some(binding), fallback);
    let mut el = apply_text_size(div(), *size).text_color(map_tone(*tone, cx));
    el = match weight {
        TextWeight::Normal => el.font_weight(FontWeight::NORMAL),
        TextWeight::Medium => el.font_weight(FontWeight::MEDIUM),
        TextWeight::Semibold => el.font_weight(FontWeight::SEMIBOLD),
        TextWeight::Bold => el.font_weight(FontWeight::BOLD),
    };
    if *monospace {
        el = el.font_family(cx.theme().mono_font_family.clone());
    }
    if *truncate {
        el = el.truncate();
    }
    el.flex_shrink_0().child(live_text).into_any_element()
}

pub(super) fn render_slider_node(node: &UiNode, env: &UiRenderEnv<'_>, cx: &App) -> AnyElement {
    let UiNode::Slider {
        id,
        value,
        min,
        max,
        step,
        width,
        disabled,
        binding,
        on_change,
        on_drag_start,
        on_commit,
    } = node
    else {
        unreachable!();
    };
    let drag_val = env.surface.slider_drags.get(id).copied();
    let live_max = resolve_bound_max(&env.surface.surface_states, binding.as_ref(), *max);
    let live_val = drag_val.unwrap_or_else(|| {
        resolve_bound_f64(&env.surface.surface_states, binding.as_ref(), *value)
    });
    let bounds_cell = env
        .surface
        .slider_bounds
        .get(id)
        .cloned()
        .unwrap_or_else(|| Rc::new(std::cell::Cell::new(None)));

    render_slider(
        SliderProps {
            id,
            value: live_val,
            min: *min,
            max: live_max,
            step: *step,
            width: *width,
            disabled: *disabled,
            is_dragging: drag_val.is_some(),
            on_change: on_change.clone(),
            on_drag_start: on_drag_start.as_deref().cloned(),
            on_commit: on_commit.as_deref().cloned(),
        },
        bounds_cell,
        Rc::clone(&env.callbacks.on_slider_drag_start),
        cx,
    )
}

pub(super) fn render_select_node(node: &UiNode, env: &UiRenderEnv<'_>, cx: &App) -> AnyElement {
    let UiNode::Select {
        id,
        icon,
        selected,
        options,
        placeholder,
        width,
        disabled,
        binding,
        on_change,
    } = node
    else {
        unreachable!();
    };
    let live_selected =
        resolve_bound_string(&env.surface.surface_states, binding.as_ref(), selected);
    let live_opts = resolve_bound_options(&env.surface.surface_states, binding.as_ref(), options);
    let is_open = env.surface.open_select_id.as_deref() == Some(id.as_str());
    render_select(
        SelectProps {
            id,
            icon: *icon,
            selected: &live_selected,
            options: live_opts,
            placeholder: placeholder.as_deref(),
            width: *width,
            disabled: *disabled,
            is_open,
            on_change: on_change.clone(),
        },
        Rc::clone(&env.callbacks.on_select_open),
        Rc::clone(&env.callbacks.on_dispatch),
        cx,
    )
}

pub(super) fn render_badge_node(text: &str, tone: UiTone, cx: &App) -> AnyElement {
    let is_dark = cx.theme().background.l < 0.5;
    let color = map_tone(tone, cx);
    let bg = match tone {
        UiTone::Default | UiTone::Muted => cx.theme().secondary.opacity(0.65),
        UiTone::Accent => active_accent_colors(cx).2,
        UiTone::Warning => Hsla::from(rgb(if is_dark { 0xFBBF24 } else { 0xD97706 })).opacity(0.16),
        UiTone::Danger => Hsla::from(rgb(if is_dark { 0xF87171 } else { 0xDC2626 })).opacity(0.16),
    };
    div()
        .px_2()
        .py(px(2.0))
        .rounded_full()
        .bg(bg)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .text_color(color)
        .flex_shrink_0()
        .child(text.to_string())
        .into_any_element()
}

fn resolve_media_surface<'a>(
    media_id: &str,
    source: &MediaSource,
    env: &'a UiRenderEnv<'a>,
) -> (Option<PreparedMediaSurface<'a>>, Option<u32>, Option<u32>) {
    let known_dims = env
        .surface
        .media_dims
        .get(media_id)
        .copied()
        .or_else(|| match source {
            MediaSource::FilePath { path } => {
                env.surface.file_images.get(path).map(|(_, w, h)| (*w, *h))
            }
            MediaSource::RemoteUrl { url } => env
                .surface
                .remote_images
                .get(url)
                .map(|(_, w, h)| (*w, *h))
                .or_else(|| env.surface.media_dims.get(url).copied()),
            _ => None,
        });
    let (kw, kh) = known_dims.map_or((None, None), |(w, h)| (Some(w), Some(h)));

    // 1. Native multi-frame animated GIF/APNG/WebP (already carries any active D4 transform).
    if let Some(anim) = env.surface.animated_rasters.get(media_id) {
        return (
            Some(PreparedMediaSurface::Rendered(
                &anim.active,
                anim.frame_index,
            )),
            kw,
            kh,
        );
    }

    // 2. Transformed static raster GPU RenderImage takes precedence when rotated/flipped.
    if let Some((render_img, _)) = env.surface.transformed_rasters.get(media_id) {
        return (Some(PreparedMediaSurface::Rendered(render_img, 0)), kw, kh);
    }

    // 3. Lossless viewport-cropped SVG tile takes precedence when present for this node/blob.
    if let Some(slice) = env.surface.rendered_svgs.get(media_id) {
        return (Some(PreparedMediaSurface::VectorSlice(slice)), kw, kh);
    }

    match source {
        MediaSource::Blob { blob_id, .. } => {
            if let Some(anim) = env.surface.animated_rasters.get(blob_id) {
                return (
                    Some(PreparedMediaSurface::Rendered(
                        &anim.active,
                        anim.frame_index,
                    )),
                    kw,
                    kh,
                );
            }
            if let Some(slice) = env.surface.rendered_svgs.get(blob_id) {
                return (Some(PreparedMediaSurface::VectorSlice(slice)), kw, kh);
            }
            if let Some(img) = env.surface.blob_images.get(blob_id) {
                return (Some(PreparedMediaSurface::Raster(img)), kw, kh);
            }
            (None, kw, kh)
        }
        MediaSource::FilePath { path } => {
            if let Some(anim) = env.surface.animated_rasters.get(path) {
                return (
                    Some(PreparedMediaSurface::Rendered(
                        &anim.active,
                        anim.frame_index,
                    )),
                    kw,
                    kh,
                );
            }
            if let Some((img, w, h)) = env.surface.file_images.get(path) {
                (Some(PreparedMediaSurface::Raster(img)), Some(*w), Some(*h))
            } else {
                (None, kw, kh)
            }
        }
        MediaSource::RemoteUrl { url } => {
            if let Some(anim) = env.surface.animated_rasters.get(url) {
                return (
                    Some(PreparedMediaSurface::Rendered(
                        &anim.active,
                        anim.frame_index,
                    )),
                    kw,
                    kh,
                );
            }
            if let Some(slice) = env.surface.rendered_svgs.get(url) {
                return (Some(PreparedMediaSurface::VectorSlice(slice)), kw, kh);
            }
            if let Some((img, w, h)) = env.surface.remote_images.get(url) {
                (Some(PreparedMediaSurface::Raster(img)), Some(*w), Some(*h))
            } else {
                (None, kw, kh)
            }
        }
        MediaSource::SvgMarkup { .. } => (None, kw, kh),
    }
}
