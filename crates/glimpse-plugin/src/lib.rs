pub mod installer;
pub mod package_preview;
#[cfg(feature = "runtime")]
pub mod runtime;

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Result;
#[cfg(feature = "runtime")]
use glimpse_core::{CancelToken, PluginView, RenderContext, cap};
use glimpse_core::{CapabilityDecl, FileProbe, PluginManifest, PreviewErrorInfo};
#[cfg(feature = "runtime")]
use tracing::{debug, warn};

pub use glimpse_core::default_plugins_dir;
pub use installer::{inspect_package, install_package, uninstall_plugin};
pub use package_preview::build_plugin_package_view;
#[cfg(feature = "runtime")]
pub use runtime::{CapabilityBusCallbacks, PluginHost, PluginLifecycleHook};

/// A discovered plugin installed inside the unified plugins directory.
#[derive(Debug, Clone)]
pub struct InstalledPlugin {
    pub manifest: PluginManifest,
    pub root_dir: PathBuf,
    pub enabled: bool,
}

impl InstalledPlugin {
    pub fn entry_path(&self) -> PathBuf {
        self.root_dir.join(self.manifest.resolved_entry().as_ref())
    }
}

/// Maximum nested cross-plugin capability call depth (prevents runaway recursion & deadlocks).
#[cfg(feature = "runtime")]
const MAX_CAPABILITY_CALL_DEPTH: usize = 4;

/// Typed error carrying structured [`PreviewErrorInfo`] attributed to a specific plugin.
#[derive(Debug)]
pub struct PluginInvocationError {
    pub info: PreviewErrorInfo,
}

impl std::fmt::Display for PluginInvocationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.info.summary)
    }
}

impl std::error::Error for PluginInvocationError {}

/// Extracts structured plugin error attribution from an `anyhow::Error` chain, if present.
pub fn extract_plugin_error(err: &anyhow::Error) -> Option<&PreviewErrorInfo> {
    err.downcast_ref::<PluginInvocationError>().map(|e| &e.info)
}

#[cfg(feature = "runtime")]
std::thread_local! {
    /// Active `(plugin_id, capability)` call stack on the current worker thread to enforce
    /// recursion depth bounds and cycle detection across cross-plugin capability calls.
    static CAPABILITY_STACK: std::cell::RefCell<Vec<(String, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(feature = "runtime")]
struct CapabilityStackGuard;

#[cfg(feature = "runtime")]
impl Drop for CapabilityStackGuard {
    fn drop(&mut self) {
        CAPABILITY_STACK.with(|s| {
            s.borrow_mut().pop();
        });
    }
}

/// Result returned from [`PluginRegistry::dispatch`].
#[cfg(feature = "runtime")]
#[derive(Debug)]
pub enum DispatchOutcome {
    View(Box<PluginView>),
    Effects {
        effects: Vec<glimpse_core::HostEffect>,
        session_state: Option<String>,
    },
}

/// Result returned from [`PluginRegistry::open_with_fallback_raw`].
#[cfg(feature = "runtime")]
#[derive(Debug)]
pub enum OpenRawOutcome {
    /// Raw C-ABI v2 wire payload ready for direct `GW02` passthrough without deserialization.
    RawNativeView(Vec<u8>),
    /// Structured [`PluginView`] produced after redirect/surface/contributor processing or fallback.
    View(Box<PluginView>),
}

/// Parameters for [`PluginRegistry::dispatch`].
#[cfg(feature = "runtime")]
pub struct DispatchArgs<'a> {
    pub plugin_id: &'a str,
    pub path: &'a Path,
    pub session_state: Option<String>,
    pub event_id: &'a str,
    pub payload: Option<String>,
    pub ctx: &'a RenderContext,
}

/// Mtime-cached host-owned [`glimpse_core::PluginPrefsStore`] so worker processes reflect live
/// preference edits from `glimpse-viewer` with a single `stat()` check and zero extra IPC.
#[cfg(feature = "runtime")]
#[derive(Debug, Default)]
struct CachedPluginPrefs {
    mtime: Option<std::time::SystemTime>,
    store: glimpse_core::PluginPrefsStore,
}

/// Optional host-supplied built-in capability fallback invoked when no external plugin provides a
/// capability (e.g. built-in 30-language `text.highlight` fallback when `dev.glimpse.highlight`
/// is not installed).
#[cfg(feature = "runtime")]
pub type BuiltinCapabilityFallback =
    std::sync::Arc<dyn Fn(&str, &serde_json::Value) -> Option<serde_json::Value> + Send + Sync>;

/// Discovers and routes installed Glimpse v2 plugins purely by declarative `[[capabilities]]`.
#[derive(Default)]
pub struct PluginRegistry {
    plugins: Vec<InstalledPlugin>,
    #[cfg(feature = "runtime")]
    prefs_cache: std::sync::Mutex<CachedPluginPrefs>,
    #[cfg(feature = "runtime")]
    builtin_cap_fallback: Option<BuiltinCapabilityFallback>,
}

impl std::fmt::Debug for PluginRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PluginRegistry")
            .field("plugins", &self.plugins)
            .finish()
    }
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Loads plugins exclusively from the single unified plugins directory (`default_plugins_dir()`).
    pub fn load_default() -> Self {
        let mut registry = Self::new();
        let _ = registry.scan_dir(default_plugins_dir());
        registry
    }

    /// Installs an optional built-in capability fallback used strictly when no external plugin
    /// declares the requested capability.
    #[cfg(feature = "runtime")]
    pub fn set_builtin_capability_fallback(&mut self, cb: BuiltinCapabilityFallback) {
        self.builtin_cap_fallback = Some(cb);
    }

    /// Returns the isolated host-managed preferences belonging strictly to `plugin_id`.
    #[cfg(feature = "runtime")]
    fn prefs_for_plugin(&self, plugin_id: &str) -> std::collections::BTreeMap<String, String> {
        let path = glimpse_core::PluginPrefsStore::prefs_path();
        let disk_mtime = fs::metadata(&path).and_then(|m| m.modified()).ok();
        let Ok(mut guard) = self.prefs_cache.lock() else {
            return glimpse_core::PluginPrefsStore::load_from(&path).for_plugin(plugin_id);
        };
        if guard.mtime != disk_mtime {
            guard.store = if disk_mtime.is_some() {
                glimpse_core::PluginPrefsStore::load_from(&path)
            } else {
                glimpse_core::PluginPrefsStore::default()
            };
            guard.mtime = disk_mtime;
        }
        guard.store.for_plugin(plugin_id)
    }

    /// Scans `dir` for `<plugin_id>/manifest.toml` subdirectories lazily without loading code.
    pub fn scan_dir(&mut self, dir: impl AsRef<Path>) -> Result<usize> {
        let dir = dir.as_ref();
        if !dir.is_dir() {
            return Ok(0);
        }
        let mut discovered = 0usize;
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let manifest_path = path.join("manifest.toml");
            if !manifest_path.is_file() {
                continue;
            }
            let raw = match fs::read_to_string(&manifest_path) {
                Ok(s) => s,
                Err(_) => continue,
            };
            let manifest = match PluginManifest::from_toml_str(&raw) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if self
                .plugins
                .iter()
                .any(|existing| existing.manifest.id == manifest.id)
            {
                continue;
            }
            let enabled = !glimpse_core::is_retired_builtin_plugin(&manifest.id);
            self.plugins.push(InstalledPlugin {
                manifest,
                root_dir: path,
                enabled,
            });
            discovered += 1;
        }
        self.plugins
            .sort_by(|a, b| a.manifest.id.cmp(&b.manifest.id));
        Ok(discovered)
    }

    pub fn list(&self) -> &[InstalledPlugin] {
        &self.plugins
    }

    pub fn find_by_id(&self, plugin_id: &str) -> Option<&InstalledPlugin> {
        self.plugins
            .iter()
            .find(|p| p.enabled && p.manifest.id == plugin_id)
    }

    /// Returns enabled `(plugin, capability)` pairs declaring `capability_name`, ordered by
    /// descending capability priority.
    pub fn providers_for<'a>(
        &'a self,
        capability_name: &'a str,
    ) -> Vec<(&'a InstalledPlugin, &'a CapabilityDecl)> {
        let mut matches: Vec<_> = self
            .plugins
            .iter()
            .filter(|p| p.enabled)
            .flat_map(|p| {
                p.manifest
                    .capabilities_named(capability_name)
                    .map(move |c| (p, c))
            })
            .collect();
        matches.sort_by_key(|(_, c)| std::cmp::Reverse(c.priority));
        matches
    }

    /// Returns `true` when at least one enabled plugin provides `capability_name`.
    pub fn has_capability(&self, capability_name: &str) -> bool {
        self.plugins.iter().any(|p| {
            p.enabled
                && p.manifest
                    .capabilities
                    .iter()
                    .any(|c| c.name == capability_name)
        })
    }

    /// Matches enabled plugins providing `capability_name` for filesystem `probe`, ordered by priority.
    pub fn match_for_probe<'a>(
        &'a self,
        probe: &FileProbe,
        capability_name: &'a str,
    ) -> Vec<(&'a InstalledPlugin, &'a CapabilityDecl)> {
        let mut matches: Vec<_> = self
            .providers_for(capability_name)
            .into_iter()
            .filter(|(_, decl)| decl.matches_probe(probe))
            .collect();
        matches.sort_by_key(|(_, c)| std::cmp::Reverse(c.priority));
        matches
    }

    /// Builds a [`CapabilityBusCallbacks`] wiring cross-plugin capability calls back into this
    /// registry with cycle detection and depth guarding, forwarding the active [`RenderContext`].
    #[cfg(feature = "runtime")]
    fn invoke_plugin_with_bus(
        &self,
        host: &PluginHost,
        plugin: &InstalledPlugin,
        request: &glimpse_plugin_sdk::PluginRequest,
        ctx: &RenderContext,
        cancel: &CancelToken,
    ) -> Result<glimpse_plugin_sdk::PluginResponse> {
        let call_cb = |cap_name: &str, req_bytes: &[u8]| -> Result<Option<Vec<u8>>, String> {
            let payload: serde_json::Value = if req_bytes.is_empty() {
                serde_json::Value::Null
            } else {
                serde_json::from_slice(req_bytes)
                    .map_err(|e| format!("invalid capability JSON payload for `{cap_name}`: {e}"))?
            };
            match self.call_capability(host, cap_name, None, payload, ctx, cancel) {
                Ok(Some(val)) => serde_json::to_vec(&val)
                    .map(Some)
                    .map_err(|e| e.to_string()),
                Ok(None) => Ok(None),
                Err(err) => Err(format!("{err:#}")),
            }
        };
        let has_cb = |cap_name: &str| -> bool {
            self.has_capability(cap_name)
                || (self.builtin_cap_fallback.is_some() && cap_name == cap::TEXT_HIGHLIGHT)
        };
        let bus = CapabilityBusCallbacks {
            call_capability: &call_cb,
            has_capability: &has_cb,
        };
        host.invoke_with_bus(plugin, request, Some(&bus), cancel)
    }

    /// Invokes a shared capability on the Capability Bus (`capability`, optional explicit
    /// `plugin_id`), enforcing `MAX_CAPABILITY_CALL_DEPTH` and cycle detection.
    #[cfg(feature = "runtime")]
    pub fn call_capability(
        &self,
        host: &PluginHost,
        capability: &str,
        explicit_plugin_id: Option<&str>,
        payload: serde_json::Value,
        ctx: &RenderContext,
        cancel: &CancelToken,
    ) -> Result<Option<serde_json::Value>> {
        if cancel.is_cancelled() {
            anyhow::bail!("capability `{capability}` cancelled");
        }

        let candidates: Vec<&InstalledPlugin> = if let Some(pid) = explicit_plugin_id {
            self.find_by_id(pid)
                .filter(|p| p.manifest.capabilities.iter().any(|c| c.name == capability))
                .into_iter()
                .collect()
        } else {
            self.providers_for(capability)
                .into_iter()
                .map(|(p, _)| p)
                .collect()
        };

        if candidates.is_empty() {
            if explicit_plugin_id.is_none()
                && let Some(fallback) = &self.builtin_cap_fallback
                && let Some(out) = fallback(capability, &payload)
            {
                return Ok(Some(out));
            }
            return Ok(None);
        }

        let mut last_error: Option<anyhow::Error> = None;
        for plugin in candidates {
            let stack_check = CAPABILITY_STACK.with(|stack| {
                let mut s = stack.borrow_mut();
                if s.len() >= MAX_CAPABILITY_CALL_DEPTH {
                    return Err(anyhow::anyhow!(
                        "capability call depth limit ({MAX_CAPABILITY_CALL_DEPTH}) exceeded calling `{capability}`"
                    ));
                }
                if s.iter()
                    .any(|(pid, c)| pid == &plugin.manifest.id && c == capability)
                {
                    return Err(anyhow::anyhow!(
                        "capability cycle detected: `{}` -> `{capability}`",
                        plugin.manifest.id
                    ));
                }
                s.push((plugin.manifest.id.clone(), capability.to_string()));
                Ok(())
            });
            stack_check?;
            let _pop_guard = CapabilityStackGuard;

            let req = glimpse_plugin_sdk::PluginRequest::InvokeCapability {
                capability: capability.to_string(),
                payload: payload.clone(),
                context: ctx
                    .clone()
                    .with_plugin_dir(plugin.root_dir.to_string_lossy()),
            };

            match self.invoke_plugin_with_bus(host, plugin, &req, ctx, cancel) {
                Ok(glimpse_plugin_sdk::PluginResponse::Capability { payload }) => {
                    return Ok(Some(payload));
                }
                Ok(glimpse_plugin_sdk::PluginResponse::Error { message }) => {
                    let info = PreviewErrorInfo::from_plugin(
                        &plugin.manifest,
                        message.clone(),
                        format!(
                            "Plugin `{}` ({} v{}) failed capability `{capability}`:\n{message}",
                            plugin.manifest.name, plugin.manifest.id, plugin.manifest.version
                        ),
                    );
                    last_error = Some(PluginInvocationError { info }.into());
                }
                Ok(other) => {
                    let msg =
                        format!("unexpected response for capability `{capability}`: {other:?}");
                    let info = PreviewErrorInfo::from_plugin(&plugin.manifest, msg.clone(), msg);
                    last_error = Some(PluginInvocationError { info }.into());
                }
                Err(err) => {
                    let info = PreviewErrorInfo::from_plugin(
                        &plugin.manifest,
                        format!("Capability `{capability}` execution failed: {err}"),
                        format!("{err:#}"),
                    );
                    last_error = Some(PluginInvocationError { info }.into());
                }
            }
        }

        if let Some(err) = last_error {
            Err(err)
        } else {
            Ok(None)
        }
    }

    /// Opens `probe` via the highest-priority `preview.open` plugin strictly exceeding `min_priority`.
    #[cfg(feature = "runtime")]
    pub fn try_open(
        &self,
        host: &PluginHost,
        probe: &FileProbe,
        min_priority: i32,
        ctx: &RenderContext,
        cancel: &CancelToken,
    ) -> Result<Option<PluginView>> {
        let mut last_plugin_error: Option<anyhow::Error> = None;

        for (plugin, decl) in self.match_for_probe(probe, cap::PREVIEW_OPEN) {
            if decl.priority <= min_priority {
                continue;
            }
            let req = glimpse_plugin_sdk::PluginRequest::Open {
                path: probe.path.clone(),
                extension: probe.extension.clone(),
                mime: probe.mime.clone(),
                is_dir: probe.is_dir,
                context: ctx
                    .clone()
                    .with_plugin_dir(plugin.root_dir.to_string_lossy())
                    .with_plugin_prefs(self.prefs_for_plugin(&plugin.manifest.id)),
            };
            match self.invoke_plugin_with_bus(host, plugin, &req, ctx, cancel) {
                Ok(glimpse_plugin_sdk::PluginResponse::View { mut view }) => {
                    let entry = plugin.entry_path().to_string_lossy().into_owned();
                    view.resolve_surface_paths(&entry);
                    return Ok(Some(*view));
                }
                Ok(glimpse_plugin_sdk::PluginResponse::Error { message }) => {
                    debug!(
                        plugin = %plugin.manifest.id,
                        error = %message,
                        "preview.open plugin returned error; checking lower-priority providers"
                    );
                    let info = PreviewErrorInfo::from_plugin(
                        &plugin.manifest,
                        message.clone(),
                        format!(
                            "Plugin `{}` ({} v{}) failed while opening `{}`:\n{message}",
                            plugin.manifest.name,
                            plugin.manifest.id,
                            plugin.manifest.version,
                            probe.file_name
                        ),
                    )
                    .with_probe(probe);
                    last_plugin_error = Some(PluginInvocationError { info }.into());
                }
                Ok(other) => {
                    let msg = format!("unexpected response from preview.open: {other:?}");
                    let info = PreviewErrorInfo::from_plugin(&plugin.manifest, msg.clone(), msg)
                        .with_probe(probe);
                    last_plugin_error = Some(PluginInvocationError { info }.into());
                }
                Err(err) => {
                    warn!(
                        plugin = %plugin.manifest.id,
                        error = %err,
                        "preview.open plugin runtime execution failed"
                    );
                    let info = PreviewErrorInfo::from_plugin(
                        &plugin.manifest,
                        format!("Plugin execution failed: {err}"),
                        format!("{err:#}"),
                    )
                    .with_probe(probe);
                    last_plugin_error = Some(PluginInvocationError { info }.into());
                }
            }
        }

        if let Some(err) = last_plugin_error {
            return Err(err);
        }
        Ok(None)
    }

    /// Dispatches an interactive UI event to a specific plugin (`Open`/`Dispatch` session loop).
    #[cfg(feature = "runtime")]
    pub fn dispatch(
        &self,
        host: &PluginHost,
        args: DispatchArgs<'_>,
        cancel: &CancelToken,
    ) -> Result<DispatchOutcome> {
        let DispatchArgs {
            plugin_id,
            path,
            session_state,
            event_id,
            payload,
            ctx,
        } = args;
        let Some(plugin) = self.find_by_id(plugin_id) else {
            anyhow::bail!("plugin `{plugin_id}` is not installed or enabled");
        };
        let req = glimpse_plugin_sdk::PluginRequest::Dispatch {
            path: path.to_path_buf(),
            session_state,
            event_id: event_id.to_string(),
            payload,
            context: ctx
                .clone()
                .with_plugin_dir(plugin.root_dir.to_string_lossy())
                .with_plugin_prefs(self.prefs_for_plugin(&plugin.manifest.id)),
        };
        match self.invoke_plugin_with_bus(host, plugin, &req, ctx, cancel) {
            Ok(glimpse_plugin_sdk::PluginResponse::View { mut view }) => {
                let entry = plugin.entry_path().to_string_lossy().into_owned();
                view.resolve_surface_paths(&entry);
                if let Ok(probe) = FileProbe::from_path(path) {
                    self.aggregate_chrome_and_inspectors(host, &probe, &mut view, ctx, cancel);
                }
                Ok(DispatchOutcome::View(view))
            }
            Ok(glimpse_plugin_sdk::PluginResponse::Effects {
                effects,
                session_state,
            }) => Ok(DispatchOutcome::Effects {
                effects,
                session_state,
            }),
            Ok(glimpse_plugin_sdk::PluginResponse::Error { message }) => {
                let info =
                    PreviewErrorInfo::from_plugin(&plugin.manifest, message.clone(), message)
                        .with_path(path);
                Err(PluginInvocationError { info }.into())
            }
            Ok(other) => {
                let msg = format!("unexpected response from Dispatch `{event_id}`: {other:?}");
                let info = PreviewErrorInfo::from_plugin(&plugin.manifest, msg.clone(), msg)
                    .with_path(path);
                Err(PluginInvocationError { info }.into())
            }
            Err(err) => {
                let info = PreviewErrorInfo::from_plugin(
                    &plugin.manifest,
                    format!("Plugin dispatch `{event_id}` failed: {err}"),
                    format!("{err:#}"),
                )
                .with_path(path);
                Err(PluginInvocationError { info }.into())
            }
        }
    }

    /// Full microkernel open pipeline:
    /// 1. Matches highest-priority `preview.open` plugin (falling back to built-in `.glimpseplugin`
    ///    package inspection or universal Hex/Info fallback).
    /// 2. Follows `view.redirect_path` up to `max_redirects`.
    /// 3. Aggregates matching `inspector.extract` and `chrome.contribute` plugins cleanly.
    #[cfg(feature = "runtime")]
    pub fn open_with_fallback(
        &self,
        host: &PluginHost,
        path: &Path,
        max_redirects: u8,
        ctx: &RenderContext,
        cancel: &CancelToken,
    ) -> Result<(FileProbe, PluginView)> {
        let mut current: PathBuf = path.to_path_buf();
        for _ in 0..=max_redirects {
            let probe = FileProbe::from_path(&current)?;
            let is_plugin_pkg =
                !probe.is_dir && probe.extension.as_deref() == Some("glimpseplugin");
            let min_priority = if is_plugin_pkg { 95 } else { i32::MIN };

            let mut view = match self.try_open(host, &probe, min_priority, ctx, cancel)? {
                Some(v) => v,
                None if is_plugin_pkg => {
                    let locale = glimpse_core::Locale::from_tag(&ctx.locale)
                        .unwrap_or(glimpse_core::Locale::En);
                    crate::package_preview::build_plugin_package_view(&probe, locale, cancel)?
                }
                None => glimpse_core::build_hex_fallback_view(&probe, cancel)?,
            };

            if let Some(target) = view.redirect_path.take() {
                current = target;
                continue;
            }

            self.aggregate_chrome_and_inspectors(host, &probe, &mut view, ctx, cancel);
            return Ok((probe, view));
        }

        let probe = FileProbe::from_path(&current)?;
        let view = glimpse_core::build_hex_fallback_view(&probe, cancel)?;
        Ok((probe, view))
    }

    /// Returns whether any installed plugin may mutate a returned [`PluginView`] via
    /// `inspector.extract` or `chrome.contribute` for `probe`.
    #[cfg(feature = "runtime")]
    fn has_view_contributors(&self, probe: &FileProbe) -> bool {
        !self
            .match_for_probe(probe, cap::INSPECTOR_EXTRACT)
            .is_empty()
            || !self.providers_for(cap::CHROME_CONTRIBUTE).is_empty()
    }

    /// Raw zero-copy variant of [`Self::open_with_fallback`] used by `glimpse-worker`.
    ///
    /// When a native `preview.open` plugin returns a plain `PluginResponse::View` that requires no
    /// host mutation (`redirect_path`, `native_surface` path rewrite, or inspector/chrome
    /// contributors), returns the raw C-ABI v2 wire bytes directly so `glimpse-worker` forwards
    /// them to `glimpse-viewer` with zero `PluginView` deserialization or re-serialization.
    #[cfg(feature = "runtime")]
    pub fn open_with_fallback_raw(
        &self,
        host: &PluginHost,
        path: &Path,
        max_redirects: u8,
        ctx: &RenderContext,
        cancel: &CancelToken,
        can_passthrough: impl Fn(&[u8]) -> bool,
    ) -> Result<OpenRawOutcome> {
        let probe = FileProbe::from_path(path)?;
        let is_plugin_pkg = !probe.is_dir && probe.extension.as_deref() == Some("glimpseplugin");
        if !is_plugin_pkg && !self.has_view_contributors(&probe) {
            let candidates = self.match_for_probe(&probe, cap::PREVIEW_OPEN);
            if let Some((plugin, _)) = candidates.first() {
                let req = glimpse_plugin_sdk::PluginRequest::Open {
                    path: probe.path.clone(),
                    extension: probe.extension.clone(),
                    mime: probe.mime.clone(),
                    is_dir: probe.is_dir,
                    context: ctx
                        .clone()
                        .with_plugin_dir(plugin.root_dir.to_string_lossy())
                        .with_plugin_prefs(self.prefs_for_plugin(&plugin.manifest.id)),
                };
                let call_cb =
                    |cap_name: &str, req_bytes: &[u8]| -> Result<Option<Vec<u8>>, String> {
                        let payload: serde_json::Value = if req_bytes.is_empty() {
                            serde_json::Value::Null
                        } else {
                            serde_json::from_slice(req_bytes).map_err(|e| {
                                format!("invalid capability JSON payload for `{cap_name}`: {e}")
                            })?
                        };
                        match self.call_capability(host, cap_name, None, payload, ctx, cancel) {
                            Ok(Some(val)) => serde_json::to_vec(&val)
                                .map(Some)
                                .map_err(|e| e.to_string()),
                            Ok(None) => Ok(None),
                            Err(err) => Err(format!("{err:#}")),
                        }
                    };
                let has_cb = |cap_name: &str| -> bool {
                    self.has_capability(cap_name)
                        || (self.builtin_cap_fallback.is_some() && cap_name == cap::TEXT_HIGHLIGHT)
                };
                let bus = CapabilityBusCallbacks {
                    call_capability: &call_cb,
                    has_capability: &has_cb,
                };
                if let Ok(wire) = host.invoke_native_raw_with_bus(plugin, &req, Some(&bus), cancel)
                    && can_passthrough(&wire)
                {
                    return Ok(OpenRawOutcome::RawNativeView(wire));
                }
            }
        }
        let (_, view) = self.open_with_fallback(host, path, max_redirects, ctx, cancel)?;
        Ok(OpenRawOutcome::View(Box::new(view)))
    }

    /// Queries all matching `inspector.extract` and `chrome.contribute` plugins and merges their
    /// standardized Chrome / Inspector contributions into `view`.
    #[cfg(feature = "runtime")]
    fn aggregate_chrome_and_inspectors(
        &self,
        host: &PluginHost,
        probe: &FileProbe,
        view: &mut PluginView,
        ctx: &RenderContext,
        cancel: &CancelToken,
    ) {
        // 1. Inspector plugins (`inspector.extract`)
        let inspector_matches = self.match_for_probe(probe, cap::INSPECTOR_EXTRACT);
        if !inspector_matches.is_empty() {
            let req_payload = serde_json::to_value(glimpse_core::InspectorExtractRequest {
                path: probe.path.clone(),
            })
            .unwrap_or(serde_json::Value::Null);
            for (plugin, _) in inspector_matches {
                if cancel.is_cancelled() {
                    break;
                }
                if let Ok(Some(val)) = self.call_capability(
                    host,
                    cap::INSPECTOR_EXTRACT,
                    Some(&plugin.manifest.id),
                    req_payload.clone(),
                    ctx,
                    cancel,
                ) && let Ok(resp) =
                    serde_json::from_value::<glimpse_core::InspectorExtractResponse>(val)
                {
                    view.inspector_sections.extend(resp.sections);
                }
            }
        }
        view.inspector_sections
            .sort_by_key(|s| std::cmp::Reverse(s.priority));

        // 2. Chrome contributor plugins (`chrome.contribute` — generic across all widget primitives)
        let contrib_providers = self.providers_for(cap::CHROME_CONTRIBUTE);
        if !contrib_providers.is_empty() {
            let mut active_widgets = Vec::new();
            view.body.collect_widget_kinds(&mut active_widgets);

            let vt_info = view.body.find_virtual_text();
            let (lang_hint, file_name, virtual_text) = match vt_info {
                Some((node_id, content, lang, fname)) => {
                    let cap_end = content.floor_char_boundary(content.len().min(16 * 1024));
                    (
                        lang.map(str::to_string),
                        fname.to_string(),
                        Some(glimpse_core::VirtualTextContext {
                            node_id: node_id.to_string(),
                            language_hint: lang.map(str::to_string),
                            sample: content[..cap_end].to_string(),
                        }),
                    )
                }
                None => (None, probe.file_name.clone(), None),
            };
            let req_payload = serde_json::to_value(glimpse_core::ChromeContributeRequest {
                path: probe.path.clone(),
                file_name,
                extension: probe.extension.clone(),
                active_widgets,
                virtual_text,
            })
            .unwrap_or(serde_json::Value::Null);

            for (plugin, decl) in contrib_providers {
                if cancel.is_cancelled() {
                    break;
                }
                if plugin.manifest.id == view.plugin_id {
                    continue;
                }
                let matches_ext = decl.matches_extension_or_any(probe.extension.as_deref())
                    || lang_hint
                        .as_deref()
                        .is_some_and(|l| decl.matches_extension_or_any(Some(l)));
                if !matches_ext && !decl.extensions.is_empty() {
                    continue;
                }
                if let Ok(Some(val)) = self.call_capability(
                    host,
                    cap::CHROME_CONTRIBUTE,
                    Some(&plugin.manifest.id),
                    req_payload.clone(),
                    ctx,
                    cancel,
                ) && let Ok(resp) =
                    serde_json::from_value::<glimpse_core::ChromeContributeResponse>(val)
                {
                    view.header_items.extend(resp.header_items);
                    view.status_items.extend(resp.status_items);
                }
            }
        }
        view.status_items
            .sort_by_key(|s| std::cmp::Reverse(s.priority));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scans_v2_manifests_and_routes_by_capability_priority() {
        let dir = std::env::temp_dir().join(format!("glimpse-reg-v2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("p_low")).unwrap();
        fs::create_dir_all(dir.join("p_high")).unwrap();

        fs::write(
            dir.join("p_low/manifest.toml"),
            r#"
id = "community.low"
name = "Low"
version = "0.1.0"
runtime = "native"
entry = "liblow.so"

[[capabilities]]
name = "preview.open"
priority = 20
extensions = ["demo"]
"#,
        )
        .unwrap();

        fs::write(
            dir.join("p_high/manifest.toml"),
            r#"
id = "community.high"
name = "High"
version = "0.1.0"
runtime = "native"
entry = "libhigh.so"

[[capabilities]]
name = "preview.open"
priority = 90
extensions = ["demo"]
"#,
        )
        .unwrap();

        let target = dir.join("sample.demo");
        fs::write(&target, b"hello").unwrap();
        let probe = FileProbe::from_path(&target).unwrap();

        let mut reg = PluginRegistry::new();
        assert_eq!(reg.scan_dir(&dir).unwrap(), 2);

        let matched = reg.match_for_probe(&probe, cap::PREVIEW_OPEN);
        assert_eq!(matched.len(), 2);
        assert_eq!(matched[0].0.manifest.id, "community.high");
        assert_eq!(matched[1].0.manifest.id, "community.low");

        // Retired official built-in plugins remain visible in `list()` for cleanup,
        // but are disabled automatically so they never shadow `glimpse-builtin`.
        fs::create_dir_all(dir.join("dev.glimpse.image")).unwrap();
        fs::write(
            dir.join("dev.glimpse.image/manifest.toml"),
            r#"
id = "dev.glimpse.image"
name = "Legacy Image"
version = "1.0.0-alpha.9"
runtime = "native"
entry = "libimg.so"

[[capabilities]]
name = "preview.open"
priority = 100
extensions = ["demo"]
"#,
        )
        .unwrap();
        let mut reg2 = PluginRegistry::new();
        assert_eq!(reg2.scan_dir(&dir).unwrap(), 3);
        assert_eq!(reg2.list().len(), 3);
        assert!(reg2.find_by_id("dev.glimpse.image").is_none());
        let matched2 = reg2.match_for_probe(&probe, cap::PREVIEW_OPEN);
        assert_eq!(matched2.len(), 2);
        assert!(
            matched2
                .iter()
                .all(|(p, _)| p.manifest.id != "dev.glimpse.image")
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "runtime")]
    #[test]
    fn preserves_plugin_error_attribution_on_open_failure() {
        let dir = std::env::temp_dir().join(format!("glimpse-err-v2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("broken")).unwrap();

        fs::write(
            dir.join("broken/manifest.toml"),
            r#"
id = "community.broken"
name = "Broken Plugin"
version = "0.2.0"
repository = "https://github.com/example/broken"
runtime = "native"
entry = "missing_binary.so"

[[capabilities]]
name = "preview.open"
priority = 90
extensions = ["brk"]
"#,
        )
        .unwrap();

        let target = dir.join("file.brk");
        fs::write(&target, b"hello").unwrap();

        let mut reg = PluginRegistry::new();
        reg.scan_dir(&dir).unwrap();
        let host = PluginHost::new();

        let err = reg
            .open_with_fallback(
                &host,
                &target,
                2,
                &RenderContext::default(),
                &CancelToken::new(),
            )
            .expect_err("broken plugin failure must surface with attribution");
        let info = extract_plugin_error(&err).expect("must preserve PluginInvocationError");
        assert!(matches!(
            &info.source,
            glimpse_core::ErrorSource::Plugin { id, repository: Some(repo), .. }
                if id == "community.broken" && repo == "https://github.com/example/broken"
        ));

        let _ = fs::remove_dir_all(&dir);
    }
}
