//! IP addresses, prefixes, MAC addresses and the mapped-v6 form devip
//! carries on the wire.

use std::fmt;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::str::FromStr;

/// An IPv4 or IPv6 address, as the `/net` files carry it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Ip {
    V4([u8; 4]),
    V6([u8; 16]),
}

impl Ip {
    /// IPv4-mapped IPv6 form (`::ffff:a.b.c.d`), 16 bytes: devip's carrier.
    pub fn to_v6(self) -> [u8; 16] {
        match self {
            Ip::V4(a) => {
                let mut out = [0u8; 16];
                out[10] = 0xff;
                out[11] = 0xff;
                out[12..].copy_from_slice(&a);
                out
            }
            Ip::V6(a) => a,
        }
    }

    /// The inverse of [`Ip::to_v6`]: a mapped address is v4 again.
    pub fn from_v6(bytes: [u8; 16]) -> Ip {
        if bytes[..10].iter().all(|b| *b == 0) && bytes[10] == 0xff && bytes[11] == 0xff {
            Ip::V4([bytes[12], bytes[13], bytes[14], bytes[15]])
        } else {
            Ip::V6(bytes)
        }
    }

    pub fn is_v4(self) -> bool {
        matches!(self, Ip::V4(_))
    }

    /// The address in its own family's width.
    pub fn to_bytes(self) -> Vec<u8> {
        match self {
            Ip::V4(a) => a.to_vec(),
            Ip::V6(a) => a.to_vec(),
        }
    }

    pub fn is_unspecified(self) -> bool {
        match self {
            Ip::V4(a) => a == [0; 4],
            Ip::V6(a) => a == [0; 16],
        }
    }

    pub fn is_loopback(self) -> bool {
        match self {
            Ip::V4(a) => a[0] == 127,
            Ip::V6(a) => a == [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
        }
    }

    pub fn is_multicast(self) -> bool {
        match self {
            Ip::V4(a) => (224..=239).contains(&a[0]),
            Ip::V6(a) => a[0] == 0xff,
        }
    }
}

impl FromStr for Ip {
    type Err = String;

    fn from_str(s: &str) -> Result<Ip, String> {
        if s.contains(':') {
            Ipv6Addr::from_str(s.trim_matches(|c| c == '[' || c == ']'))
                .map(|a| Ip::V6(a.octets()))
                .map_err(|_| format!("bad ip address syntax: {s}"))
        } else {
            Ipv4Addr::from_str(s).map(|a| Ip::V4(a.octets())).map_err(|_| format!("bad ip address syntax: {s}"))
        }
    }
}

impl fmt::Display for Ip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Ip::V4(a) => write!(f, "{}", Ipv4Addr::from(*a)),
            Ip::V6(a) => write!(f, "{}", Ipv6Addr::from(*a)),
        }
    }
}

impl fmt::Debug for Ip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// An address and a prefix length.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Prefix {
    pub addr: Ip,
    pub len: u8,
}

impl Prefix {
    pub fn new(addr: Ip, len: u8) -> Result<Prefix, String> {
        let max = if addr.is_v4() { 32 } else { 128 };
        if len > max {
            return Err(format!("bad prefix length {len}"));
        }
        Ok(Prefix { addr, len })
    }

    /// `addr/len`, or a bare address as a host prefix.
    pub fn parse(s: &str) -> Result<Prefix, String> {
        match s.split_once('/') {
            Some((a, l)) => {
                let addr = Ip::from_str(a)?;
                let len: u8 = l.parse().map_err(|_| format!("bad prefix length: {l}"))?;
                Prefix::new(addr, len)
            }
            None => {
                let addr = Ip::from_str(s)?;
                Prefix::new(addr, if addr.is_v4() { 32 } else { 128 })
            }
        }
    }

    /// The mask as an address of the same family.
    pub fn mask(&self) -> Ip {
        match self.addr {
            Ip::V4(_) => {
                let bits = if self.len == 0 { 0 } else { u32::MAX << (32 - self.len as u32) };
                Ip::V4(bits.to_be_bytes())
            }
            Ip::V6(_) => {
                let mut out = [0u8; 16];
                let full = self.len as usize / 8;
                let rem = self.len as usize % 8;
                for (i, b) in out.iter_mut().enumerate() {
                    *b = if i < full {
                        0xff
                    } else if i == full && rem > 0 {
                        0xffu8 << (8 - rem)
                    } else {
                        0
                    };
                }
                Ip::V6(out)
            }
        }
    }

    pub fn network(&self) -> Ip {
        and(self.addr, self.mask())
    }

    pub fn contains(&self, other: Ip) -> bool {
        if self.addr.is_v4() != other.is_v4() {
            return false;
        }
        and(other, self.mask()) == self.network()
    }
}

/// Bitwise AND of two addresses of one family.
pub fn and(a: Ip, b: Ip) -> Ip {
    match (a, b) {
        (Ip::V4(x), Ip::V4(y)) => {
            let mut o = [0u8; 4];
            for i in 0..4 {
                o[i] = x[i] & y[i];
            }
            Ip::V4(o)
        }
        (Ip::V6(x), Ip::V6(y)) => {
            let mut o = [0u8; 16];
            for i in 0..16 {
                o[i] = x[i] & y[i];
            }
            Ip::V6(o)
        }
        _ => a,
    }
}

/// The classful mask an `ipnet` entry gets when it has no `ipmask`.
pub fn class_mask(a: Ip) -> Prefix {
    let len = match a {
        Ip::V4([0..=127, ..]) => 8,
        Ip::V4([128..=191, ..]) => 16,
        Ip::V4(_) => 24,
        Ip::V6(_) => 64,
    };
    Prefix { addr: a, len }
}

/// A 48-bit Ethernet address.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Mac(pub [u8; 6]);

impl Mac {
    pub fn parse(s: &str) -> Result<Mac, String> {
        let parts: Vec<&str> = s.split([':', '-']).collect();
        if parts.len() != 6 {
            return Err(format!("bad mac address: {s}"));
        }
        let mut out = [0u8; 6];
        for (i, p) in parts.iter().enumerate() {
            out[i] = u8::from_str_radix(p, 16).map_err(|_| format!("bad mac address: {s}"))?;
        }
        Ok(Mac(out))
    }

    /// The modified EUI-64 interface identifier, as ethermedium's
    /// `pref2addr` builds it from a prefix and this address.
    pub fn eui64(&self) -> [u8; 8] {
        let mut out = [0u8; 8];
        out[0] = self.0[0] ^ 0x02;
        out[1] = self.0[1];
        out[2] = self.0[2];
        out[3] = 0xff;
        out[4] = 0xfe;
        out[5] = self.0[3];
        out[6] = self.0[4];
        out[7] = self.0[5];
        out
    }

    /// The IPv6 link-local address `fe80::` + EUI-64.
    pub fn link_local(&self) -> Ip {
        let mut out = [0u8; 16];
        out[0] = 0xfe;
        out[1] = 0x80;
        out[8..].copy_from_slice(&self.eui64());
        Ip::V6(out)
    }
}

impl fmt::Display for Mac {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
            self.0[0], self.0[1], self.0[2], self.0[3], self.0[4], self.0[5]
        )
    }
}

impl fmt::Debug for Mac {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// `host!service`, the dial text after NDB translation.
pub fn dial_text(host: &str, service: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]!{service}")
    } else {
        format!("{host}!{service}")
    }
}

/// A host and a numeric port, with the v6 bracket removed.
pub fn parse_dial(text: &str) -> Result<(String, u16), String> {
    let (host, port) = text.rsplit_once('!').ok_or_else(|| format!("malformed dial address: {text}"))?;
    let host = host.trim_start_matches('[').trim_end_matches(']').to_string();
    let port: u16 = port.split('!').next().unwrap_or(port).parse().map_err(|_| format!("bad port: {port}"))?;
    Ok((host, port))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v4_maps_and_round_trips() {
        let a: Ip = "192.0.2.7".parse().unwrap();
        let v6 = a.to_v6();
        assert_eq!(v6[10], 0xff);
        assert_eq!(Ip::from_v6(v6), a);
    }

    #[test]
    fn prefixes_contain_their_hosts() {
        let net = Prefix::parse("10.1.0.0/16").unwrap();
        assert!(net.contains("10.1.9.9".parse().unwrap()));
        assert!(!net.contains("10.2.0.1".parse().unwrap()));
        assert_eq!(net.mask().to_string(), "255.255.0.0");
        let v6 = Prefix::parse("2001:db8::/32").unwrap();
        assert!(v6.contains("2001:db8:1::1".parse().unwrap()));
        assert!(!v6.contains("2001:db9::1".parse().unwrap()));
    }

    #[test]
    fn class_masks_are_classful() {
        assert_eq!(class_mask("10.0.0.0".parse().unwrap()).len, 8);
        assert_eq!(class_mask("172.16.0.0".parse().unwrap()).len, 16);
        assert_eq!(class_mask("192.168.0.0".parse().unwrap()).len, 24);
    }

    #[test]
    fn macs_and_eui64() {
        let m = Mac::parse("00:1a:2b:3c:4d:5e").unwrap();
        assert_eq!(m.to_string(), "00:1a:2b:3c:4d:5e");
        let ll = m.link_local().to_string();
        assert!(ll.starts_with("fe80::21a:2bff:fe3c:4d5e"), "{ll}");
    }

    #[test]
    fn dial_text_brackets_v6() {
        assert_eq!(dial_text("example.com", "80"), "example.com!80");
        assert_eq!(dial_text("::1", "7"), "[::1]!7");
        assert_eq!(parse_dial("[::1]!7").unwrap(), ("::1".into(), 7));
    }
}
