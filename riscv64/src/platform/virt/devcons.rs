// Console UART for QEMU virt (ns16550a) with UART RX IRQ drain.

use core::cell::SyncUnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::uart16550::Uart16550;
use port::{console::Console, fdt::DeviceTree};

static UART_BASE: AtomicU64 = AtomicU64::new(0);
static RX_BYTES: AtomicU64 = AtomicU64::new(0);

pub fn init(dt: &DeviceTree) {
    let ns16550a_reg = dt
        .find_compatible("ns16550a")
        .next()
        .and_then(|uart| dt.property_translated_reg_iter(uart).next())
        .and_then(|reg| reg.regblock())
        .unwrap();
    UART_BASE.store(ns16550a_reg.addr, Ordering::Release);

    Console::set_uart(|| {
        let mut uart = Uart16550::new(ns16550a_reg);
        uart.init(115_200);
        uart.enable_rx_irq();

        static CONS: SyncUnsafeCell<MaybeUninit<Uart16550>> =
            SyncUnsafeCell::new(MaybeUninit::uninit());
        // SAFETY: CONS is written once by this boot-time registration before
        // any reader exists; Console keeps the returned &'static reference
        // and no second write ever follows.
        unsafe {
            let cons = &mut *CONS.get();
            cons.write(uart);
            Ok(cons.assume_init_mut())
        }
    });
}

pub fn rx_bytes() -> u64 {
    RX_BYTES.load(Ordering::Relaxed)
}

fn uart_read(off: usize) -> u8 {
    let base = UART_BASE.load(Ordering::Relaxed) as usize;
    // SAFETY: base is the UART MMIO base from the DTB and off is a
    // 16550 register offset; volatile load is the device access.
    unsafe { ((base + off) as *const u8).read_volatile() }
}

fn uart_write(off: usize, val: u8) {
    let base = UART_BASE.load(Ordering::Relaxed) as usize;
    // SAFETY: as uart_read; volatile store to a 16550 register.
    unsafe { ((base + off) as *mut u8).write_volatile(val) }
}

/// Drain the UART RX FIFO and echo bytes back; called from the PLIC
/// external interrupt handler (interrupt context).
pub fn handle_rx_irq() {
    if UART_BASE.load(Ordering::Relaxed) == 0 {
        return;
    }
    for _ in 0..64 {
        if uart_read(5) & 0x1 == 0 {
            break;
        }
        let byte = uart_read(0);
        RX_BYTES.fetch_add(1, Ordering::Relaxed);
        for _ in 0..100_000 {
            if uart_read(5) & 0x20 != 0 {
                break;
            }
        }
        uart_write(0, byte);
    }
}
