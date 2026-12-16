//! /proc/<pid>/notepg (H27, Harvey devproc.c Qnotepg + pgrp.c pgrpnote):
//! the open latches the target's note group, a write posts to that group
//! even after the target has gone, the note is bounded like a note, and
//! the file opens OWRITE only.  The fake proc table stands in for the arch
//! side's PROC_TABLE; the hooks are set once, so one test drives it all.

use std::sync::Mutex;

use port::dat::{ORDWR, OREAD, OWRITE};
use port::devproc::{self, NoteGroupHooks};

/// (pid, noteid) of the live fake processes.
static PROCS: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
/// The group posts the hook received: (noteid, message).
static POSTS: Mutex<Vec<(u64, Vec<u8>)>> = Mutex::new(Vec::new());

const WRITER: u64 = 1;

fn hook_noteid(pid: u64) -> port::Result<u64> {
    let procs = PROCS.lock().unwrap();
    procs.iter().find(|p| p.0 == pid).map(|p| p.1).ok_or("devproc: no such process")
}

fn hook_post(noteid: u64, msg: &[u8]) {
    POSTS.lock().unwrap().push((noteid, msg.to_vec()));
}

fn hook_current() -> u64 {
    WRITER
}

#[test]
fn notepg_latches_the_group_at_open_and_posts_to_it() {
    PROCS.lock().unwrap().extend([(WRITER, 10), (2, 20), (3, 20), (4, 30)]);
    devproc::set_note_group_hooks(NoteGroupHooks {
        noteid: hook_noteid,
        post: hook_post,
        current: hook_current,
    });

    let root = devproc::attach();
    let pg = |pid: &[u8]| devproc::walk(&devproc::walk(&root, pid).unwrap(), b"notepg").unwrap();

    for mode in [OREAD, ORDWR] {
        assert!(devproc::open(&pg(b"2"), mode).is_err(), "notepg opens OWRITE only");
    }
    assert!(devproc::open(&pg(b"99"), OWRITE).is_err(), "a missing pid has no group to latch");

    let mut fd = devproc::open(&pg(b"2"), OWRITE).expect("notepg opens OWRITE");
    // Pid 2 is gone: the open's latch still names group 20.
    PROCS.lock().unwrap().retain(|p| p.0 != 2);
    assert_eq!(devproc::write(&mut fd, b"hangup"), Ok(6), "the write takes the note's bytes");
    assert_eq!(
        POSTS.lock().unwrap().as_slice(),
        &[(20, b"hangup".to_vec())],
        "to the latched group"
    );

    let big = [b'x'; 127];
    assert_eq!(
        devproc::write(&mut fd, &big),
        Err("devproc: note too big"),
        "n >= ERRMAX-1 is refused"
    );
    assert_eq!(devproc::write(&mut fd, &big[..126]), Ok(126), "ERRMAX-2 bytes post");
    assert_eq!(POSTS.lock().unwrap().len(), 2, "the refused note posted nothing");

    let mut buf = [0u8; 16];
    assert!(devproc::read(&mut fd, &mut buf, 0).is_err(), "notepg is write-only");

    // The writer's own group: the open is allowed, the post names the group
    // (the arch side skips the writer itself, as pgrpnote's `up != p`).
    let mut own = devproc::open(&pg(b"1"), OWRITE).expect("the writer's own notepg opens");
    devproc::write(&mut own, b"interrupt").unwrap();
    assert_eq!(POSTS.lock().unwrap().last(), Some(&(10, b"interrupt".to_vec())));

    // A walked chan never opened has no latch.
    let mut unopened = pg(b"4");
    unopened.mode = OWRITE;
    assert_eq!(devproc::write(&mut unopened, b"hangup"), Err("devproc: notepg not open"));
}
