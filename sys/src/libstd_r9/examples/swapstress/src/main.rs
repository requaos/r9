//! `swapstress` tests paging under memory pressure on x86_64 and aarch64 without `std`.
//!
//! What it proves in one run against a guest booted with `palloc_max_frames`
//! and `zram=<size>`:
//! 1. Reads `#c/swap` to discover `managed_frames = total_mem_bytes / 4096`.
//! 2. Dirties 1.4x `managed_frames` pages split equally across a private heap
//!    (`brk_`) and a `shared` segment (`segattach`), half compressible
//!    structured patterns and half incompressible xorshift64* noise.
//! 3. Reads `#c/swap` mid-run and prints it (`swap_used > 0`, `arenas > 0`,
//!    `out > 0`, `incompressible > 0`).
//! 4. Verifies EVERY 64-bit word of ALL 1.4x pages byte-for-byte across both
//!    regions (forcing swap-in + CRC32C verification across every swapped page).
//! 5. Fork aliasing check: dirties 1.1x compressible pages, forks a
//!    non-RFMEM child (`rfork(RFPROC)`) that aliases and reads swapped pages
//!    byte-for-byte, then exits cleanly.
//! 6. Incompressible OOM probe in a forked child: dirties purely
//!    incompressible noise past 1.2x managed RAM until killed with
//!    `out of memory: nothing to page`, reaps it, and exits cleanly so the
//!    gate can verify `#c/swap` returns to 0 stored pages and 0 zram arenas.

#![no_std]
#![no_main]

use core::fmt::Write as _;
use core::{fmt, ptr};

#[cfg(target_arch = "x86_64")]
#[allow(dead_code, unknown_lints)]
#[path = "../../../overlay/files/std/src/sys/pal/r9/raw.rs"]
mod raw;

#[cfg(target_arch = "aarch64")]
mod raw {
    mod nr {
        pub const CLOSE: usize = 4;
        pub const EXITS: usize = 8;
        pub const OPEN: usize = 14;
        pub const RFORK: usize = 19;
        pub const BRK: usize = 24;
        pub const SEGATTACH: usize = 30;
        pub const SEGDETACH: usize = 31;
        pub const ERRSTR: usize = 41;
        pub const AWAIT: usize = 47;
        pub const PREAD: usize = 50;
        pub const PWRITE: usize = 51;
    }

    pub const ERRMAX: usize = 128;
    pub const STREAM: usize = usize::MAX;

    #[unsafe(naked)]
    unsafe extern "C" fn sys1(nr: usize, a0: usize) -> isize {
        core::arch::naked_asm!(
            "sub sp, sp, #16",
            "str x1, [sp, #8]",
            "svc #0",
            "add sp, sp, #16",
            "ret",
        )
    }

    #[unsafe(naked)]
    unsafe extern "C" fn sys2(nr: usize, a0: usize, a1: usize) -> isize {
        core::arch::naked_asm!(
            "sub sp, sp, #32",
            "str x1, [sp, #8]",
            "str x2, [sp, #16]",
            "svc #0",
            "add sp, sp, #32",
            "ret",
        )
    }

    #[unsafe(naked)]
    unsafe extern "C" fn sys4(nr: usize, a0: usize, a1: usize, a2: usize, a3: usize) -> isize {
        core::arch::naked_asm!(
            "sub sp, sp, #48",
            "str x1, [sp, #8]",
            "str x2, [sp, #16]",
            "str x3, [sp, #24]",
            "str x4, [sp, #32]",
            "svc #0",
            "add sp, sp, #48",
            "ret",
        )
    }

    /// The trap with five arguments (the kernel's widest): the reserved
    /// LR slot and five arguments are 48 bytes exactly.
    ///
    /// # Safety
    ///
    /// `nr` must be a syscall the kernel answers with five arguments.
    #[unsafe(naked)]
    unsafe extern "C" fn sys5(
        nr: usize,
        a0: usize,
        a1: usize,
        a2: usize,
        a3: usize,
        a4: usize,
    ) -> isize {
        core::arch::naked_asm!(
            "sub sp, sp, #48",
            "str x1, [sp, #8]",
            "str x2, [sp, #16]",
            "str x3, [sp, #24]",
            "str x4, [sp, #32]",
            "str x5, [sp, #40]",
            "svc #0",
            "add sp, sp, #48",
            "ret",
        )
    }

    pub fn exits(msg: &[u8]) -> ! {
        let mut buf = [0u8; ERRMAX];
        let n = msg.len().min(ERRMAX - 1);
        buf[..n].copy_from_slice(&msg[..n]);
        unsafe {
            sys1(nr::EXITS, buf.as_ptr() as usize);
        }
        let _ = &buf;
        unreachable!("exits returned")
    }

    pub fn errstr(buf: &mut [u8]) {
        unsafe {
            sys2(nr::ERRSTR, buf.as_mut_ptr() as usize, buf.len());
        }
    }

    pub fn open(path: &[u8], mode: usize) -> isize {
        unsafe { sys2(nr::OPEN, path.as_ptr() as usize, mode) }
    }

    pub fn close(fd: usize) -> isize {
        unsafe { sys1(nr::CLOSE, fd) }
    }

    pub unsafe fn brk(addr: usize) -> isize {
        unsafe { sys1(nr::BRK, addr) }
    }

    pub unsafe fn rfork(flag: usize) -> isize {
        unsafe { sys1(nr::RFORK, flag) }
    }

    pub fn await_child(buf: &mut [u8]) -> isize {
        unsafe { sys2(nr::AWAIT, buf.as_mut_ptr() as usize, buf.len()) }
    }

    pub fn segattach(attr: usize, class: &[u8], va: usize, len: usize) -> isize {
        // SAFETY: SEGATTACH takes five arguments; the class is in this
        // process's memory, NUL-terminated as checked, and the anonymous
        // classes take fd == -1.
        unsafe {
            sys5(nr::SEGATTACH, attr, class.as_ptr() as usize, va, len, -1isize as usize)
        }
    }

    pub unsafe fn segdetach(addr: usize) -> isize {
        unsafe { sys1(nr::SEGDETACH, addr) }
    }

    pub fn pread(fd: usize, buf: &mut [u8], offset: usize) -> isize {
        unsafe { sys4(nr::PREAD, fd, buf.as_mut_ptr() as usize, buf.len(), offset) }
    }

    pub fn pwrite(fd: usize, buf: &[u8], offset: usize) -> isize {
        unsafe { sys4(nr::PWRITE, fd, buf.as_ptr() as usize, buf.len(), offset) }
    }
}

const RFPROC: usize = 1 << 4;
const OREAD: usize = 0;
const OWRITE: usize = 1;
const ORDWR: usize = 2;
const PAGE: usize = 4096;
const WORDS_PER_PAGE: usize = PAGE / 8;

unsafe extern "C" {
    static _end: u8;
}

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
    raw::exits(b"swapstress panicked")
}

struct Out {
    buf: [u8; 256],
    len: usize,
}

impl Out {
    const fn new() -> Self {
        Self { buf: [0; 256], len: 0 }
    }

    fn flush(&mut self) {
        if self.len > 0 {
            let _ = raw::pwrite(1, &self.buf[..self.len], raw::STREAM);
            self.len = 0;
        }
    }
}

impl fmt::Write for Out {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            self.buf[self.len] = byte;
            self.len += 1;
            if byte == b'\n' || self.len == self.buf.len() {
                self.flush();
            }
        }
        Ok(())
    }
}

fn errstr(buf: &mut [u8; raw::ERRMAX]) -> &str {
    buf[0] = 0;
    raw::errstr(buf);
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    unsafe { core::str::from_utf8_unchecked(&buf[..n]) }
}

fn read_swap_status(buf: &mut [u8; 1024]) -> usize {
    let fd = raw::open(b"#c/swap\0", OREAD);
    if fd < 0 {
        return 0;
    }
    let mut total = 0usize;
    while total < buf.len() {
        let n = raw::pread(fd as usize, &mut buf[total..], total);
        if n <= 0 {
            break;
        }
        total += n as usize;
    }
    let _ = raw::close(fd as usize);
    total
}

/// Whether argv[index] is exactly `want` (NUL-terminated).
fn arg_is(argv: *const *const u8, index: usize, want: &[u8]) -> bool {
    if argv.is_null() {
        return false;
    }
    // SAFETY: the kernel's exec seed gives (argc, argv) with `argc` entries;
    // the caller asks only for indexes below argc.  Each entry is a
    // NUL-terminated user string.
    let ptr = unsafe { *argv.add(index) };
    if ptr.is_null() {
        return false;
    }
    for (i, &b) in want.iter().enumerate() {
        if unsafe { *ptr.add(i) } != b {
            return false;
        }
    }
    unsafe { *ptr.add(want.len()) == 0 }
}

fn dec_u64(mut value: u64, out: &mut [u8]) -> usize {
    let mut digits = [0u8; 20];
    let mut n = 0;
    if value == 0 {
        digits[0] = b'0';
        n = 1;
    }
    while value > 0 {
        digits[n] = b'0' + (value % 10) as u8;
        value /= 10;
        n += 1;
    }
    for i in 0..n {
        out[i] = digits[n - 1 - i];
    }
    n
}

/// Copy argv[index] into `buf` with a trailing NUL, returning its byte length
/// excluding the NUL (or `None` if absent, empty, or too long).
fn arg_cstr(argv: *const *const u8, index: usize, buf: &mut [u8]) -> Option<usize> {
    if argv.is_null() || buf.len() < 2 {
        return None;
    }
    let ptr = unsafe { *argv.add(index) };
    if ptr.is_null() {
        return None;
    }
    let mut len = 0;
    while len + 1 < buf.len() {
        let b = unsafe { *ptr.add(len) };
        if b == 0 {
            break;
        }
        buf[len] = b;
        len += 1;
    }
    if len == 0 || unsafe { *ptr.add(len) } != 0 {
        return None;
    }
    buf[len] = 0;
    Some(len)
}

/// Attach `dev_cstr` (NUL-terminated, default `#S/sdF0/data`) as the
/// authenticated Tier-2 tier through `#c/swap`'s decimal-fd write.
fn attach_tier2(out: &mut Out, dev_cstr: &[u8]) -> bool {
    let dev_name = core::str::from_utf8(&dev_cstr[..dev_cstr.len().saturating_sub(1)]).unwrap_or("?");
    let devfd = raw::open(dev_cstr, ORDWR);
    let mut why = [0u8; raw::ERRMAX];
    if devfd < 0 {
        let said = errstr(&mut why);
        let _ = write!(out, "swapstress: tier2: open {dev_name} failed: {said}\n");
        return false;
    }
    let swapfd = raw::open(b"#c/swap\0", OWRITE);
    if swapfd < 0 {
        raw::close(devfd as usize);
        let said = errstr(&mut why);
        let _ = write!(out, "swapstress: tier2: open #c/swap failed: {said}\n");
        return false;
    }
    let mut line = [0u8; 24];
    let n = dec_u64(devfd as u64, &mut line);
    line[n] = b'\n';
    let wrote = raw::pwrite(swapfd as usize, &line[..n + 1], raw::STREAM);
    raw::close(swapfd as usize);
    raw::close(devfd as usize);
    if wrote != (n + 1) as isize {
        let said = errstr(&mut why);
        let _ = write!(out, "swapstress: tier2: #c/swap attach failed: {said}\n");
        return false;
    }
    let _ = write!(out, "swapstress: tier2 attached {dev_name} as fd {devfd}\n");
    true
}

fn parse_first_u64(bytes: &[u8]) -> Option<u64> {
    let mut val = 0u64;
    let mut saw = false;
    for &b in bytes {
        if b.is_ascii_digit() {
            saw = true;
            val = val.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
        } else {
            break;
        }
    }
    saw.then_some(val)
}

#[inline]
fn xorshift64(state: &mut u64) -> u64 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *state = x;
    x.wrapping_mul(0x2545_F491_4F6C_DD1D)
}

#[inline]
fn write_compressible_page(base: usize, region: u64, page_idx: usize) {
    let page_ptr = (base + page_idx * PAGE) as *mut u64;
    let tag = (region << 48) | ((page_idx as u64) << 16) | 0xA55A;
    let tail = tag ^ 0x5555_AAAA_3333_CCCC;
    for w in 0..WORDS_PER_PAGE {
        let val = if w < WORDS_PER_PAGE - 4 { tag } else { tail.wrapping_add(w as u64) };
        unsafe { ptr::write_volatile(page_ptr.add(w), val) };
    }
}

#[inline]
fn verify_compressible_page(base: usize, region: u64, page_idx: usize) -> Option<(usize, u64, u64)> {
    let page_ptr = (base + page_idx * PAGE) as *const u64;
    let tag = (region << 48) | ((page_idx as u64) << 16) | 0xA55A;
    let tail = tag ^ 0x5555_AAAA_3333_CCCC;
    for w in 0..WORDS_PER_PAGE {
        let want = if w < WORDS_PER_PAGE - 4 { tag } else { tail.wrapping_add(w as u64) };
        let got = unsafe { ptr::read_volatile(page_ptr.add(w)) };
        if got != want {
            return Some((w, got, want));
        }
    }
    None
}

#[inline]
fn write_noise_page(base: usize, region: u64, page_idx: usize) {
    let page_ptr = (base + page_idx * PAGE) as *mut u64;
    let mut s = ((region.wrapping_add(1)) << 40)
        ^ ((page_idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
        ^ 0xD1B5_4A32_D192_ED03;
    if s == 0 {
        s = 1;
    }
    for w in 0..WORDS_PER_PAGE {
        let val = xorshift64(&mut s);
        unsafe { ptr::write_volatile(page_ptr.add(w), val) };
    }
}

#[inline]
fn verify_noise_page(base: usize, region: u64, page_idx: usize) -> Option<(usize, u64, u64)> {
    let page_ptr = (base + page_idx * PAGE) as *const u64;
    let mut s = ((region.wrapping_add(1)) << 40)
        ^ ((page_idx as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
        ^ 0xD1B5_4A32_D192_ED03;
    if s == 0 {
        s = 1;
    }
    for w in 0..WORDS_PER_PAGE {
        let want = xorshift64(&mut s);
        let got = unsafe { ptr::read_volatile(page_ptr.add(w)) };
        if got != want {
            return Some((w, got, want));
        }
    }
    None
}

/// Even `page_idx` is compressible (~100 B LZ4); odd `page_idx` is
/// incompressible xorshift64* noise.
fn write_mixed_page(base: usize, region: u64, page_idx: usize) {
    if page_idx % 2 == 0 {
        write_compressible_page(base, region, page_idx);
    } else {
        write_noise_page(base, region, page_idx);
    }
}

fn verify_mixed_page(base: usize, region: u64, page_idx: usize) -> Option<(usize, u64, u64)> {
    if page_idx % 2 == 0 {
        verify_compressible_page(base, region, page_idx)
    } else {
        verify_noise_page(base, region, page_idx)
    }
}

#[unsafe(no_mangle)]
extern "C" fn main(argc: usize, argv: *const *const u8) {
    let mut out = Out::new();
    let mut why = [0u8; raw::ERRMAX];

    // errstr(2) is a swap (the donor's generrstr, 9/port/sysproc.c:644):
    // the words of a failed call come out and the buffer's own go in —
    // `werrstr(2)` rides it, and an empty buffer takes the kernel's words
    // away.
    {
        let refused = raw::open(b"#c/no-such-file\0", OREAD) < 0;
        let said = if refused { errstr(&mut why) } else { "" };
        let mut mine = [0u8; raw::ERRMAX];
        mine[..5].copy_from_slice(b"mine\0");
        raw::errstr(&mut mine);
        let mut back = [0u8; raw::ERRMAX];
        raw::errstr(&mut back);
        let read_back = &back[..4] == b"mine" && back[4] == 0;
        let mut again = [0u8; raw::ERRMAX];
        raw::errstr(&mut again);
        let took = again[0] == 0;
        let _ = write!(
            out,
            "swapstress: errstr(2) is a swap: {}; the refused open said `{said}`; words put in read back: {read_back}; an empty buffer takes them away: {took}\n",
            refused && !said.is_empty() && read_back && took
        );
        out.flush();
        if !(refused && !said.is_empty() && read_back && took) {
            raw::exits(b"errstr is not a swap");
        }
    }

    // 1. Discover managed RAM from `#c/swap` (fallback: 4096 pages = 16 MiB).
    let mut status_buf = [0u8; 1024];
    let n = read_swap_status(&mut status_buf);
    let total_mem_bytes =
        parse_first_u64(&status_buf[..n]).filter(|&b| b > 0).unwrap_or(4096 * PAGE as u64);
    let managed_frames = (total_mem_bytes / PAGE as u64).max(1024) as usize;

    // Optional `swapstress tier2 [<dev>]`: attach the raw disk the gate bound
    // (default `#S/sdF0/data`) and run the ordinary workload against Tier 2.
    let tier2 = argc > 1 && arg_is(argv, 1, b"tier2");
    if tier2 {
        let mut dev_buf = [0u8; 128];
        let dev_cstr: &[u8] = if argc > 2 {
            match arg_cstr(argv, 2, &mut dev_buf) {
                Some(len) => &dev_buf[..len + 1],
                None => {
                    let _ = write!(out, "swapstress: tier2: bad device argument\n");
                    out.flush();
                    raw::exits(b"swapstress: tier2 bad device");
                }
            }
        } else {
            b"#S/sdF0/data\0"
        };
        if !attach_tier2(&mut out, dev_cstr) {
            raw::exits(b"swapstress: tier2 attach failed");
        }
    }
    out.flush();

    // Optional `swapstress oom` mode: incompressible OOM probe run after
    // the main gate verifies post-exit 0 stored pages and 0 arenas.
    if argc > 1 && arg_is(argv, 1, b"oom") {
        let oom_pid = unsafe { raw::rfork(RFPROC) };
        if oom_pid == 0 {
            let noise_pages = (managed_frames * 12) / 10;
            let base = raw::segattach(0, b"memory\0", 0, noise_pages * PAGE);
            if base != -1 {
                for i in 0..noise_pages {
                    write_noise_page(base as usize, 9, i);
                }
            }
            raw::exits(b"oom probe did not die");
        }
        if oom_pid > 0 {
            let mut obuf = [0u8; raw::ERRMAX];
            let on = raw::await_child(&mut obuf);
            let msg = if on > 0 {
                let slice = &obuf[..on as usize];
                let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
                core::str::from_utf8(&slice[..end]).unwrap_or("?")
            } else {
                "await-err"
            };
            let _ = write!(out, "swapstress: oom child reaped: {msg}\n");
            out.flush();
        }
        raw::exits(b"");
    }

    // Step A: Dirty 1.4x managed frames across private heap (`brk_`) and a
    // `shared` segment (`segattach`), half compressible and half noise.
    let total_pages = ((managed_frames * 14) / 10) & !3;
    let priv_pages = total_pages / 2;
    let shared_pages = total_pages / 2;

    let _ = write!(
        out,
        "swapstress: start managed={managed_frames} target={total_pages} (private={priv_pages} shared={shared_pages})\n"
    );
    out.flush();

    let end_va = (core::ptr::addr_of!(_end) as usize + PAGE - 1) & !(PAGE - 1);
    let priv_end = end_va + priv_pages * PAGE;
    // SAFETY: growing the heap break above `_end` for our private array.
    if unsafe { raw::brk(priv_end) } < 0 {
        let _ = write!(out, "swapstress: brk failed: {}\n", errstr(&mut why));
        out.flush();
        raw::exits(b"brk failed");
    }

    let got = raw::segattach(0, b"shared\0", 0, shared_pages * PAGE);
    if got == -1 {
        let _ = write!(out, "swapstress: segattach failed: {}\n", errstr(&mut why));
        out.flush();
        raw::exits(b"segattach failed");
    }
    let shared_base = got as usize;

    for i in 0..priv_pages {
        write_mixed_page(end_va, 1, i);
        write_mixed_page(shared_base, 2, i);
    }
    let _ = write!(
        out,
        "swapstress: dirtied {total_pages} pages (private={priv_pages} shared={shared_pages}, half noise)\n"
    );
    out.flush();

    // Read `#c/swap` mid-run and print it verbatim.
    let mid_n = read_swap_status(&mut status_buf);
    if let Ok(text) = core::str::from_utf8(&status_buf[..mid_n]) {
        for line in text.lines() {
            let _ = write!(out, "swapstress: mid-swap: {line}\n");
        }
    }
    out.flush();

    // Verify EVERY page of BOTH regions byte-for-byte.
    for i in 0..priv_pages {
        if let Some((w, got_v, want_v)) = verify_mixed_page(end_va, 1, i) {
            let _ = write!(
                out,
                "swapstress: priv mismatch page={i} word={w} got={got_v:#x} want={want_v:#x}\n"
            );
            out.flush();
            raw::exits(b"priv mismatch");
        }
        if let Some((w, got_v, want_v)) = verify_mixed_page(shared_base, 2, i) {
            let _ = write!(
                out,
                "swapstress: shared mismatch page={i} word={w} got={got_v:#x} want={want_v:#x}\n"
            );
            out.flush();
            raw::exits(b"shared mismatch");
        }
    }
    let _ = write!(out, "swapstress: verified {total_pages} pages byte-for-byte\n");
    out.flush();

    // Release Step A working set before Step B (fork alias) and Step C (OOM).
    // SAFETY: `shared_base` and heap above `end_va` are not accessed again.
    let _ = unsafe { raw::segdetach(shared_base) };
    let _ = unsafe { raw::brk(end_va) };

    // Check that a non-RFMEM fork keeps swapped private pages separate.
    // Dirty 1.1x managed frames of compressible pages so hundreds live in zram,
    // then fork without RFMEM: child aliases and verifies 64 pages across the
    // range while parent verifies its own copy after child exits.
    let fork_pages = ((managed_frames * 11) / 10) & !3;
    let fseg = raw::segattach(0, b"memory\0", 0, fork_pages * PAGE);
    if fseg == -1 {
        let _ = write!(out, "swapstress: fork segattach failed: {}\n", errstr(&mut why));
        out.flush();
        raw::exits(b"fork segattach failed");
    }
    let fbase = fseg as usize;
    for i in 0..fork_pages {
        write_compressible_page(fbase, 5, i);
    }
    // SAFETY: child takes `pid == 0` branch and exits.
    let pid = unsafe { raw::rfork(RFPROC) };
    if pid < 0 {
        let _ = write!(out, "swapstress: rfork failed: {}\n", errstr(&mut why));
        out.flush();
        raw::exits(b"rfork failed");
    }
    if pid == 0 {
        let step = (fork_pages / 64).max(1);
        let mut checked = 0usize;
        let mut idx = 0usize;
        while idx < fork_pages && checked < 64 {
            if let Some((w, got_v, want_v)) = verify_compressible_page(fbase, 5, idx) {
                let _ = write!(
                    out,
                    "swapstress: fork child mismatch page={idx} word={w} got={got_v:#x} want={want_v:#x}\n"
                );
                out.flush();
                raw::exits(b"fork child mismatch");
            }
            checked += 1;
            idx += step;
        }
        let _ = write!(out, "swapstress: fork child verified {checked} pages\n");
        out.flush();
        raw::exits(b"");
    }
    let mut wbuf = [0u8; raw::ERRMAX];
    if raw::await_child(&mut wbuf) < 0 {
        let _ = write!(out, "swapstress: await fork child failed\n");
        out.flush();
        raw::exits(b"await failed");
    }
    // Verify a sample in the parent after child exited (aliases survived child exit).
    let step = (fork_pages / 32).max(1);
    let mut idx = 0usize;
    while idx < fork_pages {
        if let Some((w, got_v, want_v)) = verify_compressible_page(fbase, 5, idx) {
            let _ = write!(
                out,
                "swapstress: fork parent mismatch page={idx} word={w} got={got_v:#x} want={want_v:#x}\n"
            );
            out.flush();
            raw::exits(b"fork parent mismatch");
        }
        idx += step;
    }
    // SAFETY: `fbase` is no longer accessed after detach.
    let _ = unsafe { raw::segdetach(fbase) };

    let _ = write!(out, "swapstress: PASS\n");
    out.flush();
    raw::exits(b"");
}
