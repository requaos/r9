//! devether — the ethernet device `#l`: `/net/etherN` per
//! netif.h over the virtio-net/GENET/BCM43455 drivers.  Semantics ported
//! from 9/pc's `devether.c` + 9k's `netif.c` (the donors); the
//! Netif/Netfile model, the IRQ↔syscall handoff, and the EtherHooks live
//! in `netif.rs` (this file is the DEVICE surface: attach/walk/open/stat/
//! read/write/close as free functions, dispatched by chan.dev via
//! namec.rs's legs + syscall.rs's pread/pwrite arms — the established
//! port idiom; the dat.rs Dev trait is non-constructible, see
//! devroot.rs's header).
//!
//! The three-level tree (netif.c's netifgen): `#l` root → `etherN/`
//! (clone 0666, addr 0666, stats 0444, ifstats 0444, media 0444, plus
//! wifistatus/wifiscan/wifictl on wireless interfaces, plus one numbered
//! dir per allocated conversation) → `N/` (data + ctl at the owner
//! perms — 0666 until the first open, 0660 after, the single-user
//! netown collapse with byte-identical stat output — stats 0444, type
//! 0444, ifstats 0444).  stat(5) records carry FOUR strings
//! (name/uid/gid/muid — libc's statcheck rejects short records).
//!
//! Clone/open (netif.c:158-197): opening `clone` allocates the first
//! free conversation id and rewrites the chan's qid to IFQID(ifindex, id,
//! Nctlqid) — the returned file IS the new conversation's ctl; reading
//! ctl returns the id in decimal (readnum's 12-byte fixed shape).
//! Opening N/data or N/ctl re-opens that id (inuse++); dirs open
//! OREAD-only; addr/stats/type/ifstats/media/wifistatus/wifiscan are
//! OREAD-only; wifictl opens OWRITE-only.  The last close of a
//! data/ctl chan resets the conversation (type 0, owner cleared, queue
//! drained — netifclose verbatim in intent).
//!
//! The data-file write path is netif-faithful (devether.c:253-299):
//! writes only on the data qid; n > 1514 → "write too big" (Etoobig);
//! n < 60 → "write too small" (Etoosmall). The kernel overwrites the
//! source MAC with the NIC's negotiated address. The two-descriptor TX
//! chain carries a zeroed 12-byte header followed by the payload.
//!
//! The driver's `VIRTIO_NET` IRQ spinlock serializes TX allocation and
//! avail-index publication with IRQ retirement across CPUs. A full ring
//! blocks the writer until retirement frees a chain.
//!
//! The data-file read blocks per netif's qread semantics (Qmsg — one
//! WHOLE frame per read, the 14-byte-header Ethernet frame, the 12-byte
//! virtio header already stripped by the IRQ retire) via the devpipe-
//! shaped EtherHooks { current, block, wake }. TX does not loop frames
//! back into ingress.
//!
//! `connect N` selects the EtherType. `promiscuous` changes software
//! filtering only; `addmulti` and `remmulti` update the interface's
//! multicast MAC table. The driver does not negotiate CTRL_VQ.
//!
//! The `ifstats` file routes to the driver hook and prints the
//! per-queue accounting line in ethervirtio.c:439-468's shape —
//! `vq<q>: avail=<a> used=<u> lastused=<l> nintr=<x> nnote=<m>`
//! (comma-free for trivial host-side parsing; the devfeat/drvfeat
//! header lines of the donor are the legacy I/O-port register reads,
//! meaningless on the modern path and omitted).

extern crate alloc;

use alloc::vec::Vec;

use crate::dat::{Chan, Qid, DEV_ETHER, OREAD, OWRITE};
use crate::mcslock::{Lock, LockNode};
use crate::netif::{self, Media, NFILE, NUMSIZE};
use crate::Result;

// Boot and IRQ handlers reach netif's demux and wake hooks through the device.
pub use crate::netif::{
    EtherHooks, WifiDriverOps, WifiLinkInfo, WifiScanEntry, WifiSecurity, escape_wifi,
    normalize_scan_entries, rx_ingress, rx_ingress_if, set_hooks, tx_retired, unescape_wifi,
};

/// The config-change IRQ's port entry for interface 0: update the link
/// state, flush the address-dependent caches, and wake the devip poller.
/// Called from IRQ context after the driver guard drops — no lock, no
/// allocation here; the stack work is deferred to the `devip` kproc.
pub fn on_link_change(up: bool) {
    on_link_change_if(0, up);
}

/// Per-interface link-change entry.  Atomic state update; the devip
/// stack work is deferred when the generation advanced.
pub fn on_link_change_if(index: usize, up: bool) {
    if index >= netif::MAX_ETHERS {
        return;
    }
    let before = crate::netif::link_generation_if(index);
    crate::netif::on_link_change_if(index, up);
    if crate::netif::link_generation_if(index) != before {
        crate::devip::stack::link_changed_if(index);
    }
}

/// Unexpected Wi-Fi association loss for interface `index`: clear the
/// published association and, when it actually cleared one, drop link
/// state through the normal per-interface link-change path.  Explicit
/// connect's temporary Associating state and idle interfaces are no-ops.
pub fn on_wifi_link_lost_if(index: usize) -> bool {
    if !crate::netif::wifi_link_lost(index) {
        return false;
    }
    on_link_change_if(index, false);
    true
}

/// Plan 9 Qid type bytes (sys/include/libc.h).
const QTDIR: u8 = 0x80;
const QTFILE: u8 = 0x00;

// ---------------------------------------------------------------------------
// The driver seam: the arch-side bind (pci.rs/board.rs) publishes the
// negotiated device here; attach errors Enodev-shaped until it does.
// ---------------------------------------------------------------------------

/// The arch-side driver operations registered once at bind.
#[derive(Clone, Copy)]
pub struct EtherDriverOps {
    /// The negotiated MAC (the addr file, the stats `addr:` line, and
    /// the write path's source-MAC overwrite).
    pub mac: [u8; 6],
    /// Post one whole frame (60..=1514 bytes, source MAC already
    /// overwritten) to the TX ring: Ok(true) posted; Ok(false) ring
    /// full — the caller registers a TX waiter and blocks on the wake
    /// hook until the IRQ retire frees a slot.
    pub tx_post: fn(&[u8]) -> Result<bool>,
    /// The per-queue accounting snapshot for the ifstats file, one
    /// tuple per queue (vq0 = RX, vq1 = TX): (avail, used, lastused,
    /// nintr, nnote) — ethervirtio.c's ifstat fields.
    pub ifstats: fn() -> [(u16, u16, u16, u32, u32); 2],
}

#[derive(Clone, Copy)]
enum DriverSeam {
    Wired(EtherDriverOps),
    Wireless(WifiDriverOps),
}

impl DriverSeam {
    fn mac(&self) -> [u8; 6] {
        match self {
            DriverSeam::Wired(ops) => ops.mac,
            DriverSeam::Wireless(ops) => ops.mac,
        }
    }

    fn tx_post(&self) -> fn(&[u8]) -> Result<bool> {
        match self {
            DriverSeam::Wired(ops) => ops.tx_post,
            DriverSeam::Wireless(ops) => ops.tx_post,
        }
    }

    fn ifstats(&self) -> fn() -> [(u16, u16, u16, u32, u32); 2] {
        match self {
            DriverSeam::Wired(ops) => ops.ifstats,
            DriverSeam::Wireless(ops) => ops.ifstats,
        }
    }

    fn wifi(&self) -> Option<WifiDriverOps> {
        match self {
            DriverSeam::Wired(_) => None,
            DriverSeam::Wireless(ops) => Some(*ops),
        }
    }
}

static DRIVERS: Lock<[Option<DriverSeam>; netif::MAX_ETHERS]> =
    Lock::new("devetherdrv", [None, None, None, None]);

/// Publish once the device is live (DRIVER_OK, rings posted, IRQ armed)
/// — create the Netif and accept attaches.  Boot context, once; a second
/// publication is a boot bug (kept byte-compatible with the single-NIC
/// era).
pub fn publish_driver(ops: EtherDriverOps) {
    netif::publish(ops.mac);
    let node = LockNode::new();
    let mut guard = DRIVERS.lock(&node);
    assert!(guard[0].is_none(), "devether: driver published twice");
    guard[0] = Some(DriverSeam::Wired(ops));
}

/// Publish an indexed wired interface (e.g. ether0 is still published
/// through `publish_driver`; etherN uses this).  Returns an error instead
/// of panicking on duplicate/invalid publication.
pub fn publish_wired(index: usize, ops: EtherDriverOps) -> Result<()> {
    if index >= netif::MAX_ETHERS {
        return Err("devether: bad interface index");
    }
    {
        let node = LockNode::new();
        if DRIVERS.lock(&node)[index].is_some() {
            return Err("devether: driver published twice");
        }
    }
    netif::publish_if(index, ops.mac, Media::Wired)?;
    let node = LockNode::new();
    let mut guard = DRIVERS.lock(&node);
    if guard[index].is_some() {
        return Err("devether: driver published twice");
    }
    guard[index] = Some(DriverSeam::Wired(ops));
    Ok(())
}

/// Publish an indexed wireless interface: creates the Netif with
/// `media=wireless` and registers the Wi-Fi operations seam.
pub fn publish_wireless(index: usize, ops: WifiDriverOps) -> Result<()> {
    if index >= netif::MAX_ETHERS {
        return Err("devether: bad interface index");
    }
    {
        let node = LockNode::new();
        if DRIVERS.lock(&node)[index].is_some() {
            return Err("devether: driver published twice");
        }
    }
    netif::publish_if(index, ops.mac, Media::Wireless)?;
    let node = LockNode::new();
    let mut guard = DRIVERS.lock(&node);
    if guard[index].is_some() {
        return Err("devether: driver published twice");
    }
    guard[index] = Some(DriverSeam::Wireless(ops));
    Ok(())
}

fn driver_for(index: usize) -> Result<DriverSeam> {
    if index >= netif::MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    if let Some(ops) = DRIVERS.lock(&node)[index] {
        Ok(ops)
    } else if index == 0 {
        Err("devether: no ether0")
    } else {
        Err("devether: no such interface")
    }
}

/// The host tests' form of [`publish_driver`]: one process, so whichever
/// test needs the driver first publishes it (netif's `set_hooks_if_absent`
/// shape).  Whether this call was the one that published.
#[cfg(test)]
pub(crate) fn publish_driver_if_absent(ops: EtherDriverOps) -> bool {
    {
        let node = LockNode::new();
        if DRIVERS.lock(&node)[0].is_some() {
            return false;
        }
    }
    netif::publish_if_absent(ops.mac);
    let node = LockNode::new();
    let mut guard = DRIVERS.lock(&node);
    if guard[0].is_some() {
        return false;
    }
    guard[0] = Some(DriverSeam::Wired(ops));
    true
}

/// The host tests' indexed wireless publication helper.
#[cfg(test)]
pub(crate) fn publish_wireless_if_absent(index: usize, ops: WifiDriverOps) -> bool {
    if index >= netif::MAX_ETHERS {
        return false;
    }
    {
        let node = LockNode::new();
        if DRIVERS.lock(&node)[index].is_some() {
            return false;
        }
    }
    if !netif::is_published(index) {
        if netif::publish_if(index, ops.mac, Media::Wireless).is_err() {
            return false;
        }
    }
    let node = LockNode::new();
    let mut guard = DRIVERS.lock(&node);
    if guard[index].is_some() {
        return false;
    }
    guard[index] = Some(DriverSeam::Wireless(ops));
    true
}

/// Driver operations for interface 0. Returns "devether: no ether0"
/// until the bind publishes.
pub fn driver_ops() -> Result<EtherDriverOps> {
    match driver_for(0)? {
        DriverSeam::Wired(ops) => Ok(ops),
        DriverSeam::Wireless(_) => Err("devether: no ether0"),
    }
}

/// Driver operations for interface `index` (wired or wireless).  The
/// per-interface Ethernet adapter binds its netif conversations and TX
/// path through this seam.
pub fn driver_ops_if(index: usize) -> Result<EtherDriverOps> {
    let seam = driver_for(index)?;
    Ok(EtherDriverOps { mac: seam.mac(), tx_post: seam.tx_post(), ifstats: seam.ifstats() })
}

// ---------------------------------------------------------------------------
// attach + the file tree
// ---------------------------------------------------------------------------

/// attach(spec): the controller-number parse (devether.c's etherattach)
/// — empty spec defaults to unit 0; a published unit returns the `#l`
/// root; an unpublished unit errors `"devether: no such interface"`.
pub fn attach(spec: &[u8]) -> Result<Chan> {
    let unit = parse_spec(spec)?;
    let index = match usize::try_from(unit) {
        Ok(v) if v < netif::MAX_ETHERS => v,
        _ => return Err("devether: no such interface"),
    };
    if !netif::is_published(index) {
        return Err("devether: no such interface");
    }
    let mut c = Chan::new(DEV_ETHER, Qid { path: 0, vers: 0, typ: QTDIR }, 0);
    c.path = b"#l".to_vec();
    Ok(c)
}

/// The controller-number parse (the donor's strtoul shape): empty = 0;
/// a decimal number otherwise; trailing garbage or a non-number is
/// Ebadarg-shaped.
fn parse_spec(spec: &[u8]) -> Result<u64> {
    if spec.is_empty() {
        return Ok(0);
    }
    let mut v: u64 = 0;
    for &b in spec {
        if !b.is_ascii_digit() {
            return Err("devether: bad attach spec");
        }
        v = v.checked_mul(10).and_then(|v| v.checked_add(u64::from(b - b'0'))).ok_or("devether: bad attach spec")?;
    }
    Ok(v)
}

/// The static per-file metadata for the fixed files (the devcons FILES
/// precedent): level 2 (under etherN/) and level 3 (under a
/// conversation dir) share it via the qid helpers.
const LEVEL2_FILES: [(&[u8], u64, u32); 5] = [
    (b"clone", netif::NCLONEQID, 0o666),
    (b"addr", netif::NADDRQID, 0o666),
    (b"stats", netif::NSTATQID, 0o444),
    (b"ifstats", netif::NIFSTATQID, 0o444),
    (b"media", netif::NMEDIAQID, 0o444),
];

const WIFI_FILES: [(&[u8], u64, u32); 3] = [
    (b"wifistatus", netif::NWIFISTATUSQID, 0o444),
    (b"wifiscan", netif::NWIFISCANQID, 0o444),
    (b"wifictl", netif::NWIFICTLQID, 0o222),
];

const LEVEL3_FILES: [(&[u8], u64); 5] = [
    (b"data", netif::NDATAQID),
    (b"ctl", netif::NCTLQID),
    (b"stats", netif::NSTATQID),
    (b"type", netif::NTYPEQID),
    (b"ifstats", netif::NIFSTATQID),
];

/// Parse an interface directory name ("ether0".."ether3", canonical).
fn parse_ether_name(name: &[u8]) -> Option<usize> {
    let rest = name.strip_prefix(b"ether")?;
    if rest.is_empty() || (rest.len() > 1 && rest[0] == b'0') {
        return None;
    }
    let idx = parse_decimal(rest)?;
    (idx < netif::MAX_ETHERS).then_some(idx)
}

/// Walk a single name component (netifgen's child lookup).  Numeric
/// names at level 2 resolve to allocated conversation dirs.
pub fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    if c.qid.typ != QTDIR {
        return Err("devether: walk of a non-directory");
    }
    if name.is_empty() || name.contains(&b'/') {
        return Err("devether: walk takes a single name component");
    }
    let ifindex = netif::ifindex_of(c.qid.path);
    let (qid, typ) = match c.qid.path {
        0 => {
            let Some(idx) = parse_ether_name(name) else {
                return Err("devether: name not found");
            };
            if !netif::is_published(idx) {
                return Err("devether: name not found");
            }
            (netif::ifqid(idx, 0, netif::N2NDQID), QTDIR)
        }
        p if netif::nettype(p) == netif::N2NDQID => {
            let media = netif::media_of(ifindex).map_err(|_| "devether: name not found")?;
            if let Some((_, q, _)) = LEVEL2_FILES.iter().find(|(n, _, _)| *n == name) {
                (netif::ifqid(ifindex, 0, *q), QTFILE)
            } else if media == Media::Wireless
                && let Some((_, q, _)) = WIFI_FILES.iter().find(|(n, _, _)| *n == name)
            {
                (netif::ifqid(ifindex, 0, *q), QTFILE)
            } else if let Some(id) = parse_decimal(name) {
                let alloc = netif::conv_allocated_if(ifindex);
                if id >= NFILE || !alloc[id] {
                    return Err("devether: name not found");
                }
                (netif::ifqid(ifindex, id as u64, netif::N3RDQID), QTDIR)
            } else {
                return Err("devether: name not found");
            }
        }
        p if netif::nettype(p) == netif::N3RDQID => {
            if netif::media_of(ifindex).is_err() {
                return Err("devether: name not found");
            }
            let id = netif::netid(p);
            let Some((_, tag)) = LEVEL3_FILES.iter().find(|(n, _)| *n == name) else {
                return Err("devether: name not found");
            };
            (netif::ifqid(ifindex, id, *tag), QTFILE)
        }
        _ => return Err("devether: name not found"),
    };
    let mut nc = Chan::new(DEV_ETHER, Qid { path: qid, vers: 0, typ }, 0);
    nc.path = c.path.clone();
    nc.path.push(b'/');
    nc.path.extend_from_slice(name);
    Ok(nc)
}

/// A decimal name (the conversation dirs), None on any non-digit.
fn parse_decimal(name: &[u8]) -> Option<usize> {
    if name.is_empty() {
        return None;
    }
    let mut v: usize = 0;
    for &b in name {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add(usize::from(b - b'0'))?;
    }
    Some(v)
}

/// Open a walked chan (netifopen): dirs OREAD-only (Eperm shape);
/// data/ctl re-open the conversation (inuse++) with the first-opener
/// ownership collapse; clone allocates a fresh conversation and
/// rewrites the chan's qid to its ctl; the info files are OREAD-only
/// (Ebadarg shape); wifictl is OWRITE-only.
pub fn open(c: &Chan, mode: u32) -> Result<Chan> {
    let path = c.qid.path;
    if c.qid.typ == QTDIR {
        if mode != OREAD {
            return Err("devether: directory opens OREAD only");
        }
        let mut nc = Chan::new(c.dev, c.qid, mode);
        nc.path = c.path.clone();
        return Ok(nc);
    }
    let ifindex = netif::ifindex_of(path);
    let mut qid = c.qid;
    match netif::nettype(path) {
        netif::NDATAQID | netif::NCTLQID => {
            netif::conv_open_if(ifindex, netif::netid(path) as usize)?;
        }
        netif::NCLONEQID => {
            let id = netif::conv_alloc_if(ifindex)?;
            qid = Qid {
                path: netif::ifqid(ifindex, id as u64, netif::NCTLQID),
                vers: 0,
                typ: QTFILE,
            };
        }
        netif::NWIFICTLQID => {
            if mode != OWRITE {
                return Err("devether: wifictl opens OWRITE only");
            }
        }
        netif::NADDRQID
        | netif::NSTATQID
        | netif::NIFSTATQID
        | netif::NTYPEQID
        | netif::NMEDIAQID
        | netif::NWIFISTATUSQID
        | netif::NWIFISCANQID => {
            if mode != OREAD {
                return Err("devether: addr/stats/type/ifstats/media open OREAD only");
            }
        }
        _ => return Err("devether: open of unknown file"),
    }
    let mut nc = Chan::new(c.dev, qid, mode);
    nc.path = c.path.clone();
    Ok(nc)
}

/// dat.rs Chan::dup's bump for an open data/ctl chan (the devpipe
/// ref_open_end rule — see netif::conv_ref).
pub(crate) fn ref_open(qid_path: u64) {
    if matches!(netif::nettype(qid_path), netif::NDATAQID | netif::NCTLQID) {
        netif::conv_ref(qid_path);
    }
}

/// The close dispatch's DEV_ETHER arm (namec::close_chan, COPEN-gated
/// by the caller): the donor's netifclose — only data/ctl chans carry
/// the open-reference count.
pub fn close(c: &Chan) {
    if c.qid.typ == QTDIR {
        return;
    }
    if matches!(netif::nettype(c.qid.path), netif::NDATAQID | netif::NCTLQID) {
        netif::conv_close_if(netif::ifindex_of(c.qid.path), netif::netid(c.qid.path) as usize);
    }
}

// ---------------------------------------------------------------------------
// stat + directory listings (the stat(5) wire, FOUR strings per record —
// libc's statcheck walks four; convM2D.c)
// ---------------------------------------------------------------------------

/// One stat(5) wire record (the devcons/devpipe shape; uid/gid/muid
/// glenda).  Returns the byte count (the convD2M contract).
fn write_stat_record(
    sb: &mut [u8],
    name: &[u8],
    qid_path: u64,
    typ: u8,
    mode: u32,
    length: u64,
) -> Result<u64> {
    let need = 41 + (2 + name.len()) + 3 * (2 + 6);
    if sb.len() < need {
        return Err("devether: stat buffer too small");
    }
    let mut w = crate::dat::StatWriter::new(sb);
    w.u16(0); // type: unused this era
    w.u32(DEV_ETHER as u32);
    w.u8(typ);
    w.u32(0); // vers
    w.u64(qid_path);
    w.u32(mode);
    w.u32(0); // atime
    w.u32(0); // mtime
    w.u64(length);
    w.string(name);
    w.string(b"glenda");
    w.string(b"glenda");
    w.string(b"glenda"); // muid — the fourth string statcheck walks
    Ok(w.finish())
}

/// The record for one qid (the listing builder's and stat's shared
/// core).  `name` is the leaf name; lengths are computed live for the
/// counter files (the stats content shifts with the counter widths).
fn record_for(sb: &mut [u8], name: &[u8], qid_path: u64, typ: u8) -> Result<u64> {
    let tag = netif::nettype(qid_path);
    let ifindex = netif::ifindex_of(qid_path);
    let id = netif::netid(qid_path) as usize;
    let (mode, length) = if typ == QTDIR {
        (0x8000_0000 | 0o555, 0)
    } else {
        match tag {
            netif::NCLONEQID => (0o666, 0),
            netif::NADDRQID => (0o666, netif::addr_content_if(ifindex)?.len() as u64),
            netif::NDATAQID | netif::NCTLQID => {
                // The owner-collapse surface (0660 once first-opened).
                (if netif::conv_owned_if(ifindex, id) { 0o660 } else { 0o666 }, 0)
            }
            netif::NSTATQID => (0o444, netif::stats_content_if(ifindex)?.len() as u64),
            netif::NTYPEQID => (0o444, NUMSIZE as u64),
            netif::NIFSTATQID => (0o444, ifstats_content(ifindex)?.len() as u64),
            netif::NMEDIAQID => (0o444, netif::media_content(ifindex)?.len() as u64),
            netif::NWIFISTATUSQID => (0o444, netif::wifi_status_content(ifindex)?.len() as u64),
            netif::NWIFISCANQID => (0o444, netif::wifi_scan_content(ifindex)?.len() as u64),
            netif::NWIFICTLQID => (0o222, 0),
            _ => return Err("devether: stat of unknown file"),
        }
    };
    write_stat_record(sb, name, qid_path, typ, mode, length)
}

/// stat of a devether chan (sys_stat/sys_fstat's dispatch leg).
pub fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    let path = c.qid.path;
    if path == 0 {
        return write_stat_record(sb, b"#l", 0, QTDIR, 0x8000_0000 | 0o555, 0);
    }
    let ifindex = netif::ifindex_of(path);
    match netif::nettype(path) {
        netif::N2NDQID => {
            record_for(sb, netif::ifname_if(ifindex)?, path, QTDIR)
        }
        netif::N3RDQID => {
            // The conversation dir's name is its decimal id.
            let id = netif::netid(path);
            let mut name = Vec::new();
            let mut v = id;
            if v == 0 {
                name.push(b'0');
            }
            while v > 0 {
                name.insert(0, b'0' + (v % 10) as u8);
                v /= 10;
            }
            record_for(sb, &name, path, QTDIR)
        }
        netif::NCLONEQID => record_for(sb, b"clone", path, QTFILE),
        netif::NADDRQID => record_for(sb, b"addr", path, QTFILE),
        netif::NDATAQID => record_for(sb, b"data", path, QTFILE),
        netif::NCTLQID => record_for(sb, b"ctl", path, QTFILE),
        netif::NSTATQID => record_for(sb, b"stats", path, QTFILE),
        netif::NTYPEQID => record_for(sb, b"type", path, QTFILE),
        netif::NIFSTATQID => record_for(sb, b"ifstats", path, QTFILE),
        netif::NMEDIAQID => record_for(sb, b"media", path, QTFILE),
        netif::NWIFISTATUSQID => record_for(sb, b"wifistatus", path, QTFILE),
        netif::NWIFISCANQID => record_for(sb, b"wifiscan", path, QTFILE),
        netif::NWIFICTLQID => record_for(sb, b"wifictl", path, QTFILE),
        _ => Err("devether: stat of unknown file"),
    }
}

/// The directory listing (devdirread's shape): rebuilt per call from
/// the live conversation table; the streaming-offset convention.
fn dir_listing(c: &Chan) -> Result<Vec<u8>> {
    let mut listing = Vec::new();
    let mut emit = |name: &[u8], qid_path: u64, typ: u8| -> Result<()> {
        let start = listing.len();
        listing.resize(start + 41 + (2 + name.len()) + 3 * (2 + 6), 0);
        record_for(&mut listing[start..], name, qid_path, typ)?;
        Ok(())
    };
    match c.qid.path {
        0 => {
            let published = netif::published_table();
            for (idx, present) in published.iter().enumerate() {
                if !present {
                    continue;
                }
                emit(netif::ifname_if(idx)?, netif::ifqid(idx, 0, netif::N2NDQID), QTDIR)?;
            }
        }
        p if netif::nettype(p) == netif::N2NDQID => {
            let ifindex = netif::ifindex_of(p);
            let media = netif::media_of(ifindex)?;
            for (name, qid, _) in LEVEL2_FILES {
                emit(name, netif::ifqid(ifindex, 0, qid), QTFILE)?;
            }
            if media == Media::Wireless {
                for (name, qid, _) in WIFI_FILES {
                    emit(name, netif::ifqid(ifindex, 0, qid), QTFILE)?;
                }
            }
            // One numbered dir per ALLOCATED conversation (the donor
            // lists allocated slots regardless of inuse).
            let alloc = netif::conv_allocated_if(ifindex);
            for (id, present) in alloc.iter().enumerate() {
                if !present {
                    continue;
                }
                let mut name = Vec::new();
                let mut v = id;
                if v == 0 {
                    name.push(b'0');
                }
                while v > 0 {
                    name.insert(0, b'0' + (v % 10) as u8);
                    v /= 10;
                }
                emit(&name, netif::ifqid(ifindex, id as u64, netif::N3RDQID), QTDIR)?;
            }
        }
        p if netif::nettype(p) == netif::N3RDQID => {
            let ifindex = netif::ifindex_of(p);
            let id = netif::netid(p);
            for (name, tag) in LEVEL3_FILES {
                emit(name, netif::ifqid(ifindex, id, tag), QTFILE)?;
            }
        }
        _ => return Err("devether: read of a non-directory"),
    }
    Ok(listing)
}

// ---------------------------------------------------------------------------
// read
// ---------------------------------------------------------------------------

/// readstr's window onto a content byte string (9k dev.c): offset
/// semantics, u64::MAX = the streaming chan offset.
fn read_str(c: &mut Chan, buf: &mut [u8], offset: u64, content: &[u8]) -> u64 {
    let off = if offset == u64::MAX { c.offset } else { offset };
    let start = (off as usize).min(content.len());
    let avail = &content[start..];
    let n = avail.len().min(buf.len());
    buf[..n].copy_from_slice(&avail[..n]);
    if offset == u64::MAX {
        c.offset += n as u64;
    }
    n as u64
}

/// readnum's fixed-width number (9k devcons.c): the value right-
/// justified in NUMSIZE-1 columns plus a trailing space (12 bytes
/// total).  The donor passes Netfile.type — a 32-bit int
/// (netif.h:40) — through readnum's 32-bit `ulong` value parameter
/// (devcons.c:712): truncating, never sign-extending, because Plan 9
/// long/ulong is 32-bit even on amd64 (amd64/include/u.h — the 64-bit
/// types are vlong/uvlong, hence VLNUMSIZE=22 for the 64-bit values
/// NUMSIZE=12 cannot hold).  The `as u32` below reproduces that C
/// conversion byte-for-byte: `connect -1` truncates to 4294967295
/// (10 digits < NUMSIZE-1=11), so the pad arithmetic can never
/// underflow — do NOT add a saturating clamp; a guard would mask a
/// future width regression.
pub(crate) fn readnum_content(val: i64) -> Vec<u8> {
    // Decimal digits of the donor's 32-bit ulong view (the int→ulong
    // truncation — not a clamp, not an underflow guard).
    let v = val as u32 as u64;
    let mut digits = Vec::new();
    if v == 0 {
        digits.push(b'0');
    }
    let mut v = v;
    while v > 0 {
        digits.insert(0, b'0' + (v % 10) as u8);
        v /= 10;
    }
    let mut out = alloc::vec![b' '; NUMSIZE];
    let pad = NUMSIZE - 1 - digits.len();
    out[pad..NUMSIZE - 1].copy_from_slice(&digits);
    out
}

/// Read from a devether chan (netifread): dirs serve the stat-wire
/// listing; data serves one WHOLE frame (blocking, Qmsg — see below);
/// ctl returns the conversation id (readnum); stats/ifstats/addr/type/
/// media/wifistatus/wifiscan serve their live content.
pub fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    if c.qid.typ == QTDIR {
        let listing = dir_listing(c)?;
        return Ok(read_str(c, buf, offset, &listing));
    }
    let path = c.qid.path;
    let ifindex = netif::ifindex_of(path);
    match netif::nettype(path) {
        netif::NDATAQID => read_data(ifindex, c, buf),
        netif::NCTLQID => {
            let content = readnum_content(netif::netid(path) as i64);
            Ok(read_str(c, buf, offset, &content))
        }
        netif::NSTATQID => {
            let content = netif::stats_content_if(ifindex)?;
            Ok(read_str(c, buf, offset, &content))
        }
        netif::NADDRQID => {
            let content = netif::addr_content_if(ifindex)?;
            Ok(read_str(c, buf, offset, &content))
        }
        netif::NTYPEQID => {
            let t = netif::type_of_if(ifindex, netif::netid(path) as usize)?;
            let content = readnum_content(i64::from(t));
            Ok(read_str(c, buf, offset, &content))
        }
        netif::NIFSTATQID => {
            let content = ifstats_content(ifindex)?;
            Ok(read_str(c, buf, offset, &content))
        }
        netif::NMEDIAQID => {
            let content = netif::media_content(ifindex)?;
            Ok(read_str(c, buf, offset, &content))
        }
        netif::NWIFISTATUSQID => {
            let content = netif::wifi_status_content(ifindex)?;
            Ok(read_str(c, buf, offset, &content))
        }
        netif::NWIFISCANQID => {
            let content = netif::wifi_scan_content(ifindex)?;
            Ok(read_str(c, buf, offset, &content))
        }
        netif::NWIFICTLQID => Err("devether: wifictl is write-only"),
        _ => Err("devether: read of unknown file"),
    }
}

/// Blocking Qmsg read: consume one frame, discarding excess bytes if the
/// buffer is short. Check and register under one INGRESS guard: local IRQ
/// masking cannot exclude an arrival on another CPU. Drop before parking.
fn read_data(ifindex: usize, c: &mut Chan, buf: &mut [u8]) -> Result<u64> {
    let id = netif::netid(c.qid.path) as usize;
    // The pid is the registration's, so the hooks are wanted before the
    // first check.
    let h = netif::hooks()?;
    loop {
        match netif::pop_frame_or_register_if(ifindex, id, buf, (h.current)()) {
            netif::Pop::Frame(n) => return Ok(n),
            netif::Pop::Closed => return Ok(0), // EOF — the donor's qclosed queue
            netif::Pop::Empty => {}             // registered: from here an ingress wakes us
        }
        (h.block)(); // park mid-syscall; an ingress frame wakes us
    }
}

/// The ifstats file's content (the driver hook): one comma-free line
/// per queue in ethervirtio.c:439-468's accounting shape.
fn ifstats_content(ifindex: usize) -> Result<Vec<u8>> {
    let ops = driver_for(ifindex)?;
    let queues = (ops.ifstats())();
    let mut out = Vec::new();
    out.extend_from_slice(b"link: ");
    out.extend_from_slice(&decu(u64::from(crate::netif::link_up_if(ifindex))));
    out.extend_from_slice(b"\nlinkgen: ");
    out.extend_from_slice(&decu(crate::netif::link_generation_if(ifindex)));
    out.push(b'\n');
    for (q, (avail, used, lastused, nintr, nnote)) in queues.iter().enumerate() {
        out.extend_from_slice(b"vq");
        out.extend_from_slice(&decu(q as u64));
        out.extend_from_slice(b": avail=");
        out.extend_from_slice(&decu(u64::from(*avail)));
        out.extend_from_slice(b" used=");
        out.extend_from_slice(&decu(u64::from(*used)));
        out.extend_from_slice(b" lastused=");
        out.extend_from_slice(&decu(u64::from(*lastused)));
        out.extend_from_slice(b" nintr=");
        out.extend_from_slice(&decu(u64::from(*nintr)));
        out.extend_from_slice(b" nnote=");
        out.extend_from_slice(&decu(u64::from(*nnote)));
        out.push(b'\n');
    }
    Ok(out)
}

/// Decimal ASCII (the devproc dec idiom).
fn decu(mut v: u64) -> Vec<u8> {
    let mut out = Vec::new();
    if v == 0 {
        out.push(b'0');
    }
    while v > 0 {
        out.insert(0, b'0' + (v % 10) as u8);
        v /= 10;
    }
    out
}

// ---------------------------------------------------------------------------
// write
// ---------------------------------------------------------------------------

/// Write to a devether chan (devether.c's etherwrite): only the data,
/// ctl and wifictl qids accept writes; everything else is read-only (the
/// donor's Eperm arm).
pub fn write(c: &mut Chan, buf: &[u8], _offset: u64) -> Result<u64> {
    let path = c.qid.path;
    match netif::nettype(path) {
        netif::NDATAQID => write_data(netif::ifindex_of(path), buf),
        netif::NCTLQID => write_ctl(netif::ifindex_of(path), c, buf),
        netif::NWIFICTLQID => write_wifictl(netif::ifindex_of(path), buf),
        _ => Err("devether: file is read-only"),
    }
}

/// The data-file write (devether.c:283-299, netif-faithful): the bounds
/// gate (n > mtu=1514 → Etoobig; n < minmtu=60 → Etoosmall), the
/// source-MAC overwrite with the NIC's negotiated address, then the TX
/// post.  The 12-byte virtio header is the TX chain's zeroed header
/// page (num_buffers=0, §5.1.6.2.1) — prepended by the chain shape, not
/// by a copy.  A full ring BLOCKS on the wake hook until the IRQ
/// retire frees a slot.
fn write_data(ifindex: usize, buf: &[u8]) -> Result<u64> {
    let n = buf.len();
    // The bounds gate (devether.c:283-286): n > mtu → Etoobig, n <
    // minmtu → Etoosmall — read from the model (the donor's
    // ether->mtu/minmtu: 1514/60).
    let (minmtu, mtu) = netif::mtu_bounds_if(ifindex)?;
    if n > mtu as usize {
        return Err("devether: write too big");
    }
    if n < minmtu as usize {
        return Err("devether: write too small");
    }
    let ops = driver_for(ifindex)?;
    let mac = ops.mac();
    let tx_post = ops.tx_post();
    // Copy into a kernel buffer and overwrite the frame's source MAC
    // with the negotiated address (devether.c:294's memmove — the
    // caller's buffer is a user-memory view, never written).
    let mut frame = Vec::with_capacity(n);
    frame.extend_from_slice(buf);
    frame[6..12].copy_from_slice(&mac);
    let mut h: Option<netif::EtherHooks> = None;
    let mut registered = false;
    loop {
        if tx_post(&frame)? {
            netif::tx_posted_if(ifindex); // outpackets++ per frame posted
            return Ok(n as u64);
        }
        if !registered {
            // The TX ring has no free chain.  Register as a waiter (the
            // registration clears the wake flag first), then re-test
            // the ring ONCE before the first park:
            // the check cannot share INGRESS's acquisition with the
            // registration (tx_post takes the driver's lock, INGRESS's
            // own rank), and a retire on the other cpu may have freed
            // the ring between the full observation above and the
            // registration, draining a set that did not yet hold us.
            if h.is_none() {
                h = Some(netif::hooks()?);
            }
            netif::register_tx_waiter((h.unwrap().current)());
            registered = true;
            continue;
        }
        (h.unwrap().block)(); // park mid-syscall; a retire wakes us
        // The wake drained the waiter set: register again before the
        // next park.
        registered = false;
    }
}

/// `connect` accepts an EtherType or -1. `addmulti` and `remmulti` take
/// a MAC address. Synchronous writes rule out `nonblocking`.
fn write_ctl(ifindex: usize, c: &Chan, buf: &[u8]) -> Result<u64> {
    let id = netif::netid(c.qid.path) as usize;
    let n = buf.len();
    // The donor's 64-byte cmdbuf bound.
    let text = &buf[..n.min(63)];
    // matchtoken's shape: the verb, then whitespace-separated args.
    let mut it = text.split(|&b| b == b' ' || b == b'\t' || b == b'\n').filter(|w| !w.is_empty());
    let Some(verb) = it.next() else { return Ok(n as u64) }; // an empty write is a no-op
    match verb {
        b"connect" => {
            let Some(arg) = it.next() else { return Err("devether: bad ctl") };
            let typ = parse_i32(arg).ok_or("devether: bad ctl")?;
            if typ < -1 || typ > 0xffff {
                return Err("devether: ether-type out of range");
            }
            netif::conv_connect_if(ifindex, id, typ)?;
            Ok(n as u64)
        }
        b"promiscuous" => {
            netif::conv_promiscuous_if(ifindex, id)?;
            Ok(n as u64)
        }
        b"nonblocking" => Err("devether: nonblocking unsupported (writes are synchronous)"),
        b"addmulti" | b"remmulti" => {
            let Some(arg) = it.next() else { return Err("devether: bad ctl") };
            let mac = parse_mac(arg).ok_or("devether: bad ctl")?;
            if verb == b"addmulti" {
                netif::add_multicast_if(ifindex, mac);
            } else {
                netif::remove_multicast_if(ifindex, mac);
            }
            Ok(n as u64)
        }
        b"scanbs" | b"bridge" | b"headersonly" => Err("devether: ctl verb unsupported this era"),
        _ => Err("devether: bad ctl"),
    }
}

fn valid_psk(psk: &[u8]) -> bool {
    if psk.len() == 64 && psk.iter().all(|b| b.is_ascii_hexdigit()) {
        return true;
    }
    psk.len() >= 8 && psk.len() <= 63
}

fn wifi_ops(index: usize) -> Result<WifiDriverOps> {
    let seam = driver_for(index)?;
    seam.wifi().ok_or("devether: not a wireless interface")
}

fn write_wifictl(ifindex: usize, buf: &[u8]) -> Result<u64> {
    let n = buf.len();
    if netif_media(ifindex) != Some(Media::Wireless) {
        return Err("devether: name not found");
    }
    if n == 0 {
        return Err("devether: bad wifictl");
    }
    let mut line = buf;
    if line.ends_with(b"\n") {
        line = &line[..line.len() - 1];
    }
    if line.is_empty()
        || line.contains(&b'\n')
        || line.contains(&b'\r')
        || line.contains(&0)
    {
        return Err("devether: bad wifictl");
    }
    let mut parts = line
        .split(|&b| b == b' ' || b == b'\t')
        .filter(|p| !p.is_empty());
    let Some(verb) = parts.next() else { return Err("devether: bad wifictl") };
    match verb {
        b"scan" => {
            if parts.next().is_some() {
                return Err("devether: bad wifictl");
            }
            let ops = wifi_ops(ifindex)?;
            netif::wifi_begin_scan(ifindex)?;
            let result = (ops.scan)();
            netif::wifi_finish_scan(ifindex, result)?;
            Ok(n as u64)
        }
        b"disconnect" => {
            if parts.next().is_some() {
                return Err("devether: bad wifictl");
            }
            let ops = wifi_ops(ifindex)?;
            let res = (ops.disconnect)();
            netif::wifi_disconnect_state(ifindex)?;
            on_link_change_if(ifindex, false);
            res?;
            Ok(n as u64)
        }
        b"connect" => {
            let mut essid: Option<Vec<u8>> = None;
            let mut security: Option<WifiSecurity> = None;
            let mut psk: Option<Vec<u8>> = None;
            for tok in parts {
                let Some(eq) = tok.iter().position(|&b| b == b'=') else {
                    return Err("devether: bad wifictl");
                };
                let key = &tok[..eq];
                let val = &tok[eq + 1..];
                match key {
                    b"essid" => {
                        if essid.is_some() {
                            return Err("devether: bad wifictl");
                        }
                        let v = netif::unescape_wifi(val)?;
                        if v.is_empty() || v.len() > 32 {
                            return Err("devether: bad essid");
                        }
                        essid = Some(v);
                    }
                    b"security" => {
                        if security.is_some() {
                            return Err("devether: bad wifictl");
                        }
                        security = Some(
                            WifiSecurity::parse(val).ok_or("devether: bad security")?,
                        );
                    }
                    b"psk" => {
                        if psk.is_some() {
                            return Err("devether: bad wifictl");
                        }
                        psk = Some(netif::unescape_wifi(val)?);
                    }
                    _ => return Err("devether: bad wifictl"),
                }
            }
            let essid = essid.ok_or("devether: bad wifictl")?;
            let security = security.ok_or("devether: bad wifictl")?;
            if matches!(security, WifiSecurity::Wpa2 | WifiSecurity::Wpa3) {
                let Some(p) = psk.as_ref() else {
                    return Err("devether: psk required");
                };
                if !valid_psk(p) {
                    return Err("devether: bad psk");
                }
            }
            let ops = wifi_ops(ifindex)?;
            netif::wifi_begin_connect(ifindex, &essid, security)?;
            on_link_change_if(ifindex, false);
            let result = (ops.connect)(&essid, security, psk.as_deref());
            match netif::wifi_finish_connect(ifindex, result) {
                Ok(()) => {
                    on_link_change_if(ifindex, true);
                    Ok(n as u64)
                }
                Err(e) => {
                    on_link_change_if(ifindex, false);
                    Err(e)
                }
            }
        }
        _ => Err("devether: bad wifictl"),
    }
}

fn netif_media(ifindex: usize) -> Option<Media> {
    netif::media_of(ifindex).ok()
}

/// Six MAC octets as twelve hex digits without separators.
fn parse_mac(arg: &[u8]) -> Option<[u8; 6]> {
    if arg.len() != 12 {
        return None;
    }
    let mut out = [0u8; 6];
    for i in 0..6 {
        let hi = (arg[2 * i] as char).to_digit(16)?;
        let lo = (arg[2 * i + 1] as char).to_digit(16)?;
        out[i] = ((hi << 4) | lo) as u8;
    }
    Some(out)
}

fn parse_i32(arg: &[u8]) -> Option<i32> {
    if arg.is_empty() {
        return None;
    }
    let (neg, digits) = match arg[0] {
        b'-' => (true, &arg[1..]),
        _ => (false, arg),
    };
    if digits.is_empty() {
        return None;
    }
    let mut v: i64 = 0;
    for &b in digits {
        if !b.is_ascii_digit() {
            return None;
        }
        v = v.checked_mul(10)?.checked_add(i64::from(b - b'0'))?;
    }
    let v = if neg { -v } else { v };
    i32::try_from(v).ok()
}
