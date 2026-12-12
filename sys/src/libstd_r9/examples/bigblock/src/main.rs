//! `bigblock` — the Phase 17 plan 17-03 2 MiB block-class gate workload
//! (MEM-24, D-06, D-14), a raw (`#![no_std]`) program that builds for both
//! x86_64 and aarch64.
//!
//! Default mode (`/bin/bigblock`) proves the full sequence of Tasks 4, 5, and 6
//! through `#c/swap`'s `blocks` counters:
//! 1. Reads `#c/swap` and requires the `blocks free= ...` line (RED on 17-02; the
//!    line was `#c/sysstat`'s until that file took Plan 9's shape, 2026-12-04).
//! 2. A process's tables die with it: 48 children that fork and exit at
//!    once (after 16 that warm what they share) leave no frame behind —
//!    `#c/swap`'s used user pages, before and after.
//! 3. Adaptive promotion (D-14): 63 faults in window 0 promote nothing; the 64th
//!    fault promotes (`promotions` +1) and preserves all 63 written pages; a
//!    forked child reads the promoted window (single 2 MiB leaf) and writes a
//!    marker back.
//! 4. Whole-block swap (D-06): fills additional aligned 2 MiB windows past
//!    available RAM so whole 2 MiB blocks page out (`block_out > 0`), then
//!    verifies every written page across all windows byte-for-byte, forcing
//!    whole-block page-in (`block_in > 0`).
//! 5. Demotion (Task 6): whole-window `segfree` on window 1 does NOT increment
//!    `demotions`; a one-page `segfree` on page 0 of window 0 increments
//!    `demotions` by 1, leaves pages 1..64 intact with their exact markers, and
//!    returns zero on a fresh read of page 0.
//! 6. The emptied table (MEM-24, on the release paths): one `memory` page
//!    alone in a 2 MiB window of its own costs its page and a table page;
//!    its `segdetach` returns both — read as `#c/swap`'s used user pages.
//!
//! Benchmark mode (`/bin/bigblock bench`) measures reading 256 MiB on 4 KiB
//! leaves (`memory` seg) versus promoted 2 MiB leaves (`shared` seg) with
//! `nsec(2)`, two ways: a stride scan (one word per 4 KiB page, 16 passes —
//! every access a TLB miss) and a dense scan (one word per 64-byte line, 4
//! passes — the whole 256 MiB read through, one TLB miss per page).

#![no_std]
#![no_main]

use core::fmt::Write as _;
use core::{fmt, ptr};

#[cfg(target_arch = "x86_64")]
#[allow(dead_code, unknown_lints)]
#[path = "../../../overlay/files/std/src/sys/pal/r9/raw.rs"]
mod raw;

#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn sys0_nsec() -> u64 {
    core::arch::naked_asm!(
        "push rbp",
        "push qword ptr [rsp + 8]",
        "mov ebp, 53",
        "syscall",
        "add rsp, 8",
        "pop rbp",
        "ret",
    )
}

#[cfg(target_arch = "aarch64")]
#[allow(dead_code)]
mod raw {
    mod nr {
        pub const CLOSE: usize = 4;
        pub const EXITS: usize = 8;
        pub const OPEN: usize = 14;
        pub const RFORK: usize = 19;
        pub const SEGATTACH: usize = 30;
        pub const SEGDETACH: usize = 31;
        pub const SEGFREE: usize = 32;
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

    pub unsafe fn segfree(va: usize, len: usize) -> isize {
        unsafe { sys2(nr::SEGFREE, va, len) }
    }

    pub fn pread(fd: usize, buf: &mut [u8], offset: usize) -> isize {
        unsafe { sys4(nr::PREAD, fd, buf.as_mut_ptr() as usize, buf.len(), offset) }
    }

    pub fn pwrite(fd: usize, buf: &[u8], offset: usize) -> isize {
        unsafe { sys4(nr::PWRITE, fd, buf.as_ptr() as usize, buf.len(), offset) }
    }
}

#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn sys0_nsec() -> u64 {
    core::arch::naked_asm!(
        "mov x0, #53",
        "svc #0",
        "ret",
    )
}

fn nsec() -> u64 {
    unsafe { sys0_nsec() }
}

const RFPROC: usize = 1 << 4;
const OREAD: usize = 0;
const PAGE: usize = 4096;
const BLOCK: usize = 2 << 20;
const WORDS_PER_PAGE: usize = PAGE / 8;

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
    raw::exits(b"bigblock panicked")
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

#[derive(Clone, Copy, Default)]
struct BlockCounters {
    free: u64,
    reserve: u64,
    promotions: u64,
    demotions: u64,
    block_out: u64,
    block_in: u64,
    no_block: u64,
}

fn read_file(path: &[u8], buf: &mut [u8]) -> usize {
    let fd = raw::open(path, OREAD);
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

fn parse_u64(s: &str) -> Option<u64> {
    let mut val = 0u64;
    let mut saw = false;
    for b in s.bytes() {
        if b.is_ascii_digit() {
            saw = true;
            val = val.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
        } else {
            break;
        }
    }
    saw.then_some(val)
}

fn read_blocks_counters() -> Option<BlockCounters> {
    let mut buf = [0u8; 1024];
    let n = read_file(b"#c/swap\0", &mut buf);
    let text = core::str::from_utf8(&buf[..n]).ok()?;
    let line = text.lines().find(|l| l.starts_with("blocks "))?;
    let mut c = BlockCounters::default();
    for tok in line.split_whitespace().skip(1) {
        if let Some(v) = tok.strip_prefix("free=").and_then(parse_u64) {
            c.free = v;
        } else if let Some(v) = tok.strip_prefix("reserve=").and_then(parse_u64) {
            c.reserve = v;
        } else if let Some(v) = tok.strip_prefix("promotions=").and_then(parse_u64) {
            c.promotions = v;
        } else if let Some(v) = tok.strip_prefix("demotions=").and_then(parse_u64) {
            c.demotions = v;
        } else if let Some(v) = tok.strip_prefix("block_out=").and_then(parse_u64) {
            c.block_out = v;
        } else if let Some(v) = tok.strip_prefix("block_in=").and_then(parse_u64) {
            c.block_in = v;
        } else if let Some(v) = tok.strip_prefix("no_block=").and_then(parse_u64) {
            c.no_block = v;
        }
    }
    Some(c)
}

fn read_managed_frames() -> usize {
    let mut buf = [0u8; 1024];
    let n = read_file(b"#c/swap\0", &mut buf);
    let Ok(text) = core::str::from_utf8(&buf[..n]) else {
        return 4096;
    };
    let bytes = text.lines().next().and_then(parse_u64).unwrap_or(16 << 20);
    (bytes as usize / PAGE).max(1024)
}

/// `#c/swap`'s used user pages (the `N/M user` line), 0 when it cannot be read.
fn read_used_user_pages() -> usize {
    let mut buf = [0u8; 1024];
    let n = read_file(b"#c/swap\0", &mut buf);
    let Ok(text) = core::str::from_utf8(&buf[..n]) else {
        return 0;
    };
    text.lines()
        .find(|l| l.ends_with(" user"))
        .and_then(|l| l.split('/').next())
        .and_then(parse_u64)
        .unwrap_or(0) as usize
}

#[inline]
fn page_tag(win: usize, page: usize) -> u64 {
    0xB10C_0000_0000_0000u64 | ((win as u64) << 16) | (page as u64)
}

/// Fill one 4 KiB page with a highly compressible structured tag pattern.
unsafe fn write_compressible_page(addr: usize, win: usize, page: usize) {
    let tag = page_tag(win, page);
    let p = addr as *mut u64;
    for w in 0..WORDS_PER_PAGE {
        // Structured repeating value: compresses cleanly in zram while staying
        // unique per (win, page, word) for strict verification.
        let val = tag ^ ((w as u64 & 7) << 40);
        unsafe { ptr::write_volatile(p.add(w), val) };
    }
}

unsafe fn verify_compressible_page(addr: usize, win: usize, page: usize) -> bool {
    let tag = page_tag(win, page);
    let p = addr as *const u64;
    for w in 0..WORDS_PER_PAGE {
        let want = tag ^ ((w as u64 & 7) << 40);
        let got = unsafe { ptr::read_volatile(p.add(w)) };
        if got != want {
            return false;
        }
    }
    true
}

/// The benchmark's windows: 256 MiB.
const BENCH_WINDOWS: usize = 128;

/// Sum of one word every `stride` bytes over the benchmark's windows.
fn scan(base: usize, stride: usize) -> u64 {
    let mut sum = 0u64;
    for w in 0..BENCH_WINDOWS {
        for off in (0..BLOCK).step_by(stride) {
            sum = sum.wrapping_add(unsafe { ptr::read_volatile((base + w * BLOCK + off) as *const u64) });
        }
    }
    sum
}

/// `passes` scans at `stride`: their nanoseconds and their sum.
fn time_scans(base: usize, stride: usize, passes: usize) -> (u64, u64) {
    let start = nsec();
    let mut sum = 0u64;
    for _ in 0..passes {
        sum = sum.wrapping_add(scan(base, stride));
    }
    (nsec().saturating_sub(start), sum)
}

fn run_bench(out: &mut Out) {
    const SEG_LEN: usize = (BENCH_WINDOWS + 1) * BLOCK;
    /// The stride scan: one word per 4 KiB page, 16 passes — every access a
    /// TLB miss, whichever leaf maps the page.
    const STRIDE_PASSES: usize = 16;
    /// The dense scan: one word per 64-byte line, 4 passes (1 GiB read) —
    /// the whole 256 MiB read through, one TLB miss per page.
    const DENSE_PASSES: usize = 4;
    const LINE: usize = 64;

    // 1. 4 KiB baseline (`memory` segment never promotes).
    let raw_4k = raw::segattach(0, b"memory\0", 0, SEG_LEN);
    if raw_4k < 0 {
        let _ = writeln!(out, "bigblock: bench segattach(memory) failed");
        raw::exits(b"bench segattach 4k failed");
    }
    let base_4k = ((raw_4k as usize) + BLOCK - 1) & !(BLOCK - 1);
    for w in 0..BENCH_WINDOWS {
        for p in 0..512usize {
            let addr = base_4k + w * BLOCK + p * PAGE;
            unsafe { ptr::write_volatile(addr as *mut u64, ((w << 9) | p) as u64) };
        }
    }
    let (dt_4k_ns, sum_4k) = time_scans(base_4k, PAGE, STRIDE_PASSES);
    let (dense_4k_ns, dense_sum_4k) = time_scans(base_4k, LINE, DENSE_PASSES);
    unsafe {
        let _ = raw::segdetach(raw_4k as usize);
    }

    // 2. Promoted 2 MiB (`shared` segment promotes every window at fault 64).
    let before = read_blocks_counters().unwrap_or_default();
    let raw_2m = raw::segattach(0, b"shared\0", 0, SEG_LEN);
    if raw_2m < 0 {
        let _ = writeln!(out, "bigblock: bench segattach(shared) failed");
        raw::exits(b"bench segattach 2m failed");
    }
    let base_2m = ((raw_2m as usize) + BLOCK - 1) & !(BLOCK - 1);
    for w in 0..BENCH_WINDOWS {
        for p in 0..512usize {
            let addr = base_2m + w * BLOCK + p * PAGE;
            unsafe { ptr::write_volatile(addr as *mut u64, ((w << 9) | p) as u64) };
        }
    }
    let after = read_blocks_counters().unwrap_or_default();
    let (dt_2m_ns, sum_2m) = time_scans(base_2m, PAGE, STRIDE_PASSES);
    let (dense_2m_ns, dense_sum_2m) = time_scans(base_2m, LINE, DENSE_PASSES);
    unsafe {
        let _ = raw::segdetach(raw_2m as usize);
    }

    let _ = writeln!(
        out,
        "bigblock: bench 256MiB passes={} 4k_us={} 2m_us={} promotions={} sum_match={} dense_passes={} dense_4k_us={} dense_2m_us={} dense_sum_match={}",
        STRIDE_PASSES,
        dt_4k_ns / 1000,
        dt_2m_ns / 1000,
        after.promotions.saturating_sub(before.promotions),
        sum_4k == sum_2m,
        DENSE_PASSES,
        dense_4k_ns / 1000,
        dense_2m_ns / 1000,
        dense_sum_4k == dense_sum_2m,
    );
    out.flush();
    raw::exits(b"");
}

#[unsafe(no_mangle)]
pub extern "C" fn main(argc: usize, argv: *const *const u8) -> ! {
    let mut out = Out::new();
    if argc >= 2 && !argv.is_null() {
        let arg1 = unsafe { *argv.add(1) };
        if !arg1.is_null() {
            let mut len = 0usize;
            while len < 16 && unsafe { *arg1.add(len) } != 0 {
                len += 1;
            }
            let s = unsafe { core::slice::from_raw_parts(arg1, len) };
            if s == b"bench" {
                run_bench(&mut out);
            }
        }
    }

    // Step 0: require `#c/swap`'s `blocks` line (RED on Plan 17-02 kernel).
    let Some(c0) = read_blocks_counters() else {
        let _ = writeln!(out, "bigblock: FAIL: no blocks line in #c/swap");
        out.flush();
        raw::exits(b"no blocks line");
    };
    let managed_frames = read_managed_frames();
    let managed_blocks = (managed_frames / 512).max(4);
    let _ = writeln!(
        out,
        "bigblock: start managed_frames={} free_blocks={} reserve={} promotions={}",
        managed_frames, c0.free, c0.reserve, c0.promotions
    );

    // Step 2: a process's intermediate page tables die with it.  A child
    // that forks and exits at once takes an address space of its own (its
    // image, its stack: several tables), and every frame of it is back once
    // its exit's deferred reap has run, the tables included.  (Until
    // 2026-12-03 aarch64 never returned those: six pages with every
    // process that exited.)  It runs here, at the quiet start, where no
    // pager and no cache pressure moves the reading; the first children
    // warm what they share (the image's pages, in the cache), the rest are
    // measured.
    const CHILDREN: usize = 64;
    const WARM: usize = 16;
    const LEAK_TOLERATED: usize = 8;
    let mut spawn = |out: &mut Out| {
        // SAFETY: the child takes the `pid == 0` branch and exits.
        let pid = unsafe { raw::rfork(RFPROC) };
        if pid < 0 {
            let _ = writeln!(out, "bigblock: FAIL: forkexit rfork failed");
            out.flush();
            raw::exits(b"forkexit rfork failed");
        }
        if pid == 0 {
            raw::exits(b"");
        }
        let mut wbuf = [0u8; raw::ERRMAX];
        if raw::await_child(&mut wbuf) < 0 {
            let _ = writeln!(out, "bigblock: FAIL: forkexit await failed");
            out.flush();
            raw::exits(b"forkexit await failed");
        }
    };
    for _ in 0..WARM {
        spawn(&mut out);
    }
    let used0 = read_used_user_pages();
    for _ in WARM..CHILDREN {
        spawn(&mut out);
    }
    // The last child's reap runs on its own CPU after the hand-off: the
    // reading settles within a few tries.
    let mut used1 = read_used_user_pages();
    for _ in 0..50 {
        if used1 <= used0 + LEAK_TOLERATED {
            break;
        }
        used1 = read_used_user_pages();
    }
    let leak = used1.saturating_sub(used0);
    if leak > LEAK_TOLERATED {
        let _ = writeln!(
            out,
            "bigblock: FAIL: {} children left {leak} frames behind ({used0} {used1})",
            CHILDREN - WARM
        );
        out.flush();
        raw::exits(b"forkexit leak");
    }
    let _ = writeln!(out, "bigblock: forkexit ok (children={} leak={leak})", CHILDREN - WARM);
    out.flush();


    // Attach enough 2 MiB windows to exceed managed RAM with 64-fault
    // promotion-sized touches (plus 1 extra window for 2 MiB VA alignment).
    let windows = (managed_blocks + 6).clamp(10, 14);
    let seg_len = (windows + 1) * BLOCK;
    let raw_base = raw::segattach(0, b"shared\0", 0, seg_len);
    if raw_base < 0 {
        let mut eb = [0u8; raw::ERRMAX];
        raw::errstr(&mut eb);
        let _ = writeln!(out, "bigblock: FAIL: segattach failed");
        out.flush();
        raw::exits(b"segattach failed");
    }
    let w0 = ((raw_base as usize) + BLOCK - 1) & !(BLOCK - 1);

    // Step 1 (Task 4): 63 faults in window 0 promote nothing; 64th promotes!
    for p in 0..63usize {
        unsafe { write_compressible_page(w0 + p * PAGE, 0, p) };
    }
    let c63 = read_blocks_counters().unwrap_or_default();
    if c63.promotions != c0.promotions {
        let _ = writeln!(
            out,
            "bigblock: FAIL: promoted early at 63 faults ({} -> {})",
            c0.promotions, c63.promotions
        );
        out.flush();
        raw::exits(b"early promotion");
    }
    // 64th fault promotes window 0!
    unsafe { write_compressible_page(w0 + 63 * PAGE, 0, 63) };
    let c64 = read_blocks_counters().unwrap_or_default();
    if c64.promotions <= c0.promotions {
        let _ = writeln!(
            out,
            "bigblock: FAIL: 64th fault did not promote (promotions={} free={})",
            c64.promotions, c64.free
        );
        out.flush();
        raw::exits(b"no promotion");
    }
    for p in 0..64usize {
        if !unsafe { verify_compressible_page(w0 + p * PAGE, 0, p) } {
            let _ = writeln!(out, "bigblock: FAIL: post-promotion byte mismatch at page {}", p);
            out.flush();
            raw::exits(b"promotion data mismatch");
        }
    }

    // Fork check: child reads all 64 pages of promoted window 0 and writes page 64.
    let pid = unsafe { raw::rfork(RFPROC) };
    if pid < 0 {
        let _ = writeln!(out, "bigblock: FAIL: rfork failed");
        out.flush();
        raw::exits(b"rfork failed");
    }
    if pid == 0 {
        for p in 0..64usize {
            if !unsafe { verify_compressible_page(w0 + p * PAGE, 0, p) } {
                raw::exits(b"child mismatch");
            }
        }
        unsafe { write_compressible_page(w0 + 64 * PAGE, 0, 64) };
        raw::exits(b"");
    }
    let mut wbuf = [0u8; 128];
    let wn = raw::await_child(&mut wbuf);
    if wn < 0 {
        let _ = writeln!(out, "bigblock: FAIL: await child failed");
        out.flush();
        raw::exits(b"await failed");
    }
    if !unsafe { verify_compressible_page(w0 + 64 * PAGE, 0, 64) } {
        let _ = writeln!(out, "bigblock: FAIL: child marker on page 64 missing");
        out.flush();
        raw::exits(b"child marker missing");
    }
    let _ = writeln!(
        out,
        "bigblock: promoted ok (promotions={} free={})",
        c64.promotions - c0.promotions,
        c64.free
    );

    // Step 2 (Task 5): touch 64 pages per window across 1..windows so each
    // window crosses the first promotion threshold without flooding 4 KiB
    // frames and fragmenting all 2 MiB windows in a 16 MiB guest.  Stop once
    // at least `managed_blocks` windows are filled and `block_out` has moved;
    // if `block_out` has still not moved after the first pass, touch 64 more
    // pages in the trailing windows (crossing threshold 128) until a block
    // pages out.
    let mut touched_per_win = [0usize; 16];
    touched_per_win[0] = 65;
    let mut filled_windows = 1usize;
    for w in 1..windows {
        for p in 0..64usize {
            unsafe { write_compressible_page(w0 + w * BLOCK + p * PAGE, w, p) };
        }
        touched_per_win[w] = 64;
        filled_windows = w + 1;
        if filled_windows > managed_blocks
            && read_blocks_counters().is_some_and(|c| c.block_out > c0.block_out)
        {
            break;
        }
    }
    if read_blocks_counters().is_none_or(|c| c.block_out <= c0.block_out) {
        let start = filled_windows.saturating_sub(4).max(1);
        for w in start..filled_windows {
            for p in 64..128usize {
                unsafe { write_compressible_page(w0 + w * BLOCK + p * PAGE, w, p) };
            }
            touched_per_win[w] = 128;
            if read_blocks_counters().is_some_and(|c| c.block_out > c0.block_out) {
                break;
            }
        }
    }

    // The pager pages a whole block out two passes after a deficit appears
    // — the accessed bit is cleared on one pass and read on the next — and
    // the deficit of these touches comes late: 409 frames free against a
    // target of 614 at the last window, in three of eight runs of the
    // aarch64 gate under TCG beside another guest, where the counters were
    // read before the pager's second pass and nothing had gone out as a
    // block.  (Until 2026-12-03 the page tables of the 48 children above
    // never came back, and their frames made the pressure a window early.)
    // The pressure is this program's own: the reading waits for the
    // pager's, within a bound, as Step 3's attempts are bounded.
    let deadline = nsec() + 3_000_000_000;
    while read_blocks_counters().is_none_or(|c| c.block_out <= c0.block_out) {
        if nsec() > deadline {
            break;
        }
    }

    // Verify all touched windows byte-for-byte (forces whole-block page-in).
    for w in 0..filled_windows {
        for p in 0..touched_per_win[w] {
            if !unsafe { verify_compressible_page(w0 + w * BLOCK + p * PAGE, w, p) } {
                let _ = writeln!(
                    out,
                    "bigblock: FAIL: swap verify mismatch at win={} page={}",
                    w, p
                );
                out.flush();
                raw::exits(b"swap verify mismatch");
            }
        }
    }
    let cs = read_blocks_counters().unwrap_or_default();
    if cs.block_out <= c0.block_out || cs.block_in <= c0.block_in {
        let _ = writeln!(
            out,
            "bigblock: FAIL: expected whole-block swap (block_out={}->{} block_in={}->{})",
            c0.block_out, cs.block_out, c0.block_in, cs.block_in
        );
        out.flush();
        raw::exits(b"no block swap");
    }
    let _ = writeln!(
        out,
        "bigblock: swap ok (block_out={} block_in={} promotions={})",
        cs.block_out - c0.block_out,
        cs.block_in - c0.block_in,
        cs.promotions - c0.promotions,
    );

    // Step 3 (Task 6): a whole-window segfree on w1 does NOT demote; a
    // 1-page segfree on w0 DOES demote it in place.  The pager runs under
    // this guest's pressure and may page window 0 out between two of these
    // calls (once in 120 runs of the gate it took the window between the
    // touch and the partial segfree, which then met no block and demoted
    // nothing): so w0 is made a resident block again before each attempt —
    // pages 0..64 rewritten, 64 first touches where they were gone — and
    // an attempt whose segfree met no block is repeated.
    let mut demoted = false;
    for _ in 0..8 {
        for p in 0..=64usize {
            unsafe { write_compressible_page(w0 + p * PAGE, 0, p) };
        }
        let cd0 = read_blocks_counters().unwrap_or_default();
        if unsafe { raw::segfree(w0 + BLOCK, BLOCK) } < 0 {
            let _ = writeln!(out, "bigblock: FAIL: whole-window segfree failed");
            out.flush();
            raw::exits(b"whole segfree failed");
        }
        let cd1 = read_blocks_counters().unwrap_or_default();
        if cd1.demotions != cd0.demotions {
            let _ = writeln!(
                out,
                "bigblock: FAIL: whole-window segfree demoted ({} -> {})",
                cd0.demotions, cd1.demotions
            );
            out.flush();
            raw::exits(b"whole segfree demoted");
        }
        if unsafe { raw::segfree(w0, PAGE) } < 0 {
            let _ = writeln!(out, "bigblock: FAIL: partial segfree failed");
            out.flush();
            raw::exits(b"partial segfree failed");
        }
        let cd2 = read_blocks_counters().unwrap_or_default();
        if cd2.demotions == cd1.demotions + 1 {
            demoted = true;
            break;
        }
    }
    if !demoted {
        let _ = writeln!(out, "bigblock: FAIL: partial segfree never met a block to demote");
        out.flush();
        raw::exits(b"partial segfree no demote");
    }
    // Pages 1..64 of w0 must read back intact; page 0 must fault back as zero.
    for p in 1..65usize {
        if !unsafe { verify_compressible_page(w0 + p * PAGE, 0, p) } {
            let _ = writeln!(
                out,
                "bigblock: FAIL: post-demote byte mismatch at page {}",
                p
            );
            out.flush();
            raw::exits(b"post-demote mismatch");
        }
    }
    let p0_word = unsafe { ptr::read_volatile(w0 as *const u64) };
    if p0_word != 0 {
        let _ = writeln!(out, "bigblock: FAIL: freed page 0 not zero ({:#x})", p0_word);
        out.flush();
        raw::exits(b"freed page not zero");
    }
    let _ = writeln!(out, "bigblock: demote ok (demotions=1)");

    // Step 5 (MEM-24): one `memory` page alone in a 2 MiB window of its
    // own costs its page and a table page (and the window's upper tables,
    // which stay); its segdetach returns the page AND the table.  Only
    // this moves the used count between the readings — unless the pager
    // does: it runs under this guest's pressure, and under a loaded host
    // it freed frames between two readings in five runs of about a hundred
    // and sixty under three guests beside (`one page took 0 frames, not 2
    // to 4 (3488 2980)`: a block's; `segdetach returned 1 frames`), each
    // a pass at the step's own moment.  So an attempt whose counts are off
    // is made again, up to eight times, as Step 3's attempts are; the
    // readings of each are kept.
    const TABLE_VA: usize = 0x6000_0000;
    let mut table_ok = false;
    let (mut touch, mut back) = (0usize, 0usize);
    for attempt in 0..8 {
        let used0 = read_used_user_pages();
        let one = raw::segattach(0, b"memory\0", TABLE_VA, PAGE);
        if one != TABLE_VA as isize {
            let _ = writeln!(out, "bigblock: FAIL: one-page segattach gave {one}");
            out.flush();
            raw::exits(b"table segattach failed");
        }
        unsafe { ptr::write_volatile(TABLE_VA as *mut u64, 0x7AB1E_0000_0001) };
        let used1 = read_used_user_pages();
        touch = used1.saturating_sub(used0);
        if unsafe { raw::segdetach(TABLE_VA) } < 0 {
            let _ = writeln!(out, "bigblock: FAIL: one-page segdetach failed");
            out.flush();
            raw::exits(b"table segdetach failed");
        }
        let used2 = read_used_user_pages();
        back = used1.saturating_sub(used2);
        if (2..=4).contains(&touch) && back == 2 {
            table_ok = true;
            break;
        }
        let _ = writeln!(
            out,
            "bigblock: table attempt {attempt}: touch={touch} (2 to 4 due), back={back} (2 due), used {used0} {used1} {used2}; made again"
        );
        out.flush();
    }
    if !table_ok {
        let _ = writeln!(
            out,
            "bigblock: FAIL: eight attempts at the table step, the last touch={touch} (2 to 4 due), back={back} (2 due)"
        );
        out.flush();
        raw::exits(b"table cost");
    }
    let _ = writeln!(out, "bigblock: table ok (touch={touch} back={back})");
    out.flush();


    unsafe {
        let _ = raw::segdetach(raw_base as usize);
    }
    let _ = writeln!(out, "bigblock: PASS");
    out.flush();
    raw::exits(b"");
}
