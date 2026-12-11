//! HTTPS GET over WinHTTP, for update checks and downloads.
//!
//! The monitors get a pinned, hand-written client (`transport`, `http`). This one
//! talks to the public internet, so it uses what Windows provides: normal
//! certificate validation, redirects, chunked bodies and the system proxy.

use std::ffi::c_void;
use std::io::{self, Read};
use std::time::Duration;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::Foundation::GetLastError;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts, INTERNET_DEFAULT_HTTPS_PORT,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_FLAG_NUMBER64, WINHTTP_QUERY_STATUS_CODE,
};

use crate::error::{Error, Result};

/// A WinHTTP handle, closed on drop.
struct Handle(*mut c_void);

impl Handle {
    fn new(h: *mut c_void, host: &str) -> Result<Handle> {
        if h.is_null() {
            Err(describe(unsafe { GetLastError() }.0, host))
        } else {
            Ok(Handle(h))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

/// An open response; read the body with [`Read`].
pub struct Response {
    pub status: u32,
    /// From `Content-Length`, when the server sent one.
    pub length: Option<u64>,
    // Fields drop in order: the request, then its connection, then the session.
    request: Handle,
    _connection: Handle,
    _session: Handle,
}

/// Sends `GET url` and waits for the response headers. `timeout` applies to each
/// step (resolve, connect, send, every read), not to the whole transfer.
pub fn get(url: &str, headers: &[(&str, &str)], timeout: Duration) -> Result<Response> {
    let (host, path) = split_url(url)?;
    let ms = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
    let agent = HSTRING::from(format!("tizenctl/{}", env!("CARGO_PKG_VERSION")));
    let extra: Vec<u16> =
        headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect::<String>().encode_utf16().collect();
    unsafe {
        let session = Handle::new(
            WinHttpOpen(&agent, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0),
            host,
        )?;
        WinHttpSetTimeouts(session.0, ms, ms, ms, ms).map_err(|e| describe(win32_code(&e), host))?;
        let connection =
            Handle::new(WinHttpConnect(session.0, &HSTRING::from(host), INTERNET_DEFAULT_HTTPS_PORT, 0), host)?;
        let request = Handle::new(
            WinHttpOpenRequest(
                connection.0,
                w!("GET"),
                &HSTRING::from(path),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            ),
            host,
        )?;
        let extra = (!extra.is_empty()).then_some(extra.as_slice());
        WinHttpSendRequest(request.0, extra, None, 0, 0, 0).map_err(|e| describe(win32_code(&e), host))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|e| describe(win32_code(&e), host))?;

        let mut status = 0u32;
        let mut len = 4u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut len,
            std::ptr::null_mut(),
        )
        .map_err(|e| describe(win32_code(&e), host))?;
        let mut length = 0u64;
        let mut len = 8u32;
        let length = WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER64,
            PCWSTR::null(),
            Some((&mut length as *mut u64).cast()),
            &mut len,
            std::ptr::null_mut(),
        )
        .ok()
        .map(|_| length);

        Ok(Response { status, length, request, _connection: connection, _session: session })
    }
}

impl Response {
    /// The whole body as text, refusing more than `limit` bytes.
    pub fn text(mut self, limit: u64) -> Result<String> {
        let mut body = Vec::new();
        self.by_ref().take(limit + 1).read_to_end(&mut body).map_err(|e| Error::Other(e.to_string()))?;
        if body.len() as u64 > limit {
            return Err(Error::Other(format!("response larger than {limit} bytes")));
        }
        String::from_utf8(body).map_err(|_| Error::Other("response is not UTF-8 text".into()))
    }
}

impl Read for Response {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let want = u32::try_from(buf.len()).unwrap_or(u32::MAX);
        let mut got = 0u32;
        unsafe { WinHttpReadData(self.request.0, buf.as_mut_ptr().cast(), want, &mut got) }
            .map_err(|e| io::Error::other(describe(win32_code(&e), "download").to_string()))?;
        Ok(got as usize)
    }
}

/// `https://host/path` into host and path. Nothing else (ports, credentials,
/// plain http) is needed for GitHub, so nothing else is accepted.
fn split_url(url: &str) -> Result<(&str, &str)> {
    let bad = || Error::Other(format!("not a plain https:// URL: {url}"));
    let rest = url.strip_prefix("https://").ok_or_else(bad)?;
    let (host, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return Err(bad());
    }
    Ok((host, if path.is_empty() { "/" } else { path }))
}

/// The Win32 error code inside an HRESULT made from one.
fn win32_code(e: &windows::core::Error) -> u32 {
    let h = e.code().0 as u32;
    if h & 0xFFFF_0000 == 0x8007_0000 {
        h & 0xFFFF
    } else {
        h
    }
}

fn describe(code: u32, host: &str) -> Error {
    let what = match code {
        12002 => "timed out",
        12007 => "name not resolved (is the PC online?)",
        12029 => "cannot connect",
        12030 => "the connection was closed",
        12152 => "invalid response",
        12156 => "redirect failed",
        12175 => "certificate or TLS error",
        _ => return Error::Other(format!("{host}: network error {code}")),
    };
    Error::Other(format!("{host}: {what}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(split_url("https://api.github.com/repos/a/b").unwrap(), ("api.github.com", "/repos/a/b"));
        assert_eq!(split_url("https://github.com").unwrap(), ("github.com", "/"));
        assert!(split_url("http://github.com/").is_err());
        assert!(split_url("https://user@github.com/").is_err());
        assert!(split_url("https://github.com:8443/").is_err());
        assert!(split_url("https:///x").is_err());
    }

    #[test]
    fn error_codes() {
        let e = windows::core::Error::from_hresult(windows::core::HRESULT(0x8007_2EE2u32 as i32));
        assert_eq!(win32_code(&e), 12002);
        assert_eq!(describe(12002, "h").to_string(), "h: timed out");
        assert_eq!(describe(1, "h").to_string(), "h: network error 1");
    }

    /// Needs the internet: `cargo test -p tizen-core web -- --ignored`.
    #[test]
    #[ignore]
    fn live_github() {
        let t = Duration::from_secs(20);
        let r = get(
            "https://api.github.com/repos/BurntSushi/ripgrep/releases/latest",
            &[("Accept", "application/vnd.github+json")],
            t,
        )
        .unwrap();
        assert_eq!(r.status, 200);
        assert!(r.text(4 << 20).unwrap().contains("\"tag_name\""));

        // Release downloads redirect to another host.
        let url = "https://github.com/BurntSushi/ripgrep/releases/download/14.1.1/ripgrep-14.1.1-x86_64-pc-windows-msvc.zip.sha256";
        let r = get(url, &[], t).unwrap();
        assert_eq!(r.status, 200);
        assert!(r.text(4096).unwrap().contains("ripgrep-14.1.1-x86_64-pc-windows-msvc.zip"));

        assert_eq!(get("https://api.github.com/repos/BurntSushi/no-such-repo-here", &[], t).unwrap().status, 404);
    }
}
