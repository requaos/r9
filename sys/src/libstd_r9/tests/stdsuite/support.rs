//! What the suite's tests share: a directory of the test's own under
//! `/tmp`, this program again as a child, and the kernel's own writes to a
//! process.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// How long a thread of a test's may take to get where the test waits for
/// it without sleeping: what takes microseconds under KVM takes thirty
/// times that under TCG.
pub const SPIN: Duration = Duration::from_secs(30);

/// How long the answer to a death may take: a join of a thread that was
/// killed, an exit that has threads to end — where what is being ruled
/// out is the eight seconds of a thread's sleep.
pub const ANSWER: Duration = Duration::from_secs(4);

/// libtest's own answer for a test that passed (`test_result::TR_OK`):
/// what a fixture that returns exits with, as the test's `Command` reads
/// its status — not 0.
pub const PASSED: i32 = 50;

/// The kernel's timer tick (`x86_64/src/platform/q35/timer.rs`'s
/// `TICK_MS`; the aarch64 clock's is a millisecond): a sleep is counted in
/// ticks from the one that is running, so it may end as much as one tick
/// early — the pins in `thread`, `sync` and `time` hold that bound.
#[cfg(target_arch = "x86_64")]
pub const TICK: Duration = Duration::from_millis(10);
#[cfg(target_arch = "aarch64")]
pub const TICK: Duration = Duration::from_millis(1);

/// The directories this process handed out.
static SCRATCH: AtomicU32 = AtomicU32::new(0);

/// A directory under `/tmp` (the gate's `ramfs`) that is this test's own —
/// the pid of the test's process, a count and `what` — made empty, and
/// removed with everything in it when the guard is dropped.
pub fn scratch(what: &str) -> Scratch {
    let count = SCRATCH.fetch_add(1, Relaxed);
    let path = PathBuf::from(format!("/tmp/stdsuite-{}-{count}-{what}", std::process::id()));
    std::fs::create_dir_all(&path).expect("a directory of this test's own under /tmp");
    Scratch(path)
}

/// The directory's guard.
pub struct Scratch(PathBuf);

impl Scratch {
    /// A name in it.
    pub fn join(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// The directory itself.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// This program again, running the one test `test` — a fixture the test
/// named for it drives — the way libtest runs any test in a process of its
/// own: the environment variable `__RUST_TEST_INVOKE` naming it, which
/// libtest's `test_main_static_abort` takes as "this one, here, on the
/// main thread" (`library/test/src/lib.rs`).  Nothing is captured there,
/// and the caller gives the `Command` its streams.  The `--list` is for
/// the day the variable means nothing to the program: a harness that is
/// not told which test lists them and exits, where one told nothing at
/// all would run every test — this one among them.
pub fn again(test: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().expect("this program's own name"));
    command.arg("--list").env("__RUST_TEST_INVOKE", test);
    command
}

/// The kernel's word for what a process is doing, as `ps` reads it: the
/// third field of `/proc/<pid>/status` (proc(3)) — `Ready`, `Running`,
/// `Blocked` (in the kernel, waiting: a sleep or a rendezvous) or
/// `Moribund`.
pub fn state(pid: u32) -> String {
    let status =
        std::fs::read_to_string(format!("/proc/{pid}/status")).expect("the process's status file");
    status.split_whitespace().nth(2).expect("the status line's state field").to_owned()
}

/// Waits until the kernel says the process is `Blocked` — a thread parked
/// in a sleep or a rendezvous, a channel's send or receive among them —
/// without sleeping: what takes microseconds under KVM takes far longer
/// under TCG.  A thread that is never there is the test's failure, not its
/// hang.
pub fn wait_blocked(pid: u32) {
    let start = Instant::now();
    loop {
        let state = state(pid);
        if state == "Blocked" {
            return;
        }
        assert!(start.elapsed() < SPIN, "pid {pid} is {state} after {:?}", start.elapsed());
        std::thread::yield_now();
    }
}

/// The note `kill`, as `Child::kill` posts it (proc(3): it cannot be
/// caught).
pub fn kill(pid: u32) {
    let mut note = OpenOptions::new()
        .write(true)
        .open(format!("/proc/{pid}/note"))
        .expect("the process's note file");
    note.write_all(b"kill").expect("the note is posted");
}

/// `#p/<pid>/ctl`'s `waitstop` (plan 09-13): returns when the process has
/// exited, however it exited.  A note that ends the wait early is the
/// kernel's `interrupted`, as a pipe's is, and the wait is taken again.
pub fn wait_for_exit(pid: u32) {
    let mut ctl = OpenOptions::new()
        .write(true)
        .open(format!("/proc/{pid}/ctl"))
        .expect("the process's ctl file");
    for _ in 0..5 {
        if ctl.write_all(b"waitstop").is_ok() {
            return;
        }
    }
    panic!("waitstop on pid {pid} was refused five times: {}", std::io::Error::last_os_error());
}
