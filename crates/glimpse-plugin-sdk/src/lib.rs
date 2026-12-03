use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
    slice,
};

use serde::{Deserialize, Serialize};

pub use glimpse_core::{
    ActionPlacement, ArchiveEntry, CancelToken, Decoder, DirectoryEntry, FileProbe,
    ImageFormatKind, InlineSpan, MarkdownBlock, PdfOutlineItem, PdfPagePreview, PluginKind,
    PluginManifest, PluginPermission, PluginRuntime, PreviewAction, PreviewBody, PreviewDocument,
    PropertyItem, StyledSpan, TableSheet, format_bytes, priority,
};

/// Protocol version spoken by Glimpse Subprocess, WASM, and Native plugins.
pub const PLUGIN_PROTOCOL_VERSION: u32 = 1;

/// C-ABI version exported by `runtime = "native"` (`.dll` / `.dylib`) plugins.
pub const GLIMPSE_NATIVE_ABI_VERSION: u32 = 1;

/// Request payload sent by the host to a plugin.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum PluginRequest {
    RenderFormat {
        protocol_version: u32,
        path: PathBuf,
        extension: Option<String>,
        mime: Option<String>,
    },
    InspectProperties {
        protocol_version: u32,
        path: PathBuf,
    },
    RunAction {
        protocol_version: u32,
        action_id: String,
        path: PathBuf,
    },
    ExtractEntry {
        protocol_version: u32,
        archive_path: PathBuf,
        entry_path: String,
    },
}

/// Response payload returned by a plugin to the host.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum PluginResponse {
    Document { document: Box<PreviewDocument> },
    Properties { properties: Vec<PropertyItem> },
    ActionOk { message: Option<String> },
    ExtractedFile { temp_path: PathBuf },
    Error { message: String },
}

/// Ergonomic builder for Format plugins producing a [`PreviewDocument`].
pub struct DocumentBuilder {
    doc: PreviewDocument,
}

impl DocumentBuilder {
    pub fn new(decoder_id: impl Into<String>, title: impl Into<String>, body: PreviewBody) -> Self {
        Self {
            doc: PreviewDocument {
                title: title.into(),
                subtitle: None,
                decoder_id: decoder_id.into(),
                body,
                properties: Vec::new(),
                actions: Vec::new(),
            },
        }
    }

    pub fn subtitle(mut self, subtitle: impl Into<String>) -> Self {
        self.doc.subtitle = Some(subtitle.into());
        self
    }

    pub fn property(mut self, label: impl Into<String>, value: impl Into<String>) -> Self {
        self.doc.properties.push(PropertyItem::new(label, value));
        self
    }

    pub fn action(
        mut self,
        id: impl Into<String>,
        label: impl Into<String>,
        shortcut_hint: Option<String>,
    ) -> Self {
        let mut act = PreviewAction::new(id, label);
        if let Some(hint) = shortcut_hint {
            act = act.with_shortcut(hint);
        }
        self.doc.actions.push(act);
        self
    }

    pub fn context_menu_action(
        mut self,
        id: impl Into<String>,
        label: impl Into<String>,
        shortcut_hint: Option<String>,
    ) -> Self {
        let mut act = PreviewAction::new(id, label)
            .with_placement(glimpse_core::ActionPlacement::ContextMenu);
        if let Some(hint) = shortcut_hint {
            act = act.with_shortcut(hint);
        }
        self.doc.actions.push(act);
        self
    }

    pub fn build(self) -> PreviewDocument {
        self.doc
    }

    pub fn into_response(self) -> PluginResponse {
        PluginResponse::Document {
            document: Box::new(self.doc),
        }
    }
}

/// Ergonomic builder for Spotter Inspector plugins returning key-value metadata rows.
#[derive(Debug, Default)]
pub struct PropertyListBuilder {
    items: Vec<PropertyItem>,
}

impl PropertyListBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(mut self, label: impl Into<String>, value: impl Into<String>) -> Self {
        self.items.push(PropertyItem::new(label, value));
        self
    }

    pub fn into_response(self) -> PluginResponse {
        PluginResponse::Properties {
            properties: self.items,
        }
    }
}

/// Standard stdio entrypoint helper for Rust Subprocess JSON-RPC plugins.
pub fn serve_subprocess_once<F>(handler: F) -> io::Result<()>
where
    F: FnOnce(PluginRequest) -> PluginResponse,
{
    let stdin = io::stdin();
    let mut line = String::new();
    stdin.lock().read_line(&mut line)?;
    let response = match serde_json::from_str::<PluginRequest>(line.trim()) {
        Ok(req) => handler(req),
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

/// Encodes a [`PluginResponse`] into Glimpse's fast binary C-ABI v1 wire format:
/// `[u32 json_len][meta_json][u32 blob_count]([u32 blob_len][raw_bytes])*`
///
/// Large binary buffers (encoded images, font bytes, rasterized PDF PNGs, album art)
/// are hoisted into raw sidecar blobs so zero base64 or JSON-array overhead is incurred
/// while metadata remains forward/backward compatible across versions.
pub fn encode_native_response(mut resp: PluginResponse) -> Result<Vec<u8>, serde_json::Error> {
    let mut blobs: Vec<Vec<u8>> = Vec::new();
    if let PluginResponse::Document { document } = &mut resp {
        match &mut document.body {
            PreviewBody::Image { encoded_bytes, .. } => {
                blobs.push(std::mem::take(encoded_bytes));
            }
            PreviewBody::Font { font_bytes, .. } => {
                if let Some(bytes) = font_bytes.as_mut() {
                    blobs.push(std::mem::take(bytes));
                }
            }
            PreviewBody::Pdf { pages, .. } => {
                for page in pages.iter_mut() {
                    blobs.push(std::mem::take(&mut page.png_bytes));
                }
            }
            PreviewBody::Audio {
                cover_art: Some((_, bytes)),
                ..
            } => {
                blobs.push(std::mem::take(bytes));
            }
            _ => {}
        }
    }

    let json = serde_json::to_vec(&resp)?;
    let extra_bytes: usize = blobs.iter().map(|b| 4 + b.len()).sum();
    let mut out = Vec::with_capacity(8 + json.len() + extra_bytes);
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(&json);
    out.extend_from_slice(&(blobs.len() as u32).to_le_bytes());
    for blob in blobs {
        out.extend_from_slice(&(blob.len() as u32).to_le_bytes());
        out.extend_from_slice(&blob);
    }
    Ok(out)
}

/// Decodes Glimpse's binary C-ABI v1 response wire format back into a [`PluginResponse`].
pub fn decode_native_response(bytes: &[u8]) -> Result<PluginResponse, String> {
    if bytes.len() < 8 {
        return Err("native plugin response truncated".to_string());
    }
    let json_len = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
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
    let mut cursor = json_end + 4;
    let mut blobs = Vec::with_capacity(blob_count);
    for _ in 0..blob_count {
        if cursor + 4 > bytes.len() {
            return Err("truncated blob header in native plugin response".to_string());
        }
        let len = u32::from_le_bytes([
            bytes[cursor],
            bytes[cursor + 1],
            bytes[cursor + 2],
            bytes[cursor + 3],
        ]) as usize;
        cursor += 4;
        let end = cursor
            .checked_add(len)
            .filter(|&e| e <= bytes.len())
            .ok_or_else(|| "truncated blob body in native plugin response".to_string())?;
        blobs.push(bytes[cursor..end].to_vec());
        cursor = end;
    }

    let mut blob_iter = blobs.into_iter();
    if let PluginResponse::Document { document } = &mut resp {
        match &mut document.body {
            PreviewBody::Image { encoded_bytes, .. } => {
                if let Some(b) = blob_iter.next() {
                    *encoded_bytes = b;
                }
            }
            PreviewBody::Font { font_bytes, .. } => {
                if let Some(target) = font_bytes.as_mut()
                    && let Some(b) = blob_iter.next()
                {
                    *target = b;
                }
            }
            PreviewBody::Pdf { pages, .. } => {
                for page in pages.iter_mut() {
                    if let Some(b) = blob_iter.next() {
                        page.png_bytes = b;
                    }
                }
            }
            PreviewBody::Audio {
                cover_art: Some((_, bytes)),
                ..
            } => {
                if let Some(b) = blob_iter.next() {
                    *bytes = b;
                }
            }
            _ => {}
        }
    }

    Ok(resp)
}

/// Core C-ABI entrypoint helper called by [`export_native_plugin!`].
///
/// # Safety
/// `req_ptr` must point to `req_len` readable bytes; `out_ptr` and `out_len` must be valid
/// writable pointers.
pub unsafe fn handle_native_abi_call<F>(
    req_ptr: *const u8,
    req_len: usize,
    out_ptr: *mut *mut u8,
    out_len: *mut usize,
    handler: F,
) -> i32
where
    F: FnOnce(PluginRequest) -> PluginResponse,
{
    if req_ptr.is_null() || out_ptr.is_null() || out_len.is_null() {
        return -1;
    }
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let req_bytes = unsafe { slice::from_raw_parts(req_ptr, req_len) };
        let response = match serde_json::from_slice::<PluginRequest>(req_bytes) {
            Ok(req) => handler(req),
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

/// Exports the standard Glimpse Native C-ABI v1 symbols (`glimpse_plugin_abi_version`,
/// `glimpse_plugin_handle`, `glimpse_plugin_free`) from a `cdylib` plugin crate.
///
/// Available to both official preinstalled plugins and third-party community plugins.
#[macro_export]
macro_rules! export_native_plugin {
    ($handler:path) => {
        #[unsafe(no_mangle)]
        pub extern "C" fn glimpse_plugin_abi_version() -> u32 {
            $crate::GLIMPSE_NATIVE_ABI_VERSION
        }

        /// # Safety
        /// Called by the Glimpse plugin host across the C-ABI v1 boundary.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn glimpse_plugin_handle(
            req_ptr: *const u8,
            req_len: usize,
            out_ptr: *mut *mut u8,
            out_len: *mut usize,
        ) -> i32 {
            unsafe { $crate::handle_native_abi_call(req_ptr, req_len, out_ptr, out_len, $handler) }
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
    fn builders_produce_valid_protocol_responses() {
        let doc_resp = DocumentBuilder::new(
            "community.sample",
            "hello.custom",
            PreviewBody::PropertyCard {
                heading: "Custom Preview".into(),
                summary: Some("Built via glimpse-plugin-sdk".into()),
            },
        )
        .subtitle("Custom · 1 KB")
        .property("Author", "Glimpse")
        .action("copy_raw", "Copy Raw", None)
        .into_response();

        let json = serde_json::to_string(&doc_resp).unwrap();
        let decoded: PluginResponse = serde_json::from_str(&json).unwrap();
        assert!(matches!(decoded, PluginResponse::Document { .. }));

        let props_resp = PropertyListBuilder::new()
            .push("SHA-256", "abc123")
            .into_response();
        assert!(
            matches!(props_resp, PluginResponse::Properties { properties } if properties.len() == 1)
        );
    }

    #[test]
    fn native_wire_frame_preserves_raw_image_bytes_without_json_bloat() {
        let payload = vec![0x89u8, 0x50, 0x4E, 0x47, 0xDE, 0xAD, 0xBE, 0xEF];
        let resp = DocumentBuilder::new(
            "official.image",
            "demo.png",
            PreviewBody::Image {
                width: Some(16),
                height: Some(16),
                format: ImageFormatKind::Png,
                encoded_bytes: payload.clone(),
                source_note: None,
            },
        )
        .into_response();

        let wire = encode_native_response(resp).unwrap();
        let decoded = decode_native_response(&wire).unwrap();
        match decoded {
            PluginResponse::Document { document } => match document.body {
                PreviewBody::Image { encoded_bytes, .. } => assert_eq!(encoded_bytes, payload),
                other => panic!("expected Image body, got {other:?}"),
            },
            other => panic!("expected Document, got {other:?}"),
        }
    }
}
