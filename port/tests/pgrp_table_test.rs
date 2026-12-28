//! The ds/-backed mount table (PGRP-MOUNTS-DS): union order, unmount by
//! source, mountid allocation, RFNAMEG copy independence, RFNOMNT, large
//! namespaces, `/proc/n/ns` order and the migration snapshot, checked
//! against `VecOracle`, the pre-ds `Vec<MountPoint>` table kept verbatim.

use port::dat::{Chan, MountEntry, MountLabel, Qid, DEV_ENV, DEV_PROC, DEV_ROOT};
use port::migration_wire::{MigArch, ProcSnapHeader};
use port::pgrp::{Pgrp, EMOUNTFULL, MAX_NS_MOUNTS, MAFTER, MBEFORE, MCACHE, MCREATE, MNT_MESH_SOFT, MORDER, MREPL};
use port::proc_mig::{encode_proc_snap, NsMountEntry, ProcSnapData, ProcSnapThread};
use std::sync::Arc;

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

fn dir(dev: usize, path: u64, name: &[u8]) -> Chan {
    let mut c = Chan::new(dev, Qid { path, vers: 0, typ: 0x80 }, 0);
    c.path = name.to_vec();
    c
}

fn point(k: u64) -> Chan {
    dir(DEV_ROOT, 10_000 + k, format!("/p{k}").as_bytes())
}

fn source(n: u64) -> Chan {
    let dev = [DEV_ENV, DEV_PROC, DEV_ROOT][(n % 3) as usize];
    let name = if n % 5 == 0 { Vec::new() } else { format!("/s{n}").into_bytes() };
    dir(dev, 1_000_000 + n, &name)
}

fn ids(chain: Option<&[MountEntry]>) -> Option<Vec<(u64, usize, u64, u32)>> {
    chain.map(|c| c.iter().map(|e| (e.mountid, e.to.dev, e.to.qid.path, e.mflag)).collect())
}

fn idents(chans: &[Chan]) -> Vec<(usize, u64)> {
    chans.iter().map(|c| (c.dev, c.qid.path)).collect()
}

// ---------------------------------------------------------------------------
// The oracle: the Vec table as it was before this change (port/src/pgrp.rs
// at a8807d0e), less the union cache and the legacy gate.
// ---------------------------------------------------------------------------

struct OraclePoint {
    from: Chan,
    chain: Vec<MountEntry>,
}

struct VecOracle {
    mounts: Vec<OraclePoint>,
    next_mountid: u64,
    /// The entry limit (scale b), checked by summing every chain.
    limit: usize,
}

fn same_point(a: &Chan, b: &Chan) -> bool {
    a.dev == b.dev && a.devno == b.devno && a.qid.path == b.qid.path
}

fn chan_name(c: &Chan) -> &[u8] {
    if !c.path.is_empty() {
        return &c.path;
    }
    match c.dev {
        DEV_ROOT => b"#/",
        DEV_PROC => b"#p",
        DEV_ENV => b"#e",
        _ => b"#?",
    }
}

fn flag_word(order: u32, mflag: u32) -> Vec<u8> {
    let mut word = Vec::new();
    for (bit, letter) in [(MAFTER, b'a'), (MBEFORE, b'b')] {
        if order == bit {
            word.push(letter);
        }
    }
    for (bit, letter) in [(MCREATE, b'c'), (MCACHE, b'C')] {
        if mflag & bit != 0 {
            word.push(letter);
        }
    }
    if !word.is_empty() {
        word.insert(0, b'-');
    }
    word
}

fn dup_entry(e: &MountEntry) -> MountEntry {
    MountEntry { to: e.to.dup(), mflag: e.mflag, mountid: e.mountid, label: e.label.clone() }
}

impl VecOracle {
    fn new() -> Self {
        VecOracle { mounts: Vec::new(), next_mountid: 1, limit: MAX_NS_MOUNTS }
    }

    fn bind(&mut self, from: Chan, target: &Chan, flag: u32) -> Result<(u64, Vec<Chan>), &'static str> {
        let order = flag & MORDER;
        if (from.qid.typ & 0x80 != 0) != (target.qid.typ & 0x80 != 0) {
            return Err("bind: mount dir/file mismatch");
        }
        if !matches!(order, MREPL | MBEFORE | MAFTER) {
            return Err("bind: bad order bits");
        }
        let held = self.chain_at(target).map_or(0, <[MountEntry]>::len);
        let entries: usize = self.mounts.iter().map(|m| m.chain.len()).sum();
        let grow = match order {
            MREPL => 1,
            _ if held > 0 => held + 1,
            _ => 2,
        };
        if entries - held + grow > self.limit {
            return Err(EMOUNTFULL);
        }
        let id = self.next_mountid;
        self.next_mountid += 1;
        let entry = MountEntry { to: from, mflag: flag & (MCREATE | MNT_MESH_SOFT), mountid: id, label: None };
        let mut evicted = Vec::new();
        let at = self.mounts.iter().position(|m| same_point(&m.from, target));
        let underlying = || MountEntry { to: target.dup(), mflag: 0, mountid: 0, label: None };
        match (order, at) {
            (MREPL, Some(i)) => {
                let old = std::mem::replace(
                    &mut self.mounts[i],
                    OraclePoint { from: target.dup(), chain: vec![entry] },
                );
                evicted.push(old.from);
                evicted.extend(old.chain.into_iter().map(|e| e.to));
            }
            (MREPL, None) => self.mounts.push(OraclePoint { from: target.dup(), chain: vec![entry] }),
            (MBEFORE, Some(i)) => self.mounts[i].chain.insert(0, entry),
            (MBEFORE, None) => {
                self.mounts.push(OraclePoint { from: target.dup(), chain: vec![entry, underlying()] })
            }
            (_, Some(i)) => self.mounts[i].chain.push(entry),
            (_, None) => {
                self.mounts.push(OraclePoint { from: target.dup(), chain: vec![underlying(), entry] })
            }
        }
        Ok((id, evicted))
    }

    fn unmount(&mut self, target: &Chan, from: Option<&Chan>) -> Result<Vec<Chan>, &'static str> {
        let Some(i) = self.mounts.iter().position(|m| same_point(&m.from, target)) else {
            return Err("unmount: not a mount point");
        };
        let chans_of = |mp: OraclePoint| {
            let mut out = vec![mp.from];
            out.extend(mp.chain.into_iter().map(|e| e.to));
            out
        };
        match from {
            None => Ok(chans_of(self.mounts.remove(i))),
            Some(c) => {
                let mp = &mut self.mounts[i];
                let Some(j) = mp.chain.iter().position(|e| e.mountid != 0 && same_point(&e.to, c)) else {
                    return Err("unmount: name not in union");
                };
                let entry = mp.chain.remove(j);
                if mp.chain.is_empty() {
                    let mut removed = chans_of(self.mounts.remove(i));
                    removed.insert(0, entry.to);
                    return Ok(removed);
                }
                Ok(vec![entry.to])
            }
        }
    }

    fn label_mount(&mut self, devno: u32, qid_path: u64, source: &[u8], spec: &[u8]) -> bool {
        let newest = self
            .mounts
            .iter_mut()
            .flat_map(|mp| mp.chain.iter_mut())
            .filter(|e| e.mountid != 0 && e.to.devno == devno && e.to.qid.path == qid_path)
            .max_by_key(|e| e.mountid);
        let Some(entry) = newest else { return false };
        entry.label = Some(Arc::new(MountLabel { source: source.to_vec(), spec: spec.to_vec() }));
        true
    }

    fn deep_copy(&self) -> VecOracle {
        VecOracle {
            mounts: self
                .mounts
                .iter()
                .map(|mp| OraclePoint { from: mp.from.dup(), chain: mp.chain.iter().map(dup_entry).collect() })
                .collect(),
            next_mountid: self.next_mountid,
            limit: self.limit,
        }
    }

    fn chain_at(&self, c: &Chan) -> Option<&[MountEntry]> {
        self.mounts.iter().find(|m| same_point(&m.from, c)).map(|m| m.chain.as_slice())
    }

    fn ns_text(&self, dot: &[u8]) -> Vec<u8> {
        let mut lines: Vec<((u64, u8), Vec<u8>)> = Vec::new();
        for mp in &self.mounts {
            let first = mp.chain.iter().map(|e| e.mountid).filter(|&id| id != 0).min().unwrap_or(0);
            let anchor = mp
                .chain
                .iter()
                .position(|e| e.mountid == 0)
                .or_else(|| mp.chain.iter().position(|e| e.mountid == first))
                .unwrap_or(0);
            let point = if mp.from.path.is_empty() { b"/".as_slice() } else { &mp.from.path };
            for (i, e) in mp.chain.iter().enumerate() {
                let order = match i.cmp(&anchor) {
                    std::cmp::Ordering::Less => MBEFORE,
                    std::cmp::Ordering::Greater => MAFTER,
                    std::cmp::Ordering::Equal => MREPL,
                };
                let key = if e.mountid == 0 { (first, 0) } else { (e.mountid, 1) };
                let flag = flag_word(order, e.mflag);
                let words: Vec<&[u8]> = match e.label.as_deref() {
                    Some(l) => vec![b"mount".as_slice(), flag.as_slice(), &l.source, point, &l.spec],
                    None => vec![b"bind".as_slice(), flag.as_slice(), chan_name(&e.to), point],
                };
                let mut line = words.join(&b' ');
                line.push(b'\n');
                lines.push((key, line));
            }
        }
        lines.sort_by_key(|(key, _)| *key);
        let mut out: Vec<u8> = lines.into_iter().flat_map(|(_, line)| line).collect();
        out.extend_from_slice(b"cd ");
        out.extend_from_slice(if dot.is_empty() { b"/" } else { dot });
        out.push(b'\n');
        out
    }

    fn mount_snapshot(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut out = Vec::new();
        for mp in &self.mounts {
            let point = if mp.from.path.is_empty() { b"/".to_vec() } else { mp.from.path.clone() };
            for entry in &mp.chain {
                let spec = if entry.to.path.is_empty() { point.clone() } else { entry.to.path.clone() };
                out.push((spec, point.clone()));
            }
        }
        out
    }

    fn take_mount_chans(&mut self) -> Vec<Chan> {
        let mut out = Vec::new();
        for m in self.mounts.drain(..) {
            out.push(m.from);
            out.extend(m.chain.into_iter().map(|e| e.to));
        }
        out
    }
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

fn assert_same(pg: &Pgrp, or: &VecOracle, points: u64, what: &str) {
    assert_eq!(pg.ns_text(b"/x"), or.ns_text(b"/x"), "{what}: ns_text");
    assert_eq!(pg.mount_snapshot(), or.mount_snapshot(), "{what}: mount_snapshot");
    for k in 0..points {
        let p = point(k);
        assert_eq!(ids(pg.chain_at(&p)), ids(or.chain_at(&p)), "{what}: chain at /p{k}");
    }
}

/// Random binds, unmounts, labels and copies over 320 point identities
/// drive the table and the oracle together: every union chain, ns text,
/// snapshot and handed-back chan list agrees, and the table reaches
/// hundreds of live points with freed slots reused.
#[test]
fn the_ds_table_matches_the_vec_table_under_random_edits() {
    const POINTS: u64 = 320;
    let runs = [(0x9E37_79B9_7F4A_7C15u64, MAX_NS_MOUNTS), (7, MAX_NS_MOUNTS), (0xDEAD_BEEF, MAX_NS_MOUNTS), (11, 300), (13, 97)];
    for (seed, limit) in runs {
        let mut rng = Rng(seed);
        let mut pg = Pgrp::with_mount_limit(limit);
        let mut or = VecOracle { limit, ..VecOracle::new() };
        let mut sources = 0u64;
        let mut peak = 0usize;
        let mut full = 0usize;
        for step in 0..6000 {
            match rng.below(100) {
                0..=64 => {
                    let target = point(rng.below(POINTS));
                    let order = [MREPL, MBEFORE, MAFTER][rng.below(3) as usize];
                    let flag = order | if rng.below(4) == 0 { MCREATE } else { 0 };
                    sources += 1;
                    let got = pg.bind_reclaim(source(sources), &target, flag).map_err(|(e, _)| e);
                    let want = or.bind(source(sources), &target, flag);
                    match (got, want) {
                        (Ok((a, ea)), Ok((b, eb))) => {
                            assert_eq!(a, b, "step {step}: mountid");
                            assert_eq!(idents(&ea), idents(&eb), "step {step}: evicted");
                        }
                        (got, want) => {
                            full += usize::from(want.as_ref().err() == Some(&EMOUNTFULL));
                            assert_eq!(got.err(), want.err(), "step {step}")
                        }
                    }
                }
                65..=74 => {
                    let target = point(rng.below(POINTS));
                    let got = pg.unmount(&target, None, None);
                    let want = or.unmount(&target, None);
                    assert_eq!(got.as_deref().map(idents), want.as_deref().map(idents), "step {step}");
                }
                75..=89 => {
                    let target = point(rng.below(POINTS));
                    let named = source(1 + rng.below(sources.max(1)));
                    let got = pg.unmount(&target, Some(&named), None);
                    let want = or.unmount(&target, Some(&named));
                    assert_eq!(got.as_deref().map(idents), want.as_deref().map(idents), "step {step}");
                }
                90..=96 => {
                    let n = 1 + rng.below(sources.max(1));
                    let label = format!("/srv/l{step}");
                    assert_eq!(
                        pg.label_mount(0, 1_000_000 + n, label.as_bytes(), b"spec"),
                        or.label_mount(0, 1_000_000 + n, label.as_bytes(), b"spec"),
                        "step {step}: label"
                    );
                }
                _ => {
                    let (copy, ocopy) = (pg.deep_copy(), or.deep_copy());
                    assert_eq!(
                        idents(&pg.take_mount_chans()),
                        idents(&or.take_mount_chans()),
                        "step {step}: teardown order"
                    );
                    pg = copy;
                    or = ocopy;
                }
            }
            peak = peak.max(or.mounts.len());
            if step % 97 == 0 {
                assert_same(&pg, &or, POINTS, &format!("seed {seed:#x} step {step}"));
            }
        }
        assert_same(&pg, &or, POINTS, &format!("seed {seed:#x} end"));
        if limit == MAX_NS_MOUNTS {
            assert!(peak >= 256, "seed {seed:#x}: the table reached {peak} points");
        } else {
            assert!(full > 0, "seed {seed:#x}: the {limit}-entry limit was reached");
        }
    }
}

/// Union order at one point: MBEFORE newest first, then the underlying
/// directory, then MAFTER in bind order; MREPL replaces everything.
#[test]
fn union_order_is_before_newest_first_underlying_then_after() {
    let mut pg = Pgrp::new();
    let p = point(1);
    let a1 = pg.bind(source(1), &p, MAFTER).unwrap();
    let b1 = pg.bind(source(2), &p, MBEFORE).unwrap();
    let a2 = pg.bind(source(3), &p, MAFTER).unwrap();
    let b2 = pg.bind(source(4), &p, MBEFORE | MCREATE).unwrap();
    let chain: Vec<(u64, u64)> =
        pg.chain_at(&p).unwrap().iter().map(|e| (e.mountid, e.to.qid.path)).collect();
    assert_eq!(
        chain,
        [(b2, 1_000_004), (b1, 1_000_002), (0, 10_001), (a1, 1_000_001), (a2, 1_000_003)]
    );
    assert_eq!(pg.chain_at(&p).unwrap()[0].mflag, MCREATE);
    let (r, evicted) = pg.bind_reclaim(source(5), &p, MREPL).map_err(|(e, _)| e).unwrap();
    assert_eq!(evicted.len(), 6, "the point's chan and all five members");
    assert_eq!(ids(pg.chain_at(&p)), Some(vec![(r, DEV_ROOT, 1_000_005, 0)]));
}

/// unmount(name, old) removes exactly the named member; the underlying
/// directory is not removable by name; the point goes with its last member.
#[test]
fn unmount_of_a_specific_source_removes_only_that_member() {
    let mut pg = Pgrp::new();
    let p = point(2);
    pg.bind(source(1), &p, MBEFORE).unwrap();
    pg.bind(source(2), &p, MBEFORE).unwrap();
    pg.bind(source(3), &p, MAFTER).unwrap();
    let gone = pg.unmount(&p, Some(&source(2)), None).unwrap();
    assert_eq!(idents(&gone), [(DEV_ROOT, 1_000_002)]);
    let left: Vec<u64> = pg.chain_at(&p).unwrap().iter().map(|e| e.to.qid.path).collect();
    assert_eq!(left, [1_000_001, 10_002, 1_000_003]);
    assert_eq!(pg.unmount(&p, Some(&source(9)), None).err(), Some("unmount: name not in union"));
    assert_eq!(pg.unmount(&p, Some(&point(2)), None).err(), Some("unmount: name not in union"));
    assert_eq!(pg.unmount(&point(3), None, None).err(), Some("unmount: not a mount point"));
    pg.unmount(&p, Some(&source(1)), None).unwrap();
    pg.unmount(&p, Some(&source(3)), None).unwrap();
    assert_eq!(pg.chain_at(&p).map(|c| c.len()), Some(1), "the underlying directory stays (cunmount)");

    let q = point(4);
    pg.bind(source(4), &q, MREPL).unwrap();
    let gone = pg.unmount(&q, Some(&source(4)), None).unwrap();
    assert_eq!(idents(&gone), [(DEV_PROC, 1_000_004), (DEV_ROOT, 10_004)], "member, then the point");
    assert!(pg.chain_at(&q).is_none());
}

/// Mount ids are strictly increasing and never reused, even when a freed
/// point's slab slot is; ns and snapshot order follow the ids, not slots.
#[test]
fn mountids_are_never_reused_and_order_survives_slot_reuse() {
    let mut pg = Pgrp::new();
    let mut last = 0;
    for k in 0..20 {
        let id = pg.bind(source(k), &point(k), MREPL).unwrap();
        assert!(id > last);
        last = id;
    }
    for k in [3, 0, 11] {
        pg.unmount(&point(k), None, None).unwrap();
    }
    for k in [100, 101, 102] {
        let id = pg.bind(source(k), &point(k), MREPL).unwrap();
        assert!(id > last, "a freed point's id is not handed out again");
        last = id;
    }
    let points: Vec<Vec<u8>> = pg.mount_snapshot().into_iter().map(|(_, p)| p).collect();
    let want: Vec<Vec<u8>> = (0..20)
        .filter(|k| ![3, 0, 11].contains(k))
        .chain([100, 101, 102])
        .map(|k| format!("/p{k}").into_bytes())
        .collect();
    assert_eq!(points, want);
    let text = String::from_utf8(pg.ns_text(b"/")).unwrap();
    let ns_points: Vec<String> =
        text.lines().filter_map(|l| l.split(' ').nth(3)).map(str::to_string).collect();
    let want: Vec<String> = want.iter().map(|p| String::from_utf8(p.clone()).unwrap()).collect();
    assert_eq!(ns_points, want);
}

/// Points left holding only their underlying directory all sort at (0, 0)
/// in ns; they keep creation order even when the later one took a lower slot.
#[test]
fn ns_ties_keep_creation_order_across_slot_reuse() {
    let mut pg = Pgrp::new();
    pg.bind(source(1), &point(0), MREPL).unwrap();
    pg.bind(source(2), &point(1), MBEFORE).unwrap();
    pg.unmount(&point(0), None, None).unwrap();
    pg.bind(source(3), &point(2), MAFTER).unwrap();
    pg.unmount(&point(1), Some(&source(2)), None).unwrap();
    pg.unmount(&point(2), Some(&source(3)), None).unwrap();
    assert_eq!(String::from_utf8(pg.ns_text(b"/")).unwrap(), "bind  /p1 /p1\nbind  /p2 /p2\ncd /\n");
    assert_eq!(
        pg.take_mount_chans().iter().map(|c| c.qid.path).collect::<Vec<_>>(),
        [10_001, 10_001, 10_002, 10_002]
    );
    assert!(pg.mount_snapshot().is_empty());
    pg.bind(source(4), &point(5), MREPL).unwrap();
    assert_eq!(pg.mount_snapshot().len(), 1, "a drained table is reusable");
}

/// RFNAMEG: the copy and the parent diverge; neither edit shows in the other.
#[test]
fn an_rfnameg_copy_is_independent_of_its_parent() {
    let mut parent = Pgrp::new();
    for k in 0..40 {
        parent.bind(source(k), &point(k % 13), [MREPL, MBEFORE, MAFTER][(k % 3) as usize]).unwrap();
    }
    assert!(parent.label_mount(0, 1_000_039, b"/srv/x", b""));
    let before = parent.ns_text(b"/");
    let mut child = parent.deep_copy();
    assert_eq!(child.ns_text(b"/"), before);
    assert_eq!(child.mount_snapshot(), parent.mount_snapshot());

    child.unmount(&point(0), None, None).unwrap();
    child.bind(source(500), &point(200), MREPL).unwrap();
    child.bind(source(501), &point(1), MBEFORE).unwrap();
    assert!(child.label_mount(0, 1_000_038, b"/srv/c", b""));
    assert_eq!(parent.ns_text(b"/"), before, "the child's edits stay in the child");
    assert!(parent.chain_at(&point(200)).is_none());

    let child_text = child.ns_text(b"/");
    let id = parent.bind(source(600), &point(300), MREPL).unwrap();
    parent.unmount(&point(5), None, None).unwrap();
    assert_eq!(child.ns_text(b"/"), child_text, "the parent's edits stay in the parent");
    assert!(child.chain_at(&point(300)).is_none());
    assert!(child.chain_at(&point(5)).is_some());
    assert_eq!(child.bind(source(601), &point(301), MREPL).unwrap(), id + 2, "ids continue from the copy");
}

/// RFNOMNT survives both RFNAMEG and RFCNAMEG; RFCNAMEG starts empty.
#[test]
fn rfnomnt_is_inherited_by_copies_and_clean_groups() {
    let mut pg = Pgrp::new();
    assert!(!pg.noattach());
    for k in 0..30 {
        pg.bind(source(k), &point(k), MBEFORE).unwrap();
    }
    pg.set_noattach();
    let copy = pg.deep_copy();
    let clean = pg.new_inheriting();
    assert!(copy.noattach() && clean.noattach());
    assert_eq!(copy.mount_snapshot().len(), 60);
    assert!(clean.mount_snapshot().is_empty());
    assert!((0..30).all(|k| clean.chain_at(&point(k)).is_none()));
    assert!(copy.deep_copy().noattach(), "and every group made from them");
}

/// 512 points of three-member unions: every point resolves to its own
/// chain, non-points miss, and teardown hands back every chan once.
#[test]
fn many_mounts_resolve_and_tear_down() {
    let mut pg = Pgrp::new();
    for k in 0..512 {
        pg.bind(source(3 * k), &point(k), MBEFORE).unwrap();
        pg.bind(source(3 * k + 1), &point(k), MAFTER).unwrap();
        pg.bind(source(3 * k + 2), &point(k), MBEFORE).unwrap();
    }
    for k in 0..512 {
        let chain: Vec<u64> = pg.chain_at(&point(k)).unwrap().iter().map(|e| e.to.qid.path).collect();
        assert_eq!(chain, [1_000_000 + 3 * k + 2, 1_000_000 + 3 * k, 10_000 + k, 1_000_000 + 3 * k + 1]);
    }
    for miss in [dir(DEV_ROOT, 9_999, b"/"), dir(DEV_ENV, 10_000, b"/p0"), source(7)] {
        assert!(pg.chain_at(&miss).is_none());
    }
    let mut odd = pg.deep_copy();
    for k in (1..512).step_by(2) {
        odd.unmount(&point(k), None, None).unwrap();
    }
    assert_eq!(odd.mount_snapshot().len(), 256 * 4);
    assert_eq!(pg.take_mount_chans().len(), 512 * 5);
    assert!(pg.chain_at(&point(0)).is_none());
    assert!(odd.chain_at(&point(2)).is_some() && odd.chain_at(&point(3)).is_none());
}

/// The migration snapshot of a table with freed and reused slots encodes and
/// decodes to the oracle's list, slot numbers in table order.
#[test]
fn the_mount_snapshot_round_trips_through_the_migration_wire() {
    let mut pg = Pgrp::new();
    let mut or = VecOracle::new();
    for k in 0..120u64 {
        let flag = [MBEFORE, MAFTER, MREPL][(k % 3) as usize];
        pg.bind(source(k), &point(k % 70), flag).unwrap();
        or.bind(source(k), &point(k % 70), flag).unwrap();
    }
    for k in (0..70).step_by(4) {
        pg.unmount(&point(k), None, None).unwrap();
        or.unmount(&point(k), None).unwrap();
    }
    for k in 200..230u64 {
        pg.bind(source(k), &point(k), MBEFORE).unwrap();
        or.bind(source(k), &point(k), MBEFORE).unwrap();
    }
    let ns_mounts: Vec<NsMountEntry> = pg
        .mount_snapshot()
        .into_iter()
        .enumerate()
        .map(|(slot, (spec, mount_point))| NsMountEntry {
            mount_slot: u32::try_from(slot).unwrap(),
            flags: 0,
            spec,
            mount_point,
        })
        .collect();
    assert!(ns_mounts.len() > 100);
    let data = ProcSnapData {
        arch: MigArch::Aarch64,
        pid: 7,
        sec_flags: 0,
        frozen: true,
        threads: vec![ProcSnapThread { slot: 0, regs: vec![1; 8], stack: Vec::new() }],
        fds: Vec::new(),
        ns_mounts: ns_mounts.clone(),
        ext: None,
    };
    let blob = encode_proc_snap(&data, &login_block()).expect("the snapshot encodes");
    let hdr = ProcSnapHeader::decode(&blob[..ProcSnapHeader::LEN]).unwrap();
    assert_eq!(hdr.ns_mount_count as usize, ns_mounts.len());
    let mut at = ProcSnapHeader::LEN + hdr.ureg_blob_bytes as usize;
    let mut decoded = Vec::new();
    for _ in 0..hdr.ns_mount_count {
        let m = NsMountEntry::decode(&blob[at..]).unwrap();
        at += m.wire_len();
        decoded.push(m);
    }
    assert_eq!(decoded, ns_mounts);
    let pairs: Vec<(Vec<u8>, Vec<u8>)> = decoded.into_iter().map(|m| (m.spec, m.mount_point)).collect();
    assert_eq!(pairs, or.mount_snapshot());
}

/// The head table starts at Harvey's 32 buckets, doubles once a bucket
/// averages more than four points, halves below one, and never drops
/// under 32; lookups stay exact across every resize.
#[test]
fn head_buckets_grow_and_shrink_with_hysteresis() {
    let mut pg = Pgrp::new();
    assert_eq!(pg.mount_buckets(), 0);
    pg.bind(source(0), &point(0), MREPL).unwrap();
    assert_eq!(pg.mount_buckets(), 32);
    for k in 1..128 {
        pg.bind(source(k), &point(k), MREPL).unwrap();
    }
    assert_eq!(pg.mount_buckets(), 32, "128 points is load 4");
    pg.bind(source(128), &point(128), MREPL).unwrap();
    assert_eq!(pg.mount_buckets(), 64);
    for k in 129..1000 {
        pg.bind(source(k), &point(k), MREPL).unwrap();
    }
    assert_eq!(pg.mount_buckets(), 256);
    let copy = pg.deep_copy();
    assert_eq!(copy.mount_buckets(), 256, "a copy keeps its parent's size");
    for k in 0..1000 {
        assert!(copy.chain_at(&point(k)).is_some());
    }
    for k in 0..744 {
        pg.unmount(&point(k), None, None).unwrap();
    }
    assert_eq!(pg.mount_buckets(), 256, "256 points at 256 buckets: load 1 stays");
    pg.unmount(&point(744), None, None).unwrap();
    assert_eq!(pg.mount_buckets(), 128, "below one point per bucket halves");
    for k in 745..1000 {
        assert_eq!(ids(pg.chain_at(&point(k))).map(|c| c[0].2), Some(1_000_000 + k));
    }
    for k in 745..1000 {
        pg.unmount(&point(k), None, None).unwrap();
    }
    assert_eq!(pg.mount_buckets(), 32, "never below Harvey's 32");
    assert!((0..1000).all(|k| pg.chain_at(&point(k)).is_none()));
}

fn scale(n: u64, union_every: u64) {
    let mut pg = Pgrp::new();
    for k in 0..n {
        let flag = if k % union_every == 0 { MBEFORE } else { MREPL };
        pg.bind(source(k), &point(k), flag).unwrap();
    }
    assert!(pg.mount_buckets() >= n as usize / 4 && pg.mount_buckets() < n as usize / 2);
    for k in 0..n {
        let chain = pg.chain_at(&point(k)).expect("every point resolves");
        assert_eq!(chain[0].to.qid.path, 1_000_000 + k);
        assert_eq!(chain.len(), if k % union_every == 0 { 2 } else { 1 });
    }
    for k in 0..n {
        assert!(pg.chain_at(&dir(DEV_ROOT, 50_000_000 + k, b"/m")).is_none());
    }
    let snap = pg.mount_snapshot();
    assert_eq!(snap.len() as u64, n + n.div_ceil(union_every));
    assert_eq!(snap[0].1, b"/p0");
    assert_eq!(snap.last().unwrap().1, format!("/p{}", n - 1).into_bytes(), "creation order");
    let copy = pg.deep_copy();
    assert_eq!(copy.mount_snapshot(), snap);
    assert_eq!(pg.take_mount_chans().len() as u64, 2 * n + n.div_ceil(union_every));
}

#[test]
fn ten_thousand_points_resolve() {
    scale(10_000, 100);
}

#[test]
fn a_hundred_thousand_points_resolve() {
    scale(100_000, 1_000);
}

/// The limit counts chain entries, what `mount_snapshot` emits: a refused
/// bind hands its source back, spends no mountid and changes nothing; an
/// MREPL that does not grow the table still succeeds at the limit.
#[test]
fn a_bind_past_the_entry_limit_fails_cleanly() {
    assert_eq!(MAX_NS_MOUNTS, 1 << 20);
    assert_eq!(EMOUNTFULL, "bind: mount table full");
    let mut pg = Pgrp::with_mount_limit(64);
    for k in 0..62 {
        pg.bind(source(k), &point(k), MREPL).unwrap();
    }
    let last = pg.bind(source(900), &point(900), MBEFORE).unwrap();
    assert_eq!(pg.mount_snapshot().len(), 64, "a new union point is two entries");
    let before = (pg.ns_text(b"/"), pg.mount_snapshot());
    for (target, flag) in [(point(901), MREPL), (point(902), MAFTER), (point(0), MBEFORE), (point(900), MAFTER)] {
        let Err((msg, back)) = pg.bind_reclaim(source(910), &target, flag) else {
            panic!("a bind past the limit was accepted");
        };
        assert_eq!(msg, EMOUNTFULL);
        assert_eq!((back.dev, back.qid.path), (source(910).dev, source(910).qid.path));
    }
    assert_eq!((pg.ns_text(b"/"), pg.mount_snapshot()), before, "refusals change nothing");
    let (id, evicted) = pg.bind_reclaim(source(920), &point(900), MREPL).map_err(|(e, _)| e).unwrap();
    assert_eq!(id, last + 1, "refusals spend no mountid");
    assert_eq!(evicted.len(), 3);
    assert_eq!(pg.mount_snapshot().len(), 63);
    pg.bind(source(921), &point(901), MREPL).unwrap();
    assert_eq!(pg.bind(source(922), &point(902), MREPL).err(), Some(EMOUNTFULL));
}

#[test]
fn unmount_frees_room_under_the_limit() {
    let mut pg = Pgrp::with_mount_limit(40);
    for k in 0..40 {
        pg.bind(source(k), &point(k), MREPL).unwrap();
    }
    assert_eq!(pg.bind(source(600), &point(600), MREPL).err(), Some(EMOUNTFULL));
    pg.unmount(&point(17), None, None).unwrap();
    pg.bind(source(600), &point(600), MREPL).unwrap();
    pg.unmount(&point(18), None, None).unwrap();
    pg.unmount(&point(19), None, None).unwrap();
    pg.bind(source(602), &point(602), MBEFORE).unwrap();
    assert_eq!(pg.bind(source(603), &point(602), MAFTER).err(), Some(EMOUNTFULL));
    pg.unmount(&point(602), Some(&source(602)), None).unwrap();
    pg.bind(source(603), &point(602), MAFTER).unwrap();
    assert_eq!(pg.mount_snapshot().len(), 40);
    assert_eq!(pg.take_mount_chans().len(), 39 + 40, "39 points, 40 entries");
    for k in 0..40 {
        pg.bind(source(k), &point(k), MREPL).unwrap();
    }
    assert_eq!(pg.bind(source(41), &point(41), MREPL).err(), Some(EMOUNTFULL), "teardown resets the count");
}

#[test]
fn a_fork_copy_at_the_limit_is_full_and_independent() {
    let mut parent = Pgrp::with_mount_limit(50);
    for k in 0..25 {
        parent.bind(source(k), &point(k), MAFTER).unwrap();
    }
    let mut child = parent.deep_copy();
    let mut clean = parent.new_inheriting();
    assert_eq!(child.bind(source(700), &point(700), MREPL).err(), Some(EMOUNTFULL));
    child.unmount(&point(3), None, None).unwrap();
    child.bind(source(700), &point(700), MREPL).unwrap();
    child.bind(source(701), &point(701), MREPL).unwrap();
    assert_eq!(child.bind(source(702), &point(702), MREPL).err(), Some(EMOUNTFULL));
    assert_eq!(parent.bind(source(702), &point(702), MREPL).err(), Some(EMOUNTFULL), "the parent is still full");
    for k in 0..50 {
        clean.bind(source(k), &point(k), MREPL).unwrap();
    }
    assert_eq!(clean.bind(source(51), &point(51), MREPL).err(), Some(EMOUNTFULL), "RFCNAMEG keeps the limit");
}
