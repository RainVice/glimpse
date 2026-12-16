//! Built-in Font specimen & glyph map preview (`.ttf`, `.otf`, `.ttc`, `.otc`, `.woff`).
//!
//! Parses SFNT metadata directly in-process via `ttf-parser` (plus zero-extra-dep WOFF1 unpacking
//! using `flate2`), registers the font transiently via `view.font_assets` + `view.blobs`, and
//! renders an interactive Specimen Waterfall + paginated Unicode Glyph Map.

use std::io::Read;

use anyhow::{Context, Result, bail};
use glimpse_core::{
    Align, Direction, EventTarget, FileProbe, FontAsset, HeaderItem, IconToken, InspectorField,
    InspectorSection, Justify, PluginView, RenderContext, StatusItem, SurfaceStyle, TabItem,
    TextSize, TextWeight, UiNode, UiTone, format_bytes,
};
use serde::{Deserialize, Serialize};
use ttf_parser::{Face, fonts_in_collection, name_id};

use crate::{BuiltinDispatchOutcome, read_bounded};

pub const PLUGIN_ID: &str = "builtin.font";

const MAX_FONT_BYTES: usize = 48 * 1024 * 1024;
const MAX_EMBED_FONT_BYTES: usize = 24 * 1024 * 1024;
const MAX_WOFF_TABLE_BYTES: usize = 32 * 1024 * 1024;
const GLYPHS_PER_PAGE: usize = 128;
const GLYPH_COLS: usize = 8;
const SAMPLE_LATIN: &str = "The quick brown fox jumps over the lazy dog 0123456789";
const SAMPLE_CJK: &str = "天地玄黄 宇宙洪荒 · The quick brown fox 0123456789";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FontSession {
    #[serde(default)]
    sample_text: String,
    #[serde(default = "default_tab")]
    tab: String,
    #[serde(default)]
    face_index: u32,
    #[serde(default)]
    glyph_page: usize,
}

fn default_tab() -> String {
    "waterfall".to_string()
}

impl Default for FontSession {
    fn default() -> Self {
        Self {
            sample_text: String::new(),
            tab: default_tab(),
            face_index: 0,
            glyph_page: 0,
        }
    }
}

pub fn supports_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "ttf" | "otf" | "ttc" | "otc" | "woff"
    )
}

pub fn open(probe: &FileProbe, ctx: &RenderContext) -> Result<PluginView> {
    render_with_session(probe, &FontSession::default(), crate::locale_of(ctx))
}

pub fn dispatch(
    probe: &FileProbe,
    session_state: Option<&str>,
    event_id: &str,
    payload: Option<&str>,
    ctx: &RenderContext,
) -> Result<BuiltinDispatchOutcome> {
    let mut session: FontSession = session_state
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or_default();
    match event_id {
        "sample" => session.sample_text = payload.unwrap_or_default().to_string(),
        "tab" => {
            session.tab = if payload == Some("glyphs") {
                "glyphs".to_string()
            } else {
                "waterfall".to_string()
            };
        }
        "face" => {
            if let Some(idx) = payload.and_then(|s| s.parse::<u32>().ok()) {
                session.face_index = idx;
                session.glyph_page = 0;
            }
        }
        "glyph_page" => {
            if let Some(p) = payload.and_then(|s| s.parse::<usize>().ok()) {
                session.glyph_page = p;
            }
        }
        other => bail!("unknown builtin.font event `{other}`"),
    }
    let view = render_with_session(probe, &session, crate::locale_of(ctx))?;
    Ok(BuiltinDispatchOutcome::View(Box::new(view)))
}

fn render_with_session(
    probe: &FileProbe,
    session: &FontSession,
    locale: glimpse_core::Locale,
) -> Result<PluginView> {
    let (raw_data, truncated) = read_bounded(&probe.path, MAX_FONT_BYTES)?;
    if truncated {
        bail!(
            "font file exceeds {} preview limit",
            format_bytes(MAX_FONT_BYTES as u64)
        );
    }

    let (sfnt_data, format_label) = unpack_woff1_if_needed(&raw_data, probe.extension.as_deref())?;
    let face_count = fonts_in_collection(&sfnt_data).unwrap_or(1).max(1);
    let active_face = session.face_index.min(face_count - 1);
    let face = Face::parse(&sfnt_data, active_face)
        .map_err(|err| anyhow::anyhow!("failed to parse font face #{active_face}: {err}"))?;

    let family = find_name(&face, name_id::TYPOGRAPHIC_FAMILY)
        .or_else(|| find_name(&face, name_id::FAMILY))
        .unwrap_or_else(|| probe.file_name.clone());
    let subfamily = find_name(&face, name_id::TYPOGRAPHIC_SUBFAMILY)
        .or_else(|| find_name(&face, name_id::SUBFAMILY))
        .unwrap_or_else(|| "Regular".to_string());
    let full_name =
        find_name(&face, name_id::FULL_NAME).unwrap_or_else(|| format!("{family} {subfamily}"));
    let version = find_name(&face, name_id::VERSION);
    let designer = find_name(&face, name_id::DESIGNER);
    let copyright = find_name(&face, name_id::COPYRIGHT_NOTICE);

    let glyph_count = face.number_of_glyphs();
    let units_per_em = face.units_per_em();
    let weight = face.weight().to_number();
    let is_italic = face.is_italic() || face.is_oblique();
    let is_monospace = face.is_monospaced();
    let has_cjk = face.glyph_index('中').is_some() || face.glyph_index('永').is_some();

    let embedded_family = (sfnt_data.len() <= MAX_EMBED_FONT_BYTES).then(|| family.clone());
    let sample = if session.sample_text.trim().is_empty() {
        if has_cjk { SAMPLE_CJK } else { SAMPLE_LATIN }.to_string()
    } else {
        session.sample_text.clone()
    };

    let waterfall_body = build_waterfall(
        &full_name,
        &subfamily,
        weight,
        glyph_count,
        is_monospace,
        is_italic,
        embedded_family.as_deref(),
        &sample,
        &session.sample_text,
        locale,
    );

    let codepoints = collect_unicode_codepoints(&face);
    let total_pages = codepoints.len().div_ceil(GLYPHS_PER_PAGE).max(1);
    let active_page = session.glyph_page.min(total_pages - 1);
    let glyph_body = build_glyph_map(&codepoints, active_page, embedded_family.as_deref());

    let active_tab = if session.tab == "glyphs" {
        "glyphs"
    } else {
        "waterfall"
    };

    let glyph_map_lbl = locale.tr("字符集", "字元集", "グリフ一覧", "Glyph Map");
    let body = UiNode::Tabs {
        id: "font-tabs".to_string(),
        active: active_tab.to_string(),
        tabs: vec![
            TabItem {
                id: "waterfall".to_string(),
                label: locale.tr("样张", "樣張", "見本", "Specimen").to_string(),
                icon: Some(IconToken::Type),
                on_select: Some(EventTarget::plugin_with("tab", "waterfall")),
                body: waterfall_body,
            },
            TabItem {
                id: "glyphs".to_string(),
                label: format!("{glyph_map_lbl} ({})", codepoints.len()),
                icon: Some(IconToken::LayoutGrid),
                on_select: Some(EventTarget::plugin_with("tab", "glyphs")),
                body: glyph_body,
            },
        ],
    };

    let glyphs_unit = locale.tr("个字形", "個字形", "グリフ", "glyphs");
    let weight_lbl = locale.tr("字重", "字重", "ウェイト", "Weight");
    let mut view = PluginView::new(PLUGIN_ID, full_name, body);
    view.title_icon = Some(IconToken::Type);
    view.subtitle = Some(format!(
        "{subfamily} · {glyph_count} {glyphs_unit} · {}",
        format_bytes(probe.file_size)
    ));
    view.session_state = serde_json::to_string(&FontSession {
        sample_text: session.sample_text.clone(),
        tab: active_tab.to_string(),
        face_index: active_face,
        glyph_page: active_page,
    })
    .ok();

    if let Some(fam) = embedded_family {
        let blob_id = "font-sfnt".to_string();
        view.blobs.insert(blob_id.clone(), sfnt_data);
        view.font_assets.push(FontAsset {
            family: fam,
            blob_id,
        });
    }

    if face_count > 1 {
        let prev = active_face.saturating_sub(1);
        let next = (active_face + 1).min(face_count - 1);
        view.header_items.push(HeaderItem::Stepper {
            id: "font-face".to_string(),
            label: format!(
                "{} {} / {face_count}",
                locale.tr("子字体", "子字體", "フェイス", "Face"),
                active_face + 1
            ),
            tooltip: Some(
                locale
                    .tr(
                        "切换字体集内的子字体",
                        "切換字體集內的子字體",
                        "フォントコレクション内のフェイスを切替",
                        "Switch face inside font collection",
                    )
                    .to_string(),
            ),
            dec_icon: IconToken::ChevronLeft,
            inc_icon: IconToken::ChevronRight,
            on_dec: EventTarget::plugin_with("face", prev.to_string()),
            on_reset: None,
            on_inc: EventTarget::plugin_with("face", next.to_string()),
        });
    }

    if active_tab == "glyphs" && total_pages > 1 {
        let prev = active_page.saturating_sub(1);
        let next = (active_page + 1).min(total_pages - 1);
        view.header_items.push(HeaderItem::Stepper {
            id: "font-glyph-page".to_string(),
            label: format!("{} / {total_pages}", active_page + 1),
            tooltip: Some(
                locale
                    .tr(
                        "字符集分页（每页 128 个字形）",
                        "字元集分頁（每頁 128 個字形）",
                        "グリフ一覧ページ（128 グリフ/ページ）",
                        "Glyph Map page (128 glyphs/page)",
                    )
                    .to_string(),
            ),
            dec_icon: IconToken::ChevronLeft,
            inc_icon: IconToken::ChevronRight,
            on_dec: EventTarget::plugin_with("glyph_page", prev.to_string()),
            on_reset: None,
            on_inc: EventTarget::plugin_with("glyph_page", next.to_string()),
        });
    }

    view.status_items.push(StatusItem::left(
        "font-fmt",
        format!("{format_label} · {weight_lbl} {weight}"),
    ));
    view.status_items.push(StatusItem::right(
        "font-glyphs",
        format!("{glyph_count} {glyphs_unit}"),
    ));

    let yes_lbl = locale.tr("是", "是", "はい", "Yes");
    let no_lbl = locale.tr("否", "否", "いいえ", "No");
    let mut fields = vec![
        InspectorField::copyable("Family", family),
        InspectorField::kv("Subfamily", subfamily),
        InspectorField::kv("Format", format_label),
        InspectorField::kv("Glyphs", glyph_count.to_string()),
        InspectorField::kv("Weight", weight.to_string()),
        InspectorField::kv(
            locale.tr("单位 / Em", "單位 / Em", "Units / Em", "Units / Em"),
            units_per_em.to_string(),
        ),
        InspectorField::kv(
            locale.tr("等宽", "等寬", "等幅", "Monospace"),
            if is_monospace { yes_lbl } else { no_lbl },
        ),
        InspectorField::kv(
            locale.tr("斜体", "斜體", "イタリック", "Italic"),
            if is_italic { yes_lbl } else { no_lbl },
        ),
    ];
    if let Some(v) = version {
        fields.push(InspectorField::kv(
            locale.tr("版本", "版本", "バージョン", "Version"),
            v,
        ));
    }
    if let Some(d) = designer {
        fields.push(InspectorField::kv(
            locale.tr("设计师", "設計師", "デザイナー", "Designer"),
            d,
        ));
    }
    if let Some(c) = copyright {
        fields.push(InspectorField::kv(
            locale.tr("版权", "版權", "著作権", "Copyright"),
            c,
        ));
    }
    view.inspector_sections.push(InspectorSection {
        id: "font-info".to_string(),
        title: locale.tr("字体", "字體", "フォント", "Font").to_string(),
        priority: 20,
        fields,
    });

    Ok(view)
}

#[allow(clippy::too_many_arguments)]
fn build_waterfall(
    full_name: &str,
    subfamily: &str,
    weight: u16,
    glyph_count: u16,
    is_monospace: bool,
    is_italic: bool,
    family: Option<&str>,
    sample: &str,
    input_val: &str,
    locale: glimpse_core::Locale,
) -> UiNode {
    let fam = family.map(str::to_string);
    let mut badges = vec![
        UiNode::Badge {
            text: subfamily.to_string(),
            tone: UiTone::Accent,
        },
        UiNode::Badge {
            text: format!(
                "{} {weight}",
                locale.tr("字重", "字重", "ウェイト", "Weight")
            ),
            tone: UiTone::Muted,
        },
        UiNode::Badge {
            text: format!(
                "{glyph_count} {}",
                locale.tr("个字形", "個字形", "グリフ", "glyphs")
            ),
            tone: UiTone::Muted,
        },
    ];
    if is_monospace {
        badges.push(UiNode::Badge {
            text: locale.tr("等宽", "等寬", "等幅", "Monospace").to_string(),
            tone: UiTone::Accent,
        });
    }
    if is_italic {
        badges.push(UiNode::Badge {
            text: locale
                .tr("斜体", "斜體", "イタリック", "Italic")
                .to_string(),
            tone: UiTone::Default,
        });
    }

    let sizes = [
        (
            locale.tr("展示", "展示", "ディスプレイ", "Display"),
            TextSize::H1,
        ),
        (locale.tr("标题", "標題", "見出し", "Heading"), TextSize::Xl),
        (
            locale.tr("副标题", "副標題", "小見出し", "Subhead"),
            TextSize::Lg,
        ),
        (locale.tr("正文", "內文", "本文", "Body"), TextSize::Md),
        (
            locale.tr("紧凑", "緊湊", "コンパクト", "Compact"),
            TextSize::Sm,
        ),
        (
            locale.tr("说明", "說明", "キャプション", "Caption"),
            TextSize::Xs,
        ),
    ];

    let mut children = vec![
        UiNode::Text {
            text: full_name.to_string(),
            size: TextSize::Xl,
            weight: TextWeight::Semibold,
            tone: UiTone::Default,
            monospace: false,
            font_family: fam.clone(),
            selectable: true,
            truncate: false,
        },
        UiNode::Stack {
            direction: Direction::Row,
            gap: 6.0,
            padding: 0.0,
            align: Align::Center,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: badges,
        },
        UiNode::Input {
            id: "font-sample-input".to_string(),
            value: input_val.to_string(),
            placeholder: locale
                .tr(
                    "输入自定义测试文本…",
                    "輸入自訂測試文字…",
                    "カスタムサンプルテキストを入力…",
                    "Type custom specimen text…",
                )
                .to_string(),
            on_change: Some(EventTarget::plugin("sample")),
            on_submit: None,
        },
        UiNode::Divider,
        UiNode::Text {
            text: "Aa Bb Cc Dd Ee Ff Gg Hh Ii Jj Kk Ll Mm Nn Oo Pp Qq Rr Ss Tt Uu Vv Ww Xx Yy Zz\n0123456789 !@#$%^&*()_+-=[]{}|;':\",./<>?"
                .to_string(),
            size: TextSize::Lg,
            weight: TextWeight::Normal,
            tone: UiTone::Default,
            monospace: false,
            font_family: fam.clone(),
            selectable: true,
            truncate: false,
        },
        UiNode::Divider,
    ];

    for (label, sz) in sizes {
        children.push(UiNode::Stack {
            direction: Direction::Column,
            gap: 2.0,
            padding: 4.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: vec![
                UiNode::Text {
                    text: label.to_string(),
                    size: TextSize::Xs,
                    weight: TextWeight::Medium,
                    tone: UiTone::Muted,
                    monospace: true,
                    font_family: None,
                    selectable: false,
                    truncate: true,
                },
                UiNode::Text {
                    text: sample.to_string(),
                    size: sz,
                    weight: TextWeight::Normal,
                    tone: UiTone::Default,
                    monospace: false,
                    font_family: fam.clone(),
                    selectable: true,
                    truncate: false,
                },
            ],
        });
    }

    UiNode::Scroll {
        id: "font-waterfall-scroll".to_string(),
        horizontal: false,
        child: Box::new(UiNode::Stack {
            direction: Direction::Column,
            gap: 12.0,
            padding: 20.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: Some(860.0),
            children,
        }),
    }
}

fn build_glyph_map(codepoints: &[char], page: usize, family: Option<&str>) -> UiNode {
    let start = page * GLYPHS_PER_PAGE;
    let slice = codepoints
        .get(start..(start + GLYPHS_PER_PAGE).min(codepoints.len()))
        .unwrap_or(&[]);
    let fam = family.map(str::to_string);

    let mut rows = Vec::new();
    for chunk in slice.chunks(GLYPH_COLS) {
        let cells = chunk
            .iter()
            .map(|&ch| UiNode::Stack {
                direction: Direction::Column,
                gap: 4.0,
                padding: 8.0,
                align: Align::Center,
                justify: Justify::Center,
                surface: SurfaceStyle::Card,
                border: true,
                rounded: true,
                fill: true,
                max_width: None,
                children: vec![
                    UiNode::Text {
                        text: ch.to_string(),
                        size: TextSize::Xl,
                        weight: TextWeight::Normal,
                        tone: UiTone::Default,
                        monospace: false,
                        font_family: fam.clone(),
                        selectable: true,
                        truncate: false,
                    },
                    UiNode::Text {
                        text: format!("U+{:04X}", ch as u32),
                        size: TextSize::Xs,
                        weight: TextWeight::Normal,
                        tone: UiTone::Muted,
                        monospace: true,
                        font_family: None,
                        selectable: false,
                        truncate: true,
                    },
                ],
            })
            .collect();
        rows.push(UiNode::Stack {
            direction: Direction::Row,
            gap: 6.0,
            padding: 0.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: cells,
        });
    }

    UiNode::Scroll {
        id: "font-glyphs-scroll".to_string(),
        horizontal: false,
        child: Box::new(UiNode::Stack {
            direction: Direction::Column,
            gap: 6.0,
            padding: 16.0,
            align: Align::Stretch,
            justify: Justify::Start,
            surface: SurfaceStyle::None,
            border: false,
            rounded: false,
            fill: false,
            max_width: None,
            children: rows,
        }),
    }
}

fn find_name(face: &Face<'_>, id: u16) -> Option<String> {
    face.names()
        .into_iter()
        .find(|n| n.name_id == id && n.is_unicode())
        .and_then(|n| n.to_string())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn collect_unicode_codepoints(face: &Face<'_>) -> Vec<char> {
    let mut out = Vec::new();
    if let Some(cmap) = face.tables().cmap {
        for subtable in cmap.subtables {
            if !subtable.is_unicode() {
                continue;
            }
            subtable.codepoints(|cp| {
                if let Some(ch) = char::from_u32(cp)
                    && !ch.is_control()
                    && out.len() < 8192
                {
                    out.push(ch);
                }
            });
            if !out.is_empty() {
                break;
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Unpacks WOFF 1.0 (`wOFF` magic) into standard SFNT bytes using `flate2` (zero extra deps),
/// or passes through raw `.ttf`/`.otf`/`.ttc`/`.otc` bytes unchanged.
fn unpack_woff1_if_needed(raw: &[u8], ext: Option<&str>) -> Result<(Vec<u8>, &'static str)> {
    if raw.len() >= 44 && &raw[..4] == b"wOFF" {
        let flavor = &raw[4..8];
        let num_tables = u16::from_be_bytes([raw[12], raw[13]]) as usize;
        if num_tables == 0 || 44 + num_tables * 20 > raw.len() {
            bail!("invalid WOFF1 table directory");
        }
        let mut tables: Vec<([u8; 4], u32, Vec<u8>)> = Vec::with_capacity(num_tables);
        for i in 0..num_tables {
            let off = 44 + i * 20;
            let tag = [raw[off], raw[off + 1], raw[off + 2], raw[off + 3]];
            let offset =
                u32::from_be_bytes([raw[off + 4], raw[off + 5], raw[off + 6], raw[off + 7]])
                    as usize;
            let comp_len =
                u32::from_be_bytes([raw[off + 8], raw[off + 9], raw[off + 10], raw[off + 11]])
                    as usize;
            let orig_len =
                u32::from_be_bytes([raw[off + 12], raw[off + 13], raw[off + 14], raw[off + 15]])
                    as usize;
            let checksum =
                u32::from_be_bytes([raw[off + 16], raw[off + 17], raw[off + 18], raw[off + 19]]);
            if orig_len > MAX_WOFF_TABLE_BYTES || offset.saturating_add(comp_len) > raw.len() {
                bail!("corrupt or oversized WOFF1 table");
            }
            let src = &raw[offset..offset + comp_len];
            let data = if comp_len < orig_len {
                let mut dec = flate2::read::ZlibDecoder::new(src);
                let mut buf = Vec::with_capacity(orig_len.min(1024 * 1024));
                dec.by_ref()
                    .take((MAX_WOFF_TABLE_BYTES + 1) as u64)
                    .read_to_end(&mut buf)
                    .context("failed to inflate WOFF1 table")?;
                if buf.len() != orig_len {
                    bail!("WOFF1 inflated length mismatch");
                }
                buf
            } else {
                src.to_vec()
            };
            tables.push((tag, checksum, data));
        }

        let search_range = (num_tables.next_power_of_two() / 2).max(1) * 16;
        let entry_selector = (search_range / 16).trailing_zeros() as u16;
        let range_shift = (num_tables * 16).saturating_sub(search_range) as u16;

        let mut sfnt = Vec::new();
        sfnt.extend_from_slice(flavor);
        sfnt.extend_from_slice(&(num_tables as u16).to_be_bytes());
        sfnt.extend_from_slice(&(search_range as u16).to_be_bytes());
        sfnt.extend_from_slice(&entry_selector.to_be_bytes());
        sfnt.extend_from_slice(&range_shift.to_be_bytes());

        let mut data_offset = 12 + num_tables * 16;
        for (tag, checksum, data) in &tables {
            sfnt.extend_from_slice(tag);
            sfnt.extend_from_slice(&checksum.to_be_bytes());
            sfnt.extend_from_slice(&(data_offset as u32).to_be_bytes());
            sfnt.extend_from_slice(&(data.len() as u32).to_be_bytes());
            data_offset += (data.len() + 3) & !3;
        }
        for (_, _, data) in &tables {
            sfnt.extend_from_slice(data);
            while !sfnt.len().is_multiple_of(4) {
                sfnt.push(0);
            }
        }
        return Ok((sfnt, "WOFF 1.0"));
    }

    let label = match ext.unwrap_or("").to_ascii_lowercase().as_str() {
        "otf" => "OpenType (OTF)",
        "ttc" => "TrueType Collection (TTC)",
        "otc" => "OpenType Collection (OTC)",
        _ => "TrueType (TTF)",
    };
    Ok((raw.to_vec(), label))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_containers_do_not_clamp_child_stack_height() {
        let waterfall = build_waterfall(
            "Inter Regular",
            "Regular",
            400,
            512,
            false,
            false,
            Some("Inter"),
            SAMPLE_LATIN,
            "",
            glimpse_core::Locale::ZhCn,
        );
        assert!(matches!(
            waterfall,
            UiNode::Scroll {
                horizontal: false,
                child,
                ..
            } if matches!(*child, UiNode::Stack { fill: false, .. })
        ));

        let codepoints: Vec<char> = ('A'..='Z').collect();
        let glyphs = build_glyph_map(&codepoints, 0, Some("Inter"));
        assert!(matches!(
            glyphs,
            UiNode::Scroll {
                horizontal: false,
                child,
                ..
            } if matches!(*child, UiNode::Stack { fill: false, .. })
        ));
    }
}
