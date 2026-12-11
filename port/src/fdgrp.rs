//! fdgrp — the per-process-group fd table (the RFFDG/RFCFDG
//! semantics; the donor's Fgrp, 9k pgrp.c dupfgrp/closefgrp).
//!
//! The fd table is a fixed array of chan slots behind the mcslock idiom
//! (`Arc<Lock<FdGroup>>` on the Proc — the pgrp/env_group field shape).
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

use crate::dat::Chan;

/// The fd group: N chan slots (None = free), HEAP-BACKED by a Vec — an
/// inline `[Option<Chan>; 32]` materialized ~5.7 KB on the kernel stack
/// inside Proc::new (the rfork → new_user_proc →
/// Proc::new chain on a 16 KiB kstack overflowed into the proc's
/// root-table page below it — the live stack then read as UART-register
/// garbage mid-print; a Vec's buffer is heap from the start).
pub struct FdGroup<const N: usize> {
    pub fds: Vec<Option<Chan>>,
}

impl<const N: usize> FdGroup<N> {
    /// A fresh, empty table (the RFCFDG arm; Proc construction).  The
    /// slot array is heap-allocated and filled in place (never a giant
    /// stack temporary — see the type's doc comment).
    pub fn new() -> FdGroup<N> {
        let mut fds = Vec::with_capacity(N);
        fds.resize_with(N, || None);
        FdGroup { fds }
    }

    /// Whether any open slot carries a legacy-gateway chan (D-10's
    /// inheritance refusal).
    pub fn any_untrusted(&self) -> bool {
        self.fds.iter().flatten().any(|c| c.untrusted_wire)
    }

    /// The chan at `fd` (borrowed; None for out-of-range/closed).
    pub fn get(&self, fd: u64) -> Option<&Chan> {
        self.fds.get(fd as usize)?.as_ref()
    }

    /// Take the chan OUT of its slot (move semantics: close's pop, and
    /// fversion's and mount's checkout).  None for out-of-range/closed.
    pub fn take(&mut self, fd: u64) -> Option<Chan> {
        self.fds.get_mut(fd as usize)?.take()
    }

    /// Put a checked-out chan BACK (fversion's and mount's return
    /// half).  Returns the EVICTED chan if the slot was meanwhile
    /// occupied: a sibling thread's open or dup landed in it while it
    /// stood empty — the CALLER close-dispatches the evictee, after the
    /// lock, and says so.
    pub fn store(&mut self, fd: u64, c: Chan) -> Option<Chan> {
        self.fds.get_mut(fd as usize)?.replace(c)
    }

    /// The donor sysexec close-on-exec sweep's table half: take every
    /// cexec-marked chan OUT of its slot (the `fdclose(i, CCEXEC)`
    /// loop's per-fd arm — flag-matched closes only).  The CALLER
    /// close-dispatches the returned chans — never under the group lock
    /// (the leaf-lock rule).
    pub fn take_cexec(&mut self) -> Vec<Chan> {
        let mut out = Vec::new();
        for slot in self.fds.iter_mut() {
            let marked = matches!(slot.as_ref(), Some(c) if c.cexec);
            if marked {
                if let Some(c) = slot.take() {
                    out.push(c);
                }
            }
        }
        out
    }

    /// A REFERENCE clone of the chan at `fd` (Chan::dup — bumps an open
    /// pipe end's count; the donor's fdtochan incref).  sys_dup,
    /// rfork's fd copy and devsrv's store ride this.
    pub fn ref_clone(&self, fd: u64) -> Option<Chan> {
        self.get(fd).map(|c| c.dup())
    }

    /// The transient op-reference pair for the syscalls that operate on
    /// an open fd (pread/pwrite, fstat/fwstat/seek — the donor's
    /// fdtochan incref + fgrp-unlock): the slot KEEPS its chan the whole
    /// time and the op rides a clone with NO open-count effects
    /// (Chan::op_clone — not an open).  The take/store pattern emptied
    /// the slot for the op's duration, so a shared-group sibling's
    /// concurrent op on the SAME fd saw a closed fd ("pwrite: bad fd")
    /// — the libthread shape (aan's blocked reader + writer procs ride
    /// one netfd) is exactly that interleave — and, the table a family's
    /// threads' one (plan 09-08), a sibling's pipe took the empty slot
    /// (plan 09-13: fstat, fwstat and seek still checked their chan out).
    pub fn op_ref(&self, fd: u64) -> Option<Chan> {
        self.get(fd).map(|c| c.op_clone())
    }

    /// The op-ref's return half: merge the (possibly advanced) streaming
    /// offset back into the slot when it's still occupied; a slot
    /// emptied mid-op (a close raced us — its close-dispatch already
    /// ran) just releases the clone.  The release runs devmnt's
    /// clunk_if_last (the donor's decref-fires-the-check shape) via
    /// Chan::drop_op_ref.
    pub fn op_done(&mut self, fd: u64, c: Chan) {
        if let Some(slot) = self.fds.get_mut(fd as usize).and_then(|s| s.as_mut()) {
            slot.offset = c.offset;
        }
        c.drop_op_ref();
    }

    /// Install `c` at the lowest free slot; None when the table is full
    /// (the caller names the error: "open: no free fd" etc. — loud,
    /// never a silent -1).
    pub fn alloc_lowest(&mut self, c: Chan) -> Option<u64> {
        let slot = self.fds.iter().position(|s| s.is_none())?;
        self.fds[slot] = Some(c);
        Some(slot as u64)
    }

    /// sys_pipe's pair (donor newfd2): the two lowest free slots found
    /// AND filled in the one visit, under the caller's one lock.  The
    /// table is shared by a family's threads, so a slot found under one
    /// lock and filled under another is a free slot to a sibling's
    /// open or dup in between — that chan was then replaced here without
    /// being closed, and its fd named a pipe end.  Both slots or
    /// neither: with fewer than two free slots nothing is installed (a
    /// one-slot table fails the pipe without consuming an fd).  The
    /// chans arrive in the caller's two `Option`s and are taken from
    /// them as they are installed; refused, each `Option` still holds
    /// its chan for the caller to close after the lock.
    pub fn install_pair(
        &mut self,
        c0: &mut Option<Chan>,
        c1: &mut Option<Chan>,
    ) -> Option<(usize, usize)> {
        let first = self.fds.iter().position(|s| s.is_none());
        let second = match first {
            Some(first) => {
                self.fds[first + 1..].iter().position(|s| s.is_none()).map(|s| s + first + 1)
            }
            None => None,
        };
        match (first, second) {
            (Some(a), Some(b)) => {
                self.fds[a] = c0.take();
                self.fds[b] = c1.take();
                Some((a, b))
            }
            _ => None,
        }
    }

    /// The RFFDG arm (donor dupfgrp): a fresh table, each occupied slot
    /// dup'd (pipe chans clone their Arc — BOTH tables' pipe fds
    /// reference the SAME shared queue; slot identity is distinct).
    pub fn deep_copy(&self) -> FdGroup<N> {
        let mut to = FdGroup::new();
        for (i, slot) in self.fds.iter().enumerate() {
            if let Some(c) = slot {
                to.fds[i] = Some(c.dup());
            }
        }
        to
    }

    /// The open slots as (fd, mode) pairs (devdup's directory listing).
    pub fn list_open(&self) -> Vec<(u64, u32)> {
        let mut out = Vec::new();
        for (i, slot) in self.fds.iter().enumerate() {
            if let Some(c) = slot {
                out.push((i as u64, c.mode));
            }
        }
        out
    }

    /// The donor pexit closefgrp's table half: take
    /// EVERY occupied slot (leaving Nones) and return the chans in slot
    /// order; the group is left empty and reusable.  exit_tail drains the
    /// dying proc's group this way and close-dispatches each chan AFTER
    /// the group lock drops (never under it — the fdgrp leaf-lock rule).
    pub fn drain_all(&mut self) -> Vec<Chan> {
        let mut out = Vec::new();
        for slot in self.fds.iter_mut() {
            if let Some(c) = slot.take() {
                out.push(c);
            }
        }
        out
    }
}

impl<const N: usize> Default for FdGroup<N> {
    fn default() -> FdGroup<N> {
        FdGroup::new()
    }
}
