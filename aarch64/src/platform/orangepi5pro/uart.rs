//! RK3588S `uart2` console (0xFEB5_0000, DesignWare APB 16550-compatible).
//!
//! 1,500,000 baud 8N1 from the 24 MHz xin24m clock (divisor 1), 32-bit MMIO
//! with `reg-shift = 2`, GIC SPI 333 -> INTID 365.  TX/RX go through
//! `drivers::uart16550` (`UartKind::DesignWareApb`) which handles the DW
//! busy-detect quirk on LCR writes.

#![allow(dead_code)]

use core::cell::SyncUnsafeCell;

use port::Result;
use port::console::Uart;
use port::fdt::DeviceTree;
use port::mem::PhysRange;
#[cfg(dev_exec)]
use drivers::uart16550::LSR_DR;
use drivers::uart16550::{LSR_THRE, REG_LSR, Uart16550, UartConfig, UartKind};

use super::drivers::Mmio;
use crate::deviceutil::map_device_register;
use crate::vm::PageSize;

pub const UART2_BASE: u64 = 0xFEB5_0000;
pub const UART2_SIZE: usize = 0x100;
pub const UART2_BAUD: u32 = 1_500_000;
pub const UART2_CLOCK_HZ: u32 = 24_000_000;
pub const UART2_SPI: u32 = 333;
/// GIC INTID for SPI 333 (SPIs start at INTID 32).
pub const UART2_INTID: u32 = 32 + UART2_SPI;
pub const CONSOLE_INTID: u32 = UART2_INTID;
/// Compatibility alias for the console INTID name used by raspi4b/virt.
pub const AUX_UART_INTID: u32 = CONSOLE_INTID;

fn uart_config() -> UartConfig {
    UartConfig {
        kind: UartKind::DesignWareApb,
        clock_hz: Some(UART2_CLOCK_HZ),
        baud: UART2_BAUD,
        preserve_baud: false,
    }
}

fn find_uart2_physrange(dt: &DeviceTree) -> PhysRange {
    for node in dt
        .find_compatible("rockchip,rk3588-uart")
        .chain(dt.find_compatible("snps,dw-apb-uart"))
    {
        if let Some(reg) = dt
            .property_translated_reg_iter(node)
            .next()
            .and_then(|reg| reg.regblock())
        {
            let range = PhysRange::from(&reg);
            if range.start().addr() == UART2_BASE {
                return range;
            }
        }
    }
    PhysRange::with_len(UART2_BASE, UART2_SIZE)
}

pub struct Uart2 {
    mmio: Mmio,
}

impl Uart2 {
    pub fn new(dt: &DeviceTree) -> Result<Uart2> {
        let range = find_uart2_physrange(dt);
        let len = range.size().max(UART2_SIZE);
        #[cfg(platform = "orangepi5pro")]
        crate::pre_mmu::util::putstr_post_mmu("uart2: mapping\n");
        let virt = map_device_register("uart2", PhysRange::with_len(range.start().addr(), len), PageSize::Page4K)?;
        #[cfg(platform = "orangepi5pro")]
        crate::pre_mmu::util::putstr_post_mmu("uart2: mapped\n");
        Ok(Uart2 { mmio: Mmio::new(virt) })
    }

    pub fn init(&self) -> Result<()> {
        let uart = Uart16550::new(&self.mmio, uart_config());
        uart.init()?;
        // RTS/DTR deasserted; modem control lines not wired on the 3-pin header.
        self.mmio.write32(4 << 2, 0);
        Ok(())
    }

    pub fn mmio(&self) -> &Mmio {
        &self.mmio
    }

    pub fn mmio_clone(&self) -> Mmio {
        self.mmio.clone()
    }
}

impl Uart for Uart2 {
    fn putb(&self, b: u8) {
        let uart = Uart16550::new(&self.mmio, uart_config());
        let _ = uart.putb(b);
    }
}

static UART_REGS: SyncUnsafeCell<Option<Mmio>> = SyncUnsafeCell::new(None);

/// Publish the mapped UART registers once at boot before IRQ unmask.
pub fn publish_regs(mmio: Mmio) {
    // SAFETY: called once from CPU 0 boot context before IRQ unmask and
    // secondary startup; read-only thereafter.
    unsafe { *UART_REGS.get() = Some(mmio) };
}

fn with_mmio<R>(f: impl FnOnce(&Mmio) -> R) -> Option<R> {
    // SAFETY: UART_REGS is write-once at boot before IRQ unmask.
    let range = unsafe { &*UART_REGS.get() };
    range.as_ref().map(f)
}

/// Arm the UART RX interrupt (IER.RDI).
pub fn init_rx() {
    with_mmio(|mmio| {
        let uart = Uart16550::new(mmio, uart_config());
        let _ = uart.enable_irq();
    });
}

pub fn rx_irq() {
    #[cfg(not(dev_exec))]
    rx_irq_echo();
    #[cfg(dev_exec)]
    rx_irq_cons_buffer();
}

#[cfg(not(dev_exec))]
fn rx_irq_echo() {
    with_mmio(|mmio| {
        let uart = Uart16550::new(mmio, uart_config());
        uart.handle_irq(|b| {
            let _ = uart.putb(b);
        });
    });
}

pub fn poll_tx_flush() {
    with_mmio(|mmio| {
        while mmio.read32(REG_LSR << 2) & LSR_THRE == 0 {
            core::hint::spin_loop();
        }
    });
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
static CONS_RX: port::mcslock::IrqSpinLock<ConsRxRing> =
    port::mcslock::IrqSpinLock::new("orangepi5pro-cons-rx", port::smp::LockRank::Console, ConsRxRing::new());

#[cfg(dev_exec)]
pub fn rx_irq_cons_buffer() {
    with_mmio(|mmio| {
        let node = port::mcslock::LockNode::new();
        let mut buf = CONS_RX.lock(&node);
        let uart = Uart16550::new(mmio, uart_config());
        uart.handle_irq(|b| {
            let head = buf.head;
            let next = (head + 1) % CONS_RX_CAP;
            if next != buf.tail {
                buf.data[head] = b;
                buf.head = next;
            } else {
                buf.overruns += 1;
            }
        });
    });
}

#[cfg(dev_exec)]
pub fn cons_rx_poll() {
    if cons_rx_fifo_pending() == Some(true) {
        rx_irq_cons_buffer();
    }
}

#[cfg(dev_exec)]
pub fn cons_rx_drain(out: &mut [u8]) -> usize {
    let node = port::mcslock::LockNode::new();
    let mut buf = CONS_RX.lock(&node);
    let mut n = 0;
    while n < out.len() && buf.tail != buf.head {
        out[n] = buf.data[buf.tail];
        buf.tail = (buf.tail + 1) % CONS_RX_CAP;
        n += 1;
    }
    n
}

#[cfg(dev_exec)]
pub fn cons_rx_pending() -> bool {
    let node = port::mcslock::LockNode::new();
    let buf = CONS_RX.lock(&node);
    buf.tail != buf.head
}

#[cfg(dev_exec)]
pub fn cons_rx_fifo_pending() -> Option<bool> {
    with_mmio(|mmio| mmio.read32(REG_LSR << 2) & LSR_DR != 0)
}

#[cfg(dev_exec)]
pub fn cons_rx_ring_pos() -> (usize, usize) {
    let node = port::mcslock::LockNode::new();
    let buf = CONS_RX.lock(&node);
    (buf.head, buf.tail)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uart2_intid_matches_spi_333() {
        assert_eq!(UART2_INTID, 365);
        assert_eq!(CONSOLE_INTID, 365);
        assert_eq!(UART2_CLOCK_HZ / (16 * UART2_BAUD), 1);
    }
}
