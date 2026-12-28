//! One message per receiver. Offsets include the length word on an auth fid,
//! but exclude the repeated total and offset words on the RPC file.

extern crate alloc;

use alloc::{string::String, vec::Vec};
use core::ops::Deref;

const SHARED: usize = 80;
const GRANT_PREFIX: usize = 144;
const CRED_HEADER: usize = 16;
const CERT_LEN: usize = 256;
const MIN_SET_FRAME: usize = 32;
const MAX_SET_FRAME: usize = 65_536;
const GRANT_MAGIC: &[u8; 8] = b"R9GRANT\0";
const CRED_MAGIC: &[u8; 8] = b"R9CRED\0\0";
const GRANT_FLAGS_NODE: u8 = 1;
const GRANT_FLAGS_NODE_USER: u8 = 3;

pub const MIN_GRANT: usize = GRANT_PREFIX + MIN_SET_FRAME;
pub const MAX_GRANT: usize = GRANT_PREFIX + MAX_SET_FRAME;
pub const MIN_CRED: usize = CRED_HEADER + CERT_LEN + MIN_SET_FRAME;
pub const MAX_CRED: usize = CRED_HEADER + 2 * (CERT_LEN + MAX_SET_FRAME);
pub const MIN_MSG1: usize = 144 + MIN_CRED;
pub const MAX_MSG1: usize = 144 + MAX_CRED;
pub const MIN_MSG2: usize = 64 + MIN_GRANT;
pub const MAX_MSG2: usize = 64 + MAX_GRANT;
pub const MIN_SERVER_DONE: usize = SHARED + MIN_GRANT + MIN_CRED;
pub const MAX_SERVER_DONE: usize = SHARED + MAX_GRANT + MAX_CRED;
pub const MAX_PART: usize = 4000;
pub const MAX_RPC: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Msg1,
    Msg2,
    ClientDone,
    ServerDone,
}

impl Kind {
    pub fn check(self, size: usize) -> Result<(), &'static str> {
        let range = match self {
            Self::Msg1 => MIN_MSG1..=MAX_MSG1,
            Self::Msg2 => MIN_MSG2..=MAX_MSG2,
            Self::ClientDone => SHARED..=SHARED,
            Self::ServerDone => MIN_SERVER_DONE..=MAX_SERVER_DONE,
        };
        range.contains(&size).then_some(()).ok_or("invalid identity message length")
    }
}

/// Never print a partial message or the shared result in diagnostics.
pub struct Body {
    kind: Kind,
    bytes: Buffer,
}

struct Buffer(Vec<u8>);

impl Deref for Body {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.bytes.0
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.0.fill(0);
        core::hint::black_box(&self.0);
    }
}

impl Body {
    pub fn new(kind: Kind, bytes: Vec<u8>) -> Result<Self, &'static str> {
        let body = Self { kind, bytes: Buffer(bytes) };
        kind.check(body.len())?;
        if kind == Kind::ServerDone {
            server_done(&body)?;
        }
        Ok(body)
    }

    pub fn expect(&self, kind: Kind) -> Result<(), &'static str> {
        (self.kind == kind).then_some(()).ok_or("wrong identity message kind")
    }
}

/// Framing only: the producer must verify the grant and credential before
/// supplying this result. The grant and credential include their own headers.
pub struct ServerDone<'a> {
    pub shared: &'a [u8; SHARED],
    pub grant: &'a [u8],
    pub credential: &'a [u8],
}

fn word(bytes: &[u8]) -> Result<usize, &'static str> {
    let bytes: [u8; 4] = bytes
        .get(..4)
        .ok_or("truncated length word")?
        .try_into()
        .map_err(|_| "truncated length word")?;
    usize::try_from(u32::from_le_bytes(bytes)).map_err(|_| "length word overflow")
}

pub fn server_done(body: &[u8]) -> Result<ServerDone<'_>, &'static str> {
    Kind::ServerDone.check(body.len())?;
    let (shared, rest) = body.split_at(SHARED);
    if rest.len() < MIN_GRANT + MIN_CRED || &rest[..8] != GRANT_MAGIC {
        return Err("invalid grant framing");
    }
    let size = word(&rest[8..])?;
    if !(MIN_GRANT..=MAX_GRANT).contains(&size) || size > rest.len() {
        return Err("invalid grant framing");
    }
    let (grant, credential) = rest.split_at(size);
    if word(&grant[8..])? != grant.len()
        || !matches!(grant[12], GRANT_FLAGS_NODE | GRANT_FLAGS_NODE_USER)
        || grant[13] != 0
        || grant[14..16] == [0, 0]
    {
        return Err("invalid grant header");
    }
    if !(MIN_CRED..=MAX_CRED).contains(&credential.len())
        || &credential[..8] != CRED_MAGIC
        || word(&credential[8..])? != credential.len()
        || !matches!(credential[12], 1 | 2)
        || credential[13..16] != [0; 3]
    {
        return Err("invalid result framing");
    }
    let count = credential[12] as usize;
    let pair_min = CERT_LEN.checked_add(MIN_SET_FRAME).ok_or("invalid credential size")?;
    let pair_max = CERT_LEN.checked_add(MAX_SET_FRAME).ok_or("invalid credential size")?;
    let min = CRED_HEADER
        .checked_add(count.checked_mul(pair_min).ok_or("invalid credential size")?)
        .ok_or("invalid credential size")?;
    let max = CRED_HEADER
        .checked_add(count.checked_mul(pair_max).ok_or("invalid credential size")?)
        .ok_or("invalid credential size")?;
    if !(min..=max).contains(&credential.len()) {
        return Err("invalid credential size");
    }
    let mismatch = shared[32..64].iter().zip(&grant[112..144]).fold(0, |d, (a, b)| d | (a ^ b));
    if mismatch != 0 {
        return Err("inconsistent grant token");
    }
    Ok(ServerDone { shared: shared.try_into().unwrap(), grant, credential })
}

struct Assembly {
    kind: Kind,
    total: usize,
    bytes: Buffer,
}

impl Assembly {
    fn new(kind: Kind) -> Self {
        Self { kind, total: 0, bytes: Buffer(Vec::new()) }
    }

    fn declare(&mut self, total: usize) -> Result<(), &'static str> {
        self.kind.check(total)?;
        if self.total != 0 && self.total != total {
            return Err("changed message length");
        }
        self.total = total;
        Ok(())
    }

    fn append(&mut self, data: &[u8]) -> Result<Option<Body>, &'static str> {
        let remaining = self.total.checked_sub(self.bytes.0.len()).ok_or("message overrun")?;
        if data.len() > remaining {
            return Err("excess message bytes");
        }
        if self.bytes.0.is_empty() {
            self.bytes.0.try_reserve_exact(self.total).map_err(|_| "identity allocation failed")?;
        }
        self.bytes.0.extend_from_slice(data);
        if self.bytes.0.len() != self.total {
            return Ok(None);
        }
        Body::new(self.kind, core::mem::take(&mut self.bytes.0)).map(Some)
    }
}

/// Split little-endian length word permitted, including one-byte reads.
pub struct Framed {
    message: Option<Assembly>,
    header: [u8; 4],
    offset: usize,
}

impl Framed {
    pub fn new(kind: Kind) -> Self {
        Self { message: Some(Assembly::new(kind)), header: [0; 4], offset: 0 }
    }

    pub fn offset(&self) -> usize {
        self.offset
    }

    pub fn push(&mut self, offset: usize, data: &[u8]) -> Result<Option<Body>, &'static str> {
        let mut message = self.message.take().ok_or("closed frame")?;
        if data.is_empty() || offset != self.offset {
            return Err("noncontiguous frame");
        }
        let n = (4usize.saturating_sub(offset)).min(data.len());
        self.offset = offset.checked_add(data.len()).ok_or("frame overflow")?;
        if n != 0 {
            self.header[offset..offset + n].copy_from_slice(&data[..n]);
            if self.offset < 4 {
                self.message = Some(message);
                return Ok(None);
            }
            message.declare(word(&self.header)?)?;
        }
        let result = message.append(&data[n..])?;
        if result.is_none() {
            self.message = Some(message);
        }
        Ok(result)
    }
}

/// Copy at most one auth operation, including any part of the u32 prefix.
pub fn fragment(
    kind: Kind,
    bytes: &[u8],
    offset: usize,
    limit: usize,
) -> Result<Vec<u8>, &'static str> {
    kind.check(bytes.len())?;
    let total = u32::try_from(bytes.len()).map_err(|_| "invalid fragment range")?;
    let wire_len = bytes.len().checked_add(4).ok_or("invalid fragment range")?;
    if offset >= wire_len || limit == 0 {
        return Err("invalid fragment range");
    }
    let end = offset.saturating_add(limit).min(wire_len);
    let mut data = Vec::new();
    data.try_reserve_exact(end - offset).map_err(|_| "fragment allocation failed")?;
    if offset < 4 {
        data.extend_from_slice(&total.to_le_bytes()[offset..end.min(4)]);
    }
    data.extend_from_slice(&bytes[offset.saturating_sub(4)..end.saturating_sub(4)]);
    Ok(data)
}

#[derive(Clone, Copy)]
pub enum Part {
    Request,
    Reply,
}

impl Part {
    fn prefix(self) -> &'static [u8] {
        match self {
            Self::Request => b"part ",
            Self::Reply => b"ok part ",
        }
    }

    /// Returns (RPC bytes, payload bytes). The caller advances only on success.
    pub fn encode(
        self,
        body: &Body,
        offset: usize,
        out: &mut [u8],
    ) -> Result<(usize, usize), &'static str> {
        let prefix = self.prefix();
        let header = prefix.len() + 8;
        if offset >= body.len() || out.len() <= header {
            return Err("invalid RPC part range");
        }
        let n = (out.len() - header).min(MAX_PART).min(body.len() - offset);
        let total = u32::try_from(body.len()).map_err(|_| "invalid RPC part range")?;
        let offset_u32 = u32::try_from(offset).map_err(|_| "invalid RPC part range")?;
        out[..prefix.len()].copy_from_slice(prefix);
        out[prefix.len()..header - 4].copy_from_slice(&total.to_le_bytes());
        out[header - 4..header].copy_from_slice(&offset_u32.to_le_bytes());
        out[header..header + n].copy_from_slice(&body[offset..offset + n]);
        Ok((header + n, n))
    }
}

pub struct Parts {
    direction: Part,
    message: Option<Assembly>,
}

impl Parts {
    pub fn new(direction: Part, kind: Kind) -> Self {
        Self { direction, message: Some(Assembly::new(kind)) }
    }

    pub fn push(&mut self, rpc: &[u8]) -> Result<Option<Body>, &'static str> {
        let mut message = self.message.take().ok_or("closed RPC message")?;
        let data = rpc.strip_prefix(self.direction.prefix()).ok_or("expected RPC part")?;
        let part_max = 8usize.checked_add(MAX_PART).ok_or("invalid RPC part")?;
        if !(9..=part_max).contains(&data.len()) || word(&data[4..])? != message.bytes.0.len() {
            return Err("invalid RPC part");
        }
        message.declare(word(data)?)?;
        let result = message.append(&data[8..])?;
        if result.is_none() {
            self.message = Some(message);
        }
        Ok(result)
    }
}

/// A single already-open RPC file. The closure performs one atomic write
/// and one read, also usable in-process by factotum login.
pub struct Rpc<F> {
    call: F,
    limit: usize,
}

impl<F: FnMut(&[u8]) -> Result<Vec<u8>, String>> Rpc<F> {
    pub fn new(call: F, io_limit: usize) -> Result<Self, &'static str> {
        if io_limit < 64 {
            return Err("RPC I/O limit too small");
        }
        Ok(Self { call, limit: io_limit.min(MAX_RPC) })
    }

    fn ok(&mut self, request: &[u8]) -> Result<(), String> {
        if request.len() > self.limit || request.len() >= MAX_RPC {
            return Err("RPC request too long".into());
        }
        let reply = Buffer((self.call)(request)?);
        if reply.0 != b"ok" {
            return Err("segmented RPC refused".into());
        }
        Ok(())
    }

    fn send(&mut self, kind: Kind, body: &Body) -> Result<(), String> {
        body.expect(kind)?;
        let mut out = alloc::vec![0; self.limit];
        let mut offset = 0;
        while offset < body.len() {
            let (len, n) = Part::Request.encode(body, offset, &mut out)?;
            self.ok(&out[..len])?;
            offset += n;
        }
        Ok(())
    }

    fn receive(&mut self, kind: Kind) -> Result<Body, String> {
        let mut parts = Parts::new(Part::Reply, kind);
        loop {
            let reply = Buffer((self.call)(b"read")?);
            if reply.0.len() > self.limit {
                return Err("oversized RPC reply".into());
            }
            if let Some(body) = parts.push(&reply.0)? {
                return Ok(body);
            }
        }
    }

    fn start(&mut self, role: &str, params: &str) -> Result<(), String> {
        if params.len() >= self.limit || params.bytes().any(|b| b.is_ascii_control()) {
            return Err("invalid RPC parameters".into());
        }
        self.ok(alloc::format!("start proto=noise_ik role={role} {params}").as_bytes())
    }

    pub fn client(mut self, params: &str) -> Result<(Pending<F>, Body), String> {
        self.start("client", params)?;
        let first = self.receive(Kind::Msg1)?;
        Ok((Pending(self), first))
    }

    pub fn server(mut self, params: &str, msg1: &Body) -> Result<(Body, Body), String> {
        msg1.expect(Kind::Msg1)?;
        self.start("server", params)?;
        self.send(Kind::Msg1, msg1)?;
        let second = self.receive(Kind::Msg2)?;
        Ok((second, self.receive(Kind::ServerDone)?))
    }
}

pub struct Pending<F>(Rpc<F>);

impl<F: FnMut(&[u8]) -> Result<Vec<u8>, String>> Pending<F> {
    pub fn finish(mut self, msg2: &Body) -> Result<Body, String> {
        self.0.send(Kind::Msg2, msg2)?;
        self.0.receive(Kind::ClientDone)
    }
}
