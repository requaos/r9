//! RISC-V ecall syscall dispatch (Plan 9 wire numbers).
//!
//! Wire contract: number in a7, arguments in a0..a4, result in a0.  The
//! process's Sv39 root is active and sstatus.SUM is set, so validated user
//! pointers can be accessed directly after the constructors fault pages in.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicI32, Ordering};

use port::attach::{AttachError, Class, attach};
use port::dat::{Chan, DEV_PIPE, DEV_ROOT, DEV_SD, DEV_SSL, OEXEC, OTRUNC};
use port::mcslock::LockNode;
use port::namec::{self, NamecMode, PATHMAX};
use port::pgrp::{MAEAD, MAFTER, MBEFORE, MMASK, MORDER};
use port::println;
use crate::exec;
use crate::proc::{self, Proc, SegKind};
use crate::trap::{NCONT, NDFLT, NRSTR, NSAVE};
use crate::trap::TrapFrame;
use crate::usermem::{UserSlice, UserSliceMut, UserString};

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
const WSTAT_: u64 = 26;
const FWSTAT_: u64 = 27;
const NOTIFY: u64 = 28;
const NOTED: u64 = 29;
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
const WSTAT: u64 = 44;
const FWSTAT: u64 = 45;
const MOUNT: u64 = 46;
const AWAIT: u64 = 47;
const PREAD: u64 = 50;
const PWRITE: u64 = 51;
const SYNC: u64 = 52;
const NSEC: u64 = 53;

const EXEC_DONE: u64 = u64::MAX - 1;
const NOTED_DONE: u64 = u64::MAX - 2;



type Handler = fn(&mut TrapFrame, &mut Proc) -> u64;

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

pub fn dispatch(frame: &mut TrapFrame) {
    port::smp::count(port::smp::CpuEvent::Syscall);
    let Some(mut proc) = proc::current() else {
        println!("syscall dispatch with no current process");
        frame.set_syscall_ret(-1);
        frame.sepc = frame.sepc.wrapping_add(4);
        return;
    };
    proc::set_current_frame(frame as *mut TrapFrame);
    let n = frame.syscall_nr();
    let result = match DISPATCH.get(n as usize) {
        Some(Some(handler)) => handler(frame, &mut proc),
        _ => {
            println!("syscall {n} unimplemented");
            proc.set_errstr("syscall not implemented");
            -1i64 as u64
        }
    };
    proc::clear_current_frame();
    if n == EXEC && result == EXEC_DONE {
        proc::maybe_preempt(frame);
        return;
    }
    if n == NOTED && result == NOTED_DONE {
        if proc::deliver_notes(frame) {
            // A nested note stays queued until the next boundary.
        }
        proc::maybe_preempt(frame);
        return;
    }
    frame.set_syscall_ret(result as i64);
    frame.sepc = frame.sepc.wrapping_add(4);
    if proc::deliver_notes(frame) {
        // Handler frame installed or process exited.
    }
    proc::maybe_preempt(frame);
}

fn sargs(frame: &TrapFrame, arity: usize) -> Option<[u64; 5]> {
    let mut out = [0u64; 5];
    for (i, slot) in out.iter_mut().enumerate().take(arity) {
        *slot = frame.syscall_arg(i);
    }
    Some(out)
}

fn copy_user_str(proc: &mut Proc, va: u64, max: usize) -> Result<Vec<u8>, &'static str> {
    UserString::copy_from(proc, va, max)
}

fn err(proc: &mut Proc, msg: impl Into<port::errstr::Words>) -> u64 {
    proc.set_errstr_words(&msg.into());
    -1i64 as u64
}

fn err_str(proc: &mut Proc, msg: &str) -> u64 {
    proc.set_errstr(msg);
    -1i64 as u64
}

const MAX_IO_PIN: u64 = 256 * 1024;

fn seekable_limit(dev: usize, n: u64) -> Option<u64> {
    match dev {
        DEV_ROOT => Some(n),
        DEV_SD => Some(n.min(port::devsd::SDMAXIO as u64)),
        _ => None,
    }
}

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

fn window_offset(off: u64, at: u64) -> u64 {
    if off == u64::MAX { off } else { off.wrapping_add(at) }
}

fn sys_pwrite(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 4) else { return err_str(proc, "pwrite: bad argument block") };
    let (fd, buf, n, off) = (args[0] & 0xffff_ffff, args[1], args[2] & 0xffff_ffff, args[3]);
    let Some(mut chan) = proc.fd_op_ref(fd) else { return err_str(proc, "pwrite: bad fd") };
    let result = match seekable_limit(chan.dev, n) {
        Some(limit) => io_windows(limit, |at, want| {
            let src = UserSlice::new(proc, buf.wrapping_add(at), want)?;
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

fn sys_pread(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 4) else { return err_str(proc, "pread: bad argument block") };
    let (fd, buf, n, off) = (args[0] & 0xffff_ffff, args[1], args[2] & 0xffff_ffff, args[3]);
    let Some(mut chan) = proc.fd_op_ref(fd) else { return err_str(proc, "pread: bad fd") };
    let result = match seekable_limit(chan.dev, n) {
        Some(limit) => io_windows(limit, |at, want| {
            let mut dst = UserSliceMut::new(proc, buf.wrapping_add(at), want)?;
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

fn sys_sync(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 1) else { return err_str(proc, "sync: bad argument block") };
    let fd = args[0] & 0xffff_ffff;
    let Some(chan) = proc.fd_op_ref(fd) else { return err_str(proc, "sync: bad fd") };
    let result = port::namec::sync_chan(&chan);
    proc.fd_op_done(fd, chan);
    match result {
        Ok(()) => 0,
        Err(msg) => err(proc, msg),
    }
}

fn sys_notify(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 1) else { return err_str(proc, "notify: bad argument block") };
    let handler = args[0];
    if handler == 0 {
        proc.notify_handler = None;
        return 0;
    }
    if handler & 3 != 0 {
        return err_str(proc, "notify: misaligned handler");
    }
    let in_text = proc.segments.as_ref().is_some_and(|s| s.image.is_exec(handler as usize));
    if !in_text {
        return err_str(proc, "notify: handler outside text segment");
    }
    proc.notify_handler = Some(handler);
    0
}

fn sys_noted(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 1) else { return err_str(proc, "noted: bad argument block") };
    let action = args[0] & 0xffff_ffff;
    match action {
        NCONT | NRSTR | NSAVE => {
            if !proc.notified {
                return err_str(proc, "noted: not notified");
            }
            let Some(saved) = proc.note_saved.take() else {
                return err_str(proc, "noted: bad saved frame");
            };
            proc.notified = false;
            if action == NSAVE {
                // Keep the handler stack as-is with a fresh saved slot for a
                // later NRSTR; the common test path only needs NCONT.
                proc.note_saved = Some(saved);
                proc.notified = true;
            } else {
                *frame = saved;
            }
            NOTED_DONE
        }
        NDFLT => {
            let last = proc.note_queue.pop_front();
            let msg = last.map(|n| n.msg[..n.len].to_vec()).unwrap_or_default();
            proc::exit_current(frame, &msg)
        }
        _ => err_str(proc, "noted: bad action"),
    }
}

fn sys_open(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 2) else { return err_str(proc, "open: bad argument block") };
    let (path_va, mode) = (args[0], (args[1] & 0xffff_ffff) as u32);
    let path = match copy_user_str(proc, path_va, PATHMAX) {
        Ok(path) => path,
        Err(msg) => return err(proc, msg),
    };
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err_str(proc, "open: no namespace (pre-exec)");
    };
    let c = match namec::namec(&path, slash, dot, &proc.pgrp, NamecMode::Open) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let opened = match namec::open_chan(&c, mode) {
        Ok(c) => c,
        Err(msg) => {
            port::namec::close_chan(&c);
            return err(proc, msg);
        }
    };
    match proc.fd_install_lowest(opened) {
        Some(slot) => slot,
        None => err_str(proc, "open: no free fd"),
    }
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

fn sys_bind(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 3) else { return err_str(proc, "bind: bad argument block") };
    let (name_va, old_va, flag) = (args[0], args[1], (args[2] & 0xffff_ffff) as u32);
    if flag & !MMASK != 0 || (flag & MORDER) == (MBEFORE | MAFTER) {
        return err_str(proc, "bind: bad flags");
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
        return err_str(proc, "bind: no namespace (pre-exec)");
    };
    let src = match namec::namec(&name, slash, dot, &proc.pgrp, NamecMode::BindSource) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let pg = proc.pgrp.clone();
    match finish_bind_or_mount(&pg, slash, dot, src, &old, flag, false) {
        Ok(()) => 0,
        Err(msg) => err(proc, msg),
    }
}

fn sys_chdir(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 1) else { return err_str(proc, "chdir: bad argument block") };
    let path = match copy_user_str(proc, args[0], PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err_str(proc, "chdir: no namespace (pre-exec)");
    };
    let c = match namec::namec(&path, slash, dot, &proc.pgrp, NamecMode::ToDir) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    if c.qid.typ & port::dat::QTDIR == 0 {
        port::namec::close_chan(&c);
        return err_str(proc, "chdir: not a directory");
    }
    if let Some(old) = proc.dot.replace(c) {
        port::namec::close_chan(&old);
    }
    0
}

fn sys_unmount(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 2) else { return err_str(proc, "unmount: bad argument block") };
    let (name_va, old_va) = (args[0], args[1]);
    if proc.slash.is_none() || proc.dot.is_none() {
        return err_str(proc, "unmount: no namespace (pre-exec)");
    }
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
        return err_str(proc, "unmount: no namespace (pre-exec)");
    };
    let tgt = match namec::namec(&old, slash, dot, &proc.pgrp, NamecMode::MountTarget) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let from = if let Some(name) = name_opt {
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
    let session = from.as_ref().and_then(port::devmnt::session_of);
    let pg = proc.pgrp.clone();
    let node = LockNode::new();
    let result = {
        let mut guard = pg.lock(&node);
        guard.unmount(&tgt, from.as_ref(), session.as_ref())
    };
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

fn sys_fversion(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 4) else { return err_str(proc, "fversion: bad argument block") };
    let (fd, msize, ver_va, nver) =
        (args[0] & 0xffff_ffff, (args[1] & 0xffff_ffff) as u32, args[2], args[3] & 0xffff_ffff);
    if nver == 0 {
        return err_str(proc, "fversion: zero-length version buffer");
    }
    let mut verbuf = match UserSliceMut::new(proc, ver_va, nver) {
        Ok(b) => b,
        Err(_) => return err_str(proc, "fversion: bad version buffer"),
    };
    let requested = {
        let buf = verbuf.as_slice();
        let Some(nul) = buf.iter().position(|&b| b == 0) else {
            return err_str(proc, "fversion: bad version specification");
        };
        &buf[..nul]
    };
    if !requested.is_empty() && requested != port::devmnt::VERSION9P {
        return err_str(proc, "fversion: bad 9P version specification");
    }
    let Some(mut chan) = proc.fd_take(fd) else { return err_str(proc, "fversion: bad fd") };
    let result = port::devmnt::fversion(&mut chan, msize, verbuf.as_slice_mut());
    proc.fd_store(fd, chan);
    match result {
        Ok(len) => len,
        Err(msg) => err(proc, msg),
    }
}

fn sys_mount(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 5) else { return err_str(proc, "mount: bad argument block") };
    let (fd, afd, old_va, flag, aname_va) = (
        args[0] & 0xffff_ffff,
        (args[1] & 0xffff_ffff) as u32 as i32,
        args[2],
        (args[3] & 0xffff_ffff) as u32,
        args[4],
    );
    let flag = flag & !MAEAD;
    if flag & !MMASK != 0 || (flag & MORDER) == (MBEFORE | MAFTER) {
        return err_str(proc, "mount: bad flags");
    }
    if afd != -1 {
        return err_str(proc, "mount: auth fd unsupported this era (D-02)");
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
    let Some(mut chan) = proc.fd_take(fd) else { return err_str(proc, "mount: bad fd") };
    let source = chan.path.clone();
    let legacy_wire = match port::legacy_9p::mount_gate(&chan, proc.no_legacy, false) {
        Ok(legacy) => legacy,
        Err(msg) => {
            proc.fd_store(fd, chan);
            return err(proc, msg);
        }
    };
    if (chan.dev != DEV_PIPE && chan.dev != DEV_SSL)
        || chan.mode & port::dat::OMASK != port::dat::ORDWR
    {
        proc.fd_store(fd, chan);
        return err_str(proc, "mount: fd is not a 9P connection");
    }
    if chan.mnt_session().is_none() {
        if let Err(msg) = port::devmnt::fversion(&mut chan, 0, &mut []) {
            proc.fd_store(fd, chan);
            return err(proc, msg);
        }
    }
    let Some(mnt) = chan.mnt_session() else {
        proc.fd_store(fd, chan);
        return err_str(proc, "mount: no 9P session after version");
    };
    proc.fd_store(fd, chan);
    let mut mnt_chan = match port::devmnt::attach(&mnt, &aname) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    mnt_chan.untrusted_wire = legacy_wire;
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        port::namec::close_chan(&mnt_chan);
        return err_str(proc, "mount: no namespace (pre-exec)");
    };
    let pg = proc.pgrp.clone();
    let root = (mnt_chan.devno, mnt_chan.qid.path);
    match finish_bind_or_mount(&pg, slash, dot, mnt_chan, &old, flag, true) {
        Ok(()) => {
            let node = LockNode::new();
            pg.lock(&node).label_mount(root.0, root.1, &source, &aname);
            0
        }
        Err(msg) => err(proc, msg),
    }
}

fn sys_stat(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 3) else { return err_str(proc, "stat: bad argument block") };
    let (path_va, buf_va, n) = (args[0], args[1], args[2] & 0xffff_ffff);
    let path = match copy_user_str(proc, path_va, PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };
    let mut sb = match UserSliceMut::new(proc, buf_va, n) {
        Ok(b) => b,
        Err(_) => return err_str(proc, "stat: bad user buffer"),
    };
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err_str(proc, "stat: no namespace (pre-exec)");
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

fn sys_fstat(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 3) else { return err_str(proc, "fstat: bad argument block") };
    let (fd, buf_va, n) = (args[0] & 0xffff_ffff, args[1], args[2] & 0xffff_ffff);
    let mut sb = match UserSliceMut::new(proc, buf_va, n) {
        Ok(b) => b,
        Err(_) => return err_str(proc, "fstat: bad user buffer"),
    };
    let Some(chan) = proc.fd_op_ref(fd) else { return err_str(proc, "fstat: bad fd") };
    let result = namec::stat_chan(&chan, sb.as_slice_mut());
    proc.fd_op_done(fd, chan);
    match result {
        Ok(count) => count,
        Err(msg) => err(proc, msg),
    }
}

fn valid_stat_wire(stat: &[u8]) -> Result<(), &'static str> {
    const BIT16SZ: usize = 2;
    const STATFIXLEN: usize = 49;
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

fn remove_chan(c: &Chan) -> Result<u64, &'static str> {
    port::namec::remove_chan(c).map(|_| 0)
}

fn wstat_chan(c: &Chan, stat: &[u8]) -> Result<u64, &'static str> {
    port::namec::wstat_chan(c, stat).map(|_| 0)
}

fn sys_remove(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 1) else { return err_str(proc, "remove: bad argument block") };
    let path = match copy_user_str(proc, args[0], PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err_str(proc, "remove: no namespace (pre-exec)");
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

fn sys_wstat(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 3) else { return err_str(proc, "wstat: bad argument block") };
    let (name_va, edir_va, n) = (args[0], args[1], args[2] & 0xffff_ffff);
    let (path, stat) = match wstat_stage_args(proc, name_va, edir_va, n) {
        Ok(v) => v,
        Err(msg) => return err(proc, msg),
    };
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err_str(proc, "wstat: no namespace (pre-exec)");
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

fn sys_fwstat(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 3) else { return err_str(proc, "fwstat: bad argument block") };
    let (fd, edir_va, n) = (args[0] & 0xffff_ffff, args[1], args[2] & 0xffff_ffff);
    let (_name, stat) = match wstat_stage_args(proc, 0, edir_va, n) {
        Ok(v) => v,
        Err(msg) => return err(proc, msg),
    };
    let Some(chan) = proc.fd_op_ref(fd) else { return err_str(proc, "fwstat: bad fd") };
    let result = wstat_chan(&chan, &stat);
    proc.fd_op_done(fd, chan);
    match result {
        Ok(v) => v,
        Err(msg) => err(proc, msg),
    }
}

fn sys_brk_(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 1) else { return err_str(proc, "brk: bad argument block") };
    let addr = args[0] as usize;
    if proc.segments.is_none() {
        return err_str(proc, "brk: no segments (pre-exec)");
    }
    if addr == 0 {
        return 0;
    }
    let (heap_base, old_end) = {
        let segs = proc.segments.as_ref().unwrap();
        (segs.heap.0.start, segs.heap.0.end)
    };
    if addr < heap_base {
        return err_str(proc, "brk: address below the heap base");
    }
    if addr > exec::USTOP {
        return err_str(proc, "brk: out of memory");
    }
    if port::attach::break_meets_segment(&proc.segments.as_ref().unwrap().attached, old_end, addr) {
        return err_str(proc, "brk: segments overlap");
    }
    let page = port::mem::PAGE_SIZE_4K;
    let new_pg = addr.next_multiple_of(page);
    let old_pg = old_end.next_multiple_of(page);
    if new_pg > old_pg {
        let flags = crate::vm::Flags::user_rw();
        let mut va = old_pg;
        while va < new_pg {
            if proc.space.translate(va as u64).is_none()
                && let Err(msg) = proc.space.map_new_page(va as u64, flags, SegKind::Bss)
            {
                return err(proc, msg);
            }
            va += page;
        }
    } else if new_pg < old_pg {
        proc.space.unmap_range(new_pg as u64, old_pg as u64);
    }
    proc.segments.as_mut().unwrap().heap.0.end = addr;
    0
}

fn sem_word(word: &UserSliceMut) -> &AtomicI32 {
    // SAFETY: the syscall checked the pointer is 4-byte aligned and the
    // slice is exactly four resident writable bytes.
    unsafe { &*word.as_slice().as_ptr().cast::<AtomicI32>() }
}

fn sys_semacquire(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 2) else { return err_str(proc, "semacquire: bad arg block") };
    let addr = args[0];
    let block = args[1] & 0xffff_ffff;
    if addr & 3 != 0 {
        return err_str(proc, "bad arg in system call");
    }
    loop {
        let mut word = match UserSliceMut::new(proc, addr, 4) {
            Ok(w) => w,
            Err(_) => return err_str(proc, "bad arg in system call"),
        };
        let atom = sem_word(&word);
        let val = atom.load(Ordering::SeqCst);
        if val < 0 {
            return err_str(proc, "bad arg in system call");
        }
        if val > 0 && atom.compare_exchange(val, val - 1, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            return 1;
        }
        if block == 0 {
            return 0;
        }
        proc::preempt_current();
        let _ = &mut word;
    }
}

fn sys_semrelease(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 2) else { return err_str(proc, "semrelease: bad arg block") };
    let addr = args[0];
    let delta = (args[1] & 0xffff_ffff) as u32 as i32;
    if addr & 3 != 0 {
        return err_str(proc, "bad arg in system call");
    }
    let word = match UserSliceMut::new(proc, addr, 4) {
        Ok(w) => w,
        Err(_) => return err_str(proc, "bad arg in system call"),
    };
    let atom = sem_word(&word);
    let old = atom.fetch_add(delta, Ordering::SeqCst);
    if old < 0 {
        atom.store(0, Ordering::SeqCst);
        err_str(proc, "bad arg in system call")
    } else {
        proc::preempt_current();
        0
    }
}

fn sys_exec(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 2) else { return err_str(proc, "exec: bad argument block") };
    let (path_va, argv_va) = (args[0], args[1]);
    let path = match copy_user_str(proc, path_va, PATHMAX) {
        Ok(s) => s,
        Err(msg) => return err(proc, msg),
    };
    let mut argv = Vec::new();
    if argv_va != 0 {
        let mut i = 0u64;
        loop {
            let slot_va = argv_va.wrapping_add(i * 8);
            let slot = match UserSlice::new(proc, slot_va, 8) {
                Ok(s) => s,
                Err(_) => return err_str(proc, "exec: bad argv block"),
            };
            let ptr = slot.read_u64(0).unwrap_or(0);
            if ptr == 0 {
                break;
            }
            if argv.len() >= 4096 {
                return err_str(proc, "exec: too many args");
            }
            match copy_user_str(proc, ptr, 64 * 1024) {
                Ok(a) => argv.push(a),
                Err(msg) => return err(proc, msg),
            }
            i += 1;
        }
    }
    // Resolve and read the executable from the caller's namespace.
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err_str(proc, "exec: no namespace (pre-exec)");
    };
    let c = match namec::namec(&path, slash, dot, &proc.pgrp, NamecMode::Open) {
        Ok(c) => c,
        Err(msg) => return err(proc, msg),
    };
    let mut opened = match namec::open_chan(&c, OEXEC) {
        Ok(c) => c,
        Err(msg) => {
            port::namec::close_chan(&c);
            return err(proc, msg);
        }
    };
    port::namec::close_chan(&c);
    let mut bytes = Vec::new();
    let mut off = 0u64;
    loop {
        let mut buf = [0u8; 8192];
        match namec::pread(&mut opened, &mut buf, off) {
            Ok(0) => break,
            Ok(n) => {
                bytes.extend_from_slice(&buf[..n as usize]);
                off += n;
                if bytes.len() > 64 * 1024 * 1024 {
                    port::namec::close_chan(&opened);
                    return err_str(proc, "exec: binary too large");
                }
            }
            Err(msg) => {
                port::namec::close_chan(&opened);
                return err(proc, msg);
            }
        }
    }
    port::namec::close_chan(&opened);
    let args: Vec<&[u8]> = argv.iter().map(|a| a.as_slice()).collect();
    match exec::exec_replace(proc, &bytes, &args) {
        Ok(()) => EXEC_DONE,
        Err(msg) => err_str(proc, msg),
    }
}

fn sys_close(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 1) else { return err_str(proc, "close: bad argument block") };
    let fd = args[0] & 0xffff_ffff;
    match proc.fd_take(fd) {
        Some(c) => {
            port::namec::close_chan(&c);
            0
        }
        None => err_str(proc, "close: bad fd"),
    }
}

fn sys_pipe(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 1) else { return err_str(proc, "pipe: bad argument block") };
    let arr_va = args[0];
    let mut arr = match UserSliceMut::new(proc, arr_va, 8) {
        Ok(a) => a,
        Err(_) => return err_str(proc, "pipe: bad fd array"),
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
            port::namec::close_chan(&e0);
            return err(proc, msg);
        }
    };
    let Some(pair) = proc.fd_install_pair(e0, e1) else {
        return err_str(proc, "pipe: no free fd pair");
    };
    let out = arr.as_slice_mut();
    out[0..4].copy_from_slice(&(pair.0 as u32).to_le_bytes());
    out[4..8].copy_from_slice(&(pair.1 as u32).to_le_bytes());
    0
}

fn dup_fd(proc: &mut Proc, old: u64, new: i32) -> Result<u64, &'static str> {
    let Some(c) = proc.fd_ref_clone(old) else { return Err("dup: bad old fd") };
    if new == -1 {
        return proc.fd_install_lowest(c).ok_or("dup: no free fd");
    }
    if new < 0 {
        port::namec::close_chan(&c);
        return Err("fd out of range or not open");
    }
    match proc.fd_install_at(new as u64, c) {
        Some(evicted) => {
            if let Some(old_chan) = evicted {
                port::namec::close_chan(&old_chan);
            }
            Ok(new as u64)
        }
        None => Err("fd out of range or not open"),
    }
}

fn sys_dup(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 2) else { return err_str(proc, "dup: bad argument block") };
    let (old, new) = (args[0] & 0xffff_ffff, (args[1] & 0xffff_ffff) as u32 as i32);
    match dup_fd(proc, old, new) {
        Ok(slot) => slot,
        Err(msg) => err(proc, msg),
    }
}

fn sys_create(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 3) else { return err_str(proc, "create: bad argument block") };
    let (path_va, mode, perm) =
        (args[0], (args[1] & 0xffff_ffff) as u32, (args[2] & 0xffff_ffff) as u32);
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
        return err_str(proc, "create: empty final component");
    }
    let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
        return err_str(proc, "create: no namespace (pre-exec)");
    };
    let nomount = path[0] == b'#';
    let parent = match split {
        Some(0) => namec::namec(b"/", slash, dot, &proc.pgrp, NamecMode::Open),
        Some(i) => namec::namec(&path[..i], slash, dot, &proc.pgrp, NamecMode::Open),
        None => {
            let mut d = dot.dup();
            let chain = {
                let node = LockNode::new();
                let guard = proc.pgrp.lock(&node);
                guard.chain_snapshot(&d)
            };
            if let Some(chain) = chain {
                let Some(head) = chain.first() else {
                    return err_str(proc, "create: empty union chain");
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
        return err_str(proc, "create: parent not a directory");
    }
    let opened = match namec::walk_one_union(&parent, final_name, &proc.pgrp, nomount) {
        Ok(existing) => {
            if mode & port::dat::OEXCL != 0 {
                port::namec::close_chan(&existing);
                port::namec::close_chan(&parent);
                return err_str(proc, "create: file exists");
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
        Err(_) => {
            let device_mode = mode & !(port::dat::OEXCL | port::dat::OCEXEC);
            match namec::create_chan_union(&parent, final_name, device_mode, perm, &proc.pgrp, nomount) {
                Ok(mut c) => {
                    port::namec::mark_fd_state(&mut c, mode);
                    c
                }
                Err(msg) => {
                    port::namec::close_chan(&parent);
                    return err(proc, msg);
                }
            }
        }
    };
    port::namec::close_chan(&parent);
    match proc.fd_install_lowest(opened) {
        Some(slot) => slot,
        None => err_str(proc, "create: no free fd"),
    }
}

fn sys_fd2path(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 3) else { return err_str(proc, "fd2path: bad argument block") };
    let (fd, buf_va, n) = (args[0] & 0xffff_ffff, args[1], args[2] & 0xffff_ffff);
    let mut dst = match UserSliceMut::new(proc, buf_va, n) {
        Ok(b) => b,
        Err(_) => return err_str(proc, "fd2path: bad user buffer"),
    };
    let Some(path) = proc.fd_path(fd) else { return err_str(proc, "fd2path: bad fd") };
    let dst = dst.as_slice_mut();
    if dst.is_empty() {
        return 0;
    }
    let copy = path.len().min(dst.len() - 1);
    dst[..copy].copy_from_slice(&path[..copy]);
    dst[copy] = 0;
    0
}

fn sys_rfork(frame: &mut TrapFrame, _proc: &mut Proc) -> u64 {
    proc::sys_rfork(frame) as u64
}

fn sys_seek(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 4) else { return err_str(proc, "seek: bad argument block") };
    let (rv, fd, off, base) =
        (args[0], args[1] & 0xffff_ffff, args[2] as i64, (args[3] & 0xffff_ffff) as u32 as i32);
    let mut rv_slot = match UserSliceMut::new(proc, rv, 8) {
        Ok(s) => s,
        Err(_) => return err_str(proc, "seek: bad result pointer"),
    };
    let Some(mut chan) = proc.fd_op_ref(fd) else { return err_str(proc, "seek: bad fd") };
    let result = (|chan: &mut Chan| {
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
            rv_slot.write_u64(0, v);
            0
        }
        Err(msg) => err(proc, msg),
    }
}

fn sys_errstr(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 2) else { return err_str(proc, "errstr: bad argument block") };
    let (buf, n) = (args[0], args[1] & 0xffff_ffff);
    if n == 0 {
        return err_str(proc, "bad arg in system call");
    }
    let mut dst = match UserSliceMut::new(proc, buf, n) {
        Ok(b) => b,
        Err(_) => return err_str(proc, "errstr: bad user buffer"),
    };
    let old = proc.errstr;
    proc.errstr = port::errstr::generrstr(&old, dst.as_slice_mut());
    0
}

fn sys_sleep(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 1) else { return err_str(proc, "sleep: bad argument block") };
    let ms = args[0] & 0xffff_ffff;
    if (ms as i32) <= 0 || ms == 0 {
        proc::preempt_current();
        return 0;
    }
    if !proc.note_queue.is_empty() {
        return err_str(proc, "interrupted");
    }
    let deadline = proc::current_tick().saturating_add(ms);
    loop {
        if proc::current_tick() >= deadline {
            return 0;
        }
        proc::sleep_current(deadline);
        if !proc.note_queue.is_empty() && proc::current_tick() < deadline {
            return err_str(proc, "interrupted");
        }
    }
}

fn sys_alarm(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 1) else { return err_str(proc, "alarm: bad argument block") };
    let ms = args[0] & 0xffff_ffff;
    let now = proc::current_tick();
    let old = if proc.alarm_at != 0 { proc.alarm_at.saturating_sub(now) } else { 0 };
    proc.alarm_at = if ms == 0 { 0 } else { now + ms };
    old
}

fn sys_await(frame: &mut TrapFrame, _proc: &mut Proc) -> u64 {
    proc::sys_await(frame) as u64
}

fn sys_segattach(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 5) else { return err_str(proc, "segattach: bad argument block") };
    let (attr, class_va, va, len) =
        (args[0] & 0xffff_ffff, args[1], args[2] as usize, args[3] as usize);
    let fd = args[4] as i64;
    let class_name = match copy_user_str(proc, class_va, 32) {
        Ok(name) => name,
        Err(msg) => return err(proc, msg),
    };
    let Some(class) = Class::from_name(&class_name) else {
        return err_str(proc, AttachError::BadArg.message());
    };
    if !matches!(class, Class::Memory | Class::Shared) {
        return err_str(proc, "segattach: file-backed segment unsupported");
    }
    if fd != -1 {
        return err_str(proc, AttachError::BadArg.message());
    }
    let attempted = proc.segments.as_ref().map(|segments| {
        attach(&segments.image_ranges(), &segments.attached, class, attr, va, len, exec::USTOP)
    });
    let Some(attempted) = attempted else {
        return err_str(proc, "segattach: no segments (pre-exec)");
    };
    match attempted {
        Ok(segment) => {
            if let Some(segs) = proc.segments.as_mut() {
                segs.attached.push(segment);
            }
            segment.base as u64
        }
        Err(reason) => err_str(proc, reason.message()),
    }
}

fn sys_segdetach(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 1) else { return err_str(proc, "segdetach: bad arg block") };
    let addr = args[0] as usize;
    let at = proc
        .segments
        .as_ref()
        .and_then(|segments| segments.attached.iter().position(|segment| segment.contains(addr)));
    match at {
        Some(at) => {
            let segment = proc.segments.as_mut().unwrap().attached.remove(at);
            proc.space.unmap_range(segment.base as u64, segment.top as u64);
            0
        }
        None => err_str(proc, AttachError::BadArg.message()),
    }
}

fn sys_segfree(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 2) else { return err_str(proc, "segfree: bad argument block") };
    let (va, len) = (args[0] as usize, args[1] as usize);
    let Some(segments) = proc.segments.as_ref() else {
        return err_str(proc, "segfree: no segments (pre-exec)");
    };
    let zeroed = [&segments.heap, &segments.stack, &segments.tos]
        .iter()
        .find(|range| range.0.contains(&va))
        .map(|range| {
            (port::attach::round_down_page(range.0.start), port::attach::round_up_page(range.0.end))
        })
        .or_else(|| segments.image.zero_span(va));
    let Some((base, top)) =
        segments.attached_at(va).map(|segment| (segment.base, segment.top)).or(zeroed)
    else {
        return err_str(proc, AttachError::BadArg.message());
    };
    let span = match port::attach::span_within(base, top, va, len) {
        Ok(span) => span,
        Err(reason) => return err_str(proc, reason.message()),
    };
    let mut page = span.0.start;
    while page < span.0.end {
        if let Some(segs) = proc.segments.as_ref()
            && let Some(kind) = segs.classify(page)
            && matches!(kind, SegKind::Text | SegKind::Rodata | SegKind::Data)
        {
            return err_str(proc, AttachError::BadArg.message());
        }
        page += port::mem::PAGE_SIZE_4K;
    }
    proc.space.unmap_range(span.0.start as u64, span.0.end as u64);
    0
}

fn sys_nsec(_frame: &mut TrapFrame, _proc: &mut Proc) -> u64 {
    let freq = crate::timer::timebase_hz().max(1);
    crate::timer::read_time().saturating_mul(1_000_000_000) / freq
}

fn sys_rendezvous(frame: &mut TrapFrame, proc: &mut Proc) -> u64 {
    let Some(args) = sargs(frame, 2) else { return err_str(proc, "rendezvous: bad arg block") };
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
            proc::rendez_wake(s.pid, value);
            s.value
        }
        None => {
            loop {
                let paired = {
                    let node = LockNode::new();
                    !rgrp.lock(&node).is_parked(proc.pid)
                };
                if paired {
                    break;
                }
                proc::block_current();
            }
            proc.rendval
        }
    }
}

fn sys_exits(frame: &mut TrapFrame, _proc: &mut Proc) -> u64 {
    proc::sys_exits(frame)
}
