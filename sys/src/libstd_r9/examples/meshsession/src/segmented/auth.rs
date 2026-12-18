//! After Tauth/Rauth. Both directions start at offset zero on the same fid.

use std::io::{Read, Write};

use crypto::mac::Blake3;
use r9_9p::{Msg, NOFID, NOTAG, read_message, write_message};
use r9_identity_transport::{Framed, MAX_MSG1, MAX_MSG2, fragment};

use super::{Body, Exchange, Kind};

const TWRITE: usize = 7 + 4 + 8 + 4;
const RREAD: usize = 7 + 4;

struct Auth<'a> {
    fid: u32,
    msize: usize,
    next_tag: u16,
    transcript: &'a mut Blake3,
}

impl<'a> Auth<'a> {
    fn new(fid: u32, msize: u32, transcript: &'a mut Blake3) -> Result<Self, String> {
        if fid == NOFID || msize as usize <= TWRITE {
            return Err("invalid auth fid or msize".into());
        }
        Ok(Self {
            fid,
            next_tag: 2,
            msize: (msize as usize).min(TWRITE + 4 + MAX_MSG1),
            transcript,
        })
    }

    fn send(&mut self, io: &mut impl Write, msg: Msg) -> Result<(), String> {
        if msg.encoded_size().is_none_or(|n| n > self.msize) {
            return Err("oversized auth frame".into());
        }
        let bytes = msg.to_vec().ok_or("invalid auth frame")?;
        write_message(io, &bytes).map_err(|e| e.to_string())?;
        self.transcript.update(&bytes);
        Ok(())
    }

    fn recv(&mut self, io: &mut impl Read) -> Result<Msg, String> {
        let bytes = read_message(io, self.msize).map_err(|e| e.to_string())?.ok_or("auth EOF")?;
        let (msg, size) = Msg::decode(&bytes).ok_or("malformed auth frame")?;
        if size != bytes.len() || msg.tag() == NOTAG {
            return Err("invalid auth frame".into());
        }
        self.transcript.update(&bytes);
        Ok(msg)
    }

    fn request(&mut self, io: &mut (impl Read + Write), msg: Msg) -> Result<Msg, String> {
        let tag = msg.tag();
        self.send(io, msg)?;
        let reply = self.recv(io)?;
        if reply.tag() != tag {
            return Err("wrong auth reply tag".into());
        }
        self.next_tag = if tag == NOTAG - 1 { 0 } else { tag + 1 };
        Ok(reply)
    }
}

impl<S: Read + Write> Exchange<'_, S> {
    /// Continue the caller's transcript with every exact request and reply.
    pub fn auth_client(
        mut self,
        fid: u32,
        msize: u32,
        transcript: &mut Blake3,
        msg1: &Body,
    ) -> Result<Body, String> {
        let mut auth = Auth::new(fid, msize, transcript)?;
        msg1.expect(Kind::Msg1)?;
        let mut offset = 0;
        while offset < 4 + msg1.len() {
            let data = fragment(Kind::Msg1, msg1, offset, auth.msize - TWRITE)?;
            let n = data.len();
            let write = Msg::Twrite { tag: auth.next_tag, fid, offset: offset as i64, data };
            match auth.request(&mut self, write)? {
                Msg::Rwrite { count, .. } if (1..=n).contains(&(count as usize)) => {
                    offset += count as usize;
                }
                _ => return Err("invalid auth write acknowledgement".into()),
            }
        }
        let mut frame = Framed::new(Kind::Msg2);
        loop {
            let offset = frame.offset();
            let count = (auth.msize - RREAD).min(4 + MAX_MSG2 - offset) as u32;
            let read = Msg::Tread { tag: auth.next_tag, fid, offset: offset as i64, count };
            let Msg::Rread { data, .. } = auth.request(&mut self, read)? else {
                return Err("expected auth Rread".into());
            };
            if data.len() > count as usize {
                return Err("excess auth read".into());
            }
            if let Some(msg2) = frame.push(offset, &data)? {
                self.active()?;
                return Ok(msg2);
            }
        }
    }

    /// `respond` validates the whole first message. Hold its result privately
    /// until the last Rread has been written and flushed successfully.
    pub fn auth_server<T>(
        mut self,
        fid: u32,
        msize: u32,
        transcript: &mut Blake3,
        respond: impl FnOnce(&Body) -> Result<(Body, T), String>,
    ) -> Result<T, String> {
        let mut auth = Auth::new(fid, msize, transcript)?;
        let mut frame = Framed::new(Kind::Msg1);
        let (msg2, result) = loop {
            let Msg::Twrite { tag, fid, offset, data } = auth.recv(&mut self)? else {
                return Err("expected auth Twrite".into());
            };
            if fid != auth.fid || offset != frame.offset() as i64 {
                return Err("noncontiguous auth write".into());
            }
            let ack = Msg::Rwrite { tag, count: data.len() as u32 };
            if let Some(msg1) = frame.push(offset as usize, &data)? {
                self.active()?;
                let response = respond(&msg1).and_then(|pair| {
                    pair.0.expect(Kind::Msg2)?;
                    Ok(pair)
                });
                let Ok(pair) = response else {
                    auth.send(&mut self, Msg::Rerror { tag, ename: b"refused".to_vec() })?;
                    return Err("auth refused".into());
                };
                auth.send(&mut self, ack)?;
                break pair;
            }
            auth.send(&mut self, ack)?;
        };
        let mut sent = 0;
        while sent < 4 + msg2.len() {
            let Msg::Tread { tag, fid, offset, count } = auth.recv(&mut self)? else {
                return Err("expected auth Tread".into());
            };
            if fid != auth.fid || offset != sent as i64 || count == 0 {
                return Err("noncontiguous auth read".into());
            }
            let limit = (count as usize).min(auth.msize - RREAD);
            let data = fragment(Kind::Msg2, &msg2, sent, limit)?;
            let n = data.len();
            auth.send(&mut self, Msg::Rread { tag, data })?;
            sent += n;
        }
        self.active()?;
        Ok(result)
    }
}
