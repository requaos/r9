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
//!   subscriptions. Non-broadcast multicast requires a subscription or
//!   at least one promiscuous conversation before EtherType demux.
//! - Transmitted frames do not feed back into the receive queues.
//!
//! Qid scheme (netif.h:5-28, VERBATIM): the low 5 bits are the tag
//! (Ncloneqid=1, Naddrqid, N2ndqid, N3rdqid, Ndataqid, Nctlqid,
//! Nstatqid, Ntypeqid, Nifstatqid), `NETQID(i,t) = (i<<5)|t` — the same
//! low-5-bits-tag shape devpipe uses.  NOTE the donor's structural
//! aliasing: NETQID(0,t) == t, so conversation 0's `stats`/`ifstats`
//! share qid paths with the ether0-level files of the same tag — the
//! donor resolves this by making Nstatqid/Nifstatqid interface-level
//! WHEREVER they appear (netifread serves `nif->` counters regardless
//! of NETID); we reproduce that exactly.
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

/// NETQID(i,t) = (i<<5)|t.
pub(crate) fn netqid(i: u64, t: u64) -> u64 {
    (i << 5) | t
}

/// NETTYPE(x) = x & 0x1f.
pub(crate) fn nettype(p: u64) -> u64 {
    p & 0x1f
}

/// NETID(x) = x >> 5.
pub(crate) fn netid(p: u64) -> u64 {
    p >> 5
}

/// The conversation-table size (the donor etherif.h's `Ntypes`).
pub(crate) const NFILE: usize = 8;

/// The donor's NUMSIZE (portdat.h:780): a number file's fixed width —
/// the value right-justified in 11 columns plus a trailing space.
pub(crate) const NUMSIZE: usize = 12;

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

/// The interface record (the donor's `Netif`): one per bound NIC —
/// a single `ether0` this era (attach's controller-number parse admits
/// unit 0 only, matching the single virtio-net device qemu presents).
/// The IRQ-side mirrors (addr/bcast) live in INGRESS — the model's
/// copies are read by the file surface only.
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
    /// The stats file's `mbps:` field (a bound virtio-net is 1000 Mbps).
    pub(crate) mbps: u32,
    /// Count of conversations in promiscuous mode (the stats `prom:`
    /// field + the donor's multicast-filter input).
    pub(crate) prom: u32,
    pub(crate) convs: [ConvBook; NFILE],
}

/// The interface state: None until the driver bind publishes (the
/// devcons HOSTOWNER static-publish idiom; attach's Enodev path reads
/// absence here).
pub(crate) static NETIF: Lock<Option<Netif>> = Lock::new("netif", None);

/// The live link state and monotonic generation, IRQ-safe (the config
/// change handler updates these without a lock).
static LINK_UP: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(true);
static LINK_GEN: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Publish the interface record at driver bind (devether::publish_driver
/// is the only caller; boot context, before the first attach).
pub(crate) fn publish(mac: [u8; 6]) {
    LINK_UP.store(true, core::sync::atomic::Ordering::Release);
    let node = LockNode::new();
    let mut guard = NETIF.lock(&node);
    assert!(guard.is_none(), "netif: interface published twice");
    *guard = Some(Netif {
        name: b"ether0",
        alen: 6,
        addr: mac,
        mtu: ETHERMAXTU as u32,
        minmtu: ETHERMINTU as u32,
        mbps: 1000,
        prom: 0,
        convs: [const { ConvBook::new() }; NFILE],
    });
    // The IRQ-side demux reads the addresses from INGRESS (never the
    // NETIF lock) — mirror them now, before any frame can arrive.
    let ig_node = LockNode::new();
    let mut ig = INGRESS.lock(&ig_node);
    ig.addr = mac;
    ig.bcast = [0xff; 6];
}

/// Update the link state; a change bumps the generation.  IRQ-safe: no lock,
/// no allocation (the config-change handler runs in IRQ context).
pub fn on_link_change(up: bool) {
    if LINK_UP.swap(up, core::sync::atomic::Ordering::AcqRel) != up {
        LINK_GEN.fetch_add(1, core::sync::atomic::Ordering::AcqRel);
    }
}

/// The current link state (`true` = up).
pub fn link_up() -> bool {
    LINK_UP.load(core::sync::atomic::Ordering::Acquire)
}

/// The monotonic link generation.
pub fn link_generation() -> u64 {
    LINK_GEN.load(core::sync::atomic::Ordering::Acquire)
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

/// IRQ retirement state and live stats, serialized by INGRESS.
struct IngressState {
    convs: [ConvSlot; NFILE],
    /// Global waiter set: a delivered frame wakes all readers. Each checks
    /// its own queue again. One slot per process avoids allocation in the IRQ.
    rx_waiters: WaitSet,
    /// Pids blocked on a TX-full write (woken by the retire).
    tx_waiters: WaitSet,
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
        convs: [const { ConvSlot::new() }; NFILE],
        rx_waiters: WaitSet::new(),
        tx_waiters: WaitSet::new(),
        inpackets: 0,
        outpackets: 0,
        soverflows: 0,
        misses: 0,
        addr: [0; 6],
        bcast: [0xff; 6],
        prom: 0,
        multi: [[0; 6]; MAX_MULTI],
        multi_len: 0,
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
    if guard.is_some() {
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

/// The clone-open allocation (netif.c's `openfile(nif, -1)`): the first
/// slot with `inuse == 0` (never-allocated or last-closed); a fresh
/// slot's store is allocated here (syscall context — the IRQ path never
/// allocates).  Returns the conversation id; the caller rewrites the
/// chan's qid to NETQID(id, Nctlqid).
///
/// The FrameStore allocation runs OUTSIDE the INGRESS lock even though
/// the slot is chosen under NETIF: INGRESS is ranked NetIrq (90), above
/// the heap's HeapAlloc (80), and "NetIrq never allocates" is the rank
/// table's load-bearing rule — allocating under it trips the debug rank
/// checker (and in IRQ context would be unsafe outright).  NETIF is a
/// plain unranked MCSLock that serializes every conversation-lifecycle
/// call, so the chosen slot and its store's presence cannot change
/// between the check and the install.
pub(crate) fn conv_alloc() -> Result<usize> {
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    let Some(nif) = ng.as_mut() else { return Err("devether: no ether0") };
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
    let store_absent = INGRESS.lock(&ig_node).convs[id].store.is_none();
    let fresh_store = if store_absent { Some(FrameStore::new()) } else { None };
    // The INGRESS mirror is taken UNDER the Netif lock (the documented
    // NETIF → INGRESS order) — the canonical record and the mirror move
    // in one syscall critical section.  No allocation happens here.
    let ig_node = LockNode::new();
    let mut ig = INGRESS.lock(&ig_node);
    if let Some(store) = fresh_store {
        ig.convs[id].store = Some(store);
    }
    nif.convs[id].inuse = 1;
    nif.convs[id].owner_set = true;
    nif.convs[id].typ = 0;
    nif.convs[id].prom = false;
    ig.convs[id].typ = 0;
    ig.convs[id].prom = false;
    ig.convs[id].open = true;
    Ok(id)
}

/// Re-open conversation `id` (netif.c's `openfile(nif, id)` — the
/// qreopen + inuse++ arm).  Errors Enodev-shaped when the slot was never
/// clone-allocated.
pub(crate) fn conv_open(id: usize) -> Result<()> {
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    let Some(nif) = ng.as_mut() else { return Err("devether: no ether0") };
    if id >= NFILE {
        return Err("devether: no such conversation");
    }
    let ig_node = LockNode::new();
    let mut ig = INGRESS.lock(&ig_node);
    if ig.convs[id].store.is_none() {
        return Err("devether: no such conversation");
    }
    nif.convs[id].inuse += 1;
    if !nif.convs[id].owner_set {
        // First-opener-owns (the netown collapse).
        nif.convs[id].owner_set = true;
    }
    ig.convs[id].open = true;
    Ok(())
}

/// dat.rs Chan::dup's bump for an open data/ctl chan (the devpipe
/// ref_open_end rule): every value copy of an OPEN conversation file is
/// a new open reference, or rfork/dup'd fds would double-decrement the
/// conversation at close.
pub(crate) fn conv_ref(qid_path: u64) {
    let id = netid(qid_path) as usize;
    if id >= NFILE {
        return;
    }
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    if let Some(nif) = ng.as_mut() {
        nif.convs[id].inuse += 1;
    }
}

/// The last-close reset (netif.c's netifclose): inuse--; at zero the
/// conversation resets (owner cleared, type 0, prom cleared, the queue
/// drained — the donor's qclose) and any blocked readers wake to EOF.
pub(crate) fn conv_close(id: usize) {
    if id >= NFILE {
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
        let Some(nif) = ng.as_mut() else { return };
        let book = &mut nif.convs[id];
        if book.inuse > 0 {
            book.inuse -= 1;
        }
        if book.inuse == 0 {
            if book.prom {
                book.prom = false;
                nif.prom = nif.prom.saturating_sub(1);
                ig.prom = ig.prom.saturating_sub(1);
            }
            book.owner_set = false;
            book.typ = 0;
            let slot = &mut ig.convs[id];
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

/// `connect N` (netifwrite): set the conversation's ether-type filter.
/// N is range-checked to the ether-type width plus -1 (connect -1 =
/// all); the donor's typeinuse check rejects a positive type already in
/// use on another conversation (Einuse shape).
pub(crate) fn conv_connect(id: usize, typ: i32) -> Result<()> {
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    let Some(nif) = ng.as_mut() else { return Err("devether: no ether0") };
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
    ig.convs[id].typ = typ;
    Ok(())
}

/// `promiscuous` updates software demux and the `prom:` count. There is
/// no hardware control queue to change the NIC filter.
pub(crate) fn conv_promiscuous(id: usize) -> Result<()> {
    let node = LockNode::new();
    let mut ng = NETIF.lock(&node);
    let Some(nif) = ng.as_mut() else { return Err("devether: no ether0") };
    if id >= NFILE {
        return Err("devether: no such conversation");
    }
    if !nif.convs[id].prom {
        nif.convs[id].prom = true;
        nif.prom += 1;
        let ig_node = LockNode::new();
        let mut ig = INGRESS.lock(&ig_node);
        ig.convs[id].prom = true;
        ig.prom += 1;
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

/// Subscribe one multicast MAC (devether's `addmulti`).  Idempotent.
pub(crate) fn add_multicast(mac: [u8; 6]) {
    let node = LockNode::new();
    let mut ig = INGRESS.lock(&node);
    if ig.multi[..ig.multi_len].contains(&mac) {
        return;
    }
    if ig.multi_len < MAX_MULTI {
        let slot = ig.multi_len;
        ig.multi[slot] = mac;
        ig.multi_len = slot + 1;
    }
}

/// Drop one multicast MAC subscription (devether's `remmulti`).
pub(crate) fn remove_multicast(mac: [u8; 6]) {
    let node = LockNode::new();
    let mut ig = INGRESS.lock(&node);
    if let Some(pos) = ig.multi[..ig.multi_len].iter().position(|m| *m == mac) {
        for i in pos..ig.multi_len - 1 {
            ig.multi[i] = ig.multi[i + 1];
        }
        ig.multi_len -= 1;
    }
}

/// Whether a multicast MAC is subscribed (the host pins' assertion).
#[cfg(test)]
pub(crate) fn multicast_has(mac: [u8; 6]) -> bool {
    let node = LockNode::new();
    let ig = INGRESS.lock(&node);
    ig.multi[..ig.multi_len].contains(&mac)
}

/// RX ingress (devether.c's etheriq): count EVERY inbound frame, demux
/// to every conversation whose filter matches (typ == ethertype or -1)
/// and whose delivery gate passes (to-me, admitted multicast including
/// broadcast, or promiscuous). Count full queues and wake blocked readers.
///
/// Called from the virtio-net IRQ handler with the 12-byte header
/// already stripped (the raw 14-byte-header Ethernet frame).
pub fn rx_ingress(frame: &[u8]) {
    let node = LockNode::new();
    let mut ig = INGRESS.lock(&node);
    ig.inpackets += 1;
    if frame.len() < 14 {
        return; // runt — counted as inbound, undeliverable
    }
    let tome = frame[0..6] == ig.addr;
    let multi = frame[0] & 1 != 0;
    let bcast = frame[0..6] == ig.bcast;
    // The donor's multicast gate: a non-broadcast group frame is
    // delivered only when a conversation is promiscuous or the group's
    // MAC is subscribed (`addmulti`).
    if multi && !bcast && ig.prom == 0 {
        let mac: [u8; 6] = frame[0..6].try_into().unwrap();
        if !ig.multi[..ig.multi_len].contains(&mac) {
            return;
        }
    }
    let etype = u16::from_be_bytes([frame[12], frame[13]]) as i32;
    // The arrival stamp: ONE counter per frame, taken before the demux
    // loop — the stamp order is the arrival order across conversations
    // (the devip ether adapter's merge key).
    let seq = ig.next_seq;
    ig.next_seq = ig.next_seq.wrapping_add(1);
    let mut delivered = false;
    let mut drops: u64 = 0;
    for slot in ig.convs.iter_mut() {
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
    ig.soverflows += drops;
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

/// outpackets++ — the write path's per-frame-posted count (the donor's
/// etheroq arm: counted at post time, not at retire).
pub(crate) fn tx_posted() {
    let node = LockNode::new();
    let mut ig = INGRESS.lock(&node);
    ig.outpackets += 1;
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

pub(crate) fn pop_frame(id: usize, buf: &mut [u8]) -> Pop {
    let node = LockNode::new();
    let mut ig = INGRESS.lock(&node);
    pop_locked(&mut ig, id, buf)
}

/// The pop under INGRESS (both entry points share it).
fn pop_locked(ig: &mut IngressState, id: usize, buf: &mut [u8]) -> Pop {
    if id >= NFILE {
        return Pop::Closed;
    }
    let slot = &mut ig.convs[id];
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
///
/// Keep INGRESS across the check and registration so neither ingress nor
/// close on another CPU can drain the waiter set between the two.
pub(crate) fn pop_frame_or_register(id: usize, buf: &mut [u8], pid: u64) -> Pop {
    let node = LockNode::new();
    let mut ig = INGRESS.lock(&node);
    let pop = pop_locked(&mut ig, id, buf);
    if matches!(pop, Pop::Empty) {
        ig.rx_waiters.register(pid);
    }
    pop
}

/// The head frame's global ingress stamp on conversation `id` (None when
/// empty) — the devip ether adapter's arrival-order merge peeks WITHOUT
/// popping during a stack drive.
pub(crate) fn head_seq(id: usize) -> Option<u64> {
    let node = LockNode::new();
    let ig = INGRESS.lock(&node);
    if id >= NFILE {
        return None;
    }
    ig.convs[id].store.as_ref().and_then(|s| s.head_seq())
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

/// The stats file's content (netif.c:221-238 verbatim field order).
/// The counters are read live from INGRESS; the interface fields from
/// NETIF (the two locks are taken SEQUENTIALLY, never nested).
pub(crate) fn stats_content() -> Result<Vec<u8>> {
    let (mbps, prom, addr, alen) = {
        let node = LockNode::new();
        let ng = NETIF.lock(&node);
        let Some(nif) = ng.as_ref() else { return Err("devether: no ether0") };
        (nif.mbps, nif.prom, nif.addr, nif.alen)
    };
    let link = u32::from(link_up());
    let (inp, outp, sov) = {
        let ig_node = LockNode::new();
        let ig = INGRESS.lock(&ig_node);
        (ig.inpackets, ig.outpackets, ig.soverflows)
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

/// The addr file's content: the MAC as bare lowercase hex, NO trailing
/// newline (netif.c:239-248 — the digits only).
pub(crate) fn addr_content() -> Result<Vec<u8>> {
    let node = LockNode::new();
    let ng = NETIF.lock(&node);
    let Some(nif) = ng.as_ref() else { return Err("devether: no ether0") };
    Ok(hexaddr(&nif.addr[..nif.alen]))
}

/// The type file's value (the conversation's filter) — the canonical
/// copy under the Netif lock.
pub(crate) fn type_of(id: usize) -> Result<i32> {
    let node = LockNode::new();
    let ng = NETIF.lock(&node);
    let Some(nif) = ng.as_ref() else { return Err("devether: no ether0") };
    if id >= NFILE {
        return Err("devether: no such conversation");
    }
    Ok(nif.convs[id].typ)
}

/// The write path's MTU bounds, read from the model (the donor's
/// `ether->minmtu`/`ether->mtu`): (minmtu, mtu) = (60, 1514).
pub(crate) fn mtu_bounds() -> Result<(u32, u32)> {
    let node = LockNode::new();
    let ng = NETIF.lock(&node);
    let Some(nif) = ng.as_ref() else { return Err("devether: no ether0") };
    Ok((nif.minmtu, nif.mtu))
}

/// The interface's level-2 directory name ("ether0") — the walk and
/// listing read the model's copy, never a device-side literal.
pub(crate) fn ifname() -> Result<&'static [u8]> {
    let node = LockNode::new();
    let ng = NETIF.lock(&node);
    let Some(nif) = ng.as_ref() else { return Err("devether: no ether0") };
    Ok(nif.name)
}

/// The directory-listing support: which conversation slots are
/// allocated (the donor lists allocated slots regardless of inuse —
/// netifgen's `nif->f[i] != 0`) plus their owner-set flags (the level-3
/// listing's perms).
pub(crate) fn conv_allocated() -> [bool; NFILE] {
    let node = LockNode::new();
    let ig = INGRESS.lock(&node);
    let mut out = [false; NFILE];
    for (i, s) in ig.convs.iter().enumerate() {
        out[i] = s.store.is_some();
    }
    out
}

/// The level-3 listing's owner-collapse state for one conversation
/// (0660 once first-opened, 0666 before — the donor's `*f->owner`
/// check).
pub(crate) fn conv_owned(id: usize) -> bool {
    let node = LockNode::new();
    let ng = NETIF.lock(&node);
    match ng.as_ref() {
        Some(nif) if id < NFILE => nif.convs[id].owner_set,
        _ => false,
    }
}
