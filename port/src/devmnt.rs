//! devmnt — the kernel 9P client. `Mnt` multiplexes RPCs over a pair of
//! `MntIo` halves. The base codec follows fcall.h and convS2M.c / convM2S.c.
//!
//! `fversion` negotiates a plain `9P2000` session and stores its `Arc<Mnt>`
//! on the connection chan. Sealed mounts use `negotiate_dialect` and wrap
//! the negotiated session in adapters that expose the same base messages.
//! `Tattach` uses `NOFID` for the auth fid. Each mounted chan carries the
//! session and a reference to its server-side fid.
//!
//! Treat replies as untrusted: bound the size by the negotiated `msize`
//! before reading the body. The RPC owner checks the tag and reply type
//! (`request + 1` or `Rerror`) and parses fields through a checked cursor.
//!
//! Concurrent RPCs share a writer token and a separate reader token.
//! The writer serializes frames across lanes. One reader holds `io_r`
//! across blocking reads, including the gap between header and body, and
//! routes replies by tag until its own arrives. Other owners check their
//! slots and park before retrying. A late reply to an interrupted RPC is
//! logged and dropped; callback tags go to a separate queue. A blocking
//! read must never hold an MCS lock: a spinning contender could prevent
//! the reader from running.
//!
//! Data per RPC is capped at `min(msize, PIPE_Q_CAP) - IOHDRSZ` (4072
//! bytes with the default 8192-byte offer). This cap also applies to
//! non-pipe transports. Pipe writes can block and transfer in pieces.
//!
//! Fids increase monotonically within a session. Open and dup share the
//! walked fid's `Arc`; `clunk_if_last` attempts `Tclunk` on the last
//! reference, including for unopened walk intermediates. Mount redirects
//! use a zero-name `Twalk` to keep the table's fid independent. Evicted
//! mount channels can be closed after the namespace lock is released.

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::{BTreeMap, VecDeque};
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crypto::lane::{LaneKeys, MeshLane};

use crate::features::{
    FeatureMask, FeaturePolicy, FeaturePolicyError, FEAT_BURST_FENCED_WRITES,
    FEAT_DATAGRAM_WINDOW, FEAT_MULTIPATH, FEAT_PAGE_MANIFEST, FEAT_RAS_CALLBACKS,
    FEAT_SACK_NACK,
};
use crate::callback::{CallbackKind, PendingCallbacks};
use crate::burst::{
    BurstBuffer, BurstConfig, BurstDrainTarget, BurstError, BurstStepOutcome, DrainBatch,
    JournalRecord, LeaseIdentity, PriorityBarrier, RecoveryAuthority, RecoveryCaller,
    RecoveryInterface,
};
pub use crate::burst::MNT_BURST_BUFFER;
use crate::fid::VolatilityClass;
use crate::lease::{self, DirtyRange, LeaseCache, LEASE_MODE_NONE, LEASE_MODE_WRITE};
use crate::mesh_route::{Endpoint, RouteCounters, RouteHealth, RouteInfo};
use crate::ras::{
    OpenFormat, RAS_RING_DEFAULT_CAPACITY, RasAck, RasAckStatus, RasDedup, RasEvent,
    RasEventRing, RasIngest, validate_source_node,
};
use core::sync::atomic::AtomicU16;
use crate::pager_bridge::{BulkPagePager, StagedBulk};

use crate::Result;
use crate::chan::HEADER_LEN;
use crate::chan::msg::{self, Msg};
use crate::chan::tlv::{self as chan_tlv, Exts};
use crate::chan::wire;
use crate::chan::transport::{
    ExchangeStep, Handshake, LaneScheduler, Role, Session, SessionExchange,
};
use crate::dat::{Chan, DEV_IP, DEV_MNT, DEV_PIPE, DEV_SSL, OMASK, ORDWR, OREAD, QTDIR, Qid};
use crate::devpipe;
use crate::errstr::Words;
use crate::mcslock::{BusyCell, Lock, LockNode};
use crate::println;

// ---------------------------------------------------------------------------
// The wire codec (fcall.h + convS2M.c/convM2S.c, ported for the client set)
// ---------------------------------------------------------------------------

/// 9P2000 message types (fcall.h — frozen values).
const TVERSION: u8 = 100;
const RVERSION: u8 = 101;
const TAUTH: u8 = 102;
const TATTACH: u8 = 104;
const RATTACH: u8 = 105;
const RERROR: u8 = 107;
const TWALK: u8 = 110;
const RWALK: u8 = 111;
const TOPEN: u8 = 112;
const ROPEN: u8 = 113;
const TREAD: u8 = 116;
const RREAD: u8 = 117;
const TWRITE: u8 = 118;
const RWRITE: u8 = 119;
const TCREATE: u8 = 114;
const RCREATE: u8 = 115;
const TCLUNK: u8 = 120;
const RCLUNK: u8 = 121;
const TREMOVE: u8 = 122;
const RREMOVE: u8 = 123;
const TSTAT: u8 = 124;
const RSTAT: u8 = 125;
const TWSTAT: u8 = 126;
const RWSTAT: u8 = 127;
const TCOMPOUND: u8 = 130;
const RCOMPOUND: u8 = 131;
const TSTREAM: u8 = 132;
const RSTREAM: u8 = 133;
const TLEASE_REVOKE: u8 = 134;
const TRECLAIM: u8 = 136;
const RLEASE_ACK: u8 = 135;
const RRECLAIM: u8 = 137;
const TFAULT_EVENT: u8 = 140;
const RFAULT_ACK: u8 = 141;

/// The version tag (fcall.h NOTAG) and the no-auth fid (NOFID).
pub const NOTAG: u16 = 0xFFFF;
pub const NOFID: u32 = 0xFFFF_FFFF;
/// Client tags run from `0x0001` through `CLIENT_TAG_MAX`. Server callbacks
/// use `0x8000..=0xFFFE`; `NOTAG` is `0xFFFF`.
/// A client tag at `0x8000` would be queued by `Mnt::route` as a
/// callback and its RPC would wait forever, so the allocator wraps here.
pub const CLIENT_TAG_MAX: u16 = 0x7FFF;
/// fcall.h IOHDRSZ — the Twrite/Rread header room margin.
pub const IOHDRSZ: u32 = 24;
/// fcall.h MAXWELEM.
const MAXWELEM: usize = 16;

/// The version string (fcall.h VERSION9P).
pub const VERSION9P: &[u8] = b"9P2000";

/// The local cleartext extended dialect: classic Tversion, then the
/// 9P2000.aead envelope layout with no MAC or encryption.
pub const VERSION_AEAD_LOCAL: &[u8] = b"9P2000.aead-local";

/// An Rerror whose words [`SERVER_WORDS`] lacks (or that does not decode).
pub const ESERVER: &str = "devmnt: server error";

/// The Rerror words a non-walk RPC returns verbatim: Harvey's port/error.h,
/// lib9p's srv.c and r9's own file servers.
pub const SERVER_WORDS: &[&str] = &[
    // port/error.h
    "inconsistent mount",
    "not mounted",
    "is a mount point",
    "not in union",
    "mount rpc error",
    "device shut down",
    "mounted directory forbids creation",
    "file does not exist",
    "file already exists",
    "unknown device in # filename",
    "not a directory",
    "file is a directory",
    "bad character in file name",
    "file name syntax",
    "permission denied",
    "inappropriate use of fd",
    "bad arg in system call",
    "device or object already in use",
    "i/o error",
    "read or write too large",
    "read or write too small",
    "network port not available",
    "i/o on hungup channel",
    "bad process or channel control request",
    "no free devices",
    "process exited",
    "no living children",
    "i/o error in demand load",
    "virtual memory allocation failed",
    "fd out of range or not open",
    "no free file descriptors",
    "seek on a stream",
    "exec header invalid",
    "connection timed out",
    "connection refused",
    "connection in use",
    "interrupted",
    "kernel allocate failed",
    "swap space full",
    "segments overlap",
    "i/o count too small",
    "bad attach specifier",
    "mount/attach disallowed",
    "stat buffer too small",
    "malformed stat buffer",
    "negative i/o offset",
    "wrong #args in control message",
    "bad ip address syntax",
    "seek in directory",
    // lib9p srv.c
    "unknown specifier in attach",
    "bad offset",
    "bad count",
    "9P protocol botch",
    "create in non-directory",
    "duplicate fid",
    "duplicate tag",
    "is a directory",
    "create prohibited",
    "out of memory",
    "remove prohibited",
    "stat prohibited",
    "file not found",
    "write prohibited",
    "wstat prohibited",
    "unknown fid",
    "bad directory in wstat",
    "walk in non-directory",
    // r9's servers (ramfs, paqfs, fossilsrv, plumber, acme, exportfs)
    "file exists",
    "file in use",
    "not owner",
    "file already open",
    "file already open for I/O",
    "exclusive use file already open",
    "illegal name",
    "directory not empty",
    "bad length",
    "write too big",
    "bad fid",
    "fid not open",
    "bad fcall type",
    "read only file system",
    "file system read only",
    "bad 9P2000 version",
    "stale",
    "invalid lease generation",
    "stale lease generation",
    "lease fence required",
    "durable sync failed",
    "sync unsupported",
    "mesh: sync unsupported",
    "exportfs: sync unsupported",
];

/// The caller's error for an Rerror's `ename`.
pub fn server_words(ename: &[u8]) -> &'static str {
    SERVER_WORDS.iter().copied().find(|words| words.as_bytes() == ename).unwrap_or(ESERVER)
}

/// Default `msize` offer when the caller passes zero.
pub const DEFAULT_MSIZE: u32 = 8192;

/// Message budget used to cap RPC data, based on the pipe queue capacity.
pub const TRANSPORT_MSG_MAX: u32 = devpipe::PIPE_Q_CAP as u32;

/// The donor's msize sanity bounds (devmnt.c mntversion's
/// "nonsense value of msize" check) — applied to the OFFER too (a user
/// syscall arg sizes the kernel's receive scratch; unbounded allocation
/// from an unchecked arg is a memory-exhaustion hole).
const MSIZE_MIN: u32 = 256;
const MSIZE_MAX: u32 = 1024 * 1024;

// Little-endian wire writers (fcall.h's PBIT*).
fn pw16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn pw32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}
fn pw64(v: &mut Vec<u8>, x: u64) {
    v.extend_from_slice(&x.to_le_bytes());
}
/// convS2M's pstring: u16 length prefix + the bytes.
fn pwstr(v: &mut Vec<u8>, s: &[u8]) {
    pw16(v, s.len() as u16);
    v.extend_from_slice(s);
}
/// Wrap a body in the 9P header: size[4] type[1] tag[2] + body.
fn tmsg(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(7 + body.len());
    pw32(&mut v, (7 + body.len()) as u32);
    v.push(typ);
    pw16(&mut v, tag);
    v.extend_from_slice(body);
    v
}

/// Which mesh lane a T-message rides (RFC §3.3): control, metadata, or
/// page-aligned bulk.
fn lane_of(typ: u8) -> MeshLane {
    match typ {
        TVERSION | TAUTH | 108 /* Tflush */ | TRECLAIM | TLEASE_REVOKE => MeshLane::Control,
        TREAD | TWRITE | TSTREAM => MeshLane::BulkPage,
        TCOMPOUND => MeshLane::Metadata,
        _ => MeshLane::Metadata,
    }
}

/// At most one bounded BulkPage packet per scheduler turn.
pub(crate) const BULK_BATCH_BYTES: u32 = 8 * crate::chan::PAGE_LEN as u32;

/// Encode one `Tstream` body: `fid_handle[8] stream_id[4] offset[8]
/// count[4] flags[2] reserved[2] data[count]` (no tail on reads).
fn stream_body(
    fid: u32,
    stream_id: u32,
    flags: u16,
    offset: u64,
    count: u32,
    data: &[u8],
) -> Vec<u8> {
    let mut body = Vec::with_capacity(28 + data.len());
    body.extend_from_slice(&(fid as u64).to_le_bytes());
    pw32(&mut body, stream_id);
    pw64(&mut body, offset);
    pw32(&mut body, count);
    pw16(&mut body, flags);
    pw16(&mut body, 0);
    body.extend_from_slice(data);
    body
}

/// Parse one plaintext `Rstream` reply: stream id, committed cursor, count,
/// then exactly count bytes.
fn parse_stream_reply(reply: &[u8], stream_id: u32) -> Result<(Vec<u8>, u64)> {
    if reply.len() < 7 || reply[4] != RSTREAM {
        return Err("devmnt: stream reply is not an Rstream");
    }
    let mut cur = RepCur::new(&reply[7..]);
    let sid = cur.u32()?;
    if sid != stream_id {
        return Err("devmnt: stream reply names another stream");
    }
    let committed = cur.u64()?;
    let count = cur.u32()? as usize;
    if count > cur.remaining() {
        return Err("devmnt: stream reply count overruns the body");
    }
    let data = cur.bytes(count)?.to_vec();
    cur.done()?;
    Ok((data, committed))
}

/// A checked little-endian cursor for parsing R-messages (the mini
/// convM2S): every field read is bounds-checked, and `done` requires the
/// message to be consumed EXACTLY (the donor's `l != n` check) — trailing
/// garbage is a protocol error.
struct RepCur<'a> {
    b: &'a [u8],
    p: usize,
}
impl<'a> RepCur<'a> {
    fn new(b: &'a [u8]) -> RepCur<'a> {
        RepCur { b, p: 0 }
    }
    fn u8(&mut self) -> Result<u8> {
        let Some(&v) = self.b.get(self.p) else { return Err("devmnt: malformed reply (truncated)"); };
        self.p += 1;
        Ok(v)
    }
    fn u16(&mut self) -> Result<u16> {
        let Some(s) = self.b.get(self.p..self.p + 2) else {
            return Err("devmnt: malformed reply (truncated)");
        };
        self.p += 2;
        Ok(u16::from_le_bytes(s.try_into().unwrap()))
    }
    fn u32(&mut self) -> Result<u32> {
        let Some(s) = self.b.get(self.p..self.p + 4) else {
            return Err("devmnt: malformed reply (truncated)");
        };
        self.p += 4;
        Ok(u32::from_le_bytes(s.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64> {
        let Some(s) = self.b.get(self.p..self.p + 8) else {
            return Err("devmnt: malformed reply (truncated)");
        };
        self.p += 8;
        Ok(u64::from_le_bytes(s.try_into().unwrap()))
    }
    /// convM2S's gqid: type[1] vers[4] path[8].
    fn qid(&mut self) -> Result<Qid> {
        let typ = self.u8()?;
        let vers = self.u32()?;
        let path = self.u64()?;
        Ok(Qid { path, vers, typ })
    }
    /// convM2S's gstring: u16 length prefix + the bytes (bounds-checked —
    /// a count that overruns the message is malformed, never a panic).
    fn string(&mut self) -> Result<Vec<u8>> {
        let n = self.u16()? as usize;
        Ok(self.bytes(n)?.to_vec())
    }
    fn bytes(&mut self, n: usize) -> Result<&'a [u8]> {
        let Some(s) = self.b.get(self.p..self.p + n) else {
            return Err("devmnt: malformed reply (count overruns the message)");
        };
        self.p += n;
        Ok(s)
    }
    /// Bytes left after the fields read so far.
    fn remaining(&self) -> usize {
        self.b.len().saturating_sub(self.p)
    }

    /// The whole message must be consumed (convM2S's exact-size check).
    fn done(self) -> Result<()> {
        if self.p != self.b.len() {
            return Err("devmnt: malformed reply (trailing garbage)");
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The transport (the pipe fd's chan in the kernel; a scripted fake server
// in host tests)
// ---------------------------------------------------------------------------

/// Submit one 9P frame per write; reads may split the header or body.
/// `MntIo` has no `Send` bound. See the `MntIoBox` safety contract in
/// `mcslock.rs` for the per-half `BusyCell` exclusion requirement.
/// Per-message wire metadata for the local extended and sealed adapters.
/// Plain transports ignore it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MntWriteOpts {
    /// Relative `EXT_DEADLINE` budget in nanoseconds.
    pub deadline_ns: Option<u64>,
    /// Set the `SOFT_MOUNT` frame flag on the request header.
    pub soft_mount: bool,
    /// Advisory `EXT_RESUME_SELECTOR` value (only valid on rebind `Tattach`).
    pub resume_selector: Option<[u8; 32]>,
}

/// Extract the strict 32-byte `EXT_RESUME_SELECTOR` record preserved in an
/// authenticated reply extension area.
pub(crate) fn resume_selector_from_extensions(
    exts: &chan_tlv::WireExtensions,
) -> Result<Option<[u8; 32]>> {
    let selector = exts.resume_selector()?;
    if selector.is_some_and(|value| value == [0u8; 32]) {
        return Err("devmnt: invalid resume selector");
    }
    Ok(selector)
}

pub trait MntIo {
    /// Attempt one complete message. The caller treats a short count as an error.
    fn write_msg(&mut self, buf: &[u8]) -> Result<u64>;
    /// Write one message with the open-time OBIN request marker.  Transports
    /// that carry authenticated extensions override this; plain transports
    /// ignore the marker and remain legacy-compatible.
    fn write_msg_ext(&mut self, buf: &[u8], _obinary: bool) -> Result<u64> {
        self.write_msg(buf)
    }
    /// Write one message with OBIN plus relative-deadline/soft-mount metadata.
    fn write_msg_opts(
        &mut self,
        buf: &[u8],
        obinary: bool,
        _opts: MntWriteOpts,
    ) -> Result<u64> {
        self.write_msg_ext(buf, obinary)
    }
    /// Read available bytes (blocks on empty); 0 = EOF (the peer hung up).
    fn read_some(&mut self, buf: &mut [u8]) -> Result<u64>;
    /// Read one chunk under a millisecond deadline (`0` = none).  The
    /// default is the blocking read; a transport that can time out
    /// overrides it so a silent peer wakes the caller with an error.
    fn read_deadline(&mut self, buf: &mut [u8], _timeout_ms: u64) -> Result<u64> {
        self.read_some(buf)
    }

    /// Opt in only for ordered streams that can fill disjoint destinations.
    fn supports_readv(&self) -> bool {
        false
    }

    /// Fill a prefix of the concatenated slices. A short count can end in any slice.
    fn readv_deadline(&mut self, _bufs: &mut [&mut [u8]], _timeout_ms: u64) -> Result<u64> {
        Err("devmnt: vectored reads unsupported")
    }

    /// Release the transport's kernel reference (the session-teardown
    /// half, the donor mntdec's cclose of m->c): the SESSION's Drop
    /// calls this so a dying session's connection chans dispatch their
    /// close (a bare Box drop would leak the open counts — the ssl conv
    /// would never hang its TCP wire up, and the peer's exportfs would
    /// never see the session end).  Default no-op (the host fakes own
    /// nothing).
    fn close_chan(&mut self) {}

    /// Take the authenticated extension area belonging to the next framed
    /// message this read half produces.  Adaptors that flatten a sealed or
    /// extended envelope into plain 9P preserve it here instead of dropping
    /// it; plain transports return `None`.
    fn take_extensions(&mut self) -> Option<crate::chan::tlv::WireExtensions> {
        None
    }

    /// Non-blocking idle callback pump hook.  A transport that can observe
    /// a queued frame without blocking overrides this; the default reports
    /// no work.
    fn poll_idle(&mut self) -> Result<bool> {
        Ok(false)
    }

    /// The source endpoint of the next routed datagram this read half will
    /// produce (multipath transports only; plain/TCP returns `None`).
    fn source_endpoint(&mut self) -> Option<Endpoint> {
        None
    }

    /// Write one routed datagram to an explicit peer endpoint on route
    /// `route_id`.  Plain/TCP transports ignore routing and write the message
    /// on their established stream.
    fn write_routed(&mut self, _route_id: u8, _endpoint: Endpoint, buf: &[u8]) -> Result<u64> {
        self.write_msg(buf)
    }

    /// Whether this half carries whole datagrams rather than a stream.
    fn is_datagram(&self) -> bool {
        false
    }

    /// The authenticated peer endpoint associated with a datagram read half.
    fn primary_peer(&self) -> Option<Endpoint> {
        None
    }

    /// Read one complete datagram with its source endpoint.
    fn read_datagram(&mut self, _timeout_ms: u64) -> Result<Option<(Endpoint, Vec<u8>)>> {
        Err("devmnt: transport is not a datagram carrier")
    }
}

/// One plain 9P frame paired with the authenticated extensions that arrived
/// with it.  Used by the callback and RPC demux boundaries so adapters never
/// flatten away the authenticated TLV area.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AuthenticatedFrame {
    /// The reconstructed plain 9P frame (`size[4] type[1] tag[2] body`).
    pub frame: Vec<u8>,
    /// The exact authenticated extension area, empty on legacy peers.
    pub extensions: crate::chan::tlv::WireExtensions,
}

/// Kernel transport over a pipe end, DEVSSL data chan or DEV_IP stream.
/// Only DEV_IP provides a deadline-aware read here.
pub struct ChanIo {
    pub chan: Chan,
}

impl MntIo for ChanIo {
    fn supports_readv(&self) -> bool {
        crate::devip::is_tcp_data(&self.chan)
    }

    fn readv_deadline(&mut self, bufs: &mut [&mut [u8]], timeout_ms: u64) -> Result<u64> {
        crate::devip::readv_deadline(&self.chan, bufs, timeout_ms)
    }

    fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
        match self.chan.dev {
            DEV_PIPE => devpipe::write(&mut self.chan, buf, u64::MAX),
            DEV_SSL => crate::devssl::write(&mut self.chan, buf),
            DEV_IP => crate::devip::write(&mut self.chan, buf, u64::MAX),
            _ => Err("devmnt: fd is not a 9P-capable connection"),
        }
    }
    fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
        match self.chan.dev {
            DEV_PIPE => devpipe::read(&mut self.chan, buf, u64::MAX),
            DEV_SSL => crate::devssl::read(&mut self.chan, buf, u64::MAX),
            DEV_IP => crate::devip::read(&mut self.chan, buf, u64::MAX),
            _ => Err("devmnt: fd is not a 9P-capable connection"),
        }
    }

    fn read_deadline(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<u64> {
        if self.chan.dev == DEV_IP {
            return crate::devip::read_deadline(&mut self.chan, buf, timeout_ms);
        }
        // Pipe/SSL reads block in the arch's park; the kernel keepalive
        // closes a silent peer and wakes this read.
        self.read_some(buf)
    }
    fn poll_idle(&mut self) -> Result<bool> {
        match self.chan.dev {
            DEV_PIPE => Ok(devpipe::readable(&self.chan)),
            _ => Ok(false),
        }
    }
    fn close_chan(&mut self) {
        crate::namec::close_chan(&self.chan);
    }
}

// ---------------------------------------------------------------------------
// The session
// ---------------------------------------------------------------------------

/// One io half's wrapper (the Send proof lives beside the BusyCell
/// primitive in mcslock.rs — devmnt itself is forbid(unsafe_code)).
pub(crate) struct MntIoBox(pub(crate) Box<dyn MntIo>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MntSlotExit {
    Interrupted,
    ReadTimeout,
    SendFailed,
    ReadFailed,
    ReaderContentionFailed,
}

impl MntSlotExit {
    fn as_str(self) -> &'static str {
        match self {
            Self::Interrupted => "interrupted",
            Self::ReadTimeout => "read-timeout",
            Self::SendFailed => "send-failed",
            Self::ReadFailed => "read-failed",
            Self::ReaderContentionFailed => "reader-contention-failed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MntQueueEntry {
    pub tag: u16,
    pub request_type: u8,
    pub owner_pid: u64,
    pub age_ms: u64,
    pub effective_timeout_ms: u64,
    pub send_complete: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MntAbandonedEntry {
    pub tag: u16,
    pub request_type: u8,
    pub owner_pid: u64,
    pub age_ms: u64,
    pub effective_timeout_ms: u64,
    pub send_complete: bool,
    pub exit: MntSlotExit,
    pub error: &'static str,
}

#[derive(Clone, Debug)]
pub struct MntDebugSnapshot {
    pub id: u32,
    pub mount_points: Vec<Vec<u8>>,
    pub read_timeout_ms: u64,
    pub queue: Vec<MntQueueEntry>,
    pub abandoned: Vec<MntAbandonedEntry>,
    pub pipe: Option<devpipe::PipeDebugSnapshot>,
    pub reader_busy: bool,
    pub writer_busy: bool,
    pub callback_pump_busy: bool,
    pub tx_pending: usize,
}

/// Progress through one frame read from a byte-stream transport.  A blocking
/// read can end with a note or a deadline after the peer has delivered part
/// of the frame; keeping the bytes already read lets the next reader finish
/// the frame instead of parsing from its middle.
#[derive(Default)]
struct PartialFrame {
    hdr: [u8; 4],
    hdr_got: usize,
    body: Vec<u8>,
    body_got: usize,
}

impl PartialFrame {
    fn reset(&mut self) {
        self.hdr = [0; 4];
        self.hdr_got = 0;
        self.body.clear();
        self.body_got = 0;
    }
}

/// The outstanding-rpc registry entry (the donor's queued Mntrpc's
/// completed half): the tag awaited and the slot the routed reply
/// lands in.  `Some` in `reply` IS the done flag (the donor's
/// q->done): the OWNER polls `take`, the READER `route`s — the leaf
/// lock orders the handoff, and a routed reply is never re-read off
/// the wire.
struct MntSlot {
    tag: u16,
    request_type: u8,
    owner_pid: u64,
    queued_ms: u64,
    effective_timeout_ms: u64,
    send_complete: AtomicBool,
    reply: Lock<Option<AuthenticatedFrame>>,
}

impl MntSlot {
    fn new(
        tag: u16,
        request_type: u8,
        owner_pid: u64,
        queued_ms: u64,
        effective_timeout_ms: u64,
    ) -> MntSlot {
        MntSlot {
            tag,
            request_type,
            owner_pid,
            queued_ms,
            effective_timeout_ms,
            send_complete: AtomicBool::new(false),
            reply: Lock::new("mntslot", None),
        }
    }

    fn queue_entry(&self, now_ms: u64) -> MntQueueEntry {
        MntQueueEntry {
            tag: self.tag,
            request_type: self.request_type,
            owner_pid: self.owner_pid,
            age_ms: now_ms.saturating_sub(self.queued_ms),
            effective_timeout_ms: self.effective_timeout_ms,
            send_complete: self.send_complete.load(Ordering::Acquire),
        }
    }

    fn abandoned_entry(
        &self,
        now_ms: u64,
        exit: MntSlotExit,
        error: &'static str,
    ) -> MntAbandonedEntry {
        MntAbandonedEntry {
            tag: self.tag,
            request_type: self.request_type,
            owner_pid: self.owner_pid,
            age_ms: now_ms.saturating_sub(self.queued_ms),
            effective_timeout_ms: self.effective_timeout_ms,
            send_complete: self.send_complete.load(Ordering::Acquire),
            exit,
            error,
        }
    }

    /// Route a framed reply to its owner (reader side).  The whole
    /// reply message lands here; the owner's check_reply re-validates
    /// it end-to-end (untrusted input, same as ever).
    fn route(&self, frame: AuthenticatedFrame) {
        let node = LockNode::new();
        *self.reply.lock(&node) = Some(frame);
    }
    /// The routed reply frame, if any (owner side).  Once only.
    fn take(&self) -> Option<Vec<u8>> {
        let node = LockNode::new();
        self.reply.lock(&node).take().map(|frame| frame.frame)
    }
}

/// Fids start at 1 and stop before NOFID. Client tags wrap to 1 after
/// CLIENT_TAG_MAX, avoiding zero, NOTAG and server callbacks.
struct MntAlloc {
    next_fid: u32,
    next_tag: u16,
}

/// Per-fid lease metadata the client tracks from `EXT_QID_VOLATILITY`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FidLeaseInfo {
    /// The server-named volatility class.
    pub class: VolatilityClass,
    /// The lease generation observed for the fid.
    pub lease_generation: u64,
    /// 0 none, 1 shared read, 2 exclusive write.
    pub granted_mode: u8,
    /// Authenticated pooled-client owner when known.
    pub owner: Option<u32>,
}

#[derive(Default)]
struct WriteGate {
    quiesced: BTreeMap<u64, u32>,
    pending: BTreeMap<u64, u32>,
}

/// A quiesced-write guard held across one synchronous write RPC.
pub struct VolatilityWriteGuard<'a> {
    vol: &'a Volatility,
    qid: u64,
}

impl Drop for VolatilityWriteGuard<'_> {
    fn drop(&mut self) {
        let node = LockNode::new();
        let mut gate = self.vol.gate.lock(&node);
        if let Some(count) = gate.pending.get_mut(&self.qid) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                gate.pending.remove(&self.qid);
            }
        }
    }
}

/// The client's volatility view: the qid behind each fid, the class the
/// server named in `EXT_QID_VOLATILITY`, the lease generation/mode/owner,
/// the page cache and complete dirty byte ranges those classes govern.
/// Shared by the sealed/local adapters and the plaintext `Mnt`.
pub struct Volatility {
    fids: Lock<BTreeMap<u32, u64>>,
    classes: Lock<BTreeMap<u32, FidLeaseInfo>>,
    cache: Lock<LeaseCache>,
    gate: Lock<WriteGate>,
    sticky: Lock<BTreeMap<u32, &'static str>>,
    sync_pending: Lock<BTreeMap<u16, u32>>,
    invalidated: Lock<BTreeMap<u64, (u64, &'static str)>>,
    pending_fences: Lock<BTreeMap<u16, chan_tlv::LeaseFence>>,
    client_id: AtomicU32,
    reads: AtomicU64,
}

impl Volatility {
    /// An empty view.
    pub fn new() -> Volatility {
        Volatility {
            fids: Lock::new("mnt-vol-fids", BTreeMap::new()),
            classes: Lock::new("mnt-vol-classes", BTreeMap::new()),
            cache: Lock::new("mnt-vol-cache", LeaseCache::new()),
            gate: Lock::new("mnt-vol-gate", WriteGate::default()),
            sticky: Lock::new("mnt-vol-sticky", BTreeMap::new()),
            sync_pending: Lock::new("mnt-vol-sync", BTreeMap::new()),
            invalidated: Lock::new("mnt-vol-invalidated", BTreeMap::new()),
            pending_fences: Lock::new("mnt-vol-pending-fences", BTreeMap::new()),
            client_id: AtomicU32::new(0),
            reads: AtomicU64::new(0),
        }
    }

    /// Bind the authenticated pooled-client id used in `EXT_LEASE_FENCE`.
    pub fn set_client_id(&self, client_id: u32) {
        self.client_id.store(client_id, Ordering::Relaxed);
    }

    /// The bound client id.
    pub fn client_id(&self) -> u32 {
        self.client_id.load(Ordering::Relaxed)
    }

    /// Remember the qid a fid names.
    pub fn note_fid(&self, fid: u32, qid_path: u64) {
        let node = LockNode::new();
        self.fids.lock(&node).insert(fid, qid_path);
        let info = self.classes.lock(&node).get(&fid).copied();
        if let Some(info) = info {
            let mut cache = self.cache.lock(&node);
            cache.set_class(qid_path, info.class, info.lease_generation);
        }
    }

    /// Record the class/lease generation the server named for `fid`.
    pub fn set_fid_class(&self, fid: u32, class: u8, lease_gen: u64) {
        self.set_fid_lease(fid, class, lease_gen, LEASE_MODE_NONE);
    }

    /// Record the full lease grant the server named for `fid`.
    pub fn set_fid_lease(&self, fid: u32, class: u8, lease_gen: u64, granted_mode: u8) {
        let Ok(class) = VolatilityClass::from_byte(class) else { return };
        let node = LockNode::new();
        let owner = match self.client_id.load(Ordering::Relaxed) {
            0 => None,
            id => Some(id),
        };
        self.classes.lock(&node).insert(
            fid,
            FidLeaseInfo { class, lease_generation: lease_gen, granted_mode, owner },
        );
        let qid = self.fids.lock(&node).get(&fid).copied();
        if let Some(qid) = qid {
            self.cache.lock(&node).set_class(qid, class, lease_gen);
            let inv_node = LockNode::new();
            let mut invalidated = self.invalidated.lock(&inv_node);
            if invalidated
                .get(&qid)
                .is_some_and(|(old_gen, _)| lease_gen > *old_gen)
            {
                invalidated.remove(&qid);
            }
        }
    }

    /// Adopt a newer lease generation delivered by a server `Tlease_revoke`.
    pub fn update_lease_generation(&self, qid_path: u64, lease_gen: u64) {
        let node = LockNode::new();
        let fids = self.fids.lock(&node);
        let mut classes = self.classes.lock(&node);
        let mut adopted: Vec<(u64, VolatilityClass)> = Vec::new();
        for (fid, qid) in fids.iter() {
            if *qid == qid_path
                && let Some(info) = classes.get_mut(fid)
                && lease_gen > info.lease_generation
            {
                info.lease_generation = lease_gen;
                adopted.push((qid_path, info.class));
            }
        }
        drop(classes);
        drop(fids);
        for (qid, class) in adopted {
            self.cache.lock(&node).set_class(qid, class, lease_gen);
        }
    }

    /// The tracked lease metadata for `fid`.
    pub fn fid_lease(&self, fid: u32) -> Option<FidLeaseInfo> {
        let node = LockNode::new();
        let mut info = self.classes.lock(&node).get(&fid).copied()?;
        if info.owner.is_none() {
            let id = self.client_id.load(Ordering::Relaxed);
            if id != 0 {
                info.owner = Some(id);
            }
        }
        Some(info)
    }

    /// The tracked lease generation for `fid`.
    pub fn lease_generation(&self, fid: u32) -> Option<u64> {
        self.fid_lease(fid).map(|info| info.lease_generation)
    }

    /// The tracked granted mode for `fid`.
    pub fn granted_mode(&self, fid: u32) -> Option<u8> {
        self.fid_lease(fid).map(|info| info.granted_mode)
    }

    /// The qid path `fid` names.
    pub fn qid_of(&self, fid: u32) -> Option<u64> {
        let node = LockNode::new();
        self.fids.lock(&node).get(&fid).copied()
    }

    /// The first fid naming `qid_path`.
    pub fn fid_for_qid(&self, qid_path: u64) -> Option<u32> {
        let node = LockNode::new();
        self.fids
            .lock(&node)
            .iter()
            .find(|(_, qid)| **qid == qid_path)
            .map(|(fid, _)| *fid)
    }

    /// A cached read for `fid`, or `None` when the class forbids caching or
    /// the range is not resident.
    pub fn cached(&self, fid: u32, offset: u64, count: u32) -> Option<Vec<u8>> {
        let node = LockNode::new();
        let qid = *self.fids.lock(&node).get(&fid)?;
        let data = self.cache.lock(&node).lookup(qid, offset, count);
        if data.is_some() {
            self.reads.fetch_add(1, Ordering::Relaxed);
        }
        data
    }

    /// Cache a read reply (the cache itself ignores volatile qids).
    pub fn store(&self, fid: u32, offset: u64, data: &[u8]) {
        let node = LockNode::new();
        let Some(qid) = self.fids.lock(&node).get(&fid).copied() else { return };
        self.cache.lock(&node).store(qid, offset, data);
    }

    /// A write invalidates the written pages and marks its complete byte
    /// range dirty.
    pub fn wrote(&self, fid: u32, offset: u64, len: usize) {
        let node = LockNode::new();
        let Some(qid) = self.fids.lock(&node).get(&fid).copied() else { return };
        let mut cache = self.cache.lock(&node);
        let start = offset / 4096;
        let end = (offset.saturating_add(len as u64)).div_ceil(4096);
        cache.invalidate(qid, start as u32, end as u32);
        let _ = cache.mark_dirty_range(qid, offset, len as u64);
    }

    /// Whether `fid` may use page chunks (volatile qids never stage).
    pub fn page_aligned(&self, fid: u32) -> bool {
        let node = LockNode::new();
        self.classes
            .lock(&node)
            .get(&fid)
            .is_none_or(|info| info.class != VolatilityClass::Volatile)
    }

    /// A `Tlease_revoke` range: flush the leased pages and return how many
    /// left the cache.
    pub fn revoke(&self, qid_path: u64, start_block: u32, end_block: u32) -> usize {
        let node = LockNode::new();
        self.cache.lock(&node).revoke(qid_path, start_block, end_block)
    }

    /// Cached reads served without a network round trip (host pins).
    pub fn cached_reads(&self) -> u64 {
        self.reads.load(Ordering::Relaxed)
    }

    /// Begin one synchronous write, failing fast while a revoke barrier has
    /// quiesced this qid.  The returned guard releases the pending count on
    /// drop.
    pub fn begin_write(&self, fid: u32) -> Result<Option<VolatilityWriteGuard<'_>>> {
        let Some(qid) = self.qid_of(fid) else { return Ok(None) };
        let node = LockNode::new();
        let mut gate = self.gate.lock(&node);
        if gate.quiesced.get(&qid).copied().unwrap_or(0) > 0 {
            return Err("devmnt: write quiesced for revoke");
        }
        let count = gate.pending.entry(qid).or_insert(0);
        *count = count.saturating_add(1);
        Ok(Some(VolatilityWriteGuard { vol: self, qid }))
    }

    /// Stop new writes for the fid's qid, wait for already-pending writes to
    /// finish, then snapshot its complete dirty byte ranges.  No lock is
    /// held while waiting, so pending writers can complete.
    pub fn begin_barrier(&self, fid: u32) -> Result<Vec<DirtyRange>> {
        let Some(qid) = self.qid_of(fid) else { return Ok(Vec::new()) };
        {
            let node = LockNode::new();
            let mut gate = self.gate.lock(&node);
            let depth = gate.quiesced.entry(qid).or_insert(0);
            *depth = depth.saturating_add(1);
        }
        {
            let node = LockNode::new();
            self.cache.lock(&node).quiesce_writes(qid);
        }
        loop {
            let pending = {
                let node = LockNode::new();
                self.gate.lock(&node).pending.get(&qid).copied().unwrap_or(0)
            };
            if pending == 0 {
                break;
            }
            lease::wait_once();
        }
        let node = LockNode::new();
        Ok(self.cache.lock(&node).dirty_ranges(qid))
    }

    /// Resume writes after a barrier, clearing dirty ranges only on durable
    /// success and always dropping cached pages in revoked ranges.
    pub fn finish_barrier(
        &self,
        fid: u32,
        success: bool,
        revoke_ranges: &[(u32, u32)],
    ) {
        let Some(qid) = self.qid_of(fid) else { return };
        {
            let node = LockNode::new();
            let mut cache = self.cache.lock(&node);
            if success {
                cache.clear_dirty(qid);
            }
            for (start, end) in revoke_ranges {
                let _ = cache.invalidate(qid, *start, *end);
            }
            let _ = cache.resume_writes(qid);
        }
        let node = LockNode::new();
        let mut gate = self.gate.lock(&node);
        if let Some(depth) = gate.quiesced.get_mut(&qid) {
            *depth = depth.saturating_sub(1);
            if *depth == 0 {
                gate.quiesced.remove(&qid);
            }
        }
    }

    /// Complete dirty byte ranges for `fid`.
    pub fn dirty_ranges(&self, fid: u32) -> Vec<DirtyRange> {
        let Some(qid) = self.qid_of(fid) else { return Vec::new() };
        let node = LockNode::new();
        self.cache.lock(&node).dirty_ranges(qid)
    }

    /// Whether `fid` has any dirty byte range.
    pub fn has_dirty(&self, fid: u32) -> bool {
        !self.dirty_ranges(fid).is_empty()
    }

    /// Clear dirty ranges for `fid`.
    pub fn clear_dirty(&self, fid: u32) {
        let Some(qid) = self.qid_of(fid) else { return };
        let node = LockNode::new();
        self.cache.lock(&node).clear_dirty(qid);
    }

    /// Record a sticky writeback error for `fid`.
    pub fn set_sticky_writeback_error(&self, fid: u32, error: &'static str) {
        let node = LockNode::new();
        self.sticky.lock(&node).insert(fid, error);
    }

    /// The sticky writeback error for `fid`, if any.
    pub fn sticky_writeback_error(&self, fid: u32) -> Option<&'static str> {
        let node = LockNode::new();
        self.sticky.lock(&node).get(&fid).copied()
    }

    /// Clear the sticky writeback error after durable commit.
    pub fn clear_sticky_writeback_error(&self, fid: u32) {
        let node = LockNode::new();
        self.sticky.lock(&node).remove(&fid);
    }

    /// The fence TLV value a burst write for `fid` must carry.
    pub fn fence_for_fid(&self, fid: u32) -> chan_tlv::LeaseFence {
        chan_tlv::LeaseFence {
            client_id: self.client_id(),
            lease_generation: self.lease_generation(fid).unwrap_or(0),
        }
    }

    /// Register an explicit fence for the next `Twrite`/`Tstream` carrying
    /// `tag` (used by drain records so a stale record never inherits a newer
    /// generation from the live fid).
    pub fn set_pending_fence(&self, tag: u16, fence: chan_tlv::LeaseFence) {
        let node = LockNode::new();
        self.pending_fences.lock(&node).insert(tag, fence);
    }

    /// Consume the explicit fence for `tag`, if registered.
    pub fn take_pending_fence(&self, tag: u16) -> Option<chan_tlv::LeaseFence> {
        let node = LockNode::new();
        self.pending_fences.lock(&node).remove(&tag)
    }

    /// Drop a stale explicit fence registration after an RPC.
    pub fn clear_pending_fence(&self, tag: u16) {
        let node = LockNode::new();
        self.pending_fences.lock(&node).remove(&tag);
    }

    /// Invalidate the lease generation for `qid_path` (revoke timeout /
    /// offline loss).  New local burst writes are rejected until a strictly
    /// newer grant is recorded.
    pub fn invalidate_lease(&self, qid_path: u64, reason: &'static str) {
        let lease_gen = {
            let node = LockNode::new();
            let fids = self.fids.lock(&node);
            let classes_node = LockNode::new();
            let classes = self.classes.lock(&classes_node);
            classes
                .iter()
                .filter_map(|(fid, info)| {
                    if fids.get(fid) == Some(&qid_path) {
                        Some(info.lease_generation)
                    } else {
                        None
                    }
                })
                .max()
                .unwrap_or(0)
        };
        let node = LockNode::new();
        self.invalidated.lock(&node).insert(qid_path, (lease_gen, reason));
    }

    /// Why `qid_path`'s lease was invalidated, if it was.
    pub fn invalidated_reason(&self, qid_path: u64) -> Option<&'static str> {
        let node = LockNode::new();
        self.invalidated.lock(&node).get(&qid_path).map(|(_, reason)| *reason)
    }

    /// The first fid naming `qid_path` whose lease generation matches `gen`
    /// (falls back to any fid naming the qid).
    pub fn fid_for_qid_generation(
        &self,
        qid_path: u64,
        client_id: u32,
        generation: u64,
    ) -> Option<u32> {
        let node = LockNode::new();
        let fids = self.fids.lock(&node);
        let classes_node = LockNode::new();
        let classes = self.classes.lock(&classes_node);
        let mut fallback = None;
        for (fid, qid) in fids.iter() {
            if *qid != qid_path {
                continue;
            }
            fallback.get_or_insert(*fid);
            if let Some(info) = classes.get(fid)
                && info.lease_generation == generation
                && info.granted_mode == LEASE_MODE_WRITE
                && info.owner.is_none_or(|owner| owner == client_id)
            {
                return Some(*fid);
            }
        }
        fallback
    }

    /// Associate the next `Tsync` tag with its plaintext client fid.
    pub fn register_sync_fid(&self, tag: u16, fid: u32) {
        let node = LockNode::new();
        self.sync_pending.lock(&node).insert(tag, fid);
    }

    /// Peek the fid associated with a `Tsync` tag.
    pub fn peek_sync_fid(&self, tag: u16) -> Option<u32> {
        let node = LockNode::new();
        self.sync_pending.lock(&node).get(&tag).copied()
    }

    /// Retire the `Tsync` tag mapping.
    pub fn take_sync_fid(&self, tag: u16) -> Option<u32> {
        let node = LockNode::new();
        self.sync_pending.lock(&node).remove(&tag)
    }
}

#[derive(Clone, Copy)]
struct ExtPendingNew {
    fid: u32,
    expected_walks: Option<u16>,
    compound_ops: Option<u16>,
}

impl ExtPendingNew {
    fn succeeded(self, message: &Msg) -> bool {
        match (self.expected_walks, self.compound_ops, message) {
            (_, Some(n), Msg::Rcompound { num_completed, status, .. }) => {
                *status == 0 && *num_completed == n
            }
            (None, None, Msg::Rattach { .. }) => true,
            (Some(n), None, Msg::Rwalk { wqid }) => wqid.len() == n as usize,
            _ => false,
        }
    }
}

struct LocalExtShared {
    volatility: Arc<Volatility>,
    features: AtomicU32,
    pending_new: Lock<Vec<(u16, ExtPendingNew)>>,
    pending_fid: Lock<Vec<(u16, u32)>>,
    credits: Lock<BTreeMap<u32, u32>>,
    marks: Lock<BTreeMap<u32, u32>>,
    compound_handles: Lock<BTreeMap<u32, [u8; 8]>>,
}

impl LocalExtShared {
    fn new(volatility: Arc<Volatility>, features: FeatureMask) -> Self {
        LocalExtShared {
            volatility,
            features: AtomicU32::new(features),
            pending_new: Lock::new("mnt-ext-pending-new", Vec::new()),
            pending_fid: Lock::new("mnt-ext-pending-fid", Vec::new()),
            credits: Lock::new("mnt-ext-credits", BTreeMap::new()),
            marks: Lock::new("mnt-ext-marks", BTreeMap::new()),
            compound_handles: Lock::new("mnt-ext-compound-handles", BTreeMap::new()),
        }
    }

    fn compound_handle(&self, fid: u32) -> Option<[u8; 8]> {
        let node = LockNode::new();
        self.compound_handles.lock(&node).get(&fid).copied()
    }

    fn record_request(&self, typ: u8, tag: u16, body: &[u8]) {
        let Ok(message) = msg::decode_body(typ, body) else { return };
        let node = LockNode::new();
        match message {
            Msg::Tattach { fid, .. } => {
                self.pending_new.lock(&node).push((
                    tag,
                    ExtPendingNew { fid, expected_walks: None, compound_ops: None },
                ));
            }
            Msg::Twalk { newfid, wname, .. } => {
                self.pending_new.lock(&node).push((
                    tag,
                    ExtPendingNew {
                        fid: newfid,
                        expected_walks: Some(wname.len() as u16),
                        compound_ops: None,
                    },
                ));
            }
            Msg::Topen { fid, .. } | Msg::Tcreate { fid, .. } => {
                self.pending_fid.lock(&node).push((tag, fid));
            }
            Msg::Tcompound { num_ops, op_stream } => {
                if let Some(ops) = decode_compound_ops(&op_stream) {
                    if let Some(fid) = compound_target_fid(&ops) {
                        self.pending_new.lock(&node).push((
                            tag,
                            ExtPendingNew { fid, expected_walks: None, compound_ops: Some(num_ops) },
                        ));
                    }
                }
            }
            Msg::Tclunk { fid } | Msg::Tremove { fid } => {
                self.marks.lock(&node).remove(&fid);
                self.compound_handles.lock(&node).remove(&fid);
            }
            _ => {}
        }
    }

    fn take_pending_new(&self, tag: u16) -> Option<ExtPendingNew> {
        let node = LockNode::new();
        let mut guard = self.pending_new.lock(&node);
        let pos = guard.iter().position(|(pending, _)| *pending == tag)?;
        Some(guard.remove(pos).1)
    }

    fn take_pending_fid(&self, tag: u16) -> Option<u32> {
        let node = LockNode::new();
        let mut guard = self.pending_fid.lock(&node);
        let pos = guard.iter().position(|(pending, _)| *pending == tag)?;
        Some(guard.remove(pos).1)
    }

    fn record_reply(&self, typ: u8, tag: u16, body: &[u8], handle: [u8; 8], exts: &Exts) -> Result<()> {
        let message = msg::decode_body(typ, body)?;
        if matches!(message, Msg::Rerror { .. }) {
            let _ = self.take_pending_new(tag);
            let _ = self.take_pending_fid(tag);
            return Ok(());
        }
        let new_fid = self
            .take_pending_new(tag)
            .filter(|entry| entry.succeeded(&message))
            .map(|entry| entry.fid);
        let pending_fid = self.take_pending_fid(tag);
        let open_fid = if matches!(message, Msg::Ropen { .. } | Msg::Rcreate { .. }) {
            pending_fid
        } else {
            None
        };
        let fid = new_fid.or(open_fid);
        let qid = match &message {
            Msg::Rwalk { wqid } => wqid.last().copied(),
            Msg::Ropen { qid, .. } | Msg::Rcreate { qid, .. } => Some(*qid),
            Msg::Rattach { qid } => Some(*qid),
            Msg::Rcompound { result_stream, .. } => compound_result_qid(result_stream),
            _ => None,
        };
        if let Some(fid) = fid {
            if let Some(qid) = qid {
                self.volatility.note_fid(fid, qid.path);
            }
            if let Some(value) = exts.qid_volatility {
                self.volatility.set_fid_lease(
                    fid,
                    value.class,
                    value.lease_gen,
                    value.granted_mode,
                );
            }
            if matches!(message, Msg::Rcompound { .. }) {
                let node = LockNode::new();
                self.compound_handles.lock(&node).insert(fid, handle);
            }
            if matches!(message, Msg::Ropen { .. } | Msg::Rcreate { .. }) {
                let node = LockNode::new();
                let mut marks = self.marks.lock(&node);
                if let Some(prio) = exts.stream_prio {
                    marks.insert(fid, prio & 0x3fff_ffff);
                } else {
                    marks.remove(&fid);
                }
            }
        }
        if let Msg::Rstream { stream_id, .. } = &message {
            let node = LockNode::new();
            let mut credits = self.credits.lock(&node);
            if let Some(prio) = exts.stream_prio {
                credits.insert(*stream_id, prio & 0x3fff_ffff);
            } else {
                credits.remove(stream_id);
            }
        }
        Ok(())
    }
}

impl StreamCredit for LocalExtShared {
    fn credit(&self, stream_id: u32) -> Option<u32> {
        let node = LockNode::new();
        self.credits.lock(&node).get(&stream_id).copied()
    }

    fn stream_marked(&self, fid: u32) -> bool {
        let node = LockNode::new();
        self.marks.lock(&node).contains_key(&fid)
    }

    fn stream_mark_credit(&self, fid: u32) -> Option<u32> {
        let node = LockNode::new();
        self.marks.lock(&node).get(&fid).copied()
    }
}

/// Whole-frame writes over a byte-stream transport.  A note or a full pipe
/// can end a write after the transport accepted part of the frame; the
/// remainder is kept here and finished before the next frame starts, so the
/// server never reads a truncated frame followed by another one's bytes.
struct ResumableWriteIo {
    raw: Box<dyn MntIo>,
    pending: Vec<u8>,
    at: usize,
}

impl ResumableWriteIo {
    fn new(raw: Box<dyn MntIo>) -> ResumableWriteIo {
        ResumableWriteIo { raw, pending: Vec::new(), at: 0 }
    }

    fn write_all(&mut self, buf: &[u8]) -> Result<u64> {
        if self.at < self.pending.len() {
            let n = self.raw.write_msg(&self.pending[self.at..])? as usize;
            self.at += n;
            if self.at < self.pending.len() {
                return Err("interrupted");
            }
            self.pending.clear();
            self.at = 0;
        }
        let n = self.raw.write_msg(buf)? as usize;
        if n >= buf.len() {
            return Ok(n as u64);
        }
        self.pending = buf[n..].to_vec();
        self.at = 0;
        Err("interrupted")
    }
}

impl MntIo for ResumableWriteIo {
    fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
        self.write_all(buf)
    }

    fn write_msg_ext(&mut self, buf: &[u8], _obinary: bool) -> Result<u64> {
        self.write_all(buf)
    }

    fn write_msg_opts(&mut self, buf: &[u8], _obinary: bool, _opts: MntWriteOpts) -> Result<u64> {
        self.write_all(buf)
    }

    fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
        Err("devmnt: write half cannot read")
    }

    fn close_chan(&mut self) {
        self.raw.close_chan();
    }
}

struct LocalExtWriteIo {
    raw: Box<dyn MntIo>,
    shared: Arc<LocalExtShared>,
}

impl LocalExtWriteIo {
    fn new(raw: Box<dyn MntIo>, shared: Arc<LocalExtShared>) -> LocalExtWriteIo {
        LocalExtWriteIo { raw, shared }
    }
}

impl MntIo for LocalExtWriteIo {
    fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
        self.write_msg_ext(buf, false)
    }

    fn write_msg_ext(&mut self, buf: &[u8], obinary: bool) -> Result<u64> {
        self.write_msg_opts(buf, obinary, MntWriteOpts::default())
    }

    fn write_msg_opts(&mut self, buf: &[u8], obinary: bool, opts: MntWriteOpts) -> Result<u64> {
        if opts.deadline_ns == Some(0) {
            return Err("devmnt: request deadline expired before send");
        }
        if buf.len() < 7 {
            return Err("devmnt: malformed request frame");
        }
        let size = u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize;
        if size != buf.len() {
            return Err("devmnt: request size disagrees with its frame");
        }
        let typ = buf[4];
        let tag = u16::from_le_bytes([buf[5], buf[6]]);
        let body = &buf[7..];
        let mut handle = [0u8; 8];
        let mut request_fid: Option<u32> = None;
        if typ == wire::TSTREAM && body.len() >= 8 {
            handle.copy_from_slice(&body[..8]);
            request_fid = Some(u32::from_le_bytes(body[0..4].try_into().unwrap()));
        } else if typ == wire::TWRITE && body.len() >= 4 {
            request_fid = Some(u32::from_le_bytes(body[0..4].try_into().unwrap()));
        } else if typ == wire::TSYNC {
            if let Some(fid) = self.shared.volatility.peek_sync_fid(tag) {
                request_fid = Some(fid);
                handle.copy_from_slice(&(fid as u64).to_le_bytes());
            }
        }
        let mut flags = if body.is_empty() {
            0
        } else {
            wire::FrameFlags::HAS_PAYLOAD
        };
        if opts.soft_mount {
            flags |= wire::FrameFlags::SOFT_MOUNT;
        }
        let mut exts =
            Exts { obinary, deadline: opts.deadline_ns, ..Exts::default() };
        if self.shared.features.load(Ordering::Relaxed) & FEAT_BURST_FENCED_WRITES != 0
            && matches!(typ, wire::TWRITE | wire::TSTREAM)
            && let Some(fid) = request_fid
        {
            let fence = self
                .shared
                .volatility
                .take_pending_fence(tag)
                .unwrap_or_else(|| self.shared.volatility.fence_for_fid(fid));
            exts.lease_fence = Some(fence);
        }
        let mut tlvs = Vec::new();
        if exts.mask() != 0 {
            chan_tlv::encode(&exts, &mut tlvs);
        }
        let header = wire::Header {
            size: (HEADER_LEN + tlvs.len() + body.len()) as u32,
            typ,
            tag,
            flags,
            fid_handle: handle,
            seq: 0,
            ext_mask: exts.mask(),
            ext_len: tlvs.len() as u16,
        };
        let mut frame = Vec::with_capacity(header.size as usize);
        let mut hdr = [0u8; HEADER_LEN];
        header.encode(&mut hdr);
        frame.extend_from_slice(&hdr);
        frame.extend_from_slice(&tlvs);
        frame.extend_from_slice(body);
        let written = self.raw.write_msg(&frame)?;
        if written as usize != frame.len() {
            return Err("devmnt: short write on the 9P connection");
        }
        self.shared.record_request(typ, tag, body);
        Ok(buf.len() as u64)
    }

    fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
        Err("devmnt: write half cannot read")
    }

    fn close_chan(&mut self) {
        self.raw.close_chan();
    }
}

struct LocalExtReadIo {
    raw: Box<dyn MntIo>,
    shared: Arc<LocalExtShared>,
    msize: u32,
    pending: Vec<u8>,
    at: usize,
    pending_exts: VecDeque<chan_tlv::WireExtensions>,
    /// Bytes of the frame currently being read from the raw stream.  A
    /// blocking read can end with a note or a deadline after the peer has
    /// delivered part of the frame; keeping the progress lets the next
    /// reader finish the frame instead of parsing from its middle.
    hdr: [u8; HEADER_LEN],
    hdr_got: usize,
    rest: Vec<u8>,
    rest_got: usize,
}

impl LocalExtReadIo {
    fn new(raw: Box<dyn MntIo>, shared: Arc<LocalExtShared>, msize: u32) -> LocalExtReadIo {
        LocalExtReadIo {
            raw,
            shared,
            msize,
            pending: Vec::new(),
            at: 0,
            pending_exts: VecDeque::new(),
            hdr: [0u8; HEADER_LEN],
            hdr_got: 0,
            rest: Vec::new(),
            rest_got: 0,
        }
    }

    fn reset_partial(&mut self) {
        self.hdr = [0u8; HEADER_LEN];
        self.hdr_got = 0;
        self.rest.clear();
        self.rest_got = 0;
    }

    fn fill_one(&mut self, timeout_ms: u64) -> Result<bool> {
        while self.hdr_got < HEADER_LEN {
            let n = self.raw.read_deadline(&mut self.hdr[self.hdr_got..], timeout_ms)? as usize;
            if n == 0 {
                let eof = self.hdr_got != 0;
                self.reset_partial();
                return if eof { Err("devmnt: eof mid-header") } else { Ok(false) };
            }
            self.hdr_got += n;
        }
        let header = wire::Header::decode(&self.hdr);
        let size = header.size as usize;
        if size < HEADER_LEN {
            self.reset_partial();
            return Err("devmnt: runt extended reply");
        }
        if size > self.msize as usize {
            self.reset_partial();
            return Err("devmnt: extended reply exceeds negotiated msize");
        }
        let ext_len = header.ext_len as usize;
        if ext_len % 8 != 0 {
            self.reset_partial();
            return Err("devmnt: TLV area length is not a multiple of 8");
        }
        if (header.ext_mask == 0) != (ext_len == 0) {
            self.reset_partial();
            return Err("devmnt: ExtMask disagrees with TLV length");
        }
        if size < HEADER_LEN.saturating_add(ext_len) {
            self.reset_partial();
            return Err("devmnt: TLV area runs past the packet");
        }
        let rest_len = size - HEADER_LEN;
        if self.rest.len() != rest_len {
            self.rest = alloc::vec![0u8; rest_len];
            self.rest_got = 0;
        }
        while self.rest_got < rest_len {
            let n = self.raw.read_deadline(&mut self.rest[self.rest_got..], timeout_ms)? as usize;
            if n == 0 {
                self.reset_partial();
                return Err("devmnt: eof mid-message");
            }
            self.rest_got += n;
        }
        let rest = core::mem::take(&mut self.rest);
        self.reset_partial();
        let exts = chan_tlv::parse(header.ext_mask, &rest[..ext_len])?;
        let wire_exts =
            chan_tlv::WireExtensions { mask: header.ext_mask, tlvs: rest[..ext_len].to_vec() };
        let body = &rest[ext_len..];
        wire::FrameFlags::validate(header.flags)?;
        if wire::opcode_name(header.typ).is_none() {
            return Err("devmnt: unknown opcode");
        }
        if header.tag == 0 {
            return Err("devmnt: tag 0 is not a valid correlation identifier");
        }
        if wire::FrameFlags::has_payload(header.flags) != !body.is_empty() {
            return Err("devmnt: HAS_PAYLOAD disagrees with body length");
        }
        self.shared.record_reply(header.typ, header.tag, body, header.fid_handle, &exts)?;
        let mut plain = Vec::with_capacity(7 + body.len());
        plain.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
        plain.push(header.typ);
        plain.extend_from_slice(&header.tag.to_le_bytes());
        plain.extend_from_slice(body);
        self.pending = plain;
        self.at = 0;
        self.pending_exts.push_back(wire_exts);
        Ok(true)
    }
}

impl MntIo for LocalExtReadIo {
    fn write_msg(&mut self, _buf: &[u8]) -> Result<u64> {
        Err("devmnt: read half cannot write")
    }

    fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
        self.read_deadline(buf, 0)
    }

    fn read_deadline(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<u64> {
        let mut done = 0usize;
        while done < buf.len() {
            if self.at >= self.pending.len() {
                match self.fill_one(timeout_ms) {
                    Ok(true) => {}
                    Ok(false) => break,
                    Err(e) => {
                        if done > 0 {
                            return Ok(done as u64);
                        }
                        return Err(e);
                    }
                }
            }
            let take = (self.pending.len() - self.at).min(buf.len() - done);
            if take > 0 {
                buf[done..done + take].copy_from_slice(&self.pending[self.at..self.at + take]);
                self.at += take;
                done += take;
            }
        }
        Ok(done as u64)
    }

    fn close_chan(&mut self) {
        self.raw.close_chan();
    }

    fn take_extensions(&mut self) -> Option<chan_tlv::WireExtensions> {
        self.pending_exts.pop_front()
    }

    fn poll_idle(&mut self) -> Result<bool> {
        if self.at < self.pending.len() {
            return Ok(true);
        }
        self.raw.poll_idle()
    }
}

/// Result of a volatile OBIN `Tcompound(Walk -> Open -> Read -> Clunk)` probe.
#[derive(Clone, Debug)]
pub struct CompoundProbeRead {
    /// Qid returned by the compound open.
    pub qid: Qid,
    /// Record bytes returned by the compound read.
    pub data: Vec<u8>,
    /// Volatility extension preserved on the compound reply.
    pub volatility: Option<chan_tlv::QidVolatility>,
    /// Plain compound request frame bytes (including framing).
    pub request_bytes: usize,
    /// Plain compound reply frame bytes (including framing).
    pub reply_bytes: usize,
}

/// Result of a checkpoint `Tcompound(Walk -> Create)` client helper.
#[derive(Clone, Copy, Debug)]
pub struct CompoundCreate {
    /// The client fid now naming the created and opened file.
    pub fid: u32,
    /// The created file's qid.
    pub qid: Qid,
    /// The clamped create iounit.
    pub iounit: u32,
    /// The server-assigned handle carried on the Rcompound outer envelope
    /// (present for extended/sealed mounts; the plain local dialect uses fids).
    pub handle: [u8; 8],
}

/// Decode a Tcompound `op_stream` into complete standard messages.
pub(crate) fn decode_compound_ops(op_stream: &[u8]) -> Option<Vec<Msg>> {
    let mut ops = Vec::new();
    let mut rest = op_stream;
    while !rest.is_empty() {
        if rest.len() < 7 {
            return None;
        }
        let size = u32::from_le_bytes(rest[0..4].try_into().ok()?) as usize;
        if size < 7 || size > rest.len() {
            return None;
        }
        let typ = rest[4];
        let body = &rest[7..size];
        ops.push(msg::decode_body(typ, body).ok()?);
        rest = &rest[size..];
    }
    Some(ops)
}

/// The fid a compound script's handle-producing result names: the last
/// Twalk/Tattach/Topen/Tcreate target, or None when it was clunked/removed.
pub(crate) fn compound_target_fid(ops: &[Msg]) -> Option<u32> {
    let mut fid = None;
    for op in ops {
        match op {
            Msg::Twalk { newfid, .. } => fid = Some(*newfid),
            Msg::Tattach { fid: f, .. }
            | Msg::Topen { fid: f, .. }
            | Msg::Tcreate { fid: f, .. } => fid = Some(*f),
            Msg::Tclunk { fid: f } | Msg::Tremove { fid: f } => {
                if fid == Some(*f) {
                    fid = None;
                }
            }
            _ => {}
        }
    }
    fid
}

/// The last qid named by a compound result stream's handle-producing reply.
pub(crate) fn compound_result_qid(result_stream: &[u8]) -> Option<Qid> {
    let mut qid = None;
    let mut rest = result_stream;
    while !rest.is_empty() {
        if rest.len() < 7 {
            return None;
        }
        let size = u32::from_le_bytes(rest[0..4].try_into().ok()?) as usize;
        if size < 7 || size > rest.len() {
            return None;
        }
        let typ = rest[4];
        let Ok(message) = msg::decode_body(typ, &rest[7..size]) else { return None };
        match message {
            Msg::Rwalk { wqid } => qid = wqid.last().copied().or(qid),
            Msg::Rattach { qid: q } | Msg::Ropen { qid: q, .. } | Msg::Rcreate { qid: q, .. } => {
                qid = Some(q)
            }
            _ => {}
        }
        rest = &rest[size..];
    }
    qid
}

/// One client-side stream's send state: the last granted window and the
/// last committed byte offset.
#[derive(Clone, Copy, Debug, Default)]
struct StreamSend {
    credit: u32,
    committed: u64,
    opened_at: u64,
    flags: u16,
}

impl StreamSend {
    fn matches_cursor(self, cursor: u64) -> bool {
        // Older exporters echo OPEN's offset throughout a read-only stream.
        cursor == self.committed || (self.flags & msg::STREAM_OPEN_WRITE == 0 && cursor == self.opened_at)
    }
}

/// The sealed adapter's last advertised stream credit, keyed by stream id
/// (the credit rides `EXT_STREAM_PRIO` on the sealed wire, which the plain
/// 9P body cannot carry).
pub trait StreamCredit: Send + Sync {
    /// The last credit window the receiver advertised for `stream_id`.
    fn credit(&self, stream_id: u32) -> Option<u32>;
    /// Whether the server marked `fid`'s open reply as stream-capable.
    fn stream_marked(&self, _fid: u32) -> bool {
        false
    }
    /// The initial stream credit the open reply advertised.
    fn stream_mark_credit(&self, _fid: u32) -> Option<u32> {
        None
    }
}

/// The sealed adapter's handle/token view: the 8-byte server handle a fid
/// names and the 32-byte reclaim token the server issued for it.
pub trait SealedHandles: Send + Sync {
    /// The server handle for `fid`.
    fn handle(&self, fid: u32) -> Option<[u8; 8]>;
    /// The reclaim token for `fid`.
    fn token(&self, fid: u32) -> Option<[u8; 32]>;
    /// Adopt the new-epoch handle after a reclaim.
    fn set_handle(&self, fid: u32, handle: [u8; 8]);
    /// Record the reclaim token the server issued for the fid.
    fn set_token(&self, fid: u32, token: [u8; 32]);
    /// Replace every live fid's reclaim token after a fresh handshake minted
    /// a new capability token for the adopted transport.
    fn refresh_tokens(&self, token: [u8; 32]);
    /// Every fid with a live server handle (the reclaim replay set).
    fn active_fids(&self) -> Vec<u32>;
    /// Forget a fid's handle/token once its `Tclunk` or `Tremove` was answered.
    fn forget(&self, fid: u32);
}

/// The completion slot of one page-aligned read the sealed adapter stages
/// into a pager instead of handing back plaintext.
pub struct SealedReadDone {
    pages: u32,
    allow_tail: bool,
    result: Lock<Option<Result<StagedBulk>>>,
}

impl SealedReadDone {
    /// An incomplete read.
    pub fn new() -> SealedReadDone {
        Self::batch(1, true)
    }

    pub(crate) fn batch(pages: u32, allow_tail: bool) -> Self {
        Self { pages, allow_tail, result: Lock::new("mnt-sealed-read", None) }
    }

    pub(crate) fn requested_bytes(&self) -> usize {
        self.pages as usize * crate::chan::PAGE_LEN
    }

    pub(crate) fn accepts(&self, len: usize) -> bool {
        let full = self.requested_bytes();
        len == full || (self.allow_tail && len < full && full - len < crate::chan::PAGE_LEN)
    }

    /// Publish the staged packet (or the refusal).
    pub fn complete(&self, result: Result<StagedBulk>) {
        let node = LockNode::new();
        *self.result.lock(&node) = Some(result);
    }

    /// Take the result once.
    pub fn take(&self) -> Option<Result<StagedBulk>> {
        let node = LockNode::new();
        self.result.lock(&node).take()
    }
}

impl Default for SealedReadDone {
    fn default() -> Self {
        Self::new()
    }
}

/// The sealed adapter's transport view: after a fresh Noise session finishes
/// over new halves, replace the session and its raw link in place, keeping
/// every handle, token, credit record and stream cursor.
pub trait SealedTransport: Send + Sync {
    /// Swap the finished session and raw halves under the adapter's locks.
    fn swap_transport(
        &self,
        session: Session,
        raw_r: Arc<Lock<Box<dyn MntIo>>>,
        raw_w: Arc<Lock<Box<dyn MntIo>>>,
    ) -> Result<()>;
    /// Fence and close the previous raw transport before a replacement is
    /// installed.  The caller already holds the mount's reader/writer tokens.
    fn fence(&self) -> Result<()> {
        Ok(())
    }
    /// Install the fresh capability token a replacement session must present
    /// on subsequent certified `Tattach` requests.
    fn set_attach_token(&self, _token: [u8; 32]) {}
    /// A sealed read half over `raw_r`.
    fn sealed_reader(&self, raw_r: Arc<Lock<Box<dyn MntIo>>>) -> Box<dyn MntIo>;
    /// A sealed write half over `raw_w`.
    fn sealed_writer(&self, raw_w: Arc<Lock<Box<dyn MntIo>>>) -> Box<dyn MntIo>;
    /// Register a page-aligned `Rread` that must be staged (not decrypted)
    /// when its tag arrives.
    fn begin_sealed_read(
        &self,
        tag: u16,
        first_vpage: usize,
        pager: Arc<dyn BulkPagePager>,
    ) -> Result<Arc<SealedReadDone>>;
    /// A legacy adapter registers one page. Batch-aware adapters bind the
    /// destination range to the tag before sending the request.
    fn begin_sealed_batch(
        &self,
        tag: u16,
        first_vpage: usize,
        pager: Arc<dyn BulkPagePager>,
        _pages: u32,
        _allow_tail: bool,
    ) -> Result<Arc<SealedReadDone>> {
        self.begin_sealed_read(tag, first_vpage, pager)
    }
    /// Cancel an uncompleted `begin_sealed_read` registration on RPC failure.
    fn cancel_sealed_read(&self, _tag: u16) {}
    /// The mount id and current receive generation/keys for a new pager.
    fn bulkpage_mount(&self) -> Option<(u16, u32, [LaneKeys; MeshLane::COUNT])>;
    /// Drive P1 ACK/NACK/retransmit timers from an idle poll; returns packets
    /// emitted/written.
    fn pump_reliability(&self, _now: u64) -> usize {
        0
    }

    /// Enable BulkPage multipath with a fixed four-route table of peer
    /// endpoints.  Plain/TCP adapters keep the default `false`.
    fn enable_multipath_routes(
        &self,
        _local_node: [u8; 16],
        _peer_node: [u8; 16],
        _endpoints: &[Endpoint],
    ) -> bool {
        false
    }

    /// Drop any installed multipath route state after a failed validation or
    /// empty reinstall; adapters without routes keep the default no-op.
    fn disable_multipath_routes(&self) {}

    /// Whether the sealed session explicitly selected datagram transport
    /// semantics.  `None` means the adapter does not expose the distinction.
    fn datagram_mesh(&self) -> Option<bool> {
        None
    }

    /// Whether BulkPage multipath route tracking is configured.
    fn multipath_enabled(&self) -> bool {
        false
    }

    /// Snapshots of the adapter's routes (empty when multipath is off).
    fn route_infos(&self) -> Vec<RouteInfo> {
        Vec::new()
    }

    /// The adapter's local route/health/failover epoch.
    fn route_epoch(&self) -> u16 {
        0
    }
}

/// A 9P client session (the donor's `Mnt`): one connection's
/// negotiated state plus the fid/tag allocators and the tag-mux
/// registry.  Shared by every chan in the mounted tree (and by the
/// pipe chan that fversion created it over) as `Arc<Mnt>` — see the
/// module header's concurrency note for the reader-token model.
pub struct Mnt {
    /// The READ half + the single-wire-reader token in one BusyCell
    /// (the donor's m->rip): enter() = become the reader.  The guard
    /// spans blocking reads by design (the parked reader serves
    /// everyone); contenders park-retry, never spin.
    io_r: BusyCell<MntIoBox>,
    /// The WRITE half: enter() = the write slot (concurrent rpcs send
    /// interleaved whole messages; the cell serializes senders).
    io_w: BusyCell<MntIoBox>,
    /// The fid/tag allocators.
    alloc: Lock<MntAlloc>,
    /// The outstanding-rpc registry (the donor's mnt->queue).
    queue: Lock<VecDeque<Arc<MntSlot>>>,
    abandoned: Lock<VecDeque<MntAbandonedEntry>>,
    /// The partial frame a read was in when a note or deadline ended it
    /// (see PartialFrame).  Only the reader token's holder touches it.
    read_partial: Lock<PartialFrame>,
    mount_points: Lock<Vec<Vec<u8>>>,
    debug_pipe: Lock<Option<Arc<Lock<devpipe::Pipe>>>>,
    /// Server-pushed callbacks (tags 0x8000..=0xFFFE), in arrival order.
    callbacks: Lock<VecDeque<AuthenticatedFrame>>,
    /// Authenticated extensions of ordinary replies, keyed by reply tag.
    reply_extensions: Lock<BTreeMap<u16, chan_tlv::WireExtensions>>,
    /// Bounded pending callback correlation table (P0.6).
    pending_callbacks: Lock<PendingCallbacks>,
    /// Serializes callback draining so concurrent RPC and idle service cannot
    /// reorder acknowledgements.  Entered non-blocking so a pump whose
    /// acknowledgement send waits on the writer token never holds a spinlock
    /// across a park.
    callback_pump: BusyCell<()>,
    /// The negotiated msize (the reply's answer, ≤ the offer) — set once
    /// at negotiation, frozen after (plain shared reads, no guard).
    msize: u32,
    /// The negotiated version string (answered on re-version, the donor's
    /// c->mux replay in mntversion) — set-once, frozen.
    version: Vec<u8>,
    /// The sealed session's live re-key pump (None for plain mounts).
    rekey: Option<Arc<dyn RekeyPump>>,
    /// The session's device-instance id (the donor devmnt.c
    /// `c->devno = mntalloc.id++`): every chan this session mints carries
    /// it, making the mount-consult identity (dev, devno, qid.path —
    /// eqchanddq) unique per mounted tree even when two servers hand out
    /// colliding qids.
    id: u32,
    /// Per-stream sender state, keyed by (fid, stream id).
    streams: Lock<BTreeMap<(u32, u32), StreamSend>>,
    /// Whether this session negotiated an extended dialect.
    extended: bool,
    /// Lazy read/write stream ids for stream-marked fids.
    auto_read_streams: Lock<BTreeMap<u32, u32>>,
    auto_write_streams: Lock<BTreeMap<u32, u32>>,
    next_stream_id: AtomicU32,
    /// The sealed adapter's credit records (None for a plain mount).
    stream_credit: Option<Arc<dyn StreamCredit>>,
    /// Egress lane queues and O(1) scheduler under one lock.
    tx: Lock<TxQueues>,
    /// The sealed adapter's volatility view (None for a plain mount).
    volatility: Option<Arc<Volatility>>,
    /// The sealed adapter's handle/token view (None for a plain mount).
    sealed_handles: Option<Arc<dyn SealedHandles>>,
    /// The local extended dialect's shared reply metadata (compound handles).
    local_ext_shared: Option<Arc<LocalExtShared>>,
    /// The sealed adapter's transport view (None for a plain mount).
    sealed_transport: Option<Arc<dyn SealedTransport>>,
    /// The feature mask negotiated by the version exchange (zero for legacy).
    features: FeatureMask,
    /// Per-open OBIN format latch keyed by client fid.
    open_formats: Lock<BTreeMap<u32, OpenFormat>>,
    /// Bounded client RAS ring (shared with `/dev/ras/events` when installed).
    ras_ring: Arc<Lock<RasEventRing>>,
    /// Dedup state for `(subscription_epoch, source_node_id, event_seq)`.
    ras_dedup: Lock<RasDedup>,
    /// Subscription epoch used in deduplication (Rversion epoch).
    ras_epoch: AtomicU16,
    /// Authenticated server/peer node identity for source validation.
    ras_peer: Lock<Option<[u8; 16]>>,
    /// The read deadline in milliseconds (`0` = block forever).
    read_timeout: AtomicU64,
    /// Mount policy bits (including [`MNT_BURST_BUFFER`]).
    mount_flags: AtomicU32,
    /// The attached persistent burst journal (None = synchronous path).
    burst: Lock<Option<Arc<BurstBuffer>>>,
    /// Strong drain-target handle kept alive while this mount has a journal.
    burst_target: Lock<Option<Arc<dyn BurstDrainTarget>>>,
    /// The mapped user authenticated/claimed by a protected session.
    session_user: Lock<Option<Vec<u8>>>,
    /// Latest server-issued detached-session resume selector.
    resume_selector: Lock<Option<[u8; 32]>>,
    /// Authenticated multipath route inputs installed on this mount.
    multipath_routes: Lock<Option<MultipathRouteConfig>>,
}

#[derive(Clone, Debug)]
pub(crate) struct MultipathRouteConfig {
    pub local_node: [u8; 16],
    pub endpoints: Vec<Endpoint>,
}

struct TxEntry {
    msg: Vec<u8>,
    obinary: bool,
    opts: MntWriteOpts,
    outcome: Lock<Option<Result<()>>>,
}

impl TxEntry {
    fn new(msg: Vec<u8>, obinary: bool, opts: MntWriteOpts) -> TxEntry {
        TxEntry {
            msg,
            obinary,
            opts,
            outcome: Lock::new("mnttx-entry", None),
        }
    }

    fn set_outcome(&self, res: Result<()>) {
        let node = LockNode::new();
        *self.outcome.lock(&node) = Some(res);
    }

    fn take_outcome(&self) -> Option<Result<()>> {
        let node = LockNode::new();
        self.outcome.lock(&node).take()
    }
}

struct TxQueues {
    pending: [VecDeque<Arc<TxEntry>>; MeshLane::COUNT],
    lanes: LaneScheduler,
}

impl TxQueues {
    fn new() -> TxQueues {
        TxQueues {
            pending: [VecDeque::new(), VecDeque::new(), VecDeque::new()],
            lanes: LaneScheduler::new(),
        }
    }
}

/// The mount-session id sequence — 9k's mntalloc.id.
static NEXT_MNT_ID: Lock<u32> = Lock::new("mntid", 1);

impl core::fmt::Debug for Mnt {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("Mnt(9p session)")
    }
}

impl Drop for Mnt {
    /// The donor's session teardown (mntdec → mntdestroy's cclose of
    /// the connection chan): when the LAST chan of the mounted tree
    /// goes — the service tree exits, the pgrp dies, the mount-table
    /// entry's chan value drops the session Arc — the session's io
    /// halves dispatch their close.  Without this the ssl conv's refc
    /// never reaches zero, its TCP wire never hangs up, and the peer's
    /// exportfs session never ends (the -G session-exit stage's
    /// measured stall: the whole service tree had exited and the
    /// connection still lived).  The BusyCells cannot be held at drop
    /// time: any in-flight rpc holds the session Arc through its
    /// caller's chan, so refcount 0 proves no reader or writer exists.
    fn drop(&mut self) {
        if let Some(mut g) = self.io_r.enter() {
            g.0.close_chan();
        }
        if let Some(mut g) = self.io_w.enter() {
            g.0.close_chan();
        }
    }
}

struct MntDrainTarget(Weak<Mnt>);

impl BurstDrainTarget for MntDrainTarget {
    fn burst_has_work(&self) -> bool {
        self.0.upgrade().is_some_and(|mnt| mnt.burst_has_work())
    }

    fn burst_drain_step(&self) -> Result<BurstStepOutcome> {
        match self.0.upgrade() {
            Some(mnt) => mnt.burst_drain_step(),
            None => Err("devmnt: burst drain target is gone"),
        }
    }
}

const DEBUG_HISTORY_CAP: usize = 8;
static WEDGE_DEBUG: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
static DEQUEUE_AFTER_REMOVE: std::sync::Mutex<Option<Box<dyn Fn() + Send + Sync>>> =
    std::sync::Mutex::new(None);

pub fn set_wedge_debug(enabled: bool) {
    WEDGE_DEBUG.store(enabled, Ordering::Relaxed);
}

fn wedge_debug() -> bool {
    WEDGE_DEBUG.load(Ordering::Relaxed)
}

/// The arch-side contention-wait hook (the devpipe set_hooks idiom —
/// port can't see PROC_TABLE): on RPC ownership contention the caller
/// parks for about one tick and retries.
/// Registered at boot before the first exec; absent on no-userspace
/// profiles, where the loud error stays the (unreachable) fallback.
static CONTENTION_WAIT: Lock<Option<fn()>> = Lock::new("devmnt-ctw", None);

/// Register the arch-side contention-wait hook.  Once only.
pub fn set_contention_hook(f: fn()) {
    let node = LockNode::new();
    let mut guard = CONTENTION_WAIT.lock(&node);
    assert!(guard.is_none(), "devmnt: contention hook registered twice");
    *guard = Some(f);
}

/// Park the current caller briefly so a concurrent RPC contender retries
/// instead of failing (the hook fn is Copy; the leaf lock is never held
/// across the park).  `loud` is the errstr for the no-hook venue (bare
/// profiles never contend — the hook is dev_exec-only wiring).
pub(crate) fn contention_park(loud: &'static str) -> Result<()> {
    let f = {
        let node = LockNode::new();
        let guard = CONTENTION_WAIT.lock(&node);
        *guard
    };
    match f {
        Some(f) => {
            let pid = crate::kproc::current_pid().unwrap_or(0);
            crate::mcslock::set_park_note(pid, loud);
            f();
            crate::mcslock::set_park_note(pid, "");
            Ok(())
        }
        None => Err(loud),
    }
}

fn contention_wait() -> Result<()> {
    contention_park("devmnt: concurrent rpc this era")
}

/// Test seam: replace the contention hook.  The production setter is
/// once-only by assert (a second registration is a boot bug); the mux
/// host pin needs a yield-based park inside the test binary, where no
/// arch-side hook exists.  Test-only by convention — nothing in the
/// kernel calls this.
#[doc(hidden)]
pub fn set_contention_hook_for_test(f: fn()) {
    let node = LockNode::new();
    let mut guard = CONTENTION_WAIT.lock(&node);
    *guard = Some(f);
}

/// Which 9P dialect the client requests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    /// Plain `9P2000`: the session is an ordinary [`Mnt`].
    Plain,
    /// `9P2000.aead`: an agreed session is handed to the sealed engine.
    Aead,
    /// `9P2000.aead-local`: the unsealed extended envelope over a local pipe;
    /// a server answering plain `9P2000` falls back cleanly.
    LocalExt,
}

/// Result of dialect negotiation.
pub enum Negotiated {
    /// A plain `9P2000` session, unchanged from [`Mnt::negotiate`].
    Plain(Mnt),
    /// An agreed `9P2000.aead` session handed to the sealed engine with the
    /// two io halves, the negotiated msize and the exact handshake bytes.
    Aead(crate::chan::transport::Handoff),
    /// A local extended session (or its plain fallback).
    Extended(Mnt),
}

impl Mnt {
    fn alloc_fid(&self) -> Result<u32> {
        let node = LockNode::new();
        let mut a = self.alloc.lock(&node);
        let fid = a.next_fid;
        if fid == NOFID {
            return Err("devmnt: fid space exhausted");
        }
        a.next_fid += 1;
        Ok(fid)
    }

    fn alloc_tag(&self) -> u16 {
        let alloc_node = LockNode::new();
        let mut a = self.alloc.lock(&alloc_node);
        let q_node = LockNode::new();
        let q = self.queue.lock(&q_node);
        let start = a.next_tag;
        let mut tag = start;
        loop {
            let next = if tag == CLIENT_TAG_MAX { 1 } else { tag + 1 };
            if !q.iter().any(|s| s.tag == tag) {
                a.next_tag = next;
                return tag;
            }
            tag = next;
            if tag == start {
                // Every client tag is somehow outstanding; advance and return.
                a.next_tag = if tag == CLIENT_TAG_MAX { 1 } else { tag + 1 };
                return tag;
            }
        }
    }

    /// Serialize complete frames through the write token so concurrent
    /// senders cannot interleave bytes on a streaming transport.
    fn send(&self, msg: &[u8]) -> Result<()> {
        self.send_lane_ext(lane_of(msg[4]), msg, false)
    }

    /// Queue one whole T-message on `lane` and let the O(1) scheduler pick
    /// the drain order. Control can precede a queued BulkPage frame;
    /// an in-progress frame is never preempted.
    fn send_lane(&self, lane: MeshLane, msg: &[u8]) -> Result<()> {
        self.send_lane_ext(lane, msg, false)
    }

    fn send_lane_ext(&self, lane: MeshLane, msg: &[u8], obinary: bool) -> Result<()> {
        self.send_lane_opts(lane, msg, obinary, MntWriteOpts::default())
    }

    fn send_lane_opts(
        &self,
        lane: MeshLane,
        msg: &[u8],
        obinary: bool,
        opts: MntWriteOpts,
    ) -> Result<()> {
        let entry = Arc::new(TxEntry::new(msg.to_vec(), obinary, opts));
        {
            let node = LockNode::new();
            let mut tx = self.tx.lock(&node);
            tx.pending[lane as usize].push_back(Arc::clone(&entry));
            tx.lanes.mark(lane);
        }
        loop {
            if let Some(res) = entry.take_outcome() {
                return res;
            }
            let Some(mut guard) = self.io_w.enter() else {
                if let Err(e) = contention_wait() {
                    let node = LockNode::new();
                    let mut tx = self.tx.lock(&node);
                    tx.pending[lane as usize].retain(|queued| !Arc::ptr_eq(queued, &entry));
                    drop(tx);
                    if let Some(res) = entry.take_outcome() {
                        return res;
                    }
                    return Err(e);
                }
                continue;
            };
            self.flush_lanes(&mut guard);
            drop(guard);
            if let Some(res) = entry.take_outcome() {
                return res;
            }
        }
    }

    /// Drain every marked lane in scheduler order (the write token is held).
    /// Stop on the first write failure. Each caller receives its own
    /// result, so an error cannot invalidate a frame already sent.
    fn flush_lanes(&self, io: &mut MntIoBox) {
        loop {
            let entry = {
                let node = LockNode::new();
                let mut tx = self.tx.lock(&node);
                let Some(lane) = tx.lanes.next() else { return };
                let entry = tx.pending[lane as usize].pop_front();
                if !tx.pending[lane as usize].is_empty() {
                    tx.lanes.mark(lane);
                }
                entry
            };
            let Some(entry) = entry else { continue };
            let res = match io.0.write_msg_opts(&entry.msg, entry.obinary, entry.opts) {
                Ok(w) if w as usize == entry.msg.len() => Ok(()),
                Ok(_) => Err("devmnt: short write on the 9P connection"),
                Err(e) => Err(e),
            };
            let failed = res.is_err();
            entry.set_outcome(res);
            if failed {
                return;
            }
        }
    }

    /// Frame exactly ONE whole message off the wire (the donor
    /// mntrpcread): the 4-byte size prefix, mntchk against the
    /// negotiated msize BEFORE the body is read, then exactly `size`
    /// bytes.  Called ONLY by the reader-token holder — the token
    /// spans this whole call, parks included (a release between the
    /// header and the body would let a second reader mis-frame the
    /// stream: the first rework attempt's boot race, eliminated
    /// structurally).
    ///
    /// `partial` carries the bytes already read of the frame across a
    /// read that ended with a note or a deadline: the peer has sent the
    /// head of a reply it will finish, so the next reader resumes the
    /// frame instead of parsing from its middle.
    fn frame_one(
        io: &mut MntIoBox,
        msize: u32,
        timeout_ms: u64,
        partial: &mut PartialFrame,
    ) -> Result<AuthenticatedFrame> {
        while partial.hdr_got < 4 {
            let n = io.0.read_deadline(&mut partial.hdr[partial.hdr_got..4], timeout_ms)? as usize;
            if n == 0 {
                let eof = partial.hdr_got != 0;
                partial.reset();
                return if eof {
                    Err("devmnt: eof mid-header")
                } else {
                    Err("devmnt: eof waiting for a reply")
                };
            }
            partial.hdr_got += n;
        }
        let size = u32::from_le_bytes(partial.hdr) as usize;
        // mntchk: the claimed size is untrusted until it passes
        // BOTH bounds — never read (or trust) a body the claim doesn't
        // cover, never read more than the negotiated msize.
        if size < 7 {
            partial.reset();
            println!("devmnt: runt reply message ({size} bytes)");
            return Err("devmnt: runt reply message");
        }
        if size > msize as usize {
            partial.reset();
            println!("devmnt: reply claims {size} bytes over msize {msize}");
            return Err("devmnt: reply exceeds negotiated msize");
        }
        if partial.body.len() != size - 4 {
            partial.body = alloc::vec![0u8; size - 4];
            partial.body_got = 0;
        }
        while partial.body_got < partial.body.len() {
            let n = io.0.read_deadline(&mut partial.body[partial.body_got..], timeout_ms)? as usize;
            if n == 0 {
                partial.reset();
                return Err("devmnt: eof mid-message");
            }
            partial.body_got += n;
        }
        let mut msg = Vec::with_capacity(size);
        msg.extend_from_slice(&partial.hdr);
        msg.extend_from_slice(&partial.body);
        partial.reset();
        let extensions = io.0.take_extensions().unwrap_or_default();
        Ok(AuthenticatedFrame { frame: msg, extensions })
    }

    /// Queue callbacks separately and deliver ordinary replies to the slot
    /// owning the tag. Return false for an unowned tag. An interrupted
    /// `Tclunk` can leave a late reply on the wire; dropping it lets the
    /// reader keep serving live waiters.
    #[allow(dead_code)]
    fn route(&self, msg: Vec<u8>, tag: u16) -> bool {
        self.route_frame(
            AuthenticatedFrame { frame: msg, extensions: chan_tlv::WireExtensions::default() },
            tag,
        )
    }

    /// Route one framed reply together with its authenticated extensions.
    fn route_frame(&self, frame: AuthenticatedFrame, tag: u16) -> bool {
        if (0x8000..=0xFFFE).contains(&tag) {
            let node = LockNode::new();
            self.callbacks.lock(&node).push_back(frame);
            return true;
        }
        let node = LockNode::new();
        let mut q = self.queue.lock(&node);
        for (i, s) in q.iter().enumerate() {
            if s.tag == tag {
                let s = q.remove(i).unwrap();
                drop(q);
                if !frame.extensions.is_empty() {
                    let node = LockNode::new();
                    self.reply_extensions.lock(&node).insert(tag, frame.extensions.clone());
                }
                s.route(frame);
                return true;
            }
        }
        false
    }

    /// Remove `slot` from the registry (error exits — a LATE reply to
    /// an abandoned rpc must hit the unexpected-tag arm, never a
    /// phantom owner).  Tolerant of an already-routed (removed) slot.
    fn dequeue(&self, slot: &Arc<MntSlot>, exit: MntSlotExit, error: &'static str) {
        let node = LockNode::new();
        let mut queue = self.queue.lock(&node);
        let Some(index) = queue.iter().position(|candidate| Arc::ptr_eq(candidate, slot)) else {
            return;
        };
        queue.remove(index).expect("the slot index is present");
        #[cfg(test)]
        if let Some(hook) = DEQUEUE_AFTER_REMOVE.lock().unwrap().as_ref() {
            hook();
        }
        if !wedge_debug() {
            return;
        }
        let entry = slot.abandoned_entry(crate::clock::now_ms(), exit, error);
        // Nested MCS acquisitions need distinct nodes.
        let abandoned_node = LockNode::new();
        let mut abandoned = self.abandoned.lock(&abandoned_node);
        if abandoned.len() == DEBUG_HISTORY_CAP {
            abandoned.pop_front();
        }
        abandoned.push_back(entry);
    }

    fn unexpected_reply(&self, frame_type: u8, tag: u16) {
        println!("devmnt: unexpected reply tag {tag} (dropped)");
        if !wedge_debug() {
            return;
        }
        let mount_points = {
            let node = LockNode::new();
            self.mount_points.lock(&node).clone()
        };
        let abandoned = {
            let node = LockNode::new();
            self.abandoned.lock(&node).clone()
        };
        let mount_names: Vec<&str> = mount_points
            .iter()
            .map(|point| core::str::from_utf8(point).unwrap_or("?"))
            .collect();
        println!(
            "devmnt: wedge reply mnt={} mounts={:?} read_timeout_ms={} frame_type={} tag={} abandoned={}",
            self.id,
            mount_names,
            self.read_timeout(),
            frame_type,
            tag,
            abandoned.len()
        );
        for entry in abandoned.iter().rev() {
            println!(
                "devmnt: wedge abandoned tag={} request_type={} owner_pid={} age_ms={} effective_timeout_ms={} send_complete={} exit={} error={}",
                entry.tag,
                entry.request_type,
                entry.owner_pid,
                entry.age_ms,
                entry.effective_timeout_ms,
                entry.send_complete,
                entry.exit.as_str(),
                entry.error
            );
        }
    }

    /// The per-RPC read deadline: the session's default and the call's own
    /// budget, whichever is tighter (`0` = unset).
    fn effective_deadline(session_ms: u64, call_ms: u64) -> u64 {
        match (session_ms, call_ms) {
            (0, c) => c,
            (s, 0) => s,
            (s, c) => s.min(c),
        }
    }

    /// The reader loop (the donor mountio's read half): frame one
    /// whole message at a time and demux, until MY reply is routed
    /// (by a prior reader or this one).  Holds the reader token for
    /// the whole loop — including across the parks inside frame_one;
    /// that IS the design (the parked reader serves everyone else's
    /// replies — the cpunote/console-stdin shape).
    fn read_loop_with_deadline(
        &self,
        io: &mut MntIoBox,
        mine: &Arc<MntSlot>,
        timeout_ms: u64,
    ) -> Result<Vec<u8>> {
        let deadline = Self::effective_deadline(self.read_timeout(), timeout_ms);
        loop {
            if let Some(r) = mine.take() {
                return Ok(r);
            }
            let frame = self.frame_one_resumable(io, deadline)?;
            let frame_type = frame.frame[4];
            let rtag = u16::from_le_bytes(frame.frame[5..7].try_into().unwrap());
            if !self.route_frame(frame, rtag) {
                // A late reply must not fail an unrelated RPC.
                self.unexpected_reply(frame_type, rtag);
            }
        }
    }

    /// Frame one whole reply, keeping the partial progress in the session
    /// across a read that ended with a note or a deadline.  The reader
    /// token serializes callers, so the take/put sections never contend
    /// and the blocking read itself holds no lock.
    fn frame_one_resumable(
        &self,
        io: &mut MntIoBox,
        timeout_ms: u64,
    ) -> Result<AuthenticatedFrame> {
        let mut partial = {
            let node = LockNode::new();
            let mut guard = self.read_partial.lock(&node);
            core::mem::take(&mut *guard)
        };
        match Self::frame_one(io, self.msize, timeout_ms, &mut partial) {
            Ok(frame) => Ok(frame),
            Err(e) => {
                let node = LockNode::new();
                *self.read_partial.lock(&node) = partial;
                Err(e)
            }
        }
    }

    /// The reply validation (the old transact's tail, run by the
    /// OWNER on its routed reply — every R-message is untrusted input
    /// whoever framed it): Rerror is the caller's error, in the server's
    /// words where a `&'static str` can carry them (Harvey's mountrpc:
    /// `error(r->reply.ename)`, nothing on the console); the tag/type
    /// checks stay as defense in depth (routing already matched the tag).
    fn check_reply(reply: &[u8], expect_type: u8, expect_tag: u16) -> Result<()> {
        let rtype = reply[4];
        let rtag = u16::from_le_bytes(reply[5..7].try_into().unwrap());
        if rtype == RERROR {
            let mut cur = RepCur::new(&reply[7..]);
            return Err(cur.string().map_or(ESERVER, |ename| server_words(&ename)));
        }
        if rtag != expect_tag {
            println!("devmnt: reply tag {rtag} is not the outstanding tag {expect_tag}");
            return Err("devmnt: reply tag mismatch");
        }
        if rtype != expect_type {
            println!("devmnt: reply type {rtype} is not the expected {expect_type}");
            return Err("devmnt: unexpected reply type");
        }
        Ok(())
    }

    /// Reply validation returning `Words` — used by `walk` so a 9P server's
    /// own `Rerror` ename reaches `namec` whole.
    fn check_reply_words(
        reply: &[u8],
        expect_type: u8,
        expect_tag: u16,
    ) -> core::result::Result<(), Words> {
        let rtype = reply[4];
        let rtag = u16::from_le_bytes(reply[5..7].try_into().unwrap());
        if rtype == RERROR {
            let mut cur = RepCur::new(&reply[7..]);
            let words =
                cur.string().map_or(Words::from(ESERVER), |ename| Words::from_bytes(&ename));
            return Err(words);
        }
        if rtag != expect_tag {
            println!("devmnt: reply tag {rtag} is not the outstanding tag {expect_tag}");
            return Err(Words::from("devmnt: reply tag mismatch"));
        }
        if rtype != expect_type {
            println!("devmnt: reply type {rtype} is not the expected {expect_type}");
            return Err(Words::from("devmnt: unexpected reply type"));
        }
        Ok(())
    }

    /// Drive the sealed session's pending re-key before a new RPC queues.
    /// The caller holds neither the reader nor the writer token here; the
    /// pump takes both so no ordinary frame is read concurrently.
    /// Drive a due re-key now.  The sealed exec path registers its pagers
    /// first, so this cutover drains every still-sealed exec page.
    pub fn pump_rekey(&self) -> Result<()> {
        self.maybe_rekey()
    }

    fn maybe_rekey(&self) -> Result<()> {        let Some(pump) = &self.rekey else { return Ok(()) };
        if !pump.due() {
            return Ok(());
        }
        loop {
            let Some(_w) = self.io_w.enter() else {
                contention_wait()?;
                continue;
            };
            let Some(_r) = self.io_r.enter() else {
                drop(_w);
                contention_wait()?;
                continue;
            };
            return pump.pump(self.msize, &mut |plain| {
                let frame_type = plain[4];
                let tag = u16::from_le_bytes([plain[5], plain[6]]);
                let extensions = pump.take_extensions().unwrap_or_default();
                if !self.route_frame(AuthenticatedFrame { frame: plain, extensions }, tag) {
                    self.unexpected_reply(frame_type, tag);
                }
            });
        }
    }

    /// Drain the server-pushed callback queue.  A `Tlease_revoke` flushes
    /// the leased pages in its block ranges and is answered with an
    /// `Rlease_ack` carrying the callback tag; other callbacks stay queued
    /// for their owner.
    pub fn service_callbacks(&self) -> Result<usize> {
        let _pump = loop {
            if let Some(guard) = self.callback_pump.enter() {
                break guard;
            }
            contention_wait()?;
        };
        let mut served = 0usize;
        let mut deferred = VecDeque::new();
        while let Some(callback) = self.take_callback_frame() {
            if callback.frame.len() < 7 {
                deferred.push_back(callback);
                continue;
            }
            if callback.frame[4] == TFAULT_EVENT {
                self.handle_ras_callback(callback)?;
                served += 1;
                continue;
            }
            if callback.frame[4] != TLEASE_REVOKE {
                deferred.push_back(callback);
                continue;
            }
            let frame = callback.frame;
            let tag = u16::from_le_bytes([frame[5], frame[6]]);
            let Ok(Msg::TleaseRevoke {
                qid_path,
                lease_gen,
                target_mode: _,
                num_blocks: _,
                block_ranges,
            }) = msg::decode_body(TLEASE_REVOKE, &frame[7..])
            else {
                continue;
            };
            {
                let node = LockNode::new();
                let mut pending = self.pending_callbacks.lock(&node);
                if pending
                    .insert(tag, CallbackKind::LeaseRevoke, Some(qid_path), Some(lease_gen))
                    .is_err()
                {
                    continue;
                }
            }
            let mut ranges = Vec::new();
            let mut at = 0usize;
            while at + 8 <= block_ranges.len() {
                let start = u32::from_le_bytes(block_ranges[at..at + 4].try_into().unwrap());
                let end = u32::from_le_bytes(block_ranges[at + 4..at + 8].try_into().unwrap());
                ranges.push((start, end));
                at += 8;
            }
            let fenced = self.features & FEAT_BURST_FENCED_WRITES != 0;
            let mut barrier_ok = true;
            if fenced {
                if let Some(volatility) = &self.volatility {
                    if let Some(fid) = volatility.fid_for_qid(qid_path) {
                        if let Some(buffer) = self.burst_buffer() {
                            let identity = LeaseIdentity {
                                client_id: self.client_id(),
                                lease_generation: lease_gen,
                            };
                            let _ = buffer.note_revoke_barrier(qid_path, identity);
                        }
                        if self.sync_barrier(fid, Some(lease_gen), &ranges).is_err() {
                            barrier_ok = false;
                        }
                    } else {
                        for (start, end) in &ranges {
                            let _ = volatility.revoke(qid_path, *start, *end);
                        }
                        if let Some(buffer) = self.burst_buffer() {
                            let pending = buffer.pending_for_qid(qid_path);
                            let quarantined = buffer
                                .quarantined()
                                .iter()
                                .any(|entry| entry.qid_path == qid_path);
                            if !pending.is_empty() || quarantined {
                                let _ = buffer.quarantine_qid(qid_path, "revoke timeout");
                                volatility.invalidate_lease(qid_path, "revoke timeout");
                                buffer.clear_priority_barrier(qid_path, lease_gen);
                                barrier_ok = false;
                            }
                        }
                    }
                }
            } else if let Some(volatility) = &self.volatility {
                for (start, end) in &ranges {
                    let _ = volatility.revoke(qid_path, *start, *end);
                }
            }
            if !barrier_ok {
                let node = LockNode::new();
                let _ = self.pending_callbacks.lock(&node).remove(tag);
                continue;
            }
            let ack_valid = {
                let node = LockNode::new();
                let mut pending = self.pending_callbacks.lock(&node);
                pending.take_lease_ack(tag, qid_path, lease_gen).is_ok()
            };
            if !ack_valid {
                continue;
            }
            let mut body = Vec::new();
            msg::encode_body(
                &Msg::RleaseAck { qid_path, lease_gen, client_status: 0 },
                &mut body,
            )
            .map_err(|_| "devmnt: malformed RleaseAck")?;
            self.send_lane(MeshLane::Control, &tmsg(RLEASE_ACK, tag, &body))?;
            if let Some(volatility) = &self.volatility {
                volatility.update_lease_generation(qid_path, lease_gen);
            }
            served += 1;
        }
        if !deferred.is_empty() {
            let node = LockNode::new();
            let mut queue = self.callbacks.lock(&node);
            for frame in deferred {
                queue.push_back(frame);
            }
        }
        Ok(served)
    }

    /// Validate and ingest one server-pushed `Tfault_event`, then acknowledge
    /// it on Control with `Rfault_ack` carrying the same callback tag.
    fn handle_ras_callback(&self, callback: AuthenticatedFrame) -> Result<()> {
        let frame = callback.frame;
        if self.features & FEAT_RAS_CALLBACKS == 0 {
            // Feature-gated: legacy sessions ignore the callback entirely.
            return Ok(());
        }
        let tag = u16::from_le_bytes([frame[5], frame[6]]);
        if !crate::chan::is_server_callback_tag(tag) {
            return Ok(());
        }
        let has_extensions = !callback.extensions.is_empty();
        let ack = match RasEvent::decode(&frame[7..]) {
            Ok(event) if !has_extensions => {
                let peer = {
                    let node = LockNode::new();
                    *self.ras_peer.lock(&node)
                };
                if validate_source_node(&event, peer).is_err() {
                    RasAck { event_seq: event.event_seq, status: RasAckStatus::Invalid }
                } else {
                    let epoch = self.ras_epoch.load(Ordering::Relaxed);
                    let ingest = {
                        let node = LockNode::new();
                        let mut dedup = self.ras_dedup.lock(&node);
                        dedup.classify(epoch, event.source_node_id, event.event_seq)
                    };
                    match ingest {
                        RasIngest::Duplicate => {
                            RasAck { event_seq: event.event_seq, status: RasAckStatus::Accepted }
                        }
                        RasIngest::Stale => {
                            RasAck { event_seq: event.event_seq, status: RasAckStatus::Stale }
                        }
                        RasIngest::New => {
                            let node = LockNode::new();
                            self.ras_ring.lock(&node).push(event);
                            RasAck { event_seq: event.event_seq, status: RasAckStatus::Accepted }
                        }
                    }
                }
            }
            Ok(event) => RasAck { event_seq: event.event_seq, status: RasAckStatus::Invalid },
            Err(_) => {
                let seq = if frame.len() >= 7 + 32 {
                    u64::from_le_bytes(frame[7 + 24..7 + 32].try_into().expect("8"))
                } else {
                    0
                };
                RasAck { event_seq: seq, status: RasAckStatus::Invalid }
            }
        };
        let mut body = Vec::new();
        msg::encode_body(&Msg::RfaultAck { ack }, &mut body)
            .map_err(|_| "devmnt: malformed RfaultAck")?;
        self.send_lane(MeshLane::Control, &tmsg(RFAULT_ACK, tag, &body))?;
        Ok(())
    }

    /// Pump any frame the transport reports ready without an application
    /// RPC.  The reader token is entered non-blocking and released before the
    /// callback service writes its acknowledgements; no lock spans I/O.
    pub fn poll_idle_callbacks(&self) -> usize {
        let mut routed = 0usize;
        let mut timer_packets = 0usize;
        if let Some(transport) = &self.sealed_transport {
            timer_packets = transport.pump_reliability(crate::clock::now_ms());
        }
        if let Some(mut reader) = self.io_r.enter() {
            loop {
                if !matches!(reader.0.poll_idle(), Ok(true)) {
                    break;
                }
                let frame = match self.frame_one_resumable(&mut reader, 1) {
                    Ok(frame) => frame,
                    Err(_) => break,
                };
                if frame.frame.len() < 7 {
                    break;
                }
                let tag = u16::from_le_bytes([frame.frame[5], frame.frame[6]]);
                if self.route_frame(frame, tag) {
                    routed += 1;
                } else {
                    println!("devmnt: unexpected idle reply tag {tag} (dropped)");
                }
            }
        }
        if routed == 0 && self.callback_len() == 0 {
            return timer_packets;
        }
        self.service_callbacks().unwrap_or(0) + timer_packets
    }

    /// Queue the slot, send the T-message, and wait for the routed reply
    /// frame without validating `rtype` yet (shared by `rpc` and `walk`).
    fn transact_raw(&self, msg: &[u8], expect_tag: u16) -> Result<Vec<u8>> {
        self.transact_raw_with_deadline(msg, expect_tag, 0)
    }

    /// `transact_raw` under a per-RPC deadline: the tighter of the session's
    /// default and the call's budget.  A timeout dequeues the slot, so any
    /// late reply is dropped by `route` instead of waking a phantom waiter.
    fn transact_raw_with_deadline(
        &self,
        msg: &[u8],
        expect_tag: u16,
        deadline_ms: u64,
    ) -> Result<Vec<u8>> {
        self.transact_raw_inner(msg, expect_tag, deadline_ms, true)
    }

    /// `transact_raw` without the re-key pump or callback service: the sealed
    /// exec ingress stages a run of pages under one generation and lets the
    /// next ordinary RPC drive any due cutover.
    fn transact_raw_quiet(&self, msg: &[u8], expect_tag: u16) -> Result<Vec<u8>> {
        self.transact_raw_inner(msg, expect_tag, 0, false)
    }

    fn transact_raw_inner(
        &self,
        msg: &[u8],
        expect_tag: u16,
        deadline_ms: u64,
        allow_rekey: bool,
    ) -> Result<Vec<u8>> {
        self.transact_raw_inner_ext(msg, expect_tag, deadline_ms, allow_rekey, false)
    }

    fn transact_raw_inner_ext(
        &self,
        msg: &[u8],
        expect_tag: u16,
        deadline_ms: u64,
        allow_rekey: bool,
        request_obinary: bool,
    ) -> Result<Vec<u8>> {
        self.transact_raw_inner_opts(
            msg,
            expect_tag,
            deadline_ms,
            allow_rekey,
            allow_rekey,
            request_obinary,
            false,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn transact_raw_inner_opts(
        &self,
        msg: &[u8],
        expect_tag: u16,
        deadline_ms: u64,
        allow_rekey: bool,
        allow_callbacks: bool,
        request_obinary: bool,
        request_soft_mount: bool,
        resume_selector: Option<[u8; 32]>,
    ) -> Result<Vec<u8>> {
        if allow_rekey {
            self.maybe_rekey()?;
        }
        if allow_callbacks {
            self.service_callbacks()?;
        }
        let deadline_ns = if deadline_ms == 0 {
            None
        } else {
            Some(
                crate::clock::ms_to_ns_checked(deadline_ms)
                    .ok_or("devmnt: request deadline overflow")?,
            )
        };
        let effective_timeout_ms = Self::effective_deadline(self.read_timeout(), deadline_ms);
        let owner_pid = crate::kproc::current_pid().unwrap_or(0);
        let slot = Arc::new(MntSlot::new(
            expect_tag,
            msg[4],
            owner_pid,
            crate::clock::now_ms(),
            effective_timeout_ms,
        ));
        {
            let node = LockNode::new();
            self.queue.lock(&node).push_back(slot.clone());
        }
        let opts = MntWriteOpts { deadline_ns, soft_mount: request_soft_mount, resume_selector };
        let send = if request_obinary
            || request_soft_mount
            || deadline_ns.is_some()
            || resume_selector.is_some()
        {
            self.send_lane_opts(lane_of(msg[4]), msg, request_obinary, opts)
        } else {
            self.send(msg)
        };
        if let Err(e) = send {
            let exit = if e == "interrupted" { MntSlotExit::Interrupted } else { MntSlotExit::SendFailed };
            self.dequeue(&slot, exit, e);
            return Err(e);
        }
        slot.send_complete.store(true, Ordering::Release);
        loop {
            if let Some(r) = slot.take() {
                return Ok(r);
            }
            match self.io_r.enter() {
                Some(mut reader) => {
                    let out = self.read_loop_with_deadline(&mut reader, &slot, deadline_ms);
                    drop(reader); // mntgate: the token frees at a message boundary
                    match out {
                        Ok(r) => return Ok(r),
                        Err(e) => {
                            let exit = match e {
                                "interrupted" => MntSlotExit::Interrupted,
                                "devmnt: read deadline expired" | "connection timed out" => {
                                    MntSlotExit::ReadTimeout
                                }
                                _ => MntSlotExit::ReadFailed,
                            };
                            self.dequeue(&slot, exit, e);
                            return Err(e);
                        }
                    }
                }
                None => {
                    if let Err(e) = contention_wait() {
                        self.dequeue(&slot, MntSlotExit::ReaderContentionFailed, e);
                        return Err(e);
                    }
                }
            }
        }
    }

    /// Stage one page-aligned `BulkPage` `Rread` into `pager` without
    /// decrypting it.  The tag's reply is claimed by the sealed adapter,
    /// which completes the pending read after `stage_bulk` verifies the
    /// ticket/counter layout.
    pub fn read_sealed_page(
        &self,
        fid: u32,
        file_off: u64,
        first_vpage: usize,
        pager: Arc<dyn BulkPagePager>,
    ) -> Result<StagedBulk> {
        self.read_sealed_batch(fid, file_off, first_vpage, 1, pager)
    }

    fn read_sealed_batch(
        &self,
        fid: u32,
        file_off: u64,
        first_vpage: usize,
        remaining: u32,
        pager: Arc<dyn BulkPagePager>,
    ) -> Result<StagedBulk> {
        let Some(transport) = &self.sealed_transport else {
            return Err("devmnt: sealed pages on a plain mount");
        };
        self.require_multipath_route_if_negotiated()?;
        if self.volatility.as_ref().is_some_and(|v| !v.page_aligned(fid)) {
            return Err("devmnt: volatile reads cannot be staged");
        }
        let page = crate::chan::PAGE_LEN as u32;
        if !file_off.is_multiple_of(page as u64) {
            return Err("devmnt: a sealed page read starts on a 4 KiB boundary");
        }
        let pages = remaining.min(self.sealed_capacity(fid, RREAD).min(self.bulk_budget()) / page);
        if pages == 0 {
            return Err("devmnt: msize too small for a sealed page");
        }
        first_vpage.checked_add(pages as usize).ok_or("devmnt: sealed vpage overflow")?;
        file_off.checked_add((pages * page) as u64).ok_or("devmnt: sealed offset overflow")?;
        let tag = self.alloc_tag();
        let done = transport.begin_sealed_batch(tag, first_vpage, pager, pages, pages == remaining)?;
        if done.pages == 0 || done.pages > pages {
            transport.cancel_sealed_read(tag);
            return Err("devmnt: invalid sealed batch size");
        }
        let mut body = Vec::new();
        pw32(&mut body, fid);
        pw64(&mut body, file_off);
        pw32(&mut body, done.pages * page);
        let msg = tmsg(TREAD, tag, &body);
        if let Err(e) = self.transact_raw_quiet(&msg, tag) {
            transport.cancel_sealed_read(tag);
            return Err(e);
        }
        match done.take() {
            Some(Ok(staged)) if staged.pages == done.pages as usize
                && done.accepts(staged.data_len() as usize)
                && (done.pages == remaining || staged.data_len() == done.pages * page) => Ok(staged),
            Some(Ok(_)) => Err("devmnt: invalid sealed page range"),
            Some(Err(e)) => Err(e),
            None => Err("devmnt: the sealed read did not complete"),
        }
    }

    /// The whole RPC (the donor mountrpc + mountio): queue the slot,
    /// send the T-message, then gate onto the wire ONE reader at a
    /// time — take the reader token (frame + demux for everyone,
    /// donor mntgate on exit: the token frees at a message boundary)
    /// or poll this rpc's slot while another reader works.  The park
    /// hook bounds the poll; with no hook registered (bare profiles)
    /// contention stays the loud error, exactly as before.
    fn rpc(&self, msg: &[u8], expect_type: u8, expect_tag: u16) -> Result<Vec<u8>> {
        let reply = self.transact_raw(msg, expect_tag)?;
        Self::check_reply(&reply, expect_type, expect_tag)?;
        Ok(reply)
    }

    fn rpc_ext(
        &self,
        msg: &[u8],
        expect_type: u8,
        expect_tag: u16,
        request_obinary: bool,
    ) -> Result<Vec<u8>> {
        let reply =
            self.transact_raw_inner_ext(msg, expect_tag, 0, true, request_obinary)?;
        Self::check_reply(&reply, expect_type, expect_tag)?;
        Ok(reply)
    }

    fn rpc_opts(
        &self,
        msg: &[u8],
        expect_type: u8,
        expect_tag: u16,
        allow_rekey: bool,
        allow_callbacks: bool,
        request_obinary: bool,
    ) -> Result<Vec<u8>> {
        let reply = self.transact_raw_inner_opts(
            msg,
            expect_tag,
            0,
            allow_rekey,
            allow_callbacks,
            request_obinary,
            false,
            None,
        )?;
        Self::check_reply(&reply, expect_type, expect_tag)?;
        Ok(reply)
    }

    /// The Tversion exchange (donor mntversion): offer `offer` (0 →
    /// DEFAULT_MSIZE), send Tversion(NOTAG, msize, "9P2000"), validate the
    /// Rversion (the server never increases the msize — devmnt.c's "server
    /// tries to increase msize"; nonsense bounds 256..=1MiB; the version
    /// string answers "9P2000"), and park the negotiated session.  The
    /// two io halves arrive separately (the read half IS the reader
    /// token's cell — a pipe/ssl dup each, so a parked reader and an
    /// active writer never share one Chan).
    pub fn negotiate(io_r: Box<dyn MntIo>, io_w: Box<dyn MntIo>, offer: u32) -> Result<Mnt> {
        match Self::negotiate_dialect(io_r, io_w, offer, Dialect::Plain)? {
            Negotiated::Plain(mnt) => Ok(mnt),
            Negotiated::Aead(_) | Negotiated::Extended(_) => {
                Err("devmnt: a plain negotiation returned an extended session")
            }
        }
    }

    /// Negotiate the local extended dialect with a classic plain fallback.
    pub fn negotiate_local(
        io_r: Box<dyn MntIo>,
        io_w: Box<dyn MntIo>,
        offer: u32,
    ) -> Result<Mnt> {
        let io_w: Box<dyn MntIo> = Box::new(ResumableWriteIo::new(io_w));
        match Self::negotiate_dialect(io_r, io_w, offer, Dialect::LocalExt)? {
            Negotiated::Extended(mnt) | Negotiated::Plain(mnt) => Ok(mnt),
            Negotiated::Aead(_) => Err("devmnt: local negotiation returned a sealed session"),
        }
    }

    fn local_ext_session(
        io_r: Box<dyn MntIo>,
        io_w: Box<dyn MntIo>,
        msize: u32,
        features: FeatureMask,
    ) -> Mnt {
        let volatility = Arc::new(Volatility::new());
        let shared = Arc::new(LocalExtShared::new(Arc::clone(&volatility), features));
        let io_r = MntIoBox(Box::new(LocalExtReadIo::new(io_r, Arc::clone(&shared), msize)));
        let io_w = MntIoBox(Box::new(LocalExtWriteIo::new(io_w, Arc::clone(&shared))));
        let mut mnt = Self::plain_session(io_r, io_w, msize, VERSION_AEAD_LOCAL.to_vec());
        mnt.extended = true;
        mnt.volatility = Some(volatility);
        mnt.stream_credit = Some(shared.clone());
        mnt.local_ext_shared = Some(shared);
        mnt.features = features;
        mnt
    }

    /// Build the negotiated plain session: the two io halves, the allocators,
    /// the negotiated msize and version, and a fresh session id.
    fn plain_session(io_r: MntIoBox, io_w: MntIoBox, msize: u32, version: Vec<u8>) -> Mnt {
        Mnt {
            io_r: BusyCell::new(io_r),
            io_w: BusyCell::new(io_w),
            alloc: Lock::new("mntalloc", MntAlloc { next_fid: 1, next_tag: 1 }),
            queue: Lock::new("mntqueue", VecDeque::new()),
            abandoned: Lock::new("mnt-abandoned", VecDeque::new()),
            read_partial: Lock::new("mnt-read-partial", PartialFrame::default()),
            mount_points: Lock::new("mnt-points", Vec::new()),
            debug_pipe: Lock::new("mnt-debug-pipe", None),
            callbacks: Lock::new("mntcallback", VecDeque::new()),
            reply_extensions: Lock::new("mnt-reply-exts", BTreeMap::new()),
            pending_callbacks: Lock::new("mnt-pending-callbacks", PendingCallbacks::new(64)),
            callback_pump: BusyCell::new(()),
            msize,
            version,
            rekey: None,
            id: {
                let node = LockNode::new();
                let mut g = NEXT_MNT_ID.lock(&node);
                let id = *g;
                *g += 1;
                id
            },
            streams: Lock::new("mnt-streams", BTreeMap::new()),
            extended: false,
            auto_read_streams: Lock::new("mnt-auto-read", BTreeMap::new()),
            auto_write_streams: Lock::new("mnt-auto-write", BTreeMap::new()),
            next_stream_id: AtomicU32::new(1),
            stream_credit: None,
            tx: Lock::new("mnt-tx", TxQueues::new()),
            volatility: None,
            sealed_handles: None,
            local_ext_shared: None,
            sealed_transport: None,
            features: 0,
            open_formats: Lock::new("mnt-open-formats", BTreeMap::new()),
            ras_ring: Arc::new(Lock::new(
                "mnt-ras-ring",
                RasEventRing::new(RAS_RING_DEFAULT_CAPACITY),
            )),
            ras_dedup: Lock::new("mnt-ras-dedup", RasDedup::new()),
            ras_epoch: AtomicU16::new(0),
            ras_peer: Lock::new("mnt-ras-peer", None),
            read_timeout: AtomicU64::new(0),
            mount_flags: AtomicU32::new(0),
            burst: Lock::new("mnt-burst", None),
            burst_target: Lock::new("mnt-burst-target", None),
            session_user: Lock::new("mnt-session-user", None),
            resume_selector: Lock::new("mnt-resume-selector", None),
            multipath_routes: Lock::new("mnt-multipath-routes", None),
        }
    }

    /// The negotiated msize (a frozen set-once field — no guard).
    pub fn msize(&self) -> u32 {
        self.msize
    }

    /// Record the authenticated/claimed mapped user of a protected session.
    pub fn set_session_user(&self, user: &[u8]) -> Result<()> {
        if user.is_empty()
            || matches!(user, b"none" | b"root" | b"." | b"..")
            || user.contains(&b'/')
            || user.contains(&0)
        {
            return Err("devmnt: invalid mapped session user");
        }
        let node = LockNode::new();
        *self.session_user.lock(&node) = Some(user.to_vec());
        Ok(())
    }

    /// The mapped user authenticated/claimed by this session, if protected.
    pub fn session_user(&self) -> Option<Vec<u8>> {
        let node = LockNode::new();
        self.session_user.lock(&node).clone()
    }

    /// The latest server-issued detached-session resume selector.
    pub fn resume_selector(&self) -> Option<[u8; 32]> {
        let node = LockNode::new();
        *self.resume_selector.lock(&node)
    }

    /// Record a server-issued detached-session resume selector.
    pub fn set_resume_selector(&self, selector: [u8; 32]) {
        let node = LockNode::new();
        *self.resume_selector.lock(&node) = Some(selector);
    }

    /// Fail cleanly before any adoption side effect when a reader or writer is
    /// active on the mount.
    pub(crate) fn ensure_rebind_idle(&self) -> Result<()> {
        let Some(_reader) = self.io_r.enter() else {
            return Err("devmnt: rebind while a read is active");
        };
        let Some(_writer) = self.io_w.enter() else {
            return Err("devmnt: rebind while a write is active");
        };
        Ok(())
    }

    /// Run the fresh handshake/adoption while the old mount is quiescent,
    /// then fence the old transport, install the adopted session atomically,
    /// and return the prepared follow-up state.
    pub(crate) fn rebind_sealed_with<T, F>(&self, prepare: F) -> Result<T>
    where
        F: FnOnce() -> Result<(
            Arc<dyn SealedTransport>,
            crate::chan::transport::Session,
            Arc<Lock<Box<dyn MntIo>>>,
            Arc<Lock<Box<dyn MntIo>>>,
            T,
        )>,
    {
        let Some(mut reader) = self.io_r.enter() else {
            return Err("devmnt: rebind while a read is active");
        };
        let Some(mut writer) = self.io_w.enter() else {
            return Err("devmnt: rebind while a write is active");
        };
        {
            let node = LockNode::new();
            self.read_partial.lock(&node).reset();
        }
        let (transport, session, raw_r, raw_w, extra) = prepare()?;
        if session.msize() != self.msize {
            return Err("devmnt: rebind changed negotiated msize");
        }
        let fresh_features = session.features();
        let fresh_multipath = fresh_features & FEAT_MULTIPATH != 0
            && fresh_features & (FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK)
                == FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK
            && crate::features::prerequisites_satisfied(fresh_features);
        if (self.multipath_negotiated() || self.multipath_enabled()) && !fresh_multipath {
            return Err("devmnt: rebind dropped multipath features");
        }
        transport.fence()?;
        transport.swap_transport(session, Arc::clone(&raw_r), Arc::clone(&raw_w))?;
        let sealed_r = transport.sealed_reader(raw_r);
        let sealed_w = transport.sealed_writer(raw_w);
        *reader = MntIoBox(sealed_r);
        *writer = MntIoBox(sealed_w);
        Ok(extra)
    }

    /// The feature mask negotiated by the version exchange.
    pub fn feature_mask(&self) -> FeatureMask {
        self.features
    }

    /// Alias for [`Self::feature_mask`].
    pub fn negotiated_features(&self) -> FeatureMask {
        self.features
    }

    pub(crate) fn set_negotiated_features(&mut self, features: FeatureMask) {
        self.features = features;
    }

    /// Bind the authenticated pooled-client id used in `EXT_LEASE_FENCE`.
    pub fn set_client_id(&self, client_id: u32) {
        if let Some(volatility) = &self.volatility {
            volatility.set_client_id(client_id);
        }
    }

    /// The bound client id, or zero when unset.
    pub fn client_id(&self) -> u32 {
        self.volatility.as_ref().map_or(0, |v| v.client_id())
    }

    /// Alias for [`Self::set_client_id`].
    pub fn set_lease_client_id(&self, client_id: u32) {
        self.set_client_id(client_id);
    }

    /// The client's tracked lease metadata for `fid`.
    pub fn fid_lease_info(&self, fid: u32) -> Option<FidLeaseInfo> {
        self.volatility.as_ref()?.fid_lease(fid)
    }

    /// Complete dirty byte ranges for `fid`.
    pub fn dirty_ranges(&self, fid: u32) -> Vec<DirtyRange> {
        self.volatility.as_ref().map_or_else(Vec::new, |v| v.dirty_ranges(fid))
    }

    /// The sticky writeback error for `fid`, if any.
    pub fn sticky_writeback_error(&self, fid: u32) -> Option<&'static str> {
        self.volatility.as_ref().and_then(|v| v.sticky_writeback_error(fid))
    }

    /// Perform the drain + whole-FID `Tsync` barrier for `fid`.
    pub fn sync(&self, fid: u32) -> Result<()> {
        self.sync_barrier(fid, None, &[])
    }

    /// Alias for [`Self::sync`].
    pub fn sync_fid(&self, fid: u32) -> Result<()> {
        self.sync(fid)
    }

    /// Enable the burst-buffer mount policy bit.
    pub fn set_mount_flags(&self, flags: u32) {
        self.mount_flags.store(flags, Ordering::Relaxed);
    }

    /// The current mount policy bits.
    pub fn mount_flags(&self) -> u32 {
        self.mount_flags.load(Ordering::Relaxed)
    }

    /// Attach an already opened/formatted persistent burst journal and start
    /// using the local-commit `Rwrite` path.  Requires
    /// `FEAT_BURST_FENCED_WRITES` and the client volatility view.
    pub fn attach_burst_buffer(self: &Arc<Self>, buffer: Arc<BurstBuffer>) -> Result<()> {
        if self.features & FEAT_BURST_FENCED_WRITES == 0 {
            return Err("devmnt: burst buffer requires FEAT_BURST_FENCED_WRITES");
        }
        if self.volatility.is_none() {
            return Err("devmnt: burst buffer requires the lease view");
        }
        self.mount_flags.fetch_or(MNT_BURST_BUFFER, Ordering::Relaxed);
        {
            let node = LockNode::new();
            *self.burst.lock(&node) = Some(buffer);
        }
        let target: Arc<dyn BurstDrainTarget> = Arc::new(MntDrainTarget(Arc::downgrade(self)));
        {
            let node = LockNode::new();
            *self.burst_target.lock(&node) = Some(target);
        }
        let target = {
            let node = LockNode::new();
            self.burst_target.lock(&node).clone()
        };
        if let Some(target) = target {
            crate::burst::register_drain_target(&target);
        }
        Ok(())
    }

    /// Convenience: open the journal, formatting it when blank, then attach.
    pub fn enable_burst_buffer(
        self: &Arc<Self>,
        device: Arc<dyn crate::burst::BurstBlockDev>,
        config: BurstConfig,
    ) -> Result<()> {
        let buffer = match BurstBuffer::open(Arc::clone(&device), config) {
            Ok((buffer, _)) => buffer,
            Err(BurstError::NotFormatted) => {
                BurstBuffer::format(device, config).map_err(BurstError::words)?
            }
            Err(err) => return Err(err.words()),
        };
        self.attach_burst_buffer(buffer)
    }

    /// The attached burst journal, if any.
    pub fn burst_buffer(&self) -> Option<Arc<BurstBuffer>> {
        let node = LockNode::new();
        self.burst.lock(&node).clone()
    }

    /// Whether the burst-buffer path is active for writes.
    pub fn burst_enabled(&self) -> bool {
        self.mount_flags.load(Ordering::Relaxed) & MNT_BURST_BUFFER != 0
            && self.burst_buffer().is_some()
    }

    /// Build a privileged recovery interface over this mount's journal.
    pub fn burst_recovery_interface(
        &self,
        authority: Arc<dyn RecoveryAuthority>,
        caller: RecoveryCaller,
    ) -> Result<RecoveryInterface> {
        let buffer = self.burst_buffer().ok_or("devmnt: burst buffer not attached")?;
        Ok(RecoveryInterface::new(buffer, authority, caller))
    }

    fn burst_has_work(&self) -> bool {
        self.burst_enabled()
            && self.burst_buffer().is_some_and(|buffer| {
                let stats = buffer.stats();
                stats.pending_records > 0 || stats.priority_barriers > 0
            })
    }

    fn burst_has_pending_for_fid(&self, fid: u32) -> bool {
        let (Some(buffer), Some(volatility)) = (self.burst_buffer(), &self.volatility) else {
            return false;
        };
        let Some(qid) = volatility.qid_of(fid) else { return false };
        !buffer.pending_for_qid(qid).is_empty()
            || buffer.quarantined().iter().any(|entry| entry.qid_path == qid)
    }

    fn publish_writeback_failure(&self, affected_id: u32) {
        let source = {
            let node = LockNode::new();
            self.ras_peer.lock(&node).unwrap_or([0u8; 16])
        };
        let _ = crate::ras::publish_writeback_error(affected_id, source);
    }

    fn burst_lease_error(
        &self,
        fid: u32,
        _qid: u64,
        identity: LeaseIdentity,
        expected_generation: u64,
    ) -> Option<&'static str> {
        // Local lease invalidation still blocks application writes in
        // Mnt::write.  Drain/recovery records are checked against the
        // recorded generation below and by the server's explicit fence; an
        // admin-authorized replay must be able to try the authoritative
        // generation without changing its recorded fence.
        let Some(volatility) = self.volatility.as_ref() else {
            return Some("lease fence required");
        };
        let client_id = self.client_id();
        if client_id == 0 || identity.client_id != client_id {
            return Some("permission denied");
        }
        let Some(info) = volatility.fid_lease(fid) else {
            return Some("lease fence required");
        };
        if info.class != VolatilityClass::Leased || info.granted_mode != LEASE_MODE_WRITE {
            return Some("lease fence required");
        }
        if info.owner != Some(client_id) {
            return Some("permission denied");
        }
        if identity.lease_generation != expected_generation
            || info.lease_generation != expected_generation
        {
            let newest = info.lease_generation.max(expected_generation);
            return Some(if identity.lease_generation < newest {
                "stale generation"
            } else {
                "lease lost"
            });
        }
        None
    }

    fn is_burst_fence_error(err: &'static str) -> bool {
        err == "stale"
            || err == "stale generation"
            || err == "invalid lease generation"
            || err == "permission denied"
            || err == "client fenced"
    }

    fn burst_record_remote_failure(
        &self,
        buffer: &Arc<BurstBuffer>,
        fid: u32,
        batch: &DrainBatch,
        err: &'static str,
    ) -> Result<Option<BurstStepOutcome>> {
        let Some(volatility) = self.volatility.as_ref() else {
            return Err("devmnt: burst requires the lease view");
        };
        if Self::is_burst_fence_error(err) {
            let reason = if err == "stale" || err == "stale generation" || err == "invalid lease generation" {
                "stale generation"
            } else {
                "permission denied"
            };
            let count = buffer
                .quarantine_generation(batch.qid_path, batch.identity.lease_generation, reason)
                .map_err(BurstError::words)?;
            volatility.invalidate_lease(batch.qid_path, reason);
            volatility.set_sticky_writeback_error(fid, reason);
            self.publish_writeback_failure(batch.qid_path as u32);
            let mut outcome = BurstStepOutcome::default();
            outcome.records_quarantined = count;
            return Ok(Some(outcome));
        }
        volatility.set_sticky_writeback_error(fid, err);
        self.publish_writeback_failure(batch.qid_path as u32);
        Err(err)
    }

    fn burst_send_batch_records(
        &self,
        buffer: &Arc<BurstBuffer>,
        fid: u32,
        batch: &DrainBatch,
        outcome: &mut BurstStepOutcome,
    ) -> Result<bool> {
        let Some(volatility) = self.volatility.as_ref() else {
            return Err("devmnt: burst requires the lease view");
        };
        for record in &batch.records {
            if let Some(reason) = self.burst_lease_error(
                fid,
                batch.qid_path,
                record.identity,
                batch.identity.lease_generation,
            ) {
                let count = buffer
                    .quarantine_generation(
                        batch.qid_path,
                        record.identity.lease_generation,
                        reason,
                    )
                    .map_err(BurstError::words)?;
                outcome.records_quarantined += count;
                if reason == "stale generation" || reason == "permission denied" {
                    volatility.invalidate_lease(batch.qid_path, reason);
                }
                volatility.set_sticky_writeback_error(fid, reason);
                self.publish_writeback_failure(batch.qid_path as u32);
                return Ok(false);
            }
            match self.burst_remote_write(fid, record, record.identity) {
                Ok(()) => outcome.records_sent += 1,
                Err(err) => {
                    if let Some(failed) =
                        self.burst_record_remote_failure(buffer, fid, batch, err)?
                    {
                        outcome.records_quarantined += failed.records_quarantined;
                        outcome.syncs += failed.syncs;
                        return Ok(false);
                    }
                    return Err(err);
                }
            }
        }
        Ok(true)
    }

    fn burst_remote_write(
        &self,
        fid: u32,
        record: &JournalRecord,
        identity: LeaseIdentity,
    ) -> Result<()> {
        if record.data.len() > self.rpc_data_cap() {
            return Err("devmnt: burst drain exceeds msize");
        }
        let tag = self.alloc_tag();
        let mut body = Vec::new();
        pw32(&mut body, fid);
        pw64(&mut body, record.offset);
        pw32(&mut body, record.data.len() as u32);
        body.extend_from_slice(&record.data);
        let msg = tmsg(TWRITE, tag, &body);
        if let Some(volatility) = &self.volatility {
            volatility.set_pending_fence(
                tag,
                chan_tlv::LeaseFence {
                    client_id: identity.client_id,
                    lease_generation: identity.lease_generation,
                },
            );
        }
        let result = self.rpc_opts(&msg, RWRITE, tag, false, false, false);
        if let Some(volatility) = &self.volatility {
            volatility.clear_pending_fence(tag);
        }
        let reply = result?;
        let mut cur = RepCur::new(&reply[7..]);
        let count = cur.u32()?;
        cur.done()?;
        if count as usize != record.data.len() {
            return Err("devmnt: burst drain short write");
        }
        Ok(())
    }

    fn burst_drain_batch(
        &self,
        buffer: &Arc<BurstBuffer>,
        batch: &DrainBatch,
    ) -> Result<BurstStepOutcome> {
        let Some(volatility) = self.volatility.as_ref() else {
            return Err("devmnt: burst requires the lease view");
        };
        let Some(fid) = volatility
            .fid_for_qid_generation(
                batch.qid_path,
                batch.identity.client_id,
                batch.identity.lease_generation,
            )
            .or_else(|| volatility.fid_for_qid(batch.qid_path))
        else {
            let count = buffer
                .quarantine_generation(
                    batch.qid_path,
                    batch.identity.lease_generation,
                    "offline lease loss",
                )
                .map_err(BurstError::words)?;
            self.publish_writeback_failure(batch.qid_path as u32);
            let mut outcome = BurstStepOutcome::default();
            outcome.records_quarantined = count;
            return Ok(outcome);
        };
        if let Some(reason) = self.burst_lease_error(
            fid,
            batch.qid_path,
            batch.identity,
            batch.identity.lease_generation,
        ) {
            let count = buffer
                .quarantine_generation(batch.qid_path, batch.identity.lease_generation, reason)
                .map_err(BurstError::words)?;
            if reason == "stale generation" || reason == "permission denied" {
                volatility.invalidate_lease(batch.qid_path, reason);
            }
            volatility.set_sticky_writeback_error(fid, reason);
            self.publish_writeback_failure(batch.qid_path as u32);
            let mut outcome = BurstStepOutcome::default();
            outcome.records_quarantined = count;
            return Ok(outcome);
        }
        let mut outcome = BurstStepOutcome::default();
        if !self.burst_send_batch_records(buffer, fid, batch, &mut outcome)? {
            return Ok(outcome);
        }
        let last_seq = batch.records.last().map_or(0, |record| record.seq);
        match self.send_tsync(fid, batch.identity.lease_generation) {
            Ok(()) => {
                let reclaimed = buffer
                    .mark_durable_for_qid(batch.qid_path, last_seq)
                    .map_err(BurstError::words)?;
                outcome.records_durable += reclaimed;
                outcome.syncs += 1;
                Ok(outcome)
            }
            Err(err) => {
                volatility.set_sticky_writeback_error(fid, err);
                self.publish_writeback_failure(batch.qid_path as u32);
                Err(err)
            }
        }
    }

    fn burst_run_priority_barrier(
        &self,
        buffer: &Arc<BurstBuffer>,
        barrier: PriorityBarrier,
    ) -> Result<BurstStepOutcome> {
        let Some(volatility) = self.volatility.as_ref() else {
            return Err("devmnt: burst requires the lease view");
        };
        let mut outcome = BurstStepOutcome::default();
        outcome.barriers = 1;
        let Some(fid) = volatility
            .fid_for_qid_generation(
                barrier.qid_path,
                barrier.identity.client_id,
                barrier.identity.lease_generation,
            )
            .or_else(|| volatility.fid_for_qid(barrier.qid_path))
        else {
            let count = buffer
                .quarantine_generation(
                    barrier.qid_path,
                    barrier.identity.lease_generation,
                    "offline lease loss",
                )
                .map_err(BurstError::words)?;
            outcome.records_quarantined += count;
            self.publish_writeback_failure(barrier.qid_path as u32);
            return Ok(outcome);
        };
        let records = buffer.pending_for_qid(barrier.qid_path);
        let mut last_seq = 0u64;
        for record in &records {
            if record.identity.lease_generation != barrier.identity.lease_generation {
                continue;
            }
            if let Some(reason) = self.burst_lease_error(
                fid,
                barrier.qid_path,
                record.identity,
                barrier.identity.lease_generation,
            ) {
                let count = buffer
                    .quarantine_generation(
                        barrier.qid_path,
                        record.identity.lease_generation,
                        reason,
                    )
                    .map_err(BurstError::words)?;
                outcome.records_quarantined += count;
                volatility.set_sticky_writeback_error(fid, reason);
                self.publish_writeback_failure(barrier.qid_path as u32);
                return Ok(outcome);
            }
            match self.burst_remote_write(fid, record, record.identity) {
                Ok(()) => {
                    outcome.records_sent += 1;
                    last_seq = last_seq.max(record.seq);
                }
                Err(err) => {
                    let batch = DrainBatch {
                        identity: barrier.identity,
                        qid_path: barrier.qid_path,
                        records: records.clone(),
                    };
                    if let Some(failed) =
                        self.burst_record_remote_failure(buffer, fid, &batch, err)?
                    {
                        outcome.records_quarantined += failed.records_quarantined;
                        outcome.syncs += failed.syncs;
                        return Ok(outcome);
                    }
                    return Err(err);
                }
            }
        }
        match self.send_tsync(fid, barrier.identity.lease_generation) {
            Ok(()) => {
                if last_seq > 0 {
                    let reclaimed = buffer
                        .mark_durable_for_qid(barrier.qid_path, last_seq)
                        .map_err(BurstError::words)?;
                    outcome.records_durable += reclaimed;
                }
                outcome.syncs += 1;
                Ok(outcome)
            }
            Err(err) => {
                volatility.set_sticky_writeback_error(fid, err);
                self.publish_writeback_failure(barrier.qid_path as u32);
                Err(err)
            }
        }
    }

    /// Deterministically perform one bounded drain step: a revocation barrier
    /// first, otherwise the next generation-fenced batch.  Remote durable
    /// commit is required before journal reclamation.
    pub fn burst_drain_step(&self) -> Result<BurstStepOutcome> {
        let Some(buffer) = self.burst_buffer() else {
            return Ok(BurstStepOutcome { idle: true, ..BurstStepOutcome::default() });
        };
        if !self.burst_enabled() {
            return Ok(BurstStepOutcome { idle: true, ..BurstStepOutcome::default() });
        }
        if let Some(barrier) = buffer.pop_priority_barrier() {
            return self.burst_run_priority_barrier(&buffer, barrier);
        }
        let Some(batch) = buffer.next_drain_batch() else {
            return Ok(BurstStepOutcome { idle: true, ..BurstStepOutcome::default() });
        };
        self.burst_drain_batch(&buffer, &batch)
    }

    fn burst_drain_for_barrier(
        &self,
        buffer: &Arc<BurstBuffer>,
        fid: u32,
        qid: u64,
        generation: u64,
    ) -> Result<()> {
        let Some(volatility) = self.volatility.as_ref() else {
            return Err("devmnt: burst requires the lease view");
        };
        let records = buffer.pending_for_qid(qid);
        for record in &records {
            if let Some(reason) =
                self.burst_lease_error(fid, qid, record.identity, generation)
            {
                buffer
                    .quarantine_generation(qid, record.identity.lease_generation, reason)
                    .map_err(BurstError::words)?;
                if reason == "stale generation" || reason == "permission denied" {
                    volatility.invalidate_lease(qid, reason);
                }
                volatility.set_sticky_writeback_error(fid, reason);
                self.publish_writeback_failure(qid as u32);
                return Err(reason);
            }
            match self.burst_remote_write(fid, record, record.identity) {
                Ok(()) => {}
                Err(err) => {
                    let batch = DrainBatch {
                        identity: record.identity,
                        qid_path: qid,
                        records: records.clone(),
                    };
                    if let Some(_failed) =
                        self.burst_record_remote_failure(buffer, fid, &batch, err)?
                    {
                        return Err(if Self::is_burst_fence_error(err) {
                            "stale generation"
                        } else {
                            err
                        });
                    }
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    fn quarantine_and_invalidate(
        &self,
        qid_path: u64,
        lease_generation: u64,
        reason: &'static str,
    ) -> Result<usize> {
        let volatility = self.volatility.as_ref().ok_or("devmnt: burst requires the lease view")?;
        volatility.invalidate_lease(qid_path, reason);
        if let Some(fid) = volatility.fid_for_qid(qid_path) {
            volatility.set_sticky_writeback_error(fid, reason);
        }
        self.publish_writeback_failure(qid_path as u32);
        if let Some(buffer) = self.burst_buffer() {
            if lease_generation != 0 {
                buffer.clear_priority_barrier(qid_path, lease_generation);
            }
            buffer.quarantine_qid(qid_path, reason).map_err(BurstError::words)
        } else {
            Ok(0)
        }
    }

    /// Revoke timeout / offline lease loss: invalidate the local generation,
    /// quarantine every undrained range and never emit a false acknowledgement.
    pub fn on_lease_revoke_timeout(
        &self,
        qid_path: u64,
        lease_generation: u64,
    ) -> Result<usize> {
        self.quarantine_and_invalidate(qid_path, lease_generation, "revoke timeout")
    }

    /// Offline lease loss: quarantine undrained ranges for recovery.
    pub fn quarantine_lease_loss(
        &self,
        qid_path: u64,
        reason: &'static str,
    ) -> Result<usize> {
        self.quarantine_and_invalidate(qid_path, 0, reason)
    }

    fn send_tsync(&self, fid: u32, lease_generation: u64) -> Result<()> {
        let tag = self.alloc_tag();
        let mut body = Vec::with_capacity(8);
        pw64(&mut body, lease_generation);
        if let Some(volatility) = &self.volatility {
            volatility.register_sync_fid(tag, fid);
        }
        let result = self.rpc_opts(
            &tmsg(wire::TSYNC, tag, &body),
            wire::RSYNC,
            tag,
            false,
            false,
            false,
        );
        if let Some(volatility) = &self.volatility {
            let _ = volatility.take_sync_fid(tag);
        }
        let reply = result?;
        RepCur::new(&reply[7..]).done()?;
        Ok(())
    }

    fn sync_barrier(
        &self,
        fid: u32,
        revoke_lease_gen: Option<u64>,
        revoke_ranges: &[(u32, u32)],
    ) -> Result<()> {
        if self.features & FEAT_BURST_FENCED_WRITES == 0 {
            return Err("devmnt: sync unsupported: Tsync requires FEAT_BURST_FENCED_WRITES");
        }
        if revoke_lease_gen.is_none() {
            self.poll_idle_callbacks();
            self.service_callbacks()?;
        }
        let volatility = self.volatility.as_ref();
        if let Err(err) = self.maybe_rekey() {
            if let Some(volatility) = volatility {
                volatility.set_sticky_writeback_error(fid, err);
            }
            self.publish_writeback_failure(
                volatility.and_then(|v| v.qid_of(fid)).map_or(fid, |qid| qid as u32),
            );
            return Err(err);
        }
        if let Some(volatility) = volatility {
            if let Err(err) = volatility.begin_barrier(fid) {
                return Err(err);
            }
        }
        let qid_opt = volatility.and_then(|v| v.qid_of(fid));
        let generation = revoke_lease_gen
            .or_else(|| {
                volatility
                    .and_then(|v| v.lease_generation(fid))
                    .filter(|generation| *generation != 0)
            })
            .unwrap_or(0);
        let burst = self.burst_buffer();
        if let (Some(buffer), Some(qid)) = (&burst, qid_opt)
            && buffer.quarantined().iter().any(|entry| entry.qid_path == qid)
        {
            if let Some(volatility) = volatility {
                volatility.set_sticky_writeback_error(fid, "burst recovery: quarantined");
                volatility.finish_barrier(fid, false, revoke_ranges);
            }
            self.publish_writeback_failure(qid as u32);
            return Err("burst recovery: quarantined");
        }
        let drain_result = match (&burst, qid_opt) {
            (Some(buffer), Some(qid)) if volatility.is_some() => {
                self.burst_drain_for_barrier(buffer, fid, qid, generation)
            }
            _ => Ok(()),
        };
        let mut outcome = match drain_result {
            Ok(()) => self.send_tsync(fid, generation),
            Err(err) => Err(err),
        };
        // A write in this barrier revokes the leased fid at the server and its
        // `Tlease_revoke` follows the write's reply.  If this `Tsync` raced
        // ahead of that callback, the server answers "stale lease generation";
        // wait for the revoke (its own barrier syncs and adopts the newer
        // generation), then commit at the generation the revoke named.
        if matches!(outcome, Err("stale lease generation"))
            && revoke_lease_gen.is_none()
            && let Some(volatility) = volatility
        {
            for _ in 0..1000 {
                let _ = self.poll_idle_callbacks();
                let _ = self.service_callbacks();
                let next = volatility
                    .lease_generation(fid)
                    .filter(|next| *next != 0 && *next != generation);
                if let Some(next) = next {
                    outcome = self.send_tsync(fid, next);
                    break;
                }
                let _ = crate::kproc::sleep_ms(1);
            }
        }
        match outcome {
            Ok(()) => {
                if let (Some(buffer), Some(qid)) = (&burst, qid_opt) {
                    let max_seq = buffer
                        .pending_for_qid(qid)
                        .iter()
                        .map(|record| record.seq)
                        .max()
                        .unwrap_or(0);
                    if max_seq > 0 {
                        buffer
                            .mark_durable_for_qid(qid, max_seq)
                            .map_err(BurstError::words)?;
                    }
                }
                if let Some(volatility) = volatility {
                    volatility.clear_dirty(fid);
                    volatility.clear_sticky_writeback_error(fid);
                    volatility.finish_barrier(fid, true, revoke_ranges);
                }
                if revoke_lease_gen.is_some()
                    && let (Some(buffer), Some(qid)) = (&burst, qid_opt)
                {
                    buffer.clear_priority_barrier(qid, generation);
                }
                Ok(())
            }
            Err(err) => {
                let reason = if revoke_lease_gen.is_some() { "revoke timeout" } else { err };
                if let Some(volatility) = volatility {
                    volatility.set_sticky_writeback_error(fid, reason);
                    volatility.finish_barrier(fid, false, revoke_ranges);
                    let affected_id = qid_opt.map_or(fid, |qid| qid as u32);
                    self.publish_writeback_failure(affected_id);
                    if revoke_lease_gen.is_some()
                        && let (Some(buffer), Some(qid)) = (&burst, qid_opt)
                    {
                        let _ = buffer.quarantine_qid(qid, "revoke timeout");
                        volatility.invalidate_lease(qid, "revoke timeout");
                        buffer.clear_priority_barrier(qid, generation);
                    }
                }
                Err(reason)
            }
        }
    }

    /// Bind the authenticated peer node id used to validate RAS event sources.
    pub fn set_ras_peer_node(&self, peer: Option<[u8; 16]>) {
        let node = LockNode::new();
        *self.ras_peer.lock(&node) = peer;
    }

    /// The bound authenticated peer node id, if any.
    pub fn ras_peer_node(&self) -> Option<[u8; 16]> {
        let node = LockNode::new();
        *self.ras_peer.lock(&node)
    }

    /// Set the RAS subscription epoch used in client deduplication.
    pub fn set_ras_subscription_epoch(&self, epoch: u16) {
        self.ras_epoch.store(epoch, Ordering::Relaxed);
    }

    /// The RAS subscription epoch used in client deduplication.
    pub fn ras_subscription_epoch(&self) -> u16 {
        self.ras_epoch.load(Ordering::Relaxed)
    }

    /// The session's bounded RAS event ring (shareable with `/dev/ras`).
    pub fn ras_ring(&self) -> Arc<Lock<RasEventRing>> {
        Arc::clone(&self.ras_ring)
    }

    /// Snapshot the client RAS ring in arrival order.
    pub fn ras_events_snapshot(&self) -> Vec<RasEvent> {
        let node = LockNode::new();
        self.ras_ring.lock(&node).snapshot()
    }

    /// Drain the client RAS ring in arrival order.
    pub fn ras_drain_events(&self) -> Vec<RasEvent> {
        let node = LockNode::new();
        self.ras_ring.lock(&node).drain_all()
    }

    /// The persistent client RAS overflow count.
    pub fn ras_overflow_count(&self) -> u64 {
        let node = LockNode::new();
        self.ras_ring.lock(&node).overflow_count()
    }

    /// Number of events currently queued in the client RAS ring.
    pub fn ras_ring_len(&self) -> usize {
        let node = LockNode::new();
        self.ras_ring.lock(&node).len()
    }

    /// Replace the ring capacity (open-subscription setup / test seam).
    pub fn set_ras_ring_capacity(&self, capacity: usize) {
        let node = LockNode::new();
        *self.ras_ring.lock(&node) = RasEventRing::new(capacity);
        let dedup_node = LockNode::new();
        self.ras_dedup.lock(&dedup_node).clear();
    }

    /// Swap the transport halves under a live session, keeping every fid,
    /// tag and negotiated field.  The caller supplies freshly negotiated
    /// (and, for a sealed mount, freshly finished) halves; the old halves
    /// are closed here.  Fails without changing anything while a reader or
    /// writer is active — the caller retries at the next quiescent point.
    pub fn rebind(&self, io_r: Box<dyn MntIo>, io_w: Box<dyn MntIo>) -> Result<()> {
        let Some(mut reader) = self.io_r.enter() else {
            return Err("devmnt: rebind while a read is active");
        };
        let Some(mut writer) = self.io_w.enter() else {
            return Err("devmnt: rebind while a write is active");
        };
        {
            let node = LockNode::new();
            self.read_partial.lock(&node).reset();
        }
        reader.0.close_chan();
        writer.0.close_chan();
        *reader = MntIoBox(io_r);
        *writer = MntIoBox(io_w);
        Ok(())
    }

    /// Set the read deadline in milliseconds; `0` blocks forever.
    pub fn set_read_timeout(&self, timeout_ms: u64) {
        self.read_timeout.store(timeout_ms, Ordering::Relaxed);
    }

    /// The current read deadline.
    pub fn read_timeout(&self) -> u64 {
        self.read_timeout.load(Ordering::Relaxed)
    }

    pub fn set_mount_point(&self, mount_point: &[u8]) {
        let node = LockNode::new();
        let mut points = self.mount_points.lock(&node);
        if !points.iter().any(|point| point == mount_point) {
            if points.len() == DEBUG_HISTORY_CAP {
                points.remove(0);
            }
            points.push(mount_point.to_vec());
        }
    }

    fn set_debug_pipe(&self, pipe: &Arc<Lock<devpipe::Pipe>>) {
        let node = LockNode::new();
        *self.debug_pipe.lock(&node) = Some(Arc::clone(pipe));
    }

    pub fn debug_snapshot(&self) -> MntDebugSnapshot {
        let now_ms = crate::clock::now_ms();
        let queue = {
            let node = LockNode::new();
            self.queue.lock(&node).iter().map(|slot| slot.queue_entry(now_ms)).collect()
        };
        let abandoned = {
            let node = LockNode::new();
            self.abandoned.lock(&node).iter().cloned().collect()
        };
        let mount_points = {
            let node = LockNode::new();
            self.mount_points.lock(&node).clone()
        };
        let pipe = {
            let node = LockNode::new();
            self.debug_pipe.lock(&node).clone()
        };
        let tx_pending = {
            let node = LockNode::new();
            self.tx.lock(&node).pending.iter().map(VecDeque::len).sum()
        };
        MntDebugSnapshot {
            id: self.id,
            mount_points,
            read_timeout_ms: self.read_timeout(),
            queue,
            abandoned,
            pipe: pipe.as_ref().map(devpipe::debug_snapshot),
            reader_busy: self.io_r.is_busy(),
            writer_busy: self.io_w.is_busy(),
            callback_pump_busy: self.callback_pump.is_busy(),
            tx_pending,
        }
    }

    /// Replay one `Treclaim` for `fid` and adopt the server's new-epoch
    /// handle.  The token is the one the server issued on the fid's
    /// `Rattach`/`Rwalk` (`EXT_CAP_TOKEN`).
    pub fn reclaim(&self, fid: u32, target_epoch: u16) -> Result<[u8; 8]> {
        let handles = self.sealed_handles.as_ref().ok_or("devmnt: reclaim on a plain mount")?;
        let old_handle = handles.handle(fid).ok_or("devmnt: reclaim of an unknown fid")?;
        let token = handles.token(fid).ok_or("devmnt: no reclaim token for the fid")?;
        let tag = self.alloc_tag();
        let mut body = Vec::with_capacity(42);
        body.extend_from_slice(&old_handle);
        pw16(&mut body, target_epoch);
        body.extend_from_slice(&token);
        let msg = tmsg(TRECLAIM, tag, &body);
        let reply = self.rpc(&msg, RRECLAIM, tag)?;
        let mut cur = RepCur::new(&reply[7..]);
        let new_handle = cur.bytes(8)?.try_into().expect("8 bytes");
        let status = cur.u16()?;
        cur.done()?;
        if status != 0 {
            return Err("devmnt: the server refused the reclaim");
        }
        handles.set_handle(fid, new_handle);
        Ok(new_handle)
    }

    /// Test seam: install the handle/token the sealed adapter holds for
    /// `fid` (the live reclaim pin starts from an old-epoch handle).
    #[doc(hidden)]
    pub fn set_sealed_handle_for_test(&self, fid: u32, handle: [u8; 8], token: [u8; 32]) {
        if let Some(handles) = &self.sealed_handles {
            handles.set_handle(fid, handle);
            handles.set_token(fid, token);
        }
    }

    /// Test seam: the handle the sealed adapter currently holds for `fid`.
    #[doc(hidden)]
    pub fn sealed_handle_for_test(&self, fid: u32) -> Option<[u8; 8]> {
        self.sealed_handles.as_ref()?.handle(fid)
    }

    /// Test seam: the reclaim token the sealed adapter currently holds.
    #[doc(hidden)]
    pub fn sealed_token_for_test(&self, fid: u32) -> Option<[u8; 32]> {
        self.sealed_handles.as_ref()?.token(fid)
    }

    /// Pop the oldest server-pushed callback, if any.
    pub fn take_callback(&self) -> Option<Vec<u8>> {
        self.take_callback_frame().map(|frame| frame.frame)
    }

    /// Pop the oldest server-pushed callback with its authenticated extensions.
    pub fn take_callback_frame(&self) -> Option<AuthenticatedFrame> {
        let node = LockNode::new();
        self.callbacks.lock(&node).pop_front()
    }

    /// How many callbacks are queued.
    pub fn callback_len(&self) -> usize {
        let node = LockNode::new();
        self.callbacks.lock(&node).len()
    }

    /// Take the authenticated extensions recorded for reply `tag`, if any.
    pub fn take_reply_extensions(&self, tag: u16) -> Option<chan_tlv::WireExtensions> {
        let node = LockNode::new();
        self.reply_extensions.lock(&node).remove(&tag)
    }

    /// The kind of the pending callback `tag`, if any.
    pub fn pending_callback_kind(&self, tag: u16) -> Option<CallbackKind> {
        let node = LockNode::new();
        self.pending_callbacks.lock(&node).get(tag).map(|entry| entry.kind)
    }

    /// Number of pending callbacks awaiting acknowledgement.
    pub fn pending_callbacks_len(&self) -> usize {
        let node = LockNode::new();
        self.pending_callbacks.lock(&node).len()
    }

    /// Build a session over negotiated `9P2000.aead` I/O halves. The
    /// adapters seal each frame so the client engine sees plain `9P2000`
    /// for both loopback and mesh mounts.
    ///
    /// This is the minimal dialect hook the loopback needs; it is not a plain
    /// default-boot path (nothing else in the kernel calls it).
    pub(crate) fn sealed_session(
        io_r: alloc::boxed::Box<dyn MntIo>,
        io_w: alloc::boxed::Box<dyn MntIo>,
        msize: u32,
        rekey: Option<Arc<dyn RekeyPump>>,
        stream_credit: Option<Arc<dyn StreamCredit>>,
        volatility: Option<Arc<Volatility>>,
        sealed_handles: Option<Arc<dyn SealedHandles>>,
        sealed_transport: Option<Arc<dyn SealedTransport>>,
    ) -> Mnt {
        let mut mnt = Self::plain_session(
            MntIoBox(io_r),
            MntIoBox(io_w),
            msize,
            crate::chan::VERSION_AEAD.to_vec(),
        );
        mnt.extended = true;
        mnt.rekey = rekey;
        mnt.stream_credit = stream_credit;
        mnt.volatility = volatility;
        mnt.sealed_handles = sealed_handles;
        mnt.sealed_transport = sealed_transport;
        mnt
    }

    /// The sealed adapter's transport view (None for a plain mount).
    pub fn sealed_transport(&self) -> Option<Arc<dyn SealedTransport>> {
        self.sealed_transport.clone()
    }

    /// Whether the negotiated feature closure enables BulkPage multipath.
    pub fn multipath_negotiated(&self) -> bool {
        self.features & FEAT_MULTIPATH != 0
            && self.features & (FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK)
                == FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK
            && crate::features::prerequisites_satisfied(self.features)
    }

    /// Enable BulkPage multipath route tracking on a sealed mount with an
    /// authenticated non-empty endpoint set.  Invalid or empty route inputs
    /// clear prior route state and fail closed.
    pub fn enable_multipath_routes(
        &self,
        local_node: [u8; 16],
        peer_node: [u8; 16],
        endpoints: &[Endpoint],
    ) -> bool {
        let Some(transport) = self.sealed_transport.as_ref() else {
            return false;
        };
        let endpoints_ok = !endpoints.is_empty()
            && local_node != [0u8; 16]
            && peer_node != [0u8; 16]
            && endpoints
                .iter()
                .take(crate::mesh_route::MAX_ROUTES)
                .all(|ep| ep.port != 0 && ep.addr != [0u8; 16]);
        if !endpoints_ok {
            transport.disable_multipath_routes();
            let _ = transport.enable_multipath_routes([0u8; 16], [0u8; 16], &[]);
            let node = LockNode::new();
            *self.multipath_routes.lock(&node) = None;
            return false;
        }
        let active = transport.enable_multipath_routes(local_node, peer_node, endpoints);
        let node = LockNode::new();
        if active {
            let kept: Vec<Endpoint> = endpoints
                .iter()
                .take(crate::mesh_route::MAX_ROUTES)
                .copied()
                .collect();
            *self.multipath_routes.lock(&node) = Some(MultipathRouteConfig {
                local_node,
                endpoints: kept,
            });
        } else {
            transport.disable_multipath_routes();
            let _ = transport.enable_multipath_routes([0u8; 16], [0u8; 16], &[]);
            *self.multipath_routes.lock(&node) = None;
        }
        active
    }

    pub(crate) fn multipath_route_config(&self) -> Option<MultipathRouteConfig> {
        let node = LockNode::new();
        self.multipath_routes.lock(&node).clone()
    }

    /// Whether BulkPage multipath route tracking is configured.
    pub fn multipath_enabled(&self) -> bool {
        self.multipath_route_config().is_some()
            || self
                .sealed_transport
                .as_ref()
                .is_some_and(|transport| transport.multipath_enabled())
    }

    /// Fail closed unless multipath closure, explicit datagram transport, and
    /// authenticated route state are all present.
    pub fn require_multipath_routes(&self) -> Result<()> {
        if !self.multipath_negotiated() {
            return Err("devmnt: multipath required but not negotiated");
        }
        if self
            .sealed_transport
            .as_ref()
            .is_some_and(|transport| transport.datagram_mesh() == Some(false))
        {
            return Err("devmnt: multipath requires datagram transport");
        }
        if !self.multipath_enabled() {
            return Err("devmnt: multipath requires authenticated routes");
        }
        Ok(())
    }

    /// Fail closed before BulkPage use when multipath was negotiated without
    /// installed authenticated routes.
    fn require_multipath_route_if_negotiated(&self) -> Result<()> {
        if self.multipath_negotiated() && !self.multipath_enabled() {
            return Err("devmnt: multipath negotiated without authenticated routes");
        }
        Ok(())
    }

    /// Route health/statistics snapshots for a multipath mount.
    pub fn route_infos(&self) -> Vec<RouteInfo> {
        let infos = self
            .sealed_transport
            .as_ref()
            .map(|transport| transport.route_infos())
            .unwrap_or_default();
        if !infos.is_empty() {
            return infos;
        }
        let Some(config) = self.multipath_route_config() else {
            return Vec::new();
        };
        let route_epoch = 1u16.saturating_add(config.endpoints.len() as u16);
        config
            .endpoints
            .iter()
            .enumerate()
            .map(|(id, endpoint)| RouteInfo {
                id: id as u8,
                endpoint: *endpoint,
                health: RouteHealth::Healthy,
                route_epoch,
                rtt_ms: None,
                rttvar_ms: 0,
                base_rto_ms: 100,
                rtt_samples: 0,
                consecutive_failures: 0,
                counters: RouteCounters::default(),
                last_rx_ms: 0,
                last_tx_ms: 0,
            })
            .collect()
    }

    /// Local route/health/failover epoch for a multipath mount.
    pub fn route_epoch(&self) -> u16 {
        let epoch = self
            .sealed_transport
            .as_ref()
            .map(|transport| transport.route_epoch())
            .unwrap_or(0);
        if epoch != 0 {
            return epoch;
        }
        self.multipath_route_config()
            .map(|config| 1u16.saturating_add(config.endpoints.len() as u16))
            .unwrap_or(0)
    }

    /// Replace every live fid's reclaim token from a fresh Noise handshake.
    pub fn refresh_reclaim_tokens(&self, token: [u8; 32]) -> usize {
        let Some(handles) = &self.sealed_handles else { return 0 };
        let count = handles.active_fids().len();
        handles.refresh_tokens(token);
        count
    }

    /// Replay `Treclaim` for every active handle at `target_epoch`; a plain
    /// mount has none.
    pub fn reclaim_all(&self, target_epoch: u16) -> Result<usize> {
        let Some(handles) = &self.sealed_handles else { return Ok(0) };
        let fids = handles.active_fids();
        let mut replayed = 0;
        for fid in fids {
            self.reclaim(fid, target_epoch)?;
            replayed += 1;
        }
        Ok(replayed)
    }

    /// Re-open every live stream at its last committed byte cursor.  Called
    /// after a transport rebind so an interrupted `Tstream` resumes exactly
    /// where the previous link acknowledged.
    pub fn reopen_streams(&self) -> Result<usize> {
        let states: Vec<(u32, u32, u16, u64)> = {
            let node = LockNode::new();
            let streams = self.streams.lock(&node);
            streams
                .iter()
                .map(|((fid, id), state)| (*fid, *id, state.flags, state.committed))
                .collect()
        };
        let mut reopened = 0;
        for (fid, id, flags, committed) in states {
            self.stream_open_at(fid, id, flags, committed)?;
            reopened += 1;
        }
        Ok(reopened)
    }

    /// `Mnt::negotiate` requests plain 9P. Sealed clients request
    /// `Dialect::Aead`; a plain response to that offer fails closed because
    /// the version exchange itself is cleartext.
    ///
    /// A [`Dialect::Aead`] offer that the server answers with
    /// `"9P2000.aead"` hands the two io halves, the negotiated msize and the
    /// exact `Tversion` and `Rversion` bytes to the sealed engine through
    /// [`crate::chan::transport::Handoff`]; the transcript starts from the
    /// same cleartext prefix both ends saw. Both dialects enforce the same
    /// `msize` bounds.
    pub fn negotiate_dialect(
        io_r: Box<dyn MntIo>,
        io_w: Box<dyn MntIo>,
        offer: u32,
        want: Dialect,
    ) -> Result<Negotiated> {
        Self::negotiate_dialect_with_policy(io_r, io_w, offer, want, FeaturePolicy::legacy())
    }

    /// Negotiate a dialect with an explicit feature policy.
    ///
    /// A legacy policy sends the exact legacy `Tversion` (no feature tail);
    /// a feature-aware policy carries the offered mask and requires the
    /// server's answer to satisfy every required bit.
    pub fn negotiate_dialect_with_policy(
        io_r: Box<dyn MntIo>,
        io_w: Box<dyn MntIo>,
        offer: u32,
        want: Dialect,
        policy: FeaturePolicy,
    ) -> Result<Negotiated> {
        let policy = policy.validate().map_err(feature_policy_error)?;
        let offer = if offer == 0 { DEFAULT_MSIZE } else { offer };
        if !(MSIZE_MIN..=MSIZE_MAX).contains(&offer) {
            return Err("devmnt: nonsense msize in fversion");
        }
        let offered: &[u8] = match want {
            Dialect::Plain => VERSION9P,
            Dialect::Aead => crate::chan::VERSION_AEAD,
            Dialect::LocalExt => VERSION_AEAD_LOCAL,
        };
        // The Mnt does not exist yet, so the version exchange runs directly on
        // the two halves: one synchronous write and one framed reply, exactly
        // the uncontended path `rpc` took here before (the token is free and
        // the queue would hold only this rpc).
        let mut io_r = MntIoBox(io_r);
        let mut io_w = MntIoBox(io_w);
        let feature_tail = if policy.offer != 0 || policy.required != 0 {
            Some(policy.offer)
        } else {
            None
        };
        let mut body = Vec::new();
        msg::encode_body(
            &Msg::Tversion {
                msize: offer,
                version: offered.to_vec(),
                feature_mask: feature_tail,
            },
            &mut body,
        )
        .map_err(|_| "devmnt: malformed Tversion")?;
        let tversion = tmsg(TVERSION, NOTAG, &body);
        let w = io_w.0.write_msg(&tversion)? as usize;
        if w != tversion.len() {
            return Err("devmnt: short write on the 9P connection");
        }
        let mut partial = PartialFrame::default();
        let rversion = Self::frame_one(&mut io_r, offer, 0, &mut partial)?.frame;
        Self::check_reply(&rversion, RVERSION, NOTAG)?;
        let (msize, version, epoch, server_mask) =
            match msg::decode_body(wire::RVERSION, &rversion[7..]) {
                Ok(Msg::Rversion {
                    msize,
                    version,
                    epoch,
                    feature_mask,
                }) => (msize, version, epoch.unwrap_or(0), feature_mask.unwrap_or(0)),
                _ => return Err("devmnt: malformed Rversion"),
            };
        if msize > offer {
            return Err("devmnt: server tried to increase msize in fversion");
        }
        if !(MSIZE_MIN..=MSIZE_MAX).contains(&msize) {
            return Err("devmnt: nonsense msize in fversion");
        }
        let negotiated = policy.accept(server_mask).map_err(feature_policy_error)?;
        match want {
            Dialect::Plain => {
                if version != VERSION9P {
                    return Err("devmnt: bad 9P version returned from server");
                }
                let mut mnt = Self::plain_session(io_r, io_w, msize, version);
                mnt.features = negotiated;
                mnt.set_ras_subscription_epoch(epoch);
                Ok(Negotiated::Plain(mnt))
            }
            Dialect::Aead => {
                if version == VERSION9P {
                    return Err("devmnt: server answered plain 9P2000 to a 9P2000.aead offer");
                }
                if version != crate::chan::VERSION_AEAD {
                    return Err("devmnt: bad 9P version returned from server");
                }
                Ok(Negotiated::Aead(crate::chan::transport::Handoff {
                    io_r: io_r.0,
                    io_w: io_w.0,
                    msize,
                    tversion,
                    rversion,
                }))
            }
            Dialect::LocalExt => {
                if version == VERSION_AEAD_LOCAL {
                    let mnt = Self::local_ext_session(io_r.0, io_w.0, msize, negotiated);
                    mnt.set_ras_subscription_epoch(epoch);
                    Ok(Negotiated::Extended(mnt))
                } else if version == VERSION9P {
                    let mut mnt = Self::plain_session(io_r, io_w, msize, version);
                    mnt.features = negotiated;
                    mnt.set_ras_subscription_epoch(epoch);
                    Ok(Negotiated::Plain(mnt))
                } else {
                    Err("devmnt: bad 9P version returned from server")
                }
            }
        }
    }

    /// Feature-aware negotiation with a single legacy reconnect when the
    /// server rejects the optional feature tail.  A non-empty required policy
    /// fails closed instead of silently downgrading.
    pub fn negotiate_with_legacy_retry<F>(
        mut open: F,
        offer: u32,
        want: Dialect,
        policy: FeaturePolicy,
    ) -> Result<Negotiated>
    where
        F: FnMut(bool) -> Result<(Box<dyn MntIo>, Box<dyn MntIo>)>,
    {
        let policy = policy.validate().map_err(feature_policy_error)?;
        let feature_aware = policy.offer != 0 || policy.required != 0;
        if !feature_aware {
            let (io_r, io_w) = open(false)?;
            return Self::negotiate_dialect_with_policy(io_r, io_w, offer, want, policy);
        }
        match open(true).and_then(|(io_r, io_w)| {
            Self::negotiate_dialect_with_policy(io_r, io_w, offer, want, policy)
        }) {
            Ok(negotiated) => Ok(negotiated),
            Err(err) => {
                if policy.required != 0 {
                    return Err(err);
                }
                let (io_r, io_w) = open(false)?;
                Self::negotiate_dialect_with_policy(io_r, io_w, offer, want, FeaturePolicy::legacy())
            }
        }
    }

    /// The negotiated version string (the re-version replay's answer) —
    /// a frozen set-once field (no guard).
    fn version(&self) -> Vec<u8> {
        self.version.clone()
    }
}

fn feature_policy_error(error: FeaturePolicyError) -> &'static str {
    match error {
        FeaturePolicyError::UnknownRequired(_) => "devmnt: unknown feature bit in policy",
        FeaturePolicyError::RequiredNotOffered(_) => "devmnt: required feature not offered",
        FeaturePolicyError::RequiredMissing(_) => "devmnt: required feature missing",
    }
}

fn rversion_feature_mask(frame: &[u8]) -> Result<FeatureMask> {
    if frame.len() < 7 || frame[4] != wire::RVERSION {
        return Err("devmnt: malformed Rversion");
    }
    match msg::decode_body(wire::RVERSION, &frame[7..]) {
        Ok(Msg::Rversion { feature_mask, .. }) => Ok(feature_mask.unwrap_or(0)),
        _ => Err("devmnt: malformed Rversion"),
    }
}

fn tversion_feature_mask(frame: &[u8]) -> Result<FeatureMask> {
    if frame.len() < 7 || frame[4] != wire::TVERSION {
        return Err("devmnt: malformed Tversion");
    }
    match msg::decode_body(wire::TVERSION, &frame[7..]) {
        Ok(Msg::Tversion { feature_mask, .. }) => Ok(feature_mask.unwrap_or(0)),
        _ => Err("devmnt: malformed Tversion"),
    }
}

impl crate::chan::transport::Handoff {
    /// The negotiated mask: the client offer carried by the exact `Tversion`
    /// intersected with the server mask in the exact `Rversion`, then closed.
    pub fn feature_mask(&self) -> FeatureMask {
        let offer = tversion_feature_mask(&self.tversion).unwrap_or(0);
        let reply = rversion_feature_mask(&self.rversion).unwrap_or(0);
        crate::features::negotiate(offer, reply)
    }

    /// Alias for [`Self::feature_mask`].
    pub fn negotiated_features(&self) -> FeatureMask {
        self.feature_mask()
    }
}

impl Mnt {

    /// Tattach uses a fresh fid and `afid = NOFID`. Returns the fid and root qid.
    pub fn attach(&self, uname: &[u8], aname: &[u8]) -> Result<(u32, Qid)> {
        if let Some(owner) = self.session_user()
            && owner != uname
        {
            return Err("devmnt: attach user does not match the session user");
        }
        self.attach_with_selector(uname, aname, None)
    }

    /// `Tattach` carrying an optional advisory `EXT_RESUME_SELECTOR` (only for
    /// a fresh authenticated rebind adoption).  Captures the server-issued
    /// selector from the authenticated `Rattach` extensions.
    pub fn attach_with_selector(
        &self,
        uname: &[u8],
        aname: &[u8],
        selector: Option<[u8; 32]>,
    ) -> Result<(u32, Qid)> {
        if let Some(owner) = self.session_user()
            && owner != uname
        {
            return Err("devmnt: attach user does not match the session user");
        }
        let fid = self.alloc_fid()?;
        let tag = self.alloc_tag();
        let mut body = Vec::new();
        pw32(&mut body, fid);
        pw32(&mut body, NOFID);
        pwstr(&mut body, uname);
        pwstr(&mut body, aname);
        let msg = tmsg(TATTACH, tag, &body);
        let reply = self.transact_raw_inner_opts(
            &msg,
            tag,
            0,
            true,
            true,
            false,
            false,
            selector,
        )?;
        Self::check_reply(&reply, RATTACH, tag)?;
        let extension = {
            let node = LockNode::new();
            self.reply_extensions.lock(&node).get(&tag).cloned()
        };
        if let Some(extension) = extension {
            match resume_selector_from_extensions(&extension) {
                Ok(Some(next)) => self.set_resume_selector(next),
                Ok(None) => {}
                Err(err) => {
                    let _ = self.clunk(fid);
                    return Err(err);
                }
            }
        }
        let mut cur = RepCur::new(&reply[7..]);
        let qid = cur.qid()?;
        cur.done()?;
        Ok((fid, qid))
    }

    /// Twalk one component from `fid` to a fresh fid (donor mntwalk,
    /// single-name shape — namec walks one component per call).  Returns
    /// (newfid, the walked qid); a zero-qid Rwalk or the server's Rerror
    /// is the loud not-found (`"file does not exist"`), and an `Rerror`
    /// returns the server's own ename.
    pub fn walk(&self, fid: u32, name: &[u8]) -> core::result::Result<(u32, Qid), Words> {
        self.walk_with_deadline(fid, name, 0)
    }

    /// `walk` with a per-RPC deadline (the union's bounded soft probe).
    pub fn walk_with_deadline(
        &self,
        fid: u32,
        name: &[u8],
        deadline_ms: u64,
    ) -> core::result::Result<(u32, Qid), Words> {
        if name.is_empty() || name.contains(&b'/') {
            return Err(Words::from("devmnt: walk takes a single name component"));
        }
        let newfid = self.alloc_fid().map_err(Words::from)?;
        let tag = self.alloc_tag();
        let mut body = Vec::new();
        pw32(&mut body, fid);
        pw32(&mut body, newfid);
        pw16(&mut body, 1); // nwname
        pwstr(&mut body, name);
        let msg = tmsg(TWALK, tag, &body);
        let reply = self.transact_raw_with_deadline(&msg, tag, deadline_ms).map_err(Words::from)?;
        Self::check_reply_words(&reply, RWALK, tag)?;
        let mut cur = RepCur::new(&reply[7..]);
        let nwqid = cur.u16().map_err(Words::from)? as usize;
        // The donor's bounds: nwqid never exceeds MAXWELEM nor nwname (1).
        if nwqid > MAXWELEM || nwqid > 1 {
            return Err(Words::from("devmnt: too many qids returned by walk"));
        }
        if nwqid == 0 {
            return Err(Words::from("file does not exist"));
        }
        let qid = cur.qid().map_err(Words::from)?;
        cur.done().map_err(Words::from)?;
        Ok((newfid, qid))
    }

    /// Zero-name `Twalk` clones a position onto a fresh fid. A bare `dup`
    /// would share the mount table's fid, so opening or clunking a redirect
    /// could invalidate subsequent walks from the table entry.
    pub fn clone_fid(&self, fid: u32) -> Result<u32> {
        let newfid = self.alloc_fid()?;
        let tag = self.alloc_tag();
        let mut body = Vec::new();
        pw32(&mut body, fid);
        pw32(&mut body, newfid);
        pw16(&mut body, 0); // nwname = 0 — the fid-clone idiom
        let msg = tmsg(TWALK, tag, &body);
        let reply = self.rpc(&msg, RWALK, tag)?;
        let mut cur = RepCur::new(&reply[7..]);
        let nwqid = cur.u16()? as usize;
        // A zero-name walk answers nwqid = 0; the clone carries the
        // source's qid (the position is unchanged by construction).
        if nwqid != 0 {
            return Err("devmnt: fid clone returned qids");
        }
        cur.done()?;
        Ok(newfid)
    }

    /// Topen (donor mntopen): the mode byte is Plan 9's open-mode byte
    /// (the low 8 bits — OEXCL doesn't fit and is create-only, which this
    /// era never sends).  Returns (the opened qid, the iounit after the
    /// donor's clamp).
    pub fn open(&self, fid: u32, mode: u8) -> Result<(Qid, u32)> {
        self.open_with_format(fid, mode, OpenFormat::Ascii)
    }

    /// Topen with the open-time OBIN format marker.  The format is latched
    /// for this fid and is not renegotiated by later reads.
    pub fn open_with_format(
        &self,
        fid: u32,
        mode: u8,
        format: OpenFormat,
    ) -> Result<(Qid, u32)> {
        let tag = self.alloc_tag();
        let mut body = Vec::new();
        pw32(&mut body, fid);
        body.push(mode);
        let msg = tmsg(TOPEN, tag, &body);
        let reply = self.rpc_ext(&msg, ROPEN, tag, format.is_binary())?;
        let mut cur = RepCur::new(&reply[7..]);
        let qid = cur.qid()?;
        let iounit = cur.u32()?;
        cur.done()?;
        // `iounit` is the max single write. Libdraw sizes complete draw messages
        // from it, so zero and oversized values must resolve to the RPC data cap.
        let cap = self.rpc_data_cap() as u32;
        let iounit = if iounit == 0 || iounit > cap { cap } else { iounit };
        if let Some(volatility) = &self.volatility {
            volatility.note_fid(fid, qid.path);
        }
        let node = LockNode::new();
        self.open_formats.lock(&node).insert(fid, format);
        Ok((qid, iounit))
    }

    /// The open-time OBIN format latched for `fid` (ASCII default).
    pub fn open_format(&self, fid: u32) -> OpenFormat {
        let node = LockNode::new();
        self.open_formats.lock(&node).get(&fid).copied().unwrap_or_default()
    }

    fn reliability_reserve(&self) -> u32 {
        if self.features & FEAT_SACK_NACK != 0 {
            chan_tlv::RECORD_SACK_NACK as u32
        } else {
            0
        }
    }

    fn fence_reserve(&self, typ: u8) -> u32 {
        if self.features & FEAT_BURST_FENCED_WRITES != 0
            && matches!(typ, TWRITE | TSTREAM)
        {
            chan_tlv::RECORD_LEASE_FENCE as u32
        } else {
            0
        }
    }

    fn rpc_data_cap(&self) -> usize {
        let cap = rpc_data_cap(self.msize);
        if self.sealed_transport.is_none() {
            return cap;
        }
        // Reserve the larger of Twrite/Rread plus possible volatility/fence TLV
        // and the worst-case manifest overhead on manifest-enabled reads.
        let sack = self.reliability_reserve();
        let write_cap = wire::data_capacity(self.msize, TWRITE, true)
            .saturating_sub(sack)
            .saturating_sub(self.fence_reserve(TWRITE));
        let read_cap = wire::data_capacity_with_manifest(
            self.msize,
            RREAD,
            true,
            self.features & FEAT_PAGE_MANIFEST != 0,
        )
        .saturating_sub(sack);
        cap.min(write_cap.min(read_cap) as usize)
    }

    fn sealed_capacity(&self, fid: u32, typ: u8) -> u32 {
        let volatile = self.volatility.as_ref().is_some_and(|v| !v.page_aligned(fid));
        let manifest = matches!(typ, wire::RREAD | wire::RSTREAM)
            && self.features & FEAT_PAGE_MANIFEST != 0;
        wire::data_capacity_with_manifest(self.msize, typ, volatile, manifest)
            .saturating_sub(self.reliability_reserve())
            .saturating_sub(self.fence_reserve(typ))
    }

    fn bulk_budget(&self) -> u32 {
        let node = LockNode::new();
        let tx = self.tx.lock(&node);
        if !tx.pending[MeshLane::Control as usize].is_empty()
            || !tx.pending[MeshLane::Metadata as usize].is_empty()
        {
            crate::chan::PAGE_LEN as u32
        } else {
            BULK_BATCH_BYTES
        }
    }

    fn stream_marked(&self, fid: u32) -> bool {
        self.extended && self.stream_credit.as_ref().is_some_and(|credit| credit.stream_marked(fid))
    }

    fn alloc_stream_id(&self) -> u32 {
        loop {
            let id = self.next_stream_id.fetch_add(1, Ordering::Relaxed);
            if id != 0 {
                return id;
            }
        }
    }

    fn auto_stream_id(&self, fid: u32, write: bool, flags: u16) -> Result<Option<u32>> {
        if !self.stream_marked(fid) {
            return Ok(None);
        }
        let map = if write { &self.auto_write_streams } else { &self.auto_read_streams };
        {
            let node = LockNode::new();
            if let Some(id) = map.lock(&node).get(&fid).copied() {
                return Ok(Some(id));
            }
        }
        let id = self.alloc_stream_id();
        match self.stream_open(fid, id, flags) {
            Ok(_) => {
                let node = LockNode::new();
                map.lock(&node).insert(fid, id);
                Ok(Some(id))
            }
            Err(_) => Ok(None),
        }
    }

    fn finish_auto_streams(&self, fid: u32) {
        let node = LockNode::new();
        let read_id = self.auto_read_streams.lock(&node).remove(&fid);
        let write_id = self.auto_write_streams.lock(&node).remove(&fid);
        for id in read_id.into_iter().chain(write_id) {
            let _ = self.stream_fin(fid, id);
        }
    }

    /// Run a prefix-atomic `Tcompound` script and return its status and
    /// decoded result frames.
    pub fn compound(&self, ops: &[Msg]) -> Result<(u16, u16, Vec<Msg>)> {
        let (completed, status, results, _, _, _) =
            self.compound_exchange(ops, 0, OpenFormat::Ascii, false)?;
        Ok((completed, status, results))
    }

    fn compound_exchange(
        &self,
        ops: &[Msg],
        deadline_ms: u64,
        format: OpenFormat,
        soft_mount: bool,
    ) -> Result<(
        u16,
        u16,
        Vec<Msg>,
        Option<chan_tlv::QidVolatility>,
        usize,
        usize,
    )> {
        if !self.extended {
            return Err("devmnt: Tcompound on a plain mount");
        }
        if ops.is_empty() || ops.len() > 16 {
            return Err("devmnt: invalid compound op count");
        }
        let tag = self.alloc_tag();
        let mut op_stream = Vec::new();
        for (index, op) in ops.iter().enumerate() {
            let mut body = Vec::new();
            msg::encode_body(op, &mut body)?;
            let inner_tag = (index + 1) as u16;
            op_stream.extend_from_slice(&tmsg(msg::opcode(op), inner_tag, &body));
        }
        let mut body = Vec::new();
        msg::encode_body(
            &Msg::Tcompound { num_ops: ops.len() as u16, op_stream },
            &mut body,
        )?;
        let request = tmsg(TCOMPOUND, tag, &body);
        let request_bytes = request.len();
        let reply = if deadline_ms == 0 && !format.is_binary() {
            self.rpc(&request, RCOMPOUND, tag)?
        } else {
            let reply = self.transact_raw_inner_opts(
                &request,
                tag,
                deadline_ms,
                true,
                true,
                format.is_binary(),
                soft_mount,
                None,
            )?;
            Self::check_reply(&reply, RCOMPOUND, tag)?;
            reply
        };
        let reply_bytes = reply.len();
        let volatility = self.take_reply_extensions(tag).and_then(|wire| {
            wire.parse().ok().and_then(|exts| exts.qid_volatility)
        });
        let mut cur = RepCur::new(&reply[7..]);
        let num_completed = cur.u16()?;
        let status = cur.u16()?;
        let result_stream = cur.bytes(cur.remaining())?.to_vec();
        cur.done()?;
        let mut results = Vec::new();
        let mut rest = result_stream.as_slice();
        while !rest.is_empty() {
            if rest.len() < 7 {
                return Err("devmnt: malformed compound result");
            }
            let size = u32::from_le_bytes(rest[..4].try_into().unwrap()) as usize;
            if size < 7 || size > rest.len() {
                return Err("devmnt: malformed compound result");
            }
            let typ = rest[4];
            let result = msg::decode_body(typ, &rest[7..size])?;
            results.push(result);
            rest = &rest[size..];
        }
        Ok((num_completed, status, results, volatility, request_bytes, reply_bytes))
    }

    /// One prefix-atomic `Walk -> Open(format) -> Read -> Clunk` compound
    /// returning the read bytes, open qid, volatility metadata, and plain
    /// request/reply frame byte counts for collector debt accounting.
    pub fn compound_probe_read(
        &self,
        parent_fid: u32,
        walk: &[Vec<u8>],
        mode: u8,
        format: OpenFormat,
        offset: u64,
        count: u32,
        deadline_ms: u64,
    ) -> Result<CompoundProbeRead> {
        if walk.len() > msg::MAXWELEM {
            return Err("devmnt: too many compound walk names");
        }
        if walk.iter().any(|comp| comp.is_empty() || comp.contains(&b'/')) {
            return Err("devmnt: compound walk takes single name components");
        }
        let ops = [
            Msg::Twalk {
                fid: parent_fid,
                newfid: crate::chan::FID_CURRENT,
                wname: walk.to_vec(),
            },
            Msg::Topen { fid: crate::chan::FID_CURRENT, mode },
            Msg::Tread { fid: crate::chan::FID_CURRENT, offset, count },
            Msg::Tclunk { fid: crate::chan::FID_CURRENT },
        ];
        let (completed, status, results, volatility, request_bytes, reply_bytes) =
            self.compound_exchange(&ops, deadline_ms, format, true)?;
        if completed != 4 || status != 0 || results.len() != 4 {
            return Err("devmnt: compound probe read failed");
        }
        let qid = match results[1] {
            Msg::Ropen { qid, .. } => qid,
            _ => return Err("devmnt: compound open reply missing"),
        };
        let data = match &results[2] {
            Msg::Rread { data } => data.clone(),
            _ => return Err("devmnt: compound read reply missing"),
        };
        if !matches!(results[3], Msg::Rclunk) {
            return Err("devmnt: compound clunk reply missing");
        }
        Ok(CompoundProbeRead { qid, data, volatility, request_bytes, reply_bytes })
    }

    /// Client checkpoint creation helper: one `Tcompound(Twalk -> Tcreate)`
    /// (a single mutator) on an explicitly chosen client fid.  The separate
    /// `Tstream`/`Twrite` traffic follows on the returned fid/handle.
    pub fn compound_walk_create(
        &self,
        parent_fid: u32,
        walk: &[Vec<u8>],
        name: &[u8],
        perm: u32,
        mode: u8,
    ) -> Result<CompoundCreate> {
        self.compound_walk_create_inner(
            parent_fid,
            walk,
            name,
            perm,
            mode,
            OpenFormat::Ascii,
            0,
        )
    }

    /// As [`Self::compound_walk_create`] under a per-RPC deadline (soft
    /// checkpoint target).
    pub fn compound_walk_create_with_deadline(
        &self,
        parent_fid: u32,
        walk: &[Vec<u8>],
        name: &[u8],
        perm: u32,
        mode: u8,
        deadline_ms: u64,
    ) -> Result<CompoundCreate> {
        self.compound_walk_create_inner(
            parent_fid,
            walk,
            name,
            perm,
            mode,
            OpenFormat::Ascii,
            deadline_ms,
        )
    }

    fn compound_walk_create_inner(
        &self,
        parent_fid: u32,
        walk: &[Vec<u8>],
        name: &[u8],
        perm: u32,
        mode: u8,
        format: OpenFormat,
        deadline_ms: u64,
    ) -> Result<CompoundCreate> {
        if walk.len() > msg::MAXWELEM {
            return Err("devmnt: too many compound walk names");
        }
        if walk.iter().any(|comp| comp.is_empty() || comp.contains(&b'/')) {
            return Err("devmnt: compound walk takes single name components");
        }
        if name.is_empty() || name.contains(&b'/') {
            return Err("devmnt: compound create takes a single name component");
        }
        let newfid = self.alloc_fid()?;
        let ops = [
            Msg::Twalk { fid: parent_fid, newfid, wname: walk.to_vec() },
            Msg::Tcreate { fid: newfid, name: name.to_vec(), perm, mode },
        ];
        let (completed, status, results, volatility, _, _) =
            self.compound_exchange(&ops, deadline_ms, format, false)?;
        if completed != 2
            || status != 0
            || results.len() != 2
            || !matches!(results[0], Msg::Rwalk { .. })
        {
            if status != 0 {
                let _ = self.clunk(newfid);
            }
            return Err("devmnt: compound walk-create failed");
        }
        let (qid, iounit_raw) = match results[1] {
            Msg::Rcreate { qid, iounit } => (qid, iounit),
            _ => return Err("devmnt: compound create reply missing"),
        };
        let cap = self.rpc_data_cap() as u32;
        let iounit = if iounit_raw == 0 || iounit_raw > cap { cap } else { iounit_raw };
        if let Some(value) = volatility {
            if let Some(volatility) = &self.volatility {
                volatility.set_fid_lease(newfid, value.class, value.lease_gen, value.granted_mode);
            }
        }
        if let Some(volatility) = &self.volatility {
            volatility.note_fid(newfid, qid.path);
        }
        {
            let node = LockNode::new();
            self.open_formats.lock(&node).insert(newfid, format);
        }
        let handle = self
            .sealed_handles
            .as_ref()
            .and_then(|handles| handles.handle(newfid))
            .or_else(|| self.local_ext_shared.as_ref().and_then(|shared| shared.compound_handle(newfid)))
            .unwrap_or([0u8; 8]);
        Ok(CompoundCreate { fid: newfid, qid, iounit, handle })
    }

    /// Two-step helper: `Tcompound(Walk -> Create)` followed by a separate
    /// `Tstream` write on the returned fid/handle.
    pub fn create_then_stream(
        &self,
        parent_fid: u32,
        walk: &[Vec<u8>],
        name: &[u8],
        perm: u32,
        mode: u8,
        stream_id: u32,
        data: &[u8],
    ) -> Result<CompoundCreate> {
        let created = self.compound_walk_create(parent_fid, walk, name, perm, mode)?;
        self.stream_open(created.fid, stream_id, msg::STREAM_OPEN_WRITE)?;
        let written = match self.stream_write(created.fid, stream_id, 0, data) {
            Ok(written) => written,
            Err(err) => {
                let _ = self.stream_fin(created.fid, stream_id);
                return Err(err);
            }
        };
        let _ = self.stream_fin(created.fid, stream_id);
        if written as usize != data.len() {
            return Err("devmnt: short compound stream write");
        }
        Ok(created)
    }

    /// Two-step helper: `Tcompound(Walk -> Create)` followed by a separate
    /// `Twrite` on the returned fid.
    pub fn create_then_write(
        &self,
        parent_fid: u32,
        walk: &[Vec<u8>],
        name: &[u8],
        perm: u32,
        mode: u8,
        offset: u64,
        data: &[u8],
    ) -> Result<CompoundCreate> {
        let created = self.compound_walk_create(parent_fid, walk, name, perm, mode)?;
        let written = self.write(created.fid, offset, data)?;
        if written as usize != data.len() {
            return Err("devmnt: short compound write");
        }
        Ok(created)
    }

    /// One Tread RPC (donor mntrdwr's inner loop): the CHAN-level read
    /// clamps count to the era's per-RPC bound; the reply's count must
    /// exactly cover the message body (convM2S's exact-size check) and is
    /// clamped to the request (the donor's silent clamp).
    pub fn read(&self, fid: u32, off: u64, count: u32) -> Result<Vec<u8>> {
        if count > 0 && self.stream_marked(fid) {
            if let Some(id) = self.auto_stream_id(fid, false, msg::STREAM_OPEN_READ)? {
                return self.stream_read(fid, id, off, count);
            }
        }
        if let Some(volatility) = &self.volatility {
            if let Some(data) = volatility.cached(fid, off, count) {
                return Ok(data);
            }
        }
        let data = self.read_uncached(fid, off, count, true)?;
        if let Some(volatility) = &self.volatility {
            volatility.store(fid, off, &data);
        }
        Ok(data)
    }

    /// One Tread RPC that neither consults the lease cache nor pumps a due
    /// re-key: the sealed exec ingress stages a whole image under one
    /// generation and lets the registration-time pump cut over.
    /// P4A worker-context refetch helper: read the recovery page over the
    /// authenticated mount and validate its canonical digest.  Refuses to run
    /// in trap context (no network RPC) and fails closed on transient short
    /// reads or digest mismatch.
    pub fn refetch_recovery_page(
        &self,
        fid: u32,
        info: &crate::pager_bridge::PageRecoveryInfo,
    ) -> Result<[u8; crate::chan::PAGE_LEN]> {
        if crate::pager_bridge::in_trap_context() {
            return Err("devmnt: recovery refetch must not run in trap context");
        }
        let valid = info.metadata.valid_len as usize;
        if !(1..=crate::chan::PAGE_LEN).contains(&valid) {
            return Err("devmnt: recovery valid_len out of range");
        }
        if info.metadata.retry_count > crate::pager_bridge::MAX_PAGER_RETRIES {
            return Err("devmnt: recovery retry bound exhausted");
        }
        let data = self.read_quiet(fid, info.metadata.file_offset, valid as u32)?;
        if data.len() != valid {
            return Err("devmnt: recovery refetch returned a short page");
        }
        let mut page = [0u8; crate::chan::PAGE_LEN];
        page[..valid].copy_from_slice(&data);
        if let Some(expected) = info.digest {
            let actual = crypto::mac::blake3_hash(&page);
            let mut acc = 0u8;
            for i in 0..32 {
                acc |= actual[i] ^ expected[i];
            }
            if acc != 0 {
                page.fill(0);
                return Err("devmnt: recovery refetch digest mismatch");
            }
        }
        Ok(page)
    }

    pub fn read_quiet(&self, fid: u32, off: u64, count: u32) -> Result<Vec<u8>> {
        self.read_uncached(fid, off, count, false)
    }

    fn read_uncached(&self, fid: u32, off: u64, count: u32, allow_rekey: bool) -> Result<Vec<u8>> {
        let count = if self.sealed_transport.is_some() {
            count.min(self.sealed_capacity(fid, RREAD))
        } else {
            count
        };
        let tag = self.alloc_tag();
        let mut body = Vec::new();
        pw32(&mut body, fid);
        pw64(&mut body, off);
        pw32(&mut body, count);
        let msg = tmsg(TREAD, tag, &body);
        let reply = if allow_rekey {
            self.rpc(&msg, RREAD, tag)?
        } else {
            let reply = self.transact_raw_quiet(&msg, tag)?;
            Self::check_reply(&reply, RREAD, tag)?;
            reply
        };
        let mut cur = RepCur::new(&reply[7..]);
        let rcount = cur.u32()? as usize;
        let remaining = cur.b.len() - cur.p;
        if rcount != remaining {
            return Err("devmnt: malformed read reply (count/body mismatch)");
        }
        let keep = rcount.min(count as usize);
        let data = cur.bytes(rcount)?.to_vec();
        cur.done()?;
        Ok(data[..keep].to_vec())
    }

    /// One Twrite RPC (donor mntrdwr's write inner loop): count is clamped
    /// by the caller to the era's per-RPC bound; the reply's count is
    /// clamped to the request (the donor's silent clamp).
    pub fn write(&self, fid: u32, off: u64, data: &[u8]) -> Result<u32> {
        if !data.is_empty() && self.stream_marked(fid) {
            if let Some(id) = self.auto_stream_id(fid, true, msg::STREAM_OPEN_WRITE)? {
                return self.stream_write(fid, id, off, data);
            }
        }
        if self.sealed_transport.is_some() && data.len() > self.sealed_capacity(fid, TWRITE) as usize {
            return Err("devmnt: sealed write exceeds msize");
        }
        self.maybe_rekey()?;
        self.service_callbacks()?;
        let guard = if let Some(volatility) = &self.volatility {
            volatility.begin_write(fid)?
        } else {
            None
        };
        if self.burst_enabled() {
            let volatility = self.volatility.as_ref().ok_or("devmnt: burst requires the lease view")?;
            let qid = volatility.qid_of(fid).ok_or("bad fid")?;
            if let Some(reason) = volatility.invalidated_reason(qid) {
                return Err(reason);
            }
            let info = volatility.fid_lease(fid).ok_or("lease fence required")?;
            if info.class != VolatilityClass::Leased
                || info.granted_mode != LEASE_MODE_WRITE
            {
                return Err("lease fence required");
            }
            let client_id = self.client_id();
            if client_id == 0 || info.owner != Some(client_id) {
                return Err("permission denied");
            }
            if info.lease_generation == 0 {
                return Err("stale");
            }
            if data.is_empty() {
                drop(guard);
                return Ok(0);
            }
            let max_record = crate::burst::MAX_RECORD_PAYLOAD.min(
                if self.sealed_transport.is_some() {
                    self.sealed_capacity(fid, TWRITE) as usize
                } else {
                    self.rpc_data_cap()
                },
            );
            if data.len() > max_record {
                return Err("devmnt: burst write exceeds msize");
            }
            let buffer = self.burst_buffer().ok_or("devmnt: burst buffer unavailable")?;
            let identity = LeaseIdentity {
                client_id,
                lease_generation: info.lease_generation,
            };
            buffer
                .append_write(identity, qid, off, data)
                .map_err(BurstError::words)?;
            volatility.wrote(fid, off, data.len());
            drop(guard);
            return Ok(data.len() as u32);
        }
        let tag = self.alloc_tag();
        let mut body = Vec::new();
        pw32(&mut body, fid);
        pw64(&mut body, off);
        pw32(&mut body, data.len() as u32);
        body.extend_from_slice(data);
        let msg = tmsg(TWRITE, tag, &body);
        let reply = self.rpc_opts(&msg, RWRITE, tag, false, false, false)?;
        let mut cur = RepCur::new(&reply[7..]);
        let count = cur.u32()?;
        cur.done()?;
        if let Some(volatility) = &self.volatility {
            volatility.wrote(fid, off, data.len());
        }
        drop(guard);
        Ok(count.min(data.len() as u32))
    }

    /// Open one bulk stream (RFC §6.3.2) and return the receiver's initial
    /// credit window.
    pub fn stream_open(&self, fid: u32, stream_id: u32, flags: u16) -> Result<u32> {
        self.stream_open_at(fid, stream_id, flags, 0)
    }

    /// Re-open `stream_id` at `offset` (the resume path).  The server starts
    /// its committed cursor there, so a re-opened sender continues from the
    /// last byte it had acknowledged.
    pub fn stream_open_at(
        &self,
        fid: u32,
        stream_id: u32,
        flags: u16,
        offset: u64,
    ) -> Result<u32> {
        self.require_multipath_route_if_negotiated()?;
        let open = flags & (crate::chan::msg::STREAM_OPEN_READ | crate::chan::msg::STREAM_OPEN_WRITE);
        if open == 0 {
            return Err("devmnt: a stream open names read or write");
        }
        let (cursor, credit) = self.stream_control(fid, stream_id, open, offset, 0)?;
        if cursor != offset {
            return Err("devmnt: stream open cursor mismatch");
        }
        let node = LockNode::new();
        self.streams
            .lock(&node)
            .insert((fid, stream_id), StreamSend { credit, committed: offset, opened_at: offset, flags });
        Ok(credit)
    }

    /// Send `data` as a run of bounded `Tstream` requests, never exceeding the
    /// granted credit.  `offset` is the buffer's starting file offset; bytes
    /// below the stream's committed cursor are skipped, so a caller can
    /// replay the whole buffer after a drop without duplicating pages.
    pub fn stream_write(&self, fid: u32, stream_id: u32, offset: u64, data: &[u8]) -> Result<u32> {
        let key = (fid, stream_id);
        let end = offset.checked_add(data.len() as u64).ok_or("devmnt: stream write overflow")?;
        let mut written = 0u32;
        loop {
            let state = self.stream_state(key)?;
            if state.flags & msg::STREAM_OPEN_WRITE == 0 {
                return Err("devmnt: stream not writable");
            }
            if state.committed < offset || state.committed > end {
                return Err("devmnt: the stream cursor is outside the write");
            }
            if state.committed == end || written == u32::MAX {
                return Ok(written);
            }
            let start = (state.committed - offset) as usize;
            let remaining = (data.len() - start).min((u32::MAX - written) as usize) as u32;
            match self.stream_write_batch(key, state, &data[start..start + remaining as usize]) {
                Ok((accepted, count)) => {
                    written += accepted;
                    if accepted < count {
                        return Ok(written);
                    }
                }
                Err(_) if written > 0 => return Ok(written),
                Err(e) => return Err(e),
            }
        }
    }

    fn stream_write_batch(
        &self,
        key: (u32, u32),
        state: StreamSend,
        data: &[u8],
    ) -> Result<(u32, u32)> {
        let (fid, id) = key;
        let (count, window) = self.stream_batch(key, state, TSTREAM, data.len() as u32)?;
        self.maybe_rekey()?;
        self.service_callbacks()?;
        let guard = if let Some(volatility) = &self.volatility {
            volatility.begin_write(fid)?
        } else {
            None
        };
        let (ack, committed) =
            self.stream_data_opts(fid, id, state.committed, count, &data[..count as usize], false)?;
        if !ack.is_empty() || committed <= state.committed || committed - state.committed > count as u64 {
            return Err("devmnt: invalid stream write acknowledgement");
        }
        let accepted = (committed - state.committed) as u32;
        let credit = self.credit_for(id, window - accepted);
        self.set_stream_state(key, StreamSend { credit, committed, ..state });
        if let Some(volatility) = &self.volatility {
            volatility.wrote(fid, state.committed, accepted as usize);
        }
        drop(guard);
        Ok((accepted, count))
    }

    /// One DATA reply per call. A short nonempty read is progress, not EOF.
    pub fn stream_read(&self, fid: u32, stream_id: u32, offset: u64, count: u32) -> Result<Vec<u8>> {
        self.require_multipath_route_if_negotiated()?;
        let key = (fid, stream_id);
        let state = self.stream_state(key)?;
        if state.flags & msg::STREAM_OPEN_READ == 0 {
            return Err("devmnt: stream not readable");
        }
        if count == 0 {
            return Ok(Vec::new());
        }
        let (count, window) = self.stream_batch(key, state, RSTREAM, count)?;
        offset.checked_add(count as u64).ok_or("devmnt: stream read overflow")?;
        let (data, cursor) = self.stream_data(fid, stream_id, offset, count, &[])?;
        if data.len() > count as usize {
            return Err("devmnt: stream read exceeds requested count");
        }
        let committed = if state.flags & msg::STREAM_OPEN_WRITE != 0 || data.is_empty() {
            state.committed
        } else {
            offset + data.len() as u64
        };
        let credit = self.credit_for(stream_id, window - data.len() as u32);
        let next = StreamSend { credit, committed, ..state };
        if !next.matches_cursor(cursor) {
            return Err("devmnt: stream read cursor mismatch");
        }
        self.set_stream_state(key, next);
        Ok(data)
    }

    fn stream_batch(
        &self, key: (u32, u32), mut state: StreamSend, typ: u8, remaining: u32,
    ) -> Result<(u32, u32)> {
        let cap = self.sealed_capacity(key.0, typ);
        if cap == 0 {
            return Err("devmnt: msize too small for stream data");
        }
        if state.credit == 0 {
            let (cursor, credit) = self.stream_control(key.0, key.1, msg::STREAM_CREDIT, state.committed, 0)?;
            if credit == 0 || !state.matches_cursor(cursor) {
                return Err("devmnt: invalid stream credit reply");
            }
            state.credit = credit;
            self.set_stream_state(key, state);
        }
        Ok((remaining.min(cap).min(state.credit).min(self.bulk_budget()), state.credit))
    }

    /// Close one stream (`FIN`).
    pub fn stream_fin(&self, fid: u32, stream_id: u32) -> Result<()> {
        self.require_multipath_route_if_negotiated()?;
        self.stream_control(fid, stream_id, crate::chan::msg::STREAM_FIN, 0, 0)?;
        let node = LockNode::new();
        self.streams.lock(&node).remove(&(fid, stream_id));
        if self.auto_read_streams.lock(&node).get(&fid) == Some(&stream_id) {
            self.auto_read_streams.lock(&node).remove(&fid);
        }
        if self.auto_write_streams.lock(&node).get(&fid) == Some(&stream_id) {
            self.auto_write_streams.lock(&node).remove(&fid);
        }
        Ok(())
    }

    /// The last committed byte offset of `stream_id` (0 when unknown).
    pub fn stream_committed(&self, fid: u32, stream_id: u32) -> u64 {
        let node = LockNode::new();
        self.streams
            .lock(&node)
            .get(&(fid, stream_id))
            .map_or(0, |state| state.committed)
    }

    fn stream_state(&self, key: (u32, u32)) -> Result<StreamSend> {
        let node = LockNode::new();
        self.streams
            .lock(&node)
            .get(&key)
            .copied()
            .ok_or("devmnt: stream is not open")
    }

    fn set_stream_state(&self, key: (u32, u32), state: StreamSend) {
        let node = LockNode::new();
        self.streams.lock(&node).insert(key, state);
    }

    fn credit_for(&self, stream_id: u32, fallback: u32) -> u32 {
        self.stream_credit
            .as_ref()
            .and_then(|credit| credit.credit(stream_id))
            .unwrap_or(fallback)
    }

    /// Send one empty-data `Tstream` control frame and return the reply's
    /// credit window and committed cursor.
    fn stream_control(
        &self,
        fid: u32,
        stream_id: u32,
        flags: u16,
        offset: u64,
        count: u32,
    ) -> Result<(u64, u32)> {
        self.require_multipath_route_if_negotiated()?;
        let tag = self.alloc_tag();
        let body = stream_body(fid, stream_id, flags, offset, count, &[]);
        let reply = self.rpc(&tmsg(TSTREAM, tag, &body), RSTREAM, tag)?;
        let (data, committed) = parse_stream_reply(&reply, stream_id)?;
        if !data.is_empty() {
            return Err("devmnt: data in stream control reply");
        }
        let fallback = if self.stream_credit.is_none() { self.msize } else { 0 };
        Ok((committed, self.credit_for(stream_id, fallback)))
    }

    /// Send one `Tstream` DATA frame; `data` empty means a read request.
    fn stream_data(
        &self,
        fid: u32,
        stream_id: u32,
        offset: u64,
        count: u32,
        data: &[u8],
    ) -> Result<(Vec<u8>, u64)> {
        self.require_multipath_route_if_negotiated()?;
        self.stream_data_opts(fid, stream_id, offset, count, data, true)
    }

    fn stream_data_opts(
        &self,
        fid: u32,
        stream_id: u32,
        offset: u64,
        count: u32,
        data: &[u8],
        allow_services: bool,
    ) -> Result<(Vec<u8>, u64)> {
        self.require_multipath_route_if_negotiated()?;
        if !data.is_empty() && data.len() as u32 != count {
            return Err("devmnt: stream write count does not match the payload");
        }
        let tag = self.alloc_tag();
        let body = stream_body(
            fid,
            stream_id,
            crate::chan::msg::STREAM_DATA,
            offset,
            count,
            data,
        );
        let reply = if allow_services {
            self.rpc(&tmsg(TSTREAM, tag, &body), RSTREAM, tag)?
        } else {
            self.rpc_opts(&tmsg(TSTREAM, tag, &body), RSTREAM, tag, false, false, false)?
        };
        parse_stream_reply(&reply, stream_id)
    }

    /// `Tcreate` carries the full 32-bit permission word (including DMDIR)
    /// and an 8-bit mode (including OTRUNC and ORCLOSE).
    pub fn create(&self, fid: u32, name: &[u8], perm: u32, mode: u8) -> Result<(Qid, u32)> {
        self.create_with_format(fid, name, perm, mode, OpenFormat::Ascii)
    }

    /// Tcreate with the open-time OBIN format marker.
    pub fn create_with_format(
        &self,
        fid: u32,
        name: &[u8],
        perm: u32,
        mode: u8,
        format: OpenFormat,
    ) -> Result<(Qid, u32)> {
        let tag = self.alloc_tag();
        let mut body = Vec::new();
        pw32(&mut body, fid);
        pwstr(&mut body, name);
        pw32(&mut body, perm);
        body.push(mode);
        let msg = tmsg(TCREATE, tag, &body);
        let reply = self.rpc_ext(&msg, RCREATE, tag, format.is_binary())?;
        let mut cur = RepCur::new(&reply[7..]);
        let qid = cur.qid()?;
        let iounit = cur.u32()?;
        cur.done()?;
        // Apply the same single-RPC `iounit` limit as `Topen`.
        let cap = self.rpc_data_cap() as u32;
        let iounit = if iounit == 0 || iounit > cap { cap } else { iounit };
        let node = LockNode::new();
        self.open_formats.lock(&node).insert(fid, format);
        Ok((qid, iounit))
    }

    /// Tstat (donor mntstat): the reply's stat payload (nstat bytes — the
    /// stat(5) image WITH its own 2-byte prefix, whose value must be
    /// nstat-2 — the malformation check).
    pub fn stat(&self, fid: u32) -> Result<Vec<u8>> {
        if self.extended {
            if let Ok((completed, status, results)) = self.compound(&[Msg::Tstat { fid }]) {
                if completed == 1 && status == 0 {
                    if let Some(Msg::Rstat { stat: payload }) = results.into_iter().next() {
                        if payload.len() < 2 {
                            return Err("devmnt: malformed stat reply");
                        }
                        let nstat = payload.len();
                        let inner = u16::from_le_bytes(payload[0..2].try_into().unwrap()) as usize;
                        if inner != nstat - 2 {
                            return Err("devmnt: malformed stat reply (bad inner prefix)");
                        }
                        return Ok(payload);
                    }
                }
            }
        }
        let tag = self.alloc_tag();
        let mut body = Vec::new();
        pw32(&mut body, fid);
        let msg = tmsg(TSTAT, tag, &body);
        let reply = self.rpc(&msg, RSTAT, tag)?;
        let mut cur = RepCur::new(&reply[7..]);
        let nstat = cur.u16()? as usize;
        if nstat < 2 {
            return Err("devmnt: malformed stat reply");
        }
        let payload = cur.bytes(nstat)?;
        // The payload's own prefix must count its remainder (stat(5)
        // self-consistency — a lying server never gets trusted bytes).
        let inner = u16::from_le_bytes(payload[0..2].try_into().unwrap()) as usize;
        if inner != nstat - 2 {
            return Err("devmnt: malformed stat reply (bad inner prefix)");
        }
        let out = payload.to_vec();
        cur.done()?;
        Ok(out)
    }

    /// Tremove (donor mntremove): remove the file the fid names.  9P
    /// clunks the fid server-side whether or not the remove succeeds
    /// (remove(5)), so the caller must never Tclunk it afterwards.
    pub fn remove(&self, fid: u32) -> Result<()> {
        self.finish_auto_streams(fid);
        let tag = self.alloc_tag();
        let mut body = Vec::new();
        pw32(&mut body, fid);
        let msg = tmsg(TREMOVE, tag, &body);
        let reply = self.transact_raw(&msg, tag)?;
        // The fid left the session with that answer, refused or not: its handle
        // goes here, as a clunked fid's does, or the next resume replays a
        // reclaim for a fid the session no longer holds and the rebind fails.
        let node = LockNode::new();
        self.open_formats.lock(&node).remove(&fid);
        if let Some(handles) = &self.sealed_handles {
            handles.forget(fid);
        }
        Self::check_reply(&reply, RREMOVE, tag)?;
        RepCur::new(&reply[7..]).done()?;
        Ok(())
    }

    /// Twstat (donor mntwstat): `stat` is a whole stat(5) record, its own
    /// size prefix included.  Unlike Tremove the fid stays live.
    pub fn wstat(&self, fid: u32, stat: &[u8]) -> Result<()> {
        if stat.len() > u16::MAX as usize || 13 + stat.len() > self.msize as usize {
            return Err("devmnt: wstat record exceeds msize");
        }
        let tag = self.alloc_tag();
        let mut body = Vec::new();
        pw32(&mut body, fid);
        pwstr(&mut body, stat);
        let msg = tmsg(TWSTAT, tag, &body);
        let reply = self.rpc(&msg, RWSTAT, tag)?;
        RepCur::new(&reply[7..]).done()?;
        Ok(())
    }

    /// Tclunk (donor mntclunk): release the fid server-side.  Under
    /// `FEAT_BURST_FENCED_WRITES` a dirty fid or one carrying a sticky
    /// writeback error performs drain + successful `Tsync` first; on
    /// failure no wire `Tclunk` is emitted and the local handle is retained.
    pub fn clunk(&self, fid: u32) -> Result<()> {
        self.finish_auto_streams(fid);
        if self.features & FEAT_BURST_FENCED_WRITES != 0 {
            let needs_barrier = self.volatility.as_ref().is_some_and(|volatility| {
                volatility.has_dirty(fid) || volatility.sticky_writeback_error(fid).is_some()
            }) || self.burst_has_pending_for_fid(fid);
            if needs_barrier {
                self.sync_barrier(fid, None, &[])?;
            }
        }
        let tag = self.alloc_tag();
        let mut body = Vec::new();
        pw32(&mut body, fid);
        let msg = tmsg(TCLUNK, tag, &body);
        let reply = self.rpc(&msg, RCLUNK, tag)?;
        RepCur::new(&reply[7..]).done()?;
        let node = LockNode::new();
        self.open_formats.lock(&node).remove(&fid);
        if let Some(handles) = &self.sealed_handles {
            handles.forget(fid);
        }
        Ok(())
    }

    /// Tclunk without pumping a due re-key: the sealed exec closes its own
    /// chan before registering the pagers that the cutover must drain.
    pub fn clunk_quiet(&self, fid: u32) -> Result<()> {
        if self.features & FEAT_BURST_FENCED_WRITES != 0 {
            let needs_barrier = self.volatility.as_ref().is_some_and(|volatility| {
                volatility.has_dirty(fid) || volatility.sticky_writeback_error(fid).is_some()
            }) || self.burst_has_pending_for_fid(fid);
            if needs_barrier {
                self.sync_barrier(fid, None, &[])?;
            }
        }
        let tag = self.alloc_tag();
        let mut body = Vec::new();
        pw32(&mut body, fid);
        let msg = tmsg(TCLUNK, tag, &body);
        let reply = self.transact_raw_quiet(&msg, tag)?;
        Self::check_reply(&reply, RCLUNK, tag)?;
        RepCur::new(&reply[7..]).done()?;
        let node = LockNode::new();
        self.open_formats.lock(&node).remove(&fid);
        if let Some(handles) = &self.sealed_handles {
            handles.forget(fid);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// The Chan-wrapping device ops (namec.rs's DEV_MNT legs + the syscalls)
// ---------------------------------------------------------------------------

/// Per-RPC data budget after reserving header space.
fn rpc_data_cap(msize: u32) -> usize {
    (msize.min(TRANSPORT_MSG_MAX) - IOHDRSZ) as usize
}

/// Identify a mount for unmount by its session. A service chan dup may
/// predate negotiation, so also check the session shared by the pipe end.
pub fn session_of(c: &Chan) -> Option<Arc<Mnt>> {
    if let Some(mnt) = c.mnt_session() {
        return Some(mnt);
    }
    if c.dev == DEV_PIPE
        && let Some(pipe) = &c.pipe
    {
        return crate::devpipe::shared_mnt_session(pipe, c.qid.path);
    }
    None
}


/// Re-negotiate a local extended session with an explicit feature offer on
/// the same connection after the initial legacy `Tversion`.  A classic
/// 9P2000 server never reaches this path; the server resets the session
/// (no fids are attached during `fversion`), so only the feature mask and
/// the local extended state change.
fn upgrade_local_features(mnt: &mut Mnt, offer: FeatureMask) -> Result<()> {
    let msize = mnt.msize;
    let mut body = Vec::new();
    msg::encode_body(
        &Msg::Tversion {
            msize,
            version: VERSION_AEAD_LOCAL.to_vec(),
            feature_mask: Some(offer),
        },
        &mut body,
    )
    .map_err(|_| "devmnt: malformed Tversion")?;
    let tversion = tmsg(TVERSION, NOTAG, &body);
    {
        let mut writer = mnt.io_w.enter().ok_or("devmnt: busy during feature upgrade")?;
        let w = writer.0.write_msg(&tversion)? as usize;
        if w != tversion.len() {
            return Err("devmnt: short write on the 9P connection");
        }
    }
    let rversion = {
        let mut reader = mnt.io_r.enter().ok_or("devmnt: busy during feature upgrade")?;
        let mut partial = PartialFrame::default();
        Mnt::frame_one(&mut reader, msize, 0, &mut partial)?.frame
    };
    Mnt::check_reply(&rversion, RVERSION, NOTAG)?;
    let (reply_msize, version, server_mask) =
        match msg::decode_body(wire::RVERSION, &rversion[7..]) {
            Ok(Msg::Rversion { msize, version, feature_mask, .. }) => {
                (msize, version, feature_mask.unwrap_or(0))
            }
            _ => return Err("devmnt: malformed Rversion"),
        };
    if version != VERSION_AEAD_LOCAL {
        return Err("devmnt: bad 9P version returned from server");
    }
    if reply_msize > msize {
        return Err("devmnt: server tried to increase msize in fversion");
    }
    if !(MSIZE_MIN..=MSIZE_MAX).contains(&reply_msize) {
        return Err("devmnt: nonsense msize in fversion");
    }
    let negotiated = crate::features::negotiate(offer, server_mask);
    mnt.features = negotiated;
    if let Some(shared) = &mnt.local_ext_shared {
        shared.features.store(negotiated, Ordering::Relaxed);
    }
    mnt.msize = reply_msize;
    Ok(())
}

/// sys_fversion's helper (donor sysfversion): negotiate over the fd's chan
/// and park the session on it.  Idempotent on an established session (the
/// donor's c->mux replay: answers from the stored negotiation).  `out` is
/// the caller's version buffer (EMPTY = no write-back, the donor's
/// returnlen==0); returns the version string's length.
pub fn fversion(chan: &mut Chan, offer: u32, out: &mut [u8]) -> Result<u64> {
    // `devsrv::open` returns a value dup. Reuse the pipe end's session
    // across opens so a second mount cannot restart fid allocation at 1
    // on a wire where the server still holds the first mount's fids.
    if chan.mnt.is_none() && chan.dev == DEV_PIPE && let Some(pipe) = &chan.pipe {
        if let Some(mnt) = crate::devpipe::shared_mnt_session(pipe, chan.qid.path) {
            chan.mnt = Some(mnt);
        }
    }
    if let Some(mnt) = &chan.mnt {
        // Reuse the negotiated version without sending another Tversion.
        let version = mnt.version();
        if !out.is_empty() {
            if out.len() < version.len() {
                return Err("fversion: version buffer too small");
            }
            out[..version.len()].copy_from_slice(&version);
        }
        return Ok(version.len() as u64);
    }
    // All three stream devices support `ChanIo`; only pipes share the
    // session by endpoint.
    if chan.dev != DEV_PIPE && chan.dev != DEV_SSL && chan.dev != DEV_IP {
        return Err("fversion: fd is not a 9P-capable connection");
    }
    if chan.mode & OMASK != ORDWR {
        return Err("fversion: fd is not open for read+write");
    }
    // The session's io chans: TWO dups (one per direction — a parked
    // reader and an active writer must hold separate Chan handles).
    // Open-end counts bump per dup (the session holds live references
    // even after the fd closes; the mount must outlive them — boot's
    // fd closes at init's closefds).
    let io_r = ChanIo { chan: chan.dup() };
    let io_w = ChanIo { chan: chan.dup() };
    let mut mnt = Mnt::negotiate_local(Box::new(io_r), Box::new(io_w), offer)?;
    if mnt.version() == VERSION_AEAD_LOCAL {
        upgrade_local_features(&mut mnt, FEAT_BURST_FENCED_WRITES)?;
    }
    let mnt = Arc::new(mnt);
    #[cfg(not(test))]
    register_idle_mnt(&mnt);
    if let Some(pipe) = &chan.pipe {
        mnt.set_debug_pipe(pipe);
        crate::devpipe::set_shared_mnt_session(pipe, chan.qid.path, mnt.clone());
    }
    let version = mnt.version();
    if !out.is_empty() {
        if out.len() < version.len() {
            return Err("fversion: version buffer too small");
        }
        out[..version.len()].copy_from_slice(&version);
    }
    let len = version.len() as u64;
    chan.mnt = Some(mnt);
    Ok(len)
}

/// Why a bootstrap exchange failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MntAuthError {
    /// The factotum RPC answered an error.
    Factotum(&'static str),
    /// A frame or an exchange message was malformed.
    Protocol,
    /// The exchange finished without a session secret.
    NoSecret,
}

/// The factotum RPC seam the bootstrap driver reads the Noise secret from.
pub trait FactotumRpcChan {
    /// Bind the verified export grant from this exchange before releasing its reply.
    fn certify_export(&mut self, _export: &mut crate::exportfs::ExportSession)
        -> core::result::Result<(), MntAuthError> {
        Err(MntAuthError::Protocol)
    }

    /// Send one `rpc` payload and return the reply (the `ok ` prefix removed).
    fn rpc(&mut self, request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError>;
    /// Begin the authenticated exchange for `role`; returns the first
    /// outbound message (empty for a responder).  The fixed-seam mocks
    /// keep the default; the live adapter runs `start proto=noise_ik role=... profile=...`.
    fn begin(&mut self, _role: crate::chan::transport::Role) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(Vec::new())
    }
    /// Consume the peer's exchange message and return this side's next
    /// outbound message (empty when the exchange is complete).
    fn exchange(&mut self, _inbound: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(Vec::new())
    }
    /// The 32-byte session secret the exchange produced.
    fn session_secret(&mut self) -> core::result::Result<crypto::key::Key, MntAuthError>;
    /// The peer node id the exchange authenticated (the `done` tail).
    fn peer_node(&mut self) -> Option<[u8; 16]> {
        None
    }
    /// The capability token the exchange produced (the `done` tail).
    fn cap_token(&mut self) -> Option<[u8; 32]> {
        None
    }
}

/// Handle one peer re-key marker on a sealed mount.
///
/// The peer's marker retires this end's receive direction.  Before the
/// transport scrubs that generation's RX keys, the drain materializes every
/// still-sealed `BulkPage` frame staged under those keys, so a page that was
/// received but never faulted is not lost to the cutover.
pub fn on_peer_rekey_marker(
    session: &mut Session,
    mount_id: u16,
    exchange: &mut dyn SessionExchange,
    incoming: crate::chan::transport::RekeyIncoming<'_>,
    now: u64,
) -> core::result::Result<Vec<Vec<u8>>, crate::chan::transport::Closed> {
    session.rekey_step_with_drain(exchange, Some(incoming), now, &mut |generation, keys| {
        crate::pager_bridge::drain_mount_generation(mount_id, generation, keys)
            .map(|_| ())
            .map_err(|_| crate::chan::transport::Closed)
    })
}

/// The live re-key pump a sealed `Mnt` drives when its send counter reaches
/// the threshold.  The sealed adapter owns both raw halves, so the pump can
/// exchange the control packets without the plain `Mnt` seeing them.
pub trait RekeyPump: Send + Sync {    /// True when this session's send counter has reached the threshold and
    /// no exchange is already in flight.
    fn due(&self) -> bool;
    /// Drive the exchange and its two cutovers to completion.  Ordinary
    /// replies read while the exchange is in flight are handed to
    /// `on_plain` (the `Mnt` tag router), never dropped.
    fn pump(&self, msize: u32, on_plain: &mut dyn FnMut(Vec<u8>)) -> Result<()>;
    /// Authenticated extensions for the most recent plain frame handed to
    /// `on_plain`, when the adapter carries them.
    fn take_extensions(&self) -> Option<chan_tlv::WireExtensions> {
        None
    }
}

/// The transport's re-key seam backed by a live factotum RPC.  One
/// instance spans one exchange; the client calls it at `Rauth` and `Rread`,
/// the server at `Twrite`.
pub(crate) struct FactotumExchange<'a> {
    rpc: &'a mut dyn FactotumRpcChan,
    role: Role,
    client_started: bool,
}

impl<'a> FactotumExchange<'a> {
    pub(crate) fn new(rpc: &'a mut dyn FactotumRpcChan, role: Role) -> Self {
        Self { rpc, role, client_started: false }
    }
}

impl SessionExchange for FactotumExchange<'_> {
    fn step(&mut self, incoming: &[u8], out: &mut Vec<u8>) -> crate::Result<ExchangeStep> {
        let fail = |_| "mesh: factotum rekey refused";
        match self.role {
            Role::Client => {
                if !self.client_started {
                    self.client_started = true;
                    let msg1 = self.rpc.begin(Role::Client).map_err(fail)?;
                    out.extend_from_slice(&msg1);
                    Ok(ExchangeStep::Continue)
                } else {
                    self.rpc.exchange(incoming).map_err(fail)?;
                    let secret = self.rpc.session_secret().map_err(fail)?;
                    Ok(ExchangeStep::Done(secret))
                }
            }
            Role::Server => {
                self.rpc.begin(Role::Server).map_err(fail)?;
                let msg2 = self.rpc.exchange(incoming).map_err(fail)?;
                let secret = self.rpc.session_secret().map_err(fail)?;
                out.extend_from_slice(&msg2);
                Ok(ExchangeStep::Done(secret))
            }
        }
    }
}

/// The client half of the `9P2000.aead` bootstrap.
///
/// The exact `Rversion` bytes are absorbed into the plain transcript, with
/// the optional trailing `epoch[2]` read as 0 when absent. The
/// caller then absorbs the afid exchange and calls [`Self::finish`].
pub struct ClientBootstrapDriver {
    handshake: Handshake,
    epoch: u16,
    msize: u32,
    feature_mask: FeatureMask,
}

impl ClientBootstrapDriver {
    /// A fresh client driver for the offered msize.
    pub fn new(role: crate::chan::transport::Role, config: crate::chan::transport::TransportConfig) -> Self {
        ClientBootstrapDriver {
            handshake: Handshake::new(role, config),
            epoch: 0,
            msize: config.msize,
            feature_mask: 0,
        }
    }

    /// Absorb one cleartext frame; an `Rversion` reads its exact 0/2/6-byte tail.
    pub fn absorb(&mut self, frame: &[u8]) {
        self.handshake.absorb_plain(frame);
        if frame.get(4) == Some(&crate::chan::wire::RVERSION) && frame.len() >= 7 {
            if let Ok(Msg::Rversion {
                msize,
                epoch,
                feature_mask,
                ..
            }) = msg::decode_body(crate::chan::wire::RVERSION, &frame[7..])
            {
                self.msize = msize;
                self.handshake.limit_msize(msize);
                self.epoch = epoch.unwrap_or(0);
                self.feature_mask = feature_mask.unwrap_or(0);
            }
        }
    }

    /// The epoch the server named, or 0 for a legacy `Rversion`.
    pub fn epoch(&self) -> u16 {
        self.epoch
    }

    /// The negotiated msize.
    pub fn msize(&self) -> u32 {
        self.msize
    }

    /// The feature mask the server returned (zero for a legacy `Rversion`).
    pub fn negotiated_features(&self) -> FeatureMask {
        self.feature_mask
    }

    /// Alias for [`Self::negotiated_features`].
    pub fn feature_mask(&self) -> FeatureMask {
        self.feature_mask
    }

    /// Finish into a sealed session with the exchange's secret.
    pub fn finish(&mut self, secret: crypto::key::Key) -> Session {
        let mut session = self.handshake.finish(secret);
        session.set_features(self.feature_mask);
        session
    }
}

/// The kernel tick's non-allocating `Session::poll(now)` hook.
///
/// The registered functions are plain `fn(u64)` pointers, so the tick path
/// allocates nothing and holds no lock across I/O.
static SESSION_POLLERS: Lock<Vec<fn(u64)>> = Lock::new("mntpoll", Vec::new());

/// Sessions that should be pumped for asynchronous callbacks while the
/// application is idle.
static IDLE_CLIENTS: Lock<Vec<Weak<Mnt>>> = Lock::new("mntidle", Vec::new());

/// Kernel-process worker entry for idle session pumping.  The timer tick must
/// stay allocation-free; this runs `poll_sessions` in ordinary process context.
pub fn session_poller_entry() -> ! {
    loop {
        let _ = poll_sessions(crate::clock::now_ms());
        let _ = crate::kproc::sleep_ms(1);
    }
}

/// Register an idle-pumped mount; `false` when it is already registered.
pub fn register_idle_mnt(mnt: &Arc<Mnt>) -> bool {
    let node = LockNode::new();
    let mut list = IDLE_CLIENTS.lock(&node);
    list.retain(|weak| weak.strong_count() > 0);
    if list
        .iter()
        .any(|weak| weak.upgrade().is_some_and(|existing| Arc::ptr_eq(&existing, mnt)))
    {
        return false;
    }
    list.push(Arc::downgrade(mnt));
    true
}

pub fn debug_mount_snapshots() -> Vec<MntDebugSnapshot> {
    let clients: Vec<Arc<Mnt>> = {
        let node = LockNode::new();
        IDLE_CLIENTS.lock(&node).iter().filter_map(Weak::upgrade).collect()
    };
    clients.iter().map(|mnt| mnt.debug_snapshot()).collect()
}

/// Register a session poller; `false` when it is already registered.
pub fn register_session_poller(poll: fn(u64)) -> bool {
    let node = LockNode::new();
    let mut list = SESSION_POLLERS.lock(&node);
    if list.contains(&poll) {
        return false;
    }
    list.push(poll);
    true
}

/// Drive every registered session's `poll(now)`, every armed reclaim window,
/// and every live idle mount's callback pump; returns the number of pollers
/// and callbacks serviced (swept tables included).
pub fn poll_sessions(now_ms: u64) -> usize {
    let reclaimed = crate::fid::poll_reclaims(now_ms);
    let polls: Vec<fn(u64)> = {
        let node = LockNode::new();
        let list = SESSION_POLLERS.lock(&node);
        list.clone()
    };
    for poll in polls.iter() {
        poll(now_ms);
    }
    let clients: Vec<Arc<Mnt>> = {
        let node = LockNode::new();
        let mut list = IDLE_CLIENTS.lock(&node);
        list.retain(|weak| weak.strong_count() > 0);
        list.iter().filter_map(Weak::upgrade).collect()
    };
    let mut serviced = 0usize;
    for mnt in clients {
        serviced += mnt.poll_idle_callbacks();
    }
    polls.len() + reclaimed + serviced
}

/// sys_mount's attach (donor mntattach via bindmount): attach the session's
/// tree root and return the mount-root chan (DEV_MNT, fresh fid, the
/// server's root qid).  The caller sets the path (the mount target's) and
/// inserts it into the pgrp mount table.  The fid is Arc'd.  The mapped user
/// is the protected session's authenticated user when present, otherwise the
/// current process user; there is no default identity.
pub fn attach(mnt: &Arc<Mnt>, aname: &[u8]) -> Result<Chan> {
    let user = attach_user(mnt)?;
    attach_as(mnt, &user, aname)
}

/// The explicit mapped user for an attach: the protected session's bound
/// user, or the current process user for an unprotected plain session.
pub(crate) fn attach_user(mnt: &Arc<Mnt>) -> Result<Vec<u8>> {
    match mnt.session_user() {
        Some(user) => Ok(user),
        None => current_attach_user(),
    }
}

#[cfg(not(test))]
fn current_attach_user() -> Result<Vec<u8>> {
    crate::devcons::current_user()
}

#[cfg(test)]
fn current_attach_user() -> Result<Vec<u8>> {
    crate::devcons::tests::install_user_hooks_once();
    let user = crate::devcons::current_user()?;
    if !user.is_empty()
        && user != b"none"
        && user != b"root"
        && user != b"."
        && user != b".."
        && !user.contains(&b'/')
        && !user.contains(&0)
    {
        return Ok(user);
    }
    Ok(b"testuser".to_vec())
}

/// Attach as an explicit mapped user.  A protected session may only attach
/// as its authenticated user.
pub fn attach_as(mnt: &Arc<Mnt>, user: &[u8], aname: &[u8]) -> Result<Chan> {
    if let Some(owner) = mnt.session_user()
        && owner != user
    {
        return Err("devmnt: attach user does not match the session user");
    }
    if user.is_empty()
        || matches!(user, b"none" | b"root" | b"." | b"..")
        || user.contains(&b'/')
        || user.contains(&0)
    {
        return Err("devmnt: invalid mapped attach user");
    }
    #[cfg(not(test))]
    register_idle_mnt(mnt);
    let (fid, qid) = mnt.attach(user, aname)?;
    let mut c = Chan::new(DEV_MNT, qid, 0);
    c.mnt = Some(mnt.clone());
    c.mnt_fid = Some(Arc::new(fid));
    c.devno = mnt.id;
    Ok(c)
}

/// The DEV_MNT walk leg (namec's dev_walk): Twalk to a fresh fid.
pub fn walk(c: &Chan, name: &[u8]) -> core::result::Result<Chan, Words> {
    walk_with_deadline(c, name, 0)
}

/// The bounded DEV_MNT walk leg: the union's per-probe soft deadline tightens
/// the session's own read timeout for this RPC alone.
pub fn walk_with_deadline(
    c: &Chan,
    name: &[u8],
    deadline_ms: u64,
) -> core::result::Result<Chan, Words> {
    let Some(mnt) = &c.mnt else {
        return Err(Words::from("devmnt: walk of a non-mount chan"));
    };
    let Some(fid) = &c.mnt_fid else {
        return Err(Words::from("devmnt: walk of an fid-less chan"));
    };
    if c.qid.typ & QTDIR == 0 {
        return Err(Words::from("devmnt: walk of a non-directory"));
    }
    let (newfid, qid) = mnt.walk_with_deadline(**fid, name, deadline_ms)?;
    let mut nc = Chan::new(DEV_MNT, qid, 0);
    nc.mnt = Some(mnt.clone());
    nc.mnt_fid = Some(Arc::new(newfid));
    nc.devno = mnt.id;
    nc.untrusted_wire = c.untrusted_wire;
    nc.export_reattached = c.export_reattached;
    nc.path = c.path.clone();
    nc.path.push(b'/');
    nc.path.extend_from_slice(name);
    Ok(nc)
}

/// The DEV_MNT fid-clone leg: namec's mount-point redirects clone
/// the mount TABLE's chan onto a fresh fid (Mnt::clone_fid — the zero-name
/// Twalk) instead of bare-dup'ing it, so a redirect's open+close lifecycle
/// never touches the table's server-side fid (a bare dup let ls's close
/// Tclunk the table's fid, and every
/// later walk from it Rerror'd).
pub fn clone_chan(c: &Chan) -> Result<Chan> {
    let Some(mnt) = &c.mnt else { return Err("devmnt: clone of a non-mount chan") };
    let Some(fid) = &c.mnt_fid else {
        return Err("devmnt: clone of an fid-less chan");
    };
    let newfid = mnt.clone_fid(**fid)?;
    let mut nc = Chan::new(DEV_MNT, c.qid, c.mode);
    nc.mnt = Some(mnt.clone());
    nc.mnt_fid = Some(Arc::new(newfid));
    nc.devno = mnt.id;
    nc.untrusted_wire = c.untrusted_wire;
    nc.export_reattached = c.export_reattached;
    nc.path = c.path.clone();
    Ok(nc)
}

/// The DEV_MNT open leg (namec's open_chan): Topen; directory opens are
/// OREAD-only (the donor namec discipline); OTRUNC/ORCLOSE ride the wire
/// byte for the server to answer (paqfs refuses both — Erdonly).
/// The open SHARES the walked fid's Arc (the donor's
/// open-doesn't-realloc shape) — the walked chan and the opened chan are
/// two refs on ONE server-side fid, and the last ref's close dispatches
/// the Tclunk.
pub fn open(c: &Chan, mode: u32) -> Result<Chan> {
    let Some(mnt) = &c.mnt else { return Err("devmnt: open of a non-mount chan") };
    let Some(fid) = &c.mnt_fid else {
        return Err("devmnt: open of an fid-less chan");
    };
    let access = mode & OMASK;
    if c.qid.typ & QTDIR != 0 && access != OREAD {
        return Err("devmnt: directory opens OREAD only");
    }
    let format = OpenFormat::from_open_mode(mode);
    if format.is_binary() && c.qid.typ & QTDIR != 0 {
        return Err("devmnt: binary format applies to files only");
    }
    let (qid, iounit) = mnt.open_with_format(**fid, (mode & 0xff) as u8, format)?;
    let mut nc = Chan::new(DEV_MNT, qid, format.apply_open_mode(access));
    nc.mnt = Some(mnt.clone());
    nc.mnt_fid = c.mnt_fid.clone();
    nc.devno = mnt.id;
    nc.untrusted_wire = c.untrusted_wire;
    nc.export_reattached = c.export_reattached;
    nc.path = c.path.clone();
    // Expose the clamped `iounit` through `#d/Nctl` so libdraw can size
    // its buffer without splitting a draw message across RPCs.
    nc.iounit = iounit;
    Ok(nc)
}

/// The DEV_MNT read leg (sys_pread): chunked Treads (donor mntrdwr — stop
/// on a short reply or a full buffer); u64::MAX offset uses + advances the
/// chan's streaming offset (the pread convention).
pub fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    let Some(mnt) = &c.mnt else { return Err("devmnt: read of a non-mount chan") };
    let Some(fid) = &c.mnt_fid else {
        return Err("devmnt: read of an fid-less chan");
    };
    let cap = mnt.rpc_data_cap();
    let mut off = if offset == u64::MAX { c.offset } else { offset };
    let mut done = 0usize;
    // Do-while, the write loop's donor-faithful shape (mntrdwr runs at
    // least one rpc — a zero-length request is a real protocol event).
    loop {
        let want = (buf.len() - done).min(cap);
        let data = mnt.read(**fid, off, want as u32)?;
        let n = data.len();
        buf[done..done + n].copy_from_slice(&data);
        off += n as u64;
        done += n;
        if n < want || done == buf.len() {
            // a short reply = EOF (the donor break); done == len covers
            // the zero-length first pass.
            break;
        }
    }
    if offset == u64::MAX {
        c.offset += done as u64;
    }
    Ok(done as u64)
}

/// The DEV_MNT write leg (sys_pwrite): chunked Twrites (donor mntrdwr —
/// the read leg's mirror); u64::MAX offset uses + advances the chan's
/// streaming offset (the pwrite convention). The server enforces write
/// permissions, including read-only filesystems such as paqfs.
pub fn write(c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64> {
    let Some(mnt) = &c.mnt else { return Err("devmnt: write of a non-mount chan") };
    let Some(fid) = &c.mnt_fid else {
        return Err("devmnt: write of an fid-less chan");
    };
    let cap = mnt.rpc_data_cap();
    let mut off = if offset == u64::MAX { c.offset } else { offset };
    let mut done = 0usize;
    // The donor mntrdwr is a do-while: AT LEAST ONE rpc goes out even
    // for a ZERO-LENGTH write (request.count = 0) — the server OBSERVES
    // the empty write and some devices carry semantics on exactly that
    // event (drawterm's devmouse Qcursor: n < 72 is the ARROW RESET —
    // libdraw `setcursor(nil)` writes 0 bytes).
    loop {
        let take = (buf.len() - done).min(cap);
        let wrote = mnt.write(**fid, off, &buf[done..done + take])? as usize;
        off += wrote as u64;
        done += wrote;
        if wrote < take || done == buf.len() {
            // a short reply = the server's fill point; done == len
            // covers the zero-length case (0 == 0 on the first pass).
            break;
        }
    }
    if offset == u64::MAX {
        c.offset += done as u64;
    }
    Ok(done as u64)
}

/// Checkpoint segment creation on a DEV_MNT target: `Tcompound(Walk -> Create)`
/// (Walk clones the parent directory into a fresh fid, then Create) and
/// returns the created open chan.  The caller writes via a separate
/// `Tstream`/`Twrite`; Create and Write are never combined.
pub fn create_compound_with_deadline(
    c: &Chan,
    name: &[u8],
    mode: u32,
    perm: u32,
    deadline_ms: u64,
) -> Result<Chan> {
    let Some(mnt) = &c.mnt else {
        return Err("devmnt: create of a non-mount chan");
    };
    let Some(fid) = &c.mnt_fid else {
        return Err("devmnt: create of an fid-less chan");
    };
    if c.qid.typ & QTDIR == 0 {
        return Err("devmnt: create under a non-directory");
    }
    let format = OpenFormat::from_open_mode(mode);
    let created = mnt.compound_walk_create_inner(
        **fid,
        &[],
        name,
        perm,
        (mode & 0xff) as u8,
        format,
        deadline_ms,
    )?;
    let mut nc = Chan::new(DEV_MNT, created.qid, format.apply_open_mode(mode & OMASK));
    nc.mnt = Some(mnt.clone());
    nc.mnt_fid = Some(Arc::new(created.fid));
    nc.devno = mnt.id;
    nc.untrusted_wire = c.untrusted_wire;
    nc.export_reattached = c.export_reattached;
    nc.path = c.path.clone();
    nc.path.push(b'/');
    nc.path.extend_from_slice(name);
    nc.iounit = created.iounit;
    Ok(nc)
}

/// As [`create_compound_with_deadline`] with the session's default deadline.
pub fn create_compound(c: &Chan, name: &[u8], mode: u32, perm: u32) -> Result<Chan> {
    create_compound_with_deadline(c, name, mode, perm, 0)
}

/// The DEV_MNT create leg (namec's create_chan): Tcreate TRANSFORMS the
/// fid it is handed (fcall.h), so the create rides a clone of the
/// parent's fid and the created chan owns the clone; the parent's fid
/// stays a directory fid.
pub fn create(c: &Chan, name: &[u8], mode: u32, perm: u32) -> Result<Chan> {
    let Some(mnt) = &c.mnt else { return Err("devmnt: create of a non-mount chan") };
    let Some(fid) = &c.mnt_fid else {
        return Err("devmnt: create of an fid-less chan")
    };
    if c.qid.typ & QTDIR == 0 {
        return Err("devmnt: create under a non-directory");
    }
    // Tcreate TRANSFORMS the fid it is handed (fcall.h: on success the
    // fid represents the created file) — so the create rides a CLONE,
    // and the parent's fid (the Arc the walked chan shares) stays a
    // directory fid (the donor mntcreate's clone-then-create shape).
    let newfid = mnt.clone_fid(**fid)?;
    let format = OpenFormat::from_open_mode(mode);
    let (qid, iounit) =
        match mnt.create_with_format(newfid, name, perm, (mode & 0xff) as u8, format) {
        Ok(v) => v,
        Err(msg) => {
            // The clone never became a file — clunk it best-effort so a
            // create the server refuses does not leak the fid
            // server-side. `create_chan_union` routinely tries several members.
            if let Err(cmsg) = mnt.clunk(newfid) {
                println!("devmnt: clunk of failed-create fid {newfid} failed: {cmsg}");
            }
            return Err(msg);
        }
    };
    let mut nc = Chan::new(DEV_MNT, qid, format.apply_open_mode(mode & OMASK));
    nc.mnt = Some(mnt.clone());
    nc.mnt_fid = Some(Arc::new(newfid));
    nc.devno = mnt.id;
    nc.untrusted_wire = c.untrusted_wire;
    nc.export_reattached = c.export_reattached;
    nc.path = c.path.clone();
    nc.path.push(b'/');
    nc.path.extend_from_slice(name);
    // The donor's iounit leg for creates too (mntopencreate serves both
    // open and create — see open()'s note): the created chan carries the
    // clamped reply iounit.
    nc.iounit = iounit;
    Ok(nc)
}

/// The DEV_MNT stat leg (sys_stat/sys_fstat): Tstat, the donor mntstat's
/// truncation shape (a tight buffer gets just the count prefix).
pub fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    let Some(mnt) = &c.mnt else { return Err("devmnt: stat of a non-mount chan") };
    let Some(fid) = &c.mnt_fid else {
        return Err("devmnt: stat of an fid-less chan");
    };
    let payload = mnt.stat(**fid)?;
    if payload.len() > sb.len() {
        // The donor mntstat truncation: the count prefix alone.
        if sb.len() < 2 {
            return Err("devmnt: stat buffer too small");
        }
        let n = (payload.len() - 2) as u16;
        sb[0..2].copy_from_slice(&n.to_le_bytes());
        return Ok(2);
    }
    sb[..payload.len()].copy_from_slice(&payload);
    Ok(payload.len() as u64)
}

/// The DEV_MNT remove leg (namec::remove_chan, sysremove's
/// c->dev->remove): Tremove the file the walked chan names.  Tremove
/// consumes the fid it is handed (remove(5): the fid is clunked even
/// when the remove fails), but the walked chan's fid Arc is still owned
/// by the chan and close_chan's clunk_if_last Tclunks it after the
/// remove — so the remove rides a CLONE of the fid (create's
/// clone-then-transform shape) and the chan's own fid lifecycle stays
/// untouched.  The donor instead marks the chan dead after mntremove
/// (c->type = 0); r9's close dispatch has no such mark.  The clone
/// walk needs an unopened fid, which is what sysremove's namec yields
/// (the ORCLOSE close path never reaches here: devmnt's ORCLOSE rides
/// the Topen/Tcreate mode byte and the server removes at Tclunk).
pub fn remove(c: &Chan) -> Result<()> {
    let Some(mnt) = &c.mnt else { return Err("devmnt: remove of a non-mount chan") };
    let Some(fid) = &c.mnt_fid else {
        return Err("devmnt: remove of an fid-less chan");
    };
    let newfid = mnt.clone_fid(**fid)?;
    mnt.remove(newfid)
}

/// The DEV_MNT wstat leg (namec::wstat_chan): Twstat on the chan's own
/// fid, which wstat(5) leaves live for close_chan to Tclunk.
pub fn wstat(c: &Chan, stat: &[u8]) -> Result<()> {
    let Some(mnt) = &c.mnt else { return Err("devmnt: wstat of a non-mount chan") };
    let Some(fid) = &c.mnt_fid else {
        return Err("devmnt: wstat of an fid-less chan");
    };
    mnt.wstat(**fid, stat)
}

/// The DEV_MNT close dispatch (namec::close_chan): Tclunk, best-effort —
/// a failure logs and swallows (the donor's cclose never fails).
pub fn clunk(c: &Chan) {
    let Some(mnt) = &c.mnt else { return };
    let Some(fid) = &c.mnt_fid else { return };
    if let Err(msg) = mnt.clunk(**fid) {
        println!("devmnt: clunk of fid {} failed: {msg}", fid);
    }
}

/// Tclunk ONLY when
/// this chan is the fid's LAST live reference (Arc::strong_count == 1).
/// Open shares the walked fid's Arc and dup clones it, so every close
/// dispatch that is not the last ref skips — a value copy's
/// double-Tclunk divergence is impossible by construction (paqfs's rclunk
/// no-op semantics stop being load-bearing).  Walked-but-never-opened
/// chans hold fids too: namec's close arm and walk sweep call this
/// REGARDLESS of copen.  Best-effort like clunk: a failure logs and
/// swallows.
pub fn clunk_if_last(c: &Chan) {
    let Some(fid) = &c.mnt_fid else { return };
    if Arc::strong_count(fid) != 1 {
        return;
    }
    clunk(c);
}

/// The sealed transport of a mounted chan (None for a plain mount).
pub fn sealed_transport(c: &Chan) -> Option<Arc<dyn SealedTransport>> {
    c.mnt.as_ref()?.sealed_transport()
}

/// The 9P session a mounted chan carries.
pub fn mnt_of(c: &Chan) -> Option<Arc<Mnt>> {
    c.mnt.clone()
}

/// Close an exec-open mount chan without pumping a due re-key (the pager
/// registration in `exec_replace` runs the cutover, so the drain sees every
/// staged page).
pub fn clunk_exec(c: &mut Chan) {
    let Some(fid) = c.mnt_fid.take() else { return };
    if Arc::strong_count(&fid) != 1 {
        return;
    }
    if let Some(mnt) = &c.mnt
        && let Err(msg) = mnt.clunk_quiet(*fid)
    {
        println!("devmnt: clunk of fid {} failed: {msg}", *fid);
    }
}

/// Read exactly up to `dst.len()` bytes at `off` through ordinary reads
/// (the Metadata path; never staged).
pub fn pread(c: &Chan, off: u64, dst: &mut [u8]) -> Result<usize> {
    pread_inner(c, off, dst, false)
}

/// [`pread`] without consulting the lease cache or pumping a due re-key.
pub fn pread_quiet(c: &Chan, off: u64, dst: &mut [u8]) -> Result<usize> {
    pread_inner(c, off, dst, true)
}

fn pread_inner(c: &Chan, off: u64, dst: &mut [u8], quiet: bool) -> Result<usize> {
    let Some(mnt) = &c.mnt else { return Err("devmnt: read of a non-mount chan") };
    let Some(fid) = &c.mnt_fid else {
        return Err("devmnt: read of an fid-less chan");
    };
    let rpc_cap = mnt.rpc_data_cap();
    let mut got = 0usize;
    while got < dst.len() {
        let want = (dst.len() - got).min(rpc_cap);
        let data = if quiet {
            mnt.read_quiet(**fid, off + got as u64, want as u32)?
        } else {
            mnt.read(**fid, off + got as u64, want as u32)?
        };
        if data.is_empty() {
            break;
        }
        let n = data.len().min(dst.len() - got);
        dst[got..got + n].copy_from_slice(&data[..n]);
        got += n;
        if !quiet && data.len() < want {
            break;
        }
    }
    Ok(got)
}

/// Append ordinary reads from `at` to `end` (or EOF) into `out`.
fn read_extend(
    mnt: &Mnt,
    fid: u32,
    out: &mut Vec<u8>,
    mut at: u64,
    end: Option<u64>,
    cap: usize,
    quiet: bool,
) -> Result<u64> {
    let rpc_cap = mnt.rpc_data_cap();
    loop {
        if let Some(end) = end
            && at >= end
        {
            return Ok(at);
        }
        // An exact-cap image still needs a one-byte EOF probe.
        let rpc_cap = rpc_cap.min(cap.saturating_sub(out.len()).saturating_add(1));
        let room = end.map_or(rpc_cap, |end| (end - at).min(rpc_cap as u64) as usize);
        let want = room.max(1);
        let data = if quiet {
            mnt.read_quiet(fid, at, want as u32)?
        } else {
            mnt.read(fid, at, want as u32)?
        };
        if data.is_empty() {
            return Ok(at);
        }
        if out.len() + data.len() > cap {
            return Err("devmnt: file too large to stage for exec");
        }
        out.extend_from_slice(&data);
        at += data.len() as u64;
        if !quiet && data.len() < want {
            return Ok(at);
        }
    }
}

/// Read the whole mounted file except the page-aligned `holes`, which stay
/// zeroed (their bytes arrive sealed through [`read_sealed_pages`]).
pub fn read_all_except(c: &Chan, cap: usize, holes: &[(u64, u64)]) -> Result<Vec<u8>> {
    read_all_except_inner(c, cap, holes, false)
}

/// [`read_all_except`] under one generation: no lease cache, no re-key pump.
pub fn read_all_except_quiet(c: &Chan, cap: usize, holes: &[(u64, u64)]) -> Result<Vec<u8>> {
    read_all_except_inner(c, cap, holes, true)
}

fn read_all_except_inner(
    c: &Chan,
    cap: usize,
    holes: &[(u64, u64)],
    quiet: bool,
) -> Result<Vec<u8>> {
    let Some(mnt) = &c.mnt else { return Err("devmnt: read of a non-mount chan") };
    let Some(fid) = &c.mnt_fid else {
        return Err("devmnt: read of an fid-less chan");
    };
    let mut out = Vec::new();
    let mut at = 0u64;
    for &(start, end) in holes {
        if end < start || start < at {
            return Err("devmnt: exec page holes are not ascending");
        }
        at = read_extend(mnt, **fid, &mut out, at, Some(start), cap, quiet)?;
        if at < start {
            return Err("devmnt: a sealed page starts past EOF");
        }
        let end = usize::try_from(end).map_err(|_| "devmnt: page hole overflows")?;
        if end > cap {
            return Err("devmnt: file too large to stage for exec");
        }
        if out.len() < end {
            out.resize(end, 0);
        }
        at = end as u64;
    }
    read_extend(mnt, **fid, &mut out, at, None, cap, quiet)?;
    Ok(out)
}

/// Stage `page_count` whole pages at `file_off` into `pager` through
/// page-aligned BulkPage `Rread`s, without decrypting them on RX.
///
/// The last packet's `StagedBulk` is returned (its
/// `data_len` is the true byte count, which detects a short final page).
pub fn read_sealed_pages(
    c: &Chan,
    file_off: u64,
    page_count: u32,
    pager: Arc<dyn BulkPagePager>,
) -> Result<StagedBulk> {
    let Some(mnt) = &c.mnt else { return Err("devmnt: read of a non-mount chan") };
    let Some(fid) = &c.mnt_fid else {
        return Err("devmnt: read of an fid-less chan");
    };
    file_off.checked_add(page_count as u64 * crate::chan::PAGE_LEN as u64)
        .ok_or("devmnt: sealed offset overflow")?;
    let mut page = 0;
    while page < page_count {
        let staged = mnt.read_sealed_batch(
            **fid,
            file_off + page as u64 * crate::chan::PAGE_LEN as u64,
            page as usize,
            page_count - page,
            Arc::clone(&pager),
        )?;
        page += staged.pages as u32;
        if page == page_count {
            return Ok(staged);
        }
    }
    Err("devmnt: no sealed pages requested")
}

/// sys_exec's byte source for a mounted binary:
/// read the WHOLE file eagerly (syscall context — RPCs block by design;
/// the trap-context pager must never RPC).  Bounded by `cap` (loud error,
/// never an unbounded read off an untrusted server).  Reads may
/// reach cap+1 bytes so an EXACTLY-cap file terminates via the empty-read
/// EOF arm (a top-of-loop `out.len() >= cap` check would error it
/// without ever attempting the final read); only a byte past the cap is
/// "too large".
pub fn read_all(c: &Chan, cap: usize) -> Result<Vec<u8>> {
    let Some(mnt) = &c.mnt else { return Err("devmnt: read of a non-mount chan") };
    let Some(fid) = &c.mnt_fid else {
        return Err("devmnt: read of an fid-less chan");
    };
    let rpc_cap = mnt.rpc_data_cap();
    let mut out = Vec::new();
    loop {
        // want is always ≥ 1 here: out.len() ≤ cap (a larger length
        // errored below), so cap + 1 - out.len() ≥ 1.
        let want = rpc_cap.min(cap + 1 - out.len());
        let data = mnt.read(**fid, out.len() as u64, want as u32)?;
        if data.is_empty() {
            break; // EOF — the file fits within the cap
        }
        out.extend_from_slice(&data);
        if out.len() > cap {
            return Err("devmnt: file too large to stage for exec");
        }
        if data.len() < want {
            break; // a short reply = EOF
        }
    }
    Ok(out)
}

/// Chunk size for non-contiguous mounted exec staging (avoids multi-MiB
/// contiguous kernel-heap allocations when staging large binaries like rustc).
pub const EXEC_CHUNK_BYTES: usize = 64 * 1024;

/// Mounted executable bytes staged in fixed-size chunks.
pub struct StagedExecBytes {
    chunks: Vec<Vec<u8>>,
    len: usize,
}

impl StagedExecBytes {
    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn read_at(&self, file_off: u64, dst: &mut [u8]) -> usize {
        if file_off >= self.len as u64 || dst.is_empty() {
            return 0;
        }
        let mut pos = file_off as usize;
        let want = (self.len - pos).min(dst.len());
        let mut done = 0;
        while done < want {
            let chunk_idx = pos / EXEC_CHUNK_BYTES;
            let off = pos % EXEC_CHUNK_BYTES;
            let chunk = &self.chunks[chunk_idx];
            let take = (chunk.len() - off).min(want - done);
            dst[done..done + take].copy_from_slice(&chunk[off..off + take]);
            pos += take;
            done += take;
        }
        done
    }

    pub fn content_hash(&self) -> u32 {
        let mut hash: u32 = 0x811c_9dc5;
        for chunk in &self.chunks {
            for &byte in chunk {
                hash ^= byte as u32;
                hash = hash.wrapping_mul(0x0100_0193);
            }
        }
        hash
    }
}

/// Like [`read_all`], but stores bytes in `EXEC_CHUNK_BYTES` chunks so large
/// mounted binaries never require a single contiguous kernel-heap allocation.
pub fn read_all_chunked(c: &Chan, cap: usize) -> Result<StagedExecBytes> {
    let Some(mnt) = &c.mnt else { return Err("devmnt: read of a non-mount chan") };
    let Some(fid) = &c.mnt_fid else {
        return Err("devmnt: read of an fid-less chan");
    };
    let rpc_cap = mnt.rpc_data_cap();
    let mut chunks: Vec<Vec<u8>> = Vec::new();
    let mut len: usize = 0;
    loop {
        let want = rpc_cap.min(cap + 1 - len);
        let data = mnt.read(**fid, len as u64, want as u32)?;
        if data.is_empty() {
            break;
        }
        if len + data.len() > cap {
            return Err("devmnt: file too large to stage for exec");
        }
        let mut slice = data.as_slice();
        while !slice.is_empty() {
            let need_new = chunks.last().is_none_or(|c| c.len() == EXEC_CHUNK_BYTES);
            if need_new {
                chunks.push(Vec::with_capacity(EXEC_CHUNK_BYTES.min(slice.len().max(4096))));
            }
            let cur = chunks.last_mut().unwrap();
            let space = EXEC_CHUNK_BYTES - cur.len();
            let take = space.min(slice.len());
            cur.extend_from_slice(&slice[..take]);
            slice = &slice[take..];
        }
        len += data.len();
        if data.len() < want {
            break;
        }
    }
    Ok(StagedExecBytes { chunks, len })
}

#[cfg(test)]
mod push_tests {
    use super::*;

    struct NullIo;

    impl MntIo for NullIo {
        fn write_msg(&mut self, _buf: &[u8]) -> Result<u64> {
            Ok(0)
        }
        fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
            Ok(0)
        }
    }

    fn session() -> Mnt {
        Mnt::plain_session(
            MntIoBox(Box::new(NullIo)),
            MntIoBox(Box::new(NullIo)),
            8192,
            crate::chan::VERSION_AEAD.to_vec(),
        )
    }

    struct RecordIo(Arc<std::sync::Mutex<Vec<Vec<u8>>>>);

    impl MntIo for RecordIo {
        fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
            self.0.lock().unwrap().push(buf.to_vec());
            Ok(buf.len() as u64)
        }
        fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
            Ok(0)
        }
    }

    static CONTENTION_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn stream_uses_subpage_credit_and_stops_on_bad_ack_or_stalled_refresh() {
        struct Replies(VecDeque<u8>);
        impl MntIo for Replies {
            fn write_msg(&mut self, _: &[u8]) -> Result<u64> { unreachable!() }

            fn read_some(&mut self, out: &mut [u8]) -> Result<u64> {
                let n = out.len().min(self.0.len());
                for (dst, b) in out.iter_mut().zip(self.0.drain(..n)) {
                    *dst = b;
                }
                Ok(n as u64)
            }
        }
        struct Windows(std::sync::Mutex<VecDeque<u32>>);
        impl StreamCredit for Windows {
            fn credit(&self, _: u32) -> Option<u32> { self.0.lock().unwrap().pop_front() }
        }
        let mut replies = VecDeque::new();
        for (i, cursor) in [0, 3, 3, 8, 8, 8, 20].into_iter().enumerate() {
            let mut body = Vec::new();
            msg::encode_body(&Msg::Rstream { stream_id: 2, chunk_seq: cursor, data: Vec::new() },
                &mut body).unwrap();
            replies.extend(tmsg(RSTREAM, 1 + i as u16, &body));
        }
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let grants = Windows(std::sync::Mutex::new([3, 0, 5, 0, 0, 2].into()));
        let mnt = Mnt::sealed_session(Box::new(Replies(replies)), Box::new(RecordIo(sent.clone())),
            8192, None, Some(Arc::new(grants)), None, None, None);
        mnt.stream_open(1, 2, msg::STREAM_OPEN_WRITE).unwrap();
        assert_eq!(mnt.stream_write(1, 2, 0, b"0123456789").unwrap(), 8);
        assert!(mnt.stream_write(1, 2, 8, b"89").is_err());
        assert_eq!(mnt.stream_committed(1, 2), 8);
        let frames = sent.lock().unwrap();
        assert_eq!(frames.len(), 7);
        assert_eq!(&frames[1][35..], b"012");
        assert_eq!(&frames[3][35..], b"34567");
        assert_eq!(&frames[6][35..], b"89");
        for i in [2, 4, 5] {
            assert_eq!(frames[i][31], msg::STREAM_CREDIT as u8);
        }
    }

    fn park_one_tick() {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    #[test]
    fn a_removed_fid_leaves_the_reclaim_set_whether_or_not_the_remove_succeeds() {
        // A peer that answers the one request it is sent, with the request's tag.
        struct Peer {
            sent: Arc<std::sync::Mutex<Vec<Vec<u8>>>>,
            reply: std::sync::Mutex<Vec<u8>>,
            tagged: std::cell::Cell<bool>,
        }
        impl MntIo for Peer {
            fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
                self.sent.lock().unwrap().push(buf.to_vec());
                Ok(buf.len() as u64)
            }
            fn read_some(&mut self, out: &mut [u8]) -> Result<u64> {
                let request = self.sent.lock().unwrap().last().cloned();
                let Some(request) = request else { return Ok(0) };
                let mut reply = self.reply.lock().unwrap();
                if !self.tagged.replace(true) {
                    reply[5] = request[5];
                    reply[6] = request[6];
                }
                let n = out.len().min(reply.len());
                out[..n].copy_from_slice(&reply[..n]);
                reply.drain(..n);
                Ok(n as u64)
            }
        }
        struct Handles(std::sync::Mutex<Vec<(u32, [u8; 8], [u8; 32])>>);
        impl SealedHandles for Handles {
            fn handle(&self, fid: u32) -> Option<[u8; 8]> {
                self.0.lock().unwrap().iter().find(|entry| entry.0 == fid).map(|entry| entry.1)
            }
            fn token(&self, fid: u32) -> Option<[u8; 32]> {
                self.0.lock().unwrap().iter().find(|entry| entry.0 == fid).map(|entry| entry.2)
            }
            fn set_handle(&self, fid: u32, handle: [u8; 8]) {
                self.0.lock().unwrap().iter_mut().find(|entry| entry.0 == fid).unwrap().1 = handle;
            }
            fn set_token(&self, fid: u32, token: [u8; 32]) {
                let mut handles = self.0.lock().unwrap();
                match handles.iter_mut().find(|entry| entry.0 == fid) {
                    Some(entry) => entry.2 = token,
                    None => handles.push((fid, [0; 8], token)),
                }
            }
            fn refresh_tokens(&self, token: [u8; 32]) {
                for (_, _, held) in self.0.lock().unwrap().iter_mut() {
                    *held = token;
                }
            }
            fn active_fids(&self) -> Vec<u32> {
                self.0.lock().unwrap().iter().map(|entry| entry.0).collect()
            }
            fn forget(&self, fid: u32) {
                self.0.lock().unwrap().retain(|entry| entry.0 != fid);
            }
        }
        let removed = tmsg(RREMOVE, 0, &[]);
        let mut ename = Vec::new();
        msg::encode_body(&Msg::Rerror { ename: b"permission denied".to_vec() }, &mut ename).unwrap();
        let refused = tmsg(RERROR, 0, &ename);
        for reply in [&removed, &refused] {
            let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
            let handles = Arc::new(Handles(std::sync::Mutex::new(vec![
                (4, [7; 8], [9; 32]),
                (5, [8; 8], [9; 32]),
            ])));
            let mnt = Mnt::sealed_session(
                Box::new(Peer {
                    sent: sent.clone(),
                    reply: std::sync::Mutex::new(reply.clone()),
                    tagged: std::cell::Cell::new(false),
                }),
                Box::new(RecordIo(sent.clone())),
                8192,
                None,
                None,
                None,
                Some(handles.clone()),
                None,
            );
            // The answered error is the remove's own: a dropped reply would read differently.
            assert_eq!(
                mnt.remove(4).map_err(|e| e.to_string()),
                if reply[4] == RERROR { Err("permission denied".to_string()) } else { Ok(()) },
                "{reply:?}"
            );
            assert_eq!(mnt.sealed_handle_for_test(4), None);
            assert_eq!(mnt.sealed_handle_for_test(5), Some([8; 8]));
        }
    }

    #[test]
    fn egress_scheduler_sends_control_before_a_queued_bulk_frame() {
        let _serial = CONTENTION_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_contention_hook_for_test(park_one_tick);
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mnt = Arc::new(Mnt::plain_session(
            MntIoBox(Box::new(NullIo)),
            MntIoBox(Box::new(RecordIo(Arc::clone(&order)))),
            8192,
            crate::chan::VERSION_AEAD.to_vec(),
        ));
        let guard = mnt.io_w.enter().expect("the write token starts free");
        let mut bulk = vec![0u8; 7];
        bulk[4] = TSTREAM;
        bulk[5] = 2;
        let mut control = vec![0u8; 7];
        control[4] = TRECLAIM;
        control[5] = 1;
        std::thread::scope(|scope| {
            let sender = Arc::clone(&mnt);
            let msg = bulk.clone();
            scope.spawn(move || sender.send_lane(MeshLane::BulkPage, &msg).expect("bulk send"));
            let sender = Arc::clone(&mnt);
            let msg = control.clone();
            scope.spawn(move || sender.send_lane(MeshLane::Control, &msg).expect("control send"));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while mnt.tx.lock(&LockNode::new()).lanes.pending_mask() != 0b101 {
                assert!(std::time::Instant::now() < deadline, "the two sends never queued");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(mnt.bulk_budget(), 4096);
            drop(guard);
        });
        let order = order.lock().unwrap();
        assert_eq!(order.len(), 2, "both frames crossed the wire");
        assert_eq!(order[0][5], 1, "the Control frame wins the first pop");
        assert_eq!(order[1][5], 2, "the queued BulkPage frame follows");
    }

    #[test]
    fn same_lane_queued_frames_all_drain_without_stranding() {
        let _serial = CONTENTION_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_contention_hook_for_test(std::thread::yield_now);
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mnt = Arc::new(Mnt::plain_session(
            MntIoBox(Box::new(NullIo)),
            MntIoBox(Box::new(RecordIo(Arc::clone(&order)))),
            8192,
            crate::chan::VERSION_AEAD.to_vec(),
        ));
        let guard = mnt.io_w.enter().expect("the write token starts free");
        std::thread::scope(|scope| {
            for tag in 1u8..=3 {
                let sender = Arc::clone(&mnt);
                scope.spawn(move || {
                    let mut msg = vec![0u8; 7];
                    msg[4] = TWALK;
                    msg[5] = tag;
                    sender.send_lane(MeshLane::Metadata, &msg).expect("metadata send");
                });
            }
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while mnt.tx.lock(&LockNode::new()).pending[MeshLane::Metadata as usize].len() < 3 {
                assert!(std::time::Instant::now() < deadline, "the three sends never queued");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            drop(guard);
        });
        let order = order.lock().unwrap();
        let mut tags: Vec<u8> = order.iter().map(|f| f[5]).collect();
        tags.sort_unstable();
        assert_eq!(tags, vec![1, 2, 3], "every queued same-lane frame must reach the wire");
    }

    struct TimeoutIo;

    impl MntIo for TimeoutIo {
        fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
            Ok(buf.len() as u64)
        }
        fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
            Ok(0)
        }
        fn read_deadline(&mut self, _buf: &mut [u8], _timeout_ms: u64) -> Result<u64> {
            Err("devmnt: read deadline expired")
        }
    }

    #[test]
    fn a_read_deadline_wakes_a_silent_peer_instead_of_hanging() {
        let mnt = Mnt::plain_session(
            MntIoBox(Box::new(TimeoutIo)),
            MntIoBox(Box::new(TimeoutIo)),
            8192,
            crate::chan::VERSION_AEAD.to_vec(),
        );
        mnt.set_read_timeout(50);
        assert_eq!(mnt.read_timeout(), 50);
        let err = mnt.read(1, 0, 4096).expect_err("the deadline wakes the reader");
        assert_eq!(err, "devmnt: read deadline expired");
    }

    struct DeadlineRecordIo(Arc<std::sync::Mutex<Vec<u64>>>);

    impl MntIo for DeadlineRecordIo {
        fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
            Ok(buf.len() as u64)
        }
        fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
            Ok(0)
        }
        fn read_deadline(&mut self, _buf: &mut [u8], timeout_ms: u64) -> Result<u64> {
            self.0.lock().unwrap().push(timeout_ms);
            Err("devmnt: read deadline expired")
        }
    }

    #[test]
    fn effective_deadline_keeps_the_tighter_budget() {
        assert_eq!(Mnt::effective_deadline(0, 1000), 1000);
        assert_eq!(Mnt::effective_deadline(5000, 0), 5000);
        assert_eq!(Mnt::effective_deadline(5000, 1000), 1000);
        assert_eq!(Mnt::effective_deadline(1000, 5000), 1000);
        assert_eq!(Mnt::effective_deadline(0, 0), 0);
    }

    struct InterruptIo;

    impl MntIo for InterruptIo {
        fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
            Ok(buf.len() as u64)
        }
        fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
            Ok(0)
        }
        fn read_deadline(&mut self, _buf: &mut [u8], _timeout_ms: u64) -> Result<u64> {
            crate::smp::test_hooks::advance_ticks(25);
            Err("interrupted")
        }
    }

    #[test]
    fn wedge_debug_correlates_a_late_reply_with_its_interrupted_request() {
        let _serial = CONTENTION_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_wedge_debug(true);
        crate::smp::test_hooks::set_ticks(100);
        let mnt = Mnt::plain_session(
            MntIoBox(Box::new(InterruptIo)),
            MntIoBox(Box::new(InterruptIo)),
            8192,
            VERSION9P.to_vec(),
        );
        mnt.set_mount_point(b"/");
        assert_eq!(mnt.read(9, 0, 1), Err("interrupted"));
        let snapshot = mnt.debug_snapshot();
        assert_eq!(snapshot.mount_points, [b"/".to_vec()]);
        assert_eq!(snapshot.read_timeout_ms, 0);
        assert!(snapshot.queue.is_empty());
        assert_eq!(snapshot.abandoned.len(), 1);
        let abandoned = &snapshot.abandoned[0];
        assert_eq!(abandoned.tag, 1);
        assert_eq!(abandoned.request_type, TREAD);
        assert_eq!(abandoned.age_ms, 25);
        assert_eq!(abandoned.effective_timeout_ms, 0);
        assert!(abandoned.send_complete);
        assert_eq!(abandoned.exit, MntSlotExit::Interrupted);
        assert_eq!(abandoned.error, "interrupted");
        assert!(!mnt.route(tmsg(RREAD, 1, &[]), 1), "the late reply stays unowned");

        let slot = Arc::new(MntSlot::new(9, TWRITE, 77, crate::clock::now_ms(), 0));
        mnt.queue.lock(&LockNode::new()).push_back(Arc::clone(&slot));
        let queued = mnt.debug_snapshot();
        assert_eq!(queued.queue.len(), 1);
        assert_eq!(queued.queue[0].owner_pid, 77);
        assert!(!queued.queue[0].send_complete);
        crate::smp::test_hooks::advance_ticks(5);
        mnt.dequeue(&slot, MntSlotExit::SendFailed, "injected send failure");
        let snapshot = mnt.debug_snapshot();
        assert_eq!(snapshot.abandoned[1].owner_pid, 77);
        assert_eq!(snapshot.abandoned[1].request_type, TWRITE);
        assert_eq!(snapshot.abandoned[1].age_ms, 5);
        assert!(!snapshot.abandoned[1].send_complete);
        assert_eq!(snapshot.abandoned[1].exit, MntSlotExit::SendFailed);
        set_wedge_debug(false);
    }

    #[test]
    fn wedge_debug_distinguishes_a_read_timeout_from_an_interrupt() {
        let _serial = CONTENTION_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_wedge_debug(true);
        let mnt = Mnt::plain_session(
            MntIoBox(Box::new(TimeoutIo)),
            MntIoBox(Box::new(TimeoutIo)),
            8192,
            VERSION9P.to_vec(),
        );
        mnt.set_read_timeout(50);
        assert_eq!(mnt.read(1, 0, 4096), Err("devmnt: read deadline expired"));
        let snapshot = mnt.debug_snapshot();
        assert_eq!(snapshot.abandoned.len(), 1);
        assert_eq!(snapshot.abandoned[0].exit, MntSlotExit::ReadTimeout);
        set_wedge_debug(false);
    }

    #[test]
    fn a_per_call_walk_deadline_tightens_without_mutating_the_session() {
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mnt = Mnt::plain_session(
            MntIoBox(Box::new(DeadlineRecordIo(Arc::clone(&seen)))),
            MntIoBox(Box::new(DeadlineRecordIo(Arc::new(std::sync::Mutex::new(Vec::new()))))),
            8192,
            crate::chan::VERSION_AEAD.to_vec(),
        );
        mnt.set_read_timeout(5_000);
        let err = mnt
            .walk_with_deadline(1, b"x", 1_000)
            .expect_err("the per-call deadline wakes the walk");
        assert_eq!(err, "devmnt: read deadline expired");
        assert_eq!(*seen.lock().unwrap(), vec![1_000], "the tighter call budget wins");
        assert_eq!(mnt.read_timeout(), 5_000, "shared session state is untouched");
    }

    #[test]
    fn lease_revoke_callback_flushes_the_range_and_acks_with_its_tag() {
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mut mnt = Mnt::plain_session(
            MntIoBox(Box::new(NullIo)),
            MntIoBox(Box::new(RecordIo(Arc::clone(&order)))),
            8192,
            crate::chan::VERSION_AEAD.to_vec(),
        );
        let volatility = Arc::new(Volatility::new());
        volatility.note_fid(5, 0x1000);
        volatility.set_fid_class(5, 0x40, 1);
        volatility.store(5, 0, &[7u8; 4096]);
        assert!(volatility.cached(5, 0, 4096).is_some());
        mnt.volatility = Some(Arc::clone(&volatility));

        let revoke = Msg::TleaseRevoke {
            qid_path: 0x1000,
            lease_gen: 2,
            target_mode: 2,
            num_blocks: 1,
            block_ranges: [0u8, 0, 0, 0, 1, 0, 0, 0].to_vec(),
        };
        let mut body = Vec::new();
        msg::encode_body(&revoke, &mut body).unwrap();
        let tag = 0x8123u16;
        mnt.route(tmsg(TLEASE_REVOKE, tag, &body), tag);

        assert_eq!(mnt.service_callbacks().unwrap(), 1);
        assert!(volatility.cached(5, 0, 4096).is_none(), "the revoked page is flushed");
        let wrote = order.lock().unwrap();
        assert_eq!(wrote.len(), 1, "exactly one Rlease_ack");
        assert_eq!(wrote[0][4], RLEASE_ACK);
        assert_eq!(u16::from_le_bytes([wrote[0][5], wrote[0][6]]), tag);
    }

    #[test]
    fn a_sync_that_raced_the_revoke_after_a_write_adopts_the_new_generation() {
        // The server revokes a leased fid after a write: its Rwrite is followed
        // by a Tlease_revoke at generation+1.  A client Tsync that arrives
        // before that callback is answered "stale lease generation"; the
        // barrier must wait for the revoke, adopt its generation, and commit.
        struct ServerState {
            frames: std::collections::VecDeque<Vec<u8>>,
            current: Vec<u8>,
            at: usize,
            revoke_pending: bool,
            revoke: Vec<u8>,
            stale_sent: bool,
            sync_generations: Vec<u64>,
            acks: usize,
        }
        struct RevokeRaceServer {
            state: Arc<std::sync::Mutex<ServerState>>,
        }
        impl MntIo for RevokeRaceServer {
            fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
                let mut state = self.state.lock().unwrap();
                let typ = buf[4];
                let tag = u16::from_le_bytes([buf[5], buf[6]]);
                if typ == wire::TSYNC {
                    let generation = u64::from_le_bytes(buf[7..15].try_into().unwrap());
                    state.sync_generations.push(generation);
                    let mut body = Vec::new();
                    if generation == 1 && !state.stale_sent {
                        state.stale_sent = true;
                        msg::encode_body(
                            &Msg::Rerror { ename: b"stale lease generation".to_vec() },
                            &mut body,
                        )
                        .unwrap();
                        state.frames.push_back(tmsg(RERROR, tag, &body));
                        state.revoke_pending = true;
                    } else if generation == 2 {
                        state.frames.push_back(tmsg(wire::RSYNC, tag, &[]));
                    } else {
                        msg::encode_body(
                            &Msg::Rerror { ename: b"invalid lease generation".to_vec() },
                            &mut body,
                        )
                        .unwrap();
                        state.frames.push_back(tmsg(RERROR, tag, &body));
                    }
                } else if typ == RLEASE_ACK {
                    state.acks += 1;
                }
                Ok(buf.len() as u64)
            }
            fn read_some(&mut self, out: &mut [u8]) -> Result<u64> {
                let mut state = self.state.lock().unwrap();
                if state.at >= state.current.len() {
                    state.current.clear();
                    state.at = 0;
                    if let Some(frame) = state.frames.pop_front() {
                        state.current = frame;
                    } else if state.revoke_pending {
                        state.revoke_pending = false;
                        state.current = state.revoke.clone();
                    } else {
                        return Ok(0);
                    }
                }
                let n = out.len().min(state.current.len() - state.at);
                out[..n].copy_from_slice(&state.current[state.at..state.at + n]);
                state.at += n;
                Ok(n as u64)
            }
            fn poll_idle(&mut self) -> Result<bool> {
                let state = self.state.lock().unwrap();
                Ok(!state.frames.is_empty() || state.revoke_pending)
            }
        }

        let revoke = Msg::TleaseRevoke {
            qid_path: 0x1000,
            lease_gen: 2,
            target_mode: 2,
            num_blocks: 1,
            block_ranges: [0u8, 0, 0, 0, 1, 0, 0, 0].to_vec(),
        };
        let mut body = Vec::new();
        msg::encode_body(&revoke, &mut body).unwrap();
        let state = Arc::new(std::sync::Mutex::new(ServerState {
            frames: std::collections::VecDeque::new(),
            current: Vec::new(),
            at: 0,
            revoke_pending: false,
            revoke: tmsg(TLEASE_REVOKE, 0x8123, &body),
            stale_sent: false,
            sync_generations: Vec::new(),
            acks: 0,
        }));
        let mut mnt = Mnt::plain_session(
            MntIoBox(Box::new(RevokeRaceServer { state: Arc::clone(&state) })),
            MntIoBox(Box::new(RevokeRaceServer { state: Arc::clone(&state) })),
            8192,
            crate::chan::VERSION_AEAD.to_vec(),
        );
        mnt.features = crate::features::FEAT_BURST_FENCED_WRITES;
        let volatility = Arc::new(Volatility::new());
        volatility.note_fid(5, 0x1000);
        volatility.set_fid_lease(5, 0x40, 1, crate::lease::LEASE_MODE_WRITE);
        mnt.volatility = Some(Arc::clone(&volatility));

        assert_eq!(mnt.sync(5), Ok(()));
        let state = state.lock().unwrap();
        assert_eq!(state.sync_generations, vec![1, 2, 2], "stale sync, revoke barrier, retry");
        assert_eq!(state.acks, 1, "the revoke is acknowledged once");
        drop(state);
        assert_eq!(volatility.lease_generation(5), Some(2));
    }

    #[test]
    fn malformed_lease_revoke_is_dropped_without_a_false_ack() {
        let order = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mnt = Mnt::plain_session(
            MntIoBox(Box::new(NullIo)),
            MntIoBox(Box::new(RecordIo(Arc::clone(&order)))),
            8192,
            crate::chan::VERSION_AEAD.to_vec(),
        );
        let mut body = Vec::new();
        body.extend_from_slice(&0x1000u64.to_le_bytes());
        body.extend_from_slice(&2u64.to_le_bytes());
        body.push(2);
        body.extend_from_slice(&2u32.to_le_bytes());
        body.extend_from_slice(&[0u8; 4]);
        let tag = 0x8123u16;
        assert!(mnt.route(tmsg(TLEASE_REVOKE, tag, &body), tag));
        assert_eq!(mnt.service_callbacks().unwrap(), 0, "malformed callback is skipped");
        assert!(order.lock().unwrap().is_empty(), "no false Rlease_ack is sent");
        assert_eq!(mnt.pending_callbacks_len(), 0);
    }

    #[test]
    fn server_push_tags_are_queued_not_dropped() {
        let mnt = session();
        let mut callback = vec![0u8; 7];
        callback[4] = crate::chan::wire::TLEASE_REVOKE;
        callback[5] = 0x00;
        callback[6] = 0x80; // tag 0x8000
        assert!(mnt.route(callback.clone(), 0x8000), "a server callback tag routes");
        assert_eq!(mnt.take_callback(), Some(callback), "the callback is delivered intact");
        assert!(mnt.take_callback().is_none());
        assert!(!mnt.route(vec![0u8; 7], 1), "a client tag with no owner is still dropped");
        assert_eq!(mnt.callback_len(), 0);
    }

    /// Client tags
    /// live in `0x0001..=0x7FFF`, server callbacks in `0x8000..=0xFFFE`
    /// and NOTAG is `0xFFFF`.  The allocator must wrap at `0x7FFF` to 1;
    /// a client tag at `0x8000` is queued by `route` as a callback, never
    /// routed to the waiting slot, and the RPC waits forever.
    #[test]
    fn client_tags_stay_below_the_callback_range() {
        let mnt = session();
        let mut tags = Vec::with_capacity(0x8000);
        let mut saw_zero = false;
        let mut first_callback = None;
        for _ in 0..0x8000 {
            let tag = mnt.alloc_tag();
            saw_zero |= tag == 0;
            if tag >= 0x8000 && first_callback.is_none() {
                first_callback = Some(tag);
            }
            tags.push(tag);
        }
        assert!(!saw_zero, "the allocator issued tag 0 (invalid)");
        assert!(
            first_callback.is_none(),
            "the allocator issued {:#06x}, in the 0x8000..=0xFFFF server-callback/NOTAG space",
            first_callback.unwrap_or(0)
        );
        // After 0x7FFB the run climbs through 0x7FFF and wraps to 1.
        assert_eq!(
            &tags[0x7FFB..],
            &[0x7FFC, 0x7FFD, 0x7FFE, 0x7FFF, 0x0001],
            "the allocator wraps 0x7FFF to 1, never into the callback range"
        );
    }

    /// The two spaces never collide: a reply carrying the top client tag
    /// `0x7FFF` reaches its waiting slot, while `0x8000` still queues as
    /// a server callback.
    #[test]
    fn a_client_tag_at_the_top_routes_and_a_callback_tag_queues() {
        let mnt = session();
        let slot = Arc::new(MntSlot::new(0x7FFF, TREAD, 0, 0, 0));
        mnt.queue.lock(&LockNode::new()).push_back(Arc::clone(&slot));
        let mut reply = vec![0u8; 7];
        reply[4] = RREAD;
        reply[5] = 0xFF;
        reply[6] = 0x7F; // tag 0x7FFF
        assert!(mnt.route(reply.clone(), 0x7FFF), "the top client tag routes to its slot");
        assert_eq!(slot.take(), Some(reply), "the 0x7FFF reply lands in the waiting slot");

        let mut callback = vec![0u8; 7];
        callback[4] = crate::chan::wire::TLEASE_REVOKE;
        callback[5] = 0x00;
        callback[6] = 0x80; // tag 0x8000
        assert!(mnt.route(callback.clone(), 0x8000), "0x8000 still queues as a server callback");
        assert_eq!(mnt.take_callback(), Some(callback), "the callback is delivered intact");
        assert_eq!(mnt.callback_len(), 0);
    }

    struct FailSecondWriteIo {
        calls: usize,
        entered_first: Arc<std::sync::Barrier>,
        release_first: Arc<std::sync::Barrier>,
        sent_tags: Arc<std::sync::Mutex<Vec<u8>>>,
    }

    impl MntIo for FailSecondWriteIo {
        fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
            self.calls += 1;
            if self.calls == 1 {
                self.entered_first.wait();
                self.release_first.wait();
                self.sent_tags.lock().unwrap().push(buf[5]);
                return Ok(buf.len() as u64);
            }
            Err("devmnt: injected second write failure")
        }
        fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
            Ok(0)
        }
    }

    #[test]
    fn flush_lanes_attributes_write_error_to_failing_entry_not_prior_sender() {
        let _serial = CONTENTION_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_contention_hook_for_test(std::thread::yield_now);
        let entered_first = Arc::new(std::sync::Barrier::new(2));
        let release_first = Arc::new(std::sync::Barrier::new(2));
        let sent_tags = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mnt = Arc::new(Mnt::plain_session(
            MntIoBox(Box::new(NullIo)),
            MntIoBox(Box::new(FailSecondWriteIo {
                calls: 0,
                entered_first: Arc::clone(&entered_first),
                release_first: Arc::clone(&release_first),
                sent_tags: Arc::clone(&sent_tags),
            })),
            8192,
            crate::chan::VERSION_AEAD.to_vec(),
        ));

        // Sender A enters `io_w` and pauses mid-write on tag 1; while A holds `io_w`,
        // Sender B queues tag 2 (which fails `write_msg` when A drains the next entry).
        let (res_a, res_b) = std::thread::scope(|scope| {
            let mnt_a = Arc::clone(&mnt);
            let h_a = scope.spawn(move || {
                let mut msg = vec![0u8; 7];
                msg[4] = TRECLAIM;
                msg[5] = 1;
                mnt_a.send_lane(MeshLane::Control, &msg)
            });
            entered_first.wait();

            let mnt_b = Arc::clone(&mnt);
            let h_b = scope.spawn(move || {
                let mut msg = vec![0u8; 7];
                msg[4] = TSTREAM;
                msg[5] = 2;
                mnt_b.send_lane(MeshLane::BulkPage, &msg)
            });
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while mnt.tx.lock(&LockNode::new()).pending[MeshLane::BulkPage as usize].is_empty() {
                assert!(std::time::Instant::now() < deadline, "sender B must queue while A writes");
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            release_first.wait();
            (h_a.join().unwrap(), h_b.join().unwrap())
        });

        assert_eq!(*sent_tags.lock().unwrap(), vec![1], "tag 1 was written to the wire");
        assert_eq!(res_a, Ok(()), "sender A whose frame reached the wire must get Ok(())");
        assert_eq!(
            res_b,
            Err("devmnt: injected second write failure"),
            "sender B whose frame failed write_msg must receive the Err"
        );
    }

    #[test]
    fn send_lane_removes_unsent_entry_when_contention_park_has_no_hook() {
        let _serial = CONTENTION_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        {
            let node = LockNode::new();
            *CONTENTION_WAIT.lock(&node) = None;
        }
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mnt = Mnt::plain_session(
            MntIoBox(Box::new(NullIo)),
            MntIoBox(Box::new(RecordIo(Arc::clone(&sent)))),
            8192,
            crate::chan::VERSION_AEAD.to_vec(),
        );
        let guard = mnt.io_w.enter().expect("hold write token");
        let mut rejected = vec![0u8; 7];
        rejected[4] = TWALK;
        rejected[5] = 99;
        assert_eq!(
            mnt.send_lane(MeshLane::Metadata, &rejected),
            Err("devmnt: concurrent rpc this era")
        );
        drop(guard);

        let mut next = vec![0u8; 7];
        next[4] = TWALK;
        next[5] = 7;
        set_contention_hook_for_test(std::thread::yield_now);
        mnt.send_lane(MeshLane::Metadata, &next).expect("subsequent send");
        let tags: Vec<u8> = sent.lock().unwrap().iter().map(|f| f[5]).collect();
        assert_eq!(tags, vec![7], "failed contention send must not linger as an orphan frame");
    }

    #[test]
    fn reader_contention_error_after_send_dequeues_the_rpc() {
        let _serial = CONTENTION_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_wedge_debug(true);
        {
            let node = LockNode::new();
            *CONTENTION_WAIT.lock(&node) = None;
        }
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mnt = Mnt::plain_session(
            MntIoBox(Box::new(NullIo)),
            MntIoBox(Box::new(RecordIo(Arc::clone(&sent)))),
            8192,
            VERSION9P.to_vec(),
        );
        let reader = mnt.io_r.enter().expect("hold the reader token");
        let request = tmsg(TREAD, 7, &[]);
        assert_eq!(
            mnt.transact_raw(&request, 7),
            Err("devmnt: concurrent rpc this era")
        );
        assert_eq!(sent.lock().unwrap().len(), 1, "the complete request reached the wire");
        let queued = mnt.queue.lock(&LockNode::new()).len();
        drop(reader);
        let late_routed = mnt.route(tmsg(RREAD, 7, &[]), 7);
        let snapshot = mnt.debug_snapshot();
        set_contention_hook_for_test(std::thread::yield_now);
        set_wedge_debug(false);
        assert_eq!(queued, 0, "an owner that returned must not leave a live slot");
        assert!(!late_routed, "a late reply must not route into an orphaned slot");
        assert_eq!(snapshot.abandoned.len(), 1);
        assert!(snapshot.abandoned[0].send_complete);
        assert_eq!(snapshot.abandoned[0].exit, MntSlotExit::ReaderContentionFailed);
    }

    #[test]
    fn abandonment_is_published_before_the_queue_lock_is_released() {
        let _serial = CONTENTION_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mnt = Arc::new(session());
        let slot = Arc::new(MntSlot::new(11, TREAD, 88, 0, 0));
        mnt.queue.lock(&LockNode::new()).push_back(Arc::clone(&slot));
        let probe = Arc::clone(&mnt);
        *DEQUEUE_AFTER_REMOVE.lock().unwrap() = Some(Box::new(move || {
            let node = LockNode::new();
            let guard = probe.queue.try_lock(&node);
            assert!(guard.is_none(), "a late reader can pass before the history is published");
        }));
        mnt.dequeue(&slot, MntSlotExit::ReadFailed, "injected read failure");
        *DEQUEUE_AFTER_REMOVE.lock().unwrap() = None;
    }

    #[test]
    fn mount_point_history_is_bounded_and_keeps_the_latest() {
        let mnt = session();
        for index in 0..10 {
            mnt.set_mount_point(format!("/mnt/{index}").as_bytes());
        }
        let snapshot = mnt.debug_snapshot();
        assert_eq!(snapshot.mount_points.len(), 8);
        assert!(snapshot.mount_points.iter().any(|point| point == b"/mnt/9"));
    }

    #[test]
    fn request_deadline_overflow_never_queues_or_sends() {
        let sent = Arc::new(std::sync::Mutex::new(Vec::new()));
        let mnt = Mnt::plain_session(
            MntIoBox(Box::new(NullIo)),
            MntIoBox(Box::new(RecordIo(Arc::clone(&sent)))),
            8192,
            VERSION9P.to_vec(),
        );
        let request = tmsg(TREAD, 9, &[]);
        assert_eq!(
            mnt.transact_raw_with_deadline(&request, 9, u64::MAX),
            Err("devmnt: request deadline overflow")
        );
        assert!(sent.lock().unwrap().is_empty());
        assert!(mnt.queue.lock(&LockNode::new()).is_empty());
    }

    #[test]
    fn staged_exec_bytes_reads_and_hashes_across_chunks() {
        let total = EXEC_CHUNK_BYTES * 2 + 123;
        let flat: Vec<u8> = (0..total).map(|i| (i.wrapping_mul(31) ^ (i >> 7)) as u8).collect();
        let chunks: Vec<Vec<u8>> = flat.chunks(EXEC_CHUNK_BYTES).map(|c| c.to_vec()).collect();
        let staged = StagedExecBytes { chunks, len: flat.len() };

        assert_eq!(staged.len(), flat.len());
        assert!(!staged.is_empty());

        let mut buf = vec![0u8; 4096];
        let off = (EXEC_CHUNK_BYTES - 500) as u64;
        assert_eq!(staged.read_at(off, &mut buf), 4096);
        assert_eq!(&buf[..], &flat[off as usize..off as usize + 4096]);

        let tail_off = (total - 50) as u64;
        assert_eq!(staged.read_at(tail_off, &mut buf), 50);
        assert_eq!(&buf[..50], &flat[tail_off as usize..]);
        assert_eq!(staged.read_at(total as u64, &mut buf), 0);

        let mut expected_hash: u32 = 0x811c_9dc5;
        for &b in &flat {
            expected_hash ^= b as u32;
            expected_hash = expected_hash.wrapping_mul(0x0100_0193);
        }
        assert_eq!(staged.content_hash(), expected_hash);
    }
}

/// A mount's wire stream is a byte stream: a note or a deadline can end a
/// blocking read after the peer has already delivered part of a frame.  The
/// partial bytes are the head of a reply the server will finish sending, so
/// the next reader must resume the frame rather than parse from its middle.
/// A partially written request must likewise be finished before the next
/// frame reaches the wire.
#[cfg(test)]
mod stream_resume_tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    enum RawStep {
        Bytes(Vec<u8>),
        Err(&'static str),
    }

    struct ScriptIo {
        steps: Mutex<VecDeque<RawStep>>,
        sent: Arc<Mutex<Vec<Vec<u8>>>>,
    }

    impl ScriptIo {
        fn new(steps: Vec<RawStep>) -> ScriptIo {
            ScriptIo { steps: Mutex::new(steps.into()), sent: Arc::new(Mutex::new(Vec::new())) }
        }
    }

    impl MntIo for ScriptIo {
        fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
            self.sent.lock().unwrap().push(buf.to_vec());
            Ok(buf.len() as u64)
        }
        fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
            self.read_deadline(buf, 0)
        }
        fn read_deadline(&mut self, buf: &mut [u8], _timeout_ms: u64) -> Result<u64> {
            let mut steps = self.steps.lock().unwrap();
            let Some(step) = steps.front_mut() else { return Ok(0) };
            match step {
                RawStep::Err(e) => {
                    let e = *e;
                    steps.pop_front();
                    Err(e)
                }
                RawStep::Bytes(bytes) => {
                    let n = buf.len().min(bytes.len());
                    buf[..n].copy_from_slice(&bytes[..n]);
                    if n == bytes.len() {
                        steps.pop_front();
                    } else {
                        bytes.drain(..n);
                    }
                    Ok(n as u64)
                }
            }
        }
    }

    struct SinkIo;

    impl MntIo for SinkIo {
        fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
            Ok(buf.len() as u64)
        }
        fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
            Ok(0)
        }
    }

    fn rread_body(data: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(&(data.len() as u32).to_le_bytes());
        body.extend_from_slice(data);
        body
    }

    fn plain_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
        let mut frame = Vec::new();
        frame.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
        frame.push(typ);
        frame.extend_from_slice(&tag.to_le_bytes());
        frame.extend_from_slice(body);
        frame
    }

    fn extended_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
        let header = wire::Header {
            size: (HEADER_LEN + body.len()) as u32,
            typ,
            tag,
            flags: if body.is_empty() { 0 } else { wire::FrameFlags::HAS_PAYLOAD },
            fid_handle: [0; 8],
            seq: 0,
            ext_mask: 0,
            ext_len: 0,
        };
        let mut hdr = [0u8; HEADER_LEN];
        header.encode(&mut hdr);
        let mut frame = hdr.to_vec();
        frame.extend_from_slice(body);
        frame
    }

    #[test]
    fn an_interrupted_extended_read_resumes_the_partial_frame() {
        let first = extended_frame(RREAD, 1, &rread_body(b"first"));
        let second = extended_frame(RREAD, 2, &rread_body(b"second"));
        let split = 10;
        let io = ScriptIo::new(vec![
            RawStep::Bytes(first[..split].to_vec()),
            RawStep::Err("interrupted"),
            RawStep::Bytes(first[split..].to_vec()),
            RawStep::Bytes(second),
        ]);
        let mnt = Mnt::local_ext_session(Box::new(io), Box::new(SinkIo), 8192, 0);
        assert_eq!(mnt.read(1, 0, 4096), Err("interrupted"));
        let data = mnt.read(1, 0, 4096).expect("the next reader resumes the partial frame");
        assert_eq!(data, b"second");
    }

    #[test]
    fn an_interrupted_plain_read_resumes_the_partial_frame() {
        let first = plain_frame(RREAD, 1, &rread_body(b"first"));
        let second = plain_frame(RREAD, 2, &rread_body(b"second"));
        let split = 2;
        let io = ScriptIo::new(vec![
            RawStep::Bytes(first[..split].to_vec()),
            RawStep::Err("interrupted"),
            RawStep::Bytes(first[split..].to_vec()),
            RawStep::Bytes(second),
        ]);
        let mnt = Mnt::plain_session(
            MntIoBox(Box::new(io)),
            MntIoBox(Box::new(SinkIo)),
            8192,
            VERSION9P.to_vec(),
        );
        assert_eq!(mnt.read(1, 0, 4096), Err("interrupted"));
        let data = mnt.read(1, 0, 4096).expect("the next reader resumes the partial frame");
        assert_eq!(data, b"second");
    }

    #[test]
    fn an_extended_reply_over_msize_is_refused_before_the_body_is_read() {
        let mut hdr = [0u8; HEADER_LEN];
        wire::Header {
            size: 100_000,
            typ: RREAD,
            tag: 1,
            flags: 0,
            fid_handle: [0; 8],
            seq: 0,
            ext_mask: 0,
            ext_len: 0,
        }
        .encode(&mut hdr);
        let io = ScriptIo::new(vec![RawStep::Bytes(hdr.to_vec())]);
        let mnt = Mnt::local_ext_session(Box::new(io), Box::new(SinkIo), 8192, 0);
        let err = mnt.read(1, 0, 4096).expect_err("an oversized extended reply is refused");
        assert_eq!(err, "devmnt: extended reply exceeds negotiated msize");
    }

    struct WireServer {
        state: Arc<Mutex<WireState>>,
    }

    struct WireState {
        wire: Vec<u8>,
        reply: Vec<u8>,
        reply_at: usize,
        writes: usize,
    }

    impl MntIo for WireServer {
        fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
            let mut state = self.state.lock().unwrap();
            state.writes += 1;
            // Tversion fits the fresh pipe; later frames meet a pipe with
            // four bytes of room per wake, as a full PIPE_Q_CAP does.
            let take = if state.writes == 1 { buf.len() } else { buf.len().min(4) };
            state.wire.extend_from_slice(&buf[..take]);
            Ok(take as u64)
        }
        fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
            let mut state = self.state.lock().unwrap();
            if state.reply_at >= state.reply.len() {
                return Ok(0);
            }
            let n = buf.len().min(state.reply.len() - state.reply_at);
            buf[..n].copy_from_slice(&state.reply[state.reply_at..state.reply_at + n]);
            state.reply_at += n;
            Ok(n as u64)
        }
    }

    fn wire_server() -> (Arc<Mutex<WireState>>, WireServer) {
        let mut body = Vec::new();
        msg::encode_body(
            &Msg::Rversion {
                msize: 8192,
                version: VERSION_AEAD_LOCAL.to_vec(),
                epoch: None,
                feature_mask: None,
            },
            &mut body,
        )
        .unwrap();
        let reply = plain_frame(RVERSION, NOTAG, &body);
        let state =
            Arc::new(Mutex::new(WireState { wire: Vec::new(), reply, reply_at: 0, writes: 0 }));
        (Arc::clone(&state), WireServer { state })
    }

    struct ReadHalf(Arc<Mutex<WireState>>);

    impl MntIo for ReadHalf {
        fn write_msg(&mut self, _buf: &[u8]) -> Result<u64> {
            Ok(0)
        }
        fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
            let mut state = self.0.lock().unwrap();
            if state.reply_at >= state.reply.len() {
                return Ok(0);
            }
            let n = buf.len().min(state.reply.len() - state.reply_at);
            buf[..n].copy_from_slice(&state.reply[state.reply_at..state.reply_at + n]);
            state.reply_at += n;
            Ok(n as u64)
        }
    }

    #[test]
    fn a_partial_request_write_is_completed_before_the_next_frame() {
        let (state, io) = wire_server();
        let io_r = ReadHalf(Arc::clone(&state));
        let mnt = Mnt::negotiate_local(Box::new(io_r), Box::new(io), 8192)
            .expect("the Tversion fits and the local extended session opens");
        for _ in 0..80 {
            let _ = mnt.read(1, 0, 1);
        }
        let state = state.lock().unwrap();
        let wire = &state.wire;
        // Skip the Tversion frame, then every complete request frame must
        // be whole and in tag order; only the last frame may still be
        // arriving, and even it must start with its own size prefix.
        let tversion_len = u32::from_le_bytes(wire[0..4].try_into().unwrap()) as usize;
        let mut at = tversion_len;
        let mut tags = Vec::new();
        while wire.len() - at >= 4 {
            let size = u32::from_le_bytes(wire[at..at + 4].try_into().unwrap()) as usize;
            assert!(size >= HEADER_LEN + 7, "a request frame must be a whole extended frame");
            if wire.len() - at < size {
                break;
            }
            assert_eq!(wire[at + 4], TREAD, "only Tread requests were sent");
            let tag = u16::from_le_bytes(wire[at + 5..at + 7].try_into().unwrap());
            tags.push(tag);
            at += size;
        }
        assert!(tags.len() >= 2, "at least two request frames must have reached the wire");
        assert!(tags.windows(2).all(|w| w[0] < w[1]), "whole frames reach the wire in order");
    }
}
