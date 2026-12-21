#[allow(dead_code)]
pub mod board;
#[allow(dead_code)]
pub mod devcons;
pub mod memmap;
#[cfg(all(feature = "drv-nvme", feature = "drv-dwc-pcie"))]
#[allow(dead_code)]
pub mod nvme;
#[cfg(feature = "drv-dwc-pcie")]
#[allow(dead_code)]
pub mod pci;
#[cfg(feature = "drv-plic")]
#[allow(dead_code)]
pub mod plic;

use port::console::ConsoleClock;
use port::fdt::DeviceTree;

static CONSOLE_CLOCK: ConsoleClock = ConsoleClock(crate::timer::monotonic_us);

pub fn platform_init(dt: &DeviceTree, hartid: usize) -> port::Result<()> {
    crate::cache::set_block_size(board::cache_block_size(dt));
    #[cfg(feature = "drv-plic")]
    plic::init(dt, hartid)?;
    #[cfg(not(feature = "drv-plic"))]
    let _ = hartid;
    crate::timer::init(dt);
    port::console::set_clock(&CONSOLE_CLOCK);
    Ok(())
}

pub fn handle_external_irq() {
    #[cfg(feature = "drv-plic")]
    plic::handle_external_irq();
}
