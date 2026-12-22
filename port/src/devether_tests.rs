//! readnum_content's three byte-exact pins record the donor's 32-bit
//! truncation — devcons.c:712's `ulong` value parameter against
//! netif.h:40's `int type` field: `connect -1`
//! reads back as ` 4294967295 ` (12 bytes), never a usize underflow,
//! never a sign-extended 64-bit value, never a clamp.  Plan 9
//! long/ulong is 32-bit even on amd64 (amd64/include/u.h); vlong/uvlong
//! are the 64-bit types, hence VLNUMSIZE=22 where NUMSIZE=12 cannot
//! hold a 64-bit value.
//!
//! The conv_close pin records the donor's last-close reset (9k
//! netif.c:446): clear type and owner, drain the queue and wake readers
//! to EOF. Hold the conversation open across `connect`.

//! The block-loop test drives the real `devether::read` and
//! `devether::write` with interrupts injected through `current` and
//! `block`. The stubs, hooks, driver and wake log are
//! one process's: every test that uses them takes `ETHER` and publishes
//! if absent.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::dat::{Chan, ORDWR};
use crate::devether::{self, EtherDriverOps, readnum_content};
use crate::mcslock::LockNode;
use crate::netif::{self, Pop};

#[test]
fn readnum_content_neg1_matches_donor_truncation() {
    // The donor's conversion: Netfile.type (a 32-bit int, netif.h:40)
    // through readnum's 32-bit ulong value parameter (devcons.c:712) —
    // truncating, never sign-extending.  -1 → 4294967295 (10 digits) →
    // one pad space → the trailing space: exactly 12 bytes.
    assert_eq!(readnum_content(-1), b" 4294967295 ".to_vec());
}

#[test]
fn readnum_content_zero_pads_numsize() {
    // 0 → one digit → ten pad spaces → trailing space (NUMSIZE=12).
    assert_eq!(readnum_content(0), b"          0 ".to_vec());
}

#[test]
fn readnum_content_max_ethertype_65535() {
    // The max admitted ether-type neighbor (write_ctl's 0xffff
    // ceiling): five digits → six pad spaces → trailing space.
    assert_eq!(readnum_content(65535), b"      65535 ".to_vec());
}

/// The tests that touch the hooks, the driver or the wake log take this:
/// they are one process's, and libtest runs the rest in parallel.
static ETHER: Mutex<()> = Mutex::new(());

/// The stub EtherHooks: plain fn pointers over test-module statics (host
/// tests run under std — port is cfg_attr(not(test), no_std)).
/// current() answers a fixed NONZERO pid (WaitSet.register silently
/// drops pid==0); wake() records the pid slice into the log and raises
/// the flag the arch `block()` would see.
const STUB_PID: u64 = 42;
const MAC: [u8; 6] = [0x52, 0x54, 0x00, 0x12, 0x34, 0x56];
static WAKE_LOG: Mutex<Vec<u64>> = Mutex::new(Vec::new());

/// `stub_current` runs before the read's combined check and registration,
/// or after the write's first failed post. `stub_block` runs after
/// registration, when the arch would check the pending wake flag.
static INJECT_AT_CURRENT: Mutex<Option<fn()>> = Mutex::new(None);
static INJECT_AT_BLOCK: Mutex<Option<fn()>> = Mutex::new(None);

/// The arch wake flag's model: `stub_wake` raises it and a park consumes
/// it (the host's `prepare_block` hook is a no-op — each scenario clears
/// it).  A park taken with no wake delivered is one the reader would
/// never return from: counted here so a test fails on it instead of
/// hanging.
static WOKE: AtomicBool = AtomicBool::new(false);
static UNWOKEN_PARKS: AtomicUsize = AtomicUsize::new(0);

/// The stub driver's TX ring: full while set (tx_post answers Ok(false)).
static RING_FULL: AtomicBool = AtomicBool::new(false);

fn land(inject: &Mutex<Option<fn()>>) {
    if let Some(f) = *inject.lock().unwrap() {
        f();
    }
}

fn stub_current() -> u64 {
    land(&INJECT_AT_CURRENT);
    STUB_PID
}

fn stub_block() {
    land(&INJECT_AT_BLOCK);
    if !WOKE.swap(false, Ordering::SeqCst) {
        UNWOKEN_PARKS.fetch_add(1, Ordering::SeqCst);
    }
}

fn stub_wake(pids: &[u64]) {
    WAKE_LOG.lock().unwrap().extend_from_slice(pids);
    if !pids.is_empty() {
        WOKE.store(true, Ordering::SeqCst);
    }
    // A scenario's switch: every woken reader blocks again at once, into
    // whatever slot is free (the drain's own cursor is past it) — the
    // shape of a woken proc re-registering behind a chunked drain.
    if REREGISTER_ON_WAKE.load(Ordering::SeqCst) {
        for pid in pids {
            netif::register_rx_waiter(*pid);
        }
    }
}

/// Whether `stub_wake` re-registers every pid it wakes (see there).
static REREGISTER_ON_WAKE: AtomicBool = AtomicBool::new(false);

/// A chunked drain of a set with `total` waiters: every pid once, in
/// slot order, in at most `MAX_WAITERS / WAKE_BATCH` chunk reads (a read
/// fills its chunk or runs to the end of the set, whichever comes first).
fn drain_in_chunks(ws: &mut crate::netif::WaitSet, total: u64) -> (Vec<u64>, usize) {
    let mut seen = Vec::new();
    let mut cursor = 0;
    let mut out = [0u64; crate::WAKE_BATCH];
    let mut reads = 0;
    while cursor < crate::MAX_WAITERS {
        let n = ws.take_from(&mut cursor, &mut out);
        seen.extend_from_slice(&out[..n]);
        reads += 1;
    }
    assert_eq!(seen, (1..=total).collect::<Vec<u64>>(), "every waiter once, in slot order");
    assert!(
        reads <= crate::MAX_WAITERS / crate::WAKE_BATCH,
        "one pass: {reads} chunk reads at most"
    );
    (seen, reads)
}

fn stub_tx_post(_frame: &[u8]) -> crate::Result<bool> {
    Ok(!RING_FULL.load(Ordering::SeqCst))
}

fn stub_ifstats() -> [(u16, u16, u16, u32, u32); 2] {
    [(0, 0, 0, 0, 0); 2]
}

#[test]
fn conv_close_last_close_reset_is_donor_intentional() {
    let _ether = ETHER.lock().unwrap_or_else(|e| e.into_inner());
    WAKE_LOG.lock().unwrap().clear();
    // Use a unicast destination to exercise demux without a multicast
    // subscription or promiscuous mode.
    netif::publish_if_absent([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);

    // `conv_alloc` opens the conversation. A second open would keep the
    // reference count above zero and prevent the last-close reset.
    let id = netif::conv_alloc().expect("conv_alloc");
    assert_eq!(id, 0);
    netif::conv_connect(id, 2054).expect("conv_connect");

    // One ethertype-2054 frame: dest = the published MAC, bytes 12-13 =
    // 0x08,0x06 (2054 big-endian) — delivered to conv 0 because
    // slot.open && slot.typ == 2054 && tome.
    let mut frame = [0u8; 14];
    frame[..6].copy_from_slice(&[0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
    frame[6..12].copy_from_slice(&[0x52, 0x54, 0x00, 0x00, 0x00, 0x01]);
    frame[12] = 0x08;
    frame[13] = 0x06;

    let mut buf = [0u8; 1514];
    netif::rx_ingress(&frame);
    // Delivery PROVEN — without this probe the post-close drain
    // assertion is vacuous: a frame that never landed drains trivially.
    assert!(matches!(netif::pop_frame(id, &mut buf), Pop::Frame(_)));

    netif::rx_ingress(&frame); // the queue now holds one frame at close time

    // Register after ingress so only close can consume the EOF waiter.
    netif::set_hooks_if_absent(netif::EtherHooks {
        current: stub_current,
        block: stub_block,
        wake: stub_wake,
    });
    netif::register_rx_waiter(stub_current());

    // Last close: inuse 1→0.
    netif::conv_close(id);

    // (i) The canonical record reset, read through the NETIF pub(crate)
    // chain (NETIF → convs → fields) under the LockNode idiom
    // conv_close itself uses.
    {
        let node = LockNode::new();
        let ng = netif::NETIF.lock(&node);
        let nif = ng.slots[0].as_ref().expect("published");
        assert_eq!(nif.convs[id].typ, 0);
        assert!(!nif.convs[id].owner_set);
        assert_eq!(nif.convs[id].inuse, 0);
    }

    // (ii) The EOF wake: the close drained the rx waiter set and woke
    // the registered reader through the stub hook.
    assert_eq!(WAKE_LOG.lock().unwrap().as_slice(), &[STUB_PID]);

    // (iii) `pop_frame` checks the queue before the open flag, so Closed
    // proves both that the queue drained and that the slot closed.
    assert!(matches!(netif::pop_frame(id, &mut buf), Pop::Closed));
}

// ---------------------------------------------------------------------------
// The WaitSet must hold EVERY possible
// waiter — one per proc, the live proc table's size (MAX_PROCS, 512 or
// 2,048 under the churn profile, which `MAX_WAITERS` mirrors and the
// arches assert) — and the full arm
// must be LOUD (counted + reported, never a silent drop, never a
// panic).  Pure-struct pins: each constructs the set directly and never
// touches the published device (Pitfall 8 — the publish-once discipline
// above stays the single publish's only consumer).
// ---------------------------------------------------------------------------

/// The table-sized capacity: every slot's worth of distinct nonzero pids
/// register and are ALL returned by take — none silently dropped (512 by
/// default, 2,048 under the churn profile: the set follows
/// `MAX_WAITERS`, which the arches assert against their `MAX_PROCS`).
#[test]
fn netif_waitset_retains_the_whole_proc_table_and_take_returns_all() {
    let mut ws = crate::netif::WaitSet::new();
    let cap = crate::MAX_WAITERS as u64;
    for pid in 1..=cap {
        ws.register(pid);
    }
    let mut out = [0u64; crate::MAX_WAITERS];
    let n = ws.take(&mut out);
    assert_eq!(
        n as u64, cap,
        "every slot's worth of distinct live pids register (the set is sized to the table)"
    );
    let mut seen: Vec<u64> = out[..n].to_vec();
    seen.sort_unstable();
    assert_eq!(seen, (1..=cap).collect::<Vec<u64>>(), "no pid silently dropped");
}

/// The first registration beyond capacity hits the full arm: the
/// table-sized prefix survives, the beyond-capacity registration is
/// dropped — LOUDLY (counted + reported), never a panic, never silence.
#[test]
fn netif_waitset_beyond_capacity_registration_is_loudly_dropped() {
    let mut ws = crate::netif::WaitSet::new();
    let cap = crate::MAX_WAITERS as u64;
    for pid in 1..=cap + 1 {
        ws.register(pid);
    }
    let mut out = [0u64; crate::MAX_WAITERS];
    let n = ws.take(&mut out);
    assert_eq!(
        n as u64, cap,
        "the table-sized prefix survives; only the beyond-capacity registration drops"
    );
    // The loud arm's observable: the beyond-capacity drop is counted
    // (and reported on the console in-kernel) — never silent.
    assert_eq!(
        ws.dropped(),
        1,
        "the beyond-capacity registration's drop is counted and reported, not silent"
    );
}

/// More waiters than one `WAKE_BATCH` chunk drain whole and in order: the
/// set is sized to the proc table (2,048 under the churn profile) and
/// never sits on the stack — the drain reads it in chunks, one slot at
/// a time, however many waiters it holds.
#[test]
fn netif_waitset_drains_whole_in_chunks() {
    let mut ws = crate::netif::WaitSet::new();
    let total = (3 * crate::WAKE_BATCH + 5) as u64;
    for pid in 1..=total {
        ws.register(pid);
    }
    let (_, reads) = drain_in_chunks(&mut ws, total);
    // 197 waiters: three full chunks, then a fourth that runs past them
    // to the end of the set.
    assert_eq!(reads, 4, "a read fills its chunk or reaches the end of the set");
    let mut cursor = 0;
    let mut out = [0u64; crate::WAKE_BATCH];
    assert_eq!(ws.take_from(&mut cursor, &mut out), 0, "drained");
}

/// One pass is bounded: a woken proc that re-registers into a slot the
/// cursor has passed is not woken again by the same drain — the next one
/// wakes it.  (Before the cursor, a drain that looped while the set was
/// non-empty could chase re-registrations for good.)
#[test]
fn netif_waitset_one_pass_is_bounded_under_re_registration() {
    let mut ws = crate::netif::WaitSet::new();
    for pid in 1..=20u64 {
        ws.register(pid);
    }
    let mut cursor = 0;
    let mut out = [0u64; crate::WAKE_BATCH];
    // The first chunk wakes pids 1..=20 — and they all block again at
    // once, into the slots just freed.
    assert_eq!(ws.take_from(&mut cursor, &mut out), 20);
    for pid in 1..=20u64 {
        ws.register(pid);
    }
    // The rest of the pass finds nothing and ends.
    let mut rest = 0;
    while cursor < crate::MAX_WAITERS {
        rest += ws.take_from(&mut cursor, &mut out);
    }
    assert_eq!(rest, 0, "the re-registrations sit behind the cursor");
    // The next pass wakes them.
    let mut cursor = 0;
    assert_eq!(ws.take_from(&mut cursor, &mut out), 20);
}

/// The register contract below capacity is unchanged: duplicates stay
/// idempotent (one slot, never two), pid 0 stays ignored (the empty-slot
/// marker), and take drains.
#[test]
fn netif_waitset_duplicate_and_zero_registrations_stay_idempotent() {
    let mut ws = crate::netif::WaitSet::new();
    ws.register(7);
    ws.register(7); // duplicate — one slot, never two
    ws.register(0); // pid 0 marks an empty slot: ignored by contract
    let mut out = [0u64; crate::MAX_WAITERS];
    let n = ws.take(&mut out);
    assert_eq!(n, 1, "duplicate and zero registrations add nothing");
    assert_eq!(out[0], 7);
    let n2 = ws.take(&mut out);
    assert_eq!(n2, 0, "take drains the set");
    assert_eq!(ws.dropped(), 0, "below capacity nothing is ever dropped");
}

// ---------------------------------------------------------------------------
// No lost wake between checking readiness and parking on another CPU.
// ---------------------------------------------------------------------------

/// One frame for the test's conversation: dest = the published MAC,
/// bytes 12-13 = 0x08,0x06 (ether-type 2054 big-endian).
fn arp_frame() -> Vec<u8> {
    let mut frame = vec![0u8; 60];
    frame[..6].copy_from_slice(&MAC);
    frame[6..12].copy_from_slice(&[0x52, 0x54, 0x00, 0x00, 0x00, 0x01]);
    frame[12] = 0x08;
    frame[13] = 0x06;
    frame
}

/// The sibling CPU's RX interrupt: one frame arrives for the
/// conversation, and the ingress drains the reader set — whoever is in
/// it is woken; an empty set wakes nobody.
fn ingress_arp() {
    netif::rx_ingress(&arp_frame());
}

/// The sibling CPU's TX interrupt: the ring has room again, and the
/// retire drains the writer set the same way.
fn retire_the_ring() {
    RING_FULL.store(false, Ordering::SeqCst);
    netif::tx_retired();
}

/// A data-file chan on a fresh conversation bound to ether-type 2054,
/// opened twice (so one close leaves it open for the scenarios that
/// follow, and the last close resets it — the slot is free for whichever
/// test allocates next).
fn data_chan() -> Chan {
    let root = devether::attach(b"").expect("attach");
    let dir = devether::walk(&root, b"ether0").expect("the interface dir");
    let clone = devether::walk(&dir, b"clone").expect("clone");
    let ctl = devether::open(&clone, ORDWR).expect("the clone open allocates");
    let id = netif::netid(ctl.qid.path);
    netif::conv_connect(id as usize, 2054).expect("connect 2054");
    let conv = devether::walk(&dir, id.to_string().as_bytes()).expect("the conversation dir");
    let data = devether::walk(&conv, b"data").expect("data");
    let first = devether::open(&data, ORDWR).expect("the data open");
    let data = devether::open(&data, ORDWR).expect("the data open, again");
    devether::close(&ctl);
    devether::close(&first);
    data
}

fn reset() {
    WAKE_LOG.lock().unwrap().clear();
    WOKE.store(false, Ordering::SeqCst);
    UNWOKEN_PARKS.store(0, Ordering::SeqCst);
    RING_FULL.store(false, Ordering::SeqCst);
}

fn disarm() {
    *INJECT_AT_CURRENT.lock().unwrap() = None;
    *INJECT_AT_BLOCK.lock().unwrap() = None;
}

fn parks() -> usize {
    UNWOKEN_PARKS.load(Ordering::SeqCst)
}

fn woke() -> Vec<u64> {
    WAKE_LOG.lock().unwrap().clone()
}

/// A sibling CPU can queue a frame or free a ring slot before registration.
/// The read checks and registers under one lock. The write re-tests the
/// ring after registration before it can park.
#[test]
fn the_block_loops_lose_no_wakeup_between_the_check_and_the_registration() {
    let _ether = ETHER.lock().unwrap_or_else(|e| e.into_inner());
    netif::set_hooks_if_absent(netif::EtherHooks {
        current: stub_current,
        block: stub_block,
        wake: stub_wake,
    });
    devether::publish_driver_if_absent(EtherDriverOps {
        mac: MAC,
        tx_post: stub_tx_post,
        ifstats: stub_ifstats,
    });
    let frame = arp_frame();
    let mut buf = [0u8; 1514];
    let mut data = data_chan();

    // Inject before the atomic read check: the queued frame needs no wake.
    reset();
    *INJECT_AT_CURRENT.lock().unwrap() = Some(ingress_arp);
    let n = devether::read(&mut data, &mut buf, 0).expect("the read returns");
    disarm();
    assert_eq!(n as usize, frame.len(), "(1) the read returns the frame that arrived in the gap");
    assert_eq!(parks(), 0, "(1) the reader parked with the frame queued: the ingress woke nobody");
    assert_eq!(
        woke(),
        Vec::<u64>::new(),
        "(1) nothing to wake: the frame was taken, not waited for"
    );

    // (2) The read, the interrupt after the registration: the frame
    // arrives while the reader is registered, and wakes it.
    reset();
    *INJECT_AT_BLOCK.lock().unwrap() = Some(ingress_arp);
    let n = devether::read(&mut data, &mut buf, 0).expect("the read returns");
    disarm();
    assert_eq!(n as usize, frame.len(), "(2) the woken reader takes the frame");
    assert_eq!(parks(), 0, "(2) the park was woken");
    assert_eq!(
        woke(),
        vec![STUB_PID],
        "(2) the ingress found the registration and woke the reader"
    );

    // (3) The write, the interrupt in the gap: the ring frees up after
    // the full observation and before the registration.
    reset();
    RING_FULL.store(true, Ordering::SeqCst);
    *INJECT_AT_CURRENT.lock().unwrap() = Some(retire_the_ring);
    let n = devether::write(&mut data, &frame, 0).expect("the write returns");
    disarm();
    assert_eq!(n as usize, frame.len(), "(3) the write posts the frame once the ring has room");
    assert_eq!(parks(), 0, "(3) the writer parked with the ring free: the retire woke nobody");
    assert_eq!(
        woke(),
        Vec::<u64>::new(),
        "(3) nothing to wake: the frame was posted, not waited for"
    );

    // (4) The write, the interrupt after the registration: the ring
    // frees up while the writer is registered, and wakes it.
    reset();
    RING_FULL.store(true, Ordering::SeqCst);
    *INJECT_AT_BLOCK.lock().unwrap() = Some(retire_the_ring);
    let n = devether::write(&mut data, &frame, 0).expect("the write returns");
    disarm();
    assert_eq!(n as usize, frame.len(), "(4) the woken writer posts the frame");
    assert_eq!(parks(), 0, "(4) the park was woken");
    assert_eq!(woke(), vec![STUB_PID], "(4) the retire found the registration and woke the writer");

    devether::close(&data);
    reset();
}

/// Through the real ingress: every registered reader is woken however
/// many chunks they take, each chunk woken outside INGRESS — and when a
/// woken reader re-registers at once, one ingress is still one bounded
/// pass (the re-registrations wait for the next frame).
#[test]
fn an_ingress_wakes_every_registered_reader_however_many_chunks() {
    let _ether = ETHER.lock().unwrap_or_else(|e| e.into_inner());
    netif::set_hooks_if_absent(netif::EtherHooks {
        current: stub_current,
        block: stub_block,
        wake: stub_wake,
    });
    devether::publish_driver_if_absent(EtherDriverOps {
        mac: MAC,
        tx_post: stub_tx_post,
        ifstats: stub_ifstats,
    });
    let frame = arp_frame();
    let data = data_chan();
    let total = (3 * crate::WAKE_BATCH + 5) as u64;

    reset();
    for pid in 1..=total {
        netif::register_rx_waiter(pid);
    }
    netif::rx_ingress(&frame);
    assert_eq!(woke(), (1..=total).collect::<Vec<u64>>(), "every reader, once, in slot order");

    // With re-registration on wake: the drain still ends, and wakes
    // each reader exactly once.
    reset();
    REREGISTER_ON_WAKE.store(true, Ordering::SeqCst);
    for pid in 1..=total {
        netif::register_rx_waiter(pid);
    }
    netif::rx_ingress(&frame);
    REREGISTER_ON_WAKE.store(false, Ordering::SeqCst);
    assert_eq!(
        woke(),
        (1..=total).collect::<Vec<u64>>(),
        "a reader woken and re-registered behind the cursor is not woken twice by one ingress"
    );

    // They all stand registered: the next frame wakes them again.
    reset();
    netif::rx_ingress(&frame);
    assert_eq!(woke().len(), total as usize, "the re-registered readers wait for the next frame");

    devether::close(&data);
    reset();
}

#[test]
fn multicast_group_mac_subscription_controls_delivery() {
    let _ether = ETHER.lock().unwrap_or_else(|e| e.into_inner());
    netif::publish_if_absent([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);
    let id = netif::conv_alloc().expect("conv_alloc");
    netif::conv_connect(id, 0x0800).expect("connect ipv4");

    let mut v4 = [0u8; 16];
    v4[10] = 0xff;
    v4[11] = 0xff;
    v4[12] = 239;
    v4[13] = 9;
    v4[14] = 9;
    v4[15] = 9;
    let mac = netif::multicast_mac(&v4).expect("v4 group mac");
    assert_eq!(mac, [0x01, 0x00, 0x5e, 0x09, 0x09, 0x09]);

    let mut frame = [0u8; 60];
    frame[..6].copy_from_slice(&mac);
    frame[6..12].copy_from_slice(&[0x52, 0x54, 0x00, 0x00, 0x00, 0x01]);
    frame[12] = 0x08;
    frame[13] = 0x00;
    let mut buf = [0u8; 1514];

    netif::rx_ingress(&frame);
    assert!(matches!(netif::pop_frame(id, &mut buf), Pop::Empty), "an unsubscribed group is dropped");
    netif::add_multicast(mac);
    assert!(netif::multicast_has(mac));
    netif::rx_ingress(&frame);
    assert!(matches!(netif::pop_frame(id, &mut buf), Pop::Frame(n) if n == 60));
    netif::remove_multicast(mac);
    assert!(!netif::multicast_has(mac));
    netif::conv_close(id);
}

#[test]
fn link_state_updates_the_generation_and_ifstats() {
    let _ether = ETHER.lock().unwrap_or_else(|e| e.into_inner());
    let before = netif::link_generation();
    devether::on_link_change(false);
    assert!(!netif::link_up(), "the link drops");
    assert_eq!(netif::link_generation(), before + 1, "a transition bumps linkgen");
    devether::on_link_change(false);
    assert_eq!(netif::link_generation(), before + 1, "a repeat does not");
    devether::on_link_change(true);
    assert!(netif::link_up());
    assert_eq!(netif::link_generation(), before + 2);
}

static INFLIGHT_FDS: Mutex<Option<crate::fdgrp::FdGroup>> = Mutex::new(None);
static INFLIGHT_ID: AtomicUsize = AtomicUsize::new(0);
static INFLIGHT_ARMED: AtomicBool = AtomicBool::new(false);
static INFLIGHT_SEEN: Mutex<Option<(usize, usize)>> = Mutex::new(None);

fn ether_inuse(id: usize) -> usize {
    let node = LockNode::new();
    netif::NETIF.lock(&node).slots[0].as_ref().expect("published").convs[id].inuse
}

/// The sibling thread, inside the reader's park: close every fd
/// (closefgrp), clone a new conversation for IPv4, and deliver one ARP
/// and one IPv4 frame.
fn sibling_closes_and_reclones() {
    if !INFLIGHT_ARMED.swap(false, Ordering::SeqCst) {
        return;
    }
    let chans = INFLIGHT_FDS.lock().unwrap().as_mut().expect("the table").drain_all();
    for c in chans {
        crate::namec::close_chan(&c);
    }
    let inuse = ether_inuse(INFLIGHT_ID.load(Ordering::SeqCst));
    let nid = netif::conv_alloc().expect("the second clone");
    netif::conv_connect(nid, 2048).expect("the second connect");
    *INFLIGHT_SEEN.lock().unwrap() = Some((inuse, nid));
    let mut ip = arp_frame();
    ip[13] = 0x00;
    netif::rx_ingress(&ip);
    ingress_arp();
}

/// A sibling's close of every fd under a blocked data read leaves the
/// conversation to the reader (Harvey: fdtochan's incref, netifclose at
/// the last cclose).  A new clone gets another slot, and the reader takes
/// its own conversation's frame, never the new owner's.
#[test]
fn a_close_under_an_inflight_read_keeps_the_conversation() {
    let _ether = ETHER.lock().unwrap_or_else(|e| e.into_inner());
    netif::set_hooks_if_absent(netif::EtherHooks {
        current: stub_current,
        block: stub_block,
        wake: stub_wake,
    });
    devether::publish_driver_if_absent(EtherDriverOps {
        mac: MAC,
        tx_post: stub_tx_post,
        ifstats: stub_ifstats,
    });
    reset();
    let root = devether::attach(b"").expect("attach");
    let dir = devether::walk(&root, b"ether0").expect("the interface dir");
    let clone = devether::walk(&dir, b"clone").expect("clone");
    let mut ctl = devether::open(&clone, ORDWR).expect("the clone open allocates");
    ctl.mark_open();
    let id = netif::netid(ctl.qid.path) as usize;
    netif::conv_connect(id, 2054).expect("connect 2054");
    let conv = devether::walk(&dir, id.to_string().as_bytes()).expect("the conversation dir");
    let data = devether::walk(&conv, b"data").expect("data");
    let mut data = devether::open(&data, ORDWR).expect("the data open");
    data.mark_open();
    let mut g = crate::fdgrp::FdGroup::new();
    g.alloc_lowest(ctl).expect("the ctl fd");
    let data_fd = g.alloc_lowest(data).expect("the data fd");
    assert_eq!(ether_inuse(id), 2, "the ctl and data opens");
    let mut op = g.op_ref(data_fd).expect("the op ref");
    *INFLIGHT_FDS.lock().unwrap() = Some(g);
    INFLIGHT_ID.store(id, Ordering::SeqCst);
    INFLIGHT_ARMED.store(true, Ordering::SeqCst);
    *INJECT_AT_BLOCK.lock().unwrap() = Some(sibling_closes_and_reclones);

    let mut buf = [0u8; 1514];
    let r = devether::read(&mut op, &mut buf, 0);
    disarm();
    let (inuse, nid) = INFLIGHT_SEEN.lock().unwrap().take().expect("the sibling ran");
    let mut fresh = [0u8; 1514];
    let new_owner = netif::pop_frame(nid, &mut fresh);
    if nid != id {
        netif::conv_close(nid);
    }
    assert_ne!(nid, id, "a clone never gets the slot an in-flight reader holds");
    assert_eq!(inuse, 1, "the reader's op holds the last reference");
    assert_eq!(r, Ok(60), "the reader returns a frame");
    assert_eq!(buf[12..14], [0x08, 0x06], "the reader takes its own conversation's frame");
    assert!(matches!(new_owner, Pop::Frame(60)), "the new owner keeps its frame");
    assert_eq!(fresh[12..14], [0x08, 0x00], "the new owner's frame is its own type");

    let mut g = INFLIGHT_FDS.lock().unwrap().take().expect("the table");
    g.op_done(data_fd, op);
    assert_eq!(ether_inuse(id), 0, "the reader's release is the last close");
    assert!(matches!(netif::pop_frame(id, &mut buf), Pop::Closed), "netifclose ran at the last close");
    reset();
}

// ---------------------------------------------------------------------------
// Multi-NIC `#l` and the Wi-Fi seam (Contract A).  All tests that touch the
// shared fixture take `ETHER`; ether1 is a fake wireless interface published
// once per process.
// ---------------------------------------------------------------------------

use crate::dat::{OREAD, OWRITE};
use crate::devether::{WifiDriverOps, WifiLinkInfo, WifiScanEntry, WifiSecurity};

const WIFI_MAC: [u8; 6] = [0x02, 0x00, 0x00, 0x00, 0x00, 0x11];

type WifiConnectCapture = (Vec<u8>, WifiSecurity, Option<Vec<u8>>);

static WIFI_SCAN_RESULT: Mutex<Option<crate::Result<Vec<WifiScanEntry>>>> = Mutex::new(None);
static WIFI_CONNECT_RESULT: Mutex<Option<crate::Result<WifiLinkInfo>>> = Mutex::new(None);
static WIFI_DISCONNECT_RESULT: Mutex<Option<crate::Result<()>>> = Mutex::new(None);
static WIFI_CONNECT_CAPTURE: Mutex<Option<WifiConnectCapture>> = Mutex::new(None);
static WIFI_SCAN_OBSERVED_STATE: Mutex<Option<&'static str>> = Mutex::new(None);
static WIFI_CONNECT_OBSERVED_STATE: Mutex<Option<&'static str>> = Mutex::new(None);
static WIFI_DISCONNECT_CALLS: AtomicUsize = AtomicUsize::new(0);

fn fake_wifi_scan() -> crate::Result<Vec<WifiScanEntry>> {
    *WIFI_SCAN_OBSERVED_STATE.lock().unwrap() = netif::wifi_state_for_test(1);
    let guard = WIFI_SCAN_RESULT.lock().unwrap();
    match guard.as_ref() {
        Some(Ok(entries)) => Ok(entries.clone()),
        Some(Err(e)) => Err(*e),
        None => Ok(Vec::new()),
    }
}

fn fake_wifi_connect(
    essid: &[u8],
    security: WifiSecurity,
    psk: Option<&[u8]>,
) -> crate::Result<WifiLinkInfo> {
    *WIFI_CONNECT_OBSERVED_STATE.lock().unwrap() = netif_wifi_state();
    *WIFI_CONNECT_CAPTURE.lock().unwrap() =
        Some((essid.to_vec(), security, psk.map(|p| p.to_vec())));
    let guard = WIFI_CONNECT_RESULT.lock().unwrap();
    match guard.as_ref() {
        Some(Ok(info)) => Ok(*info),
        Some(Err(e)) => Err(*e),
        None => Ok(WifiLinkInfo {
            bssid: [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff],
            rssi: -42,
            channel: 6,
        }),
    }
}

fn netif_wifi_state() -> Option<&'static str> {
    netif::wifi_state_for_test(1)
}

fn fake_wifi_disconnect() -> crate::Result<()> {
    WIFI_DISCONNECT_CALLS.fetch_add(1, Ordering::SeqCst);
    let guard = WIFI_DISCONNECT_RESULT.lock().unwrap();
    match guard.as_ref() {
        Some(Ok(())) => Ok(()),
        Some(Err(e)) => Err(*e),
        None => Ok(()),
    }
}

fn fake_wifi_ops() -> WifiDriverOps {
    WifiDriverOps {
        mac: WIFI_MAC,
        tx_post: stub_tx_post,
        ifstats: stub_ifstats,
        scan: fake_wifi_scan,
        connect: fake_wifi_connect,
        disconnect: fake_wifi_disconnect,
    }
}

fn ensure_multi_fixtures() {
    netif::publish_if_absent(MAC);
    devether::publish_driver_if_absent(EtherDriverOps {
        mac: MAC,
        tx_post: stub_tx_post,
        ifstats: stub_ifstats,
    });
    devether::publish_wireless_if_absent(1, fake_wifi_ops());
}

fn reset_wifi_fixtures() {
    *WIFI_SCAN_RESULT.lock().unwrap() = None;
    *WIFI_CONNECT_RESULT.lock().unwrap() = None;
    *WIFI_DISCONNECT_RESULT.lock().unwrap() = None;
    *WIFI_CONNECT_CAPTURE.lock().unwrap() = None;
    *WIFI_SCAN_OBSERVED_STATE.lock().unwrap() = None;
    *WIFI_CONNECT_OBSERVED_STATE.lock().unwrap() = None;
    WIFI_DISCONNECT_CALLS.store(0, Ordering::SeqCst);
}

fn parse_dirents(listing: &[u8]) -> Vec<(String, u64, u32)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 2 <= listing.len() {
        let size = u16::from_le_bytes([listing[pos], listing[pos + 1]]) as usize;
        let total = size + 2;
        assert!(pos + total <= listing.len(), "truncated stat record");
        let rec = &listing[pos..pos + total];
        let qid_path = u64::from_le_bytes(rec[13..21].try_into().unwrap());
        let mode = u32::from_le_bytes(rec[21..25].try_into().unwrap());
        let name_len = u16::from_le_bytes([rec[41], rec[42]]) as usize;
        let name = String::from_utf8(rec[43..43 + name_len].to_vec()).unwrap();
        out.push((name, qid_path, mode));
        pos += total;
    }
    out
}


fn read_chan(mut c: Chan, buf: &mut [u8]) -> usize {
    devether::read(&mut c, buf, 0).expect("read") as usize
}

fn expect_err<T>(r: crate::Result<T>) -> &'static str {
    match r {
        Ok(_) => panic!("expected error"),
        Err(e) => e,
    }
}

fn read_named(root: &Chan, iface: &[u8], name: &[u8]) -> crate::Result<Vec<u8>> {
    let dir = devether::walk(root, iface)?;
    let file = devether::walk(&dir, name)?;
    let mut c = devether::open(&file, OREAD)?;
    let mut buf = vec![0u8; 4096];
    let n = devether::read(&mut c, &mut buf, 0)? as usize;
    buf.truncate(n);
    Ok(buf)
}

fn write_named(root: &Chan, iface: &[u8], name: &[u8], data: &[u8]) -> crate::Result<u64> {
    let dir = devether::walk(root, iface)?;
    let file = devether::walk(&dir, name)?;
    let mut c = devether::open(&file, OWRITE)?;
    devether::write(&mut c, data, 0)
}

fn list_dir(root: &Chan) -> Vec<(String, u64, u32)> {
    let c = devether::open(root, OREAD).expect("open dir");
    let mut buf = vec![0u8; 8192];
    let n = read_chan(c, &mut buf);
    buf.truncate(n);
    let mut out = Vec::new();
    for (name, path, mode) in parse_dirents(&buf) {
        out.push((name, path, mode));
    }
    out
}

fn list_subdir(root: &Chan, name: &[u8]) -> Vec<(String, u64, u32)> {
    let dir = devether::walk(root, name).expect("walk subdir");
    list_dir(&dir)
}

#[test]
fn wifi_escape_roundtrip_and_canonical_rejections() {
    assert_eq!(netif::escape_wifi(b"plain"), b"plain".to_vec());
    assert_eq!(netif::escape_wifi(b"a b%c\x1f\x7f"), b"a%20b%25c%1F%7F".to_vec());
    assert_eq!(netif::escape_wifi("Caf\u{e9}".as_bytes()), "Caf\u{e9}".as_bytes().to_vec());
    let enc = netif::escape_wifi(b"a b%c\x1f\x7f");
    assert_eq!(netif::unescape_wifi(&enc).unwrap(), b"a b%c\x1f\x7f".to_vec());
    assert!(netif::unescape_wifi(b"a%20b").is_ok());
    assert!(netif::unescape_wifi(b"raw space").is_err(), "raw space rejected");
    assert!(netif::unescape_wifi(b"bad%2f").is_err(), "lowercase escape rejected");
    assert!(netif::unescape_wifi(b"%41").is_err(), "non-canonical escape rejected");
    assert!(netif::unescape_wifi(b"%").is_err());
    assert!(netif::unescape_wifi(b"%2").is_err());
    assert!(netif::unescape_wifi(b"%FF").is_err(), "non-utf8 rejected");
}

#[test]
fn multi_nic_root_listing_attach_and_media() {
    let _ether = ETHER.lock().unwrap_or_else(|e| e.into_inner());
    ensure_multi_fixtures();
    let root = devether::attach(b"").expect("attach empty");
    assert!(devether::attach(b"0").is_ok());
    assert!(devether::attach(b"1").is_ok());
    assert_eq!(expect_err(devether::attach(b"2")), "devether: no such interface");
    assert_eq!(expect_err(devether::attach(b"9")), "devether: no such interface");
    assert_eq!(expect_err(devether::attach(b"x")), "devether: bad attach spec");

    let names: Vec<String> = list_dir(&root).into_iter().map(|(n, _, _)| n).collect();
    assert_eq!(names, vec!["ether0".to_string(), "ether1".to_string()]);

    let e0 = list_subdir(&root, b"ether0");
    let e0_names: Vec<&str> = e0.iter().map(|(n, _, _)| n.as_str()).collect();
    for expected in ["clone", "addr", "stats", "ifstats", "media"] {
        assert!(e0_names.contains(&expected), "ether0 lists {expected}");
    }
    for absent in ["wifistatus", "wifiscan", "wifictl"] {
        assert!(!e0_names.contains(&absent), "wired ether0 must not list {absent}");
    }
    assert!(e0.iter().any(|(n, _, mode)| n == "media" && *mode == 0o444));
    assert!(e0.iter().any(|(n, _, mode)| n == "clone" && *mode == 0o666));
    assert!(e0.iter().any(|(n, _, mode)| n == "stats" && *mode == 0o444));

    let e1 = list_subdir(&root, b"ether1");
    let e1_names: Vec<&str> = e1.iter().map(|(n, _, _)| n.as_str()).collect();
    for expected in [
        "clone",
        "addr",
        "stats",
        "ifstats",
        "media",
        "wifistatus",
        "wifiscan",
        "wifictl",
    ] {
        assert!(e1_names.contains(&expected), "ether1 lists {expected}");
    }
    assert!(e1.iter().any(|(n, _, mode)| n == "wifistatus" && *mode == 0o444));
    assert!(e1.iter().any(|(n, _, mode)| n == "wifiscan" && *mode == 0o444));
    assert!(e1.iter().any(|(n, _, mode)| n == "wifictl" && *mode == 0o222));

    assert_eq!(read_named(&root, b"ether0", b"media").unwrap(), b"wired\n");
    assert_eq!(read_named(&root, b"ether1", b"media").unwrap(), b"wireless\n");

    for name in [&b"wifistatus"[..], b"wifiscan", b"wifictl"] {
        let dir = devether::walk(&root, b"ether0").unwrap();
        assert_eq!(
            expect_err(devether::walk(&dir, name)),
            "devether: name not found",
            "wired ether0 has no {}",
            String::from_utf8_lossy(name)
        );
    }
    // media is read-only; wifictl is write-only.
    let dir1 = devether::walk(&root, b"ether1").unwrap();
    let media = devether::walk(&dir1, b"media").unwrap();
    assert!(devether::open(&media, OWRITE).is_err());
    let wifictl = devether::walk(&dir1, b"wifictl").unwrap();
    assert!(devether::open(&wifictl, OREAD).is_err());
    let scan = devether::walk(&dir1, b"wifiscan").unwrap();
    let mut scan_c = devether::open(&scan, OREAD).unwrap();
    assert_eq!(expect_err(devether::write(&mut scan_c, b"scan\n", 0)), "devether: file is read-only");
}

#[test]
fn wifictl_status_connect_disconnect_scan() {
    let _ether = ETHER.lock().unwrap_or_else(|e| e.into_inner());
    ensure_multi_fixtures();
    reset_wifi_fixtures();
    let root = devether::attach(b"1").expect("attach ether1");

    // Start from a clean disconnected state through the verb itself.
    assert_eq!(write_named(&root, b"ether1", b"wifictl", b"disconnect\n").unwrap(), 11);
    assert_eq!(
        read_named(&root, b"ether1", b"wifistatus").unwrap(),
        b"state=disconnected\nessid=\nbssid=\nrssi=0\nchannel=0\nsecurity=open\nlink=down\n".to_vec()
    );
    assert!(!netif::link_up_if(1));

    // Connect with an escaped SSID and PSK.
    *WIFI_CONNECT_RESULT.lock().unwrap() = Some(Ok(WifiLinkInfo {
        bssid: [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff],
        rssi: -42,
        channel: 6,
    }));
    let line = b"connect essid=Cafe%20%25%7F security=wpa2 psk=Caf\xc3\xa9%25pass\n";
    assert_eq!(write_named(&root, b"ether1", b"wifictl", line).unwrap(), line.len() as u64);
    let (cap_essid, cap_sec, cap_psk) = WIFI_CONNECT_CAPTURE.lock().unwrap().take().unwrap();
    assert_eq!(cap_essid, b"Cafe %\x7f".to_vec());
    assert_eq!(cap_sec, WifiSecurity::Wpa2);
    assert_eq!(cap_psk, Some("Caf\u{e9}%pass".as_bytes().to_vec()));
    assert_eq!(*WIFI_CONNECT_OBSERVED_STATE.lock().unwrap(), Some("associating"));
    assert_eq!(
        read_named(&root, b"ether1", b"wifistatus").unwrap(),
        b"state=connected\nessid=Cafe%20%25%7F\nbssid=aa:bb:cc:dd:ee:ff\nrssi=-42\nchannel=6\nsecurity=wpa2\nlink=up\n".to_vec()
    );
    assert!(netif::link_up_if(1));

    // Scan while connected: status is scanning inside the driver call,
    // restored to connected afterwards, dedup/sort applied.
    let entries = vec![
        WifiScanEntry {
            essid: b"Beta".to_vec(),
            bssid: [2; 6],
            rssi: -60,
            channel: 6,
            security: WifiSecurity::Wpa2,
        },
        WifiScanEntry {
            essid: b"Alpha".to_vec(),
            bssid: [1; 6],
            rssi: -40,
            channel: 1,
            security: WifiSecurity::Open,
        },
        WifiScanEntry {
            essid: b"Alpha2".to_vec(),
            bssid: [3; 6],
            rssi: -40,
            channel: 11,
            security: WifiSecurity::Wpa3,
        },
        WifiScanEntry {
            essid: b"Alpha".to_vec(),
            bssid: [4; 6],
            rssi: -50,
            channel: 1,
            security: WifiSecurity::Wpa2,
        },
        WifiScanEntry {
            essid: b"Beta".to_vec(),
            bssid: [2; 6],
            rssi: -30,
            channel: 6,
            security: WifiSecurity::Wpa2,
        },
        WifiScanEntry {
            essid: b"Beta".to_vec(),
            bssid: [2; 6],
            rssi: -70,
            channel: 6,
            security: WifiSecurity::Wpa2,
        },
    ];
    *WIFI_SCAN_RESULT.lock().unwrap() = Some(Ok(entries));
    assert_eq!(write_named(&root, b"ether1", b"wifictl", b"scan\n").unwrap(), 5);
    assert_eq!(*WIFI_SCAN_OBSERVED_STATE.lock().unwrap(), Some("scanning"));
    assert_eq!(netif::wifi_state_for_test(1), Some("connected"));
    assert!(netif::link_up_if(1));
    assert_eq!(
        read_named(&root, b"ether1", b"wifiscan").unwrap(),
        b"Beta\t02:02:02:02:02:02\t-30\t6\twpa2\t0\n\
          Alpha\t01:01:01:01:01:01\t-40\t1\topen\t0\n\
          Alpha2\t03:03:03:03:03:03\t-40\t11\twpa3\t0\n\
          Alpha\t04:04:04:04:04:04\t-50\t1\twpa2\t0\n"
            .to_vec()
    );

    // Connected flag on the current association BSSID.
    *WIFI_SCAN_RESULT.lock().unwrap() = Some(Ok(vec![WifiScanEntry {
        essid: b"home net%".to_vec(),
        bssid: [0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff],
        rssi: -42,
        channel: 6,
        security: WifiSecurity::Wpa2,
    }]));
    assert_eq!(write_named(&root, b"ether1", b"wifictl", b"scan\n").unwrap(), 5);
    assert_eq!(
        read_named(&root, b"ether1", b"wifiscan").unwrap(),
        b"home%20net%25\taa:bb:cc:dd:ee:ff\t-42\t6\twpa2\t1\n".to_vec()
    );

    // Empty scan result is a zero-byte file.
    *WIFI_SCAN_RESULT.lock().unwrap() = Some(Ok(Vec::new()));
    write_named(&root, b"ether1", b"wifictl", b"scan\n").unwrap();
    assert_eq!(read_named(&root, b"ether1", b"wifiscan").unwrap(), Vec::<u8>::new());

    // Disconnect clears essid/bssid and drops link; scan results persist with 0.
    assert_eq!(write_named(&root, b"ether1", b"wifictl", b"disconnect\n").unwrap(), 11);
    assert_eq!(WIFI_DISCONNECT_CALLS.load(Ordering::SeqCst), 2);
    assert_eq!(
        read_named(&root, b"ether1", b"wifistatus").unwrap(),
        b"state=disconnected\nessid=\nbssid=\nrssi=0\nchannel=0\nsecurity=open\nlink=down\n".to_vec()
    );
    assert!(!netif::link_up_if(1));

    // Invalid verbs/arguments and failed connects leave disconnected/down.
    let bad_cases: &[&[u8]] = &[
        b"bogus\n",
        b"scan extra\n",
        b"disconnect extra\n",
        b"connect essid=test security=wpa2\n",
        b"connect essid=test security=wpa2 psk=short\n",
        b"connect essid=test security=wpa2 psk=0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdeg\n",
        b"connect essid=test security=bogus psk=12345678\n",
        b"connect essid= security=open\n",
        b"connect essid=bad%2f security=open\n",
        b"connect essid=bad%41 security=open\n",
        b"connect security=open\n",
        b"connect essid=test security=open extra=1\n",
    ];
    for case in bad_cases {
        let err = write_named(&root, b"ether1", b"wifictl", case);
        assert!(err.is_err(), "expected error for {:?}", String::from_utf8_lossy(case));
        assert!(!netif::link_up_if(1));
        assert_eq!(netif::wifi_state_for_test(1), Some("disconnected"));
    }

    *WIFI_CONNECT_RESULT.lock().unwrap() = Some(Err("assoc failed"));
    assert_eq!(
        expect_err(write_named(&root, b"ether1", b"wifictl", b"connect essid=test security=wpa2 psk=12345678\n")),
        "assoc failed"
    );
    assert_eq!(
        read_named(&root, b"ether1", b"wifistatus").unwrap(),
        b"state=disconnected\nessid=\nbssid=\nrssi=0\nchannel=0\nsecurity=open\nlink=down\n".to_vec()
    );
    assert!(!netif::link_up_if(1));

    // Scan failure restores disconnected.
    *WIFI_SCAN_RESULT.lock().unwrap() = Some(Err("scan failed"));
    assert_eq!(
        expect_err(write_named(&root, b"ether1", b"wifictl", b"scan\n")),
        "scan failed"
    );
    assert_eq!(netif::wifi_state_for_test(1), Some("disconnected"));

    // 64-hex raw PSK and wpa3 path accepted.
    *WIFI_CONNECT_RESULT.lock().unwrap() =
        Some(Ok(WifiLinkInfo { bssid: [1, 2, 3, 4, 5, 6], rssi: -50, channel: 3 }));
    let psk64 = b"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let mut cmd = b"connect essid=raw security=wpa3 psk=".to_vec();
    cmd.extend_from_slice(psk64);
    cmd.push(b'\n');
    assert!(write_named(&root, b"ether1", b"wifictl", &cmd).is_ok());
    let (_, sec, psk) = WIFI_CONNECT_CAPTURE.lock().unwrap().take().unwrap();
    assert_eq!(sec, WifiSecurity::Wpa3);
    assert_eq!(psk, Some(psk64.to_vec()));
    write_named(&root, b"ether1", b"wifictl", b"disconnect\n").unwrap();
}

#[test]
fn wifi_link_lost_clears_only_an_established_association() {
    let _ether = ETHER.lock().unwrap_or_else(|e| e.into_inner());
    ensure_multi_fixtures();
    reset_wifi_fixtures();
    let root = devether::attach(b"1").expect("attach ether1");

    // Idle/disconnected: no-op.
    assert!(!devether::on_wifi_link_lost_if(1));
    assert!(!netif::link_up_if(1));

    // Explicit connect in progress (Associating): a link-down during the
    // temporary associating state must not clear/mark the association lost.
    assert!(netif::wifi_begin_connect(1, b"as", WifiSecurity::Open).is_ok());
    assert_eq!(netif::wifi_state_for_test(1), Some("associating"));
    devether::on_link_change_if(1, true);
    let gen_up = netif::link_generation_if(1);
    devether::on_link_change_if(1, false);
    assert_eq!(netif::link_generation_if(1), gen_up + 1, "one bump per state change");
    devether::on_link_change_if(1, false);
    assert_eq!(netif::link_generation_if(1), gen_up + 1, "repeat link-down does not bump");
    let gen_before = netif::link_generation_if(1);
    assert!(!devether::on_wifi_link_lost_if(1), "Associating is not established association");
    assert_eq!(netif::wifi_state_for_test(1), Some("associating"));
    assert_eq!(netif::link_generation_if(1), gen_before);
    netif::wifi_finish_connect(1, Ok(WifiLinkInfo { bssid: [1; 6], rssi: -40, channel: 1 }))
        .expect("finish connect");
    assert_eq!(netif::wifi_state_for_test(1), Some("connected"));

    // Driver-like published state: connect and scan through wifictl.
    *WIFI_CONNECT_RESULT.lock().unwrap() = Some(Ok(WifiLinkInfo {
        bssid: [1, 2, 3, 4, 5, 6],
        rssi: -40,
        channel: 1,
    }));
    write_named(
        &root,
        b"ether1",
        b"wifictl",
        b"connect essid=home security=wpa2 psk=12345678\n",
    )
    .expect("wifictl connect");
    assert_eq!(netif::wifi_state_for_test(1), Some("connected"));
    assert!(netif::link_up_if(1));
    let gen_conn = netif::link_generation_if(1);
    devether::on_link_change_if(1, true);
    assert_eq!(netif::link_generation_if(1), gen_conn, "repeat link-up does not bump");
    *WIFI_SCAN_RESULT.lock().unwrap() = Some(Ok(vec![WifiScanEntry {
        essid: b"Saved".to_vec(),
        bssid: [9; 6],
        rssi: -50,
        channel: 6,
        security: WifiSecurity::Open,
    }]));
    write_named(&root, b"ether1", b"wifictl", b"scan\n").expect("wifictl scan");
    assert_eq!(
        read_named(&root, b"ether1", b"wifiscan").unwrap(),
        b"Saved\t09:09:09:09:09:09\t-50\t6\topen\t0\n".to_vec()
    );

    // Established association loss: clears state, drops link and advances
    // generation exactly once, preserving scan results; devip hook runs.
    let before = netif::link_generation_if(1);
    assert!(devether::on_wifi_link_lost_if(1));
    assert_eq!(netif::wifi_state_for_test(1), Some("disconnected"));
    assert!(!netif::link_up_if(1));
    assert_eq!(netif::link_generation_if(1), before + 1);
    assert_eq!(
        read_named(&root, b"ether1", b"wifistatus").unwrap(),
        b"state=disconnected\nessid=\nbssid=\nrssi=0\nchannel=0\nsecurity=open\nlink=down\n".to_vec()
    );
    assert_eq!(
        read_named(&root, b"ether1", b"wifiscan").unwrap(),
        b"Saved\t09:09:09:09:09:09\t-50\t6\topen\t0\n".to_vec()
    );
    // Board may also report the link transition: no double bump.
    devether::on_link_change_if(1, false);
    assert_eq!(netif::link_generation_if(1), before + 1);
    // Second loss call is a no-op.
    let after = netif::link_generation_if(1);
    assert!(!devether::on_wifi_link_lost_if(1));
    assert_eq!(netif::link_generation_if(1), after);
    assert!(!devether::on_wifi_link_lost_if(0), "wired/no-wifi interface is a no-op");
}

#[test]
fn per_interface_conversations_stats_and_link_are_isolated() {
    let _ether = ETHER.lock().unwrap_or_else(|e| e.into_inner());
    ensure_multi_fixtures();
    reset_wifi_fixtures();
    let root = devether::attach(b"").expect("attach root");
    let dir1 = devether::walk(&root, b"ether1").expect("ether1 dir");
    let clone = devether::walk(&dir1, b"clone").expect("ether1 clone");
    let ctl = devether::open(&clone, ORDWR).expect("ether1 clone open");
    assert_eq!(netif::ifindex_of(ctl.qid.path), 1);
    let id = netif::netid(ctl.qid.path);
    let conv = devether::walk(&dir1, id.to_string().as_bytes()).expect("ether1 conv dir");
    let ctl2 = devether::walk(&conv, b"ctl").expect("ether1 conv ctl");
    // Conversation ids are per interface: ether1's conversation allocates
    // slot 0 without disturbing ether0's stored conversation accounting.
    assert_eq!(id, 0);
    assert!(netif::conv_allocated_if(1)[0]);
    let mut ctl2 = devether::open(&ctl2, ORDWR).expect("ether1 ctl reopen");
    let mut buf = [0u8; 64];
    let n = devether::read(&mut ctl2, &mut buf, 0).expect("read ctl") as usize;
    assert_eq!(&buf[..n], b"          0 ");
    devether::close(&ctl2);
    devether::close(&ctl);

    assert_eq!(
        read_named(&root, b"ether1", b"addr").unwrap(),
        b"020000000011".to_vec()
    );
    devether::on_link_change_if(1, true);
    assert!(netif::link_up_if(1));
    let stats = read_named(&root, b"ether1", b"stats").unwrap();
    assert!(String::from_utf8(stats).unwrap().contains("link: 1\n"));
    devether::on_link_change_if(1, false);
    let stats = read_named(&root, b"ether1", b"stats").unwrap();
    assert!(String::from_utf8(stats).unwrap().contains("link: 0\n"));
    let ifs = read_named(&root, b"ether1", b"ifstats").unwrap();
    assert!(String::from_utf8(ifs).unwrap().starts_with("link: 0\n"));
}
