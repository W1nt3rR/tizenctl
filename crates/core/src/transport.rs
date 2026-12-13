//! TLS connection to the monitor's IP Control port.
//!
//! The monitor uses a self-signed certificate (CN "Samsung IP Control G2") that no
//! CA vouches for, so normal validation is switched off and replaced with a
//! SHA-256 pin of the leaf certificate recorded at pairing time.
//!
//! Note: every G70D measured so far presents the *same* certificate, so the pin
//! proves "this is a Samsung IP Control endpoint", not "this is my monitor". The
//! token is the real credential; the pin stops it being sent to arbitrary hosts.

use std::cell::Cell;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::rc::Rc;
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

/// Whether a TCP connection to `host:port` succeeds within `timeout`. It is
/// closed again at once, without TLS.
pub fn port_open(host: &str, port: u16, timeout: Duration) -> bool {
    connect_tcp(host, port, timeout).is_ok()
}

fn connector(host: &str) -> Result<TlsConnector> {
    TlsConnector::builder()
        .danger_accept_invalid_certs(true)
        .danger_accept_invalid_hostnames(true)
        .use_sni(false)
        .min_protocol_version(Some(Protocol::Tlsv12))
        .build()
        .map_err(|e| Error::Tls { host: host.to_string(), message: e.to_string() })
}

/// The socket, remembering the last I/O error it returned.
///
/// On Windows native-tls hides the `io::Error` behind a handshake failure (its
/// `source()` skips it, and the message text is localised), so this is the only
/// reliable way to tell a handshake timeout or reset from a real TLS problem.
#[derive(Debug)]
struct Tracked {
    tcp: TcpStream,
    last_error: Rc<Cell<Option<io::ErrorKind>>>,
}

impl Read for Tracked {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let r = self.tcp.read(buf);
        match &r {
            Err(e) => self.last_error.set(Some(e.kind())),
            // The peer closed the connection: the same network failure as a reset.
            Ok(0) if !buf.is_empty() => self.last_error.set(Some(io::ErrorKind::UnexpectedEof)),
            Ok(_) => {}
        }
        r
    }
}

impl Write for Tracked {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tcp.write(buf).inspect_err(|e| self.last_error.set(Some(e.kind())))
    }
    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

/// Classifies a failed handshake by the socket error underneath it, if any.
fn handshake_error(host: &str, socket: Option<io::ErrorKind>, message: String) -> Error {
    use io::ErrorKind::*;
    match socket {
        Some(TimedOut | WouldBlock) => Error::Timeout { host: host.to_string() },
        Some(kind @ (ConnectionReset | ConnectionAborted | UnexpectedEof | BrokenPipe | NotConnected)) => {
            Error::Unreachable { host: host.to_string(), source: io::Error::new(kind, message) }
        }
        _ => Error::Tls { host: host.to_string(), message },
    }
}

/// One HTTPS POST over a fresh connection (the monitor closes after each reply).
///
/// With `pin = Some(fp)`, the request body is only sent after the server's
/// certificate is confirmed to match.
pub fn post(host: &str, port: u16, body: &[u8], timeout: Duration, pin: Option<&Fingerprint>) -> Result<Exchange> {
    let tcp = connect_tcp(host, port, timeout)?;
    let last_error = Rc::new(Cell::new(None));
    let stream = Tracked { tcp, last_error: Rc::clone(&last_error) };
    let mut tls = connector(host)?.connect(host, stream).map_err(|e| match e {
        native_tls::HandshakeError::Failure(e) => handshake_error(host, last_error.get(), e.to_string()),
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
    let resp = http::read_response(&mut tls, host)?;
    let _ = tls.shutdown();
    Ok(Exchange { status: resp.status, body: resp.body, fingerprint })
}

/// Plain HTTP GET, used for discovery (`:8001/api/v2/`).
pub fn http_get(host: &str, port: u16, path: &str, timeout: Duration) -> Result<Vec<u8>> {
    let mut tcp = connect_tcp(host, port, timeout)?;
    http::write_get(&mut tcp, host, port, path).map_err(|e| io_err(e, host))?;
    let resp = http::read_response(&mut tcp, host)?;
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
    fn handshake_errors_by_socket_kind() {
        let e = |k| handshake_error("h", k, "localised text".into());
        assert!(matches!(e(Some(io::ErrorKind::TimedOut)), Error::Timeout { .. }));
        assert!(e(Some(io::ErrorKind::ConnectionReset)).is_offline());
        assert!(matches!(e(None), Error::Tls { .. }));
        assert!(matches!(e(Some(io::ErrorKind::InvalidData)), Error::Tls { .. }));
    }

    /// A host that accepts the connection but never answers the handshake, like a
    /// monitor rejoining the network, must read as a timeout (offline), not TLS.
    #[test]
    fn stalled_handshake_is_a_timeout() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hold = std::thread::spawn(move || {
            let (_conn, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_millis(1500));
        });
        let e = post("127.0.0.1", port, b"{}", Duration::from_millis(400), None).unwrap_err();
        assert!(matches!(e, Error::Timeout { .. }), "{e:?}");
        hold.join().unwrap();
    }

    /// A connection closed during the handshake is a network problem, not TLS.
    #[test]
    fn dropped_handshake_is_unreachable() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let drop_it = std::thread::spawn(move || {
            let (conn, _) = listener.accept().unwrap();
            drop(conn);
        });
        let e = post("127.0.0.1", port, b"{}", Duration::from_secs(2), None).unwrap_err();
        drop_it.join().unwrap();
        assert!(e.is_offline(), "{e:?}");
    }

    #[test]
    fn fingerprint_round_trip() {
        let fp = parse_fingerprint(
            "8E:0C:2F:EB:48:6F:16:5F:25:4A:E6:A0:DB:B0:D7:9B:77:B5:43:A2:D1:BE:3A:9D:15:0A:0C:98:F3:79:3D:17",
        )
        .unwrap();
        assert_eq!(fingerprint_hex(&fp), "8e0c2feb486f165f254ae6a0dbb0d79b77b543a2d1be3a9d150a0c98f3793d17");
        assert_eq!(parse_fingerprint(&fingerprint_hex(&fp)), Some(fp));
        assert_eq!(parse_fingerprint("abc"), None);
    }
}
