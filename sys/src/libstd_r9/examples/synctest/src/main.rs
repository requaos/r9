//! `synctest` — `std::sync` on rendezvous (plan 09-09, STD-04), the std
//! gate's sync leg.
//!
//! Every check is a step in one sequence and names itself:
//! `synctest: ok <name>`.  The first failure ends the program —
//! `synctest: FAIL <name>: <what>`, exit 1 — and `synctest: PASS <n>
//! checks` is the last line.  The gate requires that line with its count,
//! so a check that did not run cannot pass unseen.
//!
//! What is checked: that the primitives park in the kernel and wake, and
//! that nothing is lost when threads contend.
//!
//!   * the uncontended path: a Mutex locks and unlocks, a RwLock reads
//!     and writes, a Once runs once;
//!   * contention: eight threads raise one counter under one Mutex, ten
//!     thousand times each — the count is eighty thousand;
//!   * a Condvar: a waiter woken by a notify, a wait that times out, and
//!     a timed wait a notify answers (the wake note's path);
//!   * a RwLock under eight readers and two writers: every write lands,
//!     and no reader ever sees the value half written;
//!   * a Once eight threads call: the body runs once;
//!   * a channel: eight threads send, the receiver gets every value; an
//!     empty open channel answers `Empty`, a closed one `Disconnected`;
//!     a timed receive — the clock is plan 09-10's — answers `Timeout` on
//!     an empty channel, is answered by a value, and answers
//!     `Disconnected` on a closed one;
//!   * park and unpark between the main thread and a thread.
//!
//! Threads print nothing until this plan's locks are in: the standard
//! output has a lock of its own, and two threads there would meet on it
//! before their check.  A failure inside a thread comes back through its
//! join.
//!
//! No clock is read here: a timed wait is checked by its answer
//! (`timed_out`, `Timeout`), never by the time it took — that is
//! `timetest`'s (plan 09-10).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, Once, RwLock, mpsc};
use std::thread;
use std::time::Duration;

/// One check's outcome: `Err` is what the gate reads.
type R = Result<(), String>;

/// The threads a contended check runs.
const THREADS: usize = 8;

/// How many yields a wait for another thread may take before it is a
/// failure.
const YIELDS: usize = 20_000_000;

/// The three uncontended paths.
fn mutex_uncontended() -> R {
    let lock = Mutex::new(0u64);
    *lock.lock().map_err(|e| e.to_string())? += 1;
    match *lock.lock().map_err(|e| e.to_string())? {
        1 => Ok(()),
        got => Err(format!("the counter reads {got}")),
    }
}

fn rwlock_uncontended() -> R {
    let lock = RwLock::new(7u64);
    let first = *lock.read().map_err(|e| e.to_string())?;
    *lock.write().map_err(|e| e.to_string())? += 1;
    let second = *lock.read().map_err(|e| e.to_string())?;
    match (first, second) {
        (7, 8) => Ok(()),
        (a, b) => Err(format!("the value reads {a}, then {b}")),
    }
}

fn once_uncontended() -> R {
    static ONCE: Once = Once::new();
    static RUNS: AtomicUsize = AtomicUsize::new(0);
    ONCE.call_once(|| {
        RUNS.fetch_add(1, Ordering::Relaxed);
    });
    ONCE.call_once(|| {
        RUNS.fetch_add(1, Ordering::Relaxed);
    });
    match RUNS.load(Ordering::Relaxed) {
        1 => Ok(()),
        runs => Err(format!("the body ran {runs} times")),
    }
}

/// Eight threads under one Mutex: every raise lands.
fn mutex_contended() -> R {
    let counter = Arc::new(Mutex::new(0u64));
    let handles: Vec<_> = (0..THREADS)
        .map(|t| {
            let counter = counter.clone();
            thread::spawn(move || -> R {
                for _ in 0..10_000 {
                    *counter.lock().map_err(|e| format!("thread {t}: {e}"))? += 1;
                }
                Ok(())
            })
        })
        .collect();
    join_all(handles)?;
    let got = *counter.lock().map_err(|e| e.to_string())?;
    match got {
        80_000 => Ok(()),
        got => Err(format!("the counter reads {got}, want 80,000")),
    }
}

/// A thread's joins, each answer passed on.
fn join_all(handles: Vec<thread::JoinHandle<R>>) -> R {
    for handle in handles {
        handle.join().map_err(|_| "a thread died".to_string())??;
    }
    Ok(())
}

/// A waiter woken by a notify.
fn condvar_wake() -> R {
    let pair = Arc::new((Mutex::new(false), Condvar::new()));
    let ready = Arc::new(AtomicBool::new(false));
    let waiter = {
        let pair = pair.clone();
        let ready = ready.clone();
        thread::spawn(move || -> R {
            let (lock, cvar) = &*pair;
            let mut signalled = lock.lock().map_err(|e| e.to_string())?;
            ready.store(true, Ordering::Release);
            while !*signalled {
                signalled = cvar.wait(signalled).map_err(|e| e.to_string())?;
            }
            Ok(())
        })
    };
    let mut yields = 0;
    while !ready.load(Ordering::Acquire) {
        thread::yield_now();
        yields += 1;
        if yields > YIELDS {
            return Err("the waiter never took the lock".into());
        }
    }
    *pair.0.lock().map_err(|e| e.to_string())? = true;
    pair.1.notify_one();
    waiter.join().map_err(|_| "the waiter died".to_string())?
}

/// A wait nobody answers: it ends by its timeout.
fn condvar_timeout() -> R {
    let lock = Mutex::new(());
    let cvar = Condvar::new();
    let guard = lock.lock().map_err(|e| e.to_string())?;
    let (guard, result) =
        cvar.wait_timeout(guard, Duration::from_millis(20)).map_err(|e| e.to_string())?;
    let timed_out = result.timed_out();
    drop(guard);
    if timed_out { Ok(()) } else { Err("did not time out".into()) }
}

/// A timed wait that a notify answers: it comes back woken, not timed
/// out.  This is the wake note's path — a timed park is woken by a note,
/// and no other check posts one.
fn condvar_wake_timed() -> R {
    let pair = Arc::new((Mutex::new(false), Condvar::new()));
    let ready = Arc::new(AtomicBool::new(false));
    let waiter = {
        let pair = pair.clone();
        let ready = ready.clone();
        thread::spawn(move || -> R {
            let (lock, cvar) = &*pair;
            let signalled = lock.lock().map_err(|e| e.to_string())?;
            ready.store(true, Ordering::Release);
            // The lock is held from the flag to the wait, so the main
            // thread's notify cannot come before this wait.
            let (signalled, result) =
                cvar.wait_timeout(signalled, Duration::from_secs(2)).map_err(|e| e.to_string())?;
            if !*signalled {
                return Err("the wait came back before the notify".into());
            }
            if result.timed_out() {
                return Err("the wait timed out though it was notified".into());
            }
            Ok(())
        })
    };
    let mut yields = 0;
    while !ready.load(Ordering::Acquire) {
        thread::yield_now();
        yields += 1;
        if yields > YIELDS {
            return Err("the waiter never took the lock".into());
        }
    }
    *pair.0.lock().map_err(|e| e.to_string())? = true;
    pair.1.notify_one();
    waiter.join().map_err(|_| "the waiter died".to_string())?
}

/// Eight readers and two writers: every element of the table holds the
/// same number, always, and ends at the writers' count.
fn rwlock_contended() -> R {
    let table = Arc::new(RwLock::new(vec![0u64; 64]));
    let mut handles: Vec<thread::JoinHandle<R>> = Vec::new();
    for _ in 0..2 {
        let table = table.clone();
        handles.push(thread::spawn(move || -> R {
            for _ in 0..500 {
                let mut rows = table.write().map_err(|e| e.to_string())?;
                for row in rows.iter_mut() {
                    *row += 1;
                }
            }
            Ok(())
        }));
    }
    for t in 0..THREADS {
        let table = table.clone();
        handles.push(thread::spawn(move || -> R {
            for _ in 0..1_000 {
                let rows = table.read().map_err(|e| e.to_string())?;
                let first = rows[0];
                if rows.iter().any(|row| *row != first) {
                    return Err(format!("reader {t} saw the table half written"));
                }
                thread::yield_now();
            }
            Ok(())
        }));
    }
    join_all(handles)?;
    let rows = table.read().map_err(|e| e.to_string())?;
    match rows.first() {
        Some(1_000) if rows.iter().all(|row| *row == 1_000) => Ok(()),
        Some(row) => Err(format!("the table's first row reads {row}, want 1,000")),
        None => Err("the table is empty".into()),
    }
}

/// A Once eight threads call together: the body runs once.
fn once_contended() -> R {
    static ONCE: Once = Once::new();
    static RUNS: AtomicUsize = AtomicUsize::new(0);
    let came = Arc::new(AtomicUsize::new(0));
    let handles: Vec<_> = (0..THREADS)
        .map(|_| {
            let came = came.clone();
            thread::spawn(move || -> R {
                came.fetch_add(1, Ordering::AcqRel);
                let mut yields = 0;
                while came.load(Ordering::Acquire) < THREADS {
                    thread::yield_now();
                    yields += 1;
                    if yields > YIELDS {
                        return Err("the others never came".into());
                    }
                }
                ONCE.call_once(|| {
                    RUNS.fetch_add(1, Ordering::Relaxed);
                });
                Ok(())
            })
        })
        .collect();
    join_all(handles)?;
    match RUNS.load(Ordering::Relaxed) {
        1 => Ok(()),
        runs => Err(format!("the body ran {runs} times")),
    }
}

/// A channel: eight senders, every value once; an empty open channel
/// answers `Empty` and a closed one `Disconnected`.
fn mpsc_every_value_once() -> R {
    let (tx, rx) = mpsc::channel::<u64>();
    let handles: Vec<_> = (0..THREADS)
        .map(|t| {
            let tx = tx.clone();
            thread::spawn(move || -> R {
                for i in 0..500u64 {
                    tx.send(t as u64 * 1000 + i).map_err(|_| "the receiver is gone".to_string())?;
                }
                Ok(())
            })
        })
        .collect();
    // Every sender ends before the drain (the channel holds what it was
    // given), and `tx` stays: the channel is open.
    join_all(handles)?;
    let (mut count, mut sum) = (0u64, 0u64);
    while let Ok(value) = rx.try_recv() {
        count += 1;
        sum += value;
    }
    let want: u64 =
        (0..THREADS as u64).map(|t| (0..500u64).map(|i| t * 1000 + i).sum::<u64>()).sum();
    if count != 4_000 || sum != want {
        return Err(format!("{count} values, sum {sum}: want 4,000, {want}"));
    }
    match rx.try_recv() {
        Err(mpsc::TryRecvError::Empty) => {}
        Err(mpsc::TryRecvError::Disconnected) => {
            return Err("an empty open channel reported a disconnect".into());
        }
        Ok(value) => return Err(format!("an empty channel gave {value}")),
    }
    drop(tx);
    match rx.try_recv() {
        Err(mpsc::TryRecvError::Disconnected) => Ok(()),
        Ok(value) => Err(format!("a closed channel gave {value}")),
        Err(mpsc::TryRecvError::Empty) => Err("a closed channel reported itself open".to_string()),
    }
}

/// A channel's timed receive — the clock is plan 09-10's.  An empty open
/// channel answers `Timeout`, never `Disconnected`; a value sent while a
/// longer wait is on is received; and a channel that is closed and empty
/// answers `Disconnected`.  (How long each waited is `timetest`'s.)
fn mpsc_recv_timeout() -> R {
    let (tx, rx) = mpsc::channel::<u64>();
    match rx.recv_timeout(Duration::from_millis(50)) {
        Err(mpsc::RecvTimeoutError::Timeout) => {}
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            return Err("an empty open channel reported a disconnect".into());
        }
        Ok(value) => return Err(format!("an empty channel gave {value}")),
    }
    let sender = {
        let tx = tx.clone();
        thread::spawn(move || -> R {
            thread::sleep(Duration::from_millis(10));
            tx.send(7).map_err(|_| "the receiver is gone".to_string())
        })
    };
    match rx.recv_timeout(Duration::from_secs(2)) {
        Ok(7) => {}
        other => return Err(format!("a value sent 10 ms in answered {other:?}")),
    }
    sender.join().map_err(|_| "the sender died".to_string())??;
    drop(tx);
    match rx.recv_timeout(Duration::from_secs(2)) {
        Err(mpsc::RecvTimeoutError::Disconnected) => Ok(()),
        Err(mpsc::RecvTimeoutError::Timeout) => {
            Err("a closed empty channel waited its timeout out".to_string())
        }
        Ok(value) => Err(format!("a closed channel gave {value}")),
    }
}

/// The main thread unparks a thread that parked.
fn park_unpark() -> R {
    let parked = Arc::new(AtomicBool::new(false));
    let parker = {
        let parked = parked.clone();
        thread::spawn(move || -> R {
            parked.store(true, Ordering::Release);
            thread::park();
            Ok(())
        })
    };
    let mut yields = 0;
    while !parked.load(Ordering::Acquire) {
        thread::yield_now();
        yields += 1;
        if yields > YIELDS {
            return Err("the thread never reached its park".into());
        }
    }
    // A token posted before the park is kept: the park does not wait.
    parker.thread().unpark();
    parker.join().map_err(|_| "the parked thread died".to_string())?
}

fn main() {
    println!("synctest: {THREADS} threads, one family");
    let checks: [(&str, fn() -> R); 12] = [
        ("mutex-uncontended", mutex_uncontended),
        ("rwlock-uncontended", rwlock_uncontended),
        ("once-uncontended", once_uncontended),
        ("mutex-contended", mutex_contended),
        ("condvar-wake", condvar_wake),
        ("condvar-timeout", condvar_timeout),
        ("condvar-wake-timed", condvar_wake_timed),
        ("rwlock-contended", rwlock_contended),
        ("once-contended", once_contended),
        ("mpsc", mpsc_every_value_once),
        ("mpsc-recv-timeout", mpsc_recv_timeout),
        ("park-unpark", park_unpark),
    ];
    for (name, check) in checks {
        match check() {
            Ok(()) => println!("synctest: ok {name}"),
            Err(what) => {
                println!("synctest: FAIL {name}: {what}");
                std::process::exit(1);
            }
        }
    }
    println!("synctest: PASS {} checks", checks.len());
}
