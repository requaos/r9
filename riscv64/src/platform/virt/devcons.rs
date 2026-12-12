// Racy to start.

use core::cell::SyncUnsafeCell;
use core::mem::MaybeUninit;

use crate::uart16550::Uart16550;
use port::{console::Console, fdt::DeviceTree};

pub fn init(dt: &DeviceTree) {
    let ns16550a_reg = dt
        .find_compatible("ns16550a")
        .next()
        .and_then(|uart| dt.property_translated_reg_iter(uart).next())
        .and_then(|reg| reg.regblock())
        .unwrap();

    Console::set_uart(|| {
        let mut uart = Uart16550::new(ns16550a_reg);
        uart.init(115_200);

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
