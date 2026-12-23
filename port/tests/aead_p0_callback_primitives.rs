//! P0.6/P0.7/P0.8 callback correlation, ordered Control, idle wake and
//! monotonic timer primitives (locked spec §§3.4, 6.2).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use ds::tpht::store::BoxedStore;
use port::callback::{CallbackError, CallbackKind, PendingCallbacks};
use port::callback_pump::{IdleWake, OrderedControl, OrderedControlQueue};
use port::clock::{
    ACK_DELAY_MAX_MS, ACK_DELAY_MIN_MS, ACK_DELAY_MS, BACKOFF_CEILING_FACTOR, INITIAL_RTO_MS,
    MAX_BASE_RTO_MS, MIN_RTO_MS, MonotonicTimer, NACK_COOLDOWN_MS, REKEY_DRAIN_TIMEOUT_MS,
    clamp_ack_delay_ms, deadline_after, expired, now_ms, rto_backoff_ms,
};
use port::lease::{
    CALLBACK_TAG_FIRST, CALLBACK_TAG_LAST, LeaseTable,
};

type Table = LeaseTable<BoxedStore<8>>;

#[test]
fn pending_callbacks_exact_correlation_and_bounded_capacity() {
    let mut pending = PendingCallbacks::new(2);
    assert!(pending.is_empty());
    assert_eq!(pending.len(), 0);
    assert_eq!(pending.capacity(), 2);

    let lease = pending
        .alloc(CallbackKind::LeaseRevoke, Some(0x1234), Some(7))
        .expect("lease tag");
    let ras = pending
        .alloc(CallbackKind::RasEvent, None, None)
        .expect("ras tag");
    assert_eq!(lease, CALLBACK_TAG_FIRST);
    assert_eq!(ras, CALLBACK_TAG_FIRST + 1);
    assert_eq!(pending.len(), 2);
    assert!(pending.contains(lease));
    assert!(pending.contains(ras));
    assert_eq!(
        pending.alloc(CallbackKind::RasEvent, None, None),
        Err(CallbackError::Capacity)
    );

    let entries: Vec<_> = pending.iter().collect();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].tag, lease);
    assert_eq!(entries[0].kind, CallbackKind::LeaseRevoke);
    assert_eq!(entries[0].qid_path, Some(0x1234));
    assert_eq!(entries[0].lease_gen, Some(7));
    assert_eq!(entries[1].tag, ras);
    assert_eq!(entries[1].kind, CallbackKind::RasEvent);

    assert_eq!(pending.take_lease_ack(ras, 0x1234, 7), Err(CallbackError::KindMismatch));
    assert_eq!(pending.take_ras_ack(lease), Err(CallbackError::KindMismatch));
    assert_eq!(pending.take_lease_ack(lease, 0x9999, 7), Err(CallbackError::IdentityMismatch));
    assert_eq!(pending.take_lease_ack(lease, 0x1234, 8), Err(CallbackError::IdentityMismatch));
    assert_eq!(pending.len(), 2, "failed validation must not retire the entry");
    assert_eq!(pending.take_lease_ack(0x7FFF, 0x1234, 7), Err(CallbackError::UnknownTag));
    assert_eq!(pending.take_lease_ack(0xFFFF, 0x1234, 7), Err(CallbackError::UnknownTag));

    let retired = pending
        .take_lease_ack(lease, 0x1234, 7)
        .expect("exact lease ack");
    assert_eq!(retired.tag, lease);
    assert_eq!(retired.kind, CallbackKind::LeaseRevoke);
    assert_eq!(retired.qid_path, Some(0x1234));
    assert_eq!(retired.lease_gen, Some(7));
    assert_eq!(
        pending.take_lease_ack(lease, 0x1234, 7),
        Err(CallbackError::UnknownTag),
        "a replayed acknowledgement is stale"
    );

    let retired = pending.take_ras_ack(ras).expect("exact ras ack");
    assert_eq!(retired.kind, CallbackKind::RasEvent);
    assert!(pending.is_empty());

    let a = pending.alloc(CallbackKind::RasEvent, None, None).expect("slot freed");
    assert_eq!(a, CALLBACK_TAG_FIRST + 2);
    assert_eq!(pending.remove(a).map(|entry| entry.tag), Some(a));
    assert_eq!(pending.remove(a), None);

    assert_eq!(
        pending.insert(0x7FFF, CallbackKind::RasEvent, None, None),
        Err(CallbackError::UnknownTag)
    );
    assert_eq!(
        pending.insert(0xFFFF, CallbackKind::RasEvent, None, None),
        Err(CallbackError::UnknownTag)
    );
    pending
        .insert(CALLBACK_TAG_LAST, CallbackKind::LeaseRevoke, Some(9), Some(1))
        .expect("upper edge tag");
    assert!(pending.contains(CALLBACK_TAG_LAST));
}

#[test]
fn tag_allocator_skips_occupied_and_wraps_last_to_first() {
    let mut pending = PendingCallbacks::new(4);
    pending
        .insert(CALLBACK_TAG_FIRST, CallbackKind::RasEvent, None, None)
        .expect("occupied first");
    pending
        .insert(CALLBACK_TAG_FIRST + 1, CallbackKind::RasEvent, None, None)
        .expect("occupied second");
    let tag = pending
        .alloc(CallbackKind::RasEvent, None, None)
        .expect("skip occupied");
    assert_eq!(tag, CALLBACK_TAG_FIRST + 2);
    pending
        .insert(CALLBACK_TAG_FIRST + 3, CallbackKind::RasEvent, None, None)
        .expect("fill remaining");

    let mut full = PendingCallbacks::new(0x7FFF);
    let mut first = None;
    let mut last = None;
    for _ in 0..0x7FFF {
        let tag = full
            .alloc(CallbackKind::RasEvent, None, None)
            .expect("tag space covers the whole callback range");
        assert!((CALLBACK_TAG_FIRST..=CALLBACK_TAG_LAST).contains(&tag));
        first.get_or_insert(tag);
        last = Some(tag);
    }
    assert_eq!(first, Some(CALLBACK_TAG_FIRST));
    assert_eq!(last, Some(CALLBACK_TAG_LAST));
    assert_eq!(full.len(), 0x7FFF);
    assert_eq!(
        full.alloc(CallbackKind::RasEvent, None, None),
        Err(CallbackError::Capacity)
    );

    full.remove(CALLBACK_TAG_FIRST).expect("free first");
    full.remove(CALLBACK_TAG_FIRST + 2).expect("free third");
    assert_eq!(
        full.alloc(CallbackKind::RasEvent, None, None).expect("wrap to first"),
        CALLBACK_TAG_FIRST
    );
    assert_eq!(
        full.alloc(CallbackKind::RasEvent, None, None).expect("skip occupied second"),
        CALLBACK_TAG_FIRST + 2
    );
}

#[test]
fn pending_callback_matches_lease_revoke_plan_identity() {
    let table = Table::new(64).expect("lease table");
    table.acquire_read(0xABCD, 20, 1_000).expect("reader");
    table.acquire_read(0xABCD, 30, 1_000).expect("reader");
    let plan = table
        .upgrade_write(0xABCD, 10, 1_000)
        .expect("upgrade")
        .expect("revoke plan");
    assert!((CALLBACK_TAG_FIRST..=CALLBACK_TAG_LAST).contains(&plan.tag));

    let mut pending = PendingCallbacks::new(4);
    pending
        .insert(
            plan.tag,
            CallbackKind::LeaseRevoke,
            Some(plan.qid_path),
            Some(plan.lease_gen),
        )
        .expect("record plan tag");
    assert_eq!(
        pending.take_lease_ack(plan.tag, plan.qid_path, plan.lease_gen + 1),
        Err(CallbackError::IdentityMismatch),
        "a later lease generation must not retire an older revoke"
    );
    assert_eq!(
        pending.take_lease_ack(plan.tag, plan.qid_path + 1, plan.lease_gen),
        Err(CallbackError::IdentityMismatch)
    );
    let entry = pending
        .take_lease_ack(plan.tag, plan.qid_path, plan.lease_gen)
        .expect("plan ack");
    assert_eq!(entry.kind, CallbackKind::LeaseRevoke);

    for edge in [CALLBACK_TAG_FIRST, CALLBACK_TAG_LAST] {
        pending
            .insert(edge, CallbackKind::LeaseRevoke, Some(1), Some(2))
            .expect("edge tag");
        assert_eq!(
            pending.take_lease_ack(edge, 1, 2).map(|entry| entry.tag),
            Ok(edge)
        );
    }
    assert_eq!(pending.take_ras_ack(CALLBACK_TAG_LAST), Err(CallbackError::UnknownTag));
}

#[test]
fn timer_constants_are_pinned_and_arithmetic_saturates() {
    assert_eq!(ACK_DELAY_MS, 5);
    assert_eq!(ACK_DELAY_MIN_MS, 1);
    assert_eq!(ACK_DELAY_MAX_MS, 10);
    assert_eq!(INITIAL_RTO_MS, 100);
    assert_eq!(MIN_RTO_MS, 20);
    assert_eq!(MAX_BASE_RTO_MS, 800);
    assert_eq!(BACKOFF_CEILING_FACTOR, 8);
    assert_eq!(NACK_COOLDOWN_MS, 20);
    assert_eq!(REKEY_DRAIN_TIMEOUT_MS, 5_000);

    assert_eq!(clamp_ack_delay_ms(0), 1);
    assert_eq!(clamp_ack_delay_ms(1), 1);
    assert_eq!(clamp_ack_delay_ms(5), 5);
    assert_eq!(clamp_ack_delay_ms(10), 10);
    assert_eq!(clamp_ack_delay_ms(11), 10);
    assert_eq!(clamp_ack_delay_ms(u64::MAX), 10);

    assert_eq!(rto_backoff_ms(100, 0), 100);
    assert_eq!(rto_backoff_ms(100, 1), 200);
    assert_eq!(rto_backoff_ms(100, 2), 400);
    assert_eq!(rto_backoff_ms(100, 3), 800);
    assert_eq!(rto_backoff_ms(100, 4), 800);
    assert_eq!(rto_backoff_ms(100, 63), 800);
    assert_eq!(rto_backoff_ms(100, 64), 800);
    assert_eq!(rto_backoff_ms(100, u32::MAX), 800);
    assert_eq!(rto_backoff_ms(20, 0), 20);
    assert_eq!(rto_backoff_ms(20, 1), 40);
    assert_eq!(rto_backoff_ms(20, 2), 80);
    assert_eq!(rto_backoff_ms(20, 3), 160);
    assert_eq!(rto_backoff_ms(20, 4), 160);
    assert_eq!(rto_backoff_ms(800, 0), 800);
    assert_eq!(rto_backoff_ms(800, 3), 6_400);
    assert_eq!(rto_backoff_ms(800, 4), 6_400);
    assert_eq!(rto_backoff_ms(u64::MAX, 0), u64::MAX);
    assert_eq!(rto_backoff_ms(u64::MAX, u32::MAX), u64::MAX);

    assert_eq!(deadline_after(10, 5), 15);
    assert_eq!(deadline_after(u64::MAX - 1, 5), u64::MAX);
    assert_eq!(deadline_after(u64::MAX, u64::MAX), u64::MAX);
    assert!(!expired(14, 15));
    assert!(expired(15, 15));
    assert!(expired(16, 15));
    assert!(expired(u64::MAX, u64::MAX));

    let mut timer = MonotonicTimer::start(100);
    assert_eq!(timer.elapsed(90), 0, "backwards now saturates at zero");
    assert_eq!(timer.elapsed(105), 5);
    assert!(!timer.elapsed_at_least(104, 5));
    assert!(timer.elapsed_at_least(105, 5));
    timer.reset(200);
    assert_eq!(timer.elapsed(200), 0);
    assert_eq!(timer.elapsed(206), 6);

    let a = now_ms();
    let b = now_ms();
    assert!(b >= a, "the monotonic clock never moves backwards");
}

#[test]
fn ordered_control_serializes_concurrent_seal_write_pairs() {
    const PRODUCERS: usize = 8;
    let control = Arc::new(OrderedControl::new("test-control"));
    let barrier = Arc::new(Barrier::new(PRODUCERS));
    let log = Arc::new(Mutex::new(Vec::with_capacity(PRODUCERS * 2)));
    let (done_tx, done_rx) = mpsc::channel();

    let mut handles = Vec::new();
    for id in 0..PRODUCERS {
        let control = Arc::clone(&control);
        let barrier = Arc::clone(&barrier);
        let log = Arc::clone(&log);
        let done_tx = done_tx.clone();
        handles.push(thread::spawn(move || {
            barrier.wait();
            control.run(|| {
                log.lock().unwrap().push((id, "seal"));
                thread::yield_now();
                log.lock().unwrap().push((id, "write"));
            });
            done_tx.send(id).unwrap();
        }));
    }
    drop(done_tx);
    for _ in 0..PRODUCERS {
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("no deadlock in ordered control");
    }
    for handle in handles {
        handle.join().expect("producer");
    }

    let entries = log.lock().unwrap().clone();
    assert_eq!(entries.len(), PRODUCERS * 2);
    for pair in entries.chunks_exact(2) {
        assert_eq!(pair[0].0, pair[1].0, "a seal/write pair must not interleave");
        assert_eq!(pair[0].1, "seal");
        assert_eq!(pair[1].1, "write");
    }
    let mut seen: Vec<_> = entries.iter().step_by(2).map(|entry| entry.0).collect();
    seen.sort_unstable();
    assert_eq!(seen, (0..PRODUCERS).collect::<Vec<_>>());
}

#[test]
fn ordered_control_queue_matches_ticket_order_under_contention() {
    const PRODUCERS: usize = 8;
    let queue = Arc::new(OrderedControlQueue::new("test-control-queue"));
    let barrier = Arc::new(Barrier::new(PRODUCERS));
    let log = Arc::new(Mutex::new(Vec::with_capacity(PRODUCERS)));
    let (done_tx, done_rx) = mpsc::channel();

    let mut handles = Vec::new();
    for id in 0..PRODUCERS {
        let queue = Arc::clone(&queue);
        let barrier = Arc::clone(&barrier);
        let log = Arc::clone(&log);
        let done_tx = done_tx.clone();
        handles.push(thread::spawn(move || {
            barrier.wait();
            queue.run_numbered(|ticket| {
                log.lock().unwrap().push((ticket, id));
                if ticket == 0 {
                    thread::sleep(Duration::from_millis(2));
                } else {
                    thread::yield_now();
                }
            });
            done_tx.send(id).unwrap();
        }));
    }
    drop(done_tx);
    for _ in 0..PRODUCERS {
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("no deadlock in ticket queue");
    }
    for handle in handles {
        handle.join().expect("producer");
    }

    let entries = log.lock().unwrap().clone();
    let tickets: Vec<u64> = entries.iter().map(|entry| entry.0).collect();
    assert_eq!(tickets, (0..PRODUCERS as u64).collect::<Vec<_>>());
    assert_eq!(queue.next_ticket(), PRODUCERS as u64);
    assert_eq!(queue.run(|| 42), 42);
}

#[test]
fn ordered_control_does_not_block_ordinary_rpc_progress() {
    let control = Arc::new(OrderedControl::new("test-control-rpc"));
    let rpc_lock = Arc::new(Mutex::new(()));
    let barrier = Arc::new(Barrier::new(3));
    let log = Arc::new(Mutex::new(Vec::with_capacity(6)));
    let (control1_done_tx, control1_done_rx) = mpsc::channel();
    let (control2_done_tx, control2_done_rx) = mpsc::channel();
    let (rpc_done_tx, rpc_done_rx) = mpsc::channel();

    let control1 = {
        let control = Arc::clone(&control);
        let barrier = Arc::clone(&barrier);
        let log = Arc::clone(&log);
        thread::spawn(move || {
            barrier.wait();
            control.run(|| {
                log.lock().unwrap().push("seal1");
                thread::sleep(Duration::from_millis(60));
                log.lock().unwrap().push("write1");
            });
            control1_done_tx.send(()).unwrap();
        })
    };
    let control2 = {
        let control = Arc::clone(&control);
        let barrier = Arc::clone(&barrier);
        let log = Arc::clone(&log);
        thread::spawn(move || {
            barrier.wait();
            control.run(|| {
                log.lock().unwrap().push("seal2");
                thread::yield_now();
                log.lock().unwrap().push("write2");
            });
            control2_done_tx.send(()).unwrap();
        })
    };
    let rpc = {
        let rpc_lock = Arc::clone(&rpc_lock);
        let barrier = Arc::clone(&barrier);
        let log = Arc::clone(&log);
        thread::spawn(move || {
            barrier.wait();
            let _guard = rpc_lock.lock().unwrap();
            log.lock().unwrap().push("rpc_begin");
            thread::sleep(Duration::from_millis(15));
            log.lock().unwrap().push("rpc_end");
            rpc_done_tx.send(()).unwrap();
        })
    };

    rpc_done_rx
        .recv_timeout(Duration::from_millis(500))
        .expect("ordinary RPC completes while Control seal/write is in flight");
    control1_done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("first Control producer completes");
    control2_done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("second Control producer completes behind the ordered lock");
    control1.join().expect("control1");
    control2.join().expect("control2");
    rpc.join().expect("rpc");

    let entries = log.lock().unwrap().clone();
    assert_eq!(entries.len(), 6, "all events recorded: {entries:?}");
    assert_eq!(entries.iter().filter(|entry| **entry == "rpc_begin").count(), 1);
    assert_eq!(entries.iter().filter(|entry| **entry == "rpc_end").count(), 1);
    let control_entries: Vec<&str> =
        entries.iter().copied().filter(|entry| !entry.starts_with("rpc")).collect();
    assert_eq!(control_entries.len(), 4, "two serialized seal/write pairs: {control_entries:?}");
    for pair in control_entries.chunks_exact(2) {
        match pair {
            ["seal1", "write1"] | ["seal2", "write2"] => {}
            other => panic!("interleaved Control pair: {other:?}"),
        }
    }
}

#[test]
fn idle_wake_coalesces_and_never_loses_a_wakeup() {
    let wake = IdleWake::new();
    assert!(!wake.is_pending());
    assert!(!wake.take());
    assert!(wake.notify(), "first notify transitions clear -> pending");
    assert!(wake.is_pending());
    assert!(!wake.notify(), "second notify coalesces");
    assert!(wake.take(), "take consumes the pending wakeup");
    assert!(!wake.is_pending());
    assert!(!wake.take());
    wake.notify();
    wake.clear();
    assert!(!wake.is_pending());

    let wake = Arc::new(IdleWake::new());
    let queued = Arc::new(AtomicUsize::new(0));
    let consumed = Arc::new(AtomicUsize::new(0));
    let (done_tx, done_rx) = mpsc::channel();
    const ITEMS: usize = 1_000;

    let consumer = {
        let wake = Arc::clone(&wake);
        let queued = Arc::clone(&queued);
        let consumed = Arc::clone(&consumed);
        thread::spawn(move || {
            while consumed.load(Ordering::Acquire) < ITEMS {
                if wake.take() {
                    let batch = queued.swap(0, Ordering::AcqRel);
                    consumed.fetch_add(batch, Ordering::AcqRel);
                } else {
                    thread::yield_now();
                }
            }
            done_tx.send(()).unwrap();
        })
    };
    for _ in 0..ITEMS {
        queued.fetch_add(1, Ordering::AcqRel);
        wake.notify();
        if consumed.load(Ordering::Relaxed) % 97 == 0 {
            thread::yield_now();
        }
    }
    done_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("idle pump drains all queued work");
    consumer.join().expect("consumer");
    assert_eq!(consumed.load(Ordering::Acquire), ITEMS);
}
