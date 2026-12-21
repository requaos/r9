//! `std::thread` on r9: threads are forked processes and joins can wait
//! for process exit through the kernel.

use std::fs;
use std::io::{self, BufRead, Write};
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

/// Touches `depth` frames of 4 KiB each and returns an address in the
/// bottom one: the stack must really be mapped that deep.
#[inline(never)]
fn stack_span(depth: usize) -> usize {
    let mut frame = [0u8; 4096];
    frame[0] = 0x5a;
    frame[4095] = 0xa5;
    std::hint::black_box(&mut frame);
    if depth == 0 {
        std::hint::black_box(&frame) as *const _ as usize
    } else {
        let bottom = stack_span(depth - 1);
        std::hint::black_box(&frame);
        bottom
    }
}

/// A fixture: its thread uses more than the default stack, so
/// `RUST_MIN_STACK` has to give it the room.
#[test]
#[ignore = "the child of a_rust_min_stack_of_8_and_16_mib_gives_a_thread_its_room: that test runs it"]
fn child_uses_a_large_rust_min_stack() {
    let bottom = thread::spawn(|| stack_span(768)).join().expect("the thread joins");
    assert_ne!(bottom, 0);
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

/// A panic aborts only the thread's process. The joiner must survive and
/// receive `Err` even though the thread skipped its normal completion step.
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

/// `RFSTACK` lets a scoped thread write directly to the spawner's frame.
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

/// A `thread::scope` cannot return if a thread skips its last step: the
/// scope counts a packet only that step closes.  A scope that returns is
/// done in milliseconds; the child is still running two seconds in.  It
/// is given no stream of the harness's: it holds nothing the suite waits
/// for, and it stays until the guest's end.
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

/// The child of the pin below: says it is about to park, then parks for
/// good.
#[test]
#[ignore = "the child of a_kill_note_ends_a_process_parked_in_rendezvous: that test runs it"]
fn child_parks() {
    println!("parking");
    io::stdout().flush().expect("the child's word is flushed");
    loop {
        thread::park();
    }
}

/// Untimed parks use `rendezvous(2)`, and a note interrupts a rendezvous
/// waiter: the kernel withdraws the parked entry and returns
/// `rendezvous: interrupted`, then delivers the `kill` note as the
/// process comes back from the syscall.  A child parked for good ends
/// with the note as its status.
#[test]
fn a_kill_note_ends_a_process_parked_in_rendezvous() {
    let mut child = support::again("thread::child_parks")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("the child");
    // The fixture's word says it is about to park; the kernel's status
    // says it is in the park (Blocked): the note is sent to a process
    // parked in rendezvous(2), not one still on its way there.
    let mut word = String::new();
    let mut out = io::BufReader::new(child.stdout.take().expect("the child's stdout"));
    out.read_line(&mut word).expect("the child's word");
    assert_eq!(word, "parking\n", "the child's word before its park");
    support::wait_blocked(child.id());
    child.kill().expect("the note is posted");
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait().expect("the child is asked") {
            break status;
        }
        assert!(
            start.elapsed() < support::ANSWER,
            "the killed child is still parked after {:?}: the note did not interrupt rendezvous",
            start.elapsed()
        );
        thread::sleep(Duration::from_millis(20));
    };
    assert!(status.code().is_none(), "a killed child exited with a code: {status}");
    assert!(status.to_string().contains("kill"), "{status}");
}

/// Pipe creation and `fstat` race on the family's shared fd table. Pipe
/// slots must be reserved atomically, and `fstat` must not expose its
/// descriptor as free while it inspects the channel.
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

/// `sys_sleep` uses `ticks() + ms_to_ticks(ms)`, counting the current
/// partial tick. This permits up to one tick less than the requested
/// duration, unlike the standard library's minimum-duration guarantee.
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

/// An abrupt exit leaves the packet's other reference outstanding, so
/// `is_finished` stays false even though the kernel can complete `join`.
#[test]
fn limit_is_finished_stays_false_for_a_thread_that_died_without_its_last_step() {
    let (pid, handle) = sleeper(Duration::from_secs(8));
    support::kill(pid);
    support::wait_for_exit(pid);
    assert!(!handle.is_finished(), "a thread that is gone is_finished");
    assert!(handle.join().is_err(), "the join said Ok of a thread that is gone");
}

/// Compiler stack sizes up to 16 MiB are honored by `Builder::stack_size`,
/// without truncation to the default stack.
#[test]
fn a_thread_honors_stack_sizes_up_to_16_mib() {
    for size in [8 * 1024 * 1024, 16 * 1024 * 1024] {
        let bottom = thread::Builder::new()
            .stack_size(size)
            .spawn(|| stack_span(768))
            .expect("a thread of a large stack")
            .join()
            .expect("the large-stack thread joins");
        assert_ne!(bottom, 0, "stack_size({size})");
    }
}

/// `RUST_MIN_STACK`'s compiler values reach `Thread::new`.
#[test]
fn a_rust_min_stack_of_8_and_16_mib_gives_a_thread_its_room() {
    for value in ["8388608", "16777216"] {
        let output = support::again("thread::child_uses_a_large_rust_min_stack")
            .env("RUST_MIN_STACK", value)
            .output()
            .expect("the fixture is spawned");
        assert_eq!(
            output.status.code(),
            Some(support::PASSED),
            "RUST_MIN_STACK={value}: {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// A stack size past the 16 MiB limit, or one whose page rounding would
/// overflow, is refused rather than silently truncated.
#[test]
fn a_thread_whose_stack_size_is_out_of_range_is_refused() {
    for size in [usize::MAX, 16 * 1024 * 1024 + 1] {
        let err = thread::Builder::new()
            .stack_size(size)
            .spawn(|| {})
            .err()
            .unwrap_or_else(|| panic!("a stack of {size} bytes was accepted"));
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "stack {size}: {err}");
    }
}
