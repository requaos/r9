//! QEMU virt PLIC glue over the portable `drivers::plic` driver.

use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};

use port::fdt::DeviceTree;
use drivers::plic::{Plic, PlicRegs, s_context};

use crate::platform::virt::board;

struct MmPlic {
    base: usize,
}

impl PlicRegs for MmPlic {
    fn read32(&self, off: usize) -> u32 {
        // SAFETY: base+off is a PLIC MMIO register mapped by the kernel
        // identity map; volatile 32-bit load is the device access.
        unsafe { ((self.base + off) as *const u32).read_volatile() }
    }

    fn write32(&self, off: usize, val: u32) {
        // SAFETY: base+off is a PLIC MMIO register mapped by the kernel
        // identity map; volatile 32-bit store is the device access.
        unsafe { ((self.base + off) as *mut u32).write_volatile(val) }
    }
}

static BASE: AtomicU64 = AtomicU64::new(0);
static NDEV: AtomicU32 = AtomicU32::new(0);
static HARTS: AtomicUsize = AtomicUsize::new(1);
static UART_IRQ: AtomicU32 = AtomicU32::new(10);
static RX_CLAIMS: AtomicU64 = AtomicU64::new(0);

pub fn init(dt: &DeviceTree, hartid: usize) -> port::Result<()> {
    let info = board::plic_info(dt).ok_or("plic: no PLIC node in DTB")?;
    BASE.store(info.base, Ordering::Release);
    NDEV.store(info.ndev, Ordering::Release);
    HARTS.store(info.harts.max(1), Ordering::Release);
    UART_IRQ.store(board::uart_irq(dt), Ordering::Release);
    let harts = info.harts.clamp(1, drivers::plic::MAX_HARTS);
    let regs = MmPlic { base: info.base as usize };
    let plic = Plic::with_harts(&regs, info.ndev, harts)?;
    let ctx = s_context(hartid);
    plic.init_hart(ctx, info.ndev)?;
    plic.set_threshold(ctx, 0)?;
    let uart = UART_IRQ.load(Ordering::Relaxed);
    plic.set_priority(uart, 1)?;
    plic.enable_irq(ctx, uart)?;
    Ok(())
}

/// Per-hart PLIC context setup for a secondary hart.
pub fn init_secondary(hartid: usize) {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    let ndev = NDEV.load(Ordering::Acquire);
    let harts = HARTS.load(Ordering::Acquire).clamp(1, drivers::plic::MAX_HARTS);
    let regs = MmPlic { base: base as usize };
    let Ok(plic) = Plic::with_harts(&regs, ndev, harts) else { return };
    let ctx = s_context(hartid);
    let _ = plic.init_hart(ctx, ndev);
    let _ = plic.set_threshold(ctx, 0);
    let uart = UART_IRQ.load(Ordering::Relaxed);
    let _ = plic.set_priority(uart, 1);
    let _ = plic.enable_irq(ctx, uart);
}

pub fn uart_irq() -> u32 {
    UART_IRQ.load(Ordering::Relaxed)
}

pub fn base() -> u64 {
    BASE.load(Ordering::Acquire)
}

pub fn ndev() -> u32 {
    NDEV.load(Ordering::Acquire)
}

pub fn rx_claims() -> u64 {
    RX_CLAIMS.load(Ordering::Relaxed)
}

/// Claim and complete external interrupts until none are pending.  The
/// portable PLIC driver does the bounds checks; UART RX bytes are drained
/// and echoed here so a scripted stdin byte proves the route end-to-end.
pub fn handle_external_irq() {
    let base = BASE.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    let ndev = NDEV.load(Ordering::Acquire);
    let harts = HARTS.load(Ordering::Acquire).clamp(1, drivers::plic::MAX_HARTS);
    let regs = MmPlic { base: base as usize };
    let Ok(plic) = Plic::with_harts(&regs, ndev, harts) else { return };
    let hartid = crate::smp::this_cpu().hartid();
    let ctx = s_context(hartid);
    for _ in 0..16 {
        let Ok(Some(irq)) = plic.claim(ctx) else { break };
        if irq == UART_IRQ.load(Ordering::Relaxed) {
            RX_CLAIMS.fetch_add(1, Ordering::Relaxed);
            crate::platform::virt::devcons::handle_rx_irq();
        }
        let _ = plic.complete(ctx, irq);
    }
}
