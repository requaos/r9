//! Host-side tests for the 05-06 fd-group semantics (D-03's
//! RFFDG/RFCFDG arms): the per-process fd table as a shareable/copyable
//! group object, and its interplay with devpipe's Arc-shared queue.
//!
//! DEVIATION RECORDED (05-06 Task 1) — the plan's <behavior> bullet says
//! "rfork default — parent and child fd tables hold distinct slots
//! referencing the SAME pipe queue; RFCFDG — child gets an empty table;
//! RFFDG — child shares the parent's table object".  That is INVERTED
//! relative to fork(2) (sys/man/2/fork: "RFFDG: the invoker's file
//! descriptor table is COPIED; otherwise the two processes SHARE a single
//! table"), 9k's sysproc.c sysrfork (RFPROC branch: RFFDG → dupfgrp COPY;
//! RFCFDG → dupfgrp(nil) EMPTY; NEITHER → incref SHARE), and libc's
//! fork() = rfork(RFPROC|RFFDG|RFREND) — connectembed's child
//! dup/close choreography is only safe if fork() COPIES.  This is the
//! phase's third plan-text flag inversion (05-04 RFNAMEG/RFCNAMEG, 05-05
//! RFENVG/RFCENVG); the donor governs.  These tests pin the DONOR
//! semantics: NEITHER = SHARE, RFFDG = COPY (distinct slots, shared pipe
//! queue), RFCFDG = EMPTY.
//!
//! The flag→branch wiring lives in aarch64/src/proc.rs (the arch crate —
//! not host-testable); these tests pin the PORT-crate primitives the
//! wiring mirrors (the 05-05 devenv pattern), and the pipe-queue
//! interplay that Pitfall 4 makes load-bearing.

use port::dat::{Chan, DEV_CONS, DEV_PIPE, ORDWR, Qid};
use port::devpipe;
use port::fdgrp::FdGroup;
use port::namec;

/// The proc.rs table size (MAX_FDS = 32 — 05-06 Pitfall 3 sizing: init's
/// closefds closes 3..29, so the table must hold fds through 29).
const N: usize = 32;

/// A plain (non-pipe) chan for slot mechanics.
fn cons_chan() -> Chan {
    Chan::new(DEV_CONS, Qid { path: 1, vers: 0, typ: 0 }, ORDWR)
}

/// An open pipe end (end 0) with its write peer returned alongside.
fn open_pipe_end() -> (Chan, Chan) {
    let dir = devpipe::attach();
    let c0 = devpipe::walk(&dir, b"data").expect("walk data");
    let c1 = devpipe::walk(&dir, b"data1").expect("walk data1");
    let e0 = namec::open_chan(&c0, ORDWR).expect("open data");
    let e1 = namec::open_chan(&c1, ORDWR).expect("open data1");
    (e0, e1)
}

/// What `install_pair` did with the two chans it was handed: a pair
/// naming the slots, or both handed back for the caller to close once the
/// lock is gone.
enum Installed {
    Pair(usize, usize),
    Back(Chan, Chan),
}

/// `install_pair` over owned chans — the kernel caller's own shape: the
/// chans in two `Option`s, taken from them as they are installed.
fn install(g: &mut FdGroup<N>, e0: Chan, e1: Chan) -> Installed {
    let (mut e0, mut e1) = (Some(e0), Some(e1));
    match g.install_pair(&mut e0, &mut e1) {
        Some((a, b)) => {
            assert!(e0.is_none() && e1.is_none(), "installed: both Options are spent");
            Installed::Pair(a, b)
        }
        None => Installed::Back(
            e0.take().expect("refused: the first end is handed back"),
            e1.take().expect("refused: the second end is handed back"),
        ),
    }
}

/// The pair an install made; anything else ends the test.
fn pair_of(outcome: Installed, why: &str) -> (usize, usize) {
    match outcome {
        Installed::Pair(a, b) => (a, b),
        Installed::Back(..) => panic!("{why}"),
    }
}

/// The two chans a refused install handed back; anything else ends the test.
fn back_of(outcome: Installed, why: &str) -> (Chan, Chan) {
    match outcome {
        Installed::Back(e0, e1) => (e0, e1),
        Installed::Pair(..) => panic!("{why}"),
    }
}

/// Slot mechanics: install at the lowest free slot, pairwise allocation
/// (sys_pipe's two-at-once), take/store round-trip, and the loud
/// exhaustion path (a full table allocs None — never a silent -1).
#[test]
fn fd_group_slot_mechanics() {
    let mut g = FdGroup::<N>::new();
    assert_eq!(g.alloc_lowest(cons_chan()), Some(0));
    assert_eq!(g.alloc_lowest(cons_chan()), Some(1));
    assert_eq!(g.alloc_lowest(cons_chan()), Some(2));

    // take removes; store puts back; get borrows.
    let taken = g.take(1).expect("slot 1 occupied");
    assert_eq!(taken.dev, DEV_CONS);
    assert!(g.get(1).is_none(), "a taken slot reads empty");
    assert!(g.store(1, taken).is_none(), "store into an empty slot evicts nothing");
    assert!(g.get(1).is_some(), "the stored chan is back");

    // alloc_lowest reuses the lowest free slot (dup(-1) semantics).
    g.take(1);
    assert_eq!(g.alloc_lowest(cons_chan()), Some(1));

    // The pair takes two free slots (skipping occupied ones).
    g.take(0);
    let pair = pair_of(install(&mut g, cons_chan(), cons_chan()), "two slots free");
    assert_eq!(pair, (0, 3));
    assert!(
        g.get(0).is_some() && g.get(3).is_some(),
        "the pair is installed by the time the call returns"
    );
    assert_eq!(g.get(0).unwrap().dev, DEV_CONS);
    assert_eq!(g.get(3).unwrap().dev, DEV_CONS);

    // Exhaustion: fill the table, then alloc_lowest/install_pair fail.
    let mut full = FdGroup::<N>::new();
    for i in 0..N {
        assert_eq!(full.alloc_lowest(cons_chan()), Some(i as u64));
    }
    assert_eq!(full.alloc_lowest(cons_chan()), None, "a full table has no free fd");
    let (back0, back1) =
        back_of(install(&mut full, cons_chan(), cons_chan()), "a full table has no free fd pair");
    assert_eq!((back0.dev, back1.dev), (DEV_CONS, DEV_CONS), "both chans are handed back");
    assert_eq!(full.list_open().len(), N, "the refused pair installed nothing");
}

/// Plan 09-13's pipe race (the std suite's `sync` hung on it): the pair
/// is found AND installed in the one visit — the donor's newfd2, both
/// under one lock.  Until then the two slots were found under one lock
/// and filled under another, and on a table a family's threads share a
/// sibling's open or dup landed in a found-but-unfilled slot in between
/// and was replaced without a close: its fd named a pipe end.  The pair
/// lands in the two lowest free slots — the first, then the next after
/// it — each end in its own slot, and the next single install goes past
/// both.
#[test]
fn fd_group_pair_is_found_and_installed_together() {
    let (e0, e1) = open_pipe_end();
    let (p0, p1) = (e0.qid.path, e1.qid.path);
    let mut g = FdGroup::<N>::new();
    for fd in [0u64, 1, 3, 5, 7] {
        assert!(g.store(fd, cons_chan()).is_none());
    }
    let pair = pair_of(install(&mut g, e0, e1), "six slots free");
    assert_eq!(pair, (2, 4));
    assert_eq!(
        (g.get(2).unwrap().dev, g.get(2).unwrap().qid.path),
        (DEV_PIPE, p0),
        "the first end in the first slot"
    );
    assert_eq!(
        (g.get(4).unwrap().dev, g.get(4).unwrap().qid.path),
        (DEV_PIPE, p1),
        "the second end in the second slot"
    );
    for fd in [0u64, 1, 3, 5, 7] {
        assert_eq!(g.get(fd).unwrap().dev, DEV_CONS, "slot {fd} keeps its chan");
    }
    assert_eq!(g.alloc_lowest(cons_chan()), Some(6), "the next install goes past the pair");
    assert_eq!(g.get(6).unwrap().dev, DEV_CONS);

    // A fresh table pairs fds 0 and 1.
    let (e0, e1) = open_pipe_end();
    let mut fresh = FdGroup::<N>::new();
    assert_eq!(pair_of(install(&mut fresh, e0, e1), "every slot free"), (0, 1));
    assert!(fresh.get(2).is_none());
}

/// The pair's other half (the donor's findfreefd twice, both or
/// neither): with one free slot NOTHING is installed — the slot stays
/// free for a single fd, every other chan stays, and both pipe ends come
/// back to the caller, who closes them after the lock (the opened ends'
/// counts do not leak).  A full table refuses the pair the same way.
#[test]
fn fd_group_pair_needs_two_free_slots_or_takes_none() {
    let mut g = FdGroup::<N>::new();
    for fd in (0..N as u64).filter(|&fd| fd != 2) {
        assert!(g.store(fd, cons_chan()).is_none());
    }
    let (e0, e1) = open_pipe_end();
    let (p0, p1) = (e0.qid.path, e1.qid.path);
    let (back0, back1) = back_of(install(&mut g, e0, e1), "one slot free");
    assert_eq!((back0.dev, back0.qid.path), (DEV_PIPE, p0), "the first end comes back");
    assert_eq!((back1.dev, back1.qid.path), (DEV_PIPE, p1), "the second end comes back");
    assert!(g.get(2).is_none(), "the one free slot is still free");
    assert_eq!(g.list_open().len(), N - 1, "the refused pair installed nothing");
    assert_eq!(g.alloc_lowest(cons_chan()), Some(2), "a single fd still fits");
    namec::close_chan(&back0);
    namec::close_chan(&back1);

    let mut full = FdGroup::<N>::new();
    for fd in 0..N as u64 {
        assert!(full.store(fd, cons_chan()).is_none());
    }
    let (e0, e1) = open_pipe_end();
    let (p0, p1) = (e0.qid.path, e1.qid.path);
    let (back0, back1) = back_of(install(&mut full, e0, e1), "no slot free");
    assert_eq!((back0.qid.path, back1.qid.path), (p0, p1), "both ends come back");
    assert_eq!(full.list_open().len(), N, "the table is as it was");
    namec::close_chan(&back0);
    namec::close_chan(&back1);
}

/// The other way plan 09-13's probe met a pipe where a file had been
/// opened (the commit after the pair's): `fstat`, `fwstat` and `seek`
/// took the fd's chan OUT of its slot for the op's duration, and for
/// that long the slot was free to a sibling thread's pipe.  The write-
/// back then closed the pipe's end and put the file back, and the
/// pipe-making thread's next close closed the other thread's file (the
/// kernel: `proc: fd 3 occupied at write-back`; the program:
/// `fstat: bad fd`).  An op rides a reference and the slot keeps its
/// chan: while the reference is out a second op finds the fd, a single
/// install and a pair both go past the slot, the offset moved through
/// the reference is the slot's, and an op whose fd was closed meanwhile
/// puts nothing back.
#[test]
fn fd_group_an_op_reference_leaves_the_slot_occupied() {
    let mut g = FdGroup::<N>::new();
    assert!(g.store(3, cons_chan()).is_none());

    let mut held = g.op_ref(3).expect("the op's reference");
    assert!(g.get(3).is_some(), "the slot keeps its chan while the op runs");
    assert!(g.op_ref(3).is_some(), "a second op on the same fd finds it");
    assert_eq!(g.alloc_lowest(cons_chan()), Some(0), "a single install goes past the slot");
    let (e0, e1) = open_pipe_end();
    let (p0, p1) = (e0.qid.path, e1.qid.path);
    assert_eq!(pair_of(install(&mut g, e0, e1), "the pair has room elsewhere"), (1, 2));
    assert_eq!(g.get(1).unwrap().qid.path, p0, "the pipe takes neither fd 3 nor the file's place");
    assert_eq!(g.get(2).unwrap().qid.path, p1);

    held.offset = 4096;
    g.op_done(3, held);
    assert_eq!(g.get(3).unwrap().dev, DEV_CONS, "the slot's chan is the file's");
    assert_eq!(
        g.get(3).unwrap().offset,
        4096,
        "the offset moved through the reference is the slot's"
    );

    let mut held = g.op_ref(3).expect("a second reference");
    drop(g.take(3).expect("the fd is closed while the op runs"));
    held.offset = 8;
    g.op_done(3, held);
    assert!(g.get(3).is_none(), "an op whose fd was closed meanwhile puts nothing back");
    assert!(g.op_ref(3).is_none(), "and the fd answers no further op");
}

/// The rfork fd-group matrix (DONOR semantics — see the header):
/// NEITHER shares the parent's table OBJECT (a child's install is visible
/// via the parent's handle); RFFDG deep-copies (distinct slots, same
/// qids); RFCFDG empties.
#[test]
fn fd_group_matrix_share_copy_empty() {
    let mut parent = FdGroup::<N>::new();
    parent.alloc_lowest(cons_chan());
    parent.alloc_lowest(cons_chan());

    // NEITHER flag: the child SHARES the parent's handle (the proc.rs
    // wiring Arc-clones the group).  Modeled here as shared access to the
    // same object: an install is visible to both.
    {
        let shared = &mut parent;
        assert_eq!(shared.alloc_lowest(cons_chan()), Some(2));
    }
    assert!(parent.get(2).is_some(), "SHARE: the child's install is visible to the parent");

    // RFFDG: the child gets a fresh COPY — distinct slots, same contents.
    let mut child = parent.deep_copy();
    assert!(child.get(0).is_some() && child.get(2).is_some(), "COPY: slots survive");
    let evicted = child.take(0);
    assert!(evicted.is_some(), "COPY: the child's slot held a chan");
    assert!(parent.get(0).is_some(), "COPY: the child's close never touches the parent");
    assert!(child.get(0).is_none(), "COPY: the child's slot is closed");

    // RFCFDG: the child starts EMPTY.
    let fresh = FdGroup::<N>::new();
    assert!(fresh.get(0).is_none() && fresh.list_open().is_empty(), "RFCFDG: empty table");
}

/// Pitfall 4's fd-table half (DONOR RFFDG = COPY): a deep-copied table
/// holds DISTINCT slots whose pipe chans reference the SAME Arc-shared
/// queue — bytes written through the CHILD's copy are read from the
/// PARENT's table, and the child's close does not EOF the parent's end
/// (the copy bumped the open-end count — the donor's incref shape).
#[test]
fn fd_group_copy_shares_the_pipe_queue() {
    let (e0, e1) = open_pipe_end();
    let mut parent = FdGroup::<N>::new();
    assert_eq!(parent.alloc_lowest(e0), Some(0)); // fd 0 (a pipe write end)
    assert_eq!(parent.alloc_lowest(e1), Some(1)); // fd 1 (the read end)

    // The RFFDG arm: the child table is a slot-by-slot copy.
    let mut child = parent.deep_copy();

    // Bytes written through the CHILD's copy of end 0 cross to the
    // PARENT's end 1 — the queue is shared, the slots are not.
    let mut child_w = child.take(0).expect("child holds the write end");
    devpipe::write(&mut child_w, b"cross", u64::MAX).expect("write through the child's copy");
    child.store(0, child_w);

    let mut parent_r = parent.take(1).expect("parent holds the read end");
    let mut buf = [0u8; 8];
    let n = devpipe::read(&mut parent_r, &mut buf, u64::MAX).expect("read from the parent's copy");
    assert_eq!(&buf[..n as usize], b"cross", "the queue is shared across the copy boundary");
    parent.store(1, parent_r);

    // The child's close decrements the open count but does NOT EOF the
    // parent (the parent's copy keeps the write end open).
    let closed = child.take(0).expect("child still holds the write end");
    namec::close_chan(&closed);
    let mut parent_w = parent.take(0).expect("parent still holds the write end");
    devpipe::write(&mut parent_w, b"alive", u64::MAX)
        .expect("the parent's end survives the child's close (the Arc refcount)");
    parent.store(0, parent_w);
    let mut parent_r = parent.take(1).unwrap();
    let n = devpipe::read(&mut parent_r, &mut buf, u64::MAX).expect("read");
    assert_eq!(&buf[..n as usize], b"alive");
    parent.store(1, parent_r);
}

/// 261104-b4p (item 4 — the donor pexit closefgrp's table half):
/// drain_all takes EVERY occupied slot (leaving Nones) and returns the
/// chans in slot order, leaving a reusable empty group — exit_tail's
/// sweep shape (close dispatch happens on the drained Vec AFTER the
/// group lock drops, never under it).
#[test]
fn fd_group_drain_all_empties_every_slot() {
    let mut g = FdGroup::<N>::new();
    assert_eq!(g.alloc_lowest(cons_chan()), Some(0));
    assert_eq!(g.alloc_lowest(cons_chan()), Some(1));
    assert_eq!(g.alloc_lowest(cons_chan()), Some(2));
    g.take(1); // leave a hole — slots 0 and 2 occupied

    let drained = g.drain_all();
    assert_eq!(drained.len(), 2, "every occupied slot drains (order pinned: slot order)");
    assert!(drained.iter().all(|c| c.dev == DEV_CONS), "the slot chans are returned");
    assert!(g.get(0).is_none() && g.get(1).is_none() && g.get(2).is_none(), "the group is left empty");
    assert!(g.list_open().is_empty(), "no open slots remain");

    // The drained group is reusable (the Moribund proc holds it — a fresh
    // alloc lands at slot 0).
    assert_eq!(g.alloc_lowest(cons_chan()), Some(0), "the drained group is reusable");
}

/// An open (COPEN) plain chan — the shape a funnel open installs.
fn open_cons_chan() -> Chan {
    let mut c = cons_chan();
    c.mark_open();
    c
}

/// Advance `fd`'s offset through an op-reference, as a streaming read does.
fn advance(g: &mut FdGroup<N>, fd: u64, by: u64) {
    let mut c = g.op_ref(fd).expect("op reference");
    c.offset += by;
    g.op_done(fd, c);
}

fn offset_of(g: &FdGroup<N>, fd: u64) -> u64 {
    let c = g.op_ref(fd).expect("op reference");
    let off = c.offset;
    c.drop_op_ref();
    off
}

/// K4: a forked (RFFDG) table's fd shares the parent's offset — one chan,
/// one offset — so `{echo aaaa; echo bb} >f` appends rather than overwrites.
#[test]
fn fd_group_deep_copy_shares_the_offset() {
    let mut parent = FdGroup::<N>::new();
    assert_eq!(parent.alloc_lowest(open_cons_chan()), Some(0));
    let mut child = parent.deep_copy();

    advance(&mut child, 0, 5);
    assert_eq!(offset_of(&parent, 0), 5, "the child's advance is the parent's");
    advance(&mut parent, 0, 3);
    assert_eq!(offset_of(&child, 0), 8, "and the parent's is the child's");
}

/// K4: an explicit-offset pread leaves c.offset alone, so its write-back
/// must not clobber a sibling's advance made while it ran.
#[test]
fn fd_group_explicit_offset_op_does_not_clobber_a_sibling() {
    let mut parent = FdGroup::<N>::new();
    assert_eq!(parent.alloc_lowest(open_cons_chan()), Some(0));
    let mut child = parent.deep_copy();

    let pread = parent.op_ref(0).expect("the pread's reference");
    advance(&mut child, 0, 7);
    parent.op_done(0, pread);
    assert_eq!(offset_of(&child, 0), 7, "the pread's write-back kept the sibling's advance");
    assert_eq!(offset_of(&parent, 0), 7);
}

/// K4: dup(2) shares the offset; separate opens, and an open made from a
/// walk-style dup of an unopened chan, each get their own.
#[test]
fn fd_group_dup_shares_and_opens_do_not() {
    let mut g = FdGroup::<N>::new();
    assert_eq!(g.alloc_lowest(open_cons_chan()), Some(0));
    let d = g.ref_clone(0).expect("dup");
    assert_eq!(g.alloc_lowest(d), Some(1));
    advance(&mut g, 1, 4);
    assert_eq!(offset_of(&g, 0), 4, "dup'd fds share one offset");

    assert_eq!(g.alloc_lowest(open_cons_chan()), Some(2));
    assert_eq!(offset_of(&g, 2), 0, "a separate open has its own offset");

    let walked = cons_chan();
    let mut a = walked.dup();
    a.mark_open();
    let mut b = walked.dup();
    b.mark_open();
    assert_eq!(g.alloc_lowest(a), Some(3));
    assert_eq!(g.alloc_lowest(b), Some(4));
    advance(&mut g, 3, 9);
    assert_eq!(offset_of(&g, 4), 0, "two opens of one walked chan do not share");
    assert_eq!(offset_of(&g, 0), 4);
}
