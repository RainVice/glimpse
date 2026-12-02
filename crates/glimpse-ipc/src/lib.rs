use std::{
    io::{Read, Write},
    path::PathBuf,
};

use glimpse_core::RequestId;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use thiserror::Error;

/// Defensive upper bound for a single IPC message frame (16 MiB).
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("IPC frame size {0} exceeds maximum allowed ({MAX_FRAME_BYTES})")]
    FrameTooLarge(usize),
    #[error("IPC I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("IPC JSON codec error: {0}")]
    Codec(#[from] serde_json::Error),
}

/// Commands sent from `glimpse-daemon` (or `glimpse-cli`) to `glimpse-viewer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonCommand {
    /// Preview one or more selected paths, plus optional adjacent sibling paths
    /// for low-priority background preloading.
    Preview {
        req_id: RequestId,
        paths: Vec<PathBuf>,
        #[serde(default)]
        neighbors: Vec<PathBuf>,
    },
    /// Toggle preview for the given selection (close if already showing same target).
    Toggle {
        req_id: RequestId,
        paths: Vec<PathBuf>,
        #[serde(default)]
        neighbors: Vec<PathBuf>,
    },
    Close,
    ToggleFullscreen,
    TogglePin,
    OpenDefault,
    Quit,
}

/// Lifecycle events sent back from `glimpse-viewer` to `glimpse-daemon`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ViewerEvent {
    Ready {
        pid: u32,
    },
    StateChanged {
        visible: bool,
        pinned: bool,
        current_path: Option<PathBuf>,
    },
    Exiting,
}

pub fn write_frame<W: Write, T: Serialize>(writer: &mut W, msg: &T) -> Result<(), IpcError> {
    let payload = serde_json::to_vec(msg)?;
    if payload.len() > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge(payload.len()));
    }
    let len = payload.len() as u32;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(&payload)?;
    writer.flush()?;
    Ok(())
}

pub fn read_frame<R: Read, T: DeserializeOwned>(reader: &mut R) -> Result<T, IpcError> {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_FRAME_BYTES {
        return Err(IpcError::FrameTooLarge(len));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    Ok(serde_json::from_slice(&payload)?)
}

/// Returns the default user-scoped local IPC endpoint string:
/// - Windows: `\\.\pipe\glimpse.ipc.<username>`
/// - macOS / Unix: `<temp_dir>/glimpse.<username>.sock`
pub fn default_endpoint() -> String {
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "default".to_string());
    let safe_user: String = user
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();

    #[cfg(target_os = "windows")]
    {
        format!(r"\\.\pipe\glimpse.ipc.{safe_user}")
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::env::temp_dir()
            .join(format!("glimpse.{safe_user}.sock"))
            .to_string_lossy()
            .into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn round_trips_daemon_command_frames() {
        let cmd = DaemonCommand::Preview {
            req_id: RequestId(42),
            paths: vec![PathBuf::from("/tmp/example.png")],
            neighbors: vec![PathBuf::from("/tmp/next.png")],
        };

        let mut buf = Vec::new();
        write_frame(&mut buf, &cmd).unwrap();

        let mut cursor = Cursor::new(buf);
        let decoded: DaemonCommand = read_frame(&mut cursor).unwrap();
        assert_eq!(decoded, cmd);
    }

    #[test]
    fn rejects_oversized_frame_headers() {
        let fake_len = ((MAX_FRAME_BYTES + 1) as u32).to_le_bytes();
        let mut cursor = Cursor::new(fake_len);
        let err = read_frame::<_, ViewerEvent>(&mut cursor).unwrap_err();
        assert!(matches!(err, IpcError::FrameTooLarge(_)));
    }
}
