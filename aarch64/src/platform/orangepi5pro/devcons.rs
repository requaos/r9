//! Orange Pi 5 Pro console and entropy hooks.
//!
//! Console: `uart2@0xFEB5_0000` driven by `drivers::uart16550`
//! (`DesignWareApb`, 1.5 Mbps).  Entropy: RK3588 TRNG via `board::rng_fill`
//! with the DTB `/chosen/rng-seed` and generic-timer jitter fallbacks.

#![allow(dead_code)]

use core::cell::SyncUnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicUsize, Ordering};

use port::console::Console;
use port::fdt::DeviceTree;
#[cfg(not(test))]
use port::println;

use super::uart::Uart2;

static DTB_VA: AtomicUsize = AtomicUsize::new(0);

pub fn set_dtb_va(va: usize) {
    DTB_VA.store(va, Ordering::Relaxed);
}

pub fn init(dt: &DeviceTree) {
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("devcons: enter\n");
    Console::set_uart(|| {
        #[cfg(platform = "orangepi5pro")]
        crate::pre_mmu::util::putstr_post_mmu("devcons: uart2 new\n");
        let uart = Uart2::new(dt);
        #[cfg(platform = "orangepi5pro")]
        crate::pre_mmu::util::putstr_post_mmu("devcons: uart2 got\n");
        match uart {
            Ok(uart) => {
                #[cfg(platform = "orangepi5pro")]
                crate::pre_mmu::util::putstr_post_mmu("devcons: uart2 init\n");
                if let Err(msg) = uart.init() {
                    println!("orangepi5pro: uart2 init failed: {msg}");
                    return Err("can't initialise uart");
                }
                #[cfg(platform = "orangepi5pro")]
                crate::pre_mmu::util::putstr_post_mmu("devcons: uart2 ready\n");
                super::uart::publish_regs(uart.mmio_clone());

                static UART: SyncUnsafeCell<MaybeUninit<Uart2>> =
                    SyncUnsafeCell::new(MaybeUninit::uninit());
                // SAFETY: set_uart runs once at CPU 0 boot before IRQ
                // unmask; the cell is initialized before its &'static ref
                // escapes and is never written again.
                unsafe {
                    let cons = &mut *UART.get();
                    cons.write(uart);
                    let cons: &'static Uart2 = cons.assume_init_mut();
                    Ok(cons)
                }
            }
            Err(msg) => {
                println!("orangepi5pro: can't initialise uart: {msg:?}");
                Err("can't initialise uart")
            }
        }
    });
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("devcons: set done\n");
    super::mem::log_memory_map(dt);
    #[cfg(platform = "orangepi5pro")]
    crate::pre_mmu::util::putstr_post_mmu("devcons: memlog done\n");
}

#[cfg(dev_exec)]
pub fn cons_read(buf: &mut [u8]) -> usize {
    let serial = super::uart::cons_rx_drain(buf);
    let usb = super::board::usb_kbd_read(&mut buf[serial..]);
    serial + usb
}

#[cfg(dev_exec)]
pub fn rng_seed_read(buf: &mut [u8]) -> usize {
    let hw = super::board::rng_fill(buf);
    if hw > 0 {
        return hw;
    }
    let va = DTB_VA.load(Ordering::Relaxed);
    if va == 0 {
        return 0;
    }
    // SAFETY: va names the live KZERO-mapped DTB reserved in pagealloc.
    let dt = unsafe {
        let prefix = core::slice::from_raw_parts(va as *const u8, port::fdt::FDT_HEADER_SIZE);
        let Ok(total) = port::fdt::DeviceTree::header_totalsize(prefix) else {
            return 0;
        };
        let Ok(dt) =
            port::fdt::DeviceTree::new(core::slice::from_raw_parts(va as *const u8, total))
        else {
            return 0;
        };
        dt
    };
    let Some(chosen) = dt.find_by_path("/chosen") else {
        return 0;
    };
    let Some(prop) = dt.property(&chosen, "rng-seed") else {
        return 0;
    };
    let Some(bytes) = dt.property_value_bytes(&prop) else {
        return 0;
    };
    let n = bytes.len().min(buf.len());
    buf[..n].copy_from_slice(&bytes[..n]);
    n
}

#[cfg(dev_exec)]
pub fn random_jitter() -> u64 {
    super::timer::raw_counter()
        ^ super::timer::raw_counter_freq()
        ^ super::timer::ticks()
}
