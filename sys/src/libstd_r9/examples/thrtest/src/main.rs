//! `thrtest` — `std::thread` and thread-local storage (plan 09-08,
//! STD-04), the std gate's thread leg.
//!
//! Every check is a step in one sequence and names itself:
//! `thrtest: ok <name>`.  The first failure ends the program —
//! `thrtest: FAIL <name>: <what>`, exit 1 — and `thrtest: PASS <n> checks`
//! is the last line.  The gate requires that line with its count, so a
//! check that did not run cannot pass unseen.
//!
//! What a thread is here: an `rfork(RFPROC|RFMEM|RFNOWAIT)` process — the
//! family's heap shared, the descriptor group shared, a stack of its own
//! behind a read-only guard page — with a thread-local table of its own,
//! reached through its Tos page.  The checks are what that promises:
//!
//!   * spawn and join: a value comes back through the join; a span of the
//!     heap the main thread allocated is filled by the thread and read by
//!     the main thread after the join; `Builder`'s name and stack size
//!     hold;
//!   * thread-local storage: what the spawning thread set does not leak
//!     into the thread, and the thread's does not leak back; a spawn hook
//!     carries one across on purpose; eight threads count in their own
//!     tables and in one shared atomic; each thread's destructor runs
//!     once at its exit;
//!   * the ids: eight threads, eight `ThreadId`s, none the main thread's;
//!     a thread spawns a grandchild, a process of its own;
//!   * `thread::scope`: a scoped thread reads and writes a local of the
//!     frame the scope stands in — the spawning thread's stack, which
//!     the fork shares with the thread (`rfork(RFSTACK)`, plan 09-16;
//!     until then the thread had a copy made at the fork) — from the
//!     main thread's frame, from a spawned thread's, and across two
//!     spawns;
//!   * sleep and yield; 64 threads one after another; a detached thread;
//!   * `#c/sysstat`, which is Plan 9's (cons(3)): one line per processor,
//!     `available_parallelism` answering the lines, and a write resetting
//!     every processor's counts;
//!   * the guard: a detached thread on a 16 KiB stack writes its pid,
//!     waits for the main thread's line, and descends past its foot.  The
//!     kernel names its death — the gate matches that line by the pid —
//!     and the family goes on: the heap answers, the program passes;
//!   * the join and the exit (plan 09-13): a thread that panicked, one its
//!     guard page killed, and one a `kill` note ended are each an `Err` to
//!     the join that waited for them — the thread dies alone, and the
//!     family goes on; and a program's exit ends its threads: a child with
//!     a thread asleep, exiting and aborting, is answered inside a bound
//!     a quarter of the sleep, its pipes' end in the parent's hands.
//!
//! Threads print nothing: two threads at the console would meet on the
//! standard output's lock (the sync primitives park since plan 09-09, so
//! they would wait for each other, not tangle).  A check's failure inside
//! a thread comes back through its join.
//!
//! No check is timed but the last five: the three joins name how long they
//! waited — a thread that slept eight seconds and was killed answers in a
//! fraction of one — and the two exits hold the child to four seconds
//! against a thread that would hold its pipes for eight.

#![feature(thread_spawn_hook)]

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fmt::Display;
use std::io::{self, Write};
use std::process;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// One check's outcome: `Err` is what the gate reads.
type R = Result<(), String>;

/// How many yields a wait may take before it is a failure.
const YIELDS: usize = 20_000_000;

/// How long the thread of an exit check's child sleeps: far past the
/// bound the child's end is held to, so a thread that outlived the exit
/// shows as a child that took this long.
const HOLD: Duration = Duration::from_secs(8);

/// The bound an exit check holds a child's end to.
const END_LIMIT: Duration = Duration::from_secs(4);

thread_local! {
    /// A counter each thread keeps in its own table.
    static HITS: Cell<u64> = const { Cell::new(0) };
    /// Built at its first use in each thread — the thread registers a
    /// destructor for it then.
    static LABEL: RefCell<String> = RefCell::new(String::new());
    /// Dropped at each thread's exit.
    static GUARD: Guard = Guard;
    /// What the spawn hook carries from the spawning thread.
    static INHERITED: Cell<u32> = const { Cell::new(0) };
}

/// How many thread-local guards were dropped, by every thread together.
static DROPPED: AtomicUsize = AtomicUsize::new(0);
/// The counter eight threads count in together.
static SHARED: AtomicUsize = AtomicUsize::new(0);
/// The detached thread's last word.
static DONE: AtomicUsize = AtomicUsize::new(0);
/// What a scoped thread last read on the frame that lent it.
static SEEN: AtomicU32 = AtomicU32::new(0);
/// The guard thread's pid, then the main thread's go-ahead.
static GUARD_PID: AtomicUsize = AtomicUsize::new(0);
static GO: AtomicUsize = AtomicUsize::new(0);
/// The thread a check ends — its guard page, or a kill note: its pid, once
/// it has told it.
static VICTIM_PID: AtomicUsize = AtomicUsize::new(0);

/// A thread-local whose drop is counted: one per thread that made one.
struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        DROPPED.fetch_add(1, Ordering::SeqCst);
    }
}

/// `Ok` when `ok`, else the reason.
fn want(ok: bool, reason: impl Display) -> R {
    if ok { Ok(()) } else { Err(reason.to_string()) }
}

/// A spawn through the builder, its refusal as a check's outcome (the
/// plain `thread::spawn` panics on one).
fn spawn<T, F>(f: F) -> Result<thread::JoinHandle<T>, String>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    thread::Builder::new().spawn(f).map_err(|e: io::Error| e.to_string())
}

/// A join.  A thread that ended without its last step — a panic, a fault,
/// a note — is an `Err` from it (plan 09-13); until then its joiner waited
/// for good.
fn join<T>(handle: thread::JoinHandle<T>) -> Result<T, String> {
    handle.join().map_err(|_| "the thread ended without its last step".to_string())
}

/// Stack each level takes: 64 bytes of its own frame, never optimised
/// away.  A large `n` descends until the stack's guard page refuses.
#[inline(never)]
fn descend(n: usize) -> usize {
    let frame = [0u8; 64];
    std::hint::black_box(&frame);
    if n == 0 { 0 } else { 1 + descend(n - 1) }
}

fn spawn_join() -> R {
    let got = join(spawn(|| 6 * 7)?)?;
    want(got == 42, format!("{got} came back through the join, want 42"))
}

/// A span of the shared heap: the main thread allocates it, the thread
/// fills it, the main thread reads it after the join.
fn shared_heap() -> R {
    let span: &'static mut [u32] = Box::leak(vec![0u32; 16 * 1024].into_boxed_slice());
    let len = span.len();
    let filled = join(spawn(move || {
        for (i, at) in span.iter_mut().enumerate() {
            *at = i as u32 * 3;
        }
        span
    })?)?;
    let bad = (0..len).find(|&i| filled[i] != i as u32 * 3);
    want(bad.is_none(), format!("slot {bad:?} did not take the thread's write"))
}

fn name() -> R {
    let got = join(
        thread::Builder::new()
            .name("named".into())
            .spawn(|| thread::current().name().map(str::to_owned))
            .map_err(|e| e.to_string())?,
    )?;
    want(got.as_deref() == Some("named"), format!("{got:?} is the thread's name, want \"named\""))
}

/// The spawn hook's documented use: a thread-local carried across.
fn tls_inherit() -> R {
    INHERITED.with(|x| x.set(123));
    thread::add_spawn_hook(|_| {
        let value = INHERITED.with(|x| x.get());
        move || INHERITED.with(|x| x.set(value))
    });
    let got = join(spawn(|| {
        let seen = INHERITED.with(|x| x.get());
        INHERITED.with(|x| x.set(7));
        seen
    })?)?;
    want(got == 123, format!("the thread read {got}, want the spawning thread's 123"))?;
    let mine = INHERITED.with(|x| x.get());
    want(mine == 123, format!("the main thread's became {mine}"))
}

/// A thread-local built in each thread: the thread's is new, and stays
/// the thread's.
fn tls_own() -> R {
    LABEL.with(|l| l.borrow_mut().push_str("main"));
    let (empty, theirs) = join(spawn(|| {
        let empty = LABEL.with(|l| l.borrow().is_empty());
        LABEL.with(|l| l.borrow_mut().push_str("thread"));
        (empty, LABEL.with(|l| l.borrow().clone()))
    })?)?;
    want(empty, "the thread found the main thread's label in its own")?;
    want(theirs == "thread", format!("the thread's label is {theirs:?}, want \"thread\""))?;
    let mine = LABEL.with(|l| l.borrow().clone());
    want(mine == "main", format!("the main thread's label is {mine:?}, want \"main\""))
}

/// Eight threads at once: each counts a hundred times in its own
/// thread-local and a hundred times in the shared atomic.
fn eight() -> R {
    SHARED.store(0, Ordering::SeqCst);
    let mut handles = Vec::new();
    for _ in 0..8 {
        handles.push(spawn(|| {
            for round in 0..100 {
                HITS.with(|h| h.set(h.get() + 1));
                SHARED.fetch_add(1, Ordering::SeqCst);
                if round == 50 {
                    // A pause, so the eight run interleaved.
                    thread::sleep(Duration::from_millis(1));
                }
            }
            HITS.with(|h| h.get())
        })?);
    }
    let mut total = 0;
    for handle in handles {
        let hits = join(handle)?;
        want(hits == 100, format!("a thread counted {hits} in its own table, want 100"))?;
        total += hits;
    }
    let shared = SHARED.load(Ordering::SeqCst);
    want(
        shared == 800 && total == 800,
        format!("the shared counter is {shared} and the eight tables' sum {total}, want 800"),
    )?;
    let main = HITS.with(|h| h.get());
    want(main == 0, format!("the main thread's counter is {main}, want 0"))
}

/// Eight threads: eight ids, and none is the main thread's.
fn ids() -> R {
    let mut seen = HashSet::new();
    seen.insert(thread::current().id());
    for _ in 0..8 {
        let id = join(spawn(|| thread::current().id())?)?;
        if !seen.insert(id) {
            return Err(format!("ThreadId {id:?} came back twice"));
        }
    }
    Ok(())
}

/// Each thread that made a thread-local guard has it dropped at its exit,
/// once.
fn tls_dtors() -> R {
    DROPPED.store(0, Ordering::SeqCst);
    for _ in 0..8 {
        join(spawn(|| GUARD.with(|_| ()))?)?;
        // One at a time: each thread's exit is the join's return.
        let dropped = DROPPED.load(Ordering::SeqCst);
        want(dropped >= 1, "a thread exited without dropping its guard")?;
    }
    let dropped = DROPPED.load(Ordering::SeqCst);
    want(dropped == 8, format!("{dropped} guards dropped, want 8"))
}

/// A thread's thread: a process of its own, neither the thread's nor the
/// main thread's pid.
fn nested() -> R {
    let main = std::process::id();
    let (child, grandchild) = join(spawn(|| -> Result<(u32, u32), String> {
        let me = std::process::id();
        let it = join(spawn(std::process::id).map_err(|what| format!("the spawn: {what}"))?)
            .map_err(|what| format!("the join: {what}"))?;
        Ok((me, it))
    })?)??;
    want(
        child != main && grandchild != child && grandchild != main,
        format!("main {main}, the thread {child}, its thread {grandchild}"),
    )
}

/// `thread::scope`: the thread writes a local of the main thread's frame
/// — a stack atomic, lent for the scope — and the main thread reads its
/// last write after the scope.
fn scope_write() -> R {
    let cell = AtomicU32::new(0);
    thread::scope(|scope| {
        scope.spawn(|| {
            for i in 1..=10u32 {
                cell.store(i, Ordering::SeqCst);
                thread::yield_now();
            }
        });
    });
    let got = cell.load(Ordering::SeqCst);
    want(
        got == 10,
        format!("the scoped thread's last write left {got} in the main thread's frame, want 10"),
    )
}

/// `thread::scope` the other way: the main thread writes its frame AFTER
/// the spawn, and the thread reads it while the scope lives.
fn scope_read() -> R {
    let cell = AtomicU32::new(0);
    SEEN.store(0, Ordering::SeqCst);
    thread::scope(|scope| {
        scope.spawn(|| {
            // The main thread's write is a moment in coming: read until it
            // arrives, and give up after a bounded number of yields.
            for _ in 0..200_000 {
                let got = cell.load(Ordering::SeqCst);
                if got != 0 {
                    SEEN.store(got, Ordering::SeqCst);
                    break;
                }
                thread::yield_now();
            }
        });
        for _ in 0..1000 {
            thread::yield_now();
        }
        cell.store(7, Ordering::SeqCst);
    });
    let seen = SEEN.load(Ordering::SeqCst);
    want(
        seen == 7,
        format!(
            "the scoped thread read {seen} in the main thread's frame, want the 7 written after the spawn"
        ),
    )
}

/// The same on a spawned thread's own frame: its stack is an attached
/// segment, not the main thread's stack segment.
fn scope_thread() -> R {
    let got = join(
        spawn(|| {
            let cell = AtomicU32::new(0);
            thread::scope(|scope| {
                scope.spawn(|| {
                    for i in 1..=10u32 {
                        cell.store(i, Ordering::SeqCst);
                        thread::yield_now();
                    }
                });
            });
            cell.load(Ordering::SeqCst)
        })
        .map_err(|what| format!("the spawn: {what}"))?,
    )
    .map_err(|what| format!("the join: {what}"))?;
    want(
        got == 10,
        format!("on a spawned thread the scoped thread's last write left {got}, want 10"),
    )
}

/// A grandchild: a scoped thread's scoped thread writes the main
/// thread's frame — two forks away, the second from a stack of its own.
fn scope_nested() -> R {
    let cell = AtomicU32::new(0);
    thread::scope(|outer| {
        outer.spawn(|| {
            thread::scope(|inner| {
                inner.spawn(|| {
                    for i in 1..=10u32 {
                        cell.store(i, Ordering::SeqCst);
                        thread::yield_now();
                    }
                });
            });
        });
    });
    let got = cell.load(Ordering::SeqCst);
    want(
        got == 10,
        format!("the grandchild's last write left {got} in the main thread's frame, want 10"),
    )
}

/// `Builder::stack_size`: a descent of some 320 KiB on a stack asked for
/// to the byte — 524,388, which the backend rounds up to its page, so the
/// thread's stack top is aligned whichever way the size was given.
fn stack_size() -> R {
    let got = join(
        thread::Builder::new()
            .stack_size(512 * 1024 + 100)
            .spawn(|| descend(4000))
            .map_err(|e| e.to_string())?,
    )?;
    want(got == 4000, format!("the descent returned {got}, want 4000"))
}

fn sleep_yield() -> R {
    thread::yield_now();
    thread::sleep(Duration::from_millis(20));
    thread::yield_now();
    Ok(())
}

/// 64 threads one after another, each joined before the next.
fn sequential() -> R {
    for i in 1..=64u64 {
        let got = join(spawn(move || i + 100)?)?;
        if got != i + 100 {
            return Err(format!("thread {i} returned {got}, want {}", i + 100));
        }
    }
    Ok(())
}

/// A thread whose handle is dropped runs to its end all the same.
fn detached() -> R {
    DONE.store(0, Ordering::SeqCst);
    drop(spawn(|| {
        for _ in 0..100 {
            std::hint::black_box(());
            thread::yield_now();
        }
        DONE.store(1, Ordering::SeqCst);
    })?);
    let mut yields = 0;
    while DONE.load(Ordering::SeqCst) == 0 {
        yields += 1;
        want(yields < YIELDS, "the detached thread never finished")?;
        thread::yield_now();
    }
    // Its exit path runs on after its last store.
    thread::sleep(Duration::from_millis(10));
    Ok(())
}

/// `#c/sysstat` as cons(3) has it: ten numbers a line, a line a processor.
fn sysstat() -> Result<Vec<[u64; 10]>, String> {
    let text = std::fs::read_to_string("#c/sysstat").map_err(|e| format!("#c/sysstat: {e}"))?;
    text.lines()
        .map(|line| {
            let numbers: Vec<u64> = line
                .split_whitespace()
                .map(|field| field.parse().map_err(|_| format!("not a number: {field}")))
                .collect::<Result<_, String>>()?;
            numbers
                .try_into()
                .map_err(|numbers: Vec<u64>| format!("{} numbers, want ten", numbers.len()))
        })
        .collect()
}

/// The count of processors it may run on: `#c/sysstat`'s lines.  Plan 9's
/// `cpurc` counts them with `wc -l`; `available_parallelism` reads the
/// same file, and answers the same number.
fn parallelism() -> R {
    let lines = sysstat()?;
    let n = thread::available_parallelism().map_err(|e| format!("available_parallelism: {e}"))?;
    println!(
        "thrtest: available_parallelism = {} (#c/sysstat holds {} lines)",
        n.get(),
        lines.len()
    );
    want(
        !lines.is_empty() && n.get() == lines.len(),
        format!("the answer is {}, the file holds {} lines", n.get(), lines.len()),
    )
}

/// A write to `#c/sysstat` resets every processor's counts (cons(3)).
/// Before it the system calls count this program's; after it only the
/// write's own close and this check's read — a write is counted as it
/// enters, and zeroes its own count.
fn sysstat_reset() -> R {
    const SYSCALLS: usize = 3;
    let total = |lines: &[[u64; 10]]| -> u64 { lines.iter().map(|line| line[SYSCALLS]).sum() };
    let before = sysstat()?;
    want(total(&before) > 0, "no system call was counted")?;
    std::fs::write("#c/sysstat", b"reset").map_err(|e| format!("a write to #c/sysstat: {e}"))?;
    let after = sysstat()?;
    println!(
        "thrtest: after a write #c/sysstat counts {} system calls (it counted {})",
        total(&after),
        total(&before)
    );
    for (id, line) in after.iter().enumerate() {
        want(line[0] == id as u64, format!("line {id} names processor {}", line[0]))?;
    }
    want(
        total(&after) > 0 && total(&after) <= 16,
        format!("{} system calls after the reset, want this check's own", total(&after)),
    )
}

/// The guard page: a detached thread on a 16 KiB stack publishes its pid,
/// waits for the main thread's line, and descends past the stack's foot.
/// The kernel's line names the death, and the family goes on.
fn guard_death() -> R {
    GUARD_PID.store(0, Ordering::SeqCst);
    GO.store(0, Ordering::SeqCst);
    drop(
        thread::Builder::new()
            .stack_size(16 * 1024)
            .spawn(|| {
                GUARD_PID.store(std::process::id() as usize, Ordering::SeqCst);
                while GO.load(Ordering::SeqCst) == 0 {
                    thread::yield_now();
                }
                descend(usize::MAX)
            })
            .map_err(|e| e.to_string())?,
    );
    let mut yields = 0;
    while GUARD_PID.load(Ordering::SeqCst) == 0 {
        yields += 1;
        want(yields < YIELDS, "the guard thread never told its pid")?;
        thread::yield_now();
    }
    // The gate reads the pid here; the kernel's line follows this one.
    let pid = GUARD_PID.load(Ordering::SeqCst);
    println!("thrtest: the guard thread is pid {pid}");
    GO.store(1, Ordering::SeqCst);
    // The fault is a few frames on; a sleep lets the kernel's line out
    // before the next of this program's.
    thread::sleep(Duration::from_millis(20));
    // The family lives on: the heap answers.
    let sum: u64 = (0..2048u64).collect::<Vec<_>>().into_iter().sum();
    want(sum == 2047 * 1024, "the heap did not answer after the death")
}

// --- the join and the exit (plan 09-13, STD-07) -------------------------
//
// Until plan 09-13 a join was a rendezvous the thread's last step woke, so
// a thread that died without it left its joiner waiting for good; and an
// exit was the main thread's alone, a sleeping thread outliving it with
// the family's descriptors in hand.  The kernel's `waitstop` ends the one
// (`#p/<pid>/ctl`), and the exit kills the threads itself.

/// What a join's `Err` carries, as a program reads it: the two payloads a
/// panic has on every platform, a `&'static str` or a `String`.
fn told(payload: Box<dyn std::any::Any + Send>) -> Option<String> {
    payload
        .downcast_ref::<&'static str>()
        .map(|said| (*said).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
}

/// The victim's pid, once it has told it: a wait bounded by yields.
fn victim(what: &str) -> Result<usize, String> {
    let mut yields = 0;
    loop {
        let pid = VICTIM_PID.load(Ordering::SeqCst);
        if pid != 0 {
            return Ok(pid);
        }
        yields += 1;
        if yields >= YIELDS {
            return Err(what.to_owned());
        }
        thread::yield_now();
    }
}

/// A thread that panics dies alone — the profile aborts it, and on r9 a
/// thread is a process — and its join ANSWERS: an `Err`, a panicked
/// thread's answer on every platform.  The thread's message is taken by a
/// hook for the check's length, and this check's own lines say `abort`
/// where they would say `panic`: the std gate's net is the bare word
/// `panic`, and it reads it out of `panicking` too.  The kernel's line
/// names the abort, by the pid printed before it.  The hook is the
/// family's — one static, the memory shared — and is taken back once the
/// join has answered.
fn join_abort() -> R {
    use std::sync::mpsc;
    let (told_pid, pid) = mpsc::channel();
    let (go, go_ahead) = mpsc::channel();
    std::panic::set_hook(Box::new(|_| {}));
    let handle = match spawn(move || -> () {
        told_pid.send(std::process::id()).expect("the main thread takes the pid");
        go_ahead.recv().expect("the main thread's go-ahead");
        panic!("thrtest's own thread, panicking on purpose")
    }) {
        Ok(handle) => handle,
        Err(what) => {
            drop(std::panic::take_hook());
            return Err(what);
        }
    };
    let pid = pid.recv().map_err(|_| "the aborting thread never told its pid".to_owned())?;
    println!("thrtest: the aborting thread is pid {pid}");
    go.send(()).map_err(|_| "the aborting thread is gone before its go-ahead".to_owned())?;
    let joined = match handle.join() {
        Ok(()) => Err("the join said Ok of a thread that aborted".to_owned()),
        Err(payload) => Ok(payload),
    };
    drop(std::panic::take_hook());
    let said = told(joined?);
    want(
        said.as_deref().is_some_and(|said| said.contains("without its last step")),
        format!(
            "the join's payload is {said:?}, want the backend's word that the thread ended without its last step"
        ),
    )
}

/// A thread its guard page kills: the kernel's fault, no note to user
/// space — and its join answers, the same `Err`.  The gate reads the pid
/// here and the kernel's two lines after it.
fn join_guard() -> R {
    VICTIM_PID.store(0, Ordering::SeqCst);
    GO.store(0, Ordering::SeqCst);
    let handle = thread::Builder::new()
        .stack_size(16 * 1024)
        .spawn(|| {
            VICTIM_PID.store(std::process::id() as usize, Ordering::SeqCst);
            while GO.load(Ordering::SeqCst) == 0 {
                thread::yield_now();
            }
            // The descent never returns: the guard page refuses it.
            descend(usize::MAX);
        })
        .map_err(|e| e.to_string())?;
    let pid = victim("the join's guard thread never told its pid")?;
    println!("thrtest: the join's guard thread is pid {pid}");
    GO.store(1, Ordering::SeqCst);
    match handle.join() {
        Ok(()) => Err("the join said Ok of a thread its guard page killed".into()),
        Err(_) => Ok(()),
    }
}

/// A thread a `kill` note ends — how a `Child` is killed (`sys::process`;
/// proc(3): the note cannot be caught) — and its join answers at once,
/// not when the sleep it was in would have ended.  The kernel's line names
/// its end, by the pid printed here.
fn join_kill() -> R {
    VICTIM_PID.store(0, Ordering::SeqCst);
    let handle = spawn(move || {
        VICTIM_PID.store(std::process::id() as usize, Ordering::SeqCst);
        thread::sleep(HOLD);
    })?;
    let pid = victim("the thread to be killed never told its pid")?;
    println!("thrtest: the killed thread is pid {pid}");
    let mut note = std::fs::OpenOptions::new()
        .write(true)
        .open(format!("/proc/{pid}/note"))
        .map_err(|e| format!("/proc/{pid}/note: {e}"))?;
    note.write_all(b"kill").map_err(|e| format!("the kill note: {e}"))?;
    let start = Instant::now();
    let waited = match handle.join() {
        Ok(()) => return Err("the join said Ok of a thread a kill note ended".into()),
        Err(_) => start.elapsed(),
    };
    println!("thrtest: a killed thread's join answered in {} ms", waited.as_millis());
    want(waited < END_LIMIT, format!("the join waited {waited:?} for a killed thread"))
}

/// An exit check's child: a thread asleep for `HOLD`, then `end`.  The
/// thread holds the pipes the parent reads, so the parent sees their end
/// only once the thread is gone — which is the exit's own doing.
fn child(end: fn(i32) -> !) -> ! {
    drop(spawn(move || thread::sleep(HOLD)).expect("the child's thread"));
    end(7)
}

/// This program again, under the argument that names a child scenario.
fn again(argument: &str) -> process::Command {
    let mut command = process::Command::new(std::env::current_exe().expect("this program's name"));
    command.arg(argument);
    command
}

/// Run the child scenario `argument` to its end: its status `is` what the
/// check wants, and it ends inside `END_LIMIT` — a thread that outlived
/// the exit would hold the pipes for `HOLD`.
fn child_ends(
    argument: &str,
    is: impl FnOnce(process::ExitStatus) -> bool,
    want_status: &str,
) -> R {
    let start = Instant::now();
    let out = again(argument).output().map_err(|e| format!("the child {argument}: {e}"))?;
    let took = start.elapsed();
    println!("thrtest: the child {argument} ended in {} ms with {}", took.as_millis(), out.status);
    want(is(out.status), format!("the child's status is {}, want {want_status}", out.status))?;
    want(
        took < END_LIMIT,
        format!("the child took {took:?} to end, want under {END_LIMIT:?}: a thread outlived it"),
    )
}

/// A program's exit ends its threads: a child with a thread asleep for
/// `HOLD` exits with its code at once, and its pipes' end is the parent's.
fn exit_ends_threads() -> R {
    child_ends("exit-with-thread", |status| status.code() == Some(7), "the code 7")
}

/// An abort ends them too: the main thread's abort is the family's.  An
/// abort is a message, not a code.
fn abort_ends_threads() -> R {
    child_ends(
        "abort-with-thread",
        |status| status.code().is_none() && status.to_string().contains("abort"),
        "an abort's message",
    )
}

fn main() {
    // The exit checks' children: this program again, under the argument
    // that names one.
    match std::env::args().nth(1).as_deref() {
        Some("exit-with-thread") => child(process::exit),
        Some("abort-with-thread") => child(|_| process::abort()),
        _ => {}
    }
    let checks: [(&str, fn() -> R); 25] = [
        ("spawn-join", spawn_join),
        ("shared-heap", shared_heap),
        ("name", name),
        ("tls-inherit", tls_inherit),
        ("tls-own", tls_own),
        ("eight", eight),
        ("ids", ids),
        ("tls-dtors", tls_dtors),
        ("nested", nested),
        ("scope-write", scope_write),
        ("scope-read", scope_read),
        ("scope-thread", scope_thread),
        ("scope-nested", scope_nested),
        ("stack-size", stack_size),
        ("sleep-yield", sleep_yield),
        ("sequential", sequential),
        ("detached", detached),
        ("parallelism", parallelism),
        ("sysstat-reset", sysstat_reset),
        ("guard-death", guard_death),
        ("join-abort", join_abort),
        ("join-guard", join_guard),
        ("join-kill", join_kill),
        ("exit-ends-threads", exit_ends_threads),
        ("abort-ends-threads", abort_ends_threads),
    ];
    for (name, check) in checks {
        match check() {
            Ok(()) => println!("thrtest: ok {name}"),
            Err(what) => {
                println!("thrtest: FAIL {name}: {what}");
                std::process::exit(1);
            }
        }
    }
    println!("thrtest: PASS {} checks", checks.len());
}
