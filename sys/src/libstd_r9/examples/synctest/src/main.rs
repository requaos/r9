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
//!   * park and unpark between the main thread and a thread;
//!   * the note stack boundary (PROC-04): a child whose SP is moved into
//!     the heap or read-only static data is killed by the kernel when a
//!     note arrives, with the stack-spoofing refusal, while a note taken
//!     on its own stack is answered `NCONT` and the child goes on.
//!
//! Threads print nothing until this plan's locks are in: the standard
//! output has a lock of its own, and two threads there would meet on it
//! before their check.  A failure inside a thread comes back through its
//! join.
//!
//! No clock is read here: a timed wait is checked by its answer
//! (`timed_out`, `Timeout`), never by the time it took — that is
//! `timetest`'s (plan 09-10).

use std::io::{Read, Write};
use std::os::r9;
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

// The note stack boundary (PROC-04).  A child that installs the std's
// note handler and moves SP into the heap or read-only static data must be
// refused by the kernel when a note arrives: no write into the forged
// frame, a clean kill naming the bad stack.  A note on a real stack is
// answered `NCONT` and the child goes on.

/// The note text a spoofed-stack child is sent.
const SPOOF_NOTE: &[u8] = b"r9: spoofed note stack";

/// The std's futex wake note, which its handler answers `NCONT`.
const WAKE_NOTE: &[u8] = b"r9std: wake";

/// Immutable static storage: a non-stack address for the rodata spoof.
#[used]
static SPOOF_RODATA: [u8; 64] = [0x5a; 64];

/// Where the spoofed child puts SP.
#[derive(Clone, Copy)]
enum Spoof {
    /// A writable heap allocation of the child's own.
    Heap,
    /// Immutable static data (read-only, no stack).
    Rodata,
}

impl Spoof {
    fn name(self) -> &'static str {
        match self {
            Spoof::Heap => "heap",
            Spoof::Rodata => "rodata",
        }
    }
}

fn note_path(pid: u32) -> String {
    format!("/proc/{pid}/note")
}

fn post_note(pid: u32, text: &[u8]) -> R {
    let path = note_path(pid);
    let mut note =
        std::fs::OpenOptions::new().write(true).open(&path).map_err(|e| format!("open {path}: {e}"))?;
    note.write_all(text).map_err(|e| format!("write {path}: {e}"))
}

/// The child's entry for a spoofed stack: install the handler, say it is
/// ready, then spin in `nsec` on the forged SP until the parent's note
/// arrives.  The syscall loop never returns: the kernel kills the child.
fn spoof_child(where_: Spoof, mut ready: impl Write) -> ! {
    if let Err(e) = r9::notify() {
        let _ = writeln!(ready, "notify: {e}");
        std::process::exit(1);
    }
    if ready.write_all(b"ready").is_err() {
        std::process::exit(1);
    }
    let sp = match where_ {
        Spoof::Heap => {
            // The heap allocation is the child's: leaked so no destructor
            // runs on the forged stack.
            let mut heap = vec![0u8; 8192];
            let at = heap.as_mut_ptr() as usize + 4096;
            core::mem::forget(heap);
            at & !0xf
        }
        Spoof::Rodata => (core::ptr::addr_of!(SPOOF_RODATA) as usize + 32) & !0xf,
    };
    // SAFETY: `sp` names mapped memory of this process — the leaked heap
    // block or immutable static data — with the room NSEC's register-only
    // trap needs, and the loop is the note boundary it waits for.
    unsafe { spin_nsec_on(sp) }
}

/// A note taken on the child's own stack is delivered normally: the
/// std's handler answers the wake note `NCONT`, the interrupted write
/// returns, and the child says so.
fn note_on_a_real_stack() -> R {
    let (mut said, mut child_says) = std::io::pipe().map_err(|e| format!("io::pipe: {e}"))?;
    // SAFETY: no other thread of this process is running (every earlier
    // check joined its threads), and the child touches only its own copy:
    // the pipe, its pid, its own note descriptor and the static wake text.
    let pid = unsafe {
        r9::fork(move || {
            if let Err(e) = r9::notify() {
                let _ = writeln!(child_says, "notify: {e}");
                std::process::exit(1);
            }
            let path = note_path(std::process::id());
            let written = std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .and_then(|mut note| note.write_all(WAKE_NOTE));
            if let Err(e) = written {
                let _ = writeln!(child_says, "note: {e}");
                std::process::exit(1);
            }
            if child_says.write_all(b"note-returned").is_err() {
                std::process::exit(1);
            }
            std::process::exit(0)
        })
    }
    .map_err(|e| format!("fork: {e}"))?;
    let mut answer = [0u8; 13];
    said.read_exact(&mut answer).map_err(|e| format!("the child said nothing: {e}"))?;
    let waited = r9::wait().map_err(|e| format!("wait: {e}"))?.ok_or("the child vanished")?;
    if waited.pid() != pid {
        return Err(format!("wait gave pid {}, not {pid}", waited.pid()));
    }
    if answer != *b"note-returned" || !waited.message().is_empty() || waited.code() != Some(0) {
        return Err(format!(
            "the note child answered {:?}, its exit {:?}/{:?}",
            String::from_utf8_lossy(&answer),
            String::from_utf8_lossy(waited.message()),
            waited.code()
        ));
    }
    Ok(())
}

/// A child on a forged stack is killed by the kernel's stack check before
/// any write, with a message naming the bad note stack.
fn spoofed_stack_is_refused(where_: Spoof) -> R {
    let (mut ready, child_ready) = std::io::pipe().map_err(|e| format!("io::pipe: {e}"))?;
    // SAFETY: as `note_on_a_real_stack` — no other thread, and the child
    // touches nothing of the parent's.
    let pid = unsafe { r9::fork(move || spoof_child(where_, child_ready)) }
        .map_err(|e| format!("fork: {e}"))?;
    let mut said = [0u8; 5];
    ready.read_exact(&mut said).map_err(|e| format!("{} child said nothing: {e}", where_.name()))?;
    if said != *b"ready" {
        return Err(format!(
            "{} child said {:?}, not ready",
            where_.name(),
            String::from_utf8_lossy(&said)
        ));
    }
    // The child is spinning on its forged SP now; no note can arrive
    // before this one, and it is delivered at the next syscall return.
    thread::sleep(Duration::from_millis(50));
    post_note(pid, SPOOF_NOTE)?;
    let waited = r9::wait().map_err(|e| format!("wait: {e}"))?.ok_or("the child vanished")?;
    if waited.pid() != pid {
        return Err(format!("wait gave pid {}, not {pid}", waited.pid()));
    }
    let msg = waited.message();
    const BAD: &[u8] = b"bad note stack";
    if !msg.windows(BAD.len()).any(|w| w == BAD) {
        return Err(format!(
            "{} spoof exited with {:?}, not the kernel's bad-note-stack refusal",
            where_.name(),
            String::from_utf8_lossy(msg)
        ));
    }
    Ok(())
}

fn note_stack_bounds() -> R {
    note_on_a_real_stack()?;
    spoofed_stack_is_refused(Spoof::Heap)?;
    spoofed_stack_is_refused(Spoof::Rodata)
}

/// A note boundary with SP on a forged stack.  NSEC takes no argument, so
/// the trap touches no memory the forged SP names; the kernel reads the
/// captured SP alone and refuses the delivery.
///
/// # Safety
///
/// `sp` must name mapped memory this process may use, and the loop never
/// returns: the kernel's note boundary kills the process.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn spin_nsec_on(sp: usize) -> ! {
    core::arch::naked_asm!(
        "mov rsp, rdi",
        "2:",
        "mov rbp, 53", // NSEC
        "syscall",
        "jmp 2b",
    )
}

/// The aarch64 twin: number in x0, no argument slots read.
///
/// # Safety
///
/// `sp` must name mapped memory this process may use, and the loop never
/// returns: the kernel's note boundary kills the process.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn spin_nsec_on(sp: usize) -> ! {
    core::arch::naked_asm!(
        "mov sp, x0",
        "2:",
        "mov x0, #53", // NSEC
        "svc #0",
        "b 2b",
    )
}

fn main() {
    println!("synctest: {THREADS} threads, one family");
    let checks: [(&str, fn() -> R); 13] = [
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
        ("note-stack-bounds", note_stack_bounds),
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
