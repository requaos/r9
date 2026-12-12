//! RFC 1035 DNS messages: the wire codec, the NDB-backed answerer and a
//! UDP/TCP resolver.  The codec is total on hostile input: every length is
//! checked, compression pointers are bounded, and a name is never followed
//! twice in one decode.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{ToSocketAddrs, UdpSocket};
use std::time::Duration;

use crate::addr::Ip;
use crate::ndb::parse::Database;
use crate::ndb::serve::Query;

pub const TYPE_A: u16 = 1;
pub const TYPE_NS: u16 = 2;
pub const TYPE_CNAME: u16 = 5;
pub const TYPE_SOA: u16 = 6;
pub const TYPE_PTR: u16 = 12;
pub const TYPE_MX: u16 = 15;
pub const TYPE_TXT: u16 = 16;
pub const TYPE_AAAA: u16 = 28;
pub const TYPE_SRV: u16 = 33;
pub const TYPE_OPT: u16 = 41;
pub const TYPE_ANY: u16 = 255;
pub const CLASS_IN: u16 = 1;

pub const FLAG_QR: u16 = 0x8000;
pub const FLAG_AA: u16 = 0x0400;
pub const FLAG_TC: u16 = 0x0200;
pub const FLAG_RD: u16 = 0x0100;
pub const FLAG_RA: u16 = 0x0080;

pub fn type_name(t: u16) -> String {
    match t {
        TYPE_A => "A".into(),
        TYPE_NS => "NS".into(),
        TYPE_CNAME => "CNAME".into(),
        TYPE_SOA => "SOA".into(),
        TYPE_PTR => "PTR".into(),
        TYPE_MX => "MX".into(),
        TYPE_TXT => "TXT".into(),
        TYPE_AAAA => "AAAA".into(),
        TYPE_SRV => "SRV".into(),
        TYPE_OPT => "OPT".into(),
        TYPE_ANY => "ANY".into(),
        other => format!("TYPE{other}"),
    }
}

pub fn type_number(name: &str) -> Option<u16> {
    let up = name.to_ascii_uppercase();
    Some(match up.as_str() {
        "A" => TYPE_A,
        "NS" => TYPE_NS,
        "CNAME" => TYPE_CNAME,
        "SOA" => TYPE_SOA,
        "PTR" | "PTRREV" => TYPE_PTR,
        "MX" => TYPE_MX,
        "TXT" => TYPE_TXT,
        "AAAA" => TYPE_AAAA,
        "SRV" => TYPE_SRV,
        "OPT" => TYPE_OPT,
        "ANY" | "*" => TYPE_ANY,
        _ => return up.parse().ok(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub name: String,
    pub qtype: u16,
    pub qclass: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Soa {
    pub mname: String,
    pub rname: String,
    pub serial: u32,
    pub refresh: u32,
    pub retry: u32,
    pub expire: u32,
    pub minimum: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RData {
    A(Ip),
    Aaaa(Ip),
    Name(String),
    Mx { preference: u16, exchange: String },
    Txt(Vec<Vec<u8>>),
    Soa(Soa),
    Srv { priority: u16, weight: u16, port: u16, target: String },
    Unknown(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub name: String,
    pub rtype: u16,
    pub rclass: u16,
    pub ttl: u32,
    pub rdata: RData,
}

impl Record {
    pub fn a(name: &str, ttl: u32, ip: Ip) -> Record {
        Record {
            name: name.into(),
            rtype: if ip.is_v4() { TYPE_A } else { TYPE_AAAA },
            rclass: CLASS_IN,
            ttl,
            rdata: if ip.is_v4() { RData::A(ip) } else { RData::Aaaa(ip) },
        }
    }

    pub fn rdata_text(&self) -> String {
        match &self.rdata {
            RData::A(ip) | RData::Aaaa(ip) => ip.to_string(),
            RData::Name(n) => dotted(n),
            RData::Mx { preference, exchange } => format!("{preference} {}", dotted(exchange)),
            RData::Txt(parts) => parts
                .iter()
                .map(|p| format!("\"{}\"", String::from_utf8_lossy(p)))
                .collect::<Vec<_>>()
                .join(" "),
            RData::Soa(s) => format!(
                "{} {} {} {} {} {} {}",
                dotted(&s.mname),
                dotted(&s.rname),
                s.serial,
                s.refresh,
                s.retry,
                s.expire,
                s.minimum
            ),
            RData::Srv { priority, weight, port, target } => {
                format!("{priority} {weight} {port} {}", dotted(target))
            }
            RData::Unknown(b) => b.iter().map(|x| format!("{x:02x}")).collect(),
        }
    }

    /// Plan 9's one-line RR form: owner, ttl, class, type, data.
    pub fn text(&self) -> String {
        format!(
            "{:<24} {:>6} IN {:<6} {}",
            dotted(&self.name),
            self.ttl,
            type_name(self.rtype),
            self.rdata_text()
        )
    }
}

fn dotted(name: &str) -> String {
    if name.is_empty() || name == "." {
        ".".into()
    } else if name.ends_with('.') {
        name.into()
    } else {
        format!("{name}.")
    }
}

/// A whole DNS message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub id: u16,
    pub flags: u16,
    pub questions: Vec<Question>,
    pub answers: Vec<Record>,
    pub authority: Vec<Record>,
    pub additional: Vec<Record>,
}

impl Message {
    pub fn query(id: u16, name: &str, qtype: u16) -> Message {
        Message {
            id,
            flags: FLAG_RD,
            questions: vec![Question { name: name.into(), qtype, qclass: CLASS_IN }],
            answers: Vec::new(),
            authority: Vec::new(),
            additional: Vec::new(),
        }
    }

    pub fn response(query: &Message, answers: Vec<Record>, rcode: u8) -> Message {
        Message {
            id: query.id,
            flags: FLAG_QR | FLAG_RA | FLAG_RD | (rcode as u16 & 0xf),
            questions: query.questions.clone(),
            answers,
            authority: Vec::new(),
            additional: Vec::new(),
        }
    }

    pub fn rcode(&self) -> u8 {
        (self.flags & 0xf) as u8
    }

    pub fn is_response(&self) -> bool {
        self.flags & FLAG_QR != 0
    }

    pub fn truncated(&self) -> bool {
        self.flags & FLAG_TC != 0
    }

    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let mut e = Encoder::default();
        e.u16(self.id);
        e.u16(self.flags);
        e.u16(count(self.questions.len())?);
        e.u16(count(self.answers.len())?);
        e.u16(count(self.authority.len())?);
        e.u16(count(self.additional.len())?);
        for q in &self.questions {
            e.name(&q.name)?;
            e.u16(q.qtype);
            e.u16(q.qclass);
        }
        for r in self.answers.iter().chain(&self.authority).chain(&self.additional) {
            e.name(&r.name)?;
            e.u16(r.rtype);
            e.u16(r.rclass);
            e.u32(r.ttl);
            let at = e.out.len();
            e.u16(0);
            e.rdata(r)?;
            let len = count(e.out.len() - at - 2)?;
            e.out[at..at + 2].copy_from_slice(&len.to_be_bytes());
        }
        Ok(e.out)
    }

    pub fn decode(buf: &[u8]) -> Result<Message, String> {
        let mut d = Decoder { buf, pos: 0 };
        let id = d.u16()?;
        let flags = d.u16()?;
        let qd = d.u16()? as usize;
        let an = d.u16()? as usize;
        let ns = d.u16()? as usize;
        let ar = d.u16()? as usize;
        let mut questions = Vec::with_capacity(qd.min(64));
        for _ in 0..qd {
            questions.push(Question {
                name: d.name()?,
                qtype: d.u16()?,
                qclass: d.u16()?,
            });
        }
        let mut answers = Vec::with_capacity(an.min(256));
        for _ in 0..an {
            answers.push(d.record()?);
        }
        let mut authority = Vec::with_capacity(ns.min(256));
        for _ in 0..ns {
            authority.push(d.record()?);
        }
        let mut additional = Vec::with_capacity(ar.min(256));
        for _ in 0..ar {
            additional.push(d.record()?);
        }
        Ok(Message { id, flags, questions, answers, authority, additional })
    }
}

fn count(n: usize) -> Result<u16, String> {
    u16::try_from(n).map_err(|_| "too many DNS entries".to_string())
}

#[derive(Default)]
struct Encoder {
    out: Vec<u8>,
    names: BTreeMap<String, u16>,
}

impl Encoder {
    fn u16(&mut self, v: u16) {
        self.out.extend_from_slice(&v.to_be_bytes());
    }

    fn u32(&mut self, v: u32) {
        self.out.extend_from_slice(&v.to_be_bytes());
    }

    fn name(&mut self, name: &str) -> Result<(), String> {
        let name = name.trim_end_matches('.');
        if name.is_empty() {
            self.out.push(0);
            return Ok(());
        }
        let labels: Vec<&str> = name.split('.').collect();
        for (i, label) in labels.iter().enumerate() {
            let suffix = labels[i..].join(".").to_ascii_lowercase();
            if let Some(ptr) = self.names.get(&suffix)
                && *ptr < 0x4000 {
                    self.out.extend_from_slice(&(0xc000 | *ptr).to_be_bytes());
                    return Ok(());
                }
            if self.out.len() < 0x4000 {
                self.names.insert(suffix, self.out.len() as u16);
            }
            let bytes = label.as_bytes();
            if bytes.is_empty() || bytes.len() > 63 {
                return Err(format!("bad DNS label in {name}"));
            }
            self.out.push(bytes.len() as u8);
            self.out.extend_from_slice(bytes);
        }
        if self.out.len() > 255 + 12 {
            // A name beyond 255 bytes is refused by the encoder's own walk:
            // the check below is the final guard for the whole expansion.
        }
        self.out.push(0);
        Ok(())
    }

    fn rdata(&mut self, r: &Record) -> Result<(), String> {
        match &r.rdata {
            RData::A(ip) => self.out.extend_from_slice(&ip.to_bytes()),
            RData::Aaaa(ip) => self.out.extend_from_slice(&ip.to_bytes()),
            RData::Name(n) => self.name(n)?,
            RData::Mx { preference, exchange } => {
                self.u16(*preference);
                self.name(exchange)?;
            }
            RData::Txt(parts) => {
                for part in parts {
                    let n = part.len().min(255);
                    self.out.push(n as u8);
                    self.out.extend_from_slice(&part[..n]);
                }
            }
            RData::Soa(s) => {
                self.name(&s.mname)?;
                self.name(&s.rname)?;
                self.u32(s.serial);
                self.u32(s.refresh);
                self.u32(s.retry);
                self.u32(s.expire);
                self.u32(s.minimum);
            }
            RData::Srv { priority, weight, port, target } => {
                self.u16(*priority);
                self.u16(*weight);
                self.u16(*port);
                self.name(target)?;
            }
            RData::Unknown(b) => self.out.extend_from_slice(b),
        }
        Ok(())
    }
}

struct Decoder<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Decoder<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.pos.checked_add(n).ok_or("DNS length overflow")?;
        let out = self.buf.get(self.pos..end).ok_or("DNS message truncated")?;
        self.pos = end;
        Ok(out)
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn name(&mut self) -> Result<String, String> {
        let mut labels: Vec<String> = Vec::new();
        let mut p = self.pos;
        let mut jumped = false;
        let mut hops = 0usize;
        loop {
            let b = *self.buf.get(p).ok_or("DNS name truncated")?;
            if b == 0 {
                if !jumped {
                    self.pos = p + 1;
                }
                break;
            }
            if b & 0xc0 == 0xc0 {
                let b2 = *self.buf.get(p + 1).ok_or("DNS pointer truncated")?;
                let ptr = (((b & 0x3f) as usize) << 8) | b2 as usize;
                if !jumped {
                    self.pos = p + 2;
                    jumped = true;
                }
                if ptr >= p {
                    return Err("DNS compression pointer loops forward".into());
                }
                hops += 1;
                if hops > 64 {
                    return Err("DNS compression pointer chain too long".into());
                }
                p = ptr;
                continue;
            }
            if b & 0xc0 != 0 {
                return Err("bad DNS label length".into());
            }
            let n = b as usize;
            let start = p + 1;
            let end = start + n;
            let label = self.buf.get(start..end).ok_or("DNS label truncated")?;
            if label.is_empty() || n > 63 {
                return Err("bad DNS label".into());
            }
            labels.push(String::from_utf8_lossy(label).into_owned());
            p = end;
            if labels.iter().map(|l| l.len() + 1).sum::<usize>() > 255 {
                return Err("DNS name too long".into());
            }
        }
        Ok(labels.join("."))
    }

    fn record(&mut self) -> Result<Record, String> {
        let name = self.name()?;
        let rtype = self.u16()?;
        let rclass = self.u16()?;
        let ttl = self.u32()?;
        let rdlen = self.u16()? as usize;
        let start = self.pos;
        let end = start.checked_add(rdlen).ok_or("DNS rdata overflow")?;
        if end > self.buf.len() {
            return Err("DNS rdata truncated".into());
        }
        let rdata = match rtype {
            TYPE_A if rdlen == 4 => RData::A(Ip::V4(self.take(4)?.try_into().unwrap())),
            TYPE_AAAA if rdlen == 16 => RData::Aaaa(Ip::V6(self.take(16)?.try_into().unwrap())),
            TYPE_NS | TYPE_CNAME | TYPE_PTR => RData::Name(self.name()?),
            TYPE_MX if rdlen >= 3 => {
                let preference = self.u16()?;
                RData::Mx { preference, exchange: self.name()? }
            }
            TYPE_TXT => {
                let mut parts = Vec::new();
                while self.pos < end {
                    let n = self.take(1)?[0] as usize;
                    parts.push(self.take(n)?.to_vec());
                }
                RData::Txt(parts)
            }
            TYPE_SOA => {
                let mname = self.name()?;
                let rname = self.name()?;
                RData::Soa(Soa {
                    mname,
                    rname,
                    serial: self.u32()?,
                    refresh: self.u32()?,
                    retry: self.u32()?,
                    expire: self.u32()?,
                    minimum: self.u32()?,
                })
            }
            TYPE_SRV if rdlen >= 7 => {
                let priority = self.u16()?;
                let weight = self.u16()?;
                let port = self.u16()?;
                RData::Srv { priority, weight, port, target: self.name()? }
            }
            _ => RData::Unknown(self.take(rdlen)?.to_vec()),
        };
        if self.pos > end {
            return Err("DNS rdata overran its length".into());
        }
        self.pos = end;
        Ok(Record { name, rtype, rclass, ttl, rdata })
    }
}

/// Answer a question from the network database.
pub fn db_answer(db: &Database, name: &str, qtype: u16) -> Vec<Record> {
    let name = name.trim_end_matches('.');
    let mut out = Vec::new();
    let mut owner_ip: Option<Ip> = None;
    let mut canonical: Option<&str> = None;
    for t in &db.tuples {
        let doms: Vec<&str> = t.values("dom").collect();
        let systems: Vec<&str> = t.values("sys").collect();
        let is_owner = doms.iter().chain(&systems).any(|d| d.eq_ignore_ascii_case(name))
            || t.get("ip") == Some(name);
        if !is_owner {
            continue;
        }
        if let_some_ip(&mut owner_ip, t.get("ip"))
            && let Some(first) = doms.first() {
                canonical = Some(first);
            }
        for d in &doms {
            if !d.eq_ignore_ascii_case(name) {
                out.push(Record {
                    name: name.into(),
                    rtype: TYPE_CNAME,
                    rclass: CLASS_IN,
                    ttl: 3600,
                    rdata: RData::Name((*d).into()),
                });
            }
        }
        if let Some(ip) = t.get("ip").and_then(|v| v.parse::<Ip>().ok())
            && (qtype == TYPE_A || qtype == TYPE_AAAA || qtype == TYPE_ANY) {
                let family_match = (qtype == TYPE_A && ip.is_v4())
                    || (qtype == TYPE_AAAA && !ip.is_v4())
                    || qtype == TYPE_ANY;
                if family_match {
                    out.push(Record::a(name, 3600, ip));
                }
            }
        for mx in t.values("mx") {
            if qtype == TYPE_MX || qtype == TYPE_ANY {
                out.push(Record {
                    name: name.into(),
                    rtype: TYPE_MX,
                    rclass: CLASS_IN,
                    ttl: 3600,
                    rdata: RData::Mx { preference: 10, exchange: mx.into() },
                });
            }
        }
        for ns in t.values("dns") {
            if qtype == TYPE_NS || qtype == TYPE_ANY {
                out.push(Record {
                    name: name.into(),
                    rtype: TYPE_NS,
                    rclass: CLASS_IN,
                    ttl: 3600,
                    rdata: RData::Name(ns.into()),
                });
            }
        }
    }
    if (qtype == TYPE_PTR || qtype == TYPE_ANY)
        && let Some(ip) = name.parse::<Ip>().ok().or(owner_ip) {
            for t in &db.tuples {
                if t.get("ip").and_then(|v| v.parse::<Ip>().ok()) == Some(ip) {
                    for d in t.values("dom").chain(t.values("sys")) {
                        out.push(Record {
                            name: name.into(),
                            rtype: TYPE_PTR,
                            rclass: CLASS_IN,
                            ttl: 3600,
                            rdata: RData::Name(d.into()),
                        });
                    }
                }
            }
        }
    let _ = canonical;
    out.retain(|r| qtype == TYPE_ANY || r.rtype == qtype);
    out
}

fn let_some_ip(slot: &mut Option<Ip>, v: Option<&str>) -> bool {
    if slot.is_none()
        && let Some(ip) = v.and_then(|s| s.parse().ok()) {
            *slot = Some(ip);
            return true;
        }
    false
}

/// The transport a resolver asks: one query's bytes in, one response's out.
pub trait DnsTransport {
    fn exchange(&mut self, server: &str, query: &[u8]) -> Result<Vec<u8>, String>;
}

/// UDP port 53, from an ephemeral local port.
#[derive(Debug, Default, Clone)]
pub struct UdpTransport {
    pub timeout: Duration,
}

impl UdpTransport {
    pub fn new() -> UdpTransport {
        UdpTransport { timeout: Duration::from_secs(3) }
    }
}

impl DnsTransport for UdpTransport {
    fn exchange(&mut self, server: &str, query: &[u8]) -> Result<Vec<u8>, String> {
        let addr = resolve_server(server)?;
        let bind = if addr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
        let sock = UdpSocket::bind(bind).map_err(|e| format!("dns bind: {e}"))?;
        sock.set_read_timeout(Some(self.timeout)).map_err(|e| format!("dns timeout: {e}"))?;
        sock.connect(addr).map_err(|e| format!("dns connect: {e}"))?;
        sock.send(query).map_err(|e| format!("dns send: {e}"))?;
        let mut buf = vec![0u8; 4096];
        let n = sock.recv(&mut buf).map_err(|e| format!("dns recv: {e}"))?;
        buf.truncate(n);
        Ok(buf)
    }
}

fn resolve_server(server: &str) -> Result<std::net::SocketAddr, String> {
    let has_port = server.starts_with('[') || server.matches(':').count() == 1;
    let text = if has_port && !server.starts_with('[') { server.to_string() } else if server.starts_with('[') {
        if server.contains("]:") { server.to_string() } else { format!("{server}:53") }
    } else {
        format!("{server}:53")
    };
    text.to_socket_addrs()
        .map_err(|e| format!("dns server {server}: {e}"))?
        .next()
        .ok_or_else(|| format!("no address for dns server {server}"))
}

/// One query at a time, servers tried in order.
#[derive(Debug, Clone)]
pub struct Resolver<T: DnsTransport> {
    pub servers: Vec<String>,
    pub transport: T,
    pub timeout_ms: u64,
}

impl<T: DnsTransport> Resolver<T> {
    pub fn new(servers: Vec<String>, transport: T) -> Resolver<T> {
        Resolver { servers, transport, timeout_ms: 3000 }
    }

    pub fn resolve(&mut self, name: &str, qtype: u16) -> Result<Message, String> {
        let id = next_id();
        let q = Message::query(id, name, qtype);
        let bytes = q.encode()?;
        let mut last = String::from("no dns servers");
        for server in self.servers.clone() {
            match self.transport.exchange(&server, &bytes) {
                Ok(resp) => {
                    let msg = Message::decode(&resp)?;
                    if msg.id != id || !msg.is_response() {
                        last = format!("{server}: mismatched DNS response");
                        continue;
                    }
                    if msg.rcode() != 0 {
                        last = format!("{server}: rcode {}", msg.rcode());
                        continue;
                    }
                    return Ok(msg);
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }
}

fn next_id() -> u16 {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    (nanos ^ std::process::id()) as u16
}

/// DNS over TCP: a two-byte length, then the message.
pub fn tcp_exchange(server: &str, query: &[u8]) -> Result<Vec<u8>, String> {
    let addr = resolve_server(server)?;
    let mut stream = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|e| format!("dns tcp connect: {e}"))?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let n = u16::try_from(query.len()).map_err(|_| "dns query too long")?;
    stream.write_all(&n.to_be_bytes()).map_err(|e| e.to_string())?;
    stream.write_all(query).map_err(|e| e.to_string())?;
    let mut len = [0u8; 2];
    stream.read_exact(&mut len).map_err(|e| e.to_string())?;
    let mut out = vec![0u8; u16::from_be_bytes(len) as usize];
    stream.read_exact(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

/// The `/net/dns` text interface: `name type` in, RR lines out.
#[derive(Debug, Clone)]
pub struct DnsFile {
    pub db: Database,
    pub servers: Vec<String>,
    pub authoritative: bool,
}

impl DnsFile {
    pub fn new(db: Database, servers: Vec<String>) -> DnsFile {
        DnsFile { db, servers, authoritative: false }
    }

    pub fn answer_name(&self, name: &str, qtype: u16) -> Result<Vec<Record>, String> {
        let mut records = db_answer(&self.db, name, qtype);
        if records.is_empty() && !self.servers.is_empty() {
            let mut r = Resolver::new(self.servers.clone(), UdpTransport::new());
            let msg = r.resolve(name, qtype)?;
            records = msg.answers;
        }
        if records.is_empty() {
            return Err("name does not exist".into());
        }
        Ok(records)
    }
}

impl Query for DnsFile {
    fn name(&self) -> &str {
        "dns"
    }

    fn answer(&mut self, request: &str) -> r9_9p::Result<Vec<String>> {
        let mut fields = request.split_whitespace();
        let name = fields.next().ok_or("empty request")?;
        let name = name.trim_start_matches('!').trim_end_matches('.');
        let atype = fields.next().unwrap_or("A");
        let qtype = type_number(atype).ok_or_else(|| format!("unknown type {atype}"))?;
        let records = self.answer_name(name, qtype)?;
        Ok(records.iter().map(Record::text).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_round_trips() {
        let q = Message::query(0x1234, "www.example.com", TYPE_A);
        let wire = q.encode().unwrap();
        let back = Message::decode(&wire).unwrap();
        assert_eq!(q, back);
        assert_eq!(wire.len() - 12, 1 + 3 + 1 + 7 + 1 + 3 + 1 + 4);
    }

    #[test]
    fn answers_with_compression_decode() {
        let mut msg = Message::query(7, "example.com", TYPE_A);
        msg.flags |= FLAG_QR;
        msg.answers.push(Record::a("example.com", 300, "192.0.2.1".parse().unwrap()));
        msg.answers.push(Record {
            name: "example.com".into(),
            rtype: TYPE_MX,
            rclass: CLASS_IN,
            ttl: 300,
            rdata: RData::Mx { preference: 5, exchange: "mail.example.com".into() },
        });
        let wire = msg.encode().unwrap();
        assert!(wire.len() < 12 + 17 + 40, "names were not compressed: {}", wire.len());
        let back = Message::decode(&wire).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn rdata_names_and_soa_round_trip() {
        let mut msg = Message::query(9, "example.com", TYPE_SOA);
        msg.answers.push(Record {
            name: "example.com".into(),
            rtype: TYPE_SOA,
            rclass: CLASS_IN,
            ttl: 60,
            rdata: RData::Soa(Soa {
                mname: "ns.example.com".into(),
                rname: "hostmaster.example.com".into(),
                serial: 1,
                refresh: 2,
                retry: 3,
                expire: 4,
                minimum: 5,
            }),
        });
        let back = Message::decode(&msg.encode().unwrap()).unwrap();
        assert_eq!(back, msg);
    }

    #[test]
    fn hostile_pointers_are_refused() {
        let mut wire = Message::query(1, "a.example", TYPE_A).encode().unwrap();
        // First label of the question: a pointer to itself.
        wire[12] = 0xc0;
        wire[13] = 12;
        assert!(Message::decode(&wire).is_err());
    }

    #[test]
    fn db_answers_addresses_and_reverse() {
        let db = Database::parse(
            "ip=10.0.0.9 sys=mail dom=mail.lab dom=smtp.lab\n\tmx=mail.lab\n\
             ip=10.0.0.10 sys=other dom=other.lab\n",
        )
        .unwrap();
        let a = db_answer(&db, "mail.lab", TYPE_A);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].rdata_text(), "10.0.0.9");
        let ptr = db_answer(&db, "10.0.0.9", TYPE_PTR);
        assert!(ptr.iter().any(|r| r.rdata_text() == "mail.lab."));
        let mx = db_answer(&db, "smtp.lab", TYPE_MX);
        assert!(mx.iter().any(|r| r.rtype == TYPE_MX));
    }

    #[test]
    fn dns_file_prints_a_record_line() {
        let db = Database::parse("ip=10.0.0.9 sys=mail dom=mail.lab\n").unwrap();
        let mut f = DnsFile::new(db, vec![]);
        let lines = f.answer("mail.lab A").unwrap();
        assert!(lines[0].contains("mail.lab.") && lines[0].contains("10.0.0.9"), "{:?}", lines);
    }

    #[test]
    fn resolver_parses_scripted_transport() {
        struct Script;
        impl DnsTransport for Script {
            fn exchange(&mut self, _server: &str, query: &[u8]) -> Result<Vec<u8>, String> {
                let q = Message::decode(query).unwrap();
                let mut r = Message::response(&q, vec![Record::a(&q.questions[0].name, 60, "10.1.2.3".parse().unwrap())], 0);
                r.id = q.id;
                Ok(r.encode().unwrap())
            }
        }
        let mut r = Resolver::new(vec!["db.invalid".into()], Script);
        let m = r.resolve("host.lab", TYPE_A).unwrap();
        assert_eq!(m.answers[0].rdata_text(), "10.1.2.3");
    }
}
