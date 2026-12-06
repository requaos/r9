//! The console's pins (the backport plan's Initiative 1, as the tree has
//! it).  Homed at the crate root like the port's other test modules — the
//! fakes need std — and one test at a time: the console and its locks are
//! the crate's own statics, and each test reads only the bytes its own
//! threads wrote (the fake uart tags every byte with its writer).
//!
//! Red first on `main`'s console (`9705013`): a report — what the panic
//! handler prints through — never reached the wire while a printer held
//! the console lock, because both took the same lock.

use core::cell::Cell;
use core::fmt;
use core::sync::atomic::Ordering;
use std::sync::mpsc;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::Duration;

use crate::console::{self, IPRINT_WAIT_US, test_hooks as console_hooks};
use crate::smp::test_hooks as smp_hooks;

/// One test at a time.
static ONE: Mutex<()> = Mutex::new(());
/// The fake uart's bytes, each with the tag of the thread that wrote it.
static OUT: Mutex<Vec<(u8, u8)>> = Mutex::new(Vec::new());
static FAKE: FakeUart = FakeUart;
static INSTALLED: OnceLock<()> = OnceLock::new();

/// The tags a test's threads write under.
const PRINTERS: u8 = 1;
const REPORT: u8 = 2;
const PROBE: u8 = 3;

/// Where the wedged printer parks — inside `putb`, holding the print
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
    /// This thread's tag; a thread with none writes where no test looks.
    static TAG: Cell<u8> = const { Cell::new(0) };
    /// The least interrupt-mask depth any of this thread's bytes went out at.
    static LEAST_MASKED: Cell<usize> = const { Cell::new(usize::MAX) };
    /// The reads of the 1 kHz fake clock.
    static READS: Cell<u64> = const { Cell::new(0) };
}

struct FakeUart;

impl console::Uart for FakeUart {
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
        let depth = smp_hooks::irq_depth();
        LEAST_MASKED.with(|least| {
            if depth < least.get() {
                least.set(depth);
            }
        });
        OUT.lock().unwrap().push((TAG.with(Cell::get), b));
    }
}

fn install() {
    INSTALLED.get_or_init(|| {
        console::Console::set_uart(|| Ok(&FAKE));
    });
}

/// The bytes the threads tagged `tag` wrote since `from`.
fn wire_since(from: usize, tag: u8) -> Vec<u8> {
    OUT.lock().unwrap()[from..].iter().filter(|(by, _)| *by == tag).map(|(_, b)| *b).collect()
}

fn written() -> usize {
    OUT.lock().unwrap().len()
}

fn on_the_wire(wire: &[u8], text: &[u8]) -> bool {
    wire.windows(text.len()).any(|window| window == text)
}

fn one_at_a_time() -> std::sync::MutexGuard<'static, ()> {
    ONE.lock().unwrap_or_else(|e| e.into_inner())
}

/// A CPU wedged inside a print holds the print lock for good.  A report
/// from another CPU — a panic's — must still reach the wire: it takes the
/// interrupt path's own lock and never the print lock.
#[test]
fn a_report_is_not_silenced_by_a_print_in_progress() {
    let _one = one_at_a_time();
    install();
    let w = WEDGE.get_or_init(Wedge::new);
    *w.released.lock().unwrap() = false;
    *w.inside.lock().unwrap() = false;
    let from = written();

    // The wedged printer: inside `putb` and parked there, the lock held.
    let printer = std::thread::spawn(move || {
        TAG.with(|t| t.set(PRINTERS));
        IS_WEDGED.with(|c| c.set(true));
        console::print(format_args!("wedged printer {} {}\n", 1, 2));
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
        TAG.with(|t| t.set(REPORT));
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
    let wire = wire_since(from, REPORT);
    assert!(on_the_wire(&wire, token.as_bytes()), "the report is on the wire: {wire:?}");
}

/// What a panic prints through.
fn report(args: fmt::Arguments) {
    console::iprint(args);
}

/// Four printers, each formatting a line of several pieces: every line on
/// the wire is one printer's whole line — the print lock is held across
/// the whole formatted call.
#[test]
fn four_printers_do_not_interleave() {
    let _one = one_at_a_time();
    install();
    let from = written();
    let printers: Vec<_> = (0..4u64)
        .map(|id| {
            std::thread::spawn(move || {
                TAG.with(|t| t.set(PRINTERS));
                for n in 0..200u64 {
                    console::print(format_args!("[cpu {id}] val={:#x} n={n}\n", id * 0x1000 + n));
                }
            })
        })
        .collect();
    for printer in printers {
        printer.join().unwrap();
    }
    let wire = String::from_utf8(wire_since(from, PRINTERS)).unwrap();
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

/// The interrupt path masks interrupts for its whole length, and leaves
/// the caller's state as it found it.
#[test]
fn the_interrupt_path_masks_interrupts_for_its_whole_length() {
    let _one = one_at_a_time();
    install();
    TAG.with(|t| t.set(PROBE));
    console_hooks::set_clock(None);
    let text = "masked-9e2f-for-its-whole-length";
    console::iprint(format_args!("{text}\n"));
    assert!(LEAST_MASKED.with(Cell::get) >= 1, "every byte went out with interrupts masked");
    assert_eq!(smp_hooks::irq_depth(), 0, "the caller's interrupt state is restored");
    assert!(on_the_wire(&wire_since(0, PROBE), text.as_bytes()), "and it printed");
}

/// Another CPU holds the interrupt path's lock and there is no clock to
/// wait by: one try, and the report prints anyway.
#[test]
fn without_a_clock_the_interrupt_path_tries_its_lock_once() {
    let _one = one_at_a_time();
    install();
    TAG.with(|t| t.set(PROBE));
    console_hooks::set_clock(None);
    let _wedged = console_hooks::hold_iprintlock();
    let from = written();
    let tries = console_hooks::TRIES.load(Ordering::Relaxed);
    let text = "anyway-7c31-without-a-clock";
    console::iprint(format_args!("{text}\n"));
    assert_eq!(console_hooks::TRIES.load(Ordering::Relaxed) - tries, 1, "one try");
    assert!(on_the_wire(&wire_since(from, PROBE), text.as_bytes()), "and it printed anyway");
}

/// The 1 kHz clock: a millisecond a read.
fn fake_clock() -> Option<u64> {
    let read = READS.with(|reads| {
        let read = reads.get();
        reads.set(read + 1);
        read
    });
    Some(read * 1_000)
}

/// Another CPU holds the interrupt path's lock for good: the report
/// waits the bound — no longer — and prints anyway.
#[test]
fn the_interrupt_path_gives_up_its_lock_after_the_bound() {
    let _one = one_at_a_time();
    install();
    TAG.with(|t| t.set(PROBE));
    READS.with(|reads| reads.set(0));
    console_hooks::set_clock(Some(fake_clock));
    let _wedged = console_hooks::hold_iprintlock();
    let from = written();
    let tries = console_hooks::TRIES.load(Ordering::Relaxed);
    let text = "anyway-4b20-after-the-bound";
    console::iprint(format_args!("{text}\n"));
    console_hooks::set_clock(None);
    let reads = READS.with(Cell::get);
    // The first read starts the wait; then one a try, the last past the bound.
    let waits = IPRINT_WAIT_US / 1_000;
    assert!(
        (waits + 1..=waits + 3).contains(&reads),
        "the wait was the bound: {reads} reads of a 1 kHz clock"
    );
    assert_eq!(
        console_hooks::TRIES.load(Ordering::Relaxed) - tries,
        waits as usize,
        "a try a read"
    );
    assert!(on_the_wire(&wire_since(from, PROBE), text.as_bytes()), "and it printed anyway");
}

/// A `print!` in an interrupt handler would wait on the print lock
/// against the CPU it preempted mid-print: it is a panic instead, and the
/// panic prints through the other path.  One handler taken inside
/// another and left again: the outer one is still entered.
#[test]
#[should_panic(expected = "print in interrupt context")]
fn a_print_in_an_interrupt_handler_panics() {
    let _one = one_at_a_time();
    install();
    // This CPU's depth alone: every other test prints on CPU 0.
    smp_hooks::set_cpu_id(9);
    console::enter_interrupt();
    console::enter_interrupt();
    console::leave_interrupt();
    console::print(format_args!("{}\n", "from a handler"));
}

/// An architecture that leaves the interrupt mask as it found it
/// (aarch64, from EL1) takes one handler inside another: the mark is a
/// depth, and the CPU is back in thread context when the OUTERMOST one
/// has left.
#[test]
fn a_nested_handler_is_left_when_the_outermost_one_returns() {
    let _one = one_at_a_time();
    install();
    smp_hooks::set_cpu_id(10);
    assert!(!console::in_interrupt());
    console::enter_interrupt();
    console::enter_interrupt();
    console::leave_interrupt();
    assert!(console::in_interrupt(), "the outer handler is still entered");
    console::leave_interrupt();
    assert!(!console::in_interrupt(), "out of the handler");
    // And the tripwire agrees: this print is a thread-context one.
    TAG.with(|t| t.set(PROBE));
    let text = "after-the-outermost-8a13";
    let from = written();
    console::print(format_args!("{text}\n"));
    assert!(on_the_wire(&wire_since(from, PROBE), text.as_bytes()));
}
