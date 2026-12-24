// Console UART for QEMU virt (ns16550a) with UART RX IRQ drain.

use core::cell::SyncUnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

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

const RX_CAP: usize = 256;
static RX_BUF: SyncUnsafeCell<[u8; RX_CAP]> = SyncUnsafeCell::new([0; RX_CAP]);
static RX_HEAD: AtomicUsize = AtomicUsize::new(0);
static RX_TAIL: AtomicUsize = AtomicUsize::new(0);

fn rx_push(byte: u8) {
    let head = RX_HEAD.load(Ordering::Relaxed);
    let tail = RX_TAIL.load(Ordering::Acquire);
    if head.wrapping_sub(tail) >= RX_CAP {
        return;
    }
    // SAFETY: single-producer (IRQ) / single-consumer ring; the slot at
    // head is written before head is published with Release.
    unsafe { (*RX_BUF.get())[head % RX_CAP] = byte };
    RX_HEAD.store(head.wrapping_add(1), Ordering::Release);
}

/// Drain received bytes for port::devcons::read.
pub fn cons_read(buf: &mut [u8]) -> usize {
    let mut n = 0usize;
    while n < buf.len() {
        let tail = RX_TAIL.load(Ordering::Relaxed);
        let head = RX_HEAD.load(Ordering::Acquire);
        if tail == head {
            break;
        }
        // SAFETY: the consumer owns the slot at tail until it publishes tail.
        let byte = unsafe { (*RX_BUF.get())[tail % RX_CAP] };
        RX_TAIL.store(tail.wrapping_add(1), Ordering::Release);
        buf[n] = byte;
        n += 1;
    }
    if n < buf.len() && UART_BASE.load(Ordering::Relaxed) != 0 {
        for _ in 0..64 {
            if n >= buf.len() || uart_read(5) & 0x1 == 0 {
                break;
            }
            buf[n] = uart_read(0);
            n += 1;
            RX_BYTES.fetch_add(1, Ordering::Relaxed);
        }
    }
    n
}

/// Drain the UART RX FIFO into the console ring; called from the PLIC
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
        rx_push(byte);
    }
}
