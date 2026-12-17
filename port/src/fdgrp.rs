//! fdgrp — the per-process-group fd table (the RFFDG/RFCFDG
//! semantics; the donor's Fgrp, 9k pgrp.c dupfgrp/closefgrp).
//!
//! The fd table is a growable chunked slab of chan slots behind the mcslock
//! idiom (`Arc<Lock<FdGroup>>` on the Proc — the pgrp/env_group field
//! shape), sized as Harvey's Fgrp is (portdat.h, sysfile.c growfd, pgrp.c
//! dupfgrp): a fresh table holds DELTAFD slots, it grows DELTAFD at a time
//! up to a hard limit, the lowest free fd is allocated, and an RFFDG copy
//! holds only the chunks through the parent's highest open fd.  Growth
//! never moves a live chan (each chunk is its own heap block,
//! `ds::slab::chunked`), and the kernel's install paths allocate a needed
//! chunk OUTSIDE the group lock: under it they read the growth plan, drop
//! it, build a `ChunkReserve`, and retake it to install (the free functions
//! `install_lowest`, `install_pair`, `install_at` and `copy_of`).
//!
//! rfork's fd-group semantics follow fork(2) + 9k sysproc.c (the donor
//! governs):
//!
//!   - NEITHER RFFDG nor RFCFDG: the child SHARES the parent's table
//!     (the Arc clone — a child's close is visible to the parent).
//!   - RFFDG: the child gets a fresh table COPIED slot-by-slot
//!     (dupfgrp — pipe chans clone their Arc, so both tables' pipe fds
//!     reference the SAME shared queue; slot identity is distinct).
//!   - RFCFDG: the child gets a fresh EMPTY table (dupfgrp(nil)).
//!
//! (fork(2):
//! "RFFDG: the invoker's file descriptor table is COPIED; otherwise the
//! two processes share a single table."  libc fork() =
//! rfork(RFPROC|RFFDG|RFREND) = COPY, which is exactly what
//! connectembed's dup/close choreography requires.)
//!
//! The table is a family's threads' one, so no slot may stand empty
//! while an fd lives in it: a sibling's open or pipe would take it.  An
//! op on an open fd — a read, a write, a stat, a wstat, a seek — rides a
//! transient OP-REFERENCE (`op_ref`/`op_done`: the donor's fdtochan
//! incref + fgrp unlock) and the slot KEEPS its chan; a blocking pipe
//! op never holds the group lock, so a sibling's op on the same fd
//! neither finds it closed nor deadlocks behind it.  A pipe's pair is
//! found and filled in one visit (`install_pair`).  `take`/`store`
//! remain for close, and for fversion and mount, the two syscalls that
//! transform a chan: there a slot IS empty for the op's duration, the
//! one window a shared table still has (`store` hands an occupant
//! back).  `ref_clone` is the reference-creating dup (the pipe end's
//! open count bumps — dat.rs's dup rule); the rest are move semantics
//! and never touch open counts.

extern crate alloc;

use alloc::vec::Vec;

use ds::slab::chunked::{ChunkReserve, ChunkedSlab};

use crate::dat::Chan;
use crate::mcslock::{Lock, LockNode};

/// Device open bumps taken under the fd-group spin lock (`Chan::dup`, an
/// fd op's hold) for a device whose own lock may be held across long or
/// sleeping work.  The device applies them at its next acquire, before
/// any close it runs.
pub(crate) struct RefQueue(Lock<Vec<u64>>);

impl RefQueue {
    pub(crate) const fn new(name: &'static str) -> RefQueue {
        RefQueue(Lock::new(name, Vec::new()))
    }

    pub(crate) fn push(&self, path: u64) {
        self.0.lock(&LockNode::new()).push(path);
    }

    /// Drained in place: the queue keeps its capacity, so the pushes stop
    /// allocating under the fd-group lock once it has grown.
    pub(crate) fn apply(&self, mut f: impl FnMut(u64)) {
        let node = LockNode::new();
        for path in self.0.lock(&node).drain(..) {
            f(path);
        }
    }
}

/// The growth step and a fresh table's size (Harvey portdat.h DELTAFD).
pub const DELTAFD: usize = 20;

/// The hard limit: fds 0..FD_LIMIT.  Harvey's growfd stops at 5000
/// ("unbounded allocation is unwise"); r9 stops at the migration snapshot's
/// fd-record cap so every table can be snapshotted, which also keeps the
/// occupied set one Roaring array container.
pub const FD_LIMIT: usize = crate::migration_wire::MAX_SNAP_FDS as usize;

type Slots = ChunkedSlab<Chan, DELTAFD>;
type Reserve = ChunkReserve<Chan, DELTAFD>;

/// The fd group: chan slots in DELTAFD-slot heap chunks (None = free) for
/// fds `0..LIMIT`.  Chunks are built in place on the heap: an inline
/// `[Option<Chan>; 32]` once materialized ~5.7 KB on the kernel stack in
/// Proc::new and overflowed a 16 KiB kstack.
pub struct FdGroup<const LIMIT: usize = FD_LIMIT> {
    slots: Slots,
}

impl<const LIMIT: usize> FdGroup<LIMIT> {
    /// A fresh, empty table of DELTAFD slots (the RFCFDG arm; Proc
    /// construction; Harvey dupfgrp(nil)).
    pub fn new() -> FdGroup<LIMIT> {
        FdGroup { slots: Slots::with_capacity(DELTAFD) }
    }

    /// The slots allocated (Harvey's nfd): whole DELTAFD chunks.
    pub fn capacity(&self) -> usize {
        self.slots.capacity()
    }

    /// The highest open fd (Harvey's maxfd); None for an empty table.
    pub fn maxfd(&self) -> Option<u64> {
        self.slots.max_index().map(|fd| fd as u64)
    }

    /// Whether any open slot carries a legacy-gateway chan (D-10's
    /// inheritance refusal).
    pub fn any_untrusted(&self) -> bool {
        self.slots.iter().any(|(_, c)| c.untrusted_wire)
    }

    /// The chan at `fd` (borrowed; None for out-of-range/closed).
    pub fn get(&self, fd: u64) -> Option<&Chan> {
        self.slots.get(usize::try_from(fd).ok()?)
    }

    /// Take the chan OUT of its slot (move semantics: close's pop, and
    /// fversion's and mount's checkout).  None for out-of-range/closed.
    pub fn take(&mut self, fd: u64) -> Option<Chan> {
        self.slots.take(usize::try_from(fd).ok()?)
    }

    /// Put a chan at `fd` (fversion's and mount's return half; a table
    /// filled in place).  Returns the EVICTED chan if the slot was
    /// meanwhile occupied: a sibling thread's open or dup landed in it
    /// while it stood empty — the CALLER close-dispatches the evictee,
    /// after the lock, and says so.  An fd past the capacity grows the
    /// table here, allocating (a write-back's slot is always allocated;
    /// installs under a shared lock use `install_at`); one at or past
    /// LIMIT drops `c` and returns None.
    pub fn store(&mut self, fd: u64, c: Chan) -> Option<Chan> {
        let fd = usize::try_from(fd).ok().filter(|&fd| fd < LIMIT)?;
        self.slots.grow_to_cover(fd);
        self.slots.replace(fd, c).ok().flatten()
    }

    /// The donor sysexec close-on-exec sweep's table half: take every
    /// cexec-marked chan OUT of its slot (the `fdclose(i, CCEXEC)`
    /// loop's per-fd arm — flag-matched closes only).  The CALLER
    /// close-dispatches the returned chans — never under the group lock
    /// (the leaf-lock rule).
    pub fn take_cexec(&mut self) -> Vec<Chan> {
        self.slots.take_where(|c| c.cexec)
    }

    /// A REFERENCE clone of the chan at `fd` (Chan::dup — bumps an open
    /// pipe end's count; the donor's fdtochan incref).  sys_dup,
    /// rfork's fd copy and devsrv's store ride this.
    pub fn ref_clone(&self, fd: u64) -> Option<Chan> {
        self.get(fd).map(|c| c.dup())
    }

    /// Leave the slot occupied while an operation runs outside the group
    /// lock. The clone shares fid and ORCLOSE references without counting
    /// as a new device open, so siblings can still use the same fd.  The
    /// op also holds a device open reference (`Chan::hold_op_open`) until
    /// `op_done`, so a sibling's close cannot run the device close under
    /// it.
    pub fn op_ref(&self, fd: u64) -> Option<Chan> {
        self.get(fd).map(|c| {
            let mut op = c.op_clone();
            op.offset = op.shared_offset();
            op.op_base = op.offset;
            op.hold_op_open();
            op
        })
    }

    /// `op_finish`, then the device release; for a caller whose group
    /// lock is not a kernel lock.
    pub fn op_done(&mut self, fd: u64, c: Chan) {
        self.op_finish(fd, c).release_op_open();
    }

    /// Store the offset into the shared cell only if the op moved it (an
    /// explicit-offset pread must not clobber a sibling's advance), mirror
    /// it into the slot if occupied, then release the operation reference.
    /// The release can trigger Tclunk or local removal under the caller's
    /// fd-group lock if the descriptor closed mid-op.  The caller drops
    /// the returned chan's device reference (`Chan::release_op_open`)
    /// after the lock: the last one runs the device close.
    pub fn op_finish(&mut self, fd: u64, c: Chan) -> Chan {
        if c.offset != c.op_base {
            c.shared_off.store(c.offset, core::sync::atomic::Ordering::Relaxed);
        }
        if let Some(slot) = usize::try_from(fd).ok().and_then(|fd| self.slots.get_mut(fd)) {
            slot.offset = slot.shared_offset();
            slot.op_base = slot.offset;
        }
        c.drop_op_ref();
        c
    }

    /// The lowest free fd below LIMIT (Harvey findfreefd(f, 0)); it may be
    /// past the capacity, where an install grows the table.
    pub fn lowest_free(&self) -> Option<usize> {
        Some(self.slots.lowest_free()).filter(|&fd| fd < LIMIT)
    }

    /// The two lowest free fds below LIMIT (Harvey newfd2).
    pub fn free_pair(&self) -> Option<(usize, usize)> {
        let first = self.lowest_free()?;
        let second = self.slots.lowest_free_from(first + 1);
        (second < LIMIT).then_some((first, second))
    }

    /// Install `c` at the lowest free slot, growing here (allocating) when
    /// that slot is past the capacity; None when every fd below LIMIT is
    /// open (the caller names the error: "open: no free fd" etc. — loud,
    /// never a silent -1).  Kernel callers use `install_lowest`.
    pub fn alloc_lowest(&mut self, c: Chan) -> Option<u64> {
        let fd = self.lowest_free()?;
        self.slots.grow_to_cover(fd);
        self.slots.replace(fd, c).ok()?;
        Some(fd as u64)
    }

    /// sys_pipe's pair (donor newfd2): the two lowest free slots found
    /// AND filled in the one visit, under the caller's one lock.  The
    /// table is shared by a family's threads, so a slot found under one
    /// lock and filled under another is a free slot to a sibling's
    /// open or dup in between — that chan was then replaced here without
    /// being closed, and its fd named a pipe end.  Both slots or
    /// neither: with fewer than two free fds below LIMIT nothing is
    /// installed.  The chans arrive in the caller's two `Option`s and are
    /// taken from them as they are installed; refused, each `Option`
    /// still holds its chan for the caller to close after the lock.
    /// Grows here (allocating) when the pair is past the capacity; kernel
    /// callers use the free function `install_pair`.
    pub fn install_pair(
        &mut self,
        c0: &mut Option<Chan>,
        c1: &mut Option<Chan>,
    ) -> Option<(usize, usize)> {
        let (a, b) = self.free_pair()?;
        self.slots.grow_to_cover(b);
        self.fill_pair(a, b, c0, c1)
    }

    /// Fill a free pair the capacity covers; the caller found it free.
    fn fill_pair(
        &mut self,
        a: usize,
        b: usize,
        c0: &mut Option<Chan>,
        c1: &mut Option<Chan>,
    ) -> Option<(usize, usize)> {
        if b >= self.slots.capacity() || self.slots.contains(a) || self.slots.contains(b) {
            return None;
        }
        for (fd, end) in [(a, c0), (b, c1)] {
            if let Some(c) = end.take() {
                *end = self.slots.replace(fd, c).err();
            }
        }
        Some((a, b))
    }

    /// The RFFDG arm (donor dupfgrp): a fresh table holding the chunks
    /// through this one's highest open fd (at least DELTAFD slots), each
    /// occupied slot dup'd (pipe chans clone their Arc — BOTH tables' pipe
    /// fds reference the SAME shared queue; slot identity is distinct).
    /// Allocates here; kernel callers holding the source's lock use
    /// `copy_of`.
    pub fn deep_copy(&self) -> FdGroup<LIMIT> {
        let mut to = FdGroup { slots: Slots::with_capacity(self.copy_capacity()) };
        self.slots.copy_into(&mut to.slots, Chan::dup);
        to
    }

    /// A copy's size: Harvey dupfgrp's maxfd+1 rounded up to DELTAFD.
    fn copy_capacity(&self) -> usize {
        self.slots.copy_capacity().max(DELTAFD)
    }

    /// The open slots as (fd, mode) pairs (devdup's directory listing).
    pub fn list_open(&self) -> Vec<(u64, u32)> {
        self.slots.iter().map(|(fd, c)| (fd as u64, c.mode)).collect()
    }

    /// The donor pexit closefgrp's table half: take
    /// EVERY occupied slot (leaving Nones) and return the chans in slot
    /// order; the group is left empty and reusable.  exit_tail drains the
    /// dying proc's group this way and close-dispatches each chan AFTER
    /// the group lock drops (never under it — the fdgrp leaf-lock rule).
    pub fn drain_all(&mut self) -> Vec<Chan> {
        self.slots.take_all()
    }
}

impl<const LIMIT: usize> Default for FdGroup<LIMIT> {
    fn default() -> FdGroup<LIMIT> {
        FdGroup::new()
    }
}

/// Run `act` under the group lock with the table covering the fd `target`
/// names (None: the op is refused and nothing grows).  A chunk the table
/// lacks is allocated with the lock DROPPED; the lock is then retaken and
/// the target asked again (a sibling may have moved it), and the chunk
/// moves in as a box — no live chan moves.  Whatever the growth did not
/// use, and a retired chunk directory, are freed after the lock.
fn with_room<const LIMIT: usize, R>(
    group: &Lock<FdGroup<LIMIT>>,
    target: impl Fn(&FdGroup<LIMIT>) -> Option<usize>,
    act: impl FnOnce(&mut FdGroup<LIMIT>, Option<usize>) -> R,
) -> R {
    let mut reserve = Reserve::new();
    loop {
        let node = LockNode::new();
        let mut g = group.lock(&node);
        let top = target(&g);
        if let Some(top) = top
            && !g.slots.grow_from(&mut reserve, top)
        {
            let plan = g.slots.plan_to_cover(top);
            drop(g);
            reserve = plan.map_or_else(Reserve::new, Reserve::for_plan);
            continue;
        }
        let out = act(&mut g, top);
        drop(g);
        return out;
    }
}

/// Install the chan in `c` at the lowest free fd (Harvey newfd), growing
/// outside the lock; with every fd below LIMIT open, None, and `c` still
/// holds the chan for the caller to close.
pub fn install_lowest<const LIMIT: usize>(group: &Lock<FdGroup<LIMIT>>, c: &mut Option<Chan>) -> Option<u64> {
    with_room(group, FdGroup::lowest_free, |g, top| {
        let fd = top?;
        *c = g.slots.replace(fd, c.take()?).err();
        c.is_none().then_some(fd as u64)
    })
}

/// sys_pipe's pair (Harvey newfd2): the two lowest free fds filled under
/// one lock hold, growing outside the lock.  The chans are taken from the
/// `Option`s as they are installed; refused, each still holds its chan.
pub fn install_pair<const LIMIT: usize>(
    group: &Lock<FdGroup<LIMIT>>,
    c0: &mut Option<Chan>,
    c1: &mut Option<Chan>,
) -> Option<(usize, usize)> {
    with_room(
        group,
        |g| g.free_pair().map(|(_, b)| b),
        |g, _| {
            let (a, b) = g.free_pair()?;
            g.fill_pair(a, b, c0, c1)
        },
    )
}

/// sys_dup's onto-arm (Harvey sysdup with growfd): install the chan in `c`
/// at `fd`, growing outside the lock, and return the evicted occupant for
/// the caller to close.  As growfd, the target must lie below the capacity
/// plus one DELTAFD step (one chunk at most per dup) and below LIMIT;
/// otherwise None, the table is unchanged and the chan stays in `c`.
pub fn install_at<const LIMIT: usize>(
    group: &Lock<FdGroup<LIMIT>>,
    fd: u64,
    c: &mut Option<Chan>,
) -> Option<Option<Chan>> {
    let fd = usize::try_from(fd).ok().filter(|&fd| fd < LIMIT);
    let target = |g: &FdGroup<LIMIT>| fd.filter(|&fd| fd < g.capacity() + DELTAFD);
    with_room(group, target, |g, top| {
        let fd = top?;
        match g.slots.replace(fd, c.take()?) {
            Ok(evicted) => Some(evicted),
            Err(back) => {
                *c = Some(back);
                None
            }
        }
    })
}

/// The RFFDG copy (Harvey dupfgrp) of a locked group: sized to the
/// source's highest open fd and allocated with the lock dropped, then
/// filled (each chan dup'd) under it; a source that grew meanwhile is
/// sized again.
pub fn copy_of<const LIMIT: usize>(group: &Lock<FdGroup<LIMIT>>) -> FdGroup<LIMIT> {
    let mut want = {
        let node = LockNode::new();
        group.lock(&node).copy_capacity()
    };
    loop {
        let mut to = FdGroup { slots: Slots::with_capacity(want) };
        let node = LockNode::new();
        let g = group.lock(&node);
        if g.slots.copy_into(&mut to.slots, Chan::dup) {
            drop(g);
            return to;
        }
        want = g.copy_capacity();
        drop(g);
    }
}
