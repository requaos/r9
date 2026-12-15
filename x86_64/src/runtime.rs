#![cfg(not(test))]

extern crate alloc;

use alloc::alloc::Layout;
use core::panic::PanicInfo;
use port::iprintln;

#[panic_handler]
pub fn panic(info: &PanicInfo) -> ! {
    // Use the bounded interrupt print path: the panicking CPU may already hold
    // the normal console lock.
    iprintln!("{info}\n");
    #[allow(clippy::empty_loop)]
    loop {}
}

#[alloc_error_handler]
fn oom(layout: Layout) -> ! {
    // The layout + arena high-water on the wire: an oom with the arena
    // full names a leak or an era-capacity gap; an oom with arena LEFT
    // names a fragmentation/size-class failure (the quick/misc lists
    // could not serve a fit the tail still had room for).
    let (used, total) = crate::allocator::heap_stats();
    panic!("oom: {layout:?} arena used {used:#x} of {total:#x}");
}
