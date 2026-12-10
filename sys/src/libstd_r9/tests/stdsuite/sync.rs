//! `std::sync`: upstream's futex-shaped locks over the kernel's rendezvous
//! (plan 09-09).  What a program asks of each, under contention.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Barrier, Condvar, Mutex, Once, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use crate::support;

/// Threads in the contended tests, and what each does: enough to meet the
/// others, few enough for the kernel's table under TCG.
const THREADS: u32 = 4;
const ROUNDS: u32 = 200;

/// A channel hands its values over in order, and says it is closed once
/// every sender is gone.
#[test]
fn a_channel_hands_its_values_over_in_order_and_says_closed_at_the_end() {
    let (tx, rx) = mpsc::channel();
    tx.send(1).unwrap();
    tx.send(2).unwrap();
    drop(tx);
    assert_eq!(rx.try_iter().collect::<Vec<_>>(), [1, 2]);
    assert!(matches!(rx.recv(), Err(mpsc::RecvError)), "the channel is closed");
}

/// A sender whose receiver is gone is refused.
#[test]
fn a_sender_whose_receiver_is_gone_is_refused() {
    let (tx, rx) = mpsc::channel::<u8>();
    drop(rx);
    assert!(matches!(tx.send(1), Err(_)));
}

/// A rendezvous channel of zero hands over at the meeting: the send
/// returns when the receive has taken it.
#[test]
fn a_sync_channel_of_zero_hands_over_at_the_meeting() {
    let (tx, rx) = mpsc::sync_channel::<u32>(0);
    let sender = thread::spawn(move || tx.send(7).unwrap());
    assert_eq!(rx.recv().unwrap(), 7);
    sender.join().unwrap();
}

/// A thread that tells its pid and then runs `act`: the pid is what the
/// kernel is asked about while the thread is parked (`support::wait_blocked`).
fn telling<T: Send + 'static>(
    act: impl FnOnce() -> T + Send + 'static,
) -> (mpsc::Receiver<u32>, thread::JoinHandle<T>) {
    let (tell, told) = mpsc::channel();
    let handle = thread::spawn(move || {
        tell.send(std::process::id()).unwrap();
        act()
    });
    (told, handle)
}

/// The side that parks first offers the channel its packet, and the side
/// that comes later reaches into it.  Upstream keeps the packet on the
/// parked side's stack, and on r9 a thread maps its own stack and its
/// spawner's, not another thread's — so until plan 09-13 moved the packet
/// into the heap (the overlay's edits to `sync/mpmc/zero.rs`) this receive
/// was a fault: the sender is parked in its send when it comes.
#[test]
fn a_zero_channel_hands_over_from_a_sender_parked_in_its_send() {
    let (tx, rx) = mpsc::sync_channel::<u32>(0);
    let (told, sender) = telling(move || tx.send(7).unwrap());
    support::wait_blocked(told.recv().unwrap());
    assert_eq!(rx.recv().unwrap(), 7);
    sender.join().unwrap();
}

/// The other way: a receive parked in the kernel when its spawner sends.
#[test]
fn a_zero_channel_hands_over_to_a_receiver_parked_in_its_recv() {
    let (tx, rx) = mpsc::sync_channel::<u32>(0);
    let (told, receiver) = telling(move || rx.recv().unwrap());
    support::wait_blocked(told.recv().unwrap());
    tx.send(9).unwrap();
    assert_eq!(receiver.join().unwrap(), 9);
}

/// Two threads of one spawner: neither maps the other's stack.  A
/// regression here is a sender woken by a hand-over that never came, so
/// the join is waited for with a bound.
#[test]
fn a_zero_channel_hands_over_between_sibling_threads() {
    let (tx, rx) = mpsc::sync_channel::<u32>(0);
    let (told, sender) = telling(move || tx.send(11).unwrap());
    support::wait_blocked(told.recv().unwrap());
    let receiver = thread::spawn(move || rx.recv_timeout(support::ANSWER).unwrap());
    assert_eq!(receiver.join().unwrap(), 11);
    let start = Instant::now();
    while !sender.is_finished() {
        assert!(start.elapsed() < support::ANSWER, "the sender never came back from its send");
        thread::yield_now();
    }
    sender.join().unwrap();
}

/// A timed receive on a channel nobody sends to ends in its timeout — the
/// packet of a parked wait is let go when the wait ends — and the channel
/// is whole after.
#[test]
fn a_zero_channel_s_timed_receive_times_out_and_it_is_whole_after() {
    let (tx, rx) = mpsc::sync_channel::<u32>(0);
    let asked = Duration::from_millis(40);
    let start = Instant::now();
    let answered = rx.recv_timeout(asked);
    assert!(matches!(answered, Err(mpsc::RecvTimeoutError::Timeout)), "{answered:?}");
    let waited = start.elapsed();
    assert!(waited >= asked - support::TICK, "the wait lasted {waited:?}");
    assert!(waited < asked + Duration::from_secs(5), "the wait lasted {waited:?}");
    // Whole after: a hand-over, the sender parked first.
    let (told, sender) = telling(move || tx.send(2).unwrap());
    support::wait_blocked(told.recv().unwrap());
    assert_eq!(rx.recv().unwrap(), 2);
    sender.join().unwrap();
}

/// A side parked in the channel is answered when the other side is
/// dropped: `SendError` and `RecvError`, the message given back.
#[test]
fn a_side_parked_in_a_zero_channel_is_answered_when_the_other_is_dropped() {
    let (tx, rx) = mpsc::sync_channel::<u32>(0);
    let (told, sender) = telling(move || tx.send(3));
    support::wait_blocked(told.recv().unwrap());
    drop(rx);
    assert!(matches!(sender.join().unwrap(), Err(mpsc::SendError(3))), "the parked send's answer");
    let (tx, rx) = mpsc::sync_channel::<u32>(0);
    let (told, receiver) = telling(move || rx.recv());
    support::wait_blocked(told.recv().unwrap());
    drop(tx);
    assert!(
        matches!(receiver.join().unwrap(), Err(mpsc::RecvError)),
        "the parked receive's answer"
    );
}

/// Three senders around one receiver thread, sixty-four hand-overs each:
/// whichever side is there first, every message arrives once.
#[test]
fn a_zero_channel_hands_over_among_three_senders_and_a_receiver() {
    const SENDERS: u32 = 3;
    const MESSAGES: u32 = 64;
    let (tx, rx) = mpsc::sync_channel::<u32>(0);
    let (told, receiver) = telling(move || {
        let mut sum = 0;
        for _ in 0..SENDERS * MESSAGES {
            sum += rx.recv().unwrap();
        }
        sum
    });
    support::wait_blocked(told.recv().unwrap());
    let senders: Vec<_> = (0..SENDERS)
        .map(|sender| {
            let tx = tx.clone();
            thread::spawn(move || {
                for message in 0..MESSAGES {
                    tx.send(sender * MESSAGES + message).unwrap();
                }
            })
        })
        .collect();
    let start = Instant::now();
    while !receiver.is_finished() {
        assert!(start.elapsed() < support::SPIN, "the receiver never took every message");
        thread::yield_now();
    }
    assert_eq!(receiver.join().unwrap(), (0..SENDERS * MESSAGES).sum());
    for sender in senders {
        sender.join().unwrap();
    }
}

/// A thread that panics after its send is an `Err` to its joiner, the
/// shape of upstream's `oneshot` tests (a value handed over, then a death).
#[test]
fn a_thread_that_panics_after_its_send_is_an_err_to_its_joiner() {
    let (tx, rx) = mpsc::channel::<()>();
    let sender = thread::spawn(move || {
        tx.send(()).unwrap();
        panic!("the suite's thread, panicking on purpose");
    });
    rx.recv().unwrap();
    assert!(sender.join().is_err(), "the join said Ok of a thread that panicked");
}

/// A timed receive ends in a timeout while a sender lives — within a
/// tick of what was asked (the kernel's sleep: `thread`'s pin says how
/// early one may end).
#[test]
fn recv_timeout_ends_in_timeout_while_the_sender_lives() {
    let (tx, rx) = mpsc::channel::<u8>();
    let asked = Duration::from_millis(40);
    let start = Instant::now();
    let answered = rx.recv_timeout(asked);
    drop(tx);
    assert!(matches!(answered, Err(mpsc::RecvTimeoutError::Timeout)), "{answered:?}");
    let waited = start.elapsed();
    assert!(waited >= asked - support::TICK, "the wait lasted {waited:?}");
    assert!(waited < asked + Duration::from_secs(5), "the wait lasted {waited:?}");
}

/// A mutex is one holder at a time: four threads, two hundred critical
/// sections each, and the count is the sum.
#[test]
fn a_mutex_is_one_holder_at_a_time() {
    let count = Arc::new(Mutex::new(0u32));
    let threads: Vec<_> = (0..THREADS)
        .map(|_| {
            let count = Arc::clone(&count);
            thread::spawn(move || {
                for _ in 0..ROUNDS {
                    *count.lock().unwrap() += 1;
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(*count.lock().unwrap(), THREADS * ROUNDS);
}

/// `try_lock` is refused while another thread holds the mutex, and taken
/// once it does not.
#[test]
fn try_lock_is_refused_while_another_holds_the_mutex() {
    let lock = Arc::new(Mutex::new(()));
    let held = lock.lock().unwrap();
    let other = Arc::clone(&lock);
    assert!(
        thread::spawn(move || other.try_lock().is_err()).join().unwrap(),
        "try_lock took a held mutex"
    );
    drop(held);
    let other = Arc::clone(&lock);
    assert!(
        thread::spawn(move || other.try_lock().is_ok()).join().unwrap(),
        "try_lock was refused a free mutex"
    );
}

/// A read lock admits a second reader and refuses the writer; a write
/// lock refuses a reader.
#[test]
fn a_rwlock_admits_two_readers_together_and_a_writer_alone() {
    let rw = RwLock::new(0u32);
    let first = rw.read().unwrap();
    assert!(rw.try_read().is_ok(), "a second reader was refused");
    assert!(rw.try_write().is_err(), "a writer was admitted beside a reader");
    drop(first);
    let sole = rw.write().unwrap();
    assert!(rw.try_read().is_err(), "a reader was admitted beside the writer");
    drop(sole);
    assert!(rw.try_write().is_ok(), "a free lock refused a writer");
}

/// A condition variable wakes its waiter, and the waiter sees what
/// changed.
#[test]
fn a_condvar_wakes_its_waiter_with_what_changed() {
    let pair = Arc::new((Mutex::new(false), Condvar::new()));
    let theirs = Arc::clone(&pair);
    let waiter = thread::spawn(move || {
        let (lock, changed) = &*theirs;
        let mut ready = lock.lock().unwrap();
        while !*ready {
            ready = changed.wait(ready).unwrap();
        }
        *ready
    });
    let (lock, changed) = &*pair;
    thread::sleep(Duration::from_millis(20));
    *lock.lock().unwrap() = true;
    changed.notify_one();
    assert!(waiter.join().unwrap(), "the waiter woke before the change");
}

/// `Once` runs its closure once, however many threads race to it.
#[test]
fn a_once_runs_once_however_many_threads_race() {
    static ONCE: Once = Once::new();
    static RUNS: AtomicU32 = AtomicU32::new(0);
    let threads: Vec<_> = (0..THREADS)
        .map(|_| {
            thread::spawn(|| {
                ONCE.call_once(|| {
                    RUNS.fetch_add(1, Ordering::SeqCst);
                })
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(RUNS.load(Ordering::SeqCst), 1);
}

/// A barrier of two holds one thread until the other arrives.
#[test]
fn a_barrier_holds_two_until_both_arrive() {
    let barrier = Arc::new(Barrier::new(2));
    let theirs = Arc::clone(&barrier);
    let first = thread::spawn(move || theirs.wait());
    let second = barrier.wait();
    assert!(
        first.join().unwrap().is_leader() != second.is_leader(),
        "neither or both was the leader"
    );
}

/// What the kernel keeps as it has it, pinned (plan 09-13's record): a
/// timed park is a `sleep(2)` its waker ends with a note, and a sleep is
/// counted in ticks from the one running — so the park may end as much as
/// a tick EARLY (measured: 20 ms asked, 11.2 ms).  The bound here is the
/// kernel's own (`thread`'s sleep pin says the arithmetic).
#[test]
fn limit_a_timed_park_ends_no_earlier_than_one_tick_before_what_was_asked() {
    let asked = Duration::from_millis(20);
    let start = Instant::now();
    thread::park_timeout(asked);
    let parked = start.elapsed();
    assert!(parked >= asked - support::TICK, "the park lasted {parked:?}");
    assert!(parked < asked + Duration::from_secs(5), "the park lasted {parked:?}");
}

/// Atomics are one operation under contention: four threads adding, and
/// the sum is exact.
#[test]
fn atomics_sum_right_under_contention() {
    static SUM: AtomicU32 = AtomicU32::new(0);
    let threads: Vec<_> = (0..THREADS)
        .map(|_| {
            thread::spawn(|| {
                for _ in 0..ROUNDS {
                    SUM.fetch_add(1, Ordering::SeqCst);
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    assert_eq!(SUM.load(Ordering::SeqCst), THREADS * ROUNDS);
}

/// The profile aborts, and on r9 a thread that panics dies alone: no
/// destructor is run to poison a lock with, so a mutex the thread had
/// released is the next holder's, `Ok` — where upstream's unwind would
/// have poisoned it.
#[test]
fn no_lock_is_poisoned_the_profile_aborts_and_a_thread_dies_alone() {
    let lock = Arc::new(Mutex::new(()));
    let theirs = Arc::clone(&lock);
    let panicker = thread::spawn(move || {
        drop(theirs.lock().unwrap());
        panic!("the suite's thread, panicking on purpose");
    });
    assert!(panicker.join().is_err(), "the join said Ok of a thread that panicked");
    assert!(lock.lock().is_ok(), "the mutex was poisoned");
}

/// A waiter nobody wakes is found by the suite as a failure of its own:
/// this test's channel is answered by a thread after a sleep, through the
/// parker's queue (`pal/r9/waiters.rs`).
#[test]
fn a_thread_blocked_in_recv_is_woken_by_its_sender() {
    let (tx, rx) = mpsc::channel::<u32>();
    let receiver = thread::spawn(move || rx.recv().unwrap());
    thread::sleep(Duration::from_millis(20));
    tx.send(5).unwrap();
    let start = Instant::now();
    while !receiver.is_finished() {
        assert!(start.elapsed() < support::SPIN, "the receiver never woke");
        thread::yield_now();
    }
    assert_eq!(receiver.join().unwrap(), 5);
}
