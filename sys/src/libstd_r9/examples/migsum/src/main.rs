//! Register-only triangular checksum job. No addresses, stack, descriptors or TLS in the loop.
#![no_std]
#![no_main]

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".section .text._start, \"ax\", @progbits",
    ".globl _start",
    "_start:",
    "mov x19, #0",
    "mov x20, #0",
    "mov x21, #0",
    "mov x22, #0",
    "2:",
    "add x19, x19, #1",
    "add x20, x20, x19",
    "add x22, x22, #1",
    "b 2b",
);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        core::hint::spin_loop();
    }
}
