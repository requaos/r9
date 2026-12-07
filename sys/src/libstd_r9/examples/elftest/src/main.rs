//! `elftest` — plan 09-18's leg (STD-K06): a program looks at the image
//! the kernel made of it, an ELF64 loaded by its program headers.  A raw
//! (`#![no_std]`) program that builds for x86_64 and aarch64: its own
//! `_start`, and its syscalls through the overlay's floor on x86_64 or
//! through stubs of its own on aarch64.
//!
//! Run bare, it states its image, one `ok` a check:
//!
//! 1. the data: two pages of statics the image holds bytes for are at
//!    their addresses — every word read through a volatile load, so that
//!    no compiler folds the initializers in;
//! 2. the bss: two pages of statics the image holds no byte for are zero;
//! 3. the rodata: its bytes, as the source spells them;
//! 4. the heap: the break grows from the page after `_end`, gives pages
//!    that are zero and take a write, and refuses to go below that page;
//! 5. the permissions, each in a forked child the kernel kills and the
//!    parent reaps: a write to the rodata, a write to the text, and a call
//!    into the data — whose first word is a `ret`, so that a kernel that
//!    let the data execute would be seen to: the child would come back.
//!
//! The parent names each child — its pid, on a line of its own — before
//! the child faults, and the gate matches the kernel's line by that pid;
//! the run ends with `elftest: PASS`.  The two meet on a rendezvous first:
//! on two CPUs the child can otherwise reach its fault before the parent's
//! line is out.
//!
//! Run as `elftest refuse <path>`, `path` being this program's own file in
//! the image, it writes a patched copy under /tmp for every image r9 does
//! not run — the kinds of ELF64, the program headers the kernel cannot
//! honour, the loads its table refuses — execs each through a forked
//! child, and requires the child's exit message to carry the kernel's
//! words for it.  Last it execs the unpatched file from that directory,
//! which must run: an ELF read through a mount, not the boot image.

#![no_std]
#![no_main]

use core::fmt::Write as _;
use core::{fmt, ptr};

#[cfg(target_arch = "x86_64")]
#[allow(dead_code, unknown_lints)]
#[path = "../../../overlay/files/std/src/sys/pal/r9/raw.rs"]
mod raw;

#[cfg(target_arch = "aarch64")]
#[allow(dead_code)]
mod raw {
    mod nr {
        pub const CLOSE: usize = 4;
        pub const EXEC: usize = 7;
        pub const EXITS: usize = 8;
        pub const OPEN: usize = 14;
        pub const RFORK: usize = 19;
        pub const CREATE: usize = 22;
        pub const BRK: usize = 24;
        pub const REMOVE: usize = 25;
        pub const RENDEZVOUS: usize = 34;
        pub const ERRSTR: usize = 41;
        pub const AWAIT: usize = 47;
        pub const PREAD: usize = 50;
        pub const PWRITE: usize = 51;
    }

    pub const ERRMAX: usize = 128;
    pub const STREAM: usize = usize::MAX;

    // The kernel reads a syscall's number from x0 and its arguments from the
    // stack, at sp+8 and on (aarch64/src/syscall.rs: `sargs`).  Each stub
    // below copies its arguments there, keeping sp 16-byte aligned.
    /// A syscall of 1 argument, in the kernel's wire form.
    ///
    /// # Safety
    ///
    /// `nr` is the number of a syscall that takes 1 argument, and
    /// each is a full-width word; the kernel reads them where this stub
    /// lays them.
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

    /// A syscall of 2 arguments, in the kernel's wire form.
    ///
    /// # Safety
    ///
    /// `nr` is the number of a syscall that takes 2 arguments, and
    /// each is a full-width word; the kernel reads them where this stub
    /// lays them.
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

    /// A syscall of 3 arguments, in the kernel's wire form.
    ///
    /// # Safety
    ///
    /// `nr` is the number of a syscall that takes 3 arguments, and
    /// each is a full-width word; the kernel reads them where this stub
    /// lays them.
    #[unsafe(naked)]
    unsafe extern "C" fn sys3(nr: usize, a0: usize, a1: usize, a2: usize) -> isize {
        core::arch::naked_asm!(
            "sub sp, sp, #32",
            "str x1, [sp, #8]",
            "str x2, [sp, #16]",
            "str x3, [sp, #24]",
            "svc #0",
            "add sp, sp, #32",
            "ret",
        )
    }

    /// A syscall of 4 arguments, in the kernel's wire form.
    ///
    /// # Safety
    ///
    /// `nr` is the number of a syscall that takes 4 arguments, and
    /// each is a full-width word; the kernel reads them where this stub
    /// lays them.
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

    pub fn exits(msg: &[u8]) -> ! {
        let mut buf = [0u8; ERRMAX];
        let n = msg.len().min(ERRMAX - 1);
        buf[..n].copy_from_slice(&msg[..n]);
        // SAFETY: EXITS takes the address of a NUL-terminated message;
        // `buf` is this frame's, and its last byte stays the terminator.
        unsafe {
            sys1(nr::EXITS, buf.as_ptr() as usize);
        }
        let _ = &buf;
        unreachable!("exits returned")
    }

    pub fn errstr(buf: &mut [u8]) {
        // SAFETY: ERRSTR takes a buffer and its length; `buf` is the
        // caller's, valid for the call.
        unsafe {
            sys2(nr::ERRSTR, buf.as_mut_ptr() as usize, buf.len());
        }
    }

    pub fn open(path: &[u8], mode: usize) -> isize {
        // SAFETY: OPEN takes a NUL-terminated name and a mode; `path` is
        // the caller's, terminated.
        unsafe { sys2(nr::OPEN, path.as_ptr() as usize, mode) }
    }

    pub fn close(fd: usize) -> isize {
        // SAFETY: CLOSE takes a descriptor alone.
        unsafe { sys1(nr::CLOSE, fd) }
    }

    pub fn create(path: &[u8], mode: usize, perm: usize) -> isize {
        // SAFETY: CREATE takes a NUL-terminated name, a mode and a
        // permission; `path` is the caller's, terminated.
        unsafe { sys3(nr::CREATE, path.as_ptr() as usize, mode, perm) }
    }

    pub fn remove(path: &[u8]) -> isize {
        // SAFETY: REMOVE takes a NUL-terminated name; `path` is the
        // caller's, terminated.
        unsafe { sys1(nr::REMOVE, path.as_ptr() as usize) }
    }

    /// `exec(2)`: this process becomes `path`, run with `argv`.
    ///
    /// # Safety
    ///
    /// `path` is NUL-terminated, and `argv` is a NULL-terminated array of
    /// pointers to NUL-terminated strings, all in this process's memory.
    pub unsafe fn exec(path: &[u8], argv: *const *const u8) -> isize {
        // SAFETY: the function's contract.
        unsafe { sys2(nr::EXEC, path.as_ptr() as usize, argv as usize) }
    }

    /// `brk(2)`: the break moves to `addr`, and answers where it stands.
    ///
    /// # Safety
    ///
    /// The break is the heap's end: a caller that moves it over live
    /// memory, or reads the heap past it, is undefined.  The kernel
    /// refuses an address it cannot serve.
    pub unsafe fn brk(addr: usize) -> isize {
        // SAFETY: BRK takes the address alone.
        unsafe { sys1(nr::BRK, addr) }
    }

    /// `rfork(2)`: a new process.
    ///
    /// # Safety
    ///
    /// The call returns in two processes.  The caller's branch for the
    /// child must hold what the flags left it, and end in an exit.
    pub unsafe fn rfork(flag: usize) -> isize {
        // SAFETY: RFORK takes the flags alone.
        unsafe { sys1(nr::RFORK, flag) }
    }

    pub fn await_child(buf: &mut [u8]) -> isize {
        // SAFETY: AWAIT takes a buffer and its length; `buf` is the
        // caller's, valid for the call.
        unsafe { sys2(nr::AWAIT, buf.as_mut_ptr() as usize, buf.len()) }
    }

    pub fn rendezvous(tag: usize, value: usize) -> usize {
        // SAFETY: RENDEZVOUS takes two full-width words.
        unsafe { sys2(nr::RENDEZVOUS, tag, value) as usize }
    }

    pub fn pread(fd: usize, buf: &mut [u8], offset: usize) -> isize {
        // SAFETY: PREAD takes a descriptor, a buffer, its length and an
        // offset; `buf` is the caller's, valid for the call.
        unsafe { sys4(nr::PREAD, fd, buf.as_mut_ptr() as usize, buf.len(), offset) }
    }

    pub fn pwrite(fd: usize, buf: &[u8], offset: usize) -> isize {
        // SAFETY: PWRITE takes a descriptor, a buffer, its length and an
        // offset; `buf` is the caller's, valid for the call.
        unsafe { sys4(nr::PWRITE, fd, buf.as_ptr() as usize, buf.len(), offset) }
    }
}

const RFPROC: usize = 1 << 4;
const OREAD: usize = 0;
const ORDWR: usize = 2;
const PAGE: usize = 4096;
const WORDS_PER_PAGE: usize = PAGE / 8;
const WORDS: usize = 2 * WORDS_PER_PAGE;

/// The machine the other architecture's ELF64 names, in the header's
/// `e_machine`.
#[cfg(target_arch = "x86_64")]
const OTHER_MACHINE: u16 = 183;
#[cfg(target_arch = "aarch64")]
const OTHER_MACHINE: u16 = 62;

unsafe extern "C" {
    static _end: u8;
}

// The entry: the kernel's `[argc][argv…]` block at SP becomes main's two
// arguments, and main's return is the exit (it never returns).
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
    raw::exits(b"elftest panicked")
}

/// One page of words, aligned as one.
#[repr(align(4096))]
struct Page([u64; WORDS_PER_PAGE]);

/// The word of index `i`: of its own index, with no run of zeros or of
/// repeats.
const fn word(i: usize) -> u64 {
    (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (i as u64).rotate_left(47)
}

/// A word that returns to its caller, where the image must refuse to
/// execute: x86_64's `ret`, aarch64's `ret`.
#[cfg(target_arch = "x86_64")]
const RETURN: u64 = 0xc3;
#[cfg(target_arch = "aarch64")]
const RETURN: u64 = 0xd65f_03c0;

const fn data() -> [Page; 2] {
    let mut pages = [Page([0; WORDS_PER_PAGE]), Page([0; WORDS_PER_PAGE])];
    let mut i = 0;
    while i < WORDS {
        pages[i / WORDS_PER_PAGE].0[i % WORDS_PER_PAGE] = word(i);
        i += 1;
    }
    pages[0].0[0] = RETURN;
    pages
}

/// The data: two pages of statics the image holds bytes for.  A `static
/// mut` sits in `.data`, the writable load that reads from the file; the
/// first word is [`RETURN`], for the call the image must refuse.
static mut DATA: [Page; 2] = data();

/// Two pages of statics the image holds no byte for: `.bss`.
static mut ZERO: [Page; 2] = [Page([0; WORDS_PER_PAGE]), Page([0; WORDS_PER_PAGE])];

/// Read-only data.  What is read is held against a number ([`RODATA_FOLD`]),
/// never against a second copy of the bytes a linker may have folded into
/// one with it.
static RODATA: &[u8] = b"elftest: the rodata of this image, which no process may write\n";

/// `fold * 31 + byte` over RODATA's 62 bytes.
const RODATA_FOLD: u64 = 0xe9f1_9dec_f70f_cab0;

/// The copies `refuse` writes: the file as it was, and one being patched.
/// No program of this tree is a quarter of a megabyte.
const COPY_MAX: usize = 256 * 1024;
static mut ORIG: [u8; COPY_MAX] = [0; COPY_MAX];
static mut COPY: [u8; COPY_MAX] = [0; COPY_MAX];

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

/// The last error, as the kernel tells it: the message, a slice of the
/// caller's buffer.
fn errstr(buf: &mut [u8; raw::ERRMAX]) -> &str {
    buf[0] = 0;
    raw::errstr(buf);
    let n = buf.iter().position(|&byte| byte == 0).unwrap_or(buf.len());
    // SAFETY: the kernel writes the message NUL-terminated inside `buf`,
    // and it is the kernel's own text — UTF-8 by construction.
    unsafe { core::str::from_utf8_unchecked(&buf[..n]) }
}

/// The program's arguments, as the kernel seeded them.
struct Args {
    n: usize,
    argv: *const *const u8,
}

impl Args {
    /// The `i`th argument's bytes, without the terminator.
    fn get(&self, i: usize) -> Option<&'static [u8]> {
        if i >= self.n {
            return None;
        }
        // SAFETY: `argv[i]` is inside the block the kernel seeded, and
        // points at a NUL-terminated string in it.
        unsafe {
            let s = *self.argv.add(i);
            let mut len = 0;
            while *s.add(len) != 0 {
                len += 1;
            }
            Some(core::slice::from_raw_parts(s, len))
        }
    }
}

/// `s` into `buf`, NUL-terminated: the name a syscall takes.
fn name<'a>(buf: &'a mut [u8; 512], s: &[u8]) -> &'a [u8] {
    buf[..s.len()].copy_from_slice(s);
    buf[s.len()] = 0;
    &buf[..=s.len()]
}

/// Bytes as text, for a line: the kernel's words are UTF-8 by construction.
fn text(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes).unwrap_or("?")
}

/// A name being written into a fixed buffer: its bytes, and the NUL a
/// syscall's name ends with.
struct Name<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl fmt::Write for Name<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            // The last byte stays for the terminator.
            if self.len + 1 >= self.buf.len() {
                return Err(fmt::Error);
            }
            self.buf[self.len] = byte;
            self.len += 1;
        }
        Ok(())
    }
}

impl<'a> Name<'a> {
    /// The name, NUL-terminated.
    fn nul(self) -> &'a [u8] {
        self.buf[self.len] = 0;
        &self.buf[..=self.len]
    }
}

/// A word read so that no compiler folds it.
///
/// SAFETY: `at` is a mapped, 8-byte-aligned address of this image.
unsafe fn peek(at: *const u64) -> u64 {
    unsafe { ptr::read_volatile(at) }
}

/// Writes the rodata: a fault the kernel names, in a function of its own,
/// so that the fault's pc names it through the image's symbols.
///
/// SAFETY: the write is one the image refuses — the point of the leg.
#[inline(never)]
unsafe fn write_rodata() {
    // SAFETY: as the function's: the address is the rodata's own.
    unsafe { ptr::write_volatile(ptr::addr_of!(RODATA[0]) as *mut u8, 0) }
}

/// Never run: its bytes are the text's, for a write.
#[inline(never)]
fn never_called() {}

/// Writes the text.
///
/// SAFETY: the write is one the image refuses — the point of the leg.
#[inline(never)]
unsafe fn write_text() {
    // SAFETY: as the function's: the address is a function's first byte.
    let function: fn() = never_called;
    unsafe { ptr::write_volatile(function as usize as *mut u8, 0) }
}

/// Calls the data: the image refused to let it execute, or the word there
/// returns and the caller sees that it did.
///
/// SAFETY: the call is one the image refuses; were it not, the word at the
/// data's first address is a return.
#[inline(never)]
unsafe fn run_data() {
    // SAFETY: as the function's.
    unsafe {
        let call: unsafe extern "C" fn() = core::mem::transmute(ptr::addr_of!(DATA) as usize);
        call();
    }
}

/// Where a child meets its parent before it faults (on aarch64 at two
/// CPUs, three children of three faulted before the parent's line naming
/// them was out).
const NAMED: usize = 0x656c_6674_6573_7421;

/// Forks; the child waits until the parent's line naming it is out, runs
/// `run`, and — if it comes back — says so; the parent names the child for
/// the gate, lets it go, reaps it, and answers whether the kernel killed
/// it.  Each `run` is a fault by design.
fn killed(out: &mut Out, what: &str, run: unsafe fn()) -> bool {
    // SAFETY: the call returns in two processes, and the child's branch
    // ends in an exit.
    let child = unsafe { raw::rfork(RFPROC) };
    if child == 0 {
        raw::rendezvous(NAMED, 0);
        // SAFETY: each `run` states its own; one that comes back is the
        // finding, and is said.
        unsafe { run() };
        let _ = writeln!(out, "elftest: FAIL the {what} came back: the image let it");
        raw::exits(b"came back");
    }
    if child == -1 {
        let mut why = [0u8; raw::ERRMAX];
        let _ = writeln!(out, "elftest: FAIL rfork for the {what}: {}", errstr(&mut why));
        return false;
    }
    let _ = writeln!(out, "elftest: the {what} is pid {child}");
    raw::rendezvous(NAMED, 0);
    let mut msg = [0u8; raw::ERRMAX];
    let n = raw::await_child(&mut msg);
    let text = core::str::from_utf8(&msg[..n.max(0) as usize]).unwrap_or("?");
    let _ = writeln!(out, "elftest: the {what} died: {text}");
    // `{pid} 0 0 0 {status}`: a status with no blank in it stands unquoted.
    text.ends_with(" fault")
}

/// One check's line, and its weight in the run's.
fn check(out: &mut Out, good: &mut bool, what: fmt::Arguments, ok: bool) {
    let _ = writeln!(out, "elftest: {} {}", what, if ok { "ok" } else { "FAIL" });
    *good &= ok;
}

/// The image, as the kernel made of this program: what the loads hold and
/// what they permit.
fn the_image(out: &mut Out) -> bool {
    let mut good = true;

    // The data: the bytes the image holds, at their addresses — the first
    // word the return the image must not execute.
    let mut data = true;
    for i in 0..WORDS {
        // SAFETY: DATA is this image's own static, mapped and aligned.
        let held = unsafe { peek(ptr::addr_of!(DATA[i / WORDS_PER_PAGE].0[i % WORDS_PER_PAGE])) };
        if held != if i == 0 { RETURN } else { word(i) } {
            data = false;
        }
    }
    check(out, &mut good, format_args!("data ({WORDS} words)"), data);

    // The bss: zero.
    let mut zero = true;
    for i in 0..WORDS {
        // SAFETY: as the data's.
        if unsafe { peek(ptr::addr_of!(ZERO[i / WORDS_PER_PAGE].0[i % WORDS_PER_PAGE])) } != 0 {
            zero = false;
        }
    }
    check(out, &mut good, format_args!("bss"), zero);

    // The rodata: its bytes, folded.
    let mut fold = 0u64;
    for i in 0..RODATA.len() {
        // SAFETY: RODATA is this image's own static, one byte at a time.
        let byte = unsafe { ptr::read_volatile(ptr::addr_of!(RODATA[i])) };
        fold = fold.wrapping_mul(31).wrapping_add(u64::from(byte));
    }
    check(out, &mut good, format_args!("rodata (folds to {fold:#x})"), fold == RODATA_FOLD);

    // The heap: the page after `_end` is where the break begins.
    let floor = (ptr::addr_of!(_end) as usize + PAGE - 1) & !(PAGE - 1);
    // SAFETY: the break grows from the page after `_end`, as the std's
    // allocator grows it; the three pages are then this process's own.
    let grew = unsafe { raw::brk(floor + 3 * PAGE) };
    let mut fresh = grew >= 0;
    let mut kept = true;
    for page in 0..3 {
        let at = floor + page * PAGE;
        for off in (0..PAGE).step_by(8) {
            // SAFETY: `at + off` is a word of a page the break just gave.
            unsafe {
                if peek((at + off) as *const u64) != 0 {
                    fresh = false;
                }
                ptr::write_volatile((at + off) as *mut u64, word(page * PAGE / 8 + off / 8));
                if peek((at + off) as *const u64) != word(page * PAGE / 8 + off / 8) {
                    kept = false;
                }
            }
        }
    }
    // SAFETY: a break below the heap's page, which the kernel refuses and
    // the heap is not moved by.
    let below = unsafe { raw::brk(floor - PAGE) };
    let mut why = [0u8; raw::ERRMAX];
    let said = if below < 0 { errstr(&mut why) } else { "" };
    check(out, &mut good, format_args!("heap"), grew >= 0 && fresh && kept && below < 0);
    let _ = writeln!(
        out,
        "elftest: the heap begins at {floor:#x}: brk above answers {grew}, its three pages are zero: {fresh}, and keep a write: {kept}; brk below answers {below}: {said}"
    );

    // The permissions: each a child the kernel kills.
    let rodata = killed(out, "rodata writer", write_rodata);
    check(out, &mut good, format_args!("rodata is read-only"), rodata);
    let text = killed(out, "text writer", write_text);
    check(out, &mut good, format_args!("text is read-only"), text);
    let data = killed(out, "data runner", run_data);
    check(out, &mut good, format_args!("data does not execute"), data);
    good
}

// --- refuse: the images r9 does not run, each by the kernel's words ------

/// Little-endian readers and writers for the header's fields.
fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    let mut raw = [0u8; 8];
    raw.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(raw)
}
fn put16(b: &mut [u8], at: usize, v: u16) {
    b[at..at + 2].copy_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut [u8], at: usize, v: u32) {
    b[at..at + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], at: usize, v: u64) {
    b[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

/// What the file's header states, as the patches need it: where the
/// program headers are, and which of them is which load.
struct Header {
    phoff: usize,
    stride: usize,
    text: usize,
    rodata: usize,
    data: usize,
    stack: usize,
}

fn header(file: &[u8]) -> Option<Header> {
    if file.len() < 64 || &file[..4] != b"\x7fELF" || file[4] != 2 || file[5] != 1 {
        return None;
    }
    let phoff = u64_at(file, 0x20) as usize;
    let stride = u16_at(file, 0x36) as usize;
    let phnum = u16_at(file, 0x38) as usize;
    if stride != 56 {
        return None;
    }
    let (mut text, mut rodata, mut data, mut stack) = (None, None, None, None);
    for i in 0..phnum {
        let at = phoff + i * stride;
        let (ty, flags) = (u32_at(file, at), u32_at(file, at + 4));
        // 1 is a load; 0x6474e551 the stack's permissions, a type r9 skips.
        // The flags: 1 executes, 2 writes, 4 reads.
        match (ty, flags) {
            (1, 6) => data = Some(i),
            (1, 5) => text = Some(i),
            (1, 4) => rodata = Some(i),
            (0x6474_e551, _) => stack = Some(i),
            _ => {}
        }
    }
    Some(Header { phoff, stride, text: text?, rodata: rodata?, data: data?, stack: stack? })
}

/// One way to make the file an image r9 refuses.  Each is a patch on the
/// file as this toolchain links it; [`apply`] answers the copy's length.
#[derive(Clone, Copy)]
enum Patch {
    Short,
    Class,
    Endian,
    Dyn,
    Reloc,
    Machine,
    Phdrs,
    Stride,
    Interp,
    Dynamic,
    Tls,
    NoSegments,
    Seventeen,
    FileOverRoom,
    Empty,
    WriteExec,
    AboveUstop,
    KeyLimit,
    Body,
    Table,
    Skew,
    Overlap,
    SharedPage,
    TwoAddresses,
    Entry,
}

/// Every image r9 does not run that a patch on this file can make, with
/// the kernel's words for it.
const CASES: [(&str, Patch, &str); 25] = [
    ("short", Patch::Short, "exec: short ELF64 header"),
    ("class", Patch::Class, "exec: not an ELF64 image"),
    ("endian", Patch::Endian, "exec: not a little-endian ELF64"),
    ("dyn", Patch::Dyn, "exec: a position-independent executable (ET_DYN)"),
    ("reloc", Patch::Reloc, "exec: not an executable"),
    ("machine", Patch::Machine, "exec: an ELF64 for another machine"),
    ("phdrs", Patch::Phdrs, "exec: too many program headers"),
    ("stride", Patch::Stride, "exec: a program header shorter than 56 bytes"),
    ("interp", Patch::Interp, "exec: the image asks for a program interpreter (PT_INTERP)"),
    ("dynamic", Patch::Dynamic, "exec: the image has a dynamic section (PT_DYNAMIC)"),
    ("tls", Patch::Tls, "exec: the image has thread-local storage (PT_TLS)"),
    ("no-segments", Patch::NoSegments, "exec: image has no segments"),
    ("seventeen", Patch::Seventeen, "exec: too many loadable segments"),
    (
        "file-over-room",
        Patch::FileOverRoom,
        "exec: segment holds more file bytes than it has room for",
    ),
    ("empty", Patch::Empty, "exec: empty segment"),
    ("write-exec", Patch::WriteExec, "exec: segment is writable and executable"),
    ("above-ustop", Patch::AboveUstop, "exec: image exceeds USTOP"),
    ("key-limit", Patch::KeyLimit, "exec: a private page above 16 TiB overflows its cache key"),
    ("body", Patch::Body, "exec: truncated binary"),
    ("table", Patch::Table, "exec: truncated binary"),
    ("skew", Patch::Skew, "exec: a read-only segment's file offset and address disagree"),
    ("overlap", Patch::Overlap, "exec: segments overlap"),
    ("shared-page", Patch::SharedPage, "exec: segments share a page and disagree"),
    (
        "two-addresses",
        Patch::TwoAddresses,
        "exec: segments map one page of the image at two addresses",
    ),
    ("entry", Patch::Entry, "exec: entry outside an executable segment"),
];

fn apply(patch: Patch, file: &mut [u8], h: &Header, len: usize) -> usize {
    let ph = |i: usize| h.phoff + i * h.stride;
    match patch {
        Patch::Short => 63,
        Patch::Class => {
            file[4] = 1;
            len
        }
        Patch::Endian => {
            file[5] = 2;
            len
        }
        Patch::Dyn => {
            put16(file, 0x10, 3);
            len
        }
        Patch::Reloc => {
            put16(file, 0x10, 1);
            len
        }
        Patch::Machine => {
            put16(file, 0x12, OTHER_MACHINE);
            len
        }
        Patch::Phdrs => {
            put16(file, 0x38, 65);
            len
        }
        Patch::Stride => {
            put16(file, 0x36, 55);
            len
        }
        Patch::Interp => {
            put32(file, ph(h.stack), 3);
            len
        }
        Patch::Dynamic => {
            put32(file, ph(h.stack), 2);
            len
        }
        Patch::Tls => {
            put32(file, ph(h.stack), 7);
            len
        }
        Patch::NoSegments => {
            for i in [h.text, h.rodata, h.data] {
                put32(file, ph(i), 6);
            }
            len
        }
        Patch::Seventeen => {
            // Seventeen loads of one page of the file each, at seventeen
            // addresses: more than a table holds.
            put16(file, 0x38, 17);
            let (off, va) = (u64_at(file, ph(h.text) + 8), u64_at(file, ph(h.text) + 16));
            for i in 0..17 {
                let at = h.phoff + i * h.stride;
                put32(file, at, 1);
                put32(file, at + 4, 5);
                put64(file, at + 8, off);
                put64(file, at + 16, va + 0x1000 * i as u64);
                put64(file, at + 32, 8);
                put64(file, at + 40, 8);
            }
            len
        }
        Patch::FileOverRoom => {
            let at = ph(h.data);
            put64(file, at + 32, u64_at(file, at + 40) + 8);
            len
        }
        Patch::Empty => {
            put64(file, ph(h.rodata) + 32, 0);
            put64(file, ph(h.rodata) + 40, 0);
            len
        }
        Patch::WriteExec => {
            let at = ph(h.data);
            put32(file, at + 4, u32_at(file, at + 4) | 1);
            len
        }
        Patch::AboveUstop => {
            put64(file, ph(h.data) + 16, 0xffff_ffff_ffff_f000);
            len
        }
        Patch::KeyLimit => {
            // 16 TiB (2^44): under USTOP, past the page cache's private key.
            put64(file, ph(h.data) + 16, 1 << 44);
            len
        }
        Patch::Body => {
            let at = ph(h.data);
            (u64_at(file, at + 8) + u64_at(file, at + 32) - 16) as usize
        }
        // The fourth program header, cut short.
        Patch::Table => h.phoff + 3 * h.stride + 10,
        Patch::Skew => {
            let at = ph(h.rodata);
            put64(file, at + 8, u64_at(file, at + 8) + 4);
            len
        }
        Patch::Overlap => {
            // The rodata read from the text's file bytes, a page into the
            // text: the skew stays whole, and the ranges meet.
            let (t, r) = (ph(h.text), ph(h.rodata));
            put64(file, r + 16, u64_at(file, t + 16) + 0x1000);
            put64(file, r + 8, u64_at(file, t + 8));
            len
        }
        Patch::SharedPage => {
            // The text cut to end half-way through its last page, and the
            // rodata begun twelve bytes after that end — in the page, at
            // its own skew, reading the bytes that follow the cut in the
            // file: the two touch the page, and disagree on where the
            // text's bytes end in it.
            let (t, r) = (ph(h.text), ph(h.rodata));
            let tva = u64_at(file, t + 16);
            let cut = (u64_at(file, t + 32) & !0xfff) | 0x800;
            put64(file, t + 32, cut);
            put64(file, t + 40, cut);
            let (roff, rva) = (u64_at(file, r + 8), u64_at(file, r + 16));
            put64(file, r + 16, tva + cut + 12);
            put64(file, r + 8, roff + tva + cut + 12 - rva);
            len
        }
        Patch::TwoAddresses => {
            let (t, r) = (ph(h.text), ph(h.rodata));
            put64(file, r + 8, u64_at(file, t + 8));
            len
        }
        Patch::Entry => {
            put64(file, 0x18, 0);
            len
        }
    }
}

/// The kernel's words as its wait message carries them: quoted — each
/// quote among them doubled — when they hold a byte no bare word does
/// (both architectures' `syscall.rs`: `quote_status`).  `None` only if
/// `into` is too small for them.
fn quoted<'a>(words: &str, into: &'a mut [u8]) -> Option<&'a str> {
    let quoted = words.bytes().any(|b| b <= b' ' || b == b'\'');
    let mut at = 0;
    if quoted {
        into[at] = b'\'';
        at += 1;
    }
    for &b in words.as_bytes() {
        if b == b'\'' {
            into[at] = b'\'';
            at += 1;
        }
        into[at] = b;
        at += 1;
    }
    if quoted {
        into[at] = b'\'';
        at += 1;
    }
    core::str::from_utf8(&into[..at]).ok()
}

/// Forks, and in the child execs `path` with `mode` as its only argument; a
/// child whose exec fails goes out with the kernel's words as its message.
/// The parent answers the wait message in `msg`, and its length (-1 when
/// the fork failed).
fn exec_child(path: &[u8], mode: &[u8], msg: &mut [u8; raw::ERRMAX]) -> isize {
    let argv0 = *b"elftest\0";
    let mut argv1 = [0u8; 16];
    argv1[..mode.len()].copy_from_slice(mode);
    argv1[mode.len()] = 0;
    let argv = [argv0.as_ptr(), argv1.as_ptr(), ptr::null()];
    // SAFETY: the call returns in two processes, and the child's branch
    // ends in an exit.
    let child = unsafe { raw::rfork(RFPROC) };
    if child == 0 {
        // SAFETY: `path` is NUL-terminated, and `argv` is a NULL-terminated
        // array of pointers to NUL-terminated strings, all in this process.
        if unsafe { raw::exec(path, argv.as_ptr()) } < 0 {
            let mut why = [0u8; raw::ERRMAX];
            let said = errstr(&mut why);
            let mut text = [0u8; raw::ERRMAX];
            text[..said.len()].copy_from_slice(said.as_bytes());
            raw::exits(&text[..said.len()]);
        }
        raw::exits(b"exec returned");
    }
    if child == -1 {
        return -1;
    }
    raw::await_child(msg)
}

/// The file at `path`, whole, into `into`; its length, or None when it
/// cannot be read whole.
fn read_file(path: &[u8], into: &mut [u8]) -> Option<usize> {
    let fd = raw::open(path, OREAD);
    if fd < 0 {
        return None;
    }
    let mut total = 0;
    while total < into.len() {
        let n = raw::pread(fd as usize, &mut into[total..], total);
        if n <= 0 {
            return (n == 0).then_some(total);
        }
        total += n as usize;
    }
    None
}

/// `bytes` as the file at `path`: made, and written whole.
fn write_copy(path: &[u8], bytes: &[u8]) -> bool {
    let fd = raw::create(path, ORDWR, 0o755);
    if fd < 0 {
        return false;
    }
    let mut at = 0;
    while at < bytes.len() {
        let n = raw::pwrite(fd as usize, &bytes[at..], at);
        if n <= 0 {
            break;
        }
        at += n as usize;
    }
    let _ = raw::close(fd as usize);
    at == bytes.len()
}

/// `refuse <path>`: every image r9 does not run, by the kernel's words,
/// and the unpatched file run from where the copies were written.
fn refuse(out: &mut Out, path: &[u8]) -> bool {
    let mut source = [0u8; 512];
    let mut why = [0u8; raw::ERRMAX];
    // SAFETY: ORIG and COPY are this process's own statics, and no other
    // code names them.
    let (orig, copy) = unsafe { (&mut *ptr::addr_of_mut!(ORIG), &mut *ptr::addr_of_mut!(COPY)) };
    let Some(len) = read_file(name(&mut source, path), orig) else {
        let _ = writeln!(
            out,
            "elftest: FAIL the file at {} cannot be read whole: {}",
            text(path),
            errstr(&mut why)
        );
        return false;
    };
    let Some(h) = header(&orig[..len]) else {
        let _ = writeln!(
            out,
            "elftest: FAIL the file at {} is not an ELF64 as this toolchain links one",
            text(path)
        );
        return false;
    };
    let _ = writeln!(
        out,
        "elftest: refuse: {} as linked: {} bytes, program headers at {:#x}",
        text(path),
        len,
        h.phoff
    );

    let mut good = true;
    let mut passed = 0;
    let mut held = [0u8; raw::ERRMAX];
    for (name, patch, want) in CASES {
        copy[..len].copy_from_slice(&orig[..len]);
        let patched = apply(patch, copy, &h, len);
        let mut name_buf = Name { buf: &mut [0u8; 64], len: 0 };
        if write!(name_buf, "/tmp/elftest-{name}.elf").is_err() {
            let _ = writeln!(out, "elftest: FAIL the name of the {name} copy does not fit");
            good = false;
            continue;
        }
        let target = name_buf.nul();
        if !write_copy(target, &copy[..patched]) {
            let _ = writeln!(
                out,
                "elftest: FAIL the {name} copy cannot be written to /tmp: {}",
                errstr(&mut why)
            );
            good = false;
            continue;
        }
        let mut msg = [0u8; raw::ERRMAX];
        let n = exec_child(target, b"ran", &mut msg);
        let said = match usize::try_from(n) {
            Ok(n) => text(&msg[..n]),
            Err(_) => {
                let _ = writeln!(out, "elftest: FAIL the {name} child: {}", errstr(&mut why));
                good = false;
                continue;
            }
        };
        let ok = quoted(want, &mut held).is_some_and(|want| said.contains(want));
        good &= ok;
        passed += ok as usize;
        let _ = writeln!(
            out,
            "elftest: refuse {name} {}: the child said {said}",
            if ok { "ok" } else { "FAIL" }
        );
        let _ = raw::remove(target);
    }

    // The unpatched file, from the same directory: it runs.
    let mut name_buf = Name { buf: &mut [0u8; 64], len: 0 };
    let _ = write!(name_buf, "/tmp/elftest-unpatched.elf");
    let target = name_buf.nul();
    let mut ran = false;
    if write_copy(target, &orig[..len]) {
        let mut msg = [0u8; raw::ERRMAX];
        let n = exec_child(target, b"ran", &mut msg);
        let said = text(&msg[..n.max(0) as usize]);
        ran = n >= 0 && said.contains("elftest ran: the image was not refused");
        let _ = writeln!(
            out,
            "elftest: the unpatched file from /tmp {}: the child said {said}",
            if ran { "ran ok" } else { "FAIL" }
        );
        let _ = raw::remove(target);
    } else {
        let _ = writeln!(
            out,
            "elftest: FAIL the unpatched copy cannot be written to /tmp: {}",
            errstr(&mut why)
        );
    }
    let _ = writeln!(out, "elftest: {passed} of {} refusals by the kernel's words", CASES.len());
    good && ran
}

/// The C `main` `_start` calls: the program's whole run.
#[unsafe(no_mangle)]
extern "C" fn main(argc: i32, argv: *const *const u8) {
    let mut out = Out::new();
    let args = Args { n: argc.max(0) as usize, argv };
    let good = match (args.get(1), args.get(2)) {
        (Some(b"ran"), _) => {
            raw::exits(b"elftest ran: the image was not refused");
        }
        (Some(b"refuse"), Some(path)) => refuse(&mut out, path),
        (Some(mode), _) if args.get(2).is_none() && !mode.is_empty() => {
            let _ = writeln!(out, "elftest: unknown mode {}", text(mode));
            false
        }
        _ => the_image(&mut out),
    };
    let _ = writeln!(out, "elftest: {}", if good { "PASS" } else { "FAIL" });
    raw::exits(if good { b"" } else { b"elftest failed" });
}
