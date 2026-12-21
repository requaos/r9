//! Mini UART RX ring and IRQ/poll facade for Raspberry Pi 4B.
//!
//! Exposes the same `pl011` console-RX surface consumed by `proc.rs`,
//! `timer.rs`, and `devcons.rs`, backed by BCM2711 AUX Mini UART (`uart1`,
//! GIC SPI 93 -> INTID 125).

use core::cell::SyncUnsafeCell;

use crate::regblock::RegBlock;
use crate::registers::{AUX_MU_IER, AUX_MU_IO, AUX_MU_LSR};
#[cfg(dev_exec)]
use port::mcslock::{IrqSpinLock, LockNode};
#[cfg(dev_exec)]
use port::smp::LockRank;

/// BCM2711 AUX interrupt (GIC SPI 93 -> INTID 32 + 93).
pub const AUX_UART_INTID: u32 = 125;

static UART_REGS: SyncUnsafeCell<Option<RegBlock>> = SyncUnsafeCell::new(None);

/// Publish the mapped Mini UART registers once at boot before IRQ unmask.
pub fn publish_miniuart(regs: RegBlock) {
    // SAFETY: called once from CPU 0 boot context before IRQ unmask and
    // secondary startup; read-only thereafter.
    unsafe { *UART_REGS.get() = Some(regs) };
}

/// Enable Mini UART RX interrupts (AUX_MU_IER bit 0).
pub fn init_rx() {
    // SAFETY: UART_REGS is write-once at boot before IRQ unmask.
    let range = unsafe { &*UART_REGS.get() };
    if let Some(regs) = range.as_ref() {
        regs.write(AUX_MU_IER, 1);
    }
}

pub fn rx_irq() {
    #[cfg(not(dev_exec))]
    rx_irq_echo();
    #[cfg(dev_exec)]
    rx_irq_cons_buffer();
}

#[cfg(not(dev_exec))]
fn rx_irq_echo() {
    // SAFETY: UART_REGS is write-once at boot before IRQ unmask.
    let range = unsafe { &*UART_REGS.get() };
    let Some(regs) = range.as_ref() else { return };
    while regs.read(AUX_MU_LSR) & 1 != 0 {
        let b = (regs.read(AUX_MU_IO) & 0xff) as u8;
        while regs.read(AUX_MU_LSR) & (1 << 5) == 0 {}
        regs.write(AUX_MU_IO, u32::from(b));
    }
}

#[cfg(dev_exec)]
const CONS_RX_CAP: usize = 256;

#[cfg(dev_exec)]
struct ConsRxRing {
    data: [u8; CONS_RX_CAP],
    head: usize,
    tail: usize,
    overruns: usize,
}

#[cfg(dev_exec)]
impl ConsRxRing {
    const fn new() -> Self {
        Self { data: [0; CONS_RX_CAP], head: 0, tail: 0, overruns: 0 }
    }
}

#[cfg(dev_exec)]
static CONS_RX: IrqSpinLock<ConsRxRing> =
    IrqSpinLock::new("raspi4b-cons-rx", LockRank::Console, ConsRxRing::new());

#[cfg(dev_exec)]
pub fn rx_irq_cons_buffer() {
    // SAFETY: UART_REGS is write-once at boot before IRQ unmask.
    let range = unsafe { &*UART_REGS.get() };
    let Some(regs) = range.as_ref() else { return };
    let node = LockNode::new();
    let mut buf = CONS_RX.lock(&node);
    while regs.read(AUX_MU_LSR) & 1 != 0 {
        let b = (regs.read(AUX_MU_IO) & 0xff) as u8;
        let next = (buf.head + 1) % CONS_RX_CAP;
        if next != buf.tail {
            let head = buf.head;
            buf.data[head] = b;
            buf.head = next;
        } else {
            buf.overruns += 1;
        }
    }
}

#[cfg(dev_exec)]
pub fn cons_rx_poll() {
    rx_irq_cons_buffer();
}

#[cfg(dev_exec)]
pub fn cons_rx_drain(out: &mut [u8]) -> usize {
    let node = LockNode::new();
    let mut buf = CONS_RX.lock(&node);
    let mut n = 0;
    while n < out.len() && buf.tail != buf.head {
        let tail = buf.tail;
        out[n] = buf.data[tail];
        buf.tail = (tail + 1) % CONS_RX_CAP;
        n += 1;
    }
    n
}

#[cfg(dev_exec)]
pub fn cons_rx_pending() -> bool {
    let node = LockNode::new();
    let buf = CONS_RX.lock(&node);
    buf.tail != buf.head
}

#[cfg(dev_exec)]
pub fn cons_rx_fifo_pending() -> Option<bool> {
    // SAFETY: UART_REGS is write-once at boot before IRQ unmask.
    let range = unsafe { &*UART_REGS.get() };
    range.as_ref().map(|regs| regs.read(AUX_MU_LSR) & 1 != 0)
}

#[cfg(dev_exec)]
pub fn cons_rx_ring_pos() -> (usize, usize) {
    let node = LockNode::new();
    let buf = CONS_RX.lock(&node);
    (buf.head, buf.tail)
}
