//! Raspberry Pi 4B console and entropy hooks.

use core::cell::SyncUnsafeCell;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::param::KZERO;
use crate::platform::raspi3b::uartmini::MiniUart;
use port::console::{Console, Uart};
use port::fdt::DeviceTree;
#[cfg(not(test))]
use port::println;

static DTB_VA: AtomicUsize = AtomicUsize::new(0);

/// Post-MMU console backed by the KZERO+0xFE21_5000 mapping vminit installs,
/// active from line 1 of main9 until `init(&dt)` installs the DTB-mapped UART.
struct EarlyMiniUart;

impl Uart for EarlyMiniUart {
    fn putb(&self, b: u8) {
        const AUX_MU_IO_VA: usize = KZERO + 0xFE21_5040;
        const AUX_MU_LSR_VA: usize = KZERO + 0xFE21_5054;
        // SAFETY: vminit mapped 0xFE21_5000..0xFE21_6000 as rw_device at KZERO+PA.
        unsafe {
            while core::ptr::read_volatile(AUX_MU_LSR_VA as *const u32) & (1 << 5) == 0 {
                core::hint::spin_loop();
            }
            core::ptr::write_volatile(AUX_MU_IO_VA as *mut u32, u32::from(b));
        }
    }
}

static EARLY_UART: EarlyMiniUart = EarlyMiniUart;

pub fn init_early() {
    Console::set_uart(|| Ok(&EARLY_UART));
}

pub fn set_dtb_va(va: usize) {
    DTB_VA.store(va, Ordering::Relaxed);
}

pub fn init(dt: &DeviceTree) {
    Console::set_uart(|| {
        let uart = MiniUart::new_with_map_ranges(dt);
        match uart {
            Ok(uart) => {
                uart.init();
                super::pl011::publish_miniuart(uart.miniuart_virtrange.clone());

                static UART: SyncUnsafeCell<MaybeUninit<MiniUart>> =
                    SyncUnsafeCell::new(MaybeUninit::uninit());
                // SAFETY: set_uart runs once at CPU 0 boot before IRQ unmask;
                // the cell is initialized before its &'static ref escapes.
                unsafe {
                    let cons = &mut *UART.get();
                    cons.write(uart);
                    let cons: &'static MiniUart = cons.assume_init_mut();
                    Ok(cons)
                }
            }
            Err(msg) => {
                println!("can't initialise uart: {msg:?}");
                Err("can't initialise uart")
            }
        }
    });
}

#[cfg(dev_exec)]
pub fn cons_read(buf: &mut [u8]) -> usize {
    let serial = super::pl011::cons_rx_drain(buf);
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
}
