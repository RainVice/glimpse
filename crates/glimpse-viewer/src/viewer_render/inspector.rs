use glimpse_core::{InspectorField, InspectorSection};
use gpui_kit::{
    base::{Disableable as _, Scrollbar},
    component::{
        ActiveTheme, Icon, IconName,
        button::{Button, ButtonVariant, ButtonVariants},
    },
    *,
};

use crate::{
    islands::island_panel_header,
    state::GlimpseViewer,
    ui_runtime::map_tone,
    viewer_ops::{build_host_basic_fields, open_url_or_path},
};

impl GlimpseViewer {
    /// Standardized Right Inspector Sidebar (`I` key): fixed Host Basic Info + sorted plugin sections.
    /// Every field, badge, section, and the entire panel can be copied in one click.
    pub(super) fn render_inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border.opacity(0.45);
        let hover_bg = cx.theme().secondary.opacity(0.6);
        let link_fg = Hsla::from(rgb(if self.dark_mode { 0x60A5FA } else { 0x2563EB }));

        let mut sections: Vec<InspectorSection> = Vec::new();

        // 1. Fixed Host Basic Info Section (cached once per file load — zero per-frame disk IO)
        let basic_fields = if self.active_view().is_some()
            && !self.active_surface().host_basic_fields.is_empty()
        {
            Some(self.active_surface().host_basic_fields.clone())
        } else {
            self.active_display_path()
                .map(|p| build_host_basic_fields(&p))
        };
        if let Some(fields) = basic_fields {
            sections.push(InspectorSection {
                id: "host.basic".into(),
                title: s.inspector_title.into(),
                priority: 0,
                fields,
            });
        }

        // 2. Aggregated plugin + `inspector.extract` sections
        if let Some(view) = self.active_view() {
            sections.extend(view.inspector_sections.iter().cloned());
        }
        sections.sort_by_key(|sec| sec.priority);

        let format_section_text = |sec: &InspectorSection| -> String {
            let mut lines = Vec::new();
            for field in &sec.fields {
                match field {
                    InspectorField::KeyValue { label, value }
                    | InspectorField::Copyable { label, value } => {
                        let k = s.translate_property_label(label);
                        lines.push(format!("{k}: {value}"));
                    }
                    InspectorField::BadgeList { label, badges } => {
                        let k = s.translate_property_label(label);
                        let joined = badges
                            .iter()
                            .map(|(t, _)| t.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        lines.push(format!("{k}: {joined}"));
                    }
                    InspectorField::Link { label, text, url } => {
                        let k = s.translate_property_label(label);
                        if text == url {
                            lines.push(format!("{k}: {url}"));
                        } else {
                            lines.push(format!("{k}: {text} ({url})"));
                        }
                    }
                }
            }
            lines.join("\n")
        };

        let all_copy_text: String = sections
            .iter()
            .filter(|sec| !sec.fields.is_empty())
            .map(|sec| format!("[{}]\n{}", sec.title, format_section_text(sec)))
            .collect::<Vec<_>>()
            .join("\n\n");

        let panel_header = island_panel_header(cx)
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(muted)
                    .child(s.inspector_title),
            )
            .child(
                Button::new("insp-copy-all")
                    .with_variant(ButtonVariant::Ghost)
                    .compact()
                    .icon(IconName::Copy)
                    .label(s.inspector_copy_all)
                    .disabled(all_copy_text.is_empty())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !all_copy_text.is_empty() {
                            cx.write_to_clipboard(ClipboardItem::new_string(all_copy_text.clone()));
                            let st = this.locale.strings();
                            this.status_notice = Some(format!(
                                "{} {}",
                                st.toast_copied_prefix, st.inspector_copy_all
                            ));
                            cx.notify();
                        }
                    })),
            );

        let mut content = div().flex().flex_col().gap_3().p_3().w_full();

        for (s_idx, sec) in sections.into_iter().enumerate() {
            if sec.fields.is_empty() {
                continue;
            }
            let sec_copy_text = format_section_text(&sec);
            let sec_title_for_toast = sec.title.clone();
            let sec_grp = SharedString::from(format!("insp-sec-grp-{s_idx}"));
            let mut sec_box = div().flex().flex_col().gap_1().child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .px(px(6.0))
                    .mb(px(2.0))
                    .group(sec_grp.clone())
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(muted)
                            .child(sec.title),
                    )
                    .child(
                        div()
                            .opacity(0.0)
                            .group_hover(sec_grp, |st| st.opacity(0.65))
                            .child(
                                Button::new(ElementId::Name(
                                    format!("insp-copy-sec-{}-{s_idx}", sec.id).into(),
                                ))
                                .with_variant(ButtonVariant::Ghost)
                                .compact()
                                .icon(IconName::Copy)
                                .tooltip(s.inspector_copy_section)
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            sec_copy_text.clone(),
                                        ));
                                        let st = this.locale.strings();
                                        this.status_notice = Some(format!(
                                            "{} {sec_title_for_toast}",
                                            st.toast_copied_prefix
                                        ));
                                        cx.notify();
                                    },
                                )),
                            ),
                    ),
            );

            for (f_idx, field) in sec.fields.into_iter().enumerate() {
                let is_mono = matches!(&field, InspectorField::Copyable { .. });
                match field {
                    InspectorField::KeyValue { label, value }
                    | InspectorField::Copyable { label, value } => {
                        let tr_label = s.translate_property_label(&label).to_string();
                        let toast_label = tr_label.clone();
                        let val_copy = value.clone();
                        let row_grp = SharedString::from(format!("insp-kv-grp-{s_idx}-{f_idx}"));
                        let mut val_el = div().text_xs().text_color(fg).child(value);
                        if is_mono {
                            val_el = val_el.font_family(cx.theme().mono_font_family.clone());
                        }
                        sec_box = sec_box.child(
                            div()
                                .id(ElementId::Name(
                                    format!("insp-kv-{}-{s_idx}-{f_idx}", sec.id).into(),
                                ))
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .px(px(6.0))
                                .py(px(4.0))
                                .rounded_md()
                                .cursor_pointer()
                                .group(row_grp.clone())
                                .hover(move |st| st.bg(hover_bg))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        val_copy.clone(),
                                    ));
                                    this.status_notice = Some(format!(
                                        "{} {toast_label}",
                                        this.locale.strings().toast_copied_prefix
                                    ));
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(div().text_xs().text_color(muted).child(tr_label))
                                        .child(
                                            div()
                                                .opacity(0.0)
                                                .group_hover(row_grp, |st| st.opacity(0.55))
                                                .child(
                                                    Icon::new(IconName::Copy)
                                                        .size(px(10.0))
                                                        .text_color(muted),
                                                ),
                                        ),
                                )
                                .child(val_el),
                        );
                    }
                    InspectorField::BadgeList { label, badges } => {
                        let tr_label = s.translate_property_label(&label).to_string();
                        let toast_label = tr_label.clone();
                        let all_badges_text = badges
                            .iter()
                            .map(|(t, _)| t.as_str())
                            .collect::<Vec<_>>()
                            .join(", ");
                        let row_grp = SharedString::from(format!("insp-bg-grp-{s_idx}-{f_idx}"));
                        let mut badge_row = div().flex().flex_row().flex_wrap().gap_1();
                        for (b_idx, (txt, tone)) in badges.into_iter().enumerate() {
                            let col = map_tone(tone, cx);
                            let copy_txt = txt.clone();
                            badge_row = badge_row.child(
                                div()
                                    .id(ElementId::Name(
                                        format!("insp-badge-{}-{s_idx}-{f_idx}-{b_idx}", sec.id)
                                            .into(),
                                    ))
                                    .px_2()
                                    .py(px(1.0))
                                    .rounded_full()
                                    .bg(col.opacity(0.14))
                                    .text_xs()
                                    .text_color(col)
                                    .cursor_pointer()
                                    .hover(move |st| st.bg(col.opacity(0.24)))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_txt.clone(),
                                        ));
                                        this.status_notice = Some(format!(
                                            "{} {copy_txt}",
                                            this.locale.strings().toast_copied_prefix
                                        ));
                                        cx.notify();
                                    }))
                                    .child(txt),
                            );
                        }
                        sec_box = sec_box.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .px(px(6.0))
                                .py(px(4.0))
                                .child(
                                    div()
                                        .id(ElementId::Name(
                                            format!("insp-badges-hdr-{}-{s_idx}-{f_idx}", sec.id)
                                                .into(),
                                        ))
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .rounded_sm()
                                        .cursor_pointer()
                                        .group(row_grp.clone())
                                        .hover(move |st| st.bg(hover_bg))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                all_badges_text.clone(),
                                            ));
                                            this.status_notice = Some(format!(
                                                "{} {toast_label}",
                                                this.locale.strings().toast_copied_prefix
                                            ));
                                            cx.notify();
                                        }))
                                        .child(div().text_xs().text_color(muted).child(tr_label))
                                        .child(
                                            div()
                                                .opacity(0.0)
                                                .group_hover(row_grp, |st| st.opacity(0.5))
                                                .child(
                                                    Icon::new(IconName::Copy)
                                                        .size(px(10.0))
                                                        .text_color(muted),
                                                ),
                                        ),
                                )
                                .child(badge_row),
                        );
                    }
                    InspectorField::Link { label, text, url } => {
                        let tr_label = s.translate_property_label(&label).to_string();
                        let toast_label = tr_label.clone();
                        let url_copy = url.clone();
                        let row_grp = SharedString::from(format!("insp-ln-grp-{s_idx}-{f_idx}"));
                        sec_box = sec_box.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .px(px(6.0))
                                .py(px(4.0))
                                .rounded_md()
                                .group(row_grp.clone())
                                .child(
                                    div()
                                        .flex()
                                        .flex_row()
                                        .items_center()
                                        .justify_between()
                                        .child(div().text_xs().text_color(muted).child(tr_label))
                                        .child(
                                            div()
                                                .opacity(0.0)
                                                .group_hover(row_grp, |st| st.opacity(0.65))
                                                .child(
                                                    Button::new(ElementId::Name(
                                                        format!(
                                                            "insp-link-copy-{}-{s_idx}-{f_idx}",
                                                            sec.id
                                                        )
                                                        .into(),
                                                    ))
                                                    .with_variant(ButtonVariant::Ghost)
                                                    .compact()
                                                    .icon(IconName::Copy)
                                                    .tooltip(s.inspector_copy_url)
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                url_copy.clone(),
                                                            ),
                                                        );
                                                        this.status_notice = Some(format!(
                                                            "{} {toast_label}",
                                                            this.locale
                                                                .strings()
                                                                .toast_copied_prefix
                                                        ));
                                                        cx.notify();
                                                    })),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .id(ElementId::Name(
                                            format!("insp-link-{}-{s_idx}-{f_idx}", sec.id).into(),
                                        ))
                                        .text_xs()
                                        .text_color(link_fg)
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |_, _, _, _| {
                                            open_url_or_path(&url);
                                        }))
                                        .child(text),
                                ),
                        );
                    }
                }
            }

            content = content
                .child(sec_box)
                .child(div().w_full().h(px(1.0)).bg(border));
        }

        div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_h(px(0.0))
            .overflow_hidden()
            .child(panel_header)
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .size_full()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .id("inspector-scroll")
                            .flex_1()
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.inspector_scroll_handle)
                            .child(content),
                    )
                    .child(Scrollbar::vertical(&self.inspector_scroll_handle)),
            )
            .into_any_element()
    }

}
