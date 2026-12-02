use std::io::{Read, Write};

use serde::{Serialize, de::DeserializeOwned};

use crate::{IpcError, read_frame, write_frame};

#[cfg(unix)]
mod imp {
    use std::{
        fs,
        io::{Read, Write},
        os::unix::net::{UnixListener, UnixStream},
        path::PathBuf,
    };

    use crate::IpcError;

    pub struct IpcStream(UnixStream);

    impl Read for IpcStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.0.read(buf)
        }
    }

    impl Write for IpcStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.write(buf)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            self.0.flush()
        }
    }

    pub struct IpcServer {
        path: PathBuf,
        listener: UnixListener,
    }

    impl IpcServer {
        pub fn bind(endpoint: &str) -> Result<Self, IpcError> {
            let path = PathBuf::from(endpoint);
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            // Remove stale socket file only if nobody is actively listening on it.
            if path.exists() {
                if UnixStream::connect(&path).is_ok() {
                    return Err(IpcError::Io(std::io::Error::new(
                        std::io::ErrorKind::AddrInUse,
                        format!("IPC endpoint already active: {endpoint}"),
                    )));
                }
                let _ = fs::remove_file(&path);
            }
            let listener = UnixListener::bind(&path)?;
            Ok(Self { path, listener })
        }

        pub fn accept(&self) -> Result<IpcStream, IpcError> {
            let (stream, _) = self.listener.accept()?;
            Ok(IpcStream(stream))
        }
    }

    impl Drop for IpcServer {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.path);
        }
    }

    pub fn connect(endpoint: &str) -> Result<IpcStream, IpcError> {
        let stream = UnixStream::connect(endpoint)?;
        Ok(IpcStream(stream))
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use std::{
        ffi::OsStr,
        fs::OpenOptions,
        io::{Read, Write},
        os::windows::ffi::OsStrExt,
        sync::Mutex,
    };

    use windows::Win32::{
        Foundation::{
            CloseHandle, ERROR_ACCESS_DENIED, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
        },
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX, ReadFile,
            WriteFile,
        },
        System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
            PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
        },
    };
    use windows_core::PCWSTR;

    use crate::IpcError;

    const PIPE_BUFFER_SIZE: u32 = 64 * 1024;

    fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    struct OwnedHandle(HANDLE);

    // SAFETY: Exclusively owned Win32 kernel handle.
    unsafe impl Send for OwnedHandle {}

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                // SAFETY: Exclusive owner closing unused pipe handle.
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    pub enum IpcStream {
        Client(std::fs::File),
        ServerPipe(HANDLE),
    }

    // SAFETY: Each `HANDLE` is exclusively owned by a single `IpcStream` instance.
    unsafe impl Send for IpcStream {}

    impl Read for IpcStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self {
                Self::Client(file) => file.read(buf),
                Self::ServerPipe(handle) => {
                    let mut read_bytes = 0u32;
                    let max_len = buf.len().min(u32::MAX as usize);
                    let chunk = &mut buf[..max_len];
                    // SAFETY: `handle` is a valid connected named pipe owned by `self`.
                    unsafe {
                        ReadFile(*handle, Some(chunk), Some(&mut read_bytes), None)
                            .map_err(|e| std::io::Error::from_raw_os_error(e.code().0))?;
                    }
                    Ok(read_bytes as usize)
                }
            }
        }
    }

    impl Write for IpcStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            match self {
                Self::Client(file) => file.write(buf),
                Self::ServerPipe(handle) => {
                    let mut written = 0u32;
                    let chunk = &buf[..buf.len().min(u32::MAX as usize)];
                    // SAFETY: `handle` is a valid connected named pipe owned by `self`.
                    unsafe {
                        WriteFile(*handle, Some(chunk), Some(&mut written), None)
                            .map_err(|e| std::io::Error::from_raw_os_error(e.code().0))?;
                    }
                    Ok(written as usize)
                }
            }
        }

        fn flush(&mut self) -> std::io::Result<()> {
            match self {
                Self::Client(file) => file.flush(),
                Self::ServerPipe(handle) => {
                    // SAFETY: `handle` is a valid connected named pipe owned by `self`.
                    unsafe {
                        let _ = FlushFileBuffers(*handle);
                    }
                    Ok(())
                }
            }
        }
    }

    impl Drop for IpcStream {
        fn drop(&mut self) {
            if let Self::ServerPipe(handle) = self {
                // SAFETY: Exclusive owner closing server pipe instance.
                unsafe {
                    let _ = FlushFileBuffers(*handle);
                    let _ = DisconnectNamedPipe(*handle);
                    let _ = CloseHandle(*handle);
                }
            }
        }
    }

    pub struct IpcServer {
        endpoint: String,
        wide_name: Vec<u16>,
        pending_pipe: Mutex<Option<OwnedHandle>>,
    }

    impl IpcServer {
        pub fn bind(endpoint: &str) -> Result<Self, IpcError> {
            let wide_name = to_wide_null(endpoint);
            // Atomically claim the first pipe instance so single-instance checks and
            // immediate client connects after `bind()` never race.
            let first = Self::create_pipe_instance(&wide_name, true)?;
            Ok(Self {
                endpoint: endpoint.to_string(),
                wide_name,
                pending_pipe: Mutex::new(Some(first)),
            })
        }

        fn create_pipe_instance(wide_name: &[u16], first: bool) -> Result<OwnedHandle, IpcError> {
            let open_mode = if first {
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE
            } else {
                PIPE_ACCESS_DUPLEX
            };
            // SAFETY: Valid null-terminated UTF-16 pipe name with standard byte stream mode.
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(wide_name.as_ptr()),
                    open_mode,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                    PIPE_UNLIMITED_INSTANCES,
                    PIPE_BUFFER_SIZE,
                    PIPE_BUFFER_SIZE,
                    0,
                    None,
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                let err = std::io::Error::last_os_error();
                if first && err.raw_os_error() == Some(ERROR_ACCESS_DENIED.0 as i32) {
                    return Err(IpcError::Io(std::io::Error::new(
                        std::io::ErrorKind::AddrInUse,
                        "IPC pipe already active",
                    )));
                }
                return Err(IpcError::Io(err));
            }
            Ok(OwnedHandle(handle))
        }

        pub fn accept(&self) -> Result<IpcStream, IpcError> {
            let owned = {
                let mut guard = self.pending_pipe.lock().unwrap_or_else(|e| e.into_inner());
                guard.take()
            };
            let owned = match owned {
                Some(h) => h,
                None => Self::create_pipe_instance(&self.wide_name, false)?,
            };

            let handle = owned.0;
            // SAFETY: Blocks until a client connects to this pipe instance.
            let connected = unsafe { ConnectNamedPipe(handle, None) };
            if let Err(err) = connected
                && err.code() != ERROR_PIPE_CONNECTED.to_hresult()
            {
                // `owned` drops and closes `handle` automatically here.
                return Err(IpcError::Io(std::io::Error::other(format!(
                    "ConnectNamedPipe failed on {}: {err}",
                    self.endpoint
                ))));
            }

            // Transfer handle ownership from `OwnedHandle` to `IpcStream::ServerPipe`.
            std::mem::forget(owned);

            // Eagerly prepare the next listening instance so consecutive clients never get ENOENT.
            if let Ok(next) = Self::create_pipe_instance(&self.wide_name, false)
                && let Ok(mut guard) = self.pending_pipe.lock()
                && guard.is_none()
            {
                *guard = Some(next);
            }

            Ok(IpcStream::ServerPipe(handle))
        }
    }

    pub fn connect(endpoint: &str) -> Result<IpcStream, IpcError> {
        let file = OpenOptions::new().read(true).write(true).open(endpoint)?;
        Ok(IpcStream::Client(file))
    }
}

pub use imp::{IpcServer, IpcStream};

/// Connects to an active Glimpse IPC server and sends a single framed message.
pub fn send_message<T: Serialize>(endpoint: &str, msg: &T) -> Result<(), IpcError> {
    let mut stream = imp::connect(endpoint)?;
    write_frame(&mut stream, msg)
}

/// Connects to an active Glimpse IPC server, sends a request, and reads one reply frame.
pub fn request_reply<Req: Serialize, Resp: DeserializeOwned>(
    endpoint: &str,
    req: &Req,
) -> Result<Resp, IpcError> {
    let mut stream = imp::connect(endpoint)?;
    write_frame(&mut stream, req)?;
    read_frame(&mut stream)
}

pub fn read_message<T: DeserializeOwned>(stream: &mut IpcStream) -> Result<T, IpcError> {
    read_frame(stream)
}

pub fn write_message<T: Serialize>(stream: &mut IpcStream, msg: &T) -> Result<(), IpcError> {
    write_frame(stream, msg)
}

pub fn is_endpoint_alive(endpoint: &str) -> bool {
    imp::connect(endpoint).is_ok()
}

// Keep Read/Write trait imports live across cfg splits.
#[allow(dead_code)]
fn _assert_stream_traits<T: Read + Write>() {}
