//! TLS connection to the monitor's IP Control port.
//!
//! The monitor uses a self-signed certificate (CN "Samsung IP Control G2") that no
//! CA vouches for, so normal validation is switched off and replaced with a
//! SHA-256 pin of the leaf certificate recorded at pairing time.
//!
//! Note: every G70D measured so far presents the *same* certificate, so the pin
//! proves "this is a Samsung IP Control endpoint", not "this is my monitor". The
//! token is the real credential; the pin stops it being sent to arbitrary hosts.

use std::io;
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use native_tls::{Protocol, TlsConnector};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::http;

pub type Fingerprint = [u8; 32];

pub fn fingerprint_hex(fp: &Fingerprint) -> String {
    fp.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn parse_fingerprint(s: &str) -> Option<Fingerprint> {
    let s: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if s.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

#[derive(Debug, Clone)]
pub struct Exchange {
    pub status: u16,
    pub body: Vec<u8>,
    pub fingerprint: Option<Fingerprint>,
}

fn resolve(host: &str, port: u16) -> Result<SocketAddr> {
    (host, port)
        .to_socket_addrs()
        .map_err(|source| Error::Unreachable { host: host.to_string(), source })?
        .next()
        .ok_or_else(|| Error::Unreachable {
            host: host.to_string(),
            source: io::Error::new(io::ErrorKind::NotFound, "no address"),
        })
}

fn connect_tcp(host: &str, port: u16, timeout: Duration) -> Result<TcpStream> {
    let addr = resolve(host, port)?;
    let tcp = TcpStream::connect_timeout(&addr, timeout.min(Duration::from_secs(5))).map_err(|source| {
        if source.kind() == io::ErrorKind::TimedOut {
            Error::Timeout { host: host.to_string() }
        } else {
            Error::Unreachable { host: host.to_string(), source }
        }
    })?;
    tcp.set_read_timeout(Some(timeout)).ok();
    tcp.set_write_timeout(Some(timeout)).ok();
    tcp.set_nodelay(true).ok();
    Ok(tcp)
}

fn connector() -> Result<TlsConnector> {
    TlsConnector::builder()
        .danger_accept_invalid_certs(true)
        .danger_accept_invalid_hostnames(true)
        .use_sni(false)
        .min_protocol_version(Some(Protocol::Tlsv12))
        .build()
        .map_err(|e| Error::Tls { host: String::new(), message: e.to_string() })
}

fn fix_host(e: Error, host: &str) -> Error {
    match e {
        Error::Timeout { host: h } if h.is_empty() => Error::Timeout { host: host.to_string() },
        Error::Tls { host: h, message } if h.is_empty() => Error::Tls { host: host.to_string(), message },
        other => other,
    }
}

/// One HTTPS POST over a fresh connection (the monitor closes after each reply).
///
/// With `pin = Some(fp)`, the request body is only sent after the server's
/// certificate is confirmed to match.
pub fn post(host: &str, port: u16, body: &[u8], timeout: Duration, pin: Option<&Fingerprint>) -> Result<Exchange> {
    post_inner(host, port, body, timeout, pin).map_err(|e| fix_host(e, host))
}

fn post_inner(host: &str, port: u16, body: &[u8], timeout: Duration, pin: Option<&Fingerprint>) -> Result<Exchange> {
    let tcp = connect_tcp(host, port, timeout)?;
    let mut tls = connector()?.connect(host, tcp).map_err(|e| match e {
        native_tls::HandshakeError::Failure(e) => {
            let msg = e.to_string();
            if msg.to_ascii_lowercase().contains("timed out") {
                Error::Timeout { host: host.to_string() }
            } else {
                Error::Tls { host: host.to_string(), message: msg }
            }
        }
        native_tls::HandshakeError::WouldBlock(_) => Error::Timeout { host: host.to_string() },
    })?;

    let fingerprint = tls
        .peer_certificate()
        .ok()
        .flatten()
        .and_then(|c| c.to_der().ok())
        .map(|der| -> Fingerprint { Sha256::digest(&der).into() });

    if let Some(expected) = pin {
        match fingerprint {
            Some(actual) if &actual == expected => {}
            other => {
                let _ = tls.shutdown();
                return Err(Error::CertMismatch {
                    host: host.to_string(),
                    expected: fingerprint_hex(expected),
                    actual: other.map(|f| fingerprint_hex(&f)).unwrap_or_else(|| "none".into()),
                });
            }
        }
    }

    http::write_post(&mut tls, host, port, body).map_err(|e| io_err(e, host))?;
    let resp = http::read_response(&mut tls)?;
    let _ = tls.shutdown();
    Ok(Exchange { status: resp.status, body: resp.body, fingerprint })
}

/// Plain HTTP GET, used for discovery (`:8001/api/v2/`).
pub fn http_get(host: &str, port: u16, path: &str, timeout: Duration) -> Result<Vec<u8>> {
    let mut tcp = connect_tcp(host, port, timeout).map_err(|e| fix_host(e, host))?;
    http::write_get(&mut tcp, host, port, path).map_err(|e| io_err(e, host))?;
    let resp = http::read_response(&mut tcp).map_err(|e| fix_host(e, host))?;
    if resp.status != 200 {
        return Err(Error::Http(format!("HTTP {}", resp.status)));
    }
    Ok(resp.body)
}

fn io_err(e: io::Error, host: &str) -> Error {
    if matches!(e.kind(), io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock) {
        Error::Timeout { host: host.to_string() }
    } else {
        Error::Unreachable { host: host.to_string(), source: e }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_round_trip() {
        let fp = parse_fingerprint("8E:0C:2F:EB:48:6F:16:5F:25:4A:E6:A0:DB:B0:D7:9B:77:B5:43:A2:D1:BE:3A:9D:15:0A:0C:98:F3:79:3D:17").unwrap();
        assert_eq!(fingerprint_hex(&fp), "8e0c2feb486f165f254ae6a0dbb0d79b77b543a2d1be3a9d150a0c98f3793d17");
        assert_eq!(parse_fingerprint(&fingerprint_hex(&fp)), Some(fp));
        assert_eq!(parse_fingerprint("abc"), None);
    }
}
