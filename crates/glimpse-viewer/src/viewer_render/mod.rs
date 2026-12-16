mod header;
mod inspector;
mod status_bar;
mod toolbars;
mod workspace;

use std::rc::Rc;

use glimpse_ui::*;

use crate::{
    state::{GlimpseViewer, LightboxMedia},
    ui_runtime::{
        media_stage::{
            LightboxProps, LightboxToolbarActions, MediaStageCallbacks, PreparedMediaSurface,
            render_lightbox_overlay,
        },
        rich_table::{RichTableData, render_table_modal_overlay},
    },
    viewer_ops::open_url_or_path,
};

impl Render for GlimpseViewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(paint_err) = crate::crash_guard::take_pending_ui_error() {
            self.error_info = Some(paint_err);
            self.error_scroll_handle.set_offset(point(px(0.0), px(0.0)));
        }

        // Hidden standby or inside the brief 80ms pre-reveal grace window: skip layout/paint.
        if !self.visible || !self.reveal_window_shown {
            return div().size_full().into_any_element();
        }

        // Prepare pure-Rust SVGs & transformed raster images at exact zoom × DPI, and sync page flows.
        self.ensure_media_surfaces_prepared(window, cx);
        self.sync_page_flows(window);

        // Zero-flash post-present reveal on Windows (DWMWA_CLOAK=1 -> Frame 1 presented -> uncloak).
        if let Some(reveal_gen) = self.pending_reveal_gen.take() {
            let entity = cx.entity().clone();
            window.on_next_frame(move |_, cx| {
                entity.update(cx, |this, _| {
                    this.finish_pending_uncloak(reveal_gen);
                });
            });
        }

        let header = self.render_header(window, cx);
        let show_search = self.search.show && self.can_search_active_view();
        let docked_tools = (show_search || self.goto_line.show)
            .then(|| self.render_docked_tool_strip(show_search, cx));
        let workspace = match crate::crash_guard::run_error_boundary(
            "glimpse-viewer::render",
            self.active_display_path().as_deref(),
            || self.render_main_workspace(window, cx),
        ) {
            Ok(el) => el,
            Err(err) => {
                self.error_info = Some(*err);
                self.render_main_workspace(window, cx)
            }
        };

        let mut root = quick_look_shell(cx)
            .id("glimpse-viewer-root")
            .key_context("GlimpseViewer")
            .track_focus(&self.focus_handle)
            .relative()
            .on_action(cx.listener(Self::on_input_escape))
            .on_action(cx.listener(Self::on_dismiss))
            .on_action(cx.listener(Self::on_space_dismiss))
            .on_action(cx.listener(Self::on_open_current))
            .on_action(cx.listener(Self::on_prev_file))
            .on_action(cx.listener(Self::on_next_file))
            .on_action(cx.listener(Self::on_toggle_search))
            .on_action(cx.listener(Self::on_goto_line))
            .on_action(cx.listener(Self::on_copy_current))
            .on_action(cx.listener(Self::on_select_all_text))
            .on_action(cx.listener(Self::on_toggle_spotter))
            .on_action(cx.listener(Self::on_toggle_pin))
            .on_action(cx.listener(Self::on_toggle_topmost))
            .on_action(cx.listener(Self::on_toggle_fullscreen))
            .on_action(cx.listener(Self::on_toggle_word_wrap))
            .on_action(cx.listener(Self::on_zoom_in))
            .on_action(cx.listener(Self::on_zoom_out))
            .on_action(cx.listener(Self::on_zoom_reset))
            .on_scroll(cx.listener(|this, _: &ScrollEvent, _, _| {
                this.mark_scroll_activity();
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    let mut closed = this.surface.open_select_id.take().is_some();
                    for emb in &mut this.embedded_stack {
                        closed |= emb.surface.open_select_id.take().is_some();
                    }
                    if closed {
                        cx.notify();
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                let left_pressed = ev.pressed_button == Some(MouseButton::Left);
                if let Some(resize) = &this.active_resize {
                    if left_pressed {
                        let next_w = resize.compute_width(ev.position.x.into());
                        this.pane_widths.insert(resize.pane_id.clone(), next_w);
                        this.maintenance_wake.notify();
                        cx.notify();
                    } else {
                        this.active_resize = None;
                        cx.notify();
                    }
                } else if left_pressed && this.has_virtual_scroll() {
                    // Scrollbar or minimap drags mutate scroll handles via mouse move.
                    this.mark_scroll_activity();
                }
                this.update_active_slider_drag(ev.position, left_pressed, window, cx);
                this.update_active_page_flow_drag(ev.position, left_pressed, cx);
                this.update_active_media_drags(ev.position, left_pressed, cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                    let changed = this.active_resize.take().is_some();
                    this.finish_active_slider_drag(Some(ev.position), window, cx);
                    if changed {
                        cx.notify();
                    }
                    this.end_all_page_flow_drags(cx);
                    this.end_all_media_drags(cx);
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseUpEvent, window, cx| {
                    let changed = this.active_resize.take().is_some();
                    this.finish_active_slider_drag(Some(ev.position), window, cx);
                    if changed {
                        cx.notify();
                    }
                    this.end_all_page_flow_drags(cx);
                    this.end_all_media_drags(cx);
                }),
            )
            .child(header);

        if let Some(tools) = docked_tools {
            root = root.child(tools);
        }

        root = root.child(workspace);

        let has_native_child =
            self.webview.is_visible() || self.native_surface.has_visible_child_view();

        if let Some(notice) = &self.status_notice {
            let notice_str = notice.clone();
            let pill = div()
                .id("glimpse-status-toast")
                .px_3()
                .py_1()
                .rounded_full()
                .bg(cx.theme().foreground.opacity(0.88))
                .text_xs()
                .text_color(cx.theme().background)
                .shadow_md()
                .cursor_pointer()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.status_notice = None;
                    cx.notify();
                }))
                .child(notice_str);

            if has_native_child {
                // Dock outside OS child-window z-order so WebView2 / WKWebView / mpv never hides it.
                root = root.child(
                    div()
                        .flex()
                        .flex_row()
                        .justify_end()
                        .flex_shrink_0()
                        .child(pill),
                );
            } else {
                root = root.child(pill.absolute().bottom(px(18.0)).right(px(18.0)));
            }
        }

        if let Some(lb) = &self.surface.lightbox {
            let surface = match &lb.media {
                LightboxMedia::Raster { image, transformed } => Some(match transformed {
                    Some((render_img, _)) => PreparedMediaSurface::Rendered(render_img, 0),
                    None => PreparedMediaSurface::Raster(image),
                }),
                LightboxMedia::Svg { rendered, .. } => {
                    rendered.as_ref().map(PreparedMediaSurface::VectorSlice)
                }
                LightboxMedia::Animated { anim, .. } => Some(PreparedMediaSurface::Rendered(
                    &anim.active,
                    anim.frame_index,
                )),
            };
            let caption = lb.caption.clone();
            let width = lb.width;
            let height = lb.height;
            let stage = lb.stage.clone();
            let transform = lb.transform;
            let checkerboard = lb.checkerboard;

            let e_w = cx.entity().clone();
            let e_p = cx.entity().clone();
            let e_d = cx.entity().clone();
            let e_m = cx.entity().clone();
            let e_u = cx.entity().clone();
            let e_zo = cx.entity().clone();
            let e_zr = cx.entity().clone();
            let e_zi = cx.entity().clone();
            let e_11 = cx.entity().clone();
            let e_rot = cx.entity().clone();
            let e_chk = cx.entity().clone();
            let e_cp = cx.entity().clone();
            let e_sv = cx.entity().clone();
            let e_cl = cx.entity().clone();

            let lb_el = render_lightbox_overlay(
                LightboxProps {
                    surface,
                    caption: &caption,
                    width,
                    height,
                    stage: &stage,
                    transform,
                    checkerboard,
                },
                MediaStageCallbacks {
                    on_wheel_zoom: Box::new(move |dir, pos, _, cx| {
                        e_w.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox {
                                let (ew, eh) = if lb.transform.swaps_axes() {
                                    (lb.height, lb.width)
                                } else {
                                    (lb.width, lb.height)
                                };
                                lb.stage.zoom_at(ew, eh, dir, Some(pos));
                                cx.notify();
                            }
                        });
                    }),
                    on_pinch_zoom: Box::new(move |factor, pos, _, cx| {
                        e_p.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox {
                                let (ew, eh) = if lb.transform.swaps_axes() {
                                    (lb.height, lb.width)
                                } else {
                                    (lb.width, lb.height)
                                };
                                lb.stage.zoom_by_factor(ew, eh, factor, Some(pos));
                                cx.notify();
                            }
                        });
                    }),
                    on_mouse_down: Box::new(move |pos, clicks, _, cx| {
                        e_d.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox {
                                if clicks >= 2 {
                                    lb.stage.reset();
                                } else {
                                    lb.stage.begin_drag(pos);
                                }
                                cx.notify();
                            }
                        });
                    }),
                    on_mouse_move: Box::new(move |pos, _, cx| {
                        e_m.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox
                                && lb.stage.update_drag(pos)
                            {
                                cx.notify();
                            }
                        });
                    }),
                    on_mouse_up: Box::new(move |_, cx| {
                        e_u.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox
                                && lb.stage.end_drag()
                            {
                                cx.notify();
                            }
                        });
                    }),
                },
                LightboxToolbarActions {
                    on_zoom_out: Box::new(move |_, cx| {
                        e_zo.update(cx, |this, cx| this.zoom_active_surface(-1, cx));
                    }),
                    on_reset: Box::new(move |_, cx| {
                        e_zr.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox {
                                lb.stage.reset();
                                lb.transform = Default::default();
                                cx.notify();
                            }
                        });
                    }),
                    on_zoom_in: Box::new(move |_, cx| {
                        e_zi.update(cx, |this, cx| this.zoom_active_surface(1, cx));
                    }),
                    on_one_to_one: Box::new(move |_, cx| {
                        e_11.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox {
                                lb.stage.toggle_one_to_one();
                                cx.notify();
                            }
                        });
                    }),
                    on_rotate_cw: Box::new(move |_, cx| {
                        e_rot.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox {
                                lb.transform.rotate_cw();
                                cx.notify();
                            }
                        });
                    }),
                    on_toggle_checkerboard: Box::new(move |_, cx| {
                        e_chk.update(cx, |this, cx| {
                            if let Some(lb) = &mut this.surface.lightbox {
                                lb.checkerboard = !lb.checkerboard;
                                cx.notify();
                            }
                        });
                    }),
                    on_copy: Box::new(move |_, cx| {
                        e_cp.update(cx, |this, cx| this.copy_lightbox_media(cx));
                    }),
                    on_save: Box::new(move |_, cx| {
                        e_sv.update(cx, |this, cx| this.save_lightbox_media(cx));
                    }),
                    on_close: Box::new(move |window, cx| {
                        e_cl.update(cx, |this, cx| this.close_lightbox(window, cx));
                    }),
                },
                self.locale.strings(),
                cx,
            );
            root = root.child(lb_el);
        }

        if let Some(modal) = &self.surface.table_modal {
            let open_url: crate::ui_runtime::rich_text::OpenUrlFn = Rc::new(|url, _, _| {
                open_url_or_path(&url);
            });
            let e_close = cx.entity().clone();
            let modal_el = render_table_modal_overlay(
                RichTableData {
                    headers: &modal.headers,
                    rows: &modal.rows,
                    alignments: &modal.alignments,
                },
                (&modal.h_scroll, &modal.v_scroll),
                &self.search.matcher,
                self.locale.strings(),
                &open_url,
                move |_, cx| {
                    e_close.update(cx, |this, cx| {
                        this.surface.table_modal = None;
                        cx.notify();
                    });
                },
                cx,
            );
            root = root.child(modal_el);
        }

        root.into_any_element()
    }
}
