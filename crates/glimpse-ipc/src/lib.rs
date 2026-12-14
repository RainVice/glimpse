pub mod transport;
pub mod worker;

use std::{
    io::{Read, Write},
    path::PathBuf,
};

use glimpse_core::{PluginManagerTab, RequestId, ThemePreference};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use thiserror::Error;

pub use transport::{
    IpcServer, IpcStream, is_endpoint_alive, read_message, send_message, write_message,
};
pub use worker::{
    WORKER_PLUGIN_ENTER_MARKER, WORKER_PLUGIN_EXIT_MARKER, WorkerRequest, WorkerResponse,
    can_passthrough_native_view_wire, read_worker_request, read_worker_response,
    write_worker_raw_native_view_frame, write_worker_request, write_worker_response,
};

/// Defensive upper bound for a single IPC message frame (16 MiB).
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Error)]
pub enum IpcError {
    #[error("IPC frame size {0} exceeds maximum allowed ({MAX_FRAME_BYTES})")]
    FrameTooLarge(usize),
    #[error("IPC protocol error: {0}")]
    Protocol(String),
    #[error("IPC I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("IPC JSON codec error: {0}")]
    Codec(#[from] serde_json::Error),
}

/// Commands exchanged between `glimpse-daemon`, `glimpse-viewer` (preview overlay),
/// `glimpse-viewer --plugins` (standalone Plugin Manager window), and `glimpse-cli`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonCommand {
    /// Preview one or more selected paths.
    Preview {
        req_id: RequestId,
        paths: Vec<PathBuf>,
        /// When true (e.g. Explorer arrow-key or click navigation), only switch content if
        /// the preview overlay is already visible; never reopen a hidden warm viewer.
        only_if_visible: bool,
        /// When true, do not replace the currently previewed file if the user pinned the window.
        #[serde(default)]
        respect_pin: bool,
    },
    /// Toggle preview for the given selection (close if already showing same target).
    Toggle {
        req_id: RequestId,
        paths: Vec<PathBuf>,
    },
    Close,
    ToggleFullscreen,
    TogglePin,
    OpenDefault,
    SetLocale {
        tag: Option<String>,
    },
    SetTheme {
        mode: ThemePreference,
    },
    /// Updates whether the user is currently inside an OS file manager (Explorer/Desktop)
    /// so the hidden warm viewer stays ready in Explorer and auto-exits after leaving.
    SetForegroundContext {
        in_file_manager: bool,
    },
    /// Focuses or switches tab on the standalone Plugin Manager & Marketplace window.
    OpenPluginManager {
        tab: PluginManagerTab,
        #[serde(default)]
        query: Option<String>,
    },
    /// Instructs the preview viewer to shut down running `glimpse-worker` processes immediately
    /// so native plugin `.dll` handles are released prior to live update or uninstallation.
    ReleaseWorkers,
    /// Instructs the preview viewer to clear its preview cache and reload plugins from disk.
    ReloadPlugins,
    /// Notifies `glimpse-daemon` that installed plugins changed so tray badge state refreshes.
    RefreshUpdates,
    /// Reloads `config.toml` (global trigger hotkey, in-viewer shortcuts, theme, locale) live
    /// without restarting `glimpse-daemon` or `glimpse-viewer`.
    ReloadConfig,
    /// Requests `glimpse-daemon` to display a native OS notification tied to the system tray.
    Notify {
        title: String,
        body: String,
        #[serde(default)]
        open_plugin_manager: bool,
    },
    /// Notifies `glimpse-daemon` whenever the preview overlay becomes visible or hidden so
    /// low-level mouse-follow hooks and Explorer navigation IPC run strictly while visible.
    ViewerVisibilityChanged {
        visible: bool,
    },
    Quit,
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

fn safe_username() -> String {
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "default".to_string());
    user.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn named_endpoint(role: &str) -> String {
    let safe_user = safe_username();
    #[cfg(target_os = "windows")]
    {
        format!(r"\\.\pipe\glimpse.{role}.{safe_user}")
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::env::temp_dir()
            .join(format!("glimpse.{role}.{safe_user}.sock"))
            .to_string_lossy()
            .into_owned()
    }
}

/// Endpoint listened on by the resident `glimpse-daemon` single-instance server.
pub fn daemon_endpoint() -> String {
    named_endpoint("daemon")
}

/// Endpoint listened on by `glimpse-viewer --serve` for hot in-place preview updates.
pub fn viewer_endpoint() -> String {
    named_endpoint("viewer")
}

/// Endpoint listened on by the standalone `glimpse-viewer --plugins` manager window.
pub fn manager_endpoint() -> String {
    named_endpoint("manager")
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
            only_if_visible: false,
            respect_pin: false,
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
        let err = read_frame::<_, DaemonCommand>(&mut cursor).unwrap_err();
        assert!(matches!(err, IpcError::FrameTooLarge(_)));
    }

    #[test]
    fn server_and_client_exchange_live_ipc_commands() {
        let unique = format!("test-{}", std::process::id());
        let endpoint = named_endpoint(&unique);
        let server = IpcServer::bind(&endpoint).unwrap();

        let ep_clone = endpoint.clone();
        let handle = std::thread::spawn(move || {
            let cmd = DaemonCommand::Preview {
                req_id: RequestId(7),
                paths: vec![PathBuf::from("demo.md")],
                only_if_visible: true,
                respect_pin: true,
            };
            send_message(&ep_clone, &cmd).unwrap();
        });

        let mut conn = server.accept().unwrap();
        let received: DaemonCommand = read_message(&mut conn).unwrap();
        handle.join().unwrap();

        assert_eq!(
            received,
            DaemonCommand::Preview {
                req_id: RequestId(7),
                paths: vec![PathBuf::from("demo.md")],
                only_if_visible: true,
                respect_pin: true,
            }
        );
    }
}
