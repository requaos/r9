//! Boot-gated `9P2000.aead` loopback server and sealed client adapters
//! shared with the mesh dialer.
//!
//! When (and only when) the kernel command line carries the exact token
//! `aeadloop=1`, this module builds:
//!
//! * a synthetic [`FidTable`] (4 shards × 256 slots),
//! * a real [`Session`](crate::chan::transport::Session) server end finished
//!   with an injected gate-only test secret, and
//! * a duplex in-kernel link ([`LoopLink`]) carrying whole 9P messages between
//!   the kernel's client engine and the server end.
//!
//! The kernel's own [`Mnt`](crate::devmnt::Mnt) client negotiates
//! `Dialect::Aead` over that link, finishes the handshake, and mounts the
//! server; the resulting `DEV_MNT` root chan is published behind the `#M`
//! registry arm.  A default boot allocates nothing, starts no server, and the
//! `#M` attach returns the donor `Enodev` shape (`namec: unknown # device`).
//!
//! The loopback server core is shared through `Arc` and a lock at
//! `LockRank::DevTop`.
//!
//! Wire shape: the client's [`Mnt`](crate::devmnt::Mnt) speaks plain `9P2000`
//! to a sealed [`MntIo`] adapter ([`SealedWriteIo`] / [`SealedReadIo`]) that
//! seals each frame with the client `Session` and tracks the server-assigned
//! 8-byte fid handles (the sealed header's `fid_handle` is separate from the
//! base body's `fid`).  The server end opens the sealed packets, dispatches
//! through the real `FidTable`, and answers sealed.

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use crypto::key::Key;
use crypto::lane::MeshLane;

use crate::chan::msg::{self, Msg};
use crate::chan::transport::{
    Handshake, RekeyIncoming, Role, Session, TransportConfig, is_rekey_traffic,
};
use crate::chan::tlv::QidVolatility;
use crate::chan::wire::MeshRouteHeader;
use crate::chan::{self, tlv, wire, MESH_ROUTE_HDR_LEN, PAGE_LEN};
use crate::dat::{Chan, Qid, QTDIR, QTFILE};
use crate::devmnt::{
    Dialect, FactotumExchange, FactotumRpcChan, Mnt, MntIo, MntWriteOpts, Negotiated, RekeyPump,
    SealedHandles, SealedReadDone, SealedTransport, StreamCredit, Volatility,
};
use crate::exportfs::{ExportVfs, StreamEngine, StreamReply};
use crate::features::{
    FEAT_BURST_FENCED_WRITES, FEAT_MULTIPATH, FEAT_PAGE_MANIFEST, FEAT_SACK_NACK, FeatureMask,
    ServerFeaturePolicy, validate_certified_multipath,
};
use crate::fid::{FidEntry, FidTable, StatefulHandle, VolatilityClass};
use crate::mcslock::{Lock, LockNode};
use crate::mesh_route::{AffinityKey, Endpoint, RouteInfo, RouteTable};
use crate::pager_bridge::BulkPagePager;
use crate::smp::LockRank;
use crate::Result;

/// The negotiated msize the synthetic loopback agrees on (the transport
/// default, equal to the epoch the fixture's canonical handshake uses).
const MSIZE: u32 = 8192;

/// Production monotonic time for loopback timers and rekey/deadline logic.
fn now() -> u64 {
    crate::clock::now_ms()
}

/// Deterministic zero clock used by the loopback unit-test fixtures.
#[cfg(test)]
const NOW: u64 = 0;

/// The synthetic mount root's qid path.
const ROOT_PATH: u64 = 0x1000;

/// The deterministic payload files: `data0`..`data7`, 4 KiB each.
const DATA_FILES: usize = 8;
const FILE_LEN: usize = 4096;
const FILE_NAMES: [&[u8]; DATA_FILES] = [
    b"data0", b"data1", b"data2", b"data3", b"data4", b"data5", b"data6", b"data7",
];

/// The client's opaque exchange bytes for the handshake transcript.
const CLIENT_EXCHANGE: &[u8] = b"kernel aeadloop client exchange";
/// The server's opaque exchange bytes for the handshake transcript.
const SERVER_EXCHANGE: &[u8] = b"kernel aeadloop server exchange";

/// The auth fid carrying the handshake exchange.
const AFID: u32 = 7;

/// Loopback client id (zero is reserved).
const CLIENT_ID: u32 = 1;

/// Whether the kernel command line carries the exact whitespace-delimited
/// token `aeadloop=1`.
pub fn parse_boot_switch(cmdline: &str) -> bool {
    cmdline.split_whitespace().any(|tok| tok == "aeadloop=1")
}

/// The deterministic byte of file `file` at offset `off` (a fixed pattern the
/// host tests verify byte for byte).
fn file_byte(file: usize, off: usize) -> u8 {
    (file as u8)
        .wrapping_mul(37)
        .wrapping_add((off as u8).wrapping_mul(3))
        .wrapping_add(1)
}

/// The deterministic body for `file`'s qid path and `[offset, offset+count)`.
fn file_bytes(path: u64, offset: u64, count: u32) -> Vec<u8> {
    if path == ROOT_PATH || path < ROOT_PATH + 1 {
        return Vec::new();
    }
    let idx = (path - ROOT_PATH - 1) as usize;
    if idx >= DATA_FILES {
        return Vec::new();
    }
    let start = offset.min(FILE_LEN as u64) as usize;
    let end = (start + count as usize).min(FILE_LEN);
    (start..end).map(|off| file_byte(idx, off)).collect()
}

fn file_index(name: &[u8]) -> Option<usize> {
    FILE_NAMES.iter().position(|candidate| *candidate == name)
}

/// One stat(5) wire record for the synthetic root directory or a data file
/// (the shared `StatWriter` shape: the 41-byte fixed part plus FOUR
/// length-prefixed strings — name/uid/gid/muid, which libc's `statcheck`
/// walks).  The reply to Tstat and each record in the root's directory read
/// share this shape.
fn stat_record(path: u64, name: &[u8]) -> Vec<u8> {
    let (mode, length) = if path == ROOT_PATH {
        (0x8000_0000 | 0o555, 0)
    } else {
        (0o644, FILE_LEN as u64)
    };
    let need = 41 + (2 + name.len()) + 3 * (2 + 6); // uid/gid/muid = "glenda"
    let mut buf = alloc::vec![0u8; need];
    let n = {
        let mut w = crate::dat::StatWriter::new(&mut buf);
        w.u16(0); // type: unused this era
        w.u32(0); // dev: the synthetic server owns no device number
        w.u8(if path == ROOT_PATH { QTDIR } else { QTFILE });
        w.u32(0); // vers
        w.u64(path);
        w.u32(mode);
        w.u32(0); // atime
        w.u32(0); // mtime
        w.u64(length);
        w.string(name);
        w.string(b"glenda");
        w.string(b"glenda");
        w.string(b"glenda"); // muid — the fourth string statcheck walks
        w.finish() as usize
    };
    buf.truncate(n);
    buf
}

/// The root directory's byte listing: one stat(5) record per data file, in
/// name order, honoring the standard 9P offset/count window (a directory is
/// read in pieces; `ls` walks it sequentially).  This is what `ls '#M'`
/// enumerates — the loopback root is a real read-only directory, not just
/// an attach target.
fn directory_bytes(offset: u64, count: u32) -> Vec<u8> {
    let mut listing = Vec::new();
    for (idx, name) in FILE_NAMES.iter().enumerate() {
        listing.extend_from_slice(&stat_record(ROOT_PATH + 1 + idx as u64, name));
    }
    let start = (offset as usize).min(listing.len());
    let end = (start + count as usize).min(listing.len());
    listing[start..end].to_vec()
}

fn qid_for(path: u64) -> Qid {
    Qid {
        path,
        vers: 0,
        typ: if path == ROOT_PATH { QTDIR } else { 0 },
    }
}

fn entry(fid_key: u32, qid_path: u64, qid_type: u8) -> FidEntry {
    FidEntry {
        fid_key,
        client_id: 0,
        qid_path,
        offset: 0,
        qid_vers: 0,
        iounit: 0,
        lease_gen: 0,
        ring_slot: 0,
        dev_handler: 0,
        epoch: 0,
        qid_type,
        open_mode: 0,
        flags: 0,
        volatility: 0,
        _reserved: [0u8; 7],
    }
}

/// The injected gate-only test secret (never exposed on a default boot).
fn test_secret() -> Key {
    let mut bytes = [0u8; 32];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = 0x10u8.wrapping_add(i as u8);
    }
    Key::from_bytes(bytes)
}

/// The capability domain secret of the loopback's `FidTable` (distinct from
/// the session secret; used only for the stateless-cap signing key, which this
/// gate-only server issues no caps under).
fn domain_key() -> Key {
    let mut bytes = [0u8; 32];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = 0xA0u8.wrapping_add(i as u8);
    }
    Key::from_bytes(bytes)
}

// ---------------------------------------------------------------------------
// The duplex link and its plaintext framing helpers
// ---------------------------------------------------------------------------

/// The in-kernel duplex byte link: client-to-server and server-to-client
/// queues.  One whole message per `write_msg`; `read_some` drains available
/// bytes.  Unranked `Lock`s (the byte queues never nest under the ranked
/// server core).
struct LoopLink {
    c2s: Lock<VecDeque<u8>>,
    s2c: Lock<VecDeque<u8>>,
}

impl LoopLink {
    fn new() -> LoopLink {
        LoopLink {
            c2s: Lock::new("aeadloop-c2s", VecDeque::new()),
            s2c: Lock::new("aeadloop-s2c", VecDeque::new()),
        }
    }

    fn push(&self, to_server: bool, buf: &[u8]) {
        let node = LockNode::new();
        let queue = if to_server { &self.c2s } else { &self.s2c };
        let mut guard = queue.lock(&node);
        guard.extend(buf.iter().copied());
    }

    fn drain(&self, from_server: bool, buf: &mut [u8]) -> usize {
        let node = LockNode::new();
        let queue = if from_server { &self.s2c } else { &self.c2s };
        let mut guard = queue.lock(&node);
        let n = guard.len().min(buf.len());
        for slot in buf.iter_mut().take(n) {
            *slot = guard.pop_front().unwrap_or(0);
        }
        n
    }
}

fn read_exact(link_or_io: &mut dyn MntIo, buf: &mut [u8]) -> Result<()> {
    let mut got = 0usize;
    while got < buf.len() {
        let n = link_or_io.read_some(&mut buf[got..])? as usize;
        if n == 0 {
            return Err("aeadloop: loopback eof before a message completed");
        }
        got += n;
    }
    Ok(())
}

fn read_exact_deadline(link_or_io: &mut dyn MntIo, buf: &mut [u8], timeout_ms: u64) -> Result<()> {
    let mut got = 0usize;
    while got < buf.len() {
        let n = link_or_io.read_deadline(&mut buf[got..], timeout_ms)? as usize;
        if n == 0 || n > buf.len() - got {
            return Err("aeadloop: loopback eof before a message completed");
        }
        got += n;
    }
    Ok(())
}

fn inner_header(inner: &[u8]) -> Option<wire::Header> {
    let bytes: &[u8; chan::HEADER_LEN] = inner.get(..chan::HEADER_LEN)?.try_into().ok()?;
    Some(wire::Header::decode(bytes))
}

const MAX_ROUTED_DATAGRAM_LEN: usize = 1024 * 1024;

/// A read-only MntIo view over one already-read routed inner datagram.
struct RewindIo<'a> {
    prefix: VecDeque<u8>,
    inner: &'a mut dyn MntIo,
}

impl MntIo for RewindIo<'_> {
    fn write_msg(&mut self, _buf: &[u8]) -> Result<u64> {
        Err("aeadloop: routed rewind write")
    }

    fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
        if !self.prefix.is_empty() {
            let n = self.prefix.len().min(buf.len());
            for slot in buf.iter_mut().take(n) {
                *slot = self.prefix.pop_front().unwrap_or(0);
            }
            return Ok(n as u64);
        }
        self.inner.read_some(buf)
    }

    fn read_deadline(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<u64> {
        if !self.prefix.is_empty() {
            return self.read_some(buf);
        }
        self.inner.read_deadline(buf, timeout_ms)
    }

    fn source_endpoint(&mut self) -> Option<Endpoint> {
        self.inner.source_endpoint()
    }

    fn close_chan(&mut self) {
        self.inner.close_chan();
    }
}

fn readv_exact(io: &mut dyn MntIo, mut bufs: &mut [&mut [u8]], timeout_ms: u64) -> Result<()> {
    while !bufs.is_empty() {
        let mut n = io.readv_deadline(bufs, timeout_ms)? as usize;
        if n == 0 {
            return Err("aeadloop: eof in sealed page");
        }
        while n > 0 {
            let dst = bufs.first_mut().ok_or("aeadloop: invalid readv count")?;
            if n < dst.len() {
                *dst = &mut core::mem::take(dst)[n..];
                break;
            }
            n -= dst.len();
            bufs = &mut bufs[1..];
        }
    }
    Ok(())
}

fn read_link_exact(link: &LoopLink, from_server: bool, buf: &mut [u8]) -> Result<()> {
    let mut got = 0usize;
    while got < buf.len() {
        let n = link.drain(from_server, &mut buf[got..]);
        if n == 0 {
            return Err("aeadloop: loopback eof before a message completed");
        }
        got += n;
    }
    Ok(())
}

/// Frame one plain 9P2000 message: `size[4] type[1] tag[2] body`.
fn plain_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn encoded_body(message: &Msg) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    msg::encode_body(message, &mut body)?;
    Ok(body)
}

pub(crate) fn tauth_frame() -> Result<Vec<u8>> {
    Ok(plain_frame(
        wire::TAUTH,
        1,
        &encoded_body(&Msg::Tauth {
            afid: AFID,
            uname: b"none".to_vec(),
            aname: Vec::new(),
        })?,
    ))
}

pub(crate) fn twrite_frame(data: &[u8]) -> Result<Vec<u8>> {
    Ok(plain_frame(
        wire::TWRITE,
        2,
        &encoded_body(&Msg::Twrite {
            fid: AFID,
            offset: 0,
            data: data.to_vec(),
        })?,
    ))
}

pub(crate) fn tread_frame() -> Result<Vec<u8>> {
    Ok(plain_frame(
        wire::TREAD,
        3,
        &encoded_body(&Msg::Tread {
            fid: AFID,
            offset: 0,
            count: 65536,
        })?,
    ))
}

pub(crate) fn read_plain_reply(io: &mut dyn MntIo, max_msize: u32) -> Result<Vec<u8>> {
    let mut hdr = [0u8; 4];
    read_exact(io, &mut hdr)?;
    let size = u32::from_le_bytes(hdr) as usize;
    if size < 7 {
        return Err("aeadloop: runt plain reply");
    }
    if size > max_msize as usize {
        return Err("aeadloop: plain reply exceeds msize");
    }
    let mut frame = Vec::with_capacity(size);
    frame.extend_from_slice(&hdr);
    let mut body = alloc::vec![0u8; size - 4];
    read_exact(io, &mut body)?;
    frame.extend_from_slice(&body);
    Ok(frame)
}

pub(crate) fn plain_step(
    io_w: &mut dyn MntIo,
    io_r: &mut dyn MntIo,
    handshake: &mut Handshake,
    frame: &[u8],
    expect_rtype: u8,
    max_msize: u32,
) -> Result<Vec<u8>> {
    if frame.len() < 7 {
        return Err("aeadloop: runt plain request");
    }
    if frame.len() > max_msize as usize {
        return Err("aeadloop: plain request exceeds msize");
    }
    handshake.absorb_plain(frame);
    let n = io_w.write_msg(frame)? as usize;
    if n != frame.len() {
        return Err("aeadloop: short plain write on the loopback");
    }
    let reply = read_plain_reply(io_r, max_msize)?;
    let expect_tag = u16::from_le_bytes([frame[5], frame[6]]);
    let got_tag = u16::from_le_bytes([reply[5], reply[6]]);
    if reply[4] != expect_rtype || got_tag != expect_tag {
        return Err("aeadloop: unexpected plain reply");
    }
    handshake.absorb_plain(&reply);
    Ok(reply)
}

// ---------------------------------------------------------------------------
// The server end: real FidTable + real Session over the link
// ---------------------------------------------------------------------------

/// One opened sealed request, decoded.
struct Opened {
    msg: Msg,
    tag: u16,
    handle: [u8; 8],
    sparse: bool,
    lease_fence: Option<tlv::LeaseFence>,
}

/// The loopback server's `ExportVfs`: the deterministic synthetic tree with
/// a sparse write overlay, so a live stream write is observable through a
/// later read.
struct LoopVfs {
    overlay: BTreeMap<u64, Vec<u8>>,
    reads: alloc::sync::Arc<core::sync::atomic::AtomicU64>,
}

impl LoopVfs {
    fn new(reads: alloc::sync::Arc<core::sync::atomic::AtomicU64>) -> LoopVfs {
        LoopVfs { overlay: BTreeMap::new(), reads }
    }

    fn bytes(&self, path: u64, offset: u64, count: u32) -> Vec<u8> {
        if path == ROOT_PATH {
            return directory_bytes(offset, count);
        }
        let Some(data) = self.overlay.get(&path) else {
            return file_bytes(path, offset, count);
        };
        let start = (offset as usize).min(data.len());
        let end = (start + count as usize).min(data.len());
        data[start..end].to_vec()
    }
}

impl ExportVfs for LoopVfs {
    fn volatility(&self, qid: &Qid) -> VolatilityClass {
        LoopServer::class_for(qid.path)
    }

    fn root_qid(&self) -> Qid {
        qid_for(ROOT_PATH)
    }

    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        if from.path != ROOT_PATH {
            return Err("aeadloop: not a directory");
        }
        file_index(name)
            .map(|idx| qid_for(ROOT_PATH + 1 + idx as u64))
            .ok_or("aeadloop: no such file")
    }

    fn read(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.reads.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        Ok(self.bytes(qid.path, offset, count))
    }

    fn write(
        &mut self,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        if qid.path == ROOT_PATH {
            return Err("aeadloop: the root is a directory");
        }
        let mut bytes = self
            .overlay
            .get(&qid.path)
            .cloned()
            .unwrap_or_else(|| file_bytes(qid.path, 0, FILE_LEN as u32));
        let start = usize::try_from(offset).map_err(|_| "aeadloop: offset")?;
        if start + data.len() > bytes.len() {
            bytes.resize(start + data.len(), 0);
        }
        bytes[start..start + data.len()].copy_from_slice(data);
        self.overlay.insert(qid.path, bytes);
        Ok(data.len() as u32)
    }

    fn sync(&mut self, _qid: &Qid) -> core::result::Result<(), &'static str> {
        Err("aeadloop: sync unsupported: not implemented")
    }
}

/// The server end of the loopback: the real `FidTable`, the real `Session`,
/// and the plain-handshake state, all behind one ranked `Lock` (DevTop).
struct LoopServer {
    link: Arc<LoopLink>,
    handshake: Option<Handshake>,
    session: Option<Session>,
    secret: Key,
    config: TransportConfig,
    feature_policy: ServerFeaturePolicy,
    negotiated_features: FeatureMask,
    table: Arc<FidTable>,
    client_id: u32,
    vfs: LoopVfs,
    streams: StreamEngine,
}

impl LoopServer {
    fn new(
        link: Arc<LoopLink>,
        table: Arc<FidTable>,
        client_id: u32,
        secret: Key,
        reads: alloc::sync::Arc<core::sync::atomic::AtomicU64>,
    ) -> LoopServer {
        let config = TransportConfig { msize: MSIZE, datagram_mesh: false, ..TransportConfig::default() };
        LoopServer {
            link,
            handshake: Some(Handshake::new(Role::Server, config)),
            session: None,
            secret,
            config,
            feature_policy: ServerFeaturePolicy::current(),
            negotiated_features: 0,
            table,
            client_id,
            vfs: LoopVfs::new(reads),
            streams: StreamEngine::new(MSIZE),
        }
    }

    /// Answer one plain-framed client message during negotiation (Tversion,
    /// Tauth, the afid Twrite/Tread); the Tread finishes the server handshake.
    fn receive_plain(&mut self, frame: &[u8]) -> Result<()> {
        if frame.len() < 7 {
            return Err("aeadloop: runt plain client frame");
        }
        let typ = frame[4];
        let tag = u16::from_le_bytes([frame[5], frame[6]]);
        if typ == wire::TVERSION {
            let Msg::Tversion { msize: offer, feature_mask, .. } =
                msg::decode_body(typ, &frame[7..])?
            else {
                return Err("aeadloop: malformed Tversion");
            };
            let answer = offer.min(MSIZE);
            self.config.msize = answer;
            self.streams = StreamEngine::new(answer);
            self.handshake = Some(Handshake::new(Role::Server, self.config));
            self.absorb(frame);
            let reply_mask = feature_mask
                .map(|client_offer| self.feature_policy.negotiate(client_offer));
            self.negotiated_features = reply_mask.unwrap_or(0);
            let body = encoded_body(&Msg::Rversion {
                msize: answer,
                version: chan::VERSION_AEAD.to_vec(),
                epoch: Some(self.table.epoch()),
                feature_mask: reply_mask,
            })?;
            let reply = plain_frame(wire::RVERSION, tag, &body);
            self.absorb(&reply);
            self.link.push(false, &reply);
            return Ok(());
        }
        self.absorb(frame);
        let reply = match typ {
            wire::TAUTH => plain_frame(
                wire::RAUTH,
                tag,
                &encoded_body(&Msg::Rauth {
                    aqid: Qid { path: 0, vers: 0, typ: 0 },
                })?,
            ),
            wire::TWRITE => {
                let Msg::Twrite { data, .. } = msg::decode_body(typ, &frame[7..])? else {
                    return Err("aeadloop: malformed afid Twrite");
                };
                plain_frame(
                    wire::RWRITE,
                    tag,
                    &encoded_body(&Msg::Rwrite { count: data.len() as u32 })?,
                )
            }
            wire::TREAD => plain_frame(
                wire::RREAD,
                tag,
                &encoded_body(&Msg::Rread { data: SERVER_EXCHANGE.to_vec() })?,
            ),
            _ => return Err("aeadloop: unexpected plain message"),
        };
        self.absorb(&reply);
        self.link.push(false, &reply);
        if typ == wire::TREAD {
            let handshake = self.handshake.as_mut().ok_or("aeadloop: no running handshake")?;
            let mut session = handshake.finish(self.secret.clone());
            session.set_features(self.negotiated_features);
            self.session = Some(session);
        }
        Ok(())
    }

    fn absorb(&mut self, frame: &[u8]) {
        if let Some(handshake) = &mut self.handshake {
            handshake.absorb_plain(frame);
        }
    }

    /// Open one sealed request from the client-to-server queue and answer it.
    fn handle_one(&mut self) -> Result<()> {
        let opened = self.recv_sealed()?;
        self.serve(opened)
    }

    fn recv_sealed(&mut self) -> Result<Opened> {
        let link = Arc::clone(&self.link);
        let mut prefix = [0u8; 4];
        read_link_exact(&link, false, &mut prefix)?;
        let len = {
            let session = self.session.as_mut().ok_or("aeadloop: no server session")?;
            session.frame_len(&prefix).map_err(|_| "aeadloop: bad sealed frame length")?
        };
        let mut packet = alloc::vec![0u8; len];
        packet[..4].copy_from_slice(&prefix);
        read_link_exact(&link, false, &mut packet[4..])?;
        let (typ, tag, handle, sparse, lease_fence, body) = {
            let session = self.session.as_mut().ok_or("aeadloop: no server session")?;
            let lane = if packet.len() >= 5 && packet[4] == wire::TSTREAM {
                MeshLane::BulkPage
            } else if packet.len() >= 5
                && matches!(
                    packet[4],
                    wire::TACK
                        | wire::RACK
                        | wire::TSYNC
                        | wire::RSYNC
                        | wire::TCOMPOUND
                        | wire::RCOMPOUND
                )
            {
                MeshLane::Metadata
            } else {
                MeshLane::Control
            };
            let verified = session
                .receive_lane(&mut packet, now(), lane)
                .map_err(|_| "aeadloop: server receive failed")?;
            let header = *verified.header();
            let lease_fence = if header.ext_mask != 0 {
                tlv::parse(header.ext_mask, verified.tlvs()).ok().and_then(|exts| exts.lease_fence)
            } else {
                None
            };
            (header.typ, header.tag, header.fid_handle, header.ext_mask & chan::EXT_BULK_LAYOUT != 0,
                lease_fence, verified.body().to_vec())
        };
        let msg = msg::decode_body(typ, &body)?;
        Ok(Opened { msg, tag, handle, sparse, lease_fence })
    }

    fn resolve(&self, handle: &[u8; 8]) -> Result<FidEntry> {
        let parsed = StatefulHandle::from_wire(handle)?;
        self.table.resolve(self.client_id, &parsed)
    }

    /// The synthetic tree's volatility classes: the root and directories
    /// are leased (walk/read may be invalidated), data files are immutable
    /// (they never change, so repeat reads cache indefinitely).
    fn class_for(path: u64) -> VolatilityClass {
        if path == ROOT_PATH {
            VolatilityClass::Leased
        } else if path == ROOT_PATH + DATA_FILES as u64 {
            VolatilityClass::Volatile
        } else {
            VolatilityClass::Immutable
        }
    }

    fn vol_exts(path: u64, granted_mode: u8) -> crate::chan::tlv::Exts<'static> {
        crate::chan::tlv::Exts {
            qid_volatility: Some(QidVolatility {
                class: Self::class_for(path).as_byte(),
                lease_gen: 1,
                granted_mode,
            }),
            ..crate::chan::tlv::Exts::default()
        }
    }

    fn validate_loop_fence(&self, fence: Option<tlv::LeaseFence>) -> bool {
        if self.negotiated_features & FEAT_BURST_FENCED_WRITES == 0 {
            return true;
        }
        fence.is_some_and(|fence| {
            fence.client_id == self.client_id && fence.lease_generation == 1
        })
    }

    fn serve(&mut self, opened: Opened) -> Result<()> {
        if matches!(opened.msg, Msg::Tack | Msg::Rack) {
            return Ok(());
        }
        if let Msg::Tstream {
            fid_handle,
            stream_id,
            flags,
            offset,
            count,
            data,
        } = &opened.msg
        {
            if !data.is_empty() && !self.validate_loop_fence(opened.lease_fence) {
                return self.rerror(opened.tag);
            }
            let source = match self.resolve(&opened.handle) {
                Ok(source) => source,
                Err(_) => return self.rerror(opened.tag),
            };
            let message = Msg::Tstream {
                fid_handle: *fid_handle,
                stream_id: *stream_id,
                flags: *flags,
                offset: *offset,
                count: *count,
                data: data.clone(),
            };
            let volatile = Self::class_for(source.qid_path) == VolatilityClass::Volatile;
            if volatile && opened.sparse {
                return Err("aeadloop: sparse write to volatile stream");
            }
            return match self.streams.serve(&message, qid_for(source.qid_path), &mut self.vfs) {
                Ok(reply) => self.reply_stream(opened.tag, *stream_id, reply, volatile),
                Err(_) => self.rerror(opened.tag),
            };
        }
        match opened.msg {
            Msg::Tattach { fid, .. } => {
                let fresh = self
                    .table
                    .alloc(self.client_id, entry(fid, ROOT_PATH, QTDIR))
                    .map_err(|_| "aeadloop: fid table full on attach")?;
                let token = self.table.reclaim_token(&fresh);
                let mut exts = Self::vol_exts(ROOT_PATH, 0);
                exts.cap_token = Some(&token);
                self.reply_ext(
                    opened.tag,
                    fresh.to_wire(),
                    &Msg::Rattach { qid: qid_for(ROOT_PATH) },
                    exts,
                )
            }
            Msg::Twalk { newfid, wname, .. } => {
                let source = match self.resolve(&opened.handle) {
                    Ok(source) => source,
                    Err(_) => return self.rerror(opened.tag),
                };
                let next_path = if wname.is_empty() {
                    source.qid_path
                } else {
                    if source.qid_path != ROOT_PATH {
                        return self.rerror(opened.tag);
                    }
                    match file_index(&wname[0]) {
                        Some(idx) => ROOT_PATH + 1 + idx as u64,
                        None => return self.rerror(opened.tag),
                    }
                };
                let qid_type = if next_path == ROOT_PATH { QTDIR } else { 0 };
                let fresh = match self.table.alloc(
                    self.client_id,
                    entry(newfid, next_path, qid_type),
                ) {
                    Ok(fresh) => fresh,
                    Err(_) => return self.rerror(opened.tag),
                };
                let wqid = if wname.is_empty() { Vec::new() } else { alloc::vec![qid_for(next_path)] };
                let token = self.table.reclaim_token(&fresh);
                let mut exts = Self::vol_exts(next_path, 1);
                exts.cap_token = Some(&token);
                self.reply_ext(
                    opened.tag,
                    fresh.to_wire(),
                    &Msg::Rwalk { wqid },
                    exts,
                )
            }
            Msg::Topen { mode, .. } => match self.resolve(&opened.handle) {
                Ok(source) => {
                    let granted = if mode & crate::dat::OWRITE as u8 != 0 { 2 } else { 1 };
                    self.reply_ext(
                        opened.tag,
                        opened.handle,
                        &Msg::Ropen { qid: qid_for(source.qid_path), iounit: 0 },
                        Self::vol_exts(source.qid_path, granted),
                    )
                }
                Err(_) => self.rerror(opened.tag),
            },
            Msg::Twrite { offset, data, .. } => {
                if !self.validate_loop_fence(opened.lease_fence) {
                    return self.rerror(opened.tag);
                }
                match self.resolve(&opened.handle) {
                    Ok(source) => match self.vfs.write(&qid_for(source.qid_path), offset, &data) {
                        Ok(count) => self.reply(opened.tag, opened.handle, &Msg::Rwrite { count }),
                        Err(_) => self.rerror(opened.tag),
                    },
                    Err(_) => self.rerror(opened.tag),
                }
            }
            Msg::Tsync { lease_generation } => {
                if self.negotiated_features & FEAT_BURST_FENCED_WRITES != 0
                    && lease_generation != 1
                {
                    return self.rerror(opened.tag);
                }
                match self.resolve(&opened.handle) {
                    Ok(source) => match self.vfs.sync(&qid_for(source.qid_path)) {
                        Ok(()) => self.reply(opened.tag, opened.handle, &Msg::Rsync),
                        Err(_) => self.rerror(opened.tag),
                    },
                    Err(_) => self.rerror(opened.tag),
                }
            }
            Msg::Tread { offset, count, .. } => match self.resolve(&opened.handle) {
                Ok(source) => {
                    let volatile = Self::class_for(source.qid_path) == VolatilityClass::Volatile;
                    let features = self
                        .session
                        .as_ref()
                        .map_or(0, |session| session.features());
                    let sack = features & FEAT_SACK_NACK != 0;
                    let manifest = features & FEAT_PAGE_MANIFEST != 0;
                    let mut cap =
                        wire::data_capacity_with_manifest(self.config.msize, wire::RREAD, volatile, manifest);
                    if sack {
                        cap = cap.saturating_sub(tlv::RECORD_SACK_NACK as u32);
                    }
                    if manifest {
                        cap = cap.min((8 * PAGE_LEN) as u32);
                    }
                    let data = self
                        .vfs
                        .read(&qid_for(source.qid_path), offset, count.min(cap))
                        .unwrap_or_default();
                    let lane = if !volatile && !data.is_empty()
                        && offset.is_multiple_of(PAGE_LEN as u64) && count >= PAGE_LEN as u32
                    {
                        MeshLane::BulkPage
                    } else {
                        MeshLane::Control
                    };
                    self.reply_data(opened.tag, opened.handle, &Msg::Rread { data }, source.qid_path, lane)
                }
                Err(_) => self.rerror(opened.tag),
            },
            Msg::Tstat { .. } => match self.resolve(&opened.handle) {
                Ok(source) => {
                    let record = if source.qid_path == ROOT_PATH {
                        Some(stat_record(ROOT_PATH, b"#M"))
                    } else {
                        source
                            .qid_path
                            .checked_sub(ROOT_PATH + 1)
                            .map(|idx| idx as usize)
                            .filter(|idx| *idx < DATA_FILES)
                            .map(|idx| stat_record(source.qid_path, FILE_NAMES[idx]))
                    };
                    match record {
                        Some(stat) => self.reply(opened.tag, opened.handle, &Msg::Rstat { stat }),
                        None => self.rerror(opened.tag),
                    }
                }
                Err(_) => self.rerror(opened.tag),
            },
            Msg::Treclaim { old_handle, target_epoch, client_token } => {
                let parsed = match StatefulHandle::from_wire(&old_handle) {
                    Ok(parsed) => parsed,
                    Err(_) => return self.rerror(opened.tag),
                };
                match self.table.reclaim(self.client_id, &parsed, target_epoch, &client_token) {
                    Ok(fresh) => self.reply(
                        opened.tag,
                        [0u8; 8],
                        &Msg::Rreclaim { new_handle: fresh.to_wire(), recovery_status: 0 },
                    ),
                    Err(_) => self.reply(
                        opened.tag,
                        [0u8; 8],
                        &Msg::Rreclaim { new_handle: [0u8; 8], recovery_status: 1 },
                    ),
                }
            }
            Msg::Tclunk { .. } => {
                let parsed = match StatefulHandle::from_wire(&opened.handle) {
                    Ok(parsed) => parsed,
                    Err(_) => return self.rerror(opened.tag),
                };
                if self.table.clunk(self.client_id, &parsed).is_err() {
                    return self.rerror(opened.tag);
                }
                self.reply(opened.tag, [0u8; 8], &Msg::Rclunk)
            }
            _ => self.rerror(opened.tag),
        }
    }

    /// Volatile replies carry the class TLV and are never staging candidates.
    fn reply_data(&mut self, tag: u16, handle: [u8; 8], message: &Msg, path: u64, lane: MeshLane) -> Result<()> {
        let volatile = Self::class_for(path) == VolatilityClass::Volatile;
        let body = encoded_body(message)?;
        let exts = if volatile {
            Self::vol_exts(path, 1)
        } else {
            crate::chan::tlv::Exts::default()
        };
        let typ = msg::opcode(message);
        let packet = {
            let session = self.session.as_mut().ok_or("aeadloop: no server session")?;
            session
                .seal_lane(lane, typ, tag, handle, &exts, &body, now())
                .map_err(|_| "aeadloop: server seal failed")?
        };
        self.link.push(false, &packet);
        Ok(())
    }

    /// Seal one `Rstream` on the BulkPage lane with its credit window in
    /// `EXT_STREAM_PRIO` (the same shape the export session emits).
    fn reply_stream(&mut self, tag: u16, stream_id: u32, reply: StreamReply, volatile: bool) -> Result<()> {
        let credit = reply.credit;
        let message = Msg::Rstream {
            stream_id,
            chunk_seq: reply.committed,
            data: reply.data,
        };
        let body = encoded_body(&message)?;
        let exts = crate::chan::tlv::Exts {
            stream_prio: Some((2u32 << 30) | credit),
            qid_volatility: volatile.then_some(QidVolatility {
                class: 0x80,
                lease_gen: 0,
                granted_mode: 0,
            }),
            ..crate::chan::tlv::Exts::default()
        };
        let packet = {
            let session = self.session.as_mut().ok_or("aeadloop: no server session")?;
            session
                .seal_lane(MeshLane::BulkPage, wire::RSTREAM, tag, [0u8; 8], &exts, &body, now())
                .map_err(|_| "aeadloop: server stream seal failed")?
        };
        self.link.push(false, &packet);
        Ok(())
    }

    fn rerror(&mut self, tag: u16) -> Result<()> {
        self.reply(
            tag,
            [0u8; 8],
            &Msg::Rerror { ename: b"aeadloop: request refused".to_vec() },
        )
    }

    fn reply(&mut self, tag: u16, handle: [u8; 8], message: &Msg) -> Result<()> {
        self.reply_ext(tag, handle, message, crate::chan::tlv::Exts::default())
    }

    fn reply_ext(
        &mut self,
        tag: u16,
        handle: [u8; 8],
        message: &Msg,
        exts: crate::chan::tlv::Exts<'_>,
    ) -> Result<()> {
        let body = encoded_body(message)?;
        let typ = msg::opcode(message);
        let packet = {
            let session = self.session.as_mut().ok_or("aeadloop: no server session")?;
            let lane = if matches!(typ, wire::RSYNC | wire::RCOMPOUND) {
                MeshLane::Metadata
            } else {
                MeshLane::Control
            };
            session
                .seal_lane(lane, typ, tag, handle, &exts, &body, now())
                .map_err(|_| "aeadloop: server seal failed")?
        };
        self.link.push(false, &packet);
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The raw duplex MntIo (used for negotiation and for the sealed adapters)
// ---------------------------------------------------------------------------

/// The raw in-kernel `MntIo` half over [`LoopLink`].  A write pushes the whole
/// message onto the client-to-server queue and drives the server
/// synchronously (the loopback's coroutine shape); a read drains the
/// server-to-client queue.
struct LoopMntIo {
    link: Arc<LoopLink>,
    server: Arc<Lock<LoopServer>>,
}

impl MntIo for LoopMntIo {
    fn supports_readv(&self) -> bool {
        true
    }

    fn readv_deadline(&mut self, bufs: &mut [&mut [u8]], _timeout_ms: u64) -> Result<u64> {
        let node = LockNode::new();
        let mut queue = self.link.s2c.lock(&node);
        let before = queue.len();
        for dst in bufs {
            let n = dst.len().min(queue.len());
            for (byte, src) in dst.iter_mut().zip(queue.drain(..n)) {
                *byte = src;
            }
            if queue.is_empty() {
                break;
            }
        }
        Ok((before - queue.len()) as u64)
    }

    fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
        let node = LockNode::new();
        let mut server = self.server.lock(&node);
        if server.session.is_some() {
            // Sealed: the packet must enter the server's framed queue.
            self.link.push(true, buf);
            server.handle_one()?;
        } else {
            // Plain negotiation: the frame is handled in place, never queued
            // (queueing it would desynchronise the sealed stream, which reads
            // whole sealed frames off the same queue).
            server.receive_plain(buf)?;
        }
        Ok(buf.len() as u64)
    }

    fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
        Ok(self.link.drain(true, buf) as u64)
    }

    fn poll_idle(&mut self) -> Result<bool> {
        let node = LockNode::new();
        Ok(!self.link.s2c.lock(&node).is_empty())
    }
}

// ---------------------------------------------------------------------------
// The client sealed adapter: plaintext Mnt <-> sealed 9P2000.aead
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct PendingNewFid {
    fid: u32,
    /// `None` for `Tattach`; `Some(nwname)` for `Twalk`.
    expected_walks: Option<u16>,
    /// `Some(num_ops)` for a handle-producing `Tcompound` reply.
    compound_ops: Option<u16>,
}

impl PendingNewFid {
    fn succeeded(self, message: &Msg) -> bool {
        match (self.expected_walks, self.compound_ops, message) {
            (_, Some(num_ops), Msg::Rcompound { num_completed, status, .. }) => {
                *status == 0 && *num_completed == num_ops
            }
            (None, None, Msg::Rattach { .. }) => true,
            (Some(nwname), None, Msg::Rwalk { wqid }) => wqid.len() == nwname as usize,
            _ => false,
        }
    }
}

#[derive(Clone)]
struct PendingPage {
    tag: u16,
    generation: u32,
    handle: Option<[u8; 8]>,
    first: usize,
    pager: Arc<dyn BulkPagePager>,
    done: Arc<SealedReadDone>,
}

enum Reply {
    Plain(Vec<u8>),
    Rekey(u16, Msg),
    Cancelled,
}

enum ReplySession<'a> {
    Reader(&'a Lock<Session>),
    Pump(&'a mut Session),
}

impl ReplySession<'_> {
    fn with<T>(&mut self, f: impl FnOnce(&mut Session) -> T) -> T {
        match self {
            Self::Reader(lock) => f(&mut lock.lock(&LockNode::new())),
            Self::Pump(session) => f(session),
        }
    }
}

struct PendingStreamRead {
    fid: u32,
    id: u32,
    count: usize,
}

/// The client's sealed state: the real `Session`, the client-fid to
/// server-handle map, the tags awaiting a new-fid reply, the raw link halves
/// the live re-key pump drives, and the factotum seam for each exchange.
pub(crate) struct ClientSealed {
    attach_cap: Lock<Option<zeroize::Zeroizing<[u8; 32]>>>,
    session: Lock<Session>,
    handles: Lock<Vec<(u32, [u8; 8])>>,
    pending: Lock<Vec<(u16, PendingNewFid)>>,
    raw_w: Lock<Arc<Lock<Box<dyn MntIo>>>>,
    raw_r: Lock<Arc<Lock<Box<dyn MntIo>>>>,
    exchange: Lock<Option<Box<dyn FactotumRpcChan>>>,
    plain: Lock<VecDeque<u8>>,
    extensions: Lock<VecDeque<tlv::WireExtensions>>,
    stream_credit: Lock<BTreeMap<u32, u32>>,
    stream_reads: Lock<BTreeMap<u16, PendingStreamRead>>,
    stream_marks: Lock<BTreeMap<u32, u32>>,
    volatility: Option<Arc<Volatility>>,
    pending_fid: Lock<Vec<(u16, u32)>>,
    tokens: Lock<Vec<(u32, [u8; 32])>>,
    sealed_reads: Lock<Vec<PendingPage>>,
    routes: Lock<Option<RouteTable>>,
    markers: core::sync::atomic::AtomicU32,
    me: Lock<Weak<ClientSealed>>,
}

impl ClientSealed {
    fn new(
        session: Session,
        exchange: Option<Box<dyn FactotumRpcChan>>,
        raw_w: Arc<Lock<Box<dyn MntIo>>>,
        raw_r: Arc<Lock<Box<dyn MntIo>>>,
        volatility: Option<Arc<Volatility>>,
    ) -> ClientSealed {
        ClientSealed {
            attach_cap: Lock::new("aeadloop-client-attach-cap", None),
            session: Lock::new("aeadloop-client-session", session),
            handles: Lock::new("aeadloop-client-handles", Vec::new()),
            pending: Lock::new("aeadloop-client-pending", Vec::new()),
            raw_w: Lock::new("aeadloop-client-raw-w", raw_w),
            raw_r: Lock::new("aeadloop-client-raw-r", raw_r),
            exchange: Lock::new("aeadloop-client-exchange", exchange),
            plain: Lock::new("aeadloop-client-plain", VecDeque::new()),
            extensions: Lock::new("aeadloop-client-extensions", VecDeque::new()),
            stream_credit: Lock::new("aeadloop-client-credit", BTreeMap::new()),
            stream_reads: Lock::new("aeadloop-client-stream-reads", BTreeMap::new()),
            stream_marks: Lock::new("aeadloop-client-marks", BTreeMap::new()),
            volatility,
            pending_fid: Lock::new("aeadloop-client-fid", Vec::new()),
            tokens: Lock::new("aeadloop-client-tokens", Vec::new()),
            sealed_reads: Lock::new("aeadloop-client-sealed-reads", Vec::new()),
            routes: Lock::new("aeadloop-client-routes", None),
            markers: core::sync::atomic::AtomicU32::new(0),
            me: Lock::new("aeadloop-client-me", Weak::new()),
        }
    }

    fn attach_cap(&self) -> Option<[u8; 32]> {
        let node = LockNode::new();
        self.attach_cap.lock(&node).as_ref().map(|token| **token)
    }

    fn set_attach_cap(&self, token: [u8; 32]) {
        let node = LockNode::new();
        *self.attach_cap.lock(&node) = Some(zeroize::Zeroizing::new(token));
    }

    fn enable_multipath_routes(
        &self,
        local_node: [u8; 16],
        peer_node: [u8; 16],
        endpoints: &[Endpoint],
    ) -> bool {
        let table = RouteTable::new(local_node, peer_node, endpoints);
        let active =
            local_node != [0u8; 16] && peer_node != [0u8; 16] && table.route_count() > 0;
        let node = LockNode::new();
        let mut routes = self.routes.lock(&node);
        *routes = if active { Some(table) } else { None };
        self.markers.store(0, core::sync::atomic::Ordering::Relaxed);
        active
    }

    fn emit_send_markers(&self, affinity: Option<(AffinityKey, u8)>, non_bulk_primary: bool) {
        let mut lines = Vec::new();
        {
            let node = LockNode::new();
            let routes = self.routes.lock(&node);
            let Some(table) = routes.as_ref() else { return };
            let infos = table.routes();
            let route0 = infos.iter().find(|r| r.id == 0).map(|r| r.counters.sent).unwrap_or(0);
            let route1 = infos.iter().find(|r| r.id == 1).map(|r| r.counters.sent).unwrap_or(0);
            let mut flags = self.markers.load(core::sync::atomic::Ordering::Relaxed);
            if let Some((key, route)) = affinity {
                if flags & 1 == 0 && route0 > 0 && route1 > 0 {
                    flags |= 1;
                    lines.push(alloc::format!(
                        "mesh: multipath round-robin route0={} route1={}",
                        route0,
                        route1
                    ));
                }
                if flags & 2 == 0 && flags & 1 != 0 {
                    flags |= 2;
                    let id = match key {
                        AffinityKey::Stream(id) => id,
                        AffinityKey::Rpc(tag) => u32::from(tag),
                    };
                    lines.push(alloc::format!(
                        "mesh: multipath affinity stream={} route={}",
                        id,
                        route
                    ));
                }
            }
            if non_bulk_primary && flags & 4 != 0 && flags & 8 == 0 {
                flags |= 8;
                lines.push(alloc::string::String::from(
                    "mesh: multipath metadata-control primary",
                ));
            }
            self.markers.store(flags, core::sync::atomic::Ordering::Relaxed);
        }
        for line in lines {
            crate::println!("{}", line);
        }
    }

    fn emit_failover_marker(&self, old: u8, new: u8) {
        let mut line = None;
        let flags = self.markers.load(core::sync::atomic::Ordering::Relaxed);
        if flags & 4 == 0 {
            self.markers.store(flags | 4, core::sync::atomic::Ordering::Relaxed);
            line = Some(alloc::format!(
                "mesh: multipath failover route={}->{} inner=identical",
                old,
                new
            ));
        }
        if let Some(line) = line {
            crate::println!("{}", line);
        }
    }

    fn routes_enabled(&self) -> bool {
        let node = LockNode::new();
        self.routes.lock(&node).is_some()
    }

    fn multipath_negotiated(&self) -> bool {
        let node = LockNode::new();
        self.session.lock(&node).features() & FEAT_MULTIPATH != 0
    }

    fn note_inbound(&self, src: Endpoint, now: u64) {
        let retained = {
            let node = LockNode::new();
            self.session.lock(&node).retained_seqs()
        };
        let node = LockNode::new();
        let mut routes = self.routes.lock(&node);
        if let Some(table) = routes.as_mut() {
            let _ = table.admit_authenticated(src, now);
            table.reconcile_retired(&retained, now);
        }
    }

    fn route_infos(&self) -> Vec<RouteInfo> {
        if !self.multipath_negotiated() {
            return Vec::new();
        }
        let node = LockNode::new();
        self.routes
            .lock(&node)
            .as_ref()
            .map(RouteTable::routes)
            .unwrap_or_default()
    }

    fn route_epoch(&self) -> u16 {
        if !self.multipath_negotiated() {
            return 0;
        }
        let node = LockNode::new();
        self.routes
            .lock(&node)
            .as_ref()
            .map(RouteTable::route_epoch)
            .unwrap_or(0)
    }

    fn page_aligned(&self, fid: u32) -> bool {
        self.volatility.as_ref().is_none_or(|view| view.page_aligned(fid))
    }

    fn handle_for(&self, fid: u32) -> [u8; 8] {
        let node = LockNode::new();
        let guard = self.handles.lock(&node);
        guard
            .iter()
            .find(|(key, _)| *key == fid)
            .map(|(_, handle)| *handle)
            .unwrap_or([0u8; 8])
    }

    fn record_pending(&self, tag: u16, entry: PendingNewFid) {
        let node = LockNode::new();
        self.pending.lock(&node).push((tag, entry));
    }

    fn take_pending(&self, tag: u16) -> Option<PendingNewFid> {
        let node = LockNode::new();
        let mut guard = self.pending.lock(&node);
        let pos = guard.iter().position(|(pending, _)| *pending == tag)?;
        Some(guard.remove(pos).1)
    }

    fn record_pending_fid(&self, tag: u16, fid: u32) {
        let node = LockNode::new();
        self.pending_fid.lock(&node).push((tag, fid));
    }

    fn peek_pending(&self, tag: u16) -> Option<PendingNewFid> {
        let node = LockNode::new();
        self.pending
            .lock(&node)
            .iter()
            .find(|(pending, _)| *pending == tag)
            .map(|(_, entry)| *entry)
    }

    fn peek_pending_fid(&self, tag: u16) -> Option<u32> {
        let node = LockNode::new();
        self.pending_fid
            .lock(&node)
            .iter()
            .find(|(pending, _)| *pending == tag)
            .map(|(_, fid)| *fid)
    }

    fn take_pending_fid(&self, tag: u16) -> Option<u32> {
        let node = LockNode::new();
        let mut guard = self.pending_fid.lock(&node);
        let pos = guard.iter().position(|(pending, _)| *pending == tag)?;
        Some(guard.remove(pos).1)
    }

    fn pending_page(&self, tag: u16) -> Option<PendingPage> {
        let node = LockNode::new();
        self.sealed_reads.lock(&node).iter().find(|read| read.tag == tag).cloned()
    }

    fn claim_page(&self, read: &PendingPage) -> bool {
        let node = LockNode::new();
        let mut guard = self.sealed_reads.lock(&node);
        let Some(pos) = guard.iter().position(|r| Arc::ptr_eq(&r.done, &read.done)) else {
            return false;
        };
        guard.swap_remove(pos);
        true
    }

    /// Record a reply's qid, `EXT_QID_VOLATILITY` class, and `EXT_CAP_TOKEN`
    /// for its fid when the reply actually created/opened the fid.
    fn record_meta(&self, typ: u8, tag: u16, body: &[u8], ext_mask: u16, tlvs: &[u8]) {
        let Ok(message) = msg::decode_body(typ, body) else { return };
        let fid = if let Some(entry) = self.peek_pending(tag) {
            if !entry.succeeded(&message) {
                return;
            }
            entry.fid
        } else if let Some(fid) = self.peek_pending_fid(tag) {
            if !matches!(message, Msg::Ropen { .. } | Msg::Rcreate { .. }) {
                return;
            }
            fid
        } else {
            return;
        };
        let qid = match &message {
            Msg::Rwalk { wqid } => wqid.last().copied(),
            Msg::Ropen { qid, .. } => Some(*qid),
            Msg::Rcreate { qid, .. } => Some(*qid),
            Msg::Rattach { qid } => Some(*qid),
            Msg::Rcompound { result_stream, .. } => {
                crate::devmnt::compound_result_qid(result_stream)
            }
            _ => None,
        };
        if let Some(volatility) = &self.volatility
            && let Some(qid) = qid
        {
            volatility.note_fid(fid, qid.path);
        }
        let Ok(exts) = tlv::parse(ext_mask, tlvs) else { return };
        if let Some(volatility) = &self.volatility
            && let Some(value) = exts.qid_volatility
        {
            volatility.set_fid_lease(fid, value.class, value.lease_gen, value.granted_mode);
        }
        if let Some(token) = exts.cap_token {
            self.set_token(fid, *token);
        }
        if matches!(message, Msg::Ropen { .. } | Msg::Rcreate { .. }) {
            let node = LockNode::new();
            let mut marks = self.stream_marks.lock(&node);
            if let Some(prio) = exts.stream_prio {
                marks.insert(fid, prio & 0x3fff_ffff);
            } else {
                marks.remove(&fid);
            }
        }
    }

    fn push_extensions(&self, mask: u16, tlvs: &[u8]) {
        let extensions = tlv::WireExtensions { mask, tlvs: tlvs.to_vec() };
        let node = LockNode::new();
        self.extensions.lock(&node).push_back(extensions);
    }

    fn take_extensions(&self) -> Option<tlv::WireExtensions> {
        let node = LockNode::new();
        self.extensions.lock(&node).pop_front()
    }

    fn set_token(&self, fid: u32, token: [u8; 32]) {
        let node = LockNode::new();
        let mut guard = self.tokens.lock(&node);
        if let Some(slot) = guard.iter_mut().find(|(key, _)| *key == fid) {
            slot.1 = token;
        } else {
            guard.push((fid, token));
        }
    }

    fn token_for(&self, fid: u32) -> Option<[u8; 32]> {
        let node = LockNode::new();
        self.tokens
            .lock(&node)
            .iter()
            .find(|(key, _)| *key == fid)
            .map(|(_, token)| *token)
    }

    fn set_handle(&self, fid: u32, handle: [u8; 8]) {
        let node = LockNode::new();
        let mut guard = self.handles.lock(&node);
        if let Some(slot) = guard.iter_mut().find(|(key, _)| *key == fid) {
            slot.1 = handle;
        } else {
            guard.push((fid, handle));
        }
    }

    /// Record the `EXT_STREAM_PRIO` window an `Rstream` reply advertised.
    fn record_credit(&self, typ: u8, body: &[u8], ext_mask: u16, tlvs: &[u8]) {
        if typ != wire::RSTREAM || body.len() < 4 {
            return;
        }
        let Ok(exts) = tlv::parse(ext_mask, tlvs) else { return };
        let stream_id = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
        let node = LockNode::new();
        let mut windows = self.stream_credit.lock(&node);
        if let Some(prio) = exts.stream_prio {
            windows.insert(stream_id, prio & 0x3fff_ffff);
        } else {
            windows.remove(&stream_id);
        }
    }

    /// Reconstruct the plaintext frame a base `Mnt` expects and record a
    /// new-fid reply's server handle.  Shared by the ordinary reader and the
    /// re-key pump (which must route ordinary replies, not drop them).
    fn absorb_frame(&self, typ: u8, tag: u16, handle: [u8; 8], body: &[u8]) -> Result<Vec<u8>> {
        let pending = self.take_pending(tag);
        let _ = self.take_pending_fid(tag);
        let message = msg::decode_body(typ, body)?;
        if let Some(entry) = pending
            && entry.succeeded(&message)
        {
            self.set_handle(entry.fid, handle);
        }
        Ok(plain_frame(typ, tag, body))
    }

    fn read_reply(&self, io: &mut dyn MntIo, mut rx: ReplySession<'_>, timeout: u64) -> Result<Reply> {
        let mut fixed = [0u8; chan::MIN_PACKET_LEN];
        // A timeout before byte zero leaves the stream at a message boundary.
        let got = io.read_deadline(&mut fixed[..4], timeout)? as usize;
        let result = if (1..=4).contains(&got) {
            read_exact_deadline(io, &mut fixed[got..4], timeout)
                .and_then(|()| self.receive_reply(io, &mut rx, timeout, fixed))
        } else {
            Err("aeadloop: invalid sealed read or EOF")
        };
        if result.is_err() {
            rx.with(Session::teardown);
        }
        result
    }

    fn receive_reply(
        &self, io: &mut dyn MntIo, rx: &mut ReplySession<'_>, timeout: u64,
        mut fixed: [u8; chan::MIN_PACKET_LEN],
    ) -> Result<Reply> {
        let size = rx.with(|s| s.frame_len(fixed[..4].try_into().unwrap()))
            .map_err(|_| "aeadloop: bad sealed reply length")?;
        read_exact_deadline(io, &mut fixed[4..chan::HEADER_LEN], timeout)?;
        let raw = wire::Header::decode(fixed[..chan::HEADER_LEN].try_into().unwrap());
        let features = rx.with(|session| session.features());
        wire::check_header_with_features(&raw, size, features)?;
        let mut extended;
        let control = if raw.ext_len == 0 {
            &mut fixed[..]
        } else {
            extended = alloc::vec![0; chan::MIN_PACKET_LEN + usize::from(raw.ext_len)];
            #[cfg(test)]
            crate::pager_bridge::ingress_meter::record(extended.capacity(), 0);
            extended[..chan::HEADER_LEN].copy_from_slice(&fixed[..chan::HEADER_LEN]);
            &mut extended[..]
        };
        read_exact_deadline(io, &mut control[chan::HEADER_LEN..], timeout)?;
        let (lane, header, body_len) = rx.with(|s| s.reply_header(control, now()))
            .map_err(|_| "aeadloop: bad sealed reply header")?;
        let tag = header.tag;
        let pending = self.pending_page(tag);
        let stage = pending.is_some() && header.typ == wire::RREAD
            && wire::FrameFlags::is_page_aligned(header.flags);
        let staged_reply = || Reply::Plain(plain_frame(wire::RREAD, tag, &0u32.to_le_bytes()));
        if let Some(read) = &pending && stage {
            let len = body_len.checked_sub(4).ok_or("aeadloop: missing Rread prefix")?;
            if lane != MeshLane::BulkPage || !read.done.accepts(len)
                || header.flags & wire::FrameFlags::REKEY_EXCHANGE != 0
                || read.handle != Some(header.fid_handle) || read.generation != rx.with(|s| s.recv_generation())
            {
                return Err("aeadloop: sealed Rread outside registered batch");
            }
            // Only a single page has a private receive slot; larger batches use stage_bulk.
            if read.done.requested_bytes() == PAGE_LEN && io.supports_readv() {
                let direct_manifest = if header.ext_mask & chan::EXT_PAGE_MANIFEST != 0 {
                    if rx.with(|s| s.features()) & FEAT_PAGE_MANIFEST == 0 {
                        return Err("aeadloop: page manifest without negotiated feature");
                    }
                    let tlv_end = chan::HEADER_LEN + usize::from(header.ext_len);
                    let exts = chan::tlv::parse(
                        header.ext_mask,
                        control.get(chan::HEADER_LEN..tlv_end).unwrap_or(&[]),
                    )
                    .map_err(|_| "aeadloop: bad sealed page manifest")?;
                    Some(exts.page_manifest.ok_or("aeadloop: missing sealed page manifest")?)
                } else {
                    None
                };
                let mut claimed = None;
                let result = read.pager.receive_page_with_manifest(
                    read.first,
                    direct_manifest.as_ref(),
                    &mut |frame| {
                    let mut count = [0; 4];
                    let mut trailer = [0; chan::PAYLOAD_MAC_LEN];
                    let data = &mut frame[..len];
                    readv_exact(io, &mut [&mut count, data, &mut trailer], timeout)?;
                    rx.with(|session| {
                        let page = session.open_page(control, count, data, &trailer, now())
                            .map_err(|_| "aeadloop: bad sealed page")?;
                        claimed = Some(self.claim_page(read));
                        if claimed == Some(false) || page.generation != read.generation {
                            return Err("aeadloop: sealed read cancelled");
                        }
                        Ok(page)
                    })
                },
                );
                if let Some(result) = result {
                    match claimed {
                        None => {
                            return Err(result
                                .err()
                                .unwrap_or("aeadloop: incomplete page ingress"));
                        }
                        Some(false) => return Ok(Reply::Cancelled),
                        Some(true) => read.done.complete(result),
                    }
                    let tlv_end = chan::HEADER_LEN + usize::from(header.ext_len);
                    self.push_extensions(
                        header.ext_mask,
                        control.get(chan::HEADER_LEN..tlv_end).unwrap_or(&[]),
                    );
                    return Ok(staged_reply());
                }
            }
        }

        let mut packet = alloc::vec![0; size];
        #[cfg(test)]
        crate::pager_bridge::ingress_meter::record(packet.capacity(), 0);
        packet[..control.len()].copy_from_slice(control);
        read_exact_deadline(io, &mut packet[control.len()..], timeout)?;
        let verified = rx.with(|session| {
            let packet = wire::Unverified::new(&mut packet, session.msize())?;
            let features = session.features();
            let verified = if features & FEAT_SACK_NACK != 0 && lane == MeshLane::BulkPage {
                match session.open_lane_lossy_detailed(lane, packet, now(), !stage) {
                    Ok(verified) => verified,
                    Err(_) => return Ok(None),
                }
            } else {
                session.open_lane(lane, packet, now(), !stage)
                    .map_err(|_| "aeadloop: client receive failed")?
            };
            if session.sparse_bulk_enabled() && matches!(header.typ, wire::RSTREAM | wire::RERROR) {
                let read = self.stream_reads.lock(&LockNode::new()).remove(&tag);
                if header.ext_mask & chan::EXT_BULK_LAYOUT != 0 {
                    let read = read.ok_or("aeadloop: sparse data without a stream read")?;
                    let body = verified.body();
                    if body[..4] != read.id.to_le_bytes() || body.len() - 16 > read.count
                        || !self.page_aligned(read.fid)
                    {
                        return Err("aeadloop: sparse reply outside requested stream");
                    }
                }
            }
            if let Some(read) = pending {
                if !self.claim_page(&read) {
                    return Ok(None);
                }
                let result = if stage && session.recv_generation() == read.generation {
                    read.pager.stage_bulk(session, &verified, verified.body(), read.first)
                } else {
                    Err("aeadloop: expected a matching sealed Rread")
                };
                read.done.complete(result);
            }
            Ok(Some(verified))
        })?;
        let Some(verified) = verified else { return Ok(Reply::Cancelled) };
        if stage {
            self.push_extensions(verified.header().ext_mask, verified.tlvs());
            return Ok(staged_reply());
        }
        let body = verified.body();
        if matches!(header.typ, wire::TACK | wire::RACK) {
            let message = msg::decode_body(header.typ, body)?;
            if !matches!(message, Msg::Tack | Msg::Rack) {
                return Err("aeadloop: malformed standalone ACK body");
            }
            return Ok(Reply::Cancelled);
        }
        self.record_credit(header.typ, body, header.ext_mask, verified.tlvs());
        self.record_meta(header.typ, tag, body, header.ext_mask, verified.tlvs());
        if matches!(rx, ReplySession::Pump(_)) {
            let message = msg::decode_body(header.typ, body)?;
            if is_rekey_traffic(tag, &message) {
                return Ok(Reply::Rekey(tag, message));
            }
        }
        let extensions_mask = verified.header().ext_mask;
        let extensions_tlvs = verified.tlvs();
        let frame = self.absorb_frame(header.typ, tag, header.fid_handle, body)?;
        self.push_extensions(extensions_mask, extensions_tlvs);
        Ok(Reply::Plain(frame))
    }

    /// Read one sealed frame.  Re-key traffic is returned to the pump; an
    /// ordinary reply is reconstructed and handed to `on_plain`.
    fn read_rekey_message(
        &self,
        io: &mut dyn MntIo,
        session: &mut Session,
        on_plain: &mut dyn FnMut(Vec<u8>),
    ) -> Result<(u16, Msg)> {
        loop {
            match self.read_reply(io, ReplySession::Pump(session), 0)? {
                Reply::Plain(frame) => on_plain(frame),
                Reply::Rekey(tag, message) => return Ok((tag, message)),
                Reply::Cancelled => continue,
            }
        }
    }
}

impl ClientSealed {
    fn settle_self(self: &Arc<Self>) {
        let node = LockNode::new();
        *self.me.lock(&node) = Arc::downgrade(self);
    }

    fn from_weak(&self) -> Option<Arc<ClientSealed>> {
        let node = LockNode::new();
        self.me.lock(&node).upgrade()
    }
}

impl SealedTransport for ClientSealed {
    fn fence(&self) -> Result<()> {
        let old_r = {
            let node = LockNode::new();
            Arc::clone(&*self.raw_r.lock(&node))
        };
        let old_w = {
            let node = LockNode::new();
            Arc::clone(&*self.raw_w.lock(&node))
        };
        {
            let node = LockNode::new();
            old_r.lock(&node).close_chan();
        }
        if !Arc::ptr_eq(&old_r, &old_w) {
            let node = LockNode::new();
            old_w.lock(&node).close_chan();
        }
        Ok(())
    }

    fn set_attach_token(&self, token: [u8; 32]) {
        ClientSealed::set_attach_cap(self, token);
    }

    fn swap_transport(
        &self,
        session: Session,
        raw_r: Arc<Lock<Box<dyn MntIo>>>,
        raw_w: Arc<Lock<Box<dyn MntIo>>>,
    ) -> Result<()> {
        if session.features() & FEAT_MULTIPATH != 0 && !session.datagram_mesh() {
            return Err("aeadloop: multipath requires explicit datagram transport");
        }
        {
            let node = LockNode::new();
            let mut current = self.session.lock(&node);
            if session.msize() != current.msize() {
                return Err("aeadloop: rebind changed negotiated msize");
            }
            if current.features() & FEAT_MULTIPATH != 0
                && session.features() & FEAT_MULTIPATH == 0
            {
                return Err("aeadloop: rebind downgraded multipath");
            }
            *current = session;
        }
        {
            let node = LockNode::new();
            *self.raw_r.lock(&node) = raw_r;
        }
        {
            let node = LockNode::new();
            *self.raw_w.lock(&node) = raw_w;
        }
        // A fresh link starts with no half-read plaintext and no pending
        // tag/owner: every old rpc was answered or failed with the drop.
        {
            let node = LockNode::new();
            self.plain.lock(&node).clear();
        }
        {
            let node = LockNode::new();
            self.extensions.lock(&node).clear();
        }
        {
            let node = LockNode::new();
            self.pending.lock(&node).clear();
        }
        {
            let node = LockNode::new();
            self.pending_fid.lock(&node).clear();
        }
        self.stream_reads.lock(&LockNode::new()).clear();
        {
            let node = LockNode::new();
            self.sealed_reads.lock(&node).clear();
        }
        Ok(())
    }

    fn sealed_reader(&self, raw_r: Arc<Lock<Box<dyn MntIo>>>) -> Box<dyn MntIo> {
        match self.from_weak() {
            Some(sealed) => Box::new(SealedReadIo { inner: raw_r, sealed }),
            None => Box::new(DeadIo),
        }
    }

    fn sealed_writer(&self, raw_w: Arc<Lock<Box<dyn MntIo>>>) -> Box<dyn MntIo> {
        match self.from_weak() {
            Some(sealed) => Box::new(SealedWriteIo { inner: raw_w, sealed }),
            None => Box::new(DeadIo),
        }
    }

    fn begin_sealed_read(
        &self,
        tag: u16,
        first_vpage: usize,
        pager: Arc<dyn BulkPagePager>,
    ) -> Result<Arc<SealedReadDone>> {
        self.begin_sealed_batch(tag, first_vpage, pager, 1, true)
    }

    fn begin_sealed_batch(
        &self,
        tag: u16,
        first_vpage: usize,
        pager: Arc<dyn BulkPagePager>,
        pages: u32,
        allow_tail: bool,
    ) -> Result<Arc<SealedReadDone>> {
        if pages == 0 || pages > crate::devmnt::BULK_BATCH_BYTES / PAGE_LEN as u32 {
            return Err("aeadloop: invalid sealed page count");
        }
        let done = Arc::new(SealedReadDone::batch(pages, allow_tail));
        let node = LockNode::new();
        let generation = self.session.lock(&node).recv_generation();
        let mut reads = self.sealed_reads.lock(&node);
        if reads.iter().any(|r| r.tag == tag) {
            return Err("aeadloop: tag already awaits a sealed read");
        }
        reads.push(PendingPage {
            tag, generation, handle: None, first: first_vpage, pager, done: Arc::clone(&done),
        });
        Ok(done)
    }

    fn cancel_sealed_read(&self, tag: u16) {
        self.sealed_reads.lock(&LockNode::new()).retain(|r| r.tag != tag);
    }

    fn bulkpage_mount(&self) -> Option<(u16, u32, [crypto::lane::LaneKeys; MeshLane::COUNT])> {
        let node = LockNode::new();
        let session = self.session.lock(&node);
        Some((
            crate::pager_bridge::DEFAULT_MOUNT_ID,
            session.recv_generation(),
            session.recv_keys_snapshot(),
        ))
    }

    fn pump_reliability(&self, now: u64) -> usize {
        // Called from the timer-tick idle pump: every acquisition is a
        // try-lock so a blocking reader or rekey pump holding the session
        // lock across I/O can never deadlock the tick.  The cheap feature
        // check runs first; the write half is held before draining timers so
        // a contended writer cannot discard due retransmissions.
        {
            let node = LockNode::new();
            let Some(session) = self.session.try_lock(&node) else { return 0 };
            if session.features() & FEAT_SACK_NACK == 0 {
                return 0;
            }
        }
        let node = LockNode::new();
        let Some(raw_w) = self.raw_w.try_lock(&node).map(|guard| Arc::clone(&*guard)) else {
            return 0;
        };
        let write_node = LockNode::new();
        let Some(mut writer) = raw_w.try_lock(&write_node) else { return 0 };
        let mut failovers = Vec::new();
        let packets: Vec<(Option<(u8, Endpoint)>, Vec<u8>)> = {
            let session_node = LockNode::new();
            let Some(mut session) = self.session.try_lock(&session_node) else { return 0 };
            let route_node = LockNode::new();
            let Some(mut routes) = self.routes.try_lock(&route_node) else { return 0 };
            if let Some(table) = routes.as_mut() {
                let multipath = session.features() & FEAT_MULTIPATH != 0;
                let timers = match session.poll_timers_detailed(now) {
                    Ok(timers) => timers,
                    Err(_) => return 0,
                };
                let retained = session.retained_seqs();
                let path_epoch = session.generation() as u16;
                let mut routed = Vec::with_capacity(timers.len());
                for timer in timers {
                    let inner = timer.packet;
                    match timer.kind {
                        crate::chan::transport::TimerPacketKind::StandaloneAck => {
                            let Some(primary) = table.primary_route() else { return 0 };
                            let Some(endpoint) = table.endpoint_of(primary) else { return 0 };
                            if let Some(datagram) =
                                table.wrap(primary, MeshLane::Metadata, path_epoch, &inner)
                            {
                                routed.push((Some((primary, endpoint)), datagram));
                            }
                        }
                        crate::chan::transport::TimerPacketKind::TimeoutRetransmit
                        | crate::chan::transport::TimerPacketKind::NackRetransmit => {
                            let Some(header) = inner_header(&inner) else { return 0 };
                            let timeout = timer.kind
                                == crate::chan::transport::TimerPacketKind::TimeoutRetransmit;
                            let old_route = table.sent_route(header.seq);
                            let route_id = if multipath {
                                table
                                    .retransmit_route(header.seq, timeout, &retained, now)
                                    .or_else(|| table.primary_route())
                            } else {
                                table.primary_route()
                            };
                            let Some(route_id) = route_id else { return 0 };
                            if multipath
                                && timeout
                                && let Some(old) = old_route
                                && old != route_id
                            {
                                failovers.push((old, route_id));
                            }
                            let Some(endpoint) = table.endpoint_of(route_id) else { return 0 };
                            if let Some(datagram) =
                                table.wrap(route_id, MeshLane::BulkPage, path_epoch, &inner)
                            {
                                routed.push((Some((route_id, endpoint)), datagram));
                            }
                        }
                    }
                }
                routed
            } else {
                match session.poll_timers(now) {
                    Ok(packets) => packets.into_iter().map(|packet| (None, packet)).collect(),
                    Err(_) => return 0,
                }
            }
        };
        let mut written = 0usize;
        for (dest, packet) in &packets {
            let wrote = match dest {
                Some((route_id, endpoint)) => writer.write_routed(*route_id, *endpoint, packet),
                None => writer.write_msg(packet),
            };
            if matches!(wrote, Ok(n) if n as usize == packet.len()) {
                written += 1;
            }
        }
        for (old, new) in failovers {
            self.emit_failover_marker(old, new);
        }
        written
    }

    fn enable_multipath_routes(
        &self,
        local_node: [u8; 16],
        peer_node: [u8; 16],
        endpoints: &[Endpoint],
    ) -> bool {
        ClientSealed::enable_multipath_routes(self, local_node, peer_node, endpoints)
    }

    fn multipath_enabled(&self) -> bool {
        ClientSealed::routes_enabled(self) && ClientSealed::multipath_negotiated(self)
    }

    fn route_infos(&self) -> Vec<RouteInfo> {
        ClientSealed::route_infos(self)
    }

    fn route_epoch(&self) -> u16 {
        ClientSealed::route_epoch(self)
    }
}

/// A half whose adapter is gone (a rebind after the mount dropped).
struct DeadIo;

impl MntIo for DeadIo {
    fn write_msg(&mut self, _buf: &[u8]) -> Result<u64> {
        Err("aeadloop: the sealed adapter is gone")
    }
    fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
        Err("aeadloop: the sealed adapter is gone")
    }
}

impl SealedHandles for ClientSealed {
    fn handle(&self, fid: u32) -> Option<[u8; 8]> {
        let node = LockNode::new();
        self.handles
            .lock(&node)
            .iter()
            .find(|(key, _)| *key == fid)
            .map(|(_, handle)| *handle)
    }

    fn token(&self, fid: u32) -> Option<[u8; 32]> {
        self.token_for(fid)
    }

    fn set_handle(&self, fid: u32, handle: [u8; 8]) {
        ClientSealed::set_handle(self, fid, handle);
    }

    fn set_token(&self, fid: u32, token: [u8; 32]) {
        ClientSealed::set_token(self, fid, token);
    }

    fn refresh_tokens(&self, token: [u8; 32]) {
        let fids: Vec<u32> = {
            let node = LockNode::new();
            self.handles.lock(&node).iter().map(|(fid, _)| *fid).collect()
        };
        let node = LockNode::new();
        let mut tokens = self.tokens.lock(&node);
        for fid in fids {
            if let Some(slot) = tokens.iter_mut().find(|(key, _)| *key == fid) {
                slot.1 = token;
            } else {
                tokens.push((fid, token));
            }
        }
    }

    fn active_fids(&self) -> Vec<u32> {
        let node = LockNode::new();
        self.handles.lock(&node).iter().map(|(fid, _)| *fid).collect()
    }

    fn forget(&self, fid: u32) {
        let node = LockNode::new();
        self.handles.lock(&node).retain(|(key, _)| *key != fid);
        self.tokens.lock(&node).retain(|(key, _)| *key != fid);
    }
}

impl StreamCredit for ClientSealed {
    fn credit(&self, stream_id: u32) -> Option<u32> {
        let node = LockNode::new();
        self.stream_credit.lock(&node).get(&stream_id).copied()
    }

    fn stream_marked(&self, fid: u32) -> bool {
        let node = LockNode::new();
        self.stream_marks.lock(&node).contains_key(&fid)
    }

    fn stream_mark_credit(&self, fid: u32) -> Option<u32> {
        let node = LockNode::new();
        self.stream_marks.lock(&node).get(&fid).copied()
    }
}

impl RekeyPump for ClientSealed {
    fn due(&self) -> bool {
        let node = LockNode::new();
        let due = self.session.lock(&node).rekey_due();
        if !due {
            return false;
        }
        self.exchange.lock(&node).is_some()
    }

    fn pump(&self, _msize: u32, on_plain: &mut dyn FnMut(Vec<u8>)) -> Result<()> {
        let node = LockNode::new();
        let raw_w = {
            let guard = self.raw_w.lock(&node);
            Arc::clone(&*guard)
        };
        let raw_r = {
            let guard = self.raw_r.lock(&node);
            Arc::clone(&*guard)
        };
        let read_node = LockNode::new();
        let session_node = LockNode::new();
        let exchange_node = LockNode::new();
        let mut raw_w = raw_w.lock(&node);
        let mut raw_r = raw_r.lock(&read_node);
        let mut session = self.session.lock(&session_node);
        let mut exchange_guard = self.exchange.lock(&exchange_node);
        let Some(rpc) = exchange_guard.as_mut() else {
            return Err("aeadloop: re-key without a factotum exchange");
        };
        let mut exchange = FactotumExchange::new(&mut **rpc, Role::Client);
        let mut packets = session
            .rekey_step(&mut exchange, None, now())
            .map_err(|_| "aeadloop: re-key start refused")?;
        loop {
            for packet in &packets {
                let written = raw_w.write_msg(packet)? as usize;
                if written != packet.len() {
                    return Err("aeadloop: short re-key write");
                }
            }
            if !session.rekey_in_progress() {
                break;
            }
            let (tag, message) =
                self.read_rekey_message(&mut **raw_r, &mut session, on_plain)?;
            packets = crate::devmnt::on_peer_rekey_marker(
                &mut session,
                crate::pager_bridge::DEFAULT_MOUNT_ID,
                &mut exchange,
                RekeyIncoming { tag, message: &message },
                now(),
            )
            .map_err(|_| "aeadloop: re-key step refused")?;
            let mut extra = session
                .rekey_step(&mut exchange, None, now())
                .map_err(|_| "aeadloop: re-key marker refused")?;
            packets.append(&mut extra);
        }
        crate::println!("mesh: rekey client generation={}", session.generation());
        crate::pager_bridge::install_mount_generation(
            crate::pager_bridge::DEFAULT_MOUNT_ID,
            session.generation(),
            session.recv_keys_snapshot(),
        );
        Ok(())
    }

    fn take_extensions(&self) -> Option<tlv::WireExtensions> {
        ClientSealed::take_extensions(self)
    }
}

/// The plaintext-to-sealed write half the client `Mnt` sends through.
pub(crate) struct SealedWriteIo {
    inner: Arc<Lock<Box<dyn MntIo>>>,
    sealed: Arc<ClientSealed>,
}

impl MntIo for SealedWriteIo {
    fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
        self.write_msg_ext(buf, false)
    }

    fn write_msg_ext(&mut self, buf: &[u8], obinary: bool) -> Result<u64> {
        self.write_msg_opts(buf, obinary, MntWriteOpts::default())
    }

    fn write_msg_opts(&mut self, buf: &[u8], obinary: bool, opts: MntWriteOpts) -> Result<u64> {
        if opts.deadline_ns == Some(0) {
            return Err("aeadloop: request deadline expired before send");
        }
        if buf.len() < 7 {
            return Err("aeadloop: runt client frame");
        }
        let typ = buf[4];
        let tag = u16::from_le_bytes([buf[5], buf[6]]);
        let body = &buf[7..];
        let features = {
            let node = LockNode::new();
            self.sealed.session.lock(&node).features()
        };
        let sync_fid = if typ == wire::TSYNC {
            self.sealed
                .volatility
                .as_ref()
                .and_then(|volatility| volatility.peek_sync_fid(tag))
        } else {
            None
        };
        let fid = if !matches!(
            typ,
            wire::TRECLAIM
                | wire::TFAULT_EVENT
                | wire::RFAULT_ACK
                | wire::TSYNC
                | wire::RSYNC
                | wire::TCOMPOUND
        ) && body.len() >= 4
        {
            Some(u32::from_le_bytes([body[0], body[1], body[2], body[3]]))
        } else {
            None
        };
        let walk_target = if typ == wire::TWALK && body.len() >= 10 {
            let newfid = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            let nwname = u16::from_le_bytes([body[8], body[9]]);
            Some((newfid, nwname))
        } else {
            None
        };
        let compound_target = if typ == wire::TCOMPOUND {
            msg::decode_body(typ, body).ok().and_then(|message| {
                let Msg::Tcompound { num_ops, op_stream } = message else { return None };
                let ops = crate::devmnt::decode_compound_ops(&op_stream)?;
                crate::devmnt::compound_target_fid(&ops).map(|fid| (fid, num_ops))
            })
        } else {
            None
        };
        let lookup_fid = fid.or(sync_fid);
        let handle = lookup_fid
            .map(|f| self.sealed.handle_for(f))
            .unwrap_or([0u8; 8]);
        let volatile = matches!(typ, wire::TWRITE | wire::TSTREAM)
            && fid.is_some_and(|f| !self.sealed.page_aligned(f));
        let mut wire_body = body.to_vec();
        if typ == wire::TSTREAM && wire_body.len() >= 8 {
            // The plaintext body carries the client fid in its 8-byte handle
            // slot; the sealed header carries the server-assigned handle, and
            // the server mirrors it back in the body for its stream engine.
            wire_body[0..8].copy_from_slice(&handle);
        }
        let lease_fence = if features & FEAT_BURST_FENCED_WRITES != 0
            && matches!(typ, wire::TWRITE | wire::TSTREAM)
        {
            lookup_fid.map(|fid| {
                self.sealed
                    .volatility
                    .as_ref()
                    .map_or(
                        tlv::LeaseFence { client_id: 0, lease_generation: 0 },
                        |volatility| {
                            volatility
                                .take_pending_fence(tag)
                                .unwrap_or_else(|| volatility.fence_for_fid(fid))
                        },
                    )
            })
        } else {
            None
        };
        let selector = if typ == wire::TATTACH { opts.resume_selector } else { None };
        let attach_cap = if typ == wire::TATTACH { self.sealed.attach_cap() } else { None };
        let exts = crate::chan::tlv::Exts {
            cap_token: attach_cap.as_ref(),
            resume_selector: selector.as_ref(),
            qid_volatility: volatile.then_some(QidVolatility {
                class: 0x80,
                lease_gen: 0,
                granted_mode: 0,
            }),
            deadline: opts.deadline_ns,
            obinary: obinary
                && matches!(typ, wire::TOPEN | wire::TCREATE | wire::TCOMPOUND),
            soft_mount: opts.soft_mount,
            lease_fence,
            ..crate::chan::tlv::Exts::default()
        };
        let mut route_target: Option<(u8, Endpoint, Option<AffinityKey>, bool)> = None;
        let packet = {
            let node = LockNode::new();
            let mut session = self.sealed.session.lock(&node);
            if typ == wire::TREAD
                && let Some(read) = self.sealed.sealed_reads.lock(&LockNode::new()).iter_mut().find(|r| r.tag == tag)
            {
                let Msg::Tread { fid, offset, count } = msg::decode_body(typ, body)? else {
                    return Err("aeadloop: malformed sealed read");
                };
                if !offset.is_multiple_of(PAGE_LEN as u64) || count as usize != read.done.requested_bytes()
                    || !self.sealed.page_aligned(fid) || read.generation != session.recv_generation()
                    || read.handle.is_some()
                {
                    return Err("aeadloop: invalid sealed read context");
                }
                read.handle = Some(handle);
            }
            if session.sparse_bulk_enabled() {
                let node = LockNode::new();
                let mut reads = self.sealed.stream_reads.lock(&node);
                reads.remove(&tag);
                if typ == wire::TSTREAM && !volatile && body.len() == 28
                    && let Msg::Tstream { stream_id, flags: msg::STREAM_DATA, count, .. } = msg::decode_body(typ, body)?
                {
                    reads.insert(tag, PendingStreamRead {
                        fid: fid.ok_or("aeadloop: stream missing fid")?, id: stream_id, count: count as usize,
                    });
                }
            }
            let routes_enabled = self.sealed.routes_enabled();
            let lane = if typ == wire::TSTREAM
                || (routes_enabled && matches!(typ, wire::TREAD | wire::TWRITE))
            {
                MeshLane::BulkPage
            } else if matches!(
                typ,
                wire::TSYNC | wire::RSYNC | wire::TCOMPOUND | wire::TACK | wire::RACK
            ) {
                MeshLane::Metadata
            } else {
                MeshLane::Control
            };
            if routes_enabled {
                let multipath = lane == MeshLane::BulkPage
                    && session.features() & FEAT_MULTIPATH != 0;
                let route_node = LockNode::new();
                let mut routes = self.sealed.routes.lock(&route_node);
                let table = routes.as_mut().ok_or("aeadloop: multipath disabled")?;
                if multipath {
                    let key = AffinityKey::for_frame(typ, tag, &wire_body);
                    let retained = session.retained_seqs();
                    let route_id = table
                        .prepare_send(key, &retained, now())
                        .map_err(|_| "aeadloop: stream has an unacknowledged frame")?;
                    let inner = session
                        .try_seal_lane(lane, typ, tag, handle, &exts, &wire_body, now())
                        .map_err(|_| "aeadloop: client seal failed")?;
                    let header = inner_header(&inner).ok_or("aeadloop: short sealed frame")?;
                    table.record_sealed(key, header.seq, route_id, now());
                    let endpoint = table.endpoint_of(route_id).ok_or("aeadloop: no route endpoint")?;
                    let datagram = table
                        .wrap(route_id, lane, session.generation() as u16, &inner)
                        .ok_or("aeadloop: route wrap failed")?;
                    route_target = Some((route_id, endpoint, Some(key), true));
                    datagram
                } else {
                    let route_id = table.primary_route().ok_or("aeadloop: no primary route")?;
                    let inner = session
                        .seal_lane(lane, typ, tag, handle, &exts, &wire_body, now())
                        .map_err(|_| "aeadloop: client seal failed")?;
                    let endpoint = table.endpoint_of(route_id).ok_or("aeadloop: no route endpoint")?;
                    let datagram = table
                        .wrap(route_id, lane, session.generation() as u16, &inner)
                        .ok_or("aeadloop: route wrap failed")?;
                    route_target = Some((route_id, endpoint, None, false));
                    datagram
                }
            } else {
                session
                    .seal_lane(lane, typ, tag, handle, &exts, &wire_body, now())
                    .map_err(|_| "aeadloop: client seal failed")?
            }
        };
        if typ == wire::TATTACH {
            if let Some(fid) = fid {
                self.sealed.record_pending(
                    tag,
                    PendingNewFid { fid, expected_walks: None, compound_ops: None },
                );
            }
        }
        if let Some((newfid, nwname)) = walk_target {
            self.sealed.record_pending(
                tag,
                PendingNewFid {
                    fid: newfid,
                    expected_walks: Some(nwname),
                    compound_ops: None,
                },
            );
        }
        if let Some((fid, num_ops)) = compound_target {
            self.sealed.record_pending(
                tag,
                PendingNewFid { fid, expected_walks: None, compound_ops: Some(num_ops) },
            );
        }
        if (typ == wire::TOPEN || typ == wire::TCREATE)
            && let Some(fid) = fid
        {
            self.sealed.record_pending_fid(tag, fid);
        }
        let write_res = {
            let node = LockNode::new();
            let mut inner = self.inner.lock(&node);
            if let Some((route_id, endpoint, _, _)) = route_target {
                inner.write_routed(route_id, endpoint, &packet)
            } else {
                inner.write_msg(&packet)
            }
        };
        let written = match write_res {
            Ok(w) => w as usize,
            Err(e) => {
                let _ = self.sealed.take_pending(tag);
                let _ = self.sealed.take_pending_fid(tag);
                self.sealed.stream_reads.lock(&LockNode::new()).remove(&tag);
                return Err(e);
            }
        };
        if written != packet.len() {
            let _ = self.sealed.take_pending(tag);
            let _ = self.sealed.take_pending_fid(tag);
            self.sealed.stream_reads.lock(&LockNode::new()).remove(&tag);
            return Err("aeadloop: short sealed write on the loopback");
        }
        if let Some((route_id, _, key, bulk)) = route_target {
            self.sealed.emit_send_markers(key.map(|key| (key, route_id)), !bulk);
        }
        Ok(buf.len() as u64)
    }

    fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
        Err("aeadloop: the sealed write half never reads")
    }

    fn close_chan(&mut self) {
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        inner.close_chan();
    }
}

/// The sealed-to-plaintext read half the client `Mnt` receives through.
pub(crate) struct SealedReadIo {
    inner: Arc<Lock<Box<dyn MntIo>>>,
    sealed: Arc<ClientSealed>,
}

impl SealedReadIo {
    /// Pull exactly one sealed reply off the wire under a per-RPC deadline
    /// (`0` = the transport's own), open it, and enqueue the reconstructed
    /// plaintext 9P frame (recording a new-fid reply's handle).
    fn pull_one_deadline(&mut self, timeout_ms: u64) -> Result<()> {
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        if self.sealed.routes_enabled() {
            let src = inner
                .source_endpoint()
                .ok_or("aeadloop: routed reply missing source endpoint")?;
            let mut outer = [0u8; MESH_ROUTE_HDR_LEN];
            read_exact_deadline(&mut **inner, &mut outer, timeout_ms)?;
            let header = MeshRouteHeader::from_bytes(&outer)
                .map_err(|_| "aeadloop: malformed route header")?;
            let payload_len = u32::from_le_bytes(header.payload_len_le) as usize;
            if payload_len > MAX_ROUTED_DATAGRAM_LEN {
                return Err("aeadloop: routed datagram too large");
            }
            let mut inner_bytes = alloc::vec![0u8; payload_len];
            read_exact_deadline(&mut **inner, &mut inner_bytes, timeout_ms)?;
            let mut full = outer.to_vec();
            full.extend_from_slice(&inner_bytes);
            {
                let route_node = LockNode::new();
                let routes = self.sealed.routes.lock(&route_node);
                let table = routes.as_ref().ok_or("aeadloop: multipath disabled")?;
                let _ = table
                    .validate_header(&full)
                    .map_err(|_| "aeadloop: invalid route header")?;
            }
            let mut rewound = RewindIo {
                prefix: VecDeque::from(inner_bytes),
                inner: &mut **inner,
            };
            let rx = ReplySession::Reader(&self.sealed.session);
            if let Reply::Plain(frame) = self.sealed.read_reply(&mut rewound, rx, timeout_ms)? {
                self.sealed.note_inbound(src, now());
                self.sealed.plain.lock(&LockNode::new()).extend(frame);
            }
            return Ok(());
        }
        let rx = ReplySession::Reader(&self.sealed.session);
        if let Reply::Plain(frame) = self.sealed.read_reply(&mut **inner, rx, timeout_ms)? {
            self.sealed.plain.lock(&LockNode::new()).extend(frame);
        }
        Ok(())
    }
}

impl SealedReadIo {
    fn drain_plain(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<u64> {
        loop {
            let node = LockNode::new();
            let mut plain = self.sealed.plain.lock(&node);
            if plain.is_empty() {
                drop(plain);
                self.pull_one_deadline(timeout_ms)?;
                continue;
            }
            let n = plain.len().min(buf.len());
            for slot in buf.iter_mut().take(n) {
                *slot = plain.pop_front().unwrap_or(0);
            }
            return Ok(n as u64);
        }
    }
}

impl MntIo for SealedReadIo {
    fn write_msg(&mut self, _buf: &[u8]) -> Result<u64> {
        Err("aeadloop: the sealed read half never writes")
    }

    fn close_chan(&mut self) {
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        inner.close_chan();
    }

    fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
        self.drain_plain(buf, 0)
    }

    fn read_deadline(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<u64> {
        self.drain_plain(buf, timeout_ms)
    }

    fn take_extensions(&mut self) -> Option<tlv::WireExtensions> {
        self.sealed.take_extensions()
    }

    fn poll_idle(&mut self) -> Result<bool> {
        {
            let node = LockNode::new();
            if !self.sealed.plain.lock(&node).is_empty() {
                return Ok(true);
            }
        }
        let node = LockNode::new();
        let mut inner = self.inner.lock(&node);
        inner.poll_idle()
    }
}

// ---------------------------------------------------------------------------
// Build, publish and the #M registry arm
// ---------------------------------------------------------------------------

/// A live in-kernel loopback mount (only ever built behind `aeadloop=1`).
pub struct Loopback {
    root: Chan,
    /// The loopback's real server `FidTable` (read by the host pins' reclaim
    /// window only, never by a production path).
    #[cfg_attr(not(test), allow(dead_code))]
    table: Arc<FidTable>,
    /// The synthetic server's read counter (the host cache pin only).
    #[cfg_attr(not(test), allow(dead_code))]
    reads: Arc<core::sync::atomic::AtomicU64>,
}

impl Loopback {
    /// A fresh fid-cloned `DEV_MNT` root chan for the `#M` registry arm.  The
    /// clone is a real server-side fid (a zero-name Twalk), never a bare dup,
    /// so `namec`'s `clunk_if_last` sweep can never retire the stored root.
    pub fn attach_root(&self, spec: &[u8]) -> Result<Chan> {
        if !spec.is_empty() {
            return Err("aeadloop: #M takes no specification");
        }
        crate::devmnt::clone_chan(&self.root)
    }

    /// How many `LoopVfs::read` calls the synthetic server served (the
    /// zero-network-packet cache pin).
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn data_reads(&self) -> u64 {
        self.reads.load(core::sync::atomic::Ordering::Relaxed)
    }

    /// Arm the post-restart reclaim grace window on the loopback's real
    /// `FidTable`; `devmnt::poll_sessions` sweeps at the deadline.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn arm_reclaim(&self, now_ms: u64, grace_ms: u64) -> crate::fid::ReclaimWindow {
        crate::fid::open_reclaim_window(&self.table, now_ms, grace_ms)
    }
}

/// Finish a live `9P2000.aead` client mount over any two `MntIo` halves:
/// negotiate, run the plain afid exchange, finish the Noise handshake with
/// `secret`, and wrap the halves in the sealed adapters.  Shared by the
/// Wrap the finished client session and the raw link halves in the sealed
/// adapters and the live re-key pump.
fn wrap_sealed(
    session: Session,
    exchange: Option<Box<dyn FactotumRpcChan>>,
    attach_cap: Option<zeroize::Zeroizing<[u8; 32]>>,
    raw_r: Box<dyn MntIo>,
    raw_w: Box<dyn MntIo>,
    msize: u32,
) -> Arc<Mnt> {
    wrap_sealed_with_features(session, exchange, attach_cap, raw_r, raw_w, msize, 0)
}

fn wrap_sealed_with_features(
    mut session: Session,
    exchange: Option<Box<dyn FactotumRpcChan>>,
    attach_cap: Option<zeroize::Zeroizing<[u8; 32]>>,
    raw_r: Box<dyn MntIo>,
    raw_w: Box<dyn MntIo>,
    msize: u32,
    features: FeatureMask,
) -> Arc<Mnt> {
    session.set_features(features);
    let raw_w = Arc::new(Lock::new("aeadloop-raw-w", raw_w));
    let raw_r = Arc::new(Lock::new("aeadloop-raw-r", raw_r));
    let volatility = Arc::new(Volatility::new());
    let mut client = ClientSealed::new(
        session,
        exchange,
        Arc::clone(&raw_w),
        Arc::clone(&raw_r),
        Some(Arc::clone(&volatility)),
    );
    {
        let node = LockNode::new();
        *client.attach_cap.lock(&node) = attach_cap;
    }
    let sealed = Arc::new(client);
    sealed.settle_self();
    let sealed_r: Box<dyn MntIo> = Box::new(SealedReadIo {
        inner: Arc::clone(&raw_r),
        sealed: Arc::clone(&sealed),
    });
    let sealed_w: Box<dyn MntIo> = Box::new(SealedWriteIo {
        inner: Arc::clone(&raw_w),
        sealed: Arc::clone(&sealed),
    });
    let mut mnt = Mnt::sealed_session(
        sealed_r,
        sealed_w,
        msize,
        Some(sealed.clone()),
        Some(sealed.clone()),
        Some(volatility),
        Some(sealed.clone()),
        Some(sealed),
    );
    mnt.set_negotiated_features(features);
    let mnt = Arc::new(mnt);
    #[cfg(not(test))]
    crate::devmnt::register_idle_mnt(&mnt);
    mnt
}

/// gate-only loopback and the two-VM mesh dialer (`port/src/mesh.rs`).
pub(crate) fn finish_mount(
    io_r: alloc::boxed::Box<dyn MntIo>,
    io_w: alloc::boxed::Box<dyn MntIo>,
    offer: u32,
    secret: Key,
) -> Result<Arc<Mnt>> {
    let negotiated = Mnt::negotiate_dialect(io_r, io_w, offer, Dialect::Aead)?;
    let Negotiated::Aead(handoff) = negotiated else {
        return Err("aead: an aead negotiation returned a plain session");
    };
    let msize = handoff.msize;
    let features = handoff.negotiated_features();
    let epoch = rversion_epoch(&handoff.rversion)?;
    let config = TransportConfig { msize, datagram_mesh: false, ..TransportConfig::default() };
    let (mut handshake, mut raw_r, mut raw_w) =
        handoff.into_handshake(Role::Client, config);
    plain_step(&mut *raw_w, &mut *raw_r, &mut handshake, &tauth_frame()?, wire::RAUTH, msize)?;
    plain_step(
        &mut *raw_w,
        &mut *raw_r,
        &mut handshake,
        &twrite_frame(CLIENT_EXCHANGE)?,
        wire::RWRITE,
        msize,
    )?;
    plain_step(&mut *raw_w, &mut *raw_r, &mut handshake, &tread_frame()?, wire::RREAD, msize)?;
    let session = handshake.finish(secret);
    let mnt = wrap_sealed_with_features(session, None, None, raw_r, raw_w, msize, features);
    mnt.set_ras_subscription_epoch(epoch);
    Ok(mnt)
}

/// Finish a canonical certified client mount over the protected-profile RPC.
/// The factotum transport speaks bounded segmented RPC; no fixed seam exists.
pub(crate) fn finish_mount_protected(
    io_r: alloc::boxed::Box<dyn MntIo>,
    io_w: alloc::boxed::Box<dyn MntIo>,
    factotum: Box<dyn FactotumRpcChan>,
    profile: &str,
    user: &[u8],
) -> Result<Arc<Mnt>> {
    let options = certified::CertifiedClientOptions::legacy();
    finish_mount_protected_with_options(io_r, io_w, factotum, profile, user, &options)
}

/// Finish a certified client mount with explicit feature/transport/route
/// policy.  Multipath-required mounts fail closed before authentication side
/// effects when the transport or authenticated route inputs are missing.
pub(crate) fn finish_mount_protected_with_options(
    io_r: alloc::boxed::Box<dyn MntIo>,
    io_w: alloc::boxed::Box<dyn MntIo>,
    mut factotum: Box<dyn FactotumRpcChan>,
    profile: &str,
    user: &[u8],
    options: &certified::CertifiedClientOptions,
) -> Result<Arc<Mnt>> {
    let agent = r9_identity_transport::Rpc::new(
        |line: &[u8]| {
            factotum
                .rpc(line)
                .map_err(|_| alloc::string::String::from("aead: factotum rpc refused"))
        },
        4096,
    )
    .map_err(|_| "aead: factotum rpc refused")?;
    certified::finish_certified_with_options(io_r, io_w, agent, profile, user, None, options)
}

mod certified;
#[allow(unused_imports)]
pub(crate) use certified::{
    CertifiedClientOptions, complete_certified, complete_certified_with_options,
    finish_certified, finish_certified_with_options, install_certified_routes,
};

/// The fixed-secret loopback rebind used by the gate-only `#M` test device.
#[cfg(test)]
pub(crate) fn rebind_mount(
    mnt: &Mnt,
    io_r: alloc::boxed::Box<dyn MntIo>,
    io_w: alloc::boxed::Box<dyn MntIo>,
    offer: u32,
    secret: Key,
) -> Result<()> {
    let negotiated = Mnt::negotiate_dialect(io_r, io_w, offer, Dialect::Aead)?;
    let Negotiated::Aead(handoff) = negotiated else {
        return Err("aead: a plain negotiation cannot rebind a sealed mount");
    };
    let msize = handoff.msize;
    let epoch = rversion_epoch(&handoff.rversion)?;
    let config = TransportConfig { msize, datagram_mesh: false, ..TransportConfig::default() };
    let (mut handshake, mut raw_r, mut raw_w) =
        handoff.into_handshake(Role::Client, config);
    plain_step(&mut *raw_w, &mut *raw_r, &mut handshake, &tauth_frame()?, wire::RAUTH, msize)?;
    plain_step(
        &mut *raw_w,
        &mut *raw_r,
        &mut handshake,
        &twrite_frame(CLIENT_EXCHANGE)?,
        wire::RWRITE,
        msize,
    )?;
    plain_step(&mut *raw_w, &mut *raw_r, &mut handshake, &tread_frame()?, wire::RREAD, msize)?;
    let session = handshake.finish(secret);
    let raw_w = Arc::new(Lock::new("aeadloop-rebind-raw-w", raw_w));
    let raw_r = Arc::new(Lock::new("aeadloop-rebind-raw-r", raw_r));
    let transport = mnt.sealed_transport().ok_or("aead: rebind on a plain mount")?;
    transport.swap_transport(session, Arc::clone(&raw_r), Arc::clone(&raw_w))?;
    let sealed_r = transport.sealed_reader(Arc::clone(&raw_r));
    let sealed_w = transport.sealed_writer(Arc::clone(&raw_w));
    mnt.rebind(sealed_r, sealed_w)?;
    mnt.reclaim_all(epoch)?;
    mnt.reopen_streams()?;
    Ok(())
}

fn read_sealed_frame(io: &mut dyn MntIo, msize: u32, timeout_ms: u64) -> Result<Vec<u8>> {
    let mut prefix = [0u8; 4];
    read_exact_deadline(io, &mut prefix, timeout_ms)?;
    let size = u32::from_le_bytes(prefix) as usize;
    if !(chan::MIN_PACKET_LEN..=msize as usize).contains(&size) {
        return Err("aead: bad sealed adoption frame size");
    }
    let mut frame = alloc::vec![0u8; size];
    frame[..4].copy_from_slice(&prefix);
    read_exact_deadline(io, &mut frame[4..], timeout_ms)?;
    Ok(frame)
}

/// Complete the selector-bearing adoption `Tattach` on the fresh certified
/// session before the mount transport is touched.  The server ignores the
/// new-fid semantics for this handshake and returns the rotated selector in
/// the authenticated `Rattach` extension.
fn adoption_attach(
    session: &mut Session,
    raw_r: &mut dyn MntIo,
    raw_w: &mut dyn MntIo,
    msize: u32,
    user: &[u8],
    cap_token: &[u8; 32],
    selector: &[u8; 32],
) -> Result<[u8; 32]> {
    const ADOPT_TAG: u16 = 1;
    let body = encoded_body(&Msg::Tattach {
        fid: 0,
        afid: crate::chan::NOFID,
        uname: user.to_vec(),
        aname: Vec::new(),
    })?;
    let exts = tlv::Exts {
        cap_token: Some(cap_token),
        resume_selector: Some(selector),
        ..tlv::Exts::default()
    };
    let packet = session
        .seal_lane(MeshLane::Control, wire::TATTACH, ADOPT_TAG, [0u8; 8], &exts, &body, now())
        .map_err(|_| "aead: adoption attach seal refused")?;
    let written = raw_w.write_msg(&packet)? as usize;
    if written != packet.len() {
        return Err("aead: short adoption attach write");
    }
    let mut packet = read_sealed_frame(raw_r, msize, 30_000)?;
    let (ext_mask, tlvs) = {
        let unverified = wire::Unverified::new(&mut packet, msize)?;
        let verified = session
            .open_lane(MeshLane::Control, unverified, now(), true)
            .map_err(|_| "aead: adoption attach reply refused")?;
        if verified.header().tag != ADOPT_TAG {
            return Err("aead: adoption attach reply tag mismatch");
        }
        let typ = verified.header().typ;
        if typ == wire::RERROR {
            return Err("aead: rebind adoption refused");
        }
        if typ != wire::RATTACH {
            return Err("aead: adoption attach reply is not Rattach");
        }
        match msg::decode_body(typ, verified.body()) {
            Ok(Msg::Rattach { .. }) => {}
            _ => return Err("aead: malformed adoption Rattach"),
        }
        (verified.header().ext_mask, verified.tlvs().to_vec())
    };
    let extension = tlv::WireExtensions { mask: ext_mask, tlvs };
    match crate::devmnt::resume_selector_from_extensions(&extension)? {
        Some(next) => Ok(next),
        None => Err("aead: adoption Rattach omitted resume selector"),
    }
}

/// The fresh SealRebind: negotiate, finish the plain afid exchange and the
/// canonical certified handshake over new halves, complete the authenticated
/// selector-bearing adoption attach, fence the old transport, swap the live
/// mount in place, rotate the selector, refresh reclaim tokens, reclaim every
/// active handle, and resume every open stream at its committed cursor.
pub(crate) fn rebind_mount_protected(
    mnt: &Mnt,
    io_r: alloc::boxed::Box<dyn MntIo>,
    io_w: alloc::boxed::Box<dyn MntIo>,
    offer: u32,
    factotum: Box<dyn FactotumRpcChan>,
    profile: &str,
    user: &[u8],
) -> Result<()> {
    let options = certified::CertifiedClientOptions::legacy();
    rebind_mount_protected_with_options(
        mnt, io_r, io_w, offer, factotum, profile, user, &options,
    )
}

/// Fresh certified rebind with explicit feature/transport/route policy.
/// Renegotiates required features, reinstalls authenticated route state before
/// resuming streams, and refuses any downgrade of an existing multipath mount.
pub(crate) fn rebind_mount_protected_with_options(
    mnt: &Mnt,
    io_r: alloc::boxed::Box<dyn MntIo>,
    io_w: alloc::boxed::Box<dyn MntIo>,
    offer: u32,
    mut factotum: Box<dyn FactotumRpcChan>,
    profile: &str,
    user: &[u8],
    options: &certified::CertifiedClientOptions,
) -> Result<()> {
    let transport = mnt.sealed_transport().ok_or("aead: rebind on a plain mount")?;
    let owner = mnt.session_user().ok_or("aead: mount has no mapped user")?;
    let requested = if user.is_empty() {
        crate::devcons::current_user()?
    } else {
        user.to_vec()
    };
    if requested != owner {
        return Err("aead: rebind user does not match the mount");
    }
    let selector = mnt.resume_selector().ok_or("aead: no resume selector for rebind")?;
    if mnt.msize() == 0 {
        return Err("aead: invalid mount msize");
    }
    let existing_peer = mnt.ras_peer_node();
    let old_features = mnt.negotiated_features();
    let require_multipath =
        options.require_multipath || old_features & FEAT_MULTIPATH != 0;
    let mut rebind_options = options.clone();
    rebind_options.require_multipath = require_multipath;
    let routes_ready = rebind_options.routes_configured();
    let (next_selector, peer_node, epoch, cap_token, features, datagram_mesh) =
        mnt.rebind_sealed_with(|| {
            let agent = r9_identity_transport::Rpc::new(
                |line: &[u8]| {
                    factotum
                        .rpc(line)
                        .map_err(|_| alloc::string::String::from("aead: factotum rpc refused"))
                },
                4096,
            )
            .map_err(|_| "aead: factotum rpc refused")?;
            let done = certified::complete_certified_with_options(
                io_r,
                io_w,
                agent,
                profile,
                &owner,
                offer,
                &rebind_options,
            )?;
            let certified::CompletedCertified {
                mut session,
                cap_token,
                peer_node,
                epoch,
                features,
                datagram_mesh,
                msize,
                mut raw_r,
                mut raw_w,
                user: done_user,
            } = done;
            if done_user != owner {
                return Err("aead: rebind identity mismatch");
            }
            if mnt.msize() != msize {
                return Err("aead: rebind changed negotiated msize");
            }
            if let Some(peer) = existing_peer
                && peer != peer_node
            {
                return Err("aead: rebind peer mismatch");
            }
            validate_certified_multipath(
                features,
                datagram_mesh,
                routes_ready,
                require_multipath,
            )
            .map_err(certified::multipath_error)?;
            session.set_features_checked(features)?;
            let next_selector = adoption_attach(
                &mut session,
                &mut *raw_r,
                &mut *raw_w,
                msize,
                &owner,
                &cap_token,
                &selector,
            )?;
            if next_selector == selector {
                return Err("aead: resume selector was not rotated");
            }
            let raw_r = Arc::new(Lock::new("aeadloop-rebind-raw-r", raw_r));
            let raw_w = Arc::new(Lock::new("aeadloop-rebind-raw-w", raw_w));
            Ok((
                Arc::clone(&transport),
                session,
                raw_r,
                raw_w,
                (next_selector, peer_node, epoch, cap_token, features, datagram_mesh),
            ))
        })?;
    let routes_installed = transport.enable_multipath_routes(
        rebind_options.local_node,
        peer_node,
        &rebind_options.endpoints,
    );
    validate_certified_multipath(
        features,
        datagram_mesh,
        routes_installed,
        require_multipath,
    )
    .map_err(certified::multipath_error)?;
    mnt.set_resume_selector(next_selector);
    mnt.set_ras_peer_node(Some(peer_node));
    mnt.set_ras_subscription_epoch(epoch);
    transport.set_attach_token(cap_token);
    mnt.refresh_reclaim_tokens(cap_token);
    mnt.reclaim_all(epoch)?;
    mnt.reopen_streams()?;
    Ok(())
}

/// The `epoch[2]` tail of an `Rversion` (0 when a legacy reply omits it).
fn rversion_epoch(frame: &[u8]) -> Result<u16> {
    if frame.len() < 7 || frame[4] != wire::RVERSION {
        return Err("aead: the rebind reply is not an Rversion");
    }
    match msg::decode_body(wire::RVERSION, &frame[7..])
        .map_err(|_| "aead: malformed Rversion")?
    {
        Msg::Rversion { epoch, .. } => Ok(epoch.unwrap_or(0)),
        _ => Err("aead: the rebind reply is not an Rversion"),
    }
}

/// Build the full loopback: the server (real `FidTable` + real `Session`)
/// over the duplex link, the client negotiation, the remaining plain
/// handshake, the sealed adapters, and the mounted `DEV_MNT` root chan.
fn build_with(secret: Key, table: Arc<FidTable>, client_id: u32) -> Result<Loopback> {
    let link = Arc::new(LoopLink::new());
    let reads = Arc::new(core::sync::atomic::AtomicU64::new(0));
    let server = Arc::new(Lock::new_ranked(
        "aeadloop-server",
        LockRank::DevTop,
        LoopServer::new(
            Arc::clone(&link),
            Arc::clone(&table),
            client_id,
            secret.clone(),
            Arc::clone(&reads),
        ),
    ));

    let io_r: alloc::boxed::Box<dyn MntIo> = alloc::boxed::Box::new(LoopMntIo {
        link: Arc::clone(&link),
        server: Arc::clone(&server),
    });
    let io_w: alloc::boxed::Box<dyn MntIo> = alloc::boxed::Box::new(LoopMntIo {
        link: Arc::clone(&link),
        server: Arc::clone(&server),
    });

    let mnt = finish_mount(io_r, io_w, 0, secret)?;
    // The loopback is built on the boot path, before any process exists:
    // devmnt::attach would read the calling process's user through
    // devcons::current_user and panic ("user read with no current process").
    // Its synthetic server ignores the attach user, so it attaches with the
    // fixed user the pre-canonical attach used.
    let root = crate::devmnt::attach_as(&mnt, b"glenda", b"")?;
    Ok(Loopback { root, table, reads })
}

/// Build the loopback when (and only when) the boot switch is active.
pub fn start(cmdline: &str) -> Option<Loopback> {
    if !parse_boot_switch(cmdline) {
        return None;
    }
    let table = Arc::new(FidTable::synthetic(domain_key(), 1));
    build_with(test_secret(), table, CLIENT_ID).ok()
}

/// The published loopback root (None on every default boot).
static ROOT: Lock<Option<Loopback>> = Lock::new("aeadloop-root", None);

/// Start and publish the loopback behind the boot switch; `true` when active.
pub fn maybe_start_from_cmdline(cmdline: &str) -> bool {
    let Some(loopback) = start(cmdline) else {
        return false;
    };
    let node = LockNode::new();
    *ROOT.lock(&node) = Some(loopback);
    true
}

/// The `#M` registry arm: a fresh cloned root chan when active, `Err` when not
/// (the donor `Enodev` shape, `namec: unknown # device`).
pub fn attach_root(spec: &[u8]) -> Result<Chan> {
    if !spec.is_empty() {
        return Err("aeadloop: #M takes no specification");
    }
    let root = {
        let node = LockNode::new();
        let guard = ROOT.lock(&node);
        match guard.as_ref() {
            Some(loopback) => loopback.root.dup(),
            None => return Err("namec: unknown # device"),
        }
    };
    crate::devmnt::clone_chan(&root)
}

#[cfg(test)]
mod batching;

#[cfg(test)]
mod ingress_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dat::OREAD;

    fn expected_byte(file: usize, off: usize) -> u8 {
        file_byte(file, off)
    }

    fn expected_file(file: usize) -> Vec<u8> {
        (0..FILE_LEN).map(|off| expected_byte(file, off)).collect()
    }

    fn active_fids(table: &FidTable) -> u64 {
        (0..table.shard_count() as u8)
            .filter_map(|shard| table.bitmap_lens(shard))
            .map(|(active, _reclaimed)| active)
            .sum()
    }

    fn read_file(root: &Chan, idx: usize) -> Vec<u8> {
        let name = alloc::format!("data{idx}");
        let walked = crate::namec::walk_one(root, name.as_bytes()).expect("walk data file");
        assert_eq!(
            walked.qid.path,
            ROOT_PATH + 1 + idx as u64,
            "the walked file carries its deterministic qid path"
        );
        let mut opened = crate::namec::open_chan(&walked, OREAD).expect("open data file");
        let mut buf = alloc::vec![0u8; FILE_LEN];
        let n = crate::devmnt::read(&mut opened, &mut buf, 0).expect("read data file") as usize;
        assert_eq!(n, FILE_LEN, "the whole deterministic file is returned");
        // The syscall shape: the opened chan is the surviving reference (the
        // walked chan is dropped at install), so its close is the fid's last
        // reference and dispatches the Tclunk.
        drop(walked);
        crate::namec::close_chan(&opened);
        drop(opened);
        buf.truncate(n);
        buf
    }

    fn global_guard() -> std::sync::MutexGuard<'static, ()> {
        static G: std::sync::Mutex<()> = std::sync::Mutex::new(());
        G.lock().unwrap_or_else(|poison| poison.into_inner())
    }

    fn reset_global() {
        let node = LockNode::new();
        *ROOT.lock(&node) = None;
    }

    #[test]
    fn aead_loop_parse_boot_switch_is_exact_token() {
        assert!(!parse_boot_switch("console=ttyS0"));
        assert!(!parse_boot_switch(""));
        assert!(!parse_boot_switch("aeadloop=0"));
        assert!(!parse_boot_switch("aeadloop=11"));
        assert!(!parse_boot_switch("xaeadloop=1"));
        assert!(!parse_boot_switch("aeadloop=1x"));
        assert!(parse_boot_switch("aeadloop=1"));
        assert!(parse_boot_switch("console=ttyS0 aeadloop=1 root=/dev/vda"));
    }

    #[test]
    fn aead_loop_dormant_default_boot_exposes_nothing() {
        let _g = global_guard();
        reset_global();
        assert!(
            !maybe_start_from_cmdline("console=ttyS0 root=/dev/vda"),
            "a default boot must not start the loopback server"
        );
        assert_eq!(
            attach_root(b"").err(),
            Some("namec: unknown # device"),
            "the dormant #M attach is the donor Enodev shape"
        );
        assert!(start("console=ttyS0").is_none());
    }

    #[test]
    fn aead_loop_enabled_serves_deterministic_files() {
        let _g = global_guard();
        reset_global();
        assert!(maybe_start_from_cmdline("aeadloop=1"), "the switch activates the loopback");
        let root = attach_root(b"").expect("the active #M attach returns the root chan");
        assert_eq!(root.qid.typ & QTDIR, QTDIR, "the root is a directory");
        for idx in 0..DATA_FILES {
            let got = read_file(&root, idx);
            assert_eq!(got, expected_file(idx), "file {idx} reads back its exact pattern");
        }
        drop(root);
        reset_global();
    }

    #[test]
    fn aead_loop_sealed_reply_extensions_reach_the_mnt_boundary() {
        let _g = global_guard();
        reset_global();
        assert!(maybe_start_from_cmdline("aeadloop=1"));
        let root = attach_root(b"").expect("the active #M attach returns the root chan");
        let mnt = root.mnt.clone().expect("the root is a mounted chan");
        let attach_exts = mnt
            .take_reply_extensions(1)
            .expect("the sealed Rattach extensions are preserved");
        assert_ne!(attach_exts.mask & chan::EXT_CAP_TOKEN, 0);
        assert_ne!(attach_exts.mask & chan::EXT_QID_VOLATILITY, 0);
        let parsed = attach_exts.parse().expect("preserved Rattach TLVs parse");
        assert!(parsed.cap_token.is_some());
        assert!(parsed.qid_volatility.is_some());
        assert!(
            mnt.take_reply_extensions(1).is_none(),
            "take_reply_extensions retires the recorded entry"
        );
        let root_fid = **root.mnt_fid.as_ref().expect("the root carries a fid");
        let (_, _) = mnt.walk(root_fid, b"data0").expect("walk data0");
        let walk_exts = mnt
            .take_reply_extensions(2)
            .expect("the sealed Rwalk extensions are preserved");
        let parsed = walk_exts.parse().expect("preserved Rwalk TLVs parse");
        assert!(parsed.cap_token.is_some());
        assert!(parsed.qid_volatility.is_some());
        drop(root);
        reset_global();
    }

    #[test]
    fn aead_loop_root_enumerates_and_stats() {
        let _g = global_guard();
        reset_global();
        assert!(maybe_start_from_cmdline("aeadloop=1"), "the switch activates the loopback");
        let root = attach_root(b"").expect("the active #M attach returns the root chan");

        // Tstat of the root: a stat(5) record carrying its four strings.
        let mut sb = [0u8; 512];
        let n = crate::devmnt::stat(&root, &mut sb).expect("stat the loopback root") as usize;
        assert!(n > 41, "the root stat is a stat(5) record with four strings");

        // A directory read enumerates data0..data7 (what `ls '#M'` prints).
        let mut opened = crate::namec::open_chan(&root, OREAD).expect("open the root directory");
        let mut buf = [0u8; 1024];
        let mut listing = Vec::new();
        loop {
            let offset = listing.len() as u64;
            let got =
                crate::devmnt::read(&mut opened, &mut buf, offset).expect("read the root directory")
                    as usize;
            if got == 0 {
                break;
            }
            listing.extend_from_slice(&buf[..got]);
        }
        for idx in 0..DATA_FILES {
            let name = alloc::format!("data{idx}");
            assert!(
                listing.windows(name.len()).any(|window| window == name.as_bytes()),
                "the root listing names {name}"
            );
        }

        drop(root);
        crate::namec::close_chan(&opened);
        drop(opened);
        reset_global();
    }

    #[test]
    fn aead_loop_volatile_writes_travel_unpadded_and_read_back() {
        let _g = global_guard();
        reset_global();
        assert!(maybe_start_from_cmdline("aeadloop=1"), "the switch activates the loopback");
        let root = attach_root(b"").expect("the active #M attach");
        let mnt = root.mnt.clone().expect("the root is a mounted chan");
        let root_fid = **root.mnt_fid.as_ref().expect("the root carries a fid");
        let (file_fid, _) = mnt.walk(root_fid, b"data7").expect("walk data7");
        mnt.write(file_fid, 0, b"hi").expect("the volatile write");
        let got = mnt.read(file_fid, 0, 2).expect("the volatile read");
        assert_eq!(got, b"hi", "the unpadded volatile write reads back");
        drop(root);
        reset_global();
    }

    #[test]
    fn small_msize_accounts_for_macs_and_volatile_and_credit_records() {
        let table = Arc::new(FidTable::synthetic(domain_key(), 1));
        let (r, w) = rebind_link(&table);
        let mnt = finish_mount(r, w, 512, test_secret()).unwrap();
        let root = crate::devmnt::attach(&mnt, b"").unwrap();
        let root_fid = **root.mnt_fid.as_ref().unwrap();
        let (fid, _) = mnt.walk(root_fid, b"data7").unwrap();
        let bytes: Vec<_> = (0..4097).map(|n| (n % 251) as u8).collect();
        assert!(mnt.write(fid, 0, &bytes[..405]).is_err());
        assert_eq!(mnt.write(fid, 0, &bytes[..404]).unwrap(), 404);
        assert_eq!(mnt.read(fid, 0, 4096).unwrap().len(), 512 - 76 - 16 - 4);
        mnt.stream_open(fid, 1, msg::STREAM_OPEN_WRITE | msg::STREAM_OPEN_READ).unwrap();
        assert_eq!(mnt.stream_write(fid, 1, 0, &bytes).unwrap(), 4097);
        assert_eq!(mnt.stream_read(fid, 1, 0, 4096).unwrap(), bytes[..512 - 76 - 16 - 8 - 16]);
        assert_eq!(mnt.stream_read(fid, 1, 4096, 4096).unwrap(), bytes[4096..]);
        mnt.stream_fin(fid, 1).unwrap();
    }

    #[test]
    fn compact_reads_and_streams_keep_control_and_bulk_lanes_distinct() {
        let _g = global_guard();
        reset_global();
        assert!(maybe_start_from_cmdline("aeadloop=1"));
        let root = attach_root(b"").unwrap();
        let mnt = root.mnt.as_ref().unwrap();
        let root_fid = **root.mnt_fid.as_ref().unwrap();
        let bytes: Vec<_> = (0..4097).map(|n| (n % 251) as u8).collect();
        for name in [b"data0", b"data7"] {
            let (fid, _) = mnt.walk(root_fid, name).unwrap();
            mnt.stream_open(fid, 1, msg::STREAM_OPEN_WRITE | msg::STREAM_OPEN_READ).unwrap();
            assert_eq!(mnt.stream_write(fid, 1, 0, &bytes).unwrap(), 4097);
            assert_eq!(mnt.stream_read(fid, 1, 4096, 4096).unwrap(), bytes[4096..]);
            mnt.stream_fin(fid, 1).unwrap();
            for (off, count) in [(1, 4096), (0, 1), (4096, 4096), (0, 4097), (8192, 4096)] {
                let expected = &bytes[off.min(bytes.len())..(off + count).min(bytes.len())];
                assert_eq!(mnt.read_quiet(fid, off as u64, count as u32).unwrap(), expected);
            }
        }
        drop(root);
        reset_global();
    }

    #[test]
    fn aead_loop_stream_write_read_and_credit_replenish_use_real_handles() {
        let _g = global_guard();
        reset_global();
        assert!(maybe_start_from_cmdline("aeadloop=1"), "the switch activates the loopback");
        let root = attach_root(b"").expect("the active #M attach");
        let mnt = root.mnt.clone().expect("the root is a mounted chan");
        let root_fid = **root.mnt_fid.as_ref().expect("the root carries a fid");
        let (file_fid, _) = mnt.walk(root_fid, b"data3").expect("walk data3");

        let mut payload = vec![0u8; 3 * 4096];
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte = (i as u8).wrapping_mul(7).wrapping_add(3);
        }
        let id = 0x5151;
        let credit = mnt
            .stream_open(file_fid, id, msg::STREAM_OPEN_WRITE)
            .expect("open data3 for writing");
        assert_eq!(credit, 8192, "the initial window is the negotiated msize");
        let written = mnt.stream_write(file_fid, id, 0, &payload).expect("stream write");
        assert_eq!(written as usize, payload.len(), "all three pages commit");
        assert_eq!(
            mnt.stream_committed(file_fid, id),
            payload.len() as u64,
            "the committed cursor lands on the last page boundary"
        );
        mnt.stream_fin(file_fid, id).expect("finish the write stream");

        let (read_fid, _) = mnt.walk(root_fid, b"data3").expect("walk data3 again");
        let read_id = 0x5152;
        mnt.stream_open(read_fid, read_id, msg::STREAM_OPEN_READ)
            .expect("open data3 for reading");
        let mut got = Vec::new();
        for offset in [0u64, 4096, 8192] {
            let chunk = mnt
                .stream_read(read_fid, read_id, offset, 4096)
                .expect("read one page");
            assert_eq!(chunk.len(), 4096);
            got.extend_from_slice(&chunk);
        }
        assert_eq!(got, payload, "the stream round-trips through the real handle");
        drop(root);
        reset_global();
    }

    #[test]
    fn aead_loop_stream_resumes_at_the_committed_4k_offset() {
        let _g = global_guard();
        reset_global();
        assert!(maybe_start_from_cmdline("aeadloop=1"), "the switch activates the loopback");
        let root = attach_root(b"").expect("the active #M attach");
        let mnt = root.mnt.clone().expect("the root is a mounted chan");
        let root_fid = **root.mnt_fid.as_ref().expect("the root carries a fid");
        let (file_fid, _) = mnt.walk(root_fid, b"data5").expect("walk data5");

        let full: Vec<u8> = (0..(4 * 4096))
            .map(|i| (i as u8).wrapping_mul(11).wrapping_add(5))
            .collect();
        let id = 0x6161;
        mnt.stream_open(file_fid, id, msg::STREAM_OPEN_WRITE)
            .expect("open data5");
        let first = mnt
            .stream_write(file_fid, id, 0, &full[..2 * 4096])
            .expect("write the first two pages");
        assert_eq!(first as usize, 2 * 4096);
        let committed = mnt.stream_committed(file_fid, id);
        assert_eq!(committed, 8192, "the first write stops on a 4 KiB boundary");

        // Simulated interruption: re-open at the committed cursor and replay
        // the whole buffer; the sender must skip the committed pages.
        mnt.stream_open_at(file_fid, id, msg::STREAM_OPEN_WRITE, committed)
            .expect("resume at the committed offset");
        let second = mnt
            .stream_write(file_fid, id, 0, &full)
            .expect("replay the buffer from the committed offset");
        assert_eq!(
            second as usize,
            full.len() - 2 * 4096,
            "only the uncommitted pages are sent"
        );
        assert_eq!(mnt.stream_committed(file_fid, id), full.len() as u64);
        mnt.stream_fin(file_fid, id).expect("finish the resumed stream");

        mnt.stream_open(file_fid, id, msg::STREAM_OPEN_READ)
            .expect("open data5 for reading");
        let mut got = Vec::new();
        for offset in [0u64, 4096, 8192, 12288] {
            got.extend_from_slice(
                &mnt.stream_read(file_fid, id, offset, 4096).expect("read one page"),
            );
        }
        assert_eq!(got, full, "no page was duplicated or lost across the resume");
        drop(root);
        reset_global();
    }

    #[test]
    fn aead_loop_client_replays_treclaim_and_keeps_the_open_fid() {
        let _g = global_guard();
        reset_global();
        let table = FidTable::synthetic(domain_key(), 1);
        let old = table
            .alloc(CLIENT_ID, entry(99, ROOT_PATH + 1, 0))
            .expect("an old-epoch handle for data0");
        table.set_epoch(2);
        let table = Arc::new(table);
        let loopback = build_with(test_secret(), Arc::clone(&table), CLIENT_ID)
            .expect("the restarted loopback mounts");
        let mnt = loopback.root.mnt.clone().expect("the root is a mounted chan");
        let root_fid = **loopback.root.mnt_fid.as_ref().expect("the root carries a fid");
        let (file_fid, _) = mnt.walk(root_fid, b"data0").expect("walk data0");
        let token = table.reclaim_token(&old);
        mnt.set_sealed_handle_for_test(file_fid, old.to_wire(), token);

        let fresh = mnt.reclaim(file_fid, 2).expect("the client replays Treclaim");
        assert_eq!(
            mnt.sealed_handle_for_test(file_fid),
            Some(fresh),
            "the client adopts the new-epoch handle"
        );
        let got = mnt.read(file_fid, 0, 5).expect("the reclaimed fid reads");
        assert_eq!(got, expected_file(0)[..5], "the open fid still names data0");
        drop(loopback);
        reset_global();
    }

    fn rebind_link(table: &Arc<FidTable>) -> (alloc::boxed::Box<dyn MntIo>, alloc::boxed::Box<dyn MntIo>) {
        let link = Arc::new(LoopLink::new());
        let reads = Arc::new(core::sync::atomic::AtomicU64::new(0));
        let server = Arc::new(Lock::new_ranked(
            "aeadloop-rebind-server",
            LockRank::DevTop,
            LoopServer::new(
                Arc::clone(&link),
                Arc::clone(table),
                CLIENT_ID,
                test_secret(),
                reads,
            ),
        ));
        (
            Box::new(LoopMntIo { link: Arc::clone(&link), server: Arc::clone(&server) }),
            Box::new(LoopMntIo { link, server }),
        )
    }

    /// A client factotum that answers the loopback's exchange with the
    /// loopback's secret; `begins` counts `start`s, `dropped` its release.
    struct FakeClientFactotum {
        begins: Arc<core::sync::atomic::AtomicUsize>,
        dropped: Arc<core::sync::atomic::AtomicBool>,
    }

    impl FactotumRpcChan for FakeClientFactotum {
        fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, crate::devmnt::MntAuthError> {
            Err(crate::devmnt::MntAuthError::Protocol)
        }
        fn begin(&mut self, _role: Role) -> core::result::Result<Vec<u8>, crate::devmnt::MntAuthError> {
            self.begins.fetch_add(1, core::sync::atomic::Ordering::SeqCst);
            Ok(b"fake noise msg1".to_vec())
        }
        fn exchange(&mut self, inbound: &[u8]) -> core::result::Result<Vec<u8>, crate::devmnt::MntAuthError> {
            assert_eq!(inbound, SERVER_EXCHANGE, "Msg2 is the server's Rread");
            Ok(Vec::new())
        }
        fn session_secret(&mut self) -> core::result::Result<Key, crate::devmnt::MntAuthError> {
            Ok(test_secret())
        }
    }

    impl Drop for FakeClientFactotum {
        fn drop(&mut self) {
            self.dropped.store(true, core::sync::atomic::Ordering::SeqCst);
        }
    }

    type FakeFactotum = (
        Box<dyn FactotumRpcChan>,
        Arc<core::sync::atomic::AtomicUsize>,
        Arc<core::sync::atomic::AtomicBool>,
    );

    fn fake_factotum() -> FakeFactotum {
        let begins = Arc::new(core::sync::atomic::AtomicUsize::new(0));
        let dropped = Arc::new(core::sync::atomic::AtomicBool::new(false));
        let fake = FakeClientFactotum { begins: Arc::clone(&begins), dropped: Arc::clone(&dropped) };
        (Box::new(fake), begins, dropped)
    }

    /// A plain 9P2000 server: every Tversion is answered `9P2000`.
    struct PlainVersionIo {
        rx: Arc<Lock<VecDeque<u8>>>,
    }

    impl MntIo for PlainVersionIo {
        fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
            if buf.get(4) == Some(&wire::TVERSION) {
                let body = encoded_body(&Msg::Rversion { msize: 8192, version: b"9P2000".to_vec(), epoch: None, feature_mask: None })?;
                let reply = plain_frame(wire::RVERSION, chan::NOTAG, &body);
                let node = LockNode::new();
                self.rx.lock(&node).extend(reply.iter().copied());
            }
            Ok(buf.len() as u64)
        }
        fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
            let node = LockNode::new();
            let mut rx = self.rx.lock(&node);
            let n = rx.len().min(buf.len());
            for slot in buf.iter_mut().take(n) {
                *slot = rx.pop_front().unwrap_or(0);
            }
            Ok(n as u64)
        }
    }

    fn plain_link() -> (Box<dyn MntIo>, Box<dyn MntIo>) {
        let rx = Arc::new(Lock::new("plain-version-rx", VecDeque::new()));
        (Box::new(PlainVersionIo { rx: Arc::clone(&rx) }), Box::new(PlainVersionIo { rx }))
    }

    /// `mount(2)`'s `MAEAD` leg refuses plain servers, requires a canonical
    /// protected profile, and keeps no factotum conversation on failure.
    #[test]
    fn maead_mount_requires_canonical_profile_and_refuses_plain() {
        use core::sync::atomic::Ordering::SeqCst;
        let _g = global_guard();
        reset_global();
        assert_eq!(
            crate::mesh::parse_aead_spec(b"dom=mesh role=server").err(),
            Some("mount: unknown aead spec attribute"),
            "the spec rejects unknown attributes"
        );
        let spec = crate::mesh::parse_aead_spec(b"profile=import aname=/usr/glenda")
            .expect("spec");
        let (plain_r, plain_w) = plain_link();
        let (factotum, begins, dropped) = fake_factotum();
        assert_eq!(
            crate::mesh::aead_session(None, false, || Ok((
                Box::new(UnusedIo) as Box<dyn MntIo>,
                Box::new(UnusedIo) as Box<dyn MntIo>,
                factotum,
                b"".to_vec(),
            )))
            .err(),
            Some("mesh: canonical profile required")
        );
        let (factotum, begins2, dropped2) = fake_factotum();
        assert_eq!(
            crate::mesh::aead_session(None, false, || Ok((plain_r, plain_w, factotum, spec.profile.clone()))).err(),
            Some("devmnt: server answered plain 9P2000 to a 9P2000.aead offer"),
            "a plain server fails closed"
        );
        assert_eq!(begins.load(SeqCst), 0, "no factotum start before valid input");
        assert_eq!(begins2.load(SeqCst), 0, "no factotum start before dialect agreement");
        assert!(dropped.load(SeqCst) && dropped2.load(SeqCst), "failed bootstrap keeps no factotum");
    }

    struct UnusedIo;
    impl MntIo for UnusedIo {
        fn write_msg(&mut self, _: &[u8]) -> Result<u64> { Err("unused") }
        fn read_some(&mut self, _: &mut [u8]) -> Result<u64> { Err("unused") }
    }

    #[test]
    fn aead_loop_rebind_swaps_noise_reclaims_every_fid_and_resumes_the_stream() {
        let _g = global_guard();
        reset_global();
        let table = Arc::new(FidTable::synthetic(domain_key(), 1));
        let loopback = build_with(test_secret(), Arc::clone(&table), CLIENT_ID)
            .expect("the first loopback mounts");
        let mnt = loopback.root.mnt.clone().expect("the root is a mounted chan");
        let root_fid = **loopback.root.mnt_fid.as_ref().expect("the root carries a fid");
        let (data_fid, _) = mnt.walk(root_fid, b"data0").expect("walk data0");
        let (file_fid, _) = mnt.walk(root_fid, b"data2").expect("walk data2");
        let old_handle = mnt.sealed_handle_for_test(data_fid).expect("the fid has an old handle");
        let before = mnt.read(data_fid, 0, 8).expect("the old link reads data0");
        // A clunked fid must not be in the reclaim replay set.
        let (gone_fid, _) = mnt.walk(root_fid, b"data1").expect("walk data1");
        mnt.clunk(gone_fid).expect("clunk data1");
        assert_eq!(before, expected_file(0)[..8], "the first link serves the file");

        let full: Vec<u8> = (0..(4 * 4096))
            .map(|i| (i as u8).wrapping_mul(13).wrapping_add(7))
            .collect();
        let id = 0x7171;
        mnt.stream_open(file_fid, id, msg::STREAM_OPEN_WRITE)
            .expect("open data2");
        let first = mnt
            .stream_write(file_fid, id, 0, &full[..2 * 4096])
            .expect("the first two pages commit");
        assert_eq!(first as usize, 2 * 4096);
        assert_eq!(mnt.stream_committed(file_fid, id), 8192);

        // The server restarts at epoch 2 and the client dials a fresh link.
        table.set_epoch(2);
        let (io_r, io_w) = rebind_link(&table);
        rebind_mount(&mnt, io_r, io_w, 0, test_secret()).expect("the sealed transport rebinds");

        let new_handle =
            mnt.sealed_handle_for_test(data_fid).expect("the fid keeps a handle after rebind");
        assert_ne!(new_handle, old_handle, "the reclaimed handle carries the new epoch");
        let after = mnt.read(data_fid, 0, 8).expect("the new link reads through the reclaimed fid");
        assert_eq!(after, before, "the open fid survives the transport swap");
        assert_eq!(
            mnt.stream_committed(file_fid, id),
            8192,
            "the stream resumed at its committed 4 KiB cursor"
        );
        let second = mnt
            .stream_write(file_fid, id, 0, &full)
            .expect("the replayed buffer resumes from the committed page");
        assert_eq!(
            second as usize,
            full.len() - 2 * 4096,
            "only the uncommitted pages cross the new link"
        );
        assert_eq!(mnt.stream_committed(file_fid, id), full.len() as u64);
        mnt.stream_fin(file_fid, id).expect("finish the resumed stream");
        drop(loopback);
        reset_global();
    }

    #[test]
    fn sealed_handles_refresh_reclaim_tokens_updates_only_live_fids() {
        let _g = global_guard();
        reset_global();
        let table = Arc::new(FidTable::synthetic(domain_key(), 1));
        let loopback = build_with(test_secret(), Arc::clone(&table), CLIENT_ID)
            .expect("loopback mounts");
        let mnt = loopback.root.mnt.clone().expect("the root is a mounted chan");
        let root_fid = **loopback.root.mnt_fid.as_ref().expect("the root carries a fid");
        let (data_fid, _) = mnt.walk(root_fid, b"data0").expect("walk data0");
        let root_handle = mnt.sealed_handle_for_test(root_fid).expect("root handle");
        let data_handle = mnt.sealed_handle_for_test(data_fid).expect("data handle");
        mnt.set_sealed_handle_for_test(root_fid, root_handle, [0x11; 32]);
        mnt.set_sealed_handle_for_test(data_fid, data_handle, [0x11; 32]);
        let (gone_fid, _) = mnt.walk(root_fid, b"data1").expect("walk data1");
        mnt.clunk(gone_fid).expect("clunk data1");

        assert_eq!(mnt.refresh_reclaim_tokens([0x44; 32]), 2);
        assert_eq!(mnt.sealed_token_for_test(root_fid), Some([0x44; 32]));
        assert_eq!(mnt.sealed_token_for_test(data_fid), Some([0x44; 32]));
        assert_eq!(mnt.sealed_token_for_test(gone_fid), None, "clunked fid is not revived");
        assert_eq!(mnt.sealed_handle_for_test(root_fid), Some(root_handle));
        assert_eq!(mnt.sealed_handle_for_test(data_fid), Some(data_handle));
        drop(loopback);
        reset_global();
    }

    #[test]
    fn aead_loop_reclaim_grace_window_sweeps_on_the_session_poll() {
        let _g = global_guard();
        reset_global();
        crate::fid::clear_reclaim_watchers_for_test();
        let table = FidTable::synthetic(domain_key(), 1);
        let h1 = table
            .alloc(CLIENT_ID, entry(11, ROOT_PATH + 1, 0))
            .expect("old handle one");
        let _h2 = table
            .alloc(CLIENT_ID, entry(12, ROOT_PATH + 2, 0))
            .expect("old handle two");
        table.set_epoch(2);
        let table = Arc::new(table);
        let loopback = build_with(test_secret(), Arc::clone(&table), CLIENT_ID)
            .expect("the restarted loopback mounts");

        let token = table.reclaim_token(&h1);
        let fresh = table.reclaim(CLIENT_ID, &h1, 2, &token).expect("h1 reclaims");
        let before = table.bitmap_lens(fresh.shard_id).expect("h1's shard");
        let window = loopback.arm_reclaim(1_000, 30_000);
        assert_eq!(window.deadline_ms(), 31_000);
        assert!(window.is_open(30_999));

        crate::devmnt::poll_sessions(30_999);
        assert_eq!(
            table.bitmap_lens(fresh.shard_id).expect("h1's shard"),
            before,
            "nothing is swept before the deadline"
        );
        assert!(table.resolve(CLIENT_ID, &fresh).is_ok());

        crate::devmnt::poll_sessions(31_000);
        let after = table.bitmap_lens(fresh.shard_id).expect("h1's shard");
        assert!(after.0 < before.0, "the unreclaimed slot is swept");
        assert_eq!(after.1, 0, "no reclaimed slot survives the sweep");
        assert!(
            table.resolve(CLIENT_ID, &fresh).is_ok(),
            "the reclaimed handle keeps its payload and new epoch"
        );
        assert_eq!(table.reclaim_deadline(), None, "the window closes exactly once");
        crate::fid::clear_reclaim_watchers_for_test();
    }

    fn live_server_reads() -> u64 {
        let node = LockNode::new();
        ROOT.lock(&node).as_ref().map_or(0, Loopback::data_reads)
    }

    #[test]
    fn aead_loop_immutable_reads_hit_the_client_cache_and_volatile_ones_do_not() {
        let _g = global_guard();
        reset_global();
        assert!(maybe_start_from_cmdline("aeadloop=1"), "the switch activates the loopback");
        let root = attach_root(b"").expect("the active #M attach");
        let mnt = root.mnt.clone().expect("the root is a mounted chan");
        let root_fid = **root.mnt_fid.as_ref().expect("the root carries a fid");

        let (immutable, _) = mnt.walk(root_fid, b"data0").expect("walk data0");
        let before = live_server_reads();
        let first = mnt.read(immutable, 0, 4096).expect("first immutable read");
        let after_first = live_server_reads();
        assert_eq!(after_first, before + 1, "the first read reaches the server");
        let second = mnt.read(immutable, 0, 4096).expect("cached immutable read");
        assert_eq!(second, first, "the cached bytes are identical");
        assert_eq!(live_server_reads(), after_first, "the repeat read sends no Tread");

        let (volatile, _) = mnt.walk(root_fid, b"data7").expect("walk data7");
        let before = live_server_reads();
        let one = mnt.read(volatile, 0, 4096).expect("first volatile read");
        let two = mnt.read(volatile, 0, 4096).expect("second volatile read");
        assert_eq!(one, two);
        assert_eq!(
            live_server_reads(),
            before + 2,
            "a volatile qid is never cached (D-07 classes are not qtypes)"
        );
        drop(root);
        reset_global();
    }

    #[test]
    fn aead_loop_two_threads_share_one_table_without_leaks() {
        let table = Arc::new(FidTable::synthetic(domain_key(), 1));
        let barrier = Arc::new(std::sync::Barrier::new(2));
        let mut threads = Vec::new();
        for client_id in [1u32, 2u32] {
            let shared = Arc::clone(&table);
            let sync = Arc::clone(&barrier);
            threads.push(std::thread::spawn(move || {
                let loopback = build_with(test_secret(), Arc::clone(&shared), client_id)
                    .expect("build loopback");
                // Both loopbacks exist before either drives traffic, so the
                // shared table's baseline is the same on both sides.
                sync.wait();
                let baseline = active_fids(&shared);
                // The baseline capture itself must be quiet too: without this
                // barrier a fast thread starts its read traffic (allocating a
                // scratch fid) while the slower thread is still reading the
                // baseline, so the baseline counts a transient fid and the
                // final compare fails 3 != 2. Three waits, one reusable
                // barrier: both built, both baselined, both finished.
                sync.wait();
                for round in 0..25 {
                    for idx in 0..DATA_FILES {
                        let got = read_file(&loopback.root, idx);
                        assert_eq!(
                            got,
                            expected_file(idx),
                            "client {client_id} round {round} file {idx} payload"
                        );
                    }
                }
                // No thread is mid-operation after the second barrier, so a
                // shared counter read here is exact: every clunk has landed.
                sync.wait();
                assert_eq!(
                    active_fids(&shared),
                    baseline,
                    "client {client_id} leaked no fids across 25 rounds"
                );
            }));
        }
        for thread in threads {
            thread.join().expect("concurrent loopback thread");
        }

        // The table keeps the owning-client check: a handle issued to client 1
        // never resolves for client 2.
        let handle = table
            .alloc(1, entry(1, ROOT_PATH, QTDIR))
            .expect("alloc for client 1");
        assert!(
            table.resolve(2, &handle).is_err(),
            "a client-1 handle is refused to client 2"
        );
        assert!(table.resolve(1, &handle).is_ok());
        table.clunk(1, &handle).expect("clunk the probe handle");
    }

    #[test]
    fn sealed_read_deadline_reaches_the_raw_transport() {
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct TimeoutIo {
            seen: Arc<Mutex<Vec<u64>>>,
            blocking_reads: Arc<AtomicUsize>,
        }

        impl MntIo for TimeoutIo {
            fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
                Ok(buf.len() as u64)
            }
            fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
                self.blocking_reads.fetch_add(1, Ordering::Relaxed);
                Ok(0)
            }
            fn read_deadline(&mut self, _buf: &mut [u8], timeout_ms: u64) -> Result<u64> {
                self.seen.lock().unwrap().push(timeout_ms);
                Err("devmnt: read deadline expired")
            }
        }

        let seen = Arc::new(Mutex::new(Vec::new()));
        let blocking_reads = Arc::new(AtomicUsize::new(0));
        let raw_r = Arc::new(Lock::new(
            "aeadloop-test-raw-r",
            Box::new(TimeoutIo {
                seen: Arc::clone(&seen),
                blocking_reads: Arc::clone(&blocking_reads),
            }) as Box<dyn MntIo>,
        ));
        let raw_w = Arc::new(Lock::new(
            "aeadloop-test-raw-w",
            Box::new(TimeoutIo {
                seen: Arc::new(Mutex::new(Vec::new())),
                blocking_reads: Arc::new(AtomicUsize::new(0)),
            }) as Box<dyn MntIo>,
        ));
        let mut handshake = Handshake::new(Role::Client, TransportConfig::default());
        let session = handshake.finish(Key::from_bytes([0x11; 32]));
        let sealed = Arc::new(ClientSealed::new(session, None, raw_w, Arc::clone(&raw_r), None));
        let mut io = SealedReadIo { inner: raw_r, sealed };

        let mut buf = [0u8; 4];
        let err = io.read_deadline(&mut buf, 37).expect_err("the deadline propagates");
        assert_eq!(err, "devmnt: read deadline expired");
        assert_eq!(*seen.lock().unwrap(), vec![37], "the raw transport sees the budget");
        assert_eq!(
            blocking_reads.load(Ordering::Relaxed),
            0,
            "the unbounded read_some path is never taken"
        );
    }

    #[test]
    fn sealed_idle_callback_pump_services_callbacks_in_order() {
        let _g = global_guard();
        reset_global();
        struct IdleRawR(Arc<std::sync::Mutex<VecDeque<u8>>>);
        impl MntIo for IdleRawR {
            fn write_msg(&mut self, _buf: &[u8]) -> Result<u64> {
                Err("aeadloop: read half")
            }
            fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
                self.read_deadline(buf, 0)
            }
            fn read_deadline(&mut self, buf: &mut [u8], _timeout_ms: u64) -> Result<u64> {
                let mut queue = self.0.lock().unwrap();
                let n = queue.len().min(buf.len());
                for slot in buf.iter_mut().take(n) {
                    *slot = queue.pop_front().unwrap();
                }
                Ok(n as u64)
            }
            fn poll_idle(&mut self) -> Result<bool> {
                Ok(!self.0.lock().unwrap().is_empty())
            }
        }
        struct CaptureRawW(Arc<std::sync::Mutex<Vec<Vec<u8>>>>);
        impl MntIo for CaptureRawW {
            fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
                self.0.lock().unwrap().push(buf.to_vec());
                Ok(buf.len() as u64)
            }
            fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
                Ok(0)
            }
        }

        let config = TransportConfig { msize: MSIZE, datagram_mesh: false, ..TransportConfig::default() };
        let mut client_hs = Handshake::new(Role::Client, config);
        let mut server_hs = Handshake::new(Role::Server, config);
        let tauth = plain_frame(
            wire::TAUTH,
            1,
            &encoded_body(&Msg::Tauth {
                afid: AFID,
                uname: b"none".to_vec(),
                aname: Vec::new(),
            })
            .unwrap(),
        );
        let rauth = plain_frame(
            wire::RAUTH,
            1,
            &encoded_body(&Msg::Rauth { aqid: Qid { path: 0, vers: 0, typ: 0 } }).unwrap(),
        );
        client_hs.absorb_plain(&tauth);
        server_hs.absorb_plain(&tauth);
        client_hs.absorb_plain(&rauth);
        server_hs.absorb_plain(&rauth);
        let secret = Key::from_bytes([0x5a; 32]);
        let client_session = client_hs.finish(secret.clone());
        let mut server_session = server_hs.finish(secret);

        let s2c = Arc::new(std::sync::Mutex::new(VecDeque::new()));
        for (tag, qid_path, lease_gen) in [(0x8000u16, 7u64, 2u64), (0x8001, 8, 3)] {
            let message = Msg::TleaseRevoke {
                qid_path,
                lease_gen,
                target_mode: 2,
                num_blocks: 1,
                block_ranges: alloc::vec![0, 0, 0, 0, 1, 0, 0, 0],
            };
            let body = encoded_body(&message).unwrap();
            let packet = server_session
                .seal(wire::TLEASE_REVOKE, tag, [0u8; 8], &tlv::Exts::default(), &body, 0)
                .expect("server seals callback");
            s2c.lock().unwrap().extend(packet);
        }
        let acks = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mnt = wrap_sealed(
            client_session,
            None,
            None,
            Box::new(IdleRawR(Arc::clone(&s2c))),
            Box::new(CaptureRawW(Arc::clone(&acks))),
            MSIZE,
        );
        assert!(crate::devmnt::register_idle_mnt(&mnt));
        let serviced = crate::devmnt::poll_sessions(0);
        assert!(serviced >= 2, "the sealed idle pump serviced both callbacks");
        let frames = acks.lock().unwrap().clone();
        assert_eq!(frames.len(), 2);
        let mut expected = [(0x8000u16, 7u64, 2u64), (0x8001, 8, 3)].into_iter();
        for frame in frames {
            let mut frame = frame;
            let verified = server_session
                .open_lane(
                    MeshLane::Control,
                    wire::Unverified::new(&mut frame, MSIZE).expect("ack frames"),
                    0,
                    true,
                )
                .expect("server opens sealed acknowledgement");
            let Msg::RleaseAck { qid_path, lease_gen, client_status } =
                msg::decode_body(verified.header().typ, verified.body()).expect("ack decodes")
            else {
                panic!("expected Rlease_ack");
            };
            assert_eq!(
                (verified.header().tag, qid_path, lease_gen, client_status),
                {
                    let (tag, qid, generation) = expected.next().expect("two acknowledgements");
                    (tag, qid, generation, 0)
                }
            );
        }
        drop(mnt);
    }

    #[test]
    fn finish_mount_rejects_oversized_plain_reply_and_rerror_before_body_read() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct ScriptedPlainIo {
            rx: VecDeque<u8>,
            body_reads: Arc<AtomicUsize>,
        }

        impl MntIo for ScriptedPlainIo {
            fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
                Ok(buf.len() as u64)
            }
            fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
                if self.rx.is_empty() {
                    self.body_reads.fetch_add(1, Ordering::Relaxed);
                    return Ok(0);
                }
                let n = buf.len().min(self.rx.len());
                for slot in buf.iter_mut().take(n) {
                    *slot = self.rx.pop_front().unwrap();
                }
                Ok(n as u64)
            }
        }

        let mut rver_body = encoded_body(&Msg::Rversion {
            msize: 8192,
            version: chan::VERSION_AEAD.to_vec(),
            epoch: None,
            feature_mask: None
        })
        .unwrap();
        rver_body.extend_from_slice(&1u16.to_le_bytes());
        let rver = plain_frame(wire::RVERSION, chan::NOTAG, &rver_body);

        // Case 1: Tauth reply header claims 0xFFFF_FFFF bytes -> must fail on header size
        // without attempting to allocate 4 GiB or read body bytes.
        let mut rx1 = VecDeque::new();
        rx1.extend(&rver);
        rx1.extend([0xFFu8, 0xFF, 0xFF, 0x0F]); // 268 MiB > msize
        let body_reads = Arc::new(AtomicUsize::new(0));
        let io_r = Box::new(ScriptedPlainIo {
            rx: rx1,
            body_reads: Arc::clone(&body_reads),
        });
        let io_w = Box::new(ScriptedPlainIo {
            rx: VecDeque::new(),
            body_reads: Arc::new(AtomicUsize::new(0)),
        });
        let err = finish_mount(io_r, io_w, 8192, test_secret())
            .expect_err("oversized plain reply must be rejected");
        assert_eq!(err, "aeadloop: plain reply exceeds msize");
        assert_eq!(body_reads.load(Ordering::Relaxed), 0, "must reject before reading body");

        // Case 2: Peer answers Tauth with Rerror -> plain_step must reject Rerror.
        let mut rx2 = VecDeque::new();
        rx2.extend(&rver);
        let rerr = plain_frame(
            wire::RERROR,
            1,
            &encoded_body(&Msg::Rerror { ename: b"no auth".to_vec() }).unwrap(),
        );
        rx2.extend(&rerr);
        let io_r2 = Box::new(ScriptedPlainIo {
            rx: rx2,
            body_reads: Arc::new(AtomicUsize::new(0)),
        });
        let io_w2 = Box::new(ScriptedPlainIo {
            rx: VecDeque::new(),
            body_reads: Arc::new(AtomicUsize::new(0)),
        });
        let err2 = finish_mount(io_r2, io_w2, 8192, test_secret())
            .expect_err("Rerror during plain handshake must fail");
        assert_eq!(err2, "aeadloop: unexpected plain reply");
    }

    #[test]
    fn failed_walk_does_not_poison_client_handles_or_break_rebind() {
        let _g = global_guard();
        reset_global();
        let table = Arc::new(FidTable::synthetic(domain_key(), 1));
        let loopback = build_with(test_secret(), Arc::clone(&table), CLIENT_ID)
            .expect("initial loopback mount");
        let mnt = loopback.root.mnt.clone().expect("mounted chan");
        let root_fid = **loopback.root.mnt_fid.as_ref().expect("root fid");

        // Failed walk (just like PATH search) returns Rerror for the allocated newfid.
        assert!(mnt.walk(root_fid, b"missing-binary").is_err());
        let (data_fid, _) = mnt.walk(root_fid, b"data0").expect("walk data0");

        // Restart server at epoch 2 and rebind: phantom failed-walk fids must NOT be in
        // `handles` causing `"devmnt: no reclaim token for the fid"`.
        table.set_epoch(2);
        let (io_r, io_w) = rebind_link(&table);
        rebind_mount(&mnt, io_r, io_w, 0, test_secret())
            .expect("rebind must succeed after earlier failed walk");
        let got = mnt.read(data_fid, 0, 16).expect("reclaimed fid reads");
        assert_eq!(got, expected_file(0)[..16]);
        drop(loopback);
        reset_global();
    }

    #[test]
    fn forged_packet_and_failed_rpc_do_not_mutate_or_leak_sealed_reads() {
        use crate::pager_bridge::FaultResolution;
        use ds::aead_pager::PagerFaultError;

        struct DummyPager;
        impl BulkPagePager for DummyPager {
            fn resolve(&self, _va: usize, _pfn: u32) -> core::result::Result<FaultResolution, PagerFaultError> {
                Ok(FaultResolution::AlreadyResident { plain_pfn: 1 })
            }
            fn drain_generation(
                &self,
                _gen: u32,
                _keys: &[crypto::lane::LaneKeys; MeshLane::COUNT],
            ) -> core::result::Result<usize, PagerFaultError> {
                Ok(0)
            }
            fn install_keys(&self, _gen: u32, _keys: [crypto::lane::LaneKeys; MeshLane::COUNT]) {}
        }

        struct ForgedPacketIo {
            rx: VecDeque<u8>,
        }
        impl MntIo for ForgedPacketIo {
            fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
                Ok(buf.len() as u64)
            }
            fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
                let n = buf.len().min(self.rx.len());
                for slot in buf.iter_mut().take(n) {
                    *slot = self.rx.pop_front().unwrap();
                }
                Ok(n as u64)
            }
            fn read_deadline(&mut self, buf: &mut [u8], _timeout_ms: u64) -> Result<u64> {
                if self.rx.is_empty() {
                    return Err("devmnt: read deadline expired");
                }
                self.read_some(buf)
            }
        }

        // Build matched client/server sessions so frame_len accepts the obfuscated length,
        // then corrupt a byte so Stage-1/Stage-2 Poly1305 fails.
        let cfg = TransportConfig {
            msize: 8192,
            ..TransportConfig::default()
        };
        let mut hs_c = Handshake::new(Role::Client, cfg);
        let mut hs_s = Handshake::new(Role::Server, cfg);
        let tauth = tauth_frame().unwrap();
        let rauth = plain_frame(
            wire::RAUTH,
            1,
            &encoded_body(&Msg::Rauth { aqid: Qid { path: 0, vers: 0, typ: 0 } }).unwrap(),
        );
        for f in [&tauth, &rauth] {
            hs_c.absorb_plain(f);
            hs_s.absorb_plain(f);
        }
        let client_session = hs_c.finish(Key::from_bytes([0x42; 32]));
        let mut server_session = hs_s.finish(Key::from_bytes([0x42; 32]));

        let tag = 7u16;
        let mut forged = server_session
            .seal(
                wire::RERROR,
                tag,
                [0; 8],
                &crate::chan::tlv::Exts::default(),
                &encoded_body(&Msg::Rerror { ename: b"boom".to_vec() }).unwrap(),
                now(),
            )
            .expect("server seals frame");
        let last = forged.len() - 1;
        forged[last] ^= 0xFF; // corrupt Poly1305 tag

        let mut rx = VecDeque::new();
        rx.extend(&forged);
        let raw_r = Arc::new(Lock::new(
            "aeadloop-forged-r",
            Box::new(ForgedPacketIo { rx }) as Box<dyn MntIo>,
        ));
        let raw_w = Arc::new(Lock::new(
            "aeadloop-forged-w",
            Box::new(ForgedPacketIo { rx: VecDeque::new() }) as Box<dyn MntIo>,
        ));
        let sealed = Arc::new(ClientSealed::new(
            client_session,
            None,
            Arc::clone(&raw_w),
            Arc::clone(&raw_r),
            None,
        ));
        sealed.settle_self();
        let pager: Arc<dyn BulkPagePager> = Arc::new(DummyPager);
        let done = sealed.begin_sealed_read(tag, 0, Arc::clone(&pager)).expect("register sealed read");

        let mut reader = SealedReadIo {
            inner: Arc::clone(&raw_r),
            sealed: Arc::clone(&sealed),
        };
        assert!(
            reader.pull_one_deadline(10).is_err(),
            "corrupted packet must fail MAC verification"
        );
        assert!(
            done.take().is_none(),
            "WIRE-03: unauthenticated packet must NOT complete SealedReadDone"
        );
        assert_eq!(
            sealed.sealed_reads.lock(&LockNode::new()).len(),
            1,
            "WIRE-03: unauthenticated packet must NOT pop pending sealed_reads entry"
        );

        // Now wrap into a live Mnt with a timeout reader and verify failed `read_sealed_page`
        // cancels its `sealed_reads` registration instead of leaking it.
        sealed.sealed_reads.lock(&LockNode::new()).clear();
        let mnt = Mnt::sealed_session(
            Box::new(SealedReadIo {
                inner: Arc::clone(&raw_r),
                sealed: Arc::clone(&sealed),
            }),
            Box::new(SealedWriteIo {
                inner: Arc::clone(&raw_w),
                sealed: Arc::clone(&sealed),
            }),
            8192,
            Some(sealed.clone()),
            Some(sealed.clone()),
            None,
            Some(sealed.clone()),
            Some(sealed.clone()),
        );
        mnt.set_read_timeout(10);
        assert_eq!(mnt.read_sealed_page(1, 1, 0, pager.clone()).unwrap_err(),
            "devmnt: a sealed page read starts on a 4 KiB boundary");
        assert!(mnt.read_sealed_page(1, 0, 0, pager).is_err());
        assert!(
            sealed.sealed_reads.lock(&LockNode::new()).is_empty(),
            "failed read_sealed_page must cancel its sealed_reads entry"
        );
    }
}

#[cfg(test)]
mod certified_rebind_tests {
    use super::*;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use alloc::collections::VecDeque;
    use crate::dat::ORDWR;
    use crate::devmnt::MntAuthError;
    use crate::exportfs::{
        CertifiedExport, ExportAuthority, ExportSession, ExportVfs, ResumeAdopter, ResumedExport,
        ServerBootstrapDriver, SimpleVfs,
    };
    use crate::mcslock::{Lock, LockNode};
    use crypto::identity::{
        AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, CrlState,
        Domain, IssuerId, KeyId, ParsedCredential, RootPin, Serial, Subject, Uid, VerifiedCrl,
        GROUP_LIMITS, directory,
    };
    use crypto::key::{DalekEd25519, Ed25519Signer, Key};
    use crypto::mac::Blake3;
    use ds::idset64::IdSet64;
    use r9_identity_transport::{Body, Kind, Part};
    use r9_rbac::membership::{PolicyLimits, writer::{Mapping, Policy, Provider, VerifiedLabels}};

    const WIDE: u64 = 4_294_967_297;

    #[derive(Clone, Copy)]
    struct FixtureIds {
        cap: [u8; 32],
        secret: [u8; 32],
    }

    struct TestAuthority;

    impl ExportAuthority for TestAuthority {
        fn current(&self, _binding: &CertifiedExport) -> bool {
            true
        }
        fn permits(&self, _binding: &CertifiedExport, _base: &[u8], message: &Msg) -> bool {
            matches!(
                message,
                Msg::Tattach { .. }
                    | Msg::Twalk { .. }
                    | Msg::Topen { .. }
                    | Msg::Tread { .. }
                    | Msg::Twrite { .. }
                    | Msg::Tcreate { .. }
                    | Msg::Tremove { .. }
                    | Msg::Tstat { .. }
                    | Msg::Twstat { .. }
                    | Msg::Tclunk { .. }
                    | Msg::Tflush { .. }
                    | Msg::Tsync { .. }
                    | Msg::Tstream { .. }
            )
        }
    }

    fn fixture_fields() -> (RootPin, CertificateFields, IdSet64) {
        let seed = [3u8; 32];
        let pin = RootPin {
            domain: Domain::from_name("test"),
            key: AuthorityKey {
                issuer_id: IssuerId::new([1; 16]).unwrap(),
                kid: KeyId::new(5).unwrap(),
                ed25519_pub: DalekEd25519.pubkey_from_seed(&seed),
            },
        };
        let uid = Uid::new(WIDE).unwrap();
        let groups = IdSet64::from_sorted_unique(&[WIDE]).unwrap();
        let fields = CertificateFields {
            reference: CertificateRef {
                domain: pin.domain,
                issuer_id: pin.key.issuer_id,
                serial: Serial::new(WIDE).unwrap(),
            },
            issuer_kid: pin.key.kid,
            subject: Subject::User(uid),
            static_x25519_pub: [15; 32],
            beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[9; 32]),
            valid_from: 1,
            expires: 20,
        };
        (pin, fields, groups)
    }

    fn test_node_id() -> [u8; 16] {
        fixture_fields().1.node_id().0
    }

    fn bind_test_certified(export: &mut ExportSession, cap: [u8; 32]) -> crate::Result<()> {
        let seed = [3u8; 32];
        let (pin, fields, groups) = fixture_fields();
        let domain = pin.domain;
        let uid = Uid::new(WIDE).unwrap();
        let static_pub = fields.static_x25519_pub;
        let parsed = ParsedCredential::new(
            BundledCertificate::sign(fields, &groups, &seed).unwrap(),
            None,
        )
        .map_err(|_| "mesh: test credential failed")?;
        let list = CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: 9 }
            .sign(&pin, &IdSet64::new(), &[], &seed)
            .map_err(|_| "mesh: test crl failed")?;
        let state = CrlState::restore(
            VerifiedCrl::verify(&list, &pin, 100).map_err(|_| "mesh: test crl verify failed")?,
        );
        let peer = parsed
            .verify(&pin, &static_pub, 9, &state.fresh(100).map_err(|_| "mesh: test crl stale")?)
            .map_err(|_| "mesh: test credential verify failed")?;
        let users = b"4294967297:ada::\ng4294967297:import::\n";
        let sig = directory::sign(&pin, 1, users, &seed).map_err(|_| "mesh: test directory")?;
        let labels = VerifiedLabels::verify_users(&pin, "test", &sig, users, 1)
            .map_err(|_| "mesh: test labels failed")?;
        let limits = PolicyLimits { image_bytes: 4096, referenced_bytes: 4096, sets: GROUP_LIMITS };
        let image = Policy {
            domain,
            sequence: WIDE,
            issued_epoch: 1,
            min_valid_epoch: 1,
            providers: vec![Provider {
                slot: 0,
                origin: domain,
                enabled: true,
                ceiling: groups.clone(),
            }],
            mappings: vec![Mapping {
                slot: 0,
                uid,
                mapped_uid: uid,
                projected: groups.clone(),
            }],
            projections: vec![],
        }
        .sign(&labels, &seed, limits)
        .map_err(|_| "mesh: test policy sign failed")?;
        let policy = labels
            .verify_policy(&image, 9, 1, limits)
            .map_err(|_| "mesh: test policy verify failed")?;
        let effective = policy.resolve(0, &peer).map_err(|_| "mesh: test resolve failed")?;
        let mut frame = alloc::vec![0u8; groups.encoded_len().unwrap()];
        groups.encode_into(&mut frame).map_err(|_| "mesh: test group frame")?;
        let mut grant = alloc::vec![0u8; 144];
        grant[..8].copy_from_slice(b"R9GRANT\0");
        grant[8..12].copy_from_slice(&(144 + frame.len() as u32).to_le_bytes());
        grant[12] = 3;
        grant[14] = 9;
        grant[16..32].copy_from_slice(&domain.0);
        grant[32..48].copy_from_slice(pin.key.issuer_id.as_bytes());
        grant[48..56].copy_from_slice(&WIDE.to_le_bytes());
        grant[56..64].copy_from_slice(&WIDE.to_le_bytes());
        grant[64..80].copy_from_slice(&domain.0);
        let mut h = Blake3::new();
        h.update(b"r9 mesh groups\0");
        h.update(&domain.0);
        h.update(&frame);
        grant[80..112].copy_from_slice(&h.finalize());
        grant[112..144].copy_from_slice(&cap);
        grant.extend_from_slice(&frame);
        export
            .bind_certified(
                &peer,
                &effective,
                &grant,
                Arc::new(TestAuthority) as Arc<dyn ExportAuthority>,
            )
            .map_err(|_| "mesh: test bind failed")
    }

    struct MockClientFacto {
        secret: [u8; 32],
        cap: [u8; 32],
        peer: [u8; 16],
        reads: usize,
    }

    impl MockClientFacto {
        fn new(fixture: FixtureIds, peer: [u8; 16]) -> Self {
            Self { secret: fixture.secret, cap: fixture.cap, peer, reads: 0 }
        }
    }

    fn reply_part(kind: Kind, payload: &[u8]) -> Vec<u8> {
        let body = Body::new(kind, payload.to_vec()).expect("valid identity body");
        let mut out = alloc::vec![0u8; 4096];
        let (len, sent) = Part::Reply.encode(&body, 0, &mut out).expect("part encodes");
        assert_eq!(sent, payload.len());
        out.truncate(len);
        out
    }

    impl FactotumRpcChan for MockClientFacto {
        fn rpc(&mut self, request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
            if request.starts_with(b"start ") {
                return Ok(b"ok".to_vec());
            }
            if request == b"read" {
                if self.reads == 0 {
                    self.reads += 1;
                    return Ok(reply_part(Kind::Msg1, &alloc::vec![0u8; 448]));
                }
                self.reads += 1;
                let mut done = alloc::vec![0u8; 80];
                done[..32].copy_from_slice(&self.secret);
                done[32..64].copy_from_slice(&self.cap);
                done[64..80].copy_from_slice(&self.peer);
                return Ok(reply_part(Kind::ClientDone, &done));
            }
            if request.starts_with(b"part ") {
                return Ok(b"ok".to_vec());
            }
            Err(MntAuthError::Protocol)
        }
        fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
            Err(MntAuthError::NoSecret)
        }
    }

    struct MockServerFacto {
        secret: [u8; 32],
        cap: [u8; 32],
        node_id: [u8; 16],
    }

    impl FactotumRpcChan for MockServerFacto {
        fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
            Err(MntAuthError::Protocol)
        }
        fn exchange(&mut self, _inbound: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
            Ok(alloc::vec![0u8; 240])
        }
        fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
            Ok(Key::from_bytes(self.secret))
        }
        fn peer_node(&mut self) -> Option<[u8; 16]> {
            Some(self.node_id)
        }
        fn cap_token(&mut self) -> Option<[u8; 32]> {
            Some(self.cap)
        }
        fn certify_export(
            &mut self,
            export: &mut ExportSession,
        ) -> core::result::Result<(), MntAuthError> {
            bind_test_certified(export, self.cap).map_err(|_| MntAuthError::Protocol)
        }
    }

    struct TestResumeAdopter {
        detached: Lock<Option<(ExportSession, Box<dyn ExportVfs>)>>,
        expected: [u8; 32],
        rotated: [u8; 32],
        calls: AtomicUsize,
    }

    impl TestResumeAdopter {
        fn new(
            expected: [u8; 32],
            rotated: [u8; 32],
            session: ExportSession,
            vfs: Box<dyn ExportVfs>,
        ) -> Self {
            Self {
                detached: Lock::new("test-resume-detached", Some((session, vfs))),
                expected,
                rotated,
                calls: AtomicUsize::new(0),
            }
        }

        fn remaining(&self) -> bool {
            let node = LockNode::new();
            self.detached.lock(&node).is_some()
        }
    }

    impl ResumeAdopter for TestResumeAdopter {
        fn adopt_resume(
            &self,
            session: &mut ExportSession,
            binding: &CertifiedExport,
            selector: [u8; 32],
            _now: u64,
        ) -> crate::Result<ResumedExport> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if selector != self.expected {
                return Err("mesh: unknown resume selector");
            }
            if session.certified_binding().as_ref() != Some(binding) {
                return Err("mesh: resume identity mismatch");
            }
            let entry = {
                let node = LockNode::new();
                self.detached.lock(&node).take()
            };
            let Some((old, vfs)) = entry else {
                return Err("mesh: unknown resume selector");
            };
            session.adopt_certified_export_state(old)?;
            Ok(ResumedExport { vfs, selector: self.rotated })
        }
    }

    struct MockServerState {
        driver: Option<ServerBootstrapDriver>,
        export: Option<ExportSession>,
        vfs: Option<Box<dyn ExportVfs>>,
        factotum: MockServerFacto,
        rx: VecDeque<u8>,
        initial_selector: Option<[u8; 32]>,
        adopter: Option<Arc<dyn ResumeAdopter>>,
        reclaims: usize,
        tattachs: usize,
        frames: usize,
        errors: usize,
    }

    impl MockServerState {
        fn handle(&mut self, buf: &[u8]) {
            self.frames += 1;
            if self.driver.is_some() {
                let mut driver = self.driver.take().expect("driver");
                match driver.on_plain_frame(buf, &mut self.factotum) {
                    Ok((reply, session, _)) => {
                        self.rx.extend(reply);
                        if let Some(mut session) = session {
                            if let Some(selector) = self.initial_selector {
                                session.set_resume_selector(Some(selector));
                            }
                            if let Some(adopter) = &self.adopter {
                                session.set_resume_adopter(Arc::clone(adopter));
                            }
                            self.export = Some(*session);
                        } else {
                            self.driver = Some(driver);
                        }
                    }
                    Err(_) => self.errors += 1,
                }
                return;
            }
            let frame = buf.to_vec();
            if frame.len() >= chan::HEADER_LEN
                && let Ok(header) = <&[u8; chan::HEADER_LEN]>::try_from(&frame[..chan::HEADER_LEN])
            {
                let header = wire::Header::decode(header);
                if header.typ == wire::TRECLAIM {
                    self.reclaims += 1;
                }
                if header.typ == wire::TATTACH {
                    self.tattachs += 1;
                }
            }
            let Self { export, vfs, factotum, rx, errors, .. } = self;
            let Some(export) = export.as_mut() else {
                *errors += 1;
                return;
            };
            let Some(mut vfs_now) = vfs.take() else {
                *errors += 1;
                return;
            };
            let mut packet = frame;
            let result = export.handle_packet(&mut packet, &mut *vfs_now, super::now(), factotum);
            if let Some(adopted) = export.take_adopted_vfs() {
                vfs_now = adopted;
            }
            match result {
                Ok(replies) => {
                    for reply in replies {
                        rx.extend(reply);
                    }
                }
                Err(_) => *errors += 1,
            }
            *vfs = Some(vfs_now);
        }
    }

    struct MockIo {
        state: Arc<Lock<MockServerState>>,
        close: Arc<AtomicUsize>,
    }

    impl MntIo for MockIo {
        fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
            let node = LockNode::new();
            self.state.lock(&node).handle(buf);
            Ok(buf.len() as u64)
        }
        fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
            let node = LockNode::new();
            let mut state = self.state.lock(&node);
            let n = buf.len().min(state.rx.len());
            for slot in buf[..n].iter_mut() {
                *slot = state.rx.pop_front().unwrap_or(0);
            }
            Ok(n as u64)
        }
        fn read_deadline(&mut self, buf: &mut [u8], _timeout_ms: u64) -> Result<u64> {
            self.read_some(buf)
        }
        fn close_chan(&mut self) {
            self.close.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn make_connection(
        epoch: u16,
        fixture: FixtureIds,
        user: &[u8],
        initial_selector: Option<[u8; 32]>,
        adopter: Option<Arc<TestResumeAdopter>>,
        vfs: SimpleVfs,
    ) -> (
        Box<dyn MntIo>,
        Box<dyn MntIo>,
        Arc<Lock<MockServerState>>,
        Arc<AtomicUsize>,
    ) {
        make_connection_with_policy(
            epoch,
            fixture,
            user,
            initial_selector,
            adopter,
            vfs,
            TransportConfig::default(),
            ServerFeaturePolicy::current(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn make_connection_with_policy(
        epoch: u16,
        fixture: FixtureIds,
        user: &[u8],
        initial_selector: Option<[u8; 32]>,
        adopter: Option<Arc<TestResumeAdopter>>,
        vfs: SimpleVfs,
        config: TransportConfig,
        policy: ServerFeaturePolicy,
    ) -> (
        Box<dyn MntIo>,
        Box<dyn MntIo>,
        Arc<Lock<MockServerState>>,
        Arc<AtomicUsize>,
    ) {
        let state = Arc::new(Lock::new(
            "test-certified-server",
            MockServerState {
                driver: Some(ServerBootstrapDriver::segmented_with_feature_policy(
                    epoch, config, user, policy,
                )),
                export: None,
                vfs: Some(Box::new(vfs)),
                factotum: MockServerFacto {
                    secret: fixture.secret,
                    cap: fixture.cap,
                    node_id: test_node_id(),
                },
                rx: VecDeque::new(),
                initial_selector,
                adopter: adopter.map(|a| a as Arc<dyn ResumeAdopter>),
                reclaims: 0,
                tattachs: 0,
                frames: 0,
                errors: 0,
            },
        ));
        let close = Arc::new(AtomicUsize::new(0));
        let io_r: Box<dyn MntIo> =
            Box::new(MockIo { state: Arc::clone(&state), close: Arc::clone(&close) });
        let io_w: Box<dyn MntIo> =
            Box::new(MockIo { state: Arc::clone(&state), close: Arc::clone(&close) });
        (io_r, io_w, state, close)
    }

    fn mount_initial(
        fixture: FixtureIds,
        initial_selector: Option<[u8; 32]>,
        vfs: SimpleVfs,
    ) -> (Arc<Mnt>, Chan, Arc<Lock<MockServerState>>, Arc<AtomicUsize>) {
        let (io_r, io_w, state, closed) =
            make_connection(9, fixture, b"ada", initial_selector, None, vfs);
        let mnt = finish_mount_protected(
            io_r,
            io_w,
            Box::new(MockClientFacto::new(fixture, test_node_id())),
            "profile=import",
            b"ada",
        )
        .expect("initial certified mount");
        let root = crate::devmnt::attach_as(&mnt, b"ada", b"").expect("initial attach");
        (mnt, root, state, closed)
    }

    #[test]
    fn certified_selector_rebind_fences_reclaims_and_resumes_streams() {
        let old_selector = [0x66u8; 32];
        let old_fixture = FixtureIds { cap: [0x41u8; 32], secret: [0x55u8; 32] };
        let mut vfs = SimpleVfs::new();
        vfs.add_file(b"file", b"");
        let (mnt, root, old_state, old_closed) =
            mount_initial(old_fixture, Some(old_selector), vfs);
        assert_eq!(mnt.session_user().as_deref(), Some(&b"ada"[..]));
        assert_eq!(mnt.resume_selector(), Some(old_selector), "initial Rattach selector captured");
        let root_fid = **root.mnt_fid.as_ref().expect("root fid");
        let (file_fid, _) = mnt.walk(root_fid, b"file").expect("walk file");
        mnt.open(file_fid, ORDWR as u8).expect("open file");
        let stream_id = 0x5151;
        mnt.stream_open(file_fid, stream_id, msg::STREAM_OPEN_WRITE).expect("open stream");
        let bytes: Vec<u8> = (0..8192).map(|i| (i % 251) as u8).collect();
        assert_eq!(
            mnt.stream_write(file_fid, stream_id, 0, &bytes[..4096]).expect("first stream half"),
            4096
        );
        assert_eq!(mnt.stream_committed(file_fid, stream_id), 4096);

        let (old_export, old_vfs) = {
            let node = LockNode::new();
            let mut state = old_state.lock(&node);
            (
                state.export.take().expect("old export"),
                state.vfs.take().expect("old vfs"),
            )
        };
        let rotated = [0x77u8; 32];
        let adopter =
            Arc::new(TestResumeAdopter::new(old_selector, rotated, old_export, old_vfs));
        let fresh_fixture = FixtureIds { cap: [0x42u8; 32], secret: [0x56u8; 32] };
        let (fresh_r, fresh_w, fresh_state, _fresh_closed) =
            make_connection(9, fresh_fixture, b"ada", None, Some(Arc::clone(&adopter)), SimpleVfs::new());
        assert_eq!(old_closed.load(Ordering::SeqCst), 0, "old transport intact before rebind");
        rebind_mount_protected(
            &mnt,
            fresh_r,
            fresh_w,
            0,
            Box::new(MockClientFacto::new(fresh_fixture, test_node_id())),
            "profile=import",
            b"ada",
        )
        .expect("protected certified rebind");
        assert_eq!(adopter.calls.load(Ordering::SeqCst), 1);
        assert_eq!(mnt.resume_selector(), Some(rotated), "rotated selector installed");
        assert!(old_closed.load(Ordering::SeqCst) >= 1, "old transport fenced/closed");
        assert_eq!(mnt.sealed_token_for_test(file_fid), Some(fresh_fixture.cap));
        let (reclaims, errors, tattachs) = {
            let node = LockNode::new();
            let state = fresh_state.lock(&node);
            (state.reclaims, state.errors, state.tattachs)
        };
        assert_eq!(errors, 0, "server handled the adopted session cleanly");
        assert!(reclaims >= 2, "both live fids were reclaimed ({reclaims})");
        assert!(tattachs >= 1, "adoption Tattach reached the server");
        assert_eq!(mnt.stream_committed(file_fid, stream_id), 4096, "stream cursor preserved");
        assert_eq!(
            mnt.stream_write(file_fid, stream_id, 0, &bytes).expect("resumed stream write"),
            4096,
            "only the uncommitted half crosses the new link"
        );
        assert_eq!(mnt.stream_committed(file_fid, stream_id), 8192);
        mnt.stream_fin(file_fid, stream_id).expect("finish stream");
        let first_half = mnt.read(file_fid, 0, 4096).expect("read first file half");
        let second_half = mnt.read(file_fid, 4096, 4096).expect("read second file half");
        assert_eq!(first_half, bytes[..4096], "adopted VFS first half survives");
        assert_eq!(second_half, bytes[4096..], "adopted VFS second half survives");
    }

    #[test]
    fn certified_selector_rebind_missing_or_wrong_selector_leaves_mount_untouched() {
        let old_selector = [0x61u8; 32];
        let old_fixture = FixtureIds { cap: [0x43u8; 32], secret: [0x57u8; 32] };
        let mut vfs = SimpleVfs::new();
        vfs.add_file(b"file", b"");
        let (mnt, root, old_state, old_closed) =
            mount_initial(old_fixture, Some(old_selector), vfs);
        let root_fid = **root.mnt_fid.as_ref().expect("root fid");
        let (file_fid, _) = mnt.walk(root_fid, b"file").expect("walk file");
        let old_handle = mnt.sealed_handle_for_test(file_fid).expect("old handle");

        let (old_export, old_vfs) = {
            let node = LockNode::new();
            let mut state = old_state.lock(&node);
            (
                state.export.take().expect("old export"),
                state.vfs.take().expect("old vfs"),
            )
        };
        let adopter =
            Arc::new(TestResumeAdopter::new(old_selector, [0x79u8; 32], old_export, old_vfs));
        let fresh_fixture = FixtureIds { cap: [0x44u8; 32], secret: [0x58u8; 32] };
        let wrong = [0x62u8; 32];
        mnt.set_resume_selector(wrong);
        let (fresh_r, fresh_w, fresh_state, _fresh_closed) =
            make_connection(9, fresh_fixture, b"ada", None, Some(Arc::clone(&adopter)), SimpleVfs::new());
        let err = rebind_mount_protected(
            &mnt,
            fresh_r,
            fresh_w,
            0,
            Box::new(MockClientFacto::new(fresh_fixture, test_node_id())),
            "profile=import",
            b"ada",
        )
        .expect_err("wrong selector must fail");
        assert_eq!(err, "aead: rebind adoption refused");
        assert_eq!(adopter.calls.load(Ordering::SeqCst), 1);
        assert!(adopter.remaining(), "detached state not consumed on rejection");
        assert_eq!(old_closed.load(Ordering::SeqCst), 0, "old transport not fenced");
        assert_eq!(mnt.resume_selector(), Some(wrong), "selector unchanged");
        assert_eq!(mnt.sealed_handle_for_test(file_fid), Some(old_handle), "fids unchanged");
        let (reclaims, errors) = {
            let node = LockNode::new();
            let state = fresh_state.lock(&node);
            (state.reclaims, state.errors)
        };
        assert_eq!(reclaims, 0);
        assert_eq!(errors, 0, "rejection was a sealed Rerror, not a transport error");

        // A mount whose initial Rattach emitted no selector cannot start rebind.
        let no_sel_fixture = FixtureIds { cap: [0x45u8; 32], secret: [0x59u8; 32] };
        let (no_sel_mnt, _root, no_sel_state, no_sel_closed) =
            mount_initial(no_sel_fixture, None, SimpleVfs::new());
        assert_eq!(no_sel_mnt.resume_selector(), None);
        let (next_r, next_w, next_state, _) =
            make_connection(9, fresh_fixture, b"ada", None, None, SimpleVfs::new());
        let err = rebind_mount_protected(
            &no_sel_mnt,
            next_r,
            next_w,
            0,
            Box::new(MockClientFacto::new(fresh_fixture, test_node_id())),
            "profile=import",
            b"ada",
        )
        .expect_err("missing selector must fail");
        assert_eq!(err, "aead: no resume selector for rebind");
        assert_eq!(no_sel_closed.load(Ordering::SeqCst), 0);
        let untouched = {
            let node = LockNode::new();
            let state = next_state.lock(&node);
            state.frames == 0 && state.export.is_none()
        };
        assert!(untouched, "missing selector fails before any network/mount mutation");
        let _ = no_sel_state;
    }

    #[test]
    fn certified_multipath_mount_installs_authenticated_routes() {
        let fixture = FixtureIds { cap: [0x47u8; 32], secret: [0x5bu8; 32] };
        let (io_r, io_w, state, _closed) = make_connection_with_policy(
            9,
            fixture,
            b"ada",
            Some([0x66u8; 32]),
            None,
            SimpleVfs::new(),
            TransportConfig::datagram(8192),
            ServerFeaturePolicy { supported: crate::features::CERTIFIED_SERVER_FEATURES },
        );
        let endpoints = alloc::vec![
            Endpoint::new([0xaa; 16], 4001),
            Endpoint::new([0xbb; 16], 4002),
        ];
        let options = CertifiedClientOptions::datagram([0x11; 16], &endpoints, true);
        let mnt = finish_mount_protected_with_options(
            io_r,
            io_w,
            Box::new(MockClientFacto::new(fixture, test_node_id())),
            "profile=import",
            b"ada",
            &options,
        )
        .expect("multipath certified mount");
        assert_eq!(mnt.negotiated_features(), crate::features::CERTIFIED_SERVER_FEATURES);
        assert!(mnt.multipath_enabled());
        assert_eq!(mnt.route_infos().len(), endpoints.len());
        let export_features = {
            let node = LockNode::new();
            let state = state.lock(&node);
            state.export.as_ref().expect("server export").negotiated_features()
        };
        assert_eq!(export_features, crate::features::CERTIFIED_SERVER_FEATURES);
    }

    #[test]
    fn certified_multipath_required_empty_routes_fails_before_auth() {
        let fixture = FixtureIds { cap: [0x48u8; 32], secret: [0x5cu8; 32] };
        let (io_r, io_w, state, _closed) = make_connection_with_policy(
            9,
            fixture,
            b"ada",
            Some([0x66u8; 32]),
            None,
            SimpleVfs::new(),
            TransportConfig::datagram(8192),
            ServerFeaturePolicy { supported: crate::features::CERTIFIED_SERVER_FEATURES },
        );
        let options = CertifiedClientOptions::datagram([0x11; 16], &[], true);
        let err = finish_mount_protected_with_options(
            io_r,
            io_w,
            Box::new(MockClientFacto::new(fixture, test_node_id())),
            "profile=import",
            b"ada",
            &options,
        )
        .expect_err("multipath without authenticated routes must fail");
        assert!(err.contains("multipath"), "error names multipath: {err}");
        let node = LockNode::new();
        let state = state.lock(&node);
        assert!(state.export.is_none(), "no authenticated export was bound");
        assert_eq!(state.frames, 1, "only the cleartext Tversion ran");
    }

    #[test]
    fn certified_multipath_rebind_requires_multipath_and_keeps_mount() {
        let fixture = FixtureIds { cap: [0x49u8; 32], secret: [0x5du8; 32] };
        let (io_r, io_w, state, old_closed) = make_connection_with_policy(
            9,
            fixture,
            b"ada",
            Some([0x66u8; 32]),
            None,
            SimpleVfs::new(),
            TransportConfig::datagram(8192),
            ServerFeaturePolicy { supported: crate::features::CERTIFIED_SERVER_FEATURES },
        );
        let endpoints = alloc::vec![
            Endpoint::new([0xaa; 16], 4001),
            Endpoint::new([0xbb; 16], 4002),
        ];
        let options = CertifiedClientOptions::datagram([0x11; 16], &endpoints, true);
        let mnt = finish_mount_protected_with_options(
            io_r,
            io_w,
            Box::new(MockClientFacto::new(fixture, test_node_id())),
            "profile=import",
            b"ada",
            &options,
        )
        .expect("multipath certified mount");
        let old_selector = [0x66u8; 32];
        mnt.set_resume_selector(old_selector);
        let (old_export, old_vfs) = {
            let node = LockNode::new();
            let mut state = state.lock(&node);
            (
                state.export.take().expect("old export"),
                state.vfs.take().expect("old vfs"),
            )
        };
        let adopter = Arc::new(TestResumeAdopter::new(old_selector, [0x77u8; 32], old_export, old_vfs));
        let fresh_fixture = FixtureIds { cap: [0x4au8; 32], secret: [0x5eu8; 32] };
        let (fresh_r, fresh_w, fresh_state, _fresh_closed) = make_connection_with_policy(
            9,
            fresh_fixture,
            b"ada",
            None,
            Some(Arc::clone(&adopter)),
            SimpleVfs::new(),
            TransportConfig::datagram(8192),
            ServerFeaturePolicy::current(),
        );
        let err = rebind_mount_protected_with_options(
            &mnt,
            fresh_r,
            fresh_w,
            0,
            Box::new(MockClientFacto::new(fresh_fixture, test_node_id())),
            "profile=import",
            b"ada",
            &options,
        )
        .expect_err("rebind returning fewer required features must fail");
        assert!(err.contains("required"), "error names missing requirement: {err}");
        assert_eq!(adopter.calls.load(Ordering::SeqCst), 0, "no adoption side effect");
        assert_eq!(old_closed.load(Ordering::SeqCst), 0, "old transport untouched");
        assert_eq!(mnt.resume_selector(), Some(old_selector));
        assert!(mnt.multipath_enabled(), "no active downgrade");
        assert_eq!(mnt.route_infos().len(), endpoints.len());
        let untouched = {
            let node = LockNode::new();
            let state = fresh_state.lock(&node);
            state.export.is_none()
        };
        assert!(untouched, "fresh authenticated export was never bound");
    }
}
