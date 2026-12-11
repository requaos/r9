//! mesh — the live two-VM `9P2000.aead` listener and dialer (`DIST-15`
//! Part B, `docs/factotum-mesh-bringup.md` §15.B–C).
//!
//! `#m/ctl` is the seam a shell uses to start the two halves:
//!
//! ```text
//! export <port> <secret-hex>          # a kernel kproc accepts on #I/tcp
//! mount <ipv4> <port> <secret-hex> <at>   # dial, seal, attach, bind in the caller
//! ```
//!
//! The listener opens `#I/tcp/<n>/listen` in a kproc, wraps the accepted
//! data conv as the two [`MntIo`] halves, and serves the real
//! [`ServerBootstrapDriver`]/[`ExportSession`] over [`RootVfs`] (the boot
//! paqfs root).  The dialer runs in the calling process's syscall context:
//! it connects, finishes the `Noise_IKpsk2` handshake through
//! [`crate::aead_loop::finish_mount`], attaches, and binds the mounted root
//! into the caller's namespace.
//!
//! The secret is the gate's D-16 test seam: the same 32 bytes are supplied
//! to both ends through `#m/ctl`, so this plan proves the transport and the
//! mount before the factotum-certified variant (the `proto=noise_ik` keys
//! and the CRL) is wired to the same seam.
//!
//! `#[forbid(unsafe_code)]`.

#![forbid(unsafe_code)]

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use crypto::key::Key;

use crate::chan::transport::Role;
use crate::dat::{Chan, DEV_MESH, OMASK, OREAD, ORDWR, OWRITE, QTDIR, QTFILE, Qid};
use crate::devmnt::{FactotumRpcChan, MntAuthError, MntIo};
use crate::exportfs::{ExportVfs, ServerBootstrapDriver};
use crate::mcslock::{Lock, LockNode};
use crate::namec::NamecMode;
use crate::pgrp::Pgrp;
use crate::Result;

/// The gate's fixed D-16 seam secret (both ends use the same 32 bytes).
const SEAM_SECRET: [u8; 32] = [0x5a; 32];

/// How a mesh endpoint obtains its session secret: the D-16 fixed seam,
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
const MESH_CTL: u64 = 1;
const MESH_STATUS: u64 = 2;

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

/// Walk one `#m` name.
pub fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    if c.qid.typ != QTDIR {
        return Err("mesh: walk of a non-directory");
    }
    let (path, typ) = match name {
        b"ctl" => (MESH_CTL, QTFILE),
        b"status" => (MESH_STATUS, QTFILE),
        _ => return Err("mesh: name not found"),
    };
    let mut nc = Chan::new(DEV_MESH, Qid { path, vers: 0, typ }, 0);
    nc.path = c.path.clone();
    nc.path.extend_from_slice(b"/");
    nc.path.extend_from_slice(name);
    Ok(nc)
}

/// Open a `#m` file (`ctl` write/read-write, `status` read-only).
pub fn open(c: &Chan, mode: u32) -> Result<Chan> {
    let access = mode & OMASK;
    if c.qid.path == MESH_STATUS && access != OREAD {
        return Err("mesh: status is read-only");
    }
    if c.qid.path == MESH_CTL && access == OREAD {
        return Err("mesh: ctl is write-only");
    }
    let mut nc = Chan::new(DEV_MESH, c.qid, mode);
    nc.path = c.path.clone();
    nc.copen = true;
    Ok(nc)
}

/// Read `#m/status`.
pub fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    if c.qid.path != MESH_STATUS {
        return Err("mesh: not readable");
    }
    let text = {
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
        _ => return Err("mesh: unknown ctl verb"),
    }
    Ok(buf.len() as u64)
}

/// Stat one `#m` file.
pub fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    let name: &[u8] = match c.qid.path {
        MESH_DIR => b"m",
        MESH_CTL => b"ctl",
        MESH_STATUS => b"status",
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

/// The write half over one TCP data conv.
struct ChanWrite {
    c: Chan,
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
        crate::namec::close_chan(&self.c);
    }
}

/// The read half over one TCP data conv.
struct ChanRead {
    c: Chan,
}

impl MntIo for ChanRead {
    fn write_msg(&mut self, _buf: &[u8]) -> Result<u64> {
        Err("mesh: the read half never writes")
    }

    fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
        let n = crate::devip::read(&mut self.c, buf, u64::MAX)?;
        if n == 0 {
        }
        Ok(n)
    }

    fn close_chan(&mut self) {
        crate::namec::close_chan(&self.c);
    }
}

// ---------------------------------------------------------------------------
// The server: a kernel listener over #I/tcp and the boot paqfs root
// ---------------------------------------------------------------------------

/// Serve `port` forever in the CALLING process's syscall context (the
/// `export` ctl verb).  A user process blocked in a kernel syscall is the
/// well-trodden context for devip's blocking reads; a kproc is not.
fn export(port: u16, auth: AuthMode) -> Result<()> {
    note("exporting", "export started");
    loop {
        // The wildcard announce rides the ether core only; a listener
        // started before ipconfig's bind would land on loopback.
        if !crate::devip::stack::ether_bound() {
            let _ = crate::kproc::sleep_ms(100);
            continue;
        }
        match accept_one(port) {
            Ok((io_r, io_w)) => {
                if let Err(e) = serve_one(io_r, io_w, auth.clone()) {
                    crate::println!("mesh: serve: {e}");
                    note("error", e);
                } else {
                    let node = LockNode::new();
                    STATUS.lock(&node).accepts += 1;
                    note("idle", "session ended");
                }
            }
            Err(e) => {
                crate::println!("mesh: export: {e}");
                note("error", e);
                // The gate may start the exporter before ipconfig binds
                // the medium (the serial console's line-buffer limit keeps
                // the setup and the export on separate lines); retry.
                let _ = crate::kproc::sleep_ms(250);
            }
        }
    }
}

/// Announce `port`, wait for one incoming call, and return its data halves.
fn accept_one(port: u16) -> Result<(Box<dyn MntIo>, Box<dyn MntIo>)> {
    let mut clone = net_open(b"#I/tcp/clone", ORDWR)?;
    let mut nb = [0u8; 16];
    let n = crate::namec::pread(&mut clone, &mut nb, u64::MAX)? as usize;
    let id: u64 = core::str::from_utf8(&nb[..n])
        .map_err(|_| "mesh: bad clone number")?
        .trim()
        .parse()
        .map_err(|_| "mesh: bad clone number")?;
    // The clone fd IS the new conv's ctl chan (Plan 9's clone
    // convention): keep it alive across the announce.
    let announce = format!("announce {port}\n");
    crate::devip::write(&mut clone, announce.as_bytes(), u64::MAX)?;

    crate::println!("mesh: announce ok conv={id}; waiting for a call");
    let listen_path = format!("#I/tcp/{id}/listen");
    let listen = net_open(listen_path.as_bytes(), OREAD)?;
    crate::println!("mesh: incoming call accepted");
    let conn = accepted_conv(&listen);
    if conn == 0 {
        return Err("mesh: accepted conv has no id");
    }

    // Open both data halves BEFORE releasing the accepted ctl: the new
    // conv's inuse count must never reach zero here.
    let io_r: Box<dyn MntIo> = Box::new(ChanRead { c: open_data(conn, OREAD)? });
    let io_w: Box<dyn MntIo> = Box::new(ChanWrite { c: open_data(conn, OWRITE)? });
    crate::namec::close_chan(&listen);
    crate::namec::close_chan(&clone);
    note("accepted", "incoming call");
    Ok((io_r, io_w))
}

/// A live `proto=noise_ik` client over factotum's RPC file.
struct FactotumRpc {
    chan: Chan,
    role: Role,
    dom: Vec<u8>,
    node: Vec<u8>,
    secret: Option<Key>,
}

impl FactotumRpc {
    fn open(path: &[u8], dom: &[u8], node: &[u8]) -> Result<FactotumRpc> {
        Ok(FactotumRpc {
            chan: open_ns(path, ORDWR)?,
            role: Role::Client,
            dom: dom.to_vec(),
            node: node.to_vec(),
            secret: None,
        })
    }

    fn req(&mut self, line: &[u8]) -> Result<Vec<u8>> {
        crate::devmnt::write(&mut self.chan, line, 0)?;
        // Heap, not stack: the factotum begin/exchange runs on the deep
        // ctl-write and mount call chains, where 4 KiB more kstack overruns.
        let mut buf = alloc::vec![0u8; 4096];
        let n = crate::namec::pread(&mut self.chan, &mut buf, u64::MAX)? as usize;
        Ok(buf[..n].to_vec())
    }
}

fn strip_prefix<'a>(reply: &'a [u8], prefix: &[u8]) -> Result<&'a [u8]> {
    reply.strip_prefix(prefix).ok_or("mesh: factotum reply shape")
}

fn done_secret(reply: &[u8]) -> Result<Key> {
    let payload = strip_prefix(reply, b"ok done ")?;
    if payload.len() < 32 {
        return Err("mesh: short factotum done");
    }
    Ok(Key::from_bytes(payload[..32].try_into().map_err(|_| "mesh: done secret")?))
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
        let mut start = b"start proto=noise_ik role=".to_vec();
        start.extend_from_slice(if role == Role::Client { b"client" } else { b"server" });
        start.extend_from_slice(b" dom=");
        start.extend_from_slice(&self.dom);
        if role == Role::Client && !self.node.is_empty() {
            start.extend_from_slice(b" node=");
            start.extend_from_slice(&self.node);
        }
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
            self.secret = Some(done_secret(&reply).map_err(|_| MntAuthError::Protocol)?);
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
            let secret = done_secret(&reply).map_err(|_| MntAuthError::Protocol)?;
            self.secret = Some(secret.clone());
            return Ok(secret);
        }
        Err(MntAuthError::NoSecret)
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

/// The gate's D-16 seam: a fixed exchange and the ctl-supplied secret.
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
    io_w: Box<dyn MntIo>,
    auth: AuthMode,
) -> Result<()> {
    match auth {
        AuthMode::Seam(secret) => {
            let mut factotum =
                SeamFactotum { secret, exchange: b"mesh server exchange".to_vec() };
            factotum.begin(Role::Server).map_err(|_| "mesh: factotum begin refused")?;
            serve_with(io_r, io_w, &mut factotum)
        }
        AuthMode::Factotum { path, dom, node } => {
            let mut factotum = FactotumRpc::open(&path, &dom, &node)?;
            factotum.begin(Role::Server).map_err(|_| "mesh: factotum begin refused")?;
            serve_with(io_r, io_w, &mut factotum)
        }
    }
}

fn serve_with(
    mut io_r: Box<dyn MntIo>,
    mut io_w: Box<dyn MntIo>,
    factotum: &mut dyn FactotumRpcChan,
) -> Result<()> {
    // A bootstrap refusal has no Rerror on the wire, so the data halves
    // must be closed here: otherwise the client's plain read waits forever
    // for a reply that will never come.
    let result = (|| -> Result<()> {
        // The driver embeds the BLAKE3 transcript (~2 KiB); keep it on the
        // heap so the deep serve/read path does not exhaust the kstack.
        let mut driver = alloc::boxed::Box::new(ServerBootstrapDriver::new(
            0,
            crate::chan::transport::TransportConfig::default(),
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
            let Some(mut session) = session else { continue };
            loop {
                let mut packet = match read_frame(&mut *io_r, msize) {
                    Ok(packet) => packet,
                    Err(_) => return Ok(()),
                };
                crate::exportfs::stage(12);
                let replies = session
                    .handle_packet(&mut packet, &mut vfs, 0, factotum)
                    .map_err(|_| "mesh: sealed handler failed")?;
                crate::exportfs::stage(13);
                for reply in &replies {
                    write_frame(&mut *io_w, reply)?;
                }
                crate::exportfs::stage(14);
            }
        }
    })();
    io_r.close_chan();
    io_w.close_chan();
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

/// The exported tree: the boot paqfs root, with one chan per walked qid.
struct RootVfs {
    root: Chan,
    chans: BTreeMap<u64, Chan>,
}

impl RootVfs {
    fn new() -> Result<RootVfs> {
        let root = crate::devroot::root()
            .ok_or("mesh: devroot not mounted")?
            .attach_root()?;
        Ok(RootVfs { root, chans: BTreeMap::new() })
    }

    fn opened(&mut self, qid: &Qid, mode: u32) -> core::result::Result<&mut Chan, &'static str> {
        let c = self.chans.get_mut(&qid.path).ok_or("mesh: no such qid")?;
        if !c.copen {
            let opened = crate::namec::open_chan(c, mode).map_err(|_| "mesh: open failed")?;
            *c = opened;
        }
        Ok(c)
    }
}

impl ExportVfs for RootVfs {
    fn root_qid(&self) -> Qid {
        self.root.qid
    }

    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        let base = match self.chans.get(&from.path) {
            Some(c) => c.dup(),
            None => self.root.dup(),
        };
        let nc = crate::namec::walk_one(&base, name).map_err(|_| "mesh: no such file")?;
        let qid = nc.qid;
        self.chans.insert(qid.path, nc);
        Ok(qid)
    }

    fn read(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        let c = self.opened(qid, OREAD)?;
        let mut buf = vec![0u8; count as usize];
        let n = crate::namec::pread(c, &mut buf, offset).map_err(|_| "mesh: read failed")? as usize;
        buf.truncate(n);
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
        if let Some(c) = self.chans.remove(&qid.path) {
            crate::namec::close_chan(&c);
        }
    }
}

// ---------------------------------------------------------------------------
// The client: dial, seal, attach, bind into the caller's namespace
// ---------------------------------------------------------------------------

/// Dial `ip!port`, seal with `secret`, attach, and bind at `at` in the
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

fn mount_once(ip: &[u8], port: u16, auth: AuthMode, at: &[u8]) -> Result<()> {
    let ip = core::str::from_utf8(ip).map_err(|_| "mesh: bad address")?;
    let mut clone = net_open(b"#I/tcp/clone", ORDWR)?;
    let mut nb = [0u8; 16];
    let n = crate::namec::pread(&mut clone, &mut nb, u64::MAX)? as usize;
    let id: u64 = core::str::from_utf8(&nb[..n])
        .map_err(|_| "mesh: bad clone number")?
        .trim()
        .parse()
        .map_err(|_| "mesh: bad clone number")?;
    // The clone fd IS the conv's ctl chan; the connect rides it and the
    // chan stays open until the data halves hold their own references.
    let connect = format!("connect {ip}!{port}\n");
    crate::println!("mesh: dialing {ip}!{port}");
    crate::devip::write(&mut clone, connect.as_bytes(), u64::MAX)?;

    let io_r: Box<dyn MntIo> = Box::new(ChanRead { c: open_data(id, OREAD)? });
    let io_w: Box<dyn MntIo> = Box::new(ChanWrite { c: open_data(id, OWRITE)? });
    let mnt = match auth {
        AuthMode::Seam(secret) => crate::aead_loop::finish_mount(io_r, io_w, 0, secret)?,
        AuthMode::Factotum { path, dom, node } => {
            let mut factotum = FactotumRpc::open(&path, &dom, &node)?;
            crate::aead_loop::finish_mount_noise(io_r, io_w, 0, alloc::boxed::Box::new(factotum))?
        }
    };
    crate::namec::close_chan(&clone);
    let mut root = crate::devmnt::attach(&mnt, b"")?;

    let hooks = ns_hooks()?;
    let pg = (hooks.pgrp)().ok_or("mesh: mount from a context with no pgrp")?;
    let slash = (hooks.slash)().ok_or("mesh: mount from a context with no namespace")?;
    let dot = (hooks.dot)().ok_or("mesh: mount from a context with no namespace")?;
    let tgt = crate::namec::namec(at, &slash, &dot, &pg, NamecMode::MountTarget)
        .map_err(|_| "mesh: bad mount target")?;
    root.path = tgt.path.clone();

    let node = LockNode::new();
    let mut guard = pg.lock(&node);
    let result = guard.bind(root, &tgt, 0);
    drop(guard);
    crate::namec::close_chan(&tgt);
    result?;
    {
        let node = LockNode::new();
        STATUS.lock(&node).mounts += 1;
    }
    note("mounted", "sealed mount bound");
    Ok(())
}
