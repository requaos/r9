//! `sdtest` — plan 13-01's leg (STOR-14): a program over `#S`, the storage
//! device, on disk images the HOST wrote first and compares again once
//! this process is through and QEMU is killed outright.  A raw
//! (`#![no_std]`) program that builds for x86_64 and aarch64: its own
//! `_start`, and its syscalls through the overlay's floor on x86_64 or
//! through stubs of its own on aarch64.
//!
//! The host writes a byte pattern over the first mebibyte of the first
//! disk ([`pattern`], which the gate's host side computes too); the
//! second disk is zeros.  Run as `sdtest 1 <unit0> <unit1>`, the first
//! boot states the tree (stat, a unit's ctl text), reads the pattern
//! back, makes the writes — two at odd offsets across a sector's edge,
//! one of 2 MiB, one of 3 MiB that moves 2 (the device's one-call bound),
//! one at the disk's end that moves what is left of it — runs the
//! partition verbs (`part`, the ctl text, a write clipped at the
//! partition, a read of 0 and a write refused past its end, `delpart`
//! under an open descriptor — the descriptor answers "media or partition
//! has changed", and a ctl opened before the `delpart` still takes a
//! verb, the donor's rule — `part` past the disk), writes once on the
//! second disk, and reads it all back against [`disk0_after`] and
//! [`disk1_after`].  Run as `sdtest 2 …` on the next boot of the same
//! images, it writes nothing and reads everything back against the same
//! two: what the first boot's writes left is what the disk holds now.
//! The host then compares both files byte for byte with its own copies of
//! that model.  Every leg is one `sdtest: … ok` line, or a `sdtest: FAIL`
//! one with the kernel's words; the run ends with `sdtest: PASS`.  With
//! a clock (x86_64) each write and each read-back says what it cost, a
//! request at a time.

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
        pub const EXITS: usize = 8;
        pub const OPEN: usize = 14;
        pub const ERRSTR: usize = 41;
        pub const FSTAT: usize = 43;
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

    pub fn fstat(fd: usize, buf: &mut [u8]) -> isize {
        // SAFETY: FSTAT takes a descriptor, a buffer and its length; `buf`
        // is the caller's, valid for the call.
        unsafe { sys3(nr::FSTAT, fd, buf.as_mut_ptr() as usize, buf.len()) }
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

const OREAD: usize = 0;
const OWRITE: usize = 1;
const ORDWR: usize = 2;
const SECTOR: usize = 512;
const KIB: usize = 1 << 10;
const MIB: usize = 1 << 20;
const PAGE: usize = 4096;

/// The disks the gate makes, and the host pattern's extent on the first.
const DISK: usize = 64 * MIB;
const SECTORS: usize = DISK / SECTOR;
const PATTERN_BYTES: usize = MIB;
/// The partition the first boot makes, in sectors of the first disk:
/// sixteen mebibytes in, eight kibibytes long.
const PART_START: usize = 4096;
const PART_END: usize = PART_START + 8 * KIB / SECTOR;

/// One write of the first boot: where it is asked for on its disk, how
/// many bytes, the byte it carries, and how many land — a write the
/// device's one-call bound or the file's end clips moves fewer.
#[derive(Clone, Copy)]
struct Write {
    at: usize,
    ask: usize,
    byte: u8,
    lands: usize,
}

const W1: Write = Write { at: 511, ask: 513, byte: 0x11, lands: 513 };
const W2: Write = Write { at: 4096 + 511, ask: 511, byte: 0x22, lands: 511 };
const W3: Write = Write { at: 2 * MIB, ask: 2 * MIB, byte: 0x33, lands: 2 * MIB };
const W4: Write = Write { at: 4 * MIB, ask: 3 * MIB, byte: 0x44, lands: 2 * MIB };
const W5: Write = Write { at: 63 * MIB, ask: 3 * MIB, byte: 0x45, lands: MIB };
/// The write the first boot makes on the partition's own file: nine
/// kibibytes asked at its start, of which the eight-kibibyte partition
/// takes eight.  (`at` is the file's offset; on the disk the bytes land at
/// the partition's first sector — [`disk0_after`].)
const PW: Write = Write { at: 0, ask: 9 * KIB, byte: 0x55, lands: 8 * KIB };
const W6: Write = Write { at: MIB + 511, ask: 600, byte: 0x66, lands: 600 };

/// The writes the first boot makes on the first disk through `data`, each
/// with the words its line names it by.
const DISK0_WRITES: [(Write, &str); 5] = [
    (W1, "across a sector's edge"),
    (W2, "ending across a sector's edge"),
    (W3, "the one-call bound"),
    (W4, "clipped at the one-call bound"),
    (W5, "clipped at the disk's end"),
];

/// What the host wrote into the first mebibyte of the first disk: a byte
/// a sixteen-byte group of a sector, different from its neighbours'.  The
/// gate's host side computes the same bytes (gates/x86_64/sd-r9.expect,
/// `pattern`): a read that returned stale or shifted bytes would not
/// match it.
const fn pattern(sector: usize, byte: usize) -> u8 {
    (((sector * 131 + (byte >> 4)) & 0xFF) ^ 0x5C) as u8
}

/// The first disk before this program writes: the host's pattern, then
/// nothing.
const fn disk0_before(off: usize) -> u8 {
    if off < PATTERN_BYTES { pattern(off / SECTOR, off % SECTOR) } else { 0 }
}

const fn within(w: Write, off: usize) -> bool {
    w.at <= off && off < w.at + w.lands
}

/// The first disk after the first boot: the writes over that, in the
/// order the boot made them — the partition's write is the last one on
/// this disk, over the first eight kibibytes of W3's, and lands at the
/// partition's first sector.
const fn disk0_after(off: usize) -> u8 {
    if within(PW, off.wrapping_sub(PART_START * SECTOR)) {
        PW.byte
    } else if within(W1, off) {
        W1.byte
    } else if within(W2, off) {
        W2.byte
    } else if within(W3, off) {
        W3.byte
    } else if within(W4, off) {
        W4.byte
    } else if within(W5, off) {
        W5.byte
    } else {
        disk0_before(off)
    }
}

/// The second disk after the first boot: zeros, with the one write over
/// them.
const fn disk1_after(off: usize) -> u8 {
    if within(W6, off) { W6.byte } else { 0 }
}

const fn zeros(_off: usize) -> u8 {
    0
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
    raw::exits(b"sdtest panicked")
}

/// The write legs' buffer: the largest write asked for.
static mut BIG: [u8; 3 * MIB] = [0; 3 * MIB];
/// One page, for the reads.
static mut READ: [u8; PAGE] = [0; PAGE];

/// All of `BIG`, writable.  The buffer is this program's alone — one
/// process, no thread — and no other reference to it is live while this
/// one is.
fn big() -> &'static mut [u8] {
    // SAFETY: the function's contract.
    unsafe { &mut *ptr::addr_of_mut!(BIG) }
}

/// The read page, writable, under `big`'s contract.
fn page() -> &'static mut [u8] {
    // SAFETY: as `big`: the program's alone, one reference at a time.
    unsafe { &mut *ptr::addr_of_mut!(READ) }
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

/// Bytes as text, for a line: the kernel's words are UTF-8 by construction.
fn text(bytes: &[u8]) -> &str {
    core::str::from_utf8(bytes).unwrap_or("?")
}

/// The kernel's last words, taken at once (the next call can replace
/// them) and held past the buffer that carried them.
fn words(n: isize) -> Words {
    let mut buf = [0u8; raw::ERRMAX];
    if n < 0 {
        raw::errstr(&mut buf);
    }
    let len = buf.iter().position(|&byte| byte == 0).unwrap_or(buf.len());
    Words { buf, len }
}

/// The kernel's words of one refused call.
struct Words {
    buf: [u8; raw::ERRMAX],
    len: usize,
}

impl Words {
    fn the(&self) -> &str {
        text(&self.buf[..self.len])
    }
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

/// A name being built into a fixed buffer, with the NUL a syscall's name
/// ends with.
struct Name<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl fmt::Write for Name<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        // The last byte stays for the terminator.
        if end + 1 > self.buf.len() {
            return Err(fmt::Error);
        }
        self.buf[self.len..end].copy_from_slice(s.as_bytes());
        self.len = end;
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

/// `parts` joined by `/`, NUL-terminated.
fn path<'a>(buf: &'a mut [u8; 256], parts: &[&[u8]]) -> &'a [u8] {
    let mut name = Name { buf, len: 0 };
    for (i, part) in parts.iter().enumerate() {
        if i != 0 {
            let _ = write!(name, "/");
        }
        let _ = name.write_str(text(part));
    }
    name.nul()
}

/// What a stat(5) record says of a file: the fields the legs pin.  The
/// offsets are the kernel's StatWriter's, under the record's size prefix.
struct Facts {
    typ: u8,
    mode: u32,
    length: u64,
}

impl fmt::Display for Facts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "a file of type {:#x}, mode 0{:03o} and length {}",
            self.typ,
            self.mode & 0o777,
            self.length
        )
    }
}

fn facts(fd: usize) -> Option<Facts> {
    let mut rec = [0u8; 256];
    let n = raw::fstat(fd, &mut rec);
    if n <= 0 || n as usize > rec.len() {
        return None;
    }
    let u32at =
        |at: usize| -> Option<u32> { Some(u32::from_le_bytes(rec[at..at + 4].try_into().ok()?)) };
    let u64at =
        |at: usize| -> Option<u64> { Some(u64::from_le_bytes(rec[at..at + 8].try_into().ok()?)) };
    Some(Facts { typ: rec[8], mode: u32at(21)?, length: u64at(33)? })
}

/// One leg's outcome, and where the lines go.
struct Report {
    out: Out,
    good: bool,
}

impl Report {
    fn ok(&mut self, what: fmt::Arguments) {
        let _ = writeln!(self.out, "sdtest: {what} ok");
    }

    /// A line that is not a leg: a reading the gate records.
    fn say(&mut self, line: fmt::Arguments) {
        let _ = writeln!(self.out, "sdtest: {line}");
    }

    fn fail(&mut self, what: fmt::Arguments, why: fmt::Arguments) {
        let _ = writeln!(self.out, "sdtest: FAIL {what}: {why}");
        self.good = false;
    }
}

/// `parts` opened in `mode`; `None` has said the kernel's words.
fn opened(rep: &mut Report, buf: &mut [u8; 256], parts: &[&[u8]], mode: usize) -> Option<usize> {
    let name = path(buf, parts);
    let n = raw::open(name, mode);
    if n < 0 {
        let said = words(n);
        rep.fail(
            format_args!("open {}", text(&name[..name.len() - 1])),
            format_args!("{}", said.the()),
        );
        return None;
    }
    Some(n as usize)
}

/// A leg that expects the call refused: it answered -1, and the kernel's
/// words carry `word`.
fn refused(rep: &mut Report, n: isize, what: fmt::Arguments, word: &str) {
    let said = words(n);
    if n == -1 && said.the().contains(word) {
        rep.ok(format_args!("{what}: {:?}", said.the()));
    } else {
        rep.fail(
            what,
            format_args!(
                "{} came back, wanted -1 and {word:?} in the kernel's words; it said {:?}",
                n,
                said.the()
            ),
        );
    }
}

/// A leg that expects the call's count: it answered `want`.
fn counted(rep: &mut Report, n: isize, what: fmt::Arguments, want: isize) {
    if n == want {
        rep.ok(format_args!("{what}: {n}"));
    } else {
        if n < 0 {
            let said = words(n);
            rep.fail(what, format_args!("{n} came back, wanted {want}: {}", said.the()));
        } else {
            rep.fail(what, format_args!("{n} came back, wanted {want}"));
        }
    }
}

/// A file's three facts as a leg: what `fstat` says of `fd` is `want`.
fn statted(rep: &mut Report, what: fmt::Arguments, fd: usize, want: Facts) {
    match facts(fd) {
        Some(f) if f.typ == want.typ && f.mode & 0o777 == want.mode && f.length == want.length => {
            rep.ok(format_args!("{what}: {f}"))
        }
        Some(f) => rep.fail(what, format_args!("{f}, wanted {want}")),
        None => rep.fail(what, format_args!("no stat record")),
    }
}

/// The page at `off` read whole from `fd`; `Err(the count)` when the
/// device gave fewer or refused.
fn read_page(fd: usize, off: usize) -> Result<&'static [u8], isize> {
    let buf = page();
    let n = raw::pread(fd, buf, off);
    if n == PAGE as isize { Ok(&buf[..PAGE]) } else { Err(n) }
}

/// Why a read-back stopped.
enum Wrong {
    /// The page at the offset was not read whole: the count.
    Page(usize, isize),
    /// The byte at the offset: what was read, what was wanted.
    Byte(usize, u8, u8),
}

/// `len` bytes from `off` — both multiples of the page — read back
/// against `want`.
fn holds(fd: usize, off: usize, len: usize, want: fn(usize) -> u8) -> Result<(), Wrong> {
    for at in (off..off + len).step_by(PAGE) {
        let got = read_page(fd, at).map_err(|n| Wrong::Page(at, n))?;
        for (j, &byte) in got.iter().enumerate() {
            let wanted = want(at + j);
            if byte != wanted {
                return Err(Wrong::Byte(at + j, byte, wanted));
            }
        }
    }
    Ok(())
}

/// A read-back leg: `len` bytes from `off` of `fd` are what `want` says.
fn leg_holds(
    rep: &mut Report,
    fd: usize,
    unit: &str,
    what: &str,
    off: usize,
    len: usize,
    want: fn(usize) -> u8,
) {
    let what = format_args!("{unit}: {what}");
    let t0 = clock();
    let verdict = holds(fd, off, len, want);
    let t1 = clock();
    // With a clock, what the read cost: a page a request ("about" — a
    // page that is not the request's whole is still one).
    let spent = elapsed_us(t0, t1);
    if spent > 0 {
        let requests = (len + PAGE - 1) / PAGE;
        rep.say(format_args!(
            "{unit}: that read took {spent} us over about {requests} requests, about {} us a request",
            spent / requests as u64
        ));
    }
    match verdict {
        Ok(()) => rep.ok(what),
        Err(Wrong::Page(at, n)) => {
            let said = words(n);
            rep.fail(what, format_args!("the page at {at} read {n}: {}", said.the()))
        }
        Err(Wrong::Byte(at, got, wanted)) => {
            rep.fail(what, format_args!("byte {got:#04x} at {at}, wanted {wanted:#04x}"))
        }
    }
}

/// One write of the first boot, on `fd` — the `data` of `unit`, or the
/// file `of` under it (`of` is empty for `data`): the buffer filled, the
/// count taken, and the count the device owes.  With a clock, what the write cost, a request at a
/// time (the device's one request is eight sectors; a write that misses
/// a sector's edge is a read and a write, and one without a write-through
/// cache ends in a flush — so "about").
fn leg_write(rep: &mut Report, fd: usize, unit: &str, of: &str, w: Write, what: &str) {
    let bytes = &mut big()[..w.ask];
    bytes.fill(w.byte);
    let t0 = clock();
    let n = raw::pwrite(fd, bytes, w.at);
    let t1 = clock();
    let slash = if of.is_empty() { "" } else { "/" };
    counted(
        rep,
        n,
        format_args!("{unit}{slash}{of}: write {} bytes at {}, {what}", w.ask, w.at),
        w.lands as isize,
    );
    let spent = elapsed_us(t0, t1);
    if spent > 0 {
        let requests = (w.lands + PAGE - 1) / PAGE;
        rep.say(format_args!(
            "{unit}{slash}{of}: that write took {spent} us over about {requests} requests, about {} us a request",
            spent / requests as u64
        ));
    }
}

/// The clock the timed writes read: the processor's counter on x86_64,
/// and none elsewhere.
#[cfg(target_arch = "x86_64")]
fn clock() -> u64 {
    raw::rdtsc()
}

#[cfg(target_arch = "aarch64")]
fn clock() -> u64 {
    0
}

/// The microseconds between two readings of [`clock`]; 0 without a clock.
#[cfg(target_arch = "x86_64")]
fn elapsed_us(t0: u64, t1: u64) -> u64 {
    let hz = raw::cyclefreq();
    if hz == 0 {
        return 0;
    }
    let cycles = t1.saturating_sub(t0);
    cycles / hz * 1_000_000 + cycles % hz * 1_000_000 / hz
}

#[cfg(target_arch = "aarch64")]
fn elapsed_us(_t0: u64, _t1: u64) -> u64 {
    0
}

/// A unit's ctl text, read whole by its streaming offset (it is shorter
/// than a page); `Err(the count)` when the device refused or did not
/// finish.
fn ctl_text(fd: usize) -> Result<[u8; PAGE], isize> {
    let buf = page();
    let mut len = 0;
    loop {
        let n = raw::pread(fd, &mut buf[len..], raw::STREAM);
        if n < 0 {
            return Err(n);
        }
        if n == 0 {
            let mut out = [0u8; PAGE];
            out[..len].copy_from_slice(&buf[..len]);
            return Ok(out);
        }
        len += n as usize;
        if len == buf.len() {
            return Err(-(PAGE as isize));
        }
    }
}

/// The ctl text a unit of `sectors` should read, in a page of its own.
fn ctl_model(sectors: u64, with_p: bool) -> [u8; PAGE] {
    let mut out = [0u8; PAGE];
    let mut fixed = Name { buf: &mut out, len: 0 };
    let _ = write!(fixed, "inquiry virtio-blk\ngeometry {sectors} 512\npart data 0 {sectors}\n");
    if with_p {
        let _ = write!(fixed, "part p {PART_START} {PART_END}\n");
    }
    out
}

/// The ctl-text leg: a unit's ctl reads the inquiry, the geometry and its
/// partitions — `data`, and the partition once the first boot made it.
fn leg_ctl(rep: &mut Report, unit: &str, fd: usize, sectors: u64, with_p: bool) {
    let what = format_args!(
        "{unit}: ctl: the inquiry, the geometry and data{}",
        if with_p { " and the partition" } else { "" }
    );
    match ctl_text(fd) {
        Ok(got) if got == ctl_model(sectors, with_p) => rep.ok(what),
        Ok(got) => {
            let end = got.iter().position(|&byte| byte == 0).unwrap_or(got.len());
            rep.fail(what, format_args!("it reads {:?}", text(&got[..end])))
        }
        Err(n) if n < 0 && n != -(PAGE as isize) => {
            let said = words(n);
            rep.fail(what, format_args!("read {n}: {}", said.the()))
        }
        Err(n) => rep.fail(what, format_args!("more than a page: {n}")),
    }
}

/// The tree every boot states: sdctl, and each unit's ctl (the inquiry,
/// the geometry and `data` alone — no partition exists when this runs: the
/// first boot makes its own later, and a table does not survive a boot)
/// and data.  The `data` descriptors are the answer, open for the legs
/// that follow.
fn the_tree(rep: &mut Report, units: [&[u8]; 2]) -> Option<[usize; 2]> {
    let mut buf = [0u8; 256];
    let mut data = [0usize; 2];
    let Some(sdctl) = opened(rep, &mut buf, &[b"#S", b"sdctl"], OREAD) else { return None };
    statted(rep, format_args!("#S/sdctl"), sdctl, Facts { typ: 0, mode: 0o644, length: 0 });
    counted(rep, raw::pread(sdctl, page(), raw::STREAM), format_args!("#S/sdctl: a read"), 0);
    for (i, unit) in units.iter().enumerate() {
        let name = text(unit);
        let Some(ctl) = opened(rep, &mut buf, &[unit, b"ctl"], OREAD) else { return None };
        let Some(d) = opened(rep, &mut buf, &[unit, b"data"], ORDWR) else { return None };
        data[i] = d;
        statted(
            rep,
            format_args!("{name}: data"),
            d,
            Facts { typ: 0, mode: 0o640, length: DISK as u64 },
        );
        leg_ctl(rep, name, ctl, SECTORS as u64, false);
        let _ = raw::close(ctl);
    }
    let _ = raw::close(sdctl);
    Some(data)
}

/// The read-back legs, over the ranges the model covers on each disk.
fn read_back(rep: &mut Report, units: [&[u8]; 2], data: [usize; 2]) {
    let (u0, u1) = (text(units[0]), text(units[1]));
    leg_holds(
        rep,
        data[0],
        u0,
        "the first 8 MiB read back against the model",
        0,
        8 * MIB,
        disk0_after,
    );
    leg_holds(
        rep,
        data[0],
        u0,
        "the partition's write and the page on each side of it",
        PART_START * SECTOR - PAGE,
        3 * PAGE,
        disk0_after,
    );
    leg_holds(
        rep,
        data[0],
        u0,
        "the last mebibyte and the page before it",
        DISK - MIB - PAGE,
        MIB + PAGE,
        disk0_after,
    );
    leg_holds(
        rep,
        data[1],
        u1,
        "the write and the page on each side of it",
        MIB - PAGE,
        3 * PAGE,
        disk1_after,
    );
}

/// The first boot: the host's pattern, the writes, the partition verbs,
/// the read-back.
fn first_boot(rep: &mut Report, units: [&[u8]; 2], data: [usize; 2]) {
    let (u0, u1) = (text(units[0]), text(units[1]));
    let mut buf = [0u8; 256];

    // The host's pattern, before anything is written.
    leg_holds(
        rep,
        data[0],
        u0,
        "the host's pattern, 2048 sectors of it",
        0,
        PATTERN_BYTES,
        disk0_before,
    );
    leg_holds(rep, data[1], u1, "zeros where nothing was written", 0, PATTERN_BYTES, zeros);

    // The writes through `data`.
    for (w, what) in DISK0_WRITES {
        leg_write(rep, data[0], u0, "", w, what);
    }
    // The disk's end: a read is 0 and a write is refused.
    counted(
        rep,
        raw::pread(data[0], page(), DISK),
        format_args!("{u0}: a read at the disk's end"),
        0,
    );
    let n = raw::pwrite(data[0], &[0], DISK);
    refused(rep, n, format_args!("{u0}: a write at the disk's end"), "i/o error");

    // The partition verbs, through a ctl of this boot's own.
    let Some(ctl) = opened(rep, &mut buf, &[units[0], b"ctl"], OWRITE) else { return };
    // The verb is spelled from the constants, so the partition the program
    // makes is the one its model holds.
    let mut verb = [0u8; 32];
    let mut spelled = Name { buf: &mut verb, len: 0 };
    let len =
        write!(spelled, "part p {PART_START} {PART_END}\n").map(|()| spelled.len).unwrap_or(0);
    let n = raw::pwrite(ctl, &verb[..len], raw::STREAM);
    counted(rep, n, format_args!("{u0}: part p {PART_START} {PART_END}"), 17);
    let Some(ctl_r) = opened(rep, &mut buf, &[units[0], b"ctl"], OREAD) else { return };
    leg_ctl(rep, u0, ctl_r, SECTORS as u64, true);
    let _ = raw::close(ctl_r);
    let Some(part) = opened(rep, &mut buf, &[units[0], b"p"], ORDWR) else { return };
    statted(
        rep,
        format_args!("{u0}/p"),
        part,
        Facts { typ: 0, mode: 0o640, length: (PART_END - PART_START) as u64 * SECTOR as u64 },
    );
    leg_write(rep, part, u0, "p", PW, "clipped at the partition's end");
    let end = (PART_END - PART_START) * SECTOR;
    counted(
        rep,
        raw::pread(part, page(), end),
        format_args!("{u0}/p: a read at the partition's end"),
        0,
    );
    let n = raw::pwrite(part, &[0], end);
    refused(rep, n, format_args!("{u0}/p: a write at the partition's end"), "i/o error");
    let n = raw::pwrite(ctl, b"delpart p\n", raw::STREAM);
    counted(rep, n, format_args!("{u0}: delpart p"), 10);
    // The partition's descriptor: the table moved under it, and it
    // answers with the kernel's words for that.
    let n = raw::pread(part, page(), 0);
    refused(
        rep,
        n,
        format_args!("{u0}/p: a read through the descriptor delpart left open"),
        "media or partition has changed",
    );
    // The ctl opened before the delpart still takes a verb.  That is the
    // donor's rule, not a lapse: sdwrite's ctl arm compares the UNIT's
    // version (devsd.c:1340), delpart moves the partition's alone (:157),
    // and the unit's moves on a media change (sdincvers, :165).  The
    // partition made here goes again through the same ctl.
    let n = raw::pwrite(ctl, b"part y 0 1\n", raw::STREAM);
    counted(
        rep,
        n,
        format_args!("{u0}/ctl: a write through the ctl delpart left open still lands"),
        11,
    );
    let n = raw::pwrite(ctl, b"delpart y\n", raw::STREAM);
    counted(rep, n, format_args!("{u0}/ctl: and its delpart of that one"), 10);
    // A ctl opened now sees the new table.
    let _ = raw::close(ctl);
    let Some(ctl) = opened(rep, &mut buf, &[units[0], b"ctl"], OWRITE) else { return };
    let n = raw::pwrite(ctl, b"part x 0 131073\n", raw::STREAM);
    refused(rep, n, format_args!("{u0}: part past the disk"), "i/o error");
    let n = raw::pwrite(ctl, b"frob\n", raw::STREAM);
    refused(
        rep,
        n,
        format_args!("{u0}: a verb the ctl does not have"),
        "bad process or channel control request",
    );
    let _ = raw::close(ctl);
    let Some(ctl_r) = opened(rep, &mut buf, &[units[0], b"ctl"], OREAD) else { return };
    leg_ctl(rep, u0, ctl_r, SECTORS as u64, false);
    let _ = raw::close(ctl_r);
    let n = raw::open(path(&mut buf, &[units[0], b"p"]), OREAD);
    // The kernel's words, not the device's: a name's walk turns every
    // device refusal into namec's own "does not exist" (namec.rs), so the
    // donor's "file does not exist" never reaches a caller of open.
    refused(rep, n, format_args!("{u0}/p after delpart: an open"), "does not exist");

    // The second disk.
    leg_write(rep, data[1], u1, "", W6, "across a sector's edge");

    read_back(rep, units, data);
}

/// The second boot, of the same images: nothing is written, and
/// everything is read back against what the first boot left.
fn second_boot(rep: &mut Report, units: [&[u8]; 2], data: [usize; 2]) {
    read_back(rep, units, data);
}

/// The C `main` `_start` calls: the program's whole run.
#[unsafe(no_mangle)]
extern "C" fn main(argc: i32, argv: *const *const u8) {
    let mut rep = Report { out: Out::new(), good: true };
    let args = Args { n: argc.max(0) as usize, argv };
    let units = [args.get(2), args.get(3)];
    match (args.get(1), units[0], units[1]) {
        (Some(boot @ (b"1" | b"2")), Some(a), Some(b)) => {
            let _ =
                writeln!(rep.out, "sdtest: boot {} over {} and {}", text(boot), text(a), text(b));
            if let Some(data) = the_tree(&mut rep, [a, b]) {
                if boot == b"1" {
                    first_boot(&mut rep, [a, b], data);
                } else {
                    second_boot(&mut rep, [a, b], data);
                }
            }
        }
        _ => rep
            .fail(format_args!("the arguments"), format_args!("want: sdtest 1|2 <unit0> <unit1>")),
    }
    let _ = writeln!(rep.out, "sdtest: {}", if rep.good { "PASS" } else { "FAIL" });
    raw::exits(if rep.good { b"" } else { b"sdtest failed" });
}
