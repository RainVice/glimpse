use std::sync::Arc;

use glimpse_core::Strings;
use gpui_kit::{
    assets::IconName,
    component::{ActiveTheme, Icon},
    *,
};

pub struct AudioViewProps<'a> {
    pub format: &'a str,
    pub title: Option<&'a str>,
    pub artist: Option<&'a str>,
    pub album: Option<&'a str>,
    pub duration_secs: Option<f64>,
    pub sample_rate: Option<u32>,
    pub channels: Option<u16>,
    pub bitrate_kbps: Option<u32>,
    pub cached_cover: Option<&'a Arc<Image>>,
    pub waveform: &'a [u8],
    pub fallback_name: &'a str,
    pub strings: &'a Strings,
}

pub fn render_audio_view(props: AudioViewProps<'_>, cx: &App) -> AnyElement {
    let AudioViewProps {
        format,
        title,
        artist,
        album,
        duration_secs,
        sample_rate,
        channels,
        bitrate_kbps,
        cached_cover,
        waveform,
        fallback_name,
        strings,
    } = props;
    let border = cx.theme().border.opacity(0.45);
    let muted = cx.theme().muted_foreground;
    let card_bg = cx.theme().secondary.opacity(0.6);
    let accent = cx.theme().primary;

    let cover_el: AnyElement = if let Some(cover) = cached_cover {
        div()
            .w(px(152.0))
            .h(px(152.0))
            .flex_shrink_0()
            .rounded_xl()
            .overflow_hidden()
            .border_1()
            .border_color(border)
            .child(img(cover.clone()).size_full().object_fit(ObjectFit::Cover))
            .into_any_element()
    } else {
        div()
            .w(px(152.0))
            .h(px(152.0))
            .flex_shrink_0()
            .rounded_xl()
            .bg(accent.opacity(0.14))
            .border_1()
            .border_color(accent.opacity(0.30))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                Icon::new(IconName::Music)
                    .w(px(40.0))
                    .h(px(40.0))
                    .text_color(accent),
            )
            .child(div().text_xs().text_color(muted).child(format.to_string()))
            .into_any_element()
    };

    let mut specs = div().flex().flex_row().flex_wrap().gap_2().pt_2();
    let mut spec_items = vec![format.to_string()];
    if let Some(d) = duration_secs {
        let total = d.max(0.0).round() as u64;
        spec_items.push(format!("{}:{:02}", total / 60, total % 60));
    }
    if let Some(sr) = sample_rate {
        spec_items.push(format!("{:.1} kHz", f64::from(sr) / 1000.0));
    }
    if let Some(ch) = channels {
        spec_items.push(if ch == 1 {
            strings.audio_mono.to_string()
        } else if ch == 2 {
            strings.audio_stereo.to_string()
        } else {
            format!("{ch} {}", strings.audio_ch)
        });
    }
    if let Some(br) = bitrate_kbps {
        spec_items.push(format!("{br} kbps"));
    }
    for item in spec_items {
        specs = specs.child(
            div()
                .px_2()
                .py(px(2.0))
                .rounded_full()
                .bg(cx.theme().background.opacity(0.55))
                .border_1()
                .border_color(border)
                .text_xs()
                .text_color(muted)
                .child(item),
        );
    }

    let mut info = div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .justify_center()
        .gap_1()
        .child(
            div()
                .text_xl()
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .child(title.unwrap_or(fallback_name).to_string()),
        );
    if let Some(art) = artist {
        info = info.child(div().text_sm().text_color(muted).child(art.to_string()));
    }
    if let Some(alb) = album {
        info = info.child(div().text_xs().text_color(muted).child(alb.to_string()));
    }
    info = info.child(specs);

    // Visual waveform bars (real PCM peaks for WAV, smooth ambient curve otherwise).
    let bars_source: Vec<u8> = if !waveform.is_empty() {
        waveform.to_vec()
    } else {
        (0..48)
            .map(|i| {
                let x = i as f32 / 48.0 * std::f32::consts::PI * 3.0;
                ((x.sin().abs() * 55.0) + 18.0) as u8
            })
            .collect()
    };

    let mut wave = div()
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .w_full()
        .h(px(72.0))
        .px_4()
        .py_2()
        .gap(px(3.0))
        .rounded_lg()
        .bg(cx.theme().background.opacity(0.45))
        .border_1()
        .border_color(border);

    for peak in bars_source {
        let bar_h = (f32::from(peak) / 100.0 * 52.0).max(4.0);
        wave = wave.child(
            div()
                .flex_1()
                .h(px(bar_h))
                .rounded_full()
                .bg(accent.opacity(0.75)),
        );
    }

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.0))
        .min_h(px(0.0))
        .h_full()
        .items_center()
        .justify_center()
        .p_6()
        .child(
            div()
                .flex()
                .flex_col()
                .w(px(580.0))
                .max_w_full()
                .p_6()
                .gap_5()
                .rounded_xl()
                .bg(card_bg)
                .border_1()
                .border_color(border)
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_5()
                        .child(cover_el)
                        .child(info),
                )
                .child(wave)
                .child(
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(strings.audio_play_hint),
                ),
        )
        .into_any_element()
}
