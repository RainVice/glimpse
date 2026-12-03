use glimpse_core::Strings;
use gpui_kit::{
    base::Scrollbar,
    component::{
        ActiveTheme, Sizable,
        input::{Input, InputState},
    },
    *,
};

pub struct FontViewProps<'a> {
    pub family: &'a str,
    pub subfamily: &'a str,
    pub full_name: &'a str,
    pub version: Option<&'a str>,
    pub glyph_count: u16,
    pub weight: u16,
    pub is_italic: bool,
    pub is_monospace: bool,
    pub has_cjk: bool,
    pub registered_font_loaded: bool,
    pub custom_sample: &'a str,
    pub font_sample_input: &'a Entity<InputState>,
    pub scroll_handle: &'a ScrollHandle,
    pub strings: &'a Strings,
}

pub fn render_font_view(props: FontViewProps<'_>, cx: &App) -> AnyElement {
    let FontViewProps {
        family,
        subfamily,
        full_name,
        version,
        glyph_count,
        weight,
        is_italic,
        is_monospace,
        has_cjk,
        registered_font_loaded,
        custom_sample,
        font_sample_input,
        scroll_handle,
        strings,
    } = props;
    let border = cx.theme().border.opacity(0.45);
    let muted = cx.theme().muted_foreground;
    let card_bg = cx.theme().secondary.opacity(0.55);
    let target_family: SharedString = if registered_font_loaded {
        SharedString::from(family.to_string())
    } else if is_monospace {
        cx.theme().mono_font_family.clone()
    } else {
        cx.theme().font_family.clone()
    };
    let font_weight = FontWeight(f32::from(weight.clamp(100, 900)));

    let mut badges = div().flex().flex_row().flex_wrap().gap_2();
    for label in [
        subfamily.to_string(),
        format!("{} {weight}", strings.font_weight),
        format!("{glyph_count} {}", strings.font_glyphs),
        if is_monospace {
            strings.font_monospace.to_string()
        } else {
            strings.font_proportional.to_string()
        },
        if is_italic {
            strings.font_italic.to_string()
        } else {
            strings.font_upright.to_string()
        },
        if has_cjk {
            strings.font_cjk.to_string()
        } else {
            strings.font_latin.to_string()
        },
    ] {
        badges = badges.child(
            div()
                .px_2()
                .py(px(2.0))
                .rounded_full()
                .bg(card_bg)
                .border_1()
                .border_color(border)
                .text_xs()
                .text_color(muted)
                .child(label),
        );
    }

    let mut waterfall = div()
        .flex()
        .flex_col()
        .gap_3()
        .p_4()
        .rounded_lg()
        .bg(card_bg)
        .border_1()
        .border_color(border)
        .child(Input::new(font_sample_input).small().cleanable(true));

    if !custom_sample.trim().is_empty() {
        let mut custom_el = div()
            .w_full()
            .p_3()
            .rounded_md()
            .bg(cx.theme().background.opacity(0.75))
            .border_1()
            .border_color(cx.theme().primary.opacity(0.35))
            .font_family(target_family.clone())
            .font_weight(font_weight)
            .text_size(px(28.0))
            .child(custom_sample.to_string());
        if is_italic {
            custom_el = custom_el.italic();
        }
        waterfall = waterfall.child(custom_el);
    }

    let samples: &[(f32, &str)] = &[
        (32.0, "Aa Bb Cc 永和九年 0123"),
        (24.0, "The quick brown fox jumps over the lazy dog."),
        (19.0, "春江潮水连海平，海上明月共潮生。"),
        (
            15.0,
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ  abcdefghijklmnopqrstuvwxyz",
        ),
        (14.0, "0123456789  !@#$%^&*()_+-=[]{}|;':\",./<>?"),
    ];

    for &(pt, sample) in samples {
        let mut specimen = div()
            .flex_1()
            .min_w(px(0.0))
            .font_family(target_family.clone())
            .font_weight(font_weight)
            .text_size(px(pt))
            .child(sample);
        if is_italic {
            specimen = specimen.italic();
        }
        waterfall = waterfall.child(
            div()
                .flex()
                .flex_row()
                .items_baseline()
                .gap_3()
                .child(
                    div()
                        .w(px(36.0))
                        .flex_shrink_0()
                        .text_xs()
                        .text_color(muted)
                        .child(format!("{}px", pt as u32)),
                )
                .child(specimen),
        );
    }

    let mut title_el = div()
        .font_family(target_family.clone())
        .font_weight(font_weight)
        .text_2xl()
        .child(family.to_string());
    if is_italic {
        title_el = title_el.italic();
    }

    let mut col = div()
        .flex()
        .flex_col()
        .w_full()
        .p_6()
        .gap_4()
        .child(div().flex().flex_col().gap_1().child(title_el).child(
            div().text_xs().text_color(muted).child(match version {
                Some(v) => format!("{full_name} · {v}"),
                None => full_name.to_string(),
            }),
        ))
        .child(badges)
        .child(waterfall);

    if is_monospace {
        let mut mono_card = div()
            .p_3()
            .rounded_md()
            .bg(card_bg)
            .border_1()
            .border_color(border)
            .font_family(target_family)
            .font_weight(font_weight)
            .text_xs()
            .text_color(muted)
            .child("fn glimpse(path: &Path) -> Result<PreviewDocument> { /* 0O 1lI != === */ }");
        if is_italic {
            mono_card = mono_card.italic();
        }
        col = col.child(mono_card);
    }

    div()
        .relative()
        .flex()
        .flex_1()
        .w_full()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .overflow_hidden()
        .child(
            div()
                .id("font-view-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .w_full()
                .min_h(px(0.0))
                .h_full()
                .overflow_y_scroll()
                .track_scroll(scroll_handle)
                .child(col),
        )
        .child(Scrollbar::vertical(scroll_handle))
        .into_any_element()
}
