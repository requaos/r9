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
//!     and the family goes on: the heap answers, the program passes.
//!
//! Threads print nothing: until the sync primitives park (plan 09-09)
//! `std`'s mutexes are single-threaded ones, and two threads at the
//! console would meet on the standard output's lock.  A check's failure
//! inside a thread comes back through its join.
//!
//! No clock: `std::time::Instant` comes with plan 09-10, so no check is
//! timed — a wait that must end is bounded by yields, and names that.

#![feature(thread_spawn_hook)]

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fmt::Display;
use std::io;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

/// One check's outcome: `Err` is what the gate reads.
type R = Result<(), String>;

/// How many yields a wait may take before it is a failure.
const YIELDS: usize = 20_000_000;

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

/// A join.  (A thread that panics dies alone — the profile aborts — and
/// its joiner waits; the gate's timeout names the stage.)
fn join<T>(handle: thread::JoinHandle<T>) -> Result<T, String> {
    handle.join().map_err(|_| "the thread panicked".to_string())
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

fn main() {
    let checks: [(&str, fn() -> R); 20] = [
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
