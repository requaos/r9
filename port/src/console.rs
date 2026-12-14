//! console — the kernel's two print paths and the lock each takes.
//!
//! `print!` and `println!` are for THREAD context.  One lock
//! ([`PRINTLOCK`]) is held across the whole formatted call: the default
//! `fmt::Write` calls `write_str` once a piece (each literal and each
//! formatted argument), and with the lock taken a piece two CPUs' lines
//! interleave mid-line — first seen when the x86_64 `-smp 2` boot began
//! running processes on both CPUs (`process 2 exited: "fault: text
//! page-in va=` — two lines in one), and every gate marker is a line.
//!
//! `iprint!` and `iprintln!` are for INTERRUPT, exception-dump and PANIC
//! context — Plan 9's `iprint`, in the shape the donor `r9os/r9` keeps
//! it (backported 2026-12-06: `docs/upstream_backport_plan.md`,
//! Initiative 1 as the tree has it).  They mask interrupts, never touch
//! [`PRINTLOCK`], and try [`IPRINTLOCK`] — once without a clock, for at
//! most [`IPRINT_WAIT_US`] with one — then print anyway.  So a CPU
//! wedged inside a `print!` (holding `PRINTLOCK` for good) cannot
//! silence another CPU's panic report, and an interrupt handler cannot
//! deadlock against the CPU it preempted mid-print.
//!
//! # Three rules
//!
//! * **No `Display` or `Debug` implementation prints.**  `print!` does
//!   not re-enter: a `print!` made while formatting inside a `print!`
//!   waits on `PRINTLOCK` for its own holder, for good.  (The panic
//!   handler prints through `iprint!`, so a formatting panic is still
//!   reported.)
//! * **`print!` in an interrupt handler panics** ("print in interrupt
//!   context"): it would wait on `PRINTLOCK` against the CPU it
//!   preempted mid-print.  An architecture marks its handler —
//!   [`enter_interrupt`] and [`leave_interrupt`] around the dispatch —
//!   and `iprint!` is the path there.
//! * **An `iprint!` in a live interrupt handler stays short** — under 80
//!   bytes (about 7 ms on a 115200-baud line, where a byte is 87 µs),
//!   since interrupts are masked for its whole length.  Multi-line
//!   dumps belong to fatal traps and panics, where nothing is left to
//!   delay.
//!
//! The lock order is fixed: [`PRINTLOCK`] and [`IPRINTLOCK`] are leaves
//! (a uart's `putb` takes nothing above its own register access), and
//! the uart cell's lock is held for the copy of a reference alone.  No
//! path holds one print lock while taking the other.

use core::fmt;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::Result;
use crate::mcslock::{Lock, LockGuard, LockNode, OnceStatic};
use crate::smp;

const BACKSPACE: u8 = b'H' - b'@';

/// The console's byte sink.  `putb` takes no lock above its own
/// register access and never prints: both print locks are leaves.
pub trait Uart: Sync {
    fn putb(&self, b: u8);
}

/// The registered uart: a SHARED `&'static dyn Uart` (putb is a `&self`
/// method) — no `&'static mut` ever enters the console.  Set once at
/// boot; each print copies the reference out and lets go of the cell at
/// once, so neither print lock is ever held across this one.
static UART: Lock<Option<&'static dyn Uart>> = Lock::new("cons-uart", None);
type MirrorHook = fn(&[u8]);
static MIRROR: Lock<Option<MirrorHook>> = Lock::new("cons-mirror", None);

pub fn set_mirror(hook: MirrorHook) {
    let node = LockNode::new();
    *MIRROR.lock(&node) = Some(hook);
}

fn mirror(bytes: &[u8]) {
    let node = LockNode::new();
    if let Some(hook) = *MIRROR.lock(&node) {
        hook(bytes);
    }
}

fn has_mirror() -> bool {
    let node = LockNode::new();
    MIRROR.lock(&node).is_some()
}

/// The thread-context print lock, held across a whole formatted call.
static PRINTLOCK: Lock<()> = Lock::new("cons", ());

/// The interrupt- and panic-context print lock.  Only ever tried: a
/// waiter queues nothing it could be left holding.
static IPRINTLOCK: Lock<()> = Lock::new("iprint", ());

/// How long the interrupt path keeps trying its lock while another CPU
/// holds it, before printing anyway: the donor's 100 ms.
pub const IPRINT_WAIT_US: u64 = 100_000;

/// How many interrupt handlers deep the calling CPU is — the `print!`
/// tripwire.  A depth, not a flag: an architecture that leaves the
/// interrupt mask as it found it (aarch64, from EL1) takes one handler
/// inside another, and the CPU is out of interrupt context when the
/// outermost one has left.  Raised by the architecture's entry
/// ([`enter_interrupt`]), one slot a CPU, read without a lock.
static IN_INTERRUPT: [AtomicU32; smp::MAX_CPUS] = [const { AtomicU32::new(0) }; smp::MAX_CPUS];

/// The architecture's monotonic microseconds, for the interrupt path's
/// bounded wait: `None` until the counter exists, and then the wait is
/// one try.
#[derive(Clone, Copy)]
pub struct ConsoleClock(pub fn() -> Option<u64>);

/// Registered once at boot, like the SMP hooks (`port::smp`); read
/// without a lock, so the interrupt path takes none for it.
static CLOCK: OnceStatic<ConsoleClock> = OnceStatic::new();

/// Register the arch-side clock.  A second registration is a boot bug.
pub fn set_clock(clock: &'static ConsoleClock) {
    CLOCK.publish(clock);
}

fn clock() -> Option<u64> {
    #[cfg(test)]
    if let Some(now) = test_hooks::clock_override() {
        return now();
    }
    CLOCK.get().and_then(|clock| (clock.0)())
}

/// The registered uart, copied out from under its cell's lock.
fn uart() -> Option<&'static dyn Uart> {
    let node = LockNode::new();
    *UART.lock(&node)
}

/// Mark the calling CPU as inside an interrupt handler: around the
/// dispatch, and cleared before anything that may leave it (a
/// reschedule).
pub fn enter_interrupt() {
    if let Some(depth) = IN_INTERRUPT.get(smp::current_cpu_id()) {
        depth.fetch_add(1, Ordering::Relaxed);
    }
}

/// The calling CPU's interrupt handler is done — one level of it.
pub fn leave_interrupt() {
    if let Some(depth) = IN_INTERRUPT.get(smp::current_cpu_id()) {
        depth.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Whether the calling CPU is inside an interrupt handler.
pub fn in_interrupt() -> bool {
    IN_INTERRUPT.get(smp::current_cpu_id()).is_some_and(|depth| depth.load(Ordering::Relaxed) != 0)
}

/// Console is what should be used in almost all cases, as it ensures
/// threadsafe use of the console.
pub struct Console;

impl Console {
    /// Register the uart.  Called once at boot, before the second CPU
    /// starts; a failed registration leaves nothing to print to.  The
    /// uart is built first: the cell's lock is held for one store.
    pub fn set_uart<F>(uart_fn: F)
    where
        F: FnOnce() -> Result<&'static dyn Uart>,
    {
        let uart = uart_fn().ok();
        let node = LockNode::new();
        *UART.lock(&node) = uart;
    }

    /// One piece under the print lock.  Prefer `print!`: a line printed
    /// a piece at a time interleaves with another CPU's.
    pub fn putstr(&mut self, s: &str) {
        let node = LockNode::new();
        let held = printlock(&node);
        write_all(uart(), s.as_bytes());
        drop(held);
        mirror(s.as_bytes());
    }
}

/// The console's byte sink once a print lock is held.  Every piece of a
/// formatted line goes through this, so one lock covers the WHOLE line.
struct Locked<'a> {
    uart: Option<&'a dyn Uart>,
    mirror: Option<Mirror>,
}

impl fmt::Write for Locked<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        write_all(self.uart, s.as_bytes());
        if let Some(mirror) = &mut self.mirror {
            fmt::Write::write_str(mirror, s)?;
        }
        Ok(())
    }
}

struct Mirror {
    bytes: [u8; 2048],
    len: usize,
}

impl Mirror {
    fn new() -> Self {
        Self { bytes: [0; 2048], len: 0 }
    }

    fn finish(self) {
        mirror(&self.bytes[..self.len]);
    }
}

impl fmt::Write for Mirror {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let n = s.len().min(self.bytes.len() - self.len);
        self.bytes[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

fn write_all(uart: Option<&dyn Uart>, bytes: &[u8]) {
    if let Some(uart) = uart {
        for &b in bytes {
            putb(uart, b);
        }
    }
}

/// Take the thread-context print lock — not from an interrupt handler.
fn printlock(node: &LockNode) -> LockGuard<'_, ()> {
    assert!(
        !in_interrupt(),
        "print in interrupt context — the interrupt and panic path is iprint!"
    );
    PRINTLOCK.lock(node)
}

impl fmt::Write for Console {
    /// Format first, then hold one console lock across the UART write.
    /// The optional framebuffer mirror runs after that lock is released.
    fn write_fmt(&mut self, args: fmt::Arguments<'_>) -> fmt::Result {
        let node = LockNode::new();
        let held = printlock(&node);
        let mut locked = Locked { uart: uart(), mirror: has_mirror().then(Mirror::new) };
        let result = fmt::write(&mut locked, args);
        drop(held);
        if let Some(mirror) = locked.mirror {
            mirror.finish();
        }
        result
    }

    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.putstr(s);
        Ok(())
    }
}

/// Thread context: the rendered UART write under [`PRINTLOCK`], interrupts
/// unmasked.  Panics in an interrupt handler.
pub fn print(args: fmt::Arguments) {
    use fmt::Write;
    let mut cons: Console = Console {};
    cons.write_fmt(args).unwrap();
}

/// Interrupt, exception-dump and panic context: interrupts masked,
/// [`IPRINTLOCK`] tried and never required, [`PRINTLOCK`] never taken.
pub fn iprint(args: fmt::Arguments) {
    let saved = smp::irq_save_disable();
    let node = LockNode::new();
    let held = iprint_can_lock(&node);
    let _ = fmt::write(&mut Locked { uart: uart(), mirror: None }, args);
    drop(held);
    smp::irq_restore(saved);
}

/// [`IPRINTLOCK`] when it is free, or when it frees itself within
/// [`IPRINT_WAIT_US`]; `None` when neither — the caller prints anyway.
/// One try without a clock.
fn iprint_can_lock(node: &LockNode) -> Option<LockGuard<'_, ()>> {
    if let Some(held) = try_iprintlock(node) {
        return Some(held);
    }
    let started = clock()?;
    while clock().is_some_and(|now| now.saturating_sub(started) < IPRINT_WAIT_US) {
        if let Some(held) = try_iprintlock(node) {
            return Some(held);
        }
    }
    None
}

fn try_iprintlock(node: &LockNode) -> Option<LockGuard<'_, ()>> {
    #[cfg(test)]
    test_hooks::count_try();
    IPRINTLOCK.try_lock(node)
}

/// Write bytes VERBATIM to the console uart under [`PRINTLOCK`] — the
/// devcons DEVICE write path, called from syscall context.  Unlike the
/// kernel print path there is no `\n`→`\r\n` cooking: device writes are
/// byte-exact (the 9front devcons conswrite shape), which is what lets
/// user-visible marker strings originate from the EL0 binary's own
/// pwrite path rather than from a kernel print on its behalf.  Returns
/// the number of bytes written.
pub fn write_bytes(buf: &[u8]) -> usize {
    let node = LockNode::new();
    let held = printlock(&node);
    let Some(uart) = uart() else {
        // Console never initialised (pre-devcons::init) — the write goes
        // nowhere, but a syscall-era caller always has a registered uart.
        return 0;
    };
    for &b in buf {
        uart.putb(b);
    }
    drop(held);
    mirror(buf);
    buf.len()
}

#[macro_export]
macro_rules! println {
    () => ($crate::print!("\n"));
    ($($arg:tt)*) => ($crate::print!("{}\n", format_args!($($arg)*)));
}

#[macro_export]
macro_rules! print {
    ($($args:tt)*) => {{
        $crate::console::print(format_args!($($args)*))
    }};
}

/// The interrupt and panic path's `println!`.
#[macro_export]
macro_rules! iprintln {
    () => ($crate::iprint!("\n"));
    ($($arg:tt)*) => ($crate::iprint!("{}\n", format_args!($($arg)*)));
}

/// The interrupt and panic path's `print!`.
#[macro_export]
macro_rules! iprint {
    ($($args:tt)*) => {{
        $crate::console::iprint(format_args!($($args)*))
    }};
}

fn putb(uart: &dyn Uart, b: u8) {
    if b == b'\n' {
        uart.putb(b'\r');
    } else if b == BACKSPACE {
        uart.putb(b);
        uart.putb(b' ');
    }
    uart.putb(b);
}

#[cfg(test)]
pub(crate) mod test_hooks {
    use super::{IPRINTLOCK, PRINTLOCK};
    use core::cell::Cell;
    use core::sync::atomic::{AtomicUsize, Ordering};

    use crate::mcslock::{LockGuard, LockNode};

    thread_local! {
        /// This thread's fake clock; `None`: none registered.
        static CLOCK: Cell<Option<fn() -> Option<u64>>> = const { Cell::new(None) };
    }

    /// The tries of `IPRINTLOCK` the interrupt path has made, all
    /// threads together.
    pub static TRIES: AtomicUsize = AtomicUsize::new(0);

    /// A fake clock for this thread.
    pub fn set_clock(now: Option<fn() -> Option<u64>>) {
        CLOCK.with(|clock| clock.set(now));
    }

    pub(super) fn clock_override() -> Option<fn() -> Option<u64>> {
        CLOCK.with(Cell::get)
    }

    pub(super) fn count_try() {
        TRIES.fetch_add(1, Ordering::Relaxed);
    }

    /// A lock node that outlives the function, for a guard a test holds.
    fn node() -> &'static LockNode {
        Box::leak(Box::new(LockNode::new()))
    }

    /// Hold the thread-context print lock, as a wedged printer would.
    pub fn hold_printlock() -> LockGuard<'static, ()> {
        PRINTLOCK.lock(node())
    }

    /// Hold the interrupt path's lock, as a wedged CPU mid-report would.
    pub fn hold_iprintlock() -> LockGuard<'static, ()> {
        IPRINTLOCK.lock(node())
    }
}
