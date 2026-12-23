//! Orange Pi RV2 serial console: K1 `uart0` XScale/PXA 16550 at 0xD401_7000.

#![allow(dead_code)]

use core::cell::SyncUnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use drivers::uart16550::{LSR_THRE, REG_LSR, Uart16550, UartConfig, UartIo, UartKind};
use port::console::{Console, Uart};
use port::fdt::DeviceTree;

use super::board;

#[derive(Clone, Copy)]
pub struct Rv2UartIo {
    base: usize,
}

impl Rv2UartIo {
    const fn new(base: usize) -> Self {
        Self { base }
    }
}

impl UartIo for Rv2UartIo {
    fn read_reg(&self, reg_index: usize) -> u32 {
        let addr = self.base + (reg_index << board::UART_REG_SHIFT);
        // SAFETY: addr is the K1 uart0 register window in the identity-mapped
        // kernel address space; the 32-bit volatile load is the device access.
        unsafe { (addr as *const u32).read_volatile() }
    }

    fn write_reg(&self, reg_index: usize, val: u32) {
        let addr = self.base + (reg_index << board::UART_REG_SHIFT);
        // SAFETY: as read_reg; volatile 32-bit store to a uart0 register.
        unsafe { (addr as *mut u32).write_volatile(val) }
    }
}

fn uart_config() -> UartConfig {
    UartConfig {
        kind: UartKind::XScalePxa,
        clock_hz: Some(board::UART_CLOCK_HZ),
        baud: board::UART_BAUD,
        preserve_baud: false,
    }
}

pub struct Rv2Console {
    base: usize,
}

impl Uart for Rv2Console {
    fn putb(&self, b: u8) {
        let io = Rv2UartIo::new(self.base);
        let uart = Uart16550::new(&io, uart_config());
        let _ = uart.putb(b);
    }
}

static UART_BASE: AtomicUsize = AtomicUsize::new(0);
static RX_BYTES: AtomicU64 = AtomicU64::new(0);

pub fn init(dt: &DeviceTree) {
    let info = board::uart_info(dt);
    if info.reg_shift != board::UART_REG_SHIFT || info.reg_io_width != board::UART_REG_IO_WIDTH {
        // The K1 uart0 binding is reg-shift=2/reg-io-width=4; refuse to
        // silently drive a different width if a malformed DTB is supplied.
        return;
    }
    UART_BASE.store(info.base as usize, Ordering::Release);
    Console::set_uart(|| {
        let io = Rv2UartIo::new(info.base as usize);
        let uart = Uart16550::new(&io, uart_config());
        if let Err(err) = uart.init() {
            return Err(err);
        }
        static CONS: SyncUnsafeCell<MaybeUninit<Rv2Console>> =
            SyncUnsafeCell::new(MaybeUninit::uninit());
        // SAFETY: CONS is written once during single-hart boot before any
        // reader exists; Console keeps the returned &'static reference.
        unsafe {
            let slot = &mut *CONS.get();
            slot.write(Rv2Console { base: info.base as usize });
            Ok(slot.assume_init_mut())
        }
    });
}

pub fn rx_bytes() -> u64 {
    RX_BYTES.load(Ordering::Relaxed)
}

pub fn handle_rx_irq() {
    let base = UART_BASE.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    let io = Rv2UartIo::new(base);
    let uart = Uart16550::new(&io, uart_config());
    uart.handle_irq(|byte| {
        RX_BYTES.fetch_add(1, Ordering::Relaxed);
        let _ = uart.putb(byte);
    });
}

#[allow(dead_code)]
pub fn poll_tx() {
    let base = UART_BASE.load(Ordering::Acquire);
    if base == 0 {
        return;
    }
    let io = Rv2UartIo::new(base);
    while io.read_reg(REG_LSR) & LSR_THRE == 0 {
        core::hint::spin_loop();
    }
}
