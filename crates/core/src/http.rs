//! Minimal HTTP/1.1 request writer and response reader.
//!
//! The Samsung IP Control server is picky: extra headers have been reported to
//! break some firmware, it closes the connection after every reply, and it writes
//! `Content-length:42` (lower-case `l`, no space). So we write exactly the headers
//! known to work and parse the reply leniently.

use std::io::{self, Read, Write};

use crate::error::{Error, Result};

const MAX_HEADER: usize = 16 * 1024;
const MAX_BODY: usize = 1024 * 1024;

pub fn write_post<W: Write>(w: &mut W, host: &str, port: u16, body: &[u8]) -> io::Result<()> {
    let head = format!(
        "POST / HTTP/1.1\r\nHost: {host}:{port}\r\nAccept: application/json\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    // One write so the request leaves in as few TLS records as possible.
    let mut buf = Vec::with_capacity(head.len() + body.len());
    buf.extend_from_slice(head.as_bytes());
    buf.extend_from_slice(body);
    w.write_all(&buf)?;
    w.flush()
}

pub fn write_get<W: Write>(w: &mut W, host: &str, port: u16, path: &str) -> io::Result<()> {
    let head = format!("GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nAccept: */*\r\nConnection: close\r\n\r\n");
    w.write_all(head.as_bytes())?;
    w.flush()
}

#[derive(Debug)]
pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Reads one response from `host`. Stops at `Content-Length` when present, otherwise
/// at EOF. A connection reset after a complete body is not an error.
pub fn read_response<R: Read>(r: &mut R, host: &str) -> Result<Response> {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > MAX_HEADER {
            return Err(Error::Http("header too large".into()));
        }
        let n = read_some(r, &mut chunk, host)?;
        if n == 0 {
            return Err(Error::Http("connection closed before headers ended".into()));
        }
        buf.extend_from_slice(&chunk[..n]);
    };

    let head = std::str::from_utf8(&buf[..header_end]).map_err(|_| Error::Http("non-UTF-8 header".into()))?;
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or_default();
    let status = parse_status(status_line)?;

    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(value.parse().map_err(|_| Error::Http(format!("bad Content-Length {value:?}")))?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") && value.to_ascii_lowercase().contains("chunked") {
            chunked = true;
        }
    }

    let mut body = buf[header_end + 4..].to_vec();
    match content_length {
        Some(len) if !chunked => {
            if len > MAX_BODY {
                return Err(Error::Http("body too large".into()));
            }
            while body.len() < len {
                let n = read_some(r, &mut chunk, host)?;
                if n == 0 {
                    return Err(Error::Http(format!("body truncated at {} of {len} bytes", body.len())));
                }
                body.extend_from_slice(&chunk[..n]);
            }
            body.truncate(len);
        }
        _ => {
            loop {
                let n = match read_some(r, &mut chunk, host) {
                    Ok(n) => n,
                    // A stall is never the end of the body: the server closes the
                    // connection when it is done.
                    Err(e @ Error::Timeout { .. }) => return Err(e),
                    // Without a length, EOF and reset both mean "done". A chunked
                    // body cut short fails in `dechunk`.
                    Err(_) if !body.is_empty() => 0,
                    Err(e) => return Err(e),
                };
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&chunk[..n]);
                if body.len() > MAX_BODY {
                    return Err(Error::Http("body too large".into()));
                }
            }
            if chunked {
                body = dechunk(&body)?;
            }
        }
    }
    Ok(Response { status, body })
}

fn read_some<R: Read>(r: &mut R, buf: &mut [u8], host: &str) -> Result<usize> {
    loop {
        match r.read(buf) {
            Ok(n) => return Ok(n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), io::ErrorKind::UnexpectedEof | io::ErrorKind::ConnectionAborted) => {
                return Ok(0)
            }
            Err(e) if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) => {
                return Err(Error::Timeout { host: host.to_string() })
            }
            Err(e) => return Err(Error::Http(e.to_string())),
        }
    }
}

fn parse_status(line: &str) -> Result<u16> {
    let mut parts = line.split_whitespace();
    let proto = parts.next().unwrap_or_default();
    if !proto.starts_with("HTTP/") {
        return Err(Error::Http(format!("not an HTTP response: {line:?}")));
    }
    parts.next().and_then(|s| s.parse().ok()).ok_or_else(|| Error::Http(format!("bad status line {line:?}")))
}

fn dechunk(mut data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = find(data, b"\r\n").ok_or_else(|| Error::Http("bad chunk".into()))?;
        let size_str = std::str::from_utf8(&data[..eol]).map_err(|_| Error::Http("bad chunk".into()))?;
        let size_str = size_str.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_str, 16).map_err(|_| Error::Http("bad chunk size".into()))?;
        data = &data[eol + 2..];
        if size == 0 {
            return Ok(out);
        }
        if data.len() < size {
            return Err(Error::Http("chunk truncated".into()));
        }
        out.extend_from_slice(&data[..size]);
        data = data.get(size + 2..).unwrap_or_default();
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feeds data in small pieces to exercise the incremental reader.
    struct Trickle<'a>(&'a [u8], usize);
    impl Read for Trickle<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.0.len().min(self.1).min(buf.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn samsung_style_header() {
        // Byte-for-byte what the G70D sends.
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json; charset=\"utf-8\"\r\n\
Server: Samsung IP Control Server/1.0\r\nContent-length:42\r\nConnection: close\r\n\r\n\
{\"code\": -32700, \"message\": \"Parse error\"}";
        for step in [1, 3, 7, 4096] {
            let r = read_response(&mut Trickle(raw, step), "x").unwrap();
            assert_eq!(r.status, 200);
            assert_eq!(r.body, br#"{"code": -32700, "message": "Parse error"}"#);
        }
    }

    #[test]
    fn ignores_trailing_bytes_past_length() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}garbage";
        assert_eq!(read_response(&mut &raw[..], "x").unwrap().body, b"{}");
    }

    #[test]
    fn body_to_eof_without_length() {
        let raw = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"a\":1}";
        assert_eq!(read_response(&mut &raw[..], "x").unwrap().body, br#"{"a":1}"#);
    }

    /// Returns its data, then fails with `kind` instead of reaching EOF.
    struct ThenFail<'a>(&'a [u8], io::ErrorKind);
    impl Read for ThenFail<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                return Err(self.1.into());
            }
            let n = self.0.len().min(buf.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    #[test]
    fn stall_mid_body_is_a_timeout() {
        let raw = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"a\":";
        let e = read_response(&mut ThenFail(raw, io::ErrorKind::TimedOut), "x").unwrap_err();
        assert!(matches!(e, Error::Timeout { .. }), "{e:?}");
        // A reset after the body, without a length, still ends it.
        let raw = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"a\":1}";
        let r = read_response(&mut ThenFail(raw, io::ErrorKind::ConnectionReset), "x").unwrap();
        assert_eq!(r.body, br#"{"a":1}"#);
    }

    #[test]
    fn chunked() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n";
        assert_eq!(read_response(&mut &raw[..], "x").unwrap().body, b"abcde");
    }

    #[test]
    fn truncated_body_is_error() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n{}";
        assert!(read_response(&mut &raw[..], "x").is_err());
    }

    #[test]
    fn non_http_is_error() {
        let raw = b"MDCSTART<<TLS>>\r\n\r\n";
        assert!(read_response(&mut &raw[..], "x").is_err());
    }

    #[test]
    fn request_shape() {
        let mut out = Vec::new();
        write_post(&mut out, "192.0.2.10", 1516, b"{}").unwrap();
        assert_eq!(
            out,
            b"POST / HTTP/1.1\r\nHost: 192.0.2.10:1516\r\nAccept: application/json\r\n\
Content-Type: application/json\r\nContent-Length: 2\r\n\r\n{}"
        );
    }
}
