//! Cleartext 9P translation gateway (RFC §§9.2 and 10).
//!
//! A peer that offers `9P2000`, `9P2000.u`, `9P2000.e` or `9P2000.L` is
//! served the same base operation set as the sealed responder, but every
//! frame passes through two pre-allocated, non-pageable kernel bounce
//! frames.  A frame is copied into the ingress bounce, decoded there, its
//! reply encoded into the egress bounce, and both are released the same
//! way: `zeroize` the whole frame, then run the architecture's cache-line
//! clean/invalidate hook (RFC §9.2's cross-domain sanitization).
//!
//! The gateway marks every chan it hands out with
//! [`Chan::untrusted_wire`](crate::dat::Chan::untrusted_wire); a process
//! that took `rfork(RFNOLEGACY)` is refused by `namec`'s walk, open, bind
//! and mount paths.
//!
//! `#[forbid(unsafe_code)]`: the cache instructions live in the arch
//! crates behind [`set_cache_clean_hook`].

#![forbid(unsafe_code)]

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use zeroize::Zeroize;

use crate::chan::msg::{self, Msg};
use crate::chan::wire;
use crate::dat::{Chan, DEV_IP, DEV_SSL, Qid};
use crate::exportfs::{ExportVfs, dispatch_base};
use crate::mcslock::{Lock, LockNode};

/// The largest lenient frame the legacy gateway accepts, matching the
/// transport's default `msize` plus envelope headroom.
const BOUNCE_CAP: usize = 8192 + 184;

/// Minimum negotiated `msize` so every base 9P header and `Rerror` fits.
const MSIZE_MIN: u32 = 256;

/// The arch cache-clean hook: `(address, length)` of a released bounce
/// frame.  Unregistered (host tests) is a no-op.
static CACHE_CLEAN: Lock<Option<fn(usize, usize)>> = Lock::new("legacycache", None);

/// How many bounce releases have run the cache hook — a monotonic counter
/// so the pins can prove the hook is wired, not merely registered.
static CLEAN_CALLS: AtomicU64 = AtomicU64::new(0);

/// Register the architecture's cache-line clean/invalidate routine.
pub fn set_cache_clean_hook(hook: fn(usize, usize)) {
    let node = LockNode::new();
    *CACHE_CLEAN.lock(&node) = Some(hook);
}

/// How many bounce releases have called the cache hook.
pub fn cache_clean_count() -> u64 {
    CLEAN_CALLS.load(Ordering::Relaxed)
}

fn clean_cache(addr: usize, len: usize) {
    let node = LockNode::new();
    let hook = *CACHE_CLEAN.lock(&node);
    drop(node);
    CLEAN_CALLS.fetch_add(1, Ordering::Relaxed);
    if let Some(hook) = hook {
        hook(addr, len);
    }
}

/// A pre-allocated, non-pageable bounce frame.  The kernel heap is not
/// pageable (only file-backed cache pages are evicted), so a retained
/// `Vec<u8>` is the non-pageable carrier this era has.
pub struct BounceFrame {
    bytes: Vec<u8>,
    scrubs: u64,
}

impl BounceFrame {
    /// A zeroed frame of `capacity` bytes.
    pub fn new(capacity: usize) -> BounceFrame {
        BounceFrame { bytes: vec![0u8; capacity], scrubs: 0 }
    }

    /// The frame's capacity in bytes.
    pub fn capacity(&self) -> usize {
        self.bytes.len()
    }

    /// Copy `src` into the frame.
    pub fn load(&mut self, src: &[u8]) {
        assert!(src.len() <= self.bytes.len(), "legacy bounce frame overflow");
        self.bytes[..src.len()].copy_from_slice(src);
    }

    /// The copied bytes, for the duration of one decode/encode.
    pub fn as_slice(&self, len: usize) -> &[u8] {
        &self.bytes[..len]
    }

    /// Zero the whole frame, then clean/invalidate its cache lines.
    pub fn scrub(&mut self) {
        self.bytes.as_mut_slice().zeroize();
        clean_cache(self.bytes.as_ptr() as usize, self.bytes.len());
        self.scrubs += 1;
    }

    /// Whether every byte is zero.
    pub fn is_scrubbed(&self) -> bool {
        self.bytes.iter().all(|b| *b == 0)
    }

    /// How many scrub/release cycles this frame has run.
    pub fn scrubs(&self) -> u64 {
        self.scrubs
    }
}

static BOUNCE_POOL: Lock<Vec<BounceFrame>> = Lock::new("legacypool", Vec::new());

/// Pre-allocate `count` bounce frames for the gateway (boot-time call; a
/// second call only tops the pool up).
pub fn reserve_bounces(count: usize) {
    let node = LockNode::new();
    let mut pool = BOUNCE_POOL.lock(&node);
    while pool.len() < count {
        pool.push(BounceFrame::new(BOUNCE_CAP));
    }
}

fn take_bounce() -> BounceFrame {
    let node = LockNode::new();
    let mut pool = BOUNCE_POOL.lock(&node);
    pool.pop().unwrap_or_else(|| BounceFrame::new(BOUNCE_CAP))
}

fn return_bounce(mut frame: BounceFrame) {
    frame.scrub();
    let node = LockNode::new();
    let mut pool = BOUNCE_POOL.lock(&node);
    if pool.len() < 4 {
        pool.push(frame);
    }
}

/// The four cleartext dialects the gateway accepts (RFC §10.1).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LegacyDialect {
    /// `9P2000`.
    P9p2000,
    /// `9P2000.u`.
    P9p2000u,
    /// `9P2000.e`.
    P9p2000e,
    /// `9P2000.L`.
    P9p2000L,
}

impl LegacyDialect {
    /// The dialect named by a `Tversion` string, or `None`.
    pub fn from_version(version: &[u8]) -> Option<LegacyDialect> {
        match version {
            b"9P2000" => Some(LegacyDialect::P9p2000),
            b"9P2000.u" => Some(LegacyDialect::P9p2000u),
            b"9P2000.e" => Some(LegacyDialect::P9p2000e),
            b"9P2000.L" => Some(LegacyDialect::P9p2000L),
            _ => None,
        }
    }

    /// The dialect's wire string.
    pub fn version(self) -> &'static [u8] {
        match self {
            LegacyDialect::P9p2000 => b"9P2000",
            LegacyDialect::P9p2000u => b"9P2000.u",
            LegacyDialect::P9p2000e => b"9P2000.e",
            LegacyDialect::P9p2000L => b"9P2000.L",
        }
    }
}

/// One cleartext legacy conversation over a pair of bounce frames.
pub struct LegacySession {
    dialect: Option<LegacyDialect>,
    max_msize: u32,
    msize: u32,
    fids: BTreeMap<u32, Qid>,
    ingress: BounceFrame,
    egress: BounceFrame,
    scrub_cycles: u64,
}

impl LegacySession {
    /// A session that will agree to at most `max_msize` (clamped to bounce capacity).
    pub fn new(max_msize: u32) -> LegacySession {
        reserve_bounces(2);
        let max_msize = max_msize.clamp(MSIZE_MIN, BOUNCE_CAP as u32);
        LegacySession {
            dialect: None,
            max_msize,
            msize: max_msize,
            fids: BTreeMap::new(),
            ingress: take_bounce(),
            egress: take_bounce(),
            scrub_cycles: 0,
        }
    }

    /// The agreed dialect, once `Tversion` named one.
    pub fn dialect(&self) -> Option<LegacyDialect> {
        self.dialect
    }

    /// The agreed msize.
    pub fn msize(&self) -> u32 {
        self.msize
    }

    /// How many bounce frames this session has released.
    pub fn scrub_cycles(&self) -> u64 {
        self.scrub_cycles
    }

    /// Whether both retained bounce frames are zero right now.
    pub fn bounce_scrubbed(&self) -> bool {
        self.ingress.is_scrubbed() && self.egress.is_scrubbed()
    }

    /// Serve one whole cleartext frame.  Every inbound frame is answered,
    /// including refusals (which are framed `Rerror`s).
    pub fn handle_frame(
        &mut self,
        frame: &[u8],
        vfs: &mut dyn ExportVfs,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        if frame.len() < 7 {
            return Err("legacy: short frame");
        }
        let size = u32::from_le_bytes(frame[..4].try_into().unwrap()) as usize;
        if size != frame.len() || size > BOUNCE_CAP {
            return Err("legacy: bad frame size");
        }
        let typ = frame[4];
        let tag = u16::from_le_bytes([frame[5], frame[6]]);

        self.ingress.load(frame);
        let reply = self.dispatch(typ, tag, size, vfs);
        let reply = reply.unwrap_or_else(|ename| error_frame(tag, ename));
        self.ingress.scrub();
        self.scrub_cycles += 1;

        if reply.len() > self.egress.capacity() {
            return Err("legacy: reply exceeds bounce capacity");
        }
        self.egress.load(&reply);
        let out = self.egress.as_slice(reply.len()).to_vec();
        self.egress.scrub();
        self.scrub_cycles += 1;
        Ok(out)
    }

    fn dispatch(
        &mut self,
        typ: u8,
        tag: u16,
        size: usize,
        vfs: &mut dyn ExportVfs,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        let body = self.ingress.as_slice(size)[7..].to_vec();
        if typ == wire::TVERSION {
            let Msg::Tversion { msize, version, .. } =
                msg::decode_body(typ, &body).map_err(|_| "legacy: bad Tversion")?
            else {
                return Err("legacy: bad Tversion");
            };
            if msize < MSIZE_MIN {
                return Err("legacy: msize too small");
            }
            let Some(dialect) = LegacyDialect::from_version(&version) else {
                return Err("legacy: unsupported version");
            };
            for (_, qid) in core::mem::take(&mut self.fids) {
                vfs.clunk(&qid);
            }
            self.dialect = Some(dialect);
            self.msize = msize.min(self.max_msize);
            return Ok(version_frame(tag, self.msize, dialect.version()));
        }
        if self.dialect.is_none() {
            return Err("legacy: version not negotiated");
        }
        if size > self.msize as usize {
            return Err("legacy: frame exceeds msize");
        }
        let mut message = msg::decode_body(typ, &body)?;
        match &mut message {
            Msg::Tattach { fid, .. } => {
                if self.fids.contains_key(fid) {
                    return Err("fid in use");
                }
            }
            Msg::Twalk { fid, newfid, .. } => {
                if !self.fids.contains_key(fid) {
                    return Err("bad fid");
                }
                if newfid != fid && self.fids.contains_key(newfid) {
                    return Err("fid in use");
                }
            }
            Msg::Topen { fid, .. } => {
                if !self.fids.contains_key(fid) {
                    return Err("bad fid");
                }
            }
            Msg::Tread { count, .. } => {
                *count = (*count).min(self.msize.saturating_sub(11));
            }
            _ => {}
        }
        let (reply_type, reply) = dispatch_base(message, &mut self.fids, vfs, self.msize)?;
        let body = encode_body(&reply)?;
        let out = frame(reply_type, tag, &body);
        if out.len() > self.msize as usize || out.len() > self.egress.capacity() {
            return Err("legacy: reply exceeds msize");
        }
        Ok(out)
    }
}

impl Drop for LegacySession {
    fn drop(&mut self) {
        let ingress = core::mem::replace(&mut self.ingress, BounceFrame::new(0));
        let egress = core::mem::replace(&mut self.egress, BounceFrame::new(0));
        return_bounce(ingress);
        return_bounce(egress);
    }
}

/// Mark a chan as backed by the cleartext gateway.  The gateway calls this
/// at attach and at every walk; `dup` and `op_clone` carry it.
pub fn mark_untrusted(c: &mut Chan) {
    c.untrusted_wire = true;
}

/// Whether a 9P conversation handed to `sys_mount` is a legacy wire: one
/// already marked, a `#D` ssl session (keyed by p9sk1 outside the domain),
/// or a network conversation.  A `#|` pipe is a local transport and is not.
pub fn legacy_mount_fd(c: &Chan) -> bool {
    c.untrusted_wire || c.dev == DEV_SSL || c.dev == DEV_IP
}

/// `sys_mount`'s RFNOLEGACY gate: whether the mount root is to be marked,
/// or the refusal a flagged caller gets.  `sealed` is true only when the
/// mount completes 9P2000.aead over the fd; such a mount is neither marked
/// nor refused whatever its transport.
pub fn mount_gate(
    c: &Chan,
    no_legacy: bool,
    sealed: bool,
) -> core::result::Result<bool, &'static str> {
    let legacy = !sealed && legacy_mount_fd(c);
    if legacy && no_legacy {
        return Err("mount: permission denied: RFNOLEGACY");
    }
    Ok(legacy)
}

fn encode_body(message: &Msg) -> core::result::Result<Vec<u8>, &'static str> {
    if let Msg::Rread { data } = message {
        // Cleartext `Rread` carries `count[4] data[count]` without 4096-byte page padding.
        let count = u32::try_from(data.len()).map_err(|_| "legacy: encode failed")?;
        let mut out = Vec::with_capacity(4 + data.len());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(data);
        return Ok(out);
    }
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).map_err(|_| "legacy: encode failed")?;
    Ok(out)
}

fn frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn error_frame(tag: u16, ename: &str) -> Vec<u8> {
    let mut body = Vec::new();
    let _ = msg::encode_body(&Msg::Rerror { ename: ename.as_bytes().to_vec() }, &mut body);
    frame(wire::RERROR, tag, &body)
}

fn version_frame(tag: u16, msize: u32, version: &[u8]) -> Vec<u8> {
    let mut body = Vec::with_capacity(6 + version.len());
    body.extend_from_slice(&msize.to_le_bytes());
    body.extend_from_slice(&(version.len() as u16).to_le_bytes());
    body.extend_from_slice(version);
    frame(wire::RVERSION, tag, &body)
}
