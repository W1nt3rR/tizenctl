//! Wake-on-LAN magic packet. Works only if the monitor keeps its network up in
//! standby (Samsung: "Power On with Mobile" under Expert Settings).

use std::net::{Ipv4Addr, UdpSocket};

pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let hex: String = s.chars().filter(|c| c.is_ascii_hexdigit()).collect();
    if hex.len() != 12 {
        return None;
    }
    let mut mac = [0u8; 6];
    for (i, b) in mac.iter_mut().enumerate() {
        *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(mac)
}

pub fn magic_packet(mac: [u8; 6]) -> [u8; 102] {
    let mut p = [0xFFu8; 102];
    for i in 0..16 {
        p[6 + i * 6..12 + i * 6].copy_from_slice(&mac);
    }
    p
}

/// Sends the packet to the global broadcast and to the /24 broadcast of `host`.
pub fn wake(mac: &str, host: &str) -> std::io::Result<()> {
    let mac = parse_mac(mac).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "bad MAC address"))?;
    let packet = magic_packet(mac);
    let sock = UdpSocket::bind("0.0.0.0:0")?;
    sock.set_broadcast(true)?;
    let mut targets = vec![Ipv4Addr::BROADCAST];
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        let [a, b, c, _] = ip.octets();
        targets.push(Ipv4Addr::new(a, b, c, 255));
    }
    for t in targets {
        for port in [9u16, 7] {
            let _ = sock.send_to(&packet, (t, port));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packet() {
        let mac = parse_mac("02:11:22:33:44:55").unwrap();
        let p = magic_packet(mac);
        assert_eq!(&p[..6], &[0xFF; 6]);
        assert_eq!(&p[6..12], &mac);
        assert_eq!(&p[96..102], &mac);
        assert!(parse_mac("nope").is_none());
    }
}
