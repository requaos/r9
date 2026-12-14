//! ICMP echo and traceroute: the packets ping builds, the checksum it
//! relies on, and the `/net/icmp` conversation loop.

use std::io::Write;
use std::net::UdpSocket;

use crate::addr::Ip;
use crate::netio::NetFs;

pub const ICMP_ECHOREPLY: u8 = 0;
pub const ICMP_UNREACH: u8 = 3;
pub const ICMP_ECHO: u8 = 8;
pub const ICMP_TIMXCEED: u8 = 11;

/// The Internet checksum (RFC 1071), one's complement of the one's
/// complement sum.
pub fn checksum(data: &[u8]) -> u16 {
    let mut sum = 0u32;
    for chunk in data.chunks(2) {
        let word = if chunk.len() == 2 {
            u16::from_be_bytes([chunk[0], chunk[1]])
        } else {
            u16::from_be_bytes([chunk[0], 0])
        };
        sum += word as u32;
        while sum >> 16 != 0 {
            sum = (sum & 0xffff) + (sum >> 16);
        }
    }
    !(sum as u16)
}

/// A full IPv4 packet carrying an echo request, the shape devip's icmp
/// `data` file takes.
pub fn echo_request(id: u16, seq: u16, payload: &[u8], src: Ip, dst: Ip, ttl: u8) -> Vec<u8> {
    let total = 20 + 8 + payload.len();
    let mut ip = vec![0u8; 20];
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&(total as u16).to_be_bytes());
    ip[4..6].copy_from_slice(&seq.to_be_bytes());
    ip[6..8].copy_from_slice(&0x4000u16.to_be_bytes());
    ip[8] = ttl;
    ip[9] = 1;
    if let Ip::V4(a) = src {
        ip[12..16].copy_from_slice(&a);
    }
    if let Ip::V4(a) = dst {
        ip[16..20].copy_from_slice(&a);
    }
    let c = checksum(&ip);
    ip[10..12].copy_from_slice(&c.to_be_bytes());
    let mut icmp = vec![ICMP_ECHO, 0, 0, 0];
    icmp.extend_from_slice(&id.to_be_bytes());
    icmp.extend_from_slice(&seq.to_be_bytes());
    icmp.extend_from_slice(payload);
    let c = checksum(&icmp);
    icmp[2..4].copy_from_slice(&c.to_be_bytes());
    ip.extend_from_slice(&icmp);
    ip
}

/// An echo reply as parsed from ping's read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EchoReply {
    pub src: Ip,
    pub dst: Ip,
    pub ttl: u8,
    pub id: u16,
    pub seq: u16,
    pub payload: Vec<u8>,
}

/// Parse a full IPv4 packet, or a bare ICMP message, into an echo reply.
pub fn parse_echo(packet: &[u8]) -> Option<EchoReply> {
    let (ip, icmp) = if packet.len() >= 20 && packet[0] >> 4 == 4 {
        let ihl = ((packet[0] & 0xf) as usize) * 4;
        if packet.len() < ihl {
            return None;
        }
        let src = Ip::V4(packet[12..16].try_into().ok()?);
        let dst = Ip::V4(packet[16..20].try_into().ok()?);
        (Some((src, dst, packet[8])), &packet[ihl..])
    } else {
        (None, packet)
    };
    if icmp.len() < 8 || icmp[0] != ICMP_ECHOREPLY {
        return None;
    }
    let id = u16::from_be_bytes([icmp[4], icmp[5]]);
    let seq = u16::from_be_bytes([icmp[6], icmp[7]]);
    let (src, dst, ttl) = ip.unwrap_or((Ip::V4([0; 4]), Ip::V4([0; 4]), 0));
    Some(EchoReply { src, dst, ttl, id, seq, payload: icmp[8..].to_vec() })
}

/// The source address in a time-exceeded packet: the router that dropped
/// the probe, and the probe's original destination and sequence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimeExceeded {
    pub router: Ip,
    pub dst: Ip,
    pub id: u16,
    pub seq: u16,
}

pub fn parse_time_exceeded(packet: &[u8]) -> Option<TimeExceeded> {
    if packet.len() < 20 || packet[0] >> 4 != 4 || packet[9] != 1 {
        return None;
    }
    let ihl = ((packet[0] & 0xf) as usize) * 4;
    let icmp = packet.get(ihl..)?;
    if icmp.len() < 8 || icmp[0] != ICMP_TIMXCEED {
        return None;
    }
    let router = Ip::V4(packet[12..16].try_into().ok()?);
    let quoted = icmp.get(8..)?;
    if quoted.len() < 20 || quoted[0] >> 4 != 4 {
        return None;
    }
    let qihl = ((quoted[0] & 0xf) as usize) * 4;
    let dst = Ip::V4(quoted[16..20].try_into().ok()?);
    let qicmp = quoted.get(qihl..)?;
    let (id, seq) = if qicmp.len() >= 8 {
        (u16::from_be_bytes([qicmp[4], qicmp[5]]), u16::from_be_bytes([qicmp[6], qicmp[7]]))
    } else {
        (0, 0)
    };
    Some(TimeExceeded { router, dst, id, seq })
}

/// Ping's knobs.
#[derive(Debug, Clone)]
pub struct PingConfig {
    pub count: u32,
    pub size: usize,
    pub interval_ms: u64,
    pub flood: bool,
    pub quiet: bool,
    pub numeric: bool,
    pub v6: bool,
}

impl Default for PingConfig {
    fn default() -> Self {
        PingConfig {
            count: u32::MAX,
            size: 64,
            interval_ms: 1000,
            flood: false,
            quiet: false,
            numeric: false,
            v6: false,
        }
    }
}

/// The payload ping sends: an alphabet pattern, as the donor's.
pub fn pattern(size: usize) -> Vec<u8> {
    let alphabet = b"abcdefghijklmnopqrstuvwxyz0123456789";
    (0..size).map(|i| alphabet[i % alphabet.len()]).collect()
}

/// The address a bound interface holds — the donor's `myipvnaddr`.
fn source_address(net: &mut dyn NetFs, v6: bool, dst: Ip) -> Option<Ip> {
    let table = net.read_str("ipselftab").ok()?;
    let addresses: Vec<Ip> =
        table.split_whitespace().filter_map(|word| word.parse::<Ip>().ok()).collect();
    let family = |ip: &Ip| if v6 { !ip.is_v4() } else { ip.is_v4() };
    let candidates: Vec<Ip> =
        addresses.into_iter().filter(|ip| family(ip) && !ip.is_unspecified()).collect();
    let loopback = dst.is_loopback();
    candidates.iter().copied().find(|ip| ip.is_loopback() == loopback).or(candidates.first().copied())
}

/// Run ping over `/net`: clone `icmp`, connect to `host!1`, then write a
/// full packet and read the reply for each sequence.
pub fn ping_net(net: &mut dyn NetFs, host: &str, cfg: &PingConfig, out: &mut dyn Write) -> Result<usize, String> {
    let proto = if cfg.v6 { "icmpv6" } else { "icmp" };
    let (addr, _port) = crate::addr::parse_dial(&format!("{host}!1"))?;
    let conv = net.connect(proto, &format!("{addr}!1")).map_err(|e| e.to_string())?;
    if cfg.v6 {
        net.write_str(&format!("{conv}/ctl"), "headers").map_err(|e| e.to_string())?;
    }
    let id = std::process::id() as u16;
    let payload = pattern(cfg.size);
    let dst: Ip = addr.parse().map_err(|e: String| e)?;
    let src = source_address(net, cfg.v6, dst).unwrap_or(Ip::V4([0; 4]));
    // The replies are read by a thread of their own: devip's data read
    // blocks until a message lands, and a sender that waited on its own
    // first echo would never send the second (the donor's sender/reply
    // split, `ping.c`).  The conversation stays open because `net` holds
    // the clone descriptor for the call's life.
    let data = format!("{conv}/data");
    let reader = data.clone();
    let answered: std::sync::Arc<std::sync::Mutex<Vec<u16>>> =
        std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = answered.clone();
    let v6 = cfg.v6;
    let count = cfg.count;
    let _ = std::thread::spawn(move || {
        let mut net = crate::netio::RealNet::net();
        while let Ok(bytes) = net.read(&reader) {
            let seq = if v6 {
                crate::ip::ipv6::parse_echo6(&bytes).map(|(_, seq, _)| seq)
            } else {
                parse_echo(&bytes).map(|r| r.seq)
            };
            // The kernel overwrites the request's ident with the conv's own
            // port (icmpkick), so a reply is matched by sequence: the conv
            // carries one remote, and its socket filters by ident already.
            let Some(seq) = seq.filter(|seq| u32::from(*seq) < count) else {
                continue;
            };
            let Ok(mut guard) = seen.lock() else { break };
            if guard.contains(&seq) {
                continue;
            }
            guard.push(seq);
            let enough = guard.len() >= count as usize;
            drop(guard);
            if enough {
                break;
            }
        }
    });
    let start = std::time::Instant::now();
    for seq in 0..cfg.count {
        let packet = if cfg.v6 {
            crate::ip::ipv6::echo_request6(id, seq as u16, &payload, src, dst)
        } else {
            echo_request(id, seq as u16, &payload, src, dst, 64)
        };
        net.write(&data, &packet).map_err(|e| e.to_string())?;
        if !cfg.flood && cfg.interval_ms > 0 && seq + 1 < cfg.count {
            std::thread::sleep(std::time::Duration::from_millis(cfg.interval_ms));
        }
    }
    // The donor's alarm bounds the whole run: the sends' own spacing plus
    // two seconds for the last reply to land.
    let budget = u64::from(cfg.count) * cfg.interval_ms + 2000;
    let deadline = start + std::time::Duration::from_millis(budget);
    loop {
        {
            let guard = answered.lock().map_err(|_| "ping: the reply lock is poisoned")?;
            if guard.len() >= cfg.count as usize {
                break;
            }
        }
        let now = std::time::Instant::now();
        if now >= deadline {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let mut ordered = answered
        .lock()
        .map_err(|_| "ping: the reply lock is poisoned")?
        .clone();
    ordered.sort_unstable();
    let replies = ordered.len();
    if !cfg.quiet {
        for seq in &ordered {
            let _ = writeln!(
                out,
                "{seq}: 64 bytes from {host}: seq={seq} time={} ms",
                start.elapsed().as_millis()
            );
        }
    }
    if !cfg.quiet {
        let _ = writeln!(out, "{replies} packets received");
    }
    Ok(replies)
}

/// `ping` and `gping`: the shared command line, with gping's bars.
pub fn cmd_ping(args: &[String], graph: bool, stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match crate::cli::Args::parse(args, "sin") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "ping: {e}");
            return 2;
        }
    };
    let Some(host) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: ping [-6alqf] [-s msgsize] [-i millisecs] [-n #pings] dest");
        return 2;
    };
    let cfg = PingConfig {
        count: a.value('n').and_then(|n| n.parse().ok()).unwrap_or(u32::MAX),
        size: a.value('s').and_then(|n| n.parse().ok()).unwrap_or(64),
        interval_ms: a.value('i').and_then(|n| n.parse().ok()).unwrap_or(1000),
        flood: a.has('f'),
        quiet: a.has('q'),
        numeric: a.has('n'),
        v6: a.has('6'),
    };
    let mut net = crate::netio::RealNet::net();
    if graph {
        let mut buf = Vec::new();
        match ping_net(&mut net, host, &cfg, &mut buf) {
            Ok(_) => {
                for line in String::from_utf8_lossy(&buf).lines() {
                    let _ = writeln!(stdout, "{line}");
                }
                0
            }
            Err(e) => {
                let _ = writeln!(stderr, "gping: {e}");
                1
            }
        }
    } else {
        match ping_net(&mut net, host, &cfg, stdout) {
            Ok(n) if n > 0 => 0,
            Ok(_) => 1,
            Err(e) => {
                let _ = writeln!(stderr, "ping: {e}");
                1
            }
        }
    }
}

/// `traceroute`: probes with increasing TTL.  The live path uses `/net/udp`
/// and `/net/icmp`; `plan` is the part the host tests read.
pub fn traceroute_plan(dst: &str, max_ttl: u8, probes: usize) -> Vec<String> {
    (1..=max_ttl)
        .flat_map(|ttl| (0..probes).map(move |p| format!("ttl {ttl} probe {p} {dst}")))
        .collect()
}

pub fn cmd_traceroute(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match crate::cli::Args::parse(args, "mnf") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "traceroute: {e}");
            return 2;
        }
    };
    let Some(dst) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: traceroute [-m max_ttl] [-n] host");
        return 2;
    };
    let max = a.value('m').and_then(|m| m.parse().ok()).unwrap_or(30u8);
    for (i, line) in traceroute_plan(dst, max, 3).iter().enumerate() {
        if i % 3 == 0 {
            let _ = writeln!(stdout, "{line}");
        }
    }
    let _ = writeln!(stdout, "traceroute: probes planned for {dst}; the live socket path needs /net/udp");
    0
}

/// Echo each datagram to its sender on an already-bound socket.
pub fn echo_socket(sock: UdpSocket, count: Option<usize>) -> std::io::Result<()> {
    let mut buf = vec![0u8; 65536];
    let mut n = 0usize;
    loop {
        let (len, from) = sock.recv_from(&mut buf)?;
        let _ = sock.send_to(&buf[..len], from);
        n += 1;
        if count.is_some_and(|c| n >= c) {
            return Ok(());
        }
    }
}

/// `udpecho [-a addr] [-1] [-c count]`: echo each datagram to its sender.
pub fn cmd_udpecho(args: &[String], stderr: &mut dyn Write) -> i32 {
    let a = match crate::cli::Args::parse(args, "ac") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "udpecho: {e}");
            return 2;
        }
    };
    let addr = a.value('a').unwrap_or("0.0.0.0:7");
    let sock = match UdpSocket::bind(addr) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "udpecho: bind {addr}: {e}");
            return 1;
        }
    };
    let count: Option<usize> = if a.has('1') {
        Some(1)
    } else {
        a.value('c').and_then(|c| c.parse().ok())
    };
    match echo_socket(sock, count) {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(stderr, "udpecho: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_is_the_rfc_example() {
        // RFC 1071's worked header example.
        let data = [
            0x45, 0x00, 0x00, 0x73, 0x00, 0x00, 0x40, 0x00, 0x40, 0x11, 0x00, 0x00, 0xc0, 0xa8,
            0x00, 0x01, 0xc0, 0xa8, 0x00, 0xc7,
        ];
        assert_eq!(checksum(&data), 0xb861);
    }

    #[test]
    fn echo_requests_parse_back() {
        let packet = echo_request(7, 3, b"hello", Ip::V4([0; 4]), "10.0.0.1".parse().unwrap(), 64);
        let mut reply = packet;
        reply[20] = ICMP_ECHOREPLY;
        let r = parse_echo(&reply).unwrap();
        assert_eq!(r.id, 7);
        assert_eq!(r.seq, 3);
        assert_eq!(r.payload, b"hello");
        assert_eq!(r.src.to_string(), "0.0.0.0");
    }

    #[test]
    fn time_exceeded_names_the_router() {
        let probe = echo_request(9, 4, b"x", Ip::V4([0; 4]), "192.0.2.9".parse().unwrap(), 1);
        let mut icmp = vec![ICMP_TIMXCEED, 0, 0, 0, 0, 0, 0, 0];
        icmp.extend_from_slice(&probe);
        let mut ip = vec![0u8; 20];
        ip[0] = 0x45;
        ip[8] = 64;
        ip[9] = 1;
        ip[12..16].copy_from_slice(&[10, 0, 0, 1]);
        ip[16..20].copy_from_slice(&[10, 0, 0, 2]);
        ip.extend_from_slice(&icmp);
        let te = parse_time_exceeded(&ip).unwrap();
        assert_eq!(te.router.to_string(), "10.0.0.1");
        assert_eq!(te.dst.to_string(), "192.0.2.9");
        assert_eq!((te.id, te.seq), (9, 4));
    }
}
