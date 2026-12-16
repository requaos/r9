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
use crate::chan::{self, tlv, wire, PAGE_LEN};
use crate::dat::{Chan, Qid, QTDIR, QTFILE};
use crate::devmnt::{
    Dialect, FactotumExchange, FactotumRpcChan, Mnt, MntIo, Negotiated, RekeyPump, SealedHandles,
    SealedReadDone, SealedTransport, StreamCredit, Volatility,
};
use crate::exportfs::{ExportVfs, StreamEngine, StreamReply};
use crate::fid::{FidEntry, FidTable, StatefulHandle, VolatilityClass};
use crate::mcslock::{Lock, LockNode};
use crate::pager_bridge::BulkPagePager;
use crate::smp::LockRank;
use crate::Result;

/// The negotiated msize the synthetic loopback agrees on (the transport
/// default, equal to the epoch the fixture's canonical handshake uses).
const MSIZE: u32 = 8192;

/// The loopback's wall clock reading: the gate-only server never re-keys and
/// no deadline is armed, so a constant zero is the fixture's fake clock.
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
        if n == 0 {
            return Err("aeadloop: loopback eof before a message completed");
        }
        got += n;
    }
    Ok(())
}

fn reply_data_len(message: &Msg) -> usize {
    match message {
        Msg::Rstream { data, .. } => data.len(),
        _ => 0,
    }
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
    let max_frame = (max_msize as usize).saturating_add(PAGE_LEN);
    if size > max_frame {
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
}

/// The server end of the loopback: the real `FidTable`, the real `Session`,
/// and the plain-handshake state, all behind one ranked `Lock` (DevTop).
struct LoopServer {
    link: Arc<LoopLink>,
    handshake: Option<Handshake>,
    session: Option<Session>,
    secret: Key,
    config: TransportConfig,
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
        LoopServer {
            link,
            handshake: Some(Handshake::new(Role::Server, TransportConfig::default())),
            session: None,
            secret,
            config: TransportConfig::default(),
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
            let Msg::Tversion { msize: offer, .. } = msg::decode_body(typ, &frame[7..])? else {
                return Err("aeadloop: malformed Tversion");
            };
            let answer = offer.min(MSIZE);
            self.config.msize = answer;
            self.handshake = Some(Handshake::new(Role::Server, self.config));
            self.absorb(frame);
            let mut body = encoded_body(&Msg::Rversion {
                msize: answer,
                version: chan::VERSION_AEAD.to_vec(),
            })?;
            // Append `epoch[2]` so a reconnecting client can reclaim its handles.
            body.extend_from_slice(&self.table.epoch().to_le_bytes());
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
            self.session = Some(handshake.finish(self.secret.clone()));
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
        let (typ, tag, handle, body) = {
            let session = self.session.as_mut().ok_or("aeadloop: no server session")?;
            let lane = if packet.len() >= 5 && packet[4] == wire::TSTREAM {
                MeshLane::BulkPage
            } else {
                MeshLane::Control
            };
            let verified = session
                .receive_lane(&mut packet, NOW, lane)
                .map_err(|_| "aeadloop: server receive failed")?;
            let header = *verified.header();
            (header.typ, header.tag, header.fid_handle, verified.body().to_vec())
        };
        Ok(Opened { msg: msg::decode_body(typ, &body)?, tag, handle })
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

    fn serve(&mut self, opened: Opened) -> Result<()> {
        if let Msg::Tstream {
            fid_handle,
            stream_id,
            flags,
            offset,
            count,
            data,
        } = &opened.msg
        {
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
            Msg::Twrite { offset, data, .. } => match self.resolve(&opened.handle) {
                Ok(source) => match self.vfs.write(&qid_for(source.qid_path), offset, &data) {
                    Ok(count) => self.reply(opened.tag, opened.handle, &Msg::Rwrite { count }),
                    Err(_) => self.rerror(opened.tag),
                },
                Err(_) => self.rerror(opened.tag),
            },
            Msg::Tread { offset, count, .. } => match self.resolve(&opened.handle) {
                Ok(source) => {
                    let data = self
                        .vfs
                        .read(&qid_for(source.qid_path), offset, count)
                        .unwrap_or_default();
                    self.reply_data(opened.tag, opened.handle, &Msg::Rread { data }, source.qid_path)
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

    /// Seal a data reply: a volatile qid carries the unpadded body and its
    /// class, so `PAGE_ALIGNED` is clear (RFC §6.2/§7).
    fn reply_data(&mut self, tag: u16, handle: [u8; 8], message: &Msg, path: u64) -> Result<()> {
        let volatile = Self::class_for(path) == VolatilityClass::Volatile;
        let body = if volatile {
            match message {
                Msg::Rread { data } => {
                    let mut out = Vec::with_capacity(4 + data.len());
                    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                    out.extend_from_slice(data);
                    out
                }
                _ => encoded_body(message)?,
            }
        } else {
            encoded_body(message)?
        };
        let exts = if volatile {
            Self::vol_exts(path, 1)
        } else {
            crate::chan::tlv::Exts::default()
        };
        let typ = msg::opcode(message);
        let packet = {
            let session = self.session.as_mut().ok_or("aeadloop: no server session")?;
            session
                .seal(typ, tag, handle, &exts, &body, NOW)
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
        let body = if volatile {
            let mut out = Vec::with_capacity(16 + reply_data_len(&message));
            if let Msg::Rstream { stream_id, chunk_seq, data } = &message {
                out.extend_from_slice(&stream_id.to_le_bytes());
                out.extend_from_slice(&chunk_seq.to_le_bytes());
                out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                out.extend_from_slice(data);
            }
            out
        } else {
            encoded_body(&message)?
        };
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
                .seal_lane(MeshLane::BulkPage, wire::RSTREAM, tag, [0u8; 8], &exts, &body, NOW)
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
            session
                .seal(typ, tag, handle, &exts, &body, NOW)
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
}

// ---------------------------------------------------------------------------
// The client sealed adapter: plaintext Mnt <-> sealed 9P2000.aead
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct PendingNewFid {
    fid: u32,
    /// `None` for `Tattach`; `Some(nwname)` for `Twalk`.
    expected_walks: Option<u16>,
}

impl PendingNewFid {
    fn succeeded(self, message: &Msg) -> bool {
        match (self.expected_walks, message) {
            (None, Msg::Rattach { .. }) => true,
            (Some(nwname), Msg::Rwalk { wqid }) => wqid.len() == nwname as usize,
            _ => false,
        }
    }
}

/// The client's sealed state: the real `Session`, the client-fid to
/// server-handle map, the tags awaiting a new-fid reply, the raw link halves
/// the live re-key pump drives, and the factotum seam for each exchange.
pub(crate) struct ClientSealed {
    session: Lock<Session>,
    handles: Lock<Vec<(u32, [u8; 8])>>,
    pending: Lock<Vec<(u16, PendingNewFid)>>,
    raw_w: Lock<Arc<Lock<Box<dyn MntIo>>>>,
    raw_r: Lock<Arc<Lock<Box<dyn MntIo>>>>,
    exchange: Lock<Option<Box<dyn FactotumRpcChan>>>,
    plain: Lock<VecDeque<u8>>,
    stream_credit: Lock<BTreeMap<u32, u32>>,
    volatility: Option<Arc<Volatility>>,
    pending_fid: Lock<Vec<(u16, u32)>>,
    tokens: Lock<Vec<(u32, [u8; 32])>>,
    /// Page-aligned reads awaiting sealed staging: tag, first vpage, pager,
    /// completion slot.
    sealed_reads: Lock<Vec<(u16, usize, Arc<dyn BulkPagePager>, Arc<SealedReadDone>)>>,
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
            session: Lock::new("aeadloop-client-session", session),
            handles: Lock::new("aeadloop-client-handles", Vec::new()),
            pending: Lock::new("aeadloop-client-pending", Vec::new()),
            raw_w: Lock::new("aeadloop-client-raw-w", raw_w),
            raw_r: Lock::new("aeadloop-client-raw-r", raw_r),
            exchange: Lock::new("aeadloop-client-exchange", exchange),
            plain: Lock::new("aeadloop-client-plain", VecDeque::new()),
            stream_credit: Lock::new("aeadloop-client-credit", BTreeMap::new()),
            volatility,
            pending_fid: Lock::new("aeadloop-client-fid", Vec::new()),
            tokens: Lock::new("aeadloop-client-tokens", Vec::new()),
            sealed_reads: Lock::new("aeadloop-client-sealed-reads", Vec::new()),
            me: Lock::new("aeadloop-client-me", Weak::new()),
        }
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

    fn has_sealed_read(&self, tag: u16) -> bool {
        let node = LockNode::new();
        self.sealed_reads
            .lock(&node)
            .iter()
            .any(|(pending, ..)| *pending == tag)
    }

    fn take_sealed_read(
        &self,
        tag: u16,
    ) -> Option<(usize, Arc<dyn BulkPagePager>, Arc<SealedReadDone>)> {
        let node = LockNode::new();
        let mut guard = self.sealed_reads.lock(&node);
        let pos = guard.iter().position(|(pending, ..)| *pending == tag)?;
        let (_, first, pager, done) = guard.remove(pos);
        Some((first, pager, done))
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
            volatility.set_fid_class(fid, value.class, value.lease_gen);
        }
        if let Some(token) = exts.cap_token {
            self.set_token(fid, *token);
        }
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
        let Some(prio) = exts.stream_prio else { return };
        let stream_id = u32::from_le_bytes([body[0], body[1], body[2], body[3]]);
        let node = LockNode::new();
        self.stream_credit.lock(&node).insert(stream_id, prio & 0x3fff_ffff);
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
        let plain_body = plain_reply_body(&message)?;
        let mut frame = Vec::with_capacity(7 + plain_body.len());
        frame.extend_from_slice(&((7 + plain_body.len()) as u32).to_le_bytes());
        frame.push(typ);
        frame.extend_from_slice(&tag.to_le_bytes());
        frame.extend_from_slice(&plain_body);
        Ok(frame)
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
            let mut prefix = [0u8; 4];
            read_exact(io, &mut prefix)?;
            let len = session
                .frame_len(&prefix)
                .map_err(|_| "aeadloop: bad re-key reply length")?;
            let mut packet = alloc::vec![0u8; len];
            packet[..4].copy_from_slice(&prefix);
            read_exact(io, &mut packet[4..])?;
            let (typ, tag, handle, body, ext_mask, tlvs) = {
                let lane = if packet.len() >= 5 && packet[4] == wire::RSTREAM {
                    MeshLane::BulkPage
                } else {
                    MeshLane::Control
                };
                let verified = match session.receive_lane(&mut packet, NOW, lane) {
                    Ok(verified) => verified,
                    Err(_) => {
                        crate::println!("mesh: rekey client receive failed len={len}");
                        return Err("aeadloop: re-key receive failed");
                    }
                };
                let header = *verified.header();
                (
                    header.typ,
                    header.tag,
                    header.fid_handle,
                    verified.body().to_vec(),
                    header.ext_mask,
                    verified.tlvs().to_vec(),
                )
            };
            self.record_credit(typ, &body, ext_mask, &tlvs);
            self.record_meta(typ, tag, &body, ext_mask, &tlvs);
            let message = msg::decode_body(typ, &body)?;
            if is_rekey_traffic(tag, &message) {
                return Ok((tag, message));
            }
            let frame = self.absorb_frame(typ, tag, handle, &body)?;
            on_plain(frame);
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
    fn swap_transport(
        &self,
        session: Session,
        raw_r: Arc<Lock<Box<dyn MntIo>>>,
        raw_w: Arc<Lock<Box<dyn MntIo>>>,
    ) -> Result<()> {
        {
            let node = LockNode::new();
            let mut current = self.session.lock(&node);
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
            self.pending.lock(&node).clear();
        }
        {
            let node = LockNode::new();
            self.pending_fid.lock(&node).clear();
        }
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
        let done = Arc::new(SealedReadDone::new());
        let node = LockNode::new();
        let mut reads = self.sealed_reads.lock(&node);
        if reads.iter().any(|(pending, ..)| *pending == tag) {
            return Err("aeadloop: tag already awaits a sealed read");
        }
        reads.push((tag, first_vpage, pager, Arc::clone(&done)));
        Ok(done)
    }

    fn cancel_sealed_read(&self, tag: u16) {
        let _ = self.take_sealed_read(tag);
    }

    fn bulkpage_mount(&self) -> Option<(u16, u32, [crypto::lane::LaneKeys; MeshLane::COUNT])> {
        let node = LockNode::new();
        let session = self.session.lock(&node);
        Some((
            crate::pager_bridge::DEFAULT_MOUNT_ID,
            session.generation(),
            session.recv_keys_snapshot(),
        ))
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
        let mut raw_w = raw_w.lock(&node);
        let mut raw_r = raw_r.lock(&node);
        let mut session = self.session.lock(&node);
        let mut exchange_guard = self.exchange.lock(&node);
        let Some(rpc) = exchange_guard.as_mut() else {
            return Err("aeadloop: re-key without a factotum exchange");
        };
        let mut exchange = FactotumExchange::new(&mut **rpc, Role::Client);
        let mut packets = session
            .rekey_step(&mut exchange, None, NOW)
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
                NOW,
            )
            .map_err(|_| "aeadloop: re-key step refused")?;
            let mut extra = session
                .rekey_step(&mut exchange, None, NOW)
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
}

/// Rebuild the plaintext `9P2000` body a base client expects from a decoded
/// message.  The sealed wire pads a data message's data area to whole pages
/// (`msg::write_padded`), but `devmnt::Mnt` is a *plain* client and requires
/// `Rread.count == the remaining body` exactly, so an `Rread` is re-emitted
/// with just `count[4] data[count]`.  Every other reply encodes unpadded.
fn plain_reply_body(message: &Msg) -> Result<Vec<u8>> {
    match message {
        Msg::Rread { data } => {
            let mut body = Vec::with_capacity(4 + data.len());
            body.extend_from_slice(&(data.len() as u32).to_le_bytes());
            body.extend_from_slice(data);
            Ok(body)
        }
        _ => encoded_body(message),
    }
}

/// Pad a client plaintext data body to the whole-page shape the sealed wire
/// carries (the mirror of `msg::write_padded` for `Twrite`/`Tstream`).
fn pad_client_body(typ: u8, body: &[u8]) -> Vec<u8> {
    let params_len = match typ {
        wire::TWRITE => 16,
        // Tstream: the 8-byte handle slot plus the 20-byte StreamParamBlock.
        wire::TSTREAM => 28,
        _ => return body.to_vec(),
    };
    if body.len() < params_len {
        return body.to_vec();
    }
    let mut out = Vec::with_capacity(body.len() + PAGE_LEN);
    out.extend_from_slice(&body[..params_len]);
    let data = &body[params_len..];
    out.extend_from_slice(data);
    let rem = data.len() % PAGE_LEN;
    if rem != 0 {
        out.resize(out.len() + (PAGE_LEN - rem), 0);
    }
    out
}

/// The plaintext-to-sealed write half the client `Mnt` sends through.
pub(crate) struct SealedWriteIo {
    inner: Arc<Lock<Box<dyn MntIo>>>,
    sealed: Arc<ClientSealed>,
}

impl MntIo for SealedWriteIo {
    fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
        if buf.len() < 7 {
            return Err("aeadloop: runt client frame");
        }
        let typ = buf[4];
        let tag = u16::from_le_bytes([buf[5], buf[6]]);
        let body = &buf[7..];
        let fid = if typ != wire::TRECLAIM && body.len() >= 4 {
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
        let handle = fid.map(|f| self.sealed.handle_for(f)).unwrap_or([0u8; 8]);
        let volatile = matches!(typ, wire::TWRITE | wire::TSTREAM)
            && fid.is_some_and(|f| !self.sealed.page_aligned(f));
        let mut wire_body = if volatile { body.to_vec() } else { pad_client_body(typ, body) };
        if typ == wire::TSTREAM && wire_body.len() >= 8 {
            // The plaintext body carries the client fid in its 8-byte handle
            // slot; the sealed header carries the server-assigned handle, and
            // the server mirrors it back in the body for its stream engine.
            wire_body[0..8].copy_from_slice(&handle);
        }
        let exts = crate::chan::tlv::Exts {
            qid_volatility: volatile.then_some(QidVolatility {
                class: 0x80,
                lease_gen: 0,
                granted_mode: 0,
            }),
            ..crate::chan::tlv::Exts::default()
        };
        let packet = {
            let node = LockNode::new();
            let mut session = self.sealed.session.lock(&node);
            let lane = if typ == wire::TSTREAM { MeshLane::BulkPage } else { MeshLane::Control };
            session
                .seal_lane(lane, typ, tag, handle, &exts, &wire_body, NOW)
                .map_err(|_| "aeadloop: client seal failed")?
        };
        if typ == wire::TATTACH {
            if let Some(fid) = fid {
                self.sealed
                    .record_pending(tag, PendingNewFid { fid, expected_walks: None });
            }
        }
        if let Some((newfid, nwname)) = walk_target {
            self.sealed
                .record_pending(tag, PendingNewFid { fid: newfid, expected_walks: Some(nwname) });
        }
        if (typ == wire::TOPEN || typ == wire::TCREATE)
            && let Some(fid) = fid
        {
            self.sealed.record_pending_fid(tag, fid);
        }
        let write_res = {
            let node = LockNode::new();
            let mut inner = self.inner.lock(&node);
            inner.write_msg(&packet)
        };
        let written = match write_res {
            Ok(w) => w as usize,
            Err(e) => {
                let _ = self.sealed.take_pending(tag);
                let _ = self.sealed.take_pending_fid(tag);
                return Err(e);
            }
        };
        if written != packet.len() {
            let _ = self.sealed.take_pending(tag);
            let _ = self.sealed.take_pending_fid(tag);
            return Err("aeadloop: short sealed write on the loopback");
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
        let mut prefix = [0u8; 4];
        let len = {
            let node = LockNode::new();
            let mut inner = self.inner.lock(&node);
            read_exact_deadline(&mut **inner, &mut prefix, timeout_ms)?;
            let mut session = self.sealed.session.lock(&node);
            session.frame_len(&prefix).map_err(|_| "aeadloop: bad sealed reply length")?
        };
        let mut packet = alloc::vec![0u8; len];
        packet[..4].copy_from_slice(&prefix);
        {
            let node = LockNode::new();
            let mut inner = self.inner.lock(&node);
            read_exact_deadline(&mut **inner, &mut packet[4..], timeout_ms)?;
        }
        let peek_tag = u16::from_le_bytes([packet[5], packet[6]]);
        let wants_staged = self.sealed.has_sealed_read(peek_tag)
            && packet[4] == wire::RREAD
            && wire::FrameFlags::is_page_aligned(packet[7]);
        let (typ, tag, handle, body, ext_mask, tlvs) = {
            let node = LockNode::new();
            let mut session = self.sealed.session.lock(&node);
            let verified = if wants_staged {
                let unverified = wire::Unverified::new(&mut packet, session.msize())
                    .map_err(|_| "aeadloop: bad sealed bulk reply")?;
                session
                    .open_lane(MeshLane::BulkPage, unverified, NOW, false)
                    .map_err(|_| "aeadloop: client bulk receive failed")?
            } else if packet.len() >= 5 && packet[4] == wire::RSTREAM {
                session
                    .receive_lane(&mut packet, NOW, MeshLane::BulkPage)
                    .map_err(|_| "aeadloop: client receive failed")?
            } else {
                session
                    .receive(&mut packet, NOW)
                    .map_err(|_| "aeadloop: client receive failed")?
            };
            let header = *verified.header();
            if let Some((first, pager, done)) = self.sealed.take_sealed_read(header.tag) {
                if wants_staged {
                    let ciphertext = verified.body().to_vec();
                    let result = pager.stage_bulk(&session, &verified, &ciphertext, first);
                    done.complete(result);
                    let frame = plain_frame(wire::RREAD, header.tag, &0u32.to_le_bytes());
                    self.sealed.plain.lock(&node).extend(frame);
                    return Ok(());
                }
                done.complete(Err("aeadloop: not a page-aligned Rread"));
            }
            (
                header.typ,
                header.tag,
                header.fid_handle,
                verified.body().to_vec(),
                header.ext_mask,
                verified.tlvs().to_vec(),
            )
        };
        self.sealed.record_credit(typ, &body, ext_mask, &tlvs);
        self.sealed.record_meta(typ, tag, &body, ext_mask, &tlvs);
        let frame = self.sealed.absorb_frame(typ, tag, handle, &body)?;
        let node = LockNode::new();
        self.sealed.plain.lock(&node).extend(frame);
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
    raw_r: Box<dyn MntIo>,
    raw_w: Box<dyn MntIo>,
    msize: u32,
) -> Arc<Mnt> {
    let raw_w = Arc::new(Lock::new("aeadloop-raw-w", raw_w));
    let raw_r = Arc::new(Lock::new("aeadloop-raw-r", raw_r));
    let volatility = Arc::new(Volatility::new());
    let sealed = Arc::new(ClientSealed::new(
        session,
        exchange,
        Arc::clone(&raw_w),
        Arc::clone(&raw_r),
        Some(Arc::clone(&volatility)),
    ));
    sealed.settle_self();
    let sealed_r: Box<dyn MntIo> = Box::new(SealedReadIo {
        inner: Arc::clone(&raw_r),
        sealed: Arc::clone(&sealed),
    });
    let sealed_w: Box<dyn MntIo> = Box::new(SealedWriteIo {
        inner: Arc::clone(&raw_w),
        sealed: Arc::clone(&sealed),
    });
    Arc::new(Mnt::sealed_session(
        sealed_r,
        sealed_w,
        msize,
        Some(sealed.clone()),
        Some(sealed.clone()),
        Some(volatility),
        Some(sealed.clone()),
        Some(sealed),
    ))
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
    let (mut handshake, mut raw_r, mut raw_w) =
        handoff.into_handshake(Role::Client, TransportConfig::default());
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
    Ok(wrap_sealed(session, None, raw_r, raw_w, msize))
}

/// Finish a live `9P2000.aead` client mount whose session secret comes from
/// a real Noise exchange: `begin` yields Msg1, the server's `Tread` reply
/// carries Msg2, `exchange` consumes it to `done`, and the secret is
/// returned by `session_secret`.  The fixed-seam [`finish_mount`] is
/// unchanged.
pub(crate) fn finish_mount_noise(
    io_r: alloc::boxed::Box<dyn MntIo>,
    io_w: alloc::boxed::Box<dyn MntIo>,
    offer: u32,
    mut factotum: Box<dyn FactotumRpcChan>,
) -> Result<Arc<Mnt>> {
    let negotiated = Mnt::negotiate_dialect(io_r, io_w, offer, Dialect::Aead)?;
    let Negotiated::Aead(handoff) = negotiated else {
        return Err("aead: an aead negotiation returned a plain session");
    };
    let msize = handoff.msize;
    let (mut handshake, mut raw_r, mut raw_w) =
        handoff.into_handshake(Role::Client, TransportConfig::default());
    let msg1 = factotum.begin(Role::Client).map_err(|_| "aead: factotum begin refused")?;
    plain_step(&mut *raw_w, &mut *raw_r, &mut handshake, &tauth_frame()?, wire::RAUTH, msize)?;
    plain_step(&mut *raw_w, &mut *raw_r, &mut handshake, &twrite_frame(&msg1)?, wire::RWRITE, msize)?;
    let rread = plain_step(&mut *raw_w, &mut *raw_r, &mut handshake, &tread_frame()?, wire::RREAD, msize)?;
    let msg2 = rread_data(&rread)?;
    factotum.exchange(&msg2).map_err(|_| "aead: factotum exchange refused")?;
    let secret = factotum.session_secret().map_err(|_| "aead: factotum secret refused")?;
    let session = handshake.finish(secret);
    Ok(wrap_sealed(session, Some(factotum), raw_r, raw_w, msize))
}

/// The fresh SealRebind: negotiate, finish the plain afid exchange and the
/// Noise handshake over new halves, swap the live mount's transport in place,
/// replay `Treclaim` for every active handle, and resume every open
/// `Tstream` at its last committed 4 KiB cursor.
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
    let (mut handshake, mut raw_r, mut raw_w) =
        handoff.into_handshake(Role::Client, TransportConfig::default());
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

/// The factotum-certified rebind: a fresh `Noise_IKpsk2` exchange over the
/// new link yields the session secret, then the same swap/reclaim/resume.
pub(crate) fn rebind_mount_noise(
    mnt: &Mnt,
    io_r: alloc::boxed::Box<dyn MntIo>,
    io_w: alloc::boxed::Box<dyn MntIo>,
    offer: u32,
    mut factotum: Box<dyn FactotumRpcChan>,
) -> Result<()> {
    let negotiated = Mnt::negotiate_dialect(io_r, io_w, offer, Dialect::Aead)?;
    let Negotiated::Aead(handoff) = negotiated else {
        return Err("aead: a plain negotiation cannot rebind a sealed mount");
    };
    let msize = handoff.msize;
    let epoch = rversion_epoch(&handoff.rversion)?;
    let (mut handshake, mut raw_r, mut raw_w) =
        handoff.into_handshake(Role::Client, TransportConfig::default());
    let msg1 = factotum.begin(Role::Client).map_err(|_| "aead: factotum begin refused")?;
    plain_step(&mut *raw_w, &mut *raw_r, &mut handshake, &tauth_frame()?, wire::RAUTH, msize)?;
    plain_step(&mut *raw_w, &mut *raw_r, &mut handshake, &twrite_frame(&msg1)?, wire::RWRITE, msize)?;
    let rread = plain_step(&mut *raw_w, &mut *raw_r, &mut handshake, &tread_frame()?, wire::RREAD, msize)?;
    let msg2 = rread_data(&rread)?;
    factotum.exchange(&msg2).map_err(|_| "aead: factotum exchange refused")?;
    let secret = factotum.session_secret().map_err(|_| "aead: factotum secret refused")?;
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

/// The `epoch[2]` tail of an `Rversion` (0 when a legacy reply omits it).
fn rversion_epoch(frame: &[u8]) -> Result<u16> {
    if frame.len() < 13 || frame[4] != wire::RVERSION {
        return Err("aead: the rebind reply is not an Rversion");
    }
    let vlen = u16::from_le_bytes([frame[11], frame[12]]) as usize;
    let at = 13 + vlen;
    if frame.len() >= at + 2 {
        Ok(u16::from_le_bytes([frame[at], frame[at + 1]]))
    } else {
        Ok(0)
    }
}

fn rread_data(frame: &[u8]) -> Result<Vec<u8>> {
    if frame.len() < 11 || frame[4] != wire::RREAD {
        return Err("aead: the exchange reply is not an Rread");
    }
    let Msg::Rread { data } = msg::decode_body(wire::RREAD, &frame[7..])
        .map_err(|_| "aead: malformed exchange Rread")?
    else {
        return Err("aead: the exchange reply is not an Rread");
    };
    Ok(data)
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
    let root = crate::devmnt::attach(&mnt, b"")?;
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
                let body = encoded_body(&Msg::Rversion { msize: 8192, version: b"9P2000".to_vec() })?;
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

    /// `mount(2)`'s `MAEAD` leg end to end: spec, Noise bootstrap through a
    /// (fake) factotum, sealed Tattach and read, `#m` registration, session
    /// reuse, plain-session refusal, and the factotum kept for re-keys.
    #[test]
    fn maead_mount_seals_attaches_registers_reuses_and_refuses_plain() {
        use core::sync::atomic::Ordering::SeqCst;
        let _g = global_guard();
        reset_global();
        assert_eq!(
            crate::mesh::parse_aead_spec(b"dom=mesh role=server").err(),
            Some("mount: unknown aead spec attribute"),
            "the spec takes dom, node and aname only"
        );
        let spec = crate::mesh::parse_aead_spec(b"dom=mesh node=0a").expect("spec");
        let table = Arc::new(FidTable::synthetic(domain_key(), 1));
        let (io_r, io_w) = rebind_link(&table);
        let (factotum, begins, dropped) = fake_factotum();
        let mnt = crate::mesh::aead_session(None, false, || Ok((io_r, io_w, factotum)))
            .expect("the MAEAD bootstrap seals the session");
        assert!(mnt.sealed_transport().is_some(), "the session is 9P2000.aead");
        assert_eq!(begins.load(SeqCst), 1, "one Noise start");

        let root = crate::mesh::aead_attach(&mnt, &spec).expect("the sealed Tattach");
        assert_eq!(read_file(&root, 0), expected_file(0), "the sealed mount serves the file");
        assert_eq!(crate::mesh::registered_count(&mnt), 1, "the mount joined #m");
        let second = crate::mesh::aead_attach(&mnt, &spec).expect("a second attach");
        assert_eq!(crate::mesh::registered_count(&mnt), 1, "one record per session");

        let reused = crate::mesh::aead_session(Some(Arc::clone(&mnt)), false, || {
            panic!("a sealed session is reused, never re-negotiated")
        })
        .expect("reuse");
        assert!(Arc::ptr_eq(&reused, &mnt));
        assert!(!dropped.load(SeqCst), "the mount keeps its factotum conversation for the re-key");

        let (plain_r, plain_w) = plain_link();
        let plain = Arc::new(Mnt::negotiate(plain_r, plain_w, 8192).expect("a plain session"));
        assert_eq!(
            crate::mesh::aead_session(Some(plain), false, || panic!("no bootstrap over a plain session"))
                .err(),
            Some("mount: fd already carries a plain 9P session")
        );
        let (plain_r, plain_w) = plain_link();
        let (factotum, begins, dropped) = fake_factotum();
        assert_eq!(
            crate::mesh::aead_session(None, false, || Ok((plain_r, plain_w, factotum))).err(),
            Some("devmnt: server answered plain 9P2000 to a 9P2000.aead offer"),
            "a plain server fails closed"
        );
        assert_eq!(begins.load(SeqCst), 0, "no Noise start before the dialect is agreed");
        assert!(dropped.load(SeqCst), "a failed bootstrap keeps no factotum");

        crate::namec::close_chan(&second);
        crate::namec::close_chan(&root);
        drop((second, root, reused));
        reset_global();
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
                NOW,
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
        assert!(mnt.read_sealed_page(1, 0, 0, pager).is_err());
        assert!(
            sealed.sealed_reads.lock(&LockNode::new()).is_empty(),
            "failed read_sealed_page must cancel its sealed_reads entry"
        );
    }
}
