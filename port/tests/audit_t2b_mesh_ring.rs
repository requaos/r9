//! W2-T2B audit tests for `port::ring` (`MappedRing` flags, 32-bit header geometry, and `unhold`).

use std::sync::{Mutex, MutexGuard, Once};

use port::attach::{RingHooks, RingKernelHooks, SharedId};
use port::ring::{
    MappedRing, RingDesc, RingError, RingShared, OP_WRITE, RING_ENABLED, RING_HUNGUP,
};

fn ring_guard() -> MutexGuard<'static, ()> {
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        port::attach::set_ring_kernel_hooks(RingKernelHooks {
            read: word_read,
            write: word_write,
        });
    });
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poison| poison.into_inner())
}

static WORDS: Mutex<Vec<(SharedId, Vec<u32>)>> = Mutex::new(Vec::new());
static RELEASED: Mutex<Vec<SharedId>> = Mutex::new(Vec::new());

fn word_read(id: SharedId, index: usize) -> Option<u32> {
    let guard = WORDS.lock().unwrap_or_else(|p| p.into_inner());
    let (_, words) = guard.iter().find(|(k, _)| *k == id)?;
    Some(words.get(index).copied().unwrap_or(0))
}

fn word_write(id: SharedId, index: usize, value: u32) {
    let mut guard = WORDS.lock().unwrap_or_else(|p| p.into_inner());
    let (_, words) = match guard.iter_mut().find(|(k, _)| *k == id) {
        Some(slot) => slot,
        None => {
            guard.push((id, Vec::new()));
            guard.last_mut().unwrap()
        }
    };
    if words.len() <= index {
        words.resize(index + 1, 0);
    }
    words[index] = value;
}

fn record_release(id: SharedId) {
    RELEASED.lock().unwrap_or_else(|p| p.into_inner()).push(id);
}

#[test]
fn mapped_ring_submit_enforces_hungup_and_enabled_flags() {
    let _g = ring_guard();
    let id = SharedId { slot: 91, generation: 1 };
    let ring = MappedRing::attach(id, 4, 4096).expect("attach mapped ring");

    ring.set_flags(RING_ENABLED | RING_HUNGUP);
    assert_eq!(
        ring.submit(RingDesc::request(OP_WRITE, 0, 2, 1), b"hi"),
        Err(RingError::Hungup),
        "MappedRing::submit must reject submissions after RING_HUNGUP"
    );

    ring.set_flags(0);
    assert_eq!(
        ring.submit(RingDesc::request(OP_WRITE, 0, 2, 2), b"hi"),
        Err(RingError::Invalid),
        "MappedRing::submit must reject submissions when RING_ENABLED is clear"
    );
}

#[test]
fn ring_rejects_arena_geometry_overflowing_u32_header_words() {
    let _g = ring_guard();
    let id = SharedId { slot: 92, generation: 1 };

    // 4 GiB `data_len` is a multiple of 4096, but truncates to 0 when cast to `u32`
    // in header word 6 (`data_len as u32`) and overflows `data_off + data_len` in u32.
    assert!(
        MappedRing::attach(id, 4, 1usize << 32).is_err(),
        "MappedRing::attach must reject >= 4 GiB arena that truncates u32 header fields"
    );
    assert!(
        RingShared::new(4, 1usize << 32).is_err(),
        "RingShared::new must reject >= 4 GiB arena that truncates u32 header fields"
    );
}

#[test]
fn ring_hold_and_release_lifecycle_allows_retiring_held_segment() {
    let _g = ring_guard();
    RELEASED.lock().unwrap_or_else(|p| p.into_inner()).clear();
    port::attach::set_ring_hooks_for_test(RingHooks {
        create: || Ok(SharedId { slot: 93, generation: 5 }),
        alive: |_| true,
        release: record_release,
    });
    let id = SharedId { slot: 93, generation: 5 };
    port::ring::hold(id);
    assert!(port::ring::held(id));

    // While held by kernel consumer, `release_ring` defers freeing.
    port::attach::release_ring(id);
    assert!(RELEASED.lock().unwrap().is_empty());

    // Once unheld by the retired ring worker, `release_ring` frees the segment.
    port::ring::unhold(id);
    assert!(!port::ring::held(id));
    port::attach::release_ring(id);
    assert_eq!(*RELEASED.lock().unwrap(), vec![id]);
}
