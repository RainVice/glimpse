use std::{
    io::{Read, Write},
    path::PathBuf,
};

use glimpse_core::{HostEffect, PluginView, PreviewErrorInfo, RenderContext};
use serde::{Deserialize, Serialize};

use crate::{IpcError, read_frame, write_frame};

const WORKER_FRAME_MAGIC: [u8; 4] = *b"GW02";
const MAX_WORKER_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_WORKER_TOTAL_BLOB_BYTES: usize = 256 * 1024 * 1024;
const MAX_WORKER_BLOB_COUNT: usize = 1024;
const MAX_WORKER_KEY_BYTES: usize = 4096;

/// Stderr marker emitted by `glimpse-worker` right before invoking a plugin so `glimpse-viewer`
/// can accurately attribute even native DLL segfaults/aborts to the offending plugin.
pub const WORKER_PLUGIN_ENTER_MARKER: &str = "[glimpse-plugin:enter] ";
/// Stderr marker emitted by `glimpse-worker` upon clean return from a plugin invocation.
pub const WORKER_PLUGIN_EXIT_MARKER: &str = "[glimpse-plugin:exit]";

/// Universal format-blind requests sent from `glimpse-viewer` to its disposable `glimpse-worker`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerRequest {
    /// Open a filesystem target through the highest-priority `preview.open` plugin (or built-in fallback),
    /// automatically aggregating matching `inspector.extract` and `chrome.contribute` plugins.
    Open {
        path: PathBuf,
        max_redirects: u8,
        #[serde(default)]
        context: RenderContext,
    },
    /// Dispatch an interactive UI event to a specific plugin.
    Dispatch {
        plugin_id: String,
        path: PathBuf,
        session_state: Option<String>,
        event_id: String,
        payload: Option<String>,
        #[serde(default)]
        context: RenderContext,
    },
    /// Call any shared capability on the worker Capability Bus (e.g. `"text.highlight"` for visible
    /// viewport slices, or `"text.transform"` on a contributed action).
    CallCapability {
        capability: String,
        /// Optional explicit provider plugin ID (when targeting a specific contributor).
        plugin_id: Option<String>,
        /// Compact JSON payload passed to `InvokeCapability`.
        payload: String,
        #[serde(default)]
        context: RenderContext,
    },
    ReloadPlugins,
    /// Fire-and-forget cooperative cancellation signal for the currently executing request.
    /// Produces NO response frame so stdout request/response framing stays strictly 1-to-1.
    Cancel,
    Shutdown,
}

/// Universal responses sent from `glimpse-worker` back to `glimpse-viewer`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerResponse {
    View {
        view: Box<PluginView>,
    },
    Effects {
        effects: Vec<HostEffect>,
        session_state: Option<String>,
    },
    Capability {
        /// `None` when no installed plugin provides the requested capability.
        payload: Option<String>,
    },
    /// Returned cleanly when an in-flight request was cooperatively aborted by `WorkerRequest::Cancel`.
    Cancelled,
    Ok,
    Error {
        message: String,
        detail: Option<Box<PreviewErrorInfo>>,
    },
}

pub fn write_worker_request<W: Write>(writer: &mut W, req: &WorkerRequest) -> Result<(), IpcError> {
    write_frame(writer, req)
}

pub fn read_worker_request<R: Read>(reader: &mut R) -> Result<WorkerRequest, IpcError> {
    read_frame(reader)
}

/// Writes a [`WorkerResponse`] using compact binary sidecar framing (`GW02`):
/// `[4B magic][4B json_len][json][4B blob_count]([4B key_len][key][4B blob_len][raw_bytes])*`.
pub fn write_worker_response<W: Write>(
    writer: &mut W,
    mut resp: WorkerResponse,
) -> Result<(), IpcError> {
    let blobs = match &mut resp {
        WorkerResponse::View { view } => view.detach_blobs(),
        _ => Vec::new(),
    };

    if blobs.len() > MAX_WORKER_BLOB_COUNT {
        return Err(IpcError::Protocol(format!(
            "worker response blob count {} exceeds maximum ({MAX_WORKER_BLOB_COUNT})",
            blobs.len()
        )));
    }

    let json = serde_json::to_vec(&resp)?;
    if json.len() > MAX_WORKER_JSON_BYTES {
        return Err(IpcError::FrameTooLarge(json.len()));
    }

    let total_blob_bytes: usize = blobs.iter().map(|(_, v)| v.len()).sum();
    if total_blob_bytes > MAX_WORKER_TOTAL_BLOB_BYTES {
        return Err(IpcError::FrameTooLarge(total_blob_bytes));
    }

    writer.write_all(&WORKER_FRAME_MAGIC)?;
    writer.write_all(&(json.len() as u32).to_le_bytes())?;
    writer.write_all(&json)?;
    writer.write_all(&(blobs.len() as u32).to_le_bytes())?;
    for (key, bytes) in &blobs {
        let kb = key.as_bytes();
        writer.write_all(&(kb.len() as u32).to_le_bytes())?;
        writer.write_all(kb)?;
        writer.write_all(&(bytes.len() as u32).to_le_bytes())?;
        writer.write_all(bytes)?;
    }
    writer.flush()?;
    Ok(())
}

/// Checks whether a raw C-ABI v2 native plugin wire buffer
/// (`[u32 json_len][json][u32 blob_count][blobs...]`) is a plain `PluginResponse::View` that
/// requires no host mutation (`redirect_path` or `native_surface` path resolution) and can be
/// streamed directly to `glimpse-viewer` without deserializing or re-serializing `PluginView`.
pub fn can_passthrough_native_view_wire(wire: &[u8]) -> bool {
    const PREFIX: &[u8] = br#"{"status":"view","#;
    if wire.len() < 8 {
        return false;
    }
    let json_len = u32::from_le_bytes([wire[0], wire[1], wire[2], wire[3]]) as usize;
    if json_len > MAX_WORKER_JSON_BYTES || 4 + json_len + 4 > wire.len() {
        return false;
    }
    let json = &wire[4..4 + json_len];
    if !json.starts_with(PREFIX) {
        return false;
    }
    // Fall back to structured decode whenever non-null redirect resolution or native-surface
    // library path rewriting might be needed.
    !contains_bytes(json, b"\"redirect_path\":\"") && !contains_bytes(json, b"\"native_surface\"")
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() || needle.len() > haystack.len() {
        return false;
    }
    let first = needle[0];
    let mut i = 0;
    let limit = haystack.len() - needle.len();
    while i <= limit {
        if let Some(rel) = haystack[i..=limit].iter().position(|&b| b == first) {
            let pos = i + rel;
            if &haystack[pos..pos + needle.len()] == needle {
                return true;
            }
            i = pos + 1;
        } else {
            break;
        }
    }
    false
}

/// Streams a raw C-ABI v2 `PluginResponse::View` wire buffer directly as a `GW02`
/// [`WorkerResponse::View`] frame with zero `PluginView` deserialization or re-serialization.
pub fn write_worker_raw_native_view_frame<W: Write>(
    writer: &mut W,
    native_wire: &[u8],
) -> Result<(), IpcError> {
    const OLD_PREFIX: &[u8] = br#"{"status":"view","#;
    const NEW_PREFIX: &[u8] = br#"{"type":"view","#;

    if native_wire.len() < 8 {
        return Err(IpcError::Protocol(
            "truncated native view wire frame".into(),
        ));
    }
    let json_len = u32::from_le_bytes([
        native_wire[0],
        native_wire[1],
        native_wire[2],
        native_wire[3],
    ]) as usize;
    if json_len > MAX_WORKER_JSON_BYTES || 4 + json_len + 4 > native_wire.len() {
        return Err(IpcError::FrameTooLarge(json_len));
    }
    let json = &native_wire[4..4 + json_len];
    if !json.starts_with(OLD_PREFIX) {
        return Err(IpcError::Protocol(
            "native wire frame is not a view payload".into(),
        ));
    }
    let rest_json = &json[OLD_PREFIX.len()..];
    let patched_len = NEW_PREFIX.len() + rest_json.len();
    let blobs_tail = &native_wire[4 + json_len..];

    writer.write_all(&WORKER_FRAME_MAGIC)?;
    writer.write_all(&(patched_len as u32).to_le_bytes())?;
    writer.write_all(NEW_PREFIX)?;
    writer.write_all(rest_json)?;
    writer.write_all(blobs_tail)?;
    writer.flush()?;
    Ok(())
}

/// Reads a binary-sidecar-framed [`WorkerResponse`] (`GW02`) and reattaches raw binary blobs.
pub fn read_worker_response<R: Read>(reader: &mut R) -> Result<WorkerResponse, IpcError> {
    let mut magic = [0u8; 4];
    reader.read_exact(&mut magic)?;
    if magic != WORKER_FRAME_MAGIC {
        return Err(IpcError::Protocol(format!(
            "invalid worker response frame magic: {magic:?}"
        )));
    }

    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let json_len = u32::from_le_bytes(len_buf) as usize;
    if json_len > MAX_WORKER_JSON_BYTES {
        return Err(IpcError::FrameTooLarge(json_len));
    }
    let mut json = vec![0u8; json_len];
    reader.read_exact(&mut json)?;
    let mut resp: WorkerResponse = serde_json::from_slice(&json)?;

    reader.read_exact(&mut len_buf)?;
    let blob_count = u32::from_le_bytes(len_buf) as usize;
    if blob_count > MAX_WORKER_BLOB_COUNT {
        return Err(IpcError::Protocol(format!(
            "worker response blob count {blob_count} exceeds maximum ({MAX_WORKER_BLOB_COUNT})"
        )));
    }

    let mut blobs = Vec::with_capacity(blob_count);
    let mut total_bytes = 0usize;
    for _ in 0..blob_count {
        reader.read_exact(&mut len_buf)?;
        let key_len = u32::from_le_bytes(len_buf) as usize;
        if key_len > MAX_WORKER_KEY_BYTES {
            return Err(IpcError::FrameTooLarge(key_len));
        }
        let mut key_buf = vec![0u8; key_len];
        reader.read_exact(&mut key_buf)?;
        let key = String::from_utf8(key_buf)
            .map_err(|_| IpcError::Protocol("non-UTF-8 blob key".to_string()))?;

        reader.read_exact(&mut len_buf)?;
        let blob_len = u32::from_le_bytes(len_buf) as usize;
        total_bytes = total_bytes.saturating_add(blob_len);
        if total_bytes > MAX_WORKER_TOTAL_BLOB_BYTES {
            return Err(IpcError::FrameTooLarge(total_bytes));
        }
        let mut buf = vec![0u8; blob_len];
        reader.read_exact(&mut buf)?;
        blobs.push((key, buf));
    }

    if let WorkerResponse::View { view } = &mut resp {
        view.reattach_blobs(blobs);
    } else if !blobs.is_empty() {
        return Err(IpcError::Protocol(format!(
            "unexpected {} trailing blobs for non-view worker response",
            blobs.len()
        )));
    }

    Ok(resp)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use glimpse_core::{ImageFormatKind, MediaSource, PluginView, UiNode};

    use super::*;

    #[test]
    fn round_trips_v2_worker_requests() {
        let req = WorkerRequest::Open {
            path: PathBuf::from("/tmp/sample.rs"),
            max_redirects: 3,
            context: RenderContext::new("zh-CN", true),
        };
        let mut buf = Vec::new();
        write_worker_request(&mut buf, &req).unwrap();
        let decoded = read_worker_request(&mut Cursor::new(buf)).unwrap();
        assert_eq!(decoded, req);
    }

    #[test]
    fn round_trips_plugin_view_with_generic_keyed_sidecar_blobs() {
        let raw_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 42, 99];
        let mut view = PluginView::new(
            "dev.glimpse.image",
            "pic.png",
            UiNode::MediaStage {
                id: "main".into(),
                source: MediaSource::Blob {
                    blob_id: "page_0".into(),
                    format: ImageFormatKind::Png,
                },
                width: Some(16),
                height: Some(16),
                interactive: true,
                max_height: None,
                caption: None,
                on_click: None,
                expandable: false,
            },
        );
        view.blobs.insert("page_0".into(), raw_png.clone());
        view.blobs.insert("page_1".into(), vec![1, 2, 3, 4, 5]);

        let mut wire = Vec::new();
        write_worker_response(
            &mut wire,
            WorkerResponse::View {
                view: Box::new(view),
            },
        )
        .unwrap();

        let decoded = read_worker_response(&mut Cursor::new(wire)).unwrap();
        match decoded {
            WorkerResponse::View { view } => {
                assert_eq!(view.blobs.get("page_0").unwrap(), &raw_png);
                assert_eq!(view.blobs.get("page_1").unwrap(), &vec![1, 2, 3, 4, 5]);
            }
            other => panic!("expected View response, got {other:?}"),
        }
    }

    #[test]
    fn round_trips_structured_worker_error_detail() {
        let info = PreviewErrorInfo::core("glimpse-worker", "open failed", "stack trace");
        let mut wire = Vec::new();
        write_worker_response(
            &mut wire,
            WorkerResponse::Error {
                message: info.summary.clone(),
                detail: Some(Box::new(info.clone())),
            },
        )
        .unwrap();

        let decoded = read_worker_response(&mut Cursor::new(wire)).unwrap();
        match decoded {
            WorkerResponse::Error { message, detail } => {
                assert_eq!(message, "open failed");
                let detail = detail.expect("structured detail must survive IPC");
                assert_eq!(detail.summary, info.summary);
                assert_eq!(detail.source, info.source);
            }
            other => panic!("expected error response, got {other:?}"),
        }
    }

    #[test]
    fn raw_native_view_passthrough_round_trips_and_rejects_mutations() {
        let mut view = PluginView::new(
            "dev.glimpse.image",
            "photo.png",
            UiNode::MediaStage {
                id: "m0".into(),
                source: MediaSource::Blob {
                    blob_id: "b0".into(),
                    format: ImageFormatKind::Png,
                },
                width: Some(64),
                height: Some(64),
                interactive: true,
                max_height: None,
                caption: None,
                on_click: None,
                expandable: false,
            },
        );
        view.blobs.insert("b0".into(), vec![9, 8, 7, 6]);

        let blobs = view.detach_blobs();
        let meta = serde_json::json!({ "status": "view", "view": view });
        let json = serde_json::to_vec(&meta).unwrap();
        let mut native_wire = Vec::new();
        native_wire.extend_from_slice(&(json.len() as u32).to_le_bytes());
        native_wire.extend_from_slice(&json);
        native_wire.extend_from_slice(&(blobs.len() as u32).to_le_bytes());
        for (k, v) in blobs {
            native_wire.extend_from_slice(&(k.len() as u32).to_le_bytes());
            native_wire.extend_from_slice(k.as_bytes());
            native_wire.extend_from_slice(&(v.len() as u32).to_le_bytes());
            native_wire.extend_from_slice(&v);
        }

        assert!(can_passthrough_native_view_wire(&native_wire));

        let mut piped = Vec::new();
        write_worker_raw_native_view_frame(&mut piped, &native_wire).unwrap();
        let decoded = read_worker_response(&mut Cursor::new(piped)).unwrap();
        let WorkerResponse::View { view: decoded_view } = decoded else {
            panic!("expected View");
        };
        assert_eq!(decoded_view.title, "photo.png");
        assert_eq!(
            decoded_view.blobs.get("b0").map(Vec::as_slice),
            Some(&[9, 8, 7, 6][..])
        );

        let mut redirect_json = br#"{"status":"view","view":{"redirect_path":"/tmp/x"}}"#.to_vec();
        let mut redirect_wire = Vec::new();
        redirect_wire.extend_from_slice(&(redirect_json.len() as u32).to_le_bytes());
        redirect_wire.append(&mut redirect_json);
        redirect_wire.extend_from_slice(&0u32.to_le_bytes());
        assert!(!can_passthrough_native_view_wire(&redirect_wire));
    }
}
