//! PPTP: the GRE data header and the control-channel messages (RFC 2637).

use std::io::Write;

use crate::cli::Args;

pub const GRE_PPTP: u16 = 0x880b;
pub const MAGIC_COOKIE: u32 = 0x1a2b3c4d;

pub const CTRL_START_REQUEST: u16 = 1;
pub const CTRL_START_REPLY: u16 = 2;
pub const CTRL_STOP_REQUEST: u16 = 3;
pub const CTRL_STOP_REPLY: u16 = 4;
pub const CTRL_ECHO_REQUEST: u16 = 5;
pub const CTRL_ECHO_REPLY: u16 = 6;
pub const CTRL_OUTGOING_REQUEST: u16 = 7;
pub const CTRL_OUTGOING_REPLY: u16 = 8;
pub const CTRL_CALL_CLEAR: u16 = 9;
pub const CTRL_DISCONNECT: u16 = 10;
pub const CTRL_WAN_ERROR: u16 = 11;
pub const CTRL_SET_LINK: u16 = 15;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gre {
    pub call_id: u16,
    pub seq: Option<u32>,
    pub ack: Option<u32>,
    pub payload: Vec<u8>,
}

impl Gre {
    /// The PPTP data header and its PPP payload.
    pub fn encode(&self) -> Vec<u8> {
        let mut flags = 0x2001u16;
        if self.seq.is_some() {
            flags |= 0x1000;
        }
        if self.ack.is_some() {
            flags |= 0x0080;
        }
        let mut out = vec![0u8; 8];
        out[0..2].copy_from_slice(&flags.to_be_bytes());
        out[2..4].copy_from_slice(&GRE_PPTP.to_be_bytes());
        out[4..6].copy_from_slice(&(self.payload.len() as u16).to_be_bytes());
        out[6..8].copy_from_slice(&self.call_id.to_be_bytes());
        if let Some(s) = self.seq {
            out.extend_from_slice(&s.to_be_bytes());
        }
        if let Some(a) = self.ack {
            out.extend_from_slice(&a.to_be_bytes());
        }
        out.extend_from_slice(&self.payload);
        out
    }

    pub fn decode(b: &[u8]) -> Result<Gre, String> {
        if b.len() < 8 || b[2..4] != GRE_PPTP.to_be_bytes() {
            return Err("bad PPTP GRE header".into());
        }
        let flags = u16::from_be_bytes([b[0], b[1]]);
        let len = u16::from_be_bytes([b[4], b[5]]) as usize;
        let call_id = u16::from_be_bytes([b[6], b[7]]);
        let mut p = 8;
        let seq = if flags & 0x1000 != 0 {
            let s = u32::from_be_bytes(b.get(p..p + 4).ok_or("short GRE seq")?.try_into().unwrap());
            p += 4;
            Some(s)
        } else {
            None
        };
        let ack = if flags & 0x0080 != 0 {
            let a = u32::from_be_bytes(b.get(p..p + 4).ok_or("short GRE ack")?.try_into().unwrap());
            p += 4;
            Some(a)
        } else {
            None
        };
        let payload = b.get(p..p + len).ok_or("short GRE payload")?.to_vec();
        Ok(Gre { call_id, seq, ack, payload })
    }
}

/// A control message: length, type 1, magic cookie, control type,
/// reserved, data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PptpControl {
    pub kind: u16,
    pub data: Vec<u8>,
}

impl PptpControl {
    pub fn encode(&self) -> Vec<u8> {
        let len = 12 + self.data.len();
        let mut out = Vec::with_capacity(len);
        out.extend_from_slice(&(len as u16).to_be_bytes());
        out.extend_from_slice(&1u16.to_be_bytes());
        out.extend_from_slice(&MAGIC_COOKIE.to_be_bytes());
        out.extend_from_slice(&self.kind.to_be_bytes());
        out.extend_from_slice(&0u16.to_be_bytes());
        out.extend_from_slice(&self.data);
        out
    }

    pub fn decode(b: &[u8]) -> Result<PptpControl, String> {
        if b.len() < 12 || u16::from_be_bytes([b[2], b[3]]) != 1 {
            return Err("bad PPTP control header".into());
        }
        if u32::from_be_bytes(b[4..8].try_into().map_err(|_| "short PPTP cookie")?) != MAGIC_COOKIE {
            return Err("bad PPTP magic cookie".into());
        }
        let len = u16::from_be_bytes([b[0], b[1]]) as usize;
        if len < 12 || b.len() < len {
            return Err("short PPTP control message".into());
        }
        Ok(PptpControl {
            kind: u16::from_be_bytes([b[8], b[9]]),
            data: b[12..len].to_vec(),
        })
    }

    /// Start-Control-Connection-Request: version 1, framing and bearer
    /// capabilities, and the caller's host name.
    pub fn start_request(host: &str) -> PptpControl {
        let mut data = Vec::new();
        data.extend_from_slice(&1u16.to_be_bytes());
        data.extend_from_slice(&0u16.to_be_bytes());
        data.extend_from_slice(&0x0003u32.to_be_bytes());
        data.extend_from_slice(&0x0003u32.to_be_bytes());
        data.extend_from_slice(&0u16.to_be_bytes());
        data.extend_from_slice(&0u16.to_be_bytes());
        data.extend_from_slice(host.as_bytes());
        PptpControl { kind: CTRL_START_REQUEST, data }
    }

    pub fn start_reply() -> PptpControl {
        let mut data = Vec::new();
        data.extend_from_slice(&1u16.to_be_bytes());
        data.extend_from_slice(&0u16.to_be_bytes());
        data.extend_from_slice(&0x0003u32.to_be_bytes());
        data.extend_from_slice(&0x0003u32.to_be_bytes());
        data.extend_from_slice(&0x0001u16.to_be_bytes());
        data.extend_from_slice(&0u16.to_be_bytes());
        PptpControl { kind: CTRL_START_REPLY, data }
    }

    pub fn echo_request() -> PptpControl {
        PptpControl { kind: CTRL_ECHO_REQUEST, data: Vec::new() }
    }
}

/// `pptp [-s server] [-u user]`: print the control messages a client
/// sends, framed in the control channel.
pub fn cmd_pptp(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "su") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "pptp: {e}");
            return 2;
        }
    };
    let host = a.value('u').unwrap_or("r9");
    let msg = PptpControl::start_request(host).encode();
    let _ = writeln!(stdout, "pptp: start request {} bytes", msg.len());
    let _ = writeln!(stdout, "pptp: {}", msg.iter().map(|b| format!("{b:02x}")).collect::<String>());
    if let Some(s) = a.value('s') {
        let _ = writeln!(stdout, "pptp: server {s} tcp/1723");
    }
    0
}

/// `pptpd`: the server's control-channel plan.
pub fn cmd_pptpd(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    let a = match Args::parse(args, "a") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "pptpd: {e}");
            return 2;
        }
    };
    let addr = a.value('a').unwrap_or("0.0.0.0:1723");
    let _ = writeln!(stdout, "pptpd: listen tcp {addr}");
    let _ = writeln!(stdout, "pptpd: GRE protocol 0x{GRE_PPTP:04x}");
    let _ = writeln!(stdout, "pptpd: start reply {} bytes", PptpControl::start_reply().encode().len());
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gre_round_trips() {
        let gre = Gre { call_id: 12, seq: Some(3), ack: Some(2), payload: vec![0xff, 3, 0xc0, 0x21] };
        let wire = gre.encode();
        assert_eq!(Gre::decode(&wire).unwrap(), gre);
        let simple = Gre { call_id: 1, seq: None, ack: None, payload: b"x".to_vec() };
        assert_eq!(Gre::decode(&simple.encode()).unwrap(), simple);
    }

    #[test]
    fn control_messages_round_trip() {
        let m = PptpControl::start_request("glenda");
        let wire = m.encode();
        assert_eq!(u16::from_be_bytes([wire[0], wire[1]]) as usize, wire.len());
        let back = PptpControl::decode(&wire).unwrap();
        assert_eq!(back.kind, CTRL_START_REQUEST);
        assert!(back.data.ends_with(b"glenda"));
        assert_eq!(PptpControl::decode(&PptpControl::echo_request().encode()).unwrap().kind, CTRL_ECHO_REQUEST);
    }
}
