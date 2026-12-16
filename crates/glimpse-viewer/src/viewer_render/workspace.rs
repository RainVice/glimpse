use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use glimpse_core::{ContextMenuItem, EmbeddedTarget, EventTarget, UiNode};
use glimpse_platform::{NativeMenuItem, PlatformBridge, native_platform};
use glimpse_ui::{prelude::FluentBuilder as _, *};

use crate::{
    SelectAllText,
    navigation::GridCopyMode,
    state::{GlimpseViewer, PANE_INSPECTOR, SurfaceTarget, ViewSurfaceState},
    ui_runtime::{
        RenderEmbeddedFn, UiRenderCallbacks, UiRenderEnv,
        error_panel::{ErrorPanelProps, render_error_panel},
        render_ui_node,
    },
    viewer_ops::{open_url_or_path, reveal_in_folder},
    webview::NativeWebViewHost,
};

type PendingHighlightSlice = (String, String, (usize, usize, usize));
type SurfaceHighlightBatch = (SurfaceTarget, Vec<PendingHighlightSlice>);

impl GlimpseViewer {
    fn build_render_callbacks(
        &self,
        surface_target: SurfaceTarget,
        cx: &mut Context<Self>,
    ) -> UiRenderCallbacks {
        let entity = cx.entity().clone();
        let e_disp = entity.clone();
        let e_cell = entity.clone();
        let e_res = entity.clone();
        let e_mw = entity.clone();
        let e_mp = entity.clone();
        let e_md = entity.clone();
        let e_mm = entity.clone();
        let e_mu = entity.clone();
        let e_pfz = entity.clone();
        let e_pfs = entity.clone();
        let e_pfd = entity.clone();
        let e_pfm = entity.clone();
        let e_pfu = entity.clone();
        let e_sld = entity.clone();
        let e_sel = entity.clone();
        let e_tbl = entity;

        UiRenderCallbacks {
            on_dispatch: Rc::new(move |target, window, cx| {
                e_disp.update(cx, |this, cx| {
                    if let Some(sf) = this.surface_mut_for(surface_target) {
                        sf.open_select_id = None;
                    }
                    this.dispatch_event(target, surface_target, window, cx);
                });
            }),
            on_open_url: Rc::new(|url, _window, _cx| {
                open_url_or_path(&url);
            }),
            on_select_cell: Rc::new(move |grid_id, r, c, _window, cx| {
                e_cell.update(cx, |this, cx| {
                    if let Some(sf) = this.surface_mut_for(surface_target) {
                        sf.grid_selections.insert(grid_id, (r, c));
                    }
                    cx.notify();
                });
            }),
            on_start_resize: Rc::new(
                move |pane_id, start_w, min_w, max_w, side, start_x, _, cx| {
                    e_res.update(cx, |this, cx| {
                        this.active_resize = Some(ActivePaneResize {
                            pane_id,
                            start_x,
                            start_width: start_w,
                            min_width: min_w,
                            max_width: max_w,
                            side,
                        });
                        cx.notify();
                    });
                },
            ),
            on_media_wheel: Rc::new(move |media_id, dir, pos, _window, cx| {
                e_mw.update(cx, |this, cx| {
                    let (w, h) = this.effective_media_dims_for(surface_target, &media_id);
                    if let Some(sf) = this.surface_mut_for(surface_target) {
                        sf.media_stages
                            .entry(media_id)
                            .or_default()
                            .zoom_at(w, h, dir, Some(pos));
                    }
                    cx.notify();
                });
            }),
            on_media_pinch: Rc::new(move |media_id, factor, pos, _window, cx| {
                e_mp.update(cx, |this, cx| {
                    let (w, h) = this.effective_media_dims_for(surface_target, &media_id);
                    if let Some(sf) = this.surface_mut_for(surface_target) {
                        sf.media_stages.entry(media_id).or_default().zoom_by_factor(
                            w,
                            h,
                            factor,
                            Some(pos),
                        );
                    }
                    cx.notify();
                });
            }),
            on_media_down: Rc::new(move |media_id, pos, clicks, _window, cx| {
                e_md.update(cx, |this, cx| {
                    if let Some(sf) = this.surface_mut_for(surface_target) {
                        let st = sf.media_stages.entry(media_id).or_default();
                        if clicks >= 2 {
                            st.reset();
                        } else {
                            st.begin_drag(pos);
                        }
                    }
                    cx.notify();
                });
            }),
            on_media_move: Rc::new(move |media_id, pos, _window, cx| {
                e_mm.update(cx, |this, cx| {
                    if let Some(sf) = this.surface_mut_for(surface_target)
                        && sf
                            .media_stages
                            .get_mut(&media_id)
                            .is_some_and(|st| st.update_drag(pos))
                    {
                        cx.notify();
                    }
                });
            }),
            on_media_up: Rc::new(move |media_id, _window, cx| {
                e_mu.update(cx, |this, cx| {
                    if let Some(sf) = this.surface_mut_for(surface_target)
                        && sf
                            .media_stages
                            .get_mut(&media_id)
                            .is_some_and(|st| st.end_drag())
                    {
                        cx.notify();
                    }
                });
            }),
            on_page_flow_zoom: Rc::new(move |flow_id, dir, pos, _window, cx| {
                e_pfz.update(cx, |this, cx| {
                    this.adjust_page_flow_zoom(surface_target, &flow_id, dir, Some(pos), cx);
                });
            }),
            on_page_flow_scroll: Rc::new(move |_window, cx| {
                e_pfs.update(cx, |this, cx| {
                    this.mark_scroll_activity();
                    cx.notify();
                });
            }),
            on_page_flow_down: Rc::new(move |flow_id, pos, clicks, _window, cx| {
                e_pfd.update(cx, |this, cx| {
                    this.page_flow_mouse_down(surface_target, &flow_id, pos, clicks, cx);
                });
            }),
            on_page_flow_move: Rc::new(move |_flow_id, pos, _window, cx| {
                e_pfm.update(cx, |this, cx| {
                    this.update_active_page_flow_drag(pos, true, cx);
                });
            }),
            on_page_flow_up: Rc::new(move |_flow_id, _window, cx| {
                e_pfu.update(cx, |this, cx| {
                    this.end_all_page_flow_drags(cx);
                });
            }),
            on_slider_drag_start: Rc::new(move |drag_start, window, cx| {
                e_sld.update(cx, |this, cx| {
                    this.begin_slider_drag(surface_target, drag_start, window, cx);
                });
            }),
            on_select_open: Rc::new(move |req, window, cx| {
                e_sel.update(cx, |this, cx| {
                    this.handle_select_open(surface_target, req, window, cx);
                });
            }),
            on_open_table_modal: Rc::new(move |headers, rows, alignments, _window, cx| {
                e_tbl.update(cx, |this, cx| {
                    this.open_table_modal(headers, rows, alignments, cx);
                });
            }),
        }
    }

    fn build_render_env<'a>(
        &'a self,
        surface: &'a ViewSurfaceState,
        callbacks: &'a UiRenderCallbacks,
        render_embedded: Option<RenderEmbeddedFn<'a>>,
        active_embedded_slot: Option<&'a str>,
        doc_order_start: u64,
    ) -> UiRenderEnv<'a> {
        UiRenderEnv {
            surface,
            pane_widths: &self.pane_widths,
            active_resize: self.active_resize.as_ref(),
            search: &self.search.matcher,
            active_match_index: self.active_search_target_index(),
            word_wrap: self.prefs.word_wrap,
            show_minimap: self.prefs.show_minimap,
            text_font_size: self.prefs.text_font_size,
            strings: self.locale.strings(),
            webview_supported: NativeWebViewHost::is_supported(),
            webview_error: self.webview.last_error(),
            webview_visible: self.webview.is_visible(),
            failed_surfaces: self.native_surface.failed_ids(),
            maintenance_wake: &self.maintenance_wake,
            callbacks,
            render_embedded,
            active_embedded_slot,
            pending_hl_slices: RefCell::new(Vec::new()),
            doc_order_counter: Cell::new(doc_order_start),
            selection_cursor: Cell::new(0),
        }
    }

    fn render_node_in_surface(
        &self,
        node: &UiNode,
        surface_target: SurfaceTarget,
        cx: &mut Context<Self>,
    ) -> (AnyElement, Vec<SurfaceHighlightBatch>) {
        let callbacks = self.build_render_callbacks(surface_target, cx);
        let child_depth = surface_target.child_depth();
        let has_child_slot = child_depth < self.embedded_stack.len();
        let child_callbacks = has_child_slot
            .then(|| self.build_render_callbacks(SurfaceTarget::Embedded(child_depth), cx));
        let child_pending_hl: RefCell<Vec<PendingHighlightSlice>> = RefCell::new(Vec::new());
        let render_emb =
            |slot_id: &str, _target: &EmbeddedTarget, title_override: Option<&str>, app: &App| {
                if let Some(emb_cbs) = child_callbacks.as_ref() {
                    let (maybe_sb, body) = render_embedded_slot_islands_at(
                        self,
                        EmbeddedSlotRef {
                            depth: child_depth,
                            slot_id,
                            title_override,
                        },
                        emb_cbs,
                        &child_pending_hl,
                        app,
                    );
                    if let Some(sb_pane) = maybe_sb {
                        let start_resize = Rc::clone(&emb_cbs.on_start_resize);
                        render_framed_workspace(
                            FrameStyle::Unified,
                            vec![
                                sb_pane,
                                WorkspacePane::center(
                                    format!("emb-{child_depth}-body-{slot_id}"),
                                    body,
                                ),
                            ],
                            self.active_resize.as_ref().map(|r| r.pane_id.as_str()),
                            move |pid, w, min_w, max_w, side, sx, win, cx| {
                                start_resize(pid, w, min_w, max_w, side, sx, win, cx);
                            },
                            app,
                        )
                    } else {
                        body
                    }
                } else {
                    div().into_any_element()
                }
            };

        let active_slot = self
            .embedded_stack
            .get(child_depth)
            .map(|e| e.slot_id.as_str());
        let doc_order_start = match surface_target {
            SurfaceTarget::Root => 0,
            SurfaceTarget::Embedded(d) => ((d + 1) as u64) * 50_000,
        };
        let env = self.build_render_env(
            self.surface_for(surface_target),
            &callbacks,
            has_child_slot.then_some(&render_emb),
            active_slot,
            doc_order_start,
        );

        let body_el = render_ui_node(node, &env, cx);
        let mut all_hl = Vec::new();
        let own_hl = env.pending_hl_slices.into_inner();
        if !own_hl.is_empty() {
            all_hl.push((surface_target, own_hl));
        }
        let sub_hl = child_pending_hl.into_inner();
        if !sub_hl.is_empty() {
            all_hl.push((SurfaceTarget::Embedded(child_depth), sub_hl));
        }
        (body_el, all_hl)
    }

    /// Clickable ancestor breadcrumb bar shown when nested depth exceeds visible wide columns
    /// (`avail_w < 920px` or `depth > 2`). Clicking any crumb closes deeper levels directly.
    fn render_nested_breadcrumb_bar(
        &self,
        up_to_level: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let muted = cx.theme().muted_foreground;
        let fg = cx.theme().foreground;
        let hover_bg = cx.theme().secondary.opacity(0.65);

        let root_name = self
            .view
            .as_ref()
            .map(|v| v.title.clone())
            .or_else(|| {
                self.current_path()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "Root".to_string());

        let mut bar = panel_header(cx).gap(px(2.0)).overflow_hidden();

        for lvl in 0..=up_to_level {
            if lvl > 0 {
                bar = bar.child(
                    Icon::new(IconName::ChevronRight)
                        .size(px(11.0))
                        .text_color(muted.opacity(0.6))
                        .flex_shrink_0(),
                );
            }
            let label = if lvl == 0 {
                root_name.clone()
            } else {
                self.embedded_stack
                    .get(lvl - 1)
                    .map(|e| e.display_label())
                    .unwrap_or_else(|| "…".to_string())
            };
            let is_current = lvl == up_to_level;
            let mut crumb = div()
                .id(ElementId::Name(format!("nested-crumb-{lvl}").into()))
                .px(px(5.0))
                .py(px(1.5))
                .rounded_sm()
                .text_xs()
                .truncate()
                .max_w(px(130.0))
                .text_color(if is_current { fg } else { muted })
                .when(is_current, |d| d.font_weight(FontWeight::SEMIBOLD));
            if !is_current {
                crumb = crumb
                    .cursor_pointer()
                    .hover(move |st| st.bg(hover_bg))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.close_embedded_at(lvl, window, cx);
                    }));
            }
            bar = bar.child(crumb.child(label));
        }

        bar.into_any_element()
    }

    pub(super) fn render_main_workspace(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let s = self.locale.strings();
        let muted = cx.theme().muted_foreground;

        if let Some(info) = &self.error_info {
            let info_clone = info.clone();
            let can_hex = info.can_fallback_hex;
            let has_issue_url = info.issue_url().is_some();
            let entity = cx.entity().clone();
            let e_copy = entity.clone();
            let e_issue = entity.clone();
            let e_hex = entity.clone();
            let e_retry = entity;

            let err_el = render_error_panel(
                ErrorPanelProps {
                    info: &info_clone,
                    scroll_handle: &self.error_scroll_handle,
                    strings: s,
                    on_copy_log: Box::new(move |_, cx| {
                        e_copy.update(cx, |this, cx| this.copy_error_log(cx));
                    }),
                    on_open_issue: has_issue_url.then(|| {
                        Box::new(move |_w: &mut Window, cx: &mut App| {
                            e_issue.update(cx, |this, cx| this.open_error_issue_page(cx));
                        }) as Box<dyn Fn(&mut Window, &mut App) + 'static>
                    }),
                    on_view_hex: can_hex.then(|| {
                        Box::new(move |window: &mut Window, cx: &mut App| {
                            e_hex.update(cx, |this, cx| this.open_current_as_hex(window, cx));
                        }) as Box<dyn Fn(&mut Window, &mut App) + 'static>
                    }),
                    on_retry: Box::new(move |window, cx| {
                        e_retry.update(cx, |this, cx| this.load_current(false, window, cx));
                    }),
                },
                cx,
            );
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .size_full()
                .min_h(px(0.0))
                .child(err_el)
                .into_any_element();
        }

        let Some(primary_view) = self.view.clone() else {
            let msg = if let Some((name, _, _)) = &self.loading_target {
                format!("{} {name}", s.loading_preview)
            } else {
                s.empty_prompt.to_string()
            };
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .child(div().text_sm().text_color(muted).child(msg))
                .into_any_element();
        };

        type HighlightReq = (String, String, (usize, usize, usize));
        let mut panes: Vec<WorkspacePane> = Vec::new();
        let mut pending_hl_batches: Vec<(SurfaceTarget, Vec<HighlightReq>)> = Vec::new();
        let stack_len = self.embedded_stack.len();

        let mut avail_w: f32 = window.viewport_size().width.into();
        if self.prefs.show_spotter {
            avail_w -= self.pane_width(PANE_INSPECTOR, 260.0) + 8.0;
        }

        let body_el = if stack_len == 0 {
            // 1. Optional standardized Left Sidebar contributed by the primary plugin
            if let Some(sb) = &primary_view.left_sidebar {
                let is_open = self.surface.sidebar_open.unwrap_or(sb.default_open);
                if is_open {
                    let callbacks = self.build_render_callbacks(SurfaceTarget::Root, cx);
                    let env = self.build_render_env(&self.surface, &callbacks, None, None, 10_000);
                    let sb_body = render_ui_node(&sb.body, &env, cx);
                    let mut sb_col = div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .size_full()
                        .min_h(px(0.0))
                        .overflow_hidden();
                    if let Some(title) = &sb.title {
                        sb_col = sb_col.child(
                            panel_header(cx).child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(muted)
                                    .truncate()
                                    .child(title.clone()),
                            ),
                        );
                    }
                    sb_col = sb_col.child(sb_body);
                    let width = self.pane_width(&sb.id, sb.default_width);
                    panes.push(WorkspacePane::left_sidebar(
                        sb.id.clone(),
                        width,
                        sb.min_width,
                        sb.max_width,
                        sb_col.into_any_element(),
                    ));
                }
            }

            // 2. Top-Level Island Flattening (`DESIGN.md`): elevate non-embedded Split left pane
            match &primary_view.body {
                UiNode::Split {
                    id,
                    left_width,
                    min_left_width,
                    max_left_width,
                    left,
                    right,
                } => match right.as_ref() {
                    UiNode::EmbeddedPreview { .. } => {
                        let (left_el, hls) =
                            self.render_node_in_surface(left, SurfaceTarget::Root, cx);
                        pending_hl_batches.extend(hls);
                        left_el
                    }
                    _ => {
                        let (left_el, hls1) =
                            self.render_node_in_surface(left, SurfaceTarget::Root, cx);
                        let (right_el, hls2) =
                            self.render_node_in_surface(right, SurfaceTarget::Root, cx);
                        pending_hl_batches.extend(hls1);
                        pending_hl_batches.extend(hls2);
                        let w = self.pane_width(id, *left_width);
                        panes.push(WorkspacePane::left_sidebar(
                            id.clone(),
                            w,
                            *min_left_width,
                            *max_left_width,
                            left_el,
                        ));
                        right_el
                    }
                },
                other => {
                    let (el, hls) = self.render_node_in_surface(other, SurfaceTarget::Root, cx);
                    pending_hl_batches.extend(hls);
                    el
                }
            }
        } else {
            // Recursive multi-level Islands layout (e.g. Folder | Archive | File).
            // Wide windows show up to 3 columns side-by-side; narrower windows or deeper stacks
            // show the deepest 2 columns paired with a clickable ancestor breadcrumb bar.
            let total_levels = stack_len + 1;
            let start_level = if avail_w >= 920.0 && total_levels <= 3 {
                0
            } else {
                stack_len - 1
            };

            if start_level == 0
                && let Some(sb) = &primary_view.left_sidebar
                && self.surface.sidebar_open.unwrap_or(sb.default_open)
            {
                let callbacks = self.build_render_callbacks(SurfaceTarget::Root, cx);
                let env = self.build_render_env(&self.surface, &callbacks, None, None, 10_000);
                let sb_body = render_ui_node(&sb.body, &env, cx);
                let mut sb_col = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .size_full()
                    .min_h(px(0.0))
                    .overflow_hidden();
                if let Some(title) = &sb.title {
                    sb_col = sb_col.child(
                        panel_header(cx).child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(muted)
                                .truncate()
                                .child(title.clone()),
                        ),
                    );
                }
                sb_col = sb_col.child(sb_body);
                let width = self.pane_width(&sb.id, sb.default_width);
                panes.push(WorkspacePane::left_sidebar(
                    sb.id.clone(),
                    width,
                    sb.min_width,
                    sb.max_width,
                    sb_col.into_any_element(),
                ));
            }

            for lvl in start_level..stack_len {
                let lvl_target = if lvl == 0 {
                    SurfaceTarget::Root
                } else {
                    SurfaceTarget::Embedded(lvl - 1)
                };
                let Some(lvl_view) = self.view_for(lvl_target).cloned() else {
                    continue;
                };
                let child_slot_id = self.embedded_stack[lvl].slot_id.clone();
                let (pane_id, default_w, min_w, max_w, pane_node) = match &lvl_view.body {
                    UiNode::Split {
                        id,
                        left_width,
                        min_left_width,
                        max_left_width,
                        left,
                        right,
                    } if matches!(
                        right.as_ref(),
                        UiNode::EmbeddedPreview { slot_id, .. } if *slot_id == child_slot_id
                    ) =>
                    {
                        let pid = if lvl == 0 {
                            id.clone()
                        } else {
                            format!("emb{lvl}-{id}")
                        };
                        (
                            pid,
                            *left_width,
                            *min_left_width,
                            *max_left_width,
                            left.as_ref(),
                        )
                    }
                    other => (format!("nested-pane-{lvl}"), 270.0, 200.0, 480.0, other),
                };

                let (pane_body, hls) = self.render_node_in_surface(pane_node, lvl_target, cx);
                pending_hl_batches.extend(hls);

                let mut pane_col = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .size_full()
                    .min_h(px(0.0))
                    .overflow_hidden();

                if lvl == start_level && start_level > 0 {
                    pane_col = pane_col.child(self.render_nested_breadcrumb_bar(lvl, cx));
                } else if lvl > 0 {
                    let depth = lvl - 1;
                    let title = self.embedded_stack[depth].display_label();
                    pane_col = pane_col.child(
                        panel_header(cx)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(muted)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                Button::new(ElementId::Name(
                                    format!("emb-pane-close-{depth}").into(),
                                ))
                                .with_variant(ButtonVariant::Ghost)
                                .compact()
                                .icon(IconName::Close)
                                .tooltip(s.tip_close_split)
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.close_embedded_at(depth, window, cx);
                                    },
                                )),
                            ),
                    );
                }

                pane_col = pane_col.child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .size_full()
                        .min_h(px(0.0))
                        .overflow_hidden()
                        .child(pane_body),
                );

                let capped_default = if total_levels >= 3 && start_level == 0 {
                    default_w.min(280.0)
                } else {
                    default_w
                };
                let w = self.pane_width(&pane_id, capped_default);
                panes.push(WorkspacePane::left_sidebar(
                    pane_id,
                    w,
                    min_w,
                    max_w,
                    pane_col.into_any_element(),
                ));
            }

            // Deepest active leaf embedded preview
            let leaf_depth = stack_len - 1;
            let leaf_target = SurfaceTarget::Embedded(leaf_depth);
            let leaf_slot_id = self.embedded_stack[leaf_depth].slot_id.clone();
            let leaf_title_override = self.embedded_stack[leaf_depth].title_override.clone();
            let leaf_cbs = self.build_render_callbacks(leaf_target, cx);
            let leaf_hl_cell = RefCell::new(Vec::new());
            let (maybe_leaf_sb, leaf_body) = render_embedded_slot_islands_at(
                self,
                EmbeddedSlotRef {
                    depth: leaf_depth,
                    slot_id: &leaf_slot_id,
                    title_override: leaf_title_override.as_deref(),
                },
                &leaf_cbs,
                &leaf_hl_cell,
                cx,
            );
            let leaf_hl = leaf_hl_cell.into_inner();
            if !leaf_hl.is_empty() {
                pending_hl_batches.push((leaf_target, leaf_hl));
            }
            if let Some(sb_pane) = maybe_leaf_sb {
                panes.push(sb_pane);
            }
            leaf_body
        };

        for (hl_target, slices) in pending_hl_batches {
            if !slices.is_empty() {
                self.request_viewport_highlights(hl_target, slices);
            }
        }

        let mut center_col = div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_w(px(0.0))
            .min_h(px(0.0))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .size_full()
                    .min_w(px(0.0))
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(body_el),
            );

        if let Some(status_bar) = self.render_status_bar(cx) {
            center_col = center_col.child(status_bar);
        }

        // Attach standardized native OS context menu (universal host items + plugin context_menu items)
        let entity_ctx = cx.entity().clone();
        let raw_hwnd = self.raw_hwnd;
        let active_target = self.active_target();
        let active_ctx_items = self
            .view_for(active_target)
            .map(|v| v.context_menu.clone())
            .unwrap_or_default();
        let has_grid_sel = !self.surface_for(active_target).grid_selections.is_empty();
        let has_vt = self
            .view_for(active_target)
            .is_some_and(|v| v.body.find_virtual_text().is_some());
        let active_path = self.active_display_path();

        enum CtxAction {
            CopySelection,
            SelectAll,
            CopyAll,
            CopyGrid(GridCopyMode),
            Plugin(EventTarget),
            CopyPath(std::path::PathBuf),
            OpenDefault(std::path::PathBuf),
            RevealFolder(std::path::PathBuf),
        }

        let center_with_menu =
            center_col.on_mouse_down(MouseButton::Right, move |_, window, cx| {
                cx.stop_propagation();
                let s = entity_ctx.read(cx).locale.strings();
                let has_sel = TextSelection::has_selection(window, cx);
                let mut entries: Vec<(NativeMenuItem, Option<CtxAction>)> = Vec::new();

                if has_sel {
                    entries.push((
                        NativeMenuItem::action(s.ctx_copy_selection, false),
                        Some(CtxAction::CopySelection),
                    ));
                }
                if has_vt {
                    entries.push((
                        NativeMenuItem::action(s.ctx_select_all, false),
                        Some(CtxAction::SelectAll),
                    ));
                }
                entries.push((
                    NativeMenuItem::action(s.ctx_copy_all, false),
                    Some(CtxAction::CopyAll),
                ));

                if has_grid_sel {
                    entries.push((NativeMenuItem::Separator, None));
                    entries.push((
                        NativeMenuItem::action(s.ctx_copy_cell, false),
                        Some(CtxAction::CopyGrid(GridCopyMode::Cell)),
                    ));
                    entries.push((
                        NativeMenuItem::action(s.ctx_copy_row, false),
                        Some(CtxAction::CopyGrid(GridCopyMode::Row)),
                    ));
                    entries.push((
                        NativeMenuItem::action(s.ctx_copy_table, false),
                        Some(CtxAction::CopyGrid(GridCopyMode::All)),
                    ));
                }

                if !active_ctx_items.is_empty() {
                    entries.push((NativeMenuItem::Separator, None));
                    for item in &active_ctx_items {
                        match item {
                            ContextMenuItem::Separator => {
                                entries.push((NativeMenuItem::Separator, None));
                            }
                            ContextMenuItem::Action { label, action, .. } => {
                                entries.push((
                                    NativeMenuItem::action(label.clone(), false),
                                    Some(CtxAction::Plugin(action.clone())),
                                ));
                            }
                        }
                    }
                }

                if let Some(path) = active_path.clone() {
                    entries.push((NativeMenuItem::Separator, None));
                    entries.push((
                        NativeMenuItem::action(s.ctx_copy_path, false),
                        Some(CtxAction::CopyPath(path.clone())),
                    ));
                    entries.push((
                        NativeMenuItem::action(s.ctx_open_default, false),
                        Some(CtxAction::OpenDefault(path.clone())),
                    ));
                    entries.push((
                        NativeMenuItem::action(s.ctx_reveal_folder, false),
                        Some(CtxAction::RevealFolder(path)),
                    ));
                }

                let menu_items: Vec<NativeMenuItem> =
                    entries.iter().map(|(it, _)| it.clone()).collect();
                let Some(chosen) = native_platform().show_popup_menu(raw_hwnd, &menu_items) else {
                    return;
                };
                let Some((_, Some(action))) = entries.into_iter().nth(chosen) else {
                    return;
                };

                match action {
                    CtxAction::CopySelection => {
                        entity_ctx.update(cx, |this, cx| this.copy_selected_text(window, cx));
                    }
                    CtxAction::SelectAll => {
                        entity_ctx.update(cx, |this, cx| {
                            this.on_select_all_text(&SelectAllText, window, cx);
                        });
                    }
                    CtxAction::CopyAll => {
                        entity_ctx.update(cx, |this, cx| this.copy_current(Some(window), cx));
                    }
                    CtxAction::CopyGrid(mode) => {
                        entity_ctx.update(cx, |this, cx| this.copy_grid_selection(mode, cx));
                    }
                    CtxAction::Plugin(target) => {
                        entity_ctx.update(cx, |this, cx| {
                            this.dispatch_event(target, active_target, window, cx);
                        });
                    }
                    CtxAction::CopyPath(p) => {
                        entity_ctx.update(cx, |this, cx| this.copy_path_to_clipboard(&p, cx));
                    }
                    CtxAction::OpenDefault(p) => {
                        let _ = native_platform().open_with_default(&p);
                        entity_ctx.update(cx, |this, cx| {
                            if !this.prefs.pinned {
                                this.dismiss_or_hide(window, cx);
                            }
                        });
                    }
                    CtxAction::RevealFolder(p) => {
                        reveal_in_folder(&p);
                    }
                }
            });

        panes.push(WorkspacePane::center(
            "center",
            center_with_menu.into_any_element(),
        ));

        // 3. Optional standardized Right Inspector sidebar
        if self.prefs.show_spotter {
            let insp_w = self.pane_width(PANE_INSPECTOR, 260.0);
            panes.push(WorkspacePane::right_sidebar(
                PANE_INSPECTOR,
                insp_w,
                210.0,
                420.0,
                self.render_inspector(cx),
            ));
        }

        let entity_res = cx.entity().clone();
        render_framed_workspace(
            FrameStyle::Unified,
            panes,
            self.active_resize.as_ref().map(|r| r.pane_id.as_str()),
            move |pane_id, start_w, min_w, max_w, side, start_x, _, cx| {
                entity_res.update(cx, |this, cx| {
                    this.active_resize = Some(ActivePaneResize {
                        pane_id,
                        start_x,
                        start_width: start_w,
                        min_width: min_w,
                        max_width: max_w,
                        side,
                    });
                    cx.notify();
                });
            },
            cx,
        )
    }
}

struct EmbeddedSlotRef<'a> {
    depth: usize,
    slot_id: &'a str,
    title_override: Option<&'a str>,
}

fn render_embedded_slot_islands_at(
    viewer: &GlimpseViewer,
    slot: EmbeddedSlotRef<'_>,
    callbacks: &UiRenderCallbacks,
    pending_hl_out: &RefCell<Vec<PendingHighlightSlice>>,
    cx: &App,
) -> (Option<WorkspacePane>, AnyElement) {
    let EmbeddedSlotRef {
        depth,
        slot_id,
        title_override,
    } = slot;
    let s = viewer.locale.strings();
    let muted = cx.theme().muted_foreground;

    let Some(emb) = viewer.embedded_stack.get(depth) else {
        return (
            None,
            div()
                .flex()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child(s.loading_preview)
                .into_any_element(),
        );
    };

    if emb.slot_id != slot_id || emb.loading {
        let name = title_override.unwrap_or("…");
        return (
            None,
            div()
                .flex()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .text_sm()
                .text_color(muted)
                .child(format!("{} {name}", s.loading_preview))
                .into_any_element(),
        );
    }

    if let Some(err) = &emb.error {
        let is_sys = err.source.is_system_blocked();
        let err_color = Hsla::from(rgb(if is_sys {
            if viewer.dark_mode { 0xFBBF24 } else { 0xD97706 }
        } else if viewer.dark_mode {
            0xF87171
        } else {
            0xDC2626
        }));
        return (
            None,
            div()
                .flex()
                .flex_col()
                .flex_1()
                .size_full()
                .items_center()
                .justify_center()
                .gap_2()
                .p_6()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(err_color)
                        .child(if is_sys {
                            s.error_system_blocked_title
                        } else {
                            s.unable_to_preview
                        }),
                )
                .child(
                    div()
                        .max_w(px(460.0))
                        .text_xs()
                        .text_color(muted)
                        .child(err.summary.clone()),
                )
                .into_any_element(),
        );
    }

    let Some(child_view) = emb.view.as_ref() else {
        return (None, div().into_any_element());
    };

    let doc_start = ((depth + 1) as u64) * 50_000;
    let env = viewer.build_render_env(&emb.surface, callbacks, None, None, doc_start);

    // If this leaf container declared a `Split` with an inactive `EmbeddedPreview` right pane,
    // render its `left` listing full-width cleanly instead of an empty half-pane.
    let render_root = match &child_view.body {
        UiNode::Split { left, right, .. }
            if matches!(right.as_ref(), UiNode::EmbeddedPreview { .. }) =>
        {
            left.as_ref()
        }
        other => other,
    };

    let body_el = render_ui_node(render_root, &env, cx);
    let hl = env.pending_hl_slices.into_inner();
    if !hl.is_empty() {
        pending_hl_out.borrow_mut().extend(hl);
    }

    // Elevate any standardized `left_sidebar` contributed by the embedded plugin (e.g. Markdown
    // TOC or PDF thumbnails) into its own independent floating WorkspacePane!
    let sb_pane = if let Some(sb) = &child_view.left_sidebar
        && emb.surface.sidebar_open.unwrap_or(sb.default_open)
    {
        let sb_env =
            viewer.build_render_env(&emb.surface, callbacks, None, None, doc_start + 10_000);
        let sb_body = render_ui_node(&sb.body, &sb_env, cx);
        let mut sb_col = div()
            .flex()
            .flex_col()
            .flex_1()
            .size_full()
            .min_h(px(0.0))
            .overflow_hidden();
        if let Some(title) = &sb.title {
            sb_col = sb_col.child(
                panel_header(cx).child(
                    div()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(muted)
                        .truncate()
                        .child(title.clone()),
                ),
            );
        }
        sb_col = sb_col.child(sb_body);

        let pane_id = format!("emb{depth}-{}", sb.id);
        let default_w = sb.default_width.min(210.0).max(sb.min_width);
        let width = viewer.pane_width(&pane_id, default_w);
        Some(WorkspacePane::left_sidebar(
            pane_id,
            width,
            sb.min_width,
            sb.max_width,
            sb_col.into_any_element(),
        ))
    } else {
        None
    };

    (sb_pane, body_el)
}
