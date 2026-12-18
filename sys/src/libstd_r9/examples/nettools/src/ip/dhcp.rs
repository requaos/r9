//! BOOTP/DHCPv4: the packet codec, the DORA client state machine and the
//! server's lease table.  The transport is a trait, so the exchange is
//! scripted in tests and carried by `/net` or `std::net` on a host.

use std::collections::BTreeMap;

use crate::addr::{Ip, Mac};

pub const DHCP_SERVER_PORT: u16 = 67;
pub const DHCP_CLIENT_PORT: u16 = 68;

pub const BOOTREQUEST: u8 = 1;
pub const BOOTREPLY: u8 = 2;
pub const ETHERNET: u8 = 1;
pub const MAGIC: [u8; 4] = [99, 130, 83, 99];

pub const OPT_PAD: u8 = 0;
pub const OPT_SUBNET_MASK: u8 = 1;
pub const OPT_ROUTER: u8 = 3;
pub const OPT_DNS: u8 = 6;
pub const OPT_HOSTNAME: u8 = 12;
pub const OPT_DOMAIN: u8 = 15;
pub const OPT_BROADCAST: u8 = 28;
pub const OPT_REQUESTED_IP: u8 = 50;
pub const OPT_LEASE_TIME: u8 = 51;
pub const OPT_MESSAGE_TYPE: u8 = 53;
pub const OPT_SERVER_ID: u8 = 54;
pub const OPT_PARAM_LIST: u8 = 55;
pub const OPT_MAX_SIZE: u8 = 57;
pub const OPT_RENEWAL: u8 = 58;
pub const OPT_REBINDING: u8 = 59;
pub const OPT_VENDOR: u8 = 60;
pub const OPT_CLIENT_ID: u8 = 61;
pub const OPT_DOMAIN_SEARCH: u8 = 119;
pub const OPT_END: u8 = 255;

pub const DHCPDISCOVER: u8 = 1;
pub const DHCPOFFER: u8 = 2;
pub const DHCPREQUEST: u8 = 3;
pub const DHCPDECLINE: u8 = 4;
pub const DHCPACK: u8 = 5;
pub const DHCPNAK: u8 = 6;
pub const DHCPRELEASE: u8 = 7;
pub const DHCPINFORM: u8 = 8;

/// The fixed 236-byte BOOTP header and the options after the cookie.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DhcpMessage {
    pub op: u8,
    pub htype: u8,
    pub hlen: u8,
    pub hops: u8,
    pub xid: u32,
    pub secs: u16,
    pub flags: u16,
    pub ciaddr: Ip,
    pub yiaddr: Ip,
    pub siaddr: Ip,
    pub giaddr: Ip,
    pub chaddr: [u8; 16],
    pub sname: [u8; 64],
    pub file: [u8; 128],
    pub options: Vec<(u8, Vec<u8>)>,
}

impl Default for DhcpMessage {
    fn default() -> Self {
        DhcpMessage {
            op: BOOTREQUEST,
            htype: ETHERNET,
            hlen: 6,
            hops: 0,
            xid: 0,
            secs: 0,
            flags: 0x8000,
            ciaddr: Ip::V4([0; 4]),
            yiaddr: Ip::V4([0; 4]),
            siaddr: Ip::V4([0; 4]),
            giaddr: Ip::V4([0; 4]),
            chaddr: [0; 16],
            sname: [0; 64],
            file: [0; 128],
            options: Vec::new(),
        }
    }
}

impl DhcpMessage {
    /// A client message with the Ethernet address and hostname set.
    pub fn client(kind: u8, xid: u32, mac: Mac, host: &str) -> DhcpMessage {
        let mut m = DhcpMessage { xid, ..DhcpMessage::default() };
        m.set_mac(mac);
        m.push_u8(OPT_MESSAGE_TYPE, kind);
        if !host.is_empty() {
            m.push(OPT_HOSTNAME, host.as_bytes());
        }
        m.push(OPT_PARAM_LIST, &[OPT_SUBNET_MASK, OPT_ROUTER, OPT_DNS, OPT_DOMAIN, OPT_LEASE_TIME]);
        m.push(OPT_MAX_SIZE, &576u16.to_be_bytes());
        m
    }

    pub fn set_mac(&mut self, mac: Mac) {
        self.chaddr = [0; 16];
        self.chaddr[..6].copy_from_slice(&mac.0);
        self.hlen = 6;
    }

    pub fn mac(&self) -> Option<Mac> {
        (self.hlen >= 6 && self.chaddr[..6].iter().any(|b| *b != 0))
            .then(|| Mac(self.chaddr[..6].try_into().unwrap()))
    }

    pub fn push(&mut self, code: u8, data: &[u8]) -> &mut Self {
        self.options.push((code, data.to_vec()));
        self
    }

    pub fn push_u8(&mut self, code: u8, value: u8) -> &mut Self {
        self.push(code, &[value])
    }

    pub fn push_u32(&mut self, code: u8, value: u32) -> &mut Self {
        self.push(code, &value.to_be_bytes())
    }

    pub fn push_ip(&mut self, code: u8, ip: Ip) -> &mut Self {
        match ip {
            Ip::V4(a) => self.push(code, &a),
            Ip::V6(_) => self,
        }
    }

    pub fn option(&self, code: u8) -> Option<&[u8]> {
        self.options.iter().find(|(c, _)| *c == code).map(|(_, v)| v.as_slice())
    }

    pub fn msg_type(&self) -> Option<u8> {
        self.option(OPT_MESSAGE_TYPE).and_then(|v| v.first()).copied()
    }

    pub fn server_id(&self) -> Option<Ip> {
        self.option(OPT_SERVER_ID).and_then(parse_v4)
    }

    pub fn requested_ip(&self) -> Option<Ip> {
        self.option(OPT_REQUESTED_IP).and_then(parse_v4)
    }

    pub fn lease_time(&self) -> Option<u32> {
        self.option(OPT_LEASE_TIME).and_then(|v| {
            (v.len() == 4).then(|| u32::from_be_bytes(v.try_into().unwrap()))
        })
    }

    pub fn hostname(&self) -> Option<String> {
        self.option(OPT_HOSTNAME).map(|v| String::from_utf8_lossy(v).into_owned())
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(300);
        out.push(self.op);
        out.push(self.htype);
        out.push(self.hlen);
        out.push(self.hops);
        out.extend_from_slice(&self.xid.to_be_bytes());
        out.extend_from_slice(&self.secs.to_be_bytes());
        out.extend_from_slice(&self.flags.to_be_bytes());
        out.extend_from_slice(&v4(&self.ciaddr));
        out.extend_from_slice(&v4(&self.yiaddr));
        out.extend_from_slice(&v4(&self.siaddr));
        out.extend_from_slice(&v4(&self.giaddr));
        out.extend_from_slice(&self.chaddr);
        out.extend_from_slice(&self.sname);
        out.extend_from_slice(&self.file);
        out.extend_from_slice(&MAGIC);
        for (code, data) in &self.options {
            if *code == OPT_PAD || *code == OPT_END {
                continue;
            }
            out.push(*code);
            out.push(data.len().min(255) as u8);
            out.extend_from_slice(&data[..data.len().min(255)]);
        }
        out.push(OPT_END);
        while out.len() < 300 {
            out.push(OPT_PAD);
        }
        out
    }

    pub fn decode(buf: &[u8]) -> Result<DhcpMessage, String> {
        if buf.len() < 240 {
            return Err("dhcp packet too short".into());
        }
        if buf[236..240] != MAGIC {
            return Err("bad dhcp magic cookie".into());
        }
        let mut m = DhcpMessage {
            op: buf[0],
            htype: buf[1],
            hlen: buf[2],
            hops: buf[3],
            xid: u32::from_be_bytes(buf[4..8].try_into().unwrap()),
            secs: u16::from_be_bytes(buf[8..10].try_into().unwrap()),
            flags: u16::from_be_bytes(buf[10..12].try_into().unwrap()),
            ciaddr: ip4(&buf[12..16]),
            yiaddr: ip4(&buf[16..20]),
            siaddr: ip4(&buf[20..24]),
            giaddr: ip4(&buf[24..28]),
            chaddr: buf[28..44].try_into().unwrap(),
            sname: buf[44..108].try_into().unwrap(),
            file: buf[108..236].try_into().unwrap(),
            options: Vec::new(),
        };
        let mut i = 240;
        while i < buf.len() {
            let code = buf[i];
            i += 1;
            if code == OPT_END {
                break;
            }
            if code == OPT_PAD {
                continue;
            }
            let len = *buf.get(i).ok_or("dhcp option truncated")? as usize;
            i += 1;
            let end = i.checked_add(len).ok_or("dhcp option overflow")?;
            let data = buf.get(i..end).ok_or("dhcp option truncated")?;
            m.options.push((code, data.to_vec()));
            i = end;
        }
        Ok(m)
    }
}

fn v4(ip: &Ip) -> [u8; 4] {
    match ip {
        Ip::V4(a) => *a,
        Ip::V6(_) => [0; 4],
    }
}

fn ip4(b: &[u8]) -> Ip {
    Ip::V4(b.try_into().unwrap())
}

fn parse_v4(b: &[u8]) -> Option<Ip> {
    (b.len() == 4).then(|| Ip::V4(b.try_into().unwrap()))
}

/// The DHCP exchange's carrier.
pub trait DhcpTransport {
    fn send(&mut self, packet: &[u8]) -> Result<(), String>;
    fn recv(&mut self, timeout_ms: u64) -> Result<Vec<u8>, String>;
}

/// What DORA learned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lease {
    pub ip: Ip,
    pub server: Ip,
    pub mask: Option<Ip>,
    pub routers: Vec<Ip>,
    pub dns: Vec<Ip>,
    pub domain: Option<String>,
    pub lease_secs: u32,
}

impl Lease {
    pub fn from_ack(ack: &DhcpMessage) -> Result<Lease, String> {
        let ip = ack.yiaddr;
        if ip.is_unspecified() {
            return Err("dhcp ack has no address".into());
        }
        let server = ack.server_id().unwrap_or(ack.siaddr);
        let mask = ack.option(OPT_SUBNET_MASK).and_then(parse_v4);
        let routers = ack.option(OPT_ROUTER).map(parse_v4_list).unwrap_or_default();
        let dns = ack.option(OPT_DNS).map(parse_v4_list).unwrap_or_default();
        let domain = ack.option(OPT_DOMAIN).map(|v| String::from_utf8_lossy(v).into_owned());
        Ok(Lease { ip, server, mask, routers, dns, domain, lease_secs: ack.lease_time().unwrap_or(3600) })
    }
}

fn parse_v4_list(b: &[u8]) -> Vec<Ip> {
    b.chunks_exact(4).map(ip4).collect()
}

/// Sends per DORA step; the donor resends every 4 s within a 10 s window.
pub const DHCP_TRIES: usize = 3;
pub const DHCP_WAIT_MS: u64 = 3000;

/// Run the four DORA messages, in order, on a blocking transport,
/// resending a message whose reply does not arrive in time.
pub fn dora(
    transport: &mut dyn DhcpTransport,
    mac: Mac,
    host: &str,
    xid: u32,
) -> Result<(DhcpMessage, Lease), String> {
    let discover = DhcpMessage::client(DHCPDISCOVER, xid, mac, host);
    let offer = exchange(transport, &discover.encode(), xid, DHCPOFFER)?;
    let offered = offer.yiaddr;
    if offered.is_unspecified() {
        return Err("dhcp offer has no address".into());
    }
    let mut request = DhcpMessage::client(DHCPREQUEST, xid, mac, host);
    request.push_ip(OPT_REQUESTED_IP, offered);
    if let Some(server) = offer.server_id() {
        request.push_ip(OPT_SERVER_ID, server);
    }
    let ack = exchange(transport, &request.encode(), xid, DHCPACK)?;
    let lease = Lease::from_ack(&ack)?;
    Ok((ack, lease))
}

fn exchange(transport: &mut dyn DhcpTransport, packet: &[u8], xid: u32, kind: u8) -> Result<DhcpMessage, String> {
    let mut last = String::new();
    for _ in 0..DHCP_TRIES {
        transport.send(packet)?;
        match recv_matching(transport, xid, kind) {
            Ok(msg) => return Ok(msg),
            Err(e) if e == DHCP_TIMEOUT => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

pub const DHCP_TIMEOUT: &str = "dhcp recv: timeout";

fn recv_matching(transport: &mut dyn DhcpTransport, xid: u32, kind: u8) -> Result<DhcpMessage, String> {
    for _ in 0..8 {
        let bytes = transport.recv(DHCP_WAIT_MS)?;
        let Ok(msg) = DhcpMessage::decode(&bytes) else { continue };
        if msg.op != BOOTREPLY || msg.xid != xid {
            continue;
        }
        match msg.msg_type() {
            Some(DHCPNAK) => return Err("dhcp request refused".into()),
            Some(k) if k == kind => return Ok(msg),
            _ => continue,
        }
    }
    Err(format!("no dhcp reply of type {kind}"))
}

/// A `std::net` transport: broadcast to port 67, replies from port 68.
pub struct UdpDhcpTransport {
    pub sock: std::net::UdpSocket,
    pub server: String,
}

impl UdpDhcpTransport {
    pub fn new(server: &str) -> Result<UdpDhcpTransport, String> {
        let sock = std::net::UdpSocket::bind(("0.0.0.0", DHCP_CLIENT_PORT))
            .or_else(|_| std::net::UdpSocket::bind(("0.0.0.0", 0)))
            .map_err(|e| format!("dhcp bind: {e}"))?;
        // Plan 9 has no SO_BROADCAST knob: a datagram to 255.255.255.255
        // rides the route table's broadcast entry, so the knob's refusal is
        // not fatal.
        let _ = sock.set_broadcast(true);
        Ok(UdpDhcpTransport { sock, server: server.into() })
    }
}

impl DhcpTransport for UdpDhcpTransport {
    fn send(&mut self, packet: &[u8]) -> Result<(), String> {
        self.sock
            .send_to(packet, (self.server.as_str(), DHCP_SERVER_PORT))
            .map(|_| ())
            .map_err(|e| format!("dhcp send: {e}"))
    }

    fn recv(&mut self, timeout_ms: u64) -> Result<Vec<u8>, String> {
        self.sock
            .set_read_timeout(Some(std::time::Duration::from_millis(timeout_ms)))
            .map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 1500];
        let n = self.sock.recv(&mut buf).map_err(|e| match e.kind() {
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => DHCP_TIMEOUT.to_string(),
            _ => format!("dhcp recv: {e}"),
        })?;
        buf.truncate(n);
        Ok(buf)
    }
}

/// The udp `headers` prefix (man 3 ip): raddr, laddr, ifcaddr (16 bytes
/// each), rport, lport.
pub const UDP_HDR: usize = 52;

/// A headers-mode prefix to `raddr!rport`; laddr and ifcaddr stay
/// unspecified so the kernel picks them (the donor's dhcpsend).
pub fn udp_header(raddr: Ip, rport: u16) -> [u8; UDP_HDR] {
    let mut h = [0u8; UDP_HDR];
    match raddr {
        Ip::V4(a) => {
            h[10] = 0xff;
            h[11] = 0xff;
            h[12..16].copy_from_slice(&a);
        }
        Ip::V6(a) => h[..16].copy_from_slice(&a),
    }
    h[48..50].copy_from_slice(&rport.to_be_bytes());
    h
}

/// The payload of a headers-mode read, or None when it is short.
pub fn strip_udp_header(buf: &[u8]) -> Option<&[u8]> {
    buf.get(UDP_HDR..)
}

/// A transport over r9's own `/net`, the donor's openlisten: ONE udp
/// conversation announced on `*!68` in headers mode carries both the
/// broadcast requests and the replies, and its clone fd stays held so
/// devip does not free it.  The waiting is ours (a reader thread and a
/// bounded poll, as ping's).
pub struct NetDhcpTransport {
    net: crate::netio::RealNet,
    conv: String,
    server: Ip,
    replies: std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<Vec<u8>>>>,
}

impl NetDhcpTransport {
    pub fn new(server: &str) -> Result<NetDhcpTransport, String> {
        NetDhcpTransport::on(crate::netio::RealNet::net(), server)
    }

    pub fn on(mut net: crate::netio::RealNet, server: &str) -> Result<NetDhcpTransport, String> {
        use crate::netio::NetFs as _;
        let server: Ip = server.parse().map_err(|_| format!("dhcp: bad server address {server}"))?;
        let conv = net
            .announce("udp", &format!("*!{DHCP_CLIENT_PORT}"))
            .map_err(|e| format!("dhcp announce: {e}"))?;
        net.write_str(&format!("{conv}/ctl"), "headers")
            .map_err(|e| format!("dhcp headers: {e}"))?;
        let replies =
            std::sync::Arc::new(std::sync::Mutex::new(std::collections::VecDeque::<Vec<u8>>::new()));
        let queue = replies.clone();
        let data = net.root.join(format!("{conv}/data"));
        let reader = std::fs::File::open(&data).map_err(|e| format!("dhcp open {}: {e}", data.display()))?;
        let _ = std::thread::spawn(move || {
            use std::io::Read as _;
            let mut reader = reader;
            let mut buf = vec![0u8; 64 * 1024];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    return;
                }
                let Some(payload) = strip_udp_header(&buf[..n]) else { continue };
                let Ok(mut queue) = queue.lock() else { return };
                queue.push_back(payload.to_vec());
            }
        });
        Ok(NetDhcpTransport { net, conv, server, replies })
    }
}

impl DhcpTransport for NetDhcpTransport {
    fn send(&mut self, packet: &[u8]) -> Result<(), String> {
        use crate::netio::NetFs as _;
        let mut msg = udp_header(self.server, DHCP_SERVER_PORT).to_vec();
        msg.extend_from_slice(packet);
        let path = format!("{}/data", self.conv);
        self.net.write(&path, &msg).map_err(|e| format!("dhcp send: {e}"))
    }

    fn recv(&mut self, timeout_ms: u64) -> Result<Vec<u8>, String> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms);
        loop {
            {
                let mut queue =
                    self.replies.lock().map_err(|_| "dhcp: the reply lock is poisoned")?;
                if let Some(reply) = queue.pop_front() {
                    return Ok(reply);
                }
            }
            if std::time::Instant::now() >= deadline {
                return Err(DHCP_TIMEOUT.into());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// The server's allocator: a range, leases keyed by address, one lease per
/// client.
#[derive(Debug, Clone)]
pub struct LeaseTable {
    pub start: Ip,
    pub end: Ip,
    pub mask: Ip,
    pub gateway: Option<Ip>,
    pub dns: Vec<Ip>,
    pub domain: Option<String>,
    pub lease_secs: u32,
    pub leases: BTreeMap<Ip, ServerLease>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerLease {
    pub ip: Ip,
    pub mac: Mac,
    pub hostname: String,
    pub expires: u64,
    pub bound: bool,
}

impl LeaseTable {
    pub fn new(start: Ip, end: Ip, mask: Ip, lease_secs: u32) -> LeaseTable {
        LeaseTable {
            start,
            end,
            mask,
            gateway: None,
            dns: Vec::new(),
            domain: None,
            lease_secs,
            leases: BTreeMap::new(),
        }
    }

    pub fn prune(&mut self, now: u64) {
        self.leases.retain(|_, l| !l.bound || l.expires > now);
    }

    pub fn find_mac(&self, mac: Mac) -> Option<&ServerLease> {
        self.leases.values().find(|l| l.mac == mac)
    }

    pub fn find_ip(&self, ip: Ip) -> Option<&ServerLease> {
        self.leases.get(&ip)
    }

    /// Allocate (or renew) a lease, honouring a requested address when it
    /// is in range and free.
    pub fn allocate(&mut self, mac: Mac, hostname: &str, requested: Option<Ip>, now: u64) -> Option<Ip> {
        self.prune(now);
        if let Some(l) = self.find_mac(mac).cloned() {
            let ip = l.ip;
            let entry = self.leases.get_mut(&ip).unwrap();
            entry.expires = now + self.lease_secs as u64;
            entry.bound = true;
            entry.hostname = hostname.to_string();
            return Some(ip);
        }
        if let Some(ip) = requested
            && self.in_range(ip) && !self.leases.contains_key(&ip) {
                self.bind(ip, mac, hostname, now);
                return Some(ip);
            }
        let mut ip = self.start;
        loop {
            if !self.leases.contains_key(&ip) {
                self.bind(ip, mac, hostname, now);
                return Some(ip);
            }
            if ip == self.end {
                return None;
            }
            ip = next(ip);
        }
    }

    fn bind(&mut self, ip: Ip, mac: Mac, hostname: &str, now: u64) {
        self.leases.insert(
            ip,
            ServerLease {
                ip,
                mac,
                hostname: hostname.into(),
                expires: now + self.lease_secs as u64,
                bound: true,
            },
        );
    }

    pub fn release(&mut self, mac: Mac) {
        self.leases.retain(|_, l| l.mac != mac);
    }

    fn in_range(&self, ip: Ip) -> bool {
        match (self.start, self.end, ip) {
            (Ip::V4(a), Ip::V4(b), Ip::V4(x)) => {
                let (a, b, x) = (u32::from_be_bytes(a), u32::from_be_bytes(b), u32::from_be_bytes(x));
                a <= x && x <= b
            }
            _ => false,
        }
    }

    /// The DHCP reply to one client message.
    pub fn answer(&mut self, packet: &[u8], now: u64, server: Ip) -> Option<Vec<u8>> {
        let req = DhcpMessage::decode(packet).ok()?;
        if req.op != BOOTREQUEST {
            return None;
        }
        let mac = req.mac()?;
        let host = req.hostname().unwrap_or_default();
        let reply = |kind: u8, ip: Ip, table: &LeaseTable| {
            let mut m = DhcpMessage {
                op: BOOTREPLY,
                xid: req.xid,
                flags: req.flags,
                ciaddr: req.ciaddr,
                yiaddr: ip,
                siaddr: server,
                ..DhcpMessage::default()
            };
            m.set_mac(mac);
            m.push_u8(OPT_MESSAGE_TYPE, kind);
            m.push_ip(OPT_SERVER_ID, server);
            m.push_u32(OPT_LEASE_TIME, table.lease_secs);
            m.push_ip(OPT_SUBNET_MASK, table.mask);
            if let Some(gw) = table.gateway {
                m.push_ip(OPT_ROUTER, gw);
            }
            if !table.dns.is_empty() {
                let mut bytes = Vec::new();
                for d in &table.dns {
                    if let Ip::V4(a) = d {
                        bytes.extend_from_slice(a);
                    }
                }
                m.push(OPT_DNS, &bytes);
            }
            if let Some(d) = &table.domain {
                m.push(OPT_DOMAIN, d.as_bytes());
            }
            m.push(OPT_END, &[]);
            m.encode()
        };
        match req.msg_type()? {
            DHCPDISCOVER => {
                let ip = self.allocate(mac, &host, req.requested_ip(), now)?;
                Some(reply(DHCPOFFER, ip, self))
            }
            DHCPREQUEST => {
                if let Some(requested) = req.requested_ip() {
                    let mine = self.find_mac(mac).map(|l| l.ip);
                    if mine != Some(requested) && self.leases.contains_key(&requested) {
                        return Some(reply(DHCPNAK, Ip::V4([0; 4]), self));
                    }
                }
                let ip = self.allocate(mac, &host, req.requested_ip(), now)?;
                Some(reply(DHCPACK, ip, self))
            }
            DHCPRELEASE => {
                self.release(mac);
                None
            }
            DHCPDECLINE => {
                if let Some(ip) = req.requested_ip() {
                    self.leases.remove(&ip);
                }
                None
            }
            _ => None,
        }
    }
}

fn next(ip: Ip) -> Ip {
    match ip {
        Ip::V4(a) => Ip::V4((u32::from_be_bytes(a) + 1).to_be_bytes()),
        Ip::V6(_) => ip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mac() -> Mac {
        Mac([0x00, 0x1a, 0x2b, 0x3c, 0x4d, 0x5e])
    }

    #[test]
    fn messages_round_trip() {
        let m = DhcpMessage::client(DHCPDISCOVER, 0xdead_beef, mac(), "host");
        let wire = m.encode();
        let back = DhcpMessage::decode(&wire).unwrap();
        assert_eq!(back.xid, 0xdead_beef);
        assert_eq!(back.msg_type(), Some(DHCPDISCOVER));
        assert_eq!(back.mac(), Some(mac()));
        assert_eq!(back.hostname().as_deref(), Some("host"));
    }

    struct Script {
        replies: Vec<Vec<u8>>,
    }

    impl DhcpTransport for Script {
        fn send(&mut self, packet: &[u8]) -> Result<(), String> {
            let m = DhcpMessage::decode(packet).unwrap();
            match m.msg_type().unwrap() {
                DHCPDISCOVER => {
                    let mut offer = DhcpMessage {
                        op: BOOTREPLY,
                        xid: m.xid,
                        yiaddr: "10.0.0.50".parse().unwrap(),
                        siaddr: "10.0.0.1".parse().unwrap(),
                        ..DhcpMessage::default()
                    };
                    offer.push_u8(OPT_MESSAGE_TYPE, DHCPOFFER);
                    offer.push_ip(OPT_SERVER_ID, "10.0.0.1".parse().unwrap());
                    self.replies.push(offer.encode());
                }
                DHCPREQUEST => {
                    let mut ack = DhcpMessage {
                        op: BOOTREPLY,
                        xid: m.xid,
                        yiaddr: "10.0.0.50".parse().unwrap(),
                        siaddr: "10.0.0.1".parse().unwrap(),
                        ..DhcpMessage::default()
                    };
                    ack.push_u8(OPT_MESSAGE_TYPE, DHCPACK);
                    ack.push_ip(OPT_SERVER_ID, "10.0.0.1".parse().unwrap());
                    ack.push_u32(OPT_LEASE_TIME, 1200);
                    ack.push_ip(OPT_SUBNET_MASK, "255.255.255.0".parse().unwrap());
                    ack.push(OPT_ROUTER, &[10, 0, 0, 1]);
                    ack.push(OPT_DNS, &[10, 0, 0, 53]);
                    self.replies.push(ack.encode());
                }
                _ => {}
            }
            Ok(())
        }

        fn recv(&mut self, _timeout_ms: u64) -> Result<Vec<u8>, String> {
            if self.replies.is_empty() {
                return Err("no reply".into());
            }
            Ok(self.replies.remove(0))
        }
    }

    #[test]
    fn dora_learns_the_lease() {
        let mut t = Script { replies: Vec::new() };
        let (ack, lease) = dora(&mut t, mac(), "host", 7).unwrap();
        assert_eq!(ack.msg_type(), Some(DHCPACK));
        assert_eq!(lease.ip.to_string(), "10.0.0.50");
        assert_eq!(lease.server.to_string(), "10.0.0.1");
        assert_eq!(lease.mask.unwrap().to_string(), "255.255.255.0");
        assert_eq!(lease.routers[0].to_string(), "10.0.0.1");
        assert_eq!(lease.dns[0].to_string(), "10.0.0.53");
        assert_eq!(lease.lease_secs, 1200);
    }

    /// Loses the first `drop` sends, as a DISCOVER sent before the
    /// interface could carry it.
    struct Lossy {
        inner: Script,
        drop: usize,
        sends: usize,
    }

    impl DhcpTransport for Lossy {
        fn send(&mut self, packet: &[u8]) -> Result<(), String> {
            self.sends += 1;
            if self.sends <= self.drop {
                return Ok(());
            }
            self.inner.send(packet)
        }

        fn recv(&mut self, timeout_ms: u64) -> Result<Vec<u8>, String> {
            self.inner.recv(timeout_ms).map_err(|_| DHCP_TIMEOUT.to_string())
        }
    }

    #[test]
    fn a_lost_discover_is_resent() {
        let mut t = Lossy { inner: Script { replies: Vec::new() }, drop: 1, sends: 0 };
        let (_, lease) = dora(&mut t, mac(), "host", 9).unwrap();
        assert_eq!(lease.ip.to_string(), "10.0.0.50");
        assert_eq!(t.sends, 3, "discover, discover again, request");
    }

    #[test]
    fn dora_gives_up_after_the_tries() {
        let mut t = Lossy { inner: Script { replies: Vec::new() }, drop: usize::MAX, sends: 0 };
        assert_eq!(dora(&mut t, mac(), "host", 9).unwrap_err(), DHCP_TIMEOUT);
        assert_eq!(t.sends, DHCP_TRIES);
    }

    #[test]
    fn the_headers_prefix_names_the_broadcast_server() {
        let h = udp_header("255.255.255.255".parse().unwrap(), DHCP_SERVER_PORT);
        let mut raddr = [0u8; 16];
        raddr[10..].copy_from_slice(&[0xff; 6]);
        assert_eq!(h[..16], raddr);
        assert_eq!(h[16..48], [0u8; 32], "laddr and ifcaddr left to the kernel");
        assert_eq!(u16::from_be_bytes([h[48], h[49]]), 67);
        let mut read = h.to_vec();
        read.extend_from_slice(b"offer");
        assert_eq!(strip_udp_header(&read), Some(&b"offer"[..]));
        assert_eq!(strip_udp_header(&h[..40]), None);
    }

    #[test]
    fn the_server_offers_then_acks() {
        let mut table = LeaseTable::new(
            "10.0.0.10".parse().unwrap(),
            "10.0.0.20".parse().unwrap(),
            "255.255.255.0".parse().unwrap(),
            600,
        );
        let discover = DhcpMessage::client(DHCPDISCOVER, 42, mac(), "client").encode();
        let offer = DhcpMessage::decode(&table.answer(&discover, 100, "10.0.0.1".parse().unwrap()).unwrap()).unwrap();
        assert_eq!(offer.msg_type(), Some(DHCPOFFER));
        assert_eq!(offer.yiaddr.to_string(), "10.0.0.10");
        let mut request = DhcpMessage::client(DHCPREQUEST, 42, mac(), "client");
        request.push_ip(OPT_REQUESTED_IP, offer.yiaddr);
        let ack = DhcpMessage::decode(
            &table.answer(&request.encode(), 100, "10.0.0.1".parse().unwrap()).unwrap(),
        )
        .unwrap();
        assert_eq!(ack.msg_type(), Some(DHCPACK));
        assert_eq!(ack.yiaddr, offer.yiaddr);
        assert_eq!(table.find_mac(mac()).unwrap().ip, offer.yiaddr);
    }

    #[test]
    fn exhaustion_and_release() {
        let mut table = LeaseTable::new(
            "10.0.0.10".parse().unwrap(),
            "10.0.0.11".parse().unwrap(),
            "255.255.255.0".parse().unwrap(),
            60,
        );
        let a = table.allocate(Mac([1, 0, 0, 0, 0, 1]), "a", None, 0).unwrap();
        let b = table.allocate(Mac([1, 0, 0, 0, 0, 2]), "b", None, 0).unwrap();
        assert_ne!(a, b);
        assert!(table.allocate(Mac([1, 0, 0, 0, 0, 3]), "c", None, 0).is_none());
        table.release(Mac([1, 0, 0, 0, 0, 1]));
        assert!(table.allocate(Mac([1, 0, 0, 0, 0, 3]), "c", None, 0).is_some());
        assert!(table.allocate(Mac([1, 0, 0, 0, 0, 3]), "c", None, 61).is_some());
    }
}
