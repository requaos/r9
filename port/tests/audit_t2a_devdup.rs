//! Audit T2A regression tests for `port::devdup`:
//! 1. `devdup::read` (`#d/Nctl`), `devdup::stat` (`#d/N`), and failed
//!    `devdup::open` (`#d/N` mode mismatch) must close-dispatch the transient
//!    `Chan` returned by `DupHooks.resolve` (`FdGroup::ref_clone` / `Chan::dup`),
//!    so open pipe/socket/SSL refcounts do not leak forever.
//! 2. `devdup::walk` must reject `fd` values where `2 * fd + {1, 2}` overflows
//!    `u64` rather than panicking or wrapping Qid paths onto low fds.

use std::sync::{Mutex, Once};

use port::dat::{Chan, OREAD, OWRITE};
use port::devdup::{self, DupHooks};
use port::devpipe;
use port::fdgrp::FdGroup;
use port::namec;

static TEST_LOCK: Mutex<()> = Mutex::new(());
static INIT: Once = Once::new();
static FAKE_TABLE: Mutex<Option<FdGroup<32>>> = Mutex::new(None);

fn fake_resolve(fd: u64) -> Option<Chan> {
    FAKE_TABLE.lock().unwrap().as_ref().and_then(|g| g.ref_clone(fd))
}

fn fake_list() -> Vec<(u64, u32)> {
    FAKE_TABLE.lock().unwrap().as_ref().map(|g| g.list_open()).unwrap_or_default()
}

fn ensure_hooks() {
    INIT.call_once(|| {
        devdup::set_hooks(DupHooks { resolve: fake_resolve, list: fake_list });
    });
}

#[test]
fn devdup_ctl_read_stat_and_failed_open_do_not_leak_open_chan_refs() {
    let _guard = TEST_LOCK.lock().unwrap();
    ensure_hooks();

    let dir = devpipe::attach();
    let w0 = devpipe::walk(&dir, b"data").expect("walk data");
    let w1 = devpipe::walk(&dir, b"data1").expect("walk data1");
    let e0 = namec::open_chan(&w0, OREAD).expect("open end 0 OREAD");
    let mut e1 = namec::open_chan(&w1, OWRITE).expect("open end 1 OWRITE");

    let mut table = FdGroup::<32>::new();
    assert_eq!(table.alloc_lowest(e0), Some(0));
    *FAKE_TABLE.lock().unwrap() = Some(table);

    let root = devdup::attach();

    // 1. Read #d/0ctl (what libc iounit(2) does).
    let ctl_walked = devdup::walk(&root, b"0ctl").expect("walk 0ctl");
    let mut ctl_open = namec::open_chan(&ctl_walked, OREAD).expect("open 0ctl");
    let mut buf = [0u8; 256];
    let n = devdup::read(&mut ctl_open, &mut buf, 0).expect("read 0ctl");
    assert!(n > 0);
    namec::close_chan(&ctl_open);

    // 2. Stat #d/0.
    let fd_walked = devdup::walk(&root, b"0").expect("walk 0");
    let mut sb = [0u8; 256];
    devdup::stat(&fd_walked, &mut sb).expect("stat #d/0");

    // 3. Attempt a mismatched OWRITE open on OREAD #d/0.
    assert!(
        namec::open_chan(&fd_walked, OWRITE).is_err(),
        "OWRITE open on an OREAD fd must fail"
    );

    // Now close the ONLY real holder of end 0 in the fd table.
    let closed_e0 = FAKE_TABLE
        .lock()
        .unwrap()
        .as_mut()
        .and_then(|g| g.take(0))
        .expect("fd 0 was present");
    namec::close_chan(&closed_e0);

    // If none of #d/0ctl read, #d/0 stat, or failed #d/0 open leaked end 0's
    // qref, end 0 is now at qref == 0 (`closed`), so writing to end 1 must fail
    // with "devpipe: write on closed pipe".
    assert_eq!(
        devpipe::write(&mut e1, b"x", u64::MAX),
        Err("devpipe: write on closed pipe"),
        "end 0 must have zero remaining open references after its real fd closes"
    );
    namec::close_chan(&e1);
}

#[test]
fn devdup_walk_rejects_fd_numbers_that_overflow_qid_encoding() {
    let root = devdup::attach();
    // 1 << 63 fits in u64 (9223372036854775808), so parse_fd accepts it,
    // but 2 * fd + 1 overflows u64 (or wraps to 1 == #d/0 without overflow checks).
    assert!(
        devdup::walk(&root, b"9223372036854775808").is_err(),
        "2*fd+1 overflow must return Err rather than panic or alias #d/0"
    );
    assert!(
        devdup::walk(&root, b"9223372036854775808ctl").is_err(),
        "2*fd+2 overflow must return Err rather than panic or alias #d/0ctl"
    );
    // Max representable fd: (u64::MAX - 2) / 2 == 9223372036854775806.
    let max_ctl = devdup::walk(&root, b"9223372036854775806ctl").expect("max legal ctl fd");
    assert_eq!(max_ctl.qid.path, u64::MAX - 1);
    assert!(
        devdup::walk(&root, b"9223372036854775807ctl").is_err(),
        "2 * ((u64::MAX - 1) / 2) + 2 == u64::MAX + 1 must overflow cleanly"
    );
}
