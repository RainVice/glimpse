use std::{
    io::{Read, Write},
    path::PathBuf,
};

use glimpse_core::{PreviewDocument, PreviewErrorInfo, StyledSpan};
use serde::{Deserialize, Serialize};

use crate::{IpcError, read_frame, write_frame};

const WORKER_FRAME_MAGIC: [u8; 4] = *b"GW01";
const MAX_WORKER_JSON_BYTES: usize = 32 * 1024 * 1024;
const MAX_WORKER_TOTAL_BLOB_BYTES: usize = 256 * 1024 * 1024;
const MAX_WORKER_BLOB_COUNT: usize = 1024;

/// Stderr marker emitted by `glimpse-worker` right before invoking a plugin so `glimpse-viewer`
/// can accurately attribute even native DLL segfaults/aborts to the offending plugin.
pub const WORKER_PLUGIN_ENTER_MARKER: &str = "[glimpse-plugin:enter] ";
/// Stderr marker emitted by `glimpse-worker` upon clean return from a plugin invocation.
pub const WORKER_PLUGIN_EXIT_MARKER: &str = "[glimpse-plugin:exit]";

/// Requests sent from `glimpse-viewer` to its disposable `glimpse-worker` subprocess.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerRequest {
    Decode {
        path: PathBuf,
        max_redirects: u8,
    },
    RunAction {
        path: PathBuf,
        action_id: String,
    },
    ExtractArchiveEntry {
        archive_path: PathBuf,
        entry_path: String,
    },
    FormatSource {
        content: String,
        language_hint: Option<String>,
        file_name: String,
    },
    ReloadPlugins,
    Shutdown,
}

/// Responses sent from `glimpse-worker` back to `glimpse-viewer`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WorkerResponse {
    Document {
        document: Box<PreviewDocument>,
    },
    ExtractedFile {
        temp_path: PathBuf,
    },
    FormattedSource {
        content: String,
        highlighted_lines: Option<Vec<Vec<StyledSpan>>>,
    },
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

/// Writes a [`WorkerResponse`] using compact binary sidecar framing:
/// `[4B magic "GW01"][4B json_len][json][4B blob_count]([4B blob_len][raw blob bytes])*`.
///
/// Heavy binary payloads inside [`PreviewDocument`] are detached via
/// [`PreviewDocument::detach_binary_blobs`] and streamed verbatim as raw byte blobs.
pub fn write_worker_response<W: Write>(
    writer: &mut W,
    mut resp: WorkerResponse,
) -> Result<(), IpcError> {
    let blobs = match &mut resp {
        WorkerResponse::Document { document } => document.detach_binary_blobs(),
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

    let total_blob_bytes: usize = blobs.iter().map(Vec::len).sum();
    if total_blob_bytes > MAX_WORKER_TOTAL_BLOB_BYTES {
        return Err(IpcError::FrameTooLarge(total_blob_bytes));
    }

    writer.write_all(&WORKER_FRAME_MAGIC)?;
    writer.write_all(&(json.len() as u32).to_le_bytes())?;
    writer.write_all(&json)?;
    writer.write_all(&(blobs.len() as u32).to_le_bytes())?;
    for blob in &blobs {
        writer.write_all(&(blob.len() as u32).to_le_bytes())?;
        writer.write_all(blob)?;
    }
    writer.flush()?;
    Ok(())
}

/// Reads a binary-sidecar-framed [`WorkerResponse`] and reattaches raw binary blobs.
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
        let blob_len = u32::from_le_bytes(len_buf) as usize;
        total_bytes = total_bytes.saturating_add(blob_len);
        if total_bytes > MAX_WORKER_TOTAL_BLOB_BYTES {
            return Err(IpcError::FrameTooLarge(total_bytes));
        }
        let mut buf = vec![0u8; blob_len];
        reader.read_exact(&mut buf)?;
        blobs.push(buf);
    }

    if let WorkerResponse::Document { document } = &mut resp {
        document
            .reattach_binary_blobs(blobs)
            .map_err(IpcError::Protocol)?;
    } else if !blobs.is_empty() {
        return Err(IpcError::Protocol(format!(
            "unexpected {} trailing blobs for non-document worker response",
            blobs.len()
        )));
    }

    Ok(resp)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use glimpse_core::{ImageFormatKind, PdfPagePreview, PreviewBody, PreviewDocument};

    use super::*;

    #[test]
    fn round_trips_worker_requests() {
        let req = WorkerRequest::Decode {
            path: PathBuf::from("/tmp/sample.rs"),
            max_redirects: 3,
        };
        let mut buf = Vec::new();
        write_worker_request(&mut buf, &req).unwrap();
        let decoded = read_worker_request(&mut Cursor::new(buf)).unwrap();
        assert_eq!(decoded, req);
    }

    #[test]
    fn round_trips_image_and_pdf_sidecar_blobs_without_inflation() {
        let raw_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 42, 99];
        let doc = PreviewDocument {
            title: "demo.pdf".into(),
            subtitle: None,
            decoder_id: "pdf".into(),
            body: PreviewBody::Pdf {
                page_count: 2,
                pages: vec![
                    PdfPagePreview {
                        page_number: 1,
                        width: 612,
                        height: 792,
                        png_bytes: raw_png.clone(),
                    },
                    PdfPagePreview {
                        page_number: 2,
                        width: 612,
                        height: 792,
                        png_bytes: vec![1, 2, 3, 4, 5],
                    },
                ],
                outlines: Vec::new(),
                truncated: false,
            },
            properties: Vec::new(),
            actions: Vec::new(),
        };

        let mut wire = Vec::new();
        write_worker_response(
            &mut wire,
            WorkerResponse::Document {
                document: Box::new(doc),
            },
        )
        .unwrap();

        let decoded = read_worker_response(&mut Cursor::new(wire)).unwrap();
        match decoded {
            WorkerResponse::Document { document } => match document.body {
                PreviewBody::Pdf { pages, .. } => {
                    assert_eq!(pages.len(), 2);
                    assert_eq!(pages[0].png_bytes, raw_png);
                    assert_eq!(pages[1].png_bytes, vec![1, 2, 3, 4, 5]);
                }
                other => panic!("expected pdf body, got {other:?}"),
            },
            other => panic!("expected document response, got {other:?}"),
        }

        let img_doc = PreviewDocument {
            title: "pic.png".into(),
            subtitle: None,
            decoder_id: "image".into(),
            body: PreviewBody::Image {
                width: Some(16),
                height: Some(16),
                format: ImageFormatKind::Png,
                encoded_bytes: raw_png.clone(),
                source_note: None,
            },
            properties: Vec::new(),
            actions: Vec::new(),
        };
        let mut wire2 = Vec::new();
        write_worker_response(
            &mut wire2,
            WorkerResponse::Document {
                document: Box::new(img_doc),
            },
        )
        .unwrap();
        let decoded2 = read_worker_response(&mut Cursor::new(wire2)).unwrap();
        match decoded2 {
            WorkerResponse::Document { document } => match document.body {
                PreviewBody::Image { encoded_bytes, .. } => assert_eq!(encoded_bytes, raw_png),
                other => panic!("expected image body, got {other:?}"),
            },
            other => panic!("expected document response, got {other:?}"),
        }
    }

    #[test]
    fn round_trips_structured_worker_error_detail() {
        let info = PreviewErrorInfo::core("glimpse-worker", "decode failed", "stack trace");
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
                assert_eq!(message, "decode failed");
                let detail = detail.expect("structured detail must survive IPC");
                assert_eq!(detail.summary, info.summary);
                assert_eq!(detail.source, info.source);
            }
            other => panic!("expected error response, got {other:?}"),
        }
    }
}
