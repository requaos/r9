//! PPPoE discovery and session packets (RFC 2516).

use std::io::Write;

use crate::addr::Mac;
use crate::cli::Args;

pub const CODE_PADI: u8 = 0x09;
pub const CODE_PADO: u8 = 0x07;
pub const CODE_PADR: u8 = 0x19;
pub const CODE_PADS: u8 = 0x65;
pub const CODE_PADT: u8 = 0xa7;
pub const CODE_SESSION: u8 = 0x00;

pub const TAG_END: u16 = 0x0000;
pub const TAG_SERVICE_NAME: u16 = 0x0101;
pub const TAG_AC_NAME: u16 = 0x0102;
pub const TAG_HOST_UNIQ: u16 = 0x0103;
pub const TAG_AC_COOKIE: u16 = 0x0104;
pub const TAG_VENDOR: u16 = 0x0105;
pub const TAG_RELAY_SESSION: u16 = 0x0110;
pub const TAG_SERVICE_ERROR: u16 = 0x0201;
pub const TAG_AC_SYSTEM_ERROR: u16 = 0x0202;
pub const TAG_GENERIC_ERROR: u16 = 0x0203;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub kind: u16,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pppoe {
    pub code: u8,
    pub session: u16,
    pub tags: Vec<Tag>,
    pub payload: Vec<u8>,
}

impl Pppoe {
    pub fn discovery(code: u8, tags: Vec<Tag>) -> Pppoe {
        Pppoe { code, session: 0, tags, payload: Vec::new() }
    }

    pub fn session(id: u16, frame: Vec<u8>) -> Pppoe {
        Pppoe { code: CODE_SESSION, session: id, tags: Vec::new(), payload: frame }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut body = Vec::new();
        for t in &self.tags {
            body.extend_from_slice(&t.kind.to_be_bytes());
            body.extend_from_slice(&(t.value.len() as u16).to_be_bytes());
            body.extend_from_slice(&t.value);
        }
        body.extend_from_slice(&self.payload);
        let mut out = vec![0x11, self.code];
        out.extend_from_slice(&self.session.to_be_bytes());
        out.extend_from_slice(&(body.len() as u16).to_be_bytes());
        out.extend_from_slice(&body);
        out
    }

    pub fn decode(b: &[u8]) -> Result<Pppoe, String> {
        if b.len() < 6 || b[0] != 0x11 {
            return Err("bad PPPoE header".into());
        }
        let code = b[1];
        let session = u16::from_be_bytes([b[2], b[3]]);
        let len = u16::from_be_bytes([b[4], b[5]]) as usize;
        if b.len() < 6 + len {
            return Err("PPPoE payload truncated".into());
        }
        let mut tags = Vec::new();
        let body = &b[6..6 + len];
        let mut p = 0;
        if code == CODE_SESSION {
            return Ok(Pppoe { code, session, tags: Vec::new(), payload: body.to_vec() });
        }
        while p + 4 <= body.len() {
            let kind = u16::from_be_bytes([body[p], body[p + 1]]);
            let n = u16::from_be_bytes([body[p + 2], body[p + 3]]) as usize;
            if p + 4 + n > body.len() {
                return Err("PPPoE tag truncated".into());
            }
            if kind == TAG_END {
                p = body.len();
                break;
            }
            tags.push(Tag { kind, value: body[p + 4..p + 4 + n].to_vec() });
            p += 4 + n;
        }
        let payload = if code == CODE_SESSION { body[p..].to_vec() } else { Vec::new() };
        Ok(Pppoe { code, session, tags, payload })
    }

    pub fn tag(&self, kind: u16) -> Option<&[u8]> {
        self.tags.iter().find(|t| t.kind == kind).map(|t| t.value.as_slice())
    }
}

pub fn padi_frame(mac: Mac, service: &str, host_uniq: &[u8]) -> Vec<u8> {
    let tags = vec![
        Tag { kind: TAG_SERVICE_NAME, value: service.as_bytes().to_vec() },
        Tag { kind: TAG_HOST_UNIQ, value: host_uniq.to_vec() },
    ];
    ethernet(&[0xff; 6], &mac.0, 0x8863, &Pppoe::discovery(CODE_PADI, tags).encode())
}

fn ethernet(dst: &[u8; 6], src: &[u8; 6], ethertype: u16, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(14 + payload.len());
    out.extend_from_slice(dst);
    out.extend_from_slice(src);
    out.extend_from_slice(&ethertype.to_be_bytes());
    out.extend_from_slice(payload);
    out
}

/// `pppoe [-s service] [-H host-uniq] [-m mac] [-p file]`: print the PADI
/// a client sends, or decode a captured discovery frame.
pub fn cmd_pppoe(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "sHmp") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "pppoe: {e}");
            return 2;
        }
    };
    if let Some(path) = a.value('p') {
        let Ok(bytes) = std::fs::read(path) else {
            let _ = writeln!(stderr, "pppoe: cannot read {path}");
            return 1;
        };
        let body = if bytes.len() >= 14 { &bytes[14..] } else { &bytes[..] };
        return match Pppoe::decode(body) {
            Ok(p) => {
                let _ = writeln!(stdout, "pppoe code 0x{:02x} session {} tags {}", p.code, p.session, p.tags.len());
                for t in &p.tags {
                    let _ = writeln!(stdout, "  tag 0x{:04x} {} bytes", t.kind, t.value.len());
                }
                0
            }
            Err(e) => {
                let _ = writeln!(stderr, "pppoe: {e}");
                1
            }
        };
    }
    let service = a.value('s').unwrap_or("");
    let host = a.value('H').unwrap_or("r9");
    let mac = a.value('m').and_then(|m| Mac::parse(m).ok()).unwrap_or(Mac([2, 0, 0, 0, 0, 1]));
    let frame = padi_frame(mac, service, host.as_bytes());
    let _ = writeln!(stdout, "pppoe: PADI {} bytes", frame.len());
    let _ = writeln!(stdout, "{}", hex(&frame));
    0
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_packets_round_trip() {
        let p = Pppoe::discovery(
            CODE_PADI,
            vec![
                Tag { kind: TAG_SERVICE_NAME, value: b"internet".to_vec() },
                Tag { kind: TAG_HOST_UNIQ, value: b"host".to_vec() },
            ],
        );
        let wire = p.encode();
        assert_eq!(wire[0], 0x11);
        assert_eq!(wire[1], CODE_PADI);
        let back = Pppoe::decode(&wire).unwrap();
        assert_eq!(back, p);
        assert_eq!(back.tag(TAG_SERVICE_NAME), Some(b"internet".as_slice()));
    }

    #[test]
    fn session_payload_is_after_the_tags() {
        let p = Pppoe::session(7, vec![0xff, 0x03, 0xc0, 0x21]);
        let wire = p.encode();
        let back = Pppoe::decode(&wire).unwrap();
        assert_eq!(back.session, 7);
        assert_eq!(back.payload, vec![0xff, 0x03, 0xc0, 0x21]);
    }
}
