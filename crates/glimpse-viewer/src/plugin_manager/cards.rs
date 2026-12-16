use glimpse_core::{AppConfig, Locale, PluginManagerTab, UiDensity, format_bytes};
use glimpse_ipc::{DaemonCommand, send_message, viewer_endpoint};
use glimpse_platform::{PlatformBridge, native_platform};
use glimpse_ui::{IconName as LucideIcon, prelude::FluentBuilder as _, *};

use crate::{
    settings_view::{SettingsCallbacks, broadcast_reload_config, render_settings_panel},
    ui_runtime::active_accent_colors,
    viewer_lifecycle::resolve_theme_mode,
};

use super::{BatchKind, CategoryFilter, DisplayPluginRow, MutationKind, PluginManagerWindow};

struct BannerSpec {
    id: &'static str,
    icon: LucideIcon,
    tint_fg: Hsla,
    tint_bg: Hsla,
    title: &'static str,
    desc: &'static str,
}

impl PluginManagerWindow {
    pub(super) fn render_sidebar(
        &self,
        rows: &[DisplayPluginRow],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = self.locale.strings();
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border.opacity(0.35);
        let hover_bg = cx.theme().secondary.opacity(0.55);
        let (_, accent_fg, accent_bg) = active_accent_colors(cx);
        let warn_bg = Hsla::from(rgb(0xEF4444)).opacity(if self.dark_mode { 0.28 } else { 0.14 });
        let warn_fg = Hsla::from(rgb(if self.dark_mode { 0xFCA5A5 } else { 0xDC2626 }));

        let installed_count = rows
            .iter()
            .filter(|r| r.installed_version.is_some())
            .count();
        let update_count = rows.iter().filter(|r| r.has_update).count();
        let market_count = self.catalog.as_ref().map(|c| c.plugins.len()).unwrap_or(0);

        let nav_item = |id: &'static str,
                        tab: PluginManagerTab,
                        icon: LucideIcon,
                        label: &'static str,
                        count: usize,
                        highlight_badge: bool,
                        cx: &mut Context<Self>| {
            let active = self.active_tab == tab;
            let badge_bg = if highlight_badge && count > 0 {
                warn_bg
            } else if active {
                accent_bg
            } else {
                cx.theme().secondary.opacity(0.55)
            };
            let badge_fg = if highlight_badge && count > 0 {
                warn_fg
            } else if active {
                accent_fg
            } else {
                muted
            };
            div()
                .id(ElementId::Name(id.into()))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .w_full()
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(8.0))
                .cursor_pointer()
                .when(active, |d| d.bg(accent_bg))
                .when(!active, |d| d.hover(move |st| st.bg(hover_bg)))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.active_tab = tab;
                    if tab == PluginManagerTab::Settings {
                        this.settings.refresh_from_disk();
                    } else {
                        this.settings.recording_slot = None;
                        this.settings.validation_error = None;
                    }
                    this.list_scroll_handle.set_offset(point(px(0.0), px(0.0)));
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(Icon::new(icon).size(px(14.0)).text_color(if active {
                            accent_fg
                        } else {
                            muted
                        }))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::MEDIUM
                                })
                                .text_color(if active { accent_fg } else { fg })
                                .child(label),
                        ),
                )
                .when(count > 0 || highlight_badge, |d| {
                    d.child(
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded_full()
                            .bg(badge_bg)
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(badge_fg)
                            .child(count.to_string()),
                    )
                })
        };

        let mut nav_group = div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .p_2()
            .child(nav_item(
                "pm-nav-installed",
                PluginManagerTab::Installed,
                LucideIcon::Check,
                s.pm_tab_installed,
                installed_count,
                false,
                cx,
            ))
            .child(nav_item(
                "pm-nav-updates",
                PluginManagerTab::Updates,
                LucideIcon::Download,
                s.pm_tab_updates,
                update_count,
                true,
                cx,
            ))
            .child(nav_item(
                "pm-nav-market",
                PluginManagerTab::Marketplace,
                LucideIcon::Globe,
                s.pm_tab_marketplace,
                market_count,
                false,
                cx,
            ))
            .child(div().w_full().h(px(1.0)).my_1().bg(border))
            .child(nav_item(
                "pm-nav-settings",
                PluginManagerTab::Settings,
                LucideIcon::Settings,
                s.pm_tab_settings,
                0,
                false,
                cx,
            ));

        if !matches!(
            self.active_tab,
            PluginManagerTab::Updates | PluginManagerTab::Settings
        ) {
            nav_group = nav_group.child(div().w_full().h(px(1.0)).my_2().bg(border));
            for cat in CategoryFilter::ALL {
                let active = self.category == cat;
                nav_group = nav_group.child(
                    div()
                        .id(ElementId::Name(format!("pm-cat-{cat:?}").into()))
                        .flex()
                        .flex_row()
                        .items_center()
                        .w_full()
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(7.0))
                        .cursor_pointer()
                        .text_xs()
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .text_color(if active { accent_fg } else { muted })
                        .when(active, |d| d.bg(accent_bg))
                        .when(!active, |d| d.hover(move |st| st.bg(hover_bg)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.category = cat;
                            this.list_scroll_handle.set_offset(point(px(0.0), px(0.0)));
                            cx.notify();
                        }))
                        .child(cat.label(s)),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .justify_between()
            .overflow_hidden()
            .child(nav_group)
            .child(
                div()
                    .p_3()
                    .border_t_1()
                    .border_color(border)
                    .text_size(px(11.0))
                    .text_color(muted)
                    .child(s.pm_local_install_hint),
            )
            .into_any_element()
    }

    fn render_banner_card(
        spec: BannerSpec,
        action: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        div()
            .id(spec.id)
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .w_full()
            .px_3()
            .py_3()
            .rounded(px(10.0))
            .bg(spec.tint_bg)
            .border_1()
            .border_color(spec.tint_fg.opacity(0.30))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_start()
                    .gap_3()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        div()
                            .w(px(34.0))
                            .h(px(34.0))
                            .rounded(px(9.0))
                            .bg(spec.tint_fg.opacity(0.16))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .child(Icon::new(spec.icon).size(px(16.0)).text_color(spec.tint_fg)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(fg)
                                    .child(spec.title),
                            )
                            .child(div().text_xs().text_color(muted).child(spec.desc)),
                    ),
            )
            .child(action)
            .into_any_element()
    }

    fn render_core_pack_banner(
        &self,
        all_rows: &[DisplayPluginRow],
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let missing_core: Vec<&DisplayPluginRow> = all_rows
            .iter()
            .filter(|r| r.bundled && r.installed_version.is_none() && r.download_asset.is_some())
            .collect();
        let active_core_batch = self
            .batch_progress
            .as_ref()
            .filter(|b| b.kind == BatchKind::CorePack);
        if missing_core.is_empty() && active_core_batch.is_none() {
            return None;
        }

        let s = self.locale.strings();
        let (_, accent_fg, accent_bg) = active_accent_colors(cx);
        let total_size: u64 = missing_core
            .iter()
            .filter_map(|r| r.download_asset.as_ref().map(|a| a.size))
            .sum();

        let btn_label = if let Some(bp) = active_core_batch {
            format!(
                "{} ({}/{}) · {}",
                s.pm_batch_progress,
                bp.done + 1,
                bp.total,
                bp.current_name
            )
        } else if total_size > 0 {
            format!(
                "{} ({} · {})",
                s.pm_btn_install_core,
                missing_core.len(),
                format_bytes(total_size)
            )
        } else {
            format!("{} ({})", s.pm_btn_install_core, missing_core.len())
        };

        let btn = Button::new("pm-btn-install-core-pack")
            .with_variant(ButtonVariant::Primary)
            .compact()
            .icon(LucideIcon::Download)
            .label(btn_label)
            .disabled(self.is_batch_running())
            .on_click(cx.listener(|this, _, _, cx| {
                this.install_core_pack(cx);
            }))
            .into_any_element();

        Some(Self::render_banner_card(
            BannerSpec {
                id: "pm-core-pack-banner",
                icon: LucideIcon::Sparkles,
                tint_fg: accent_fg,
                tint_bg: accent_bg,
                title: s.pm_core_pack_title,
                desc: s.pm_core_pack_desc,
            },
            btn,
            cx,
        ))
    }

    fn render_retired_builtin_banner(
        &self,
        all_rows: &[DisplayPluginRow],
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let retired_count = all_rows
            .iter()
            .filter(|r| r.retired_builtin && r.installed_version.is_some())
            .count();
        let active_clean_batch = self
            .batch_progress
            .as_ref()
            .filter(|b| b.kind == BatchKind::CleanRetired);
        if retired_count == 0 && active_clean_batch.is_none() {
            return None;
        }

        let warn_fg = Hsla::from(rgb(if self.dark_mode { 0xFBBF24 } else { 0xD97706 }));
        let warn_bg = Hsla::from(rgb(0xF59E0B)).opacity(if self.dark_mode { 0.14 } else { 0.10 });
        let title = self.locale.tr(
            "检测到已内置的旧版官方插件",
            "偵測到已內建的舊版官方外掛",
            "本体内蔵済みの旧公式プラグインがあります",
            "Retired built-in official plugins detected",
        );
        let desc = self.locale.tr(
            "这些日常格式已内置于 Glimpse 主程序，对应旧版外部插件已自动停用（不再干扰新版内置预览），可一键移除释放磁盘空间。",
            "這些日常格式已內建於 Glimpse 主程式，對應舊版外部外掛已自動停用（不再干擾新版內建預覽），可一鍵移除釋放磁碟空間。",
            "これらの基本形式は Glimpse 本体に内蔵され、旧プラグインは自動無効化されています。ワンクリックで削除して容量を解放できます。",
            "These everyday formats are now built into Glimpse core. The legacy external copies are disabled automatically and can be safely removed.",
        );
        let btn_label = if let Some(bp) = active_clean_batch {
            format!(
                "{} ({}/{}) · {}",
                self.locale.tr("正在移除", "正在移除", "削除中", "Removing"),
                bp.done + 1,
                bp.total,
                bp.current_name
            )
        } else {
            format!(
                "{} ({retired_count})",
                self.locale.tr(
                    "移除已内置旧插件",
                    "移除已內建舊外掛",
                    "旧プラグインを一括削除",
                    "Remove Retired Plugins",
                )
            )
        };

        let btn = Button::new("pm-btn-clean-retired")
            .with_variant(ButtonVariant::Secondary)
            .compact()
            .icon(LucideIcon::Trash)
            .label(btn_label)
            .disabled(self.is_batch_running())
            .on_click(cx.listener(|this, _, _, cx| {
                this.remove_retired_builtin_plugins(cx);
            }))
            .into_any_element();

        Some(Self::render_banner_card(
            BannerSpec {
                id: "pm-retired-builtin-banner",
                icon: LucideIcon::TriangleAlert,
                tint_fg: warn_fg,
                tint_bg: warn_bg,
                title,
                desc,
            },
            btn,
            cx,
        ))
    }

    pub(super) fn render_plugin_list(
        &self,
        all_rows: &[DisplayPluginRow],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = self.locale.strings();
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let border = cx.theme().border.opacity(0.4);
        let (_, accent_fg, accent_bg) = active_accent_colors(cx);
        let q = self.search_query.trim().to_ascii_lowercase();

        let filtered: Vec<&DisplayPluginRow> = all_rows
            .iter()
            .filter(|row| match self.active_tab {
                PluginManagerTab::Installed => row.installed_version.is_some(),
                PluginManagerTab::Updates => row.has_update,
                PluginManagerTab::Marketplace => true,
                PluginManagerTab::Settings => false,
            })
            .filter(|row| {
                self.active_tab == PluginManagerTab::Updates
                    || self.category.matches(row.category.as_deref())
            })
            .filter(|row| {
                if q.is_empty() {
                    return true;
                }
                row.name.to_ascii_lowercase().contains(&q)
                    || row.id.to_ascii_lowercase().contains(&q)
                    || row.description.to_ascii_lowercase().contains(&q)
                    || row
                        .extensions
                        .iter()
                        .any(|ext| ext.to_ascii_lowercase().contains(&q))
            })
            .collect();

        let tab_title = match self.active_tab {
            PluginManagerTab::Installed => s.pm_tab_installed,
            PluginManagerTab::Updates => s.pm_tab_updates,
            PluginManagerTab::Marketplace => s.pm_tab_marketplace,
            PluginManagerTab::Settings => s.pm_tab_settings,
        };

        let panel_hdr = panel_header(cx).child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(muted)
                        .child(tab_title),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(muted.opacity(0.8))
                        .child(format!("({})", filtered.len())),
                ),
        );

        let body_content: AnyElement = if self.loading_catalog
            && self.catalog.is_none()
            && self.active_tab != PluginManagerTab::Installed
        {
            div()
                .flex()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child(s.pm_loading_catalog)
                .into_any_element()
        } else if let Some(err) = &self.catalog_error
            && self.catalog.is_none()
            && self.active_tab != PluginManagerTab::Installed
        {
            div()
                .flex()
                .flex_col()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .gap_3()
                .p_6()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(fg)
                        .child(s.pm_catalog_error),
                )
                .child(
                    div()
                        .max_w(px(460.0))
                        .text_xs()
                        .text_color(muted)
                        .child(err.clone()),
                )
                .child(
                    Button::new("pm-retry-catalog")
                        .with_variant(ButtonVariant::Primary)
                        .compact()
                        .icon(LucideIcon::RefreshCw)
                        .label(s.pm_retry)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_catalog(true, cx);
                        })),
                )
                .into_any_element()
        } else if filtered.is_empty() {
            let empty_msg = if !q.is_empty() {
                s.pm_empty_search
            } else {
                match self.active_tab {
                    PluginManagerTab::Installed => s.pm_empty_installed,
                    PluginManagerTab::Updates => s.pm_empty_updates,
                    PluginManagerTab::Marketplace => s.pm_empty_marketplace,
                    PluginManagerTab::Settings => "",
                }
            };
            let core_banner = if self.active_tab == PluginManagerTab::Installed && q.is_empty() {
                self.render_core_pack_banner(all_rows, cx)
            } else {
                None
            };
            let mut empty_col = div()
                .flex()
                .flex_col()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .gap_4()
                .p_6()
                .child(div().text_sm().text_color(muted).child(empty_msg));
            if let Some(banner) = core_banner {
                empty_col = empty_col.child(div().w_full().max_w(px(560.0)).child(banner));
            }
            empty_col.into_any_element()
        } else {
            let mut list = div().flex().flex_col().gap_2().p_3().w_full();
            if self.active_tab == PluginManagerTab::Marketplace
                && q.is_empty()
                && self.category == CategoryFilter::All
                && let Some(banner) = self.render_core_pack_banner(all_rows, cx)
            {
                list = list.child(banner);
            }
            if self.active_tab == PluginManagerTab::Installed
                && q.is_empty()
                && self.category == CategoryFilter::All
                && let Some(banner) = self.render_retired_builtin_banner(all_rows, cx)
            {
                list = list.child(banner);
            }
            let card_bg = cx
                .theme()
                .secondary
                .opacity(if self.dark_mode { 0.24 } else { 0.22 });
            let hover_bg = cx
                .theme()
                .secondary
                .opacity(if self.dark_mode { 0.42 } else { 0.36 });
            let warn_fg = Hsla::from(rgb(if self.dark_mode { 0xFBBF24 } else { 0xD97706 }));
            let warn_bg =
                Hsla::from(rgb(0xF59E0B)).opacity(if self.dark_mode { 0.22 } else { 0.14 });
            let ok_fg = Hsla::from(rgb(if self.dark_mode { 0x34D399 } else { 0x059669 }));
            let retired_badge_label = self.locale.tr(
                "已内置 · 可移除",
                "已內建 · 可移除",
                "内蔵済み・削除可",
                "Built-in · Removable",
            );

            for row in filtered {
                let is_busy = self.busy_plugins.contains(&row.id);
                let icon_tok = category_icon(row.category.as_deref());

                let mut badges = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(5.0))
                    .flex_wrap();
                if row.retired_builtin {
                    badges = badges.child(
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded_full()
                            .bg(warn_bg)
                            .text_size(px(10.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(warn_fg)
                            .child(retired_badge_label),
                    );
                }
                if row.official {
                    badges = badges.child(
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded_full()
                            .bg(accent_bg)
                            .text_size(px(10.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(accent_fg)
                            .child(s.pm_badge_official),
                    );
                }
                if row.bundled {
                    badges = badges.child(
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded_full()
                            .bg(cx.theme().secondary.opacity(0.65))
                            .text_size(px(10.0))
                            .text_color(muted)
                            .child(s.pm_badge_bundled),
                    );
                }

                let version_el =
                    if let (Some(cur), Some(lat)) = (&row.installed_version, &row.latest_version) {
                        if row.has_update {
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(warn_fg)
                                .child(format!("v{cur} → v{lat}"))
                        } else {
                            div()
                                .text_size(px(11.0))
                                .text_color(muted)
                                .child(format!("v{cur}"))
                        }
                    } else if let Some(cur) = &row.installed_version {
                        div()
                            .text_size(px(11.0))
                            .text_color(muted)
                            .child(format!("v{cur}"))
                    } else if let Some(lat) = &row.latest_version {
                        div()
                            .text_size(px(11.0))
                            .text_color(muted)
                            .child(format!("v{lat}"))
                    } else {
                        div()
                    };

                let mut meta_row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .flex_wrap();
                for ext in row.extensions.iter().take(6) {
                    meta_row = meta_row.child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(5.0))
                            .bg(cx.theme().background.opacity(0.7))
                            .border_1()
                            .border_color(border)
                            .text_size(px(10.0))
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_color(muted)
                            .child(format!(".{}", ext.trim_start_matches('.'))),
                    );
                }
                if let Some(asset) = &row.download_asset
                    && asset.size > 0
                {
                    meta_row = meta_row.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(muted)
                            .child(format_bytes(asset.size)),
                    );
                }

                // Right-side action buttons
                let mut btn_row = div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0();

                if let Some(home) = &row.homepage
                    && (home.starts_with("https://") || home.starts_with("http://"))
                {
                    let url = home.clone();
                    btn_row = btn_row.child(
                        Button::new(ElementId::Name(format!("pm-home-{}", row.id).into()))
                            .with_variant(ButtonVariant::Ghost)
                            .compact()
                            .icon(LucideIcon::ExternalLink)
                            .tooltip(s.pm_btn_homepage)
                            .on_click(cx.listener(move |_, _, _, _| {
                                let _ = native_platform().open_url(&url);
                            })),
                    );
                }

                if row.has_update
                    && let Some(asset) = row.download_asset.clone()
                {
                    let pid = row.id.clone();
                    let pname = row.name.clone();
                    btn_row = btn_row.child(
                        Button::new(ElementId::Name(format!("pm-upd-{}", row.id).into()))
                            .with_variant(ButtonVariant::Primary)
                            .compact()
                            .icon(LucideIcon::Download)
                            .label(if is_busy {
                                s.pm_btn_working
                            } else {
                                s.pm_btn_update
                            })
                            .disabled(is_busy || self.is_batch_running())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.install_or_update_plugin(
                                    pid.clone(),
                                    pname.clone(),
                                    asset.clone(),
                                    MutationKind::Update,
                                    cx,
                                );
                            })),
                    );
                } else if row.installed_version.is_some() && !row.retired_builtin {
                    btn_row = btn_row.child(
                        div()
                            .flex()
                            .flex_row()
                            .items_center()
                            .gap_1()
                            .px(px(7.0))
                            .py(px(3.0))
                            .rounded_md()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(ok_fg)
                            .child(
                                Icon::new(LucideIcon::Check)
                                    .size(px(12.0))
                                    .text_color(ok_fg),
                            )
                            .child(s.pm_btn_installed),
                    );
                } else if !row.retired_builtin
                    && let Some(asset) = row.download_asset.clone()
                {
                    let pid = row.id.clone();
                    let pname = row.name.clone();
                    btn_row = btn_row.child(
                        Button::new(ElementId::Name(format!("pm-inst-{}", row.id).into()))
                            .with_variant(ButtonVariant::Primary)
                            .compact()
                            .icon(LucideIcon::Download)
                            .label(if is_busy {
                                s.pm_btn_working
                            } else {
                                s.pm_btn_install
                            })
                            .disabled(is_busy || self.is_batch_running())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.install_or_update_plugin(
                                    pid.clone(),
                                    pname.clone(),
                                    asset.clone(),
                                    MutationKind::Install,
                                    cx,
                                );
                            })),
                    );
                }

                if row.installed_version.is_some() {
                    let pid = row.id.clone();
                    let pname = row.name.clone();
                    let mut uninst_btn =
                        Button::new(ElementId::Name(format!("pm-uninst-{}", row.id).into()))
                            .with_variant(if row.retired_builtin {
                                ButtonVariant::Secondary
                            } else {
                                ButtonVariant::Ghost
                            })
                            .compact()
                            .icon(LucideIcon::Trash)
                            .disabled(is_busy || self.is_batch_running())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.uninstall_plugin(pid.clone(), pname.clone(), cx);
                            }));
                    if row.retired_builtin {
                        uninst_btn = uninst_btn.label(if is_busy {
                            s.pm_btn_working
                        } else {
                            s.pm_btn_uninstall
                        });
                    } else {
                        uninst_btn = uninst_btn.tooltip(s.pm_btn_uninstall);
                    }
                    btn_row = btn_row.child(uninst_btn);
                }

                let card = div()
                    .id(ElementId::Name(format!("pm-card-{}", row.id).into()))
                    .flex()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .w_full()
                    .px_3()
                    .py(px(10.0))
                    .rounded(px(10.0))
                    .bg(card_bg)
                    .border_1()
                    .border_color(border)
                    .hover(move |st| st.bg(hover_bg))
                    .child(
                        div()
                            .flex()
                            .flex_row()
                            .items_start()
                            .gap_3()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(
                                div()
                                    .w(px(34.0))
                                    .h(px(34.0))
                                    .rounded(px(9.0))
                                    .bg(accent_bg)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .mt(px(2.0))
                                    .child(
                                        Icon::new(icon_tok).size(px(16.0)).text_color(accent_fg),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(4.0))
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_row()
                                            .items_center()
                                            .gap_2()
                                            .flex_wrap()
                                            .child(
                                                div()
                                                    .text_sm()
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(fg)
                                                    .child(row.name.clone()),
                                            )
                                            .child(version_el)
                                            .child(badges),
                                    )
                                    .when(!row.description.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .text_xs()
                                                .text_color(muted)
                                                .child(row.description.clone()),
                                        )
                                    })
                                    .child(meta_row),
                            ),
                    )
                    .child(btn_row);

                list = list.child(card);
            }

            let viewport = div()
                .id("pm-list-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_y_scroll()
                .track_scroll(&self.list_scroll_handle)
                .child(list);

            div()
                .relative()
                .flex()
                .flex_col()
                .flex_1()
                .w_full()
                .min_w(px(0.0))
                .min_h(px(0.0))
                .overflow_hidden()
                .child(viewport)
                .child(Scrollbar::vertical(&self.list_scroll_handle))
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .child(panel_hdr)
            .child(body_content)
            .into_any_element()
    }

    pub(super) fn render_settings_tab(&self, cx: &mut Context<Self>) -> AnyElement {
        let s = self.locale.strings();
        let fg = cx.theme().foreground;
        let panel_hdr = panel_header(cx).child(
            div()
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(s.pm_tab_settings),
        );

        let e_auto = cx.entity().clone();
        let e_idle_exit = cx.entity().clone();
        let e_auto_chk = cx.entity().clone();
        let e_chk_upd = cx.entity().clone();
        let e_inst_upd = cx.entity().clone();
        let e_theme = cx.entity().clone();
        let e_density = cx.entity().clone();
        let e_lang = cx.entity().clone();
        let e_rec = cx.entity().clone();
        let e_clr = cx.entity().clone();
        let e_rst = cx.entity().clone();
        let e_rst_all = cx.entity().clone();

        let body = render_settings_panel(
            &self.settings,
            self.locale,
            self.theme_pref,
            self.dark_mode,
            SettingsCallbacks {
                on_toggle_autostart: Box::new(move |_, cx| {
                    e_auto.update(cx, |this, cx| {
                        let next = !this.settings.autostart;
                        let s = this.locale.strings();
                        match native_platform().set_autostart(next) {
                            Ok(()) => {
                                this.settings.autostart = next;
                                this.status_notice = Some(s.toast_saved.to_string());
                            }
                            Err(err) => {
                                this.status_notice = Some(format!("{} {err}", s.toast_save_failed));
                            }
                        }
                        cx.notify();
                    });
                }),
                on_toggle_idle_exit: Box::new(move |_, cx| {
                    e_idle_exit.update(cx, |this, cx| {
                        let s = this.locale.strings();
                        this.status_notice = this.settings.toggle_idle_exit(s);
                        cx.notify();
                    });
                }),
                on_toggle_auto_check: Box::new(move |_, cx| {
                    e_auto_chk.update(cx, |this, cx| {
                        let s = this.locale.strings();
                        this.status_notice = this.settings.toggle_auto_check_updates(s);
                        cx.notify();
                    });
                }),
                on_check_app_update: Box::new(move |_, cx| {
                    e_chk_upd.update(cx, |this, cx| {
                        this.check_app_update_manual(cx);
                    });
                }),
                on_install_app_update: Box::new(move |_, cx| {
                    e_inst_upd.update(cx, |this, cx| {
                        this.install_app_update(cx);
                    });
                }),
                on_set_theme: Box::new(move |mode, window, cx| {
                    e_theme.update(cx, |this, cx| {
                        let mut cfg = AppConfig::load();
                        cfg.theme = mode;
                        let s = this.locale.strings();
                        if let Err(err) = cfg.save() {
                            this.status_notice = Some(format!("{} {err}", s.toast_save_failed));
                        } else {
                            this.theme_pref = mode;
                            let resolved = resolve_theme_mode(mode, window.appearance());
                            this.dark_mode = resolved.is_dark();
                            Theme::apply_config(&cfg, window.appearance(), cx);
                            native_platform().set_overlay_dark_mode(this.raw_hwnd, this.dark_mode);
                            let cmd = DaemonCommand::SetTheme { mode };
                            let _ = send_message(&viewer_endpoint(), &cmd);
                            broadcast_reload_config();
                            this.status_notice = Some(s.toast_saved.to_string());
                        }
                        cx.notify();
                    });
                }),
                on_set_density: Box::new(move |density: UiDensity, window, cx| {
                    e_density.update(cx, |this, cx| {
                        let mut cfg = AppConfig::load();
                        cfg.density = density;
                        let s = this.locale.strings();
                        if let Err(err) = cfg.save() {
                            this.status_notice = Some(format!("{} {err}", s.toast_save_failed));
                        } else {
                            this.settings.ui_density = density;
                            Theme::apply_config(&cfg, window.appearance(), cx);
                            broadcast_reload_config();
                            this.status_notice = Some(s.toast_saved.to_string());
                        }
                        cx.notify();
                    });
                }),
                on_set_language: Box::new(move |tag, window, cx| {
                    e_lang.update(cx, |this, cx| {
                        let mut cfg = AppConfig::load();
                        cfg.language = tag.clone();
                        let s_prev = this.locale.strings();
                        if let Err(err) = cfg.save() {
                            this.status_notice =
                                Some(format!("{} {err}", s_prev.toast_save_failed));
                        } else {
                            this.settings.language_override = tag.clone();
                            this.locale = match tag.as_deref().and_then(Locale::from_tag) {
                                Some(loc) => loc,
                                None => Locale::detect_system(),
                            };
                            let s = this.locale.strings();
                            window.set_window_title(&format!("Glimpse — {}", s.pm_window_title));
                            this.search_input.update(cx, |input, cx| {
                                input.set_placeholder(s.pm_search_placeholder, window, cx);
                            });
                            let cmd = DaemonCommand::SetLocale { tag };
                            let _ = send_message(&viewer_endpoint(), &cmd);
                            broadcast_reload_config();
                            this.status_notice = Some(s.toast_saved.to_string());
                        }
                        cx.notify();
                    });
                }),
                on_start_record: Box::new(move |slot, window, cx| {
                    e_rec.update(cx, |this, cx| {
                        if this.settings.recording_slot == Some(slot) {
                            this.settings.recording_slot = None;
                        } else {
                            this.settings.recording_slot = Some(slot);
                            window.focus(&this.focus_handle, cx);
                        }
                        this.settings.validation_error = None;
                        cx.notify();
                    });
                }),
                on_clear_global: Box::new(move |_, cx| {
                    e_clr.update(cx, |this, cx| {
                        let s = this.locale.strings();
                        this.status_notice = this.settings.clear_global_hotkey(s);
                        cx.notify();
                    });
                }),
                on_reset_slot: Box::new(move |slot, _, cx| {
                    e_rst.update(cx, |this, cx| {
                        let s = this.locale.strings();
                        this.status_notice = this.settings.reset_slot(slot, s);
                        cx.notify();
                    });
                }),
                on_reset_all: Box::new(move |_, cx| {
                    e_rst_all.update(cx, |this, cx| {
                        let s = this.locale.strings();
                        this.status_notice = this.settings.reset_all_hotkeys(s);
                        cx.notify();
                    });
                }),
            },
            cx,
        );

        div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .child(panel_hdr)
            .child(body)
            .into_any_element()
    }
}

fn category_icon(category: Option<&str>) -> LucideIcon {
    match category.unwrap_or("").to_ascii_lowercase().as_str() {
        "document" | "documents" => LucideIcon::File,
        "media" => LucideIcon::Image,
        "developer" => LucideIcon::Code,
        "archive" | "files" => LucideIcon::Archive,
        "office" | "design" => LucideIcon::Table,
        _ => LucideIcon::Package,
    }
}
