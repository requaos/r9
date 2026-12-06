//! The console's pins (the backport plan's Initiative 1, as the tree has
//! it).  Homed at the crate root like the port's other test modules — the
//! fakes need std — and one test at a time: the console, its lock and the
//! fake uart are the crate's own statics.
//!
//! Until the split (`console.rs`), everything here reaches the console
//! through `devcons`: its `print` is what the panic handler prints
//! through, on the kernel's one console lock.

use core::cell::Cell;
use core::fmt;
use std::sync::mpsc;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

/// One test at a time.
static ONE: Mutex<()> = Mutex::new(());
/// The fake uart's bytes, as `putb` wrote them.
static OUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static FAKE: FakeUart = FakeUart;
static INSTALLED: OnceLock<()> = OnceLock::new();

/// Where the wedged printer parks — inside `putb`, holding the console
/// lock — until the test lets it go.
struct Wedge {
    released: Mutex<bool>,
    go: Condvar,
    inside: Mutex<bool>,
}

impl Wedge {
    fn new() -> Self {
        Wedge { released: Mutex::new(false), go: Condvar::new(), inside: Mutex::new(false) }
    }
}

static WEDGE: OnceLock<Wedge> = OnceLock::new();
thread_local! {
    static IS_WEDGED: Cell<bool> = const { Cell::new(false) };
}

struct FakeUart;

impl crate::devcons::Uart for FakeUart {
    fn putb(&self, b: u8) {
        if IS_WEDGED.with(Cell::get) {
            let w = WEDGE.get_or_init(Wedge::new);
            *w.inside.lock().unwrap() = true;
            let mut released = w.released.lock().unwrap();
            while !*released {
                released = w.go.wait(released).unwrap();
            }
        }
        // Give the other printers their turn between pieces.
        std::thread::yield_now();
        OUT.lock().unwrap().push(b);
    }
}

fn install() {
    INSTALLED.get_or_init(|| {
        crate::devcons::Console::set_uart(|| Ok(&FAKE));
    });
}

/// The bytes on the wire since `from`.
fn wire_since(from: usize) -> Vec<u8> {
    OUT.lock().unwrap()[from..].to_vec()
}

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A CPU wedged inside a print holds the console lock for good.  A report
/// from another CPU — a panic's — must still reach the wire: it takes the
/// interrupt path's own lock and never the print lock.
#[test]
fn a_report_is_not_silenced_by_a_print_in_progress() {
    let _one = one_at_a_time();
    install();
    let w = WEDGE.get_or_init(Wedge::new);
    *w.released.lock().unwrap() = false;
    *w.inside.lock().unwrap() = false;
    let from = OUT.lock().unwrap().len();

    // The wedged printer: inside `putb` and parked there, the lock held.
    let printer = std::thread::spawn(move || {
        IS_WEDGED.with(|c| c.set(true));
        crate::devcons::print(format_args!("wedged printer {} {}\n", 1, 2));
        IS_WEDGED.with(|c| c.set(false));
    });
    {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !*w.inside.lock().unwrap() {
            assert!(std::time::Instant::now() < deadline, "the printer reached its first byte");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    // The report, from another thread: what the panic handler prints.
    let (done, done_rx) = mpsc::channel();
    let token = "REPORT-5d3c8a91-reached-the-wire";
    let reporter = std::thread::spawn(move || {
        report(format_args!("{token}\n"));
        done.send(()).unwrap();
    });
    let reached = done_rx.recv_timeout(Duration::from_secs(2)).is_ok();

    // Let the wedged printer finish, whatever came of the report.
    *w.released.lock().unwrap() = true;
    w.go.notify_all();
    printer.join().unwrap();
    reporter.join().unwrap();
    assert!(reached, "a report reached the wire while a print was in progress");
    let wire = String::from_utf8_lossy(&wire_since(from)).into_owned();
    assert!(wire.contains(token), "the report is on the wire: {wire:?}");
}

/// What a panic prints through.
fn report(args: fmt::Arguments) {
    crate::devcons::print(args);
}

/// Four printers, each formatting a line of several pieces: every line on
/// the wire is one printer's whole line — the console lock is held across
/// the whole formatted call.
#[test]
fn four_printers_do_not_interleave() {
    let _one = one_at_a_time();
    install();
    let from = OUT.lock().unwrap().len();
    let printers: Vec<_> = (0..4u64)
        .map(|id| {
            std::thread::spawn(move || {
                for n in 0..200u64 {
                    crate::devcons::print(format_args!(
                        "[cpu {id}] val={:#x} n={n}\n",
                        id * 0x1000 + n
                    ));
                }
            })
        })
        .collect();
    for printer in printers {
        printer.join().unwrap();
    }
    let wire = String::from_utf8(wire_since(from)).unwrap();
    let lines: Vec<&str> = wire.split("\r\n").filter(|line| !line.is_empty()).collect();
    assert_eq!(lines.len(), 800, "one line a print");
    for line in lines {
        let Some(rest) = line.strip_prefix("[cpu ") else {
            panic!("a line torn or malformed: {line:?}");
        };
        let mut parts = rest.split(' ');
        let cpu = parts.next().and_then(|c| c.strip_suffix(']'));
        let val =
            parts.next().and_then(|p| p.strip_prefix("val=")).and_then(|v| v.strip_prefix("0x"));
        let n = parts.next().and_then(|p| p.strip_prefix("n="));
        let (Some(cpu), Some(val), Some(n), None) = (cpu, val, n, parts.next()) else {
            panic!("a line torn or malformed: {line:?}");
        };
        let (Ok(cpu), Ok(val), Ok(n)) =
            (cpu.parse::<u64>(), u64::from_str_radix(val, 16), n.parse::<u64>())
        else {
            panic!("a line torn or malformed: {line:?}");
        };
        assert_eq!(val, cpu * 0x1000 + n, "one printer's pieces in one line: {line:?}");
    }
}
