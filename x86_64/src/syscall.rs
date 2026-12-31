//! SYSCALL uses BP for the number and AX for the result. Validate and pin the
//! return-address slot at user SP along with the argument block at SP+8
//! before reading the eight-byte slots.
//!
//! Local IRQ masking does not serialize syscalls on other CPUs. Release
//! subsystem spin locks before faulting in user buffers or blocking.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;

use core::sync::atomic::{AtomicI32, Ordering};

use port::attach::{AttachError, Class, attach};
use port::dat::{
    Chan, DEV_CAP, DEV_MNT, DEV_ROOT, DEV_SD, OEXEC, OTRUNC,
};
use port::mcslock::LockNode;
use port::namec::{self, NamecMode, PATHMAX};
use port::pgrp::{MAEAD, MAFTER, MBEFORE, MMASK, MORDER};
use port::println;

use crate::dat::Ureg;
use crate::exec;
use crate::proc::{self, ByteBacking, Proc, ProcState, SegKind, ERRMAX};
use crate::usermem::{UserSlice, UserSliceMut, UserString};

// Plan 9 syscall numbers shared by both architectures.
// The amd64 stub quirks (ABI.md's frozen rules): nsec (53) emits NO
// arg0 spill — dispatch it with no stack read; seek/exits arrive under
// their _seek/_exits TEXT names with UNCHANGED numbers.
const BIND: u64 = 2;
const CHDIR: u64 = 3;
const CLOSE: u64 = 4;
const DUP: u64 = 5;
const ALARM: u64 = 6;
const EXEC: u64 = 7;
const EXITS: u64 = 8;
const OPEN: u64 = 14;
const SLEEP: u64 = 17;
const RFORK: u64 = 19;
const PIPE: u64 = 21;
const CREATE: u64 = 22;
const FD2PATH: u64 = 23;
const BRK_: u64 = 24;
const REMOVE: u64 = 25;
/// Compatibility slot: dispatch to the same handler as WSTAT(44).
const WSTAT_: u64 = 26;
/// _FWSTAT(27) — the fd-based twin of WSTAT_ (FWSTAT(45)'s body).
const FWSTAT_: u64 = 27;
const NOTIFY: u64 = 28;
const NOTED: u64 = 29;
/// SEGFLUSH (33) has no dispatch entry.
const SEGATTACH: u64 = 30;
const SEGDETACH: u64 = 31;
const SEGFREE: u64 = 32;
const RENDEZVOUS: u64 = 34;
const UNMOUNT: u64 = 35;
const SEMACQUIRE: u64 = 37;
const SEMRELEASE: u64 = 38;
const SEEK: u64 = 39;
const FVERSION: u64 = 40;
const ERRSTR: u64 = 41;
const STAT: u64 = 42;
const FSTAT: u64 = 43;
/// WSTAT and FWSTAT also accept the compatibility numbers 26 and 27.
const WSTAT: u64 = 44;
const FWSTAT: u64 = 45;
const MOUNT: u64 = 46;
const AWAIT: u64 = 47;
const PREAD: u64 = 50;
const PWRITE: u64 = 51;
const SYNC: u64 = 52;
const NSEC: u64 = 53;

use port::rfork::{
    RFCENVG, RFCFDG, RFCNAMEG, RFENVG, RFFDG, RFMEM, RFNAMEG, RFNOLEGACY, RFNOMNT, RFNOTEG,
    RFNOWAIT, RFPROC, RFREND, RFSTACK,
};

/// The rfork flags this kernel implements.  Any other bit is rejected
/// with "rfork: unsupported flags".  `RFSTACK` rides
/// with `RFPROC | RFMEM` and reads a second argument.  `RFNOLEGACY`
/// is the bit-18 containment flag (D-10).  `RFNOMNT` is the donor's
/// `noattach` on the resulting name space group.
pub(crate) const RFORK_SUPPORTED: u64 = RFPROC
    | RFMEM
    | RFFDG
    | RFNOWAIT
    | RFREND
    | RFNOTEG
    | RFNAMEG
    | RFCNAMEG
    | RFENVG
    | RFCENVG
    | RFCFDG
    | RFNOMNT
    | RFNOLEGACY
    | RFSTACK;

/// Plan 9 note action values.
const NCONT: u64 = 0;
const NDFLT: u64 = 1;
const NSAVE: u64 = 2;
const NRSTR: u64 = 3;

/// The frozen sizeof(Ureg) on amd64: 184 — and on amd64 the kernel
/// frame IS the ABI frame (no aarch64-style 280-vs-288 stride
/// mismatch), so the note machinery copies the whole frame.
const UREG_SIZE: usize = core::mem::size_of::<Ureg>();

/// Handler shape: the live Ureg (arg source + result sink) and the
/// calling proc.
type Handler = fn(&mut Ureg, &mut Proc) -> u64;

/// Dispatch by wire number. Unassigned slots and out-of-range numbers return
/// -1 with errstr. Keep both wstat number pairs routed through the same
/// argument validation.
static DISPATCH: [Option<Handler>; 55] = {
    let mut t: [Option<Handler>; 55] = [None; 55];
    t[BIND as usize] = Some(sys_bind);
    t[CHDIR as usize] = Some(sys_chdir);
    t[CLOSE as usize] = Some(sys_close);
    t[DUP as usize] = Some(sys_dup);
    t[ALARM as usize] = Some(sys_alarm);
    t[EXEC as usize] = Some(sys_exec);
    t[EXITS as usize] = Some(sys_exits);
    t[OPEN as usize] = Some(sys_open);
    t[SLEEP as usize] = Some(sys_sleep);
    t[RFORK as usize] = Some(sys_rfork);
    t[PIPE as usize] = Some(sys_pipe);
    t[CREATE as usize] = Some(sys_create);
    t[FD2PATH as usize] = Some(sys_fd2path);
    t[REMOVE as usize] = Some(sys_remove);
    t[WSTAT_ as usize] = Some(sys_wstat);
    t[FWSTAT_ as usize] = Some(sys_fwstat);
    t[WSTAT as usize] = Some(sys_wstat);
    t[FWSTAT as usize] = Some(sys_fwstat);
    t[NOTIFY as usize] = Some(sys_notify);
    t[NOTED as usize] = Some(sys_noted);
    t[RENDEZVOUS as usize] = Some(sys_rendezvous);
    t[BRK_ as usize] = Some(sys_brk_);
    t[UNMOUNT as usize] = Some(sys_unmount);
    t[SEMACQUIRE as usize] = Some(sys_semacquire);
    t[SEMRELEASE as usize] = Some(sys_semrelease);
    t[SEEK as usize] = Some(sys_seek);
    t[FVERSION as usize] = Some(sys_fversion);
    t[ERRSTR as usize] = Some(sys_errstr);
    t[STAT as usize] = Some(sys_stat);
    t[FSTAT as usize] = Some(sys_fstat);
    t[MOUNT as usize] = Some(sys_mount);
    t[AWAIT as usize] = Some(sys_await);
    t[PREAD as usize] = Some(sys_pread);
    t[PWRITE as usize] = Some(sys_pwrite);
    t[SYNC as usize] = Some(sys_sync);
    t[NSEC as usize] = Some(sys_nsec);
    t[SEGATTACH as usize] = Some(sys_segattach);
    t[SEGDETACH as usize] = Some(sys_segdetach);
    t[SEGFREE as usize] = Some(sys_segfree);
    t
};

/// The dispatch: number from frame.bp, handler result to frame.ax (the
/// restore tail's `movq 0*8(%rsp), %rax` propagates it to user AX).
/// Returns true when the frame now holds a restored user context
/// (a successful NOTED), which must leave through the IRETQ tail.
pub fn dispatch(frame: &mut Ureg) -> bool {
    port::smp::count(port::smp::CpuEvent::Syscall);
    let Some(mut p) = proc::current() else {
        // A SYSCALL with no current process is a kernel-orchestration
        // bug (the exec bootstrap execs before any ring 3 exists),
        // never a user error.
        panic!("syscall dispatch with no current process (n={})", frame.bp);
    };
    dispatch_proc(frame.bp, frame, &mut p)
}

/// The entry the 14-02 asm calls (trap.rs's `syscall` stub body):
/// dispatch, then the note-delivery boundary — every return to ring 3
/// is the delivery point.
///
/// A successful NOTED leaves through the IRETQ tail (trap::trap_return),
/// never SYSRETQ: the frame now holds a restored user context — one an
/// interrupt may have captured mid-instruction-stream (the note-delivery
/// boundary on the interrupt return) — and SYSRETQ would load rcx with
/// the return pc and r11 with the flags, destroying two live registers.
/// IRETQ restores every register from the frame (the donor's noteret).
pub fn entry(_number: u64, frame: &mut Ureg) {
    let restored = dispatch(frame);
    deliver_notes(frame);
    // Guard SYSRETQ (CVE-2012-0217) and IRETQ against a non-canonical
    // user return PC (e.g. SYSCALL placed at 0x0000_7fff_ffff_fffe
    // advancing RCX to 0x0000_8000_0000_0000): executing SYSRETQ at CPL0
    // with a non-canonical RCX raises #GP(0) on the user RSP.
    if !Ureg::is_canonical_user_va(frame.pc) {
        if let Some(mut p) = crate::proc::current() {
            exit_tail(&mut p, b"sys: trap");
        }
        frame.force_user_return();
        // SAFETY: `frame` is this CPU's live kstack-top Ureg and
        // `force_user_return` coerced `cs`/`ss`/`flags`/selectors/`pc`
        // to valid canonical user-return state for `iretq`.
        unsafe { crate::trap::trap_return(frame) }
    }
    if crate::proc::current().is_some_and(|p| {
        p.state != crate::proc::ProcState::Moribund
            && p.frozen.load(Ordering::Acquire) != crate::proc_mig::FROZEN_NONE
    }) {
        crate::proc::park_frozen_ret_boundary(frame as *mut Ureg);
    }
    if restored {
        // SAFETY: frame is this proc's live SYSCALL Ureg at its kstack
        // top (the entry built it there — the same placement as an IDT
        // frame, which trap_return pops); its cs/ss/flags were forced to
        // the user return state by NOTED; the CR3 and TSS rsp0 are this
        // proc's; kernel context runs IF=0, so the swapgs/iretq window is
        // atomic.  Nothing on the Rust frames above needs dropping.
        unsafe { crate::trap::trap_return(frame) }
    }
}

/// The dispatch core (everything `dispatch` does after the
/// current-proc fetch — the module's host-test seam: tests substitute
/// a table-resident proc for the global).
pub(crate) fn dispatch_proc(n: u64, frame: &mut Ureg, proc: &mut Proc) -> bool {
    proc.syscall_nr = n;
    let result = match DISPATCH.get(n as usize) {
        Some(Some(handler)) => handler(frame, proc),
        _ => {
            // The loud-unimplemented line names the CALLER (01-33): the
            // boot-chain fauth probe (syscall 10) is benign and designed,
            // but without a process tag the line cannot be attributed
            // from the serial capture.  Cheap and stable — the negative
            // scan still keys on the `syscall <n> unimplemented` prefix.
            let pname = proc.name_str();
            println!("syscall {n} unimplemented (pid {} {pname})", proc.pid);
            proc.set_errstr("syscall not implemented");
            -1i64 as u64
        }
    };
    // NOTED's success path rewrote the live frame (the restored Ureg IS
    // the result) — the donor dosyscall special case: dispatch returns
    // WITHOUT the frame.ax writeback.  NOTED's ERROR returns (-1) left
    // the frame untouched and DO write back; NDFLT diverged inside the
    // handler.
    if n == NOTED && result != -1i64 as u64 {
        return true;
    }
    if proc.freeze_restart {
        proc.freeze_restart = false;
        frame.pc = frame.pc.wrapping_sub(2);
        frame.bp = n;
        return false;
    }
    // EXITS never reaches here (it parks divergent); every other
    // handler's result rides frame.ax back to user AX.
    frame.ax = result;
    false
}

pub(crate) fn syscall_name(n: u64) -> &'static str {
    match n {
        BIND => "bind",
        CHDIR => "chdir",
        CLOSE => "close",
        DUP => "dup",
        ALARM => "alarm",
        EXEC => "exec",
        EXITS => "exits",
        OPEN => "open",
        SLEEP => "sleep",
        RFORK => "rfork",
        PIPE => "pipe",
        CREATE => "create",
        FD2PATH => "fd2path",
        BRK_ => "brk",
        REMOVE => "remove",
        WSTAT_ => "wstat",
        FWSTAT_ => "fwstat",
        NOTIFY => "notify",
        NOTED => "noted",
        SEGATTACH => "segattach",
        SEGDETACH => "segdetach",
        SEGFREE => "segfree",
        RENDEZVOUS => "rendezvous",
        UNMOUNT => "unmount",
        SEMACQUIRE => "semacquire",
        SEMRELEASE => "semrelease",
        SEEK => "seek",
        FVERSION => "fversion",
        ERRSTR => "errstr",
        STAT => "stat",
        FSTAT => "fstat",
        WSTAT => "wstat",
        FWSTAT => "fwstat",
        MOUNT => "mount",
        AWAIT => "await",
        PREAD => "pread",
        PWRITE => "pwrite",
        NSEC => "nsec",
        _ => "unknown",
    }
}

/// Read the argument slots from user memory at SP+8 (the frozen ABI
/// formula: the stub's spilled arg0 lands at SP+8; SP+0 is the
/// return-address slot).  THE STACK RANGE AT THE CAPTURED SP IS
/// VALIDATED FIRST — the 9k donor's order (syscall.c:248-251): the
/// window [sp, sp+8+8*arity) covers the return-address slot through
/// the arity slots, validated WITHOUT forcing residency (the arg block
/// lives on the live user stack, which the stub wrote through to make
/// the call — resident by construction).  Only then are the slots read
/// upward from SP+8.
///
/// Plan 9 int and long occupy only the low 32 bits of an eight-byte slot; the
/// upper half may hold stale stack data. This includes pread/pwrite counts.
/// Pointers and vlong use all eight bytes.
fn sargs(frame: &mut Ureg, proc: &mut Proc, arity: usize) -> Option<[u64; 5]> {
    let base = frame.sp;
    let block = UserSlice::new(proc, base, 8 + 8 * arity as u64).ok()?;
    let mut out = [0u64; 5];
    for (i, slot) in out.iter_mut().enumerate().take(arity) {
        *slot = block.read_u64(8 + 8 * i)?;
    }
    Some(out)
}

/// Copy a NUL-terminated user string into a kernel Vec (the usermem
/// loop's call-site wrapper).
fn copy_user_str(proc: &mut Proc, va: u64, max: usize) -> Result<Vec<u8>, &'static str> {
    UserString::copy_from(proc, va, max)
}

/// Error return: set the proc's errstr, return -1 on the wire.
fn err(proc: &mut Proc, msg: impl Into<port::errstr::Words>) -> u64 {
    proc.set_errstr_words(&msg.into());
    -1i64 as u64
}

/// err's dynamic twin (18-02, devcap): the donor's FORMATTED error
/// strings ("invalid capability %s@%s") carry user bytes the port
/// Result's `&'static str` cannot hold — devcap's CapErr transports
/// them and this arm lands them in the errstr verbatim (lossy UTF-8:
/// errstr is a diagnostic surface; real cap strings are ASCII).
fn err_dyn(proc: &mut Proc, msg: &str) -> u64 {
    proc.set_errstr(msg);
    -1i64 as u64
}

/// EXEC's argv staging: the path string + the NUL-terminated argv
/// block out of user memory, everything COPIED to kernel memory before
/// exec_replace runs (the replacement frees the old image's pages,
/// which is where the arguments lived).  Order-stable by construction
/// (the walk ascends the argv array; each string copies in turn).
pub(crate) fn copy_exec_args(
    proc: &mut Proc,
    path_va: u64,
    argv_va: u64,
) -> Result<(Vec<u8>, Vec<Vec<u8>>), &'static str> {
    let path = UserString::copy_from(proc, path_va, PATHMAX)?;
    let mut argv: Vec<Vec<u8>> = Vec::new();
    // Bound kernel staging by the same total byte budget as the initial user
    // stack, including pointer slots and terminators, and by the argv count
    // ceiling.  Checks use checked arithmetic; refusal is loud, never a
    // truncation.
    let mut staged = 0usize;
    if argv_va != 0 {
        loop {
            let slot_off = 8usize
                .checked_mul(argv.len())
                .ok_or("exec: bad argv slot")?;
            let slot_va = argv_va
                .checked_add(slot_off as u64)
                .ok_or("exec: bad argv slot")?;
            // Force resident + pin the argv slot (stack/data
            // pages may have paged out before EXEC).
            let slot = UserSlice::new(proc, slot_va, 8)?;
            let ptr = slot.read_u64(0).ok_or("exec: bad argv slot")?;
            if ptr == 0 {
                break;
            }
            if argv.len() >= exec::MAX_EXEC_ARGS {
                return Err("exec: too many args");
            }
            let arg = UserString::copy_from(proc, ptr, exec::MAX_EXEC_ARG_BYTES)?;
            staged = staged
                .checked_add(arg.len())
                .and_then(|n| n.checked_add(1))
                .and_then(|n| n.checked_add(8))
                .ok_or("exec: args overflow the initial stack")?;
            if staged > exec::EXEC_ARGS_BYTES {
                return Err("exec: args overflow the initial stack");
            }
            argv.push(arg);
        }
    }
    Ok((path, argv))
}

/// PWRITE(51): fd, buf, n, offset.  Offset -1 (u64::MAX) is the
/// streaming channel offset used by write(fd, buf, n); the console ignores
/// offsets, devroot is read-only, devenv
/// honors them, devpipe ignores them.  n is a `long` — 32-bit in
/// Plan 9 C, so the wire slot's upper half is 6c garbage and must be
/// masked (the width discipline above).
///
/// The fd is held by a transient OP-REFERENCE (fd_op_ref/fd_op_done):
/// the slot keeps its chan across a blocking write, so a shared-group
/// sibling's concurrent op on the same fd never sees an emptied slot.
/// The most bytes one pread/pwrite window pins: 64 pages.  The pin set is
/// bounded even when a caller (std's `fs::read`) offers a multi-megabyte
/// buffer; a seekable request walks such a buffer in these windows below.
/// Message-sized I/O (9P's msize, pipes' queues) is far below it.
const MAX_IO_PIN: u64 = 256 * 1024;

/// A seekable device's one-call bound, or `None` for a streaming one: a
/// block write of 3 MiB still reports devsd's own 2 MiB clip (sdtest's
/// one-call contract), while a file read walks to its end.  Streaming
/// devices keep the single bounded window — Plan 9's short read/write is
/// the caller's loop.
fn seekable_limit(dev: usize, n: u64) -> Option<u64> {
    match dev {
        DEV_ROOT => Some(n),
        DEV_SD => Some(n.min(port::devsd::SDMAXIO as u64)),
        _ => None,
    }
}

/// Walk one seekable request in MAX_IO_PIN windows, `io(at, want)` pinning
/// and unpinning each.  A short window, EOF or an error after progress
/// ends the walk with the bytes moved (Plan 9's short count); a first
/// window's error is the syscall's.
fn io_windows(
    limit: u64,
    mut io: impl FnMut(u64, u64) -> Result<usize, &'static str>,
) -> Result<u64, &'static str> {
    let mut done = 0u64;
    while done < limit {
        let want = (limit - done).min(MAX_IO_PIN);
        match io(done, want) {
            Ok(0) => break,
            Ok(n) => {
                let got = (n as u64).min(want);
                done += got;
                if got < want {
                    break;
                }
            }
            Err(e) if done == 0 => return Err(e),
            Err(_) => break,
        }
    }
    Ok(done)
}

/// A window's offset on a seekable chan: u64::MAX is the streaming offset
/// (the device advances it a window at a time).
fn window_offset(off: u64, at: u64) -> u64 {
    if off == u64::MAX {
        off
    } else {
        off.wrapping_add(at)
    }
}

fn sys_pwrite(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 4) else {
        return err(proc, "pwrite: bad argument block");
    };
    let (fd, buf, n, off) = (args[0] & 0xffff_ffff, args[1], args[2] & 0xffff_ffff, args[3]); // fd/n are ints
    let Some(mut chan) = proc.fd_op_ref(fd) else {
        return err(proc, "pwrite: bad fd");
    };
    if chan.dev == DEV_CAP {
        // devcap's write carries a FORMATTED error variant (the donor's
        // "invalid capability %s@%s"), so its arm completes the syscall
        // here; every other device rides port::namec::pwrite.
        let n = n.min(MAX_IO_PIN);
        let src = match UserSlice::new(proc, buf, n) {
            Ok(s) => s,
            Err(_) => {
                proc.fd_op_done(fd, chan);
                return err(proc, "pwrite: bad user buffer");
            }
        };
        let r = port::devcap::write(&mut chan, src.as_slice());
        proc.fd_op_done(fd, chan);
        return match r {
            Ok(wrote) => wrote,
            Err(port::devcap::CapErr::Static(msg)) => err(proc, msg),
            Err(port::devcap::CapErr::InvalidCapability(msg)) => {
                err_dyn(proc, &String::from_utf8_lossy(&msg))
            }
        };
    }
    let result = match seekable_limit(chan.dev, n) {
        Some(limit) => io_windows(limit, |at, want| {
            let src = UserSlice::new(&mut *proc, buf.wrapping_add(at), want)?;
            port::namec::pwrite(&mut chan, src.as_slice(), window_offset(off, at))
                .map(|wrote| wrote as usize)
        }),
        None => {
            let n = n.min(MAX_IO_PIN);
            match UserSlice::new(proc, buf, n) {
                Ok(src) => port::namec::pwrite(&mut chan, src.as_slice(), off),
                Err(_) => Err("pwrite: bad user buffer"),
            }
        }
    };
    proc.fd_op_done(fd, chan);
    match result {
        Ok(wrote) => wrote,
        Err(msg) => err(proc, msg),
    }
}

/// PREAD(50): fd, buf, n, offset — the device dispatch over the
/// op-referenced fd (port's: a directory opened at a union reads through
/// its members there).  n is a `long` (32-bit — the width discipline).
fn sys_pread(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 4) else {
        return err(proc, "pread: bad argument block");
    };
    let (fd, buf, n, off) = (args[0] & 0xffff_ffff, args[1], args[2] & 0xffff_ffff, args[3]); // fd/n are ints
    let Some(mut chan) = proc.fd_op_ref(fd) else {
        return err(proc, "pread: bad fd");
    };
    let result = match seekable_limit(chan.dev, n) {
        Some(limit) => io_windows(limit, |at, want| {
            let mut dst = UserSliceMut::new(&mut *proc, buf.wrapping_add(at), want)?;
            port::namec::pread(&mut chan, dst.as_slice_mut(), window_offset(off, at))
                .map(|read| read as usize)
        }),
        None => {
            let n = n.min(MAX_IO_PIN);
            match UserSliceMut::new(proc, buf, n) {
                Ok(mut dst) => port::namec::pread(&mut chan, dst.as_slice_mut(), off),
                Err(_) => Err("pread: bad user buffer"),
            }
        }
    };
    proc.fd_op_done(fd, chan);
    if proc.freeze_restart {
        return 0;
    }
    match result {
        Ok(read) => read,
        Err(msg) => err(proc, msg),
    }
}

/// SYNC(52): fd — the fd-based durability barrier.  Resolve exactly one
/// open descriptor, ask its device to complete the barrier, and answer 0
/// only after that barrier succeeded.
fn sys_sync(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "sync: bad argument block");
    };
    let fd = args[0] & 0xffff_ffff; // fd is an int
    let Some(chan) = proc.fd_op_ref(fd) else {
        return err(proc, "sync: bad fd");
    };
    let result = port::namec::sync_chan(&chan);
    proc.fd_op_done(fd, chan);
    match result {
        Ok(()) => 0,
        Err(msg) => err(proc, msg),
    }
}

/// NOTIFY(28): handler VA (a full-width pointer arg).  nil clears the
/// handler; otherwise the VA must land inside the proc's OWN text
/// segment (a process can never install a handler pointing outside its
/// image — the ring-3 handler redirect trusts only validated
/// segment-internal VAs).  Stored on the proc; the note-delivery
/// boundary redirects into it.
fn sys_notify(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "notify: bad argument block");
    };
    let handler = args[0];
    if handler == 0 {
        proc.notify_handler = None;
        return 0;
    }
    // No alignment test: x86 code has no alignment rule and 6l places
    // functions at any byte address, so a word-alignment check (the
    // aarch64 port's, where instructions are 4-byte aligned) refused
    // real handlers.  The donor sysnotify only validates the address;
    // the in-text check below is that validation — a byte of a page the
    // image's table says executes.
    let in_text = proc.segments.as_ref().is_some_and(|s| s.image.is_exec(handler as usize));
    if !in_text {
        return err(proc, "notify: handler outside text segment");
    }
    proc.notify_handler = Some(handler);
    0
}

/// NOTED's decision for NCONT/NRSTR/NSAVE, from the proc's note state
/// and the saved Ureg alone (no memory touched — the host-testable core
/// of sys_noted): the donor sysnoted's legality rule and noted()'s resume
/// target.  sys_noted validates the stack window and commits.
#[derive(Debug, PartialEq, Eq)]
struct NotedPlan {
    /// Where the restored context resumes (NSAVE: the handler's own sp).
    resume_sp: u64,
    /// NSAVE: the trampoline's arg0, the saved Ureg (bp/RARG and
    /// [sp+8], with [sp] = 0).
    nsave_arg: Option<u64>,
    /// note_ureg afterwards: the chain word for NCONT/NRSTR, unchanged
    /// for NSAVE (the trampoline's NRSTR returns through it).
    note_ureg: u64,
}

fn plan_noted(
    action: u64,
    notified: bool,
    nureg: u64,
    chain: u64,
    saved_sp: u64,
    pc_in_text: bool,
    stack: proc::notes::StackRange,
) -> Result<NotedPlan, &'static str> {
    // Outside a handler only NRSTR is legal (it returns from an NSAVE
    // trampoline, which runs with notes enabled again).
    if (!notified && action != NRSTR) || nureg < 8 {
        return Err("noted: not notified");
    }
    // The saved Ureg is read only from the stack the delivery chose: a
    // tampered note_ureg names no other memory (PROC-04).
    if !proc::notes::saved_frame_in(stack, nureg, proc::notes::FRAME_SIZE) {
        return Err("noted: bad note stack");
    }
    let nsave = action == NSAVE;
    // NSAVE restarts on the handler's stack: the donor's
    // sp = oureg - 4*BY2WD - ERRMAX (the delivery's handler sp).  x86 code
    // has no alignment rule, so only the sp's word alignment is checked.
    let resume_sp = if nsave { nureg.wrapping_sub(4 * 8 + ERRMAX as u64) } else { saved_sp };
    // The resume target is user memory on the same stack: a pointer for
    // NCONT/NRSTR, the trampoline's 32-byte homes for NSAVE.
    let resume = if nsave {
        proc::notes::resume_in(stack, resume_sp, 4 * 8)
    } else {
        proc::notes::resume_in(stack, resume_sp, 0)
    };
    if resume_sp & 7 != 0 || !pc_in_text || !resume {
        return Err("noted: bad resume frame");
    }
    Ok(NotedPlan {
        resume_sp,
        nsave_arg: nsave.then_some(nureg),
        note_ureg: if nsave { nureg } else { chain },
    })
}

/// NOTED(29): action (int-width arg — width discipline), the donor
/// sysnoted + noted().  Outside a handler (`notified` clear) only NRSTR is
/// legal — it returns from an NSAVE trampoline; NCONT/NSAVE need a
/// delivered note.  All three read the saved Ureg (184 bytes) and the
/// chain word just below it, validate the resume target BEFORE touching
/// anything, then:
/// - NCONT/NRSTR: the saved Ureg over the live frame, note_ureg popped to
///   the chain word, notified cleared — resume the interrupted code;
/// - NSAVE: the saved Ureg over the live frame, then a handler restarts
///   at its pc (the first handler retargets it) on the handler's own
///   stack — sp = nureg - 4*8 - ERRMAX (the delivery's handler sp), arg0
///   (bp, RARG, and [sp+8]) = nureg, [sp] = 0 — with notes enabled again;
///   note_ureg stays so the trampoline's NRSTR returns through it.
///
/// The interrupted code's FPU/SSE state goes back (the donor's fpunoted)
/// only while a handler is running.  Success returns true through
/// dispatch_proc and entry() leaves through the IRETQ tail (every
/// register restored); NDFLT(1) exits with the delivered note.
fn sys_noted(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "noted: bad argument block");
    };
    let action = args[0] & 0xffff_ffff; // noted's action is an int
    match action {
        NCONT | NRSTR | NSAVE => {
            if !proc.notified && action != NRSTR {
                return err(proc, "noted: not notified");
            }
            // The saved Ureg is kernel-tracked (the donor's
            // up->noteureg): libc's noted(action) passes NO pointer.
            let nureg = proc.note_ureg;
            if nureg < 8 {
                return err(proc, "noted: not notified");
            }
            // The saved Ureg exists only on the stack the delivery chose:
            // validate its whole window there BEFORE reading it, so a
            // tampered note_ureg cannot make the kernel touch another
            // segment (PROC-04).
            let Some(stack) = proc.note_stack else {
                return err(proc, "noted: bad note stack");
            };
            if !proc::notes::saved_frame_in(stack, nureg, proc::notes::FRAME_SIZE) {
                return err(proc, "noted: bad note stack");
            }
            // [nureg-8, nureg+184): force resident + pin (plan 17-02, D-01:
            // stack pages may page out while the note handler runs).
            let saved = match UserSlice::new(proc, nureg - 8, 8 + UREG_SIZE as u64) {
                Ok(s) => s,
                Err(_) => return err(proc, "noted: bad saved ureg"),
            };
            let prev = saved.read_u64(0).expect("chain word in range");
            let saved_sp = saved.read_u64(8 + 168).expect("ureg->sp in range");
            let saved_pc = saved.read_u64(8 + 144).expect("ureg->pc in range");
            let mut ureg = [0u8; UREG_SIZE];
            ureg.copy_from_slice(&saved.as_slice()[8..]);
            // Validate the resume target BEFORE committing (the donor
            // noted()'s okaddr checks, so a bad saved frame leaves the
            // live frame untouched and the -1 writeback is truthful).
            let in_text =
                proc.segments.as_ref().is_some_and(|s| s.image.is_exec(saved_pc as usize));
            let plan =
                match plan_noted(action, proc.notified, nureg, prev, saved_sp, in_text, stack) {
                    Ok(p) => p,
                    Err(e) => return err(proc, e),
                };
            let resume_sp = plan.resume_sp;
            if plan.nsave_arg.is_some() {
                // The trampoline's arg homes: [sp] = 0 (no return pc),
                // [sp+8] = the saved Ureg (arg0's home).
                let mut homes = match UserSliceMut::new(proc, resume_sp, 16) {
                    Ok(w) => w,
                    Err(_) => return err(proc, "noted: bad resume stack"),
                };
                homes.write_u64(0, 0);
                homes.write_u64(8, nureg);
            }
            // Commit.  The donor's fpunoted first (only inside a handler).
            if proc.notified {
                let interrupted = proc.note_fpsave;
                crate::fpu::replace(&mut proc.fpsave, &interrupted);
            }
            frame.restore_from_saved(&ureg);
            // The restored cs/ss/flags came from user-writable memory
            // (the notejmp contract lets the handler edit the saved
            // Ureg) — force the user return state (the flat selectors,
            // IOPL cleared, IF set) so a handler-edited frame can never
            // steer the IRETQ tail (Ureg::force_user_return's doc).  The
            // saved `type` field stays informational-only (ABI.md
            // documents it as such).
            frame.force_user_return();
            if let Some(arg) = plan.nsave_arg {
                frame.sp = resume_sp;
                frame.bp = arg;
            }
            proc.note_ureg = plan.note_ureg;
            // Allow the next note (the donor's up->notified = 0).
            proc.notified = false;
            0
        }
        NDFLT => {
            // Exit with the delivered note's message (the donor pexit
            // shape).  Diverges.
            let msg = proc.last_note;
            let len = proc.last_note_len;
            exit_tail(proc, &msg[..len]);
        }
        _ => err(proc, "noted: bad action"),
    }
}

/// OPEN(14): path, mode.  EVERY path resolves through the namespace
/// core — namec + the proc's mount table — and the resolved chan opens
/// via the per-device dispatch.  Installed in the lowest free fd slot.
fn sys_open(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "open: bad argument block");
    };
    let (path_va, mode) = (args[0], (args[1] & 0xffff_ffff) as u32); // mode is an int
    let path = match copy_user_str(proc, path_va, PATHMAX) {
        Ok(path) => path,
        Err(msg) => return err(proc, msg),
    };

    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err(proc, "open: no namespace (pre-exec)");
    };
    // NO pgrp lock is held across resolution or the open — namec
    // consults the mount table under per-consult snapshots, and
    // open_chan's Topen RPC blocks mid-syscall.
    let c = match namec::namec(&path, slash, dot, &proc.pgrp, NamecMode::Open) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let opened = match namec::open_chan(&c, mode) {
        Ok(c) => c,
        Err(msg) => {
            // The resolved chan never reaches an fd on the error exit —
            // close-dispatch it.
            port::namec::close_chan(&c);
            return err(proc, msg);
        }
    };

    match proc.fd_install_lowest(opened) {
        Some(slot) => slot,
        None => err(proc, "open: no free fd"),
    }
}

/// BIND(2): name, old, flag.  The source resolves with the union-head
/// redirect; the target NEVER redirects (Amount — stacked binds attach
/// to the original directory) and must EXIST.
fn sys_bind(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 3) else {
        return err(proc, "bind: bad argument block");
    };
    let (name_va, old_va, flag) = (args[0], args[1], (args[2] & 0xffff_ffff) as u32); // flag is an int
    if flag & !MMASK != 0 || (flag & MORDER) == (MBEFORE | MAFTER) {
        return err(proc, "bind: bad flags");
    }
    let name = match copy_user_str(proc, name_va, PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };
    let old = match copy_user_str(proc, old_va, PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };

    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err(proc, "bind: no namespace (pre-exec)");
    };
    let src = match namec::namec(&name, slash, dot, &proc.pgrp, NamecMode::BindSource) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let tgt = match namec::namec(&old, slash, dot, &proc.pgrp, NamecMode::MountTarget) {
        Ok(c) => c,
        Err(msg) => {
            port::namec::close_chan(&src);
            return err(proc, msg);
        }
    };
    let pg = proc.pgrp.clone();
    let node = LockNode::new();
    let mut guard = pg.lock(&node);
    let result = guard.bind_reclaim(src, &tgt, flag);
    drop(guard);
    // The resolved TARGET chan is never installed — close-dispatch it.
    port::namec::close_chan(&tgt);
    match result {
        Ok((_, evicted)) => {
            for ch in &evicted {
                port::namec::close_chan(ch);
            }
            0
        }
        Err((msg, failed_src)) => {
            port::namec::close_chan(&failed_src);
            err(proc, msg)
        }
    }
}

/// CHDIR(3): path.  Atodir semantics (NO mount-point redirect), the
/// target must be a directory, then up->dot = c.
fn sys_chdir(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "chdir: bad argument block");
    };
    let path = match copy_user_str(proc, args[0], PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err(proc, "chdir: no namespace (pre-exec)");
    };
    let c = match namec::namec(&path, slash, dot, &proc.pgrp, NamecMode::ToDir) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    if c.qid.typ & port::dat::QTDIR == 0 {
        port::namec::close_chan(&c);
        return err(proc, "chdir: not a directory");
    }
    if let Some(old) = proc.dot.replace(c) {
        port::namec::close_chan(&old);
    }
    0
}

/// UNMOUNT(35): resolve the mount point without a final redirect. Open a
/// named source to obtain the underlying channel from `/srv` or `/fd`; a nil
/// source removes the whole mount point.
fn sys_unmount(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "unmount: bad argument block");
    };
    let (name_va, old_va) = (args[0], args[1]);

    // Copy both user strings BEFORE borrowing the namespace chans: the
    // copy may demand-page a cold text/data literal, which needs
    // `&mut proc`.
    let old = match copy_user_str(proc, old_va, PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };
    let name = if name_va == 0 {
        None
    } else {
        match copy_user_str(proc, name_va, PATHMAX) {
            Ok(s) => Some(s),
            Err(msg) => return err(proc, msg),
        }
    };

    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err(proc, "unmount: no namespace (pre-exec)");
    };
    let tgt = match namec::namec(&old, slash, dot, &proc.pgrp, NamecMode::MountTarget) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let from = if let Some(name) = name {
        // Aopen: walk with the final redirect, then open OREAD — the
        // opened chan is the chan identity cunmount matches against.
        let walked = match namec::namec(&name, slash, dot, &proc.pgrp, NamecMode::Open) {
            Ok(c) => c,
            Err(msg) => {
                port::namec::close_chan(&tgt);
                return err(proc, msg);
            }
        };
        match namec::open_chan(&walked, port::dat::OREAD) {
            Ok(opened) => {
                port::namec::close_chan(&walked);
                Some(opened)
            }
            Err(msg) => {
                port::namec::close_chan(&walked);
                port::namec::close_chan(&tgt);
                return err(proc, msg);
            }
        }
    } else {
        None
    };
    // The name's session is found BEFORE the group lock is taken (a pipe
    // end's is read under the pipe's own lock).
    let session = from.as_ref().and_then(port::devmnt::session_of);
    let pg = proc.pgrp.clone();
    let node = LockNode::new();
    let result = {
        let mut guard = pg.lock(&node);
        guard.unmount(&tgt, from.as_ref(), session.as_ref())
    };
    // The mount's chans left the table: each is close-dispatched HERE,
    // outside the group lock — a mount's Tclunk blocks (the donor's
    // mountfree).  The resolved chans are never installed: theirs too.
    if let Ok(removed) = &result {
        for c in removed {
            port::namec::close_chan(c);
        }
    }
    port::namec::close_chan(&tgt);
    if let Some(f) = &from {
        port::namec::close_chan(f);
    }
    match result {
        Ok(_) => 0,
        Err(msg) => err(proc, msg),
    }
}

/// FVERSION(40): fd, msize, version, nversion.  Negotiate the 9P
/// session over the fd's chan and write back the negotiated version
/// string, returning its length.
fn sys_fversion(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 4) else {
        return err(proc, "fversion: bad argument block");
    };
    let (fd, msize, ver_va, nver) =
        (args[0] & 0xffff_ffff, (args[1] & 0xffff_ffff) as u32, args[2], args[3] & 0xffff_ffff);
    if nver == 0 {
        return err(proc, "fversion: zero-length version buffer");
    }
    let mut verbuf = match UserSliceMut::new(proc, ver_va, nver) {
        Ok(b) => b,
        Err(_) => return err(proc, "fversion: bad version buffer"),
    };
    let requested = {
        let buf = verbuf.as_slice();
        let Some(nul) = buf.iter().position(|&b| b == 0) else {
            return err(proc, "fversion: bad version specification");
        };
        &buf[..nul]
    };
    if !requested.is_empty() && requested != port::devmnt::VERSION9P {
        return err(proc, "fversion: bad 9P version specification");
    }
    let Some(mut chan) = proc.fd_take(fd) else {
        return err(proc, "fversion: bad fd");
    };
    let result = port::devmnt::fversion(&mut chan, msize, verbuf.as_slice_mut());
    proc.fd_store(fd, chan);
    match result {
        Ok(len) => len,
        Err(msg) => err(proc, msg),
    }
}

/// MOUNT(46): fd, afd, old, flag, aname.  Validate the flags, the fd
/// must be a 9P connection (auto-version when fversion never ran),
/// Tattach with afid = NOFID (afd != -1 is loud-unsupported — the
/// no-auth era), then the mount-table insertion at the resolved target.
/// `MAEAD` seals the session first (`port::mesh::aead_mount`).
fn sys_mount(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 5) else {
        return err(proc, "mount: bad argument block");
    };
    let (fd, afd, old_va, flag, aname_va) = (
        args[0] & 0xffff_ffff,
        (args[1] & 0xffff_ffff) as u32 as i32,
        args[2],
        (args[3] & 0xffff_ffff) as u32,
        args[4],
    );
    // MAEAD selects the session, never the mount entry: strip it first.
    let aead = flag & MAEAD != 0;
    let flag = flag & !MAEAD;
    if flag & !MMASK != 0 || (flag & MORDER) == (MBEFORE | MAFTER) {
        return err(proc, "mount: bad flags");
    }
    if afd != -1 {
        return err(proc, "mount: auth fd unsupported this era (D-02)");
    }
    let noattach = {
        let node = LockNode::new();
        proc.pgrp.lock(&node).noattach()
    };
    if noattach {
        return err(proc, port::namec::ENOATTACH);
    }
    let old = match copy_user_str(proc, old_va, PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };
    let aname = match copy_user_str(proc, aname_va, PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };
    let spec = if aead {
        match port::mesh::parse_aead_spec(&aname) {
            Ok(spec) => Some(spec),
            Err(msg) => return err(proc, msg),
        }
    } else {
        None
    };

    let Some(mut chan) = proc.fd_take(fd) else {
        return err(proc, "mount: bad fd");
    };
    let source = chan.path.clone();
    if let Some(spec) = &spec {
        // The sealed leg: a network conversation is mountable only this way.
        let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
            proc.fd_store(fd, chan);
            return err(proc, "mount: no namespace (pre-exec)");
        };
        let pg = proc.pgrp.clone();
        let sealed = port::mesh::aead_mount(&mut chan, spec, || {
            port::mesh::open_factotum_rpc(slash, dot, &pg)
        });
        let mut mnt_chan = match sealed {
            Ok(c) => c,
            Err(msg) => {
                proc.fd_store(fd, chan);
                return err(proc, msg);
            }
        };
        // The session completed 9P2000.aead: the gate's sealed verdict.
        let legacy_wire = port::legacy_9p::mount_gate(&chan, proc.no_legacy, true);
        proc.fd_store(fd, chan);
        mnt_chan.untrusted_wire = match legacy_wire {
            Ok(legacy) => legacy,
            Err(msg) => {
                port::namec::close_chan(&mnt_chan);
                return err(proc, msg);
            }
        };
        return finish_mount(proc, mnt_chan, &old, flag, &source, &spec.aname);
    }
    let legacy_wire = match port::legacy_9p::mount_gate(&chan, proc.no_legacy, false) {
        Ok(legacy) => legacy,
        Err(msg) => {
            proc.fd_store(fd, chan);
            return err(proc, msg);
        }
    };
    // 19-08: a DEVSSL data chan is a mountable 9P connection too (cpu -R
    // mounts the client's exportfs at /mnt/term over the encrypted
    // session — the ssl fd fversion'd into a session just lines before).
    if (chan.dev != port::dat::DEV_PIPE && chan.dev != port::dat::DEV_SSL)
        || chan.mode & port::dat::OMASK != port::dat::ORDWR
    {
        proc.fd_store(fd, chan);
        return err(proc, "mount: fd is not a 9P connection");
    }
    if chan.mnt_session().is_none() {
        // The donor's mntattach auto-versions when fversion never ran.
        if let Err(msg) = port::devmnt::fversion(&mut chan, 0, &mut []) {
            proc.fd_store(fd, chan);
            return err(proc, msg);
        }
    }
    let Some(mnt) = chan.mnt_session() else {
        proc.fd_store(fd, chan);
        return err(proc, "mount: no 9P session after version");
    };
    proc.fd_store(fd, chan);

    // Tattach (blocks mid-syscall — NO pgrp lock is held across the
    // RPC).
    let mut mnt_chan = match port::devmnt::attach(&mnt, &aname) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    mnt_chan.untrusted_wire = legacy_wire;
    finish_mount(proc, mnt_chan, &old, flag, &source, &aname)
}

/// sys_mount's last step for either leg: resolve the target, insert the
/// entry, and label it for #p/N/ns.
fn finish_mount(
    proc: &mut Proc,
    mut mnt_chan: Chan,
    old: &[u8],
    flag: u32,
    source: &[u8],
    aname: &[u8],
) -> u64 {
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        port::namec::close_chan(&mnt_chan);
        return err(proc, "mount: no namespace (pre-exec)");
    };
    let tgt = match namec::namec(old, slash, dot, &proc.pgrp, NamecMode::MountTarget) {
        Ok(c) => c,
        Err(msg) => {
            port::namec::close_chan(&mnt_chan);
            return err(proc, msg);
        }
    };
    mnt_chan.path = tgt.path.clone();
    let replay_source = port::devsrv::replay_source(&mnt_chan, source, aname);
    let session = mnt_chan.mnt_session();
    let pg = proc.pgrp.clone();
    let node = LockNode::new();
    let mut guard = pg.lock(&node);
    let root = (mnt_chan.devno, mnt_chan.qid.path);
    let result = guard.bind_reclaim(mnt_chan, &tgt, flag);
    if result.is_ok() {
        // What #p/N/ns names this mount by: the service file and the spec.
        guard.label_mount(root.0, root.1, &replay_source, aname);
    }
    drop(guard);
    port::namec::close_chan(&tgt);
    match result {
        Ok((_, evicted)) => {
            if let Some(mnt) = session {
                mnt.set_mount_point(old);
            }
            for ch in &evicted {
                port::namec::close_chan(ch);
            }
            0
        }
        Err((msg, failed_mnt)) => {
            port::namec::close_chan(&failed_mnt);
            err(proc, msg)
        }
    }
}

/// STAT(42): path, buf, n.  Aaccess resolution, then the device's stat
/// op writes the stat(5) wire bytes; the return is the byte count.
fn sys_stat(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 3) else {
        return err(proc, "stat: bad argument block");
    };
    let (path_va, buf_va, n) = (args[0], args[1], args[2] & 0xffff_ffff); // n is an int
    let path = match copy_user_str(proc, path_va, PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };
    let mut sb = match UserSliceMut::new(proc, buf_va, n) {
        Ok(b) => b,
        Err(_) => return err(proc, "stat: bad user buffer"),
    };
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err(proc, "stat: no namespace (pre-exec)");
    };
    let c = match namec::namec(&path, slash, dot, &proc.pgrp, NamecMode::Open) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let result = namec::stat_chan(&c, sb.as_slice_mut());
    port::namec::close_chan(&c);
    match result {
        Ok(count) => count,
        Err(msg) => err(proc, msg),
    }
}

/// FSTAT(43): fd, buf, n — the open fd's chan stats through the same
/// device dispatch.  The fd is held by a transient OP-REFERENCE
/// (fd_op_ref/fd_op_done, pread's shape — the donor's fdtochan incref):
/// the slot keeps its chan while the stat runs, so on a table a
/// family's threads share it is never seen empty.
fn sys_fstat(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 3) else {
        return err(proc, "fstat: bad argument block");
    };
    let (fd, buf_va, n) = (args[0] & 0xffff_ffff, args[1], args[2] & 0xffff_ffff); // fd, n are ints
    let mut sb = match UserSliceMut::new(proc, buf_va, n) {
        Ok(b) => b,
        Err(_) => return err(proc, "fstat: bad user buffer"),
    };
    let Some(chan) = proc.fd_op_ref(fd) else {
        return err(proc, "fstat: bad fd");
    };
    let result = namec::stat_chan(&chan, sb.as_slice_mut());
    proc.fd_op_done(fd, chan);
    match result {
        Ok(count) => count,
        Err(msg) => err(proc, msg),
    }
}

/// The donor's validstat core (statcheck, libc 9sys/convM2D.c — the
/// kernel-side validstat calls it before any device wstat): the buffer
/// must be a WHOLE stat(5) record — n == BIT16SZ + size, n >=
/// STATFIXLEN, and the four string lengths (name/uid/gid/muid)
/// consuming exactly the rest.  (The donor's follow-on name-entry
/// check — validname on a <=63-byte name — is server-protection
/// nicety; the wire-shape check is the load-bearing half ported here,
/// T-19-06: a ring-3-supplied buffer never reaches a device arm
/// unvalidated.)
fn valid_stat_wire(stat: &[u8]) -> Result<(), &'static str> {
    // convM2D.c's statcheck, verbatim re-keyed: GBIT16 is LE (stat(5)
    // is little-endian), the strings walk starts at STATFIXLEN -
    // 4*BIT16SZ (the first string count), and the walk must consume
    // exactly the whole buffer.
    const BIT16SZ: usize = 2;
    const STATFIXLEN: usize = 49; // BIT16SZ+QIDSZ+5*BIT16SZ+4*BIT32SZ+BIT64SZ
    let gbit16 = |b: &[u8], off: usize| u16::from_le_bytes([b[off], b[off + 1]]) as usize;
    if stat.len() < STATFIXLEN || stat.len() != BIT16SZ + gbit16(stat, 0) {
        return Err("malformed stat buffer");
    }
    let mut p = STATFIXLEN - 4 * BIT16SZ;
    for _ in 0..4 {
        if p + BIT16SZ > stat.len() {
            return Err("malformed stat buffer");
        }
        p += BIT16SZ + gbit16(stat, p);
    }
    if p != stat.len() {
        return Err("malformed stat buffer");
    }
    Ok(())
}

/// The per-device remove routing (the donor's dev->remove dispatch at
/// sysremove's c->dev->remove(c), sysfile.c:1360): port's shared
/// namec::remove_chan, the same dispatch the ORCLOSE close path uses
/// (devcap's caphash, devsrv's services, devenv's keys, devmnt's
/// Tremove); every device
/// without an arm refuses LOUDLY naming the gap — never a silent 0.
fn remove_chan(c: &Chan) -> Result<u64, &'static str> {
    port::namec::remove_chan(c).map(|_| 0)
}

/// Port's shared wstat dispatch: mounted servers get a Twstat, every other
/// device refuses loudly rather than reporting a change that never happened.
fn wstat_chan(c: &Chan, stat: &[u8]) -> Result<u64, &'static str> {
    port::namec::wstat_chan(c, stat).map(|_| 0)
}

/// REMOVE(25): walk without opening and dispatch to the device. The channel
/// carries no separate mount-point flag.
fn sys_remove(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "remove: bad argument block");
    };
    let path = match copy_user_str(proc, args[0], PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err(proc, "remove: no namespace (pre-exec)");
    };
    let c = match namec::namec(&path, slash, dot, &proc.pgrp, NamecMode::Open) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let result = remove_chan(&c);
    port::namec::close_chan(&c);
    match result {
        Ok(v) => v,
        Err(msg) => err(proc, msg),
    }
}

/// WSTAT(44) and _WSTAT(26) validate the stat record before dispatching the
/// name-based request.
fn sys_wstat(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 3) else {
        return err(proc, "wstat: bad argument block");
    };
    let (name_va, edir_va, n) = (args[0], args[1], args[2] & 0xffff_ffff); // n is an int
    let (path, stat) = match wstat_stage_args(proc, name_va, edir_va, n) {
        Ok(v) => v,
        Err(msg) => return err(proc, msg),
    };
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err(proc, "wstat: no namespace (pre-exec)");
    };
    let c = match namec::namec(&path, slash, dot, &proc.pgrp, NamecMode::Open) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let result = wstat_chan(&c, &stat);
    port::namec::close_chan(&c);
    match result {
        Ok(v) => v,
        Err(msg) => err(proc, msg),
    }
}

/// FWSTAT(45) and _FWSTAT(27): fd, edir, nedir — donor sysfwstat
/// (sysfile.c:1425-1448): validate the buffer first, then the fd's
/// chan through the same device wstat routing — the fd held by a
/// transient op-reference, as fstat holds it.
fn sys_fwstat(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 3) else {
        return err(proc, "fwstat: bad argument block");
    };
    let (fd, edir_va, n) = (args[0] & 0xffff_ffff, args[1], args[2] & 0xffff_ffff); // fd, n are ints
    // Stage the buffer with the name slot unused (fd form).
    let (_name, stat) = match wstat_stage_args(proc, 0, edir_va, n) {
        Ok(v) => v,
        Err(msg) => return err(proc, msg),
    };
    let Some(chan) = proc.fd_op_ref(fd) else {
        return err(proc, "fwstat: bad fd");
    };
    let result = wstat_chan(&chan, &stat);
    proc.fd_op_done(fd, chan);
    match result {
        Ok(v) => v,
        Err(msg) => err(proc, msg),
    }
}

/// The wstat arms' shared staging: copy the path (name form only; the
/// fd form passes 0) and the Stat buffer into kernel memory, then run
/// the statcheck port — the donor's validaddr + validstat pair, in the
/// donor's order (validation BEFORE any device routing, T-19-06).
/// The length cap is statcheck's own (2 + the u16 size field): any
/// larger n is malformed by construction, rejected before the copy.
fn wstat_stage_args(
    proc: &mut Proc,
    name_va: u64,
    edir_va: u64,
    n: u64,
) -> Result<(Vec<u8>, Vec<u8>), &'static str> {
    if n > 2 + u16::MAX as u64 {
        return Err("malformed stat buffer");
    }
    let name = if name_va == 0 {
        Vec::new()
    } else {
        UserString::copy_from(proc, name_va, PATHMAX)?
    };
    let stat = match UserSlice::new(proc, edir_va, n) {
        Ok(s) => s.as_slice().to_vec(),
        Err(_) => return Err("wstat: bad user buffer"),
    };
    valid_stat_wire(&stat)?;
    Ok((name, stat))
}

/// BRK_(24): map private growth immediately and release whole pages on
/// shrink. RFMEM moves the break for the family and shares growth frames.
/// Reject overlap with attachments or the stack window.
fn sys_brk_(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "brk: bad argument block");
    };
    let addr = args[0] as usize; // a full-width pointer arg (no masking)
    if proc.segments.is_none() {
        return err(proc, "brk: no segments (pre-exec)");
    }
    if addr == 0 {
        return 0; // no-op (defensive)
    }
    let (heap_base, old_end) = {
        let segs = proc.segments.as_ref().unwrap();
        (segs.heap.0.start, segs.heap.0.end)
    };
    // A failed break is said on the console too: libc's malloc turns it
    // into a bare "out of space", and the reason would otherwise never
    // be seen.
    fn brk_failed(proc: &mut Proc, addr: usize, reason: &'static str) -> u64 {
        println!("brk: {reason} (pid {} addr {addr:#x})", proc.pid);
        err(proc, reason)
    }
    if addr < heap_base {
        return brk_failed(proc, addr, "brk: address below the heap base");
    }
    if addr > exec::USTOP {
        return brk_failed(proc, addr, "brk: out of memory");
    }
    // The break cannot grow into an attached segment — the
    // heap and the segments share the room below USTOP.
    if port::attach::break_meets_segment(&proc.segments.as_ref().unwrap().attached, old_end, addr)
    {
        return brk_failed(proc, addr, "brk: segments overlap");
    }
    match proc.rfmem_family {
        // The ordinary private shape: move the caller's break and map
        // the growth pages NOW.  Cold bss pages fault in on demand
        // (MEM-14), but a grown-and-immediately-touched page is mapped
        // here so the first store never needs a trap-context page-in.
        None => {
            let page = port::mem::PAGE_SIZE_4K;
            let grown_start = exec::round_up_pow2(old_end, page);
            let grown_end = exec::round_up_pow2(addr, page);
            if grown_end < grown_start {
                proc.release_pages(grown_end, grown_start);
            }
            let mut va = grown_start;
            while va < grown_end {
                if let Err(reason) = proc.map_user_page(va, SegKind::Bss) {
                    if va > grown_start {
                        proc.release_pages(grown_start, va);
                    }
                    return brk_failed(proc, addr, reason);
                }
                va += page;
            }
            proc.segments.as_mut().unwrap().heap.0.end = addr;
            0
        }
        // The RFMEM family shape: every member's break moves together
        // and growth pages are born shared.
        Some(family) => match proc::rfmem_brk_set(family, old_end, addr) {
            Ok(()) => 0,
            Err(msg) => err(proc, msg),
        },
    }
}

/// The semaphore word (a user `int` — 4 bytes, little-endian) as the
/// atomic it is: several processors change one word at once (an RFMEM
/// family contending on libc's `Lock`), and both syscalls below refuse
/// an address that is not four-aligned.
fn sem_word(word: &UserSliceMut) -> &AtomicI32 {
    // SAFETY: the slice is exactly four bytes at a four-aligned address
    // (the syscalls' check) while `word` is pinned, and an atomic is made
    // to be shared.
    unsafe { &*word.as_slice().as_ptr().cast::<AtomicI32>() }
}

/// Read the semaphore word.
fn sem_word_read(word: &UserSliceMut) -> i32 {
    sem_word(word).load(Ordering::SeqCst)
}

/// The donor's canacquire (sysproc.c): `while((value=*addr) > 0)
/// if(cmpswap(addr, value, value-1)) return 1; return 0;` — the
/// compare-and-swap alone takes the unit, so two readers of one unit
/// cannot both take it.  A contended word additionally rides the
/// register → check → block retry loop below, which reads the word
/// afresh on every iteration (SMP-03: the blocker's wake_pending/arm
/// pairing is in sys_semacquire's loop and proc::sched()).
///
/// The test and decrement must be atomic: two contenders can otherwise
/// consume the same unit and both enter the critical section.
fn sem_try_acquire(word: &mut UserSliceMut) -> bool {
    let word = sem_word(word);
    loop {
        let val = word.load(Ordering::SeqCst);
        if val <= 0 {
            return false;
        }
        if word.compare_exchange(val, val - 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            return true;
        }
    }
}

/// Translate a resident user VA to its physical address via the proc's
/// mapping_log — the wait-queue key is the word's PHYSICAL address.
fn sem_word_pa(proc: &Proc, va: u64) -> Option<u64> {
    let page = va as usize & !(port::mem::PAGE_SIZE_4K - 1);
    crate::maplog::lookup_mapping(&proc.mapping_log, page)
        .map(|m| m.phys as u64 + (va - m.va as u64))
}

/// SEMACQUIRE(37): addr, block.  Fast path: decrement a positive word
/// and return 1.  Contended path (block != 0): register the caller on
/// the word's PA BEFORE EACH block and block in sched(), re-checking
/// on wake.  Returns 1 on acquire, 0 when block == 0 and the word is
/// exhausted.
fn sys_semacquire(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "semacquire: bad argument block");
    };
    let addr = args[0]; // a full-width pointer arg (no masking)
    let block = args[1] & 0xffff_ffff; // block is an int
    if addr & 3 != 0 {
        return err(proc, "bad arg in system call");
    }
    let mut word = match UserSliceMut::new(proc, addr, 4) {
        Ok(w) => w,
        Err(_) => return err(proc, "bad arg in system call"),
    };
    // MEM-10/D-21 audit (the eight sleeping paths): devmnt, devpipe,
    // devip, devether, devcons, devssl, sys_semacquire (this loop) and
    // sys_await all hold their `UserSlice`/`UserSliceMut` ACROSS the
    // sleep point.  The RAII `PinGuard` embedded in those types keeps
    // every backing frame pinned, so the live evictor can never take a
    // buffer out from under a blocked syscall.  `word` stays live across
    // the `sched()` below by construction.
    if sem_word_read(&word) < 0 {
        return err(proc, "bad arg in system call");
    }
    if sem_try_acquire(&mut word) {
        return 1;
    }
    if block == 0 {
        return 0;
    }
    let Some(pa) = sem_word_pa(proc, addr) else {
        return err(proc, "bad arg in system call");
    };
    loop {
        // Register BEFORE every block: sem_wake CONSUMES registrations
        // when it picks its wakers, so a woken waiter that loses the
        // unit race must RE-register before re-blocking — without this
        // the re-block is unregistered and no future release ever finds
        // the waiter (a permanent wedge).  prepare_block → register →
        // check → block per iteration is wakeup-loss-free (SMP-03,
        // D-22): the releaser's wake_locked publishes wake_pending under
        // PROC_TABLE, which sched() consumes under the same lock.
        port::smp::prepare_block();
        proc::sem_register_waiter(pa, proc.pid);
        if sem_try_acquire(&mut word) {
            break;
        }
        proc::sched();
    }
    proc::sem_deregister_waiter(pa, proc.pid);
    1
}

/// Atomic checked release on a user semaphore word: refuses negative `delta`,
/// negative current word values, and signed `i32` overflow (`cur + delta >
/// i32::MAX`) without mutating the word.
fn sem_try_release(atom: &AtomicI32, delta: i32) -> Option<i32> {
    if delta < 0 {
        return None;
    }
    let mut cur = atom.load(Ordering::Acquire);
    loop {
        if cur < 0 {
            return None;
        }
        let next = cur.checked_add(delta)?;
        match atom.compare_exchange_weak(cur, next, Ordering::SeqCst, Ordering::Acquire) {
            Ok(_) => return Some(next),
            Err(actual) => cur = actual,
        }
    }
}

/// SEMRELEASE(38): addr, delta.  Add `delta` to the word, then wake up
/// to `delta` waiters registered on the word's PA.  Returns the new
/// value.
fn sys_semrelease(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "semrelease: bad argument block");
    };
    let addr = args[0]; // a full-width pointer arg (no masking)
    let delta = (args[1] & 0xffff_ffff) as i32; // delta is an int
    if addr & 3 != 0 || delta < 0 {
        return err(proc, "bad arg in system call");
    }
    let word = match UserSliceMut::new(proc, addr, 4) {
        Ok(w) => w,
        Err(_) => return err(proc, "bad arg in system call"),
    };
    let Some(pa) = sem_word_pa(proc, addr) else {
        return err(proc, "bad arg in system call");
    };
    let Some(new) = sem_try_release(sem_word(&word), delta) else {
        return err(proc, "bad arg in system call");
    };
    proc::sem_wake(pa, delta as u64);
    new as u64
}

/// The whole-file staging ceiling for a MOUNTED binary — bounded
/// so an untrusted server can never stream the kernel into an
/// unbounded allocation.
const EXEC_STAGE_CAP: usize = 256 * 1024 * 1024;

/// Open `path` for exec and build its byte backing (sys_exec's
/// resolution step, factored out as the #! pre-pass's interpreter
/// re-resolution — donor sysproc.c:313 `chan = namec(p, Aopen, OEXEC,
/// 0)`, T-19-05: the interpreter resolves by normal namec, no extra
/// path handling).  Resolves through the NAMESPACE — namec + the
/// proc's mount table — with NO pgrp lock held across resolution,
/// open, or stage.
fn exec_backing_for(proc: &mut Proc, path: &[u8]) -> Result<ByteBacking, port::errstr::Words> {
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return Err(port::errstr::Words::from("exec: no namespace (pre-exec)"));
    };
    let c = namec::namec(path, slash, dot, &proc.pgrp, NamecMode::Open)?;
    let mut opened = match namec::open_chan(&c, OEXEC) {
        Ok(c) => c,
        Err(msg) => {
            port::namec::close_chan(&c);
            return Err(port::errstr::Words::from(msg));
        }
    };
    // The walked chan is walked-past once the open SHARES its fid's
    // Arc — close-dispatch it now so the fid's last ref Tclunks exactly
    // once.
    port::namec::close_chan(&c);
    let backing = match opened.dev {
        DEV_ROOT => {
            let Some(root) = port::devroot::root() else {
                port::namec::close_chan(&opened);
                return Err(port::errstr::Words::from("devroot: not mounted"));
            };
            match root.entry(&opened) {
                Ok(bin) => ByteBacking::Paq { dir: bin, image: root.image() },
                Err(msg) => {
                    port::namec::close_chan(&opened);
                    return Err(port::errstr::Words::from(msg));
                }
            }
        }
        DEV_MNT => {
            // A sealed mount stages its Exec/Rodata pages through page-aligned
            // BulkPage Rreads; every other mount keeps the whole-file plain
            // read (syscall context can block on RPCs by design).
            if port::devmnt::sealed_transport(&opened).is_some() {
                let staged = crate::exec::read_sealed_mnt_backing(&opened, EXEC_STAGE_CAP);
                // The pager registration runs the deferred cutover; close the
                // exec fid without pumping that cutover early.
                port::devmnt::clunk_exec(&mut opened);
                match staged {
                    Ok(backing) => backing,
                    Err(msg) => return Err(port::errstr::Words::from(msg)),
                }
            } else {
                match port::devmnt::read_all_chunked(&opened, EXEC_STAGE_CAP) {
                    Ok(bytes) => ByteBacking::MntChunked { file: alloc::sync::Arc::new(bytes) },
                    Err(msg) => {
                        port::namec::close_chan(&opened);
                        return Err(port::errstr::Words::from(msg));
                    }
                }
            }
        }
        _ => {
            port::namec::close_chan(&opened);
            return Err(port::errstr::Words::from("exec: path is not an executable source"));
        }
    };
    // The exec chan is a transient (never fd-installed):
    // close-dispatch it.
    port::namec::close_chan(&opened);
    Ok(backing)
}

/// EXEC(7): path, argv — 2 syscall args.  Donor semantics: returns
/// ONLY on failure (-1/errstr, old image intact); on success
/// exec::exec_with_shebang (the #! pre-pass, 19-03, then
/// exec_replace) rewrites the live Ureg and the dispatch return
/// SYSRETQs into the new image.
fn sys_exec(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "exec: bad argument block");
    };
    let (path_va, argv_va) = (args[0], args[1]);
    let (path, argv) = match copy_exec_args(proc, path_va, argv_va) {
        Ok(v) => v,
        Err(msg) => return err(proc, msg),
    };

    let backing = match exec_backing_for(proc, &path) {
        Ok(b) => b,
        Err(msg) => return err(proc, msg),
    };
    let leaf = path.split(|&b| b == b'/').rfind(|c| !c.is_empty()).unwrap_or(&path[..]);
    let name = core::str::from_utf8(leaf).unwrap_or("?");
    let arg_slices: Vec<&[u8]> = argv.iter().map(|a| a.as_slice()).collect();
    match exec::exec_with_shebang(
        proc,
        backing,
        &path,
        name,
        &arg_slices,
        frame,
        &mut |proc, path| exec_backing_for(proc, path),
    ) {
        // dispatch writes frame.ax = tos_va — alongside the seeded bp
        // (the RARG slot carries the same Tos by seed_exec_entry).
        Ok(tos_va) => tos_va,
        Err(msg) => err(proc, msg),
    }
}

/// CLOSE(4): drop the fd slot.
fn sys_close(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "close: bad argument block");
    };
    let fd = args[0] & 0xffff_ffff; // fd is an int
    match proc.fd_take(fd) {
        Some(c) => {
            // The close dispatch — a pipe end's close decrements the
            // open count and the last one hangs the peer's read queue
            // up (the EOF path).
            port::namec::close_chan(&c);
            0
        }
        None => err(proc, "close: bad fd"),
    }
}

/// PIPE(21): fd-array-ptr.  Attach a FRESH pipe, walk data/data1, open
/// both ORDWR, and install the pair at the two lowest free slots — found
/// and filled under the one lock, the donor's order (newfd2), since the
/// table is the family's threads' one — then write the two fds back
/// through the validated user array (two 32-bit ints — the width
/// discipline).
fn sys_pipe(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "pipe: bad argument block");
    };
    let arr_va = args[0];
    let mut arr = match UserSliceMut::new(proc, arr_va, 8) {
        Ok(a) => a,
        Err(_) => return err(proc, "pipe: bad fd array"),
    };
    let dir = port::devpipe::attach();
    let c0 = match port::devpipe::walk(&dir, b"data") {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let c1 = match port::devpipe::walk(&dir, b"data1") {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let e0 = match namec::open_chan(&c0, port::dat::ORDWR) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let e1 = match namec::open_chan(&c1, port::dat::ORDWR) {
        Ok(c) => c,
        Err(msg) => {
            // Balance e0's open before failing.
            port::namec::close_chan(&e0);
            return err(proc, msg);
        }
    };
    let Some(pair) = proc.fd_install_pair(e0, e1) else {
        return err(proc, "pipe: no free fd pair");
    };
    let out = arr.as_slice_mut();
    out[0..4].copy_from_slice(&(pair.0 as u32).to_le_bytes());
    out[4..8].copy_from_slice(&(pair.1 as u32).to_le_bytes());
    0
}

/// DUP(5): oldfd, newfd.  The old fd's chan is ref-cloned; newfd == -1
/// installs at the lowest free slot; an occupied newfd is EVICTED and
/// close-dispatched AFTER the install.  Returns newfd.
fn sys_dup(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "dup: bad argument block");
    };
    let (old, new) = (args[0] & 0xffff_ffff, (args[1] & 0xffff_ffff) as u32 as i32); // both ints
    let Some(c) = proc.fd_ref_clone(old) else {
        return err(proc, "dup: bad old fd");
    };
    if new == -1 {
        return match proc.fd_install_lowest(c) {
            Some(slot) => slot,
            None => err(proc, "dup: no free fd"),
        };
    }
    if new < 0 {
        port::namec::close_chan(&c);
        return err(proc, "fd out of range or not open");
    }
    match proc.fd_install_at(new as u64, c) {
        Some(evicted) => {
            if let Some(old_chan) = evicted {
                port::namec::close_chan(&old_chan);
            }
            new as u64
        }
        None => err(proc, "fd out of range or not open"),
    }
}

/// CREATE(22): path, mode, perm.  Resolve the PARENT (open-style union
/// redirect), then if the final component EXISTS open it OTRUNC
/// (unless OEXCL), else dispatch the device's create op — both the
/// probe and the create run through the union-aware twins
/// (walk_one_union/create_chan_union, 17-05 #45: a create through a
/// union-mounted tree consults the chain, first-accepting member).
/// DMDIR rides the perm word to the device (mkdir through a mount —
/// keyfs's user creates — is the measured caller, 15-03); a device
/// that cannot make directories errors its own loud error.
fn sys_create(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 3) else {
        return err(proc, "create: bad argument block");
    };
    let (path_va, mode, perm) = (
        args[0],
        (args[1] & 0xffff_ffff) as u32,
        (args[2] & 0xffff_ffff) as u32,
    ); // mode/perm are ints

    let path = match copy_user_str(proc, path_va, PATHMAX) {
        Ok(path) => path,
        Err(msg) => return err(proc, msg),
    };
    let split = path.iter().rposition(|&b| b == b'/');
    let final_name: &[u8] = match split {
        Some(i) => &path[i + 1..],
        None => &path[..],
    };
    if final_name.is_empty() {
        return err(proc, "create: empty final component");
    }

    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err(proc, "create: no namespace (pre-exec)");
    };
    // namec's `#`-arm bit, re-derived here for the final-component
    // probe/create twins: a #-rooted parent (a registry attach chan)
    // NEVER consults the mount table — the donor's nomount discipline
    // for device-attach roots (the pre-19-10 empty-path-key collision
    // note is moot under identity keying; the bit stays donor-faithful).
    let nomount = path[0] == b'#';
    let parent = match split {
        Some(0) => namec::namec(b"/", slash, dot, &proc.pgrp, NamecMode::Open),
        Some(i) => namec::namec(&path[..i], slash, dot, &proc.pgrp, NamecMode::Open),
        None => {
            // The dot itself, with the open-mode final redirect.
            let mut d = dot.dup();
            let chain = {
                let node = LockNode::new();
                let guard = proc.pgrp.lock(&node);
                guard.chain_snapshot(&d)
            };
            if let Some(chain) = chain {
                let Some(head) = chain.first() else {
                    return err(proc, "create: empty union chain");
                };
                let mut nc = match port::namec::redirect_clone(&head.to) {
                    Ok(c) => c,
                    Err(msg) => return err(proc, msg),
                };
                nc.path = d.path.clone();
                d = nc;
            }
            Ok(d)
        }
    };
    let parent = match parent {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    if parent.qid.typ & port::dat::QTDIR == 0 {
        port::namec::close_chan(&parent);
        return err(proc, "create: parent not a directory");
    }
    let opened = match namec::walk_one_union(&parent, final_name, &proc.pgrp, nomount) {
        Ok(existing) => {
            if mode & port::dat::OEXCL != 0 {
                port::namec::close_chan(&existing);
                port::namec::close_chan(&parent);
                return err(proc, "create: file exists");
            }
            match namec::open_chan(&existing, mode | OTRUNC) {
                Ok(c) => c,
                Err(msg) => {
                    port::namec::close_chan(&existing);
                    port::namec::close_chan(&parent);
                    return err(proc, msg);
                }
            }
        }
        Err(_) => match create_new_chan(&parent, final_name, mode, perm, &proc.pgrp, nomount) {
            Ok(c) => c,
            Err(msg) => {
                port::namec::close_chan(&parent);
                return err(proc, msg);
            }
        },
    };
    port::namec::close_chan(&parent);
    match proc.fd_install_lowest(opened) {
        Some(slot) => slot,
        None => err(proc, "create: no free fd"),
    }
}

/// sys_create's new-file arm (the donor chan.c Acreate): the device
/// creates with `omode&~(OEXCL|OCEXEC)`, since both bits are namec and
/// fd state, never the device's.  Then namec::mark_fd_state records
/// OCEXEC (the donor's CCEXEC) and ORCLOSE (CRCLOSE) on the new chan, as
/// namec::open_chan does on the existing-file arm.  exec's
/// close_on_exec_fds takes only cexec-marked chans, and close_chan
/// removes only rclose-marked ones, so without the marks a file created
/// OCEXEC stays open across exec and one created ORCLOSE outlives its
/// last close (lib9p's postfd, rio and the plumber create their /srv
/// posts OWRITE|ORCLOSE|OCEXEC).
fn create_new_chan(
    parent: &Chan,
    name: &[u8],
    mode: u32,
    perm: u32,
    pg: &port::mcslock::Lock<port::pgrp::Pgrp>,
    nomount: bool,
) -> port::Result<Chan> {
    let device_mode = mode & !(port::dat::OEXCL | port::dat::OCEXEC);
    let mut c = namec::create_chan_union(parent, name, device_mode, perm, pg, nomount)?;
    port::namec::mark_fd_state(&mut c, mode);
    Ok(c)
}

/// FD2PATH(23): fd, buf, n.  The fd's chan's walked path into the
/// validated user buffer, NUL-terminated and truncated to n.  Returns
/// 0.
fn sys_fd2path(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 3) else {
        return err(proc, "fd2path: bad argument block");
    };
    let (fd, buf_va, n) = (args[0] & 0xffff_ffff, args[1], args[2] & 0xffff_ffff); // fd, n are ints
    let mut dst = match UserSliceMut::new(proc, buf_va, n) {
        Ok(b) => b,
        Err(_) => return err(proc, "fd2path: bad user buffer"),
    };
    let Some(path) = proc.fd_path(fd) else {
        return err(proc, "fd2path: bad fd");
    };
    let dst = dst.as_slice_mut();
    if dst.is_empty() {
        return 0;
    }
    let copy = path.len().min(dst.len() - 1);
    dst[..copy].copy_from_slice(&path[..copy]);
    dst[copy] = 0;
    0
}

/// RFORK(19): flag [, sp].  Donor flag validation: (RFFDG|RFCFDG),
/// (RFNAMEG|RFCNAMEG) and (RFENVG|RFCENVG) are each mutually
/// exclusive; RFMEM/RFNOWAIT require RFPROC.  The address space
/// follows the donor dupseg shape (the proc.rs port's RFMEM share
/// machinery).  The non-RFPROC splits re-group the CALLER.
///
/// r9's RFSTACK adds a second argument, read only with
/// the flag: the stack pointer the child starts on, in place of the
/// parent's — the parent's stack pages are the child's, and two
/// processes cannot run on one stack.  A pointer past the top of user
/// space, nothing, or one off the call alignment (16 bytes: the child's
/// first call pushes below it) is refused here; whether a stack stands
/// under it is the child's to find, as any stack is.
fn sys_rfork(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "rfork: bad argument block");
    };
    let flag = args[0] & 0xffff_ffff; // rfork's flag is an int
    if flag & (RFFDG | RFCFDG) == (RFFDG | RFCFDG)
        || flag & (RFNAMEG | RFCNAMEG) == (RFNAMEG | RFCNAMEG)
        || flag & (RFENVG | RFCENVG) == (RFENVG | RFCENVG)
    {
        return err(proc, "rfork: bad flags");
    }
    if flag & !RFORK_SUPPORTED != 0 {
        return err(proc, "rfork: unsupported flags");
    }
    if flag & RFPROC == 0 {
        // Donor non-RFPROC branch (sysproc.c:50-57): RFMEM/RFNOWAIT are
        // Ebadarg; RFFDG privatizes a COPY of the fd group in place and
        // RFCFDG empties it (dupfgrp(ofg)/dupfgrp(nil)); the namespace
        // and env group splits re-group the CALLER, as do the note and
        // rendezvous group splits.  The in-place RFFDG is load-bearing
        // for lib9p's _postmountsrv (post.c): after forking the server
        // child (which SHARES the fd group), the parent rfork(RFFDG)s
        // to keep its srvfd private before the child's close(s->srvfd)
        // lands in the SHARED table — without it every postmountsrv
        // mount dies "mount: bad fd" (15-03's services sweep finding,
        // measured on mntgen/cs/dns/factotum/keyfs).
        // (RFSTACK, r9's, is a way to share memory: it asks for RFMEM
        // and RFPROC both, and is refused here with them.)
        if flag & (RFMEM | RFNOWAIT | RFSTACK) != 0 {
            return err(proc, "rfork: bad flags for non-RFPROC");
        }
        // rfork_self(RFNOLEGACY): the CALLER takes the containment bit
        // (factotum's daemon child, D-10).
        if flag & RFNOLEGACY != 0 {
            if flag & RFCFDG == 0 {
                let node = LockNode::new();
                if proc.fd_group.lock(&node).any_untrusted() {
                    return err(proc, "rfork: legacy channel");
                }
            }
            proc.no_legacy = true;
        }
        if flag & (RFFDG | RFCFDG) != 0 {
            // A fresh table for the caller, then the old one is released
            // (closefgrp) — see proc::split_fd_group_in_place.
            proc::split_fd_group_in_place(&mut proc.fd_group, flag & RFFDG != 0, namec::close_chan);
        }
        if flag & (RFNAMEG | RFCNAMEG) != 0 {
            proc::rfork_namespace_split(proc, flag & RFNAMEG != 0);
        }
        // RFNOMNT: the group the caller now has takes noattach (sysproc.c).
        if flag & RFNOMNT != 0 {
            let node = LockNode::new();
            proc.pgrp.lock(&node).set_noattach();
        }
        if flag & (RFENVG | RFCENVG) != 0 {
            proc::rfork_env_split(proc, flag & RFENVG != 0);
        }
        if flag & RFNOTEG != 0 {
            proc::rfork_noteg_split(proc);
        }
        if flag & RFREND != 0 {
            proc::rfork_rendez_split(proc);
        }
        return 0;
    }
    // A flagged parent may not pass a legacy-gateway chan to a child;
    // RFCFDG empties the table and is safe.
    if (proc.no_legacy || flag & RFNOLEGACY != 0) && flag & RFCFDG == 0 {
        let node = LockNode::new();
        if proc.fd_group.lock(&node).any_untrusted() {
            return err(proc, "rfork: legacy channel");
        }
    }
    let child_sp = if flag & RFSTACK != 0 {
        if flag & RFMEM == 0 {
            return err(proc, "rfork: bad flags");
        }
        let Some(args) = sargs(frame, proc, 2) else {
            return err(proc, "rfork: bad argument block");
        };
        let sp = args[1];
        if sp == 0 || sp >= exec::USTACKTOP as u64 || sp % 16 != 0 {
            return err(proc, "rfork: bad stack pointer");
        }
        Some(sp as usize)
    } else {
        None
    };
    match proc::rfork_clone(proc, frame, flag, child_sp) {
        // The parent's wire result is the child pid; the child's copied
        // frame carries ax = 0 (donor forkchild — the amd64 result
        // slot), and with RFSTACK the second argument in place of sp.
        Ok(pid) => pid,
        Err(msg) => err(proc, msg),
    }
}

/// SEEK(39): rv, fd, offset, base — the FOUR-argument shape (the
/// generated stub's `_seek(vlong *rv, int fd, vlong offset, int
/// base)`; the amd64 _seek TEXT rename carries the same number).  The
/// result offset is WRITTEN through the validated rv pointer; the wire
/// result is 0.  Base 0 absolute, 1 relative, 2 from-end via the
/// chan's stat length.  Stream devices (pipes) always error.  The fd
/// is held by a transient op-reference, as fstat holds it; the offset
/// the seek sets is the slot's chan's once the op is done.
fn sys_seek(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 4) else {
        return err(proc, "seek: bad argument block");
    };
    let (rv, fd, off, base) = (
        args[0],
        args[1] & 0xffff_ffff,
        args[2] as i64,
        (args[3] & 0xffff_ffff) as u32 as i32,
    );
    let mut rv_slot = match UserSliceMut::new(proc, rv, 8) {
        Ok(s) => s,
        Err(_) => return err(proc, "seek: bad result pointer"),
    };
    let Some(mut chan) = proc.fd_op_ref(fd) else {
        return err(proc, "seek: bad fd");
    };
    let result = (|chan: &mut Chan| {
        // The donor sseek's stream-device rejection — a pipe end is
        // never seekable (tail.c's isseekable probe keys on this
        // failure).
        if chan.dev == port::dat::DEV_PIPE {
            return Err("seek: stream device");
        }
        if chan.qid.typ & port::dat::QTDIR != 0 {
            return Err("seek: is a directory");
        }
        let new = match base {
            0 => off,
            1 => match (chan.offset as i64).checked_add(off) {
                Some(v) => v,
                None => return Err("seek: offset overflow"),
            },
            2 => {
                // SEEK_END: the chan's stat gives the length — the u64
                // LE at stat-wire byte offset 33 (stat(5)-stable).
                let mut sb = [0u8; 512];
                let n = namec::stat_chan(chan, &mut sb)?;
                if n < 41 {
                    return Err("seek: short stat record");
                }
                let length =
                    u64::from_le_bytes(sb[33..41].try_into().map_err(|_| "seek: stat length")?);
                match (length as i64).checked_add(off) {
                    Some(v) => v,
                    None => return Err("seek: offset overflow"),
                }
            }
            _ => return Err("seek: bad base"),
        };
        if new < 0 {
            return Err("seek: negative offset");
        }
        chan.offset = new as u64;
        Ok(new as u64)
    })(&mut chan);
    proc.fd_op_done(fd, chan);
    match result {
        Ok(v) => {
            // The donor's *rv write-back (the wrapper's real return).
            rv_slot.write_u64(0, v);
            0
        }
        Err(msg) => err(proc, msg),
    }
}

/// ERRSTR(41): buf, n — the swap (the donor's `generrstr`,
/// 9/port/sysproc.c:644; `port::errstr`): the proc's errstr goes out to
/// the user buffer, NUL-terminated, and the buffer's own bytes become the
/// errstr.  `werrstr(2)` is this call; an empty buffer takes the kernel's
/// words away.  n of 0 is the donor's Ebadarg.
fn sys_errstr(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "errstr: bad argument block");
    };
    let (buf, n) = (args[0], args[1] & 0xffff_ffff); // n is a uint
    if n == 0 {
        return err(proc, "bad arg in system call");
    }
    let mut dst = match UserSliceMut::new(proc, buf, n) {
        Ok(b) => b,
        Err(_) => return err(proc, "errstr: bad user buffer"),
    };
    errstr_swap(proc, dst.as_slice_mut())
}

/// The swap itself (the arm's part that needs no user memory): the
/// kernel's words go out to `buf`, and `buf`'s own become the proc's.
fn errstr_swap(proc: &mut Proc, buf: &mut [u8]) -> u64 {
    let old = proc.errstr;
    proc.errstr = port::errstr::generrstr(&old, buf);
    0
}

/// Why a timed sleeper woke, judged once `sched()` returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SleepWake {
    /// The deadline has passed: the sleep succeeded.
    Expired,
    /// A note is queued before the deadline: the sleep is interrupted
    /// (the note is delivered at the syscall's return).
    Noted,
    /// Neither: a wake for another reason — the sleeper sleeps on.
    TooEarly,
}

/// Judge a timed sleeper's wake from the tick count `now`, its
/// `deadline` and whether a note is queued.  A note at or after the
/// deadline does not fail the sleep: expiry returns 0, and the note is
/// still delivered at the syscall's return.
fn sleep_wake(now: u64, deadline: u64, note_pending: bool) -> SleepWake {
    if now >= deadline {
        SleepWake::Expired
    } else if note_pending {
        SleepWake::Noted
    } else {
        SleepWake::TooEarly
    }
}

/// SLEEP(17): millisecs (an int — the width discipline).  ms<=0
/// yields; ms>0 blocks until the tick count passes now+ms (the q35
/// tick is 1 ms, so the two are the same number).  The
/// note-interruptible shape: a pending-note PRE-CHECK fails the sleep
/// immediately, a note that arrives while it sleeps returns -1
/// "interrupted", expiry returns 0.
fn sys_sleep(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "sleep: bad argument block");
    };
    let ms = args[0] & 0xffff_ffff; // long is 32-bit
    #[cfg(dev_exec)]
    {
        // sleep(long) is SIGNED — the donor syssleep yields when
        // n <= 0.
        if (ms as i32) <= 0 {
            proc::preempt(true); // the donor's yield() — the CALLER's own Running proc (its syscall context), so the EL0-origin gate is trivially true
            return 0;
        }
        // The donor tsleep's notepending pre-check.
        if !proc.note_queue.is_empty() {
            return err(proc, "interrupted");
        }
        // Round positive millisecond requests up to whole timer ticks.
        let deadline = crate::platform::q35::timer::ticks() + ms_to_ticks(ms);
        // Recheck after every wake. A stale waiter registration can wake a sleeper
        // before its deadline without a pending note.
        loop {
            // Clear any stale wake_pending before arming — a
            // leftover flag from an unrelated earlier wake would
            // otherwise make sched() return at once; here that costs
            // one more turn of the loop and nothing else.  A wake
            // landing after this clear is not lost: tick_timeouts
            // re-reads sleep_until/note_queue under PROC_TABLE on each
            // tick and re-publishes it at the next tick.
            port::smp::prepare_block();
            proc.sleep_until = deadline;
            proc::sched();
            if proc.freeze_interrupt.swap(false, Ordering::AcqRel) {
                let now = crate::platform::q35::timer::ticks();
                proc.sleep_rem_ms = deadline
                    .saturating_sub(now)
                    .saturating_mul(crate::platform::q35::timer::TICK_MS);
                proc.sleep_until = 0;
                return 0;
            }
            match sleep_wake(crate::platform::q35::timer::ticks(), deadline, !proc.note_queue.is_empty()) {
                SleepWake::Expired => return 0,
                SleepWake::Noted => return err(proc, "interrupted"),
                // Woken for another reason: sleep on to the deadline.
                SleepWake::TooEarly => {}
            }
        }
    }
    #[cfg(not(dev_exec))]
    {
        let _ = ms;
        err(proc, "sleep: no timer in this profile")
    }
}

/// ALARM(6): arm or clear the per-process alarm and return its previous
/// remaining time in milliseconds. Store the deadline in timer ticks.
fn sys_alarm(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "alarm: bad argument block");
    };
    let ms = args[0] & 0xffff_ffff; // unsigned long is 32-bit
    #[cfg(dev_exec)]
    {
        let now = crate::platform::q35::timer::ticks();
        let old = if proc.alarm_at != 0 {
            proc.alarm_at.saturating_sub(now) * crate::platform::q35::timer::TICK_MS
        } else {
            0
        };
        proc.alarm_at = if ms == 0 { 0 } else { now + ms_to_ticks(ms) };
        old
    }
    #[cfg(not(dev_exec))]
    {
        let _ = ms;
        err(proc, "alarm: no timer in this profile")
    }
}

/// Milliseconds → q35 timer ticks.  CEILING, so a sub-tick request still
/// parks for one tick rather than degenerating into a zero-time yield.
/// At 1 kHz this conversion is the identity.
const fn ms_to_ticks(ms: u64) -> u64 {
    (ms + crate::platform::q35::timer::TICK_MS - 1) / crate::platform::q35::timer::TICK_MS
}

// Pin the millisecond contract even in cross builds without host tests.
const _: () = {
    assert!(crate::platform::q35::timer::TICK_MS == 1);
    assert!(ms_to_ticks(0) == 0);
    assert!(ms_to_ticks(1) == 1);
    assert!(ms_to_ticks(5) == 5);
    assert!(ms_to_ticks(10) == 10);
    assert!(ms_to_ticks(50) == 50);
    assert!(ms_to_ticks(1_000) == 1_000);
};

/// The %q quoting of a wait-record status (libc fmtquote's rule).
fn quote_status(msg: &str) -> alloc::string::String {
    let needs_quote = msg.is_empty() || msg.bytes().any(|b| b <= b' ' || b == b'\'');
    if !needs_quote {
        return msg.into();
    }
    let mut out = alloc::string::String::with_capacity(msg.len() + 2);
    out.push('\'');
    for c in msg.chars() {
        if c == '\'' {
            out.push('\'');
        }
        out.push(c);
    }
    out.push('\'');
    out
}

/// AWAIT(47): buf, buflen.  Block until a child's exit record exists,
/// then write the Plan-9-shaped wait message `{pid} 0 0 0 {status}`
/// (the status %q-quoted) NUL-terminated into the validated user
/// buffer and return the record length.  No children ever -> loud -1
/// errstr.  A note ends the wait: -1 with `interrupted`, the note
/// delivered at the syscall's return.
fn sys_await(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "await: bad argument block");
    };
    let (buf, buflen) = (args[0], args[1] & 0xffff_ffff); // buflen is a uint
    let mut dst = match UserSliceMut::new(proc, buf, buflen) {
        Ok(b) => b,
        Err(_) => return err(proc, "await: bad user buffer"),
    };
    let cap = buflen as usize;
    if cap == 0 {
        return err(proc, "await: zero-length buffer");
    }
    loop {
        if let Some(rec) = proc.wait_records.pop_front() {
            proc.children_live = proc.children_live.saturating_sub(1);
            let msg = core::str::from_utf8(&rec.msg[..rec.msg_len]).unwrap_or("?");
            let qmsg = quote_status(msg);
            let text = alloc::format!("{} 0 0 0 {}", rec.pid, qmsg);
            let bytes = text.as_bytes();
            let n = bytes.len().min(cap - 1);
            let dst = dst.as_slice_mut();
            dst[..n].copy_from_slice(&bytes[..n]);
            dst[n] = 0;
            return n as u64;
        }
        if proc.children_live == 0 {
            return err(proc, "await: no children");
        }
        // A queued wait record or the absence of children takes precedence over a
        // pending note. Otherwise interrupt the wait and deliver the note on return
        // to user mode.
        if !proc.note_queue.is_empty() {
            return err(proc, "interrupted");
        }
        // Block mid-syscall: the frame on this proc's own kstack
        // survives other processes' traps meanwhile.
        proc::sched();
    }
}

/// SEGATTACH(30): attr, class, va, len, fd. A zero VA selects a free range
/// below USTOP. Keep the full 64-bit length for GPU blobs and VM memory.
/// Anonymous classes take fd = -1; ring, GPU and VM mappings use the segment
/// identified by the descriptor. Return the segment base.
fn sys_segattach(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 5) else {
        return err(proc, "segattach: bad argument block");
    };
    // attr is an int — 32-bit in Plan 9 C, so its slot's upper half is
    // 6c garbage and is masked; class and va are pointers, and len and
    // fd are usize and isize — full slots (the five-argument ABI).
    let (attr, class_va, va, len) =
        (args[0] & 0xffff_ffff, args[1], args[2] as usize, args[3] as usize);
    let fd = args[4] as i64;
    let class_name = match copy_user_str(proc, class_va, 32) {
        Ok(name) => name,
        Err(msg) => return err(proc, msg),
    };
    let Some(class) = Class::from_name(&class_name) else {
        return err(proc, AttachError::BadArg.message());
    };
    // The anonymous classes take no descriptor: a caller built for the
    // four-argument ABI leaves stack garbage in the fifth slot and is
    // refused here rather than read as one.
    let ring_id = if matches!(class, Class::Ring | Class::Gpu | Class::Vm) {
        if fd < 0 {
            return err(proc, AttachError::BadArg.message());
        }
        let Some(chan) = proc.fd_op_ref(fd as u64) else {
            return err(proc, "segattach: bad file-backed descriptor");
        };
        // The blob fd must name the same context the class names: a
        // `<ctx>/blob` chan's qid packs its context, so another context's
        // blob is not mappable through this fd.
        let blob_fd_ctx = (chan.dev == port::dat::DEV_GPU
            && port::devgpu::qid_node(chan.qid.path) == port::devgpu::NODE_BLOB)
            .then(|| port::devgpu::qid_ctx(chan.qid.path));
        // The `vm` class's fd must be that VM's `<id>/mem` node.
        let vm_fd_mem = chan.dev == port::dat::DEV_VM
            && port::devvm::qid_node(chan.qid.path) == port::devvm::NODE_MEM;
        let chan_id = chan.ring_segment();
        proc.fd_op_done(fd as u64, chan);
        // `gpu-blob-<ctx>-<slot>` names the context's blob by identity; a
        // bare `gpu` falls back to the fd's last allocation.
        let id = if class == Class::Gpu {
            match port::attach::gpu_blob_class(&class_name) {
                Some((ctx, slot)) if blob_fd_ctx == Some(ctx) => {
                    port::devgpu::blob_segment(ctx, slot)
                }
                Some(_) => None,
                None => chan_id,
            }
        } else if class == Class::Vm {
            vm_fd_mem.then_some(chan_id).flatten()
        } else {
            chan_id
        };
        let Some(id) = id else {
            return err(proc, "segattach: descriptor names no file-backed segment");
        };
        if !port::attach::ring_alive(id) {
            return err(proc, "segattach: segment is gone");
        }
        Some(id)
    } else {
        if fd != -1 {
            return err(proc, AttachError::BadArg.message());
        }
        None
    };
    // A member's attach is a join (`proc::FAMILY_JOINS`): the gate is held
    // over the test and the push — no arm moves the family's breaks
    // between them, so the test's break is the one the arm left.  A
    // process outside every family takes none.
    let _join = proc.rfmem_family.is_some().then(proc::rfmem_join_enter);
    // Borrow the ranges for validation before mutating the process below.
    let attempted = proc.segments.as_ref().map(|segments| {
        attach(&segments.image_ranges(), &segments.attached, class, attr, va, len, exec::USTOP)
    });
    let Some(attempted) = attempted else {
        return err(proc, "segattach: no segments (pre-exec)");
    };
    match attempted {
        Ok(mut segment) => {
            // A shared class is one segment object with one page map
            // (plan 09-05b): the list's entry carries its handle.  A ring
            // class already has its file-backed segment from the fd.
            if let Some(id) = ring_id {
                segment.segment = Some(id);
            } else if segment.shared {
                match crate::sharedseg::attach() {
                    Ok(id) => segment.segment = Some(id),
                    Err(msg) => return err(proc, msg),
                }
            }
            // The list is the one just tested: the segment goes on it, under
            // PROC_TABLE (`sharedseg::push_attached` says why).
            crate::sharedseg::push_attached(proc, segment);
            segment.base as u64
        }
        Err(reason) => err(proc, reason.message()),
    }
}

/// SEGDETACH(31): addr (segattach(2)).  The attached segment containing
/// `addr` goes with its pages; the initial stack is no attached segment
/// and cannot be named.  Only the calling process's own segment goes: a
/// fork's copy is its own, a `shared` segment's sharers keep theirs (the
/// RFMEM pivot frees a frame at its last sharer).
fn sys_segdetach(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "segdetach: bad argument block");
    };
    let addr = args[0] as usize;
    let at = proc
        .segments
        .as_ref()
        .and_then(|segments| segments.attached.iter().position(|segment| segment.contains(addr)));
    match at {
        Some(at) => {
            // The list is the one just searched: the segment comes off it,
            // under PROC_TABLE (`sharedseg::remove_attached` says why).
            let segment = crate::sharedseg::remove_attached(proc, at);
            proc.release_pages(segment.base, segment.top);
            // A shared segment's other holders keep it; the last handle's
            // release frees it.
            if let Some(id) = segment.segment {
                crate::sharedseg::release(id);
            }
            0
        }
        None => err(proc, AttachError::BadArg.message()),
    }
}

/// SEGFREE(32): va, len (segattach(2)).  The frames of the page-aligned
/// span `[va, va+len)` inside the segment `va` lies in are released;
/// the range stays valid and fills with zeros at the next touch.  Every
/// zero-filled segment serves — an attached one, bss, the stack, the
/// Tos, and the zero pages of a writable load — since their
/// pages are all demand-zero; a span meeting a page of an image-backed
/// kind, or leaving its segment, is refused.
fn sys_segfree(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "segfree: bad argument block");
    };
    // va is a pointer and len a usize: both full slots (the
    // five-argument ABI's 64-bit length, symmetric with segattach's).
    let (va, len) = (args[0] as usize, args[1] as usize);
    let Some(segments) = proc.segments.as_ref() else {
        return err(proc, "segfree: no segments (pre-exec)");
    };
    let zeroed = [&segments.heap, &segments.stack, &segments.tos]
        .iter()
        .find(|range| range.0.contains(&va))
        .map(|range| {
            (
                port::attach::round_down_page(range.0.start),
                port::attach::round_up_page(range.0.end),
            )
        })
        .or_else(|| segments.image.zero_span(va));
    let Some((base, top)) =
        segments.attached_at(va).map(|segment| (segment.base, segment.top)).or(zeroed)
    else {
        return err(proc, AttachError::BadArg.message());
    };
    let span = match port::attach::span_within(base, top, va, len) {
        Ok(span) => span,
        Err(reason) => return err(proc, reason.message()),
    };
    let mut page = span.0.start;
    while page < span.0.end {
        if crate::maplog::lookup_mapping(&proc.mapping_log, page).is_some_and(|rec| {
            !matches!(
                rec.kind,
                SegKind::Bss
                    | SegKind::Stack
                    | SegKind::Tos
                    | SegKind::Attached
                    | SegKind::AttachedReadOnly
            )
        }) {
            return err(proc, AttachError::BadArg.message());
        }
        page += port::mem::PAGE_SIZE_4K;
    }
    // A shared segment's span is freed for every holder.
    match segments.attached_at(va).and_then(|segment| segment.segment) {
        Some(id) => match crate::sharedseg::free_span(id, base, span.0.start, span.0.end) {
            Ok(_) => 0,
            Err(msg) => err(proc, msg),
        },
        None => {
            proc.release_pages(span.0.start, span.0.end);
            0
        }
    }
}

/// NSEC(53): NO arguments (the amd64 stub emits no arg0 spill — a
/// generic SP+8 read would consume the return-address slot, Pitfall
/// 5).  Return the epoch-nanosecond clock, or the loud no-RTC error —
/// which a boot whose RTC gave no time still answers.
fn sys_nsec(_frame: &mut Ureg, proc: &mut Proc) -> u64 {
    match nsec_now() {
        Some(ns) => ns,
        None => err(proc, "nsec: no RTC"),
    }
}

/// NSEC's clock source seam (the aarch64 platform::rtc role): the RTC's
/// epoch anchored to the TSC at boot (platform/q35/rtc.rs).
pub(crate) fn nsec_now() -> Option<u64> {
    #[cfg(test)]
    {
        let v = tests::TEST_NSEC.load(core::sync::atomic::Ordering::Relaxed);
        if v != u64::MAX {
            return Some(v);
        }
        None
    }
    #[cfg(not(test))]
    {
        crate::platform::q35::rtc::nsec_epoch()
    }
}

/// RENDEZVOUS(34): tag, value — the user rendezvous.  Found: the
/// sleeper is handed OUR value and readied, and we return the SLEEPER's
/// stored value.  Absent: we park and block; on wake we return the
/// value the waker left.  Both args are full-width pointers.
fn sys_rendezvous(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "rendezvous: bad argument block");
    };
    let (tag, value) = (args[0], args[1]);
    proc.rendez_wait_tag = Some(tag);
    let rgrp = proc.rgrp.clone();
    let sleeper = {
        let node = LockNode::new();
        let mut g = rgrp.lock(&node);
        match g.take_sleeper(tag) {
            Some(s) => Some(s),
            None => {
                g.park(tag, value, proc.pid);
                None
            }
        }
    };
    match sleeper {
        Some(s) => {
            proc.rendez_wait_tag = None;
            proc::rendez_wake(s.pid, value);
            s.value
        }
        None => {
            // The first caller sleeps until a peer takes the entry.
            // The sched wake is pid-keyed and FLAT — a STALE waiter-set
            // registration could ready a parked proc with NO peer
            // pairing, so the wake is re-checked: our entry still
            // present = the wake was spurious (re-block); entry gone =
            // a peer consumed it in the same serialized syscall window.
            // A note withdraws the parked entry and interrupts the wait.
            loop {
                port::smp::prepare_block();
                let paired = {
                    let node = LockNode::new();
                    !rgrp.lock(&node).is_parked(proc.pid)
                };
                if paired {
                    break;
                }
                if !proc.note_queue.is_empty() {
                    let node = LockNode::new();
                    rgrp.lock(&node).remove_pid(proc.pid);
                    proc.rendez_wait_tag = None;
                    return err(proc, "rendezvous: interrupted");
                }
                proc::sched();
            }
            proc.rendez_wait_tag = None;
            proc.rendval
        }
    }
}

/// EXITS(8): copy the optional message (nil = empty), free the proc's
/// user pages + PML4 + kstack, mark Moribund, print the exit line,
/// post the wait record to the parent, then hand off to the scheduler;
/// when no non-Moribund proc remains, print the all-exited marker and
/// park in the clean halt.  Diverges: never returns to the exited
/// image.  (The libc stub's TEXT name is `_exits`; the NUMBER is
/// unchanged — ABI.md's frozen quirk.)
fn sys_exits(frame: &mut Ureg, proc: &mut Proc) -> u64 {
    let msg_va = match sargs(frame, proc, 1) {
        Some(args) => args[0],
        None => 0, // exits never fails — a bad arg block exits msgless
    };
    // Copy the message BEFORE freeing anything (it lives in user
    // memory).  exits(nil) carries a zero pointer; an invalid string is
    // not an error either — exits must never be wedged by its own
    // diagnostics.  17-02 (the #44 fix): the copy lands in a STACK
    // buffer and the Vec dies HERE — exit_tail diverges on this proc's
    // dead kstack, so a heap Vec held in this frame would ride it
    // forever (the churn gate measured the class).
    let msg_vec = if msg_va == 0 {
        Vec::new()
    } else {
        copy_user_str(proc, msg_va, ERRMAX).unwrap_or_default()
    };
    let mut sbuf = [0u8; ERRMAX];
    let n = msg_vec.len().min(ERRMAX);
    sbuf[..n].copy_from_slice(&msg_vec[..n]);
    drop(msg_vec);
    exit_tail(proc, &sbuf[..n]);
}

/// The shared exit tail: sys_exits's user-message path and the note
/// machinery's kernel-message kills (the no-handler kill, NOTED's
/// NDFLT, the post-free exec kill) converge here.  Frees the user
/// mappings, marks Moribund, prints the exit line, posts + wakes the
/// parent, DEFERS the PML4/kstack frees to this CPU's sched loop
/// (`defer_root_kstack_reap`, 05-24 — the handler still runs on that
/// kstack, and a sibling CPU's allocator would recycle the pages
/// mid-exit otherwise), then the all-exited halt or the
/// sched-loop hand-off.  Diverges.
///
/// The FIRST step is the fd-group sweep (the donor pexit's closefgrp):
/// the group is DETACHED, and only when this proc was the LAST sharer
/// are its occupied slots drained and close-dispatched.
pub(crate) fn exit_tail(proc: &mut Proc, msg: &[u8]) -> ! {
    // The fd-group sweep (proc::release_fd_group: the last sharer drains
    // one chan at a time — 19-10 cont 6).  17-02 (the #44 fix):
    // exit_tail DIVERGES (park / sched_from_moribund), so every local
    // still live at the tail rides the dead kstack forever — the churn
    // gate measured the detached fd group's Arc as ~8 KiB leaked PER
    // EXIT.  The sweep is a RETURNING helper, so the detached reference
    // drops there, before any divergence.
    proc::release_fd_group(&mut proc.fd_group, proc::empty_fdgroup(), port::namec::close_chan);
    proc::rendez_remove(proc);
    // The shared segments this proc held a handle on: released once its
    // own mappings have gone.
    let shared: Vec<_> = proc
        .segments
        .iter()
        .flat_map(|segments| segments.attached.iter())
        .filter_map(|segment| segment.segment)
        .collect();
    proc.free_user_mappings();
    for id in shared {
        crate::sharedseg::release(id);
    }
    // Drop the husk's remaining heap payloads (its slot goes back at the
    // deferred reap — the exit sweep, plan 09-02): the argv/wait/note
    // queues AND — 17-02's #44 fix — the group handles + slash/dot chans
    // (the donor pexit's closepgrp/closergrp/slash+dot cclose re-keyed as
    // singleton swaps; a last sharer's group dies with the old Arc's drop).
    proc.argv = Vec::new();
    proc.wait_records = VecDeque::new();
    proc.note_queue = VecDeque::new();
    proc::sweep_husk_payloads(proc);
    proc.state = ProcState::Moribund;
    port::principal::exit(proc.pid);
    let pid = proc.pid;
    if crate::debugflags::proc_trace() {
        println!("process {pid} exited: \"{}\"", core::str::from_utf8(msg).unwrap_or("<bad utf8>"));
    }
    // Sample after releasing the process payloads so the churn gate measures
    // retained heap usage rather than the dying process's live allocations.
    #[cfg(dev_churn)]
    {
        let (used, total) = crate::allocator::heap_stats();
        println!("churngate: heap exit {used} {total}");
    }
    // Post the wait record to the parent and wake it BEFORE the final
    // frees.
    if !proc.nowait {
        proc::post_wait_record(proc.parent, pid, msg);
    }
    // And whoever waits for this exit through `#p/<pid>/ctl`'s `waitstop`
    // — a thread's joiner, whatever ended the thread.
    proc::wake_exit_waiter(proc.table_slot, pid);
    // Last frees — the PML4, the kstack pages, and their tables — are
    // DEFERRED to this CPU's sched loop (defer_root_kstack_reap, 05-24,
    // the aarch64 05-22 port): the handler is STILL running on the
    // kstack and CR3 still names the PML4, and under a second CPU the
    // old single-CPU invariant ("nothing allocates until the hand-off")
    // is gone — a sibling CPU reallocates a just-freed kstack page and
    // writes it while this CPU still runs on it up to the hand-off
    // swtch below (the aarch64 exit-mid-free corruption class).
    proc.defer_root_kstack_reap();

    if !proc::any_active_procs() {
        println!("all user processes exited");
        // Clean halt: park with IRQs masked — a wedge-free stop.
        crate::trap::park_forever();
    }
    // The sched loop picks the next Ready proc.  Diverges.
    proc::sched_from_moribund();
}

/// Note delivery at the return-to-ring-3 boundary.  Called on every
/// return to ring 3 — after syscall dispatch AND after a handled IRQ —
/// with the frame the return path is about to restore.  Pops the
/// current proc's pending note and redirects the frame into the
/// notify()-installed handler, donor notify() verbatim re-keyed (9k
/// k10/syscall.c:182-192): the handler's Ureg* arg0 rides ureg->bp
/// (RARG — ABI.md's note-delivery convention), and the pushed Ureg
/// copy is the whole 184-byte frame.
///
/// The donor okaddr port: the WHOLE write window is validated
/// user-writable BEFORE any write and its pages are forced resident;
/// an unwritable/misaligned target kills the process loudly — never a
/// partial write, never a kernel write to a bad user VA.  No handler
/// installed -> print the note + kill via the exits path.
///
/// In-handler guard (the donor donotify `up->notified` check): a
/// second note is NOT delivered while a handler is running; the note
/// stays queued, noted() clears `notified` and the next boundary
/// retries.  After noted(NSAVE) notes are enabled again inside the
/// trampoline, so a note may nest: the word just below each saved Ureg
/// holds the previous saved-Ureg VA (the donor notify's
/// `*(Ureg**)(nureg-BY2WD) = up->noteureg`), and NOTED pops back
/// through it.
///
/// Two boundaries call it: the SYSCALL return (entry()) and the
/// interrupt return to ring 3 (trap.rs's trap()), so a note posted while
/// the proc computes in ring 3 — an alarm, a DEL — interrupts it at the
/// next interrupt instead of waiting for its next syscall.
pub(crate) fn deliver_notes(frame: &mut Ureg) {
    let Some(mut proc) = proc::current() else {
        return;
    };
    // A `kill` ctl is the donor's Proc_exitme: no handler sees it.
    if proc.killed {
        exit_tail(&mut proc, b"sys: killed");
    }
    // Leave the note queued while a handler is active.
    if proc.notified {
        return;
    }
    let Some(note) = proc.note_queue.pop_front() else { return };
    proc.last_note = note.buf;
    proc.last_note_len = note.len;
    let buf = note.buf; // owned NUL-padded copy
    let msg = &buf[..note.len];

    let Some(handler) = proc.notify_handler else {
        println!("note: pid {} has no notify handler", proc.pid);
        exit_tail(&mut proc, msg);
    };

    // The handler must be a byte of executable text NOW, not just when
    // notify(2) stored it: a stale or forged PC never becomes a user
    // return address (PROC-04).
    let in_text = proc.segments.as_ref().is_some_and(|s| s.image.is_exec(handler as usize));
    let stacks = proc
        .segments
        .as_ref()
        .map(proc::notes::StackSet::of)
        .unwrap_or_else(proc::notes::StackSet::empty);
    // The donor stack construction, in checked arithmetic and validated
    // WHOLE before any write: sp = ureg->sp - 256 (debug preserve) -
    // sizeof(Ureg), aligned ~7; then the note text and the three arg-home
    // slots below it.  [final_sp, sp) must lie in ONE writable stack —
    // never a guard, the Tos page, the heap, text, or an unmapped or
    // kernel address.
    let plan = match proc::notes::plan_delivery(
        frame.sp,
        proc::notes::FRAME_SIZE,
        proc::ERRMAX as u64,
        in_text,
        &stacks,
    ) {
        Ok(plan) => plan,
        Err(why) => {
            println!("note: pid {} refused: {}", proc.pid, why.message());
            exit_tail(&mut proc, why.message().as_bytes());
        }
    };
    // Only now force the plan's stack pages resident; a failure is the
    // same refusal (never a kernel write into an unmapped page).
    if let Err(fault) = proc.ensure_stack_resident(plan.final_sp as usize, plan.window_end as usize)
    {
        println!("note: pid {} refused: {} ({fault})", proc.pid, proc::notes::BAD_STACK);
        exit_tail(&mut proc, proc::notes::BAD_STACK.as_bytes());
    }

    let proc::notes::NoteFrame { final_sp, nureg, msg_va, window_end, stack } = plan;
    // The user-memory writes ride a single usermem window over
    // [final_sp, window_end).
    let prev_ureg = proc.note_ureg;
    let mut window = crate::usermem::UserSliceMut::new(&mut *proc, final_sp, window_end - final_sp)
        .expect("note window validated + resident above");
    let w = window.as_slice_mut();
    let nureg_off = (nureg - final_sp) as usize;
    frame.copy_to_saved(&mut w[nureg_off..nureg_off + UREG_SIZE]);
    let msg_off = (msg_va - final_sp) as usize;
    w[msg_off..msg_off + proc::ERRMAX].copy_from_slice(&buf);
    // The arg homes: [sp+8] = nureg (arg0), [sp+16] = &msg (arg1).
    window.write_u64(8, nureg);
    window.write_u64(16, msg_va);
    // The chain word just below the saved Ureg (between it and the note
    // bytes): the previous saved Ureg, popped by NOTED NCONT/NRSTR.
    window.write_u64((nureg - 8 - final_sp) as usize, prev_ureg);
    // The donor's redirect: arg0 through ureg->bp (RARG — the 6c
    // first-arg register), the handler as the resume ip, the shrunk
    // sp.
    frame.bp = nureg;
    frame.sp = final_sp;
    frame.pc = handler;
    // The donor's up->noteureg: NOTED's restore source, with its exact
    // writable stack band for NOTED's membership check.
    proc.note_ureg = nureg;
    proc.note_stack = Some(stack);
    proc.notified = true;
    // ... and the donor's fpunotify: record the interrupted code's
    // FPU/SSE/AVX state (all 832 bytes — MEM-18); the handler runs on a
    // copy of it (the live registers stay as they are) and NOTED gives
    // this one back.
    proc.note_fpsave = crate::fpu::snapshot(&proc.fpsave);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::{ProcGuard, SegKind};
    use alloc::vec::Vec;
    use port::mem::{PAGE_SIZE_4K, VirtRange};

    /// The test clock hook (nsec's seam — u64::MAX = unset).
    pub(crate) static TEST_NSEC: core::sync::atomic::AtomicU64 =
        core::sync::atomic::AtomicU64::new(u64::MAX);

    /// A seekable request walks in MAX_IO_PIN windows: devsd's one-call
    /// bound still clips 3 MiB to 2 MiB (each window pins at most 64
    /// pages), a short window ends the walk with what moved, and an error
    /// after progress is that short count — never a lost partial.  A
    /// streaming device keeps the single window.
    #[test]
    fn io_windows_keep_the_one_call_bound_and_a_short_count() {
        const MIB: u64 = 1024 * 1024;
        let mut calls = Vec::new();
        let full = io_windows(port::devsd::SDMAXIO as u64, |at, want| {
            calls.push((at, want));
            Ok(want as usize)
        })
        .expect("a full walk");
        assert_eq!(full as usize, port::devsd::SDMAXIO);
        assert_eq!(calls.len(), port::devsd::SDMAXIO / MAX_IO_PIN as usize);
        for (i, &(at, want)) in calls.iter().enumerate() {
            assert_eq!(at, i as u64 * MAX_IO_PIN);
            assert_eq!(want, MAX_IO_PIN);
        }

        // sdtest's W4: 3 MiB asked, devsd's one-call bound moves 2 MiB.
        assert_eq!(seekable_limit(DEV_SD, 3 * MIB), Some(2 * MIB));
        assert_eq!(seekable_limit(DEV_ROOT, 3 * MIB), Some(3 * MIB));
        assert_eq!(seekable_limit(port::dat::DEV_IP, 3 * MIB), None);

        // A short window is a short count; EOF after a full one keeps it.
        let mut first = true;
        let short = io_windows(2 * MAX_IO_PIN, |_, want| {
            if first {
                first = false;
                Ok(want as usize)
            } else {
                Ok(want as usize - 7)
            }
        })
        .expect("a short read is not an error");
        assert_eq!(short, 2 * MAX_IO_PIN - 7);
        assert_eq!(io_windows(MAX_IO_PIN, |_, _| Ok(0)).unwrap(), 0, "EOF");

        // A first-window error is the call's; a later one is the count.
        assert_eq!(io_windows(MAX_IO_PIN, |_, _| Err("no")), Err("no"));
        let mut first = true;
        let partial = io_windows(2 * MAX_IO_PIN, |_, want| {
            if first {
                first = false;
                Ok(want as usize)
            } else {
                Err("devsd: i/o error")
            }
        })
        .expect("a partial write is a short count");
        assert_eq!(partial, MAX_IO_PIN);
    }

    /// NOTED's decision table (plan_noted): NSAVE restarts on the
    /// handler's stack and keeps the saved Ureg; NCONT/NRSTR resume at the
    /// saved sp and pop the chain; outside a handler only NRSTR is legal;
    /// a misaligned sp or a pc outside text is refused; and the saved
    /// Ureg and the resume target must rest in the delivery's stack.
    #[test]
    fn noted_plan_follows_the_donor_rules() {
        const NUREG: u64 = 0x3_f000;
        const CHAIN: u64 = 0x3_f800;
        const SAVED_SP: u64 = 0x3_fff0;
        const STACK: crate::proc::notes::StackRange =
            crate::proc::notes::StackRange::new(0x3_0000, 0x4_0000);
        assert_eq!(
            plan_noted(NSAVE, true, NUREG, CHAIN, SAVED_SP, true, STACK),
            Ok(NotedPlan {
                resume_sp: NUREG - 4 * 8 - ERRMAX as u64,
                nsave_arg: Some(NUREG),
                note_ureg: NUREG
            })
        );
        for action in [NCONT, NRSTR] {
            assert_eq!(
                plan_noted(action, true, NUREG, CHAIN, SAVED_SP, true, STACK),
                Ok(NotedPlan { resume_sp: SAVED_SP, nsave_arg: None, note_ureg: CHAIN })
            );
        }
        assert!(
            plan_noted(NRSTR, false, NUREG, CHAIN, SAVED_SP, true, STACK).is_ok(),
            "NRSTR after NSAVE"
        );
        assert_eq!(
            plan_noted(NCONT, false, NUREG, CHAIN, SAVED_SP, true, STACK),
            Err("noted: not notified")
        );
        assert_eq!(
            plan_noted(NSAVE, false, NUREG, CHAIN, SAVED_SP, true, STACK),
            Err("noted: not notified")
        );
        assert_eq!(
            plan_noted(NRSTR, false, 0, CHAIN, SAVED_SP, true, STACK),
            Err("noted: not notified")
        );
        assert_eq!(
            plan_noted(NCONT, true, NUREG, CHAIN, SAVED_SP + 4, true, STACK),
            Err("noted: bad resume frame")
        );
        assert_eq!(
            plan_noted(NSAVE, true, NUREG, CHAIN, SAVED_SP, false, STACK),
            Err("noted: bad resume frame")
        );
        // A tampered note_ureg off the delivery stack is refused before
        // the kernel reads it.
        assert_eq!(
            plan_noted(NCONT, true, 0x2000_1000, CHAIN, SAVED_SP, true, STACK),
            Err("noted: bad note stack")
        );
        assert_eq!(
            plan_noted(NRSTR, false, 0x2000_1000, CHAIN, SAVED_SP, true, STACK),
            Err("noted: bad note stack")
        );
        // A handler-written sp off the stack is refused too.
        assert_eq!(
            plan_noted(NCONT, true, NUREG, CHAIN, 0x2000_1000, true, STACK),
            Err("noted: bad resume frame")
        );
    }

    /// NSAVE then NRSTR through the real NOTED path on a mock user stack:
    /// the trampoline frame (pc = the retargeted saved pc, sp = the
    /// handler's sp, bp = [sp+8] = the saved Ureg, [sp] = 0), notes
    /// enabled again with the saved Ureg kept, the interrupted FP state
    /// back at NSAVE; then NRSTR (legal while not notified) resumes at the
    /// saved sp, pops the chain word and leaves the FP state alone.  Both
    /// report a restored context, so entry() leaves through IRETQ.
    #[test]
    fn noted_nsave_then_nrstr_runs_the_trampoline_and_returns() {
        let mut guard = crate::proc::new_user_proc("tnsave").expect("construction succeeds");
        let mem: &'static mut [u64; 256] =
            alloc::boxed::Box::leak(alloc::boxed::Box::new([0u64; 256]));
        let base = mem.as_ptr() as usize;
        let len = core::mem::size_of_val(mem);
        let text = VirtRange::with_len(0x20_0000, 0x1_0000);
        guard.segments = Some(crate::proc::aout_shaped(
            // text, data, bss, the stack window, the Tos.
            text,
            VirtRange::with_len(0x1000_0000, 0),
            VirtRange::with_len(0x1000_0000, 0),
            VirtRange::with_end(base, base + len),
            VirtRange::with_len(0x1000_0000, 0),
        ));
        let mut page = base & !(PAGE_SIZE_4K - 1);
        while page < base + len {
            guard.mapping_log.insert(crate::proc::MappingRecord::at(page, page, SegKind::Stack)).expect("a mock stack record");
            page += PAGE_SIZE_4K;
        }
        fn bytes(m: &mut [u64; 256]) -> &mut [u8] {
            // SAFETY: the u64 array viewed as its 2048 bytes (same storage).
            unsafe { core::slice::from_raw_parts_mut(m.as_mut_ptr() as *mut u8, 2048) }
        }
        let nureg = (base + 1024) as u64;
        let saved_sp = (base + 1800) as u64;
        let saved_pc = 0x20_0013u64; // an odd text address: no alignment rule on x86
        let chain = 0x7777_0000u64;
        let mut saved = Ureg::zeroed();
        saved.sp = saved_sp;
        saved.pc = saved_pc;
        saved.ax = 0x1234;
        saved.copy_to_saved(&mut bytes(mem)[1024..1024 + UREG_SIZE]);
        bytes(mem)[1016..1024].copy_from_slice(&chain.to_le_bytes());
        let mut interrupted = crate::fpu::FpState::DEFAULT;
        interrupted.set_mxcsr(0x1f80 | (2 << 13));
        guard.note_ureg = nureg;
        guard.note_stack = Some(crate::proc::notes::StackRange::new(
            base as u64,
            (base + len) as u64,
        ));
        guard.notified = true;
        guard.note_fpsave = interrupted;

        // noted(NSAVE): the arg block at frame.sp+8.
        fn noted(guard: &mut ProcGuard, mem: &mut [u64; 256], action: u64) -> (bool, Ureg) {
            let mut frame = Ureg::zeroed();
            frame.bp = NOTED;
            frame.sp = mem.as_ptr() as u64 + 64;
            mem[(64 + 8) / 8] = action;
            let restored = dispatch_proc(NOTED, &mut frame, guard);
            (restored, frame)
        }
        let (restored, frame) = noted(&mut guard, mem, NSAVE);
        assert!(restored, "NSAVE restores a context: entry() must leave through IRETQ");
        let tramp_sp = nureg - 4 * 8 - ERRMAX as u64;
        assert_eq!((frame.pc, frame.sp, frame.bp, frame.ax), (saved_pc, tramp_sp, nureg, 0x1234));
        let off = (tramp_sp as usize - base) / 8;
        assert_eq!((mem[off], mem[off + 1]), (0, nureg), "[sp] = 0, [sp+8] = the saved Ureg");
        assert!(!guard.notified, "NSAVE enables notes again");
        assert_eq!(guard.note_ureg, nureg, "NSAVE keeps the saved Ureg for NRSTR");
        assert_eq!(guard.fpsave, interrupted, "NSAVE gives back the interrupted FP state");

        // noted(NRSTR), legal while not notified.
        let mut later = crate::fpu::FpState::DEFAULT;
        later.set_mxcsr(0x1f80 | (3 << 13));
        guard.fpsave = later;
        let (restored, frame) = noted(&mut guard, mem, NRSTR);
        assert!(restored);
        assert_eq!((frame.pc, frame.sp, frame.ax), (saved_pc, saved_sp, 0x1234));
        assert_eq!(guard.note_ureg, chain, "NRSTR pops the chain word");
        assert_eq!(guard.fpsave, later, "an NRSTR outside a handler leaves the FP state alone");

        // noted(NCONT) outside a handler is refused (frame.ax = -1).
        let (restored, frame) = noted(&mut guard, mem, NCONT);
        assert!(!restored);
        assert_eq!(frame.ax, u64::MAX);
    }

    /// A table-resident proc whose "user stack" is a REAL leaked host
    /// buffer: the segments' stack range IS the buffer's address range
    /// (so the usermem constructors' raw materializations genuinely hit
    /// these bytes), and the mapping_log covers the page so
    /// ensure_user_resident never page-ins (the 14-03 mock doctrine on
    /// a real Proc — no live CR3, no Mach).
    struct MockStack {
        guard: ProcGuard,
        buf: &'static mut [u8; 256],
    }

    impl MockStack {
        fn new(name: &'static str) -> MockStack {
            let mut guard = crate::proc::new_user_proc(name).expect("construction succeeds");
            let buf: &'static mut [u8; 256] =
                alloc::boxed::Box::leak(alloc::boxed::Box::new([0u8; 256]));
            let base = buf.as_ptr() as usize;
            let empty = || VirtRange::with_len(0x1000_0000, 0);
            guard.segments = Some(crate::proc::aout_shaped(
                // text, data, bss, the stack window, the Tos.
                empty(),
                empty(),
                empty(),
                VirtRange::with_end(base, base + buf.len()),
                empty(),
            ));
            guard
                .mapping_log
                .insert(crate::proc::MappingRecord::at(base & !(PAGE_SIZE_4K - 1), base, SegKind::Stack))
                .expect("a mock stack record");
            MockStack { guard, buf }
        }

        /// The buffer's base VA (the mock's "user" address).
        fn base(&self) -> u64 {
            self.buf.as_ptr() as u64
        }

        /// Write a u64 slot at byte offset `off` in the mock stack.
        fn put(&mut self, off: usize, v: u64) {
            self.buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
        }

        fn proc(&mut self) -> &mut crate::proc::Proc {
            &mut self.guard
        }
    }

    /// NOTIFY(28) records a handler at ANY byte address inside text: x86
    /// code has no alignment rule and 6l places functions at odd
    /// addresses (the amd64 fpprobe's handler was refused by the old
    /// word-alignment check, so its notes killed it).  Outside text is
    /// still refused — in a read-only page of the image among the rest
    /// (the table says what executes).
    #[test]
    fn notify_accepts_a_handler_at_an_odd_text_address() {
        let mut mock = MockStack::new("tnotify");
        mock.proc().segments.as_mut().unwrap().image = port::image::Image::new(
            &[
                crate::proc::image_seg(0x20_0000, 0x1_0000, 0, 0x1_0000, true, false),
                crate::proc::image_seg(0x40_0000, 0x1000, 0x1_0000, 0x1000, false, false),
            ],
            0x20_0000,
            0x1_1000,
            usize::MAX,
        )
        .unwrap();
        for (handler, want) in [(0x20_0001u64, Some(0x20_0001u64)), (0x20_0f13, Some(0x20_0f13))] {
            let mut frame = Ureg::zeroed();
            frame.bp = NOTIFY;
            frame.sp = mock.base();
            mock.put(8, handler);
            dispatch_proc(frame.bp, &mut frame, mock.proc());
            assert_eq!(frame.ax, 0, "notify({handler:#x}) failed");
            assert_eq!(mock.proc().notify_handler, want);
        }
        let mut frame = Ureg::zeroed();
        frame.bp = NOTIFY;
        frame.sp = mock.base();
        mock.put(8, 0x40_0001);
        dispatch_proc(frame.bp, &mut frame, mock.proc());
        assert_eq!(frame.ax, u64::MAX, "a handler in a page that does not execute is refused");
    }

    /// NOTED refuses a saved-Ureg VA the delivery did not put on the
    /// stack: the kernel never reads the tampered address and the process
    /// gets -1 back (PROC-04).
    #[test]
    fn noted_refuses_a_tampered_saved_ureg_off_the_stack() {
        let mut mock = MockStack::new("tnotedbad");
        let base = mock.base();
        let len = mock.buf.len() as u64;
        mock.proc().note_stack =
            Some(crate::proc::notes::StackRange::new(base, base + len));
        mock.proc().notified = true;
        // A leaked heap buffer, a valid VA of the process's memory but not
        // its stack: the saved Ureg must not be read from there.
        let heap: &'static mut [u8; 256] =
            alloc::boxed::Box::leak(alloc::boxed::Box::new([0x5a; 256]));
        mock.proc().note_ureg = heap.as_ptr() as u64 + 128;
        let mut frame = Ureg::zeroed();
        frame.bp = NOTED;
        frame.sp = mock.base();
        mock.put(8, NCONT);
        let restored = dispatch_proc(NOTED, &mut frame, mock.proc());
        assert!(!restored, "a refused NOTED writes -1 back through frame.ax");
        assert_eq!(frame.ax, u64::MAX);
        assert!(heap.iter().all(|&byte| byte == 0x5a), "the tampered memory is untouched");
    }

    #[test]
    fn noted_sanitizes_tampered_data_selectors_in_saved_ureg() {
        let mut mock = MockStack::new("tnotedsels");
        let base = mock.base();
        let len = mock.buf.len() as u64;
        let first_page = (base as usize) & !(PAGE_SIZE_4K - 1);
        let last_page = ((base as usize) + (len as usize) - 1) & !(PAGE_SIZE_4K - 1);
        if last_page != first_page {
            mock.proc()
                .mapping_log
                .insert(crate::proc::MappingRecord::at(last_page, last_page, SegKind::Stack))
                .expect("second mock stack page");
        }
        mock.proc().segments.as_mut().unwrap().image = port::image::Image::new(
            &[crate::proc::image_seg(0x20_0000, 0x1000, 0, 0x1000, true, false)],
            0x20_0028,
            0x1000,
            usize::MAX,
        )
        .unwrap();
        mock.proc().note_stack =
            Some(crate::proc::notes::StackRange::new(base, base + len));
        mock.proc().notified = true;
        let nureg = base + 64;
        mock.proc().note_ureg = nureg;

        let mut saved = Ureg::zeroed();
        saved.pc = 0x20_0028;
        saved.sp = base + 32;
        saved.ds = 0xdead;
        saved.es = 0x0010;
        saved.fs = 0x0030;
        saved.gs = 0x0013;
        saved.cs = 0x0008;
        saved.ss = 0x0010;
        saved.flags = 3 << 12;
        mock.put(56, 0); // chain word at nureg - 8
        saved.copy_to_saved(&mut mock.buf[64..64 + UREG_SIZE]);

        let mut frame = Ureg::zeroed();
        frame.bp = NOTED;
        frame.sp = base;
        mock.put(8, NCONT);
        let restored = dispatch_proc(NOTED, &mut frame, mock.proc());
        assert!(restored);
        assert_eq!(frame.ds, crate::trap::USER_DATA_SEL);
        assert_eq!(frame.es, crate::trap::USER_DATA_SEL);
        assert_eq!(frame.fs, crate::trap::USER_DATA_SEL);
        assert_eq!(frame.gs, crate::trap::USER_DATA_SEL);
        assert_eq!(frame.cs, crate::trap::USER_TEXT_SEL as u64);
        assert_eq!(frame.ss, crate::trap::USER_DATA_SEL as u64);
        assert_eq!(frame.flags & (3 << 12), 0);
    }

    /// ERRSTR(41) routed from frame.bp: args materialize from SP+8
    /// UPWARD (never SP+0 — the poison qword proves the slot source),
    /// the result lands in the AX slot, and the errstr bytes land in
    /// the user buffer.
    #[test]
    fn dispatch_routes_args_from_sp8_upward_into_ax() {
        let mut mock = MockStack::new("t1");
        let mut frame = Ureg::zeroed();
        frame.bp = ERRSTR; // the wire number's slot
        frame.sp = mock.base();
        // SP+0: the return-address slot — POISON.  A generic reader
        // that started here would use 0xdead as the buffer pointer and
        // the call would fail with a bad-buffer error.
        mock.put(0, 0xdead);
        // SP+8: arg0 = the errstr buffer's VA (well inside the stack).
        mock.put(8, mock.base() + 64);
        // SP+16: arg1 = n.
        mock.put(16, 32);
        mock.proc().set_errstr("boom");
        dispatch_proc(frame.bp, &mut frame, mock.proc());
        // Result in the AX slot (byte 0 of the frame), nowhere else —
        // bp carries the number, unchanged.
        assert_eq!(frame.ax, 0);
        assert_eq!(frame.bp, ERRSTR);
        // The user buffer holds the errstr, NUL-terminated.
        assert_eq!(&mock.buf[64..69], b"boom\0");
    }

    /// The C string in a mock proc's errstr.
    fn errstr_of(proc: &crate::proc::Proc) -> &str {
        let e = &proc.errstr;
        let n = e.iter().position(|&b| b == 0).unwrap_or(crate::proc::ERRMAX);
        core::str::from_utf8(&e[..n]).expect("the kernel's own words")
    }

    /// ERRSTR swaps the caller's buffer with the saved message. Supplying an
    /// empty string consumes the previous error.
    #[test]
    fn errstr_swaps_the_users_words_for_the_kernels() {
        let mut mock = MockStack::new("terrstr");
        // One ERRSTR call: the buffer at 64, n its length; the wire result.
        let call = |mock: &mut MockStack, n: u64| -> u64 {
            let mut frame = Ureg::zeroed();
            frame.bp = ERRSTR;
            frame.sp = mock.base();
            mock.put(8, mock.base() + 64);
            mock.put(16, n);
            dispatch_proc(frame.bp, &mut frame, mock.proc());
            frame.ax
        };
        // The words swap both ways.
        mock.proc().set_errstr("the kernel's words");
        mock.buf[64..].fill(0);
        mock.buf[64..76].copy_from_slice(b"user's words");
        assert_eq!(call(&mut mock, 32), 0);
        assert_eq!(&mock.buf[64..83], b"the kernel's words\0");
        assert_eq!(errstr_of(mock.proc()), "user's words");
        // An empty buffer takes the kernel's words away (rerrstr's second
        // call, the std's `cvt`: both zero theirs first).
        mock.buf[64..].fill(0);
        assert_eq!(call(&mut mock, 32), 0);
        assert_eq!(&mock.buf[64..77], b"user's words\0");
        assert_eq!(errstr_of(mock.proc()), "");
        // Reading again with an empty buffer finds nothing.
        mock.buf[64..].fill(0);
        assert_eq!(call(&mut mock, 32), 0);
        assert_eq!(&mock.buf[64..66], &[0, 0]);
        assert_eq!(errstr_of(mock.proc()), "");
        // n bounds both ways: ERRMAX takes ERRMAX-1 bytes of the user's
        // text (the donor's `tmp[nbuf-1] = '\0'`), and a short buffer
        // takes n-1 of the kernel's.
        mock.buf[64..].fill(b'x');
        assert_eq!(call(&mut mock, 128), 0);
        assert_eq!(errstr_of(mock.proc()).len(), 127);
        assert!(mock.proc().errstr[..127].iter().all(|&b| b == b'x'));
        mock.buf[64..].fill(0);
        assert_eq!(call(&mut mock, 8), 0);
        assert_eq!(&mock.buf[64..72], b"xxxxxxx\0");
        assert_eq!(errstr_of(mock.proc()), "");
        // n of 0 is the donor's Ebadarg: -1, and those words.
        assert_eq!(call(&mut mock, 0), -1i64 as u64);
        assert_eq!(errstr_of(mock.proc()), "bad arg in system call");
    }

    /// Plan 13-01, deferred item 4: `namec`'s path-prefixed error words land
    /// verbatim in `proc.errstr` through `sys_open` (`err(proc, Words)`).
    #[test]
    fn open_miss_lands_namecs_path_and_device_words_in_errstr() {
        let mut mock = MockStack::new("topenw");
        let root = port::devcons::attach();
        mock.proc().slash = Some(root.dup());
        mock.proc().dot = Some(root);
        let path = b"#c/no-such/deeper\0";
        mock.buf[64..64 + path.len()].copy_from_slice(path);
        let mut frame = Ureg::zeroed();
        frame.bp = OPEN;
        frame.sp = mock.base();
        mock.put(8, mock.base() + 64);
        mock.put(16, 0);
        dispatch_proc(frame.bp, &mut frame, mock.proc());
        assert_eq!(frame.ax, -1i64 as u64);
        assert_eq!(errstr_of(mock.proc()), "'#c/no-such' devcons: name not found");
    }

    /// The arg-block window [sp, sp+8+8*arity) is validated BEFORE any
    /// slot is copied: a window that overflows the segment fails the
    /// whole call with the named bad-argument-block error.
    #[test]
    fn arg_block_window_validates_before_copy() {
        let mut mock = MockStack::new("t2");
        let mut frame = Ureg::zeroed();
        frame.bp = ERRSTR;
        // sp sits 8 bytes before the segment end: even a one-arg call
        // needs [sp, sp+24) — outside.  The handler must fail before
        // touching any slot.
        frame.sp = mock.base() + 256 - 8;
        mock.put(0, 0);
        mock.put(8, mock.base() + 64);
        mock.put(16, 8);
        dispatch_proc(frame.bp, &mut frame, mock.proc());
        assert_eq!(frame.ax, -1i64 as u64);
        let e = &mock.proc().errstr;
        let n = e.iter().position(|&b| b == 0).unwrap_or(crate::proc::ERRMAX);
        assert_eq!(
            core::str::from_utf8(&e[..n]).unwrap(),
            "errstr: bad argument block"
        );
    }

    /// A timed sleep ends only at its deadline or on a note: a wake
    /// with no note (a child's exit) is not an interruption (fpprobe's
    /// flags-nt).
    #[test]
    fn a_timed_sleep_ends_only_at_its_deadline_or_on_a_note() {
        use super::{SleepWake, sleep_wake};
        assert_eq!(sleep_wake(100, 100, false), SleepWake::Expired, "the deadline tick itself expires");
        assert_eq!(sleep_wake(150, 100, false), SleepWake::Expired);
        assert_eq!(sleep_wake(150, 100, true), SleepWake::Expired, "a note at or after the deadline does not fail the sleep");
        assert_eq!(sleep_wake(99, 100, false), SleepWake::TooEarly, "a wake with no note sleeps on");
        assert_eq!(sleep_wake(0, 100, false), SleepWake::TooEarly);
        assert_eq!(sleep_wake(99, 100, true), SleepWake::Noted, "a note before the deadline interrupts");
    }

    /// An unimplemented number (9 = _FSESSION, in-table None) is LOUD:
    /// the named unimplemented errstr plus -1 in the result slot —
    /// never a silent 0.
    #[test]
    fn unimplemented_number_is_loud() {
        let mut mock = MockStack::new("t3");
        let mut frame = Ureg::zeroed();
        frame.bp = 9; // _FSESSION — outside the measured set
        frame.sp = mock.base();
        dispatch_proc(frame.bp, &mut frame, mock.proc());
        assert_eq!(frame.ax, -1i64 as u64, "the wire result is -1");
        let e = &mock.proc().errstr;
        let n = e.iter().position(|&b| b == 0).unwrap_or(crate::proc::ERRMAX);
        assert_eq!(
            core::str::from_utf8(&e[..n]).unwrap(),
            "syscall not implemented"
        );
        assert_eq!(frame.bp, 9, "the number slot is not the result slot");
    }

    /// NSEC(53) is served from the frame with NO user-stack read: a
    /// seeded frame whose SP+0 would poison a generic reader still
    /// returns the clock — zero-arg register-return (Pitfall 5).
    #[test]
    fn nsec_reads_no_user_stack() {
        TEST_NSEC.store(1_700_000_000_123_456_789, core::sync::atomic::Ordering::Relaxed);
        let mut mock = MockStack::new("t4");
        let mut frame = Ureg::zeroed();
        frame.bp = NSEC;
        frame.sp = mock.base();
        mock.put(0, 0xdead_beef); // SP+0 poison — must never be read
        mock.put(8, 0xdead_beef);
        dispatch_proc(frame.bp, &mut frame, mock.proc());
        assert_eq!(frame.ax, 1_700_000_000_123_456_789u64);
        // The errstr side channel is untouched (no failed arg block).
        assert_eq!(mock.proc().errstr[0], 0);
    }

    // --- 19-03 (CPU-03): the WSTAT/FWSTAT/REMOVE DISPATCH pins ---

    /// The x86_64 tests' eve-gate seam (port's install_user_hooks_once
    /// is pub(crate)-private): a stub user-hook pair installed ONCE —
    /// no other test in this binary touches the user seam.
    static TEST_USER: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());
    fn install_user_hooks_once() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            port::devcons::set_user_hooks(port::devcons::UserHooks {
                current: || TEST_USER.lock().unwrap().clone(),
                set: |u| *TEST_USER.lock().unwrap() = u,
            });
        });
    }

    /// A well-formed stat(5) wire record (statcheck-clean): 41 fixed
    /// bytes + the four length-prefixed strings.
    fn stat_wire(name: &[u8]) -> Vec<u8> {
        let strs = [name, b"glenda", b"glenda", b"glenda"];
        let total = 41 + strs.iter().map(|s| 2 + s.len()).sum::<usize>();
        assert!(total >= 49);
        let mut b = Vec::new();
        b.extend_from_slice(&((total - 2) as u16).to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes()); // type
        b.extend_from_slice(&0u32.to_le_bytes()); // dev
        b.push(0); // qid.type
        b.extend_from_slice(&0u32.to_le_bytes()); // qid.vers
        b.extend_from_slice(&0u64.to_le_bytes()); // qid.path
        b.extend_from_slice(&0u32.to_le_bytes()); // mode
        b.extend_from_slice(&0u32.to_le_bytes()); // atime
        b.extend_from_slice(&0u32.to_le_bytes()); // mtime
        b.extend_from_slice(&0u64.to_le_bytes()); // length
        for s in strs {
            b.extend_from_slice(&(s.len() as u16).to_le_bytes());
            b.extend_from_slice(s);
        }
        b
    }

    /// Test 1 (the dispatch-table pin): each of the five CPU-03
    /// numbers carries a named handler — no None remains at those
    /// slots.
    #[test]
    fn cpu03_slots_carry_named_handlers() {
        for n in [REMOVE, WSTAT_, FWSTAT_, WSTAT, FWSTAT] {
            assert!(
                DISPATCH[n as usize].is_some(),
                "slot {n} must carry a named handler"
            );
        }
    }

    /// Keep unsupported syscall slots unassigned.
    #[test]
    fn other_loud_none_slots_stay_unarmed() {
        // 9 _FSESSION, 10 FAUTH, 33 SEGFLUSH, 36 _WAIT, 48 _MSPRINT?
        // — the loud-None class outside the CPU-03 five and the
        // segattach family.
        for n in [9u64, 10, 33, 36] {
            assert!(DISPATCH[n as usize].is_none(), "slot {n} must stay loud-None");
        }
    }

    /// SYNC(52) has its own slot and refuses an unopened fd loudly.
    #[test]
    fn sync_slot_carries_named_handler_and_refuses_bad_fd() {
        assert!(DISPATCH[SYNC as usize].is_some(), "slot {SYNC} must carry a named handler");
        let mut mock = MockStack::new("tsync");
        let mut frame = Ureg::zeroed();
        frame.bp = SYNC;
        frame.sp = mock.base();
        mock.put(8, 99);
        dispatch_proc(frame.bp, &mut frame, mock.proc());
        assert_eq!(frame.ax, u64::MAX);
        assert_eq!(errstr_of(mock.proc()), "sync: bad fd");
    }

    /// SEGATTACH, SEGDETACH and SEGFREE have distinct wire slots. SEGFLUSH
    /// remains unassigned.
    #[test]
    fn segattach_slots_carry_named_handlers() {
        for n in [SEGATTACH, SEGDETACH, SEGFREE] {
            assert!(
                DISPATCH[n as usize].is_some(),
                "slot {n} must carry a named handler (the owner's D-04)"
            );
        }
    }

    /// Pass the fifth argument (fd) and preserve lengths above 4 GiB across
    /// attach and free.
    #[test]
    fn segattach_takes_five_arguments_and_a_64_bit_len() {
        let mut mock = MockStack::new("tsw");
        mock.buf[96..96 + 7].copy_from_slice(b"memory\0");
        mock.buf[112..112 + 7].copy_from_slice(b"shared\0");
        fn call(mock: &mut MockStack, n: u64, args: &[u64]) -> u64 {
            let mut frame = Ureg::zeroed();
            frame.bp = n;
            frame.sp = mock.base();
            mock.put(0, 0xdead); // SP+0: the return-address slot, never an arg
            for (i, arg) in args.iter().enumerate() {
                mock.put(8 + 8 * i, *arg);
            }
            dispatch_proc(frame.bp, &mut frame, mock.proc());
            frame.ax
        }
        let (memory, shared) = (mock.base() + 96, mock.base() + 112);
        mock.buf[128..132].copy_from_slice(b"gpu\0");
        mock.buf[144..157].copy_from_slice(b"gpu-blob-1-1\0");
        let (gpu, gpu_blob) = (mock.base() + 128, mock.base() + 144);
        let no_fd = -1i64 as u64;
        // The anonymous classes take fd == -1 and nothing else.
        assert_eq!(
            call(&mut mock, SEGATTACH, &[0, memory, 0x3000_0000, 0x5001, no_fd]),
            0x3000_0000
        );
        assert_eq!(
            call(&mut mock, SEGATTACH, &[0, shared, 0x4000_0000, 0x5001, no_fd]),
            0x4000_0000
        );
        // The gpu classes take a file-backed fd and nothing else: the
        // anonymous slot is refused, and a fd that names no segment
        // (stdio here) is refused by name.
        assert_eq!(call(&mut mock, SEGATTACH, &[0, gpu, 0x2000_0000, 0x1000, no_fd]), no_fd);
        assert_eq!(errstr_of(mock.proc()), "bad arg in system call");
        assert_eq!(call(&mut mock, SEGATTACH, &[0, gpu_blob, 0x2000_0000, 0x1000, no_fd]), no_fd);
        assert_eq!(errstr_of(mock.proc()), "bad arg in system call");
        assert_eq!(call(&mut mock, SEGATTACH, &[0, gpu, 0x2000_0000, 0x1000, 0]), no_fd);
        assert_eq!(errstr_of(mock.proc()), "segattach: descriptor names no file-backed segment");
        for fd in [0u64, 0x5a5a_5a5a_0000_0000] {
            for class in [memory, shared] {
                assert_eq!(
                    call(&mut mock, SEGATTACH, &[0, class, 0x5000_0000, 0x1000, fd]),
                    no_fd,
                    "fd {fd:#x} is refused"
                );
                assert_eq!(errstr_of(mock.proc()), "bad arg in system call");
            }
        }
        {
            let attached = &mock.proc().segments.as_ref().unwrap().attached;
            assert_eq!(attached.len(), 2, "the refused calls attached nothing");
            assert_eq!(
                (attached[0].top - attached[0].base, attached[1].top - attached[1].base),
                (0x6000, 0x6000),
                "va + len rounded up to the page"
            );
        }
        // A length of 4 GiB is not truncated to 0: the kernel places the
        // whole span in the hole below USTOP.
        let big = call(&mut mock, SEGATTACH, &[0, memory, 0, 0x1_0000_0000, no_fd]) as usize;
        assert!(big != 0 && big < crate::exec::USTOP, "a 4 GiB segment at {big:#x}");
        {
            let attached = &mock.proc().segments.as_ref().unwrap().attached;
            assert_eq!(attached[2].top - attached[2].base, 0x1_0000_0000, "the whole span");
        }
        // segfree reads its len the same way: 4 GiB and a page from the
        // base leaves the segment (a masked 0x1000 would have stayed in
        // it), and a length that overflows va + len is refused cleanly.
        assert_eq!(call(&mut mock, SEGFREE, &[big as u64, 0x1_0000_1000]), no_fd);
        assert_eq!(errstr_of(mock.proc()), "bad arg in system call");
        assert_eq!(call(&mut mock, SEGFREE, &[big as u64, u64::MAX]), no_fd);
        assert_eq!(errstr_of(mock.proc()), "bad arg in system call");
        assert_eq!(call(&mut mock, SEGFREE, &[(big + 0x10_0000) as u64, 0x2000]), 0);
    }

    /// segfree on a writable load's zero pages: where a
    /// load's file bytes end is the table's to say (`Image::zero_span`),
    /// and the whole pages after them free as bss's do — the record goes
    /// and the leaf with it.  Refused, with what they touched left alone:
    /// the page holding the load's file bytes, a byte past its end, a
    /// read-only page, a span that runs past the zero pages — and a load
    /// that reads nothing but begins in a read-only load's last page,
    /// whose first page holds that load's file bytes.
    #[test]
    fn segfree_frees_a_writable_loads_zero_pages_and_no_others() {
        let mut mock = MockStack::new("tsfz");
        let base = 0x1000_0000usize;
        mock.proc().segments.as_mut().unwrap().image = port::image::Image::new(
            &[
                crate::proc::image_seg(base, 0x800, 0, 0x800, true, false),
                crate::proc::image_seg(base + 0x1000, 0x4a0, 0x1000, 0x4a0, false, false),
                crate::proc::image_seg(base + 0x14a0, 0xd00, 0x14a0, 0xb60, false, true),
                crate::proc::image_seg(base + 0x3000, 0x4a0, 0x3000, 0x4a0, false, false),
                crate::proc::image_seg(base + 0x34a0, 0x460, 0x4000, 0, false, true),
            ],
            base,
            0x4000,
            usize::MAX,
        )
        .unwrap();
        let (file_page, zero_page, shared_page) = (base + 0x1000, base + 0x2000, base + 0x3000);
        for (page, kind) in
            [(file_page, SegKind::Data), (zero_page, SegKind::Bss), (shared_page, SegKind::Data)]
        {
            mock.proc().map_user_page(page, kind).expect("a resident page");
        }
        let call = |mock: &mut MockStack, va: usize, len: u64| {
            let mut frame = Ureg::zeroed();
            frame.bp = SEGFREE;
            frame.sp = mock.base();
            mock.put(8, va as u64);
            mock.put(16, len);
            dispatch_proc(frame.bp, &mut frame, mock.proc());
            frame.ax
        };
        let refused = |mock: &mut MockStack, va: usize, len: u64| {
            assert_eq!(call(mock, va, len), u64::MAX, "segfree({va:#x}, {len:#x})");
            let e = &mock.proc().errstr;
            let n = e.iter().position(|&b| b == 0).unwrap_or(crate::proc::ERRMAX);
            assert_eq!(core::str::from_utf8(&e[..n]).unwrap(), "bad arg in system call");
        };
        // The zero page frees, asked at any byte of it, and is on nobody's
        // log after.
        assert_eq!(call(&mut mock, zero_page + 0x123, 0x100), 0);
        assert!(mock.proc().mapping_log.get(zero_page).is_none());
        // The page holding the load's file bytes, a byte past the load's
        // end, a read-only page.
        refused(&mut mock, base + 0x1800, 0x1000);
        refused(&mut mock, base + 0x21a0, 0x1000);
        refused(&mut mock, base + 0x1100, 0x1000);
        assert!(mock.proc().mapping_log.get(file_page).is_some(), "the file page stayed");
        // A span running past the zero pages: the load ends at +0x21a0.
        refused(&mut mock, zero_page, 0x2000);
        // A load that reads nothing, begun in a read-only load's last page.
        refused(&mut mock, base + 0x3800, 0x1000);
        assert!(mock.proc().mapping_log.get(shared_page).is_some(), "that page stayed");
    }

    /// valid_stat_wire ports the donor's statcheck: a well-formed
    /// record passes; short, size-mismatched, and string-overflowing
    /// buffers reject with the donor's Ebadstat text.
    #[test]
    fn valid_stat_wire_ports_the_donor_statcheck() {
        assert_eq!(valid_stat_wire(&stat_wire(b"caphash")), Ok(()));
        // n < STATFIXLEN (49): the all-empty-strings record is exactly
        // 49 (41 fixed + four zero counts) — one byte short is
        // malformed.
        let mut empty49 = alloc::vec![0u8; 49];
        empty49[0..2].copy_from_slice(&47u16.to_le_bytes());
        assert_eq!(valid_stat_wire(&empty49), Ok(()));
        assert_eq!(valid_stat_wire(&empty49[..48]), Err("malformed stat buffer"));
        // n != BIT16SZ + size: the size field lies about the record.
        let mut lying = stat_wire(b"x");
        lying[0] = 0xff;
        lying[1] = 0x0f; // size says much more than the buffer holds
        assert_eq!(valid_stat_wire(&lying), Err("malformed stat buffer"));
        // A string count that runs past the end: the gid count (byte
        // 55 is its high byte — the layout is name@41, uid@47, gid@55,
        // muid@63) says far more than the record holds.
        let mut over = stat_wire(b"name");
        over[55] = 0xf0;
        assert_eq!(valid_stat_wire(&over), Err("malformed stat buffer"));
        // Strings that stop short of the record end: muid's count
        // zeroed leaves slack the walk must reject.
        let mut under = stat_wire(b"name");
        under[63] = 0x00;
        under[64] = 0x00;
        assert_eq!(valid_stat_wire(&under), Err("malformed stat buffer"));
    }

    /// Test 2 (the functional remove round-trip): sys_remove's routing
    /// reaches devcap's PORTED arm (the eve-gated caphash hide) and
    /// every device without an arm refuses loudly — never a silent 0.
    #[test]
    fn remove_round_trips_through_the_devcap_arm_and_refuses_unported() {
        install_user_hooks_once();
        *TEST_USER.lock().unwrap() = b"glenda".to_vec(); // eve (HOSTOWNER defaults to glenda)
        // The ported arm: walk the cap root to caphash, remove it.
        let cap_root = port::devcap::attach();
        let caphash = port::devcap::walk(&cap_root, b"caphash").expect("caphash walks");
        assert_eq!(remove_chan(&caphash), Ok(0), "the ported arm runs");
        // The routing refusal: a device with no remove arm.
        let cons = port::devcons::attach();
        assert_eq!(
            remove_chan(&cons),
            Err("remove: device does not implement remove")
        );
        // The DEVICE-level refusal (the arm's own Eperm — proving the
        // routing reaches real per-device semantics, not a blanket):
        // the cap ROOT chan is not caphash.
        let cap_root2 = port::devcap::attach();
        assert!(remove_chan(&cap_root2).is_err(), "devcap's own gate refuses");
        // The shared dispatch's devsrv arm (the ORCLOSE close path's
        // device half): a service entry is removed.
        let srv = port::devsrv::attach();
        let post = port::devsrv::create(&srv, b"x64-rm-post", OWRITE, 0o600).expect("srv create");
        assert_eq!(remove_chan(&post), Ok(0), "devsrv's arm runs");
        assert!(port::devsrv::walk(&srv, b"x64-rm-post").is_err(), "the entry is gone");
    }

    /// Test 3 (the loud-refusal shape for unported wstat): a VALID stat
    /// buffer over a device without a wstat port returns the routing
    /// refusal — -1/errstr at the syscall layer, never 0.
    #[test]
    fn wstat_over_an_unported_device_refuses_loudly_never_zero() {
        let cons = port::devcons::attach();
        assert_eq!(
            wstat_chan(&cons, &stat_wire(b"cons")),
            Err("wstat: device does not implement wstat")
        );
    }

    /// The REMOVE behavioral pin: dispatch_proc routes syscall 25,
    /// args read from SP+8 upward, the path resolves through namec
    /// (the #c registry — devcons has no remove arm; #e gained one with
    /// ORCLOSE), and the refusal lands as -1 + the named errstr.
    #[test]
    fn remove_syscall_dispatches_and_refuses_loudly() {
        let mut mock = MockStack::new("t-cpu03-rm");
        // A minimal namespace: slash/dot chans for the # path arm.
        let env = port::devenv::attach(b"").expect("devenv attach");
        mock.proc().slash = Some(env.dup());
        mock.proc().dot = Some(env);
        mock.buf[0..3].copy_from_slice(b"#c\0");
        mock.put(8, mock.base());
        let mut frame = Ureg::zeroed();
        frame.bp = REMOVE;
        frame.sp = mock.base();
        dispatch_proc(frame.bp, &mut frame, mock.proc());
        assert_eq!(frame.ax, -1i64 as u64);
        let e = &mock.proc().errstr;
        let n = e.iter().position(|&b| b == 0).unwrap_or(crate::proc::ERRMAX);
        assert_eq!(
            core::str::from_utf8(&e[..n]).unwrap(),
            "remove: device does not implement remove"
        );
    }

    /// The WSTAT(44) behavioral pin: a malformed Stat buffer fails the
    /// donor's validstat BEFORE any routing; a VALID buffer reaches the
    /// device refusal — both loud, neither a silent 0.
    #[test]
    fn wstat_syscall_validates_then_refuses() {
        let mut mock = MockStack::new("t-cpu03-ws");
        let env = port::devenv::attach(b"").expect("devenv attach");
        mock.proc().slash = Some(env.dup());
        mock.proc().dot = Some(env);
        // The name at +0; the stat buffer at +32, clear of the arg
        // block (SP+0 the return slot, SP+8/16/24 the three args).
        mock.buf[0..3].copy_from_slice(b"#e\0");
        let good = stat_wire(b"x");
        mock.buf[32..32 + good.len()].copy_from_slice(&good);
        mock.put(8, mock.base());
        mock.put(16, mock.base() + 32);
        mock.put(24, good.len() as u64);
        let mut frame = Ureg::zeroed();
        frame.bp = WSTAT;
        frame.sp = mock.base();
        dispatch_proc(frame.bp, &mut frame, mock.proc());
        assert_eq!(frame.ax, -1i64 as u64);
        let e = &mock.proc().errstr;
        let n = e.iter().position(|&b| b == 0).unwrap_or(crate::proc::ERRMAX);
        assert_eq!(
            core::str::from_utf8(&e[..n]).unwrap(),
            "wstat: device does not implement wstat",
            "a valid buffer reaches the device refusal"
        );
        // Malformed: the size field lies.
        let mut bad = stat_wire(b"x");
        bad[0] = 0xee;
        bad[1] = 0x0e;
        mock.buf[32..32 + bad.len()].copy_from_slice(&bad);
        mock.proc().set_errstr("");
        dispatch_proc(frame.bp, &mut frame, mock.proc());
        assert_eq!(frame.ax, -1i64 as u64);
        let e = &mock.proc().errstr;
        let n = e.iter().position(|&b| b == 0).unwrap_or(crate::proc::ERRMAX);
        assert_eq!(
            core::str::from_utf8(&e[..n]).unwrap(),
            "malformed stat buffer",
            "validstat fires before any routing"
        );
    }

    /// The FWSTAT(45) behavioral pin: the fd form over an OPEN fd
    /// reaches the same device refusal.
    #[test]
    fn fwstat_syscall_over_an_open_fd_refuses_loudly() {
        let mut mock = MockStack::new("t-cpu03-fw");
        let env = port::devenv::attach(b"").expect("devenv attach");
        let fd = mock
            .proc()
            .fd_install_lowest(env)
            .expect("fd installs") as u64;
        let good = stat_wire(b"x");
        mock.buf[32..32 + good.len()].copy_from_slice(&good);
        mock.put(8, fd);
        mock.put(16, mock.base() + 32);
        mock.put(24, good.len() as u64);
        let mut frame = Ureg::zeroed();
        frame.bp = FWSTAT;
        frame.sp = mock.base();
        dispatch_proc(frame.bp, &mut frame, mock.proc());
        assert_eq!(frame.ax, -1i64 as u64);
        let e = &mock.proc().errstr;
        let n = e.iter().position(|&b| b == 0).unwrap_or(crate::proc::ERRMAX);
        assert_eq!(
            core::str::from_utf8(&e[..n]).unwrap(),
            "wstat: device does not implement wstat"
        );
    }

    /// copy_exec_args preserves argv ORDER verbatim (the pointers walk
    /// the user argv array ascending; each string copies in order).
    #[test]
    fn exec_arg_staging_preserves_order() {
        let mut mock = MockStack::new("t5");
        // The argv block: three pointers then nil; the strings sit at
        // the buffer's tail; the path string at +208.
        let base = mock.base();
        let (s0, s1, s2) = (base + 160, base + 176, base + 192);
        mock.put(0, s0);
        mock.put(8, s1);
        mock.put(16, s2);
        mock.put(24, 0);
        mock.buf[160..168].copy_from_slice(b"one\0aaaa");
        mock.buf[176..184].copy_from_slice(b"two\0bbbb");
        mock.buf[192..200].copy_from_slice(b"three\0cc");
        mock.buf[208..212].copy_from_slice(b"pth\0");
        let (path, argv) = copy_exec_args(mock.proc(), base + 208, base).expect("staging");
        assert_eq!(path, b"pth");
        let got: Vec<&[u8]> = argv.iter().map(|a| a.as_slice()).collect();
        assert_eq!(got, vec![b"one".as_slice(), b"two".as_slice(), b"three".as_slice()]);
    }

    /// A leaked page-aligned mock user memory whose pages are all recorded
    /// in the proc's mapping log, for the large-argv staging tests.
    #[repr(align(4096))]
    struct AlignedBuf([u8; 36864]);

    fn aligned_mock(name: &'static str) -> (ProcGuard, &'static mut [u8]) {
        let mut guard = crate::proc::new_user_proc(name).expect("construction succeeds");
        let buf: &'static mut AlignedBuf =
            alloc::boxed::Box::leak(alloc::boxed::Box::new(AlignedBuf([0u8; 36864])));
        let base = buf.0.as_ptr() as usize;
        let empty = || VirtRange::with_len(0x1000_0000, 0);
        guard.segments = Some(crate::proc::aout_shaped(
            empty(),
            empty(),
            empty(),
            VirtRange::with_end(base, base + buf.0.len()),
            empty(),
        ));
        let mut page = base;
        while page < base + buf.0.len() {
            guard
                .mapping_log
                .insert(crate::proc::MappingRecord::at(page, page, SegKind::Stack))
                .expect("a mock user page");
            page += PAGE_SIZE_4K;
        }
        (guard, &mut buf.0)
    }

    /// copy_exec_args stages 256 arguments including a 2 KiB argument
    /// through the syscall boundary, byte-verbatim and in order.
    #[test]
    fn copy_exec_args_stages_256_args_and_a_2kib_arg() {
        let (mut guard, buf) = aligned_mock("t-copy-256");
        let mut expected: Vec<Vec<u8>> = alloc::vec![alloc::vec![b'k'; 2048]];
        for i in 0..255u32 {
            expected.push(alloc::format!("arg-{i:03}").into_bytes());
        }
        assert_eq!(expected.len(), 256);
        let base = buf.as_ptr() as usize;
        let path = b"/amd64/init";
        let mut off = 8 * (expected.len() + 1);
        buf[off..off + path.len() + 1].copy_from_slice(b"/amd64/init\0");
        let path_va = (base + off) as u64;
        off += path.len() + 1;
        for (i, arg) in expected.iter().enumerate() {
            let at = base + off;
            buf[off..off + arg.len()].copy_from_slice(arg);
            buf[off + arg.len()] = 0;
            buf[8 * i..8 * i + 8].copy_from_slice(&(at as u64).to_le_bytes());
            off += arg.len() + 1;
        }
        buf[8 * expected.len()..8 * expected.len() + 8].copy_from_slice(&0u64.to_le_bytes());
        assert!(off <= buf.len());
        let (path_got, argv) = copy_exec_args(&mut *guard, path_va, base as u64).expect("staging");
        assert_eq!(path_got, path);
        assert_eq!(argv, expected);
    }

    /// The arg-count ceiling is enforced at staging: the ceiling itself is
    /// accepted, one more refuses loudly rather than truncating.
    #[test]
    fn copy_exec_args_refuses_excess_args() {
        let (mut guard, buf) = aligned_mock("t-copy-excess");
        let base = buf.as_ptr() as usize;
        let path_va = (base + 32784) as u64;
        let empty_va = (base + 32790) as u64;
        buf[32784..32790].copy_from_slice(b"pth\0aa");
        let at_cap = crate::exec::MAX_EXEC_ARGS;
        assert!(at_cap <= 4096, "fits the mock buffer");
        for i in 0..at_cap {
            buf[8 * i..8 * i + 8].copy_from_slice(&empty_va.to_le_bytes());
        }
        buf[8 * at_cap..8 * at_cap + 8].copy_from_slice(&0u64.to_le_bytes());
        let (path, argv) =
            copy_exec_args(&mut *guard, path_va, base as u64).expect("ceiling args stage");
        assert_eq!(path, b"pth");
        assert_eq!(argv.len(), at_cap);
        assert!(argv.iter().all(|a| a.is_empty()));
        // One more arg before the nil: refused at the ceiling.
        buf[8 * at_cap..8 * at_cap + 8].copy_from_slice(&empty_va.to_le_bytes());
        buf[8 * at_cap + 8..8 * at_cap + 16].copy_from_slice(&0u64.to_le_bytes());
        assert_eq!(
            copy_exec_args(&mut *guard, path_va, base as u64),
            Err("exec: too many args")
        );
    }

    /// The EXEC engine seeds the user stack with the argv block
    /// ORDER-STABLE: [argc][argv0..N][nil] with the pointers naming the
    /// strings in argument order, byte-verbatim (the ordering edge the
    /// plan's behavior block pins — the aarch64 seed layout: strings
    /// packed top-down from the seed page's top, the pointer array
    /// 16-aligned below them).
    #[test]
    fn exec_replace_seeds_argv_order_verbatim() {
        use crate::exec::{HDR_SIZE, INITTEXT, S_MAGIC_AMD64, USTACKTOP};
        use crate::proc::ByteBacking;
        use alloc::sync::Arc;

        let mut mock = MockStack::new("t6");
        // A synthetic 6l-shaped binary: magic, text, data, bss, syms,
        // entry = INITTEXT.
        let mut bin = alloc::vec![0u8; HDR_SIZE + 0x1000 + 0x100];
        bin[0..4].copy_from_slice(&S_MAGIC_AMD64.to_be_bytes());
        bin[4..8].copy_from_slice(&0x1000u32.to_be_bytes());
        bin[8..12].copy_from_slice(&0x100u32.to_be_bytes());
        bin[12..16].copy_from_slice(&0x80u32.to_be_bytes());
        bin[32..40].copy_from_slice(&(INITTEXT as u64).to_be_bytes());
        let backing = ByteBacking::Mnt { file: Arc::new(bin) };
        let mut frame = Ureg::zeroed();
        let args: Vec<&[u8]> = vec![b"/amd64/init".as_slice(), b"-e".as_slice()];
        let tos_va = crate::exec::exec_replace(mock.proc(), backing, "init", &args, &mut frame)
            .expect("exec_replace succeeds");
        assert_ne!(tos_va, 0);
        // The seeded user stack, read through the seam's page records
        // (the seed pages are host memory in tests).  Since plan 09-16
        // the seed ends at the Tos page's foot and packs downward from
        // there: the Tos page alone stays a thread's own at an RFSTACK
        // fork, so the seed leaves it whole.
        let seed_top = USTACKTOP - PAGE_SIZE_4K;
        let user_sp = frame.sp as usize;
        assert!(user_sp < seed_top, "the seed block is under the Tos page: sp={user_sp:#x}");
        fn word(proc: &crate::proc::Proc, va: usize) -> u64 {
            u64::from_le_bytes(read_user(proc, va, 8).try_into().expect("eight bytes"))
        }
        // The pointer array: [argc][argv0][argv1][nil].
        assert_eq!(word(mock.proc(), user_sp), 2, "argc");
        let a0 = word(mock.proc(), user_sp + 8) as usize;
        let a1 = word(mock.proc(), user_sp + 16) as usize;
        assert_eq!(word(mock.proc(), user_sp + 24), 0, "the nil terminator");
        // The strings, in argument order, byte-verbatim.
        assert_eq!(read_user(mock.proc(), a0, 12), b"/amd64/init\0");
        assert_eq!(read_user(mock.proc(), a1, 3), b"-e\0");
        // The seed packs the strings top-down in ARGUMENT order:
        // argv[0] sits above argv[1], both under the seed's top.
        assert!(a1 < a0);
        assert!(a0 + 12 <= seed_top);
        // The live frame was rewritten to the new image's entry.
        assert_eq!(frame.pc as usize, INITTEXT);
        // ax carries the seeded Tos (the exec-return contract — the
        // dispatch result writeback lands exec_replace's return, which
        // IS the Tos pointer; main9.s stores exactly that AX into
        // _tos).  bp (the 6c first-arg register) stays whatever the
        // caller had — argc arrives on the seeded stack.
        assert_eq!(frame.ax, tos_va);
    }

    /// Read `n` bytes of a mock proc's user memory through its page
    /// records (a record's "physical" address is the host page itself).
    fn read_user(proc: &crate::proc::Proc, va: usize, n: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(n);
        while out.len() < n {
            let at = va + out.len();
            let page = at & !(PAGE_SIZE_4K - 1);
            let rec = proc.mapping_log.get(page).expect("a mapped page");
            let pa = crate::proc::phys_ptr_mut(rec.phys as u64) as *const u8;
            let take = (PAGE_SIZE_4K - (at - page)).min(n - out.len());
            // SAFETY: the record names a seam page this test's exec
            // mapped, and (at - page) + take <= PAGE_SIZE_4K, so the
            // bytes read lie inside that page.
            unsafe { out.extend_from_slice(core::slice::from_raw_parts(pa.add(at - page), take)) };
        }
        out
    }

    /// A synthetic image for the seeding tests, and a mock proc.
    fn seed_fixture(name: &'static str) -> (MockStack, crate::proc::ByteBacking) {
        use crate::exec::{HDR_SIZE, INITTEXT, S_MAGIC_AMD64};
        use crate::proc::ByteBacking;
        let mock = MockStack::new(name);
        let mut bin = alloc::vec![0u8; HDR_SIZE + 0x1000 + 0x100];
        bin[0..4].copy_from_slice(&S_MAGIC_AMD64.to_be_bytes());
        bin[4..8].copy_from_slice(&0x1000u32.to_be_bytes());
        bin[8..12].copy_from_slice(&0x100u32.to_be_bytes());
        bin[12..16].copy_from_slice(&0x80u32.to_be_bytes());
        bin[32..40].copy_from_slice(&(INITTEXT as u64).to_be_bytes());
        (mock, ByteBacking::Mnt { file: alloc::sync::Arc::new(bin) })
    }

    /// An exec's arguments are bounded by bytes, not by a count or by one
    /// page: a 5000-byte argument, which straddles the top page's edge,
    /// and five hundred more after it are seeded whole, down through
    /// four eager stack pages, in order, and the pointer array names
    /// them.
    #[test]
    fn exec_seeds_arguments_across_pages() {
        use crate::exec::USTACKTOP;

        let (mut mock, backing) = seed_fixture("t-args-across-pages");
        let mut owned: Vec<Vec<u8>> = alloc::vec![alloc::vec![b'p'; 5000], b"/amd64/init".to_vec()];
        for i in 0..500u32 {
            owned.push(alloc::format!("arg-{i:03}").into_bytes());
        }
        let args: Vec<&[u8]> = owned.iter().map(|a| a.as_slice()).collect();
        let mut frame = Ureg::zeroed();
        crate::exec::exec_replace(mock.proc(), backing, "init", &args, &mut frame)
            .expect("exec_replace succeeds");

        let user_sp = frame.sp as usize;
        let top = USTACKTOP - PAGE_SIZE_4K;
        assert!(user_sp < top, "the pointer array sits below the top page: the strings took more than one");
        let words = read_user(mock.proc(), user_sp, 8 * (owned.len() + 2));
        let word = |i: usize| -> u64 {
            u64::from_le_bytes(words[8 * i..8 * i + 8].try_into().expect("a word"))
        };
        assert_eq!(word(0), owned.len() as u64, "argc");
        assert_eq!(word(owned.len() + 1), 0, "the nil terminator");
        let mut previous = usize::MAX;
        for (i, want) in owned.iter().enumerate() {
            let at = word(1 + i) as usize;
            assert!(at < previous, "the strings pack top-down in argument order");
            previous = at;
            let mut expected = want.clone();
            expected.push(0);
            assert_eq!(read_user(mock.proc(), at, want.len() + 1), expected, "argument {i}");
        }
        // The long argument straddles the lower edge of the page under
        // the Tos: it starts two pages below the top and ends at that
        // page's foot — not a byte of the arguments is in the Tos page,
        // which a later `rfork(RFSTACK)` keeps the child's own (plan
        // 09-16).  The pointer array lies three pages further down.
        let long_at = word(1) as usize;
        assert!(
            long_at < USTACKTOP - 2 * PAGE_SIZE_4K,
            "argument 0 starts two pages below the top"
        );
        assert_eq!(
            long_at + 5001,
            USTACKTOP - PAGE_SIZE_4K,
            "it and its NUL end at the Tos page's foot"
        );
        assert!(user_sp < USTACKTOP - 4 * PAGE_SIZE_4K, "the pointer array is in the fifth page");
        assert_eq!(frame.pc as usize, crate::exec::INITTEXT);
    }

    /// An exec whose arguments the initial stack cannot hold fails before
    /// the old image is touched, and says so.
    #[test]
    fn exec_refuses_arguments_the_stack_cannot_hold() {
        use crate::exec::EXEC_ARGS_BYTES;

        let (mut mock, backing) = seed_fixture("t-args-too-big");
        let big = alloc::vec![b'x'; EXEC_ARGS_BYTES];
        let args: Vec<&[u8]> = alloc::vec![big.as_slice()];
        let mut frame = Ureg::zeroed();
        assert_eq!(
            crate::exec::exec_replace(mock.proc(), backing, "init", &args, &mut frame),
            Err("exec: args overflow the initial stack")
        );
    }

    /// The full exec seed carries 1024 arguments whose strings exceed
    /// 256 KiB on the eager stack below the Tos page.
    #[test]
    fn exec_seeds_compiler_grade_argv_over_256kib() {
        use crate::exec::{EXEC_ARGS_BYTES, USTACKTOP};

        let (mut mock, backing) = seed_fixture("t-args-1024");
        let owned: Vec<Vec<u8>> = alloc::vec![alloc::vec![b'c'; 300]; 1024];
        let total: usize = owned.iter().map(|a| a.len() + 1).sum();
        assert!(total >= 256 * 1024, "more than 256 KiB of argument strings");
        let args: Vec<&[u8]> = owned.iter().map(|a| a.as_slice()).collect();
        let mut frame = Ureg::zeroed();
        crate::exec::exec_replace(mock.proc(), backing, "init", &args, &mut frame)
            .expect("1024 args over 256 KiB seed");
        let user_sp = frame.sp as usize;
        let top = USTACKTOP - PAGE_SIZE_4K;
        assert!(user_sp < top, "the pointer array sits below the Tos page");
        assert!(user_sp >= top - EXEC_ARGS_BYTES, "the seeded block stays inside the budget");
        let words = read_user(mock.proc(), user_sp, 8 * (owned.len() + 2));
        let word = |i: usize| -> u64 {
            u64::from_le_bytes(words[8 * i..8 * i + 8].try_into().expect("a word"))
        };
        assert_eq!(word(0), 1024);
        assert_eq!(word(1025), 0);
        let first = word(1) as usize;
        let last = word(1024) as usize;
        assert!(first < top && last < top, "every string is below the Tos page");
        let head = read_user(mock.proc(), first, 301);
        assert!(head[..300].iter().all(|&b| b == b'c') && head[300] == 0);
        let tail = read_user(mock.proc(), last, 301);
        assert!(tail[..300].iter().all(|&b| b == b'c') && tail[300] == 0);
    }

    /// exec_replace seeds 256 arguments including a 2 KiB one below the Tos
    /// page, byte-verbatim, and leaves the Tos page untouched apart from
    /// cyclefreq.
    #[test]
    fn exec_seeds_256_args_and_2kib_arg_below_tos() {
        use crate::exec::{EXEC_ARGS_BYTES, USTACKTOP};

        let (mut mock, backing) = seed_fixture("t-args-256-2k");
        let mut owned: Vec<Vec<u8>> = alloc::vec![alloc::vec![b'q'; 2048]];
        for i in 0..255u32 {
            owned.push(alloc::format!("arg-{i:03}").into_bytes());
        }
        let args: Vec<&[u8]> = owned.iter().map(|a| a.as_slice()).collect();
        let mut frame = Ureg::zeroed();
        let tos = crate::exec::exec_replace(mock.proc(), backing, "init", &args, &mut frame)
            .expect("256 args with a 2 KiB arg seed");
        let top = USTACKTOP - PAGE_SIZE_4K;
        let user_sp = frame.sp as usize;
        assert!(user_sp < top);
        assert!(user_sp >= top - EXEC_ARGS_BYTES);
        let words = read_user(mock.proc(), user_sp, 8 * (owned.len() + 2));
        let word = |i: usize| -> u64 {
            u64::from_le_bytes(words[8 * i..8 * i + 8].try_into().expect("a word"))
        };
        assert_eq!(word(0), owned.len() as u64);
        assert_eq!(word(owned.len() + 1), 0);
        for (i, want) in owned.iter().enumerate() {
            let at = word(1 + i) as usize;
            assert!(at >= top - EXEC_ARGS_BYTES, "arg {i} inside the budget");
            assert!(at + want.len() + 1 <= top, "arg {i} ends at or below the Tos page foot");
            let got = read_user(mock.proc(), at, want.len() + 1);
            assert_eq!(&got[..want.len()], want.as_slice(), "arg {i}");
            assert_eq!(got[want.len()], 0, "arg {i} NUL");
        }
        // The Tos page itself: only cyclefreq may be nonzero; no argument
        // or frame byte lives in it (the RFSTACK separation invariant).
        let tos_page = read_user(mock.proc(), top, PAGE_SIZE_4K);
        let tos_va = tos as usize;
        assert!(tos_va >= top && tos_va + 88 <= USTACKTOP);
        let at = tos_va - top;
        let cf = at + 40;
        for (i, &b) in tos_page.iter().enumerate() {
            if (cf..cf + 8).contains(&i) {
                continue;
            }
            assert_eq!(b, 0, "the seed wrote Tos-page byte {i}");
        }
        let freq = u64::from_le_bytes(tos_page[cf..cf + 8].try_into().unwrap());
        assert_eq!(freq, crate::platform::q35::timer::tsc_hz().unwrap_or(0));
    }

    // --- create(.., OCEXEC): the new-file arm records the mark ---

    use port::dat::{OCEXEC, OWRITE};

    /// The creator is devsrv: its registry needs no arch hook, and a
    /// /srv post is the live create(OCEXEC) shape (lib9p's postfd).  The
    /// registry is a process-wide static, so every test uses its own
    /// names.  `#s` is a device-attach root, so nomount is set.
    fn srv_create(name: &[u8], mode: u32) -> Chan {
        let pg = port::mcslock::Lock::new("pgrp-test", port::pgrp::Pgrp::new());
        create_new_chan(&port::devsrv::attach(), name, mode, 0o600, &pg, true)
            .expect("devsrv create")
    }

    /// The defect: create(.., OCEXEC) left the new chan unmarked, so
    /// exec's sweep (FdGroup::take_cexec, the table half of
    /// exec::close_on_exec_fds) kept the fd.
    #[test]
    fn created_ocexec_fd_is_taken_by_the_exec_sweep() {
        let marked = srv_create(b"x64-cexec-marked", OWRITE | OCEXEC);
        assert!(marked.cexec, "create(OCEXEC) records the mark on the new chan");
        let plain = srv_create(b"x64-cexec-plain", OWRITE);
        assert!(!plain.cexec, "a plain create leaves the mark clear");

        let mut g: port::fdgrp::FdGroup<{ crate::proc::MAX_FDS }> = port::fdgrp::FdGroup::new();
        assert!(g.store(3, marked).is_none());
        assert!(g.store(4, plain).is_none());
        let taken = g.take_cexec();
        assert_eq!(taken.len(), 1, "the sweep takes exactly the created OCEXEC fd");
        assert_eq!(taken[0].path, b"#s/x64-cexec-marked");
        assert!(g.get(3).is_none(), "the created OCEXEC fd leaves the table at exec");
        assert!(g.get(4).is_some(), "the plain created fd survives exec");
    }

    /// Neighbours: the mark rides beside the other create bits.  lib9p
    /// postfd's OWRITE|ORCLOSE|OCEXEC is marked; OEXCL (sys_create's
    /// new-file-only bit, stripped before the device like OCEXEC) hides
    /// nothing; OEXCL alone sets no mark.
    #[test]
    fn create_records_ocexec_beside_the_other_create_bits() {
        let orclose = port::dat::ORCLOSE;
        assert!(srv_create(b"x64-cexec-postfd", OWRITE | orclose | OCEXEC).cexec);
        assert!(srv_create(b"x64-cexec-excl", OWRITE | port::dat::OEXCL | OCEXEC).cexec);
        assert!(!srv_create(b"x64-cexec-exclonly", OWRITE | port::dat::OEXCL).cexec);
    }

    /// ORCLOSE on the new-file arm: the /srv post goes at the last close
    /// of the create (lib9p postfd's OWRITE|ORCLOSE|OCEXEC), not before.
    #[test]
    fn created_orclose_srv_post_goes_at_the_last_close() {
        let c = srv_create(b"x64-rclose-post", OWRITE | port::dat::ORCLOSE | OCEXEC);
        let copy = c.dup();
        port::namec::close_chan(&copy);
        drop(copy);
        let root = port::devsrv::attach();
        assert!(port::devsrv::walk(&root, b"x64-rclose-post").is_ok(), "a copy's close keeps it");
        port::namec::close_chan(&c);
        assert!(port::devsrv::walk(&root, b"x64-rclose-post").is_err(), "the last close removes it");
    }

    /// CREATE(22) end to end on the real handler, then the real exec
    /// sweep: a `#s` service created OWRITE|OCEXEC leaves the fd table
    /// at exec, a plain one stays.  (A #-rooted path never consults
    /// slash or dot, so any chan stands in for the namespace.)
    #[test]
    fn create_syscall_ocexec_fd_is_closed_by_exec() {
        let mut mock = MockStack::new("tcx");
        mock.proc().slash = Some(port::devsrv::attach());
        mock.proc().dot = Some(port::devsrv::attach());
        let marked_path = b"#s/x64-cexec-syscall\0";
        let plain_path = b"#s/x64-cexec-syscall-plain\0";
        mock.buf[96..96 + marked_path.len()].copy_from_slice(marked_path);
        mock.buf[160..160 + plain_path.len()].copy_from_slice(plain_path);
        fn create(mock: &mut MockStack, path_off: u64, mode: u32) -> u64 {
            let mut frame = Ureg::zeroed();
            frame.bp = CREATE;
            frame.sp = mock.base();
            mock.put(0, 0xdead); // SP+0: the return-address slot, never an arg
            mock.put(8, mock.base() + path_off);
            mock.put(16, mode as u64);
            mock.put(24, 0o600);
            dispatch_proc(frame.bp, &mut frame, mock.proc());
            assert_ne!(frame.ax, -1i64 as u64, "create succeeds");
            frame.ax
        }
        let marked = create(&mut mock, 96, OWRITE | OCEXEC);
        let plain = create(&mut mock, 160, OWRITE);
        assert_ne!(marked, plain);
        assert!(mock.proc().fd_path(marked).is_some() && mock.proc().fd_path(plain).is_some());

        crate::exec::close_on_exec_fds(mock.proc());
        assert_eq!(mock.proc().fd_path(marked), None, "the created OCEXEC fd is closed by exec");
        assert_eq!(
            mock.proc().fd_path(plain).as_deref(),
            Some(&b"#s/x64-cexec-syscall-plain"[..]),
            "the plain created fd survives exec"
        );
    }

    /// Sleep and alarm both take milliseconds, one tick at the q35 rate.
    #[test]
    fn sleep_and_alarm_convert_milliseconds_to_the_1khz_slice() {
        use crate::platform::q35::timer::TICK_MS;
        assert_eq!(TICK_MS, 1, "the q35 slice is 1 kHz; the conversion below depends on it");
        assert_eq!(ms_to_ticks(0), 0);
        assert_eq!(ms_to_ticks(1), 1, "a sub-tick sleep parks for one tick");
        assert_eq!(ms_to_ticks(5), 5, "a 5 ms recv_timeout is 5 ticks, not one");
        assert_eq!(ms_to_ticks(10), 10);
        assert_eq!(ms_to_ticks(50), 50, "fpprobe's alarm(50) is 50 ms = 50 ticks, not 5");
        assert_eq!(ms_to_ticks(1_000), 1_000);
    }

    /// An interrupting note ends AWAIT when a child is live but no wait record is
    /// ready.
    #[test]
    fn await_ends_on_a_note_once_the_record_and_the_children_are_looked_at() {
        let mut mock = MockStack::new("tawait");
        // One AWAIT call: the wait message's buffer at 64, its length
        // after it; the wire result.
        let call = |mock: &mut MockStack| -> u64 {
            let mut frame = Ureg::zeroed();
            frame.bp = AWAIT;
            frame.sp = mock.base();
            mock.put(8, mock.base() + 64);
            mock.put(16, 96);
            dispatch_proc(frame.bp, &mut frame, mock.proc());
            frame.ax
        };
        let note = |proc: &mut crate::proc::Proc, text: &[u8]| {
            let mut note = crate::proc::Note { buf: [0; crate::proc::ERRMAX], len: text.len() };
            note.buf[..text.len()].copy_from_slice(text);
            proc.note_queue.push_back(note);
        };
        // A child live, no record, a kill note: the wait ends.
        mock.proc().children_live = 1;
        note(mock.proc(), b"kill");
        assert_eq!(call(&mut mock), u64::MAX);
        assert_eq!(errstr_of(mock.proc()), "interrupted");
        assert_eq!(mock.proc().children_live, 1, "the note took no record");
        // A record that is here with the note is the caller's first: the
        // wait message, NUL-terminated after.
        let mut record =
            crate::proc::WaitRecord { pid: 7, msg: [0; crate::proc::ERRMAX], msg_len: 4 };
        record.msg[..4].copy_from_slice(b"kill");
        mock.proc().wait_records.push_back(record);
        mock.buf[64..].fill(0);
        let n = call(&mut mock) as usize;
        assert_eq!(&mock.buf[64..64 + n], b"7 0 0 0 kill");
        assert_eq!(mock.buf[64 + n], 0);
        assert_eq!(mock.proc().children_live, 0);
        // No child left, the note still queued: the children are answered.
        assert_eq!(call(&mut mock), u64::MAX);
        assert_eq!(errstr_of(mock.proc()), "await: no children");
    }

    #[test]
    fn semrelease_rejects_i32_overflow_without_mutating_word() {
        let mut mock = MockStack::new("tsemovf");
        let sem_va = (mock.base() + 64) & !3;
        let sem_off = (sem_va - mock.base()) as usize;
        mock.buf[sem_off..sem_off + 4].copy_from_slice(&1i32.to_le_bytes());

        let mut frame = Ureg::zeroed();
        frame.bp = SEMRELEASE;
        frame.sp = mock.base();
        mock.put(8, sem_va);
        mock.put(16, i32::MAX as u32 as u64);
        dispatch_proc(SEMRELEASE, &mut frame, mock.proc());
        assert_eq!(frame.ax, u64::MAX);
        assert_eq!(errstr_of(mock.proc()), "bad arg in system call");
        assert_eq!(
            i32::from_le_bytes(mock.buf[sem_off..sem_off + 4].try_into().unwrap()),
            1,
            "overflowing semrelease must leave user word untouched"
        );

        mock.put(16, 4);
        dispatch_proc(SEMRELEASE, &mut frame, mock.proc());
        assert_eq!(frame.ax, 5);
        assert_eq!(i32::from_le_bytes(mock.buf[sem_off..sem_off + 4].try_into().unwrap()), 5);
    }

    #[test]
    fn dup_negative_target_closes_cloned_pipe_chan() {
        let mut mock = MockStack::new("tdupleak");
        let call = |mock: &mut MockStack, nr: u64, a0: u64, a1: u64, a2: u64, a3: u64| -> u64 {
            let mut frame = Ureg::zeroed();
            frame.bp = nr;
            frame.sp = mock.base();
            mock.put(8, a0);
            mock.put(16, a1);
            mock.put(24, a2);
            mock.put(32, a3);
            dispatch_proc(nr, &mut frame, mock.proc());
            frame.ax
        };
        let fds_va = mock.base() + 64;
        assert_eq!(call(&mut mock, PIPE, fds_va, 0, 0, 0), 0);
        let fd0 = u32::from_le_bytes(mock.buf[64..68].try_into().unwrap()) as u64;
        let fd1 = u32::from_le_bytes(mock.buf[68..72].try_into().unwrap()) as u64;

        // `dup(fd0, -2)` must fail AND close its cloned reference to `fd0`.
        assert_eq!(call(&mut mock, DUP, fd0, (-2i32 as u32) as u64, 0, 0), u64::MAX);
        assert_eq!(errstr_of(mock.proc()), "fd out of range or not open");

        // Closing `fd0` drops the reader open-count to 0; writing to `fd1` must now
        // fail immediately instead of succeeding into a leaked reader reference.
        assert_eq!(call(&mut mock, CLOSE, fd0, 0, 0, 0), 0);
        mock.buf[96] = b'z';
        let pwrite_va = mock.base() + 96;
        assert_eq!(call(&mut mock, PWRITE, fd1, pwrite_va, 1, u64::MAX), u64::MAX);
        assert_eq!(call(&mut mock, CLOSE, fd1, 0, 0, 0), 0);
    }
}

// RFNOLEGACY and RFNOMNT are both in the accepted mask.
#[cfg(test)]
mod rfork_mask_tests {
    use super::RFORK_SUPPORTED;
    use port::rfork::{RFNOLEGACY, RFNOMNT, RFSTACK};

    #[test]
    fn rfork_rfnolegacy_is_live() {
        assert_eq!(RFORK_SUPPORTED & RFNOMNT, RFNOMNT, "RFNOMNT is the donor's noattach (H20.5)");
        assert_eq!(
            RFORK_SUPPORTED & RFNOLEGACY, RFNOLEGACY,
            "RFNOLEGACY is armed (plan 06-07, D-10)"
        );
        assert_eq!(RFORK_SUPPORTED & RFSTACK, RFSTACK, "RFSTACK is implemented (plan 09-16)");
        assert_eq!(RFORK_SUPPORTED, 0xc7c7f, "the implemented set is bits 0-6, 10-14, 18 and 19");
    }
}
