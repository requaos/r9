//! Audit T2A tests for `port::devsrv`:
//! 1. `devsrv::write` fd decimal parsing overflow (> `u64::MAX`, < 32 bytes).
//! 2. `devsrv::read` directory listing buffer sizing when service `owner.len() > 6`.
//! 3. `Chan` open-reference leak on failed `devsrv::open` and `devsrv::write`.

use std::sync::{Mutex, Once};

use port::dat::{Chan, OREAD, ORCLOSE, ORDWR, OWRITE};
use port::devcons::{self, UserHooks};
use port::devpipe;
use port::devsrv;
use port::fdgrp::FdGroup;
use port::namec;

static INIT: Once = Once::new();
static SERIAL: Mutex<()> = Mutex::new(());
static FAKE_TABLE: Mutex<Option<FdGroup<32>>> = Mutex::new(None);
static FAKE_USER: Mutex<Vec<u8>> = Mutex::new(Vec::new());

fn fake_resolve(fd: u64) -> Option<Chan> {
    FAKE_TABLE.lock().unwrap().as_ref().and_then(|g| g.ref_clone(fd))
}

fn current_user() -> Vec<u8> {
    let u = FAKE_USER.lock().unwrap();
    if u.is_empty() {
        b"glenda".to_vec()
    } else {
        u.clone()
    }
}

fn set_user(next: Vec<u8>) {
    *FAKE_USER.lock().unwrap() = next;
}

fn ensure_hooks() {
    INIT.call_once(|| {
        devsrv::set_resolve_hook(fake_resolve);
        devcons::set_user_hooks(UserHooks { current: current_user, set: set_user });
    });
}

fn serial_guard() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

#[test]
fn devsrv_write_fd_overflow_returns_err() {
    let _g = serial_guard();
    ensure_hooks();
    set_user(b"glenda".to_vec());

    // Put a valid open chan at fd 0 so wrapping 2^64 ("18446744073709551616")
    // to 0 would falsely succeed if overflow is not checked!
    let pipe_dir = devpipe::attach();
    let c0 = devpipe::walk(&pipe_dir, b"data").expect("walk data");
    let e0 = namec::open_chan(&c0, ORDWR).expect("open data");
    let mut table = FdGroup::<32>::new();
    assert_eq!(table.alloc_lowest(e0), Some(0));
    *FAKE_TABLE.lock().unwrap() = Some(table);

    let root = devsrv::attach();
    let mut svc =
        namec::create_chan(&root, b"overflow_svc", OWRITE, 0o666).expect("create overflow_svc");
    // 20 digits == 2^64 < 32-byte limit: wraps to fd 0 without checked arithmetic
    // (or panics with overflow checks enabled).
    let res = devsrv::write(&mut svc, b"18446744073709551616", u64::MAX);
    let old_table = FAKE_TABLE.lock().unwrap().take().unwrap();
    for c in old_table.fds.into_iter().flatten() {
        namec::close_chan(&c);
    }
    let _ = devsrv::remove(&svc);
    namec::close_chan(&svc);
    assert!(res.is_err(), "2^64 decimal fd must return Err, not wrap to fd 0 or panic");
}

#[test]
fn devsrv_dir_read_handles_owner_longer_than_glenda() {
    let _g = serial_guard();
    ensure_hooks();
    set_user(b"factotum_owner".to_vec());

    let root = devsrv::attach();
    let svc = namec::create_chan(&root, b"long_owner_svc", OWRITE, 0o600)
        .expect("create long_owner_svc");

    let mut dir = devsrv::open(&root, OREAD).expect("open #s root");
    let mut buf = [0u8; 1024];
    let n = devsrv::read(&mut dir, &mut buf, 0)
        .expect("reading #s directory with >6-byte owner must succeed") as usize;
    assert!(n > 0, "directory listing must be non-empty");

    // Verify every stat(5) record in the listing parses cleanly.
    let mut off = 0usize;
    let mut saw_svc = false;
    while off + 2 <= n {
        let sz = u16::from_le_bytes([buf[off], buf[off + 1]]) as usize;
        assert!(off + 2 + sz <= n, "truncated stat record");
        let rec = &buf[off..off + 2 + sz];
        let mut p = 41usize;
        let mut strings = Vec::new();
        for _ in 0..4 {
            let slen = u16::from_le_bytes([rec[p], rec[p + 1]]) as usize;
            p += 2;
            strings.push(std::str::from_utf8(&rec[p..p + slen]).unwrap().to_string());
            p += slen;
        }
        assert_eq!(p, rec.len(), "stat record must end cleanly after 4 strings");
        if strings[0] == "long_owner_svc" {
            assert_eq!(strings[1], "factotum_owner");
            assert_eq!(strings[3], "factotum_owner");
            saw_svc = true;
        }
        off += 2 + sz;
    }
    assert_eq!(off, n);
    assert!(saw_svc, "long_owner_svc must appear in #s listing");

    let _ = devsrv::remove(&svc);
    namec::close_chan(&svc);
    set_user(b"glenda".to_vec());
}

#[test]
fn devsrv_failed_write_and_open_do_not_leak_chan_refs() {
    let _g = serial_guard();
    ensure_hooks();
    set_user(b"alice".to_vec());

    let pipe_dir = devpipe::attach();
    let c0 = devpipe::walk(&pipe_dir, b"data").expect("walk data");
    let c1 = devpipe::walk(&pipe_dir, b"data1").expect("walk data1");
    let e0 = namec::open_chan(&c0, OREAD).expect("open data OREAD");
    let mut e1 = namec::open_chan(&c1, ORDWR).expect("open data1 ORDWR");

    // Populate fake fd table:
    // fd 0: plain OREAD pipe end
    // fd 1: cexec OREAD pipe end
    // fd 2: rclose OREAD pipe end
    let mut cexec_end = e0.dup();
    cexec_end.cexec = true;
    let rclose_end = namec::open_chan(&c0, OREAD | ORCLOSE).expect("open data OREAD|ORCLOSE");

    let mut table = FdGroup::<32>::new();
    assert_eq!(table.alloc_lowest(e0.dup()), Some(0));
    assert_eq!(table.alloc_lowest(cexec_end), Some(1));
    assert_eq!(table.alloc_lowest(rclose_end), Some(2));
    *FAKE_TABLE.lock().unwrap() = Some(table);

    let root = devsrv::attach();
    let mut svc = namec::create_chan(&root, b"leak_svc", OWRITE, 0o600).expect("create leak_svc");

    // 1. Failed write: cexec guard
    assert!(devsrv::write(&mut svc, b"1", u64::MAX).is_err());
    // 2. Failed write: rclose guard
    assert!(devsrv::write(&mut svc, b"2", u64::MAX).is_err());

    // 3. Valid post of fd 0 (OREAD)
    assert_eq!(devsrv::write(&mut svc, b"0", u64::MAX).expect("post fd 0"), 1);
    // 4. Failed write: service already posted
    assert!(devsrv::write(&mut svc, b"0", u64::MAX).is_err());

    // 5. Failed open: mode mismatch (posted is OREAD, requesting OWRITE)
    let walked = devsrv::walk(&root, b"leak_svc").expect("walk leak_svc");
    assert!(devsrv::open(&walked, OWRITE).is_err());

    // 6. Failed open: permission denied (user "bob" opening alice's 0o600 service)
    set_user(b"bob".to_vec());
    assert!(devsrv::open(&walked, OREAD).is_err());
    set_user(b"alice".to_vec());

    // 7. Remove service, then try writing to the stale open `svc` chan (nonexistent service)
    devsrv::remove(&svc).expect("remove leak_svc");
    assert!(devsrv::write(&mut svc, b"0", u64::MAX).is_err());
    namec::close_chan(&svc);

    // Tear down all fds in FAKE_TABLE and close original `e0`.
    let old_table = FAKE_TABLE.lock().unwrap().take().unwrap();
    for c in old_table.fds.into_iter().flatten() {
        namec::close_chan(&c);
    }
    namec::close_chan(&e0);

    // If any error path in devsrv leaked a Chan::dup() reference, `e0`'s pipe
    // queue still has `qref > 0` and writing to `e1` will succeed instead of
    // returning broken-pipe!
    let res = devpipe::write(&mut e1, b"x", u64::MAX);
    assert_eq!(res, Err("devpipe: write on closed pipe"));

    namec::close_chan(&e1);
    set_user(b"glenda".to_vec());
}
