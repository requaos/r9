//! pgrp — the per-process namespace group: the mount table.
//!
//! Semantics ported literally from 9k's pgrp.c/chan.c (cmount's list
//! insertion, cunmount, pgrpcpy's deep copy): a mount point carries an
//! ORDERED union chain — MBEFORE binds (latest first), then the underlying
//! directory (present iff the first bind at the point was not MREPL), then
//! MAFTER binds (bind order); MREPL replaces the whole chain.  The frozen
//! M* flag values are re-exported from dat.rs.
//!
//! The mount point is keyed by the mount-point CHAN's IDENTITY — the
//! donor findmount/eqchanddq shape (chan.c: `eqchanddq(mh->from, dc,
//! devno, qid, 1)` over the MOUNTH(qid) hash): (dev, devno, qid.path).
//! A file reached THROUGH a union member is a DIFFERENT chan (its own
//! devno for a mounted tree, the server's qid) and never re-crosses a
//! mount bound over the underlying file at the same path. This keeps a
//! window's `/dev/cons` distinct from the terminal's `/dev/cons`.
//! `Chan::devno` is the instance discriminator (devmnt stamps each 9P
//! session — the donor's mntalloc.id++).
//!
//! The table is Harvey's shape on ds/: the points (Mheads) live in a
//! `ChunkedSlab` and hash buckets of slab indices (`ClientSet`s, inline up
//! to four; Harvey's 32 MNTHASH to start, resized by load) find them by
//! identity.  Slots are reused, mountids never are;
//! ordered walks go by each point's creation mountid, the old Vec order.
//!
//! The group is shared state: Proc holds it as `Arc<Lock<Pgrp>>` (the arch
//! side's wiring), and the rfork flag semantics follow fork(2) — neither
//! RFNAMEG nor RFCNAMEG (with RFPROC) shares the handle, RFNAMEG
//! deep-copies (pgrpcpy), RFCNAMEG starts clean (the
//! newns wipe).
//!
//! The dat.rs `Dev` trait is not involved here (the established idiom —
//! see devroot.rs's header); this module is kernel state, not a device.

use alloc::sync::Arc;
use alloc::vec::Vec;

use ds::clientset::ClientSet;
use ds::roaring::RoaringBitmap;
use ds::slab::chunked::ChunkedSlab;
use ds::tpht::feistel::mix32;

pub use crate::dat::{MAEAD, MAFTER, MBEFORE, MCACHE, MCREATE, MMASK, MNT_MESH_SOFT, MORDER, MREPL};
use crate::dat::{Chan, MountEntry, MountLabel};
use crate::mcslock::{Lock, LockNode};
use crate::union::{CheckpointMountConfig, UnionResolver};
use crate::Result;

/// The replay category of a mount table entry.
#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MountRecordKind {
    LocalBind = 0,
    DevAttach = 1,
    Remote9p = 2,
}

impl MountRecordKind {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::LocalBind),
            1 => Some(Self::DevAttach),
            2 => Some(Self::Remote9p),
            _ => None,
        }
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

/// One mount-table entry's exact replay metadata (`mountid == 0` entries
/// are implicit underlying directories and are never emitted).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DetailedMountRecord {
    pub mount_id: u64,
    pub flags: u16,
    pub kind: MountRecordKind,
    pub spec: Vec<u8>,
    pub aname: Vec<u8>,
    pub mount_point: Vec<u8>,
    /// `mount` labelled this entry with what it mounted; a `bind` never is.
    pub labeled: bool,
}

/// The per-point union coordinator (route cache + soft-layer health).
pub type UnionCache = Arc<dyn UnionResolver>;

/// The arch's frame-backed coordinator factory: `(priority, soft)` per chain
/// member, head first.
pub type UnionFactory = fn(&[(u8, bool)]) -> Option<UnionCache>;
static UNION_FACTORY: Lock<Option<UnionFactory>> = Lock::new("union-factory", None);

/// Register the union-table factory. Without one, walks are sequential.
pub fn set_union_hooks(factory: UnionFactory) {
    let node = LockNode::new();
    *UNION_FACTORY.lock(&node) = Some(factory);
}

fn union_factory() -> Option<UnionFactory> {
    let node = LockNode::new();
    *UNION_FACTORY.lock(&node)
}

/// Plan 9 Qid type byte (sys/include/libc.h) — the dir/file distinction
/// cmount's QTDIR-xor check needs.
const QTDIR: u8 = 0x80;

/// The fewest head buckets (Harvey MNTLOG 5).  The table doubles past
/// GROW_LOAD points per bucket and halves below one, never under MNTHASH.
const MNTHASH: usize = 32;
const GROW_LOAD: usize = 4;

/// The most chain entries a table holds (underlying directories included:
/// the unit `mount_snapshot` emits).
pub const MAX_NS_MOUNTS: usize = 1_048_576;

/// A bind or mount that would take the table past its limit.
pub const EMOUNTFULL: &str = "bind: mount table full";
const POINT_CHUNK: usize = 8;

/// A mount point (the donor's Mhead): the mount-point chan (identity
/// key + the chain's underlying member) plus its ordered union chain.
struct MountPoint {
    /// The mount-point chan — the donor's `mh->from`.  IDENTITY of the
    /// point (findmount's eqchanddq key: dev, devno, qid.path) and the
    /// underlying-directory member in one value.
    from: Chan,
    /// The union chain in 9k order (see the module header).
    chain: Vec<MountEntry>,
    /// The chain's speculative union coordinator (None for one member).
    union: Option<UnionCache>,
    /// Rank-private checkpoint mount configuration (None = legacy union).
    checkpoint: Option<CheckpointMountConfig>,
    /// The mountid of the bind that made the point: the table order.
    created: u64,
}

/// The per-process mount namespace. `devenv::EnvGroup` is shared or
/// copied independently by rfork.
pub struct Pgrp {
    points: ChunkedSlab<MountPoint, POINT_CHUNK>,
    /// Buckets of `points` indices, a power of two from MNTHASH up; empty
    /// until the first bind.
    heads: Vec<ClientSet>,
    /// The `points` whose chain has two or more members (a union).
    unions: RoaringBitmap,
    /// Chain entries across every point, and the most allowed.
    entries: usize,
    limit: usize,
    next_mountid: u64,
    /// The donor's `pg->noattach` (RFNOMNT): no mount, and `#` names only
    /// for `| d e c p`.  Inherited by every group made from this one.
    noattach: bool,
}

/// A `#`-device chan with no walked path is named by its device letter.
fn device_name(dev: usize) -> &'static [u8] {
    use crate::dat::*;
    match dev {
        DEV_ROOT => b"#/",
        DEV_CONS => b"#c",
        DEV_PROC => b"#p",
        DEV_ENV => b"#e",
        DEV_PIPE => b"#|",
        DEV_DUP => b"#d",
        DEV_SRV => b"#s",
        DEV_MNT => b"#M",
        DEV_ETHER => b"#l",
        DEV_IP => b"#I",
        DEV_CAP => "#¤".as_bytes(),
        DEV_SSL => b"#D",
        DEV_SD => b"#S",
        DEV_MESH => b"#m",
        DEV_GPU => b"#G",
        DEV_DRAW => b"#i",
        DEV_AUDIO => b"#A",
        DEV_VIRTIO_PORT => b"#P",
        DEV_VM => b"#V",
        crate::devras::DEV_RAS => b"#r",
        #[cfg(test)]
        crate::mesh::chan_vfs::test_export_device::DEV => b"#x",
        _ => b"#?",
    }
}

fn chan_name(c: &Chan) -> &[u8] {
    if c.path.is_empty() { device_name(c.dev) } else { &c.path }
}

fn is_single_instance_device(dev: usize) -> bool {
    use crate::dat::*;
    #[cfg(test)]
    if dev == crate::mesh::chan_vfs::test_export_device::DEV {
        return true;
    }
    matches!(
        dev,
        DEV_CONS
            | DEV_PROC
            | crate::devras::DEV_RAS
            | DEV_ENV
            | DEV_ETHER
            | DEV_IP
            | DEV_SRV
            | DEV_MESH
            | DEV_GPU
            | DEV_VM
            | DEV_VIRTIO_PORT
            | DEV_PIPE
            | DEV_DUP
    )
}

/// The donor's `int2flag`: nothing for no flag, else `-` and the letters.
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

/// Chan identity for mount-table matching (9k eqchanddq with skipvers:
/// dev, devno, qid.path — vers and the qid type byte are not identity).
fn same_point(a: &Chan, b: &Chan) -> bool {
    a.dev == b.dev && a.devno == b.devno && a.qid.path == b.qid.path
}

/// The hash of a point identity (`same_point`'s fields); a table of `n`
/// buckets (a power of two) uses its low bits.
fn mhash(c: &Chan) -> usize {
    let path = c.qid.path as u32 ^ (c.qid.path >> 32) as u32;
    mix32(path ^ c.devno.rotate_left(16) ^ (c.dev as u32).wrapping_mul(0x9E37_79B9)) as usize
}

/// A head table of `n` buckets holding `points`' indices.
fn heads_for(points: &ChunkedSlab<MountPoint, POINT_CHUNK>, n: usize) -> Vec<ClientSet> {
    let mut heads = Vec::with_capacity(n);
    heads.resize_with(n, ClientSet::new);
    for (i, mp) in points.iter() {
        heads[mhash(&mp.from) & (n - 1)].insert(i as u32);
    }
    heads
}

/// Whether a chain entry is the one a name stands for — the donor's
/// cunmount, `eqchan(f->to, mounted, 1) || (f->to->mchan && eqchan(f->to->
/// mchan, mounted, 1))`: the mounted chan's own identity, or the 9P
/// session the name's chan speaks over (a
/// service's posted file IS the conversation its mount was made over).
fn names_entry(
    entry: &Chan,
    named: &Chan,
    session: Option<&alloc::sync::Arc<crate::devmnt::Mnt>>,
) -> bool {
    if same_point(entry, named) {
        return true;
    }
    session.is_some_and(|s| entry.mnt_session().is_some_and(|m| alloc::sync::Arc::ptr_eq(&m, s)))
}

/// Build the chain's union coordinator: head-first priorities (the existing
/// sequential walk's precedence), soft flags from the mount bits.
fn union_for(chain: &[MountEntry]) -> Option<UnionCache> {
    if chain.len() < 2 {
        return None;
    }
    let len = chain.len();
    let layers: Vec<(u8, bool)> = chain
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let priority = (len - index).min(u8::MAX as usize) as u8;
            (priority, entry.mflag & MNT_MESH_SOFT != 0)
        })
        .collect();
    match union_factory() {
        Some(factory) => factory(&layers),
        None => None,
    }
}

/// A mount point's chans, the point's own first — what an unmount hands
/// back for the caller's closes.
fn chans_of(mp: MountPoint) -> Vec<Chan> {
    let mut out = alloc::vec![mp.from];
    out.extend(mp.chain.into_iter().map(|e| e.to));
    out
}

impl Pgrp {
    pub fn new() -> Pgrp {
        Pgrp {
            points: ChunkedSlab::new(),
            heads: Vec::new(),
            unions: RoaringBitmap::new(),
            next_mountid: 1,
            noattach: false,
            entries: 0,
            limit: MAX_NS_MOUNTS,
        }
    }

    /// A table refusing binds past `limit` entries (tests; MAX_NS_MOUNTS
    /// is too big to fill on a host).  Copies keep it.
    #[doc(hidden)]
    pub fn with_mount_limit(limit: usize) -> Pgrp {
        Pgrp { limit, ..Pgrp::new() }
    }

    /// The slab index of the point `c` stands on (findmount over MOUNTH).
    fn find(&self, c: &Chan) -> Option<usize> {
        let mask = self.heads.len().checked_sub(1)?;
        self.heads[mhash(c) & mask]
            .iter()
            .map(|i| i as usize)
            .find(|&i| self.points.get(i).is_some_and(|mp| same_point(&mp.from, c)))
    }

    fn point(&self, c: &Chan) -> Option<&MountPoint> {
        self.points.get(self.find(c)?)
    }

    fn insert_point(&mut self, mp: MountPoint) -> usize {
        let i = self.points.lowest_free();
        self.points.grow_to_cover(i);
        let hash = mhash(&mp.from);
        let placed = self.points.replace(i, mp);
        debug_assert!(matches!(placed, Ok(None)), "mount table: a grown slot is free");
        if self.heads.is_empty() {
            self.heads.resize_with(MNTHASH, ClientSet::new);
        }
        if self.points.len() > GROW_LOAD * self.heads.len() {
            self.heads = heads_for(&self.points, 2 * self.heads.len());
        } else {
            let mask = self.heads.len() - 1;
            self.heads[hash & mask].insert(i as u32);
        }
        i
    }

    fn remove_point(&mut self, i: usize) -> Option<MountPoint> {
        let mp = self.points.take(i)?;
        let mask = self.heads.len().wrapping_sub(1);
        let unlinked = self.heads.get_mut(mhash(&mp.from) & mask).is_some_and(|b| b.remove(i as u32));
        debug_assert!(unlinked, "mount table: a point is in its head bucket");
        self.unions.remove(i as u32);
        if self.heads.len() > MNTHASH && self.points.len() < self.heads.len() {
            self.heads = heads_for(&self.points, self.heads.len() / 2);
        }
        Some(mp)
    }

    /// The head table's bucket count (0 before the first bind).
    pub fn mount_buckets(&self) -> usize {
        self.heads.len()
    }

    /// Keep `unions` = the points whose chain has two or more members.
    fn track_union(&mut self, i: usize) {
        match self.points.get(i) {
            Some(mp) if mp.chain.len() >= 2 => self.unions.insert(i as u32),
            _ => self.unions.remove(i as u32),
        };
    }

    /// Every union's route cache, rebuilt (after each bind).  A point with
    /// one member never has a cache, so only `unions` is walked.
    fn rebuild_unions(&mut self) {
        let (unions, points) = (&self.unions, &mut self.points);
        for i in unions.iter() {
            if let Some(point) = points.get_mut(i as usize) {
                point.union = union_for(&point.chain);
            }
        }
    }

    /// The points' slab indices in creation order (the table order).
    fn order(&self) -> Vec<usize> {
        let mut order: Vec<(u64, usize)> = self.points.iter().map(|(i, mp)| (mp.created, i)).collect();
        order.sort_unstable();
        order.into_iter().map(|(_, i)| i).collect()
    }

    /// RFCNAMEG's fresh, empty group: it keeps this one's `noattach`, as
    /// the donor's sysrfork does (`up->pgrp->noattach = opg->noattach`).
    pub fn new_inheriting(&self) -> Pgrp {
        Pgrp { noattach: self.noattach, limit: self.limit, ..Pgrp::new() }
    }

    /// RFNOMNT is in force: `mount` and most `#` attaches are refused.
    pub fn noattach(&self) -> bool {
        self.noattach
    }

    /// `rfork(RFNOMNT)`: for this group and every group made from it.
    pub fn set_noattach(&mut self) {
        self.noattach = true;
    }

    /// Record what a mount came from, for `#p/N/ns`, on the entry the mount
    /// made: the newest entry whose mounted root is `(devno, qid_path)`.  The
    /// label lives and dies with that entry (unmount, MREPL eviction), and
    /// an RFNAMEG copy shares it.  False when no such entry is present.
    pub fn label_mount(&mut self, devno: u32, qid_path: u64, source: &[u8], spec: &[u8]) -> bool {
        let newest = self
            .points
            .iter_mut()
            .flat_map(|(_, mp)| mp.chain.iter_mut())
            .filter(|e| e.mountid != 0 && e.to.devno == devno && e.to.qid.path == qid_path)
            .max_by_key(|e| e.mountid);
        let Some(entry) = newest else { return false };
        entry.label =
            Some(Arc::new(MountLabel { source: source.to_vec(), spec: spec.to_vec() }));
        true
    }

    /// The donor's `#p/N/ns`: one `bind` or `mount` line per table entry in
    /// the order they were made (mountid; a union's underlying directory
    /// just before its first member), then `cd` with the dot's name.  The
    /// order flag is read from the entry's place around the union's anchor
    /// (its underlying directory, or the oldest member of a replaced point).
    pub fn ns_text(&self, dot: &[u8]) -> Vec<u8> {
        let mut lines: Vec<((u64, u8), Vec<u8>)> = Vec::new();
        for mp in self.order().into_iter().filter_map(|i| self.points.get(i)) {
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
                    core::cmp::Ordering::Less => MBEFORE,
                    core::cmp::Ordering::Greater => MAFTER,
                    core::cmp::Ordering::Equal => MREPL,
                };
                let key = if e.mountid == 0 { (first, 0) } else { (e.mountid, 1) };
                let flag = flag_word(order, e.mflag);
                let mut line = Vec::new();
                if e.label.is_some() || e.to.mnt_session().is_some() {
                    let (source, spec) = match e.label.as_deref() {
                        Some(l) => (l.source.as_slice(), l.spec.as_slice()),
                        None => (chan_name(&e.to), b"".as_slice()),
                    };
                    for (n, word) in [b"mount".as_slice(), &flag, source, point, spec].iter().enumerate() {
                        if n > 0 {
                            line.push(b' ');
                        }
                        line.extend_from_slice(word);
                    }
                } else {
                    for (n, word) in [b"bind".as_slice(), &flag, chan_name(&e.to), point].iter().enumerate() {
                        if n > 0 {
                            line.push(b' ');
                        }
                        line.extend_from_slice(word);
                    }
                }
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

    /// Drain mount chans at group teardown. The caller must close them
    /// outside the group lock: Tclunk can block, and a root fid can hold
    /// a server-side resource such as a rio window reference.
    pub fn take_mount_chans(&mut self) -> alloc::vec::Vec<Chan> {
        let mut out = alloc::vec::Vec::new();
        for i in self.order() {
            if let Some(m) = self.points.take(i) {
                out.push(m.from);
                out.extend(m.chain.into_iter().map(|e| e.to));
            }
        }
        self.heads.clear();
        self.unions = RoaringBitmap::new();
        self.entries = 0;
        out
    }

    /// bind/mount's table half (9k cmount, chan.c): validate the
    /// dir/file agreement, then insert per the order bits — MREPL
    /// replaces the chain; the first non-MREPL bind at a point adds the
    /// underlying directory to the chain; MBEFORE head-inserts; MAFTER
    /// appends.  Returns the new mount id.
    ///
    /// The point is found by the TARGET chan's identity (cmount's
    /// eqchan(mhead->from, old, 1) — never by path: two binds at the
    /// same path whose target walks land on different chans are two
    /// mount points, the donor's semantics).
    ///
    /// The target must already exist (the caller resolves it via namec
    /// first — Pitfall-8: MCREATE permits later creation IN the mounted
    /// directory; it never conjures the mount target).
    pub fn bind(&mut self, from: Chan, target: &Chan, flag: u32) -> Result<u64> {
        self.bind_reclaim(from, target, flag).map(|(id, _)| id).map_err(|(err, _)| err)
    }

    /// Insert a bind/mount entry while returning any evicted `MREPL` mount channels
    /// on success or the rejected `from` channel on validation failure so callers
    /// can `close_chan` outside the `Pgrp` lock.
    /// Mount option parsing path: parse checkpoint options (empty = legacy)
    /// and bind the entry atomically, attaching the validated config to the
    /// mount point.  Malformed checkpoint options are refused before any
    /// bind side effect.
    pub fn bind_with_options(
        &mut self,
        from: Chan,
        target: &Chan,
        flag: u32,
        options: &[u8],
    ) -> core::result::Result<(u64, Vec<Chan>), (&'static str, Chan)> {
        let config = match crate::union::parse_checkpoint_mount_options(options) {
            Ok(config) => config,
            Err(_) => return Err(("mount: bad checkpoint mount options", from)),
        };
        let (id, evicted) = self.bind_reclaim(from, target, flag)?;
        if let Some(config) = config {
            if let Some(i) = self.find(target) {
                if let Some(mp) = self.points.get_mut(i) {
                    mp.checkpoint = Some(config);
                }
            }
        }
        Ok((id, evicted))
    }

    /// Attach or clear the rank-private checkpoint mount configuration on an
    /// existing mount point.  Invalid configuration is refused cleanly.
    pub fn set_checkpoint_config(
        &mut self,
        target: &Chan,
        config: Option<CheckpointMountConfig>,
    ) -> Result<()> {
        if let Some(config) = config {
            config.validate().map_err(|_| "mount: invalid checkpoint configuration")?;
        }
        let Some(i) = self.find(target) else {
            return Err("mount: not a mount point");
        };
        let Some(mp) = self.points.get_mut(i) else {
            return Err("mount: not a mount point");
        };
        mp.checkpoint = config;
        Ok(())
    }

    /// The checkpoint mount configuration at `c`, if any.
    pub fn checkpoint_config(&self, c: &Chan) -> Option<CheckpointMountConfig> {
        self.point(c).and_then(|mp| mp.checkpoint)
    }

    /// Atomic snapshot of a mount point's chain, optional union route cache
    /// and optional checkpoint configuration.  Used by the checkpoint-aware
    /// namec walk/create paths without adding a new lock scope.
    pub fn checkpoint_snapshot(
        &self,
        c: &Chan,
    ) -> Option<(Vec<MountEntry>, Option<UnionCache>, Option<CheckpointMountConfig>)> {
        let point = self.point(c)?;
        let chain = point
            .chain
            .iter()
            .map(|e| MountEntry { to: e.to.dup(), mflag: e.mflag, mountid: e.mountid, label: None })
            .collect();
        Some((chain, point.union.clone(), point.checkpoint))
    }

    pub fn bind_reclaim(
        &mut self,
        from: Chan,
        target: &Chan,
        flag: u32,
    ) -> core::result::Result<(u64, Vec<Chan>), (&'static str, Chan)> {
        if crate::namec::legacy_refused(&from) {
            return Err(("bind: permission denied: RFNOLEGACY", from));
        }
        let order = flag & MORDER;
        let from_dir = from.qid.typ & QTDIR != 0;
        let target_dir = target.qid.typ & QTDIR != 0;
        if from_dir != target_dir {
            return Err(("bind: mount dir/file mismatch", from));
        }
        if !target_dir && order != MREPL {
            return Err(("bind: union mount of a non-directory", from));
        }
        if !matches!(order, MREPL | MBEFORE | MAFTER) {
            return Err(("bind: bad order bits", from));
        }
        let held = self.point(target).map_or(0, |mp| mp.chain.len());
        let after = self.entries - held
            + match order {
                MREPL => 1,
                _ if held > 0 => held + 1,
                _ => 2,
            };
        if after > self.limit {
            return Err((EMOUNTFULL, from));
        }
        self.entries = after;
        let id = self.next_mountid;
        self.next_mountid += 1;
        let entry = MountEntry {
            to: from,
            mflag: flag & (MCREATE | MNT_MESH_SOFT),
            mountid: id,
            label: None,
        };
        let mut evicted = Vec::new();
        let touched = match self.find(target).and_then(|i| Some((i, self.points.get_mut(i)?))) {
            Some((i, mp)) => {
                match order {
                    MREPL => {
                        // cmount: mountfree the whole chain; the underlying
                        // directory is NOT carried (a replaced point shadows
                        // everything, including the dir it was bound over).
                        let created = mp.created;
                        let replaced = MountPoint {
                            from: target.dup(),
                            chain: alloc::vec![entry],
                            union: None,
                            checkpoint: None,
                            created,
                        };
                        let old = core::mem::replace(mp, replaced);
                        evicted.push(old.from);
                        evicted.extend(old.chain.into_iter().map(|e| e.to));
                    }
                    // Head insertion (latest MBEFORE resolves first).
                    MBEFORE => mp.chain.insert(0, entry),
                    _ => mp.chain.push(entry),
                }
                i
            }
            None => {
                // A first non-MREPL bind: the underlying directory joins the
                // union (cmount's newmount(mhead, old, 0, 0)).
                let underlying = || MountEntry { to: target.dup(), mflag: 0, mountid: 0, label: None };
                let chain = match order {
                    MREPL => alloc::vec![entry],
                    MBEFORE => alloc::vec![entry, underlying()],
                    _ => alloc::vec![underlying(), entry],
                };
                self.insert_point(MountPoint {
                    from: target.dup(),
                    chain,
                    union: None,
                    checkpoint: None,
                    created: id,
                })
            }
        };
        self.track_union(touched);
        self.rebuild_unions();
        Ok((id, evicted))
    }

    /// unmount(name, old) (9k cunmount): `from` None removes the whole
    /// mount point; Some(chan) removes the one chain entry the name
    /// stands for — its chan's identity, or the 9P session `session`
    /// (the donor's `f->to->mchan`: a mount is named by the file its
    /// service was posted at, whose chan is the server conversation
    /// itself).  Errors when nothing is mounted at the target or the
    /// named entry is not in the union.
    ///
    /// The mount's chans leave the table here and are RETURNED: the
    /// caller close-dispatches each outside the group lock (the donor's
    /// mountfree — a mount's Tclunk blocks, which that lock never
    /// spans).  The point's own chan is among them when the point goes.
    pub fn unmount(
        &mut self,
        target: &Chan,
        from: Option<&Chan>,
        session: Option<&alloc::sync::Arc<crate::devmnt::Mnt>>,
    ) -> Result<Vec<Chan>> {
        let not_a_point = "unmount: not a mount point";
        let Some(i) = self.find(target) else {
            return Err(not_a_point);
        };
        match from {
            None => {
                let mp = self.remove_point(i).ok_or(not_a_point)?;
                self.entries -= mp.chain.len();
                Ok(chans_of(mp))
            }
            Some(c) => {
                let Some(mp) = self.points.get_mut(i) else { return Err(not_a_point) };
                // The underlying-directory chain entry (mountid 0) is not
                // removable by name — cunmount removes mounted chans.
                let Some(j) =
                    mp.chain.iter().position(|e| e.mountid != 0 && names_entry(&e.to, c, session))
                else {
                    return Err("unmount: name not in union");
                };
                let entry = mp.chain.remove(j);
                self.entries -= 1;
                if !mp.chain.is_empty() {
                    mp.union = union_for(&mp.chain);
                    self.track_union(i);
                    return Ok(alloc::vec![entry.to]);
                }
                let mut removed = self.remove_point(i).map(chans_of).unwrap_or_default();
                removed.insert(0, entry.to);
                Ok(removed)
            }
        }
    }

    /// pgrpcpy (9k pgrp.c): a deep copy of every mount point and chain
    /// entry — the RFNAMEG child starts with the parent's mounts and
    /// diverges from there.  (The donor preserves mountid allocation order
    /// across the copy; chain ORDER here is positional, so a field-wise
    /// copy preserves the semantics — ids carry forward and the counter
    /// continues from the parent's next.)
    pub fn deep_copy(&self) -> Pgrp {
        let mut points = match self.points.copy_capacity() {
            0 => ChunkedSlab::new(),
            n => ChunkedSlab::with_capacity(n),
        };
        let copied = self.points.copy_into(&mut points, |mp| MountPoint {
            from: mp.from.dup(),
            chain: mp
                .chain
                .iter()
                .map(|e| MountEntry {
                    to: e.to.dup(),
                    mflag: e.mflag,
                    mountid: e.mountid,
                    label: e.label.clone(),
                })
                .collect(),
            // The child starts without the route cache; the next bind
            // rebuilds it, and the sequential walk is the fallback.
            union: None,
            checkpoint: mp.checkpoint,
            created: mp.created,
        });
        debug_assert!(copied, "mount table: a fresh copy is sized to the source");
        Pgrp {
            points,
            heads: self.heads.clone(),
            unions: self.unions.clone(),
            next_mountid: self.next_mountid,
            noattach: self.noattach,
            entries: self.entries,
            limit: self.limit,
        }
    }

    /// namec's mount consult: the ordered union chain at a walked chan,
    /// if that chan is a mount point (findmount by identity — never by
    /// path; see the module header).
    pub fn chain_at(&self, c: &Chan) -> Option<&[MountEntry]> {
        self.point(c).map(|m| m.chain.as_slice())
    }

    /// A COPY of the union chain at `c` (the snapshot discipline):
    /// namec consults the mount table under the pgrp lock, drops the lock,
    /// then walks — the lock is never held across a device walk that can
    /// RPC (a devmnt Twalk blocks mid-syscall; a 9P server proc sharing
    /// this pgrp that takes the lock while serving would deadlock the
    /// system).  Chan copies ride dup() (the pipe open-end reference
    /// rule), deep_copy's shape.
    pub fn chain_snapshot(&self, c: &Chan) -> Option<Vec<MountEntry>> {
        self.chain_at(c).map(|chain| {
            chain
                .iter()
                .map(|e| MountEntry { to: e.to.dup(), mflag: e.mflag, mountid: e.mountid, label: None })
                .collect()
        })
    }

    /// The chain and its union coordinator as one snapshot: the caller walks
    /// the coordinator's winning member without holding the group lock.
    pub fn union_snapshot(&self, c: &Chan) -> Option<(Vec<MountEntry>, UnionCache)> {
        let point = self.point(c)?;
        let union = point.union.clone()?;
        let chain = point
            .chain
            .iter()
            .map(|e| MountEntry { to: e.to.dup(), mflag: e.mflag, mountid: e.mountid, label: None })
            .collect();
        Some((chain, union))
    }

    /// Exact replay metadata for `#p/<pid>/snap`: one record per real
    /// mount (skipping implicit `mountid == 0` underlying directories),
    /// in ascending mount-id order, with the union order bits derived from
    /// chain position around the point's anchor exactly as `ns_text`.
    pub fn detailed_mount_snapshot(&self) -> Vec<DetailedMountRecord> {
        let mut out = Vec::new();
        for mp in self.order().into_iter().filter_map(|i| self.points.get(i)) {
            let first = mp.chain.iter().map(|e| e.mountid).filter(|&id| id != 0).min().unwrap_or(0);
            let anchor = mp
                .chain
                .iter()
                .position(|e| e.mountid == 0)
                .or_else(|| mp.chain.iter().position(|e| e.mountid == first))
                .unwrap_or(0);
            let point = if mp.from.path.is_empty() { b"/".as_slice() } else { &mp.from.path };
            for (i, entry) in mp.chain.iter().enumerate() {
                if entry.mountid == 0 {
                    continue;
                }
                let order = match i.cmp(&anchor) {
                    core::cmp::Ordering::Less => MBEFORE,
                    core::cmp::Ordering::Greater => MAFTER,
                    core::cmp::Ordering::Equal => MREPL,
                };
                let flags = ((order as u16) & 0x3)
                    | ((entry.mflag as u16) & ((MCREATE | MCACHE | MNT_MESH_SOFT) as u16));
                let (kind, spec) = if entry.label.is_some() || entry.to.mnt_session().is_some() {
                    let spec = match entry.label.as_deref() {
                        Some(label) if !label.source.is_empty() => label.source.clone(),
                        Some(label) if !label.spec.is_empty() => label.spec.clone(),
                        _ => chan_name(&entry.to).to_vec(),
                    };
                    (MountRecordKind::Remote9p, spec)
                } else if entry.to.dev == crate::dat::DEV_SD {
                    let spec = if entry.to.path.starts_with(b"#S") {
                        entry.to.path.clone()
                    } else {
                        b"#S".to_vec()
                    };
                    (MountRecordKind::DevAttach, spec)
                } else if is_single_instance_device(entry.to.dev) {
                    (MountRecordKind::DevAttach, device_name(entry.to.dev).to_vec())
                } else {
                    (MountRecordKind::LocalBind, entry.to.path.clone())
                };
                let aname =
                    entry.label.as_deref().map(|label| label.spec.clone()).unwrap_or_default();
                out.push(DetailedMountRecord {
                    mount_id: entry.mountid,
                    flags,
                    kind,
                    spec,
                    aname,
                    mount_point: point.to_vec(),
                    labeled: entry.label.is_some(),
                });
            }
        }
        out.sort_by_key(|r| r.mount_id);
        out
    }

    /// A read-only snapshot of the whole mount table for `#p/<pid>/snap`:
    /// one `(spec, mount_point)` pair per chain entry, in table order.
    /// The spec is the mounted chan's walked path (the canonical server
    /// path) and the mount point is the point chan's; the root's empty
    /// path is reported as `/` so the snapshot encoder never sees an
    /// empty string.
    pub fn mount_snapshot(&self) -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut out = Vec::new();
        for mp in self.order().into_iter().filter_map(|i| self.points.get(i)) {
            let point =
                if mp.from.path.is_empty() { b"/".to_vec() } else { mp.from.path.clone() };
            for entry in &mp.chain {
                let spec = if entry.to.path.is_empty() {
                    point.clone()
                } else {
                    entry.to.path.clone()
                };
                out.push((spec, point.clone()));
            }
        }
        out
    }
}

impl Default for Pgrp {
    fn default() -> Pgrp {
        Pgrp::new()
    }
}
