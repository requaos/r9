//! Simple UART driver to get started.

use core::sync::atomic::{AtomicU64, Ordering};

/// qemu q35's -serial rides the architectural COM1 16550 — a fixed
/// platform fact of the machine model (devcons registers this port).
pub const COM1: u16 = 0x3f8;

// 16550 register offsets from the base port.
const RBR: u16 = 0; // receive buffer (read; the read pops the byte)
#[cfg(dev_exec)]
const IER: u16 = 1; // interrupt enable
const FCR: u16 = 2; // FIFO control
const LSR: u16 = 5; // line status
/// LSR bit 0: receiver data ready.
const LSR_DATA_READY: u8 = 0x01;
/// LSR bit 1: receiver overrun (a byte was lost before the guest read it).
const LSR_OVERRUN: u8 = 0x02;

/// IER bit 0: received-data-available interrupt.
#[cfg(dev_exec)]
const IER_RDA: u8 = 0x01;
/// FCR bits 2:0: enable and clear both 16-byte FIFOs (16550A).  Leaving
/// the FIFO disabled keeps QEMU in 8250 one-byte-RBR mode, where a TCG
/// burst overruns the single holding register instead of backpressuring
/// the host chardev.
const FCR_ENABLE_CLEAR: u8 = 0x07;

/// The per-sweep drain bound: a flooding peer cannot starve the tick or
/// pin the RX IRQ handler; leftover bytes stay in the hardware FIFO and
/// re-assert the level line (or wait for the next 1 ms tick poll).
const RX_DRAIN_BOUND: usize = 64;

/// The IDT vector COM1's RX line is armed at — the next spare in the
/// 0x20..=0x3F IRQ span (timer 0x20, NIC 0x21, disks 0x22).
#[cfg(dev_exec)]
pub const COM1_VECTOR: u8 = 0x23;

/// Hardware RX overruns reported by LSR_OVERRUN.  The 16550 discards a
/// byte on overrun; counting it here makes the loss visible instead of
/// silent.
static RX_HW_OVERRUNS: AtomicU64 = AtomicU64::new(0);

pub fn putb(port: u16, b: u8) {
    // SAFETY: CPL 0 port write to the 16550's THR at `port` (callers
    // pass COM1, the architectural q35 console port — the const's doc);
    // `outb` has no memory operands and cannot fault at ring 0.
    unsafe {
        crate::pio::outb(port, b);
    }
}

/// Enable the 16550A's 16-byte RX/TX FIFOs (and clear them).  This is
/// the hardware half of the byte-loss fix: with FIFO mode on, QEMU's
/// serial_can_receive1 backpressures the host chardev once the 16-byte
/// RX FIFO fills; with it off, the 1-byte RBR overruns under a TCG feed
/// burst and the byte is gone before the tick ever polls.
pub fn enable_fifo(port: u16) {
    // SAFETY: CPL 0 port write to the 16550's FCR at the fixed COM1
    // offset; `outb` has no memory operands and cannot fault at ring 0.
    unsafe {
        crate::pio::outb(port + FCR, FCR_ENABLE_CLEAR);
    }
}

/// Account one LSR sample: count a hardware overrun (the LSR read
/// clears it) and report whether a byte is ready in the RBR.
fn note_lsr(lsr: u8, overruns: &AtomicU64) -> bool {
    if lsr & LSR_OVERRUN != 0 {
        overruns.fetch_add(1, Ordering::Relaxed);
    }
    lsr & LSR_DATA_READY != 0
}

/// Read one received byte if the 16550 holds one, counting a hardware
/// overrun on the way past LSR.  The RBR read has the pop side effect,
/// so it runs only behind the ready bit; the LSR read clears OE.
pub fn getb_checked(port: u16) -> Option<u8> {
    // SAFETY: port I/O to the fixed COM1 offsets — the LSR read is
    // side-effect-free apart from clearing the overrun latch and the RBR
    // read pops exactly the ready byte.
    unsafe {
        let lsr = crate::pio::inb(port + LSR);
        if note_lsr(lsr, &RX_HW_OVERRUNS) { Some(crate::pio::inb(port + RBR)) } else { None }
    }
}

/// Arm the 16550 RX interrupt (IER.RDA).  Called inside the pre-sti
/// arming window; the IOAPIC line stays masked until its own enable.
#[cfg(dev_exec)]
pub fn init_rx_irq(port: u16) {
    // SAFETY: CPL 0 port write to the fixed COM1 IER offset; `outb` has
    // no memory operands and cannot fault at ring 0.
    unsafe {
        crate::pio::outb(port + IER, IER_RDA);
    }
}

/// The raw-port sweep guard (not(dev_exec)) — see rx_echo's doc.
/// Rank-100 leaf lock: never acquires anything while held.
#[cfg(not(dev_exec))]
static SERIAL: port::mcslock::IrqSpinLock<()> =
    port::mcslock::IrqSpinLock::new("uart16550", port::smp::LockRank::Console, ());

/// The polled console-RX sweep: drain every LSR-ready byte and echo it
/// back.  This is the bring-up console's RX path — the timer's tick
/// sweep calls it (IRQ-driven RX is only armed in the exec profile), and
/// qemu's socket serial never self-echoes, so the gate's typed probe can
/// only reappear on the wire through this path: the echo proves the
/// bytes entered the kernel.  The drain is bounded (a flooding peer
/// cannot starve the tick).
///
/// SMP-03 (D-22): the sweep runs under the SERIAL IrqSpinLock
/// (`LockRank::Console`, 100) — with per-CPU LAPIC timers (05-12) a
/// tick can fire on ANY CPU, and two concurrent echo sweeps would race
/// the LSR poll against the RBR pop (a byte read twice, or a ready byte
/// missed).  The lock serializes the sweep; byte-level interleave with
/// the devcons println path (CONS-serialized) stays possible and is
/// cosmetic only — `outb` is byte-atomic.
#[cfg(not(dev_exec))]
pub fn rx_echo(port: u16) {
    let node = port::mcslock::LockNode::new();
    let _guard = SERIAL.lock(&node);
    for _ in 0..RX_DRAIN_BOUND {
        match getb_checked(port) {
            Some(b) => putb(port, b),
            None => break,
        }
    }
}

// The console RX ring (dev_exec) — the x64 re-key of aarch64's PL011
// RX ring (pl011.rs): the producer is COM1's RX IRQ (with the tick's
// polled sweep as backup) and the devcons input engine's drain hook is
// the reader (syscall context).
//
// SMP-03 (D-22): with per-CPU LAPIC timers (05-12) the producer (IRQ or
// tick sweep) and the reader (a blocked proc's drain) can run on
// DIFFERENT CPUs, so the ring is guarded by the CONS_RX IrqSpinLock at
// `LockRank::Console` (100) — the aarch64 05-10 CONS_RX conversion
// verbatim.  The single-writer/single-reader lock-free discipline is
// retired.
//
// The ring exists so typed bytes survive between the IRQ/tick that
// collected them and the reader that drains them: rc's blocked #c/cons
// read is woken by cons_input_wake (proc.rs) and drains in its own
// syscall context when it re-enters the input engine.  NO echo ever
// happens from IRQ/tick context (the Console MCS lock may be held by
// the interrupted syscall context — the aarch64 P8 no-Console-in-IRQ
// rule): the cooked echo moves to devcons's input engine, which emits
// through the echo hook (the device-write path) from READER context,
// after the INPUT lock drops.
//
// 14-07: without this the typed bytes were echoed to the wire by the
// bring-up sweep and DISCARDED — the chain's interactive gate (the
// composed smoke) is the first consumer of console RX on x86_64, and
// rc's read errored on the missing hooks instead ("cons read path not
// initialized", main.rs's registration note).
//
// 2026-12: CAP rises 256 -> 4096 (port::devcons::INPUT_CAP) and every
// drop is counted with AtomicU64s; cons_rx_drain warns loudly after the
// RING lock drops.  The old silent 256-byte ring corrupted a multi-line
// TCG feed, which in turn let a local factotum refusal masquerade as a
// CRL mount refusal in the mesh gates.
#[cfg(any(dev_exec, test))]
mod cons_rx {
    use core::sync::atomic::{AtomicU64, Ordering};

    #[cfg(dev_exec)]
    use port::mcslock::{IrqSpinLock, LockNode};
    #[cfg(dev_exec)]
    use port::smp::LockRank;

    const CAP: usize = 4096;

    /// Bytes refused because the software ring was full.  Counted even
    /// though the 16-byte hardware FIFO plus the reader's 4 KiB queue
    /// make this a shouldn't-happen; a non-zero delta is printed by
    /// cons_rx_drain.
    static RX_RING_DROPS: AtomicU64 = AtomicU64::new(0);

    struct ConsRx {
        bytes: [u8; CAP],
        head: usize,
        tail: usize,
        len: usize,
    }

    impl ConsRx {
        const fn empty() -> ConsRx {
            ConsRx { bytes: [0; CAP], head: 0, tail: 0, len: 0 }
        }

        /// Push one byte; a full ring refuses it and bumps `drops`.
        fn push(&mut self, b: u8, drops: &AtomicU64) -> bool {
            if self.len == CAP {
                drops.fetch_add(1, Ordering::Relaxed);
                return false;
            }
            self.bytes[self.head] = b;
            self.head = (self.head + 1) % CAP;
            self.len += 1;
            true
        }

        fn pop(&mut self) -> Option<u8> {
            if self.len == 0 {
                return None;
            }
            let b = self.bytes[self.tail];
            self.tail = (self.tail + 1) % CAP;
            self.len -= 1;
            Some(b)
        }

        fn pending(&self) -> bool {
            self.len != 0
        }
    }

    /// The ring, guarded by an IrqSpinLock at LockRank::Console (100) —
    /// SMP-03: the IRQ/tick producer and the syscall reader serialize
    /// here on any CPU.
    #[cfg(dev_exec)]
    static RING: IrqSpinLock<ConsRx> =
        IrqSpinLock::new("cons_rx", LockRank::Console, ConsRx::empty());

    /// The producer sweep (COM1 RX IRQ and the tick's backup poll): drain
    /// every LSR-ready byte into the ring, counting overruns on the way.
    /// Bounded so a flooding peer cannot pin the handler; a full ring
    /// drops with a counter bump, never grows unbounded.
    #[cfg(dev_exec)]
    pub fn rx_ring_buffer(port: u16) {
        let node = LockNode::new();
        let mut guard = RING.lock(&node);
        let rx = &mut *guard;
        for _ in 0..super::RX_DRAIN_BOUND {
            let Some(b) = super::getb_checked(port) else { break };
            rx.push(b, &RX_RING_DROPS);
        }
    }

    /// devcons's drain hook: drain up to `buf.len()` bytes from the
    /// ring; 0 when empty.  Called from the devcons input engine's drain
    /// hook (syscall context); the RING lock serializes against the
    /// IRQ/tick producer on any CPU.  Fault deltas are reported AFTER
    /// the RING guard drops (Console is a leaf rank — never nest it).
    #[cfg(dev_exec)]
    pub fn cons_rx_drain(buf: &mut [u8]) -> usize {
        let drops_before = RX_RING_DROPS.load(Ordering::Relaxed);
        let overruns_before = super::RX_HW_OVERRUNS.load(Ordering::Relaxed);
        let n = {
            let node = LockNode::new();
            let mut rx = RING.lock(&node);
            let mut n = 0;
            while n < buf.len() {
                let Some(b) = rx.pop() else { break };
                buf[n] = b;
                n += 1;
            }
            n
        };
        let drops = RX_RING_DROPS.load(Ordering::Relaxed);
        let overruns = super::RX_HW_OVERRUNS.load(Ordering::Relaxed);
        if drops != drops_before || overruns != overruns_before {
            port::println!(
                "uart16550: WARNING: RX byte loss: ring_drops +{} ({} total), hw_overruns +{} ({} total)",
                drops.saturating_sub(drops_before),
                drops,
                overruns.saturating_sub(overruns_before),
                overruns
            );
        }
        n
    }

    /// The non-empty peek for the cons-wake hook — a LOCKED read under
    /// RING (SMP-03): brief, IRQ-safe from IRQ/tick context; a wake that
    /// misses a mid-poll byte retries at the next tick (1 ms), and a
    /// spurious wake just re-blocks after the reader's drain finds
    /// nothing.
    #[cfg(dev_exec)]
    pub fn cons_rx_pending() -> bool {
        let node = LockNode::new();
        let rx = RING.lock(&node);
        rx.pending()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        // The 2026-12 fault class: a 4 KiB feed must wrap the ring at
        // exactly CAP, not truncate at the old 256-byte bound.
        #[test]
        fn ring_wraps_across_the_4096_byte_boundary() {
            assert_eq!(CAP, 4096, "CAP must match port::devcons::INPUT_CAP");
            let mut ring = ConsRx::empty();
            let drops = AtomicU64::new(0);
            for i in 0..CAP {
                assert!(ring.push((i & 0xff) as u8, &drops));
            }
            assert_eq!(drops.load(Ordering::Relaxed), 0);
            assert!(ring.pending());
            for i in 0..CAP / 2 {
                assert_eq!(ring.pop(), Some((i & 0xff) as u8));
            }
            for i in 0..CAP / 2 {
                assert!(ring.push(((i + CAP / 2) & 0xff) as u8, &drops));
            }
            for i in CAP / 2..CAP {
                assert_eq!(ring.pop(), Some((i & 0xff) as u8));
            }
            for i in 0..CAP / 2 {
                assert_eq!(ring.pop(), Some(((i + CAP / 2) & 0xff) as u8));
            }
            assert!(!ring.pending());
            assert_eq!(ring.pop(), None);
            assert_eq!(drops.load(Ordering::Relaxed), 0);
        }

        #[test]
        fn rx_ring_drops_counter_increments_on_overflow() {
            let before = RX_RING_DROPS.load(Ordering::Relaxed);
            let mut ring = ConsRx::empty();
            for _ in 0..CAP {
                assert!(ring.push(0xa5, &RX_RING_DROPS));
            }
            for _ in 0..5 {
                assert!(!ring.push(0x5a, &RX_RING_DROPS));
            }
            assert_eq!(RX_RING_DROPS.load(Ordering::Relaxed), before + 5);
            for _ in 0..CAP {
                assert_eq!(ring.pop(), Some(0xa5));
            }
            assert_eq!(ring.pop(), None);
        }
    }
}

#[cfg(dev_exec)]
pub use cons_rx::{cons_rx_drain, cons_rx_pending, rx_ring_buffer};

/// The COM1 RX interrupt entry (trap dispatch): drain the FIFO into the
/// ring, then wake any console reader.  The RING guard drops before the
/// PROC_TABLE take (Console is a leaf rank); the level line deasserts
/// after the drain, before the dispatcher's EOI.
#[cfg(dev_exec)]
pub fn rx_irq() {
    rx_ring_buffer(COM1);
    if cons_rx_pending() {
        crate::proc::cons_input_wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Hardware overrun reporting: LSR_OVERRUN is counted on every LSR
    // sample, and a byte-ready LSR still returns true.
    #[test]
    fn hw_overrun_counter_reports_lsr_overrun() {
        let before = RX_HW_OVERRUNS.load(Ordering::Relaxed);
        assert!(note_lsr(LSR_DATA_READY, &RX_HW_OVERRUNS));
        assert_eq!(RX_HW_OVERRUNS.load(Ordering::Relaxed), before);
        assert!(!note_lsr(LSR_OVERRUN, &RX_HW_OVERRUNS));
        assert_eq!(RX_HW_OVERRUNS.load(Ordering::Relaxed), before + 1);
        assert!(note_lsr(LSR_DATA_READY | LSR_OVERRUN, &RX_HW_OVERRUNS));
        assert_eq!(RX_HW_OVERRUNS.load(Ordering::Relaxed), before + 2);
    }
}
