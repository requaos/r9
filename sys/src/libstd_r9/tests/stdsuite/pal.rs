//! The platform's own surface, as a program sees it: what r9's kernel
//! promises userland beyond Plan 9's own files.
//!
//! `#p/<pid>/ctl`'s `waitstop` (proc(3), the donor's `procstopwait`): the
//! write returns when the process it names has stopped or has exited.  r9
//! has no stop, so it is "until exit", however the process exited — and a
//! thread's join is made of it (plan 09-13).  These tests are the verb's
//! own; the join's are in `thread`.

use std::fs::OpenOptions;
use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// The ctl write, through `std::fs` as any program would make it.
fn waitstop(pid: u32) -> std::io::Result<()> {
    let mut ctl = OpenOptions::new().write(true).open(format!("/proc/{pid}/ctl"))?;
    ctl.write_all(b"waitstop")
}

/// A thread's pid, the thread begun: sent before the thread's first sleep.
fn sleeper(hold: Duration) -> (u32, thread::JoinHandle<()>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = thread::spawn(move || {
        tx.send(std::process::id()).unwrap();
        thread::sleep(hold);
    });
    (rx.recv().unwrap(), handle)
}

/// The write waits: a thread that ends 300 ms in holds the writer until
/// it has, and the thread is gone when the write returns.
#[test]
fn waitstop_holds_the_writer_until_the_process_exits() {
    let (pid, handle) = sleeper(Duration::from_millis(300));
    let start = Instant::now();
    waitstop(pid).unwrap();
    let held = start.elapsed();
    assert!(held >= Duration::from_millis(200), "the write came back after {held:?}");
    handle.join().unwrap();
}

/// A process that has already exited is found gone at once: the wait is
/// level-triggered, so a writer that comes late is never lost.  (The file
/// still opens — r9's `#p` walk is the syntactic half, existence being the
/// data ops' — and the write itself finds the process gone.)
#[test]
fn waitstop_on_an_exited_process_comes_back_at_once() {
    let pid = thread::spawn(|| std::process::id()).join().unwrap();
    thread::sleep(Duration::from_millis(100));
    let start = Instant::now();
    waitstop(pid).expect("a process that has exited is found gone: the write returns");
    assert!(start.elapsed() < Duration::from_secs(1), "the write took {:?}", start.elapsed());
}

/// One waiter at a time, the donor's `p->pdbg`: while one writer waits, a
/// second is refused, and the first's wait is whole.  (The first writer is
/// given 500 ms to reach its write: under load a spawn is slower than the
/// clock these tests assume elsewhere.)
#[test]
fn waitstop_admits_one_waiter_at_a_time() {
    let over = Arc::new(AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel();
    let over_in = Arc::clone(&over);
    let long = thread::spawn(move || {
        tx.send(std::process::id()).unwrap();
        while !over_in.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(5));
        }
    });
    let pid = rx.recv().unwrap();
    let first = thread::spawn(move || waitstop(pid));
    thread::sleep(Duration::from_millis(500));
    let err = waitstop(pid).expect_err("a second waiter while the first waits");
    assert!(err.to_string().contains("in use"), "{err}");
    over.store(true, Ordering::SeqCst);
    first.join().unwrap().unwrap();
    long.join().unwrap();
}
