//! exportfs — the real `9P2000.aead` responder (DIST-15 Part A,
//! `docs/factotum-mesh-bringup.md` §§10–11).
//!
//! [`ServerBootstrapDriver`] runs the cleartext half: a `Tversion` offer of
//! `"9P2000.aead"` is answered with `msize[4] version[] epoch[2]` (D-05),
//! every plain frame whole is absorbed into the bootstrap transcript, and the
//! afid exchange's final `Tread` finishes the `Noise_IKpsk2` exchange through
//! a [`FactotumRpcChan`] and produces an [`ExportSession`].  A plain
//! `"9P2000"` offer is delegated to the legacy gateway (`06-07`).
//!
//! [`ExportSession`] opens sealed packets, dispatches the base 9P operations
//! to an [`ExportVfs`], and seals the replies.  [`verify_active_cap_entry`]
//! is the O(1) mid-session revocation check against a Roaring CRL.

#![forbid(unsafe_code)]

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crypto::cert::{CertError, CrlChecker, MeshCert, RoaringCrl};
use crypto::key::Key;
use crypto::lane::MeshLane;

use crate::chan::msg::{self, Msg};
use crate::chan::tlv::{self, Exts, QidVolatility};
use crate::chan::transport::{
    Handshake, RekeyIncoming, Role, Session, TransportConfig, is_rekey_traffic,
};
use crate::devmnt::{FactotumExchange, FactotumRpcChan, MntAuthError, MntIo};
use crate::lease::{LeaseBroker, LeaseControl, LeaseError};
use crate::mcslock::{Lock, LockNode};
use crate::chan::wire::{self, Unverified};
use crate::dat::Qid;
use crate::fid::VolatilityClass;

/// A non-console boot-stage marker (plan 06-08's live Twrite hunt): the
/// live kernel cannot print once the console path is suspect, so each
/// bootstrap step publishes a number that `#m/status` serves.
pub(crate) static BOOT_STAGE: core::sync::atomic::AtomicU8 =
    core::sync::atomic::AtomicU8::new(0);

fn zero_now() -> u64 {
    0
}

/// The compound interpreter's bounded op count (plan 06-09: iterative, never
/// recursive, on a 32 KiB kernel stack).
pub const MAX_COMPOUND_OPS: usize = 16;

/// `Rcompound.status` values.  The RFC leaves the namespace to the
/// implementation; these are the 9P errno-shaped values the host pins assert.
pub const COMPOUND_OK: u16 = 0;
pub const COMPOUND_EINVAL: u16 = 22;
pub const COMPOUND_ENOENT: u16 = 2;
pub const COMPOUND_EIO: u16 = 5;

/// The current boot stage.
pub fn boot_stage() -> u8 {
    BOOT_STAGE.load(core::sync::atomic::Ordering::Relaxed)
}

pub(crate) fn stage(n: u8) {
    BOOT_STAGE.store(n, core::sync::atomic::Ordering::Relaxed);
}

/// The responder's dialect decision after `Tversion` (D-08).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DialectDecision {
    /// The peer speaks `9P2000.aead`; the reply carries this msize.
    NativeAead { negotiated_msize: u32 },
    /// A plain `9P2000` peer: hand it to the legacy gateway (plan 06-07).
    DelegateLegacyGateway,
}

/// One open bulk stream's server state (RFC §6.3.2).
#[derive(Clone, Copy, Debug)]
struct StreamState {
    qid: Qid,
    readable: bool,
    writable: bool,
    credit: u32,
    committed: u64,
}

/// One `Tstream` outcome: the reply payload, the receiver's remaining credit
/// and the last committed byte offset.
pub(crate) struct StreamReply {
    pub data: Vec<u8>,
    pub credit: u32,
    pub committed: u64,
}

/// The shared server-side `Tstream` state machine (RFC §6.3.2).  The sealed
/// export session and the in-kernel loopback server both drive it, so the
/// open/data/credit/fin rules have exactly one implementation.
pub(crate) struct StreamEngine {
    ceiling: u32,
    streams: BTreeMap<u32, StreamState>,
}

impl StreamEngine {
    /// An engine whose initial and replenished window is `ceiling` bytes.
    pub(crate) fn new(ceiling: u32) -> StreamEngine {
        StreamEngine { ceiling, streams: BTreeMap::new() }
    }

    /// Serve one decoded `Tstream` against `qid`.  `Err` names the `Rerror`.
    pub(crate) fn serve(
        &mut self,
        message: &Msg,
        qid: Qid,
        vfs: &mut dyn ExportVfs,
    ) -> core::result::Result<StreamReply, &'static str> {
        let Msg::Tstream { stream_id, flags, offset, count, data, .. } = message else {
            return Err("not a Tstream");
        };
        let open = flags & (msg::STREAM_OPEN_READ | msg::STREAM_OPEN_WRITE);
        if open != 0 && flags & (msg::STREAM_DATA | msg::STREAM_CREDIT) == 0 {
            self.streams.insert(
                *stream_id,
                StreamState {
                    qid,
                    readable: flags & msg::STREAM_OPEN_READ != 0,
                    writable: flags & msg::STREAM_OPEN_WRITE != 0,
                    credit: self.ceiling,
                    committed: *offset,
                },
            );
            return Ok(StreamReply {
                data: Vec::new(),
                credit: self.ceiling,
                committed: *offset,
            });
        }
        if flags & msg::STREAM_CREDIT != 0 {
            let stream = self.streams.get_mut(stream_id).ok_or("stream is not open")?;
            // An empty credit frame replenishes the full window; a nonzero
            // count extends it by that many bytes.
            stream.credit = if *count == 0 {
                self.ceiling
            } else {
                stream.credit.saturating_add(*count)
            };
            return Ok(StreamReply {
                data: Vec::new(),
                credit: stream.credit,
                committed: stream.committed,
            });
        }
        if flags & msg::STREAM_FIN != 0 {
            let stream = self.streams.remove(stream_id).ok_or("stream is not open")?;
            return Ok(StreamReply {
                data: Vec::new(),
                credit: 0,
                committed: stream.committed,
            });
        }
        if flags & msg::STREAM_DATA == 0 {
            return Err("stream flag has no data");
        }
        let stream = *self.streams.get(stream_id).ok_or("stream is not open")?;
        if *count > stream.credit {
            return Err("stream credit exceeded");
        }
        if !data.is_empty() {
            if !stream.writable {
                return Err("stream is not open for writing");
            }
            if data.len() as u32 != *count {
                return Err("stream write count does not match the payload");
            }
            let written = vfs.write(&stream.qid, *offset, data)?;
            let credit = stream.credit.saturating_sub(written);
            let committed = offset.saturating_add(written as u64);
            let state = self.streams.get_mut(stream_id).ok_or("stream is not open")?;
            state.credit = credit;
            state.committed = committed;
            return Ok(StreamReply { data: Vec::new(), credit, committed });
        }
        if !stream.readable {
            return Err("stream is not open for reading");
        }
        let data = vfs.read(&stream.qid, *offset, *count)?;
        let credit = stream.credit.saturating_sub(data.len() as u32);
        let state = self.streams.get_mut(stream_id).ok_or("stream is not open")?;
        state.credit = credit;
        Ok(StreamReply { data, credit, committed: stream.committed })
    }
}

pub use crate::fid::{ReclaimWindow, DEFAULT_RECLAIM_GRACE_MS};

/// The 20-byte `StreamParamBlock` the RFC pins for `Tstream`/`Rstream`.
pub const STREAM_PARAM_LEN: usize = 20;

/// `stream_id[4] offset[8] count[4] flags[2] reserved[2]`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamParamBlock {
    pub stream_id: u32,
    pub offset: u64,
    pub count: u32,
    pub flags: u16,
    pub reserved: u16,
}

impl StreamParamBlock {
    /// The 20-byte wire form.
    pub fn to_bytes(&self) -> [u8; STREAM_PARAM_LEN] {
        let mut out = [0u8; STREAM_PARAM_LEN];
        out[0..4].copy_from_slice(&self.stream_id.to_le_bytes());
        out[4..12].copy_from_slice(&self.offset.to_le_bytes());
        out[12..16].copy_from_slice(&self.count.to_le_bytes());
        out[16..18].copy_from_slice(&self.flags.to_le_bytes());
        out[18..20].copy_from_slice(&self.reserved.to_le_bytes());
        out
    }

    /// Decode the pinned 20-byte form.
    pub fn from_bytes(bytes: &[u8; STREAM_PARAM_LEN]) -> StreamParamBlock {
        StreamParamBlock {
            stream_id: u32::from_le_bytes(bytes[0..4].try_into().expect("4")),
            offset: u64::from_le_bytes(bytes[4..12].try_into().expect("8")),
            count: u32::from_le_bytes(bytes[12..16].try_into().expect("4")),
            flags: u16::from_le_bytes(bytes[16..18].try_into().expect("2")),
            reserved: u16::from_le_bytes(bytes[18..20].try_into().expect("2")),
        }
    }
}

/// The file operations an export session serves.
pub trait ExportVfs {
    /// The tree's root qid.
    fn root_qid(&self) -> Qid;
    /// Walk one component from `from` (the fid's current qid).
    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str>;
    /// Read `count` bytes at `offset`.
    fn read(&mut self, qid: &Qid, offset: u64, count: u32) -> core::result::Result<Vec<u8>, &'static str>;
    /// Write `data` at `offset`, returning the byte count.
    fn write(&mut self, qid: &Qid, offset: u64, data: &[u8]) -> core::result::Result<u32, &'static str>;
    /// Release a fid's server state.
    fn clunk(&mut self, _qid: &Qid) {}
    /// The qid's volatility class (RFC §7).  The boot tree is read-only, so
    /// the default is immutable; a mutable export overrides it.
    fn volatility(&self, _qid: &Qid) -> VolatilityClass {
        VolatilityClass::Immutable
    }
}

/// A tiny in-memory tree used by the host pins.
pub struct SimpleVfs {
    root: Qid,
    entries: BTreeMap<Vec<u8>, (Qid, Vec<u8>)>,
    next_path: u64,
}

impl SimpleVfs {
    /// An empty root.
    pub fn new() -> SimpleVfs {
        SimpleVfs { root: Qid { path: 1, vers: 0, typ: 0x80 }, entries: BTreeMap::new(), next_path: 2 }
    }

    /// Add a file.
    pub fn add_file(&mut self, name: &[u8], bytes: &[u8]) -> Qid {
        let qid = Qid { path: self.next_path, vers: 0, typ: 0 };
        self.next_path += 1;
        self.entries.insert(name.to_vec(), (qid, bytes.to_vec()));
        qid
    }

    fn by_id(&self, id: u64) -> Option<&(Qid, Vec<u8>)> {
        self.entries.values().find(|(qid, _)| qid.path == id)
    }
}

impl ExportVfs for SimpleVfs {
    fn root_qid(&self) -> Qid {
        self.root
    }
    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        if from.path != self.root.path {
            return Err("exportfs: no such file");
        }
        self.entries.get(name).map(|(qid, _)| *qid).ok_or("exportfs: no such file")
    }
    fn read(&mut self, qid: &Qid, offset: u64, count: u32) -> core::result::Result<Vec<u8>, &'static str> {
        let (_, bytes) = self.by_id(qid.path).ok_or("exportfs: no such file")?;
        let start = usize::try_from(offset).map_err(|_| "exportfs: offset")?;
        if start >= bytes.len() {
            return Ok(Vec::new());
        }
        let end = (start + count as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }
    fn write(&mut self, qid: &Qid, offset: u64, data: &[u8]) -> core::result::Result<u32, &'static str> {
        let (_, bytes) = self.entries.values_mut().find(|(q, _)| q.path == qid.path).ok_or("exportfs: no such file")?;
        let start = usize::try_from(offset).map_err(|_| "exportfs: offset")?;
        if start + data.len() > bytes.len() {
            bytes.resize(start + data.len(), 0);
        }
        bytes[start..start + data.len()].copy_from_slice(data);
        Ok(data.len() as u32)
    }
    fn clunk(&mut self, _qid: &Qid) {}
}

/// The cleartext bootstrap for one server connection.
pub struct ServerBootstrapDriver {
    handshake: Handshake,
    epoch: u16,
    msize: u32,
    session: Option<Session>,
    server_exchange: Vec<u8>,
}

impl ServerBootstrapDriver {
    /// A fresh server driver whose `Rversion` names `epoch`.
    pub fn new(epoch: u16, config: TransportConfig) -> ServerBootstrapDriver {
        ServerBootstrapDriver {
            handshake: Handshake::new(Role::Server, config),
            epoch,
            msize: config.msize,
            session: None,
            server_exchange: Vec::new(),
        }
    }

    /// The epoch this driver answers with.
    pub fn epoch(&self) -> u16 {
        self.epoch
    }

    /// Handle one cleartext frame, returning the reply and (on the final
    /// `Tread`) the sealed session.
    pub fn on_plain_frame(
        &mut self,
        frame: &[u8],
        factotum: &mut dyn crate::devmnt::FactotumRpcChan,
    ) -> core::result::Result<(Vec<u8>, Option<ExportSession>, Option<DialectDecision>), MntAuthError>
    {
        if frame.len() < 7 {
            return Err(MntAuthError::Protocol);
        }
        let typ = frame[4];
        let tag = u16::from_le_bytes([frame[5], frame[6]]);
        stage(1);
        match typ {
            wire::TVERSION => {
                let Msg::Tversion { msize, version } =
                    msg::decode_body(typ, &frame[7..]).map_err(|_| MntAuthError::Protocol)?
                else {
                    return Err(MntAuthError::Protocol);
                };
                if version != crate::chan::VERSION_AEAD {
                    let reply = plain_frame(
                        wire::RVERSION,
                        tag,
                        &msg_body(&Msg::Rversion { msize: self.msize, version: b"9P2000".to_vec() })?,
                    );
                    self.handshake.absorb_plain(frame);
                    self.handshake.absorb_plain(&reply);
                    return Ok((reply, None, Some(DialectDecision::DelegateLegacyGateway)));
                }
                let answer = msize.min(self.msize);
                self.msize = answer;
                let reply = plain_aead_rversion(tag, answer, self.epoch)?;
                self.handshake.absorb_plain(frame);
                self.handshake.absorb_plain(&reply);
                Ok((reply, None, Some(DialectDecision::NativeAead { negotiated_msize: answer })))
            }
            wire::TAUTH => {
                let reply = plain_frame(
                    wire::RAUTH,
                    tag,
                    &msg_body(&Msg::Rauth { aqid: Qid { path: 0, vers: 0, typ: 0 } })?,
                );
                self.handshake.absorb_plain(frame);
                self.handshake.absorb_plain(&reply);
                Ok((reply, None, None))
            }
            wire::TWRITE => {
                stage(2);
                let Msg::Twrite { data, .. } =
                    msg::decode_body(typ, &frame[7..]).map_err(|_| MntAuthError::Protocol)?
                else {
                    return Err(MntAuthError::Protocol);
                };
                stage(3);
                let reply = plain_frame(
                    wire::RWRITE,
                    tag,
                    &msg_body(&Msg::Rwrite { count: data.len() as u32 })?,
                );
                stage(4);
                self.server_exchange = factotum.exchange(&data)?;
                self.handshake.absorb_plain(frame);
                stage(5);
                self.handshake.absorb_plain(&reply);
                stage(6);
                Ok((reply, None, None))
            }
            wire::TREAD => {
                stage(7);
                let exchange = core::mem::take(&mut self.server_exchange);
                stage(8);
                let reply = plain_frame(wire::RREAD, tag, &msg_body(&Msg::Rread { data: exchange })?);
                self.handshake.absorb_plain(frame);
                self.handshake.absorb_plain(&reply);
                let secret = factotum.session_secret()?;
                stage(9);
                self.session = Some(self.handshake.finish(secret));
                let session = self.session.take().map(|session| ExportSession {
                    session,
                    msize: self.msize,
                    fids: BTreeMap::new(),
                    streams: StreamEngine::new(self.msize),
                    generation: 0,
                    lease: None,
                    client_id: 0,
                    lease_now: zero_now,
                });
                Ok((reply, session, None))
            }
            _ => Err(MntAuthError::Protocol),
        }
    }
}

/// One sealed server session.
pub struct ExportSession {
    session: Session,
    msize: u32,
    fids: BTreeMap<u32, Qid>,
    streams: StreamEngine,
    generation: u32,
    lease: Option<Arc<dyn LeaseBroker>>,
    client_id: u32,
    lease_now: fn() -> u64,
}

impl ExportSession {
    /// The negotiated msize.
    pub fn msize(&self) -> u32 {
        self.msize
    }

    /// Attach the shared lease broker and this connection's client id.
    #[doc(hidden)]
    pub fn set_lease(&mut self, lease: Arc<dyn LeaseBroker>, client_id: u32, now: fn() -> u64) {
        self.lease = Some(lease);
        self.client_id = client_id;
        self.lease_now = now;
    }

    /// Serve one `Tstream` request (RFC §6.3.2): open, data, credit, fin.
    /// The request's `fid_handle` names a qid path; the live export session
    /// has no separate handle table in this seam, so the test tree uses the
    /// qid path as the handle and the kernel path uses the same translation.
    fn handle_stream(
        &mut self,
        message: &Msg,
        _exts: &Exts<'_>,
        tag: u16,
        _header_handle: [u8; 8],
        vfs: &mut dyn ExportVfs,
        now: u64,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let Msg::Tstream { fid_handle, stream_id, .. } = message else {
            return Err(MntAuthError::Protocol);
        };
        let path = u64::from_le_bytes(*fid_handle);
        let qid = self
            .fids
            .values()
            .copied()
            .find(|q| q.path == path)
            .unwrap_or(Qid { path, vers: 0, typ: 0 });
        let volatile = vfs.volatility(&qid) == VolatilityClass::Volatile;
        match self.streams.serve(message, qid, vfs) {
            Ok(reply) => self.stream_reply(tag, *stream_id, reply, volatile, now),
            Err(ename) => self.stream_error(tag, ename, now),
        }
    }

    fn stream_reply(
        &mut self,
        tag: u16,
        stream_id: u32,
        reply: StreamReply,
        volatile: bool,
        now: u64,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let credit = reply.credit;
        let reply = Msg::Rstream {
            stream_id,
            chunk_seq: reply.committed,
            data: reply.data,
        };
        let body = if volatile { msg_body_unpadded(&reply)? } else { msg_body(&reply)? };
        let exts = Exts {
            stream_prio: Some((2u32 << 30) | credit),
            qid_volatility: volatile.then_some(QidVolatility {
                class: VolatilityClass::Volatile.as_byte(),
                lease_gen: 0,
                granted_mode: 0,
            }),
            ..Exts::default()
        };
        let frame = self
            .session
            .seal_lane(MeshLane::BulkPage, wire::RSTREAM, tag, [0u8; 8], &exts, &body, now)
            .map_err(|_| MntAuthError::Protocol)?;
        Ok(alloc::vec![frame])
    }

    fn stream_error(
        &mut self,
        tag: u16,
        ename: &str,
        now: u64,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let body = msg_body(&Msg::Rerror { ename: ename.as_bytes().to_vec() })?;
        let frame = self
            .session
            .seal_lane(MeshLane::BulkPage, wire::RERROR, tag, [0u8; 8], &Exts::default(), &body, now)
            .map_err(|_| MntAuthError::Protocol)?;
        Ok(alloc::vec![frame])
    }

    /// Interpret one prefix-atomic `Tcompound` script (RFC §6.3.1).
    ///
    /// `op_stream` is a sequence of complete standard 9P request frames
    /// (`size[4] type[1] tag[2] body`) and `result_stream` is the matching
    /// sequence of complete reply frames.  The server's `CURRENT_FID`
    /// register is the `FID_CURRENT` key in the session's fid map; a
    /// handle-producing op whose `newfid` is `FID_CURRENT` updates it.
    pub fn handle_compound(
        &mut self,
        num_ops: u16,
        op_stream: &[u8],
        vfs: &mut dyn ExportVfs,
    ) -> (u16, u16, Vec<u8>) {
        if num_ops as usize > MAX_COMPOUND_OPS {
            return (0, COMPOUND_EINVAL, Vec::new());
        }
        let mut ops = Vec::new();
        let mut rest = op_stream;
        while !rest.is_empty() {
            if rest.len() < 7 {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
            let size = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
            if size < 7 || size > rest.len() {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
            let typ = rest[4];
            let tag = u16::from_le_bytes([rest[5], rest[6]]);
            let body = &rest[7..size];
            let Ok(message) = msg::decode_body(typ, body) else {
                return (0, COMPOUND_EINVAL, Vec::new());
            };
            ops.push((tag, message));
            rest = &rest[size..];
        }
        if ops.len() != num_ops as usize {
            return (0, COMPOUND_EINVAL, Vec::new());
        }
        // Prefix-atomic shape: (Twalk|Tstat)*, at most one mutator, then
        // (Tread|Tclunk) on FID_CURRENT.  The whole script is rejected before
        // any side effect when the shape is wrong.
        let mut seen_mutator = false;
        let mut trailing = false;
        for (_, message) in &ops {
            let is_prefix = matches!(message, Msg::Twalk { .. } | Msg::Tstat { .. });
            let is_mutator = matches!(
                message,
                Msg::Topen { .. }
                    | Msg::Tcreate { .. }
                    | Msg::Twrite { .. }
                    | Msg::Tremove { .. }
                    | Msg::Twstat { .. }
            );
            let is_trailing = matches!(
                message,
                Msg::Tread { fid, .. } | Msg::Tclunk { fid }
                    if *fid == crate::chan::FID_CURRENT
            );
            if !is_prefix && !is_mutator && !is_trailing {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
            if is_trailing {
                trailing = true;
                continue;
            }
            if trailing {
                return (0, COMPOUND_EINVAL, Vec::new());
            }
            if is_mutator {
                if seen_mutator {
                    return (0, COMPOUND_EINVAL, Vec::new());
                }
                seen_mutator = true;
            } else if seen_mutator {
                // A prefix op after the mutator breaks the prefix shape.
                return (0, COMPOUND_EINVAL, Vec::new());
            }
        }
        self.fids.remove(&crate::chan::FID_CURRENT);
        let mut results = Vec::new();
        let mut completed = 0u16;
        for (tag, message) in ops.into_iter() {
            match dispatch_base(message, &mut self.fids, vfs, self.msize) {
                Ok((rtype, reply)) => {
                    let body = match msg_body(&reply) {
                        Ok(body) => body,
                        Err(_) => {
                            self.clunk_current(vfs);
                            return (completed, COMPOUND_EIO, results);
                        }
                    };
                    results.extend_from_slice(&plain_frame(rtype, tag, &body));
                    completed += 1;
                }
                Err(ename) => {
                    self.clunk_current(vfs);
                    let status = match ename {
                        "no such file" | "bad fid" => COMPOUND_ENOENT,
                        _ => COMPOUND_EIO,
                    };
                    return (completed, status, results);
                }
            }
        }
        (completed, COMPOUND_OK, results)
    }

    fn clunk_current(&mut self, vfs: &mut dyn ExportVfs) {
        if let Some(qid) = self.fids.remove(&crate::chan::FID_CURRENT) {
            vfs.clunk(&qid);
        }
    }

    /// Open one sealed request, dispatch it to `vfs`, and seal the reply.
    /// In-band re-key traffic goes to the session's exchange instead; it can
    /// produce several sealed packets, so the return is a list.
    /// Seal one server-initiated callback (`Tlease_revoke`) on Control.
    pub(crate) fn seal_callback(
        &mut self,
        tag: u16,
        message: &Msg,
        now: u64,
    ) -> core::result::Result<Vec<u8>, MntAuthError> {
        let body = msg_body(message)?;
        self.session
            .seal(wire::TLEASE_REVOKE, tag, [0u8; 8], &Exts::default(), &body, now)
            .map_err(|_| MntAuthError::Protocol)
    }

    pub fn handle_packet(
        &mut self,
        packet: &mut [u8],
        vfs: &mut dyn ExportVfs,
        now: u64,
        factotum: &mut dyn FactotumRpcChan,
    ) -> core::result::Result<Vec<Vec<u8>>, MntAuthError> {
        let typ = packet.get(4).copied();
        let lane = match typ {
            Some(wire::TSTREAM) => MeshLane::BulkPage,
            Some(wire::TCOMPOUND) => MeshLane::Metadata,
            _ => MeshLane::Control,
        };
        let verified = {
            let unverified = Unverified::new(packet, self.msize).map_err(|_| MntAuthError::Protocol)?;
            self.session
                .open_lane(lane, unverified, now, true)
                .map_err(|_| MntAuthError::Protocol)?
        };
        let typ = verified.header().typ;
        let tag = verified.header().tag;
        let handle = verified.header().fid_handle;
        let ext_mask = verified.header().ext_mask;
        let tlvs = verified.tlvs().to_vec();
        let message = match msg::decode_body(typ, verified.body()) {
            Ok(message) => message,
            Err(_) => return Err(MntAuthError::Protocol),
        };
        if let Msg::RleaseAck { qid_path, .. } = &message {
            if let Some(lease) = &self.lease {
                let _ = lease.on_revoke_ack(*qid_path, self.client_id);
            }
            return Ok(Vec::new());
        }
        if let Some(lease) = &self.lease
            && lease.is_client_fenced(self.client_id)
        {
            return Ok(alloc::vec![self.seal_error(tag, handle, "client fenced", now)?]);
        }
        let lease_open = match &message {
            Msg::Topen { fid, mode } => Some((*fid, *mode)),
            _ => None,
        };
        let lease_clunk = match &message {
            Msg::Tclunk { fid } => self.fids.get(fid).copied(),
            _ => None,
        };
        let read_volatile = match &message {
            Msg::Tread { fid, .. } => self
                .fids
                .get(fid)
                .is_some_and(|qid| vfs.volatility(qid) == VolatilityClass::Volatile),
            _ => false,
        };
        if let Msg::Tcompound { num_ops, op_stream } = &message {
            let (num_completed, status, result_stream) =
                self.handle_compound(*num_ops, op_stream, vfs);
            let reply = Msg::Rcompound { num_completed, status, result_stream };
            let body = msg_body(&reply)?;
            let frame = self
                .session
                .seal_lane(MeshLane::Metadata, wire::RCOMPOUND, tag, handle, &Exts::default(), &body, now)
                .map_err(|_| MntAuthError::Protocol)?;
            return Ok(alloc::vec![frame]);
        }
        if let Msg::Tstream { .. } = &message {
            let exts = tlv::parse(ext_mask, &tlvs).map_err(|_| MntAuthError::Protocol)?;
            return self.handle_stream(&message, &exts, tag, handle, vfs, now);
        }
        if is_rekey_traffic(tag, &message) {
            let mut exchange = FactotumExchange::new(factotum, Role::Server);
            let mut replies = self
                .session
                .rekey_step(
                    &mut exchange,
                    Some(RekeyIncoming { tag, message: &message }),
                    now,
                )
                .map_err(|_| MntAuthError::Protocol)?;
            let mut extra = self
                .session
                .rekey_step(&mut exchange, None, now)
                .map_err(|_| MntAuthError::Protocol)?;
            replies.append(&mut extra);
            if self.session.generation() > self.generation {
                self.generation = self.session.generation();
                crate::println!("mesh: rekey server generation={}", self.generation);
            }
            return Ok(replies);
        }
        let (reply_type, reply) = match dispatch_base(message, &mut self.fids, vfs, self.msize) {
            Ok(pair) => pair,
            Err(ename) => return Ok(alloc::vec![self.seal_error(tag, handle, ename, now)?]),
        };
        if let (Some(lease), Some((fid, mode))) = (&self.lease, lease_open) {
            if let Some(qid) = self.fids.get(&fid).copied() {
                let outcome = if mode & crate::dat::OWRITE as u8 != 0 {
                    match lease.request_write(qid.path, self.client_id, now) {
                        Ok(Some(wait)) => lease.wait(&wait, &self.lease_now).map(|_| ()),
                        Ok(None) => Ok(()),
                        Err(e) => Err(e),
                    }
                } else {
                    lease.acquire_read(qid.path, self.client_id, now).map(|_| ())
                };
                if outcome.is_err() {
                    return Ok(alloc::vec![self.seal_error(tag, handle, "lease conflict", now)?]);
                }
            }
        }
        if let (Some(lease), Some(qid)) = (&self.lease, lease_clunk) {
            let _ = lease.release(qid.path, self.client_id);
        }
        let body = if read_volatile { msg_body_unpadded(&reply)? } else { msg_body(&reply)? };
        let exts = reply_volatility(&reply, vfs);
        let frame = self
            .session
            .seal(reply_type, tag, handle, &exts, &body, now)
            .map_err(|_| MntAuthError::Protocol)?;
        Ok(alloc::vec![frame])
    }

    fn seal_error(
        &mut self,
        tag: u16,
        handle: [u8; 8],
        ename: &str,
        now: u64,
    ) -> core::result::Result<Vec<u8>, MntAuthError> {
        let body = msg_body(&Msg::Rerror { ename: ename.as_bytes().to_vec() })?;
        self.session
            .seal(wire::RERROR, tag, handle, &Exts::default(), &body, now)
            .map_err(|_| MntAuthError::Protocol)
    }
}

/// The `EXT_QID_VOLATILITY` record an R-message carries, when it names a
/// qid: Rwalk (the last walked element), Ropen, Rcreate or Rattach.
pub(crate) fn reply_volatility(reply: &Msg, vfs: &dyn ExportVfs) -> Exts<'static> {
    let qid = match reply {
        Msg::Rwalk { wqid } => wqid.last(),
        Msg::Ropen { qid, .. } => Some(qid),
        Msg::Rcreate { qid, .. } => Some(qid),
        Msg::Rattach { qid } => Some(qid),
        _ => None,
    };
    match qid {
        Some(qid) => Exts {
            qid_volatility: Some(QidVolatility {
                class: vfs.volatility(qid).as_byte(),
                lease_gen: 0,
                granted_mode: 0,
            }),
            ..Exts::default()
        },
        None => Exts::default(),
    }
}

/// The base 9P operation set, shared by the sealed [`ExportSession`] and the
/// cleartext legacy gateway.  `Err` names the `Rerror` text.
pub(crate) fn dispatch_base(
    message: Msg,
    fids: &mut BTreeMap<u32, Qid>,
    vfs: &mut dyn ExportVfs,
    msize: u32,
) -> core::result::Result<(u8, Msg), &'static str> {
    let pair = match message {
            Msg::Tattach { fid, .. } => {
                let qid = vfs.root_qid();
                fids.insert(fid, qid);
                (wire::RATTACH, Msg::Rattach { qid })
            }
            Msg::Twalk { fid, newfid, wname } => {
                let mut qids = Vec::new();
                let mut from = fids.get(&fid).copied().unwrap_or(vfs.root_qid());
                for name in &wname {
                    match vfs.walk(&from, name) {
                        Ok(qid) => {
                            qids.push(qid);
                            from = qid;
                        }
                        Err(_) => return Err("no such file"),
                    }
                }
                fids.insert(newfid, from);
                (wire::RWALK, Msg::Rwalk { wqid: qids })
            }
            Msg::Topen { fid, .. } => {
                let qid = fids.get(&fid).copied().unwrap_or(vfs.root_qid());
                (wire::ROPEN, Msg::Ropen { qid, iounit: msize })
            }
            Msg::Tread { fid, offset, count } => {
                let Some(qid) = fids.get(&fid).copied() else {
                    return Err("bad fid");
                };
                let data = vfs.read(&qid, offset, count)?;
                (wire::RREAD, Msg::Rread { data })
            }
            Msg::Twrite { fid, offset, data } => {
                let Some(qid) = fids.get(&fid).copied() else {
                    return Err("bad fid");
                };
                let count = vfs.write(&qid, offset, &data)?;
                (wire::RWRITE, Msg::Rwrite { count })
            }
            Msg::Tclunk { fid } => {
                if let Some(qid) = fids.remove(&fid) {
                    vfs.clunk(&qid);
                }
                (wire::RCLUNK, Msg::Rclunk)
            }
            _ => return Err("unsupported"),
        };
        Ok(pair)
    }

/// A pooled connection's `Tlease_revoke` sink: seals the callback on
/// `MeshLane::Control` with the hub's tag and writes it through the
/// connection's writer half.  The mesh worker shares the session and writer
/// with the hub, so a revoke from another worker can reach this client
/// without touching the pooled session.
pub struct SessionControl {
    session: Arc<Lock<ExportSession>>,
    io_w: Arc<Lock<alloc::boxed::Box<dyn MntIo + Send>>>,
    now: fn() -> u64,
}

impl SessionControl {
    /// Wrap a shared export session and its writer half.
    pub fn new(
        session: Arc<Lock<ExportSession>>,
        io_w: Arc<Lock<alloc::boxed::Box<dyn MntIo + Send>>>,
        now: fn() -> u64,
    ) -> SessionControl {
        SessionControl { session, io_w, now }
    }
}

impl LeaseControl for SessionControl {
    fn send_revoke(&self, tag: u16, message: &Msg) -> core::result::Result<(), LeaseError> {
        let packet = {
            let node = LockNode::new();
            let mut session = self.session.lock(&node);
            session
                .seal_callback(tag, message, (self.now)())
                .map_err(|_| LeaseError::Conflict)?
        };
        let node = LockNode::new();
        let mut io = self.io_w.lock(&node);
        let written = io.write_msg(&packet).map_err(|_| LeaseError::Conflict)? as usize;
        if written != packet.len() {
            return Err(LeaseError::Conflict);
        }
        Ok(())
    }
}

/// The O(1) mid-session capability revocation check (`verify_active_cap_entry`).
pub fn verify_active_cap_entry(crl: &RoaringCrl, cert: &MeshCert) -> core::result::Result<(), CertError> {
    let serial = cert.serial_id();
    if crl.is_serial_revoked(serial) {
        return Err(CertError::RevokedSerial(serial));
    }
    let uid = cert.principal_uid();
    if uid != 0 && crl.is_principal_revoked(uid) {
        return Err(CertError::RevokedPrincipal(uid));
    }
    Ok(())
}

/// Encode one message body.
fn msg_body(message: &Msg) -> core::result::Result<Vec<u8>, MntAuthError> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).map_err(|_| MntAuthError::Protocol)?;
    Ok(out)
}

/// The unpadded body of a volatile data reply (RFC §6.2/§7): no page
/// padding, with `count` still recording the true length.
fn msg_body_unpadded(message: &Msg) -> core::result::Result<Vec<u8>, MntAuthError> {
    let mut out = Vec::new();
    match message {
        Msg::Rread { data } => {
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(data);
        }
        Msg::Rstream { stream_id, chunk_seq, data } => {
            out.extend_from_slice(&stream_id.to_le_bytes());
            out.extend_from_slice(&chunk_seq.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(data);
        }
        _ => return msg_body(message),
    }
    Ok(out)
}

/// Frame one cleartext message.
fn plain_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

/// The `Rversion` with the D-05 `epoch[2]` tail.
fn plain_aead_rversion(tag: u16, msize: u32, epoch: u16) -> core::result::Result<Vec<u8>, MntAuthError> {
    let mut body = Vec::new();
    body.extend_from_slice(&msize.to_le_bytes());
    body.extend_from_slice(&(crate::chan::VERSION_AEAD.len() as u16).to_le_bytes());
    body.extend_from_slice(crate::chan::VERSION_AEAD);
    body.extend_from_slice(&epoch.to_le_bytes());
    Ok(plain_frame(wire::RVERSION, tag, &body))
}

/// The `Key` type is named in the trait re-export for callers.
pub type SessionSecret = Key;

/// An inbound connection source: the kernel listener's accepted TCP pairs,
/// or an in-memory test queue.  The TCP adapter (`#M` ctl `listen`) is wired
/// by the two-VM harness in 06-08; this trait is the seam it fills.
pub trait ConnectionListener {
    /// Accept one connection: the read and write halves of its byte stream.
    fn accept(&mut self) -> Option<(alloc::boxed::Box<dyn crate::devmnt::MntIo>, alloc::boxed::Box<dyn crate::devmnt::MntIo>)>;
}

/// Serve one accepted connection: the plain bootstrap, then sealed requests
/// until the peer closes.
pub fn serve_connection(
    listener: &mut dyn ConnectionListener,
    factotum: &mut dyn FactotumRpcChan,
    vfs: &mut dyn ExportVfs,
    epoch: u16,
    now: u64,
) -> core::result::Result<(), MntAuthError> {
    let (mut io_r, mut io_w) = listener.accept().ok_or(MntAuthError::Protocol)?;
    let config = TransportConfig::default();
    let mut driver = ServerBootstrapDriver::new(epoch, config);
    let msize = config.msize;
    loop {
        let frame = read_frame(&mut *io_r, msize)?;
        let (reply, session, _) = driver.on_plain_frame(&frame, factotum)?;
        write_frame(&mut *io_w, &reply)?;
        if let Some(mut session) = session {
            loop {
                let mut packet = match read_frame(&mut *io_r, msize) {
                    Ok(packet) => packet,
                    Err(_) => return Ok(()),
                };
                let replies = session.handle_packet(&mut packet, vfs, now, factotum)?;
                for reply in &replies {
                    write_frame(&mut *io_w, reply)?;
                }
            }
        }
    }
}

fn read_frame(io: &mut dyn crate::devmnt::MntIo, msize: u32) -> core::result::Result<Vec<u8>, MntAuthError> {
    let mut prefix = [0u8; 4];
    read_exact(io, &mut prefix)?;
    let size = u32::from_le_bytes(prefix) as usize;
    if size < 7 || size > msize as usize {
        return Err(MntAuthError::Protocol);
    }
    let mut frame = alloc::vec![0u8; size];
    frame[..4].copy_from_slice(&prefix);
    read_exact(io, &mut frame[4..])?;
    Ok(frame)
}

fn read_exact(io: &mut dyn crate::devmnt::MntIo, buf: &mut [u8]) -> core::result::Result<(), MntAuthError> {
    let mut got = 0;
    while got < buf.len() {
        let n = io.read_some(&mut buf[got..]).map_err(|_| MntAuthError::Protocol)? as usize;
        if n == 0 {
            return Err(MntAuthError::Protocol);
        }
        got += n;
    }
    Ok(())
}

fn write_frame(io: &mut dyn crate::devmnt::MntIo, frame: &[u8]) -> core::result::Result<(), MntAuthError> {
    let n = io.write_msg(frame).map_err(|_| MntAuthError::Protocol)? as usize;
    if n != frame.len() {
        return Err(MntAuthError::Protocol);
    }
    Ok(())
}
