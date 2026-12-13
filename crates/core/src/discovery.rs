//! Finding Samsung Tizen monitors on the LAN.
//!
//! SSDP first (fast, finds everything that answers multicast); a /24 scan of
//! port 8001 as fallback because multicast often leaves on the wrong adapter
//! (Hyper-V, VPN) on Windows. Each candidate is confirmed via `:8001/api/v2/`.
//!
//! The sweep connects to every address on the subnet, so only an explicit user
//! action (`setup`, `discover`) may use it; background rediscovery is SSDP only.

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::transport;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Found {
    pub host: String,
    pub name: String,
    pub model: String,
    pub duid: String,
    pub mac: String,
    pub os: String,
    pub power: String,
    /// `wireless` or `wired`, as the device reports it.
    pub network: String,
}

/// When to sweep the subnet on top of SSDP.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sweep {
    /// SSDP only. For anything automatic.
    Never,
    /// Sweep when SSDP found nothing.
    IfNothingFound,
    Always,
}

const SSDP_ADDR: &str = "239.255.255.250:1900";
const SEARCH_TARGETS: &[&str] =
    &["urn:samsung.com:device:RemoteControlReceiver:1", "urn:dial-multiscreen-org:service:dial:1"];

/// Finds monitors.
pub fn discover(wait: Duration, sweep: Sweep) -> Vec<Found> {
    let mut hosts: BTreeSet<Ipv4Addr> = ssdp(wait).into_iter().collect();
    if sweep == Sweep::Always || (sweep == Sweep::IfNothingFound && hosts.is_empty()) {
        hosts.extend(sweep_subnet());
    }
    let found = Arc::new(Mutex::new(Vec::new()));
    let threads: Vec<_> = hosts
        .into_iter()
        .map(|ip| {
            let found = Arc::clone(&found);
            std::thread::spawn(move || {
                if let Some(f) = identify(&ip.to_string()) {
                    found.lock().unwrap().push(f);
                }
            })
        })
        .collect();
    for t in threads {
        let _ = t.join();
    }
    let mut v = Arc::try_unwrap(found).map(|m| m.into_inner().unwrap()).unwrap_or_default();
    v.sort_by(|a, b| a.host.cmp(&b.host));
    v
}

/// Asks `:8001/api/v2/` what a host is. None if it is not a Samsung Tizen device.
pub fn identify(host: &str) -> Option<Found> {
    let body = transport::http_get(host, 8001, "/api/v2/", Duration::from_secs(3)).ok()?;
    let mut f = parse_api_v2(host, &body)?;
    // The device only reports its Wi-Fi MAC. On Ethernet, wake-on-LAN needs the
    // wired adapter's, which the ARP table has (we just talked to it).
    if f.network.eq_ignore_ascii_case("wired") {
        if let Some(mac) = host.parse().ok().and_then(arp_mac) {
            f.mac = mac;
        }
    }
    Some(f)
}

/// The MAC address answering for `ip` on the local network.
fn arp_mac(ip: Ipv4Addr) -> Option<String> {
    use windows::Win32::NetworkManagement::IpHelper::SendARP;
    let mut mac = [0u8; 8];
    let mut len = mac.len() as u32;
    // IPAddr is the address in network byte order, i.e. the octets in memory order.
    let dest = u32::from_ne_bytes(ip.octets());
    let r = unsafe { SendARP(dest, 0, mac.as_mut_ptr().cast(), &mut len) };
    (r == 0 && len == 6).then(|| format_mac(&mac[..6]))
}

fn format_mac(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join(":")
}

pub fn parse_api_v2(host: &str, body: &[u8]) -> Option<Found> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let d = v.get("device")?;
    let s = |k: &str| d.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let os = s("OS");
    if !os.eq_ignore_ascii_case("tizen") && !s("type").contains("Samsung") {
        return None;
    }
    let duid = if !s("duid").is_empty() { s("duid") } else { s("id") };
    Some(Found {
        host: host.to_string(),
        name: unescape(&s("name")),
        model: s("modelName"),
        duid,
        mac: s("wifiMac"),
        os,
        power: s("PowerState"),
        network: s("networkType"),
    })
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&#39;", "'")
}

/// The local IPv4 address used for the default route.
pub fn primary_ipv4() -> Option<Ipv4Addr> {
    let s = UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?; // TEST-NET, nothing is sent
    match s.local_addr().ok()?.ip() {
        IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

fn ssdp(wait: Duration) -> Vec<Ipv4Addr> {
    let bind_ip = primary_ipv4().unwrap_or(Ipv4Addr::UNSPECIFIED);
    let Ok(sock) = UdpSocket::bind(SocketAddr::new(IpAddr::V4(bind_ip), 0)) else { return Vec::new() };
    let _ = sock.set_multicast_ttl_v4(2);
    let _ = sock.set_read_timeout(Some(Duration::from_millis(200)));
    for st in SEARCH_TARGETS {
        let msg =
            format!("M-SEARCH * HTTP/1.1\r\nHOST: {SSDP_ADDR}\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: {st}\r\n\r\n");
        let _ = sock.send_to(msg.as_bytes(), SSDP_ADDR);
    }
    let mut out = BTreeSet::new();
    let deadline = Instant::now() + wait;
    let mut buf = [0u8; 2048];
    while Instant::now() < deadline {
        if let Ok((n, SocketAddr::V4(from))) = sock.recv_from(&mut buf) {
            let text = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
            if text.contains("samsung") || SEARCH_TARGETS.iter().any(|st| text.contains(&st.to_ascii_lowercase())) {
                out.insert(*from.ip());
            }
        }
    }
    out.into_iter().collect()
}

/// Checks every address in the primary /24 for an open port 8001.
fn sweep_subnet() -> Vec<Ipv4Addr> {
    let Some(me) = primary_ipv4() else { return Vec::new() };
    let [a, b, c, _] = me.octets();
    let found = Arc::new(Mutex::new(Vec::new()));
    let next = Arc::new(Mutex::new(1u8));
    let workers: Vec<_> = (0..48)
        .map(|_| {
            let found = Arc::clone(&found);
            let next = Arc::clone(&next);
            std::thread::spawn(move || loop {
                let d = {
                    let mut n = next.lock().unwrap();
                    if *n == 255 {
                        return;
                    }
                    let d = *n;
                    *n += 1;
                    d
                };
                let ip = Ipv4Addr::new(a, b, c, d);
                if ip == me {
                    continue;
                }
                let addr = SocketAddr::new(IpAddr::V4(ip), 8001);
                if TcpStream::connect_timeout(&addr, Duration::from_millis(400)).is_ok() {
                    found.lock().unwrap().push(ip);
                }
            })
        })
        .collect();
    for w in workers {
        let _ = w.join();
    }
    let v = found.lock().unwrap().clone();
    v
}

/// Suggests a short name from the device name: `32" Odyssey G7 Left` -> `Left`.
pub fn suggest_name(device_name: &str, taken: &[String]) -> String {
    let base = device_name
        .split_whitespace()
        .last()
        .filter(|w| w.chars().all(|c| c.is_alphanumeric()) && w.len() <= 12)
        // Reserved by `config::check_name`.
        .filter(|w| !w.eq_ignore_ascii_case("all"))
        .map(str::to_string)
        .unwrap_or_else(|| "Monitor".to_string());
    if !taken.iter().any(|t| t.eq_ignore_ascii_case(&base)) {
        return base;
    }
    (2..).map(|i| format!("{base}{i}")).find(|n| !taken.iter().any(|t| t.eq_ignore_ascii_case(n))).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_g70d_reply() {
        let body = br#"{"device":{"OS":"Tizen","PowerState":"on","duid":"uuid:00000000-0000-test","id":"uuid:00000000-0000-test","modelName":"LS32DG702EUXDU","name":"32&quot; Odyssey G7 Left","networkType":"wireless","type":"Samsung SmartTV","wifiMac":"02:11:22:33:44:55"},"name":"x"}"#;
        let f = parse_api_v2("192.0.2.10", body).unwrap();
        assert_eq!(f.name, "32\" Odyssey G7 Left");
        assert_eq!(f.model, "LS32DG702EUXDU");
        assert_eq!(f.duid, "uuid:00000000-0000-test");
        assert_eq!(f.mac, "02:11:22:33:44:55");
        assert_eq!(f.network, "wireless");
    }

    #[test]
    fn mac_format() {
        assert_eq!(format_mac(&[2, 0x11, 0x22, 0x33, 0x44, 0x5f]), "02:11:22:33:44:5F");
    }

    #[test]
    fn rejects_non_samsung() {
        assert!(parse_api_v2("x", br#"{"device":{"OS":"Linux","type":"Router"}}"#).is_none());
        assert!(parse_api_v2("x", b"<html>").is_none());
    }

    #[test]
    fn names() {
        assert_eq!(suggest_name("32\" Odyssey G7 Left", &[]), "Left");
        assert_eq!(suggest_name("32\" Odyssey G7 Left", &["left".into()]), "Left2");
        assert_eq!(suggest_name("[TV] Samsung 7 Series (55)", &[]), "Monitor");
        assert_eq!(suggest_name("Odyssey ALL", &[]), "Monitor");
    }
}
