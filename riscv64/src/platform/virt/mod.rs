pub mod board;
pub mod devcons;
pub mod memmap;
pub mod nvme;
pub mod pci;
pub mod plic;

use port::console::ConsoleClock;
use port::fdt::DeviceTree;

static CONSOLE_CLOCK: ConsoleClock = ConsoleClock(crate::timer::monotonic_us);

pub fn platform_init(dt: &DeviceTree, hartid: usize) -> port::Result<()> {
    crate::cache::set_block_size(board::cache_block_size(dt));
    plic::init(dt, hartid)?;
    crate::timer::init(dt);
    port::console::set_clock(&CONSOLE_CLOCK);
    Ok(())
}

pub fn handle_external_irq() {
    plic::handle_external_irq();
}
