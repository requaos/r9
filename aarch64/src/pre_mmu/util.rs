#![allow(dead_code)]

// Functions to be called in early bootup phase, typically before the MMU has been enabled.
// This shouldn't normally be used for anything other than debugging at very early init.

use core::ops::{BitAndAssign, BitOrAssign};
use core::ptr::{read_volatile, write_volatile};

use crate::vm::Table;

const MMIO_BASE: u32 = 0xfe000000;
const AUX: u32 = MMIO_BASE + 0x00215000;
const AUX_ENABLES: u32 = AUX + 0x04;
const AUX_MU: u32 = AUX + 0x40;
const AUX_MU_IO: u32 = AUX_MU + 0x00; // AUX IO data register
const AUX_MU_IER: u32 = AUX_MU + 0x04;
const AUX_MU_IIR: u32 = AUX_MU + 0x08;
const AUX_MU_LCR: u32 = AUX_MU + 0x0c;
const AUX_MU_MCR: u32 = AUX_MU + 0x10;
const AUX_MU_LSR: u32 = AUX_MU + 0x14;
const AUX_MU_CNTL: u32 = AUX_MU + 0x20;
const AUX_MU_BAUD: u32 = AUX_MU + 0x28;

const GPIO: u32 = MMIO_BASE + 0x00200000;
const GPFSEL1: u32 = GPIO + 0x04;
const GPIO_PUP_PDN_CNTRL_REG0: u32 = GPIO + 0xe4;

// Set up a very early uart.  The full drivers live under platform/; this
// code is just enough to help debug the early stage.
//
// Raspi: the miniuart (see platform/raspi3b/uartmini.rs).
// Virt: nothing -- qemu pre-configures the PL011 (DR writes work even with
// UARTEN clear; qemu pre-configures the PL011).
// Orange Pi 5 Pro: nothing -- U-Boot already set uart2 to 1.5 Mbps; the
// early putc writes its THR directly.
// Any build without a platform cfg (the crate's default features, which
// `cargo xtask check` compiles) takes the raspi variants, as it did before
// the Orange Pi split them off.
#[cfg(not(any(platform = "virt", platform = "orangepi5pro")))]
#[unsafe(no_mangle)]
pub extern "C" fn init_early_uart() {
    // Calculate the baudrate to be inserted into AUX_MU_BAUD
    const UART_CLOCK: u32 = 500000000;
    const UART_BAUDRATE: u32 = 115200;
    const UART_BAUDRATE_REG: u32 = (UART_CLOCK / (UART_BAUDRATE * 8)) - 1;

    // Initialise the miniuart
    // SAFETY: raspi MMIO at the fixed BCM283x addresses, identity-mapped
    // pre-MMU (the early-console floor; volatile register semantics).
    unsafe {
        write_or_volatile(AUX_ENABLES as *mut u32, 1);
        write_volatile(AUX_MU_CNTL as *mut u32, 0);
        write_volatile(AUX_MU_LCR as *mut u32, 3);
        write_volatile(AUX_MU_MCR as *mut u32, 0);
        write_volatile(AUX_MU_IER as *mut u32, 0);
        write_volatile(AUX_MU_IIR as *mut u32, 0xc6);
        write_volatile(AUX_MU_BAUD as *mut u32, UART_BAUDRATE_REG);
    }

    // Initialise GPIO pins for minuart
    // SAFETY: as above — GPIO/MMIO registers at fixed raspi addresses,
    // identity-mapped pre-MMU.
    unsafe {
        // Set up GPIO pin 14 pull up/down state
        // Mask all but bits 28:29
        write_and_volatile(GPIO_PUP_PDN_CNTRL_REG0 as *mut u32, 0xcfffffff);

        // Set GPIO pins 14 to be used for ALT5 - UART1 (miniuart)
        let mut gpfsel1_val = read_volatile(GPFSEL1 as *const u32);
        // Mask all but bits 12:14 (pin 14)
        gpfsel1_val &= 0xffff8fff;
        // Pin 14, ALT5
        gpfsel1_val |= 0x00002000;
        write_volatile(GPFSEL1 as *mut u32, gpfsel1_val);

        // Set up GPIO pin 15 pull up/down state
        // Mask all but bits 30:31
        write_and_volatile(GPIO_PUP_PDN_CNTRL_REG0 as *mut u32, 0x3fffffff);

        // Set GPIO pins 15 to be used for ALT5 - UART1 (miniuart)
        let mut gpfsel1_val = read_volatile(GPFSEL1 as *const u32);
        // Mask all but bits 15:17 (pin 15)
        gpfsel1_val &= 0xfffc7fff;
        // Pin 15, ALT5
        gpfsel1_val |= 0x00010000;
        write_volatile(GPFSEL1 as *mut u32, gpfsel1_val);
    }

    // Enable miniuart
    // SAFETY: as above.
    unsafe {
        write_volatile(AUX_MU_CNTL as *mut u32, 3);
    }
}

#[cfg(any(platform = "virt", platform = "orangepi5pro"))]
#[unsafe(no_mangle)]
pub extern "C" fn init_early_uart() {}

// Extern no mangle so we can call from asm if necessary
//
// Raspi: miniuart -- poll LSR bit5 (THRE), then write the IO data register.
// Virt: PL011 at the fixed PA 0x09000000 -- poll FR bit5 (TXFF), then write
// DR (offset 0x00).
// Orange Pi 5 Pro: DW-APB uart2 at 0xFEB50000 (reg-shift 2) -- poll LSR
// bit5 (THRE), then write THR.  U-Boot left uart2 running at 1.5 Mbps.
// The raspi variants also serve a build with no platform cfg (see
// `init_early_uart` above).
#[cfg(not(any(platform = "virt", platform = "orangepi5pro")))]
#[unsafe(no_mangle)]
pub extern "C" fn init_early_uart_putc(b: u8) {
    // SAFETY: the raspi miniuart's fixed MMIO addresses, identity-mapped
    // pre-MMU (the early-console floor).
    unsafe {
        while read_volatile(AUX_MU_LSR as *const u32) & (1 << 5) == 0 {
            core::hint::spin_loop();
        }
        write_volatile(AUX_MU_IO as *mut u32, b as u32);
    }
}

#[cfg(platform = "virt")]
#[unsafe(no_mangle)]
pub extern "C" fn init_early_uart_putc(b: u8) {
    const PL011_BASE: u32 = 0x0900_0000;
    const PL011_DR: u32 = PL011_BASE; // DR is at offset 0x00
    const PL011_FR: u32 = PL011_BASE + 0x18;

    // SAFETY: qemu's virt machine maps the PL011 at the fixed PA
    // 0x0900_0000, identity-mapped pre-MMU (and vminit keeps the alias);
    // volatile MMIO — the early-console floor (pre-driver, pre-lock).
    unsafe {
        while read_volatile(PL011_FR as *const u32) & (1 << 5) != 0 {
            core::hint::spin_loop();
        }
        write_volatile(PL011_DR as *mut u32, b as u32);
    }
}

#[cfg(platform = "orangepi5pro")]
#[unsafe(no_mangle)]
pub extern "C" fn init_early_uart_putc(b: u8) {
    const UART2_BASE: u32 = 0xFEB5_0000;
    const UART2_THR: u32 = UART2_BASE;
    const UART2_LSR: u32 = UART2_BASE + 5 * 4; // reg-shift = 2

    // SAFETY: the RK3588S uart2 registers at the fixed PA 0xFEB5_0000,
    // identity-mapped pre-MMU; U-Boot already configured the baud/line
    // settings and the 40-pin uart2 mux.  Volatile MMIO — the early-console
    // floor (pre-driver, pre-lock).
    unsafe {
        while read_volatile(UART2_LSR as *const u32) & (1 << 5) == 0 {
            core::hint::spin_loop();
        }
        write_volatile(UART2_THR as *mut u32, b as u32);
    }
}

pub fn putstr(s: &str) {
    for b in s.bytes() {
        init_early_uart_putc(b);
    }
}

/// Post-MMU early console (orangepi5pro): vminit maps uart2 at
/// KZERO + 0xFEB5_0000, so this works from the first instruction of main9
/// before the real console is registered.
#[cfg(platform = "orangepi5pro")]
pub fn putstr_post_mmu(s: &str) {
    const UART2_BASE: usize = crate::param::KZERO + 0xFEB5_0000;
    const UART2_THR: usize = UART2_BASE;
    const UART2_LSR: usize = UART2_BASE + 5 * 4;
    for &b in s.as_bytes() {
        // SAFETY: vminit mapped this uart2 page as rw_device in the kernel
        // table; volatile MMIO — the early-console floor.
        unsafe {
            while read_volatile(UART2_LSR as *const u32) & (1 << 5) == 0 {
                core::hint::spin_loop();
            }
            write_volatile(UART2_THR as *mut u32, b as u32);
        }
    }
}

#[cfg(platform = "orangepi5pro")]
pub struct EarlyUart;

#[cfg(platform = "orangepi5pro")]
impl port::console::Uart for EarlyUart {
    fn putb(&self, b: u8) {
        putstr_post_mmu(core::str::from_utf8(&[b]).unwrap_or(""));
    }
}

/// Install the mapped uart2 as the console before devcons::init so panics
/// and early println! calls are visible.
#[cfg(platform = "orangepi5pro")]
pub fn install_early_console() {
    static UART: EarlyUart = EarlyUart;
    port::console::Console::set_uart(|| Ok(&UART));
}

pub fn putu64h(v: u64) {
    putstr("0x");
    for i in 0..16 {
        let a = ((v >> ((15 - i) * 4)) & 0xf) as u8;
        if a < 10 {
            init_early_uart_putc(('0' as u8 + a) as u8);
        } else {
            init_early_uart_putc(('a' as u8 + a - 10) as u8);
        }
    }
}

pub fn puttable(table: &Table) {
    putstr("table (");
    putu64h(table as *const _ as u64);
    putstr("):\n");
    for i in 0..512 {
        let entry = table.entries[i as usize].0;
        if entry == 0 {
            continue;
        }
        putstr("  [");
        putu64h(i);
        putstr("]: ");
        putu64h(entry);
        putstr("\n");
    }
}

/// MMIO read-modify-write (the named MMIO-volatility floor): the caller's
/// dst names a live mapped device register.
unsafe fn write_or_volatile<T: BitOrAssign>(dst: *mut T, val: T) {
    // SAFETY: the caller (init_early_uart) passes the fixed raspi MMIO
    // register addresses, mapped identity pre-MMU; volatile because the
    // hardware, not the compiler, owns the semantics.
    unsafe {
        let mut new_val = read_volatile(dst);
        new_val |= val;
        write_volatile(dst, new_val);
    }
}

/// MMIO read-modify-write (the named MMIO-volatility floor): the caller's
/// dst names a live mapped device register.
unsafe fn write_and_volatile<T: BitAndAssign>(dst: *mut T, val: T) {
    // SAFETY: write_or_volatile's contract.
    unsafe {
        let mut new_val = read_volatile(dst);
        new_val &= val;
        write_volatile(dst, new_val);
    }
}
