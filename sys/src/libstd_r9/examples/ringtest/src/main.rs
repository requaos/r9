//! `ringtest` — the live file-backed ring mapping (`DIST-08`, plan 06-11),
//! a RAW program as `segshare` is.  It opens `#m/ring`, maps the same
//! descriptor twice with `segattach_fd`, writes page 0 through one mapping
//! and reads it through the other, then detaches both and closes the fd.
//!
//! The gate requires its line:
//!
//!   ringtest: mapped 0x… and 0x…; the second mapping reads 0x…

#![no_std]
#![no_main]

use core::fmt::Write as _;

#[allow(dead_code, unknown_lints)]
#[path = "../../../overlay/files/std/src/sys/pal/r9/raw.rs"]
mod raw;

const RING_LEN: usize = 3 * 4096;

#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".section .text._start, \"ax\", @progbits",
    ".globl _start",
    ".type _start, @function",
    "_start:",
    "mov rdi, [rsp]",
    "lea rsi, [rsp + 8]",
    "and rsp, -16",
    "call main",
    "xor esi, esi",
    "push rsi",
    "push rsi",
    "mov ebp, 8",
    "syscall",
    ".size _start, . - _start",
);

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".section .text._start, \"ax\", @progbits",
    ".globl _start",
    ".type _start, @function",
    "_start:",
    "ldr x0, [sp]",
    "add x1, sp, #8",
    "mov x2, sp",
    "bic x2, x2, #15",
    "mov sp, x2",
    "bl main",
    "sub sp, sp, #16",
    "str xzr, [sp, #8]",
    "mov x0, #8",
    "svc #0",
    ".size _start, . - _start",
);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    raw::exits(b"ringtest panicked")
}

struct Out {
    buf: [u8; 256],
    len: usize,
}

impl Out {
    const fn new() -> Self {
        Self { buf: [0; 256], len: 0 }
    }
    fn line(&mut self) {
        let _ = raw::pwrite(1, &self.buf[..self.len], raw::STREAM);
        self.len = 0;
    }
}

impl core::fmt::Write for Out {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &b in s.as_bytes() {
            if self.len == self.buf.len() {
                self.line();
            }
            self.buf[self.len] = b;
            self.len += 1;
        }
        Ok(())
    }
}

fn errstr(buf: &mut [u8; raw::ERRMAX]) -> &str {
    raw::errstr(buf);
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    core::str::from_utf8(&buf[..end]).unwrap_or("<bad errstr>")
}

#[unsafe(no_mangle)]
extern "C" fn main(_argc: i32, _argv: *const *const u8) {
    let mut out = Out::new();
    let fd = raw::open(b"#m/ring\0", raw::ORDWR);
    if fd < 0 {
        let mut why = [0u8; raw::ERRMAX];
        let _ = write!(out, "ringtest: open #m/ring failed: {}\n", errstr(&mut why));
        out.line();
        raw::exits(b"ringtest open failed");
    }
    let first = raw::segattach_fd(0, b"ring\0", 0, RING_LEN, fd as usize);
    if first < 0 {
        let mut why = [0u8; raw::ERRMAX];
        let _ = write!(out, "ringtest: segattach_fd failed: {}\n", errstr(&mut why));
        out.line();
        raw::exits(b"ringtest attach failed");
    }
    let second = raw::segattach_fd(0, b"ring\0", 0, RING_LEN, fd as usize);
    if second < 0 {
        let mut why = [0u8; raw::ERRMAX];
        let _ = write!(out, "ringtest: the second segattach_fd failed: {}\n", errstr(&mut why));
        out.line();
        raw::exits(b"ringtest second attach failed");
    }
    let (a, b) = (first as usize, second as usize);
    // SAFETY: both mappings are at least RING_LEN bytes of this process's
    // own attached shared segment; the write is page-aligned at the first
    // word.
    let magic = unsafe {
        (a as *mut u64).write_volatile(0x5253_4e49_4f52_3931);
        (b as *mut u64).read_volatile()
    };
    let _ = write!(
        out,
        "ringtest: mapped {a:#x} and {b:#x}; the second mapping reads {magic:#x}\n"
    );
    out.line();
    if magic != 0x5253_4e49_4f52_3931 {
        raw::exits(b"ringtest mappings are not shared");
    }
    // SAFETY: the offsets are the ring's header/descriptor arena; the
    // mappings are whole pages and still attached.
    unsafe {
        (a as *mut u8).add(4096).write_volatile(0x5a);
        (b as *mut u8).add(4096).write_volatile(0xa5);
        let one = (a as *const u8).add(4096).read_volatile();
        let two = (b as *const u8).add(4096).read_volatile();
        if one != 0xa5 || two != 0xa5 {
            raw::exits(b"ringtest descriptor page is not shared");
        }
        let _ = raw::segdetach(a);
        let _ = raw::segdetach(b);
    }
    let _ = raw::close(fd as usize);
    raw::exits(b"ringtest ok");
}
