pub mod devcons;

use port::fdt::DeviceTree;

pub fn platform_init(_dt: &DeviceTree, _hartid: usize) -> port::Result<()> {
    Ok(())
}

pub fn handle_external_irq() {}
