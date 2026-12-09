//! The family's thread table, run on the host (plan 09-13, STD-07).
//!
//! `family.rs` is compiled into `std` for r9 only: the pids of the
//! `std::thread`s that live in an image, so that the image's exit can end
//! them — a thread a full table refuses, or a leave counted twice, is a
//! thread the exit misses, or a count that says a family has a thread
//! when it has none.  So the file is compiled here too, by path — the way
//! `futex_waiters` compiles `waiters.rs` — with `std`'s `crate::sync`
//! answered by the one module below.  The table is plain memory; the host
//! needs nothing else of r9.
//!
//! Every check is against what `rt` and `os` ask of the table: a slot is
//! taken before a fork and named after it, a thread leaves once however
//! many take its leave, the exit is shown the others alone, a table full
//! of the gone lets them out, and a forked child's copy holds nothing.
//!
//! Run with `cargo test -p xtask --test family_threads`.

mod sync {
    pub mod atomic {
        pub use std::sync::atomic::*;
    }
}

#[path = "../../sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/family.rs"]
mod family;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier};

use family::{Family, any, clear, evict, fill, holds, leave, others, release, reserve};

/// The pids `family.others` shows a caller that is none of them.
fn shown(family: &Family, own: u32) -> Vec<u32> {
    let mut named = Vec::new();
    family.others(own, &mut |pid| named.push(pid));
    named
}

#[test]
fn a_thread_is_named_after_its_fork_and_leaves_once() {
    let family = Family::new();
    assert_eq!(family.in_use(), 0);
    let slot = family.reserve().expect("an empty table has a slot");
    assert_eq!(family.in_use(), 1, "a slot taken is in use before any pid");
    assert!(shown(&family, 0).is_empty(), "a slot taken is nobody's yet");

    family.fill(slot, 7);
    assert!(family.holds(7));
    assert_eq!(shown(&family, 0), vec![7]);
    assert!(!family.holds(0), "no process has the pid 0");

    // A thread that out-ran its own fork's return: no pid to leave by.
    family.leave(0);
    assert_eq!(family.in_use(), 1, "a pid not written yet leaves nothing");

    family.leave(7);
    assert!(!family.holds(7));
    assert_eq!(family.in_use(), 0);
    family.leave(7);
    assert_eq!(family.in_use(), 0, "a second leave of one thread counts nothing");
}

#[test]
fn a_failed_fork_gives_its_slot_back() {
    let family = Family::new();
    let slot = family.reserve().unwrap();
    family.release(slot);
    assert_eq!(family.in_use(), 0);
    family.release(slot);
    assert_eq!(family.in_use(), 0, "a release of a free slot counts nothing");
    assert_eq!(family.reserve().unwrap(), slot, "the table's first free slot is the same one");

    // A slot that names a thread is not a failed fork's to release.
    family.fill(slot, 9);
    family.release(slot);
    assert!(family.holds(9) && family.in_use() == 1, "a named thread keeps its slot");
}

#[test]
fn the_exit_is_shown_the_others_alone() {
    let family = Family::new();
    for pid in 10..=13u32 {
        let slot = family.reserve().unwrap();
        family.fill(slot, pid);
    }
    let taken = family.reserve().unwrap();
    assert_eq!(
        shown(&family, 11),
        vec![10, 12, 13],
        "the caller's own pid, and a slot not yet a pid, are not shown"
    );
    family.release(taken);
    assert_eq!(shown(&family, u32::MAX), vec![10, 11, 12, 13], "the taken slot is nobody's");
}

/// The image's own table, behind the wrappers `rt` and `os` call: the same
/// round on the one static a family shares in a guest.  Alone here — the
/// other checks drive instances of their own.
#[test]
fn the_images_own_table_answers_the_same() {
    assert!(!any(), "a fresh image has no thread");
    let slot = reserve().expect("the image's table is empty");
    assert!(any(), "a slot taken is a thread to the exit");
    fill(slot, 42);
    assert!(holds(42));
    let mut named = Vec::new();
    others(0, &mut |pid| named.push(pid));
    assert_eq!(named, vec![42]);
    evict(&mut |_| false);
    assert!(holds(42), "nothing gone, nothing let out");
    leave(42);
    assert!(!any());
    release(reserve().unwrap());
    assert!(!any());
    fill(reserve().unwrap(), 43);
    clear();
    assert!(!any() && !holds(43));
}

#[test]
fn a_full_table_lets_the_gone_out() {
    let family = Box::new(Family::new());
    let mut pids = 0u32;
    while let Some(slot) = family.reserve() {
        pids += 1;
        family.fill(slot, pids);
    }
    assert!(family.reserve().is_none(), "the table is full");
    assert_eq!(family.in_use(), pids as usize);

    family.evict(&mut |pid| pid % 2 == 0);
    let kept = pids as usize / 2;
    assert_eq!(family.in_use(), kept, "every even pid was let out");
    assert!(family.holds(1) && !family.holds(pids), "the odd stay, the even are gone");
    assert!(family.reserve().is_some(), "a slot is free again");
    assert_eq!(family.in_use(), kept + 1);
}

#[test]
fn a_forked_childs_copy_names_no_thread() {
    let family = Family::new();
    for pid in 1..=3u32 {
        let slot = family.reserve().unwrap();
        family.fill(slot, pid);
    }
    let _ = family.reserve().unwrap();
    assert_eq!(family.in_use(), 4);

    family.clear();
    assert_eq!(family.in_use(), 0);
    assert!(!family.holds(1) && !family.holds(2) && !family.holds(3));
    assert!(shown(&family, 0).is_empty());
}

#[test]
fn a_leave_taken_by_many_is_counted_once() {
    const TAKERS: usize = 8;
    let family = Arc::new(Family::new());
    let slot = family.reserve().unwrap();
    family.fill(slot, 5);
    let barrier = Arc::new(Barrier::new(TAKERS));
    let handles: Vec<_> = (0..TAKERS)
        .map(|_| {
            let family = family.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                family.leave(5);
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    assert!(!family.holds(5));
    assert_eq!(family.in_use(), 0, "one thread left, however many took the leave");
}

/// Eight threads, many rounds — under no lock, as in a guest: each takes a
/// slot (a fork that fails gives it back at once; one that answers names
/// its pid, is held, and is shown to an exit), and once every thread has
/// left, every thread reads the count at zero.  A slot lost on the way
/// would leave the count above zero, or a later round without a slot.
#[test]
fn no_slot_is_lost_when_threads_take_name_and_leave() {
    const THREADS: usize = 8;
    const ROUNDS: usize = 2_000;
    static NEXT_PID: AtomicUsize = AtomicUsize::new(1);

    let family = Arc::new(Family::new());
    let barrier = Arc::new(Barrier::new(THREADS));
    let handles: Vec<_> = (0..THREADS)
        .map(|thread| {
            let family = family.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                for round in 0..ROUNDS {
                    let slot =
                        family.reserve().expect("a slot: the table holds a family's threads");
                    if (thread + round) % 3 == 0 {
                        // The fork failed.
                        family.release(slot);
                    } else {
                        let pid = NEXT_PID.fetch_add(1, Ordering::Relaxed) as u32;
                        family.fill(slot, pid);
                        assert!(family.holds(pid), "thread {pid} is the family's");
                        let mut shown_own = false;
                        family.others(0, &mut |other| shown_own |= other == pid);
                        assert!(shown_own, "an exit would not have been shown thread {pid}");
                        family.leave(pid);
                    }
                    barrier.wait();
                    assert_eq!(family.in_use(), 0, "round {round}: a slot stayed in use");
                    // No thread takes a slot of the next round before every
                    // thread has read the count.
                    barrier.wait();
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    assert!(shown(&family, 0).is_empty());
}
