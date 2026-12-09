//! `std::thread`: a thread is a process the std forks (plan 09-08), and
//! its join asks the kernel (plan 09-13).  What a program asks of a thread
//! on any platform, and what r9 answers where it answers its own way.

use std::fs;
use std::io;
use std::os::r9::fs::PermissionsExt;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use crate::support;

/// The backend's word for a thread that died without its last step.
const ENDED: &str = "without its last step";

/// How far past what was asked a sleep may last.
const SLACK: Duration = Duration::from_secs(5);

/// Never returns: the descent spends the stack until its guard page
/// refuses it.
#[inline(never)]
fn descend(left: usize) -> usize {
    let frame = [0u8; 64];
    std::hint::black_box(&frame);
    if left == 0 { 0 } else { 1 + descend(left - 1) }
}

/// A thread asleep for a while, its pid told before its first sleep.
fn sleeper(hold: Duration) -> (u32, thread::JoinHandle<()>) {
    let (tx, rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        tx.send(std::process::id()).unwrap();
        thread::sleep(hold);
    });
    (rx.recv().unwrap(), handle)
}

/// What a join's `Err` carries, read as a program reads it: the two
/// payloads a panic has on every platform, a `&'static str` or a `String`.
fn told(payload: Box<dyn std::any::Any + Send>) -> Option<String> {
    payload
        .downcast_ref::<&'static str>()
        .map(|said| (*said).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
}

/// A spawn's closure runs, and its value is the join's.
#[test]
fn a_spawn_hands_its_value_over_at_the_join() {
    assert_eq!(thread::spawn(|| 6 * 7).join().unwrap(), 42);
}

/// A thread that panics dies alone — the profile aborts it, and on r9 a
/// thread is a process — and its join ANSWERS: an `Err` carrying the
/// backend's word, where until plan 09-13 the joiner waited for good.
/// This test's own process going on past the join is the other half.
#[test]
fn a_join_is_err_for_a_thread_that_panics_and_the_program_goes_on() {
    let handle = thread::spawn(|| panic!("the suite's thread, panicking on purpose"));
    let payload = handle.join().expect_err("a panicked thread's join is an Err");
    let said = told(payload).expect("the payload is a string, as a panic's is");
    assert!(said.contains(ENDED), "the join's payload is {said:?}");
    assert_eq!(2 + 2, 4);
}

/// A thread its guard page kills — the kernel's fault, no note to user
/// space — is the same `Err` to the join that waited for it.
#[test]
fn a_join_is_err_for_a_thread_its_guard_page_kills() {
    let handle = thread::Builder::new()
        .stack_size(16 * 1024)
        .spawn(|| descend(usize::MAX))
        .expect("a thread of a small stack");
    assert!(handle.join().is_err(), "the join said Ok of a thread its guard page killed");
}

/// A thread a `kill` note ends — how a `Child` is killed — and the join
/// comes back at once, not after the eight seconds of the thread's sleep.
#[test]
fn a_join_is_err_for_a_thread_a_kill_note_ends_and_comes_back_at_once() {
    let (pid, handle) = sleeper(Duration::from_secs(8));
    support::kill(pid);
    let start = Instant::now();
    assert!(handle.join().is_err(), "the join said Ok of a thread that was killed");
    let took = start.elapsed();
    assert!(took < support::ANSWER, "the join waited {took:?}: the thread's own sleep");
}

/// The wait is level-triggered: a thread that died before its join arrives
/// is still found, and the join is the same `Err`.
#[test]
fn a_join_of_a_thread_that_is_gone_already_is_err_at_once() {
    let (pid, handle) = sleeper(Duration::from_secs(8));
    support::kill(pid);
    support::wait_for_exit(pid);
    let start = Instant::now();
    assert!(handle.join().is_err(), "the join said Ok of a thread that is gone");
    assert!(start.elapsed() < support::ANSWER, "the join took {:?}", start.elapsed());
}

/// A handle dropped is a thread detached: it runs to its end.
#[test]
fn a_detached_thread_runs_to_its_end_after_its_handle_is_dropped() {
    static DONE: AtomicBool = AtomicBool::new(false);
    drop(thread::spawn(move || {
        for _ in 0..100 {
            thread::yield_now();
        }
        DONE.store(true, Ordering::Release);
    }));
    let start = Instant::now();
    while !DONE.load(Ordering::Acquire) {
        assert!(start.elapsed() < support::SPIN, "the detached thread never finished");
        thread::yield_now();
    }
}

/// A scoped thread borrows the frame that lent it — the spawner's stack is
/// the thread's (plan 09-16).
#[test]
fn a_scoped_thread_writes_the_frame_that_lent_it() {
    let cell = AtomicU32::new(0);
    thread::scope(|scope| {
        scope.spawn(|| cell.store(7, Ordering::SeqCst));
    });
    assert_eq!(cell.load(Ordering::SeqCst), 7);
}

/// The child of the pin below: a scope whose thread panicked.  It never
/// returns today.
#[test]
#[ignore = "the child of limit_a_scope_does_not_return_round_a_thread_that_died_without_its_last_step: that test runs it"]
fn scope_child_a_thread_that_panics() {
    thread::scope(|scope| {
        scope.spawn(|| panic!("the suite's scoped thread, panicking on purpose"));
    });
}

/// What is not built, pinned (plan 09-13's record): a `thread::scope` does
/// not return when one of its threads ended without its last step — the
/// scope counts a packet only that step closes.  A scope that returns is
/// done in milliseconds; the child is still running two seconds in.  It
/// cannot be ended (the pin after this one says why), so it is given no
/// stream of the harness's: it holds nothing the suite waits for, and it
/// stays until the guest's end.
#[test]
fn limit_a_scope_does_not_return_round_a_thread_that_died_without_its_last_step() {
    let mut child = support::again("thread::scope_child_a_thread_that_panics")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the child");
    let start = Instant::now();
    loop {
        match child.try_wait().expect("the child is asked") {
            Some(status) => {
                panic!(
                    "the scope returned: the child exited with {status} after {:?}",
                    start.elapsed()
                )
            }
            None if start.elapsed() >= Duration::from_secs(2) => break,
            None => thread::sleep(Duration::from_millis(10)),
        }
    }
}

/// The child of the pin below: parked for good.
#[test]
#[ignore = "the child of limit_a_kill_note_does_not_end_a_process_parked_in_rendezvous: that test runs it"]
fn child_parks() {
    loop {
        thread::park();
    }
}

/// A fact of the kernel, pinned as it has it (plan 09-13's record): a
/// note does not pull a process out of `rendezvous(2)` — the wake is
/// looked at, the entry is still there, and the process sleeps on; no
/// note is looked for.  An untimed park is a rendezvous (the std's
/// futex floor, plan 09-09), so `Child::kill` does not end a child that
/// is parked: a mutex, a channel's `recv`, a condvar wait.  The donor's
/// `postnote` pulls the process out and readies it (`port/proc.c`).
#[test]
fn limit_a_kill_note_does_not_end_a_process_parked_in_rendezvous() {
    let mut child = support::again("thread::child_parks")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("the child");
    // Given time to reach its park: nothing else is on its way.
    thread::sleep(Duration::from_millis(200));
    child.kill().expect("the note is posted");
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(1) {
        assert!(child.try_wait().expect("the child is asked").is_none(), "the killed child ended");
        thread::sleep(Duration::from_millis(20));
    }
}

/// The family's threads share one descriptor table (plan 09-08), and a
/// descriptor is the thread's that opened it.  Two threads make pipes and
/// drop them while this one opens `#c/pid` again and again: every
/// descriptor this one holds names the file, by its mode.  Until plan
/// 09-13's kernel fixes a pipe's end took the slot of a file a thread had
/// just opened — the pipe's two slots were found under one lock and
/// filled under another — or, `fstat` holding its chan out of its slot
/// for the op's duration, a pipe took that slot and the pipe-making
/// thread's next close closed this thread's file (`fstat: bad fd`).
#[test]
fn a_descriptor_is_its_own_thread_s_while_other_threads_make_pipes() {
    const FILE: &str = "#c/pid";
    fn mode(file: &fs::File) -> u32 {
        PermissionsExt::mode(&file.metadata().expect("the open file stats").permissions())
    }
    let base = mode(&fs::File::open(FILE).expect("the file opens"));

    // Statics: a thread's closure may borrow nothing of this frame's.
    static STOP: AtomicBool = AtomicBool::new(false);
    static MADE: AtomicU32 = AtomicU32::new(0);
    let makers: Vec<_> = (0..2)
        .map(|_| {
            thread::spawn(|| {
                while !STOP.load(Ordering::Relaxed) {
                    let (reader, writer) = io::pipe().expect("a pipe");
                    drop(writer);
                    drop(reader);
                    MADE.fetch_add(1, Ordering::Relaxed);
                }
            })
        })
        .collect();
    let start = Instant::now();
    let mut opened = 0u32;
    while start.elapsed() < Duration::from_secs(2) {
        let file = fs::File::open(FILE).expect("the file opens");
        assert_eq!(mode(&file), base, "after {opened} opens: a descriptor names another file");
        drop(file);
        opened += 1;
    }
    STOP.store(true, Ordering::Relaxed);
    for maker in makers {
        maker.join().unwrap();
    }
    assert!(opened > 0 && MADE.load(Ordering::Relaxed) > 0, "nothing ran");
}

/// `available_parallelism` is `#c/sysstat`'s line count — the gate's two
/// processors.
#[test]
fn available_parallelism_is_the_kernel_s_processor_count_two_here() {
    assert_eq!(thread::available_parallelism().unwrap().get(), 2);
}

/// What the kernel keeps as it has it, pinned (plan 09-13's record): a
/// sleep is counted in timer ticks from the tick that is running
/// (`sys_sleep`: `ticks() + ms_to_ticks(ms)`), so it ends at a tick
/// boundary — as much as one tick EARLY (measured: 40 ms asked, 32.0 ms
/// slept; a 20 ms park, 11.2 ms).  The donor's `tsleep` arms a relative
/// timer in nanoseconds from now (`portclock.c`'s `tadd`), and std says a
/// sleep "will never sleep less".  The bound here is the kernel's own.
#[test]
fn limit_a_sleep_ends_no_earlier_than_one_tick_before_what_was_asked() {
    let asked = Duration::from_millis(40);
    let start = Instant::now();
    thread::sleep(asked);
    let slept = start.elapsed();
    assert!(
        slept >= asked - support::TICK,
        "the sleep lasted {slept:?}: more than a tick short of {asked:?}"
    );
    assert!(slept < asked + SLACK, "the sleep lasted {slept:?}");
}

/// A thread-local is new in each thread: the thread's first read is the
/// initializer's, and its write is not the spawner's.
#[test]
fn a_thread_local_is_new_in_each_thread() {
    thread_local! {
        static OWN: std::cell::Cell<u32> = const { std::cell::Cell::new(1) };
    }
    OWN.with(|own| own.set(10));
    let theirs = thread::spawn(|| {
        OWN.with(|own| {
            let fresh = own.get();
            own.set(20);
            fresh
        })
    })
    .join()
    .unwrap();
    assert_eq!(theirs, 1, "the thread read the spawner's value");
    assert_eq!(OWN.with(std::cell::Cell::get), 10, "the thread's write is the spawner's");
}

/// A thread is named as it was spawned, and the first thread is `main`.
#[test]
fn a_thread_is_named_as_it_was_spawned_and_the_main_thread_is_main() {
    assert_eq!(thread::current().name(), Some("main"));
    let named = thread::Builder::new()
        .name("suite-named".to_owned())
        .spawn(|| thread::current().name().map(str::to_owned))
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(named.as_deref(), Some("suite-named"));
}

/// `is_finished` is false until the thread's last step and true after it.
#[test]
fn is_finished_turns_true_at_the_thread_s_last_step() {
    let (go, go_ahead) = mpsc::channel();
    let handle = thread::spawn(move || go_ahead.recv().unwrap());
    assert!(!handle.is_finished(), "a thread that has not begun its work is finished");
    go.send(()).unwrap();
    let start = Instant::now();
    while !handle.is_finished() {
        assert!(start.elapsed() < support::SPIN, "is_finished never turned true");
        thread::yield_now();
    }
    handle.join().unwrap();
}

/// What is not built, pinned (plan 09-13's record): `is_finished` stays
/// false for a thread that died without its last step — the packet's
/// other reference went with the thread.  The join still answers; this is
/// the one answer the join does not give.
#[test]
fn limit_is_finished_stays_false_for_a_thread_that_died_without_its_last_step() {
    let (pid, handle) = sleeper(Duration::from_secs(8));
    support::kill(pid);
    support::wait_for_exit(pid);
    assert!(!handle.is_finished(), "a thread that is gone is_finished");
    assert!(handle.join().is_err(), "the join said Ok of a thread that is gone");
}
