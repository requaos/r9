//! H23: the growable fd table (port/src/fdgrp.rs on ds::slab::chunked) —
//! Harvey's Fgrp sizing: DELTAFD-slot steps up to the hard limit,
//! lowest-free allocation, maxfd tracking, an RFFDG copy sized to maxfd,
//! the locked install paths and the migration snapshot of a grown table.

use std::sync::Arc;

use port::dat::{Chan, DEV_CONS, ORDWR, Qid};
use port::devpipe;
use port::fdgrp::{self, DELTAFD, FD_LIMIT, FdGroup};
use port::mcslock::{Lock, LockNode};
use port::migration_wire::{MAX_SNAP_FDS, MigArch, ProcSnapHeader, SnapFdPayload, SnapFdRecord};
use port::namec;
use port::proc_mig::{ProcSnapData, ProcSnapThread, encode_proc_snap};

fn login_block() -> Vec<u8> {
    use crypto::identity::login::{ParsedLogin, SessionId};
    use crypto::identity::*;
    use crypto::key::{DalekEd25519, Ed25519Signer};
    let domain = Domain([0xab; 16]);
    let uid = Uid::new(9007199254740993).unwrap();
    let fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id: IssuerId::new([4; 16]).unwrap(),
            serial: Serial::new(4294967298).unwrap(),
        },
        subject: Subject::User(uid),
        issuer_kid: KeyId::new(1).unwrap(),
        valid_from: 1,
        expires: 12,
        static_x25519_pub: [11; 32],
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[55; 32]),
    };
    let groups = ds::idset64::IdSet64::from_sorted_unique(&[0, 63, 64, 4294967297]).unwrap();
    let leaf = BundledCertificate::sign(fields, &groups, &[33; 32]).unwrap();
    let credential = ParsedCredential::new(leaf, None).unwrap();
    ParsedLogin::encode(&credential, SessionId([1; 16]), domain, &groups).unwrap()
}

fn cons_chan() -> Chan {
    Chan::new(DEV_CONS, Qid { path: 1, vers: 0, typ: 0 }, ORDWR)
}

fn open_cons_chan() -> Chan {
    let mut c = cons_chan();
    c.mark_open();
    c
}

fn locked<const L: usize>(g: FdGroup<L>) -> Arc<Lock<FdGroup<L>>> {
    Arc::new(Lock::new("fdgrp", g))
}

fn with<const L: usize, R>(g: &Lock<FdGroup<L>>, f: impl FnOnce(&mut FdGroup<L>) -> R) -> R {
    let node = LockNode::new();
    f(&mut g.lock(&node))
}

/// install_lowest of a chan nobody needs back.
fn lowest<const L: usize>(g: &Lock<FdGroup<L>>, c: Chan) -> Option<u64> {
    fdgrp::install_lowest(g, &mut Some(c))
}

fn at<const L: usize>(g: &Lock<FdGroup<L>>, fd: u64, c: Chan) -> Option<Option<Chan>> {
    fdgrp::install_at(g, fd, &mut Some(c))
}

/// Grow the table to cover `fd` the way Harvey allows, one DELTAFD step
/// per dup (each onto the top of the next step), then close the climbing
/// fds again: only the capacity is left.
fn climb_to<const L: usize>(g: &Lock<FdGroup<L>>, fd: u64) {
    let mut tops = Vec::new();
    while fd as usize >= with(g, |t| t.capacity()) {
        let top = (with(g, |t| t.capacity()) + DELTAFD - 1) as u64;
        assert!(matches!(at(g, top, cons_chan()), Some(None)), "fd {top} is one step up");
        tops.push(top);
    }
    with(g, |t| tops.iter().for_each(|&top| drop(t.take(top))));
}

fn open_pipe() -> (Chan, Chan) {
    let dir = devpipe::attach();
    let c0 = devpipe::walk(&dir, b"data").expect("walk data");
    let c1 = devpipe::walk(&dir, b"data1").expect("walk data1");
    (namec::open_chan(&c0, ORDWR).expect("open data"), namec::open_chan(&c1, ORDWR).expect("open data1"))
}

#[test]
fn the_hard_limit_is_the_snapshot_fd_cap() {
    assert_eq!(DELTAFD, 20, "Harvey portdat.h DELTAFD");
    assert_eq!(FD_LIMIT, MAX_SNAP_FDS as usize);
}

/// A fresh table's slots are one DELTAFD chunk: a fifth of H18's fixed
/// 100-slot table.
#[test]
fn a_fresh_table_costs_one_chunk_of_slots() {
    let slot = core::mem::size_of::<Option<Chan>>();
    let fresh = FdGroup::<FD_LIMIT>::new().capacity() * slot;
    eprintln!("Option<Chan> {slot} B; fresh table slots {fresh} B; H18 table {} B", 100 * slot);
    assert_eq!(fresh * 5, 100 * slot);
}

#[test]
fn a_fresh_table_is_one_step_and_grows_across_each_boundary() {
    let g = locked(FdGroup::<FD_LIMIT>::new());
    assert_eq!(with(&g, |t| t.capacity()), DELTAFD);
    for fd in 0..(3 * DELTAFD + 1) as u64 {
        assert_eq!(lowest(&g, cons_chan()), Some(fd));
        let want = (fd as usize / DELTAFD + 1) * DELTAFD;
        assert_eq!(with(&g, |t| t.capacity()), want, "after fd {fd}");
        assert_eq!(with(&g, |t| t.maxfd()), Some(fd));
    }
}

#[test]
fn lowest_free_is_reused_and_maxfd_follows_closes() {
    let g = locked(FdGroup::<FD_LIMIT>::new());
    for _ in 0..45 {
        lowest(&g, cons_chan()).unwrap();
    }
    with(&g, |t| {
        t.take(7);
        t.take(30);
        t.take(44);
    });
    assert_eq!(with(&g, |t| t.maxfd()), Some(43), "the top follows a close");
    assert_eq!(lowest(&g, cons_chan()), Some(7), "the lowest hole first");
    let (mut e0, mut e1) = (Some(cons_chan()), Some(cons_chan()));
    assert_eq!(fdgrp::install_pair(&*g, &mut e0, &mut e1), Some((30, 44)), "a pair takes the next two holes");
    assert!(e0.is_none() && e1.is_none());
    let (mut e0, mut e1) = (Some(cons_chan()), Some(cons_chan()));
    assert_eq!(fdgrp::install_pair(&*g, &mut e0, &mut e1), Some((45, 46)));
    assert_eq!(with(&g, |t| t.capacity()), 60, "the table never shrinks while live");
}

#[test]
fn a_pair_straddling_a_boundary_grows_once() {
    let g = locked(FdGroup::<FD_LIMIT>::new());
    for _ in 0..19 {
        lowest(&g, cons_chan()).unwrap();
    }
    let (mut e0, mut e1) = (Some(cons_chan()), Some(cons_chan()));
    assert_eq!(fdgrp::install_pair(&*g, &mut e0, &mut e1), Some((19, 20)));
    assert_eq!(with(&g, |t| t.capacity()), 40);
}

#[test]
fn the_hard_limit_refuses_and_hands_the_chans_back() {
    let g = locked(FdGroup::<FD_LIMIT>::new());
    for fd in 0..FD_LIMIT as u64 {
        assert_eq!(lowest(&g, cons_chan()), Some(fd));
    }
    assert_eq!(with(&g, |t| t.maxfd()), Some(FD_LIMIT as u64 - 1));
    assert!(with(&g, |t| t.capacity()) >= FD_LIMIT);
    let mut back = Some(cons_chan());
    assert_eq!(fdgrp::install_lowest(&*g, &mut back), None, "a full table refuses");
    assert!(back.is_some_and(|c| c.dev == DEV_CONS), "the chan stays for the caller to close");
    let (mut e0, mut e1) = (Some(cons_chan()), Some(cons_chan()));
    assert_eq!(fdgrp::install_pair(&*g, &mut e0, &mut e1), None);
    assert!(e0.is_some() && e1.is_some(), "a refused pair keeps both ends");
    let mut onto = Some(cons_chan());
    assert!(fdgrp::install_at(&*g, FD_LIMIT as u64, &mut onto).is_none(), "dup onto the limit");
    assert!(onto.is_some(), "the refused chan stays with the caller");

    // One free fd: a single install fits, a pair does not and consumes nothing.
    with(&g, |t| t.take(100));
    let (mut e0, mut e1) = (Some(cons_chan()), Some(cons_chan()));
    assert_eq!(fdgrp::install_pair(&*g, &mut e0, &mut e1), None);
    assert!(with(&g, |t| t.get(100).is_none()), "the refused pair took no slot");
    assert_eq!(lowest(&g, cons_chan()), Some(100));
}

#[test]
fn a_small_limit_table_refuses_past_its_limit_though_its_chunk_is_bigger() {
    let mut g = FdGroup::<32>::new();
    for fd in 0..32 {
        assert_eq!(g.alloc_lowest(cons_chan()), Some(fd));
    }
    assert_eq!(g.capacity(), 40);
    assert_eq!(g.alloc_lowest(cons_chan()), None);
    assert!(g.store(32, cons_chan()).is_none());
    assert!(g.get(32).is_none(), "a store past the limit installs nothing");
}

/// Harvey sysdup/growfd: a dup target below capacity + DELTAFD grows the
/// table by one chunk; one at or past it is refused (Ebadfd), the table
/// unchanged and the chan left with the caller.
#[test]
fn dup_grows_one_step_at_most_as_harvey_growfd() {
    let g = locked(FdGroup::<FD_LIMIT>::new());
    let top = (DELTAFD + DELTAFD - 1) as u64;
    assert!(matches!(at(&g, top, cons_chan()), Some(None)), "capacity + DELTAFD - 1 installs");
    assert_eq!(with(&g, |t| t.capacity()), 2 * DELTAFD, "by one chunk");
    assert_eq!(with(&g, |t| t.maxfd()), Some(top));

    for far in [3 * DELTAFD as u64, 250, FD_LIMIT as u64 - 1] {
        let mut c = Some(cons_chan());
        assert!(fdgrp::install_at(&*g, far, &mut c).is_none(), "fd {far} is past capacity + DELTAFD");
        assert!(c.is_some(), "the refused chan stays with the caller");
        assert_eq!(with(&g, |t| (t.capacity(), t.maxfd())), (2 * DELTAFD, Some(top)), "table unchanged");
    }

    // An occupied in-range target evicts its occupant.
    let reader = Chan::new(DEV_CONS, Qid { path: 1, vers: 0, typ: 0 }, port::dat::OREAD);
    let Some(evicted) = at(&g, top, reader) else { panic!("fd {top} is in range") };
    assert!(evicted.is_some_and(|c| c.mode == ORDWR), "the old occupant is handed back");
    assert_eq!(with(&g, |t| t.get(top).map(|c| c.mode)), Some(port::dat::OREAD));
    assert_eq!(lowest(&g, cons_chan()), Some(0), "lowest free is still 0");
}

#[test]
fn an_rffdg_copy_holds_only_the_chunks_through_maxfd() {
    let g = locked(FdGroup::<FD_LIMIT>::new());
    assert_eq!(fdgrp::copy_of(&*g).capacity(), DELTAFD, "an empty table copies to one step");
    for _ in 0..3 {
        lowest(&g, cons_chan()).unwrap();
    }
    climb_to(&g, 130);
    at(&g, 130, cons_chan()).unwrap();
    assert_eq!(with(&g, |t| t.capacity()), 140);
    let copy = fdgrp::copy_of(&*g);
    assert_eq!(copy.capacity(), 140);
    assert_eq!(copy.list_open().iter().map(|&(fd, _)| fd).collect::<Vec<_>>(), [0, 1, 2, 130]);

    // The parent closes its high fd: the next copy is one step again
    // (Harvey dupfgrp: "make new fd list shorter if possible").
    with(&g, |t| t.take(130));
    let copy = fdgrp::copy_of(&*g);
    assert_eq!(copy.capacity(), DELTAFD);
    assert_eq!(copy.maxfd(), Some(2));
    assert_eq!(with(&g, |t| t.deep_copy().capacity()), DELTAFD, "deep_copy sizes alike");
}

/// K4 across a grown table: the RFFDG copy's high fd shares the parent's offset.
#[test]
fn a_copied_high_fd_shares_the_offset() {
    let g = locked(FdGroup::<FD_LIMIT>::new());
    climb_to(&g, 77);
    at(&g, 77, open_cons_chan()).unwrap();
    let child = locked(fdgrp::copy_of(&*g));
    with(&child, |t| {
        let mut c = t.op_ref(77).unwrap();
        c.offset += 9;
        t.op_done(77, c);
    });
    let off = with(&g, |t| {
        let c = t.op_ref(77).unwrap();
        let off = c.offset;
        c.drop_op_ref();
        off
    });
    assert_eq!(off, 9, "the child's advance is the parent's");
}

/// More than 100 fds at once: sixty pipes, 120 descriptors, each pipe
/// carrying its own text (srvtest fd-many-pipes, in the host table).
#[test]
fn sixty_pipes_hold_120_fds_each_with_its_own_text() {
    let g = locked(FdGroup::<FD_LIMIT>::new());
    let mut pairs = Vec::new();
    for _ in 0..60 {
        let (r, w) = open_pipe();
        let (mut e0, mut e1) = (Some(r), Some(w));
        pairs.push(fdgrp::install_pair(&*g, &mut e0, &mut e1).expect("a free pair"));
    }
    assert_eq!(pairs.last(), Some(&(118, 119)));
    assert_eq!(with(&g, |t| t.list_open().len()), 120);
    for (i, &(r, w)) in pairs.iter().enumerate() {
        let text = format!("pipe {i}");
        let mut wc = with(&g, |t| t.op_ref(w as u64)).unwrap();
        devpipe::write(&mut wc, text.as_bytes(), u64::MAX).expect("write");
        with(&g, |t| t.op_done(w as u64, wc));
        let mut rc = with(&g, |t| t.op_ref(r as u64)).unwrap();
        let mut buf = [0u8; 16];
        let n = devpipe::read(&mut rc, &mut buf, u64::MAX).expect("read");
        with(&g, |t| t.op_done(r as u64, rc));
        assert_eq!(&buf[..n as usize], text.as_bytes());
    }
    for c in with(&g, |t| t.drain_all()) {
        namec::close_chan(&c);
    }
}

/// Sibling threads installing into one shared table across many growth
/// steps: every fd is distinct, none is lost, the table is exactly as big
/// as its highest fd needs.
#[test]
fn sharers_installing_together_get_distinct_fds() {
    let g = locked(FdGroup::<FD_LIMIT>::new());
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let g = g.clone();
            std::thread::spawn(move || {
                let mut mine = Vec::new();
                for i in 0..150 {
                    if i % 3 == 0 {
                        let (mut e0, mut e1) = (Some(cons_chan()), Some(cons_chan()));
                        let (a, b) = fdgrp::install_pair(&*g, &mut e0, &mut e1).unwrap();
                        mine.extend([a as u64, b as u64]);
                    } else {
                        mine.push(lowest(&g, cons_chan()).unwrap());
                    }
                }
                mine
            })
        })
        .collect();
    let mut all: Vec<u64> = threads.into_iter().flat_map(|t| t.join().unwrap()).collect();
    all.sort_unstable();
    let n = all.len() as u64;
    assert_eq!(all, (0..n).collect::<Vec<_>>(), "distinct and dense");
    assert_eq!(with(&g, |t| t.list_open().len()) as u64, n);
    assert_eq!(with(&g, |t| t.capacity()), (n as usize).div_ceil(DELTAFD) * DELTAFD);
}

/// A grown, sparse table snapshots as the arch capture does (list_open +
/// the shared offset) and every record survives the encoding; a FULL table
/// still fits the snapshot's fd cap.
#[test]
fn a_grown_table_round_trips_through_the_snapshot() {
    fn capture(t: &FdGroup) -> Vec<SnapFdRecord> {
        t.list_open()
            .into_iter()
            .map(|(fd, mode)| SnapFdRecord {
                fd: fd as u32,
                open_mode: mode as u8,
                mount_slot: 0,
                offset: t.get(fd).unwrap().shared_offset(),
                payload: SnapFdPayload::LocalSynthetic { dev_letter: b'c', sub_kind: 1 },
            })
            .collect()
    }
    fn round_trip(fds: Vec<SnapFdRecord>) -> Vec<SnapFdRecord> {
        let data = ProcSnapData {
            arch: MigArch::Aarch64,
            pid: 42,
            sec_flags: 0,
            frozen: true,
            threads: vec![ProcSnapThread { slot: 0, regs: vec![1; 8], stack: Vec::new() }],
            fds,
            ns_mounts: Vec::new(),
            ext: None,
        };
        let blob = encode_proc_snap(&data, &login_block()).expect("the snapshot encodes");
        let hdr = ProcSnapHeader::decode(&blob[..ProcSnapHeader::LEN]).unwrap();
        let start = ProcSnapHeader::LEN + hdr.ureg_blob_bytes as usize;
        (0..hdr.fd_count as usize)
            .map(|i| SnapFdRecord::decode(&blob[start + i * SnapFdRecord::LEN..]).unwrap())
            .collect()
    }

    let mut t = FdGroup::<FD_LIMIT>::new();
    for fd in (0..150u64).filter(|fd| fd % 7 != 3).chain([999, FD_LIMIT as u64 - 1]) {
        assert!(t.store(fd, open_cons_chan()).is_none());
        let mut c = t.op_ref(fd).unwrap();
        c.offset = fd * 10;
        t.op_done(fd, c);
    }
    let records = capture(&t);
    assert_eq!(round_trip(records.clone()), records);

    let mut full = FdGroup::<FD_LIMIT>::new();
    while full.alloc_lowest(cons_chan()).is_some() {}
    assert_eq!(full.list_open().len(), FD_LIMIT);
    assert_eq!(round_trip(capture(&full)).len(), FD_LIMIT, "a full table is migratable");
}
