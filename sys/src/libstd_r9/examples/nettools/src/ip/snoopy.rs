//! `snoopy` — a packet dissector for the frames `/net/.../snoop` yields:
//! Ethernet, ARP, IPv4, IPv6, ICMP, TCP, UDP and 9P.

use std::fmt::Write as _;
use std::io::Write;

use etherparse::{
    Icmpv4Type, Icmpv6Type, LinkSlice, NetSlice, SlicedPacket, TransportSlice,
};

use crate::addr::{Ip, Mac};

pub const ETH_IP4: u16 = 0x0800;
pub const ETH_ARP: u16 = 0x0806;
pub const ETH_IP6: u16 = 0x86dd;
pub const ETH_RARP: u16 = 0x8035;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layer {
    Ethernet { src: Mac, dst: Mac, ethertype: u16 },
    Arp { op: u16, sender_mac: Mac, sender_ip: Ip, target_mac: Mac, target_ip: Ip },
    Ipv4 { src: Ip, dst: Ip, proto: u8, ttl: u8, len: u16, id: u16 },
    Ipv6 { src: Ip, dst: Ip, next: u8, hop: u8, len: u16 },
    Icmp { typ: u8, code: u8, id: u16, seq: u16 },
    Icmp6 { typ: u8, code: u8, id: u16, seq: u16 },
    Tcp { src: u16, dst: u16, flags: u8, seq: u32, ack: u32, payload: usize },
    Udp { src: u16, dst: u16, len: u16 },
    NineP { kind: u8, tag: u16, size: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dissection {
    pub layers: Vec<Layer>,
    pub payload: Vec<u8>,
    pub malformed: Option<String>,
}

impl Dissection {
    pub fn summary(&self) -> String {
        let mut out = String::new();
        for layer in &self.layers {
            let piece = match layer {
                Layer::Ethernet { src, dst, ethertype } => {
                    format!("ether {src}->{dst} type 0x{ethertype:04x}")
                }
                Layer::Arp { op, sender_mac, sender_ip, target_mac, target_ip } => format!(
                    "arp op {op} {sender_mac}/{sender_ip}->{target_mac}/{target_ip}"
                ),
                Layer::Ipv4 { src, dst, proto, ttl, len, id } => {
                    format!("ipv4 {src}->{dst} proto {proto} ttl {ttl} len {len} id {id}")
                }
                Layer::Ipv6 { src, dst, next, hop, len } => {
                    format!("ipv6 {src}->{dst} next {next} hop {hop} len {len}")
                }
                Layer::Icmp { typ, code, id, seq } => format!("icmp type {typ} code {code} id {id} seq {seq}"),
                Layer::Icmp6 { typ, code, id, seq } => format!("icmp6 type {typ} code {code} id {id} seq {seq}"),
                Layer::Tcp { src, dst, flags, seq, ack, payload } => format!(
                    "tcp {src}->{dst} flags 0x{flags:02x} seq {seq} ack {ack} len {payload}"
                ),
                Layer::Udp { src, dst, len } => format!("udp {src}->{dst} len {len}"),
                Layer::NineP { kind, tag, size } => format!("9p {} tag {tag} size {size}", ninep_name(*kind)),
            };
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&piece);
        }
        out
    }

    pub fn hex_dump(&self) -> String {
        let mut out = String::new();
        for (i, chunk) in self.payload.chunks(16).enumerate() {
            let hex: Vec<String> = chunk.iter().map(|b| format!("{b:02x}")).collect();
            let text: String = chunk.iter().map(|b| if b.is_ascii_graphic() { *b as char } else { '.' }).collect();
            let _ = writeln!(out, "{:04x}  {:<48}  {text}", i * 16, hex.join(" "));
        }
        out
    }
}

pub fn ninep_name(kind: u8) -> &'static str {
    match kind {
        100 => "Tversion",
        101 => "Rversion",
        102 => "Tauth",
        103 => "Rauth",
        104 => "Tattach",
        105 => "Rattach",
        106 => "Rerror",
        107 => "Tflush",
        108 => "Rflush",
        109 => "Twalk",
        110 => "Rwalk",
        111 => "Topen",
        112 => "Ropen",
        113 => "Tcreate",
        114 => "Rcreate",
        115 => "Tread",
        116 => "Rread",
        117 => "Twrite",
        118 => "Rwrite",
        119 => "Tclunk",
        120 => "Rclunk",
        121 => "Tremove",
        122 => "Rremove",
        123 => "Tstat",
        124 => "Rstat",
        125 => "Twstat",
        126 => "Rwstat",
        _ => "unknown",
    }
}

fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn mac6(b: &[u8]) -> Option<Mac> {
    Some(Mac(b.get(..6)?.try_into().ok()?))
}

fn ip4(b: &[u8]) -> Option<Ip> {
    Some(Ip::V4(b.get(..4)?.try_into().ok()?))
}

pub fn dissect(frame: &[u8]) -> Dissection {
    let mut d = Dissection { layers: Vec::new(), payload: frame.to_vec(), malformed: None };
    let raw_ip = frame.first().is_some_and(|b| matches!(b >> 4, 4 | 6));
    let ethernet = SlicedPacket::from_ethernet(frame);
    let use_ethernet = matches!(&ethernet, Ok(packet) if packet.net.is_some() || !raw_ip);
    let sliced = if use_ethernet {
        match ethernet {
            Ok(packet) => packet,
            Err(_) => return d,
        }
    } else {
        match SlicedPacket::from_ip(frame) {
            Ok(packet) => packet,
            Err(_) => match ethernet {
                Ok(packet) => packet,
                Err(ethernet_error) => {
                    if frame.len() >= 14 || raw_ip {
                        d.malformed = Some(ethernet_error.to_string());
                    }
                    return d;
                }
            },
        }
    };
    if let Some(LinkSlice::Ethernet2(link)) = &sliced.link {
        let ethertype = link.ether_type().0;
        if matches!(ethertype, ETH_IP4 | ETH_ARP | ETH_IP6 | ETH_RARP) {
            d.layers.push(Layer::Ethernet {
                src: Mac(link.source()),
                dst: Mac(link.destination()),
                ethertype,
            });
        }
    }
    if let Some(net) = &sliced.net {
        match net {
            NetSlice::Ipv4(ip) => {
                let header = ip.header();
                d.layers.push(Layer::Ipv4 {
                    src: Ip::V4(header.source()),
                    dst: Ip::V4(header.destination()),
                    proto: header.protocol().0,
                    ttl: header.ttl(),
                    len: header.total_len(),
                    id: header.identification(),
                });
                d.payload = ip.payload().payload.to_vec();
            }
            NetSlice::Ipv6(ip) => {
                let header = ip.header();
                d.layers.push(Layer::Ipv6 {
                    src: Ip::V6(header.source()),
                    dst: Ip::V6(header.destination()),
                    next: header.next_header().0,
                    hop: header.hop_limit(),
                    len: header.payload_length(),
                });
                d.payload = ip.payload().payload.to_vec();
            }
            NetSlice::Arp(arp) => {
                let (Some(sender_mac), Some(sender_ip), Some(target_mac), Some(target_ip)) = (
                    mac6(arp.sender_hw_addr()),
                    ip4(arp.sender_protocol_addr()),
                    mac6(arp.target_hw_addr()),
                    ip4(arp.target_protocol_addr()),
                ) else {
                    d.malformed = Some("bad arp address length".into());
                    return d;
                };
                d.layers.push(Layer::Arp {
                    op: arp.operation().0,
                    sender_mac,
                    sender_ip,
                    target_mac,
                    target_ip,
                });
                d.payload.clear();
            }
        }
    }
    if let Some(transport) = &sliced.transport {
        match transport {
            TransportSlice::Tcp(tcp) => {
                let flags = (tcp.fin() as u8)
                    | ((tcp.syn() as u8) << 1)
                    | ((tcp.rst() as u8) << 2)
                    | ((tcp.psh() as u8) << 3)
                    | ((tcp.ack() as u8) << 4)
                    | ((tcp.urg() as u8) << 5)
                    | ((tcp.ece() as u8) << 6)
                    | ((tcp.cwr() as u8) << 7);
                d.layers.push(Layer::Tcp {
                    src: tcp.source_port(),
                    dst: tcp.destination_port(),
                    flags,
                    seq: tcp.sequence_number(),
                    ack: tcp.acknowledgment_number(),
                    payload: tcp.payload().len(),
                });
                d.payload = tcp.payload().to_vec();
                if let Some((kind, tag, size)) = ninep_header(&d.payload) {
                    d.layers.push(Layer::NineP { kind, tag, size });
                }
            }
            TransportSlice::Udp(udp) => {
                d.layers.push(Layer::Udp {
                    src: udp.source_port(),
                    dst: udp.destination_port(),
                    len: udp.length(),
                });
                d.payload = udp.payload().to_vec();
                if let Some((kind, tag, size)) = ninep_header(&d.payload) {
                    d.layers.push(Layer::NineP { kind, tag, size });
                }
            }
            TransportSlice::Icmpv4(icmp) => {
                let bytes = icmp.slice();
                let (id, seq) = match icmp.icmp_type() {
                    Icmpv4Type::EchoRequest(echo) | Icmpv4Type::EchoReply(echo) => {
                        (echo.id, echo.seq)
                    }
                    _ => (be16(bytes, 4).unwrap_or(0), be16(bytes, 6).unwrap_or(0)),
                };
                d.layers.push(Layer::Icmp {
                    typ: *bytes.first().unwrap_or(&0),
                    code: icmp.code_u8(),
                    id,
                    seq,
                });
                d.payload = icmp.payload().to_vec();
            }
            TransportSlice::Icmpv6(icmp) => {
                let bytes = icmp.slice();
                let (id, seq) = match icmp.icmp_type() {
                    Icmpv6Type::EchoRequest(echo) | Icmpv6Type::EchoReply(echo) => {
                        (echo.id, echo.seq)
                    }
                    _ => (be16(bytes, 4).unwrap_or(0), be16(bytes, 6).unwrap_or(0)),
                };
                d.layers.push(Layer::Icmp6 {
                    typ: *bytes.first().unwrap_or(&0),
                    code: icmp.code_u8(),
                    id,
                    seq,
                });
                d.payload = icmp.payload().to_vec();
            }
            _ => {}
        }
    }
    d
}

/// A 9P header at the start of a stream: the little-endian size, the
/// type, and a tag.  The size counts itself and must not be impossible.
pub fn ninep_header(b: &[u8]) -> Option<(u8, u16, u32)> {
    if b.len() < 7 {
        return None;
    }
    let size = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let kind = b[4];
    if !(7..=16 * 1024 * 1024).contains(&size) {
        return None;
    }
    if !(100..=127).contains(&kind) {
        return None;
    }
    let tag = u16::from_le_bytes([b[5], b[6]]);
    Some((kind, tag, size))
}

/// `snoopy [-d] [-N count] [-f filter] [file]`.
pub fn cmd_snoopy(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match crate::cli::Args::parse(args, "Nf") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "snoopy: {e}");
            return 2;
        }
    };
    let limit: usize = a.value('N').and_then(|n| n.parse().ok()).unwrap_or(32);
    let filter = a.value('f').map(|s| s.to_ascii_lowercase());
    let frames = match a.operand(0) {
        Some(path) => match std::fs::read(path) {
            Ok(bytes) => pcap_frames(&bytes),
            Err(e) => {
                let _ = writeln!(stderr, "snoopy: {path}: {e}");
                return 1;
            }
        },
        None => {
            let _ = writeln!(stderr, "usage: snoopy [-d] [-N count] [-f filter] file");
            return 2;
        }
    };
    let mut shown = 0;
    for frame in frames {
        let d = dissect(&frame);
        let summary = d.summary();
        if let Some(f) = &filter
            && !summary.to_ascii_lowercase().contains(f) {
                continue;
            }
        let _ = writeln!(stdout, "{summary}");
        if a.has('d') {
            let _ = write!(stdout, "{}", d.hex_dump());
        }
        shown += 1;
        if shown >= limit {
            break;
        }
    }
    if shown == 0 {
        let _ = writeln!(stderr, "snoopy: no packets");
        return 1;
    }
    0
}

/// Read frame lengths in the byte order indicated by the pcap magic.
/// Treat input without a recognized global header as one raw packet.
pub fn pcap_frames(bytes: &[u8]) -> Vec<Vec<u8>> {
    if bytes.len() >= 24 && (&bytes[..4] == b"\xd4\xc3\xb2\xa1" || &bytes[..4] == b"\xa1\xb2\xc3\xd4") {
        let is_be = &bytes[..4] == b"\xa1\xb2\xc3\xd4";
        let mut out = Vec::new();
        let mut p = 24;
        while p + 16 <= bytes.len() {
            let incl = if is_be {
                u32::from_be_bytes(bytes[p + 8..p + 12].try_into().unwrap()) as usize
            } else {
                u32::from_le_bytes(bytes[p + 8..p + 12].try_into().unwrap()) as usize
            };
            p += 16;
            let end = match p.checked_add(incl) {
                Some(end) if end <= bytes.len() => end,
                _ => break,
            };
            out.push(bytes[p..end].to_vec());
            p = end;
        }
        return out;
    }
    vec![bytes.to_vec()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ipv4_tcp(src: [u8; 4], dst: [u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut tcp = vec![0u8; 20];
        tcp[0..2].copy_from_slice(&1234u16.to_be_bytes());
        tcp[2..4].copy_from_slice(&564u16.to_be_bytes());
        tcp[12] = 0x50;
        tcp[13] = 0x02;
        tcp.extend_from_slice(payload);
        let mut ip = vec![0u8; 20];
        ip[0] = 0x45;
        ip[2..4].copy_from_slice(&((20 + tcp.len()) as u16).to_be_bytes());
        ip[8] = 64;
        ip[9] = 6;
        ip[12..16].copy_from_slice(&src);
        ip[16..20].copy_from_slice(&dst);
        ip.extend_from_slice(&tcp);
        let mut eth = vec![0u8; 14];
        eth[0..6].copy_from_slice(&[0x02, 0, 0, 0, 0, 2]);
        eth[6..12].copy_from_slice(&[0x02, 0, 0, 0, 0, 1]);
        eth[12..14].copy_from_slice(&ETH_IP4.to_be_bytes());
        eth.extend_from_slice(&ip);
        eth
    }

    #[test]
    fn ethernet_ipv4_tcp() {
        let frame = ipv4_tcp([10, 0, 0, 1], [10, 0, 0, 2], b"GET / HTTP/1.0\r\n\r\n");
        let d = dissect(&frame);
        assert_eq!(d.layers.len(), 3);
        assert!(matches!(d.layers[0], Layer::Ethernet { ethertype: ETH_IP4, .. }));
        assert!(matches!(d.layers[1], Layer::Ipv4 { proto: 6, ttl: 64, .. }));
        assert!(matches!(d.layers[2], Layer::Tcp { src: 1234, dst: 564, payload: 18, .. }));
        assert!(d.summary().contains("tcp 1234->564"));
    }

    #[test]
    fn tcp_ninep_payload_is_recognised() {
        let mut ninep = Vec::new();
        ninep.extend_from_slice(&21u32.to_le_bytes());
        ninep.push(100);
        ninep.extend_from_slice(&7u16.to_le_bytes());
        ninep.extend_from_slice(&8192u32.to_le_bytes());
        ninep.extend_from_slice(&16u16.to_le_bytes());
        let frame = ipv4_tcp([10, 0, 0, 1], [10, 0, 0, 2], &ninep);
        let d = dissect(&frame);
        assert!(d.summary().contains("9p Tversion tag 7 size 21"), "{}", d.summary());
    }

    #[test]
    fn arp_and_icmp_decode() {
        let mut arp = vec![0u8; 28];
        arp[0..2].copy_from_slice(&1u16.to_be_bytes());
        arp[2..4].copy_from_slice(&ETH_IP4.to_be_bytes());
        arp[4] = 6;
        arp[5] = 4;
        arp[6..8].copy_from_slice(&1u16.to_be_bytes());
        arp[8..14].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
        arp[14..18].copy_from_slice(&[10, 0, 0, 1]);
        arp[24..28].copy_from_slice(&[10, 0, 0, 2]);
        let mut frame = vec![0u8; 14];
        frame[12..14].copy_from_slice(&ETH_ARP.to_be_bytes());
        frame.extend_from_slice(&arp);
        let d = dissect(&frame);
        assert!(matches!(d.layers[1], Layer::Arp { op: 1, .. }));

        let echo = crate::ip::icmp::echo_request(1, 2, b"x", Ip::V4([0; 4]), Ip::V4([10, 0, 0, 2]), 64);
        let d = dissect(&echo);
        assert!(d.layers.iter().any(|l| matches!(l, Layer::Icmp { typ: 8, .. })));
    }

    #[test]
    fn pcap_big_endian_reading() {
        let mut pcap = vec![0u8; 24 + 16 + 4];
        pcap[0..4].copy_from_slice(b"\xa1\xb2\xc3\xd4"); // Big endian magic
        pcap[24 + 8..24 + 12].copy_from_slice(&4u32.to_be_bytes());
        pcap[40..44].copy_from_slice(b"test");
        let frames = pcap_frames(&pcap);
        assert_eq!(frames.len(), 1);
        assert_eq!(frames[0], b"test");
    }
}
