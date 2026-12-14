//! SVC dispatch + the syscall handler set.  The wire ABI is frozen
//! (Harvey `aarch64/ABI.md`): the syscall number arrives in R0
//! (`frame.x0`), arguments sit at user `SP+8` in 8-byte slots (`SP+0` is
//! the reserved LR slot the stub's `MOV R0, 0(FP)` materializes), the
//! result is written back to R0 before the shared trap-return tail erets
//! into EL0.
//!
//! Invariants: the implemented set is exactly the measured boot-chain
//! set — every other number is loud-unimplemented, never wedged.  EVERY
//! user-VA argument (the Sargs block itself, buffers, path strings, argv
//! arrays) validates against the calling proc's segment map via
//! `Proc::validate_user_range` BEFORE the kernel reads or writes it;
//! invalid → proc.errstr + -1, never a kernel dereference of an
//! unchecked pointer.  Locking: the devcons write path takes the Console
//! MCS lock from syscall context — safe because IRQ-context code never
//! contends (the timer tick's println is cfg(not(dev_exec))-gated) and
//! syscall/trap context runs IRQ-masked; the devcons INPUT queue lock is
//! syscall/trap context ONLY (the PL011 RX IRQ handler pushes its
//! lock-free ring; the ring→queue drain runs in the reader's own syscall
//! context via timer.rs → proc::cons_input_wake).
//!
//! MEM-10 (D-21) sleeping-buffer audit: every path below constructs
//! `UserSlice`/`UserSliceMut` and holds it (and therefore its RAII
//! `PinGuard`) across the blocking call — devmnt (`read`/`write`/
//! `fversion`/`stat`), devpipe (`read`/`write`), devip (`read`/`write`),
//! devether (`read`/`write`), devcons (`read`), devssl (`read`/`write`),
//! `sys_semacquire` and `sys_await`.  The two `validated_only` sites (the
//! SP+8 argument block and NOTED's saved-ureg window) never sleep and pin
//! nothing.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use core::sync::atomic::{AtomicI32, Ordering};

use port::attach::{AttachError, Class, attach};
use port::dat::{
    Chan, DEV_CAP, DEV_CONS, DEV_DUP, DEV_ENV, DEV_ETHER, DEV_IP, DEV_MESH, DEV_MNT, DEV_PIPE,
    DEV_PROC, DEV_ROOT, DEV_SD, DEV_SRV, DEV_SSL, OEXEC, OTRUNC,
};
use port::fdgrp::FdGroup;
use port::mcslock::LockNode;
use port::namec::{self, NamecMode, PATHMAX};
use port::pgrp::{MAFTER, MBEFORE, MMASK, MORDER};
use port::println;
use port::rfork::{
    RFCENVG, RFCFDG, RFCNAMEG, RFENVG, RFFDG, RFMEM, RFNAMEG, RFNOLEGACY, RFNOTEG, RFNOWAIT,
    RFPROC, RFREND, RFSTACK,
};

use crate::exec;
use crate::proc::{self, ByteBacking, ERRMAX, Proc, ProcState, MAX_FDS, SegKind};
use crate::trap;
use crate::trap::TrapFrame;
use crate::usermem::{UserSlice, UserSliceMut, UserString};

// The frozen syscall numbers (Harvey sys/src/libc/9syscall/sys.h).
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
/// _WSTAT(26) — the donor's retired "old wstat" slot (the 9k systab
/// maps it to the "old wstat system call - recompile" error); x86_64
/// arms all five slots with real semantics, so it carries the live
/// name-based body (the WSTAT(44) twin).  Parity with x86_64.
const WSTAT_: u64 = 26;
/// _FWSTAT(27) — the fd-based twin of WSTAT_ (FWSTAT(45)'s body).
const FWSTAT_: u64 = 27;
const NOTIFY: u64 = 28;
const NOTED: u64 = 29;
/// The segattach family (plan 09-05, STD-K03; the owner's D-04 of
/// 2026-11-29, PROJECT.md's dated row, at x86_64 parity): the three
/// calls the closed table gains, and no other — 33 (SEGFLUSH) stays
/// loud-None.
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
/// WSTAT(44)/FWSTAT(45) — the LIVE wstat pair on this ABI: Harvey's
/// libc stub generator emits `wstat`/`fwstat` (dirwstat/dirfwstat's
/// callees) against numbers 44/45, with 26/27 the retired old slots
/// (see WSTAT_ above).
const WSTAT: u64 = 44;
const FWSTAT: u64 = 45;
const MOUNT: u64 = 46;
const AWAIT: u64 = 47;
const PREAD: u64 = 50;
const PWRITE: u64 = 51;
const NSEC: u64 = 53;

/// The rfork flags this kernel implements.  Any other bit is rejected
/// with "rfork: unsupported flags".  `RFSTACK` (r9's, plan 09-16) rides
/// with `RFPROC | RFMEM` and reads a second argument.  `RFNOLEGACY`
/// (plan 06-07) is the bit-18 containment flag (D-10).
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
    | RFNOLEGACY
    | RFSTACK;

/// Handler shape: the live trap
/// frame (arg source + result sink) and the calling proc.
type Handler = fn(&mut TrapFrame, &mut Proc) -> u64;

/// The dispatch table — Harvey sys.h 0–54 verbatim as Option<fn> entries.
/// None → loud unimplemented at dispatch time.  The implemented set is
/// the measured boot-chain donor trace {pwrite, open, pread, close,
/// exits} plus the named core members EXEC(7), RFORK(19), AWAIT(47),
/// NOTIFY(28)/NOTED(29) and the trace-measured namespace members
/// BIND(2), CHDIR(3), UNMOUNT(35), STAT(42)/FSTAT(43), BRK_(24), the
/// connectembed family DUP(5)/PIPE(21)/CREATE(22)/FD2PATH(23), SEEK(39),
/// the mount half FVERSION(40)/MOUNT(46), and the timer pair ALARM(6) +
/// SLEEP(17) riding the generic timer (timer.rs ticks; expiry via the
/// tick's tick_timeouts).  The trace carries no brk_/segbrk(12) on the
/// hello path; segbrk stays None.  FAUTH(10) stays None (the designed
/// no-auth fall-through — nsinit/newns mount unauthenticated on its -1);
/// OSEEK(16) stays loud-None.  The REMOVE/WSTAT/FWSTAT five are armed at
/// x86_64 parity (REMOVE=25, _WSTAT=26, _FWSTAT=27, WSTAT=44,
/// FWSTAT=45): REMOVE routes through port's one remove dispatch
/// (namec::remove_chan — devcap, devsrv, devenv and devmnt's Tremove;
/// every other device refuses loudly), and every wstat refuses loudly
/// after the stat buffer is validated (no device ports a wstat arm this
/// era).  The 06-07 tier-1 measure-first trace (Harvey phase 06 evidence,
/// 8581 entry fragments over 201 pids) grew exactly two names, both with
/// r9-runnable callers: NSEC(53) (Harvey libc time() = nsec()/1e9 —
/// hdate/hipconfig) and RENDEZVOUS(34) (hfactotum's libthread start).
/// 08-04 grew the semaphore pair SEMACQUIRE(37)/SEMRELEASE(38): RFMEM
/// (08-04's rfork Data/Bss sharing) makes libc's CONTENDED lock() path
/// reachable for the first time — ping's rfork(RFPROC|RFMEM|RFFDG)
/// reader/sender pair shares its request list under listlock, and the
/// loser's `while(semacquire(...) < 0)` retry spins forever on a
/// loud-None.  TSEMACQUIRE(52) stays loud-None (no measured caller).
/// Plan 09-05 (STD-K03) arms the segattach family — SEGATTACH(30),
/// SEGDETACH(31), SEGFREE(32) — by the owner's decision of 2026-11-29
/// (D-04, PROJECT.md's dated row); SEGFLUSH(33) stays loud-None.
/// The kernel's syscall attack surface is exactly the measured set.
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
    t[NSEC as usize] = Some(sys_nsec);
    t[SEGATTACH as usize] = Some(sys_segattach);
    t[SEGDETACH as usize] = Some(sys_segdetach);
    t[SEGFREE as usize] = Some(sys_segfree);
    t
};

/// The EC 0x15 entry (trap.rs routes here): number from frame.x0, dispatch,
/// result to frame.x0 (the restore tail's `ldp x0` pop propagates it to
/// user R0).
pub fn dispatch(frame: &mut TrapFrame) {
    port::smp::count(port::smp::CpuEvent::Syscall);
    let Some(mut proc) = proc::current() else {
        // An SVC with no current process is a kernel-orchestration bug
        // (dev_exec execs /init before any EL0 exists), never a user error.
        panic!("syscall dispatch with no current process (n={})", frame.x0);
    };
    let n = frame.x0;
    let result = match DISPATCH.get(n as usize) {
        Some(Some(handler)) => handler(frame, &mut proc),
        _ => {
            println!("syscall {n} unimplemented");
            proc.set_errstr("syscall not implemented");
            -1i64 as u64
        }
    };
    // NOTED's success path rewrote the live frame (the restored Ureg IS
    // the result) — the donor dosyscall special case (9front sysproc.c
    // `if(scallnr == NOTED) ... return 1`): dispatch returns WITHOUT the
    // frame.x0 writeback.  NOTED's ERROR returns (-1) left the frame
    // untouched and DO write back; NDFLT diverged inside the handler.
    if n == NOTED && result != -1i64 as u64 {
        return;
    }
    // EXITS never reaches here (it parks divergent); every other handler's
    // result rides frame.x0 back to user R0.
    frame.x0 = result;
}

/// Read the argument slots from user memory at SP+8 (the frozen ABI
/// formula: `(Sargs*)(frame.sp + 8)`; SP+0 is the reserved LR slot).  The
/// arg block is user memory too, so it is validated first.
///
/// Width discipline (donor-faithful): every slot is 8 bytes, but
/// int/uint-width arguments are stored by 7c with a 32-bit store that
/// leaves the slot's upper half as stack garbage — the donor's
/// `va_arg(list, int/uint)` reads only the slot's low half
/// (9front@350266104f arm64/include/u.h: `va_arg(list, mode)` with
/// sizeof(mode) == 4 reads `((mode*)list)[-2]`), so handlers must
/// likewise mask int-width args to 32 bits (await's buflen, errstr's
/// n, rfork's flag, the fd args, open's mode).  Pointer/vlong args
/// occupy the full slot.  **`long` is 32-bit in Plan 9 C on every arch
/// (7c SZ_LONG=4; only `vlong` is 64-bit) — pread/pwrite's `long n` is
/// a 32-bit arg on the wire and must be masked too** (a deep-recursion
/// smoke left pointer garbage in the reused stack pages, so an unmasked
/// n read as a huge value and the write failed silently — shallow stacks
/// never saw it because fresh demand-paged pages are zeroed).  (Arg0 is
/// always clean: the stub materializes it from R0, whose upper half the
/// caller's 32-bit op already zeroed.)
fn sargs_base(sp: u64) -> Option<u64> {
    sp.checked_add(8)
}

fn sargs(frame: &mut TrapFrame, proc: &mut Proc, arity: usize) -> Option<[u64; 5]> {
    let base = sargs_base(frame.sp)?;
    // Force resident + pin the syscall arg block on stack (plan 17-02, D-01:
    // stack pages may page out between syscalls).
    let block = UserSlice::new(proc, base, 8 * arity as u64).ok()?;
    let mut out = [0u64; 5];
    for (i, slot) in out.iter_mut().enumerate().take(arity) {
        *slot = block.read_u64(8 * i)?;
    }
    Some(out)
}

/// Copy a NUL-terminated user string into a kernel Vec, validating each
/// byte's page membership BEFORE reading it and bounding the
/// length at `max` (ERRMAX-ish — Plan 9's string ceiling).  The returned
/// bytes EXCLUDE the terminator.  The loop is homed in
/// usermem::UserString; this wrapper keeps the call sites' shape.
fn copy_user_str(proc: &mut Proc, va: u64, max: usize) -> Result<Vec<u8>, &'static str> {
    UserString::copy_from(proc, va, max)
}

fn finish_bind_or_mount(
    pgrp: &alloc::sync::Arc<port::mcslock::Lock<port::pgrp::Pgrp>>,
    slash: &Chan,
    dot: &Chan,
    mut src: Chan,
    old: &[u8],
    flag: u32,
    adopt_target_path: bool,
) -> core::result::Result<(), port::errstr::Words> {
    let tgt = match namec::namec(old, slash, dot, pgrp, NamecMode::MountTarget) {
        Ok(c) => c,
        Err(msg) => {
            port::namec::close_chan(&src);
            return Err(msg);
        }
    };
    if adopt_target_path {
        src.path = tgt.path.clone();
    }
    let pg = pgrp.clone();
    let node = LockNode::new();
    let mut guard = pg.lock(&node);
    let result = guard.bind_reclaim(src, &tgt, flag);
    drop(guard);
    // The resolved TARGET chan is never installed anywhere — close-dispatch it
    // (a mount-crossing resolution can leave a last-ref DEV_MNT fid on it; the
    // SOURCE is table-pinned on success by design).
    port::namec::close_chan(&tgt);
    match result {
        Ok((_, evicted)) => {
            for ch in &evicted {
                port::namec::close_chan(ch);
            }
            Ok(())
        }
        Err((msg, failed_src)) => {
            port::namec::close_chan(&failed_src);
            Err(port::errstr::Words::from(msg))
        }
    }
}

/// Error return: set the proc's errstr, return -1 on the wire.
fn err(proc: &mut Proc, msg: impl Into<port::errstr::Words>) -> u64 {
    proc.set_errstr_words(&msg.into());
    -1i64 as u64
}

/// err's dynamic twin (20-15, the x86_64 18-02 form): devcap's
/// FORMATTED error ("invalid capability %s@%s") carries user bytes the
/// port Result's `&'static str` cannot hold — devcap's CapErr
/// transports them and the pwrite arm lands them here verbatim (lossy
/// UTF-8: errstr is a diagnostic surface; real cap strings are ASCII).
fn err_dyn(proc: &mut Proc, msg: &str) -> u64 {
    proc.set_errstr(msg);
    -1i64 as u64
}

/// PWRITE(51): fd, buf, n, offset.  Offset -1 (u64::MAX) is the streaming
/// channel offset (Harvey libc write() = pwrite(fd, buf, n, -1LL));
/// the console ignores offsets (writes append), devroot is read-only,
/// devenv honors them (donor envwrite's grow-at-offset + streaming
/// advance), devpipe ignores them (donor qwrite — pipes are
/// streaming, there are no offsets).  n is a `long` — 32-bit in Plan 9 C
/// (SZ_LONG=4), so the wire slot's upper half is 7c garbage and must be
/// masked (the width discipline above).
///
/// The fd is held by a transient OP-REFERENCE (fd_op_ref/fd_op_done —
/// fdgrp.rs): the slot keeps its chan across a blocking write (devip's
/// buffer-full park, the pipe queue), so a shared-group sibling's
/// concurrent op on the same fd never sees an emptied slot — the
/// libthread interleave (aan: a blocked reader proc + the writer main
/// on one netfd) is exactly that shape; the pre-08-08 take/store
/// pattern's "pwrite: bad fd" wedge was its failure.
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

fn sys_pwrite(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 4) else {
        return err(proc, "pwrite: bad argument block");
    };
    let (fd, buf, n, off) = (args[0] & 0xffff_ffff, args[1], args[2] & 0xffff_ffff, args[3]); // fd is an int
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
                err_dyn(proc, &alloc::string::String::from_utf8_lossy(&msg))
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

/// PREAD(50): fd, buf, n, offset.  devroot chans read via the paqfs
/// reader's byte-granular read_at (offset -1 uses + advances the chan's
/// streaming offset); the device dispatch is port's (`namec::pread`: a
/// directory opened at a union reads through its members there).
/// n is a `long` — 32-bit in Plan 9 C, so the wire
/// slot's upper half is masked (same discipline as sys_pwrite).
///
/// The fd is held by a transient OP-REFERENCE (fd_op_ref/fd_op_done —
/// fdgrp.rs): the slot keeps its chan across the block, so a
/// shared-group sibling's concurrent op on the same fd (libthread's
/// shape — aan's reader/writer procs ride one netfd) never sees an
/// emptied slot; the fd-group lock is never held across the block.
fn sys_pread(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 4) else {
        return err(proc, "pread: bad argument block");
    };
    let (fd, buf, n, off) = (args[0] & 0xffff_ffff, args[1], args[2] & 0xffff_ffff, args[3]); // fd is an int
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
    match result {
        Ok(read) => read,
        Err(msg) => err(proc, msg),
    }
}

/// NOTIFY(28): handler VA (a full-width pointer arg).  nil clears the
/// handler (libc atnotify's notify(0)); otherwise the VA must be 4-aligned
/// and land inside the proc's OWN text segment (a process can
/// never install a handler pointing outside its image — the EL0 handler
/// redirect trusts only validated segment-internal VAs).  Stored on the
/// proc; trap.rs's deliver_notes redirects into it at the return-to-EL0
/// boundary.
fn sys_notify(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "notify: bad argument block");
    };
    let handler = args[0];
    if handler == 0 {
        proc.notify_handler = None;
        return 0;
    }
    if handler & 3 != 0 {
        return err(proc, "notify: misaligned handler");
    }
    // A byte of a page the image's table says executes (plan 09-18).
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
    /// NSAVE: the trampoline's arg0, the saved Ureg (R0 and [sp+8], with
    /// [sp] = 0).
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
    saved_pc: u64,
    pc_in_text: bool,
    stack: proc::notes::StackRange,
) -> Result<NotedPlan, &'static str> {
    // Outside a handler only NRSTR is legal (it returns from an NSAVE
    // trampoline, which runs with notes enabled again).
    if (!notified && action != trap::NRSTR) || nureg < 8 {
        return Err("noted: not notified");
    }
    // The saved Ureg is read only from the stack the delivery chose: a
    // tampered note_ureg names no other memory (PROC-04).
    if !proc::notes::saved_frame_in(stack, nureg, proc::notes::FRAME_SIZE) {
        return Err("noted: bad note stack");
    }
    let nsave = action == trap::NSAVE;
    // NSAVE restarts on the handler's stack: the donor's
    // sp = oureg - 4*BY2WD - ERRMAX (deliver_notes' handler sp).
    let resume_sp = if nsave { nureg.wrapping_sub(4 * 8 + ERRMAX as u64) } else { saved_sp };
    // The resume target is user memory on the same stack: a pointer for
    // NCONT/NRSTR, the trampoline's 32-byte homes for NSAVE.
    let resume = if nsave {
        proc::notes::resume_in(stack, resume_sp, 4 * 8)
    } else {
        proc::notes::resume_in(stack, resume_sp, 0)
    };
    if saved_pc & 3 != 0 || resume_sp & 7 != 0 || !pc_in_text || !resume {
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
/// delivered note.  All three read the saved Ureg (the 280 bytes
/// deliver_notes pushed — the frozen sizeof, NOT r9's 288 stride) and the
/// chain word just below it, validate the resume target BEFORE touching
/// anything, then:
/// - NCONT/NRSTR: the saved Ureg over the live frame, note_ureg popped to
///   the chain word, notified cleared — resume the interrupted code;
/// - NSAVE: the saved Ureg over the live frame, then a handler restarts
///   at its pc (the first handler retargets it) on the handler's own
///   stack — sp = nureg - 4*8 - ERRMAX (deliver_notes' handler sp), arg0
///   (R0 and [sp+8]) = nureg, [sp] = 0 — with notes enabled again;
///   note_ureg stays so the trampoline's NRSTR returns through it.
///
/// The interrupted code's FP/SIMD state goes back (the donor's fpunoted)
/// only while a handler is running: an NRSTR after NSAVE finds it back
/// already.  Success takes dispatch's no-writeback special path (the
/// donor dosyscall NOTED case).  NDFLT(1) exits with the delivered note.
fn sys_noted(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "noted: bad argument block");
    };
    let action = args[0] & 0xffff_ffff; // noted's action is an int
    match action {
        trap::NCONT | trap::NRSTR | trap::NSAVE => {
            if !proc.notified && action != trap::NRSTR {
                return err(proc, "noted: not notified");
            }
            // The saved Ureg is kernel-tracked (the donor's up->noteureg):
            // libc's noted(action) passes NO pointer.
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
            // [nureg-8, nureg+280): force resident + pin (plan 17-02, D-01:
            // stack pages may page out while the note handler runs).
            let saved = match UserSlice::new(proc, nureg - 8, 8 + trap::UREG_SIZE as u64)
            {
                Ok(s) => s,
                Err(_) => return err(proc, "noted: bad saved ureg"),
            };
            let prev = saved.read_u64(0).expect("chain word in range");
            let saved_sp = saved.read_u64(8 + 248).expect("ureg->sp in range"); // ureg->sp
            let saved_pc = saved.read_u64(8 + 256).expect("ureg->pc in range"); // ureg->pc
            let mut ureg = [0u8; trap::UREG_SIZE];
            ureg.copy_from_slice(&saved.as_slice()[8..]);
            // Validate the resume target BEFORE committing (the donor
            // noted()'s okaddr + alignment checks, so a bad saved frame
            // leaves the live frame untouched and the -1 writeback is
            // truthful).
            let in_text =
                proc.segments.as_ref().is_some_and(|s| s.image.is_exec(saved_pc as usize));
            let plan = match plan_noted(
                action,
                proc.notified,
                nureg,
                prev,
                saved_sp,
                saved_pc,
                in_text,
                stack,
            ) {
                Ok(p) => p,
                Err(e) => return err(proc, e),
            };
            let resume_sp = plan.resume_sp;
            if plan.nsave_arg.is_some() {
                // The trampoline's arg homes: [sp] = 0 (no return pc),
                // [sp+8] = the saved Ureg (arg0).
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
            // restore_from_saved rebuilds the psr from the user-writable
            // copy (condition flags only — trap.rs user_return_psr).  The
            // saved `type` field stays informational-only (aarch64/ABI.md
            // documents it as such).
            frame.restore_from_saved(&ureg);
            if let Some(arg) = plan.nsave_arg {
                frame.sp = resume_sp;
                frame.x0 = arg;
            }
            proc.note_ureg = plan.note_ureg;
            // Allow the next note (the donor's up->notified = 0).
            proc.notified = false;
            0
        }
        trap::NDFLT => {
            // Exit with the delivered note's message (the donor pexit
            // shape).  Diverges.
            let msg = proc.last_note;
            let len = proc.last_note_len;
            exit_tail(proc, &msg[..len]);
        }
        _ => err(proc, "noted: bad action"),
    }
}

/// OPEN(14): path, mode.  EVERY path
/// resolves through the namespace core — namec + the proc's mount table —
/// and the resolved chan opens via the per-device dispatch
/// (namec::open_chan).  The retired scaffolding routed paths by literal
/// name matching; the namespace core is the only resolver (no
/// name-matching fallback, never extended for new devices).
/// Installed in the lowest free fd slot.
fn sys_open(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "open: bad argument block");
    };
    let (path_va, mode) = (args[0], (args[1] & 0xffff_ffff) as u32); // mode is an int (width discipline)
    let path = match copy_user_str(proc, path_va, PATHMAX) {
        Ok(path) => path,
        Err(msg) => return err(proc, msg),
    };

    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err(proc, "open: no namespace (pre-exec)");
    };
    // NO pgrp lock is held across resolution or the open — namec
    // consults the mount table under per-consult snapshots, and
    // open_chan's Topen RPC blocks mid-syscall (sys_mount's documented
    // discipline, applied uniformly).
    let c = match namec::namec(&path, slash, dot, &proc.pgrp, NamecMode::Open) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let opened = match namec::open_chan(&c, mode) {
        Ok(c) => c,
        Err(msg) => {
            // The resolved chan never reaches an fd
            // on the error exit — close-dispatch it (a walked DEV_MNT
            // chan holds a server-side fid; clunk_if_last's count check
            // makes other devices no-ops).
            port::namec::close_chan(&c);
            return err(proc, msg);
        }
    };

    match proc.fd_install_lowest(opened) {
        Some(slot) => slot,
        None => err(proc, "open: no free fd"),
    }
}

/// BIND(2): name, old, flag.  Both path strings cross the trust boundary:
/// sargs + validate_user_range BEFORE any kernel deref.  The source
/// resolves with the union-head redirect (donor
/// namec's Abind domount); the target NEVER redirects (Amount — stacked
/// binds attach to the original directory) and must EXIST
/// (MCREATE permits later creation IN the mounted dir; it never conjures
/// the mount target).  The dir/file agreement + order-bit semantics are
/// cmount's, ported in pgrp::bind.
fn sys_bind(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 3) else {
        return err(proc, "bind: bad argument block");
    };
    let (name_va, old_va, flag) = (args[0], args[1], (args[2] & 0xffff_ffff) as u32); // flag is an int
    // 9k bindmount: unknown bits and BEFORE|AFTER together are Ebadarg.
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
    // Both resolves run WITHOUT the pgrp lock held (namec's
    // per-consult snapshots; a mount-crossing walk is a devmnt Twalk RPC
    // that blocks mid-syscall); the lock covers the mount-table INSERT
    // only.
    let src = match namec::namec(&name, slash, dot, &proc.pgrp, NamecMode::BindSource) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let pg = proc.pgrp.clone();
    let res = finish_bind_or_mount(&pg, slash, dot, src, &old, flag, false);
    match res {
        Ok(()) => 0,
        Err(msg) => err(proc, msg),
    }
}

/// CHDIR(3): path (callers: ps's /proc chdir, newns's cd).
/// 9k syschdir: namec with Atodir semantics (NO mount-point redirect —
/// "directories are left before the mount point, so one may mount on /
/// or . and see the effect"), the target must be a directory, then
/// up->dot = c.
fn sys_chdir(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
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
    // Resolution runs WITHOUT the pgrp lock held (namec's
    // per-consult snapshots).
    let c = match namec::namec(&path, slash, dot, &proc.pgrp, NamecMode::ToDir) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    if c.qid.typ & port::dat::QTDIR == 0 {
        // The resolved chan is dropped on the error
        // exit — close-dispatch it first (a walked DEV_MNT fid's only
        // ref is this local).
        port::namec::close_chan(&c);
        return err(proc, "chdir: not a directory");
    }
    // The REPLACED dot's fid ref leaves with it —
    // close-dispatch the old dot (clunk_if_last's count check protects a
    // shared/rfork-dup'd dot).
    if let Some(old) = proc.dot.replace(c) {
        port::namec::close_chan(&old);
    }
    0
}

/// UNMOUNT(35): name, old (boot's settime /tmp
/// handling).  9k sysunmount + cunmount, the donor arg shape (sysfile.c):
/// `old` (arg 1) is the MOUNT POINT, resolved Amount (no final redirect);
/// `name` (arg 0) is the MOUNTED SOURCE, resolved Aopen/OREAD (opening
/// is the only way at the real Chan for /srv/cs-style names); name == nil
/// removes the whole mount point.  "Not a mount point" / "not in the
/// union" are loud errors.  (The pre-19-10 shape resolved the args with
/// swapped modes; aligned to the donor with the identity-keyed consults.)
fn sys_unmount(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "unmount: bad argument block");
    };
    let (name_va, old_va) = (args[0], args[1]);

    if proc.slash.is_none() || proc.dot.is_none() {
        return err(proc, "unmount: no namespace (pre-exec)");
    }
    // Copy user path strings BEFORE borrowing slash/dot so `copy_user_str`
    // can demand-page swapped user string pages cleanly.
    let old = match copy_user_str(proc, old_va, PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };
    let name_opt = if name_va == 0 {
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
    // Both resolves run WITHOUT the pgrp lock held (namec's
    // per-consult snapshots); the lock covers the mount-table REMOVAL
    // only.
    let tgt = match namec::namec(&old, slash, dot, &proc.pgrp, NamecMode::MountTarget) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let from = if let Some(name) = name_opt {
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

/// FVERSION(40): fd, msize, version, nversion.  Donor sysfversion
/// (9k sysauth.c):
/// `int fversion(int fd, u32int msize, char *version, int nversion)` —
/// negotiate the 9P session over the fd's chan (devmnt::fversion, the
/// mntversion port) and write back the negotiated version string,
/// returning its length.  The fd must be a 9P-capable connection open
/// ORDWR (the connectembed pipe end).  The version buffer is
/// validated + forced resident BEFORE the kernel reads/writes it (the
/// cold-buffer class); the donor's Ebadarg NUL check is ported
/// (the buffer carries the REQUESTED version string — "" means the
/// "9P2000" default; anything else is rejected, the donor's
/// "bad 9P version specification").
fn sys_fversion(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 4) else {
        return err(proc, "fversion: bad argument block");
    };
    // fd, msize, nversion are int-width (the width discipline); version is
    // a full pointer.
    let (fd, msize, ver_va, nver) =
        (args[0] & 0xffff_ffff, (args[1] & 0xffff_ffff) as u32, args[2], args[3] & 0xffff_ffff);
    if nver == 0 {
        return err(proc, "fversion: zero-length version buffer");
    }
    // One fused constructor covers the read of the
    // requested version string AND the negotiated write-back (the buffer
    // is read+written, so the writable variant covers both).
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

/// MOUNT(46): fd, afd, old, flag, aname
/// (nsinit's `mount(fd, -1, "/root", MREPL|MCREATE, rp)` and settime's
/// second mount onto /tmp via #s/boot).  Donor sysmount + bindmount's
/// ismount arm (9k sysfile.c): validate the flags (bindmount's Ebadarg
/// shape), the fd must be a 9P connection (auto-version when fversion
/// never ran — the donor mntattach's Enoversion fallback), Tattach over
/// the session with afid = NOFID (afd ≠ -1 is loud-unsupported — the
/// no-auth era), then the mount-table insertion at the resolved target
/// with the frozen flag semantics (pgrp::bind — MountTarget resolution,
/// dir/file agreement, MREPL/MBEFORE/MAFTER order, MCREATE recorded).
fn sys_mount(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 5) else {
        return err(proc, "mount: bad argument block");
    };
    // fd, afd, flag are int-width (the width discipline); old/aname are
    // full pointers.
    let (fd, afd, old_va, flag, aname_va) = (
        args[0] & 0xffff_ffff,
        (args[1] & 0xffff_ffff) as u32 as i32,
        args[2],
        (args[3] & 0xffff_ffff) as u32,
        args[4],
    );
    // 9k bindmount: unknown bits and BEFORE|AFTER together are Ebadarg.
    if flag & !MMASK != 0 || (flag & MORDER) == (MBEFORE | MAFTER) {
        return err(proc, "mount: bad flags");
    }
    if afd != -1 {
        return err(proc, "mount: auth fd unsupported this era (D-02)");
    }
    let old = match copy_user_str(proc, old_va, PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };
    let aname = match copy_user_str(proc, aname_va, PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };

    // The fd's session — checked out only for the lookup (the RPC IO rides
    // the session's own chan reference; a minimal checkout window).
    let Some(mut chan) = proc.fd_take(fd) else {
        return err(proc, "mount: bad fd");
    };
    let legacy_wire = chan.untrusted_wire;
    if proc.no_legacy && legacy_wire {
        proc.fd_store(fd, chan);
        return err(proc, "mount: permission denied: RFNOLEGACY");
    }
    // 20-15 (x86_64 19-08): a DEVSSL data chan is a mountable 9P
    // connection too (cpu -R mounts the client's exportfs over the
    // encrypted session — the ssl fd fversion'd into a session first;
    // port::devmnt's ChanIo already dispatches devssl read/write).
    if (chan.dev != DEV_PIPE && chan.dev != DEV_SSL)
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

    // Tattach (blocks mid-syscall — the pipe read schedules the server
    // proc; NO pgrp lock is held across the RPC).
    let mut mnt_chan = match port::devmnt::attach(&mnt, &aname) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    mnt_chan.untrusted_wire = legacy_wire;

    // Resolve the target (MountTarget — never redirect; stacked mounts
    // attach to the original directory) and insert the entry.  The
    // resolve runs WITHOUT the pgrp lock held (namec's per-consult
    // snapshots — a mount-crossing walk RPCs); the lock covers the
    // mount-table INSERT only.
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        port::namec::close_chan(&mnt_chan);
        return err(proc, "mount: no namespace (pre-exec)");
    };
    let pg = proc.pgrp.clone();
    let res = finish_bind_or_mount(&pg, slash, dot, mnt_chan, &old, flag, true);
    match res {
        Ok(()) => 0,
        Err(msg) => err(proc, msg),
    }
}

/// STAT(42): path, buf, n.  namec with Aaccess semantics (the final
/// component DOES cross
/// to the union head), then the device's stat op writes the stat(5) wire
/// bytes; the return is the byte count (the donor sysstat contract).
/// The path string AND the output buffer (writable) validate
/// before any kernel deref.  The donor's dirsetname fix-up is a no-op for
/// every device this era (each serves the canonical name already) and is
/// deliberately omitted.
fn sys_stat(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 3) else {
        return err(proc, "stat: bad argument block");
    };
    let (path_va, buf_va, n) = (args[0], args[1], args[2] & 0xffff_ffff); // n is an int (width discipline)
    let path = match copy_user_str(proc, path_va, PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };
    // The output buffer's validation + residency
    // (the cold-buffer class) are fused in the constructor.
    let mut sb = match UserSliceMut::new(proc, buf_va, n) {
        Ok(b) => b,
        Err(_) => return err(proc, "stat: bad user buffer"),
    };
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err(proc, "stat: no namespace (pre-exec)");
    };
    // Resolution runs WITHOUT the pgrp lock held (namec's
    // per-consult snapshots; a mount-crossing walk RPCs mid-syscall).
    let c = match namec::namec(&path, slash, dot, &proc.pgrp, NamecMode::Open) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    // The resolved chan is never fd-installed here —
    // close-dispatch it after the stat (a walked DEV_MNT chan holds a
    // server-side fid; its only ref is this local).
    let result = namec::stat_chan(&c, sb.as_slice_mut());
    port::namec::close_chan(&c);
    match result {
        Ok(count) => count,
        Err(msg) => err(proc, msg),
    }
}

/// FSTAT(43): fd, buf, n.  The open fd's
/// chan stats through the same device dispatch (the donor sysfstat shape
/// — no namec, no mount crossing: the chan already resolved at open).
/// devroot's stat reads the chan's paqfs entry, so DEV_ROOT stats go
/// through the OPEN fd's chan, never a fresh walk; the other devices'
/// stats read qid/dev only.  The fd is held by a transient op-reference
/// (fd_op_ref/fd_op_done, pread's shape — the donor's fdtochan incref):
/// the slot keeps its chan while the stat runs, so on a table a
/// family's threads share it is never seen empty.
fn sys_fstat(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 3) else {
        return err(proc, "fstat: bad argument block");
    };
    let (fd, buf_va, n) = (args[0] & 0xffff_ffff, args[1], args[2] & 0xffff_ffff); // fd, n are ints
    // The output buffer's validation + residency
    // (the cold-buffer class) are fused in the constructor.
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
/// nicety; the wire-shape check is the load-bearing half ported here:
/// a ring-3-supplied buffer never reaches a device arm unvalidated.)
/// The x86_64 valid_stat_wire, ported unchanged.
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
/// Tremove); every device without an arm refuses LOUDLY naming the
/// gap — never a silent 0.  The x86_64 remove_chan.
fn remove_chan(c: &Chan) -> Result<u64, &'static str> {
    port::namec::remove_chan(c).map(|_| 0)
}

/// The per-device wstat routing (the donor's dev->wstat dispatch at
/// wstat()'s c->dev->wstat(c, p, n), sysfile.c:1390).  NO device ports
/// a wstat arm this era (x86_64 parity), so the routing refuses LOUDLY
/// for every device; a ported arm joins as a match arm here.
fn wstat_chan(_c: &Chan, _stat: &[u8]) -> Result<u64, &'static str> {
    Err("wstat: device does not implement wstat")
}

/// REMOVE(25): path.  Donor sysremove (sysfile.c:1333-1366): namec
/// walks the path (NO open — the walk only, the donor's Aremove), the
/// device's remove arm runs, return 0.  The donor's mount-point guard
/// (Eismtpt) rides the Chan ismtpt flag r9 does not carry this era
/// (x86_64 parity).
fn sys_remove(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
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

/// WSTAT(44) and _WSTAT(26): name, edir, nedir — donor syswstat
/// (sysfile.c:1399-1423): validate the user Stat buffer FIRST
/// (validaddr + validstat), then namec the name (the donor's Aaccess —
/// the open-style union redirect), then the device wstat arm.  The
/// wire result is the device's count (0/positive on success; -1 +
/// errstr here on every failure shape this era).
fn sys_wstat(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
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
fn sys_fwstat(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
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
/// donor's order (validation BEFORE any device routing).  The length
/// cap is statcheck's own (2 + the u16 size field): any larger n is
/// malformed by construction, rejected before the copy.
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

/// BRK_(24): addr (malloc's pool growth rides it —
/// sbrkalloc's sbrk→brk_ — and boot's dirstat mallocs depend on it).
/// Donor sysbrk_ (9k sysseg.c): ibrk(addr, BSEG) —
/// set the heap's top (an a.out's bss); libc's sbrk needs 0/-1.  Growth pages
/// demand-fault as zero pages (the Bss class covers the extended range);
/// a shrink only lowers the recorded break (mapped pages stay mapped —
/// the donor mfreeseg's them; malloc never shrinks this era).  The break
/// never crosses USTOP (the stack-growth bound — the donor's Esoverlap
/// check's segment).
fn sys_brk_(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "brk: bad argument block");
    };
    let addr = args[0] as usize; // a full-width pointer arg (no masking)
    if proc.segments.is_none() {
        return err(proc, "brk: no segments (pre-exec)");
    }
    if addr == 0 {
        return 0; // no-op (libc never passes 0; defensive)
    }
    let (heap_base, old_end) = {
        let segs = proc.segments.as_ref().unwrap();
        (segs.heap.0.start, segs.heap.0.end)
    };
    if addr < heap_base {
        return err(proc, "brk: address below the heap base");
    }
    if addr > exec::USTOP {
        return err(proc, "brk: out of memory");
    }
    // Plan 09-05: the break cannot grow into an attached segment — the
    // heap and the segments share the room below USTOP.
    if port::attach::break_meets_segment(&proc.segments.as_ref().unwrap().attached, old_end, addr)
    {
        return err(proc, "brk: segments overlap");
    }
    match proc.rfmem_family {
        // The ordinary private shape: move the caller's break only;
        // growth pages fault in lazily on touch (shrink releases above new end).
        None => {
            let page = port::mem::PAGE_SIZE_4K;
            let new_pg = addr.next_multiple_of(page);
            let old_pg = old_end.next_multiple_of(page);
            if new_pg < old_pg {
                proc.release_pages(new_pg, old_pg);
            }
            proc.segments.as_mut().unwrap().heap.0.end = addr;
            0
        }
        // The RFMEM family shape (the donor's shared-segment break):
        // every member's break moves together and growth pages are born
        // shared — ping's sender-malloc'd request nodes are readable by
        // the receiver.  proc.rs's rfmem_brk_set does the maps and the
        // end moves (with a full unwind on failure).
        Some(family) => match proc::rfmem_brk_set(family, old_end, addr) {
            Ok(()) => 0,
            Err(msg) => err(proc, msg),
        },
    }
}

/// The semaphore word (a user `int` — 4 bytes, little-endian on
/// aarch64, the native word order) as the atomic it is: several
/// processors change one word at once (an RFMEM family contending on
/// libc's `Lock`), and both syscalls below refuse an address that is
/// not four-aligned.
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
/// pairing is in sys_semacquire's loop and proc::block()).
///
/// Until 2026-12-06 this was a load, a test and a store — the donor's
/// three lines without its `cmpswap` (the x86_64 port's shape, found
/// there first: CI's quick gate under TCG, `GATE-FAIL rio-not-serving`,
/// and `semrace`'s counts).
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
/// mapping_log.  The semaphore's wait-queue key is the word's PHYSICAL
/// address: RFMEM family members map the same PA (one queue per WORD),
/// while unrelated procs reusing the VA name different PAs and never
/// meet.
fn sem_word_pa(proc: &Proc, va: u64) -> Option<u64> {
    let va = va as usize;
    crate::maplog::lookup_mapping(&proc.mapping_log, va)
        .map(|m| m.phys as u64 + (va - m.va) as u64)
}

/// SEMACQUIRE(37): addr, block.  The donor's syssemacquire (9k
/// sysproc.c): a counting semaphore whose WORD lives in user memory
/// (libc Lock.sem — ping's listlock is the 08-04 gate's caller).  Fast
/// path: decrement a positive word and return 1.  Contended path
/// (block != 0): register the caller on the word's PA BEFORE EACH block
/// (sem_wake consumes registrations as it wakes, so a woken waiter that
/// loses the unit race re-registers on its next block — the
/// register → check → block loop is wakeup-loss-free) and block in
/// block(), re-checking on wake (spurious-allowed).  Returns 1 on
/// acquire, 0 when block == 0 and the word is exhausted.  Era limit:
/// the donor's note-interruptible sleep is NOT reproduced — r9's block
/// is uninterruptible (a note queued mid-wait delivers at the syscall's
/// return), so libc's `while(semacquire(...) < 0)` retry shape never
/// fires here.
///
/// SMP-03 (D-22): `port::smp::prepare_block()` clears this proc's
/// wake_pending BEFORE the pid enters the SEM_WAITERS registry, so a
/// semrelease on another CPU that lands after the registration either
/// readies this proc (Blocked → Ready under PROC_TABLE) or leaves
/// wake_pending for block() to consume — no interleave parks the waiter
/// past its wake.
fn sys_semacquire(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "semacquire: bad argument block");
    };
    let addr = args[0]; // a full-width pointer arg (no masking)
    let block = args[1] & 0xffff_ffff; // block is an int (width discipline)
    // The donor's entry validation (syssemacquire): evenaddr for an int,
    // a writable in-segment word, a never-negative value.
    if addr & 3 != 0 {
        return err(proc, "bad arg in system call");
    }
    let mut word = match UserSliceMut::new(proc, addr, 4) {
        Ok(w) => w,
        Err(_) => return err(proc, "bad arg in system call"),
    };
    if sem_word_read(&word) < 0 {
        return err(proc, "bad arg in system call");
    }
    // The fast path — the uncontended acquire (a private-memory lock is
    // never contended at all; an RFMEM lock usually isn't either).
    if sem_try_acquire(&mut word) {
        return 1;
    }
    if block == 0 {
        return 0;
    }
    // The word is resident (the constructor forced it), so the PA lookup
    // cannot fail.
    let Some(pa) = sem_word_pa(proc, addr) else {
        return err(proc, "bad arg in system call");
    };
    loop {
        // Register BEFORE every block: sem_wake CONSUMES registrations
        // when it picks its wakers, so a woken waiter that loses the unit
        // race must RE-register before re-blocking — without this the
        // re-block is unregistered and no future release ever finds the
        // waiter (a permanent wedge).  prepare_block → register → check →
        // block per iteration is wakeup-loss-free (SMP-03, D-22): the
        // releaser's wake_locked publishes wake_pending under PROC_TABLE,
        // which block() consumes under the same lock.
        port::smp::prepare_block();
        proc::sem_register_waiter(pa, proc.pid);
        if sem_try_acquire(&mut word) {
            break;
        }
        proc::block();
    }
    proc::sem_deregister_waiter(pa, proc.pid);
    1
}

/// The donor's release is a cmpswap add (`while(!cmpswap(addr, value,
/// value+delta))`): two releases on two processors must both land, a
/// negative word or delta is rejected, and `i32` overflow is refused
/// instead of panicking or wrapping the semaphore negative.
fn sem_try_release(word: &core::sync::atomic::AtomicI32, delta: i32) -> Result<i32, &'static str> {
    if delta < 0 {
        return Err("bad arg in system call");
    }
    let mut cur = word.load(Ordering::SeqCst);
    loop {
        if cur < 0 {
            return Err("bad arg in system call");
        }
        let next = cur.checked_add(delta).ok_or("bad arg in system call")?;
        match word.compare_exchange_weak(cur, next, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return Ok(next),
            Err(observed) => cur = observed,
        }
    }
}

/// SEMRELEASE(38): addr, delta.  The donor's syssemrelease: add `delta`
/// to the word, then wake up to `delta` waiters registered on the
/// word's PA (registration order, the donor semwakeup's list walk).
/// Returns the new value (the donor's `value+delta` wire result).
fn sys_semrelease(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "semrelease: bad argument block");
    };
    let addr = args[0]; // a full-width pointer arg (no masking)
    let delta = (args[1] & 0xffff_ffff) as i32; // delta is an int
    if addr & 3 != 0 {
        return err(proc, "bad arg in system call");
    }
    let word = match UserSliceMut::new(proc, addr, 4) {
        Ok(w) => w,
        Err(_) => return err(proc, "bad arg in system call"),
    };
    let Some(pa) = sem_word_pa(proc, addr) else {
        return err(proc, "bad arg in system call");
    };
    let Ok(new) = sem_try_release(sem_word(&word), delta) else {
        return err(proc, "bad arg in system call");
    };
    proc::sem_wake(pa, delta as u64);
    new as u64
}

/// EXEC's argv staging: the path string + the NUL-terminated argv
/// block out of user memory, everything COPIED to kernel memory before
/// exec_replace runs (the replacement frees the old image's pages,
/// which is where the arguments lived).  Both args cross the trust
/// boundary: the path string and the argv block + every pointed-to
/// string are validated against the proc's segment map before copying,
/// with argc bounded at 32 and each arg at 128 bytes.  Order-stable by
/// construction (the walk ascends the argv array; each string copies in
/// turn).  The x86_64 copy_exec_args, with the aarch64 errstr for a bad
/// argv slot kept.
pub(crate) fn copy_exec_args(
    proc: &mut Proc,
    path_va: u64,
    argv_va: u64,
) -> Result<(Vec<u8>, Vec<Vec<u8>>), &'static str> {
    const MAX_EXEC_ARGS: usize = 32;
    const MAX_EXEC_ARG_LEN: usize = 128;
    let path = copy_user_str(proc, path_va, PATHMAX)?;
    let mut argv: Vec<Vec<u8>> = Vec::new();
    if argv_va != 0 {
        loop {
            if argv.len() >= MAX_EXEC_ARGS {
                return Err("exec: too many args");
            }
            let slot_va =
                argv_va.checked_add(8 * argv.len() as u64).ok_or("exec: bad argv block")?;
            // Force resident + pin the argv slot (plan 17-02, D-01).
            let slot = UserSlice::new(proc, slot_va, 8).map_err(|_| "exec: bad argv block")?;
            let ptr = slot.read_u64(0).ok_or("exec: bad argv block")?;
            if ptr == 0 {
                break;
            }
            argv.push(copy_user_str(proc, ptr, MAX_EXEC_ARG_LEN)?);
        }
    }
    Ok((path, argv))
}

/// Open `path` for exec and build its byte backing (sys_exec's
/// resolution step, factored out so the #! pre-pass can re-resolve an
/// interpreter the same way — the x86_64 exec_backing_for).
///
/// Resolve through the NAMESPACE —
/// namec + the proc's mount table — so an exec path crosses mounts
/// (execinit's /arm64/init through the union-mounted /; init's
/// /bin/rc through the post-newns /bin union into the mounted tree).
/// The old devroot-only prefix walk is retired (resolution lives in
/// the namespace core).
/// NO pgrp lock is held across resolution, open, or stage —
/// namec consults under per-consult snapshots; a devmnt open/read RPCs
/// and BLOCKS mid-syscall (the pipe read schedules the server proc).
fn exec_backing_for(proc: &mut Proc, path: &[u8]) -> Result<ByteBacking, port::errstr::Words> {
    /// The whole-file staging ceiling for a MOUNTED binary (read
    /// eagerly at exec because the trap-context pager never RPCs) — far
    /// past every subset binary (rc is ~250 KB), bounded so an untrusted
    /// server can never stream the kernel into an unbounded allocation.
    const EXEC_STAGE_CAP: usize = 16 * 1024 * 1024;
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return Err(port::errstr::Words::from("exec: no namespace (pre-exec)"));
    };
    let c = namec::namec(path, slash, dot, &proc.pgrp, NamecMode::Open)?;
    let mut opened = match namec::open_chan(&c, OEXEC) {
        Ok(c) => c,
        Err(msg) => {            // The walked chan is walked-past on the
            // error exit too — close-dispatch it (clunk_if_last's count
            // check protects non-DEV_MNT chans).
            port::namec::close_chan(&c);
            return Err(port::errstr::Words::from(msg));
        }
    };
    // The walked chan is walked-past once the open
    // SHARES its fid's Arc — close-dispatch it now so the fid's last ref
    // (the opened chan's, below) Tclunks exactly once.  Without this the
    // shared count strands the fid at close time (a per-command leak).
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
                match port::devmnt::read_all(&opened, EXEC_STAGE_CAP) {
                    Ok(bytes) => ByteBacking::Mnt { file: alloc::sync::Arc::new(bytes) },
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
    // The exec chan is a transient (never fd-installed): close-dispatch it
    // (devmnt Tclunks the fid — the staged bytes now own the content).
    port::namec::close_chan(&opened);
    Ok(backing)
}

/// EXEC(7): path, argv — 2 syscall args (libc `exec(char *name,
/// char *argv[])`).  Donor semantics: returns ONLY on failure (-1/errstr,
/// old image intact); on success exec::exec_with_shebang (the #! pre-pass,
/// then exec_replace) rewrites the live trap frame (R0 = tos, SP → new seed
/// stack, PC = new entry, PSR = 0) and the dispatch return erets into the
/// new image.
///
/// copy_exec_args stages the user arguments into kernel memory and
/// exec_backing_for resolves the path through the namespace (and, as the
/// pre-pass's resolver, each #! interpreter); all of it runs before
/// exec_replace frees the old image.
fn sys_exec(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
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
    let leaf = path.split(|&b| b == b'/').filter(|c| !c.is_empty()).last().unwrap_or(&path[..]);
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
        // dispatch writes frame.x0 = tos_va — the same value exec_replace
        // seeded into the frame's x0, so the writeback agrees by
        // construction and the eret enters the new image with R0 = tos.
        Ok(tos_va) => tos_va,
        Err(msg) => err(proc, msg),
    }
}

/// CLOSE(4): drop the fd slot.
fn sys_close(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "close: bad argument block");
    };
    let fd = args[0] & 0xffff_ffff; // fd is an int (width discipline)
    match proc.fd_take(fd) {
        Some(c) => {
            // The close dispatch (the donor's devclose) — a pipe
            // end's close decrements the open count and the last one
            // hangs the peer's read queue up (the EOF path).
            port::namec::close_chan(&c);
            0
        }
        None => err(proc, "close: bad fd"),
    }
}

/// PIPE(21): fd-array-ptr (the connectembed substrate — the ONE
/// connectembed pipe).  Donor
/// syspipe (9k sysfile.c): attach a FRESH pipe ("#|" — one Pipe per
/// attach, never shared across attaches), walk data/data1, open both
/// ORDWR, install the pair at the two lowest free slots (found BEFORE
/// anything installs — a one-slot table fails with a named errstr and
/// consumes nothing), and write the two fds back through the validated
/// user array (two 32-bit ints — the width discipline).
///
/// The ends reference the ONE Arc-shared Pipe: writes on end
/// i land in the queue end 1-i reads; fork/dup clone the Arc, never the
/// bytes.
fn sys_pipe(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "pipe: bad argument block");
    };
    let arr_va = args[0];
    // The fd array's validation + residency are
    // fused in the constructor (the cold-buffer class).
    let mut arr = match UserSliceMut::new(proc, arr_va, 8) {
        Ok(a) => a,
        Err(_) => return err(proc, "pipe: bad fd array"),
    };
    // The pipe pair (the registry '|' twin — a fresh attach per call).
    let dir = port::devpipe::attach();
    let c0 = match port::devpipe::walk(&dir, b"data") {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let c1 = match port::devpipe::walk(&dir, b"data1") {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    // Both ends opened, then the pair found AND filled under the one
    // lock (the donor's newfd2): the table is the family's threads' one.
    let e0 = match namec::open_chan(&c0, port::dat::ORDWR) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let e1 = match namec::open_chan(&c1, port::dat::ORDWR) {
        Ok(c) => c,
        Err(msg) => {
            // Balance e0's open before failing (the close dispatch).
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

/// DUP(5): oldfd, newfd (connectembed's child dups the pipe ends onto
/// 0/1).  Donor sysdup
/// (9k sysfile.c): the old fd's chan is ref-cloned (an open pipe end's
/// count bumps — the Arc is shared, never the bytes); newfd == -1
/// installs at the lowest free slot; an occupied newfd is EVICTED and
/// close-dispatched AFTER the install ("close after dup'ing, so
/// date > #d/1 works").  Returns newfd.
fn dup_fd(proc: &mut Proc, old: u64, new: i32) -> Result<u64, &'static str> {
    let Some(c) = proc.fd_ref_clone(old) else {
        return Err("dup: bad old fd");
    };
    if new == -1 {
        return proc.fd_install_lowest(c).ok_or("dup: no free fd");
    }
    if new < 0 {
        port::namec::close_chan(&c);
        return Err("dup: bad new fd");
    }
    match proc.fd_install_at(new as u64, c) {
        Some(evicted) => {
            if let Some(old_chan) = evicted {
                port::namec::close_chan(&old_chan);
            }
            Ok(new as u64)
        }
        None => Err("dup: bad new fd"),
    }
}

fn sys_dup(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "dup: bad argument block");
    };
    let (old, new) = (args[0] & 0xffff_ffff, (args[1] & 0xffff_ffff) as u32 as i32); // both ints
    match dup_fd(proc, old, new) {
        Ok(slot) => slot,
        Err(msg) => err(proc, msg),
    }
}

/// CREATE(22): path, mode, perm (callers: every env-var set + boot's
/// srvcreate).  Donor syscreate +
/// chan.c's Acreate: resolve the PARENT (open-style union redirect), then
/// if the final component EXISTS open it OTRUNC (unless OEXCL → Eexist),
/// else dispatch the device's create op (devenv/devsrv are this era's
/// creators; a device without a create op errors loudly).  The donor's
/// create-then-fail retry (the create/create race) is unreachable this
/// era: syscalls are serialized.  Directory creates (perm&DMDIR) ride
/// the perm word to the device, which accepts or refuses them (mkdir
/// through a ramfs mount).  The final-component probe and create go
/// through the union twins, so a create through a union lands in the
/// first member that allows creates (MCREATE).
fn sys_create(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 3) else {
        return err(proc, "create: bad argument block");
    };
    let (path_va, mode, perm) = (args[0], (args[1] & 0xffff_ffff) as u32, (args[2] & 0xffff_ffff) as u32); // mode/perm are ints
    let path = match copy_user_str(proc, path_va, PATHMAX) {
        Ok(path) => path,
        Err(msg) => return err(proc, msg),
    };
    // Split parent/final at the last '/': "#s/boot" → ("#s", "boot");
    // "/env/x" → ("/env", "x"); "/x" → ("/", "x"); bare "x" → the dot
    // (no measured bare caller this era; the dot redirect below keeps it
    // correct).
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
    // for device-attach roots.  final_name is non-empty, so path is too.
    let nomount = path[0] == b'#';
    // Resolution runs WITHOUT the pgrp lock held — namec consults
    // under per-consult snapshots, and the dot-redirect consult below
    // snapshots under a scoped lock, dropping it BEFORE the fid-clone (a
    // devmnt zero-name Twalk RPC).  walk_one/open_chan/create_chan run
    // lock-free (a DEV_MNT parent's walk/create RPCs mid-syscall).
    let parent = match split {
        Some(0) => namec::namec(b"/", slash, dot, &proc.pgrp, NamecMode::Open),
        Some(i) => namec::namec(&path[..i], slash, dot, &proc.pgrp, NamecMode::Open),
        None => {
            // The dot itself, with the open-mode final redirect (a dot
            // covered by a mount point creates in the union head).
            // A DEV_MNT head is fid-CLONED, never bare-dup'd (the
            // mount-table aliasing fix — the redirect's open/close must
            // not touch the table's server-side fid).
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
        // The resolved parent (or the manual
        // dot-redirect clone) holds a server-side fid on EVERY exit —
        // sweep it (clunk_if_last's count check protects the shared dot
        // dup case).
        port::namec::close_chan(&parent);
        return err(proc, "create: parent not a directory");
    }
    let opened = match namec::walk_one_union(&parent, final_name, &proc.pgrp, nomount) {
        Ok(existing) => {
            // The donor's Acreate existing-file arm: OEXCL → Eexist;
            // otherwise open OTRUNC (the create-on-existing fallback).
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
    // The parent's fid (the dot-redirect clone's, on
    // the bare-name arm) is walked-past on success too — sweep it.  (The
    // walk-probe `existing` needs no sweep on success: the open SHARES
    // its fid's Arc and `opened` is now the owning ref.)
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

/// FD2PATH(23): fd, buf, n.  Donor sysfd2path: the fd's chan's walked
/// path (chanpath)
/// into the validated user buffer, NUL-terminated and truncated to n
/// (Harvey libc: fd2path(int, char*, int) — n is int-width, masked).
/// Returns 0.  The path bookkeeping is the walk-maintained one
/// (fd2path's raison d'être) — never the errstr side channel.
fn sys_fd2path(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 3) else {
        return err(proc, "fd2path: bad argument block");
    };
    let (fd, buf_va, n) = (args[0] & 0xffff_ffff, args[1], args[2] & 0xffff_ffff); // fd, n are ints
    // The fd2path buffer's validation + residency
    // (the cold-buffer class) are fused in the constructor.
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

/// RFORK(19): flag.  Donor sysrfork flag validation (9front@350266104f
/// sys/src/9/port/sysproc.c): (RFFDG|RFCFDG), (RFNAMEG|RFCNAMEG) and
/// (RFENVG|RFCENVG) are each mutually exclusive; RFMEM/RFNOWAIT require
/// RFPROC.  Supported this era: the address space follows the donor's
/// dupseg shape (sys/src/9/port/segment.c) — WITHOUT RFMEM every user
/// page is eagerly copied page-for-page (no COW); WITH RFMEM the
/// Data/Bss pages SHARE the parent's physical pages (refcount-gated
/// free at the last sharer's exit/exec; proc.rs's SHARED_PAGES) while
/// Stack/Tos/Text stay fresh copies (SG_STACK is never shared — note
/// delivery writes the proc's own stack).  Known limit: pages brk_-grown
/// or demand-faulted by one sharer AFTER the fork are per-proc (the
/// donor's shared-segment pte map would show them to both; ping's
/// reader/sender pair never crosses this — its shared request list
/// lives in fork-time-present pages); full demand-page sharing is a
/// later refinement.  RFNOWAIT is honored (EXITS posts no wait record);
/// RFREND splits the rendezvous group (the RENDEZVOUS(34) handler's
/// group semantics —
/// measured into the dispatch set by the 06-07 tier-1 trace); RFNOTEG
/// has REAL note-group semantics
/// (Proc.noteid — a fresh group per construction,
/// inherited without RFNOTEG, fresh with it; the console DEL posts
/// "interrupt" to the readers' groups).
/// The namespace group semantics per fork(2): RFPROC+neither shares the
/// parent's pgrp, RFNAMEG deep-copies, RFCNAMEG starts clean — and the
/// non-RFPROC split (boot(8)'s `rfork(RFNAMEG)`): the CALLER's group
/// becomes a fresh copy (RFNAMEG) or fresh empty (RFCNAMEG).
/// The ENV group semantics, the same donor shape (fork(2):
/// "RFENVG: the environment variables are COPIED; otherwise the two
/// processes SHARE"; "RFCENVG: the new process starts with an EMPTY
/// environment"): RFPROC+neither shares the parent's env group, RFENVG
/// deep-copies (envcpy), RFCENVG empties; the non-RFPROC env split
/// (newns's `rfork(RFENVG|RFCNAMEG)`) re-groups the CALLER (copy on
/// RFENVG, empty on RFCENVG).
/// The FD group semantics, again per fork(2)/sysrfork ("RFFDG: the
/// invoker's file
/// descriptor table is COPIED; otherwise the two processes SHARE a
/// single table"): RFPROC+neither SHARES the Arc<Lock<FdGroup>> handle,
/// RFFDG deep-COPIES slot-by-slot (dupfgrp — pipe chans clone their
/// Arc), RFCFDG empties (dupfgrp(nil)).  libc fork() =
/// rfork(RFPROC|RFFDG|RFREND) = COPY — connectembed's child dup/close
/// choreography depends on it.
/// The non-RFPROC fd-group split re-groups the CALLER in place: RFFDG
/// privatizes a deep COPY, RFCFDG takes the empty group.  Its caller
/// class is a lib9p server's `_postmountsrv` (post.c's bare
/// rfork(RFFDG)); the measured caller in the arm64 image is
/// /bin/rfdprobe (20-07), not ramfs, whose own rfork carries RFPROC.
/// Every other bit combination is a loud -1 errstr.
///
/// r9's RFSTACK (plan 09-16) adds a second argument, read only with
/// the flag: the stack pointer the child starts on, in place of the
/// parent's — the parent's stack pages are the child's, and two
/// processes cannot run on one stack.  A pointer past the top of user
/// space, nothing, or one off the call alignment (16 bytes, the ABI's)
/// is refused here; whether a stack stands under it is the child's to
/// find, as any stack is.
fn sys_rfork(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "rfork: bad argument block");
    };
    let flag = args[0] & 0xffff_ffff; // rfork's flag is an int (width discipline)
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
        // group split (RFNAMEG copy / RFCNAMEG wipe) re-groups the
        // CALLER, as does the env group split (RFENVG copy / RFCENVG
        // empty — newns's rfork(RFENVG|RFCNAMEG)).  The in-place RFFDG
        // is load-bearing for lib9p's _postmountsrv: after forking the
        // server child (which SHARES the fd group), the parent keeps its
        // srvfd private before the child's close(s->srvfd) lands in the
        // shared table.
        // (RFSTACK, r9's, is a way to share memory: it asks for RFMEM
        // and RFPROC both, and is refused here with them.)
        if flag & (RFMEM | RFNOWAIT | RFSTACK) != 0 {
            return err(proc, "rfork: bad flags for non-RFPROC");
        }
        // rfork_self(RFNOLEGACY): the CALLER takes the containment bit
        // (factotum's daemon child, D-10).
        if flag & RFNOLEGACY != 0 {
            proc.no_legacy = true;
        }
        if flag & (RFFDG | RFCFDG) != 0 {
            // A fresh table for the caller, then the old one is released
            // (closefgrp) — see proc::split_fd_group_in_place.
            proc::split_fd_group_in_place(&mut proc.fd_group, flag & RFFDG != 0, port::namec::close_chan);
        }
        if flag & (RFNAMEG | RFCNAMEG) != 0 {
            proc::rfork_namespace_split(proc, flag & RFNAMEG != 0);
        }
        if flag & (RFENVG | RFCENVG) != 0 {
            proc::rfork_env_split(proc, flag & RFENVG != 0);
        }
        // Non-RFPROC rfork(RFNOTEG) re-groups the CALLER
        // into a fresh note group (9k sysproc.c:82) — init's fexec child
        // does this before exec'ing rc, so console DELs target the
        // shell's group and never init.
        if flag & RFNOTEG != 0 {
            proc::rfork_noteg_split(proc);
        }
        // Non-RFPROC rfork(RFREND) re-groups the CALLER into a fresh
        // rendezvous group (9k sysproc.c:69-72).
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
        // frame carries x0 = 0 (donor forkchild), and with RFSTACK the
        // second argument in place of sp.
        Ok(pid) => pid,
        Err(msg) => err(proc, msg),
    }
}

/// SEEK(39): rv, fd, offset, base (paqfs's libbio Bseek):
/// **the aarch64 syscall ABI is FOUR arguments —
/// `_seek(vlong *rv, int fd, vlong offset, int base)`** (the generated
/// stub's shape, sys/src/libc/9syscall/mkfile's `j=_seek` arm + the
/// aarch64 `_seek.c` wrapper; the donor sysfile.c sysseek's own comment:
/// "The system call actually has 4 arguments... the first argument is
/// where the offset is returned").  The result offset is WRITTEN through
/// the validated rv pointer; the wire result is 0 (error: -1 + errstr,
/// rv untouched — the wrapper then yields -1LL).  Donor sseek semantics:
/// base 0 absolute, base 1 relative (negative deltas allowed, never below
/// 0); base 2 (SEEK_END) is offset-from-end via the chan's stat length
/// (9k sysfile.c case 2: `c->dev->stat` → convM2D → dir.length) — the
/// 06-07 tier-1 gate measured its need (tail -1's length probe,
/// join.c:148's random-access check).  Stream devices (pipes) always
/// error (the donor sseek's `dc == L'|'` → Eisstream check — tail.c's
/// isseekable probe keys on it).  Directories error (Eisdir);
/// base > 2 is a bad-args error.
///
/// (An earlier version read fd/offset/base from slots 0/1/2 and returned
/// the offset on the wire — wrong for this ABI; every early caller's
/// seek was bio's in-buffer fast path, so nothing exercised it.  paqfs's
/// blockRead seeks for real.)  The fd is held by a transient
/// op-reference, as fstat holds it; the offset the seek sets is the
/// slot's chan's once the op is done.
fn sys_seek(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 4) else {
        return err(proc, "seek: bad argument block");
    };
    // rv is a full pointer; fd/base are ints (the width discipline);
    // offset is a vlong.
    let (rv, fd, off, base) =
        (args[0], args[1] & 0xffff_ffff, args[2] as i64, (args[3] & 0xffff_ffff) as u32 as i32);
    // The result pointer's validation + residency
    // (the cold-buffer class) are fused in the constructor.
    let mut rv_slot = match UserSliceMut::new(proc, rv, 8) {
        Ok(s) => s,
        Err(_) => return err(proc, "seek: bad result pointer"),
    };
    let Some(mut chan) = proc.fd_op_ref(fd) else {
        return err(proc, "seek: bad fd");
    };
    let result = (|chan: &mut Chan| {
        // The donor sseek's stream-device rejection (9front sysfile.c:
        // `devtab[c->type]->dc == L'|' → Eisstream`) — a pipe end is never
        // seekable.  tail.c's isseekable probe (seek(fd, 0, 1) >= 0) keys
        // on this failure to choose its read-forward path; without the
        // rejection the probe "succeeds" and tail reads a pipe backward.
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
                // SEEK_END: the chan's stat gives the length (the donor's
                // case-2 shape).  The stat wire's fixed prefix carries
                // length as a u64 LE at byte offset 33 (size[2] type[2]
                // dev[4] qid[13] mode[4] atime[4] mtime[4] precede it) —
                // the prefix layout is stat(5)/convM2D-stable.
                let mut sb = [0u8; 512];
                let n = namec::stat_chan(chan, &mut sb)?;
                if n < 41 {
                    return Err("seek: short stat record");
                }
                let length = u64::from_le_bytes(sb[33..41].try_into().map_err(|_| "seek: stat length")?);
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
/// words away.  n of 0 is the donor's Ebadarg.  libc's `%r` verb reads
/// the errstr this way (rerrstr calls it twice) — the smoke's failure
/// prints are its measured caller.
fn sys_errstr(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "errstr: bad argument block");
    };
    let (buf, n) = (args[0], args[1] & 0xffff_ffff); // n is a uint (width discipline)
    if n == 0 {
        return err(proc, "bad arg in system call");
    }
    // The errstr buffer's validation + residency
    // (the cold-buffer class) are fused in the constructor.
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

/// SLEEP(17): millisecs (init's for(;;) restart loop sleeps 1s between
/// rc generations).  Donor syssleep (9k sysproc.c): ms<=0 yields (give up
/// the CPU if another process is waiting); ms>0 tsleeps until the tick
/// count passes now+ms (1 tick = 1 ms this era — timer.rs
/// TICKS_PER_SEC=1000, so ms IS the tick delta).  The block rides the
/// block/sched_loop machinery; the tick's tick_timeouts readies expired
/// sleepers.  Arm-then-block cannot lose the wake (SMP-03): the tick's
/// sweep runs under PROC_TABLE, publishing wake_pending + the Ready
/// transition there even for a sleeper caught mid-window (armed but not
/// yet Blocked), and block() consumes the flag under the same lock —
/// a 2-CPU-safe register-then-block (Pitfall 4).  The ms arg is a `long` —
/// 32-bit in Plan 9 C (the width discipline).
///
/// The donor's note-interruptible tsleep: a pending-note PRE-CHECK fails
/// the sleep immediately (the donor tsleep's notepending shape — never
/// arm-then-lose), and tick_timeouts readies a sleeper whose note_queue
/// is non-empty.  On resume, a LOCAL deadline copy discriminates: an
/// early wake (ticks() < deadline) is always a posted note this era (the
/// waker inventory is enumerable — tick_timeouts's expiry+note arms;
/// cons_input_wake keys on cons_waiting; pipe_wake keys on waiter pids —
/// neither can ready a sleeping proc), so the syscall fails -1 with
/// errstr "interrupted"; expiry (ticks() >= deadline) returns 0.  A note
/// that arrives AT the expiry tick still takes the 0 exit (the expiry
/// arm ran first) and delivers at the return boundary — the donor's
/// shape.  The note itself delivers at the return-to-EL0 boundary,
/// untouched.
///
/// Yield note: sleep(0)'s preempt() runs the tick's own entry from
/// syscall context — safe here because dispatch completes on the OLD
/// proc's kstack before the trap tail restores the NEW proc's frame, and
/// the post-dispatch note boundary still targets the frame that owns the
/// note (the OLD proc's — delivery before its next EL0 entry is the
/// correct ordering).
/// Why a timed sleeper woke, judged once `block` returned (the x86_64
/// `sleep_wake`, plan 09-13).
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

fn sys_sleep(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "sleep: bad argument block");
    };
    let ms = args[0] & 0xffff_ffff; // long is 32-bit (the width discipline)
    #[cfg(dev_exec)]
    {
        // sleep(long) is SIGNED — the donor syssleep yields when
        // n <= 0 (9k sysproc.c).  Read as i32 so sleep(-1) (a computed
        // negative duration, arriving as 0xffffffff) yields instead of
        // sleeping 4294967295 ticks (~49.7 days at 1 kHz, no wake path
        // other than expiry).
        if (ms as i32) <= 0 {
            proc::preempt(true); // the donor's yield() — the CALLER's own Running proc (its syscall context), so the EL0-origin gate is trivially true
            return 0;
        }
        // The donor tsleep's notepending pre-check —
        // a note queued BEFORE the arm fails the sleep immediately.
        if !proc.note_queue.is_empty() {
            return err(proc, "interrupted");
        }
        // The deadline is TICKS; this clock is 1 ms (timer.rs), so the
        // millisecond argument is a tick count verbatim.
        let deadline = crate::platform::timer::ticks() + ms;
        // Block until the deadline passes or a note arrives.  A wake is
        // not by itself a reason to return: the kernel wakes a blocked
        // proc for reasons that are not notes — a child's exit posts its
        // wait record and wakes the parent whatever the parent is blocked
        // on (proc.rs's post_wait_record).  The x86_64 twin loops for the
        // same reason (plan 09-13); until plan 09-14 this arm blocked
        // once and reported every early wake as "interrupted".
        loop {
            // SMP-03: clear any stale wake_pending before arming — a
            // leftover flag from an unrelated earlier wake would otherwise
            // make block() return at once; here that costs one more turn
            // of the loop and nothing else.  A wake landing after this
            // clear is not lost: tick_timeouts re-reads
            // sleep_until/note_queue under PROC_TABLE on each tick and
            // re-publishes it at the next tick.
            port::smp::prepare_block();
            proc.sleep_until = deadline;
            proc::block();
            match sleep_wake(crate::platform::timer::ticks(), deadline, !proc.note_queue.is_empty()) {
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

/// ALARM(6): millisecs (init's alarm(0)
/// disarm at main start).  Donor sysalarm (9k sysproc.c) + procalarm
/// (9k alarm.c): arm a per-proc alarm whose expiry posts the "alarm" note
/// to the proc (tick_timeouts's expiry arm; delivery rides the
/// return-to-EL0 boundary); successive calls reset the clock; a zero arg
/// clears it.  The return is the previously-REMAINING ms (0 = none
/// armed).  The ms arg is an `unsigned long` — 32-bit (the width
/// discipline).
fn sys_alarm(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 1) else {
        return err(proc, "alarm: bad argument block");
    };
    let ms = args[0] & 0xffff_ffff; // unsigned long is 32-bit (the width discipline)
    #[cfg(dev_exec)]
    {
        let now = crate::platform::timer::ticks();
        let old = if proc.alarm_at != 0 { proc.alarm_at.saturating_sub(now) } else { 0 };
        proc.alarm_at = if ms == 0 { 0 } else { now + ms };
        old
    }
    #[cfg(not(dev_exec))]
    {
        let _ = ms;
        err(proc, "alarm: no timer in this profile")
    }
}

/// The %q quoting of a wait-record status (libc fmtquote's rule): quote
/// with SINGLE quotes when the string is empty or carries a char ≤ ' '
/// (whitespace/control) or a quote; internal quotes double.  Otherwise
/// bare.  libc wait()'s tokenize (qtoken) strips exactly this shape.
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

/// AWAIT(47): buf, buflen.  Donor sysawait shape: block (the
/// swtch-based block/sched_loop path) until a child's exit record exists, then write
/// the Plan-9-shaped wait message `{pid} 0 0 0 {status}` (utime/stime/
/// realtime zeros this era; the status is %q-quoted — SINGLE quotes,
/// only when needed — because libc wait()'s tokenize strips exactly
/// that shape; anything else arrives as literal bytes and rc's status
/// branches invert) NUL-terminated into
/// the validated user buffer and return the record length.  No children
/// ever → loud -1 errstr (donor pwait's "no children").  A note ends the
/// wait: -1 "interrupted", the note delivered at the syscall's return
/// (plan 09-13).
///
/// SMP-03 (Pitfall 4): the wake condition (wait_records / children_live)
/// is THIS proc's own state, mutated by post_wait_record inside its
/// PROC_TABLE critical section together with the wake_pending publish —
/// paired with block()'s flag-consume + Blocked-set under the same lock,
/// so no prepare_block call is needed here (the flag IS the
/// registration for proc-owned conditions; clearing it between the
/// re-check and the block would instead lose the wake).
fn sys_await(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "await: bad argument block");
    };
    let (buf, buflen) = (args[0], args[1] & 0xffff_ffff); // buflen is a uint (width discipline)
    // The await buffer's validation + residency
    // (the cold-buffer class) are fused in the constructor.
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
            // The status field is %q-quoted (the donor's waitmsg shape —
            // SINGLE quotes, only when the status is empty or carries a
            // whitespace/control/quote char, internal quotes doubled).
            // libc's wait() tokenize strips single quotes; a double-quoted
            // (or always-quoted) status arrives as literal quote bytes and
            // rc's `||`/`&&` read a successful child as FAILED (07-07's
            // net-sweep bind gate exposed this).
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
        // A note ends the wait (plan 09-13), once the record and the
        // children are looked at — x86_64's `sys_await` has the donor's
        // lines (`sleep`'s `notepending` and `Eintr`) and the host test;
        // this arch's MockStack is not host-runnable, so the twin is read
        // here and covered by the suite's pin in a guest.
        if !proc.note_queue.is_empty() {
            return err(proc, "interrupted");
        }
        // Block mid-syscall: the wake_pending consume + Blocked
        // transition under PROC_TABLE, then swtch to this CPU's scheduler
        // context; resumes here when a child's EXITS posts a record and
        // wakes us.  The trap frame on this proc's own kstack survives
        // other processes' traps meanwhile.
        proc::block();
    }
}

/// SEGATTACH(30): attr, class, va, len, fd (segattach(2); plan 09-05,
/// STD-K03; the five-argument ABI since 2026-12-11).  A new segment of
/// the `memory` or `shared` class joins the process: `va` rounded down,
/// `va + len` up, no overlap with any other segment, `va` 0 choosing the
/// first hole below USTOP from the top down; the two attributes are
/// `SG_RONLY` and `SG_CEXEC`, any other bit comes to nothing; sixteen
/// segments at most.  `len` is the whole 64-bit slot, so `#G`'s blobs
/// and `r9sl`'s guest RAM pass 4 GiB; `fd` is -1 for the anonymous
/// classes (06-11's ring is the first file-backed class, not wired yet).
/// Its pages are demand-zero at the first touch (`fault.rs`).  Returns
/// the segment's base.
fn sys_segattach(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 5) else {
        return err(proc, "segattach: bad argument block");
    };
    // attr is an int — 32-bit in Plan 9 C, so its slot's upper half is
    // 7c garbage and is masked; class and va are pointers, and len and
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
    // The ranges through a reference: the list is read here and the match
    // below takes the process mutably.  (Until 2026-12-03 each attach
    // cloned the whole `Segments`.)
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
fn sys_segdetach(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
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
            // release frees it (plan 09-05b).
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
/// Tos, and the zero pages of a writable load (plan 09-18) — since their
/// pages are all demand-zero; a span meeting a page of an image-backed
/// kind, or leaving its segment, is refused.
fn sys_segfree(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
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
    // A shared segment's span is freed for every holder (plan 09-05b).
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

/// NSEC(53): no arguments (the libc stub passes none — there is no user
/// memory to validate).  Return the epoch-nanosecond clock.  9k's
/// sysnsec is todget(nil): time-of-day ns, EPOCH-based — libc's time()
/// is nsec()/1e9, so the value must name the real epoch (the tier-1
/// sweep's date check keys on a 20xx year).  The composition lives in
/// platform::rtc (the PL031 epoch-seconds read anchored against the
/// generic timer's monotonic count); a profile with no clock errors
/// loudly.  Measured into the dispatch set by the 06-07 tier-1 trace
/// (hdate, hipconfig — hmk/htouch/hcpp ride the donor-only guard).
fn sys_nsec(_frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    #[cfg(dev_exec)]
    {
        match crate::platform::rtc::nsec_epoch() {
            Some(ns) => ns,
            None => err(proc, "nsec: no RTC"),
        }
    }
    #[cfg(not(dev_exec))]
    {
        err(proc, "nsec: no clock in this profile")
    }
}

/// RENDEZVOUS(34): tag, value — the user rendezvous (9k sysrendezvous,
/// sysproc.c:853).  The proc's rendezvous group (rfork's RFREND arm;
/// libthread's procs share one) is searched for a sleeper on `tag`.
/// Found: the sleeper is handed OUR value and readied, and we return the
/// SLEEPER's stored value — the symmetric first-sleeps exchange.
/// Absent: we record (tag, value, pid) and block mid-syscall (the block()
/// shape — the group lock drops BEFORE the block, and register-then-
/// block is wakeup-loss-free per SMP-03: rendez_wake's rendval write,
/// wake_pending publish and Ready transition share one PROC_TABLE
/// critical section, which block()'s flag consume pairs against).  On wake
/// we return the value the waker left in proc.rendval.  Both args are
/// full-width pointers (no masking).  Measured ×1 by hfactotum in the
/// 06-07 tier-1 trace (libthread's start sync).
fn sys_rendezvous(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, proc, 2) else {
        return err(proc, "rendezvous: bad argument block");
    };
    let (tag, value) = (args[0], args[1]);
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
            // The peer was parked mid-syscall: hand it our value and
            // ready it; our return is its stored offer.
            proc::rendez_wake(s.pid, value);
            s.value
        }
        None => {
            // The first caller sleeps until a peer takes the entry.
            // The proc::block() wake is pid-keyed and FLAT
            // (Blocked→Ready), not channel-keyed like the donor's
            // Rendez — a STALE waiter-set registration (e.g. a devip
            // net-waiter entry left behind by an already-completed
            // listen/read, drained by a later tick/RX sweep) readies a
            // parked proc with NO peer pairing (the 08-08 aan gate: the
            // server main's listen-open registration survived into its
            // libthread runthread park, and the spurious ready made
            // runthread read a nil q->head — a wild-EL0-pointer kill).
            // Every other blocking primitive re-checks its condition
            // after block() (semacquire/await/sleep/devpipe/devip all
            // do) — rendezvous does it here: our entry still present =
            // the wake was spurious (re-block; the entry stays for the
            // real peer); entry gone = a peer's take_sleeper consumed
            // it and its rendez_wake published rendval + wake_pending
            // under PROC_TABLE (rendval is valid — visible after this
            // proc's block() lock-acquire pairs that release).
            proc::block();
            loop {
                let paired = {
                    let node = LockNode::new();
                    !rgrp.lock(&node).is_parked(proc.pid)
                };
                if paired {
                    break;
                }
                proc::block();
            }
            proc.rendval
        }
    }
}
/// EXITS(8): copy the optional message (nil = empty), free the proc's user
/// pages + root-table page + kstack via the mapping_log / recorded PAs,
/// mark Moribund, print the exit line, post the wait record to the parent
/// and wake an AWAITing parent, then hand off to the scheduler;
/// when no non-Moribund proc remains, print the all-exited marker and park
/// in the clean wfi halt.  Diverges: never returns to the exited image.
fn sys_exits(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let msg_va = match sargs(frame, proc, 1) {
        Some(args) => args[0],
        None => 0, // exits never fails — a bad arg block exits msgless
    };
    // Copy the message BEFORE freeing anything (it lives in user memory).
    // exits(nil) carries a zero pointer; an invalid string is not an error
    // either — exits must never be wedged by its own diagnostics.  The
    // copy lands in a STACK buffer and the Vec dies HERE (x86_64 c4f2f2c,
    // the #44 fix): exit_tail diverges, so a heap Vec held in this frame
    // would never be freed.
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

/// The shared exit tail: sys_exits's user-message path and the
/// note machinery's kernel-message kills (deliver_notes's no-handler kill,
/// NOTED's NDFLT) converge here.  Frees the user mappings, marks Moribund,
/// prints the exit line, posts + wakes the parent, frees the root-table
/// page and the kstack LAST (the handler is still running on it — safe
/// because the swtch save writes only the PROC_TABLE-resident context),
/// then the all-exited halt or the sched-loop hand-off.  Diverges.
///
/// The FIRST step is the fd-group sweep (the donor pexit's closefgrp),
/// proc::release_fd_group: the proc's group is DETACHED (replaced by the
/// shared empty group — the Moribund proc holds that one), and only when
/// the detached Arc's count is 1 (this proc was the group's LAST sharer)
/// are its occupied slots drained and close-dispatched (namec::close_chan
/// — devpipe's open-count decrement, devmnt's clunk_if_last).  A fork
/// child SHARING its parent's group (RFPROC without RFFDG/RFCFDG) never
/// triggers the sweep (count > 1 — the sharers keep the group), but its
/// reference must be RELEASED: the helper returns, so the detached Arc
/// drops there.  Held as a local of this diverging function it would
/// never drop, and the group's last sharer would never drain it.
///
/// Ordering: the sweep runs BEFORE free_user_mappings because close_chan
/// may RPC-block for DEV_MNT (the Tclunk's pipe read schedules the server
/// proc — the sys_mount blocking precedent) and an RPC needs the address
/// space live.  The drain runs under the group lock; the close dispatch
/// runs AFTER the lock drops (never under it — the fdgrp leaf-lock rule;
/// a close can block).
///
/// Structural exclusions (BY DESIGN, never swept): devsrv's registered
/// clone is registry-held (an Arc ref outside any fd slot — it survives
/// exits so later boots mounts of #s/boot keep working), and the parked
/// paqfs io child never exits (a server self-Tclunking during its own
/// exit would deadlock its own RPC — impossible this era).
pub(crate) fn exit_tail(proc: &mut Proc, msg: &[u8]) -> ! {
    // Detach + last-sharer sweep (see the doc comment).  The replacement
    // is the SHARED empty group (proc.rs's empty_fdgroup): a fresh 32-slot
    // table per exit was ~6 KB of heap retained per husk, and the tier-1
    // sweep's ~200 fork+exit cycles measured the arena wall — a dead proc
    // never touches its group, so the sharing is never observed.  The
    // sweep is a RETURNING helper so the detached reference drops before
    // this function diverges.
    proc::release_fd_group(&mut proc.fd_group, proc::empty_fdgroup(), port::namec::close_chan);
    // A parked rendezvous entry never outlives its proc (9k's pexit
    // removes the proc from the rendezvous hash the same way).
    proc::rendez_remove(proc);
    // The #44 husk sweep (proc::sweep_husk_payloads): the pgrp/env/rgrp
    // handles swap for the husk singletons and slash/dot drop; a last
    // namespace holder's mount table close-dispatches first.  After
    // rendez_remove (it reads rgrp) and BEFORE free_user_mappings, for the
    // same reason as the fd sweep: a mount chan's Tclunk can RPC-block.
    proc::sweep_husk_payloads(proc);
    // The shared segments this proc held a handle on: released once its
    // own mappings have gone (plan 09-05b).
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
    // deferred reap — the exit sweep, plan 09-03 — and what it still
    // holds then goes with it):
    // mapping_log/segments/text_source went with free_user_mappings; the
    // exec-recorded argv and the wait-record/note queues go here.
    proc.argv = Vec::new();
    proc.wait_records = VecDeque::new();
    proc.note_queue = VecDeque::new();
    proc.state = ProcState::Moribund;
    let pid = proc.pid;
    println!("process {pid} exited: \"{}\"", core::str::from_utf8(msg).unwrap_or("<bad utf8>"));
    // 20-09 (dev_churn, the x86_64 17-02 marker): the per-exit heap
    // line.  The kernel-side churn driver samples the cursor at its own
    // four points; this line gives any churn venue the same vocabulary
    // at per-exit granularity.  Sampled AFTER the mapping/Vec frees —
    // the residue the slope doctrine names is what is left here.
    #[cfg(dev_churn)]
    {
        let (used, total) = crate::allocator::heap_stats();
        println!("churngate: heap exit {used} {total}");
    }
    // Post the wait record to the parent and wake it BEFORE the
    // final frees (the record is kernel memory in the parent's table slot;
    // RFNOWAIT children post nothing, donor-style).
    if !proc.nowait {
        proc::post_wait_record(proc.parent, pid, msg);
    }
    // And whoever waits for this exit through `#p/<pid>/ctl`'s `waitstop`
    // (plan 09-13, ported by plan 09-14) — a thread's joiner, whatever
    // ended the thread.
    proc::wake_exit_waiter(proc.table_slot, pid);
    // Last frees — the root-table page and the kstack pages — are
    // DEFERRED to this CPU's sched loop (defer_root_kstack_reap): the
    // handler is STILL running on the kstack and TTBR0 still names the
    // root table, and under a second CPU the old single-CPU invariant
    // ("nothing allocates until the hand-off") is gone — a sibling CPU
    // reallocates a just-freed kstack page and writes it while this CPU
    // still runs on it up to the hand-off swtch below (05-22's
    // exit-mid-free corruption, HVF hvf.c ISV assert / TCG wild pc).
    proc.defer_root_kstack_reap();

    if !proc::any_active_procs() {
        println!("all user processes exited");
        // Clean halt: park in wfi.  IRQs stay masked (trap
        // context never unmasks them), so this is a wedge-free stop.
        trap::park_forever();
    }
    // The sched loop picks the next Ready proc (the
    // woken parent, or a sibling).  Diverges.
    proc::sched_from_moribund();
}

#[cfg(test)]
mod noted_plan_tests {
    use super::{NotedPlan, plan_noted};
    use crate::proc::ERRMAX;
    use crate::proc::notes::StackRange;
    use crate::trap::{NCONT, NRSTR, NSAVE};

    const NUREG: u64 = 0x3_f000;
    const CHAIN: u64 = 0x3_f800;
    const SP: u64 = 0x3_fff0;
    const PC: u64 = 0x1_2340;
    const STACK: StackRange = StackRange::new(0x3_0000, 0x4_0000);

    #[test]
    fn nsave_restarts_on_the_handler_stack_and_keeps_the_saved_ureg() {
        let plan = plan_noted(NSAVE, true, NUREG, CHAIN, SP, PC, true, STACK).unwrap();
        assert_eq!(
            plan,
            NotedPlan {
                resume_sp: NUREG - 4 * 8 - ERRMAX as u64,
                nsave_arg: Some(NUREG),
                note_ureg: NUREG
            }
        );
        // the donor's sp is deliver_notes' handler sp: nureg - (8+ERRMAX) - 3*8
        assert_eq!(plan.resume_sp, NUREG - (8 + ERRMAX as u64) - 3 * 8);
    }

    #[test]
    fn ncont_and_nrstr_resume_at_the_saved_sp_and_pop_the_chain() {
        for action in [NCONT, NRSTR] {
            let plan = plan_noted(action, true, NUREG, CHAIN, SP, PC, true, STACK).unwrap();
            assert_eq!(plan, NotedPlan { resume_sp: SP, nsave_arg: None, note_ureg: CHAIN });
        }
    }

    #[test]
    fn outside_a_handler_only_nrstr_is_legal() {
        assert!(
            plan_noted(NRSTR, false, NUREG, CHAIN, SP, PC, true, STACK).is_ok(),
            "NRSTR after NSAVE"
        );
        assert_eq!(
            plan_noted(NCONT, false, NUREG, CHAIN, SP, PC, true, STACK),
            Err("noted: not notified")
        );
        assert_eq!(
            plan_noted(NSAVE, false, NUREG, CHAIN, SP, PC, true, STACK),
            Err("noted: not notified")
        );
        assert_eq!(
            plan_noted(NRSTR, false, 0, CHAIN, SP, PC, true, STACK),
            Err("noted: not notified")
        );
    }

    #[test]
    fn a_bad_resume_target_is_refused() {
        assert_eq!(
            plan_noted(NCONT, true, NUREG, CHAIN, SP, PC + 2, true, STACK),
            Err("noted: bad resume frame")
        );
        assert_eq!(
            plan_noted(NCONT, true, NUREG, CHAIN, SP + 4, PC, true, STACK),
            Err("noted: bad resume frame")
        );
        assert_eq!(
            plan_noted(NSAVE, true, NUREG, CHAIN, SP, PC, false, STACK),
            Err("noted: bad resume frame")
        );
        assert_eq!(
            plan_noted(NSAVE, true, NUREG + 4, CHAIN, SP, PC, true, STACK),
            Err("noted: bad resume frame")
        );
    }

    #[test]
    fn a_saved_ureg_or_resume_off_the_delivery_stack_is_refused() {
        // note_ureg tampered into the heap: never read, refused before it
        // could be.
        assert_eq!(
            plan_noted(NCONT, true, 0x2000_1000, CHAIN, SP, PC, true, STACK),
            Err("noted: bad note stack")
        );
        // note_ureg outside the stack and the chain word with it.
        assert_eq!(
            plan_noted(NRSTR, false, 0x2000_1000, CHAIN, SP, PC, true, STACK),
            Err("noted: bad note stack")
        );
        // The saved Ureg is on the stack, but the sp a handler wrote into
        // it is not: NCONT would jump off it.
        assert_eq!(
            plan_noted(NCONT, true, NUREG, CHAIN, 0x2000_1000, PC, true, STACK),
            Err("noted: bad resume frame")
        );
        // The sp one past the stack is still a pointer NCONT may return
        // to; 8 bytes of homes there would not be.
        assert!(plan_noted(NCONT, true, NUREG, CHAIN, STACK.end, PC, true, STACK).is_ok());
    }
}

#[cfg(test)]
mod errstr_tests {
    use super::errstr_swap;
    use crate::proc::{PROC_TABLE, Proc, ProcState, free_dead_slot, test_support::mock_in_table};
    use port::mcslock::LockNode;

    /// The C string in a proc's errstr.
    fn text(proc: &Proc) -> &str {
        let e = &proc.errstr;
        let n = e.iter().position(|&b| b == 0).unwrap_or(e.len());
        core::str::from_utf8(&e[..n]).expect("the kernel's own words")
    }

    /// ERRSTR(41) is the donor's swap (`generrstr`, 9/port/sysproc.c:644)
    /// — the arm's half over a proc of this test's own.  (The argument
    /// block and the user buffer are x86_64's host pin's to make: the
    /// aarch64 constructors pin frames, which the host has none of; the
    /// live pin is swapstress's line in the swap gate.)
    #[test]
    fn errstr_swaps_the_users_words_for_the_kernels() {
        let (slot, pid) = mock_in_table("terrstr");
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let proc = table.procs[usize::from(slot)]
            .as_mut()
            .filter(|proc| proc.pid == pid)
            .expect("the mock is in its slot");
        proc.set_errstr("the kernel's words");
        let mut buf = [0u8; 32];
        buf[..12].copy_from_slice(b"user's words");
        assert_eq!(errstr_swap(proc, &mut buf), 0);
        assert_eq!(&buf[..19], b"the kernel's words\0");
        assert_eq!(text(proc), "user's words");
        // An empty buffer takes the kernel's words away (rerrstr's second
        // call, the std's `cvt`: both zero theirs first).
        let mut empty = [0u8; 32];
        assert_eq!(errstr_swap(proc, &mut empty), 0);
        assert_eq!(&empty[..13], b"user's words\0");
        assert_eq!(text(proc), "");
        // n bounds both ways.
        let mut long = [b'x'; 128];
        assert_eq!(errstr_swap(proc, &mut long), 0);
        assert_eq!(text(proc).len(), 127);
        let mut short = [0u8; 8];
        assert_eq!(errstr_swap(proc, &mut short), 0);
        assert_eq!(&short, b"xxxxxxx\0");
        assert_eq!(text(proc), "");
        // Plan 13-01, deferred item 4: `err(proc, Words)` stores `namec`'s
        // path-prefixed words verbatim in `proc.errstr`.
        let root = port::devcons::attach();
        let w = port::namec::namec(
            b"#c/no-such/deeper",
            &root,
            &root,
            &proc.pgrp,
            port::namec::NamecMode::Open,
        )
        .err()
        .expect("missing cons file fails");
        assert_eq!(super::err(proc, w), -1i64 as u64);
        assert_eq!(text(proc), "'#c/no-such' devcons: name not found");
        // The mock's exit: its slot, the sweep's last step.
        proc.state = ProcState::Moribund;
        drop(table);
        free_dead_slot(slot, pid);
    }
}

#[cfg(test)]
mod create_cexec_tests {
    use super::create_new_chan;
    use crate::proc::MAX_FDS;
    use port::dat::{Chan, OCEXEC, OEXCL, ORCLOSE, OWRITE};
    use port::devsrv;
    use port::fdgrp::FdGroup;
    use port::mcslock::Lock;
    use port::pgrp::Pgrp;

    /// The creator is devsrv: its registry needs no arch hook, and a
    /// /srv post is the live create(OCEXEC) shape (lib9p's postfd).  The
    /// registry is a process-wide static, so every test uses its own
    /// names.  `#s` is a device-attach root, so nomount is set.
    fn create(name: &[u8], mode: u32) -> Chan {
        let pg = Lock::new("pgrp-test", Pgrp::new());
        create_new_chan(&devsrv::attach(), name, mode, 0o600, &pg, true).expect("devsrv create")
    }

    /// The defect: create(.., OCEXEC) left the new chan unmarked, so
    /// exec's sweep (FdGroup::take_cexec, the table half of
    /// exec::close_on_exec_fds) kept the fd.
    #[test]
    fn created_ocexec_fd_is_taken_by_the_exec_sweep() {
        let marked = create(b"a64-cexec-marked", OWRITE | OCEXEC);
        assert!(marked.cexec, "create(OCEXEC) records the mark on the new chan");
        let plain = create(b"a64-cexec-plain", OWRITE);
        assert!(!plain.cexec, "a plain create leaves the mark clear");

        let mut g: FdGroup<MAX_FDS> = FdGroup::new();
        assert!(g.store(3, marked).is_none());
        assert!(g.store(4, plain).is_none());
        let taken = g.take_cexec();
        assert_eq!(taken.len(), 1, "the sweep takes exactly the created OCEXEC fd");
        assert_eq!(taken[0].path, b"#s/a64-cexec-marked");
        assert!(g.get(3).is_none(), "the created OCEXEC fd leaves the table at exec");
        assert!(g.get(4).is_some(), "the plain created fd survives exec");
    }

    /// Neighbours: the mark rides beside the other create bits.  lib9p
    /// postfd's OWRITE|ORCLOSE|OCEXEC is marked; OEXCL (sys_create's
    /// new-file-only bit, stripped before the device like OCEXEC) hides
    /// nothing; OEXCL alone sets no mark.
    #[test]
    fn create_records_ocexec_beside_the_other_create_bits() {
        assert!(create(b"a64-cexec-postfd", OWRITE | ORCLOSE | OCEXEC).cexec);
        assert!(create(b"a64-cexec-excl", OWRITE | OEXCL | OCEXEC).cexec);
        assert!(!create(b"a64-cexec-exclonly", OWRITE | OEXCL).cexec);
    }

    /// ORCLOSE on the new-file arm: the /srv post goes at the last close
    /// of the create (lib9p postfd's OWRITE|ORCLOSE|OCEXEC), not before.
    #[test]
    fn created_orclose_srv_post_goes_at_the_last_close() {
        let c = create(b"a64-rclose-post", OWRITE | ORCLOSE | OCEXEC);
        let copy = c.dup();
        port::namec::close_chan(&copy);
        drop(copy);
        assert!(devsrv::walk(&devsrv::attach(), b"a64-rclose-post").is_ok(), "a copy's close keeps it");
        port::namec::close_chan(&c);
        assert!(devsrv::walk(&devsrv::attach(), b"a64-rclose-post").is_err(), "the last close removes it");
    }
}

// The stat-validation and remove/wstat routing host pins (Harvey 20-17
// Task 1): x86_64's valid_stat_wire pin ported and split per shape, plus
// the routing pins that need no proc.  Not ported: the syscall-level
// MockStack pins (remove_syscall_dispatches_and_refuses_loudly,
// wstat_syscall_validates_then_refuses,
// fwstat_syscall_over_an_open_fd_refuses_loudly) and the devcap half of
// the remove round trip.  MockStack is built on new_user_proc, which is
// not host-runnable on aarch64 (Harvey 20-12: pagealloc OutOfSpace on
// the host), and the devcap half needs the eve user hook installed.  The
// live boot-r9-cpu gate covers them: cpuprobe's stat leg (the exact
// wstat/fwstat refusals and `malformed stat buffer`), its cap leg (the
// caphash remove as eve) and cpurc's remove leg.
#[cfg(test)]
mod stat_wire_tests {
    use super::{
        DISPATCH, FWSTAT, FWSTAT_, REMOVE, WSTAT, WSTAT_, remove_chan, valid_stat_wire, wstat_chan,
    };
    use alloc::vec;
    use alloc::vec::Vec;
    use port::dat::OWRITE;

    /// A well-formed stat(5) record: 41 fixed bytes, then the four
    /// counted strings name/uid/gid/muid (offsets 41, 43+n, ...).
    fn stat_wire(name: &[u8]) -> Vec<u8> {
        let strs = [name, b"glenda", b"glenda", b"glenda"];
        let total = 41 + strs.iter().map(|s| 2 + s.len()).sum::<usize>();
        let mut b = Vec::new();
        b.extend_from_slice(&((total - 2) as u16).to_le_bytes());
        b.extend_from_slice(&[0u8; 39]); // type dev qid mode atime mtime length
        for s in strs {
            b.extend_from_slice(&(s.len() as u16).to_le_bytes());
            b.extend_from_slice(s);
        }
        assert_eq!(b.len(), total);
        b
    }

    /// The minimal record: 41 fixed bytes + four empty strings = 49
    /// (STATFIXLEN), size field 47.
    fn empty49() -> Vec<u8> {
        let mut b = vec![0u8; 49];
        b[0..2].copy_from_slice(&47u16.to_le_bytes());
        b
    }

    #[test]
    fn valid_stat_wire_accepts_well_formed_records() {
        assert_eq!(valid_stat_wire(&empty49()), Ok(()));
        assert_eq!(valid_stat_wire(&stat_wire(b"caphash")), Ok(()));
    }

    #[test]
    fn valid_stat_wire_rejects_a_48_byte_buffer() {
        let b = empty49();
        assert_eq!(valid_stat_wire(&b[..48]), Err("malformed stat buffer"));
        // Even with a size field that agrees with 48.
        let mut b48 = vec![0u8; 48];
        b48[0..2].copy_from_slice(&46u16.to_le_bytes());
        assert_eq!(valid_stat_wire(&b48), Err("malformed stat buffer"));
        assert_eq!(valid_stat_wire(&[]), Err("malformed stat buffer"));
    }

    #[test]
    fn valid_stat_wire_rejects_a_size_field_that_disagrees_with_the_length() {
        let mut lying = stat_wire(b"x");
        lying[0] = 0xff;
        lying[1] = 0x0f;
        assert_eq!(valid_stat_wire(&lying), Err("malformed stat buffer"));
        // Off by one in either direction.
        let mut short = empty49();
        short[0..2].copy_from_slice(&46u16.to_le_bytes());
        assert_eq!(valid_stat_wire(&short), Err("malformed stat buffer"));
        let mut long = empty49();
        long[0..2].copy_from_slice(&48u16.to_le_bytes());
        assert_eq!(valid_stat_wire(&long), Err("malformed stat buffer"));
    }

    #[test]
    fn valid_stat_wire_rejects_a_string_count_that_overruns() {
        // name@41, uid@47, gid@55, muid@63 for name "name": the gid
        // count's high byte says far more than the record holds.
        let mut over = stat_wire(b"name");
        over[55] = 0xf0;
        assert_eq!(valid_stat_wire(&over), Err("malformed stat buffer"));
        // The name count alone overruns the minimal record.
        let mut b = empty49();
        b[41] = 1;
        assert_eq!(valid_stat_wire(&b), Err("malformed stat buffer"));
    }

    #[test]
    fn valid_stat_wire_rejects_trailing_bytes() {
        // muid's count zeroed: the strings stop short of the record end.
        let mut under = stat_wire(b"name");
        under[63] = 0;
        under[64] = 0;
        assert_eq!(valid_stat_wire(&under), Err("malformed stat buffer"));
        // A trailing byte with the size field grown to cover it.
        let mut b = empty49();
        b.push(0);
        b[0..2].copy_from_slice(&48u16.to_le_bytes());
        assert_eq!(valid_stat_wire(&b), Err("malformed stat buffer"));
    }

    /// The dispatch-table pin (x86_64 cpu03_slots_carry_named_handlers):
    /// REMOVE and the four wstat numbers each carry a handler, so none of
    /// them is the loud "syscall N unimplemented" any more.
    #[test]
    fn remove_and_stat_wire_consumer_slots_carry_named_handlers() {
        for n in [REMOVE, WSTAT_, FWSTAT_, WSTAT, FWSTAT] {
            assert!(DISPATCH[n as usize].is_some(), "slot {n} must carry a named handler");
        }
    }

    /// A valid stat_wire buffer over a device with no wstat arm reaches
    /// the routing refusal -- loud, never a silent 0.
    #[test]
    fn wstat_with_a_valid_stat_wire_refuses_loudly_never_zero() {
        let cons = port::devcons::attach();
        assert_eq!(
            wstat_chan(&cons, &stat_wire(b"cons")),
            Err("wstat: device does not implement wstat")
        );
    }

    /// remove_chan routes through port's shared dispatch: devsrv's arm
    /// removes a service entry, and a device with no arm refuses loudly.
    #[test]
    fn remove_routes_devsrv_and_refuses_unported_devices() {
        let srv = port::devsrv::attach();
        let post = port::devsrv::create(&srv, b"a64-rm-post", OWRITE, 0o600).expect("srv create");
        assert_eq!(remove_chan(&post), Ok(0), "devsrv's arm runs");
        assert!(port::devsrv::walk(&srv, b"a64-rm-post").is_err(), "the entry is gone");
        let cons = port::devcons::attach();
        assert_eq!(remove_chan(&cons), Err("remove: device does not implement remove"));
    }
}

// Plan 06-07 made RFNOLEGACY (bit 18) live on purpose; RFNOMNT stays
// outside the mask.  The three retired crypto flags (CORR-04) no longer
// exist to test.
#[cfg(test)]
mod rfork_mask_tests {
    use super::RFORK_SUPPORTED;
    use port::rfork::{RFNOLEGACY, RFNOMNT, RFSTACK};

    #[test]
    fn rfork_rfnolegacy_is_live() {
        assert_eq!(RFORK_SUPPORTED & RFNOMNT, 0, "RFNOMNT must stay outside RFORK_SUPPORTED");
        assert_eq!(
            RFORK_SUPPORTED & RFNOLEGACY, RFNOLEGACY,
            "RFNOLEGACY is armed (plan 06-07, D-10)"
        );
        assert_eq!(RFORK_SUPPORTED & RFSTACK, RFSTACK, "RFSTACK is implemented (plan 09-16)");
        assert_eq!(RFORK_SUPPORTED, 0xc3c7f, "the implemented set is bits 0-6, 10-13, 18 and 19");
    }
}

/// The segattach family (plan 09-05, STD-K03): 30, 31 and 32 carry
/// named handlers by the owner's recorded decision of 2026-11-29 (D-04:
/// "segattach, segdetach and segfree armed now", PROJECT.md's dated row)
/// — the three calls the closed table gains and no other.  The
/// five-argument `segattach` and 64-bit `len` contract's host pin lives
/// in x86_64's `segattach_takes_five_arguments_and_a_64_bit_len`: this
/// arch's MockStack is not host-runnable (`stat_wire_tests` says why),
/// so a guest covers the handler here.
#[cfg(test)]
mod segattach_slot_tests {
    use super::{DISPATCH, SEGATTACH, SEGDETACH, SEGFREE};

    #[test]
    fn segattach_slots_carry_named_handlers() {
        for n in [SEGATTACH, SEGDETACH, SEGFREE] {
            assert!(
                DISPATCH[n as usize].is_some(),
                "slot {n} must carry a named handler (the owner's D-04)"
            );
        }
        assert_eq!(DISPATCH[33], None, "SEGFLUSH stays loud-None");
    }
}

#[cfg(test)]
mod semrelease_and_sargs_tests {
    use super::{sargs_base, sem_try_release};
    use core::sync::atomic::{AtomicI32, Ordering};

    #[test]
    fn semrelease_rejects_i32_overflow_without_panicking_or_mutating_word() {
        let word = AtomicI32::new(i32::MAX);
        assert_eq!(sem_try_release(&word, 1), Err("bad arg in system call"));
        assert_eq!(word.load(Ordering::SeqCst), i32::MAX);

        let neg = AtomicI32::new(-1);
        assert_eq!(sem_try_release(&neg, 1), Err("bad arg in system call"));
        assert_eq!(neg.load(Ordering::SeqCst), -1);

        let ok = AtomicI32::new(2);
        assert_eq!(sem_try_release(&ok, 3), Ok(5));
        assert_eq!(ok.load(Ordering::SeqCst), 5);
    }

    #[test]
    fn semrelease_concurrent_cas_never_wraps_negative_or_returns_duplicate_totals() {
        let word = AtomicI32::new(0);
        let (r1, r2) = std::thread::scope(|s| {
            let a = s.spawn(|| sem_try_release(&word, 0x5000_0000));
            let b = s.spawn(|| sem_try_release(&word, 0x5000_0000));
            (a.join().unwrap(), b.join().unwrap())
        });
        // Exactly one 0x5000_0000 release fits in i32; the second must fail
        // cleanly without wrapping the semaphore negative.
        assert!(
            (r1 == Ok(0x5000_0000) && r2.is_err()) || (r2 == Ok(0x5000_0000) && r1.is_err()),
            "unexpected concurrent results: {r1:?}, {r2:?}",
        );
        assert_eq!(word.load(Ordering::SeqCst), 0x5000_0000);
    }

    #[test]
    fn sargs_base_rejects_sp_near_u64_max_without_overflow_panic() {
        assert_eq!(sargs_base(u64::MAX - 3), None);
        assert_eq!(sargs_base(u64::MAX), None);
        assert_eq!(sargs_base(0x1000), Some(0x1008));
    }
}

#[cfg(test)]
mod chan_rollback_tests {
    use super::{dup_fd, finish_bind_or_mount};
    use crate::proc::{PROC_TABLE, test_support::mock_in_table};
    use alloc::sync::Arc;
    use port::dat::{Chan, ORDWR};
    use port::mcslock::{Lock, LockNode};
    use port::pgrp::{MREPL, Pgrp};
    use port::{devcons, devpipe, namec};

    fn open_pipe_pair() -> (Chan, Chan) {
        let dir = devpipe::attach();
        let c0 = devpipe::walk(&dir, b"data").expect("walk data");
        let c1 = devpipe::walk(&dir, b"data1").expect("walk data1");
        let reader = namec::open_chan(&c0, ORDWR).expect("open data");
        let writer = namec::open_chan(&c1, ORDWR).expect("open data1");
        (reader, writer)
    }

    #[test]
    fn dup_negative_newfd_closes_cloned_chan_reference() {
        let (slot, _pid) = mock_in_table("dup-leak-test");
        let mut proc = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            table.procs[usize::from(slot)].take().expect("mock proc")
        };
        let (reader, mut writer) = open_pipe_pair();
        proc.fd_store(3, reader);
        assert_eq!(dup_fd(&mut proc, 3, -2), Err("dup: bad new fd"));

        let last_reader = proc.fd_take(3).expect("fd 3 still present");
        namec::close_chan(&last_reader);
        // If dup_fd leaked its cloned Chan, qref[0] stays 1 and this write
        // succeeds instead of reporting a closed peer.
        assert!(
            devpipe::write(&mut writer, b"x", 0).is_err(),
            "closing fd 3 must hang up the pipe after a failed dup(3, -2)",
        );
        namec::close_chan(&writer);
    }

    #[test]
    fn bind_or_mount_target_resolution_failure_closes_source_chan() {
        let (reader, mut writer) = open_pipe_pair();
        let pgrp = Arc::new(Lock::new("pgrp-leak-test", Pgrp::new()));
        let root = devcons::attach();
        assert!(
            finish_bind_or_mount(
                &pgrp,
                &root,
                &root,
                reader,
                b"#c/no-such-target",
                MREPL,
                true,
            )
            .is_err()
        );
        assert!(
            devpipe::write(&mut writer, b"x", 0).is_err(),
            "target namec failure must close-dispatch the resolved source/mount chan",
        );
        namec::close_chan(&writer);
    }
}
