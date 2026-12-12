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
use core::sync::atomic::{fence, Ordering};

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

fn a_mesh_mount_exists() -> bool {
    let fd = raw::open(b"#m/status\0", raw::OREAD);
    if fd < 0 {
        return false;
    }
    let mut buf = [0u8; 256];
    let n = raw::pread(fd as usize, &mut buf, 0);
    let _ = raw::close(fd as usize);
    if n <= 0 {
        return false;
    }
    let text = core::str::from_utf8(&buf[..n as usize]).unwrap_or("");
    let Some(at) = text.find("mounts=") else { return false };
    let digits = &text[at + 7..];
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    digits[..end].parse::<u32>().is_ok_and(|count| count > 0)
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
    // The per-connection ring: the kernel consumer polls the same pages.
    // Mount id 1 is the shell's first mesh mount; a boot without one skips
    // this leg.
    let live = if a_mesh_mount_exists() {
        raw::open(b"#m/1/ring\0", raw::ORDWR)
    } else {
        -1
    };
    if live >= 0 {
        let got = raw::segattach_fd(0, b"ring\0", 0, RING_LEN, live as usize);
        if got < 0 {
            let mut why = [0u8; raw::ERRMAX];
            let _ = write!(out, "ringtest: the live ring attach failed: {}\n", errstr(&mut why));
            out.line();
            raw::exits(b"ringtest live attach failed");
        }
        let live_map = got as usize;
        // SAFETY: the live mapping is RING_LEN bytes of the ring's own
        // segment; the header/descriptor words are 4-byte aligned.
        let (entries, desc_off, consumed) = unsafe {
            let word = |off: usize| (live_map as *const u32).add(off / 4).read_volatile();
            let entries = word(0x0c) as usize;
            let desc_off = word(0x10) as usize;
            let desc = (live_map as *mut u8).add(desc_off);
            core::ptr::write_bytes(desc, 0, 64);
            *desc = 3; // OP_FLUSH
            let tag = 0x1234u32;
            (desc.add(0x0c) as *mut u32).write_volatile(tag);
            fence(Ordering::Release);
            (live_map as *mut u32).add(0x20 / 4).write_volatile(1); // sq_tail
            let mut spins = 0u64;
            loop {
                let cq_tail = (live_map as *const u32).add(0x28 / 4).read_volatile();
                if cq_tail != 0 {
                    let cq = (live_map as *const u8).add(desc_off + entries * 64);
                    let ctag = (cq.add(0x0c) as *const u32).read_volatile();
                    let status = (cq.add(0x02) as *const i16).read_volatile();
                    break (entries as u32, desc_off as u32, (ctag, status));
                }
                spins += 1;
                if spins > 50_000_000 {
                    break (entries as u32, desc_off as u32, (0, -1));
                }
                core::hint::spin_loop();
            }
        };
        let _ = (entries, desc_off);
        let (tag, status) = consumed;
        let _ = write!(
            out,
            "ringtest: the live ring consumed tag {tag:#x} status {status}\n"
        );
        out.line();
        if tag != 0x1234 || status != 0 {
            raw::exits(b"ringtest live consumer failed");
        }
        // SAFETY: the mapping is still attached and RING_LEN bytes.
        unsafe {
            let _ = raw::segdetach(live_map);
        }
        let _ = raw::close(live as usize);
    }
    let _ = raw::close(fd as usize);
    raw::exits(b"ringtest ok");
}
