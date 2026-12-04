use std::{
    ffi::c_void,
    io::{self, BufRead, Write},
    path::PathBuf,
    slice,
};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub use glimpse_core::{
    Align, CancelToken, CapabilityDecl, ChromeContributeRequest, ChromeContributeResponse,
    ContextMenuItem, ContributorActionRequest, ContributorActionResponse, Decoder, DefaultCopy,
    DetectLanguageRequest, DetectLanguageResponse, Direction, EmbeddedTarget, EventTarget,
    FileProbe, FontAsset, GridCell, GridColumn, GridRow, HeaderItem, HighlightRequest,
    HighlightResponse, HostEffect, IconToken, ImageFormatKind, InlineSpan, InspectorExtractRequest,
    InspectorExtractResponse, InspectorField, InspectorSection, Justify, ListItem, Locale,
    MediaSource, PageFitMode, PageFlowItem, PluginManifest, PluginPermission, PluginRuntime,
    PluginView, RenderContext, SegmentOption, SidebarSlot, StatusAlign, StatusItem, StyledSpan,
    SurfaceStyle, TabItem, TableAlignment, TargetMatchKind, TextSize, TextWeight, ThemePreference,
    UiNode, UiTone, VectorShape, VirtualTextContext, VirtualTextSnapshot, WebFrameSource,
    WidgetKind, cap, format_bytes, format_epoch_utc, parse_svg_dimensions, parse_svg_viewbox,
    priority, resolve_local_asset_path, spans_plain_text,
};

/// C-ABI version exported by `runtime = "native"` (`.dll` / `.dylib` / `.so`) plugins.
/// v2 adds `HostVTable` cross-plugin capability callbacks and generic `PluginView` blob sidecars.
pub const GLIMPSE_NATIVE_ABI_VERSION: u32 = 2;

const MAX_NATIVE_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_NATIVE_TOTAL_BLOB_BYTES: usize = 256 * 1024 * 1024;
const MAX_NATIVE_BLOB_COUNT: usize = 1024;
const MAX_NATIVE_KEY_BYTES: usize = 4096;

/// Universal 3-method request payload sent by the host to any Glimpse v2 plugin.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum PluginRequest {
    /// Open a filesystem target and return a declarative [`PluginView`].
    Open {
        path: PathBuf,
        extension: Option<String>,
        mime: Option<String>,
        is_dir: bool,
        #[serde(default)]
        context: RenderContext,
    },
    /// Handle a UI interaction event (`Button`, `Segmented`, `Input`, `DataGrid` sort, `ListItem`, etc.).
    Dispatch {
        path: PathBuf,
        session_state: Option<String>,
        event_id: String,
        payload: Option<String>,
        #[serde(default)]
        context: RenderContext,
    },
    /// Serve a stateless shared capability called by the host OR another plugin via the Capability Bus.
    InvokeCapability {
        capability: String,
        payload: serde_json::Value,
        #[serde(default)]
        context: RenderContext,
    },
}

impl PluginRequest {
    /// Returns the host-supplied locale & appearance [`RenderContext`] for this request.
    pub fn context(&self) -> &RenderContext {
        match self {
            Self::Open { context, .. }
            | Self::Dispatch { context, .. }
            | Self::InvokeCapability { context, .. } => context,
        }
    }

    /// Resolves the active host [`Locale`] from `context.locale` (defaulting to English).
    pub fn locale(&self) -> Locale {
        Locale::from_tag(&self.context().locale).unwrap_or(Locale::En)
    }
}

/// Universal response payload returned by any Glimpse v2 plugin.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PluginResponse {
    /// Full declarative UI view replacement (for `Open` or stateful `Dispatch`).
    View { view: Box<PluginView> },
    /// Lightweight effect-only response (for `Dispatch` events that only trigger host effects).
    Effects {
        effects: Vec<HostEffect>,
        session_state: Option<String>,
    },
    /// JSON payload returned for `InvokeCapability`.
    Capability { payload: serde_json::Value },
    /// Structured plugin error message (attributed to this plugin in the Error Diagnostic Panel).
    Error { message: String },
}

/// C-ABI v2 host callback table supplied to native plugins so any plugin can call shared
/// capabilities provided by other installed plugins inside `glimpse-worker`.
#[repr(C)]
pub struct HostVTable {
    pub ctx: *mut c_void,
    /// Invokes a shared capability by name.
    /// Return codes:
    /// - `0`: success (`*out_ptr`/`*out_len` holds UTF-8 JSON response)
    /// - `1`: no installed plugin provides this capability (not available)
    /// - `< 0`: error (`*out_ptr`/`*out_len` optionally holds UTF-8 error message)
    pub call_capability: unsafe extern "C" fn(
        ctx: *mut c_void,
        cap_ptr: *const u8,
        cap_len: usize,
        req_ptr: *const u8,
        req_len: usize,
        out_ptr: *mut *mut u8,
        out_len: *mut usize,
    ) -> i32,
    /// Returns `1` if at least one enabled plugin provides `capability`, else `0`.
    pub has_capability:
        unsafe extern "C" fn(ctx: *mut c_void, cap_ptr: *const u8, cap_len: usize) -> i32,
    /// Releases a buffer allocated by `call_capability`.
    pub free_buf: unsafe extern "C" fn(ctx: *mut c_void, ptr: *mut u8, len: usize),
}

/// Safe ergonomic wrapper around [`HostVTable`] passed into every v2 plugin handler.
pub struct HostBridge<'a> {
    vtable: Option<&'a HostVTable>,
}

impl<'a> HostBridge<'a> {
    /// No-op host bridge useful for standalone unit tests where no external capabilities are loaded.
    pub const fn noop() -> Self {
        Self { vtable: None }
    }

    /// # Safety
    /// `vtable` must either be null or point to a valid [`HostVTable`] alive for `'a`.
    pub unsafe fn from_raw(vtable: *const HostVTable) -> Self {
        Self {
            vtable: unsafe { vtable.as_ref() },
        }
    }

    /// Returns `true` when at least one enabled plugin provides `capability`.
    pub fn has_capability(&self, capability: &str) -> bool {
        let Some(vt) = self.vtable else {
            return false;
        };
        unsafe { (vt.has_capability)(vt.ctx, capability.as_ptr(), capability.len()) != 0 }
    }

    /// Calls a shared capability with raw JSON payload bytes.
    /// Returns `Ok(None)` if no plugin provides `capability` (graceful degradation).
    pub fn call_capability_raw(
        &self,
        capability: &str,
        req_json: &[u8],
    ) -> Result<Option<Vec<u8>>, String> {
        let Some(vt) = self.vtable else {
            return Ok(None);
        };
        let mut out_ptr: *mut u8 = std::ptr::null_mut();
        let mut out_len: usize = 0;
        let rc = unsafe {
            (vt.call_capability)(
                vt.ctx,
                capability.as_ptr(),
                capability.len(),
                req_json.as_ptr(),
                req_json.len(),
                &mut out_ptr,
                &mut out_len,
            )
        };
        let bytes = if !out_ptr.is_null() && out_len > 0 {
            let slice = unsafe { slice::from_raw_parts(out_ptr, out_len) };
            let copied = slice.to_vec();
            unsafe { (vt.free_buf)(vt.ctx, out_ptr, out_len) };
            copied
        } else {
            Vec::new()
        };
        match rc {
            0 => Ok(Some(bytes)),
            1 => Ok(None),
            _ => {
                let msg = String::from_utf8_lossy(&bytes).into_owned();
                Err(if msg.is_empty() {
                    format!("host capability `{capability}` failed (code {rc})")
                } else {
                    msg
                })
            }
        }
    }

    /// Typed convenience helper invoking a shared capability via JSON DTOs.
    pub fn call_capability<Req: Serialize, Resp: DeserializeOwned>(
        &self,
        capability: &str,
        req: &Req,
    ) -> Result<Option<Resp>, String> {
        let req_bytes = serde_json::to_vec(req).map_err(|e| e.to_string())?;
        let Some(resp_bytes) = self.call_capability_raw(capability, &req_bytes)? else {
            return Ok(None);
        };
        let parsed = serde_json::from_slice::<Resp>(&resp_bytes)
            .map_err(|e| format!("invalid response from capability `{capability}`: {e}"))?;
        Ok(Some(parsed))
    }
}

/// Standard stdio entrypoint helper for Subprocess JSON-RPC plugins.
pub fn serve_subprocess_once<F>(handler: F) -> io::Result<()>
where
    F: FnOnce(PluginRequest, &HostBridge<'_>) -> PluginResponse,
{
    let stdin = io::stdin();
    let mut line = String::new();
    stdin.lock().read_line(&mut line)?;
    let bridge = HostBridge::noop();
    let response = match serde_json::from_str::<PluginRequest>(line.trim()) {
        Ok(req) => handler(req, &bridge),
        Err(err) => PluginResponse::Error {
            message: format!("invalid PluginRequest JSON: {err}"),
        },
    };
    let mut stdout = io::stdout().lock();
    let encoded = serde_json::to_string(&response)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    writeln!(stdout, "{encoded}")?;
    stdout.flush()
}

/// Encodes a [`PluginResponse`] into Glimpse's binary C-ABI v2 wire format:
/// `[u32 json_len][meta_json][u32 blob_count]([u32 key_len][key_utf8][u32 blob_len][raw_bytes])*`
///
/// Binary attachments inside `PluginView.blobs` are detached automatically so zero base64 or JSON
/// array inflation crosses the FFI boundary.
pub fn encode_native_response(mut resp: PluginResponse) -> Result<Vec<u8>, serde_json::Error> {
    let blobs = match &mut resp {
        PluginResponse::View { view } => view.detach_blobs(),
        _ => Vec::new(),
    };

    let json = serde_json::to_vec(&resp)?;
    let extra_bytes: usize = blobs.iter().map(|(k, v)| 8 + k.len() + v.len()).sum();
    let mut out = Vec::with_capacity(8 + json.len() + extra_bytes);
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(&json);
    out.extend_from_slice(&(blobs.len() as u32).to_le_bytes());
    for (key, bytes) in blobs {
        let key_bytes = key.as_bytes();
        out.extend_from_slice(&(key_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(key_bytes);
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(&bytes);
    }
    Ok(out)
}

/// Decodes Glimpse's binary C-ABI v2 response wire format back into a [`PluginResponse`].
pub fn decode_native_response(bytes: &[u8]) -> Result<PluginResponse, String> {
    if bytes.len() < 8 {
        return Err("native plugin response truncated".to_string());
    }
    let json_len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if json_len > MAX_NATIVE_JSON_BYTES {
        return Err(format!(
            "native plugin JSON payload {json_len} exceeds limit ({MAX_NATIVE_JSON_BYTES})"
        ));
    }
    let json_end = 4usize
        .checked_add(json_len)
        .filter(|&e| e + 4 <= bytes.len())
        .ok_or_else(|| "invalid JSON length in native plugin response".to_string())?;
    let mut resp: PluginResponse = serde_json::from_slice(&bytes[4..json_end])
        .map_err(|err| format!("invalid JSON metadata in native plugin response: {err}"))?;

    let blob_count = u32::from_le_bytes([
        bytes[json_end],
        bytes[json_end + 1],
        bytes[json_end + 2],
        bytes[json_end + 3],
    ]) as usize;
    if blob_count > MAX_NATIVE_BLOB_COUNT {
        return Err(format!(
            "native plugin blob count {blob_count} exceeds limit ({MAX_NATIVE_BLOB_COUNT})"
        ));
    }

    let mut cursor = json_end + 4;
    let mut blobs = Vec::with_capacity(blob_count);
    let mut total_blob_bytes = 0usize;
    for _ in 0..blob_count {
        if cursor + 4 > bytes.len() {
            return Err("truncated blob key header in native plugin response".to_string());
        }
        let key_len = u32::from_le_bytes([
            bytes[cursor],
            bytes[cursor + 1],
            bytes[cursor + 2],
            bytes[cursor + 3],
        ]) as usize;
        cursor += 4;
        if key_len > MAX_NATIVE_KEY_BYTES || cursor + key_len + 4 > bytes.len() {
            return Err("invalid blob key length in native plugin response".to_string());
        }
        let key = std::str::from_utf8(&bytes[cursor..cursor + key_len])
            .map_err(|_| "non-UTF-8 blob key in native plugin response".to_string())?
            .to_string();
        cursor += key_len;

        let val_len = u32::from_le_bytes([
            bytes[cursor],
            bytes[cursor + 1],
            bytes[cursor + 2],
            bytes[cursor + 3],
        ]) as usize;
        cursor += 4;
        total_blob_bytes = total_blob_bytes.saturating_add(val_len);
        if total_blob_bytes > MAX_NATIVE_TOTAL_BLOB_BYTES {
            return Err(format!(
                "native plugin total blob size {total_blob_bytes} exceeds limit ({MAX_NATIVE_TOTAL_BLOB_BYTES})"
            ));
        }
        let end = cursor
            .checked_add(val_len)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| "truncated blob body in native plugin response".to_string())?;
        blobs.push((key, bytes[cursor..end].to_vec()));
        cursor = end;
    }

    if let PluginResponse::View { view } = &mut resp {
        view.reattach_blobs(blobs);
    } else if !blobs.is_empty() {
        return Err(format!(
            "unexpected {} trailing blobs for non-view native plugin response",
            blobs.len()
        ));
    }

    Ok(resp)
}

/// Core C-ABI v2 entrypoint helper called by [`export_native_plugin!`].
///
/// # Safety
/// `req_ptr` must point to `req_len` readable bytes; `host_vtable` must be null or valid;
/// `out_ptr` and `out_len` must be valid writable pointers.
pub unsafe fn handle_native_abi_call<F>(
    req_ptr: *const u8,
    req_len: usize,
    host_vtable: *const HostVTable,
    out_ptr: *mut *mut u8,
    out_len: *mut usize,
    handler: F,
) -> i32
where
    F: FnOnce(PluginRequest, &HostBridge<'_>) -> PluginResponse,
{
    if req_ptr.is_null() || out_ptr.is_null() || out_len.is_null() {
        return -1;
    }
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let req_bytes = unsafe { slice::from_raw_parts(req_ptr, req_len) };
        let host = unsafe { HostBridge::from_raw(host_vtable) };
        let response = match serde_json::from_slice::<PluginRequest>(req_bytes) {
            Ok(req) => handler(req, &host),
            Err(err) => PluginResponse::Error {
                message: format!("invalid native PluginRequest JSON: {err}"),
            },
        };
        encode_native_response(response)
    }));

    match res {
        Ok(Ok(buf)) => {
            let boxed: Box<[u8]> = buf.into_boxed_slice();
            let len = boxed.len();
            let ptr = Box::into_raw(boxed) as *mut u8;
            unsafe {
                *out_ptr = ptr;
                *out_len = len;
            }
            0
        }
        Ok(Err(_)) => -2,
        Err(_) => -3,
    }
}

/// Releases a buffer allocated by [`handle_native_abi_call`] inside the plugin's own allocator.
///
/// # Safety
/// `(ptr, len)` must have been produced by `handle_native_abi_call` from the same shared library.
pub unsafe fn free_native_payload(ptr: *mut u8, len: usize) {
    if !ptr.is_null() && len > 0 {
        let raw_slice = std::ptr::slice_from_raw_parts_mut(ptr, len);
        unsafe {
            drop(Box::from_raw(raw_slice));
        }
    }
}

/// Exports the standard Glimpse Native C-ABI v2 symbols (`glimpse_plugin_abi_version`,
/// `glimpse_plugin_handle`, `glimpse_plugin_free`) from a `cdylib` plugin crate.
///
/// Handler signature: `fn(PluginRequest, &HostBridge<'_>) -> PluginResponse`.
#[macro_export]
macro_rules! export_native_plugin {
    ($handler:path) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn glimpse_plugin_abi_version() -> u32 {
            $crate::GLIMPSE_NATIVE_ABI_VERSION
        }

        /// # Safety
        /// Called by the Glimpse plugin host across the C-ABI v2 boundary.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn glimpse_plugin_handle(
            req_ptr: *const u8,
            req_len: usize,
            host_vtable: *const $crate::HostVTable,
            out_ptr: *mut *mut u8,
            out_len: *mut usize,
        ) -> i32 {
            unsafe {
                $crate::handle_native_abi_call(
                    req_ptr,
                    req_len,
                    host_vtable,
                    out_ptr,
                    out_len,
                    $handler,
                )
            }
        }

        /// # Safety
        /// Must only be called with buffers returned by `glimpse_plugin_handle`.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn glimpse_plugin_free(ptr: *mut u8, len: usize) {
            unsafe { $crate::free_native_payload(ptr, len) }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_v2_wire_frame_preserves_keyed_blobs_without_json_bloat() {
        let payload = vec![0x89u8, 0x50, 0x4E, 0x47, 0xDE, 0xAD, 0xBE, 0xEF];
        let mut view = PluginView::new(
            "dev.glimpse.image",
            "demo.png",
            UiNode::MediaStage {
                id: "stage".into(),
                source: MediaSource::Blob {
                    blob_id: "img".into(),
                    format: ImageFormatKind::Png,
                },
                width: Some(16),
                height: Some(16),
                interactive: true,
                max_height: None,
                caption: None,
                on_click: None,
            },
        );
        view.blobs.insert("img".into(), payload.clone());

        let wire = encode_native_response(PluginResponse::View {
            view: Box::new(view),
        })
        .unwrap();
        let decoded = decode_native_response(&wire).unwrap();
        match decoded {
            PluginResponse::View { view } => {
                assert_eq!(view.blobs.get("img").unwrap(), &payload);
            }
            other => panic!("expected View, got {other:?}"),
        }
    }
}
