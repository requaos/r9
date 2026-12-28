//! Deterministic segmented Factotum RPC fake for canonical handshake bound tests.

use std::sync::{Arc, Mutex};

use factotum::rpc::segments::{MAX_RPC, Part, Parts};
use meshsession::segmented::{Body, Kind, Rpc, MAX_MSG1, MAX_MSG2, MAX_SERVER_DONE};

pub const MAX_PART: usize = 4000;

#[derive(Default, Debug)]
pub struct Counts {
    pub starts: usize,
    pub msg1_sent: usize,
    pub msg1_recv: usize,
    pub msg2_sent: usize,
    pub msg2_recv: usize,
    pub done_sent: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum FakeRole {
    Client,
    Server,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Start,
    SendMsg1,
    WaitMsg2,
    SendClientDone,
    WaitMsg1,
    SendMsg2,
    SendServerDone,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutKind {
    None,
    Msg1,
    Msg2,
    Done,
}

pub struct FakeFactotum {
    role: FakeRole,
    expected_start: String,
    msg1: Body,
    msg2: Body,
    done: Body,
    phase: Phase,
    outgoing: OutKind,
    offset: usize,
    incoming: Option<Parts>,
    counts: Arc<Mutex<Counts>>,
}

impl FakeFactotum {
    pub fn client(
        params: &str,
        msg1: Body,
        msg2: Body,
        done: Body,
        counts: Arc<Mutex<Counts>>,
    ) -> Self {
        Self {
            role: FakeRole::Client,
            expected_start: format!("start proto=noise_ik role=client {params}"),
            msg1,
            msg2,
            done,
            phase: Phase::Start,
            outgoing: OutKind::None,
            offset: 0,
            incoming: None,
            counts,
        }
    }

    pub fn server(
        params: &str,
        msg1: Body,
        msg2: Body,
        done: Body,
        counts: Arc<Mutex<Counts>>,
    ) -> Self {
        Self {
            role: FakeRole::Server,
            expected_start: format!("start proto=noise_ik role=server {params}"),
            msg1,
            msg2,
            done,
            phase: Phase::Start,
            outgoing: OutKind::None,
            offset: 0,
            incoming: None,
            counts,
        }
    }

    pub fn into_rpc(self) -> Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>> {
        let mut state = self;
        Rpc::new(move |line| state.call(line), MAX_RPC).unwrap()
    }

    fn call(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
        if self.phase == Phase::Start && line == self.expected_start.as_bytes() {
            self.counts.lock().unwrap().starts += 1;
            match self.role {
                FakeRole::Client => {
                    self.phase = Phase::SendMsg1;
                    self.outgoing = OutKind::Msg1;
                    self.offset = 0;
                }
                FakeRole::Server => {
                    self.phase = Phase::WaitMsg1;
                    self.incoming = Some(Parts::new(Part::Request, Kind::Msg1));
                }
            }
            return Ok(b"ok".to_vec());
        }
        if line == b"read" {
            return self.read_reply();
        }
        if line.starts_with(b"part ") {
            return self.receive_part(line);
        }
        Err("unexpected factotum RPC request".into())
    }

    fn read_reply(&mut self) -> Result<Vec<u8>, String> {
        let kind = self.outgoing;
        let body = match kind {
            OutKind::Msg1 => &self.msg1,
            OutKind::Msg2 => &self.msg2,
            OutKind::Done => &self.done,
            OutKind::None => return Err("unexpected factotum read".into()),
        };
        let mut out = vec![0u8; MAX_RPC];
        let (len, n) = Part::Reply.encode(body, self.offset, &mut out).map_err(str::to_string)?;
        out.truncate(len);
        self.offset += n;
        let finished = self.offset == body.len();
        {
            let mut counts = self.counts.lock().unwrap();
            match kind {
                OutKind::Msg1 => counts.msg1_sent += 1,
                OutKind::Msg2 => counts.msg2_sent += 1,
                OutKind::Done => counts.done_sent += 1,
                OutKind::None => {}
            }
        }
        if finished {
            match (self.role, kind) {
                (FakeRole::Client, OutKind::Msg1) => {
                    self.phase = Phase::WaitMsg2;
                    self.outgoing = OutKind::None;
                    self.offset = 0;
                    self.incoming = Some(Parts::new(Part::Request, Kind::Msg2));
                }
                (FakeRole::Client, OutKind::Done) => {
                    self.phase = Phase::Done;
                    self.outgoing = OutKind::None;
                }
                (FakeRole::Server, OutKind::Msg2) => {
                    self.phase = Phase::SendServerDone;
                    self.outgoing = OutKind::Done;
                    self.offset = 0;
                }
                (FakeRole::Server, OutKind::Done) => {
                    self.phase = Phase::Done;
                    self.outgoing = OutKind::None;
                }
                _ => return Err("invalid factotum send state".into()),
            }
        }
        Ok(out)
    }

    fn receive_part(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
        let phase = self.phase;
        if !matches!(phase, Phase::WaitMsg1 | Phase::WaitMsg2) {
            return Err("unexpected factotum part".into());
        }
        let body = {
            let parts = self.incoming.as_mut().ok_or("missing factotum frame")?;
            parts.push(line).map_err(str::to_string)?
        };
        {
            let mut counts = self.counts.lock().unwrap();
            if phase == Phase::WaitMsg1 {
                counts.msg1_recv += 1;
            } else {
                counts.msg2_recv += 1;
            }
        }
        if let Some(body) = body {
            let expected = if phase == Phase::WaitMsg1 { &self.msg1 } else { &self.msg2 };
            if &*body != &**expected {
                return Err("unexpected factotum message body".into());
            }
            self.incoming = None;
            match phase {
                Phase::WaitMsg1 => {
                    self.phase = Phase::SendMsg2;
                    self.outgoing = OutKind::Msg2;
                    self.offset = 0;
                }
                Phase::WaitMsg2 => {
                    self.phase = Phase::SendClientDone;
                    self.outgoing = OutKind::Done;
                    self.offset = 0;
                }
                _ => unreachable!(),
            }
        }
        Ok(b"ok".to_vec())
    }
}

pub fn pattern(n: usize) -> Vec<u8> {
    let mut data: Vec<_> = (0..n).map(|i| (i % 251) as u8).collect();
    if n >= 5 {
        data[n - 5..].fill(0);
    }
    data
}

pub fn max_bodies() -> (Body, Body, Body, Body) {
    let msg1 = Body::new(Kind::Msg1, pattern(MAX_MSG1)).unwrap();
    let msg2 = Body::new(Kind::Msg2, pattern(MAX_MSG2)).unwrap();
    let done = Body::new(
        Kind::ClientDone,
        [&[0x33u8; 32][..], &[0x44; 32], &[0x99; 16]].concat(),
    )
    .unwrap();
    let server_done = Body::new(Kind::ServerDone, pattern(MAX_SERVER_DONE)).unwrap();
    (msg1, msg2, done, server_done)
}

pub fn parts_for(n: usize) -> usize {
    n.div_ceil(MAX_PART)
}
