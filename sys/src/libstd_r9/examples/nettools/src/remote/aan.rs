//! `aan` — Always-Available Network: the reconnectable session's framing.
//!
//! A session has a 64-bit id and a sequence per data frame.  A peer acks
//! the highest frame it has delivered; a reconnect sends a hello naming
//! that ack and replays every frame after it, in order.  A frame already
//! delivered is dropped.

use std::collections::VecDeque;
use std::io::Write;

pub const MAGIC: [u8; 4] = *b"AAN1";
pub const MAX_FRAME: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Hello = 1,
    HelloAck = 2,
    Data = 3,
    Ack = 4,
    Replay = 5,
    Close = 6,
}

impl Kind {
    fn from_u8(v: u8) -> Option<Kind> {
        Some(match v {
            1 => Kind::Hello,
            2 => Kind::HelloAck,
            3 => Kind::Data,
            4 => Kind::Ack,
            5 => Kind::Replay,
            6 => Kind::Close,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub session: u64,
    pub seq: u64,
    pub payload: Vec<u8>,
}

impl Frame {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(25 + self.payload.len());
        out.extend_from_slice(&MAGIC);
        out.push(self.kind as u8);
        out.extend_from_slice(&self.session.to_be_bytes());
        out.extend_from_slice(&self.seq.to_be_bytes());
        out.extend_from_slice(&(self.payload.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.payload);
        out
    }

    pub fn decode(b: &[u8]) -> Result<Frame, String> {
        if b.len() < 25 || b[..4] != MAGIC {
            return Err("not an AAN frame".into());
        }
        let kind = Kind::from_u8(b[4]).ok_or("unknown AAN frame kind")?;
        let session = u64::from_be_bytes(b[5..13].try_into().unwrap());
        let seq = u64::from_be_bytes(b[13..21].try_into().unwrap());
        let len = u32::from_be_bytes(b[21..25].try_into().unwrap()) as usize;
        if len > MAX_FRAME {
            return Err("AAN frame too large".into());
        }
        let payload = b.get(25..25 + len).ok_or("AAN payload truncated")?.to_vec();
        Ok(Frame { kind, session, seq, payload })
    }
}

/// One endpoint of an AAN session.
#[derive(Debug, Clone)]
pub struct Session {
    pub id: u64,
    pub next_seq: u64,
    pub last_delivered: u64,
    pub started: bool,
    pub unacked: VecDeque<Frame>,
    pub closed: bool,
}

impl Session {
    pub fn new(id: u64) -> Session {
        Session { id, next_seq: 0, last_delivered: 0, started: false, unacked: VecDeque::new(), closed: false }
    }

    /// A data frame, queued until acked.
    pub fn data(&mut self, payload: impl Into<Vec<u8>>) -> Frame {
        let frame = Frame { kind: Kind::Data, session: self.id, seq: self.next_seq, payload: payload.into() };
        self.next_seq += 1;
        self.unacked.push_back(frame.clone());
        frame
    }

    /// The peer's ACK: every frame at or below `seq` may be dropped.
    pub fn acked(&mut self, seq: u64) {
        while self.unacked.front().is_some_and(|f| f.seq <= seq) {
            self.unacked.pop_front();
        }
    }

    /// The hello and replays to send on a new connection.
    pub fn reconnect(&self) -> Vec<Frame> {
        let mut out = vec![Frame {
            kind: Kind::Hello,
            session: self.id,
            seq: self.last_delivered,
            payload: Vec::new(),
        }];
        for f in &self.unacked {
            out.push(Frame { kind: Kind::Replay, ..f.clone() });
        }
        out
    }

    /// Take one inbound frame: data at a new sequence is delivered; a
    /// duplicate is dropped; a hello answers with the local ack.
    pub fn receive(&mut self, frame: &Frame) -> Option<Frame> {
        if frame.session != self.id {
            return None;
        }
        match frame.kind {
            Kind::Data | Kind::Replay if !self.started || frame.seq > self.last_delivered => {
                self.started = true;
                self.last_delivered = frame.seq;
                Some(Frame {
                    kind: Kind::Ack,
                    session: self.id,
                    seq: self.last_delivered,
                    payload: Vec::new(),
                })
            }
            Kind::Hello => Some(Frame {
                kind: Kind::HelloAck,
                session: self.id,
                seq: self.last_delivered,
                payload: Vec::new(),
            }),
            Kind::HelloAck => {
                self.acked(frame.seq);
                None
            }
            Kind::Ack => {
                self.acked(frame.seq);
                None
            }
            Kind::Close => {
                self.closed = true;
                None
            }
            _ => None,
        }
    }

    pub fn delivered(&self, frame: &Frame) -> Option<Vec<u8>> {
        (!self.started || frame.seq > self.last_delivered).then(|| frame.payload.clone())
    }
}

/// `aan [-c] [-d] [-m maxto] dialstring`: serve one session on a TCP
/// connection, or (with `-c`) connect and report the framing.
pub fn cmd_aan(args: &[String], stdout: &mut dyn Write, stderr: &mut dyn Write) -> i32 {
    use std::io::Write as _;
    let a = match crate::cli::Args::parse(args, "m") {
        Ok(a) => a,
        Err(e) => {
            let _ = writeln!(stderr, "aan: {e}");
            return 2;
        }
    };
    let Some(dial) = a.operand(0) else {
        let _ = writeln!(stderr, "usage: aan [-c] [-d] dialstring");
        return 2;
    };
    let (host, port) = match crate::addr::parse_dial(dial) {
        Ok(v) => v,
        Err(e) => {
            let _ = writeln!(stderr, "aan: {e}");
            return 2;
        }
    };
    let mut stream = match std::net::TcpStream::connect((host.as_str(), port)) {
        Ok(s) => s,
        Err(e) => {
            let _ = writeln!(stderr, "aan: connect {dial}: {e}");
            return 1;
        }
    };
    let mut session = Session::new(port as u64);
    let hello = Frame { kind: Kind::Hello, session: session.id, seq: 0, payload: Vec::new() };
    let _ = stream.write_all(&hello.encode());
    let _ = writeln!(stdout, "aan: connected to {dial} session {}", session.id);
    let _ = session.data(b"hello");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip_and_refuse_junk() {
        let f = Frame { kind: Kind::Data, session: 9, seq: 2, payload: b"data".to_vec() };
        assert_eq!(Frame::decode(&f.encode()).unwrap(), f);
        let mut junk = f.encode();
        junk[0] = b'X';
        assert!(Frame::decode(&junk).is_err());
        assert!(Frame::decode(&f.encode()[..10]).is_err());
    }

    #[test]
    fn reconnect_replays_every_unacked_frame() {
        let mut s = Session::new(7);
        let a = s.data(b"one");
        let b = s.data(b"two");
        let c = s.data(b"three");
        s.acked(a.seq);
        let frames = s.reconnect();
        assert_eq!(frames[0].kind, Kind::Hello);
        assert_eq!(frames[1], Frame { kind: Kind::Replay, ..b.clone() });
        assert_eq!(frames[2], Frame { kind: Kind::Replay, ..c });
        assert_eq!(frames.len(), 3);
    }

    #[test]
    fn data_is_delivered_once_and_acked() {
        let mut sender = Session::new(1);
        let mut receiver = Session::new(1);
        let f = sender.data(b"payload");
        let ack = receiver.receive(&f).unwrap();
        assert_eq!(ack.kind, Kind::Ack);
        assert!(receiver.receive(&f).is_none());
        assert_eq!(receiver.delivered(&f), None);
        sender.receive(&ack);
        assert!(sender.unacked.is_empty());
    }
}
