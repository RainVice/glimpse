use std::sync::Arc;

use glimpse_core::{
    ContributorActionRequest, ContributorActionResponse, EventTarget, PluginView,
    VirtualTextSnapshot,
};
use gpui_kit::*;

use crate::{
    state::{BusyContributorJob, GlimpseViewer, SurfaceTarget, VirtualTextOverlay},
    ui_runtime::virtual_text::PreparedTextView,
    worker_client::{WorkerDispatchRequest, WorkerDispatchResult},
};

use super::surfaces::{find_virtual_text_by_id, find_virtual_text_hl_by_id};

struct ContributorDispatch {
    plugin_id: String,
    capability: String,
    action_id: String,
    payload: Option<String>,
    busy_label: Option<String>,
}

impl GlimpseViewer {
    /// Universal event dispatcher for ALL header items, status pills, buttons, rows, tabs, and menus.
    pub fn dispatch_event(
        &mut self,
        event_target: EventTarget,
        surface_target: SurfaceTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event_target {
            EventTarget::Host { effect } => {
                self.execute_host_effect(effect, surface_target, window, cx);
            }
            EventTarget::Plugin { event_id, payload } => {
                self.dispatch_plugin_event(surface_target, event_id, payload, window, cx);
            }
            EventTarget::Contributor {
                plugin_id,
                capability,
                action_id,
                payload,
                busy_label,
            } => {
                self.dispatch_contributor_event(
                    surface_target,
                    ContributorDispatch {
                        plugin_id,
                        capability,
                        action_id,
                        payload,
                        busy_label,
                    },
                    window,
                    cx,
                );
            }
        }
    }


    pub(super) fn dispatch_plugin_event(
        &mut self,
        target: SurfaceTarget,
        event_id: String,
        payload: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self.view_for(target) else {
            return;
        };
        let Some(path) = self.path_for(target) else {
            return;
        };
        let (plugin_id, session_state) = (v.plugin_id.clone(), v.session_state.clone());

        let worker = Arc::clone(&self.worker);
        let gen_id = self.decode_generation;
        let render_ctx = self.render_context();

        cx.spawn_in(window, async move |weak_self, cx| {
            let p_bg = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    worker.dispatch(WorkerDispatchRequest {
                        plugin_id: &plugin_id,
                        path: &p_bg,
                        session_state: session_state.as_deref(),
                        event_id: &event_id,
                        payload: payload.as_deref(),
                        context: &render_ctx,
                    })
                })
                .await;

            let _ = weak_self.update_in(cx, |this, window, cx| {
                if this.decode_generation != gen_id {
                    return;
                }
                match result {
                    Ok(WorkerDispatchResult::View(new_view)) => {
                        let arc_view: Arc<PluginView> = Arc::from(new_view);
                        match target {
                            SurfaceTarget::Root => {
                                this.apply_primary_view(arc_view, &path, window, cx);
                            }
                            SurfaceTarget::Embedded(depth) => {
                                this.apply_embedded_view(depth, arc_view, &path, window, cx);
                            }
                        }
                    }
                    Ok(WorkerDispatchResult::Effects {
                        effects,
                        session_state: next_session,
                    }) => {
                        if let Some(next_st) = next_session {
                            match target {
                                SurfaceTarget::Root => {
                                    if let Some(v) = &mut this.view {
                                        let mut cloned = (**v).clone();
                                        cloned.session_state = Some(next_st);
                                        *v = Arc::new(cloned);
                                    }
                                }
                                SurfaceTarget::Embedded(depth) => {
                                    if let Some(emb) = this.embedded_stack.get_mut(depth)
                                        && let Some(v) = &mut emb.view
                                    {
                                        let mut cloned = (**v).clone();
                                        cloned.session_state = Some(next_st);
                                        *v = Arc::new(cloned);
                                    }
                                }
                            }
                        }
                        for eff in effects {
                            this.execute_host_effect(eff, target, window, cx);
                        }
                    }
                    Err(err) => {
                        this.status_notice = Some(format!("Action failed: {err}"));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn dispatch_contributor_event(
        &mut self,
        target: SurfaceTarget,
        req: ContributorDispatch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ContributorDispatch {
            plugin_id,
            capability,
            action_id,
            payload,
            busy_label,
        } = req;
        let Some(view) = self.view_for(target).cloned() else {
            return;
        };
        let Some(target_path) = self.path_for(target) else {
            return;
        };

        let Some(surf) = self.surface_mut_for(target) else {
            return;
        };

        // 1. Instant 0 ms toggle if a reversible `VirtualTextOverlay` already exists for this action.
        let matching_vt_id = surf.virtual_texts.iter().find_map(|(id, vt)| {
            vt.overlay.as_ref().and_then(|ov| {
                (ov.plugin_id == plugin_id && ov.action_id == action_id && !ov.content.is_empty())
                    .then(|| id.clone())
            })
        });
        if let Some(node_id) = matching_vt_id {
            let search = self.search.matcher.clone();
            let raw_orig = find_virtual_text_by_id(&view.body, &node_id)
                .map(|(_, content, _, _)| content.to_string());
            let orig_hl = find_virtual_text_hl_by_id(&view.body, &node_id);
            let surf = self.surface_mut_for(target).unwrap();
            if let Some(vt) = surf.virtual_texts.get_mut(&node_id)
                && let Some(ov) = &mut vt.overlay
            {
                ov.enabled = !ov.enabled;
                vt.viewport_hl_cache.clear();
                vt.viewport_hl_inflight.clear();
                if ov.enabled {
                    vt.prepared = Some(PreparedTextView::build(
                        &ov.content,
                        ov.highlighted_lines.as_deref(),
                        &search,
                    ));
                } else if let Some(raw) = raw_orig {
                    vt.prepared = Some(PreparedTextView::build(&raw, orig_hl, &search));
                }
            }
            self.refresh_search_matches();
            cx.notify();
            return;
        }

        // Prevent duplicate concurrent contributor calls on the same surface.
        if surf.busy_contributor.is_some() {
            return;
        }
        surf.busy_contributor = Some(BusyContributorJob {
            plugin_id: plugin_id.clone(),
            action_id: action_id.clone(),
            busy_label,
        });
        cx.notify();

        let file_name = target_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let virtual_text =
            view.body
                .find_virtual_text()
                .map(
                    |(node_id, content, lang_hint, vt_fname)| VirtualTextSnapshot {
                        node_id: node_id.to_string(),
                        content: content.to_string(),
                        language_hint: lang_hint.map(str::to_string),
                        file_name: vt_fname.to_string(),
                    },
                );

        let req = ContributorActionRequest {
            action_id: action_id.clone(),
            path: target_path.clone(),
            file_name,
            payload,
            virtual_text,
        };

        let worker = Arc::clone(&self.worker);
        let gen_id = self.decode_generation;
        let pid_bg = plugin_id.clone();
        let cap_bg = capability.clone();
        let render_ctx = self.render_context();

        cx.spawn_in(window, async move |weak_self, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let req_json = serde_json::to_string(&req)?;
                    let resp_json = worker
                        .call_capability(&cap_bg, Some(&pid_bg), &req_json, &render_ctx)?
                        .ok_or_else(|| {
                            anyhow::anyhow!("capability provider `{pid_bg}` unavailable")
                        })?;
                    let resp: ContributorActionResponse = serde_json::from_str(&resp_json)?;
                    Ok::<_, anyhow::Error>(resp)
                })
                .await;

            let _ = weak_self.update_in(cx, |this, window, cx| {
                if this.decode_generation != gen_id {
                    return;
                }
                if let Some(sf) = this.surface_mut_for(target) {
                    sf.busy_contributor = None;
                }

                match result {
                    Ok(ContributorActionResponse::ReplaceVirtualText {
                        node_id,
                        content,
                        highlighted_lines,
                        active_label,
                    }) => {
                        let search = this.search.matcher.clone();
                        if let Some(vt) = this
                            .surface_mut_for(target)
                            .map(|s| s.virtual_texts.entry(node_id).or_default())
                        {
                            vt.viewport_hl_cache.clear();
                            vt.viewport_hl_inflight.clear();
                            vt.prepared = Some(PreparedTextView::build(
                                &content,
                                highlighted_lines.as_deref(),
                                &search,
                            ));
                            vt.overlay = Some(VirtualTextOverlay {
                                plugin_id,
                                capability,
                                action_id,
                                enabled: true,
                                content,
                                highlighted_lines,
                                active_label,
                            });
                        }
                        this.refresh_search_matches();
                        cx.notify();
                    }
                    Ok(ContributorActionResponse::ReplaceView { view: new_view }) => {
                        let arc_view: Arc<PluginView> = Arc::from(new_view);
                        match target {
                            SurfaceTarget::Root => {
                                this.apply_primary_view(arc_view, &target_path, window, cx);
                            }
                            SurfaceTarget::Embedded(depth) => {
                                this.apply_embedded_view(depth, arc_view, &target_path, window, cx);
                            }
                        }
                    }
                    Ok(ContributorActionResponse::Effects { effects }) => {
                        for eff in effects {
                            this.execute_host_effect(eff, target, window, cx);
                        }
                        cx.notify();
                    }
                    Err(err) => {
                        this.status_notice = Some(format!(
                            "{}: {err}",
                            this.locale.strings().toast_action_failed
                        ));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

}
