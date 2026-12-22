//! netif — the Netif/Netfile model under devether `#l`:
//! the qid scheme, the conversation table, the counter set, the
//! per-conversation inbound frame queues, and the IRQ↔syscall handoff
//! machinery.  Semantics ported from 9k's `sys/src/9k/port/netif.h` +
//! `netif.c` and 9/pc's `devether.c` (the donors); this module is the
//! MODEL half — the `#l` device's file surface (attach/walk/open/stat/
//! read/write/close) lives in `devether.rs`.
//!
//! Differences from the donors:
//!
//! - First open changes the conversation's reported permissions from 0666 to 0660.
//! - `addmulti`/`remmulti` maintain a fixed table of interface-wide MAC
//!   subscriptions. Non-broadcast multicast requires a subscription or at
//!   least one promiscuous conversation before EtherType demux.
//! - Transmitted frames do not feed back into the receive queues.
//! - Up to `MAX_ETHERS` (4) interfaces share the `#l` tree, each with its
//!   own conversation table, counters, multicast table and link state.
//!
//! Qid scheme (netif.h:5-28, VERBATIM): the low 5 bits are the tag
//! (Ncloneqid=1, Naddrqid, N2ndqid, N3rdqid, Ndataqid, Nctlqid,
//! Nstatqid, Ntypeqid, Nifstatqid), `NETQID(i,t) = (i<<5)|t` — the same
//! low-5-bits-tag shape devpipe uses.  Interface 0 keeps those exact paths;
//! indexed interfaces add an interface word above bit 31:
//! `IFQID(ifindex, conv, tag) = ((ifindex as u64) << 32) | NETQID(conv, tag)`.
//! NOTE the donor's structural aliasing: NETQID(0,t) == t, so conversation
//! 0's `stats`/`ifstats` share qid paths with the etherN-level files of
//! the same tag — the donor resolves this by making Nstatqid/Nifstatqid
//! interface-level WHEREVER they appear (netifread serves `nif->` counters
//! regardless of NETID); we reproduce that exactly.
//!
//! LOCKING (the load-bearing invariants):
//!
//! - `NETIF` is an mcslock serializing all SYSCALL-context devether
//!   model ops (open/close/ctl/listing).  It is a LEAF lock: never held
//!   across block()/sched(), never taken from IRQ context.  The ONE
//!   permitted nesting is NETIF → INGRESS (the lifecycle ops write the
//!   canonical record and its IRQ-side mirror in one critical section);
//!   INGRESS → NETIF never happens, and the IRQ side never touches
//!   NETIF, so the nesting cannot deadlock.
//! - `INGRESS` is an [`IrqSpinLock`] ranked [`LockRank::NetIrq`] (90)
//!   shared by IRQ retirement, data-file reads and the devip adapter.
//!   Its IRQ mask prevents local re-entry; the lock excludes other CPUs.
//!   [`pop_frame_or_register`] checks and registers under one guard,
//!   clearing the wake flag before registration. Drop it before blocking.
//!   A writer cannot hold INGRESS across its check (`tx_post` takes
//!   the driver's lock, INGRESS's own rank), so it registers, re-tests
//!   the ring once, then blocks (`devether::write_data`).
//!   The IRQ-side wake call happens AFTER the guard drops (INGRESS is
//!   never held while the wake hook takes PROC_TABLE).
//! - No allocation happens in IRQ context: each conversation's frame
//!   store is preallocated at clone-open (syscall context) — the
//!   allocator's lock is a syscall-context lock too.

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::mcslock::{IrqSpinLock, Lock, LockNode};
use crate::smp::LockRank;
use crate::{MAX_WAITERS, Result, WAKE_BATCH};

// ---------------------------------------------------------------------------
// Qid scheme (netif.h:5-28 verbatim).  The tags are the low 5 bits of the
// qid path; the conversation id sits above them.
// ---------------------------------------------------------------------------

pub(crate) const NCLONEQID: u64 = 1;
pub(crate) const NADDRQID: u64 = 2;
pub(crate) const N2NDQID: u64 = 3;
pub(crate) const N3RDQID: u64 = 4;
pub(crate) const NDATAQID: u64 = 5;
pub(crate) const NCTLQID: u64 = 6;
pub(crate) const NSTATQID: u64 = 7;
pub(crate) const NTYPEQID: u64 = 8;
pub(crate) const NIFSTATQID: u64 = 9;
pub(crate) const NMEDIAQID: u64 = 10;
pub(crate) const NWIFISTATUSQID: u64 = 11;
pub(crate) const NWIFISCANQID: u64 = 12;
pub(crate) const NWIFICTLQID: u64 = 13;

/// The maximum number of published interfaces under `#l`.
pub const MAX_ETHERS: usize = 4;

/// NETQID(i,t) = (i<<5)|t.
pub(crate) fn netqid(i: u64, t: u64) -> u64 {
    (i << 5) | t
}

/// IFQID(ifindex, i, t) = ((ifindex as u64) << 32) | NETQID(i, t).
/// Interface 0 is byte-identical to the historical NETQID layout.
pub(crate) fn ifqid(ifindex: usize, i: u64, t: u64) -> u64 {
    ((ifindex as u64) << 32) | netqid(i, t)
}

/// The interface index encoded in a qid path.
pub(crate) fn ifindex_of(p: u64) -> usize {
    (p >> 32) as usize
}

/// NETTYPE(x) = x & 0x1f.
pub(crate) fn nettype(p: u64) -> u64 {
    p & 0x1f
}

/// NETID(x) = the conversation id, masked to the 27 bits below the
/// interface word (interface 0 is unchanged).
pub(crate) fn netid(p: u64) -> u64 {
    (p >> 5) & 0x07FF_FFFF
}

/// The conversation-table size (the donor etherif.h's `Ntypes`).
pub(crate) const NFILE: usize = 8;

/// The donor's NUMSIZE (portdat.h:780): a number file's fixed width —
/// the value right-justified in 11 columns plus a trailing space.
pub(crate) const NUMSIZE: usize = 12;

const ETH_NAMES: [&[u8]; MAX_ETHERS] = [b"ether0", b"ether1", b"ether2", b"ether3"];

// ---------------------------------------------------------------------------
// Interface media and Wi-Fi state/operations seam.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Media {
    Wired,
    Wireless,
}

impl Media {
    pub fn content(self) -> &'static [u8] {
        match self {
            Media::Wired => b"wired\n",
            Media::Wireless => b"wireless\n",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WifiSecurity {
    Open,
    Wpa2,
    Wpa3,
}

impl WifiSecurity {
    pub fn as_str(self) -> &'static str {
        match self {
            WifiSecurity::Open => "open",
            WifiSecurity::Wpa2 => "wpa2",
            WifiSecurity::Wpa3 => "wpa3",
        }
    }

    pub fn parse(token: &[u8]) -> Option<WifiSecurity> {
        match token {
            b"open" => Some(WifiSecurity::Open),
            b"wpa2" => Some(WifiSecurity::Wpa2),
            b"wpa3" => Some(WifiSecurity::Wpa3),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WifiScanEntry {
    pub essid: Vec<u8>,
    pub bssid: [u8; 6],
    pub rssi: i32,
    pub channel: u16,
    pub security: WifiSecurity,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WifiLinkInfo {
    pub bssid: [u8; 6],
    pub rssi: i32,
    pub channel: u16,
}

/// The arch-side wireless driver operations registered once at bind.
#[derive(Clone, Copy)]
pub struct WifiDriverOps {
    pub mac: [u8; 6],
    pub tx_post: fn(&[u8]) -> Result<bool>,
    pub ifstats: fn() -> [(u16, u16, u16, u32, u32); 2],
    pub scan: fn() -> Result<Vec<WifiScanEntry>>,
    pub connect: fn(&[u8], WifiSecurity, Option<&[u8]>) -> Result<WifiLinkInfo>,
    pub disconnect: fn() -> Result<()>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WifiLinkState {
    Disconnected,
    Scanning,
    Associating,
    Connected,
}

impl WifiLinkState {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            WifiLinkState::Disconnected => "disconnected",
            WifiLinkState::Scanning => "scanning",
            WifiLinkState::Associating => "associating",
            WifiLinkState::Connected => "connected",
        }
    }
}

pub(crate) struct WifiState {
    state: WifiLinkState,
    /// Whether the station is currently associated (true in Connected,
    /// and preserved across a scan triggered while connected).
    associated: bool,
    essid: Vec<u8>,
    bssid: Option<[u8; 6]>,
    rssi: i32,
    channel: u16,
    security: WifiSecurity,
    scan: Vec<WifiScanEntry>,
}

impl WifiState {
    fn new() -> WifiState {
        WifiState {
            state: WifiLinkState::Disconnected,
            associated: false,
            essid: Vec::new(),
            bssid: None,
            rssi: 0,
            channel: 0,
            security: WifiSecurity::Open,
            scan: Vec::new(),
        }
    }

    fn reset_disconnected(&mut self) {
        self.state = WifiLinkState::Disconnected;
        self.associated = false;
        self.essid.clear();
        self.bssid = None;
        self.rssi = 0;
        self.channel = 0;
        self.security = WifiSecurity::Open;
    }
}

fn needs_wifi_escape(b: u8) -> bool {
    b == b'%' || b <= 0x20 || b == 0x7f
}

/// Escape an SSID/PSK value for `wifistatus`, `wifiscan` and `wifictl`:
/// uppercase `%HH` for `%`, every byte <= 0x20, and 0x7F; all other bytes
/// are literal.
pub fn escape_wifi(input: &[u8]) -> Vec<u8> {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = Vec::with_capacity(input.len());
    for &b in input {
        if needs_wifi_escape(b) {
            out.push(b'%');
            out.push(HEX[(b >> 4) as usize]);
            out.push(HEX[(b & 0xf) as usize]);
        } else {
            out.push(b);
        }
    }
    out
}

fn hex_upper(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Decode an escaped SSID/PSK value.  Rejects lowercase or non-canonical
/// escapes, raw control/space/`%` bytes, and non-UTF-8 results.
pub fn unescape_wifi(input: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len());
    let mut i = 0usize;
    while i < input.len() {
        let b = input[i];
        if b == b'%' {
            if i + 2 >= input.len() {
                return Err("devether: bad wifi escape");
            }
            let hi = hex_upper(input[i + 1]).ok_or("devether: bad wifi escape")?;
            let lo = hex_upper(input[i + 2]).ok_or("devether: bad wifi escape")?;
            let val = (hi << 4) | lo;
            if !needs_wifi_escape(val) {
                return Err("devether: bad wifi escape");
            }
            out.push(val);
            i += 3;
        } else {
            if needs_wifi_escape(b) {
                return Err("devether: bad wifi escape");
            }
            out.push(b);
            i += 1;
        }
    }
    core::str::from_utf8(&out).map_err(|_| "devether: bad wifi escape")?;
    Ok(out)
}

/// Deduplicate scan entries by BSSID (keeping the strongest RSSI), then
/// sort by descending RSSI, bytewise ESSID, bytewise BSSID.
pub fn normalize_scan_entries(entries: &mut Vec<WifiScanEntry>) {
    let mut best: Vec<WifiScanEntry> = Vec::with_capacity(entries.len());
    for entry in entries.drain(..) {
        if let Some(pos) = best.iter().position(|e| e.bssid == entry.bssid) {
            if entry.rssi > best[pos].rssi {
                best[pos] = entry;
            }
        } else {
            best.push(entry);
        }
    }
    best.sort_by(|a, b| {
        b.rssi
            .cmp(&a.rssi)
            .then_with(|| a.essid.cmp(&b.essid))
            .then_with(|| a.bssid.cmp(&b.bssid))
    });
    *entries = best;
}

fn format_bssid(bssid: &[u8; 6]) -> Vec<u8> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(17);
    for (i, &b) in bssid.iter().enumerate() {
        if i > 0 {
            out.push(b':');
        }
        out.push(HEX[(b >> 4) as usize]);
        out.push(HEX[(b & 0xf) as usize]);
    }
    out
}

// ---------------------------------------------------------------------------
// The syscall-context model state (NETIF — the LEAF mcslock above).
// ---------------------------------------------------------------------------

/// Per-conversation bookkeeping (the donor's `Netfile`): the open
/// reference count (`inuse`), the ownership collapse record, and the
/// canonical demux fields (`typ`/`prom` — mirrored into INGRESS for the
/// IRQ retire; the two are written together in one syscall critical
/// section, so they can never disagree).
pub(crate) struct ConvBook {
    pub(crate) inuse: usize,
    /// First-opener-owns (the single-user netown collapse): set by the
    /// first data/ctl open; the stat/listing modes read 0660 once set,
    /// 0666 before (the donor's byte-identical surface).
    pub(crate) owner_set: bool,
    /// The ether-type filter (`connect N`; -1 = all).  0 is the unset
    /// state and matches no real ethertype.
    pub(crate) typ: i32,
    pub(crate) prom: bool,
}

impl ConvBook {
    const fn new() -> ConvBook {
        ConvBook { inuse: 0, owner_set: false, typ: 0, prom: false }
    }
}

/// The interface record (the donor's `Netif`): one per bound NIC.  The
/// IRQ-side mirrors (addr/bcast) live in INGRESS — the model's copies are
/// read by the file surface only.
pub(crate) struct Netif {
    /// The level-2 directory name ("ether0").
    pub(crate) name: &'static [u8],
    /// Address length (Eaddrlen = 6).
    pub(crate) alen: usize,
    /// The negotiated MAC (the addr file's content + the write path's
    /// source-MAC overwrite).
    pub(crate) addr: [u8; 6],
    /// devether.c:387-389: minmtu=ETHERMINTU(60), mtu=maxmtu=ETHERMAXTU(1514).
    pub(crate) mtu: u32,
    pub(crate) minmtu: u32,
    /// The stats file's `mbps:` field (a bound interface is 1000 Mbps).
    pub(crate) mbps: u32,
    /// Count of conversations in promiscuous mode (the stats `prom:`
    /// field + the donor's multicast-filter input).
    pub(crate) prom: u32,
    pub(crate) media: Media,
    pub(crate) wifi: Option<WifiState>,
    pub(crate) convs: [ConvBook; NFILE],
}

pub(crate) struct NetifTable {
    pub(crate) slots: [Option<Netif>; MAX_ETHERS],
}

impl NetifTable {
    const fn new() -> NetifTable {
        NetifTable { slots: [None, None, None, None] }
    }
}

/// The interface table: None per slot until the driver bind publishes.
pub(crate) static NETIF: Lock<NetifTable> = Lock::new("netif", NetifTable::new());

/// The live link state and monotonic generation, IRQ-safe (the config
/// change handler updates these without a lock), per interface.
static LINK_UP: [core::sync::atomic::AtomicBool; MAX_ETHERS] =
    [const { core::sync::atomic::AtomicBool::new(true) }; MAX_ETHERS];
static LINK_GEN: [core::sync::atomic::AtomicU64; MAX_ETHERS] =
    [const { core::sync::atomic::AtomicU64::new(0) }; MAX_ETHERS];

fn no_if_err(index: usize) -> &'static str {
    if index == 0 { "devether: no ether0" } else { "devether: no such interface" }
}

/// Publish interface 0 as wired at driver bind (devether::publish_driver is
/// the legacy caller).  Boot context, once; a second publication is a boot
/// bug.
pub(crate) fn publish(mac: [u8; 6]) {
    assert!(publish_if(0, mac, Media::Wired).is_ok(), "netif: interface published twice");
}

/// Publish interface `index` with the given media.  Boot context, once per
/// slot; returns an error instead of panicking for the indexed callers.
pub(crate) fn publish_if(index: usize, mac: [u8; 6], media: Media) -> Result<()> {
    if index >= MAX_ETHERS {
        return Err("devether: bad interface index");
    }
    LINK_UP[index].store(media == Media::Wired, core::sync::atomic::Ordering::Release);
    let node = LockNode::new();
    let mut guard = NETIF.lock(&node);
    if guard.slots[index].is_some() {
        return Err("netif: interface published twice");
    }
    guard.slots[index] = Some(Netif {
        name: ETH_NAMES[index],
        alen: 6,
        addr: mac,
        mtu: ETHERMAXTU as u32,
        minmtu: ETHERMINTU as u32,
        mbps: 1000,
        prom: 0,
        media,
        wifi: if media == Media::Wireless { Some(WifiState::new()) } else { None },
        convs: [const { ConvBook::new() }; NFILE],
    });
    // The IRQ-side demux reads the addresses from INGRESS (never the
    // NETIF lock) — mirror them now, before any frame can arrive.
    let ig_node = LockNode::new();
    let mut ig = INGRESS.lock(&ig_node);
    ig.ifs[index].addr = mac;
    ig.ifs[index].bcast = [0xff; 6];
    Ok(())
}

/// Update interface 0's link state; a change bumps the generation.
pub fn on_link_change(up: bool) {
    on_link_change_if(0, up);
}

/// Update interface `index`'s link state; a change bumps its generation.
/// IRQ-safe: no lock, no allocation (the config-change/wifi handlers run
/// in syscall or IRQ context).
pub fn on_link_change_if(index: usize, up: bool) {
    if index >= MAX_ETHERS {
        return;
    }
    if LINK_UP[index].swap(up, core::sync::atomic::Ordering::AcqRel) != up {
        LINK_GEN[index].fetch_add(1, core::sync::atomic::Ordering::AcqRel);
    }
}

/// The current link state of interface 0 (`true` = up).
pub fn link_up() -> bool {
    link_up_if(0)
}

/// The current link state of interface `index`.
pub fn link_up_if(index: usize) -> bool {
    if index >= MAX_ETHERS {
        return false;
    }
    LINK_UP[index].load(core::sync::atomic::Ordering::Acquire)
}

/// The monotonic link generation of interface 0.
pub fn link_generation() -> u64 {
    link_generation_if(0)
}

/// The monotonic link generation of interface `index`.
pub fn link_generation_if(index: usize) -> u64 {
    if index >= MAX_ETHERS {
        return 0;
    }
    LINK_GEN[index].load(core::sync::atomic::Ordering::Acquire)
}

/// Whether interface `index` has been published.
pub(crate) fn is_published(index: usize) -> bool {
    if index >= MAX_ETHERS {
        return false;
    }
    let node = LockNode::new();
    let guard = NETIF.lock(&node);
    guard.slots[index].is_some()
}

/// Whether each interface slot is published (the root listing source).
pub(crate) fn published_table() -> [bool; MAX_ETHERS] {
    let node = LockNode::new();
    let guard = NETIF.lock(&node);
    let mut out = [false; MAX_ETHERS];
    for (i, slot) in guard.slots.iter().enumerate() {
        out[i] = slot.is_some();
    }
    out
}

// ---------------------------------------------------------------------------
// The IRQ↔syscall handoff (INGRESS — the IrqSpinLock discipline above).
// ---------------------------------------------------------------------------

/// ETHERMINTU / ETHERMAXTU (9k's etherif.h:4-5) — the write path's
/// bounds and the frame-store slot size.
pub(crate) const ETHERMINTU: usize = 60;
pub(crate) const ETHERMAXTU: usize = 1514;

/// The per-conversation inbound queue bound: a fixed
/// 64 KiB frame store per open conversation.  Whole frames only (Qmsg);
/// a full store drops the inbound frame and counts a soverflow (the
/// donor's qpass-failure arm).
const CONV_STORE_CAP: usize = 64 * 1024;
const FRAME_SLOTS: usize = CONV_STORE_CAP / ETHERMAXTU; // 43

/// One conversation's preallocated frame store: `slots × ETHERMAXTU`
/// bytes of slot storage plus the free stack and the (slot, len) FIFO.
/// The FIFO is the donor's `Queue*` in Qmsg mode: one WHOLE frame per
/// pop. Each queued frame carries a global ingress sequence stamp:
/// the devip ether adapter's arrival-order merge
/// across its three conversations (0x800/0x806/0x86dd) compares head
/// stamps — per-conv FIFO order alone loses cross-conv arrival order.
///
/// ALL of this type's heap activity happens in `new` — which the caller
/// must run OUTSIDE the NetIrq-ranked INGRESS lock (rank 90 > the
/// heap's 80; the IRQ path never allocates).  Every container is
/// preallocated to the slot count, so `push`/`pop` — which run under
/// INGRESS from the rx IRQ retire as well as syscall context — never
/// grow or free.
struct FrameStore {
    bytes: Vec<u8>,
    /// Free slot indices (a stack; every slot starts free).
    free: Vec<u16>,
    /// Queued frames as (slot, len, seq) pairs — FIFO, whole frames.
    queue: VecDeque<(u16, u16, u64)>,
}

impl FrameStore {
    fn new() -> FrameStore {
        FrameStore {
            bytes: alloc::vec![0u8; FRAME_SLOTS * ETHERMAXTU],
            free: (0..FRAME_SLOTS as u16).rev().collect(),
            // Preallocate the queue to the slot count: `push` runs under
            // INGRESS (rx IRQ retire) and must never hit the heap.  A
            // frame is only queued by taking a free slot, so the queue
            // can never exceed the capacity reserved here.
            queue: VecDeque::with_capacity(FRAME_SLOTS),
        }
    }

    /// Push one whole frame: false when the store is absent (a closed
    /// conversation — impossible for a demux match, counted defensively
    /// by the caller) or full (the soverflow arm).  `seq` is the global
    /// ingress stamp (the adapter's merge key).
    ///
    /// Runs under INGRESS from both syscall and IRQ context: it must
    /// never allocate (the preallocated `queue`/`free` capacities make
    /// push_back/pop allocation-free).
    fn push(&mut self, frame: &[u8], seq: u64) -> bool {
        let Some(slot) = self.free.pop() else { return false };
        // The no-alloc contract guard: a full-capacity queue would make
        // push_back grow the ring (heap under INGRESS = rank violation).
        // `free` and `queue` partition the slot count, so a popped slot
        // guarantees the reserved capacity has room.
        debug_assert!(
            self.queue.len() < self.queue.capacity(),
            "FrameStore::push would allocate under INGRESS"
        );
        let n = frame.len().min(ETHERMAXTU);
        let base = slot as usize * ETHERMAXTU;
        self.bytes[base..base + n].copy_from_slice(&frame[..n]);
        self.queue.push_back((slot, n as u16, seq));
        true
    }

    /// The head frame's ingress stamp (None when empty) — the adapter's
    /// merge reads it WITHOUT popping.
    fn head_seq(&self) -> Option<u64> {
        self.queue.front().map(|(_, _, s)| *s)
    }

    /// Pop one whole frame (Qmsg): the frame is CONSUMED; when the
    /// caller's buffer is shorter, the excess is discarded (the donor
    /// qread's Qmsg arm: `freeb(b)` on the leftover, never a putback).
    fn pop(&mut self, buf: &mut [u8]) -> Option<u64> {
        let (slot, len, _seq) = self.queue.pop_front()?;
        let base = slot as usize * ETHERMAXTU;
        let n = (len as usize).min(buf.len());
        buf[..n].copy_from_slice(&self.bytes[base..base + n]);
        self.free.push(slot);
        Some(n as u64)
    }
}

/// The IRQ-facing per-conversation slot: the demux snapshot (mirrored
/// from the ConvBook at ctl-connect/close — see its header) plus the
/// frame store.  `open` mirrors "the conversation has a live data/ctl
/// open" — the read path's EOF condition (the donor's qclose: a reader
/// blocked when the last open closed wakes and reads EOF).
struct ConvSlot {
    typ: i32,
    prom: bool,
    open: bool,
    store: Option<FrameStore>,
}

impl ConvSlot {
    const fn new() -> ConvSlot {
        ConvSlot { typ: 0, prom: false, open: false, store: None }
    }
}

/// The interface-wide multicast MAC subscription table (the donor's
/// activemulti).  Fixed capacity: the IRQ ingress never allocates.
pub(crate) const MAX_MULTI: usize = 16;

struct IngressIf {
    convs: [ConvSlot; NFILE],
    /// The live counters (netif.c's stats-file fields):
    /// inpackets++ on EVERY inbound frame before demux; outpackets++
    /// per frame posted; soverflows++ per dropped delivery.
    inpackets: u64,
    outpackets: u64,
    soverflows: u64,
    /// The donor's `misses` — never incremented this era (the donor's
    /// etheriq doesn't either; the field exists for the file shape).
    #[allow(dead_code)]
    misses: u64,
    /// The demux's address snapshot (mirrored from the Netif at publish).
    addr: [u8; 6],
    bcast: [u8; 6],
    /// Count of promiscuous conversations (the donor's `nif->prom` —
    /// the multicast filter's global arm).
    prom: u32,
    /// The subscribed multicast MACs (`addmulti`/`remmulti`).
    multi: [[u8; 6]; MAX_MULTI],
    multi_len: usize,
}

impl IngressIf {
    const fn new() -> IngressIf {
        IngressIf {
            convs: [const { ConvSlot::new() }; NFILE],
            inpackets: 0,
            outpackets: 0,
            soverflows: 0,
            misses: 0,
            addr: [0; 6],
            bcast: [0xff; 6],
            prom: 0,
            multi: [[0; 6]; MAX_MULTI],
            multi_len: 0,
        }
    }
}

/// IRQ retirement state and live stats, serialized by INGRESS.
struct IngressState {
    ifs: [IngressIf; MAX_ETHERS],
    /// Global waiter set: a delivered frame wakes all readers. Each checks
    /// its own queue again. One slot per process avoids allocation in the IRQ.
    rx_waiters: WaitSet,
    /// Pids blocked on a TX-full write (woken by the retire).
    tx_waiters: WaitSet,
    /// The global ingress sequence counter: every inbound frame
    /// takes the next stamp BEFORE the demux loop, so the stamp order IS
    /// the arrival order across conversations (the devip ether adapter's
    /// three-queue merge compares head stamps).
    next_seq: u64,
}

/// A fixed-capacity pid set (one waiter per proc — sized by the shared
/// `MAX_WAITERS` const to the live proc table on both arches: 512 by
/// default, 2,048 under `dev_churn`, compile-time asserted against
/// `MAX_PROCS`).  pid 0 marks an empty slot (pids start at 1).  No
/// allocation ANYWHERE — drains move pids in [`WAKE_BATCH`]-sized
/// stack chunks so even a 2,048-slot set stays light on the kernel stack.
pub(crate) struct WaitSet {
    pids: [u64; MAX_WAITERS],
    /// Registrations dropped because the set was full.
    dropped: u64,
}

impl WaitSet {
    pub(crate) const fn new() -> WaitSet {
        WaitSet { pids: [0; MAX_WAITERS], dropped: 0 }
    }
    /// Clear the current wake flag under INGRESS even for a repeat registration.
    /// Any subsequent wake sets the flag so `block()` returns without parking.
    pub(crate) fn register(&mut self, pid: u64) {
        crate::smp::prepare_block();
        if pid == 0 || self.pids.contains(&pid) {
            return;
        }
        if let Some(slot) = self.pids.iter_mut().find(|p| **p == 0) {
            *slot = pid;
        } else {
            // Report overflow: a caller waiting without a slot may miss its wake.
            self.dropped += 1;
            crate::println!(
                "devether: waiter set full — registration for pid {pid} dropped (total dropped {})",
                self.dropped
            );
        }
    }
    /// Drain up to `out.len()` pids starting at `*cursor`, clearing each
    /// drained slot and advancing `*cursor` monotonically toward
    /// `MAX_WAITERS`.  A caller with a small stack buffer loops until
    /// `*cursor >= MAX_WAITERS` — guaranteeing one full pass over the set
    /// with bounded work even if woken procs re-register into earlier slots.
    pub(crate) fn take_from(&mut self, cursor: &mut usize, out: &mut [u64]) -> usize {
        let mut n = 0;
        while *cursor < self.pids.len() && n < out.len() {
            let p = &mut self.pids[*cursor];
            *cursor += 1;
            if *p != 0 {
                out[n] = *p;
                *p = 0;
                n += 1;
            }
        }
        n
    }
    /// Drain the set into `out` from index 0 — returns the count; every
    /// drained slot clears.
    #[cfg(test)]
    pub(crate) fn take(&mut self, out: &mut [u64]) -> usize {
        let mut cursor = 0;
        self.take_from(&mut cursor, out)
    }
    /// Number of registrations dropped at capacity.
    #[cfg(test)]
    pub(crate) fn dropped(&self) -> u64 {
        self.dropped
    }
}

/// Wake `pids[..nwake]` outside `INGRESS`, then finish draining any
/// remaining chunks of `pick` from `cursor` to `MAX_WAITERS` — releasing
/// `INGRESS` before every `(h.wake)` call (never held across `PROC_TABLE`).
fn wake_remaining(
    mut pids: [u64; WAKE_BATCH],
    mut nwake: usize,
    mut cursor: usize,
    pick: fn(&mut IngressState) -> &mut WaitSet,
) {
    let mut cached_hooks = None;
    loop {
        if nwake > 0 {
            if cached_hooks.is_none() {
                cached_hooks = hooks().ok();
            }
            if let Some(h) = cached_hooks {
                (h.wake)(&pids[..nwake]);
            }
        }
        if cursor >= MAX_WAITERS {
            break;
        }
        let node = LockNode::new();
        let mut ig = INGRESS.lock(&node);
        nwake = pick(&mut ig).take_from(&mut cursor, &mut pids);
    }
}

/// NetIrq (90) serializes IRQ retirement with readers and writers across
/// CPUs. Its local IRQ mask prevents re-entry on the same CPU.
static INGRESS: IrqSpinLock<IngressState> = IrqSpinLock::new(
    "netif_ingress",
    LockRank::NetIrq,
    IngressState {
        ifs: [const { IngressIf::new() }; MAX_ETHERS],
        rx_waiters: WaitSet::new(),
        tx_waiters: WaitSet::new(),
        next_seq: 1,
    },
);

// ---------------------------------------------------------------------------
// The block/wake hooks (the devpipe idiom — dependency-injected because
// port cannot see the arch's proc table).  Registered once from
// main9/exec_bootstrap alongside devpipe/devcons; a lazy hooks() accessor
// keeps a never-blocking op registration-free.
// ---------------------------------------------------------------------------

/// The arch-side block/wake hooks (devpipe's PipeHooks shape):
/// `current` names the calling proc (pid), `block` parks the caller
/// mid-syscall, `wake` readies the listed pids.
#[derive(Clone, Copy)]
pub struct EtherHooks {
    pub current: fn() -> u64,
    pub block: fn(),
    pub wake: fn(&[u64]),
}

static HOOKS: Lock<Option<EtherHooks>> = Lock::new("devether", None);

/// Register the arch-side hooks.  Called once during boot before any
/// user process exists; a second registration is a boot bug.
pub fn set_hooks(hooks: EtherHooks) {
    let node = LockNode::new();
    let mut guard = HOOKS.lock(&node);
    assert!(guard.is_none(), "devether: hooks registered twice");
    *guard = Some(hooks);
}

/// The host tests' form: they share one process, so whichever needs the
/// hooks first registers them and the rest find them.  Whether this call
/// was the one that registered.
#[cfg(test)]
pub(crate) fn set_hooks_if_absent(hooks: EtherHooks) -> bool {
    let node = LockNode::new();
    let mut guard = HOOKS.lock(&node);
    if guard.is_some() {
        return false;
    }
    *guard = Some(hooks);
    true
}

/// The host tests' form of [`publish`] (see [`set_hooks_if_absent`]).
#[cfg(test)]
pub(crate) fn publish_if_absent(mac: [u8; 6]) -> bool {
    let node = LockNode::new();
    let guard = NETIF.lock(&node);
    if guard.slots[0].is_some() {
        return false;
    }
    drop(guard);
    publish(mac);
    true
}

pub(crate) fn hooks() -> Result<EtherHooks> {
    let node = LockNode::new();
    HOOKS.lock(&node).ok_or("devether: block/wake hooks not registered")
}

// ---------------------------------------------------------------------------
// Conversation lifecycle (called by devether's open/close under no lock
// of its own — these take NETIF/INGRESS internally, sequentially).
// ---------------------------------------------------------------------------

/// The clone-open allocation for interface 0.
#[allow(dead_code)]
pub(crate) fn conv_alloc() -> Result<usize> {
    conv_alloc_if(0)
}

/// The clone-open allocation (netif.c's `openfile(nif, -1)`): the first
/// slot with `inuse == 0` (never-allocated or last-closed); a fresh
/// slot's store is allocated here (syscall context — the IRQ path never
/// allocates).  Returns the conversation id; the caller rewrites the
/// chan's qid to IFQID(ifindex, id, Nctlqid).
///
/// The FrameStore allocation runs OUTSIDE the INGRESS lock even though
/// the slot is chosen under NETIF: INGRESS is ranked NetIrq (90), above
/// the heap's HeapAlloc (80), and "NetIrq never allocates" is the rank
/// table's load-bearing rule — allocating under it trips the debug rank
/// checker (and in IRQ context would be unsafe outright).  NETIF is a
/// plain unranked MCSLock that serializes every conversation-lifecycle
/// call, so the chosen slot and its store's presence cannot change
/// between the check and the install.
pub(crate) fn conv_alloc_if(index: usize) -> Result<usize> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_mut() else { return Err(no_if_err(index)) };
    // Choose the slot first; NETIF serializes conv_alloc/conv_open/
    // conv_close, so no concurrent lifecycle call can claim it.
    let Some(id) = (0..NFILE).find(|&id| nif.convs[id].inuse == 0) else {
        return Err("devether: no free conversations");
    };
    // Read the INGRESS mirror's store presence under its lock, then
    // RELEASE it before the (allocating) FrameStore construction.  The
    // store is monotonic per slot while NETIF is held (only this
    // function ever installs one, and conv_close keeps it), so the
    // install below is unconditional when the check said absent.
    let ig_node = LockNode::new();
    let store_absent = INGRESS.lock(&ig_node).ifs[index].convs[id].store.is_none();
    let fresh_store = if store_absent { Some(FrameStore::new()) } else { None };
    // The INGRESS mirror is taken UNDER the Netif lock (the documented
    // NETIF → INGRESS order) — the canonical record and the mirror move
    // in one syscall critical section.  No allocation happens here.
    let ig_node = LockNode::new();
    let mut ig = INGRESS.lock(&ig_node);
    if let Some(store) = fresh_store {
        ig.ifs[index].convs[id].store = Some(store);
    }
    nif.convs[id].inuse = 1;
    nif.convs[id].owner_set = true;
    nif.convs[id].typ = 0;
    nif.convs[id].prom = false;
    ig.ifs[index].convs[id].typ = 0;
    ig.ifs[index].convs[id].prom = false;
    ig.ifs[index].convs[id].open = true;
    Ok(id)
}

/// Re-open conversation `id` on interface 0.
#[allow(dead_code)]
pub(crate) fn conv_open(id: usize) -> Result<()> {
    conv_open_if(0, id)
}

/// Re-open conversation `id` (netif.c's `openfile(nif, id)` — the
/// qreopen + inuse++ arm).  Errors Enodev-shaped when the slot was never
/// clone-allocated.
pub(crate) fn conv_open_if(index: usize, id: usize) -> Result<()> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_mut() else { return Err(no_if_err(index)) };
    if id >= NFILE {
        return Err("devether: no such conversation");
    }
    let ig_node = LockNode::new();
    let mut ig = INGRESS.lock(&ig_node);
    if ig.ifs[index].convs[id].store.is_none() {
        return Err("devether: no such conversation");
    }
    nif.convs[id].inuse += 1;
    if !nif.convs[id].owner_set {
        // First-opener-owns (the netown collapse).
        nif.convs[id].owner_set = true;
    }
    ig.ifs[index].convs[id].open = true;
    Ok(())
}

/// dat.rs Chan::dup's bump for an open data/ctl chan (the devpipe
/// ref_open_start_end rule): every value copy of an OPEN conversation
/// file is a new open reference, or rfork/dup'd fds would double-decrement
/// the conversation at close.
pub(crate) fn conv_ref(qid_path: u64) {
    let index = ifindex_of(qid_path);
    if index >= MAX_ETHERS {
        return;
    }
    let id = netid(qid_path) as usize;
    if id >= NFILE {
        return;
    }
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    if let Some(nif) = ng.slots[index].as_mut() {
        nif.convs[id].inuse += 1;
    }
}

/// The last-close reset for interface 0.
#[allow(dead_code)]
pub(crate) fn conv_close(id: usize) {
    conv_close_if(0, id);
}

/// The last-close reset (netif.c's netifclose): inuse--; at zero the
/// conversation resets (owner cleared, type 0, prom cleared, the queue
/// drained — the donor's qclose) and any blocked readers wake to EOF.
pub(crate) fn conv_close_if(index: usize, id: usize) {
    if index >= MAX_ETHERS || id >= NFILE {
        return;
    }
    let mut pids = [0u64; WAKE_BATCH];
    let mut cursor = MAX_WAITERS;
    let mut nwake = 0;
    {
        let node = LockNode::new();
        let mut ng = NETIF.lock(&node);
        let ig_node = LockNode::new();
        let mut ig = INGRESS.lock(&ig_node);
        let Some(nif) = ng.slots[index].as_mut() else { return };
        let book = &mut nif.convs[id];
        if book.inuse > 0 {
            book.inuse -= 1;
        }
        if book.inuse == 0 {
            if book.prom {
                book.prom = false;
                nif.prom = nif.prom.saturating_sub(1);
                ig.ifs[index].prom = ig.ifs[index].prom.saturating_sub(1);
            }
            book.owner_set = false;
            book.typ = 0;
            let slot = &mut ig.ifs[index].convs[id];
            slot.typ = 0;
            slot.prom = false;
            slot.open = false;
            if let Some(store) = slot.store.as_mut() {
                // qclose: the queue drains; the slots return free.
                // In-place reset — assigning a freshly collected Vec
                // would allocate AND free under the NetIrq-ranked
                // INGRESS lock (rank 90 > the heap's 80; the IRQ path
                // never allocates).  The existing capacity holds every
                // slot (FrameStore::new reserved exactly FRAME_SLOTS).
                store.queue.clear();
                store.free.clear();
                store.free.extend((0..FRAME_SLOTS as u16).rev());
            }
            cursor = 0;
            nwake = ig.rx_waiters.take_from(&mut cursor, &mut pids);
        }
    }
    // A blocked reader of the closed conversation wakes and reads EOF
    // (the donor's qclose → qwait-returns-0 arm).  The wake hook call is
    // OUTSIDE the locks (never hold either across PROC_TABLE).
    wake_remaining(pids, nwake, cursor, |ig| &mut ig.rx_waiters);
}

/// `connect N` on interface 0.
#[allow(dead_code)]
pub(crate) fn conv_connect(id: usize, typ: i32) -> Result<()> {
    conv_connect_if(0, id, typ)
}

/// `connect N` (netifwrite): set the conversation's ether-type filter.
/// N is range-checked to the ether-type width plus -1 (connect -1 =
/// all); the donor's typeinuse check rejects a positive type already in
/// use on another conversation (Einuse shape).
pub(crate) fn conv_connect_if(index: usize, id: usize, typ: i32) -> Result<()> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_mut() else { return Err(no_if_err(index)) };
    if id >= NFILE {
        return Err("devether: no such conversation");
    }
    if typ > 0 {
        for (other, book) in nif.convs.iter().enumerate() {
            if other != id && book.inuse > 0 && book.typ == typ {
                return Err("devether: ether-type already in use");
            }
        }
    }
    nif.convs[id].typ = typ;
    let ig_node = LockNode::new();
    let mut ig = INGRESS.lock(&ig_node);
    ig.ifs[index].convs[id].typ = typ;
    Ok(())
}

/// `promiscuous` on interface 0.
#[allow(dead_code)]
pub(crate) fn conv_promiscuous(id: usize) -> Result<()> {
    conv_promiscuous_if(0, id)
}

/// `promiscuous` updates software demux and the `prom:` count. There is
/// no hardware control queue to change the NIC filter.
pub(crate) fn conv_promiscuous_if(index: usize, id: usize) -> Result<()> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_mut() else { return Err(no_if_err(index)) };
    if id >= NFILE {
        return Err("devether: no such conversation");
    }
    if !nif.convs[id].prom {
        nif.convs[id].prom = true;
        nif.prom += 1;
        let ig_node = LockNode::new();
        let mut ig = INGRESS.lock(&ig_node);
        ig.ifs[index].convs[id].prom = true;
        ig.ifs[index].prom += 1;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The IRQ retire's entries (IRQ context — the handler calls these; the
// IrqSpinLock discipline above is what makes them safe there).
// ---------------------------------------------------------------------------

/// The Ethernet multicast MAC for a v4 (224/4) or v6 (ff00::/8) group.
pub fn multicast_mac(ip: &[u8; 16]) -> Option<[u8; 6]> {
    if ip[0] == 0xff {
        return Some([0x33, 0x33, ip[12], ip[13], ip[14], ip[15]]);
    }
    let v4 = crate::devip::v4_of(ip)?;
    if v4[0] & 0xf0 != 0xe0 {
        return None;
    }
    Some([0x01, 0x00, 0x5e, v4[1] & 0x7f, v4[2], v4[3]])
}

/// Subscribe one multicast MAC on interface 0 (devether's `addmulti`).  Idempotent.
#[allow(dead_code)]
pub(crate) fn add_multicast(mac: [u8; 6]) {
    add_multicast_if(0, mac);
}

/// Subscribe one multicast MAC on interface `index`.
pub(crate) fn add_multicast_if(index: usize, mac: [u8; 6]) {
    if index >= MAX_ETHERS {
        return;
    }
    let node = LockNode::new();
    let mut ig = INGRESS.lock(&node);
    let st = &mut ig.ifs[index];
    if st.multi[..st.multi_len].contains(&mac) {
        return;
    }
    if st.multi_len < MAX_MULTI {
        let slot = st.multi_len;
        st.multi[slot] = mac;
        st.multi_len = slot + 1;
    }
}

/// Drop one multicast MAC subscription on interface 0 (devether's `remmulti`).
#[allow(dead_code)]
pub(crate) fn remove_multicast(mac: [u8; 6]) {
    remove_multicast_if(0, mac);
}

/// Drop one multicast MAC subscription on interface `index`.
pub(crate) fn remove_multicast_if(index: usize, mac: [u8; 6]) {
    if index >= MAX_ETHERS {
        return;
    }
    let node = LockNode::new();
    let mut ig = INGRESS.lock(&node);
    let st = &mut ig.ifs[index];
    if let Some(pos) = st.multi[..st.multi_len].iter().position(|m| *m == mac) {
        for i in pos..st.multi_len - 1 {
            st.multi[i] = st.multi[i + 1];
        }
        st.multi_len -= 1;
    }
}

/// Whether a multicast MAC is subscribed on interface 0 (the host pins' assertion).
#[cfg(test)]
pub(crate) fn multicast_has(mac: [u8; 6]) -> bool {
    let node = LockNode::new();
    let ig = INGRESS.lock(&node);
    ig.ifs[0].multi[..ig.ifs[0].multi_len].contains(&mac)
}

fn ingress_into_if(st: &mut IngressIf, frame: &[u8], seq: u64) -> bool {
    st.inpackets += 1;
    if frame.len() < 14 {
        return false; // runt — counted as inbound, undeliverable
    }
    let tome = frame[0..6] == st.addr;
    let multi = frame[0] & 1 != 0;
    let bcast = frame[0..6] == st.bcast;
    // The donor's multicast gate: a non-broadcast group frame is
    // delivered only when a conversation is promiscuous or the group's
    // MAC is subscribed (`addmulti`).
    if multi && !bcast && st.prom == 0 {
        let mac: [u8; 6] = frame[0..6].try_into().unwrap();
        if !st.multi[..st.multi_len].contains(&mac) {
            return false;
        }
    }
    let etype = u16::from_be_bytes([frame[12], frame[13]]) as i32;
    let mut delivered = false;
    let mut drops: u64 = 0;
    for slot in st.convs.iter_mut() {
        if !slot.open {
            continue;
        }
        if slot.typ != etype && slot.typ >= 0 {
            continue;
        }
        if !(tome || multi || slot.prom) {
            continue;
        }
        match slot.store.as_mut() {
            Some(store) => {
                if store.push(frame, seq) {
                    delivered = true;
                } else {
                    drops += 1;
                }
            }
            None => drops += 1, // open-without-store: impossible; counted loudly
        }
    }
    st.soverflows += drops;
    delivered
}

/// RX ingress for interface 0 (devether.c's etheriq).
pub fn rx_ingress(frame: &[u8]) {
    rx_ingress_if(0, frame);
}

/// RX ingress for interface `index` (devether.c's etheriq): count EVERY
/// inbound frame, demux to every conversation whose filter matches
/// (typ == ethertype or -1) and whose delivery gate passes (to-me,
/// admitted multicast including broadcast, or promiscuous). Count full
/// queues and wake blocked readers.
pub fn rx_ingress_if(index: usize, frame: &[u8]) {
    if index >= MAX_ETHERS {
        return;
    }
    let node = LockNode::new();
    let mut ig = INGRESS.lock(&node);
    // The arrival stamp: ONE counter per frame, taken before the demux
    // loop — the stamp order is the arrival order across conversations
    // (the devip ether adapter's merge key).
    let seq = ig.next_seq;
    ig.next_seq = ig.next_seq.wrapping_add(1);
    let delivered = ingress_into_if(&mut ig.ifs[index], frame, seq);
    if !delivered {
        return;
    }
    let mut pids = [0u64; WAKE_BATCH];
    let mut cursor = 0;
    let nwake = ig.rx_waiters.take_from(&mut cursor, &mut pids);
    drop(ig);
    // Drop INGRESS before the wake hook takes PROC_TABLE.
    wake_remaining(pids, nwake, cursor, |ig| &mut ig.rx_waiters);
}

/// Wake blocked writers after the IRQ handler retires at least one TX entry.
pub fn tx_retired() {
    wake_remaining([0u64; WAKE_BATCH], 0, 0, |ig| &mut ig.tx_waiters);
}

/// outpackets++ for interface 0 — the write path's per-frame-posted count.
#[allow(dead_code)]
pub(crate) fn tx_posted() {
    tx_posted_if(0);
}

/// outpackets++ for interface `index` (the donor's etheroq arm: counted
/// at post time, not at retire).
pub(crate) fn tx_posted_if(index: usize) {
    if index >= MAX_ETHERS {
        return;
    }
    let node = LockNode::new();
    let mut ig = INGRESS.lock(&node);
    ig.ifs[index].outpackets += 1;
}

/// Register the calling pid as blocked on a TX-full write (the write
/// path's full-ring arm).  [`WaitSet::register`] clears the pid's wake
/// flag before it becomes wake-targetable. Because the
/// ring's check cannot run under INGRESS, the caller then re-tests the
/// ring once before its first block — a retire on the other CPU may have
/// freed it between the full observation and this registration, draining
/// a set that did not yet hold the caller.
pub(crate) fn register_tx_waiter(pid: u64) {
    let node = LockNode::new();
    let mut ig = INGRESS.lock(&node);
    ig.tx_waiters.register(pid);
}

/// The data-read population check: one whole frame popped into `buf`
/// (Qmsg — excess discarded), Empty (the caller blocks), or Closed (the
/// conversation's last open closed — the donor's qclosed-queue EOF).
pub(crate) enum Pop {
    Frame(u64),
    Empty,
    Closed,
}

#[allow(dead_code)]
pub(crate) fn pop_frame(id: usize, buf: &mut [u8]) -> Pop {
    pop_frame_if(0, id, buf)
}

pub(crate) fn pop_frame_if(index: usize, id: usize, buf: &mut [u8]) -> Pop {
    if index >= MAX_ETHERS {
        return Pop::Closed;
    }
    let node = LockNode::new();
    let mut ig = INGRESS.lock(&node);
    pop_locked(&mut ig, index, id, buf)
}

/// The pop under INGRESS (both entry points share it).
fn pop_locked(ig: &mut IngressState, index: usize, id: usize, buf: &mut [u8]) -> Pop {
    if id >= NFILE {
        return Pop::Closed;
    }
    let slot = &mut ig.ifs[index].convs[id];
    if let Some(store) = slot.store.as_mut()
        && let Some(n) = store.pop(buf)
    {
        return Pop::Frame(n);
    }
    if slot.open { Pop::Empty } else { Pop::Closed }
}

/// The data-file read's one critical section: a whole
/// frame popped into `buf`, `Closed`, or `Empty` — the queue is empty
/// AND `pid` stands registered as the conversation's reader, its wake
/// flag cleared first ([`WaitSet::register`]).
#[allow(dead_code)]
pub(crate) fn pop_frame_or_register(id: usize, buf: &mut [u8], pid: u64) -> Pop {
    pop_frame_or_register_if(0, id, buf, pid)
}

/// Indexed form of [`pop_frame_or_register`].
pub(crate) fn pop_frame_or_register_if(
    index: usize,
    id: usize,
    buf: &mut [u8],
    pid: u64,
) -> Pop {
    if index >= MAX_ETHERS {
        return Pop::Closed;
    }
    let node = LockNode::new();
    let mut ig = INGRESS.lock(&node);
    let pop = pop_locked(&mut ig, index, id, buf);
    if matches!(pop, Pop::Empty) {
        ig.rx_waiters.register(pid);
    }
    pop
}

/// The head frame's global ingress stamp on conversation `id` of
/// interface 0 (None when empty).
#[allow(dead_code)]
pub(crate) fn head_seq(id: usize) -> Option<u64> {
    head_seq_if(0, id)
}

/// The head frame's global ingress stamp on conversation `id` of
/// interface `index` (None when empty) — the devip ether adapter's
/// arrival-order merge peeks WITHOUT popping during a stack drive.
pub(crate) fn head_seq_if(index: usize, id: usize) -> Option<u64> {
    if index >= MAX_ETHERS || id >= NFILE {
        return None;
    }
    let node = LockNode::new();
    let ig = INGRESS.lock(&node);
    ig.ifs[index].convs[id].store.as_ref().and_then(|s| s.head_seq())
}

/// Register the calling pid as blocked on a data read, without the
/// check: the host tests' form (the close pin registers a reader while
/// frames stand queued, which [`pop_frame_or_register`] would take).
/// The kernel's read path goes through that one acquisition instead;
/// [`WaitSet::register`] clears the pid's wake flag first.
#[cfg(test)]
pub(crate) fn register_rx_waiter(pid: u64) {
    let node = LockNode::new();
    let mut ig = INGRESS.lock(&node);
    ig.rx_waiters.register(pid);
}

// ---------------------------------------------------------------------------
// The stats/addr content (netif.c:221-248's byte formats — the stats
// file's exact field order, the addr file's bare lowercase hex with NO
// trailing newline).
// ---------------------------------------------------------------------------

/// Decimal ASCII, no padding (the devproc `dec` idiom).
fn dec(mut v: u64) -> Vec<u8> {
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

/// Lowercase hex bytes, no separators (`%2.2ux` × alen).
fn hexaddr(addr: &[u8]) -> Vec<u8> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = Vec::with_capacity(addr.len() * 2);
    for &b in addr {
        out.push(HEX[(b >> 4) as usize]);
        out.push(HEX[(b & 0xf) as usize]);
    }
    out
}

/// The stats file's content for interface 0.
#[allow(dead_code)]
pub(crate) fn stats_content() -> Result<Vec<u8>> {
    stats_content_if(0)
}

/// The stats file's content for interface `index` (netif.c:221-238
/// verbatim field order).  The counters are read live from INGRESS; the
/// interface fields from NETIF (the two locks are taken SEQUENTIALLY,
/// never nested).
pub(crate) fn stats_content_if(index: usize) -> Result<Vec<u8>> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let (mbps, prom, addr, alen) = {
        let node = LockNode::new();
        let ng = NETIF.lock(&node);
        let Some(nif) = ng.slots[index].as_ref() else { return Err(no_if_err(index)) };
        (nif.mbps, nif.prom, nif.addr, nif.alen)
    };
    let link = u32::from(link_up_if(index));
    let (inp, outp, sov) = {
        let ig_node = LockNode::new();
        let ig = INGRESS.lock(&ig_node);
        let st = &ig.ifs[index];
        (st.inpackets, st.outpackets, st.soverflows)
    };
    let mut out = Vec::new();
    let mut line = |key: &[u8], val: Vec<u8>| {
        out.extend_from_slice(key);
        out.extend_from_slice(&val);
        out.push(b'\n');
    };
    line(b"in: ", dec(inp));
    line(b"link: ", dec(u64::from(link)));
    line(b"out: ", dec(outp));
    line(b"crc errs: ", dec(0));
    line(b"overflows: ", dec(0));
    line(b"soft overflows: ", dec(sov));
    line(b"framing errs: ", dec(0));
    line(b"buffer errs: ", dec(0));
    line(b"output errs: ", dec(0));
    line(b"prom: ", dec(u64::from(prom)));
    line(b"mbps: ", dec(u64::from(mbps)));
    out.extend_from_slice(b"addr: ");
    out.extend_from_slice(&hexaddr(&addr[..alen]));
    out.push(b'\n');
    Ok(out)
}

/// The addr file's content for interface 0.
#[allow(dead_code)]
pub(crate) fn addr_content() -> Result<Vec<u8>> {
    addr_content_if(0)
}

/// The addr file's content for interface `index`: the MAC as bare
/// lowercase hex, NO trailing newline (netif.c:239-248 — the digits only).
pub(crate) fn addr_content_if(index: usize) -> Result<Vec<u8>> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    let ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_ref() else { return Err(no_if_err(index)) };
    Ok(hexaddr(&nif.addr[..nif.alen]))
}

/// The type file's value for interface 0.
#[allow(dead_code)]
pub(crate) fn type_of(id: usize) -> Result<i32> {
    type_of_if(0, id)
}

/// The type file's value (the conversation's filter) — the canonical
/// copy under the Netif lock.
pub(crate) fn type_of_if(index: usize, id: usize) -> Result<i32> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    let ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_ref() else { return Err(no_if_err(index)) };
    if id >= NFILE {
        return Err("devether: no such conversation");
    }
    Ok(nif.convs[id].typ)
}

/// The write path's MTU bounds for interface 0.
#[allow(dead_code)]
pub(crate) fn mtu_bounds() -> Result<(u32, u32)> {
    mtu_bounds_if(0)
}

/// The write path's MTU bounds, read from the model (the donor's
/// `ether->minmtu`/`ether->mtu`): (minmtu, mtu) = (60, 1514).
pub(crate) fn mtu_bounds_if(index: usize) -> Result<(u32, u32)> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    let ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_ref() else { return Err(no_if_err(index)) };
    Ok((nif.minmtu, nif.mtu))
}

/// The level-2 directory name for interface 0 ("ether0").
#[allow(dead_code)]
pub(crate) fn ifname() -> Result<&'static [u8]> {
    ifname_if(0)
}

/// The level-2 directory name for interface `index` ("etherN") — the
/// walk and listing read the model's copy, never a device-side literal.
pub(crate) fn ifname_if(index: usize) -> Result<&'static [u8]> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    let ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_ref() else { return Err(no_if_err(index)) };
    Ok(nif.name)
}

/// The interface's media kind.
pub(crate) fn media_of(index: usize) -> Result<Media> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    let ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_ref() else { return Err(no_if_err(index)) };
    Ok(nif.media)
}

/// The media file's exact content.
pub(crate) fn media_content(index: usize) -> Result<Vec<u8>> {
    Ok(media_of(index)?.content().to_vec())
}

/// The directory-listing support for interface 0.
#[allow(dead_code)]
pub(crate) fn conv_allocated() -> [bool; NFILE] {
    conv_allocated_if(0)
}

/// The directory-listing support: which conversation slots are
/// allocated on interface `index` (the donor lists allocated slots
/// regardless of inuse — netifgen's `nif->f[i] != 0`).
pub(crate) fn conv_allocated_if(index: usize) -> [bool; NFILE] {
    let mut out = [false; NFILE];
    if index >= MAX_ETHERS {
        return out;
    }
    let node = LockNode::new();
    let ig = INGRESS.lock(&node);
    for (i, s) in ig.ifs[index].convs.iter().enumerate() {
        out[i] = s.store.is_some();
    }
    out
}

/// The level-3 listing's owner-collapse state for one conversation on
/// interface 0.
#[allow(dead_code)]
pub(crate) fn conv_owned(id: usize) -> bool {
    conv_owned_if(0, id)
}

/// The level-3 listing's owner-collapse state for one conversation
/// (0660 once first-opened, 0666 before — the donor's `*f->owner`
/// check).
pub(crate) fn conv_owned_if(index: usize, id: usize) -> bool {
    if index >= MAX_ETHERS || id >= NFILE {
        return false;
    }
    let node = LockNode::new();
    let ng = NETIF.lock(&node);
    match ng.slots[index].as_ref() {
        Some(nif) => nif.convs[id].owner_set,
        None => false,
    }
}

// ---------------------------------------------------------------------------
// Wi-Fi file contents and state transitions.
// ---------------------------------------------------------------------------

fn signed_dec(v: i32) -> Vec<u8> {
    if v < 0 {
        let mut out = Vec::new();
        out.push(b'-');
        out.extend_from_slice(&dec(u64::from(v.unsigned_abs())));
        out
    } else {
        dec(v as u64)
    }
}

/// The `wifistatus` exact seven-line content for wireless interface `index`.
pub(crate) fn wifi_status_content(index: usize) -> Result<Vec<u8>> {
    if index >= MAX_ETHERS {
        return Err("devether: name not found");
    }
    let node = LockNode::new();
    let ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_ref() else { return Err("devether: name not found") };
    let Some(w) = nif.wifi.as_ref() else { return Err("devether: name not found") };
    let link = link_up_if(index);
    let mut out = Vec::new();
    out.extend_from_slice(b"state=");
    out.extend_from_slice(w.state.as_str().as_bytes());
    out.push(b'\n');
    out.extend_from_slice(b"essid=");
    out.extend_from_slice(&escape_wifi(&w.essid));
    out.push(b'\n');
    out.extend_from_slice(b"bssid=");
    if let Some(b) = w.bssid {
        out.extend_from_slice(&format_bssid(&b));
    }
    out.push(b'\n');
    out.extend_from_slice(b"rssi=");
    out.extend_from_slice(&signed_dec(w.rssi));
    out.push(b'\n');
    out.extend_from_slice(b"channel=");
    out.extend_from_slice(&dec(u64::from(w.channel)));
    out.push(b'\n');
    out.extend_from_slice(b"security=");
    out.extend_from_slice(w.security.as_str().as_bytes());
    out.push(b'\n');
    out.extend_from_slice(b"link=");
    out.extend_from_slice(if link { b"up" } else { b"down" });
    out.push(b'\n');
    Ok(out)
}

/// The `wifiscan` content for wireless interface `index`: one TAB-separated
/// line per AP, deduplicated/sorted, zero bytes when empty.
pub(crate) fn wifi_scan_content(index: usize) -> Result<Vec<u8>> {
    if index >= MAX_ETHERS {
        return Err("devether: name not found");
    }
    let node = LockNode::new();
    let ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_ref() else { return Err("devether: name not found") };
    let Some(w) = nif.wifi.as_ref() else { return Err("devether: name not found") };
    let mut entries = w.scan.clone();
    normalize_scan_entries(&mut entries);
    let assoc_bssid = if w.associated { w.bssid } else { None };
    let mut out = Vec::new();
    for e in &entries {
        out.extend_from_slice(&escape_wifi(&e.essid));
        out.push(b'\t');
        out.extend_from_slice(&format_bssid(&e.bssid));
        out.push(b'\t');
        out.extend_from_slice(&signed_dec(e.rssi));
        out.push(b'\t');
        out.extend_from_slice(&dec(u64::from(e.channel)));
        out.push(b'\t');
        out.extend_from_slice(e.security.as_str().as_bytes());
        out.push(b'\t');
        out.push(if assoc_bssid == Some(e.bssid) { b'1' } else { b'0' });
        out.push(b'\n');
    }
    Ok(out)
}

pub(crate) fn wifi_begin_scan(index: usize) -> Result<()> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_mut() else { return Err("devether: no such interface") };
    let Some(w) = nif.wifi.as_mut() else { return Err("devether: name not found") };
    match w.state {
        WifiLinkState::Scanning => return Err("devether: scan already in progress"),
        WifiLinkState::Associating => return Err("devether: interface busy"),
        _ => {}
    }
    w.state = WifiLinkState::Scanning;
    Ok(())
}

pub(crate) fn wifi_finish_scan(index: usize, result: Result<Vec<WifiScanEntry>>) -> Result<()> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_mut() else { return Err("devether: no such interface") };
    let Some(w) = nif.wifi.as_mut() else { return Err("devether: name not found") };
    let restore =
        if w.associated { WifiLinkState::Connected } else { WifiLinkState::Disconnected };
    match result {
        Ok(mut entries) => {
            normalize_scan_entries(&mut entries);
            w.scan = entries;
            w.state = restore;
            Ok(())
        }
        Err(e) => {
            w.state = restore;
            Err(e)
        }
    }
}

pub(crate) fn wifi_begin_connect(
    index: usize,
    essid: &[u8],
    security: WifiSecurity,
) -> Result<()> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_mut() else { return Err("devether: no such interface") };
    let Some(w) = nif.wifi.as_mut() else { return Err("devether: name not found") };
    match w.state {
        WifiLinkState::Scanning | WifiLinkState::Associating => {
            return Err("devether: interface busy");
        }
        _ => {}
    }
    w.state = WifiLinkState::Associating;
    w.associated = false;
    w.essid.clear();
    w.essid.extend_from_slice(essid);
    w.bssid = None;
    w.rssi = 0;
    w.channel = 0;
    w.security = security;
    Ok(())
}

pub(crate) fn wifi_finish_connect(index: usize, result: Result<WifiLinkInfo>) -> Result<()> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_mut() else { return Err("devether: no such interface") };
    let Some(w) = nif.wifi.as_mut() else { return Err("devether: name not found") };
    match result {
        Ok(info) => {
            w.state = WifiLinkState::Connected;
            w.associated = true;
            w.bssid = if info.bssid == [0u8; 6] { None } else { Some(info.bssid) };
            w.rssi = info.rssi;
            w.channel = info.channel;
            Ok(())
        }
        Err(e) => {
            w.reset_disconnected();
            Err(e)
        }
    }
}

pub(crate) fn wifi_disconnect_state(index: usize) -> Result<()> {
    if index >= MAX_ETHERS {
        return Err("devether: no such interface");
    }
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_mut() else { return Err("devether: no such interface") };
    let Some(w) = nif.wifi.as_mut() else { return Err("devether: name not found") };
    w.reset_disconnected();
    Ok(())
}

/// Clear a published association after unexpected link loss.  Only an
/// actually-associated interface transitions; explicit connect's
/// temporary Associating state and idle/scanning interfaces are no-ops.
pub(crate) fn wifi_link_lost(index: usize) -> bool {
    if index >= MAX_ETHERS {
        return false;
    }
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    let Some(nif) = ng.slots[index].as_mut() else { return false };
    let Some(w) = nif.wifi.as_mut() else { return false };
    if !(w.associated || w.state == WifiLinkState::Connected) {
        return false;
    }
    w.reset_disconnected();
    true
}

/// Host-test probe: the current Wi-Fi link state string for interface `index`.
#[cfg(test)]
pub(crate) fn wifi_state_for_test(index: usize) -> Option<&'static str> {
    if index >= MAX_ETHERS {
        return None;
    }
    let node = LockNode::new();
    let ng = NETIF.lock(&node);
    let nif = ng.slots[index].as_ref()?;
    nif.wifi.as_ref().map(|w| w.state.as_str())
}
