//! The smaller IP tools and the link-layer framers: Wake-on-LAN, port
//! hogging, RARP, link-local addresses, 6in4, DHCP leases and PPP/PPPoE/
//! PPTP.

use std::io::Write;
use std::net::UdpSocket;

use crate::addr::{Ip, Mac};
use crate::cli::{number, Args};

/// Wake-on-LAN's magic packet: six `ff` bytes and the address sixteen
/// times, with an optional six-byte SecureOn password.
pub fn magic_packet(mac: Mac, password: Option<[u8; 6]>) -> Vec<u8> {
    let mut out = vec![0xffu8; 6];
    for _ in 0..16 {
        out.extend_from_slice(&mac.0);
    }
    if let Some(p) = password {
        out.extend_from_slice(&p);
    }
    out
}

/// Parse a magic packet back to the address it names.
pub fn parse_magic(packet: &[u8]) -> Option<(Mac, Option<[u8; 6]>)> {
    if packet.len() < 102 || packet[..6] != [0xff; 6] {
        return None;
    }
    let mac: [u8; 6] = packet[6..12].try_into().ok()?;
    for i in 0..16 {
        if packet[6 + i * 6..12 + i * 6] != mac {
            return None;
        }
    }
    let password = if packet.len() >= 108 {
        Some(packet[102..108].try_into().ok()?)
    } else {
        None
    };
    Some((Mac(mac), password))
}

/// `wol [-p port] mac`: broadcast the magic packet.
pub fn cmd_wol(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "p") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "wol: {e}");
            return 2;
        }
    };
    let Some(text) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: wol [-p port] mac");
        return 2;
    };
    let mac = match Mac::parse(text) {
        Ok(m) => m,
        Err(e) => {
            let _ = writeln!(stderr, "wol: {e}");
            return 2;
        }
    };
    let port: u16 = a.value('p').and_then(|p| p.parse().ok()).unwrap_or(9);
    let sock = match UdpSocket::bind("0.0.0.0:0") {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "wol: bind: {e}");
            return 1;
        }
    };
    let _ = sock.set_broadcast(true);
    let packet = magic_packet(mac, None);
    match sock.send_to(&packet, ("255.255.255.255", port)) {
        Ok(n) => {
            let _ = writeln!(stdout, "wol: sent {n} bytes to {mac}");
            0
        }
        Err(e) => {
            let _ = writeln!(stderr, "wol: send: {e}");
            1
        }
    }
}

/// The ports `hogports` would hold.
pub fn hog_ports(start: u16, count: u16) -> Vec<u16> {
    (0..count).map(|i| start.saturating_add(i)).collect()
}

/// `hogports [-p first] [-n count] [-t seconds]`: hold TCP listeners so a
/// test can watch allocations fail.
pub fn cmd_hogports(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "pnt") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "hogports: {e}");
            return 2;
        }
    };
    let start: u16 = a.value('p').and_then(|n| n.parse().ok()).unwrap_or(1024);
    let count: u16 = a.value('n').and_then(|n| n.parse().ok()).unwrap_or(16);
    let secs: u64 = a.value('t').and_then(|n| n.parse().ok()).unwrap_or(0);
    let mut held = Vec::new();
    for port in hog_ports(start, count) {
        match std::net::TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => held.push(l),
            Err(_) => continue,
        }
    }
    let _ = writeln!(stdout, "hogports: holding {} ports from {start}", held.len());
    if secs > 0 {
        std::thread::sleep(std::time::Duration::from_secs(secs));
        return 0;
    }
    loop {
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

/// A RARP request or reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rarp {
    pub op: u16,
    pub sender_mac: Mac,
    pub sender_ip: Ip,
    pub target_mac: Mac,
    pub target_ip: Ip,
}

pub const RARP_REQUEST: u16 = 3;
pub const RARP_REPLY: u16 = 4;

impl Rarp {
    pub fn request(mac: Mac, guess: Option<Ip>) -> Rarp {
        Rarp {
            op: RARP_REQUEST,
            sender_mac: mac,
            sender_ip: guess.unwrap_or(Ip::V4([0; 4])),
            target_mac: Mac([0; 6]),
            target_ip: Ip::V4([0; 4]),
        }
    }

    pub fn reply_to(&self, ip: Ip) -> Rarp {
        Rarp {
            op: RARP_REPLY,
            sender_mac: self.target_mac,
            sender_ip: ip,
            target_mac: self.sender_mac,
            target_ip: self.sender_ip,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![0u8; 28];
        out[0..2].copy_from_slice(&1u16.to_be_bytes());
        out[2..4].copy_from_slice(&0x0800u16.to_be_bytes());
        out[4] = 6;
        out[5] = 4;
        out[6..8].copy_from_slice(&self.op.to_be_bytes());
        out[8..14].copy_from_slice(&self.sender_mac.0);
        if let Ip::V4(a) = self.sender_ip {
            out[14..18].copy_from_slice(&a);
        }
        out[18..24].copy_from_slice(&self.target_mac.0);
        if let Ip::V4(a) = self.target_ip {
            out[24..28].copy_from_slice(&a);
        }
        out
    }

    pub fn decode(b: &[u8]) -> Result<Rarp, String> {
        if b.len() < 28 || b[0..2] != [0, 1] || b[2..4] != [0x08, 0x00] || b[4] != 6 || b[5] != 4 {
            return Err("not an Ethernet/IPv4 RARP packet".into());
        }
        Ok(Rarp {
            op: u16::from_be_bytes([b[6], b[7]]),
            sender_mac: Mac(b[8..14].try_into().unwrap()),
            sender_ip: Ip::V4(b[14..18].try_into().unwrap()),
            target_mac: Mac(b[18..24].try_into().unwrap()),
            target_ip: Ip::V4(b[24..28].try_into().unwrap()),
        })
    }
}

/// `rarpd [-f file]`: decode RARP requests and print the answer the
/// database would give.
pub fn cmd_rarpd(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "f") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "rarpd: {e}");
            return 2;
        }
    };
    let Some(path) = a.value('f') else {
        let _ = writeln!(stderr, "usage: rarpd [-f packet-file]");
        return 2;
    };
    let Ok(bytes) = std::fs::read(path) else {
        let _ = writeln!(stderr, "rarpd: cannot read {path}");
        return 1;
    };
    let body = if bytes.len() >= 14 && bytes[12..14] == [0x80, 0x35] { &bytes[14..] } else { &bytes[..] };
    match Rarp::decode(body) {
        Ok(r) if r.op == RARP_REQUEST => {
            let _ = writeln!(stdout, "rarp request {} -> {}", r.sender_mac, r.target_ip);
            0
        }
        Ok(r) => {
            let _ = writeln!(stdout, "rarp op {} {} -> {}", r.op, r.sender_mac, r.sender_ip);
            0
        }
        Err(e) => {
            let _ = writeln!(stderr, "rarpd: {e}");
            1
        }
    }
}

/// `linklocal [-m mac] [-n]`: the link-local address for an interface's
/// MAC, and the verbs that configure it.
pub fn cmd_linklocal(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "m") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "linklocal: {e}");
            return 2;
        }
    };
    let mac = a.value('m').and_then(|m| Mac::parse(m).ok()).or_else(|| {
        crate::ip::config::read_mac(&mut crate::netio::RealNet::net(), "ether0")
    });
    let Some(mac) = mac else {
        let _ = writeln!(stderr, "linklocal: no MAC address (use -m)");
        return 1;
    };
    let addr = mac.link_local();
    let _ = writeln!(stdout, "{addr}");
    if !a.has('n') {
        let _ = writeln!(stdout, "add6 {addr} 64 onlink auto");
    }
    0
}

/// The 6in4 encapsulation: an IPv4 protocol-41 packet around an IPv6 one.
pub fn sixin4_wrap(outer_src: Ip, outer_dst: Ip, inner: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; 20];
    out[0] = 0x45;
    let total = 20 + inner.len();
    out[2..4].copy_from_slice(&(total as u16).to_be_bytes());
    out[8] = 64;
    out[9] = 41;
    if let Ip::V4(a) = outer_src {
        out[12..16].copy_from_slice(&a);
    }
    if let Ip::V4(a) = outer_dst {
        out[16..20].copy_from_slice(&a);
    }
    let c = crate::ip::icmp::checksum(&out);
    out[10..12].copy_from_slice(&c.to_be_bytes());
    out.extend_from_slice(inner);
    out
}

pub fn sixin4_unwrap(packet: &[u8]) -> Option<&[u8]> {
    if packet.len() < 20 || packet[0] >> 4 != 4 || packet[9] != 41 {
        return None;
    }
    let ihl = ((packet[0] & 0xf) as usize) * 4;
    if packet.len() < ihl {
        return None;
    }
    Some(&packet[ihl..])
}

/// `6in4 [-l local] [-r remote]`: the tunnel's configuration plan.
pub fn cmd_sixin4(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "lr") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "6in4: {e}");
            return 2;
        }
    };
    let local = a.value('l').unwrap_or("0.0.0.0");
    let remote = a.value('r').unwrap_or("0.0.0.0");
    let _ = writeln!(stdout, "bind pkt");
    let _ = writeln!(stdout, "add 2001:db8:6::1 64");
    let _ = writeln!(stdout, "iprouting 1");
    let _ = writeln!(stdout, "iproute add ::/0 2001:db8:6::2");
    let _ = writeln!(stdout, "6in4 local {local} remote {remote}");
    0
}

/// One DHCP lease as `dhcpleases` stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaseFileEntry {
    pub ip: Ip,
    pub mac: Mac,
    pub host: String,
    pub expires: u64,
}

impl LeaseFileEntry {
    pub fn line(&self) -> String {
        format!("{} {} {} {}\n", self.ip, self.mac, self.host, self.expires)
    }

    pub fn parse(line: &str) -> Option<LeaseFileEntry> {
        let mut f = line.split_whitespace();
        Some(LeaseFileEntry {
            ip: f.next()?.parse().ok()?,
            mac: Mac::parse(f.next()?).ok()?,
            host: f.next()?.to_string(),
            expires: f.next()?.parse().ok()?,
        })
    }
}

pub fn read_leases(text: &str) -> Vec<LeaseFileEntry> {
    text.lines().filter_map(LeaseFileEntry::parse).collect()
}

/// `dhcpleases [-f leases] [-a ndb]`: print leases, optionally publishing
/// them as NDB tuples.
pub fn cmd_dhcpleases(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "fa") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "dhcpleases: {e}");
            return 2;
        }
    };
    let path = a.value('f').unwrap_or("/lib/ndb/dhcp");
    let Ok(text) = std::fs::read_to_string(path) else {
        let _ = writeln!(stderr, "dhcpleases: cannot read {path}");
        return 1;
    };
    let leases = read_leases(&text);
    if leases.is_empty() {
        let _ = writeln!(stderr, "dhcpleases: no leases");
        return 1;
    }
    let mut ndb = String::new();
    for l in &leases {
        let _ = writeln!(stdout, "{:<15} {:<17} {:<20} {}", l.ip, l.mac, l.host, l.expires);
        ndb.push_str(&format!("ip={} sys={} ether={}\n", l.ip, l.host, l.mac));
    }
    if let Some(out) = a.value('a')
        && let Err(e) = std::fs::write(out, ndb) {
            let _ = writeln!(stderr, "dhcpleases: {out}: {e}");
            return 1;
        }
    0
}

/// `dhcpd`: the server loop over `dhcp::LeaseTable`.
pub fn cmd_dhcpd(args: &[String], stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "ramgdft") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "dhcpd: {e}");
            return 2;
        }
    };
    let start: Ip = a.value('r').and_then(|s| s.parse().ok()).unwrap_or(Ip::V4([10, 0, 0, 10]));
    let end: Ip = a
        .value('t')
        .and_then(|s| s.parse().ok())
        .unwrap_or(Ip::V4([10, 0, 0, 100]));
    let mask: Ip = a.value('m').and_then(|s| s.parse().ok()).unwrap_or(Ip::V4([255, 255, 255, 0]));
    let lease: u32 = a.value('l').and_then(|s| number(s).ok()).map(|n| n as u32).unwrap_or(3600);
    let mut table = super::dhcp::LeaseTable::new(start, end, mask, lease);
    table.gateway = a.value('g').and_then(|s| s.parse().ok());
    table.dns = a
        .value('d')
        .map(|s| s.split(',').filter_map(|x| x.parse().ok()).collect())
        .unwrap_or_default();
    let addr = a.value('a').unwrap_or("0.0.0.0:67");
    let sock = match UdpSocket::bind(addr) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "dhcpd: bind {addr}: {e}");
            return 1;
        }
    };
    let server = a.value('s').and_then(|s| s.parse().ok()).unwrap_or(Ip::V4([10, 0, 0, 1]));
    let now = || {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    };
    let mut buf = vec![0u8; 1500];
    loop {
        let (n, from) = match sock.recv_from(&mut buf) {
            Ok(v) => v,
            Err(e) => {
                let _ = writeln!(stderr, "dhcpd: recv: {e}");
                return 1;
            }
        };
        if let Some(reply) = table.answer(&buf[..n], now(), server) {
            let _ = sock.send_to(&reply, from);
        }
        if a.has('1') || a.has('f') {
            // `-f` is the foreground flag; `-1` a single exchange for tests.
            if a.has('1') {
                return 0;
            }
        }
    }
}

/// A PPP protocol number.
pub const PPP_LCP: u16 = 0xc021;
pub const PPP_PAP: u16 = 0xc023;
pub const PPP_CHAP: u16 = 0xc223;
pub const PPP_IPCP: u16 = 0x8021;
pub const PPP_IPV4: u16 = 0x0021;
pub const PPP_IPV6: u16 = 0x0057;

fn ppp_fcs(data: &[u8]) -> u16 {
    let mut fcs = 0xffffu16;
    for b in data {
        fcs ^= *b as u16;
        for _ in 0..8 {
            fcs = if fcs & 1 != 0 { (fcs >> 1) ^ 0x8408 } else { fcs >> 1 };
        }
    }
    !fcs
}

/// One PPP frame in HDLC-like framing: flag, `ff 03`, protocol, payload,
/// FCS, flag.
pub fn ppp_frame(protocol: u16, payload: &[u8]) -> Vec<u8> {
    let mut body = vec![0xff, 0x03];
    body.extend_from_slice(&protocol.to_be_bytes());
    body.extend_from_slice(payload);
    let fcs = ppp_fcs(&body);
    body.extend_from_slice(&fcs.to_le_bytes());
    let mut out = vec![0x7e];
    for b in body {
        if b < 0x20 || b == 0x7d || b == 0x7e {
            out.push(0x7d);
            out.push(b ^ 0x20);
        } else {
            out.push(b);
        }
    }
    out.push(0x7e);
    out
}

/// Decode one PPP frame; the FCS must check.
pub fn ppp_unframe(frame: &[u8]) -> Option<(u16, Vec<u8>)> {
    let frame = frame.strip_prefix(&[0x7e])?.strip_suffix(&[0x7e])?;
    let mut body = Vec::new();
    let mut esc = false;
    for b in frame {
        if esc {
            body.push(b ^ 0x20);
            esc = false;
        } else if *b == 0x7d {
            esc = true;
        } else {
            body.push(*b);
        }
    }
    if body.len() < 4 || body[0] != 0xff || body[1] != 0x03 {
        return None;
    }
    let fcs_at = body.len() - 2;
    let want = u16::from_le_bytes([body[fcs_at], body[fcs_at + 1]]);
    if ppp_fcs(&body[..fcs_at]) != want {
        return None;
    }
    let protocol = u16::from_be_bytes([body[2], body[3]]);
    Some((protocol, body[4..fcs_at].to_vec()))
}

/// LCP/IPCP: code, identifier, length, then options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PppControl {
    pub code: u8,
    pub id: u8,
    pub options: Vec<(u8, Vec<u8>)>,
}

impl PppControl {
    pub fn encode(&self) -> Vec<u8> {
        let mut_len: usize = 4 + self.options.iter().map(|(_, d)| 2 + d.len()).sum::<usize>();
        let mut out = vec![self.code, self.id];
        out.extend_from_slice(&(mut_len as u16).to_be_bytes());
        for (kind, data) in &self.options {
            out.push(*kind);
            out.push(data.len().min(255) as u8);
            out.extend_from_slice(&data[..data.len().min(255)]);
        }
        out
    }

    pub fn decode(b: &[u8]) -> Option<PppControl> {
        if b.len() < 4 {
            return None;
        }
        let len = u16::from_be_bytes([b[2], b[3]]) as usize;
        if len < 4 || b.len() < len {
            return None;
        }
        let mut options = Vec::new();
        let mut p = 4;
        while p + 2 <= len {
            let kind = b[p];
            let n = b[p + 1] as usize;
            if p + 2 + n > len {
                return None;
            }
            options.push((kind, b[p + 2..p + 2 + n].to_vec()));
            p += 2 + n;
        }
        Some(PppControl { code: b[0], id: b[1], options })
    }

    pub fn mru(mru: u16) -> PppControl {
        PppControl { code: 1, id: 1, options: vec![(1, mru.to_be_bytes().to_vec())] }
    }
}

/// The PPP/PPPoE/PPTP CLI, which prints the framing a link would use.
pub fn cmd_ppp(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "bdumpc") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "ppp: {e}");
            return 2;
        }
    };
    let mtu: u16 = a.value('m').and_then(|m| m.parse().ok()).unwrap_or(1500);
    let lcp = PppControl::mru(mtu).encode();
    let frame = ppp_frame(PPP_LCP, &lcp);
    let _ = writeln!(stdout, "ppp: lcp {} bytes, framed {} bytes", lcp.len(), frame.len());
    let _ = writeln!(stdout, "ppp: protocol 0x{PPP_LCP:04x} mtu {mtu}");
    if let Some(dev) = a.value('d') {
        let _ = writeln!(stdout, "ppp: device {dev}");
    }
    if let Some(baud) = a.value('b') {
        let _ = writeln!(stdout, "ppp: baud {baud}");
    }
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_packets_round_trip() {
        let mac = Mac([0x00, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e]);
        let p = magic_packet(mac, None);
        assert_eq!(p.len(), 102);
        assert_eq!(parse_magic(&p), Some((mac, None)));
        let p = magic_packet(mac, Some([1, 2, 3, 4, 5, 6]));
        assert_eq!(parse_magic(&p), Some((mac, Some([1, 2, 3, 4, 5, 6]))));
        assert!(parse_magic(&[0xff; 101]).is_none());
    }

    #[test]
    fn rarp_requests_and_replies() {
        let mac = Mac([2, 0, 0, 0, 0, 1]);
        let req = Rarp::request(mac, None);
        let wire = req.encode();
        assert_eq!(Rarp::decode(&wire).unwrap(), req);
        let reply = req.reply_to("10.0.0.7".parse().unwrap());
        assert_eq!(reply.op, RARP_REPLY);
        assert_eq!(reply.target_mac, mac);
        assert_eq!(reply.sender_ip.to_string(), "10.0.0.7");
    }

    #[test]
    fn sixin4_wraps_and_unwraps() {
        let inner = {
            let mut v = vec![0u8; 40];
            v[0] = 0x60;
            v
        };
        let packet = sixin4_wrap("192.0.2.1".parse().unwrap(), "192.0.2.2".parse().unwrap(), &inner);
        assert_eq!(packet[9], 41);
        assert_eq!(sixin4_unwrap(&packet), Some(inner.as_slice()));
    }

    #[test]
    fn ppp_frames_check_their_fcs() {
        let frame = ppp_frame(PPP_LCP, &PppControl::mru(1400).encode());
        assert_eq!(frame[0], 0x7e);
        let (proto, payload) = ppp_unframe(&frame).unwrap();
        assert_eq!(proto, PPP_LCP);
        assert_eq!(PppControl::decode(&payload).unwrap().options[0].0, 1);
        let mut bad = frame.clone();
        bad[3] ^= 0xff;
        assert!(ppp_unframe(&bad).is_none());
    }

    #[test]
    fn lease_file_lines() {
        let e = LeaseFileEntry {
            ip: "10.0.0.50".parse().unwrap(),
            mac: Mac([2, 0, 0, 0, 0, 1]),
            host: "client".into(),
            expires: 1700000000,
        };
        let text = e.line();
        assert_eq!(read_leases(&text), vec![e]);
    }
}
