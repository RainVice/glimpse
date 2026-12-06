//! Pure-GPUI generic interactive controls (`Slider`, `Toggle`, `Select`), `SurfaceBinding`
//! dynamic state resolution, and sanitized custom `<svg>` icon rendering.

use std::{cell::Cell, collections::HashMap, rc::Rc};

use glimpse_core::{
    EventTarget, IconToken, SelectOption, SurfaceBinding, SurfaceStateSnapshot, UiTone,
};
use gpui_kit::{
    component::{ActiveTheme, Icon},
    prelude::FluentBuilder as _,
    *,
};

use super::{active_accent_colors, map_icon, map_tone};

/// Maximum accepted inline custom SVG payload (8 KiB).
pub const MAX_CUSTOM_SVG_BYTES: usize = 8 * 1024;

// ── Generic SurfaceBinding State Resolvers ──────────────────────────────────────────────────────

pub fn resolve_bound_f64(
    states: &HashMap<String, SurfaceStateSnapshot>,
    binding: Option<&SurfaceBinding>,
    fallback: f64,
) -> f64 {
    let Some(b) = binding else {
        return fallback;
    };
    let Some(val) = states
        .get(&b.surface_id)
        .and_then(|s| s.values.get(&b.value_key))
    else {
        return fallback;
    };
    val.as_f64()
        .or_else(|| val.as_i64().map(|v| v as f64))
        .or_else(|| val.as_u64().map(|v| v as f64))
        .or_else(|| val.as_str().and_then(|s| s.parse::<f64>().ok()))
        .unwrap_or(fallback)
}

pub fn resolve_bound_max(
    states: &HashMap<String, SurfaceStateSnapshot>,
    binding: Option<&SurfaceBinding>,
    fallback: f64,
) -> f64 {
    let Some(b) = binding else {
        return fallback;
    };
    let Some(max_key) = b.max_key.as_deref() else {
        return fallback;
    };
    let Some(val) = states
        .get(&b.surface_id)
        .and_then(|s| s.values.get(max_key))
    else {
        return fallback;
    };
    val.as_f64()
        .or_else(|| val.as_i64().map(|v| v as f64))
        .or_else(|| val.as_u64().map(|v| v as f64))
        .unwrap_or(fallback)
}

pub fn resolve_bound_bool(
    states: &HashMap<String, SurfaceStateSnapshot>,
    binding: Option<&SurfaceBinding>,
    fallback: bool,
) -> bool {
    let Some(b) = binding else {
        return fallback;
    };
    let Some(val) = states
        .get(&b.surface_id)
        .and_then(|s| s.values.get(&b.value_key))
    else {
        return fallback;
    };
    val.as_bool()
        .or_else(|| val.as_i64().map(|v| v != 0))
        .or_else(|| val.as_str().map(|s| s == "true" || s == "1"))
        .unwrap_or(fallback)
}

pub fn resolve_bound_string(
    states: &HashMap<String, SurfaceStateSnapshot>,
    binding: Option<&SurfaceBinding>,
    fallback: &str,
) -> String {
    let Some(b) = binding else {
        return fallback.to_string();
    };
    let Some(val) = states
        .get(&b.surface_id)
        .and_then(|s| s.values.get(&b.value_key))
    else {
        return fallback.to_string();
    };
    match val {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        serde_json::Value::Bool(flag) => flag.to_string(),
        _ => fallback.to_string(),
    }
}

pub fn resolve_bound_icon(
    states: &HashMap<String, SurfaceStateSnapshot>,
    binding: Option<&SurfaceBinding>,
    fallback: Option<IconToken>,
) -> Option<IconToken> {
    let Some(b) = binding else {
        return fallback;
    };
    let Some(icon_key) = b.icon_key.as_deref() else {
        return fallback;
    };
    states
        .get(&b.surface_id)
        .and_then(|s| s.values.get(icon_key))
        .and_then(|v| v.as_str())
        .and_then(IconToken::from_name)
        .or(fallback)
}

pub fn resolve_bound_options<'a>(
    states: &'a HashMap<String, SurfaceStateSnapshot>,
    binding: Option<&SurfaceBinding>,
    fallback: &'a [SelectOption],
) -> &'a [SelectOption] {
    let Some(b) = binding else {
        return fallback;
    };
    let Some(opt_key) = b.options_key.as_deref() else {
        return fallback;
    };
    states
        .get(&b.surface_id)
        .and_then(|s| s.options.get(opt_key))
        .map(Vec::as_slice)
        .filter(|opts| !opts.is_empty())
        .unwrap_or(fallback)
}

// ── Safe Custom SVG Sanitization & Rasterization ────────────────────────────────────────────────

fn hsla_to_css_hex(color: Hsla) -> String {
    let rgb = color.to_rgb();
    let r = (rgb.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgb.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgb.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    format!("#{r:02x}{g:02x}{b:02x}")
}

/// Validates a plugin-supplied `<svg>` snippet (<= 8 KiB, no `<script>`, no `javascript:`, no
/// inline `on*=` event handlers) and substitutes `currentColor` with the resolved theme hex color.
pub fn sanitize_and_tint_custom_svg(raw: &str, tint_hex: &str) -> Option<Vec<u8>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_CUSTOM_SVG_BYTES {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.contains("<svg")
        || lower.contains("<script")
        || lower.contains("javascript:")
        || lower.contains("<foreignobject")
        || has_inline_event_handler(&lower)
    {
        return None;
    }
    let tinted = trimmed
        .replace("currentColor", tint_hex)
        .replace("currentcolor", tint_hex);
    Some(tinted.into_bytes())
}

fn has_inline_event_handler(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    for i in 0..bytes.len().saturating_sub(4) {
        if bytes[i].is_ascii_whitespace()
            && bytes[i + 1] == b'o'
            && bytes[i + 2] == b'n'
            && bytes[i + 3].is_ascii_alphabetic()
        {
            let mut j = i + 4;
            while j < bytes.len() && bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'=' {
                return true;
            }
        }
    }
    false
}

/// Renders a sanitized plugin-supplied inline `<svg>` icon at `size_px` tinted by `color`.
pub fn render_custom_svg_icon(
    raw_svg: &str,
    size_px: f32,
    color: Hsla,
    cx: &App,
) -> Option<AnyElement> {
    let hex = hsla_to_css_hex(color);
    let sanitized = sanitize_and_tint_custom_svg(raw_svg, &hex)?;
    let parsed = cx.svg_renderer().parse_svg(&sanitized).ok()?;
    let px_dim = (size_px.clamp(10.0, 64.0) * 2.0).round() as i32;
    let render_img = cx
        .svg_renderer()
        .render_parsed(
            &parsed,
            SvgSize::ExactSize(Size::new(DevicePixels(px_dim), DevicePixels(px_dim))),
        )
        .ok()?;
    Some(
        img(render_img)
            .w(px(size_px.clamp(10.0, 64.0)))
            .h(px(size_px.clamp(10.0, 64.0)))
            .flex_shrink_0()
            .into_any_element(),
    )
}

// ── Pure GPUI Slider, Toggle & Select Controls ──────────────────────────────────────────────────

/// Initial payload passed from `UiNode::Slider` on pointer press to initiate window-level drag tracking.
#[derive(Clone)]
pub struct SliderDragStart {
    pub slider_id: String,
    pub bounds: Bounds<Pixels>,
    pub pointer: Point<Pixels>,
    pub min: f64,
    pub max: f64,
    pub step: Option<f64>,
    pub on_change: EventTarget,
    pub on_drag_start: Option<EventTarget>,
    pub on_commit: Option<EventTarget>,
}

pub type SliderDragStartFn = Rc<dyn Fn(SliderDragStart, &mut Window, &mut App) + 'static>;
pub type SelectOpenFn =
    Rc<dyn Fn(String, String, Vec<SelectOption>, EventTarget, &mut Window, &mut App) + 'static>;

/// Maps a window-space pointer X coordinate onto `[min, max]` clamped cleanly even when the cursor
/// leaves the slider bar or the viewer window during an active drag capture.
pub fn slider_value_from_pointer(
    bounds: Option<Bounds<Pixels>>,
    pos: Point<Pixels>,
    min: f64,
    max: f64,
    step: Option<f64>,
) -> f64 {
    let Some(b) = bounds else {
        return min;
    };
    let bx: f32 = b.origin.x.into();
    let bw: f32 = b.size.width.into();
    let px_x: f32 = pos.x.into();
    if bw <= 1.0 || max <= min {
        return min;
    }
    let ratio = f64::from(((px_x - bx) / bw).clamp(0.0, 1.0));
    let mut v = min + ratio * (max - min);
    if let Some(s) = step
        && s > 0.0
    {
        v = ((v - min) / s).round() * s + min;
    }
    v.clamp(min, max)
}

/// Renders a sleek Islands pure-GPUI horizontal slider with click-to-seek and window-captured drag.
#[allow(clippy::too_many_arguments)]
pub fn render_slider(
    id: &str,
    value: f64,
    min: f64,
    max: f64,
    step: Option<f64>,
    width: Option<f32>,
    disabled: bool,
    bounds_cell: Rc<Cell<Option<Bounds<Pixels>>>>,
    is_dragging: bool,
    on_change: EventTarget,
    on_drag_start: Option<EventTarget>,
    on_commit: Option<EventTarget>,
    on_slider_drag_start: SliderDragStartFn,
    cx: &App,
) -> AnyElement {
    let (accent_base, accent_fg, _) = active_accent_colors(cx);
    let track_bg = cx.theme().secondary.opacity(0.75);
    let span = (max - min).max(f64::EPSILON);
    let pct = ((value - min) / span).clamp(0.0, 1.0) as f32;

    let probe_cell = Rc::clone(&bounds_cell);
    let bounds_probe = canvas(
        move |bounds, _, _| {
            probe_cell.set(Some(bounds));
        },
        |_, _, _, _| {},
    )
    .size_full();

    let mut root = div()
        .id(ElementId::Name(format!("ui-slider-{id}").into()))
        .relative()
        .flex()
        .items_center()
        .h(px(22.0))
        .min_w(px(56.0));

    if let Some(w) = width {
        root = root.w(px(w)).flex_shrink_0();
    } else {
        root = root.flex_1();
    }

    if disabled {
        root = root.opacity(0.45);
    } else {
        root = root.cursor_pointer();
        let sid_down = id.to_string();
        let cell_down = Rc::clone(&bounds_cell);
        root = root.on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, window, cx| {
            cx.stop_propagation();
            let Some(bounds) = cell_down.get() else {
                return;
            };
            on_slider_drag_start(
                SliderDragStart {
                    slider_id: sid_down.clone(),
                    bounds,
                    pointer: ev.position,
                    min,
                    max,
                    step,
                    on_change: on_change.clone(),
                    on_drag_start: on_drag_start.clone(),
                    on_commit: on_commit.clone(),
                },
                window,
                cx,
            );
        });
    }

    // Track + active fill + circular thumb rendered via exact percentage width.
    let fill_pct = relative(pct);
    let thumb_size = if is_dragging { 12.0 } else { 10.0 };
    let thumb_color = if is_dragging { accent_fg } else { accent_base };

    let track = div()
        .relative()
        .w_full()
        .h(px(4.0))
        .rounded_full()
        .bg(track_bg)
        .overflow_hidden()
        .child(div().h_full().w(fill_pct).rounded_full().bg(accent_base));

    let thumb_overlay = div()
        .absolute()
        .inset_0()
        .flex()
        .flex_row()
        .items_center()
        .child(div().w(fill_pct).h(px(1.0)))
        .child(
            div()
                .ml(px(-thumb_size * 0.5))
                .w(px(thumb_size))
                .h(px(thumb_size))
                .rounded_full()
                .bg(thumb_color)
                .border_2()
                .border_color(cx.theme().background)
                .shadow_sm()
                .flex_shrink_0(),
        );

    root.child(div().absolute().inset_0().child(bounds_probe))
        .child(track)
        .child(thumb_overlay)
        .into_any_element()
}

/// Renders a compact pill toggle switch with optional label.
#[allow(clippy::too_many_arguments)]
pub fn render_toggle(
    id: &str,
    label: Option<&str>,
    checked: bool,
    disabled: bool,
    on_change: EventTarget,
    on_dispatch: super::DispatchFn,
    cx: &App,
) -> AnyElement {
    let (accent_base, _, _) = active_accent_colors(cx);
    let track_bg = if checked {
        accent_base
    } else {
        cx.theme().muted_foreground.opacity(0.35)
    };
    let fg = cx.theme().foreground;

    let pill = div()
        .w(px(30.0))
        .h(px(16.0))
        .p(px(2.0))
        .rounded_full()
        .bg(track_bg)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .flex_shrink_0()
        .when(checked, |d| d.justify_end())
        .when(!checked, |d| d.justify_start())
        .child(
            div()
                .w(px(12.0))
                .h(px(12.0))
                .rounded_full()
                .bg(rgb(0xFFFFFF))
                .shadow_xs(),
        );

    let mut row = div()
        .id(ElementId::Name(format!("ui-toggle-{id}").into()))
        .flex()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .flex_shrink_0()
        .child(pill);

    if let Some(lbl) = label
        && !lbl.is_empty()
    {
        row = row.child(div().text_xs().text_color(fg).child(lbl.to_string()));
    }

    if disabled {
        row = row.opacity(0.45);
    } else {
        let next_val = if checked { "false" } else { "true" };
        let target = on_change.with_value(next_val);
        row = row
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                on_dispatch(target.clone(), window, cx);
            });
    }

    row.into_any_element()
}

/// Renders a compact Islands dropdown selector (`UiNode::Select` & `HeaderItem::Select`).
#[allow(clippy::too_many_arguments)]
pub fn render_select(
    id: &str,
    icon: Option<IconToken>,
    selected: &str,
    options: &[SelectOption],
    placeholder: Option<&str>,
    width: Option<f32>,
    disabled: bool,
    is_open: bool,
    on_change: EventTarget,
    on_select_open: SelectOpenFn,
    on_dispatch: super::DispatchFn,
    cx: &App,
) -> AnyElement {
    let fg = cx.theme().foreground;
    let muted = cx.theme().muted_foreground;
    let border = cx.theme().border.opacity(0.55);
    let hover_bg = cx.theme().secondary.opacity(0.75);
    let (_, accent_fg, accent_bg) = active_accent_colors(cx);

    let active_label = options
        .iter()
        .find(|o| o.value == selected)
        .map(|o| o.label.as_str())
        .or(placeholder)
        .or_else(|| options.first().map(|o| o.label.as_str()))
        .unwrap_or(selected);

    let mut trigger = div()
        .id(ElementId::Name(format!("ui-select-{id}").into()))
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(4.0))
        .h(px(24.0))
        .px(px(8.0))
        .rounded_md()
        .bg(if is_open {
            accent_bg
        } else {
            cx.theme().secondary.opacity(0.55)
        })
        .border_1()
        .border_color(border)
        .text_xs()
        .text_color(if is_open { accent_fg } else { fg })
        .flex_shrink_0();

    if let Some(w) = width {
        trigger = trigger.w(px(w));
    }

    let mut left_group = div()
        .flex()
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .min_w(px(0.0))
        .overflow_hidden();
    if let Some(tok) = icon {
        left_group = left_group.child(
            Icon::new(map_icon(tok))
                .size(px(12.0))
                .text_color(if is_open { accent_fg } else { muted }),
        );
    }
    left_group = left_group.child(div().truncate().child(active_label.to_string()));

    trigger = trigger.child(left_group).child(
        Icon::new(map_icon(IconToken::ChevronDown))
            .size(px(11.0))
            .text_color(muted),
    );

    if disabled || options.is_empty() {
        trigger = trigger.opacity(0.45);
    } else {
        let sid = id.to_string();
        let cur = selected.to_string();
        let opts = options.to_vec();
        let tgt = on_change.clone();
        trigger = trigger
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                on_select_open(
                    sid.clone(),
                    cur.clone(),
                    opts.clone(),
                    tgt.clone(),
                    window,
                    cx,
                );
            });
    }

    let mut wrapper = div().relative().flex_shrink_0().child(trigger);

    if is_open && !options.is_empty() {
        let menu_bg = cx.theme().popover;
        let mut menu = div()
            .id(ElementId::Name(format!("ui-select-menu-{id}").into()))
            .min_w(px(width.unwrap_or(120.0).max(110.0)))
            .max_w(px(260.0))
            .max_h(px(240.0))
            .p(px(4.0))
            .rounded_lg()
            .bg(menu_bg)
            .border_1()
            .border_color(border)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        for (idx, opt) in options.iter().enumerate() {
            let is_sel = opt.value == selected;
            let target = on_change.with_value(&opt.value);
            let dispatch = Rc::clone(&on_dispatch);
            let mut item = div()
                .id(ElementId::Name(format!("ui-select-opt-{id}-{idx}").into()))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .px(px(8.0))
                .py(px(4.0))
                .rounded(px(5.0))
                .text_xs()
                .cursor_pointer()
                .text_color(if is_sel { accent_fg } else { fg })
                .when(is_sel, |d| d.bg(accent_bg).font_weight(FontWeight::MEDIUM))
                .when(!is_sel, |d| d.hover(move |s| s.bg(hover_bg)))
                .on_click(move |_, window, cx| {
                    dispatch(target.clone(), window, cx);
                });

            let mut item_left = div()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .min_w(px(0.0));
            if let Some(tok) = opt.icon {
                item_left = item_left.child(
                    Icon::new(map_icon(tok))
                        .size(px(12.0))
                        .text_color(if is_sel { accent_fg } else { muted }),
                );
            }
            item_left = item_left.child(div().truncate().child(opt.label.clone()));
            item = item.child(item_left);
            if is_sel {
                item = item.child(
                    Icon::new(map_icon(IconToken::Check))
                        .size(px(12.0))
                        .text_color(accent_fg),
                );
            }
            menu = menu.child(item);
        }

        wrapper = wrapper
            .child(deferred(div().absolute().left_0().top(px(28.0)).child(menu)).with_priority(10));
    }

    wrapper.into_any_element()
}

/// Resolves a semantic [`UiTone`] into a tinted SVG or fallback icon element.
pub fn render_svg_icon_node(svg: &str, size: f32, tone: UiTone, cx: &App) -> AnyElement {
    let color = map_tone(tone, cx);
    if let Some(el) = render_custom_svg_icon(svg, size, color, cx) {
        return el;
    }
    Icon::new(map_icon(IconToken::File))
        .size(px(size.max(10.0)))
        .text_color(color)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn sanitizes_valid_svg_and_rejects_scripts_and_oversized_payloads() {
        let valid = r#"<svg viewBox="0 0 24 24"><path stroke="currentColor" d="M0 0"/></svg>"#;
        let out = sanitize_and_tint_custom_svg(valid, "#3b82f6").unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains(r##"stroke="#3b82f6""##));

        let xss_script = r#"<svg><script>alert(1)</script></svg>"#;
        assert!(sanitize_and_tint_custom_svg(xss_script, "#fff").is_none());

        let xss_event = r#"<svg onload="alert(1)"><rect/></svg>"#;
        assert!(sanitize_and_tint_custom_svg(xss_event, "#fff").is_none());

        let xss_js_uri = r#"<svg><a href="javascript:alert(1)"/></svg>"#;
        assert!(sanitize_and_tint_custom_svg(xss_js_uri, "#fff").is_none());

        let huge = format!("<svg>{}</svg>", "a".repeat(MAX_CUSTOM_SVG_BYTES + 16));
        assert!(sanitize_and_tint_custom_svg(&huge, "#fff").is_none());
    }

    #[::core::prelude::v1::test]
    fn resolves_surface_binding_values_icons_and_options() {
        let mut states = HashMap::new();
        let mut snap = SurfaceStateSnapshot::default();
        snap.values
            .insert("position".into(), serde_json::json!(42.5));
        snap.values
            .insert("duration".into(), serde_json::json!(180.0));
        snap.values.insert("paused".into(), serde_json::json!(true));
        snap.values
            .insert("play_icon".into(), serde_json::json!("play"));
        snap.values
            .insert("time_label".into(), serde_json::json!("00:42 / 03:00"));
        snap.options.insert(
            "audio_tracks".into(),
            vec![SelectOption::new("1", "English")],
        );
        states.insert("media".into(), snap);

        let b_pos = SurfaceBinding {
            surface_id: "media".into(),
            value_key: "position".into(),
            max_key: Some("duration".into()),
            options_key: None,
            icon_key: None,
        };
        assert_eq!(resolve_bound_f64(&states, Some(&b_pos), 0.0), 42.5);
        assert_eq!(resolve_bound_max(&states, Some(&b_pos), 100.0), 180.0);

        let b_btn = SurfaceBinding {
            surface_id: "media".into(),
            value_key: "paused".into(),
            max_key: None,
            options_key: None,
            icon_key: Some("play_icon".into()),
        };
        assert!(resolve_bound_bool(&states, Some(&b_btn), false));
        assert_eq!(
            resolve_bound_icon(&states, Some(&b_btn), Some(IconToken::Pause)),
            Some(IconToken::Play)
        );

        let b_sel = SurfaceBinding {
            surface_id: "media".into(),
            value_key: "aid".into(),
            max_key: None,
            options_key: Some("audio_tracks".into()),
            icon_key: None,
        };
        assert_eq!(resolve_bound_options(&states, Some(&b_sel), &[]).len(), 1);
    }

    #[::core::prelude::v1::test]
    fn slider_pointer_mapping_clamps_offscreen_and_respects_step() {
        let bounds = Bounds {
            origin: point(px(100.0), px(200.0)),
            size: size(px(200.0), px(22.0)),
        };
        // Off-screen far left & far right clamp cleanly even when cursor Y is far outside the bar.
        assert_eq!(
            slider_value_from_pointer(Some(bounds), point(px(-500.0), px(900.0)), 0.0, 120.0, None),
            0.0
        );
        assert_eq!(
            slider_value_from_pointer(
                Some(bounds),
                point(px(2500.0), px(-300.0)),
                0.0,
                120.0,
                None
            ),
            120.0
        );
        // Continuous (step = None) tracks sub-second precision.
        let mid =
            slider_value_from_pointer(Some(bounds), point(px(150.0), px(500.0)), 0.0, 100.0, None);
        assert!((mid - 25.0).abs() < 1e-4);
        // Stepped (step = Some(5.0)) quantizes cleanly.
        assert_eq!(
            slider_value_from_pointer(
                Some(bounds),
                point(px(126.0), px(210.0)),
                0.0,
                100.0,
                Some(5.0)
            ),
            15.0
        );
    }
}
