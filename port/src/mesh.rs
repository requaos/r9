//! mesh — the `9P2000.aead` listener and dialer.
//!
//! `#m/ctl` accepts these shared-secret forms:
//!
//! ```text
//! export <port> <secret-hex>          # a kernel kproc accepts on #I/tcp
//! mount <ipv4> <port> <secret-hex> <at>   # dial, seal, attach, bind in the caller
//! ```
//!
//! A listener kproc accepts `#I/tcp` connections and serves the boot root
//! through `ExportSession`. The dialer runs in the caller's namespace,
//! negotiates the sealed session, attaches the root and binds it at the target.
//!
//! Both endpoints support a 32-byte test secret or a `proto=noise_ik`
//! exchange via factotum's RPC file. The dialer uses `finish_mount` for
//! the shared-secret form and `finish_mount_noise` for factotum.

#![forbid(unsafe_code)]

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::sync::Arc;
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use crypto::key::Key;
use ds::roaring::RoaringBitmap;

use crate::chan::transport::Role;
use crate::dat::{Chan, DEV_MESH, OMASK, OREAD, ORDWR, OWRITE, QTDIR, QTFILE, Qid};
use crate::devmnt::{ChanIo, FactotumRpcChan, Mnt, MntAuthError, MntIo};
use crate::exportfs::{ExportSession, ExportVfs, ServerBootstrapDriver, SessionControl};
use crate::lease::LeaseBroker;
use crate::mesh_route::RouteHealth;
use crate::ring::{MappedRing, RingError, RingIo};
use crate::mcslock::{Lock, LockNode};
use crate::namec::NamecMode;
use crate::pgrp::Pgrp;
use crate::ras::{RasEvent, RasEventKind, RasSeverity};
use crate::Result;

mod certified;

/// Default shared secret for the fixed test exchange.
const SEAM_SECRET: [u8; 32] = [0x5a; 32];

/// The mesh TCP keepalive interval (the silent-drop liveness bound).
const MESH_KEEPALIVE_MS: u64 = 5_000;
/// The client read deadline: a half-open peer wakes the reader rather
/// than parking it forever.
const MESH_READ_TIMEOUT_MS: u64 = 30_000;

/// How a mesh endpoint obtains its session secret: a fixed test secret
/// or a live `proto=noise_ik` exchange through factotum's RPC file.
#[derive(Clone)]
enum AuthMode {
    /// The gate/test seam: the same 32 bytes on both ends.
    Seam(Key),
    /// A generated per-session secret: `start proto=noise_ik` over the
    /// named RPC file, with the domain and (for a client) peer node.
    Factotum { path: Vec<u8>, dom: Vec<u8>, node: Vec<u8> },
}

const MESH_DIR: u64 = 0;
pub const MESH_CTL: u64 = 1;
const MESH_STATUS: u64 = 2;
const MESH_HEALTH: u64 = 3;
const MESH_RING: u64 = 4;
/// A per-connection synthetic directory (`#m/<conn>`): the low 32 bits are
/// the connection/mount id.
const MESH_CONN_DIR: u64 = 1 << 40;
const MESH_CONN_MASK: u64 = 0xffff_ffff;

/// The arch-side namespace seam: the calling process's mount table and its
/// slash/dot chans, so a `mount` write lands in the writer's own name space.
#[derive(Clone, Copy)]
pub struct MeshNsHooks {
    /// The calling proc's pgrp handle.
    pub pgrp: fn() -> Option<Arc<Lock<Pgrp>>>,
    /// The calling proc's root chan.
    pub slash: fn() -> Option<Chan>,
    /// The calling proc's dot chan.
    pub dot: fn() -> Option<Chan>,
}

static NS_HOOKS: Lock<Option<MeshNsHooks>> = Lock::new("meshns", None);

/// The arch-side fd resolver for the `rebind <id> <fd>` form (a syscall
/// context's own open fd table).
#[derive(Clone, Copy)]
pub struct MeshFdHooks {
    /// Resolve the calling process's fd to its chan.
    pub resolve: fn(u64) -> Option<Chan>,
}

static FD_HOOKS: Lock<Option<MeshFdHooks>> = Lock::new("meshfd", None);

/// Register the arch fd resolver once.
pub fn set_fd_hooks(hooks: MeshFdHooks) {
    let node = LockNode::new();
    *FD_HOOKS.lock(&node) = Some(hooks);
}

fn resolve_fd(fd: u32) -> Result<Chan> {
    let hook = {
        let node = LockNode::new();
        *FD_HOOKS.lock(&node)
    };
    (hook.ok_or("mesh: fd hooks not registered")?.resolve)(u64::from(fd))
        .ok_or("mesh: bad connection fd")
}

/// Register the arch namespace hooks (boot, beside the devcons user hooks).
pub fn set_ns_hooks(hooks: MeshNsHooks) {
    let node = LockNode::new();
    *NS_HOOKS.lock(&node) = Some(hooks);
}

fn ns_hooks() -> Result<MeshNsHooks> {
    let node = LockNode::new();
    NS_HOOKS.lock(&node).ok_or("mesh: namespace hooks not registered")
}

/// The `#m` registry attach: an empty spec, the control directory.
pub fn attach(spec: &[u8]) -> Result<Chan> {
    if !spec.is_empty() {
        return Err("mesh: #m takes no specification");
    }
    let mut c = Chan::new(DEV_MESH, Qid { path: MESH_DIR, vers: 0, typ: QTDIR }, 0);
    c.path = b"#m".to_vec();
    Ok(c)
}

/// The `#m/ctl` chan, for the `/dev/mnt/ctl` bridge (a cross-device walk).
pub fn ctl_chan() -> Chan {
    let mut c = Chan::new(DEV_MESH, Qid { path: MESH_CTL, vers: 0, typ: QTFILE }, 0);
    c.path = b"/dev/mnt/ctl".to_vec();
    c
}

/// Walk one `#m` name.
pub fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    if c.qid.typ != QTDIR {
        return Err("mesh: walk of a non-directory");
    }
    let (path, typ) = if c.qid.path & !MESH_CONN_MASK == MESH_CONN_DIR {
        match name {
            b"ring" => (MESH_RING, QTFILE),
            _ => return Err("mesh: name not found"),
        }
    } else {
        match name {
            b"ctl" => (MESH_CTL, QTFILE),
            b"status" => (MESH_STATUS, QTFILE),
            b"healthy_replicas" => (MESH_HEALTH, QTFILE),
            b"ring" => (MESH_RING, QTFILE),
            _ => match core::str::from_utf8(name).ok().and_then(|n| n.parse::<u32>().ok()) {
                Some(conn) => (MESH_CONN_DIR | u64::from(conn), QTDIR),
                None => return Err("mesh: name not found"),
            },
        }
    };
    let mut nc = Chan::new(DEV_MESH, Qid { path, vers: 0, typ }, 0);
    nc.devno = c.devno;
    if typ == QTDIR && path != MESH_DIR {
        nc.devno = (path & MESH_CONN_MASK) as u32;
    }
    nc.path = c.path.clone();
    nc.path.extend_from_slice(b"/");
    nc.path.extend_from_slice(name);
    Ok(nc)
}

/// Open a `#m` file (`ctl` write/read-write, `status` read-only).
pub fn open(c: &Chan, mode: u32) -> Result<Chan> {
    let access = mode & OMASK;
    if (c.qid.path == MESH_STATUS || c.qid.path == MESH_HEALTH) && access != OREAD {
        return Err("mesh: file is read-only");
    }
    if c.qid.path == MESH_CTL && access == OREAD {
        return Err("mesh: ctl is write-only");
    }
    let mut nc = Chan::new(DEV_MESH, c.qid, mode);
    nc.path = c.path.clone();
    nc.copen = true;
    if c.qid.path == MESH_RING {
        if c.devno != 0 && mount_endpoint(c.devno).is_none() {
            return Err("mesh: unknown connection");
        }
        if c.devno == 0 {
            let id = crate::attach::create_ring().map_err(|_| "mesh: ring segment unavailable")?;
            nc.ring = Some(id);
        } else {
            let existing = {
                let node = LockNode::new();
                CONN_RINGS
                    .lock(&node)
                    .iter()
                    .find(|(conn, _)| *conn == c.devno)
                    .map(|(_, id)| *id)
            };
            if let Some(id) = existing
                && crate::attach::ring_alive(id)
            {
                crate::attach::retain_ring(id);
                nc.ring = Some(id);
                return Ok(nc);
            }
            let id = crate::attach::create_ring().map_err(|_| "mesh: ring segment unavailable")?;
            let ring = match MappedRing::attach(id, 16, 64 * 1024) {
                Ok(ring) => Arc::new(ring),
                Err(_) => {
                    crate::attach::release_ring(id);
                    return Err("mesh: ring attach failed");
                }
            };
            crate::ring::hold(id);
            crate::attach::retain_ring(id);
            let mut retired = None;
            {
                let node = LockNode::new();
                let mut rings = CONN_RINGS.lock(&node);
                if let Some(slot) = rings.iter_mut().find(|(conn, _)| *conn == c.devno) {
                    retired = Some(slot.1);
                    slot.1 = id;
                } else {
                    rings.push((c.devno, id));
                }
                let mut jobs = RING_JOBS.lock(&node);
                if let Some(slot) = jobs.iter_mut().find(|job| job.conn == c.devno) {
                    slot.ring = ring;
                } else {
                    jobs.push(RingJob { conn: c.devno, ring });
                }
            }
            if let Some(old) = retired
                && old != id
            {
                crate::ring::unhold(old);
                crate::attach::release_ring(old);
            }
            start_ring_worker();
            nc.ring = Some(id);
        }
    }
    Ok(nc)
}

/// Read `#m/status`.
pub fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    let text = if c.qid.path == MESH_RING {
        if c.devno != 0 {
            alloc::format!("ring {}\n", c.devno)
        } else {
            alloc::string::String::from("ring\n")
        }
    } else if c.qid.path == MESH_HEALTH {
        let node = LockNode::new();
        let healthy = HEALTHY.lock(&node);
        let mut text = alloc::format!("# gen={}\n", HEALTHY_GEN.load(Ordering::Acquire));
        for replica in healthy.iter() {
            text.push_str(&alloc::format!("{replica}\n"));
        }
        text
    } else if c.qid.path != MESH_STATUS {
        return Err("mesh: not readable");
    } else {
        let node = LockNode::new();
        let st = STATUS.lock(&node);
        format!(
            "state={} accepts={} mounts={} stage={} last={}\n",
            st.state,
            st.accepts,
            st.mounts,
            crate::exportfs::boot_stage(),
            st.last.as_str()
        )
    };
    let off = if offset == u64::MAX { c.offset } else { offset };
    let start = (off as usize).min(text.len());
    let n = text.len().saturating_sub(start).min(buf.len());
    buf[..n].copy_from_slice(&text.as_bytes()[start..start + n]);
    if offset == u64::MAX {
        c.offset += n as u64;
    }
    Ok(n as u64)
}

/// Write `#m/ctl`.
pub fn write(c: &mut Chan, buf: &[u8]) -> Result<u64> {
    if c.qid.path != MESH_CTL {
        return Err("mesh: not writable");
    }
    let text = core::str::from_utf8(buf).map_err(|_| "mesh: ctl is not utf-8")?;
    let mut words = text.split_whitespace();
    let verb = words.next().ok_or("mesh: empty ctl")?;
    match verb {
        "export-v2" | "mount-v2" => certified::control(verb, words)?,
        "export" => {
            let port = parse_u16(words.next().ok_or("mesh: export needs a port")?)?;
            let auth = match words.next() {
                Some("factotum") => {
                    let path = words.next().ok_or("mesh: factotum needs an RPC path")?.as_bytes().to_vec();
                    let (dom, node) = parse_auth_attrs(&mut words)?;
                    AuthMode::Factotum { path, dom, node }
                }
                Some(text) if is_secret(text) => AuthMode::Seam(parse_secret(text)?),
                None => AuthMode::Seam(Key::from_bytes(SEAM_SECRET)),
                Some(_) => return Err("mesh: bad export auth"),
            };
            export(port, auth)?;
        }
        "mount" => {
            let ip = words.next().ok_or("mesh: mount needs an address")?.as_bytes().to_vec();
            let port = parse_u16(words.next().ok_or("mesh: mount needs a port")?)?;
            let first = words.next().ok_or("mesh: mount needs a target")?;
            let (auth, target) = if is_secret(first) {
                let secret = parse_secret(first)?;
                let target = words.next().ok_or("mesh: mount needs a target")?;
                (AuthMode::Seam(secret), target)
            } else if first == "factotum" {
                let path = words.next().ok_or("mesh: factotum needs an RPC path")?.as_bytes().to_vec();
                let (dom, node) = parse_auth_attrs(&mut words)?;
                (AuthMode::Factotum { path, dom, node }, words.next().ok_or("mesh: mount needs a target")?)
            } else {
                let mut auth = AuthMode::Seam(Key::from_bytes(SEAM_SECRET));
                if let Some(word) = words.next() {
                    if word == "factotum" {
                        let path = words.next().ok_or("mesh: factotum needs an RPC path")?.as_bytes().to_vec();
                        let (dom, node) = parse_auth_attrs(&mut words)?;
                        auth = AuthMode::Factotum { path, dom, node };
                    } else if is_secret(word) {
                        auth = AuthMode::Seam(parse_secret(word)?);
                    } else {
                        return Err("mesh: bad mount auth");
                    }
                }
                (auth, first)
            };
            mount(&ip, port, auth, target.as_bytes())?;
        }
        "rebind" => {
            let id: u32 = words
                .next()
                .ok_or("mesh: rebind needs a mount id")?
                .parse()
                .map_err(|_| "mesh: bad mount id")?;
            let target = words.next().ok_or("mesh: rebind needs an address or fd")?;
            if let Ok(fd) = target.parse::<u32>() {
                if words.next().is_some() {
                    return Err("mesh: rebind fd form takes no extra fields");
                }
                rebind_connection_fd(id, fd)?;
            } else {
                let ip = target.as_bytes().to_vec();
                let port = parse_u16(words.next().ok_or("mesh: rebind needs a port")?)?;
                rebind_connection(id, &ip, port)?;
            }
        }
        "health" => {
            let replica: u32 = words
                .next()
                .ok_or("mesh: health needs a replica id")?
                .parse()
                .map_err(|_| "mesh: bad replica id")?;
            let up = match words.next().ok_or("mesh: health needs up|down")? {
                "up" => true,
                "down" => false,
                _ => return Err("mesh: health wants up or down"),
            };
            let _ = mark_health(replica, up);
        }
        _ => return Err("mesh: unknown ctl verb"),
    }
    Ok(buf.len() as u64)
}

/// Stat one `#m` file.
pub fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    let conn_name;
    let name: &[u8] = match c.qid.path {
        MESH_DIR => b"m",
        path if path & !MESH_CONN_MASK == MESH_CONN_DIR => {
            conn_name = alloc::format!("{}", path & MESH_CONN_MASK);
            conn_name.as_bytes()
        }
        MESH_CTL => b"ctl",
        MESH_STATUS => b"status",
        MESH_HEALTH => b"healthy_replicas",
        MESH_RING => b"ring",
        _ => return Err("mesh: unknown qid"),
    };
    let typ = if c.qid.typ == QTDIR { QTDIR } else { QTFILE };
    let mut w = crate::dat::StatWriter::new(sb);
    w.u16(0);
    w.u32(DEV_MESH as u32);
    w.u8(typ);
    w.u32(0);
    w.u64(c.qid.path);
    w.u32(if c.qid.typ == QTDIR { 0o555 } else { 0o666 });
    w.u32(0);
    w.u32(0);
    w.u64(0);
    w.string(name);
    w.string(b"glenda");
    w.string(b"glenda");
    w.string(b"glenda");
    Ok(w.finish())
}

fn is_secret(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn parse_auth_attrs<'a, I: Iterator<Item = &'a str>>(words: &mut I) -> Result<(Vec<u8>, Vec<u8>)> {
    let dom = words.next().ok_or("mesh: factotum needs a domain")?;
    let node = words.next().unwrap_or("");
    Ok((dom.as_bytes().to_vec(), node.as_bytes().to_vec()))
}

fn parse_u16(text: &str) -> Result<u16> {
    text.parse::<u16>().map_err(|_| "mesh: bad port")
}

fn parse_secret(text: &str) -> Result<Key> {
    if text.len() != 64 {
        return Err("mesh: secret must be 64 hex characters");
    }
    let mut bytes = [0u8; 32];
    for (i, slot) in bytes.iter_mut().enumerate() {
        let hi = hex_nibble(text.as_bytes()[i * 2])?;
        let lo = hex_nibble(text.as_bytes()[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Ok(Key::from_bytes(bytes))
}

fn hex_nibble(b: u8) -> Result<u8> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err("mesh: bad hex"),
    }
}

#[derive(Clone)]
struct Status {
    state: &'static str,
    accepts: u64,
    mounts: u64,
    last: alloc::string::String,
}

static STATUS: Lock<Status> = Lock::new(
    "meshstatus",
    Status { state: "idle", accepts: 0, mounts: 0, last: alloc::string::String::new() },
);

/// The healthy replica set: a live Roaring bitmap, bumped on
/// every transition so a reader can tell a stale view.
static HEALTHY: Lock<RoaringBitmap> = Lock::new("mesh-healthy", RoaringBitmap::new());
static HEALTHY_GEN: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

/// Deterministic placeholder local node identity for mesh RAS events.
/// A deployment that binds an authenticated local node identity replaces
/// this via the pure tracker; no local identity API exists in this layer.
pub const MESH_RAS_SOURCE_NODE_ID: [u8; 16] = *b"r9.mesh.node\0\0\0\0";

/// Pure link-degradation transition tracker (deterministic for tests).
pub struct LinkRasTracker {
    source_node_id: [u8; 16],
    next_seq: u64,
}

impl LinkRasTracker {
    /// Build a tracker starting at sequence 1.
    pub const fn new(source_node_id: [u8; 16]) -> LinkRasTracker {
        LinkRasTracker { source_node_id, next_seq: 1 }
    }

    /// Record one health transition: only a changed down transition emits a
    /// `LinkDegraded` warning; healthy states and repeats emit nothing.
    pub fn note_transition(&mut self, replica: u32, up: bool, changed: bool) -> Option<RasEvent> {
        if !changed || up {
            return None;
        }
        let event = RasEvent {
            event_kind: RasEventKind::LinkDegraded,
            severity: RasSeverity::Warning,
            affected_id: replica,
            source_node_id: self.source_node_id,
            event_seq: self.next_seq,
            timestamp_ns: 0,
            eta_ns: u64::MAX,
            pid: u32::MAX,
            proc_gen: 0,
        };
        self.next_seq = self.next_seq.saturating_add(1);
        Some(event)
    }
}

static MESH_RAS: Lock<LinkRasTracker> =
    Lock::new("mesh-ras", LinkRasTracker::new(MESH_RAS_SOURCE_NODE_ID));

/// Mark a replica up or down; `true` when the state changed.
pub fn mark_health(replica: u32, up: bool) -> bool {
    let changed = {
        let node = LockNode::new();
        let mut healthy = HEALTHY.lock(&node);
        let changed = if up { healthy.insert(replica) } else { healthy.remove(replica) };
        if changed {
            HEALTHY_GEN.fetch_add(1, Ordering::AcqRel);
        }
        changed
    };
    if changed && !up {
        let event = {
            let node = LockNode::new();
            MESH_RAS.lock(&node).note_transition(replica, up, changed)
        };
        if let Some(event) = event {
            let _ = crate::ras::publish_local_event(event);
        }
    }
    changed
}

/// The file-backed ring a connection/mount exposes, if it opened one.
pub fn connection_ring(conn: u32) -> Option<crate::attach::SharedId> {
    let node = LockNode::new();
    CONN_RINGS.lock(&node).iter().find(|(id, _)| *id == conn).map(|(_, ring)| *ring)
}

/// Integrate a multipath route health transition with the mesh healthy
/// replica set.  Same-session route failover only updates the local health
/// view and never triggers a full session renegotiation or reclaim.
pub fn sync_route_health(replica: u32, health: RouteHealth) -> bool {
    mark_health(replica, health == RouteHealth::Healthy)
}

/// The current healthy-replica ids.
pub fn healthy_replicas() -> alloc::vec::Vec<u32> {
    let node = LockNode::new();
    HEALTHY.lock(&node).iter().collect()
}

/// Whether a replica is healthy.
pub fn healthy_contains(replica: u32) -> bool {
    let node = LockNode::new();
    HEALTHY.lock(&node).contains(replica)
}

/// The transition generation (invalidated on every up/down).
pub fn healthy_generation() -> u64 {
    HEALTHY_GEN.load(Ordering::Acquire)
}

fn note(state: &'static str, last: &str) {
    let node = LockNode::new();
    let mut st = STATUS.lock(&node);
    st.state = state;
    st.last.clear();
    st.last.push_str(last);
}

// ---------------------------------------------------------------------------
// The network channel halves
// ---------------------------------------------------------------------------

/// A synthetic namespace for the kernel side: the boot paqfs root.
fn net_root() -> Result<(Chan, Arc<Lock<Pgrp>>)> {
    let root = crate::devroot::root()
        .ok_or("mesh: devroot not mounted")?
        .attach_root()?;
    Ok((root, Arc::new(Lock::new("meshns", Pgrp::new()))))
}

/// Resolve and open one `#I/tcp` path.
fn net_open(path: &[u8], mode: u32) -> Result<Chan> {
    let (root, pg) = net_root()?;
    let c = crate::namec::namec(path, &root, &root, &pg, NamecMode::Open)
        .map_err(|_| "mesh: net path not found")?;
    crate::namec::open_chan(&c, mode).map_err(|e| {
        crate::println!(
            "mesh: open {} failed: {e}",
            core::str::from_utf8(path).unwrap_or("?")
        );
        e
    })
}

/// The conv id from the accepted connection's ctl qid.
fn accepted_conv(c: &Chan) -> u64 {
    crate::devip::qconv(c.qid.path)
}

/// Open the data half of conv `id` (a fresh open, so the read and write
/// halves are independent conv references).
fn open_data(id: u64, mode: u32) -> Result<Chan> {
    let path = format!("#I/tcp/{id}/data");
    net_open(path.as_bytes(), mode)
}

/// A `Chan` that is closed exactly once: on an explicit `disarm`, or when the
/// guard drops.  Failed accepts, connects and mounts never leak an `#I/tcp`
/// conv slot through an early `?`.
struct ChanGuard {
    chan: Option<Chan>,
}

impl ChanGuard {
    fn new(chan: Chan) -> ChanGuard {
        ChanGuard { chan: Some(chan) }
    }

    fn get(&self) -> &Chan {
        self.chan.as_ref().expect("a live chan guard")
    }

    fn get_mut(&mut self) -> &mut Chan {
        self.chan.as_mut().expect("a live chan guard")
    }

    /// Take the chan without closing it.
    #[cfg(test)]
    fn disarm(mut self) -> Chan {
        self.chan.take().expect("a live chan guard")
    }
}

impl Drop for ChanGuard {
    fn drop(&mut self) {
        if let Some(chan) = self.chan.take() {
            crate::namec::close_chan(&chan);
        }
    }
}

/// The write half over one TCP data conv.
struct ChanWrite {
    c: Chan,
    closed: bool,
}

impl ChanWrite {
    fn new(c: Chan) -> ChanWrite {
        ChanWrite { c, closed: false }
    }
}

impl Drop for ChanWrite {
    fn drop(&mut self) {
        self.close_chan();
    }
}

impl MntIo for ChanWrite {
    fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
        let mut sent = 0usize;
        while sent < buf.len() {
            let n = crate::devip::write(&mut self.c, &buf[sent..], u64::MAX)? as usize;
            if n == 0 {
                return Err("mesh: short tcp write");
            }
            sent += n;
        }
        Ok(sent as u64)
    }

    fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
        Err("mesh: the write half never reads")
    }

    fn close_chan(&mut self) {
        if !self.closed {
            self.closed = true;
            crate::namec::close_chan(&self.c);
        }
    }
}

/// The read half over one TCP data conv.
struct ChanRead {
    c: Chan,
    closed: bool,
}

impl ChanRead {
    fn new(c: Chan) -> ChanRead {
        ChanRead { c, closed: false }
    }
}

impl Drop for ChanRead {
    fn drop(&mut self) {
        self.close_chan();
    }
}

impl MntIo for ChanRead {
    fn supports_readv(&self) -> bool {
        crate::devip::is_tcp_data(&self.c)
    }

    fn readv_deadline(&mut self, bufs: &mut [&mut [u8]], timeout_ms: u64) -> Result<u64> {
        crate::devip::readv_deadline(&self.c, bufs, timeout_ms)
    }

    fn write_msg(&mut self, _buf: &[u8]) -> Result<u64> {
        Err("mesh: the read half never writes")
    }

    fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
        crate::devip::read(&mut self.c, buf, u64::MAX)
    }

    fn read_deadline(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<u64> {
        crate::devip::read_deadline(&mut self.c, buf, timeout_ms)
    }

    fn close_chan(&mut self) {
        if !self.closed {
            self.closed = true;
            crate::namec::close_chan(&self.c);
        }
    }
}

// ---------------------------------------------------------------------------
// The server: a kernel listener over #I/tcp and the boot paqfs root
// ---------------------------------------------------------------------------

/// How an exporter authenticates a connection: the fixed seam, or one
/// pre-opened factotum RPC chan cloned per worker (a kproc has no namespace
/// of its own, so the ctl context opens it once).
enum ServerAuth {
    Seam(Key),
    Factotum { chan: Chan, dom: Vec<u8>, node: Vec<u8> },
}

impl ServerAuth {
    fn prepare(auth: AuthMode) -> Result<ServerAuth> {
        match auth {
            AuthMode::Seam(secret) => Ok(ServerAuth::Seam(secret)),
            AuthMode::Factotum { path, dom, node } => {
                let chan = open_ns(&path, ORDWR)?;
                Ok(ServerAuth::Factotum { chan, dom, node })
            }
        }
    }

    fn clone(&self) -> ServerAuth {
        match self {
            ServerAuth::Seam(secret) => ServerAuth::Seam(secret.clone()),
            ServerAuth::Factotum { chan, dom, node } => ServerAuth::Factotum {
                chan: chan.dup(),
                dom: dom.clone(),
                node: node.clone(),
            },
        }
    }
}

/// One accepted connection handed to a worker.
struct ServerWork {
    io_r: Box<dyn MntIo + Send>,
    io_w: Box<dyn MntIo + Send>,
    auth: ServerAuth,
    client_id: u32,
}

/// Connections waiting for a worker.
static WORK_QUEUE: Lock<VecDeque<ServerWork>> = Lock::new("mesh-work", VecDeque::new());
/// Workers started for this boot.
static WORKERS: AtomicUsize = AtomicUsize::new(0);
/// The arch-supplied lease hub factory: the kernel builds the table over
/// its own frame source, so `mesh.rs` never names a heap-backed store.
#[derive(Clone, Copy)]
pub struct MeshLeaseHooks {
    /// The single shared hub for every pooled connection.
    pub hub: fn() -> Result<Arc<dyn LeaseBroker>>,
}

static LEASE_HOOKS: Lock<Option<MeshLeaseHooks>> = Lock::new("mesh-lease-hooks", None);
/// The per-connection client id sequence (0 is reserved).
static NEXT_CLIENT_ID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

/// One live outbound mount, addressable by the `rebind` ctl verb.
struct MountRecord {
    id: u32,
    mnt: alloc::sync::Weak<Mnt>,
    /// The `#m/ctl mount` record owns its session; an `MAEAD` mount's lives
    /// with its name-space entries and its fd.
    _held: Option<Arc<Mnt>>,
    root_fid: u32,
    auth: AuthMode,
    ip: Vec<u8>,
    port: u16,
}

static MOUNTS: Lock<Vec<MountRecord>> = Lock::new("mesh-mounts", Vec::new());
static NEXT_MOUNT_ID: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

/// The exporter session kept per authenticated peer node across Noise
/// reconnects: a roaming client's `rebind` reclaims its fids on the same
/// state instead of a fresh, fid-less session.
static PEER_SESSIONS: Lock<BTreeMap<[u8; 16], Arc<Lock<ExportSession>>>> =
    Lock::new("mesh-peers", BTreeMap::new());

/// The file-backed ring each connection/mount exposes (`#m/<conn>/ring`).
static CONN_RINGS: Lock<Vec<(u32, crate::attach::SharedId)>> =
    Lock::new("mesh-conn-rings", Vec::new());

/// The live consumer's work list: one mapped ring per connection.
struct RingJob {
    conn: u32,
    ring: Arc<MappedRing>,
}

static RING_JOBS: Lock<Vec<RingJob>> = Lock::new("mesh-ring-jobs", Vec::new());
static RING_WORKER: core::sync::atomic::AtomicBool =
    core::sync::atomic::AtomicBool::new(false);

/// Register the arch's lease-hub factory once.
pub fn set_lease_hooks(hooks: MeshLeaseHooks) {
    let node = LockNode::new();
    let mut guard = LEASE_HOOKS.lock(&node);
    assert!(guard.is_none(), "mesh: lease hooks registered twice");
    *guard = Some(hooks);
}

fn lease_hub() -> Result<Arc<dyn LeaseBroker>> {
    let hook = {
        let node = LockNode::new();
        *LEASE_HOOKS.lock(&node)
    };
    (hook.ok_or("mesh: lease hooks not registered")?.hub)()
}
/// The fixed worker pool size (bounded by `#I`'s 64 convs per proto).
const MESH_WORKERS: usize = 8;

/// Start the worker pool once; a boot without kproc hooks keeps the inline
/// fallback (the host tests never call `export`).
fn start_workers() {
    if WORKERS.load(Ordering::Acquire) > 0 {
        return;
    }
    for _ in 0..MESH_WORKERS {
        if crate::kproc::kproc_create("mesh-serve", serve_worker).is_err() {
            break;
        }
        WORKERS.fetch_add(1, Ordering::AcqRel);
    }
}

fn serve_worker() -> ! {
    loop {
        let work = {
            let node = LockNode::new();
            WORK_QUEUE.lock(&node).pop_front()
        };
        match work {
            Some(work) => {
                if let Err(e) = serve_one(work.io_r, work.io_w, work.auth, work.client_id) {
                    crate::println!("mesh: worker serve: {e}");
                }
            }
            None => {
                let _ = crate::kproc::sleep_ms(5);
            }
        }
    }
}

fn dispatch(io_r: Box<dyn MntIo + Send>, io_w: Box<dyn MntIo + Send>, auth: ServerAuth) -> Result<()> {
    let client_id = NEXT_CLIENT_ID.fetch_add(1, Ordering::AcqRel);
    if WORKERS.load(Ordering::Acquire) > 0 {
        let node = LockNode::new();
        WORK_QUEUE.lock(&node).push_back(ServerWork { io_r, io_w, auth, client_id });
        Ok(())
    } else {
        serve_one(io_r, io_w, auth, client_id)
    }
}

/// Serve `port` forever in the CALLING process's syscall context (the
/// `export` ctl verb).  The announced conv stays open across accepts; each
/// accepted connection goes to the worker pool so the port keeps listening.
fn export(port: u16, auth: AuthMode) -> Result<()> {
    note("exporting", "export started");
    let auth = ServerAuth::prepare(auth)?;
    start_workers();
    loop {
        // The wildcard announce rides the ether core only; a listener
        // started before ipconfig's bind would land on loopback.
        if !crate::devip::stack::ether_bound() {
            let _ = crate::kproc::sleep_ms(100);
            continue;
        }
        let listener = match MeshListener::announce(port) {
            Ok(listener) => listener,
            Err(e) => {
                crate::println!("mesh: announce: {e}");
                note("error", e);
                let _ = crate::kproc::sleep_ms(250);
                continue;
            }
        };
        loop {
            match listener.accept() {
                Ok((io_r, io_w)) => {
                    if let Err(e) = dispatch(io_r, io_w, auth.clone()) {
                        crate::println!("mesh: dispatch: {e}");
                        note("error", e);
                    } else {
                        let node = LockNode::new();
                        STATUS.lock(&node).accepts += 1;
                        note("accepted", "incoming call");
                    }
                }
                Err(e) => {
                    crate::println!("mesh: accept: {e}");
                    note("error", e);
                    // The announcer hung up (or the pool is gone): announce
                    // a fresh listener after the medium settles.
                    let _ = crate::kproc::sleep_ms(250);
                    break;
                }
            }
        }
    }
}

/// One announced TCP conv, kept open across accepts.
struct MeshListener {
    id: u64,
    /// Held only for its `Drop`: the clone fd IS the conv's ctl chan and
    /// closing it (on drop) retires the announce.
    _announcer: ChanGuard,
}

impl MeshListener {
    fn announce(port: u16) -> Result<MeshListener> {
        let mut clone = ChanGuard::new(net_open(b"#I/tcp/clone", ORDWR)?);
        let mut nb = [0u8; 16];
        let n = crate::namec::pread(clone.get_mut(), &mut nb, u64::MAX)? as usize;
        let id: u64 = core::str::from_utf8(&nb[..n])
            .map_err(|_| "mesh: bad clone number")?
            .trim()
            .parse()
            .map_err(|_| "mesh: bad clone number")?;
        // The clone fd IS the new conv's ctl chan (Plan 9's clone
        // convention): it stays open across every accept.
        let announce = format!("announce {port}\n");
        crate::devip::write(clone.get_mut(), announce.as_bytes(), u64::MAX)?;
        crate::println!("mesh: announce ok conv={id}; waiting for a call");
        Ok(MeshListener { id, _announcer: clone })
    }

    fn accept(&self) -> Result<(Box<dyn MntIo + Send>, Box<dyn MntIo + Send>)> {
        let listen_path = format!("#I/tcp/{}/listen", self.id);
        let mut listen = ChanGuard::new(net_open(listen_path.as_bytes(), OREAD)?);
        let conn = accepted_conv(listen.get());
        if conn == 0 {
            return Err("mesh: accepted conv has no id");
        }
        // Arm TCP keepalive on the accepted conv before any data half is
        // opened: a silent peer is then detected by smoltcp and the blocked
        // reader wakes with Eio instead of parking forever.
        let keepalive = format!("keepalive {MESH_KEEPALIVE_MS}\n");
        let _ = crate::devip::write(listen.get_mut(), keepalive.as_bytes(), u64::MAX);
        // Open both data halves BEFORE releasing the accepted ctl: the new
        // conv's inuse count must never reach zero here.
        let io_r: Box<dyn MntIo + Send> = Box::new(ChanRead::new(open_data(conn, OREAD)?));
        let io_w: Box<dyn MntIo + Send> = Box::new(ChanWrite::new(open_data(conn, OWRITE)?));
        crate::println!("mesh: incoming call accepted");
        drop(listen);
        Ok((io_r, io_w))
    }
}

/// A live `proto=noise_ik` client over factotum's RPC file.
struct FactotumRpc {
    chan: Chan,
    role: Role,
    dom: Vec<u8>,
    node: Vec<u8>,
    secret: Option<Key>,
    peer_node: Option<[u8; 16]>,
    cap_token: Option<[u8; 32]>,
}

impl FactotumRpc {
    fn open(path: &[u8], dom: &[u8], node: &[u8]) -> Result<FactotumRpc> {
        Ok(FactotumRpc {
            chan: open_ns(path, ORDWR)?,
            role: Role::Client,
            dom: dom.to_vec(),
            node: node.to_vec(),
            secret: None,
            peer_node: None,
            cap_token: None,
        })
    }

    fn from_chan(chan: Chan, dom: Vec<u8>, node: Vec<u8>) -> Result<FactotumRpc> {
        Ok(FactotumRpc {
            chan,
            role: Role::Client,
            dom,
            node,
            secret: None,
            peer_node: None,
            cap_token: None,
        })
    }

    /// The `start` line; an empty `dom` is left out so factotum chooses its
    /// one `mesh_id` domain (or refuses).
    fn start_line(&self, role: Role) -> Vec<u8> {
        let mut start = b"start proto=noise_ik role=".to_vec();
        start.extend_from_slice(if role == Role::Client { b"client" } else { b"server" });
        if !self.dom.is_empty() {
            start.extend_from_slice(b" dom=");
            start.extend_from_slice(&self.dom);
        }
        if role == Role::Client && !self.node.is_empty() {
            start.extend_from_slice(b" node=");
            start.extend_from_slice(&self.node);
        }
        start
    }

    fn req(&mut self, line: &[u8]) -> Result<Vec<u8>> {
        if crate::devmnt::write(&mut self.chan, line, 0)? != line.len() as u64 {
            return Err("mesh: short factotum request");
        }
        // Heap, not stack: the factotum begin/exchange runs on the deep
        // ctl-write and mount call chains, where 4 KiB more kstack overruns.
        let mut buf = alloc::vec![0u8; 4096];
        let n = crate::namec::pread(&mut self.chan, &mut buf, u64::MAX)? as usize;
        Ok(buf[..n].to_vec())
    }
}

impl Drop for FactotumRpc {
    fn drop(&mut self) {
        crate::namec::close_chan(&self.chan);
    }
}

fn strip_prefix<'a>(reply: &'a [u8], prefix: &[u8]) -> Result<&'a [u8]> {
    reply.strip_prefix(prefix).ok_or("mesh: factotum reply shape")
}

/// The `done` tail: the session secret, the capability token and the
/// authenticated peer node (`[secret 32][cap 32][node 16]`).
fn done_parts(reply: &[u8]) -> Result<(Key, [u8; 32], [u8; 16])> {
    let payload = strip_prefix(reply, b"ok done ")?;
    if payload.len() < 80 {
        return Err("mesh: short factotum done");
    }
    let secret = Key::from_bytes(payload[..32].try_into().map_err(|_| "mesh: done secret")?);
    let cap = payload[32..64].try_into().map_err(|_| "mesh: done cap")?;
    let peer = payload[64..80].try_into().map_err(|_| "mesh: done peer")?;
    Ok((secret, cap, peer))
}

impl FactotumRpcChan for FactotumRpc {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Err(MntAuthError::Protocol)
    }

    fn begin(&mut self, role: Role) -> core::result::Result<Vec<u8>, MntAuthError> {
        self.role = role;
        // A second `start` is a new exchange: the cached secret belongs to
        // the previous one and must never be returned for the new transcript.
        self.secret = None;
        let start = self.start_line(role);
        let reply = self.req(&start).map_err(|_| MntAuthError::Protocol)?;
        if reply != b"ok" {
            return Err(MntAuthError::Protocol);
        }
        if role == Role::Client {
            let reply = self.req(b"read").map_err(|_| MntAuthError::Protocol)?;
            Ok(strip_prefix(&reply, b"ok write ")
                .map_err(|_| MntAuthError::Protocol)?
                .to_vec())
        } else {
            Ok(Vec::new())
        }
    }

    fn exchange(&mut self, inbound: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        let mut line = b"write ".to_vec();
        line.extend_from_slice(inbound);
        let reply = self.req(&line).map_err(|_| MntAuthError::Protocol)?;
        if reply != b"ok" {
            return Err(MntAuthError::Protocol);
        }
        let reply = self.req(b"read").map_err(|_| MntAuthError::Protocol)?;
        if self.role == Role::Client {
            let (secret, cap, peer) = done_parts(&reply).map_err(|_| MntAuthError::Protocol)?;
            self.secret = Some(secret);
            self.cap_token = Some(cap);
            self.peer_node = Some(peer);
            Ok(Vec::new())
        } else {
            Ok(strip_prefix(&reply, b"ok write ")
                .map_err(|_| MntAuthError::Protocol)?
                .to_vec())
        }
    }

    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        if let Some(secret) = &self.secret {
            return Ok(secret.clone());
        }
        if self.role == Role::Server {
            let reply = self.req(b"read").map_err(|_| MntAuthError::Protocol)?;
            let (secret, cap, peer) = done_parts(&reply).map_err(|_| MntAuthError::Protocol)?;
            self.secret = Some(secret.clone());
            self.cap_token = Some(cap);
            self.peer_node = Some(peer);
            return Ok(secret);
        }
        Err(MntAuthError::NoSecret)
    }

    fn peer_node(&mut self) -> Option<[u8; 16]> {
        self.peer_node
    }

    fn cap_token(&mut self) -> Option<[u8; 32]> {
        self.cap_token
    }
}

/// Open a path in the CALLING process's namespace (the factotum mount the
/// shell set up), falling back to the synthetic boot root for host pins.
fn open_ns(path: &[u8], mode: u32) -> Result<Chan> {
    if let Ok(hooks) = ns_hooks()
        && let (Some(pg), Some(slash), Some(dot)) = ((hooks.pgrp)(), (hooks.slash)(), (hooks.dot)())
    {
        let c = crate::namec::namec(path, &slash, &dot, &pg, NamecMode::Open)
            .map_err(|_| "mesh: net path not found")?;
        return crate::namec::open_chan(&c, mode);
    }
    net_open(path, mode)
}

/// Fixed test exchange using the configured shared secret.
struct SeamFactotum {
    secret: Key,
    exchange: Vec<u8>,
}

impl FactotumRpcChan for SeamFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(self.exchange.clone())
    }

    fn exchange(&mut self, _inbound: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(self.exchange.clone())
    }

    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(self.secret.clone())
    }
}

fn serve_one(
    io_r: Box<dyn MntIo>,
    io_w: Box<dyn MntIo + Send>,
    auth: ServerAuth,
    client_id: u32,
) -> Result<()> {
    match auth {
        ServerAuth::Seam(secret) => {
            let mut factotum =
                SeamFactotum { secret, exchange: b"mesh server exchange".to_vec() };
            factotum.begin(Role::Server).map_err(|_| "mesh: factotum begin refused")?;
            serve_with(io_r, io_w, &mut factotum, client_id)
        }
        ServerAuth::Factotum { chan, dom, node } => {
            let mut factotum = FactotumRpc::from_chan(chan, dom, node)?;
            factotum.begin(Role::Server).map_err(|_| "mesh: factotum begin refused")?;
            serve_with(io_r, io_w, &mut factotum, client_id)
        }
    }
}

/// Deregister a worker's Control sink on every exit path.
struct LeaseReg {
    hub: Arc<dyn LeaseBroker>,
    client_id: u32,
}

impl Drop for LeaseReg {
    fn drop(&mut self) {
        self.hub.deregister(self.client_id);
    }
}

fn serve_with(
    mut io_r: Box<dyn MntIo>,
    mut io_w: Box<dyn MntIo + Send>,
    factotum: &mut dyn FactotumRpcChan,
    client_id: u32,
) -> Result<()> {
    // A bootstrap refusal has no Rerror on the wire, so the data halves
    // must be closed here: otherwise the client's plain read waits forever
    // for a reply that will never come.
    let result = (|| -> Result<()> {
        // The driver embeds the BLAKE3 transcript (~2 KiB); keep it on the
        // heap so the deep serve/read path does not exhaust the kstack.
        let mut driver = alloc::boxed::Box::new(ServerBootstrapDriver::new(
            0,
            crate::chan::transport::TransportConfig::legacy(crate::devmnt::DEFAULT_MSIZE),
        ));
        let mut vfs = RootVfs::new()?;
        let msize = crate::devmnt::DEFAULT_MSIZE;
        loop {
            let frame = read_frame(&mut *io_r, msize)?;
            let (reply, session, _) = driver
                .on_plain_frame(&frame, factotum)
                .map_err(|_| "mesh: bootstrap refused")?;
            crate::exportfs::stage(10);
            write_frame(&mut *io_w, &reply)?;
            crate::exportfs::stage(11);
            let Some(session) = session else { continue };
            let mut session = *session;
            let peer = factotum.peer_node().filter(|peer| *peer != [0u8; 16]);
            let cap = factotum.cap_token();
            let session = if let Some(peer) = peer {
                let node = LockNode::new();
                let mut peers = PEER_SESSIONS.lock(&node);
                if let Some(existing) = peers.get(&peer).cloned() {
                    let node = LockNode::new();
                    existing.lock(&node).adopt_transport(session)?;
                    existing
                } else {
                    session.set_peer(Some(peer), cap);
                    let session = Arc::new(Lock::new("mesh-export", session));
                    peers.insert(peer, Arc::clone(&session));
                    session
                }
            } else {
                Arc::new(Lock::new("mesh-export", session))
            };
            let io_w = Arc::new(Lock::new("mesh-io-w", io_w));
            let hub = lease_hub()?;
            let control = Arc::new(SessionControl::new(
                Arc::clone(&session),
                Arc::clone(&io_w),
                crate::clock::now_ms,
            ));
            hub.register(client_id, control);
            let _registration = LeaseReg { hub: Arc::clone(&hub), client_id };
            {
                let node = LockNode::new();
                session.lock(&node).set_lease(hub.clone(), client_id, crate::smp::ticks);
            }
            loop {
                let mut packet = match read_frame(&mut *io_r, msize) {
                    Ok(packet) => packet,
                    Err(_) => {
                        let node = LockNode::new();
                        session.lock(&node).cancel_deferred(crate::clock::now_ms());
                        return Ok(());
                    }
                };
                crate::exportfs::stage(12);
                let now = crate::clock::now_ms();
                let replies = {
                    let node = LockNode::new();
                    let mut session = session.lock(&node);
                    session
                        .handle_packet(&mut packet, &mut vfs, now, factotum)
                        .map_err(|_| "mesh: sealed handler failed")?
                };
                crate::exportfs::stage(13);
                for reply in &replies {
                    let node = LockNode::new();
                    let mut writer = io_w.lock(&node);
                    write_frame(&mut **writer, reply)?;
                }
                crate::exportfs::stage(14);
            }
        }
    })();
    io_r.close_chan();
    result
}

fn read_frame(io: &mut dyn MntIo, msize: u32) -> Result<Vec<u8>> {
    let mut prefix = [0u8; 4];
    read_exact(io, &mut prefix)?;
    let size = u32::from_le_bytes(prefix) as usize;
    if size < 7 || size > msize as usize {
        return Err("mesh: bad frame size");
    }
    let mut frame = vec![0u8; size];
    frame[..4].copy_from_slice(&prefix);
    read_exact(io, &mut frame[4..])?;
    Ok(frame)
}

fn read_exact(io: &mut dyn MntIo, buf: &mut [u8]) -> Result<()> {
    let mut got = 0usize;
    while got < buf.len() {
        let n = io.read_some(&mut buf[got..])? as usize;
        if n == 0 {
            return Err("mesh: eof mid-frame");
        }
        got += n;
    }
    Ok(())
}

fn write_frame(io: &mut dyn MntIo, frame: &[u8]) -> Result<()> {
    let n = io.write_msg(frame)? as usize;
    if n != frame.len() {
        return Err("mesh: short frame write");
    }
    Ok(())
}

/// Cap single exported `RootVfs::read` allocations against untrusted `Tread`
/// counts (`dispatch_base` forwards `Tread.count` unclamped).
const MAX_ROOT_VFS_READ: usize = 64 * 1024;

/// The exported tree: the boot paqfs root, with refcounted chans per walked qid.
struct RootVfs {
    root: Chan,
    chans: BTreeMap<u64, (Chan, usize)>,
}

impl RootVfs {
    fn new() -> Result<RootVfs> {
        let root = crate::devroot::root()
            .ok_or("mesh: devroot not mounted")?
            .attach_root()?;
        Ok(RootVfs { root, chans: BTreeMap::new() })
    }

    fn opened(&mut self, qid: &Qid, mode: u32) -> core::result::Result<&mut Chan, &'static str> {
        let (c, _) = self.chans.get_mut(&qid.path).ok_or("mesh: no such qid")?;
        if !c.copen {
            let opened = crate::namec::open_chan(c, mode).map_err(|_| "mesh: open failed")?;
            *c = opened;
        }
        Ok(c)
    }
}

impl Drop for RootVfs {
    fn drop(&mut self) {
        for (_, (c, _)) in core::mem::take(&mut self.chans) {
            crate::namec::close_chan(&c);
        }
        crate::namec::close_chan(&self.root);
    }
}

impl ExportVfs for RootVfs {
    fn root_qid(&self) -> Qid {
        self.root.qid
    }

    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        let nc = if let Some((base, _)) = self.chans.get(&from.path) {
            crate::namec::walk_one(base, name).map_err(|_| "mesh: no such file")?
        } else if from.path == self.root.qid.path {
            crate::namec::walk_one(&self.root, name).map_err(|_| "mesh: no such file")?
        } else {
            return Err("mesh: no such qid");
        };
        let qid = nc.qid;
        if let Some((_, refs)) = self.chans.get_mut(&qid.path) {
            *refs = refs.saturating_add(1);
            crate::namec::close_chan(&nc);
        } else {
            self.chans.insert(qid.path, (nc, 1));
        }
        Ok(qid)
    }

    fn read(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        let c = self.opened(qid, OREAD)?;
        let cap = (count as usize).min(MAX_ROOT_VFS_READ);
        let mut buf = vec![0u8; cap];
        let n = crate::namec::pread(c, &mut buf, offset).map_err(|_| "mesh: read failed")? as usize;
        buf.truncate(n.min(cap));
        Ok(buf)
    }

    fn write(
        &mut self,
        _qid: &Qid,
        _offset: u64,
        _data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        Err("mesh: the boot tree is read-only")
    }

    fn clunk(&mut self, qid: &Qid) {
        let drop_chan = match self.chans.get_mut(&qid.path) {
            Some((_, refs)) if *refs > 1 => {
                *refs -= 1;
                None
            }
            Some(_) => self.chans.remove(&qid.path).map(|(c, _)| c),
            None => None,
        };
        if let Some(c) = drop_chan {
            crate::namec::close_chan(&c);
        }
    }
}

// ---------------------------------------------------------------------------
// The client: dial, seal, attach, bind into the caller's namespace
// ---------------------------------------------------------------------------

/// Dial `ip!port`, authenticate, seal, attach and bind at `at` in the
/// calling process's name space (the `mount` ctl verb).
fn mount(ip: &[u8], port: u16, auth: AuthMode, at: &[u8]) -> Result<()> {
    for _ in 0..3 {
        match mount_once(ip, port, auth.clone(), at) {
            Ok(()) => return Ok(()),
            Err(e) => {
                crate::println!("mesh: mount retry: {e}");
                let _ = crate::kproc::sleep_ms(250);
            }
        }
    }
    Err("mesh: mount did not complete")
}

/// Dial `ip!port` and return the two data halves of the conversation.
fn dial(ip: &str, port: u16) -> Result<(Box<dyn MntIo>, Box<dyn MntIo>)> {
    let mut clone = ChanGuard::new(net_open(b"#I/tcp/clone", ORDWR)?);
    let mut nb = [0u8; 16];
    let n = crate::namec::pread(clone.get_mut(), &mut nb, u64::MAX)? as usize;
    let id: u64 = core::str::from_utf8(&nb[..n])
        .map_err(|_| "mesh: bad clone number")?
        .trim()
        .parse()
        .map_err(|_| "mesh: bad clone number")?;
    // The clone fd IS the conv's ctl chan; the connect rides it and the
    // chan stays open until the data halves hold their own references.
    let connect = format!("connect {ip}!{port}\n");
    crate::println!("mesh: dialing {ip}!{port}");
    crate::devip::write(clone.get_mut(), connect.as_bytes(), u64::MAX)?;
    let keepalive = format!("keepalive {MESH_KEEPALIVE_MS}\n");
    let _ = crate::devip::write(clone.get_mut(), keepalive.as_bytes(), u64::MAX);
    let io_r: Box<dyn MntIo> = Box::new(ChanRead::new(open_data(id, OREAD)?));
    let io_w: Box<dyn MntIo> = Box::new(ChanWrite::new(open_data(id, OWRITE)?));
    drop(clone);
    Ok((io_r, io_w))
}

/// Replace a live mount's transport after a peer restart or address change:
/// dial the new endpoint, finish a fresh Noise session, replay every active
/// handle's `Treclaim`, and resume each open `Tstream` from its committed
/// page.  The user's mount and fids never leave the name space.
fn rebind_transport(id: u32, auth: AuthMode, io_r: Box<dyn MntIo>, io_w: Box<dyn MntIo>) -> Result<()> {
    let mnt = {
        let node = LockNode::new();
        let mounts = MOUNTS.lock(&node);
        let record = mounts.iter().find(|record| record.id == id).ok_or("mesh: unknown mount id")?;
        record.mnt.upgrade().ok_or("mesh: mount is gone")?
    };
    match auth {
        AuthMode::Seam(secret) => crate::aead_loop::rebind_mount(&mnt, io_r, io_w, 0, secret)?,
        AuthMode::Factotum { path, dom, node } => {
            let factotum = FactotumRpc::open(&path, &dom, &node)?;
            crate::aead_loop::rebind_mount_noise(&mnt, io_r, io_w, 0, Box::new(factotum))?;
        }
    }
    note("rebound", "transport swapped");
    Ok(())
}

fn rebind_connection(id: u32, ip: &[u8], port: u16) -> Result<()> {
    let auth = {
        let node = LockNode::new();
        let mounts = MOUNTS.lock(&node);
        mounts.iter().find(|record| record.id == id).ok_or("mesh: unknown mount id")?.auth.clone()
    };
    let ip = core::str::from_utf8(ip).map_err(|_| "mesh: bad address")?;
    let (io_r, io_w) = dial(ip, port)?;
    rebind_transport(id, auth, io_r, io_w)?;
    let node = LockNode::new();
    let mut mounts = MOUNTS.lock(&node);
    if let Some(record) = mounts.iter_mut().find(|record| record.id == id) {
        record.ip = ip.as_bytes().to_vec();
        record.port = port;
    }
    Ok(())
}

/// The fd form: the caller has already dialed the new TCP conversation and
/// passes its open data fd.  The kernel negotiates/finishes Noise over that
/// fd (read/write halves share the one open conv via value dups).
fn rebind_connection_fd(id: u32, fd: u32) -> Result<()> {
    let chan = resolve_fd(fd)?;
    if chan.dev != crate::dat::DEV_IP {
        return Err("mesh: rebind fd is not a #I connection");
    }
    if chan.mode & OMASK != ORDWR {
        return Err("mesh: rebind fd must be open ORDWR");
    }
    let auth = {
        let node = LockNode::new();
        let mounts = MOUNTS.lock(&node);
        mounts.iter().find(|record| record.id == id).ok_or("mesh: unknown mount id")?.auth.clone()
    };
    let io_r: Box<dyn MntIo> = Box::new(ChanIo { chan: chan.dup() });
    let io_w: Box<dyn MntIo> = Box::new(ChanIo { chan });
    rebind_transport(id, auth, io_r, io_w)
}

/// Start the ring consumer pool once.
fn start_ring_worker() {
    if RING_WORKER.swap(true, Ordering::AcqRel) {
        return;
    }
    if crate::kproc::kproc_create("ring-serve", ring_worker).is_err() {
        RING_WORKER.store(false, Ordering::Release);
    }
}

fn ring_worker() -> ! {
    loop {
        let jobs: Vec<(u32, Arc<MappedRing>)> = {
            let node = LockNode::new();
            RING_JOBS.lock(&node).iter().map(|job| (job.conn, Arc::clone(&job.ring))).collect()
        };
        let mut any = false;
        for (conn, ring) in jobs {
            if ring.flags() & crate::ring::RING_ENABLED == 0 {
                continue;
            }
            let Some((mnt, root_fid)) = mount_endpoint(conn) else {
                ring.set_flags(crate::ring::RING_ENABLED | crate::ring::RING_HUNGUP);
                let id = ring.id();
                {
                    let node = LockNode::new();
                    RING_JOBS.lock(&node).retain(|job| !Arc::ptr_eq(&job.ring, &ring));
                    CONN_RINGS.lock(&node).retain(|(c, seg)| !(*c == conn && *seg == id));
                }
                crate::ring::unhold(id);
                crate::attach::release_ring(id);
                continue;
            };
            let mut io = MountRingIo { mnt, fid: root_fid, offset: 0 };
            if ring.service(&mut io) > 0 {
                any = true;
            }
        }
        if !any {
            let _ = crate::kproc::sleep_ms(2);
        }
    }
}

fn mount_endpoint(conn: u32) -> Option<(Arc<Mnt>, u32)> {
    let node = LockNode::new();
    MOUNTS
        .lock(&node)
        .iter()
        .find(|record| record.id == conn)
        .and_then(|record| Some((record.mnt.upgrade()?, record.root_fid)))
}

/// The ring's connection data path: the mount root's 9P reads/writes.
struct MountRingIo {
    mnt: Arc<Mnt>,
    fid: u32,
    offset: u64,
}

impl RingIo for MountRingIo {
    fn read(&mut self, max: u32) -> core::result::Result<Vec<u8>, RingError> {
        match self.mnt.read(self.fid, self.offset, max) {
            Ok(data) => {
                self.offset = self.offset.saturating_add(data.len() as u64);
                Ok(data)
            }
            Err(_) => Err(RingError::Invalid),
        }
    }

    fn write(&mut self, data: &[u8]) -> core::result::Result<u32, RingError> {
        match self.mnt.write(self.fid, self.offset, data) {
            Ok(count) => {
                self.offset = self.offset.saturating_add(count as u64);
                Ok(count)
            }
            Err(_) => Err(RingError::Invalid),
        }
    }

    fn flush(&mut self) -> core::result::Result<(), RingError> {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// mount(2) with MAEAD: the same client bootstrap over a caller's fd
// ---------------------------------------------------------------------------

/// The factotum RPC file an `MAEAD` mount speaks to, in the caller's name space.
pub const FACTOTUM_RPC: &[u8] = b"/mnt/factotum/rpc";

/// An `MAEAD` mount's spec: `[dom=<d>] [node=<n>] [aname=<a>]`.  An empty
/// `dom` leaves the choice to factotum (its one `mesh_id` domain, or refusal).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AeadSpec {
    /// The mesh domain factotum selects the `mesh_id` key by.
    pub dom: Vec<u8>,
    /// The responder's node id, selecting its `mesh_peer` key.
    pub node: Vec<u8>,
    /// The Tattach aname sent once the session is sealed.
    pub aname: Vec<u8>,
}

fn attr_value_ok(value: &str) -> bool {
    !value.is_empty() && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

/// Parse an `MAEAD` spec; only `dom`, `node` and `aname` are accepted.
pub fn parse_aead_spec(spec: &[u8]) -> Result<AeadSpec> {
    let text = core::str::from_utf8(spec).map_err(|_| "mount: aead spec is not utf-8")?;
    let mut dom = None;
    let mut node = None;
    let mut aname = None;
    for word in text.split_whitespace() {
        let (key, value) = word.split_once('=').ok_or("mount: aead spec wants attr=value")?;
        let slot = match key {
            "dom" => &mut dom,
            "node" => &mut node,
            "aname" => &mut aname,
            _ => return Err("mount: unknown aead spec attribute"),
        };
        if slot.is_some() {
            return Err("mount: repeated aead spec attribute");
        }
        if key != "aname" && !attr_value_ok(value) {
            return Err("mount: bad aead spec value");
        }
        *slot = Some(value.as_bytes().to_vec());
    }
    Ok(AeadSpec {
        dom: dom.unwrap_or_default(),
        node: node.unwrap_or_default(),
        aname: aname.unwrap_or_default(),
    })
}

/// Open the caller's factotum RPC file for an `MAEAD` mount.
pub fn open_factotum_rpc(slash: &Chan, dot: &Chan, pg: &Arc<Lock<Pgrp>>) -> Result<Chan> {
    let c = crate::namec::namec(FACTOTUM_RPC, slash, dot, pg, NamecMode::Open)
        .map_err(|_| "mount: no factotum at /mnt/factotum/rpc")?;
    crate::namec::open_chan(&c, ORDWR)
}

/// The raw halves and factotum conversation a fresh `MAEAD` bootstrap runs on.
pub(crate) type AeadConnect = (Box<dyn MntIo>, Box<dyn MntIo>, Box<dyn FactotumRpcChan>);

/// `mount(2)`'s `MAEAD` leg: the sealed session for `chan` (reused when the
/// fd already carries one, refused when it carries a plain one, otherwise
/// a Noise bootstrap with a kernel-held factotum conversation, parked on the
/// fd), then the sealed Tattach, registered in `#m`'s mount table.
pub fn aead_mount<F>(chan: &mut Chan, spec: &AeadSpec, open_rpc: F) -> Result<Chan>
where
    F: FnOnce() -> Result<Chan>,
{
    if chan.mnt.is_none() && chan.dev == crate::dat::DEV_PIPE && let Some(pipe) = &chan.pipe {
        chan.mnt = crate::devpipe::shared_mnt_session(pipe, chan.qid.path);
    }
    if chan.mnt.is_none() {
        if !matches!(chan.dev, crate::dat::DEV_PIPE | crate::dat::DEV_SSL | crate::dat::DEV_IP) {
            return Err("mount: fd is not a 9P connection");
        }
        if chan.mode & OMASK != ORDWR {
            return Err("mount: fd is not open for read+write");
        }
    }
    let is_ip = chan.dev == crate::dat::DEV_IP;
    let mnt = aead_session(chan.mnt.clone(), is_ip, || {
        let rpc = FactotumRpc::from_chan(open_rpc()?, spec.dom.clone(), spec.node.clone())?;
        let io_r: Box<dyn MntIo> = Box::new(ChanIo { chan: chan.dup() });
        let io_w: Box<dyn MntIo> = Box::new(ChanIo { chan: chan.dup() });
        Ok((io_r, io_w, Box::new(rpc) as Box<dyn FactotumRpcChan>))
    })?;
    if chan.mnt.is_none() {
        if let Some(pipe) = &chan.pipe {
            crate::devpipe::set_shared_mnt_session(pipe, chan.qid.path, Arc::clone(&mnt));
        }
        chan.mnt = Some(Arc::clone(&mnt));
    }
    aead_attach(&mnt, spec)
}

/// The session step of [`aead_mount`], over any transport (the host tests'
/// in-memory link).
pub(crate) fn aead_session<F>(parked: Option<Arc<Mnt>>, is_ip: bool, connect: F) -> Result<Arc<Mnt>>
where
    F: FnOnce() -> Result<AeadConnect>,
{
    if let Some(mnt) = parked {
        if mnt.sealed_transport().is_none() {
            return Err("mount: fd already carries a plain 9P session");
        }
        return Ok(mnt);
    }
    let (io_r, io_w, factotum) = connect()?;
    let mnt = crate::aead_loop::finish_mount_noise(io_r, io_w, 0, factotum)?;
    if is_ip {
        mnt.set_read_timeout(MESH_READ_TIMEOUT_MS);
    }
    Ok(mnt)
}

/// The sealed Tattach of [`aead_mount`]; the session joins `MOUNTS` once,
/// weakly held, so `#m/status` counts it and `rebind <id> <fd>` can move it.
pub(crate) fn aead_attach(mnt: &Arc<Mnt>, spec: &AeadSpec) -> Result<Chan> {
    let root = crate::devmnt::attach(mnt, &spec.aname)?;
    let root_fid = root.mnt_fid_value().unwrap_or(0);
    let node = LockNode::new();
    let mut mounts = MOUNTS.lock(&node);
    mounts.retain(|record| record.mnt.strong_count() > 0);
    if mounts.iter().any(|record| core::ptr::eq(record.mnt.as_ptr(), Arc::as_ptr(mnt))) {
        return Ok(root);
    }
    mounts.push(MountRecord {
        id: NEXT_MOUNT_ID.fetch_add(1, Ordering::AcqRel),
        mnt: Arc::downgrade(mnt),
        _held: None,
        root_fid,
        auth: AuthMode::Factotum {
            path: FACTOTUM_RPC.to_vec(),
            dom: spec.dom.clone(),
            node: spec.node.clone(),
        },
        ip: Vec::new(),
        port: 0,
    });
    drop(mounts);
    let node = LockNode::new();
    STATUS.lock(&node).mounts += 1;
    Ok(root)
}

#[cfg(test)]
pub(crate) fn registered_count(mnt: &Arc<Mnt>) -> usize {
    let node = LockNode::new();
    MOUNTS.lock(&node).iter().filter(|record| core::ptr::eq(record.mnt.as_ptr(), Arc::as_ptr(mnt))).count()
}

fn mount_once(ip: &[u8], port: u16, auth: AuthMode, at: &[u8]) -> Result<()> {
    let ip = core::str::from_utf8(ip).map_err(|_| "mesh: bad address")?;
    let (io_r, io_w) = dial(ip, port)?;
    let mnt = match auth.clone() {
        AuthMode::Seam(secret) => crate::aead_loop::finish_mount(io_r, io_w, 0, secret)?,
        AuthMode::Factotum { path, dom, node } => {
            let factotum = FactotumRpc::open(&path, &dom, &node)?;
            crate::aead_loop::finish_mount_noise(io_r, io_w, 0, alloc::boxed::Box::new(factotum))?
        }
    };
    mnt.set_read_timeout(MESH_READ_TIMEOUT_MS);
    let root = crate::devmnt::attach(&mnt, b"")?;
    let root_fid = root.mnt_fid.as_ref().map(|fid| **fid).unwrap_or(0);
    // The ring target: the mount root, opened once for the consumer.
    let _ = mnt.open(root_fid, crate::dat::ORDWR as u8);
    bind_root(root, at)?;
    record_mount(mnt, root_fid, auth, ip, port);
    Ok(())
}

fn bind_root(mut root: Chan, at: &[u8]) -> Result<()> {
    let hooks = ns_hooks()?;
    let pg = (hooks.pgrp)().ok_or("mesh: mount from a context with no pgrp")?;
    let slash = (hooks.slash)().ok_or("mesh: mount from a context with no namespace")?;
    let dot = (hooks.dot)().ok_or("mesh: mount from a context with no namespace")?;
    let tgt = ChanGuard::new(
        crate::namec::namec(at, &slash, &dot, &pg, NamecMode::MountTarget)
            .map_err(|_| "mesh: bad mount target")?,
    );
    root.path = tgt.get().path.clone();

    let node = LockNode::new();
    let mut guard = pg.lock(&node);
    let result = guard.bind_reclaim(root, tgt.get(), 0);
    drop(guard);
    match result {
        Ok((_, evicted)) => {
            for ch in &evicted {
                crate::namec::close_chan(ch);
            }
        }
        Err((msg, failed_root)) => {
            crate::namec::close_chan(&failed_root);
            return Err(msg);
        }
    }
    {
        let node = LockNode::new();
        STATUS.lock(&node).mounts += 1;
    }
    Ok(())
}

fn record_mount(mnt: Arc<Mnt>, root_fid: u32, auth: AuthMode, ip: &str, port: u16) {
    let id = NEXT_MOUNT_ID.fetch_add(1, Ordering::AcqRel);
    {
        let node = LockNode::new();
        MOUNTS.lock(&node).push(MountRecord {
            id,
            mnt: Arc::downgrade(&mnt),
            _held: Some(mnt),
            root_fid,
            auth,
            ip: ip.as_bytes().to_vec(),
            port,
        });
    }
    note("mounted", "sealed mount bound");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dat::{DEV_MNT, Qid};

    struct NullMeshIo;

    impl MntIo for NullMeshIo {
        fn write_msg(&mut self, _buf: &[u8]) -> Result<u64> {
            Ok(0)
        }
        fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
            Ok(0)
        }
    }

    #[test]
    fn exporter_queue_holds_concurrent_connections() {
        WORKERS.store(1, Ordering::Release);
        let auth = ServerAuth::Seam(Key::from_bytes([1u8; 32]));
        for _ in 0..2 {
            dispatch(Box::new(NullMeshIo), Box::new(NullMeshIo), auth.clone())
                .expect("the connection queues");
        }
        let node = LockNode::new();
        let mut queue = WORK_QUEUE.lock(&node);
        assert!(queue.pop_front().is_some(), "the first client is queued");
        assert!(queue.pop_front().is_some(), "the second client is queued while the first waits");
        WORKERS.store(0, Ordering::Release);
    }

    #[test]
    fn fd_rebind_refuses_a_non_ip_or_unopened_fd() {
        fn pipe_fd(_fd: u64) -> Option<Chan> {
            Some(Chan::new(crate::dat::DEV_PIPE, Qid { path: 1, vers: 0, typ: 0 }, OREAD))
        }
        set_fd_hooks(MeshFdHooks { resolve: pipe_fd });
        assert_eq!(
            rebind_connection_fd(1, 3).err().as_deref(),
            Some("mesh: rebind fd is not a #I connection")
        );
        fn ip_fd(_fd: u64) -> Option<Chan> {
            Some(Chan::new(crate::dat::DEV_IP, Qid { path: 1, vers: 0, typ: 0 }, OREAD))
        }
        set_fd_hooks(MeshFdHooks { resolve: ip_fd });
        assert_eq!(
            rebind_connection_fd(1, 3).err().as_deref(),
            Some("mesh: rebind fd must be open ORDWR")
        );
    }

    #[test]
    fn aead_spec_takes_dom_node_and_aname_only() {
        let spec = parse_aead_spec(b"dom=mesh node=0a1b aname=/usr/glenda").expect("parses");
        assert_eq!(spec.dom, b"mesh");
        assert_eq!(spec.node, b"0a1b");
        assert_eq!(spec.aname, b"/usr/glenda");
        let spec = parse_aead_spec(b"  dom=r9.example  ").expect("dom alone");
        assert!(spec.node.is_empty() && spec.aname.is_empty());
        let spec = parse_aead_spec(b"node=0a").expect("no dom: factotum chooses");
        assert!(spec.dom.is_empty());
        assert_eq!(parse_aead_spec(b"").expect("empty spec").dom, b"");
        for (bad, why) in [
            (&b"dom=mesh role=server"[..], "mount: unknown aead spec attribute"),
            (b"dom=mesh !priv=00", "mount: unknown aead spec attribute"),
            (b"dom=mesh dom=other", "mount: repeated aead spec attribute"),
            (b"dom=me'sh", "mount: bad aead spec value"),
            (b"dom=", "mount: bad aead spec value"),
            (b"mesh", "mount: aead spec wants attr=value"),
        ] {
            assert_eq!(parse_aead_spec(bad).err(), Some(why), "{:?}", core::str::from_utf8(bad));
        }
    }

    #[test]
    fn aead_mount_refuses_a_non_stream_or_unopened_fd_before_factotum() {
        let qid = Qid { path: 1, vers: 0, typ: 0 };
        let spec = parse_aead_spec(b"dom=mesh").expect("spec");
        let asked = core::cell::Cell::new(false);
        let mut root = Chan::new(crate::dat::DEV_ROOT, qid, ORDWR);
        let refused = aead_mount(&mut root, &spec, || {
            asked.set(true);
            Err("factotum asked")
        });
        assert_eq!(refused.err(), Some("mount: fd is not a 9P connection"));
        let mut ip = Chan::new(crate::dat::DEV_IP, qid, OREAD);
        let refused = aead_mount(&mut ip, &spec, || {
            asked.set(true);
            Err("factotum asked")
        });
        assert_eq!(refused.err(), Some("mount: fd is not open for read+write"));
        assert!(!asked.get(), "factotum is not opened for a refused fd");
    }

    #[test]
    fn aead_mount_surfaces_a_missing_factotum_and_parks_nothing() {
        let qid = Qid { path: 1, vers: 0, typ: 0 };
        let spec = parse_aead_spec(b"").expect("spec");
        let mut ip = Chan::new(crate::dat::DEV_IP, qid, ORDWR);
        let refused = aead_mount(&mut ip, &spec, || Err("mount: no factotum at /mnt/factotum/rpc"));
        assert_eq!(refused.err(), Some("mount: no factotum at /mnt/factotum/rpc"));
        assert!(ip.mnt_session().is_none());
    }

    #[test]
    fn factotum_start_omits_an_empty_domain_for_factotum_to_choose() {
        let qid = Qid { path: 1, vers: 0, typ: 0 };
        let rpc = |dom: &[u8], node: &[u8]| {
            FactotumRpc::from_chan(Chan::new(DEV_MNT, qid, ORDWR), dom.to_vec(), node.to_vec())
                .expect("rpc")
        };
        assert_eq!(rpc(b"", b"").start_line(Role::Client), b"start proto=noise_ik role=client");
        assert_eq!(
            rpc(b"mesh", b"0a").start_line(Role::Client),
            b"start proto=noise_ik role=client dom=mesh node=0a"
        );
        assert_eq!(rpc(b"mesh", b"0a").start_line(Role::Server), b"start proto=noise_ik role=server dom=mesh");
    }

    #[test]
    fn chan_guard_closes_on_drop_and_disarms_without_closing() {
        let qid = Qid { path: 1, vers: 0, typ: 0 };
        let guard = ChanGuard::new(Chan::new(DEV_MNT, qid, 0));
        drop(guard);
        let guard = ChanGuard::new(Chan::new(DEV_MNT, qid, 0));
        let _ = guard.disarm();
    }

    #[test]
    fn root_vfs_refcounts_multi_fid_walks_rejects_bogus_from_qid_and_caps_huge_reads() {
        let root = attach(b"").expect("#m root");
        let mut vfs = RootVfs { root, chans: BTreeMap::new() };
        let root_qid = vfs.root_qid();

        // Unknown `from` qid must fail instead of silently walking from `self.root`!
        let bogus = Qid { path: 0xDEAD_BEEF, vers: 0, typ: QTDIR };
        assert!(
            vfs.walk(&bogus, b"status").is_err(),
            "walk from unknown qid must not silently fall back to root"
        );

        // Two distinct client fids walk the same `status` file -> same qid.path.
        let q1 = vfs.walk(&root_qid, b"status").expect("first walk status");
        let q2 = vfs.walk(&root_qid, b"status").expect("second walk status");
        assert_eq!(q1.path, q2.path);

        // First fid reads and clunks; second fid must STILL be able to read!
        let d1 = vfs.read(&q1, 0, 64).expect("read via first fid");
        assert!(!d1.is_empty());
        vfs.clunk(&q1);

        // Huge untrusted `count` (u32::MAX -> 4 GiB) must be capped safely,
        // and `q2` must still be alive after `q1` clunked.
        let d2 = vfs
            .read(&q2, 0, u32::MAX)
            .expect("second fid on same qid must survive first fid's clunk and cap u32::MAX");
        assert_eq!(d2, d1);
        vfs.clunk(&q2);
        assert!(vfs.read(&q2, 0, 64).is_err(), "final clunk drops the qid chan");
    }
}
