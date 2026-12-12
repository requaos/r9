// Racy to start.

use core::cell::SyncUnsafeCell;
use core::mem::MaybeUninit;

use crate::uart16550::Uart16550;
use port::{console::Console, fdt::DeviceTree};

pub fn init(dt: &DeviceTree) {
    let uart0_reg = dt
        .find_compatible("uart0")
        .next()
        .and_then(|uart| dt.property_translated_reg_iter(uart).next())
        .and_then(|reg| reg.regblock())
        .unwrap();

    Console::set_uart(|| {
        let mut uart = Uart16550::new(uart0_reg);
        uart.init(115_200);

        static UART: SyncUnsafeCell<MaybeUninit<Uart16550>> =
            SyncUnsafeCell::new(MaybeUninit::uninit());
        // SAFETY: UART is written once by this boot-time registration before
        // any reader exists; Console keeps the returned &'static reference
        // and no second write ever follows.
        unsafe {
            let slot = &mut *UART.get();
            slot.write(uart);
            Ok(slot.assume_init_mut())
        }
    });
}
