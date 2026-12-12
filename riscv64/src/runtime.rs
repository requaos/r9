#![cfg(not(test))]

extern crate alloc;

use alloc::alloc::Layout;
use core::arch::asm;
use core::panic::PanicInfo;

use port::{iprint, iprintln};

#[unsafe(no_mangle)]
extern "C" fn eh_personality() {}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    // Through `iprint!` (2026-12-06): the panicking CPU may hold the
    // print lock itself (a panic inside a `print!`), where a `print!`
    // here would wait for its own holder.
    iprint!("Panic: ");
    if let Some(p) = info.location() {
        iprintln!("line {}, file {}: {}", p.line(), p.file(), info.message());
    } else {
        iprintln!("no information available.");
    }
    abort();
}

#[unsafe(no_mangle)]
extern "C" fn abort() -> ! {
    loop {
        // SAFETY: wfi is a hint instruction with no memory operands; the
        // panic path parks the hart here for good.
        unsafe {
            asm!("wfi");
        }
    }
}

#[alloc_error_handler]
fn oom(_layout: Layout) -> ! {
    panic!("oom");
}
