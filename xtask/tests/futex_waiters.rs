//! The r9 futex's waiter queue, run on the host (plan 09-09, STD-04).
//!
//! `waiters.rs` is compiled into `std` for r9 only, where its one consumer
//! parks threads in a kernel — and a queue that drops a waiter is a hang
//! there, nothing more.  On 2026-12-04 `synctest`'s RwLock leg hung in
//! most guests, and what showed why was a read of the table through a
//! stuck thread's page tables: empty, under four threads parked in the
//! kernel on tags no waker could reach.  So the file is compiled here
//! too, by path — the way the raw examples compile `raw.rs` — with
//! `std`'s `crate::boxed` answered by the one module below.  The queue is
//! plain memory under its caller's lock; the host needs nothing else of
//! r9.
//!
//! Every check is against what `futex` asks of the queue: a wake takes
//! the first waiter nobody picked, a waiter leaves with its own node, and
//! nobody else's leaves with it.
//!
//! Run with `cargo test -p xtask --test futex_waiters`.

mod boxed {
    pub use std::boxed::Box;
}

#[path = "../../sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/waiters.rs"]
mod waiters;

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};

use waiters::{Entry, Park, Table, Waiter};

/// A futex's address, as `futex` keys the table: three of them.
const STATE: usize = 0x1000;
const NOTIFY: usize = 0x1004;
const OTHER: usize = 0x1008;
const ADDRS: [usize; 3] = [STATE, NOTIFY, OTHER];

/// `futex_wake`'s cut: every tag.
const EVERY: usize = usize::MAX;

/// Queue the waiter `tag` on `addr` the way `futex::queue` does when it
/// brings an entry along.
fn queued(table: &mut Table, addr: usize, tag: usize) {
    let waiter = Waiter::new(tag, Park::Rendezvous);
    let spare = Entry::new(addr);
    assert!(table.queue(addr, waiter, Some(spare)).is_ok(), "the waiter went with an entry");
}

/// The tag `pick` takes, or `None`.
fn woken(table: &mut Table, addr: usize, before: usize) -> Option<usize> {
    table.pick(addr, before).map(|picked| picked.tag)
}

#[test]
fn a_woken_waiter_leaves_the_rest_of_its_queue() {
    let mut table = Table::new();
    queued(&mut table, STATE, 1);
    queued(&mut table, STATE, 2);
    queued(&mut table, STATE, 3);

    // The first waiter is woken, and its waiter has its node back.
    assert_eq!(woken(&mut table, STATE, EVERY), Some(1));
    drop(table.take(STATE, 1));

    // Those queued behind it are still there, in their order.  (Until
    // 2026-12-04 the node took them with it.)
    assert_eq!(woken(&mut table, STATE, EVERY), Some(2));
    assert_eq!(woken(&mut table, STATE, EVERY), Some(3));
    assert_eq!(woken(&mut table, STATE, EVERY), None);
}

#[test]
fn a_waiter_leaving_unwoken_leaves_the_rest_of_its_queue() {
    let mut table = Table::new();
    queued(&mut table, STATE, 1);
    queued(&mut table, STATE, 2);
    queued(&mut table, STATE, 3);

    // The futex changed under nobody: the first waiter leaves.
    assert_eq!(table.state(STATE, 1), Some((false, false)));
    drop(table.take(STATE, 1));

    assert_eq!(woken(&mut table, STATE, EVERY), Some(2));
    assert_eq!(woken(&mut table, STATE, EVERY), Some(3));
    assert_eq!(woken(&mut table, STATE, EVERY), None);
}

#[test]
fn an_emptied_entry_leaves_the_entries_after_it() {
    let mut table = Table::new();
    queued(&mut table, NOTIFY, 1);
    queued(&mut table, STATE, 2);
    queued(&mut table, OTHER, 3);

    // NOTIFY's last waiter is woken and has its node: its entry goes.
    assert_eq!(woken(&mut table, NOTIFY, EVERY), Some(1));
    drop(table.take(NOTIFY, 1));
    assert!(!table.has(NOTIFY));

    // The entries behind it, and what waits in them.  (Until 2026-12-04
    // the entry took them with it.)
    assert!(table.has(STATE));
    assert!(table.has(OTHER));
    assert_eq!(woken(&mut table, STATE, EVERY), Some(2));
    assert_eq!(woken(&mut table, OTHER, EVERY), Some(3));
}

#[test]
fn a_wake_takes_the_first_nobody_picked_and_only_below_its_cut() {
    let mut table = Table::new();
    for tag in 1..=4 {
        queued(&mut table, STATE, tag);
    }
    queued(&mut table, NOTIFY, 5);

    // `futex_wake_all` as the RwLock's readers see it: one cut, taken at
    // the call, and every waiter below it — each once.
    assert_eq!(woken(&mut table, STATE, 3), Some(1));
    assert_eq!(woken(&mut table, STATE, 3), Some(2));
    assert_eq!(woken(&mut table, STATE, 3), None, "a tag at the cut is a later call's");
    assert_eq!(woken(&mut table, STATE, 3), None, "a picked waiter is not taken twice");
    assert_eq!(woken(&mut table, STATE, EVERY), Some(3));
    assert_eq!(woken(&mut table, STATE, EVERY), Some(4));
    assert_eq!(woken(&mut table, STATE, EVERY), None);
    // Another futex is another queue.
    assert_eq!(woken(&mut table, NOTIFY, EVERY), Some(5));
}

#[test]
fn a_timed_waiter_is_woken_by_its_note() {
    let mut table = Table::new();
    // A waiter whose process is not known yet: no note can reach it.
    let early = Waiter::new(1, Park::Note { pid: 0, posted: false });
    let spare = Entry::new(STATE);
    assert!(table.queue(STATE, early, Some(spare)).is_ok());
    let waiter = Waiter::new(2, Park::Note { pid: 42, posted: false });
    assert!(table.queue(STATE, waiter, None).is_ok());
    let plain = Waiter::new(3, Park::Rendezvous);
    assert!(table.queue(STATE, plain, None).is_ok());

    // The wake passes the first over and comes for the second, as a note.
    let picked = table.pick(STATE, EVERY).expect("a waiter");
    assert_eq!(picked.tag, 2);
    assert_eq!(picked.timed, Some(42));
    assert_eq!(table.state(STATE, 2), Some((true, false)));

    // The waker's word: the note is out.  A rendezvous waiter has none.
    table.posted(STATE, 2);
    assert_eq!(table.state(STATE, 2), Some((true, true)));
    assert_eq!(table.state(STATE, 3), Some((false, false)));
    assert_eq!(table.state(STATE, 1), Some((false, false)));
    assert_eq!(table.state(STATE, 99), None, "a tag never queued");

    // A rendezvous one behind a timed one wakes by rendezvous.
    let picked = table.pick(STATE, EVERY).expect("the third");
    assert_eq!((picked.tag, picked.timed), (3, None));
    // The first stays for its own deadline.
    assert_eq!(woken(&mut table, STATE, EVERY), None);
    assert_eq!(table.state(STATE, 1), Some((false, false)));
}

#[test]
fn a_waiter_without_an_entry_and_no_spare_goes_back() {
    let mut table = Table::new();
    let waiter = Waiter::new(1, Park::Rendezvous);
    assert!(table.queue(STATE, waiter, None).is_err(), "no entry, no spare: the waiter goes back");
    assert!(!table.has(STATE));
    assert_eq!(woken(&mut table, STATE, EVERY), None);
}

/// Eight threads, many rounds: each queues, every queued waiter is
/// woken, then each leaves with its own node — under one lock, as
/// `futex` holds it.  With the queue as it stood on 2026-12-04 the
/// first to leave on an address took the others' nodes with it, and
/// their `take` answered `None` here where in the guest they slept on.
#[test]
fn no_waiter_is_lost_when_eight_threads_queue_wake_and_leave() {
    const THREADS: usize = 8;
    const ROUNDS: usize = 40;
    const PER_ROUND: usize = 50;

    let table = Arc::new(Mutex::new(Table::new()));
    static NEXT_TAG: AtomicUsize = AtomicUsize::new(1);
    let woken_tags = Arc::new(Mutex::new(HashSet::new()));
    let barrier = Arc::new(Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|_| {
            let table = table.clone();
            let woken_tags = woken_tags.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                for _ in 0..ROUNDS {
                    // Queue: every thread's waiters, over three futexes.
                    let mine: Vec<(usize, usize)> = (0..PER_ROUND)
                        .map(|_| {
                            let tag = NEXT_TAG.fetch_add(1, Ordering::Relaxed);
                            let addr = ADDRS[tag % ADDRS.len()];
                            let mut table = table.lock().unwrap();
                            queued(&mut table, addr, tag);
                            (addr, tag)
                        })
                        .collect();
                    barrier.wait();

                    // Wake all: one cut for all, as `futex_wake_all` takes it.
                    loop {
                        let before = NEXT_TAG.load(Ordering::Relaxed);
                        let mut any = false;
                        for addr in ADDRS {
                            let tag = woken(&mut table.lock().unwrap(), addr, before);
                            if let Some(tag) = tag {
                                assert!(
                                    woken_tags.lock().unwrap().insert(tag),
                                    "waiter {tag} woken twice"
                                );
                                any = true;
                            }
                        }
                        if !any {
                            break;
                        }
                    }
                    barrier.wait();

                    // Leave: each with its own node, as a woken waiter does.
                    for (addr, tag) in mine {
                        let mut table = table.lock().unwrap();
                        assert!(
                            table.take(addr, tag).is_some(),
                            "waiter {tag} has no node to leave with"
                        );
                    }
                    barrier.wait();
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }

    assert_eq!(woken_tags.lock().unwrap().len(), THREADS * ROUNDS * PER_ROUND);
    let mut table = table.lock().unwrap();
    for addr in ADDRS {
        assert!(!table.has(addr), "an entry stayed for {addr:#x}");
        assert_eq!(woken(&mut table, addr, EVERY), None);
    }
}
