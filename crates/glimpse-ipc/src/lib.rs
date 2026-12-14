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

/// Defensive upper bound for a single plain-text pipe command line (e.g. Arke / QuickLook `Toggle|<path>`).
const MAX_TEXT_COMMAND_BYTES: usize = 64 * 1024;

/// Reads a [`DaemonCommand`] accepting either:
/// 1. Glimpse's native binary frame (`[u32 LE len][JSON]`, where `len <= MAX_FRAME_BYTES`), or
/// 2. A UTF-8 text command line written by external file managers such as Arke (`Toggle|<path>`,
///    `Switch|<path>`, `Preview|<path>`, `Close`, `Quit`), optionally ended with `\r\n`.
///
/// The two formats are mathematically disjoint on the first 4 bytes: any valid binary frame has
/// `u32::from_le_bytes(header) <= 16 MiB` (`header[3] <= 0x01`), whereas ASCII text verbs always
/// start with printable bytes (`>= 0x20`, producing `u32 >= 0x2020_2020`).
pub fn read_daemon_command<R: Read>(reader: &mut R) -> Result<DaemonCommand, IpcError> {
    let mut header = [0u8; 4];
    let mut header_len = 0usize;
    while header_len < 4 {
        let n = reader.read(&mut header[header_len..])?;
        if n == 0 {
            if header_len == 0 {
                return Err(IpcError::Io(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "empty IPC stream",
                )));
            }
            let line = std::str::from_utf8(&header[..header_len])
                .map_err(|_| IpcError::Protocol("invalid UTF-8 text command".into()))?;
            return parse_text_command(line);
        }
        header_len += n;
    }

    let len = u32::from_le_bytes(header) as usize;
    if len <= MAX_FRAME_BYTES {
        let mut payload = vec![0u8; len];
        reader.read_exact(&mut payload)?;
        return Ok(serde_json::from_slice(&payload)?);
    }

    // First 4 bytes exceed `MAX_FRAME_BYTES`: treat as a single UTF-8 text line (Arke / QuickLook pipe).
    let mut buf = Vec::with_capacity(256);
    buf.extend_from_slice(&header);
    if !buf.contains(&b'\n') {
        let mut chunk = [0u8; 512];
        while buf.len() < MAX_TEXT_COMMAND_BYTES {
            let max_read = chunk.len().min(MAX_TEXT_COMMAND_BYTES - buf.len());
            let n = reader.read(&mut chunk[..max_read])?;
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if chunk[..n].contains(&b'\n') {
                break;
            }
        }
    }
    let line = std::str::from_utf8(&buf)
        .map_err(|_| IpcError::Protocol("invalid UTF-8 text command".into()))?;
    parse_text_command(line)
}

fn next_text_req_id() -> RequestId {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(1);
    RequestId(SEQ.fetch_add(1, Ordering::Relaxed))
}

/// Parses a single external text pipe line into a [`DaemonCommand`].
///
/// Supported verbs (case-insensitive; optional dotted prefix such as `QuickLook.App.PipeMessages.`
/// is accepted):
/// - `Toggle|<path>` / `Toggle` -> [`DaemonCommand::Toggle`]
/// - `Switch|<path>` -> [`DaemonCommand::Preview`] (`only_if_visible: true, respect_pin: true`)
/// - `Preview|<path>` -> [`DaemonCommand::Preview`] (`only_if_visible: false, respect_pin: false`)
/// - `Close` -> [`DaemonCommand::Close`]
/// - `Quit` -> [`DaemonCommand::Quit`]
pub fn parse_text_command(raw: &str) -> Result<DaemonCommand, IpcError> {
    let first_line = raw
        .split('\n')
        .next()
        .unwrap_or("")
        .trim_end_matches('\r')
        .trim_start_matches('\u{feff}');
    let (raw_verb, arg) = match first_line.split_once('|') {
        Some((v, a)) => (v.trim(), Some(a.trim_end_matches(['\r', '\n']))),
        None => (first_line.trim(), None),
    };
    let verb = raw_verb.rsplit('.').next().unwrap_or(raw_verb);
    let path_vec = || -> Vec<PathBuf> {
        match arg {
            Some(p) if !p.trim().is_empty() => {
                vec![glimpse_core::absolutize_path(PathBuf::from(p))]
            }
            _ => Vec::new(),
        }
    };

    if verb.eq_ignore_ascii_case("toggle") {
        Ok(DaemonCommand::Toggle {
            req_id: next_text_req_id(),
            paths: path_vec(),
        })
    } else if verb.eq_ignore_ascii_case("switch") {
        let paths = path_vec();
        if paths.is_empty() {
            return Err(IpcError::Protocol(
                "Switch command missing file path".into(),
            ));
        }
        Ok(DaemonCommand::Preview {
            req_id: next_text_req_id(),
            paths,
            only_if_visible: true,
            respect_pin: true,
        })
    } else if verb.eq_ignore_ascii_case("preview") {
        let paths = path_vec();
        if paths.is_empty() {
            return Err(IpcError::Protocol(
                "Preview command missing file path".into(),
            ));
        }
        Ok(DaemonCommand::Preview {
            req_id: next_text_req_id(),
            paths,
            only_if_visible: false,
            respect_pin: false,
        })
    } else if verb.eq_ignore_ascii_case("close") {
        Ok(DaemonCommand::Close)
    } else if verb.eq_ignore_ascii_case("quit") {
        Ok(DaemonCommand::Quit)
    } else {
        Err(IpcError::Protocol(format!(
            "unsupported text IPC command: `{raw_verb}`"
        )))
    }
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

/// Returns the current Windows user's SID string (e.g. `S-1-5-21-...`), matching `{sid}` in Arke
/// and QuickLook external preview templates.
#[cfg(target_os = "windows")]
fn current_windows_user_sid() -> Option<String> {
    use std::fmt::Write as _;
    use windows::Win32::{
        Foundation::{CloseHandle, HANDLE},
        Security::{GetTokenInformation, SID, TOKEN_QUERY, TOKEN_USER, TokenUser},
        System::Threading::{GetCurrentProcess, OpenProcessToken},
    };

    struct TokenHandle(HANDLE);
    impl Drop for TokenHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: Exclusive owner of token handle returned by `OpenProcessToken`.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).ok()?;
        let token = TokenHandle(token);

        let mut needed = 0u32;
        let _ = GetTokenInformation(token.0, TokenUser, None, 0, &mut needed);
        if needed == 0 {
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
        .ok()?;

        let token_user = &*(buf.as_ptr().cast::<TOKEN_USER>());
        let sid_ptr = token_user.User.Sid.0.cast::<SID>();
        if sid_ptr.is_null() {
            return None;
        }
        let sid = &*sid_ptr;
        let auth = sid.IdentifierAuthority.Value;
        let mut out = String::with_capacity(48);
        let _ = write!(&mut out, "S-{}-", sid.Revision);
        if auth[0] == 0 && auth[1] == 0 {
            let val = u32::from_be_bytes([auth[2], auth[3], auth[4], auth[5]]);
            let _ = write!(&mut out, "{val}");
        } else {
            let val = ((auth[0] as u64) << 40)
                | ((auth[1] as u64) << 32)
                | ((auth[2] as u64) << 24)
                | ((auth[3] as u64) << 16)
                | ((auth[4] as u64) << 8)
                | (auth[5] as u64);
            let _ = write!(&mut out, "0x{val:012x}");
        }
        let sub_base = std::ptr::addr_of!(sid.SubAuthority[0]);
        for i in 0..usize::from(sid.SubAuthorityCount) {
            let sub = sub_base.add(i).read_unaligned();
            let _ = write!(&mut out, "-{sub}");
        }
        Some(out)
    }
}

fn endpoint_user_key() -> &'static str {
    use std::sync::OnceLock;
    static KEY: OnceLock<String> = OnceLock::new();
    KEY.get_or_init(|| {
        #[cfg(target_os = "windows")]
        if let Some(sid) = current_windows_user_sid() {
            return sid;
        }
        safe_username()
    })
}

fn named_endpoint(role: &str) -> String {
    let key = endpoint_user_key();
    #[cfg(target_os = "windows")]
    {
        format!(r"\\.\pipe\glimpse.{role}.{key}")
    }
    #[cfg(not(target_os = "windows"))]
    {
        std::env::temp_dir()
            .join(format!("glimpse.{role}.{key}.sock"))
            .to_string_lossy()
            .into_owned()
    }
}

/// Endpoint listened on by the resident `glimpse-daemon` single-instance server.
pub fn daemon_endpoint() -> String {
    named_endpoint("daemon")
}

/// Endpoint listened on by `glimpse-viewer --serve` for hot in-place preview updates.
///
/// On Windows, the pipe name is `\\.\pipe\glimpse.viewer.<SID>` and accepts both Glimpse binary
/// frames and Arke/QuickLook UTF-8 text commands (`Toggle|{file}`, `Switch|{file}`, `Close`).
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
        let decoded: DaemonCommand = read_daemon_command(&mut cursor).unwrap();
        assert_eq!(decoded, cmd);
    }

    #[test]
    fn parses_arke_and_quicklook_text_pipe_commands() {
        let mut c1 = Cursor::new(b"Toggle|/tmp/demo file.png\r\n".as_slice());
        match read_daemon_command(&mut c1).unwrap() {
            DaemonCommand::Toggle { paths, .. } => {
                assert_eq!(paths.len(), 1);
                assert!(paths[0].ends_with("demo file.png"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let mut c2 = Cursor::new(b"Switch|/tmp/next.rs\r\n".as_slice());
        match read_daemon_command(&mut c2).unwrap() {
            DaemonCommand::Preview {
                paths,
                only_if_visible,
                respect_pin,
                ..
            } => {
                assert!(only_if_visible);
                assert!(respect_pin);
                assert!(paths[0].ends_with("next.rs"));
            }
            other => panic!("unexpected command: {other:?}"),
        }

        let mut c3 = Cursor::new(b"QuickLook.App.PipeMessages.Toggle|/tmp/a.txt\n".as_slice());
        assert!(matches!(
            read_daemon_command(&mut c3).unwrap(),
            DaemonCommand::Toggle { .. }
        ));

        let mut c4 = Cursor::new(b"Close\r\n".as_slice());
        assert_eq!(read_daemon_command(&mut c4).unwrap(), DaemonCommand::Close);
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
        let received = read_daemon_command(&mut conn).unwrap();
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
