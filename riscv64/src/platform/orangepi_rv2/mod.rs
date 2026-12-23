#![allow(dead_code)]
//! Orange Pi RV2 (SpacemiT K1) platform glue for A1 serial bring-up.

#[allow(dead_code)]
pub mod board;
#[allow(dead_code)]
pub mod devcons;
pub mod memmap;
#[cfg(feature = "drv-plic")]
#[allow(dead_code)]
pub mod plic;
#[cfg(any(test, feature = "drv-sdhci"))]
pub mod sd;

use port::console::ConsoleClock;
use port::fdt::DeviceTree;

static CONSOLE_CLOCK: ConsoleClock = ConsoleClock(crate::timer::monotonic_us);

pub fn platform_init(dt: &DeviceTree, hartid: usize) -> port::Result<()> {
    if !board::is_target_board(dt) {
        return Err("orangepi_rv2: DTB lacks spacemit,k1 / xunlong,orangepi-rv2 compatible");
    }
    crate::cache::set_block_size(board::cache_block_size(dt));
    #[cfg(feature = "drv-plic")]
    plic::init(dt, hartid)?;
    #[cfg(not(feature = "drv-plic"))]
    let _ = hartid;
    crate::timer::init(dt);
    port::console::set_clock(&CONSOLE_CLOCK);
    let uart = board::uart_info(dt);
    let plic = board::plic_info(dt);
    port::println!(
        "orangepi_rv2: platform=spacemit-k1 uart={:#x} irq={} shift={} width={} plic={:#x} ndev={}",
        uart.base,
        uart.irq,
        uart.reg_shift,
        uart.reg_io_width,
        plic.map(|p| p.base).unwrap_or(board::PLIC_BASE),
        plic.map(|p| p.ndev).unwrap_or(board::PLIC_NDEV)
    );
    for (base, len) in board::memory_ranges(dt) {
        port::println!("orangepi_rv2: memory {:#x} len {:#x}", base, len);
    }
    for (base, len) in board::reserved_ranges(dt) {
        port::println!("orangepi_rv2: reserved {:#x} len {:#x}", base, len);
    }
    port::println!("orangepi_rv2: low-2GiB DMA mandatory");
    Ok(())
}

pub fn devices_init(dt: &DeviceTree) {
    #[cfg(feature = "drv-sdhci")]
    sd::init(dt);
    let _ = dt;
}

pub fn handle_external_irq() {
    #[cfg(feature = "drv-plic")]
    plic::handle_external_irq();
}
