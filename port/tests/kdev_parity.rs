//! Phase 10 (KDEV-01..KDEV-05) host parity suite for the six non-network
//! kernel devices: `#c` devcons, `#d` devdup, `#e` devenv, `#s` devsrv,
//! `#|` devpipe and `#p` devproc.
//!
//! Every assertion is read against Harvey's C at the flake-pinned rev
//! (c697666ba; `sys/src/9/port/dev{cons,dup,env,srv,pipe,proc}.c`).  The
//! file is one test binary: the devices' hooks are set-once statics, so
//! the tests share one fake kernel (proc table, fd group, env group,
//! clock, console) and serialize on `SERIAL`.  `#I` is deliberately
//! absent: Phase 6 owns it until it closes.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once};

use port::dat::{
    Chan, DEV_CONS, DEV_PIPE, OCEXEC, ORCLOSE, ORDWR, OREAD, OTRUNC, OWRITE, QTDIR, Qid,
};
use port::devcons::{self, BinTime, SwapHooks, SwapSnapshot, UserHooks};
use port::devdup::{self, DupHooks};
use port::devenv::{self, EnvGroup};
use port::devpipe::{self, PIPE_Q_CAP, PipeHooks};
use port::devproc::{self, ProcHooks, ProcInfo};
use port::devsrv;
use port::fdgrp::FdGroup;
use port::mcslock::Lock;
use port::namec;
use port::tod::Adjust;

// ---------------------------------------------------------------------------
// Serialization and the shared fake kernel
// ---------------------------------------------------------------------------

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

static DEVCONS_HOOKS: Once = Once::new();

static TEST_USER: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static TEST_PID: AtomicU64 = AtomicU64::new(1049);

fn stub_current_user() -> Vec<u8> {
    TEST_USER.lock().unwrap().clone()
}

fn stub_set_user(user: Vec<u8>) {
    *TEST_USER.lock().unwrap() = user;
}

fn stub_pid() -> u64 {
    TEST_PID.load(Ordering::Relaxed)
}

fn set_user(name: &[u8]) {
    *TEST_USER.lock().unwrap() = name.to_vec();
}

static CLOCK: Mutex<BinTime> = Mutex::new(BinTime {
    nsec: 1_700_000_000_123_456_789,
    ticks: 0x0102_0304_0506_0708,
    hz: 2_400_000_000,
});

fn stub_clock() -> Option<BinTime> {
    Some(*CLOCK.lock().unwrap())
}

static ADJUSTS: Mutex<Vec<Adjust>> = Mutex::new(Vec::new());

fn stub_adjust(adjust: Adjust) -> port::Result<()> {
    ADJUSTS.lock().unwrap().push(adjust);
    Ok(())
}

static SWAP_KICKS: AtomicUsize = AtomicUsize::new(0);
static SWAP_ATTACHED: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn stub_swap_snapshot() -> SwapSnapshot {
    SwapSnapshot {
        total_mem_bytes: 256 * 1024 * 1024,
        kernel_pages: 1024,
        user_used_pages: 3000,
        user_total_pages: 64512,
        swap_used_pages: 42,
        swap_total_pages: 65536,
        kheap_used_bytes: 4 * 1024 * 1024,
        kheap_max_bytes: 32 * 1024 * 1024,
        zram_bytes: 128 * 1024,
        zram_arenas: 3,
        passes: 7,
        pages_out: 50,
        pages_in: 8,
        incompressible: 2,
        swap_full: 0,
        quarantine_len: 1,
        epoch_seq: 99,
        tier2_used: 0,
        tier2_cap: 0,
        tier2_spills: 0,
        tier2_faults: 0,
        tier2_mac_errors: 0,
        tier2_discards: 0,
    }
}

fn stub_swap_kick() {
    SWAP_KICKS.fetch_add(1, Ordering::SeqCst);
}

fn stub_swap_attach(fd: u32) -> port::Result<()> {
    SWAP_ATTACHED.lock().unwrap().push(fd);
    Ok(())
}

fn stub_swap_detach() -> port::Result<()> {
    SWAP_ATTACHED.lock().unwrap().clear();
    Ok(())
}

/// Install every devcons hook this binary needs, once.
fn install_devcons_hooks() {
    DEVCONS_HOOKS.call_once(|| {
        devcons::set_user_hooks(UserHooks { current: stub_current_user, set: stub_set_user });
        devcons::set_pid_hook(stub_pid);
        devcons::set_clock_hook(stub_clock);
        devcons::set_clock_adjust_hook(stub_adjust);
        devcons::set_swap_hooks(SwapHooks {
            snapshot: stub_swap_snapshot,
            kick_pager: stub_swap_kick,
            attach_fd: stub_swap_attach,
            detach: stub_swap_detach,
        });
    });
}

/// The fake proc table (the arch PROC_TABLE's stand-in).
struct FakeProc {
    pid: u64,
    name: &'static str,
    state: &'static str,
    argv: Vec<u8>,
    pri: u32,
}

static PROCS: Mutex<Vec<FakeProc>> = Mutex::new(Vec::new());
static NOTES: Mutex<Vec<(u64, Vec<u8>)>> = Mutex::new(Vec::new());
static PROCH_HOOKS: Once = Once::new();

fn hook_list() -> Vec<u64> {
    PROCS.lock().unwrap().iter().map(|p| p.pid).collect()
}

fn hook_info(pid: u64, lend: &mut dyn FnMut(ProcInfo<'_>)) -> bool {
    let procs = PROCS.lock().unwrap();
    let Some(p) = procs.iter().find(|p| p.pid == pid) else {
        return false;
    };
    lend(ProcInfo {
        name: p.name.as_bytes(),
        user: b"glenda",
        state: p.state,
        args: &p.argv,
        pri: p.pri,
    });
    true
}

fn hook_set_pri(pid: u64, pri: u32) -> port::Result<()> {
    let mut procs = PROCS.lock().unwrap();
    let Some(p) = procs.iter_mut().find(|p| p.pid == pid) else {
        return Err("devproc: no such process");
    };
    p.pri = pri;
    Ok(())
}

fn hook_set_private(pid: u64) -> port::Result<()> {
    if PROCS.lock().unwrap().iter().any(|p| p.pid == pid) {
        Ok(())
    } else {
        Err("devproc: no such process")
    }
}

fn hook_wait_stop(_pid: u64) -> port::Result<()> {
    Ok(())
}

fn hook_post(pid: u64, msg: &[u8]) -> port::Result<()> {
    NOTES.lock().unwrap().push((pid, msg.to_vec()));
    Ok(())
}

fn install_proc_hooks() {
    PROCH_HOOKS.call_once(|| {
        devproc::set_proc_hooks(ProcHooks {
            list: hook_list,
            info: hook_info,
            set_pri: hook_set_pri,
            set_private: hook_set_private,
            waitstop: hook_wait_stop,
            kill: hook_wait_stop,
            ns: |_, _| false,
        });
        devproc::set_post_hook(hook_post);
    });
}

/// The fake calling process's fd group (devdup's and devsrv's resolver).
static FD_TABLE: Mutex<Option<FdGroup<32>>> = Mutex::new(None);

fn fd_resolve(fd: u64) -> Option<Chan> {
    FD_TABLE.lock().unwrap().as_ref().and_then(|g| g.ref_clone(fd))
}

fn fd_list() -> Vec<(u64, u32)> {
    FD_TABLE.lock().unwrap().as_ref().map(|g| g.list_open()).unwrap_or_default()
}

static DUP_HOOKS: Once = Once::new();

fn install_dup_hooks() {
    DUP_HOOKS.call_once(|| {
        devdup::set_hooks(DupHooks { resolve: fd_resolve, list: fd_list });
        devsrv::set_resolve_hook(fd_resolve);
    });
}

/// The fake operating proc's env group (devenv's hook).
static ENV_CURRENT: Mutex<Option<Arc<Lock<EnvGroup>>>> = Mutex::new(None);
static ENV_HOOK: Once = Once::new();

fn env_group_hook() -> Option<Arc<Lock<EnvGroup>>> {
    ENV_CURRENT.lock().unwrap().clone()
}

fn install_env_hook() {
    ENV_HOOK.call_once(|| devenv::set_group_hook(env_group_hook));
}

/// devpipe's block/wake hooks.  The suite never parks a reader or writer;
/// the scripted blocking cases live in devpipe_test.rs.
static PIPE_WAKES: Mutex<Vec<Vec<u64>>> = Mutex::new(Vec::new());
static PIPE_HOOKS: Once = Once::new();

fn pipe_current() -> u64 {
    1
}

fn pipe_block() {}

fn pipe_wake(pids: &[u64]) {
    PIPE_WAKES.lock().unwrap().push(pids.to_vec());
}

fn pipe_note_pending() -> bool {
    false
}

fn install_pipe_hooks() {
    PIPE_HOOKS.call_once(|| {
        devpipe::set_hooks(PipeHooks {
            current: pipe_current,
            block: pipe_block,
            wake: pipe_wake,
            note_pending: pipe_note_pending,
        });
    });
}

// ---------------------------------------------------------------------------
// stat(5) wire helpers
// ---------------------------------------------------------------------------

/// The fixed part: size[2] type[2] dev[4] qid.typ[1] qid.vers[4]
/// qid.path[8] mode[4] atime[4] mtime[4] length[8].
struct StatRec {
    name: String,
    dev: u32,
    typ: u8,
    vers: u32,
    path: u64,
    mode: u32,
    length: u64,
    uid: String,
    gid: String,
    muid: String,
}

fn parse_stat(rec: &[u8]) -> StatRec {
    assert!(rec.len() >= 41);
    let sz = u16::from_le_bytes([rec[0], rec[1]]) as usize;
    assert_eq!(2 + sz, rec.len(), "convD2M's size prefix covers the record");
    let dev = u32::from_le_bytes(rec[4..8].try_into().unwrap());
    let typ = rec[8];
    let vers = u32::from_le_bytes(rec[9..13].try_into().unwrap());
    let path = u64::from_le_bytes(rec[13..21].try_into().unwrap());
    let mode = u32::from_le_bytes(rec[21..25].try_into().unwrap());
    let length = u64::from_le_bytes(rec[33..41].try_into().unwrap());
    let mut at = 41usize;
    let mut strings = Vec::new();
    for _ in 0..4 {
        let n = u16::from_le_bytes([rec[at], rec[at + 1]]) as usize;
        at += 2;
        strings.push(String::from_utf8(rec[at..at + n].to_vec()).unwrap());
        at += n;
    }
    assert_eq!(at, rec.len(), "the record ends exactly after four strings (statcheck)");
    StatRec {
        name: strings[0].clone(),
        dev,
        typ,
        vers,
        path,
        mode,
        length,
        uid: strings[1].clone(),
        gid: strings[2].clone(),
        muid: strings[3].clone(),
    }
}

fn stat_of(c: &Chan, f: fn(&Chan, &mut [u8]) -> port::Result<u64>) -> StatRec {
    let mut sb = [0u8; 512];
    let n = f(c, &mut sb).expect("stat") as usize;
    parse_stat(&sb[..n])
}

fn listing(buf: &[u8]) -> Vec<StatRec> {
    let mut out = Vec::new();
    let mut at = 0usize;
    while at + 2 <= buf.len() {
        let sz = u16::from_le_bytes([buf[at], buf[at + 1]]) as usize;
        if sz == 0 {
            break;
        }
        out.push(parse_stat(&buf[at..at + 2 + sz]));
        at += 2 + sz;
    }
    assert_eq!(at, buf.len(), "the listing parses to the last byte");
    out
}

fn read_all(c: &mut Chan, f: fn(&mut Chan, &mut [u8], u64) -> port::Result<u64>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 7];
    loop {
        let n = f(c, &mut buf, u64::MAX).expect("a streaming read") as usize;
        if n == 0 {
            return out;
        }
        out.extend_from_slice(&buf[..n]);
    }
}

fn root_chan(dev: usize, name: &[u8]) -> Chan {
    let mut c = Chan::new(dev, Qid { path: 0, vers: 0, typ: QTDIR }, 0);
    c.path = name.to_vec();
    c
}

// ---------------------------------------------------------------------------
// #c — devcons
// ---------------------------------------------------------------------------

#[test]
fn devcons_parity_time_hostowner_user_pid_swap() {
    let _serial = serial();
    install_devcons_hooks();
    set_user(b"glenda");

    let root = devcons::attach();
    let root = devcons::open(&root, OREAD).expect("open #c");
    let mut root = root;
    let raw = read_all(&mut root, devcons::read);
    let files = listing(&raw);
    let names: Vec<&str> = files.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "cons",
            "null",
            "user",
            "hostowner",
            "time",
            "consctl",
            "pid",
            "random",
            "urandom",
            "sysstat",
            "bintime",
            "swap",
            "sysname",
            "mnt",
            "principal",
            "platformseed",
            "reboot"
        ],
        "#c's file table"
    );
    let user = files.iter().find(|e| e.name == "user").unwrap();
    assert_eq!(files.iter().find(|e| e.name == "principal").unwrap().mode, 0o444);
    assert_eq!(user.mode, 0o666, "the donor's #c/user is 0666 (userwrite)");
    assert!(
        files.iter().all(|e| e.dev == DEV_CONS as u32
            && (e.typ == 0 || (e.name == "mnt" && e.typ == 0x80))),
        "every #c file's dev/type (mnt is the one directory)"
    );
    let time = files.iter().find(|e| e.name == "time").unwrap();
    assert_eq!(time.mode, 0o664);
    assert_eq!(time.length, 78, "time is NUMSIZE + 3*VLNUMSIZE bytes");

    // #c/time: the donor's readtime shape — secs, nsec, ticks, fasthz.
    let walked = devcons::walk(&devcons::attach(), b"time").expect("walk time");
    let mut t = devcons::open(&walked, OREAD).expect("read-open time");
    let mut buf = [0u8; 128];
    let n = devcons::read(&mut t, &mut buf, 0).expect("read time") as usize;
    let text = std::str::from_utf8(&buf[..n]).unwrap();
    assert_eq!(
        text,
        format!(
            "{:>11} {:>21} {:>21} {:>21} ",
            1_700_000_000u64,
            1_700_000_000_123_456_789u64,
            0x0102_0304_0506_0708u64,
            2_400_000_000u64
        ),
        "readtime's four fixed-width fields"
    );
    assert_eq!(n, 78);
    let mut tail = [0u8; 128];
    let m = devcons::read(&mut t, &mut tail, 12).expect("read time at an offset") as usize;
    assert_eq!(&tail[..m], &buf[12..n], "readtime honours the offset");

    // #c/time write: settime's decimal seconds, hostowner-only.
    let mut tw = devcons::open(&walked, OWRITE).expect("hostowner write-open time");
    ADJUSTS.lock().unwrap().clear();
    assert_eq!(devcons::write(&mut tw, b"1700000000").expect("set the time"), 10);
    assert_eq!(
        *ADJUSTS.lock().unwrap(),
        [Adjust::Nanoseconds(1_700_000_000_000_000_000)],
        "writetime reaches the clock"
    );
    assert_eq!(devcons::write(&mut tw, b"1234567890123"), Err(port::tod::EBADTIMECTL));
    assert_eq!(devcons::write(&mut tw, b"0"), Err(port::tod::EBADTIMECTL));
    assert_eq!(devcons::write(&mut tw, b"-1"), Err(port::tod::EBADTIMECTL));
    assert_eq!(devcons::write(&mut tw, b"123junk").expect("strtol stops at junk"), 7);
    assert_eq!(
        *ADJUSTS.lock().unwrap(),
        [Adjust::Nanoseconds(1_700_000_000_000_000_000), Adjust::Nanoseconds(123_000_000_000)]
    );
    set_user(b"alice");
    assert!(devcons::open(&walked, OWRITE).is_err(), "a non-hostowner cannot write-open time");
    let mut read_only = devcons::open(&walked, OREAD).expect("anyone reads time");
    assert_eq!(
        devcons::write(&mut read_only, b"1"),
        Err("devcons: time is the hostowner's to write")
    );
    set_user(b"glenda");

    // #c/hostowner: the donor reads `eve`, so an unset store answers the
    // hostowner default (glenda) rather than EOF; a write replaces it.
    let hw = devcons::walk(&devcons::attach(), b"hostowner").expect("walk hostowner");
    let mut hr = devcons::open(&hw, OREAD).expect("read hostowner");
    let n = devcons::read(&mut hr, &mut buf, 0).expect("read hostowner") as usize;
    assert_eq!(&buf[..n], b"glenda", "the unset hostowner reads the eve default");
    assert_eq!(stat_of(&hw, devcons::stat).length, 6);
    let mut hw = devcons::open(&hw, OWRITE).expect("write hostowner");
    assert_eq!(devcons::write(&mut hw, b"bootes\n").expect("the eve write"), 7);
    let mut hr =
        devcons::open(&devcons::walk(&devcons::attach(), b"hostowner").unwrap(), OREAD).unwrap();
    let n = devcons::read(&mut hr, &mut buf, 0).unwrap() as usize;
    assert_eq!(&buf[..n], b"bootes\n", "the store replaces the eve default");
    // Restore: become the new hostowner through the injected user hook.
    set_user(b"bootes\n");
    let mut restore =
        devcons::open(&devcons::walk(&devcons::attach(), b"hostowner").unwrap(), OWRITE).unwrap();
    assert_eq!(devcons::write(&mut restore, b"glenda").unwrap(), 6);
    set_user(b"glenda");

    // #c/user: readstr of the current user; a write of exactly "none"
    // is the donor userwrite; anything else is Eperm.
    let uw = devcons::walk(&devcons::attach(), b"user").expect("walk user");
    let mut ur = devcons::open(&uw, OREAD).expect("read user");
    let n = devcons::read(&mut ur, &mut buf, 0).expect("read user") as usize;
    assert_eq!(&buf[..n], b"glenda", "#c/user is the operating proc's user");
    let mut uw_out = devcons::open(&uw, OWRITE).expect("0666: user opens OWRITE");
    assert!(devcons::write(&mut uw_out, b"nobody").is_err(), "only 'none' is userwrite's");
    assert_eq!(devcons::write(&mut uw_out, b"none").expect("become none"), 4);
    let n = devcons::read(&mut ur, &mut buf, 0).expect("re-read user") as usize;
    assert_eq!(&buf[..n], b"none", "userwrite replaces the user");
    set_user(b"glenda");

    // #c/pid: decimal ASCII via the pid hook (the pinned unpadded form).
    let pw = devcons::walk(&devcons::attach(), b"pid").expect("walk pid");
    let mut pr = devcons::open(&pw, OREAD).expect("read pid");
    let n = devcons::read(&mut pr, &mut buf, 0).expect("read pid") as usize;
    assert_eq!(&buf[..n], b"1049");
    let m = devcons::read(&mut pr, &mut buf, 2).expect("pid at 2") as usize;
    assert_eq!(&buf[..m], b"49", "readstr offset discipline");
    assert_eq!(stat_of(&pw, devcons::stat).length, 4);
    assert!(devcons::open(&pw, OWRITE).is_err(), "pid is read-only");

    // #c/null: a write is consumed, a read is EOF.
    let nw = devcons::walk(&devcons::attach(), b"null").expect("walk null");
    let mut nr = devcons::open(&nw, OREAD).expect("read null");
    assert_eq!(devcons::read(&mut nr, &mut buf, 0).expect("null read"), 0);
    let mut nw = devcons::open(&nw, OWRITE).expect("write null");
    assert_eq!(devcons::write(&mut nw, b"discard").expect("null write"), 7);

    // #c/swap: the donor's 256-byte write bound, the start verb, and the
    // strtoul fd form (leading decimal digits; trailing bytes ignored).
    let sw = devcons::walk(&devcons::attach(), b"swap").expect("walk swap");
    let mut sw = devcons::open(&sw, OWRITE).expect("open swap");
    swap_reset();
    assert_eq!(devcons::write(&mut sw, b"start").expect("kick"), 5);
    assert_eq!(SWAP_KICKS.load(Ordering::SeqCst), 1);
    assert_eq!(devcons::write(&mut sw, b"3junk").expect("strtoul fd"), 5);
    assert_eq!(*SWAP_ATTACHED.lock().unwrap(), [3]);
    let mut long = b"start".to_vec();
    long.resize(255, b'x');
    assert_eq!(devcons::write(&mut sw, &long).expect("the 255-byte form fits"), 255);
    long.push(b'x');
    assert!(devcons::write(&mut sw, &long).is_err(), "the donor's n >= 256 is Egreg");
    assert!(devcons::write(&mut sw, b"bogus").is_err(), "a non-digit fd is Ebadarg");
}

fn swap_reset() {
    SWAP_KICKS.store(0, Ordering::SeqCst);
    SWAP_ATTACHED.lock().unwrap().clear();
}

// ---------------------------------------------------------------------------
// #d — devdup
// ---------------------------------------------------------------------------

#[test]
fn devdup_parity_surface_and_ctl_line() {
    let _serial = serial();
    install_dup_hooks();

    let pipe = devpipe::attach();
    let c0 = devpipe::walk(&pipe, b"data").expect("walk data");
    let mut e0 = namec::open_chan(&c0, ORDWR).expect("open data");
    e0.iounit = 4072;
    e0.devno = 9;
    let cons = root_chan(DEV_CONS, b"#c/cons");
    let mut cons = devcons::open(&cons, OREAD).expect("open cons");
    cons.iounit = 0;
    let mut table = FdGroup::<32>::new();
    assert_eq!(table.alloc_lowest(e0), Some(0));
    assert!(table.store(2, cons).is_none());
    *FD_TABLE.lock().unwrap() = Some(table);

    let sroot = devdup::attach();
    let f0 = devdup::walk(&sroot, b"0").expect("walk #d/0");
    let f0ctl = devdup::walk(&sroot, b"0ctl").expect("walk #d/0ctl");
    let f2 = devdup::walk(&sroot, b"2").expect("walk #d/2");
    assert_eq!(f0.qid.path, 1);
    assert_eq!(f0ctl.qid.path, 2);
    assert_eq!(f2.qid.path, 5);

    let mut via = devdup::open(&f0, ORDWR).expect("#d/0 resolves the fd's ORDWR chan");
    assert_eq!(via.dev, DEV_PIPE);
    assert_eq!(via.iounit, 4072, "the referenced chan's iounit rides through");
    devpipe::write(&mut via, b"cross", u64::MAX).expect("write through #d/0");
    namec::close_chan(&via);
    assert!(devdup::open(&f2, OWRITE).is_err(), "fdtochan's mode check");
    assert!(devdup::open(&devdup::walk(&sroot, b"9").unwrap(), OREAD).is_err(), "absent fd");

    let mut listing_chan = devdup::open(&sroot, OREAD).expect("open #d root");
    let mut lb = [0u8; 1024];
    let n = devdup::read(&mut listing_chan, &mut lb, u64::MAX).expect("listing") as usize;
    let entries = listing(&lb[..n]);
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["0", "0ctl", "2", "2ctl"], "two entries per open fd, in fd order");
    assert_eq!(entries[0].mode, 0o600, "an ORDWR fd is 0600");
    assert_eq!(entries[1].mode, 0o400, "its ctl file is 0400");
    assert_eq!(entries[2].mode, 0o400, "an OREAD fd is 0400");

    // The procfdprint line: fd, mode, dc, devno, (qid), iounit, offset,
    // path.  Field 7 is libc iounit(2)'s token.
    let mut ctl = devdup::open(&f0ctl, OREAD).expect("open ctl");
    let mut line = [0u8; 256];
    let n = devdup::read(&mut ctl, &mut line, 0).expect("read ctl") as usize;
    let text = std::str::from_utf8(&line[..n]).unwrap();
    let toks: Vec<&str> = text.split_whitespace().collect();
    assert!(toks.len() >= 8, "{text}");
    assert_eq!(toks[0], "0", "fd");
    assert_eq!(toks[1], "rw", "mode");
    assert_eq!(toks[2], "|", "device dc");
    assert_eq!(toks[3], "9", "the chan's devno (the donor's %4ld c->dev)");
    assert_eq!(toks[7], "4072", "iounit");
    assert!(text.ends_with('\n'));
    assert_eq!(devdup::read(&mut ctl, &mut line, n as u64).unwrap(), 0, "readstr EOF");

    assert_eq!(stat_of(&f0, devdup::stat).mode, 0o600);
    assert_eq!(stat_of(&f0ctl, devdup::stat).mode, 0o400);
    assert_eq!(stat_of(&sroot, devdup::stat).name, "#d");
    assert!(devdup::write(&mut ctl, b"x", 0).is_err(), "dupwrite is Eperm");
}

// ---------------------------------------------------------------------------
// #e — devenv
// ---------------------------------------------------------------------------

#[test]
fn devenv_parity_trunc_and_remove_semantics() {
    let _serial = serial();
    install_env_hook();
    let group = Arc::new(Lock::new(
        "env",
        EnvGroup::seeded(&[(b"a", b"1"), (b"b", b"2"), (b"c", b"3")]).expect("seed"),
    ));
    *ENV_CURRENT.lock().unwrap() = Some(group.clone());

    let root = devenv::attach(b"").expect("attach");
    let mut root_rd = devenv::open(&root, OREAD).expect("open #e");
    let mut lb = [0u8; 2048];
    let n = devenv::read(&mut root_rd, &mut lb, u64::MAX).expect("listing") as usize;
    let entries = listing(&lb[..n]);
    assert_eq!(entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
    assert_eq!(stat_of(&root, devenv::stat).name, "#e");
    assert_eq!(stat_of(&root, devenv::stat).mode, 0x8000_0000 | 0o775);

    // The donor's `if(trunc && e->value)` arm: truncating an EMPTY value
    // does not bump the entry version; truncating a non-empty one does.
    let d = devenv::create(&root, b"d", OWRITE, 0o666).expect("create d");
    assert_eq!(d.qid.vers, 0);
    assert_eq!(stat_of(&d, devenv::stat).vers, 0);
    let d_trunc = devenv::open(&d, OWRITE | OTRUNC).expect("trunc empty");
    assert_eq!(stat_of(&d_trunc, devenv::stat).vers, 0, "an empty value has no vers bump");
    let mut d_w = devenv::open(&d, OWRITE).expect("open d");
    devenv::write(&mut d_w, b"x", 0).expect("write d");
    assert_eq!(stat_of(&d_w, devenv::stat).vers, 1);
    let d_trunc = devenv::open(&devenv::walk(&root, b"d").unwrap(), OWRITE | OTRUNC).unwrap();
    assert_eq!(stat_of(&d_trunc, devenv::stat).vers, 2, "a non-empty trunc bumps");

    // The donor's envremove: the last entry swaps into the hole.
    let bw = devenv::walk(&root, b"b").expect("walk b");
    devenv::remove(&bw).expect("remove b");
    let node = port::mcslock::LockNode::new();
    let g = group.lock(&node);
    assert_eq!(
        g.entries().iter().map(|e| e.name.as_slice()).collect::<Vec<_>>(),
        [b"a".as_slice(), b"d", b"c"],
        "envremove swaps the last entry into the hole (donor envremove)"
    );
    drop(g);
    assert!(devenv::remove(&bw).is_err(), "a second remove is Enonexist");

    // Bounds and zero-gap writes.
    let a = devenv::walk(&root, b"a").expect("walk a");
    let mut a = devenv::open(&a, OWRITE).expect("open a");
    assert_eq!(devenv::write(&mut a, b"Z", 3).expect("zero-gap"), 1);
    let mut ar = devenv::open(&devenv::walk(&root, b"a").unwrap(), OREAD).unwrap();
    let n = devenv::read(&mut ar, &mut lb, 0).unwrap() as usize;
    assert_eq!(&lb[..n], b"1\0\0Z", "the gap is zero-filled");
    assert!(devenv::write(&mut a, b"v", devenv::MAXENVSIZE).is_err());
}

// ---------------------------------------------------------------------------
// #s — devsrv
// ---------------------------------------------------------------------------

#[test]
fn devsrv_parity_remove_rules_perms_and_posted_fd_guards() {
    let _serial = serial();
    install_dup_hooks();
    install_devcons_hooks();
    set_user(b"glenda");

    let pipe = devpipe::attach();
    let c0 = devpipe::walk(&pipe, b"data").expect("walk data");
    let e0 = namec::open_chan(&c0, ORDWR).expect("open data");
    let mut table = FdGroup::<32>::new();
    assert_eq!(table.alloc_lowest(e0), Some(0));
    *FD_TABLE.lock().unwrap() = Some(table);

    let root = devsrv::attach();
    let mut created = devsrv::create(&root, b"svc1", OWRITE, 0o666).expect("create svc1");
    assert_eq!(devsrv::write(&mut created, b"0", 0).expect("post fd 0"), 1);
    assert!(devsrv::write(&mut created, b"0", 0).is_err(), "a second post is Ebadusefd");
    namec::close_chan(&created);
    let walked = devsrv::walk(&root, b"svc1").expect("walk svc1");
    let posted = devsrv::open(&walked, ORDWR).expect("open the posted chan");
    assert_eq!(posted.dev, DEV_PIPE);
    namec::close_chan(&posted);
    assert!(devsrv::open(&walked, OWRITE | OTRUNC).is_err(), "srv file already exists");
    let stat = stat_of(&walked, devsrv::stat);
    assert_eq!(stat.name, "svc1");
    assert_eq!(stat.mode, 0o666);
    assert_eq!(
        (stat.uid.as_str(), stat.gid.as_str(), stat.muid.as_str()),
        ("glenda", "glenda", "glenda")
    );

    // The posted-fd guards (donor srvwrite): CCEXEC, CRCLOSE, QTAUTH.
    for (what, chan) in [
        ("close-on-exec", namec::open_chan(&c0, ORDWR | OCEXEC).unwrap()),
        ("remove-on-close", namec::open_chan(&c0, ORDWR | ORCLOSE).unwrap()),
        ("auth file", {
            let mut c = namec::open_chan(&c0, ORDWR).unwrap();
            c.qid.typ = 0x08; // QTAUTH
            c
        }),
    ] {
        let name = format!("guard-{what}");
        let mut svc = devsrv::create(&root, name.as_bytes(), OWRITE, 0o666).expect("create guard");
        let mut t = FdGroup::<32>::new();
        t.store(3, chan);
        *FD_TABLE.lock().unwrap() = Some(t);
        assert!(devsrv::write(&mut svc, b"3", 0).is_err(), "{what} must not post");
        let _ = devsrv::remove(&svc);
    }

    // Restore fd 0 for the remaining posts.
    let mut table = FdGroup::<32>::new();
    assert_eq!(table.alloc_lowest(namec::open_chan(&c0, ORDWR).unwrap()), Some(0));
    *FD_TABLE.lock().unwrap() = Some(table);

    // #s/boot can never be removed (donor srvremove).
    let mut boot = devsrv::create(&root, b"boot", OWRITE, 0o666).expect("create boot");
    devsrv::write(&mut boot, b"0", 0).expect("post boot");
    assert!(devsrv::remove(&boot).is_err(), "#s/boot is immortal");
    namec::close_chan(&boot);

    // A personal service is its owner's; an eve service only eve's.
    set_user(b"alice");
    let mut personal = devsrv::create(&root, b"personal", OWRITE, 0o666).expect("create personal");
    devsrv::write(&mut personal, b"0", 0).expect("post personal");
    set_user(b"bob");
    assert!(devsrv::remove(&personal).is_err(), "a personal service refuses a stranger");
    set_user(b"alice");
    devsrv::remove(&personal).expect("its owner removes it");
    set_user(b"glenda");

    // An eve-owned (system) service refuses a non-eve remover even when
    // its perm's other bits would allow a personal remove.
    let mut system = devsrv::create(&root, b"system", OWRITE, 0o667).expect("create system");
    devsrv::write(&mut system, b"0", 0).expect("post system");
    set_user(b"alice");
    assert!(devsrv::remove(&system).is_err(), "only eve removes an eve service");
    set_user(b"glenda");
    devsrv::remove(&system).expect("eve removes it");
    set_user(b"glenda");
}

// ---------------------------------------------------------------------------
// #| — devpipe
// ---------------------------------------------------------------------------

#[test]
fn devpipe_parity_iounit_stat_qlen_and_close() {
    let _serial = serial();
    install_pipe_hooks();

    let dir = devpipe::attach();
    let dirr = stat_of(&dir, devpipe::stat);
    assert_eq!((dirr.name.as_str(), dirr.mode), ("#|", 0x8000_0000 | 0o555));
    let mut rd = devpipe::open(&dir, OREAD).expect("open #|");
    let mut lb = [0u8; 512];
    let n = devpipe::read(&mut rd, &mut lb, u64::MAX).expect("listing") as usize;
    let ends = listing(&lb[..n]);
    assert_eq!(ends.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["data", "data1"]);
    assert_eq!(ends[0].mode, 0o600);
    assert_eq!(ends[0].length, 0, "qlen of an empty queue");
    assert_eq!(ends[0].path & 0x1f, 1);
    assert_eq!(ends[1].path & 0x1f, 2);

    let c0 = devpipe::walk(&dir, b"data").expect("walk data");
    let c1 = devpipe::walk(&dir, b"data1").expect("walk data1");
    let mut e0 = devpipe::open(&c0, ORDWR).expect("open data");
    let mut e1 = devpipe::open(&c1, ORDWR).expect("open data1");
    assert_eq!(e0.iounit, 64 * 1024, "pipeopen sets qiomaxatomic (Maxatomic)");
    assert_eq!(e1.iounit, 64 * 1024);

    devpipe::write(&mut e0, b"hello", u64::MAX).expect("write end 0");
    assert_eq!(stat_of(&c1, devpipe::stat).length, 5, "stat reports qlen");
    assert_eq!(stat_of(&c0, devpipe::stat).length, 0, "the other direction is empty");
    let n = devpipe::read(&mut e1, &mut lb, 999).expect("a pipe read ignores the offset") as usize;
    assert_eq!(&lb[..n], b"hello");
    assert_eq!(e1.offset, 0, "a pipe end never advances c.offset");

    // Close the write end: the reader drains then sees EOF.
    devpipe::write(&mut e1, b"tail", u64::MAX).unwrap();
    devpipe::close(&e1);
    let n = devpipe::read(&mut e0, &mut lb, u64::MAX).unwrap() as usize;
    assert_eq!(&lb[..n], b"tail");
    assert_eq!(devpipe::read(&mut e0, &mut lb, u64::MAX).unwrap(), 0, "EOF after hangup");
    assert!(
        devpipe::write(&mut e0, b"x", u64::MAX).is_err(),
        "a write into the closed read side errors (the note half is the arch's)"
    );

    // The donor's qreopen: both ends closed and reopened leave no stale
    // bytes (r9 clears them; Harvey leaves the queue's data — the
    // intentional, pinned difference recorded in the inventory).
    let dir2 = devpipe::attach();
    let a0 = devpipe::walk(&dir2, b"data").unwrap();
    let a1 = devpipe::walk(&dir2, b"data1").unwrap();
    let mut x0 = devpipe::open(&a0, ORDWR).unwrap();
    let x1 = devpipe::open(&a1, ORDWR).unwrap();
    devpipe::write(&mut x0, b"stale", u64::MAX).unwrap();
    devpipe::close(&x0);
    devpipe::close(&x1);
    let mut y0 = devpipe::open(&a0, ORDWR).unwrap();
    let mut y1 = devpipe::open(&a1, ORDWR).unwrap();
    devpipe::write(&mut y0, b"fresh", u64::MAX).unwrap();
    let n = devpipe::read(&mut y1, &mut lb, u64::MAX).unwrap() as usize;
    assert_eq!(&lb[..n], b"fresh");

    // The queue's capacity boundary: exactly PIPE_Q_CAP bytes fit without
    // parking, and stat reports the whole queue length.
    let full = vec![0x5A; PIPE_Q_CAP];
    devpipe::write(&mut y0, &full, u64::MAX).unwrap();
    assert_eq!(stat_of(&a1, devpipe::stat).length, PIPE_Q_CAP as u64);
    let mut got = vec![0u8; PIPE_Q_CAP];
    assert_eq!(devpipe::read(&mut y1, &mut got, u64::MAX).unwrap(), PIPE_Q_CAP as u64);
    assert_eq!(got, full);
}

// ---------------------------------------------------------------------------
// #p — devproc
// ---------------------------------------------------------------------------

#[test]
fn devproc_parity_qids_ctl_pri_and_note_bound() {
    let _serial = serial();
    install_proc_hooks();
    install_devcons_hooks();
    set_user(b"glenda");
    PROCS.lock().unwrap().clear();
    PROCS.lock().unwrap().extend([
        FakeProc { pid: 1, name: "init", state: "Blocked", argv: b"init\0".to_vec(), pri: 0 },
        FakeProc { pid: 2, name: "rc", state: "Running", argv: b"rc\0-i\0".to_vec(), pri: 0 },
        FakeProc {
            pid: 3,
            name: "paqfs",
            state: "Blocked",
            argv: b"paqfs\0-iv\0".to_vec(),
            pri: 0,
        },
    ]);
    NOTES.lock().unwrap().clear();

    let root = devproc::attach();
    let mut rd = devproc::open(&root, OREAD).expect("open #p");
    let mut lb = [0u8; 1024];
    let n = devproc::read(&mut rd, &mut lb, u64::MAX).expect("root listing") as usize;
    let entries = listing(&lb[..n]);
    assert_eq!(entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["1", "2", "3"]);
    for e in &entries {
        let pid = e.name.parse::<u64>().unwrap();
        assert_eq!(e.path, pid * 16);
        assert_eq!(e.vers, pid as u32, "the donor stamps qid.vers with the pid");
    }
    assert_eq!(stat_of(&root, devproc::stat).name, "#p");

    let d = devproc::walk(&root, b"2").expect("walk pid 2");
    let dp = stat_of(&d, devproc::stat);
    assert_eq!((dp.name.as_str(), dp.mode, dp.vers), ("2", 0x8000_0000 | 0o555, 2));
    let mut dr = devproc::open(&d, OREAD).expect("open pid dir");
    let n = devproc::read(&mut dr, &mut lb, u64::MAX).expect("pid dir listing") as usize;
    let files = listing(&lb[..n]);
    assert_eq!(
        files.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        ["args", "ctl", "note", "notepg", "ns", "status"]
    );
    for f in &files {
        assert_eq!(f.vers, 2, "every per-pid file carries the pid in qid.vers");
    }
    let ctl_entry = files.iter().find(|f| f.name == "ctl").unwrap();
    let note_entry = files.iter().find(|f| f.name == "note").unwrap();
    assert_eq!(ctl_entry.mode, 0o640, "ctl takes the donor's p->procmode default");
    assert_eq!(note_entry.mode, 0o640, "note takes the donor's p->procmode default");

    let s = devproc::walk(&d, b"status").expect("walk status");
    let mut s = devproc::open(&s, OREAD).expect("open status");
    let n = devproc::read(&mut s, &mut lb, u64::MAX).expect("status") as usize;
    assert_eq!(&lb[..n], b"rc glenda Running 0 0 0 0 0 0 0 0 0\n");
    let sp = stat_of(&devproc::walk(&d, b"status").unwrap(), devproc::stat);
    assert_eq!(sp.length, n as u64, "the stat length is the served status");

    let a = devproc::walk(&d, b"args").expect("walk args");
    let mut a = devproc::open(&a, OREAD).expect("open args");
    let n = devproc::read(&mut a, &mut lb, u64::MAX).expect("args") as usize;
    assert_eq!(&lb[..n], b"rc -i");

    // ctl: pri and fixedpri record; pri above PriNormal (10) is the
    // hostowner's (donor procctlreq's iseve gate).
    let c = devproc::walk(&d, b"ctl").expect("walk ctl");
    let mut c = devproc::open(&c, OWRITE).expect("open ctl");
    assert_eq!(devproc::write(&mut c, b"pri 10").expect("pri 10"), 6);
    assert_eq!(devproc::write(&mut c, b"fixedpri 12").expect("fixedpri records"), 11);
    let status = |procs: &Mutex<Vec<FakeProc>>| {
        procs.lock().unwrap().iter().find(|p| p.pid == 2).unwrap().pri
    };
    assert_eq!(status(&PROCS), 12);
    set_user(b"alice");
    assert!(devproc::write(&mut c, b"pri 20").is_err(), "a non-eve cannot raise pri past 10");
    set_user(b"glenda");
    assert_eq!(devproc::write(&mut c, b"pri 20").expect("eve may raise"), 6);
    assert_eq!(status(&PROCS), 20);

    // note: the addressed pid gets the bytes; the donor's n >= ERRMAX-1
    // is Etoobig.
    let nn = devproc::walk(&d, b"note").expect("walk note");
    let mut nn = devproc::open(&nn, OWRITE).expect("open note");
    assert_eq!(devproc::write(&mut nn, b"interrupt").expect("note"), 9);
    assert_eq!(*NOTES.lock().unwrap(), [(2u64, b"interrupt".to_vec())]);
    let big = [b'x'; 127];
    assert!(devproc::write(&mut nn, &big).is_err(), "a 127-byte note is Etoobig");
    assert_eq!(devproc::write(&mut nn, &big[..126]).expect("126 fits"), 126);

    // A pid that is not there is the loud error.
    let gone = devproc::walk(&root, b"99").unwrap();
    let gone = devproc::walk(&gone, b"status").unwrap();
    assert!(devproc::stat(&gone, &mut [0u8; 256]).is_err());
}
