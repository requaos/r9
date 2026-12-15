#![cfg(not(test))]

extern crate alloc;

use alloc::alloc::Layout;
use core::panic::PanicInfo;

#[cfg(not(test))]
use port::iprintln;

// Panic reporting must also work before scheduling starts.
#[panic_handler]
pub fn panic(info: &PanicInfo) -> ! {
    // Use the bounded interrupt print path: the panicking CPU may already hold
    // the normal console lock.
    iprintln!("{}\n", info);

    #[allow(clippy::empty_loop)]
    loop {}
}

#[alloc_error_handler]
fn oom(layout: Layout) -> ! {
    panic!("oom: size={} align={} (arena exhausted)", layout.size(), layout.align());
}
