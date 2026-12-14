//! Zero-bloat OS-native HTTP(S) GET transport replacing `ureq + rustls + ring + webpki-roots`.
//!
//! - **Windows**: calls `winhttp.dll` directly via `windows::Win32::Networking::WinHttp`
//!   (native SChannel TLS 1.3, OS certificate store, automatic system/PAC proxy, native gzip).
//! - **macOS & Linux**: invokes the OS `/usr/bin/curl` (on macOS, Apple's SIP-protected native
//!   curl linked against system TLS/Keychain & proxy) with streaming stdout reads so zero
//!   third-party TLS/crypto stack is statically linked into any Glimpse binary.

use std::{io::Write, time::Duration};

use anyhow::{Context, Result, bail};

pub(crate) struct HttpGetOptions<'a> {
    pub user_agent: &'a str,
    pub timeout: Duration,
    pub etag: Option<&'a str>,
    pub accept: Option<&'a str>,
    pub max_bytes: u64,
}

pub(crate) struct HttpResponseMeta {
    pub status: u16,
    pub etag: Option<String>,
}

/// Parses an HTTP(S) URL into `(is_https, host, port, path_and_query)`.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn parse_http_url(url: &str) -> Result<(bool, String, u16, String)> {
    let trimmed = url.trim();
    let (is_https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        bail!("unsupported URL scheme: {trimmed}");
    };
    let (authority, path_and_query) = match rest.find(['/', '?', '#']) {
        Some(idx) => {
            let tail = &rest[idx..];
            let without_frag = tail.split('#').next().unwrap_or("");
            let path = if without_frag.is_empty() || without_frag.starts_with('?') {
                format!("/{without_frag}")
            } else {
                without_frag.to_string()
            };
            (&rest[..idx], path)
        }
        None => (rest, "/".to_string()),
    };
    let default_port = if is_https { 443 } else { 80 };
    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some(close) = after_open.find(']') else {
            bail!("invalid IPv6 authority in URL: {trimmed}");
        };
        let host = &after_open[..close];
        let port = match after_open[close + 1..].strip_prefix(':') {
            Some(p) => p.parse::<u16>().context("invalid URL port")?,
            None => default_port,
        };
        (host.to_string(), port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p.parse::<u16>().context("invalid URL port")?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), default_port)
    };
    if host.is_empty() {
        bail!("missing host in URL: {trimmed}");
    }
    Ok((is_https, host, port, path_and_query))
}

/// Performs an HTTP(S) GET request, streaming response body chunks into `sink` (only when status is
/// 2xx) up to `opts.max_bytes`, and returns `(status, etag)`.
pub(crate) fn http_get_to_writer<W: Write>(
    url: &str,
    opts: &HttpGetOptions<'_>,
    sink: &mut W,
) -> Result<HttpResponseMeta> {
    #[cfg(target_os = "windows")]
    {
        winhttp_get(url, opts, sink)
    }
    #[cfg(not(target_os = "windows"))]
    {
        unix_curl_get(url, opts, sink)
    }
}

/// Convenience helper performing an HTTP(S) GET into an in-memory `Vec<u8>`.
pub(crate) fn http_get_bytes(
    url: &str,
    opts: &HttpGetOptions<'_>,
) -> Result<(HttpResponseMeta, Vec<u8>)> {
    let mut body = Vec::new();
    let meta = http_get_to_writer(url, opts, &mut body)?;
    Ok((meta, body))
}

#[cfg(target_os = "windows")]
fn winhttp_get<W: Write>(
    url: &str,
    opts: &HttpGetOptions<'_>,
    sink: &mut W,
) -> Result<HttpResponseMeta> {
    use std::ffi::c_void;
    use windows::Win32::Networking::WinHttp::{
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_DECOMPRESSION_FLAG_DEFLATE,
        WINHTTP_DECOMPRESSION_FLAG_GZIP, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
        WINHTTP_OPTION_DECOMPRESSION, WINHTTP_QUERY_ETAG, WINHTTP_QUERY_FLAG_NUMBER,
        WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    };
    use windows_core::{HSTRING, PCWSTR, w};

    struct WinHttpHandle(*mut c_void);
    impl Drop for WinHttpHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Valid WinHTTP handle opened by WinHttpOpen/Connect/OpenRequest.
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    let (is_https, host, port, path_and_query) = parse_http_url(url)?;
    let agent_w = HSTRING::from(opts.user_agent);
    let host_w = HSTRING::from(host);
    let path_w = HSTRING::from(path_and_query);

    // SAFETY: All HSTRING pointers remain valid for the duration of each synchronous WinHTTP call.
    unsafe {
        let session = WinHttpOpen(
            &agent_w,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            bail!("WinHttpOpen failed for {url}");
        }
        let session = WinHttpHandle(session);

        let timeout_ms = opts.timeout.as_millis().min(i32::MAX as u128) as i32;
        let _ = WinHttpSetTimeouts(session.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms);

        let decomp =
            (WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE).to_ne_bytes();
        let _ = WinHttpSetOption(
            Some(session.0 as *const c_void),
            WINHTTP_OPTION_DECOMPRESSION,
            Some(&decomp),
        );

        let connect = WinHttpConnect(session.0, &host_w, port, 0);
        if connect.is_null() {
            bail!("WinHttpConnect failed for {url}");
        }
        let connect = WinHttpHandle(connect);

        let flags = if is_https {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let request = WinHttpOpenRequest(
            connect.0,
            w!("GET"),
            &path_w,
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if request.is_null() {
            bail!("WinHttpOpenRequest failed for {url}");
        }
        let request = WinHttpHandle(request);

        let mut header_str = String::new();
        if let Some(tag) = opts.etag {
            header_str.push_str("If-None-Match: ");
            header_str.push_str(tag);
            header_str.push_str("\r\n");
        }
        if let Some(accept) = opts.accept {
            header_str.push_str("Accept: ");
            header_str.push_str(accept);
            header_str.push_str("\r\n");
        }
        let headers_utf16: Vec<u16> = header_str.encode_utf16().collect();
        let headers_slice = (!headers_utf16.is_empty()).then_some(headers_utf16.as_slice());

        WinHttpSendRequest(request.0, headers_slice, None, 0, 0, 0)
            .with_context(|| format!("WinHttpSendRequest failed for {url}"))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .with_context(|| format!("WinHttpReceiveResponse failed for {url}"))?;

        let mut status_code: u32 = 0;
        let mut status_len = std::mem::size_of::<u32>() as u32;
        let mut index: u32 = 0;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut status_code).cast::<c_void>()),
            &raw mut status_len,
            &raw mut index,
        )
        .with_context(|| format!("WinHttpQueryHeaders(status) failed for {url}"))?;

        let mut etag_buf = [0u16; 256];
        let mut etag_bytes = (etag_buf.len() * 2) as u32;
        let mut etag_idx: u32 = 0;
        let etag = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_ETAG,
            PCWSTR::null(),
            Some(etag_buf.as_mut_ptr().cast::<c_void>()),
            &raw mut etag_bytes,
            &raw mut etag_idx,
        )
        .ok()
        .map(|()| {
            let units = (etag_bytes as usize / 2).min(etag_buf.len());
            String::from_utf16_lossy(&etag_buf[..units])
                .trim_end_matches('\0')
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty());

        let status = status_code as u16;
        if (200..300).contains(&status) {
            let mut total: u64 = 0;
            let mut buf = [0u8; 64 * 1024];
            loop {
                let mut read_n: u32 = 0;
                WinHttpReadData(
                    request.0,
                    buf.as_mut_ptr().cast::<c_void>(),
                    buf.len() as u32,
                    &raw mut read_n,
                )
                .with_context(|| format!("WinHttpReadData failed for {url}"))?;
                if read_n == 0 {
                    break;
                }
                total = total.saturating_add(u64::from(read_n));
                if total > opts.max_bytes {
                    bail!("remote payload exceeded limit of {} bytes", opts.max_bytes);
                }
                sink.write_all(&buf[..read_n as usize])?;
            }
        }

        Ok(HttpResponseMeta { status, etag })
    }
}

#[cfg(not(target_os = "windows"))]
fn unix_curl_get<W: Write>(
    url: &str,
    opts: &HttpGetOptions<'_>,
    sink: &mut W,
) -> Result<HttpResponseMeta> {
    use std::{
        fs,
        io::Read,
        process::{Command, Stdio},
        sync::atomic::{AtomicU64, Ordering},
    };

    static SEQ: AtomicU64 = AtomicU64::new(1);
    let hdr_path = std::env::temp_dir().join(format!(
        "glimpse-http-{}-{}.hdr",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    struct TempCleanup(std::path::PathBuf);
    impl Drop for TempCleanup {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }
    let _cleanup = TempCleanup(hdr_path.clone());

    let curl_bin = if std::path::Path::new("/usr/bin/curl").is_file() {
        "/usr/bin/curl"
    } else {
        "curl"
    };
    let timeout_secs = opts.timeout.as_secs().max(1).to_string();
    let mut cmd = Command::new(curl_bin);
    cmd.args([
        "-sS",
        "-L",
        "--compressed",
        "--max-time",
        &timeout_secs,
        "-A",
        opts.user_agent,
        "-D",
    ])
    .arg(&hdr_path);

    if let Some(tag) = opts.etag {
        cmd.args(["-H", &format!("If-None-Match: {tag}")]);
    }
    if let Some(accept) = opts.accept {
        cmd.args(["-H", &format!("Accept: {accept}")]);
    }
    cmd.arg("--").arg(url);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to launch native curl for {url}"))?;
    let mut stdout = child.stdout.take().context("curl stdout pipe missing")?;

    let mut total: u64 = 0;
    let mut buf = [0u8; 64 * 1024];
    let mut overflow = false;
    loop {
        let n = stdout.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > opts.max_bytes {
            overflow = true;
            let _ = child.kill();
            break;
        }
        sink.write_all(&buf[..n])?;
    }

    let output = child.wait_with_output()?;
    if overflow {
        bail!("remote payload exceeded limit of {} bytes", opts.max_bytes);
    }
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("HTTP GET failed for {url}: {}", stderr.trim());
    }

    let raw_headers = fs::read_to_string(&hdr_path).unwrap_or_default();
    let (status, etag) = parse_final_http_headers(&raw_headers);
    if status == 0 {
        bail!("could not parse HTTP status for {url}");
    }
    Ok(HttpResponseMeta { status, etag })
}

/// Parses the last HTTP response header block (after redirects) from raw header text.
#[cfg_attr(target_os = "windows", allow(dead_code))]
pub(crate) fn parse_final_http_headers(raw: &str) -> (u16, Option<String>) {
    let mut status: u16 = 0;
    let mut etag: Option<String> = None;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("HTTP/") {
            let next_status = trimmed
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse::<u16>().ok())
                .unwrap_or(0);
            if next_status > 0 {
                status = next_status;
                etag = None;
            }
            continue;
        }
        if let Some((name, val)) = trimmed.split_once(':')
            && name.trim().eq_ignore_ascii_case("etag")
        {
            let v = val.trim();
            if !v.is_empty() {
                etag = Some(v.to_string());
            }
        }
    }
    (status, etag)
}
