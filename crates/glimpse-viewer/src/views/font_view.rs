use glimpse_core::Strings;
use gpui_kit::{
    component::{ActiveTheme, scroll::ScrollableElement},
    *,
};

#[allow(clippy::too_many_arguments)]
pub fn render_font_view(
    family: &str,
    subfamily: &str,
    full_name: &str,
    version: Option<&str>,
    glyph_count: u16,
    weight: u16,
    is_italic: bool,
    is_monospace: bool,
    has_cjk: bool,
    strings: &Strings,
    cx: &App,
) -> AnyElement {
    let border = cx.theme().border.opacity(0.45);
    let muted = cx.theme().muted_foreground;
    let card_bg = cx.theme().secondary.opacity(0.55);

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
        .border_color(border);

    let samples: &[(f32, &str)] = &[
        (30.0, "Aa Bb Cc 永和九年 0123"),
        (22.0, "The quick brown fox jumps over the lazy dog."),
        (18.0, "春江潮水连海平，海上明月共潮生。"),
        (
            14.0,
            "ABCDEFGHIJKLMNOPQRSTUVWXYZ  abcdefghijklmnopqrstuvwxyz",
        ),
        (13.0, "0123456789  !@#$%^&*()_+-=[]{}|;':\",./<>?"),
    ];

    for &(pt, sample) in samples {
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
                .child(div().text_size(px(pt)).child(sample)),
        );
    }

    let mut col = div()
        .flex()
        .flex_col()
        .w_full()
        .p_6()
        .gap_4()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .text_2xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(family.to_string()),
                )
                .child(div().text_xs().text_color(muted).child(match version {
                    Some(v) => format!("{full_name} · {v}"),
                    None => full_name.to_string(),
                })),
        )
        .child(badges)
        .child(waterfall);

    if is_monospace {
        col = col.child(
            div()
                .p_3()
                .rounded_md()
                .bg(card_bg)
                .border_1()
                .border_color(border)
                .font_family(cx.theme().mono_font_family.clone())
                .text_xs()
                .text_color(muted)
                .child(
                    "fn glimpse(path: &Path) -> Result<PreviewDocument> { /* 0O 1lI != === */ }",
                ),
        );
    }

    div()
        .flex_1()
        .size_full()
        .min_h(px(0.0))
        .child(col)
        .overflow_y_scrollbar()
        .id("font-view-scroll")
        .into_any_element()
}
