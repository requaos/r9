//! IPv6 autoconfiguration: router solicitations, router advertisements,
//! SLAAC addresses and link-local addresses, in the packet shape devip's
//! icmpv6 `headers` mode carries.

use crate::addr::{Ip, Mac};

pub const ICMP6_ROUTER_SOLICIT: u8 = 133;
pub const ICMP6_ROUTER_ADVERT: u8 = 134;
pub const ICMP6_NEIGHBOR_SOLICIT: u8 = 135;
pub const ICMP6_NEIGHBOR_ADVERT: u8 = 136;

pub const OPT_SOURCE_LL: u8 = 1;
pub const OPT_PREFIX: u8 = 3;
pub const OPT_MTU: u8 = 5;

pub const RA_MANAGED: u8 = 0x80;
pub const RA_OTHER: u8 = 0x40;

/// One prefix option of a router advertisement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RaPrefix {
    pub prefix: Ip,
    pub len: u8,
    pub on_link: bool,
    pub autonomous: bool,
    pub valid_lifetime: u32,
    pub preferred_lifetime: u32,
}

/// What a router advertisement says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RouterAdvertisement {
    pub router_lifetime: u16,
    pub managed: bool,
    pub other: bool,
    pub source_mac: Option<Mac>,
    pub prefixes: Vec<RaPrefix>,
    pub mtu: Option<u32>,
}

/// One Ethernet frame carrying an IPv6 ICMPv6 router solicitation with a
/// source link-layer address option.
pub fn router_solicitation(mac: Mac) -> Vec<u8> {
    let mut icmp = vec![ICMP6_ROUTER_SOLICIT, 0, 0, 0];
    icmp.extend_from_slice(&[OPT_SOURCE_LL, 1]);
    icmp.extend_from_slice(&mac.0);
    put_checksum6(&mut icmp, &Ip::V6([0; 16]), &Ip::V6(all_routers()), 58);
    let mut ip = ip6_header(&Ip::V6([0; 16]), &Ip::V6(all_routers()), 58, icmp.len());
    ip.extend_from_slice(&icmp);
    ethernet(&mac, &[0x33, 0x33, 0, 0, 0, 2], 0x86dd, &ip)
}

/// `ff02::2`, all routers on the link.
pub fn all_routers() -> [u8; 16] {
    let mut a = [0u8; 16];
    a[0] = 0xff;
    a[1] = 0x02;
    a[15] = 2;
    a
}

fn ethernet(dst: &Mac, src: &[u8; 6], ethertype: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(14 + payload.len());
    out.extend_from_slice(&dst.0);
    out.extend_from_slice(src);
    out.extend_from_slice(&ethertype.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

fn ip6_header(src: &Ip, dst: &Ip, next: u8, payload_len: usize) -> Vec<u8> {
    let mut out = vec![0u8; 40];
    out[0] = 0x60;
    out[4..6].copy_from_slice(&(payload_len as u16).to_be_bytes());
    out[6] = next;
    out[7] = 255;
    out[8..24].copy_from_slice(&src.to_v6());
    out[24..40].copy_from_slice(&dst.to_v6());
    out
}

fn put_checksum6(packet: &mut [u8], src: &Ip, dst: &Ip, next: u8) {
    let mut sum = 0u32;
    let src = src.to_v6();
    let dst = dst.to_v6();
    for chunk in src.chunks(2).chain(dst.chunks(2)) {
        sum += u16::from_be_bytes([chunk[0], chunk[1]]) as u32;
    }
    sum += packet.len() as u32;
    sum += next as u32;
    for chunk in packet.chunks(2) {
        let word = if chunk.len() == 2 {
            u16::from_be_bytes([chunk[0], chunk[1]])
        } else {
            u16::from_be_bytes([chunk[0], 0])
        };
        sum += word as u32;
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    let c = !(sum as u16);
    packet[2..4].copy_from_slice(&c.to_be_bytes());
}

/// Parse an Ethernet/IPv6/ICMPv6 router advertisement.
pub fn parse_ra(frame: &[u8]) -> Option<RouterAdvertisement> {
    let ip = if frame.len() >= 14 && frame[12..14] == [0x86, 0xdd] {
        &frame[14..]
    } else {
        frame
    };
    if ip.len() < 40 || ip[0] >> 4 != 6 || ip[6] != 58 {
        return None;
    }
    let payload_len = u16::from_be_bytes([ip[4], ip[5]]) as usize;
    let end = (40 + payload_len).min(ip.len());
    let icmp = &ip[40..end];
    if icmp.len() < 16 || icmp[0] != ICMP6_ROUTER_ADVERT {
        return None;
    }
    let mut ra = RouterAdvertisement {
        router_lifetime: u16::from_be_bytes([icmp[6], icmp[7]]),
        managed: icmp[5] & RA_MANAGED != 0,
        other: icmp[5] & RA_OTHER != 0,
        ..RouterAdvertisement::default()
    };
    let mut p = 16;
    while p + 2 <= icmp.len() {
        let kind = icmp[p];
        let units = icmp[p + 1] as usize;
        let len = units * 8;
        if len < 8 || p + len > icmp.len() {
            break;
        }
        let data = &icmp[p..p + len];
        match kind {
            OPT_SOURCE_LL if len >= 8 => {
                ra.source_mac = Some(Mac(data[2..8].try_into().ok()?));
            }
            OPT_PREFIX if len >= 32 => {
                let mut addr = [0u8; 16];
                addr.copy_from_slice(&data[16..32]);
                ra.prefixes.push(RaPrefix {
                    prefix: Ip::V6(addr),
                    len: data[2],
                    on_link: data[3] & 0x80 != 0,
                    autonomous: data[3] & 0x40 != 0,
                    valid_lifetime: u32::from_be_bytes(data[4..8].try_into().ok()?),
                    preferred_lifetime: u32::from_be_bytes(data[8..12].try_into().ok()?),
                });
            }
            OPT_MTU if len >= 8 => {
                ra.mtu = Some(u32::from_be_bytes(data[4..8].try_into().ok()?));
            }
            _ => {}
        }
        p += len;
    }
    Some(ra)
}

/// A SLAAC address: the prefix joined with the MAC's modified EUI-64.
pub fn slaac_address(prefix: &Ip, len: u8, mac: Mac) -> Option<Ip> {
    let Ip::V6(mut p) = *prefix else { return None };
    if len > 128 {
        return None;
    }
    let eui = mac.eui64();
    let keep = (len as usize).div_ceil(8);
    for byte in p.iter_mut().skip(keep) {
        *byte = 0;
    }
    let start = 8;
    p[start..].copy_from_slice(&eui);
    Some(Ip::V6(p))
}

/// The `ipifc` verbs autoconfiguration issues, in order.  `try` first is
/// the donor's tentative-address window; the confirming `add` follows.
pub fn slaac_commands(ra: &RouterAdvertisement, mac: Mac) -> Vec<String> {
    let mut out = Vec::new();
    for p in &ra.prefixes {
        if !p.autonomous || p.valid_lifetime == 0 {
            continue;
        }
        if let Some(addr) = slaac_address(&p.prefix, p.len, mac) {
            out.push(format!("try {addr} {}", p.len));
            out.push(format!("add6 {addr} {} onlink auto {} {}", p.len, p.valid_lifetime, p.preferred_lifetime));
        }
    }
    if let Some(mtu) = ra.mtu {
        out.push(format!("mtu {mtu}"));
    }
    out
}

/// A full IPv6 packet carrying an ICMPv6 echo request, as ping -6 writes
/// it to an `icmpv6` conversation in headers mode.
pub fn echo_request6(id: u16, seq: u16, payload: &[u8], dst: Ip) -> Vec<u8> {
    let src = Ip::V6([0; 16]);
    let mut icmp = vec![128, 0, 0, 0];
    icmp.extend_from_slice(&id.to_be_bytes());
    icmp.extend_from_slice(&seq.to_be_bytes());
    icmp.extend_from_slice(payload);
    put_checksum6(&mut icmp, &src, &dst, 58);
    let mut ip = ip6_header(&src, &dst, 58, icmp.len());
    ip.extend_from_slice(&icmp);
    ip
}

/// Parse an ICMPv6 echo reply (full IPv6 packet) into (id, seq, payload).
pub fn parse_echo6(packet: &[u8]) -> Option<(u16, u16, &[u8])> {    let ip = if packet.len() >= 14 && packet[12..14] == [0x86, 0xdd] { &packet[14..] } else { packet };
    if ip.len() < 48 || ip[6] != 58 || ip[40] != 129 {
        return None;
    }
    let id = u16::from_be_bytes([ip[44], ip[45]]);
    let seq = u16::from_be_bytes([ip[46], ip[47]]);
    Some((id, seq, &ip[48..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ra_frame(prefix: &str, len: u8, mac: Mac) -> Vec<u8> {
        let mut icmp = vec![ICMP6_ROUTER_ADVERT, 0, 0, 0, 64, 0xc0, 0x07, 0x08, 0, 0, 0, 0, 0, 0, 0, 0];
        // Source link-layer address.
        icmp.extend_from_slice(&[OPT_SOURCE_LL, 1]);
        icmp.extend_from_slice(&mac.0);
        // Prefix information: 4 units.
        icmp.extend_from_slice(&[OPT_PREFIX, 4, len, 0xc0]);
        icmp.extend_from_slice(&2592000u32.to_be_bytes());
        icmp.extend_from_slice(&604800u32.to_be_bytes());
        icmp.extend_from_slice(&0u32.to_be_bytes());
        let p: Ip = prefix.parse().unwrap();
        icmp.extend_from_slice(&p.to_v6());
        // MTU.
        icmp.extend_from_slice(&[OPT_MTU, 1, 0, 0]);
        icmp.extend_from_slice(&1500u32.to_be_bytes());
        let mut ip = ip6_header(&"fe80::1".parse().unwrap(), &"ff02::1".parse().unwrap(), 58, icmp.len());
        ip.extend_from_slice(&icmp);
        ethernet(&Mac([0x33, 0x33, 0, 0, 0, 1]), &mac.0, 0x86dd, &ip)
    }

    #[test]
    fn router_advertisements_parse() {
        let mac = Mac([0x00, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e]);
        let ra = parse_ra(&ra_frame("2001:db8:1::", 64, mac)).unwrap();
        assert_eq!(ra.router_lifetime, 1800);
        assert!(ra.managed);
        assert_eq!(ra.source_mac, Some(mac));
        assert_eq!(ra.mtu, Some(1500));
        assert_eq!(ra.prefixes.len(), 1);
        assert!(ra.prefixes[0].autonomous);
    }

    #[test]
    fn slaac_joins_prefix_and_eui64() {
        let mac = Mac([0x00, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e]);
        let addr = slaac_address(&"2001:db8:1::".parse().unwrap(), 64, mac).unwrap();
        assert_eq!(addr.to_string(), "2001:db8:1:0:21a:2bff:fe3c:4d5e");
        let cmds = slaac_commands(&parse_ra(&ra_frame("2001:db8:1::", 64, mac)).unwrap(), mac);
        assert_eq!(cmds[0], "try 2001:db8:1:0:21a:2bff:fe3c:4d5e 64");
        assert!(cmds.last().unwrap().starts_with("mtu 1500"));
    }

    #[test]
    fn router_solicitations_carry_the_link_address() {
        let mac = Mac([2, 0, 0, 0, 0, 1]);
        let frame = router_solicitation(mac);
        assert_eq!(frame[12..14], [0x86, 0xdd]);
        assert_eq!(frame[14 + 40], ICMP6_ROUTER_SOLICIT);
        assert_eq!(&frame[14 + 40 + 6..14 + 40 + 12], &mac.0);
    }
}
