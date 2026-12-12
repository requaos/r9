//! `iscsisrv` — the iSCSI PDU header, login negotiation and a small
//! target loop.

use std::io::{Read, Write};
use std::net::TcpListener;

use crate::cli::Args;

pub const BHS_LEN: usize = 48;

pub const OP_NOP_OUT: u8 = 0x00;
pub const OP_SCSI_CMD: u8 = 0x01;
pub const OP_TASK_MGMT: u8 = 0x02;
pub const OP_LOGIN_REQ: u8 = 0x03;
pub const OP_TEXT_REQ: u8 = 0x04;
pub const OP_DATA_OUT: u8 = 0x05;
pub const OP_LOGOUT_REQ: u8 = 0x06;
pub const OP_NOP_IN: u8 = 0x20;
pub const OP_SCSI_RSP: u8 = 0x21;
pub const OP_LOGIN_RSP: u8 = 0x23;
pub const OP_TEXT_RSP: u8 = 0x24;
pub const OP_DATA_IN: u8 = 0x25;
pub const OP_LOGOUT_RSP: u8 = 0x26;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pdu {
    pub opcode: u8,
    pub flags: u8,
    pub function: u8,
    pub lun: [u8; 8],
    pub itt: u32,
    pub ttt: u32,
    pub cmdsn: u32,
    pub statsn: u32,
    pub expstatsn: u32,
    pub maxcmdsn: u32,
    pub data: Vec<u8>,
}

impl Default for Pdu {
    fn default() -> Self {
        Pdu {
            opcode: 0,
            flags: 0,
            function: 0,
            lun: [0; 8],
            itt: 0,
            ttt: 0xffff_ffff,
            cmdsn: 0,
            statsn: 0,
            expstatsn: 0,
            maxcmdsn: 0,
            data: Vec::new(),
        }
    }
}

impl Pdu {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = vec![0u8; BHS_LEN];
        out[0] = self.opcode & 0x3f | (self.flags & 0xc0);
        out[1] = self.flags & 0x3f;
        out[2] = self.function;
        out[3] = 0;
        out[4] = 0;
        let len = self.data.len();
        out[5..8].copy_from_slice(&(len as u32).to_be_bytes()[1..]);
        out[8..16].copy_from_slice(&self.lun);
        out[16..20].copy_from_slice(&self.itt.to_be_bytes());
        out[20..24].copy_from_slice(&self.ttt.to_be_bytes());
        out[24..28].copy_from_slice(&self.cmdsn.to_be_bytes());
        out[28..32].copy_from_slice(&self.statsn.to_be_bytes());
        out[32..36].copy_from_slice(&self.expstatsn.to_be_bytes());
        out[36..40].copy_from_slice(&self.maxcmdsn.to_be_bytes());
        out.extend_from_slice(&self.data);
        // The data segment is padded to a four-byte boundary.
        while !out.len().is_multiple_of(4) {
            out.push(0);
        }
        out
    }

    pub fn decode(b: &[u8]) -> Result<Pdu, String> {
        if b.len() < BHS_LEN {
            return Err("short iSCSI PDU".into());
        }
        let dlen = u32::from_be_bytes([0, b[5], b[6], b[7]]) as usize;
        if b.len() < BHS_LEN + dlen {
            return Err("short iSCSI data segment".into());
        }
        Ok(Pdu {
            opcode: b[0] & 0x3f,
            flags: b[0] & 0xc0,
            function: b[1] & 0x3f,
            lun: b[8..16].try_into().unwrap(),
            itt: u32::from_be_bytes(b[16..20].try_into().unwrap()),
            ttt: u32::from_be_bytes(b[20..24].try_into().unwrap()),
            cmdsn: u32::from_be_bytes(b[24..28].try_into().unwrap()),
            statsn: u32::from_be_bytes(b[28..32].try_into().unwrap()),
            expstatsn: u32::from_be_bytes(b[32..36].try_into().unwrap()),
            maxcmdsn: u32::from_be_bytes(b[36..40].try_into().unwrap()),
            data: b[BHS_LEN..BHS_LEN + dlen].to_vec(),
        })
    }
}

/// `key=value` text keys, NUL separated.
pub fn text_keys(data: &[u8]) -> Vec<(String, String)> {
    data.split(|b| *b == 0)
        .filter(|f| !f.is_empty())
        .filter_map(|f| {
            let text = String::from_utf8_lossy(f);
            let (k, v) = text.split_once('=')?;
            Some((k.to_string(), v.to_string()))
        })
        .collect()
}

pub fn text_encode(pairs: &[(&str, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    for (k, v) in pairs {
        out.extend_from_slice(k.as_bytes());
        out.push(b'=');
        out.extend_from_slice(v.as_bytes());
        out.push(0);
    }
    out
}

pub fn login_response(request: &Pdu, target: &str) -> Pdu {
    Pdu {
        opcode: OP_LOGIN_RSP,
        flags: 0x80,
        function: request.function,
        itt: request.itt,
        ttt: 0,
        statsn: 1,
        expstatsn: request.cmdsn.wrapping_add(1),
        maxcmdsn: 16,
        data: text_encode(&[
            ("TargetPortalGroupTag", "1"),
            ("TargetName", target),
            ("AuthMethod", "None"),
            ("HeaderDigest", "None"),
            ("DataDigest", "None"),
            ("InitialR2T", "Yes"),
            ("MaxBurstLength", "262144"),
        ]),
        ..Pdu::default()
    }
}

pub fn nop_in(request: &Pdu) -> Pdu {
    Pdu {
        opcode: OP_NOP_IN,
        flags: 0x80,
        itt: request.itt,
        ttt: 0xffff_ffff,
        statsn: request.statsn.saturating_add(1),
        data: request.data.clone(),
        ..Pdu::default()
    }
}

/// `iscsisrv [-a addr] [-t name] [-1]`: answer login and NOP PDUs.
pub fn cmd_iscsisrv(args: &[String], stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "at") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "iscsisrv: {e}");
            return 2;
        }
    };
    let addr = a.value('a').unwrap_or("0.0.0.0:3260");
    let target = a.value('t').unwrap_or("iqn.2026-12.r9:disk0");
    let listener = match TcpListener::bind(addr) {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(stderr, "iscsisrv: bind {addr}: {e}");
            return 1;
        }
    };
    let one = a.has('1');
    for conn in listener.incoming() {
        let Ok(mut stream) = conn else { continue };
        let _ = serve(&mut stream, target);
        if one {
            return 0;
        }
    }
    0
}

fn serve(stream: &mut (impl Read + Write), target: &str) -> std::io::Result<()> {
    loop {
        let mut bhs = [0u8; BHS_LEN];
        if stream.read_exact(&mut bhs).is_err() {
            return Ok(());
        }
        let dlen = u32::from_be_bytes([0, bhs[5], bhs[6], bhs[7]]) as usize;
        let mut rest = vec![0u8; dlen.div_ceil(4) * 4];
        if dlen > 0 {
            stream.read_exact(&mut rest)?;
        }
        let mut whole = bhs.to_vec();
        whole.extend_from_slice(&rest[..dlen]);
        let Ok(pdu) = Pdu::decode(&whole) else { continue };
        match pdu.opcode {
            OP_LOGIN_REQ => {
                stream.write_all(&login_response(&pdu, target).encode())?;
            }
            OP_NOP_OUT => {
                stream.write_all(&nop_in(&pdu).encode())?;
            }
            OP_LOGOUT_REQ => {
                let rsp = Pdu {
                    opcode: OP_LOGOUT_RSP,
                    flags: 0x80,
                    itt: pdu.itt,
                    statsn: 1,
                    ..Pdu::default()
                };
                stream.write_all(&rsp.encode())?;
                return Ok(());
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pdus_round_trip() {
        let p = Pdu {
            opcode: OP_LOGIN_REQ,
            flags: 0x80,
            function: 0,
            itt: 7,
            cmdsn: 3,
            data: text_encode(&[("InitiatorName", "iqn.2026-12.r9:host")]),
            ..Pdu::default()
        };
        let wire = p.encode();
        assert_eq!(wire.len() % 4, 0);
        assert_eq!(Pdu::decode(&wire).unwrap(), p);
    }

    #[test]
    fn login_text_parses() {
        let data = text_encode(&[("AuthMethod", "None"), ("TargetName", "iqn.x")]);
        let pairs = text_keys(&data);
        assert_eq!(pairs[0], ("AuthMethod".into(), "None".into()));
        assert_eq!(pairs[1].0, "TargetName");
    }

    #[test]
    fn login_response_names_the_target() {
        let req = Pdu { opcode: OP_LOGIN_REQ, itt: 9, ..Pdu::default() };
        let rsp = login_response(&req, "iqn.2026-12.r9:disk0");
        assert_eq!(rsp.opcode, OP_LOGIN_RSP);
        assert_eq!(rsp.itt, 9);
        let keys = text_keys(&rsp.data);
        assert!(keys.iter().any(|(k, v)| k == "TargetName" && v == "iqn.2026-12.r9:disk0"));
    }
}
