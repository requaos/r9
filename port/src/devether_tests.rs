//! The devether/netif pins: homed at the CRATE root beside
//! allocator_tests.rs/virtio_tests.rs (the crate-root placement
//! precedent — lib.rs's registration block).
//!
//! readnum_content's three byte-exact pins record the donor's 32-bit
//! truncation — devcons.c:712's `ulong` value parameter against
//! netif.h:40's `int type` field (the G-07-2 oracle): `connect -1`
//! reads back as ` 4294967295 ` (12 bytes), never a usize underflow,
//! never a sign-extended 64-bit value, never a clamp.  Plan 9
//! long/ulong is 32-bit even on amd64 (amd64/include/u.h); vlong/uvlong
//! are the 64-bit types, hence VLNUMSIZE=22 where NUMSIZE=12 cannot
//! hold a 64-bit value.
//!
//! The conv_close pin records the donor's last-close reset (9k
//! netif.c:446 — typ=0, owner cleared, queue drain, EOF wake) as
//! INTENTIONAL donor behavior (G-07-1), so a future reader cannot
//! 'repair' it back into the misdiagnosed kernel defect: the UAT
//! test-1 failure was the PROCEDURE (connect before holding the
//! conversation open), never the kernel.

//! The block-loop test drives the real `devether::read` and
//! `devether::write` with the sibling CPU's interrupt injected at the one
//! place each loop can lose a wakeup — between its check and its waiter
//! registration — through the stub `current` hook, which both loops call
//! exactly there.  The stubs, the hooks, the driver and the wake log are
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

/// The sibling CPU's interrupt, landing at one of the two points of a
/// block loop: `INJECT_AT_CURRENT` runs inside `stub_current`, which both
/// loops call between the check and the registration — where the lost
/// wakeup was; `INJECT_AT_BLOCK` inside `stub_block`, after the
/// registration, where the arch `block()` looks for the wake.  A scenario
/// arms one and disarms it; `None` lands nothing.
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
    // G-07-1's pin: the donor's netifclose resets the conversation at
    // the last close (f->type = 0, qclose(f->iq) — 9k netif.c:446/449)
    // and wakes any blocked reader to EOF.  This test passes TODAY — it
    // pins existing donor-faithful behavior as intentional.
    //
    // publish asserts the interface is published at most once per
    // process — this test is the ONLY publish caller in the test binary
    // (the readnum pins never publish).  The MAC is the guest's
    // negotiated address from the virtnet gates — a UNICAST address:
    // rx_ingress's multicast gate (frame[0] & 1) drops before demux
    // when prom == 0 (netif.rs:593).
    netif::publish_if_absent([0x52, 0x54, 0x00, 0x12, 0x34, 0x56]);

    // conv_alloc FIRST and conv_open deliberately ABSENT: conv_alloc is
    // the ONLY store allocator (netif.rs:417-419) — conv_open errors
    // "devether: no such conversation" on a store-less slot
    // (netif.rs:444-446), and its inuse bump would keep the close above
    // the reset arm.  inuse arithmetic: 1 after alloc (netif.rs:420),
    // untouched by conv_connect, decremented 1→0 by conv_close
    // (netif.rs:487-488) — so the close reaches the inuse==0 reset arm.
    let id = netif::conv_alloc().expect("conv_alloc");
    assert_eq!(id, 0);
    netif::conv_connect(id, 2054).expect("conv_connect");

    // One ethertype-2054 frame: dest = the published MAC, bytes 12-13 =
    // 0x08,0x06 (2054 big-endian) — delivered to conv 0 because
    // slot.open && slot.typ == 2054 && tome (netif.rs:598-613).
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

    // Stub hooks BEFORE conv_close (the close wakes through them); the
    // waiter registers AFTER the pushes so rx_ingress's waiter-take
    // (netif.rs:624-625) cannot consume the registration the EOF-wake
    // assertion depends on.
    netif::set_hooks_if_absent(netif::EtherHooks {
        current: stub_current,
        block: stub_block,
        wake: stub_wake,
    });
    netif::register_rx_waiter(stub_current());

    // The last close: inuse 1→0 — the donor's reset arm fires
    // (netif.rs:490-508).
    netif::conv_close(id);

    // (i) The canonical record reset, read through the NETIF pub(crate)
    // chain (NETIF → convs → fields) under the LockNode idiom
    // conv_close itself uses.
    {
        let node = LockNode::new();
        let ng = netif::NETIF.lock(&node);
        let nif = ng.as_ref().expect("published");
        assert_eq!(nif.convs[id].typ, 0);
        assert!(!nif.convs[id].owner_set);
        assert_eq!(nif.convs[id].inuse, 0);
    }

    // (ii) The EOF wake: the close drained the rx waiter set and woke
    // the registered reader through the stub hook.
    assert_eq!(WAKE_LOG.lock().unwrap().as_slice(), &[STUB_PID]);

    // (iii) Queue-drain AND open==false observed BEHAVIORALLY, never by
    // field reads — the INGRESS-side ConvSlot/FrameStore/IngressState
    // fields are module-private (netif.rs:221/268/285-286 carry no
    // pub), so pop_frame is the surface: it pops the store BEFORE the
    // open check (netif.rs:685-690), so an undrained queue returns
    // Pop::Frame, a still-open slot returns Pop::Empty — Closed ==
    // drained + closed.
    assert!(matches!(netif::pop_frame(id, &mut buf), Pop::Closed));
}

// ---------------------------------------------------------------------------
// WR-05 capacity pins (17-03): the WaitSet must hold EVERY possible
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
// The block loops on two CPUs (SMP-03, D-22): no wakeup is lost between
// the check and the registration.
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

/// The two block loops of `#l` (`devether::read_data`, `write_data`) on
/// two CPUs.  Until 2026-11-30 each checked in one INGRESS acquisition
/// and registered its waiter in a second, and the sibling CPU's interrupt
/// could land between them: it did its work — queued the frame, freed
/// the ring — and drained a waiter set that did not yet hold this
/// process, so it woke nobody; the process registered and parked for
/// good (Phase 5's deferred-items, the first entry).  The read now checks
/// and registers in one acquisition; the write registers and re-tests
/// the ring once before its first park.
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

    // (1) The read, the interrupt in the gap: the frame arrives after the
    // empty check and before the registration.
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
    let mut data = data_chan();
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
