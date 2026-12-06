#![cfg(not(test))]

extern crate alloc;

use alloc::alloc::Layout;
use core::panic::PanicInfo;

#[cfg(not(test))]
use port::iprintln;

// TODO
//  - Add qemu integration test
#[panic_handler]
pub fn panic(info: &PanicInfo) -> ! {
    // Through `iprint!` (2026-12-06): the panicking CPU may hold the
    // print lock itself (a panic inside a `print!`) or another may be
    // wedged inside one — either way a `print!` here would wait for its
    // own holder and the report never reach the wire.
    iprintln!("{}\n", info);

    #[allow(clippy::empty_loop)]
    loop {}
}

#[alloc_error_handler]
fn oom(layout: Layout) -> ! {
    panic!("oom: size={} align={} (arena exhausted)", layout.size(), layout.align());
}
