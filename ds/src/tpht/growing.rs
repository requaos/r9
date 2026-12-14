//! growing — a TPHT that grows with what it holds, one old block at a time.
//!
//! A [`FlattenedTphtShard`](super::flattened::FlattenedTphtShard) is built
//! at one size.  [`GrowingTpht`] holds a table that doubles when it fills:
//!
//! - *Small tables have no banks.*  Up to [`Growth::banked_from`] blocks a
//!   table is home-only (16 slots a block, no overflow chains), so a small
//!   log is two frames, and it is replaced as soon as an insert finds its
//!   block full.
//! - *Large tables have banks and double at a percentage.*  From
//!   `banked_from` blocks on a table carries the overflow banks of
//!   [`banks_for_occupancy`] for `grow_percent` of its home capacity, and is
//!   replaced when it holds that percentage (the home-hit bar of DEBT-04
//!   holds to 100%, so a margin below it costs nothing).
//!
//! **A value's first word is its key.**  The table stores a 16-bit
//! fingerprint and never the key of a home entry, so a growing table needs
//! the key back from the value to verify a match, to walk, and to move a
//! block.  `insert` checks it in debug builds.
//!
//! **A replacement moves one old block at a time.**  A key's home block is
//! the low bits of its mixed half (`feistel::split`), so when the block count
//! doubles every old block maps onto exactly two new blocks: the old block
//! `b` holds the keys whose home block is `b` at the old width, and doubling
//! adds one bit above the old index, so they are the keys of new blocks `b`
//! and `b + B` (`B` the old block count).  A replacement is therefore a
//! rising watermark: old blocks below it have moved, the rest are still
//! where they were, and a key lives in the old table exactly while its old
//! home block is at or past the watermark.
//!
//! **A block never holds more than two blocks' worth.**  A block's move
//! puts every entry at home in the two blocks it maps onto, so the move
//! counts on the old block holding at most two home blocks' worth of
//! entries.  Rather than assume it of the keys — a block that collected a
//! long chain while it waited to be moved would need the new table's banks,
//! and those are sized by measurement — [`GrowingTpht::insert`] asks for
//! such a block's move, or the table's doubling, when its home is full and
//! its chain is as long as a block, instead of adding to the chain.
//!
//! **Reads are lock-free, and so is an insert that finds room; steps are the
//! consumer's to serialise.**  [`GrowingTpht::lookup`],
//! [`GrowingTpht::remove`], [`GrowingTpht::for_each`] and
//! [`GrowingTpht::insert_in_place`] take `&self` and take no lock of their
//! own beyond a home block's seqlock.  The methods that change the structure
//! — [`GrowingTpht::install_first`], [`GrowingTpht::replace_with`],
//! [`GrowingTpht::move_to`] and [`GrowingTpht::step`], of which
//! [`GrowingTpht::finish`] is a run — take `&self` as well (since
//! 2026-12-01, plan 09-05b): a consumer whose inserts come from every CPU
//! reaches them without an exclusive reference.  [`GrowingTpht::insert`]
//! keeps `&mut self` for the consumer that writes through one owner, and is
//! the same placement behind that signature.
//!
//! So the exclusivity of steps is the consumer's lock, and what keeps a
//! reference good is not the borrow checker but this: *a published table
//! never moves, and is not owned again until it is freed.*  A table is
//! boxed when it enters a slot and stays in that box; a slot's `take` hands
//! the pointer on as a [`Retired`], which claims the box back only in its
//! drop.  A lock-free read or placement may hold a reference across a
//! step, and the reference names the same table until the consumer drops
//! what the step handed back.  A consumer that lets other CPUs read and
//! insert while it steps has these things to know, and the rest follows
//! from them:
//!
//! - *The structure is a seqlock.*  `structure` is odd while a step runs and
//!   changes with every step; a lookup, a removal or a placement reads it
//!   before and after and starts again if it changed, so a block moved
//!   under a read is never taken for an absent key, an entry a removal
//!   took is counted once, and an entry a move left behind is placed again.
//! - *A step builds no store.*  The next table is built by
//!   [`GrowingTpht::build_next`] and handed to `replace_with`, so a consumer
//!   takes a store's memory (frames, for a kernel) outside its critical
//!   section and swaps inside it.  The table it doubled may be replaced
//!   whole in that time, so `replace_with` takes the new table only while
//!   it is still the double of the current one; one built for a table that
//!   was replaced meanwhile comes back unused, and the consumer builds
//!   again from the table that is there.  Moving a block buffers its entries, at
//!   most one home block's worth, on the heap.
//! - *A replaced table is handed back, never dropped here.*  The step that
//!   empties it returns a [`Retired`], for the consumer to drop once no
//!   reader can be in it — the one moment a reference into it stops being
//!   good.  Claiming the box back inside the step, as `take` did until
//!   2026-12-01, is undefined behaviour while a reader holds a reference
//!   into it: Miri's finding on the first shape of plan 09-05b.
//! - *Two steps never overlap.*  The generation tells a reader that a step
//!   ran, not that two did; the consumer's lock is what keeps them apart.
//!
//! **A walk runs on a snapshot, and no step may run under it.**
//! [`GrowingTpht::snapshot`] reads the structure once, under the
//! structure's seqlock; [`Snapshot::walk`] then reads the old table's
//! blocks that are still there, then the new table, each block under its
//! own seqlock.  A step between the two would move entries out of the
//! tables the snapshot names, and the walk would not meet them: a consumer
//! that lets another CPU step keeps its steps off from before the snapshot
//! to after the walk.

use alloc::boxed::Box;
use core::hint::spin_loop;
use core::ptr::{NonNull, null_mut};
use core::sync::atomic::fence;
use core::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering};

use super::feistel;
use super::flattened::{FlattenedTphtShard, Sweep, banks_for_occupancy};
use super::store::TphtStore;
use super::{HOME_SLOTS, NoProbe, TphtError};

#[cfg(test)]
use core::cell::Cell;

// Test seams, per thread, each one shot.  `UNDER_THE_NEXT_READ`: what runs
// under the next lock-free read once its first run is over — 1, a block's
// move; 2, an entry taken out of the old block and then a move; 3, an entry
// copied to the new table and then a move (see `under_the_next_read`).
// `AFTER_THE_COPY`: an entry taken out of the old block between a move's two
// loops, as a lock-free removal lands there (4, the entry's key).
#[cfg(test)]
thread_local! {
    static UNDER_THE_NEXT_READ: Cell<(u8, u64, u64)> = const { Cell::new((0, 0, 0)) };
    static AFTER_THE_COPY: Cell<(u8, u64)> = const { Cell::new((0, 0)) };
}

/// How a [`GrowingTpht`] is sized, and when it is replaced.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Growth {
    /// The home blocks of the first table (a power of two).
    pub start_blocks: usize,
    /// From this many blocks on a table has overflow banks and doubles at
    /// `grow_percent` of its home capacity; below it a table is home-only
    /// and is replaced when an insert finds its block full.
    pub banked_from: usize,
    /// The percentage of the home capacity at which a banked table is
    /// replaced, and that sizes its banks.
    pub grow_percent: u8,
    /// Inserts between two block moves while a table is being replaced.
    pub inserts_per_step: usize,
    /// The most home blocks the table may have (a power of two, at least
    /// [`Self::start_blocks`]; plan 17-01).  `None`: it doubles for as long
    /// as it is asked to.  `Some(cap)`: below the cap a full block grows
    /// the table as before; at the cap it cannot double, and an insert
    /// that finds its block full answers [`Insert::Evict`] — the consumer
    /// sweeps the block and tries again.  A capped table is home-only at
    /// every size (set `banked_from` past any size), so that every entry
    /// sits in a home slot with a clock.
    pub max_blocks: Option<usize>,
}

impl Growth {
    /// The mapping log's sizing: 16 blocks (two frames) without banks to
    /// start; banks and doubling at 85% from 256 blocks; one old block moved
    /// every four inserts during a replacement.  No cap: a log is
    /// authoritative, and grows with what it maps.
    pub const LOG: Growth = Growth {
        start_blocks: 16,
        banked_from: 256,
        grow_percent: 85,
        inserts_per_step: 4,
        max_blocks: None,
    };

    /// The page cache's sizing: 64 blocks to start, home-only at every size
    /// (a cache's every entry sits in a home slot with a clock, to be
    /// swept: plan 17-01, MEM-19), so it doubles where random placement
    /// fills its first block, about 77% of the home slots, where the banked
    /// table doubled at 85%; one old block moved every four inserts during
    /// a replacement.  No cap here: the machine's is set when its frames
    /// are counted, as a [`Growth`] of this one with `max_blocks`.
    pub const CACHE: Growth = Growth {
        start_blocks: 64,
        banked_from: usize::MAX,
        grow_percent: 85,
        inserts_per_step: 4,
        max_blocks: None,
    };
}

/// One table at one size.
pub struct Table<const WORDS: usize, S: TphtStore<WORDS>> {
    shard: FlattenedTphtShard<WORDS, NoProbe, S>,
    banked: bool,
}

impl<const WORDS: usize, S: TphtStore<WORDS>> Table<WORDS, S> {
    fn build(blocks: usize, growth: &Growth) -> Result<Self, TphtError> {
        let banked = blocks >= growth.banked_from;
        let banks = if banked { banks_for_occupancy(blocks, growth.grow_percent) } else { 0 };
        let shard = FlattenedTphtShard::<WORDS, NoProbe, S>::with_banks_and_probe(blocks, banks, NoProbe)?;
        Ok(Self { shard, banked })
    }

    /// The first table of a growing one sized by `growth`: what
    /// [`GrowingTpht::build_first`] builds, without needing the table.
    /// Takes a store; changes nothing.  A consumer whose table sits behind
    /// a lock it may not take a store under builds this outside the lock
    /// and hands it to [`GrowingTpht::install_first`].
    pub fn first(growth: Growth) -> Result<Self, TphtError> {
        Self::build(growth.start_blocks, &growth)
    }

    /// The table that replaces one of `blocks` home blocks in a growing
    /// one sized by `growth`: what [`GrowingTpht::build_next`] builds, from
    /// the block count alone.  Takes a store; changes nothing.  Built
    /// outside the lock and handed to [`GrowingTpht::replace_with`]; a
    /// table whose turn was taken by another comes back from there unused.
    pub fn doubled(blocks: usize, growth: Growth) -> Result<Self, TphtError> {
        Self::build(blocks.checked_mul(2).ok_or(TphtError::BadBlockCount)?, &growth)
    }

    /// The home blocks of the table.
    pub fn blocks(&self) -> usize {
        self.shard.block_count()
    }

    /// Whether the table has overflow banks.
    pub fn has_banks(&self) -> bool {
        self.banked
    }

    /// The entries in the table's overflow chains.
    pub fn spilled(&self) -> usize {
        self.shard.spilled()
    }

    /// The entries one home block holds, at home and on its chain (tests).
    #[cfg(test)]
    pub(crate) fn block_load(&self, block: usize) -> usize {
        self.shard.block_load(block)
    }

    /// Call `f` with `(key, value)` for every entry, block by block.
    pub fn for_each(&self, mut f: impl FnMut(u64, [u64; WORDS])) {
        self.shard.for_each_home(&mut |value: [u64; WORDS]| f(value[0], value));
        self.shard.for_each_spilled(&mut f);
    }

    /// The value under `key`.
    fn get(&self, key: u64) -> Option<[u64; WORDS]> {
        self.shard.lookup(key, |candidate| candidate[0] == key).map(|found| found.value)
    }

    /// The value under `key`, and the entry's clock touched when it sits in
    /// a home slot (plan 17-01): what a cache's hit goes through.
    fn get_touched(&self, key: u64) -> Option<[u64; WORDS]> {
        let found = self.shard.lookup(key, |candidate| candidate[0] == key)?;
        if let Some(ptr) = found.home {
            self.shard.touch(key, ptr);
        }
        Some(found.value)
    }

    /// Call `f` with each store the table is built on: its home store, and
    /// its overflow store when it has banks.
    pub fn each_store(&self, f: &mut dyn FnMut(&S)) {
        f(self.shard.home_store());
        if let Some(store) = self.shard.overflow_store() {
            f(store);
        }
    }

    /// The table this one is replaced by: twice the blocks.
    fn double(&self, growth: &Growth) -> Result<Self, TphtError> {
        Table::doubled(self.blocks(), *growth)
    }
}

/// What an insert asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Insert {
    /// The entry is in.
    Done,
    /// The table must make room before the entry can go in: the entry's
    /// home block is `block`.  It is numbered in the old table's blocks,
    /// unless a replacement is already in progress and the entry is headed
    /// for the new table (`in_new`), in which case that replacement has to
    /// be finished first.
    Replace { block: usize, in_new: bool },
    /// The table is at its cap and cannot grow: the entry's home block,
    /// `block`, is full, and the consumer sweeps it — takes an entry out —
    /// and calls this again (plan 17-01).
    Evict { block: usize },
}

/// What an insert through a shared reference answers
/// ([`GrowingTpht::insert_in_place`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Placed<const WORDS: usize> {
    /// The entry went in, from this CPU.
    Now,
    /// The key was present already: the value that is, never the one
    /// offered.
    There([u64; WORDS]),
    /// The table must make room first.  As [`Insert::Replace`]: the
    /// consumer runs the steps under its own lock and places again.  With
    /// `block` 0: no table is built yet.
    Full { block: usize, in_new: bool },
    /// The table is at its cap: as [`Insert::Evict`] (plan 17-01).
    Evict { block: usize },
}

/// What a step hands back, for the consumer to free once no reader can be in
/// it.
pub struct Handback<const WORDS: usize, S: TphtStore<WORDS>> {
    /// A table the step did not need: a replacement was already on, or the
    /// table is not the double of the one it would replace.
    pub unused: Option<Retired<WORDS, S>>,
    /// The table a replacement has emptied.
    pub replaced: Option<Retired<WORDS, S>>,
}

/// A table out of the structure, for the consumer to drop once no reader
/// can be in it.  It holds the table's box unclaimed: the table has not
/// moved, and nothing owns it again until the drop, so a reference a
/// lock-free read or placement took before the step names the same table
/// until then.
pub struct Retired<const WORDS: usize, S: TphtStore<WORDS>> {
    pointer: NonNull<Table<WORDS, S>>,
    /// The home blocks of the table, read while it was still reachable.
    blocks: usize,
}

impl<const WORDS: usize, S: TphtStore<WORDS>> Retired<WORDS, S> {
    /// A table never published, retired as it is: no reader can be in it.
    fn fresh(table: Table<WORDS, S>) -> Self {
        let blocks = table.blocks();
        Self { pointer: NonNull::from(Box::leak(Box::new(table))), blocks }
    }

    /// A table taken from a slot, with its home blocks as they were read
    /// before the take.
    fn published(pointer: NonNull<Table<WORDS, S>>, blocks: usize) -> Self {
        Self { pointer, blocks }
    }

    /// The home blocks of the retired table.
    pub fn blocks(&self) -> usize {
        self.blocks
    }
}

impl<const WORDS: usize, S: TphtStore<WORDS>> Drop for Retired<WORDS, S> {
    /// The one release of the table's box.  Whoever drops a retired table
    /// has waited for the readers: this is the moment a reference into it
    /// stops being good.
    fn drop(&mut self) {
        // SAFETY: the pointer is a box `Slot::set` put in a slot or `fresh`
        // made, and the swap in `Slot::take` or the leak in `fresh` left it
        // to this release, exactly once.
        drop(unsafe { Box::from_raw(self.pointer.as_ptr()) });
    }
}

/// One owned table, published to lock-free readers by an atomic pointer:
/// the pointer is the table's box, and the box is what the slot owns.
struct Slot<const WORDS: usize, S: TphtStore<WORDS>> {
    pointer: AtomicPtr<Table<WORDS, S>>,
}

impl<const WORDS: usize, S: TphtStore<WORDS>> Default for Handback<WORDS, S> {
    fn default() -> Self {
        Self { unused: None, replaced: None }
    }
}

impl<const WORDS: usize, S: TphtStore<WORDS>> Slot<WORDS, S> {
    const fn empty() -> Self {
        Self { pointer: AtomicPtr::new(null_mut()) }
    }

    /// The table in the slot, if any.
    fn get(&self) -> Option<&Table<WORDS, S>> {
        // SAFETY: the pointer is null, or is a box this slot owns, put
        // there by `set`.  A published table never moves and is freed only
        // by the consumer once no reader can be in it (the module
        // documentation), so a reference from here names the same table
        // for as long as a lock-free read or placement may hold it —
        // across a step, a `take` that hands the box on, or a `set` that
        // puts another table in the slot.
        unsafe { self.pointer.load(Ordering::Acquire).as_ref() }
    }

    /// Put `table` in the slot, which must be empty: boxed here, and in
    /// that box until a retired table drops it.  Only from a step, like
    /// `take`.
    fn set(&self, table: Table<WORDS, S>) {
        // (`Box::into_raw` is safe: it only passes ownership to the pointer.)
        self.set_box(NonNull::from(Box::leak(Box::new(table))));
    }

    /// Put a table's box in the slot, which must be empty: a box taken from
    /// another slot, moved on as a pointer, the table never moved and never
    /// owned again meanwhile.
    fn set_box(&self, pointer: NonNull<Table<WORDS, S>>) {
        self.pointer.store(pointer.as_ptr(), Ordering::Release);
    }

    /// Take the table's box out, if any, as a pointer: the table is not
    /// moved and the box not claimed, so every reference into it stays good
    /// until the consumer drops what the step hands back.  Until 2026-12-01
    /// the table was moved out and the box freed here, inside the step — a
    /// lock-free reader that had taken a reference a moment before named
    /// freed memory until it was done.
    fn take(&self) -> Option<NonNull<Table<WORDS, S>>> {
        NonNull::new(self.pointer.swap(null_mut(), Ordering::AcqRel))
    }
}

impl<const WORDS: usize, S: TphtStore<WORDS>> Drop for Slot<WORDS, S> {
    fn drop(&mut self) {
        let blocks = self.get().map_or(0, Table::blocks);
        drop(self.take().map(|pointer| Retired::published(pointer, blocks)));
    }
}

/// A TPHT that doubles as it fills, moving one old block at a time.
pub struct GrowingTpht<const WORDS: usize, S: TphtStore<WORDS>> {
    /// The table every key lives in once its old block has moved; empty
    /// until the first insert.
    current: Slot<WORDS, S>,
    /// The table being replaced: its blocks from `watermark` on still hold
    /// their entries.
    old: Slot<WORDS, S>,
    /// Odd while a step runs; even and new after every step.
    structure: AtomicU64,
    /// The old blocks already moved.
    watermark: AtomicUsize,
    /// Inserts since the last block move; written only by the consumer's
    /// serialised writers, and read without the lock as a hint (a kernel
    /// reads it to decide whether to take its lock and ask again).
    inserts_since_step: AtomicUsize,
    /// Entries: raised by a serialised insert, lowered by any removal.
    len: AtomicUsize,
    growth: Growth,
}

impl<const WORDS: usize, S: TphtStore<WORDS>> GrowingTpht<WORDS, S> {
    /// An empty table; the first table is built by the first insert.
    pub const fn new(growth: Growth) -> Self {
        Self {
            current: Slot::empty(),
            old: Slot::empty(),
            structure: AtomicU64::new(0),
            watermark: AtomicUsize::new(0),
            inserts_since_step: AtomicUsize::new(0),
            len: AtomicUsize::new(0),
            growth,
        }
    }

    /// The number of entries.
    pub fn len(&self) -> usize {
        self.len.load(Ordering::Relaxed)
    }

    /// Whether the table holds nothing.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Whether no table is built yet (the first insert has not happened).
    pub fn needs_table(&self) -> bool {
        self.current.get().is_none()
    }

    /// The home blocks of the current table (0 before the first insert).
    pub fn blocks(&self) -> usize {
        self.current.get().map_or(0, Table::blocks)
    }

    /// The old blocks not moved yet while a table is being replaced.
    pub fn blocks_to_move(&self) -> usize {
        self.stable(|me| me.old.get().map_or(0, |old| old.blocks() - me.watermark.load(Ordering::Relaxed)))
    }

    /// Whether the current table has overflow banks.
    pub fn has_banks(&self) -> bool {
        self.current.get().is_some_and(Table::has_banks)
    }

    /// Whether a replacement is in progress.
    pub fn replacing(&self) -> bool {
        self.old.get().is_some()
    }

    /// Call `f` with each store of each table the structure reaches: the
    /// current table's, and the old table's while one is being replaced.
    pub fn each_store(&self, mut f: impl FnMut(&S)) {
        self.stable(|me| {
            if let Some(old) = me.old.get() {
                old.each_store(&mut f);
            }
            if let Some(current) = me.current.get() {
                current.each_store(&mut f);
            }
        });
    }

    /// Whether a block is due to move ([`Self::step`] will move one).
    pub fn step_due(&self) -> bool {
        self.replacing() && self.inserts_since_step.load(Ordering::Relaxed) >= self.growth.inserts_per_step
    }

    /// The value under `key`.  Lock-free: a lookup reads the structure's
    /// generation before and after, and starts again if a step ran meanwhile.
    pub fn lookup(&self, key: u64) -> Option<[u64; WORDS]> {
        self.stable(|me| me.get_here(key))
    }

    /// The value under `key`, the entry's clock touched when it is in the
    /// current table's home slot (plan 17-01): the hit a cache counts
    /// before a sweep of the block.  An entry still in the old table of a
    /// replacement is found and not touched: its block moves, and it is
    /// touched where it lands.
    pub fn lookup_touched(&self, key: u64) -> Option<[u64; WORDS]> {
        self.stable(|me| {
            if let Some(old) = me.old.get()
                && home_block(key, old.blocks()) >= me.watermark.load(Ordering::Relaxed)
            {
                return old.get(key);
            }
            me.current.get()?.get_touched(key)
        })
    }

    /// Sweep home block `block` of the current table
    /// ([`FlattenedTphtShard::sweep_home`]; plan 17-01): the consumer's
    /// work, under its own lock, where no step can run under it.  A block
    /// of the old table of a replacement is not reached: its entries move,
    /// and are swept where they land.  `block` past the table is empty.
    pub fn sweep_home(&self, block: usize, min_before: Option<u8>) -> Sweep {
        self.stable(|me| me.current.get().map_or(Sweep::Empty, |current| current.shard.sweep_home(block, min_before)))
    }

    /// The words of home slot `slot_id` of the current table — the
    /// bounds-checked read a sweep's candidate is read by
    /// (`(block << 4) | ptr - 1`, plan 17-01).  `None` past the arena.
    pub fn read_slot(&self, slot_id: u32) -> Option<[u64; WORDS]> {
        self.stable(|me| me.current.get()?.shard.read_slot(slot_id))
    }

    /// Visit every entry in home block `block` (both home slots and spilled
    /// chain) while the caller holds the consumer's structural lock so no step
    /// can move or retire tables concurrently (plan 17-02 anonymous clock
    /// selection).  Out-of-range `block` is a no-op.
    pub fn walk_block_held(&self, block: usize, mut f: impl FnMut(u64, [u64; WORDS])) {
        if let Some(old) = self.old.get()
            && block >= self.watermark.load(Ordering::Relaxed)
            && block < old.blocks()
        {
            old.shard.for_each_home_in_block(block, |value: [u64; WORDS]| f(value[0], value));
            old.shard.for_each_spilled_in_block(block, &mut f);
        }
        if let Some(current) = self.current.get()
            && block < current.blocks()
        {
            current.shard.for_each_home_in_block(block, |value: [u64; WORDS]| f(value[0], value));
            current.shard.for_each_spilled_in_block(block, &mut f);
        }
    }

    /// The value under `key` in the table that holds its home block now:
    /// the old table's while that block has not moved, the current one's
    /// after.
    fn get_here(&self, key: u64) -> Option<[u64; WORDS]> {
        if let Some(old) = self.old.get()
            && home_block(key, old.blocks()) >= self.watermark.load(Ordering::Relaxed)
        {
            return old.get(key);
        }
        self.current.get()?.get(key)
    }

    /// Remove the entry under `key`; whether one was removed.  Lock-free,
    /// like [`Self::lookup`]: a block moved under a removal makes it start
    /// again, so the entry is removed from wherever it ended up — and
    /// counted once, though a step's copy of it be met the second time.
    pub fn remove(&self, key: u64) -> bool {
        let mut removed = false;
        self.stable(|me| {
            let in_old = me
                .old
                .get()
                .is_some_and(|old| home_block(key, old.blocks()) >= me.watermark.load(Ordering::Relaxed));
            let table = match (in_old, me.old.get(), me.current.get()) {
                (true, Some(old), _) => old,
                (_, _, Some(current)) => current,
                _ => return,
            };
            if table.shard.remove(key, |candidate| candidate[0] == key) {
                // A second run, after a step, may meet the entry again:
                // a block's move copies its entries before it clears the
                // old block, and a removal that landed between the two
                // took the original.  The copy is the one entry.
                if !removed {
                    me.len.fetch_sub(1, Ordering::Relaxed);
                }
                removed = true;
            }
        });
        removed
    }

    /// Insert `value` under `key` without changing the structure.
    ///
    /// For the consumer that writes through one owner.  A consumer that must
    /// not take a store's memory inside its critical section installs the
    /// first table with [`Self::build_first`] and [`Self::install_first`]
    /// beforehand; built here otherwise.  `Err(Exists)` when the key is
    /// present (this is not an upsert: remove first).  `Ok(Insert::Replace
    /// { .. })` when the table must make room; the consumer then runs the
    /// protocol the variant's documentation names, and calls this again.
    /// [`TphtError::NoMemory`] when a table cannot be built.
    pub fn insert(&mut self, key: u64, value: [u64; WORDS]) -> Result<Insert, TphtError> {
        debug_assert_eq!(value[0], key, "a growing table's value starts with its key");
        if self.needs_table() {
            self.current.set(self.build_first()?);
        }
        let mut again = false;
        match self.place(key, value, &mut again, false)? {
            Placed::Now => Ok(Insert::Done),
            Placed::There(_) => Err(TphtError::Exists),
            Placed::Full { block, in_new } => Ok(Insert::Replace { block, in_new }),
            Placed::Evict { block } => Ok(Insert::Evict { block }),
        }
    }

    /// Replace `key`'s value with `new` in place when it currently equals
    /// `expected`.  Allocates nothing and never removes the key between the
    /// check and the update; retries cleanly if a concurrent step moves `key`'s
    /// block mid-update.
    pub fn compare_exchange_value(
        &self,
        key: u64,
        expected: [u64; WORDS],
        new: [u64; WORDS],
    ) -> bool {
        debug_assert_eq!(expected[0], key, "a growing table's value starts with its key");
        debug_assert_eq!(new[0], key, "a growing table's value starts with its key");
        if expected == new {
            return self.stable(|me| me.get_here(key) == Some(expected));
        }
        let mut updated = false;
        self.stable(|me| {
            let in_old = me
                .old
                .get()
                .is_some_and(|old| home_block(key, old.blocks()) >= me.watermark.load(Ordering::Relaxed));
            let table = match (in_old, me.old.get(), me.current.get()) {
                (true, Some(old), _) => old,
                (_, _, Some(current)) => current,
                _ => return,
            };
            if table.shard.compare_exchange_value(key, &expected, &new, |c| c[0] == key) {
                updated = true;
            }
        });
        updated
    }

    /// Insert `value` under `key` without changing the structure, from any
    /// CPU: the only lock taken is the home block's.
    ///
    /// Where the CPUs race to place a key, one answers [`Placed::Now`] and
    /// the others [`Placed::There`]: the value that is, never the one
    /// offered.  A step that runs under a placement starts it again — an
    /// entry that moved with its block is found, one a move left behind is
    /// placed again — and the count follows the entry that is there,
    /// whichever way the race went and whatever the last run answers.
    ///
    /// [`Placed::Full`] when the table must make room first, as
    /// [`Self::insert`] answers [`Insert::Replace`]; `block` is 0 when no
    /// table is built yet.  The consumer then runs the steps under its own
    /// lock — [`Self::install_first`], [`Self::replace_with`],
    /// [`Self::move_to`], [`Self::finish`] — and calls this again.
    pub fn insert_in_place(&self, key: u64, value: [u64; WORDS]) -> Result<Placed<WORDS>, TphtError> {
        self.insert_in_place_inner(key, value, false)
    }

    /// Like [`Self::insert_in_place`], except when a concurrent step moves the
    /// entry placed by this call's own earlier attempt into the new table,
    /// answers [`Placed::Now`] instead of [`Placed::There`] so an upsert caller
    /// never mistakes its own newly placed entry for a prior occupant.
    pub fn insert_in_place_exact(
        &self,
        key: u64,
        value: [u64; WORDS],
    ) -> Result<Placed<WORDS>, TphtError> {
        self.insert_in_place_inner(key, value, true)
    }

    fn insert_in_place_inner(
        &self,
        key: u64,
        value: [u64; WORDS],
        own_move_is_now: bool,
    ) -> Result<Placed<WORDS>, TphtError> {
        debug_assert_eq!(value[0], key, "a growing table's value starts with its key");
        if self.needs_table() {
            return Ok(Placed::Full { block: 0, in_new: false });
        }
        let mut again = false;
        let placed = self.stable(|me| me.place(key, value, &mut again, own_move_is_now));
        if again && !matches!(placed, Ok(Placed::Now)) {
            // An earlier run put the entry in, and the step that started
            // this one again may have lost it with its block.  Placed
            // again, the count was put right in `place`; not placed — the
            // table asked for room, or another CPU's entry is there — the
            // lost one comes off here.
            if self.stable(|me| me.get_here(key)) == Some(value) {
                if own_move_is_now {
                    return Ok(Placed::Now);
                }
            } else {
                self.len.fetch_sub(1, Ordering::Relaxed);
            }
        }
        placed
    }

    /// Put `value` under `key` in the table that holds its home block now,
    /// without changing the structure: one run, on the structure as it
    /// stands.
    ///
    /// `again` says this is a second run, a step having run under the
    /// first: the entry the first run placed may have been lost with its
    /// block, and is taken off the count before this one goes on.
    fn place(
        &self,
        key: u64,
        value: [u64; WORDS],
        again: &mut bool,
        own_move_is_now: bool,
    ) -> Result<Placed<WORDS>, TphtError> {
        if self.old.get().is_none()
            && let Some(current) = self.current.get()
            && current.banked
            && self.len() >= current.blocks() * HOME_SLOTS * usize::from(self.growth.grow_percent) / 100
        {
            return Ok(Placed::Full { block: home_block(key, current.blocks()), in_new: false });
        }
        // The current table first, then the old one, then the watermark.  A
        // replacement that starts between the reads leaves the entry in
        // the table that becomes the old one, where its block still is; read
        // the other way round, it could land in the new one ahead of its
        // block's move, and the move would meet it there.  What a first run
        // leaves behind when a step overlaps it is an entry no read reaches
        // (an old block past the watermark): off the count by `again`, and
        // placed again where the key lives now.
        let current = self.current_here();
        let old = self.old.get();
        let in_old = old.is_some_and(|old| home_block(key, old.blocks()) >= self.watermark.load(Ordering::Relaxed));
        let (table, in_new) = match (in_old, old, current) {
            (true, Some(old), _) => (old, false),
            (_, _, Some(current)) => (current, old.is_some()),
            _ => unreachable!("a table is built above"),
        };
        let home = home_block(key, table.blocks());
        // A block never holds more than a doubled table can take over at
        // home, two blocks' worth: that is what makes `move_one`'s premise
        // hold for every distribution of keys, not only for spread ones.
        // The entry that would be past it asks for its block to be moved (or
        // the table doubled) instead of a place at the end of the chain.
        // Through a shared reference the check and the insert are two
        // steps: CPUs that pass it together put an entry or two past two
        // blocks' worth, and the doubled table's banks take them.
        if table.shard.block_holds_two_blocks_worth(home) {
            return Ok(Placed::Full { block: home, in_new });
        }
        loop {
            match table.shard.insert(key, value, |candidate| candidate[0] == key) {
                Ok(_) => {
                    if *again {
                        // The entry a step lost.
                        self.len.fetch_sub(1, Ordering::Relaxed);
                    }
                    *again = true;
                    self.len.fetch_add(1, Ordering::Relaxed);
                    self.inserts_since_step.fetch_add(1, Ordering::Relaxed);
                    return Ok(Placed::Now);
                }
                Err(TphtError::Exists) => {
                    // Another CPU's entry, or this one's own from a run a
                    // step interrupted.
                    if let Some(existing) = table.get(key) {
                        if own_move_is_now && *again && existing == value {
                            return Ok(Placed::Now);
                        }
                        return Ok(Placed::There(existing));
                    }
                    // Removed between the two: the place is open again.
                }
                Err(TphtError::HomeFull | TphtError::BanksFull) => {
                    // A capped table is home-only, so this is HomeFull, and
                    // the table it is full in is the current one (nothing
                    // replaces at the cap): the block is swept, not grown.
                    if self.growth.max_blocks == Some(table.blocks()) {
                        return Ok(Placed::Evict { block: home });
                    }
                    return Ok(Placed::Full { block: home, in_new });
                }
                Err(error) => return Err(error),
            }
        }
    }

    /// The current table, waited for through the instant of a swap in which
    /// the slot is empty.  A table that is settled and empty is none of a
    /// placement's: `insert` builds the first table and `insert_in_place`
    /// asks for it before either comes here.
    fn current_here(&self) -> Option<&Table<WORDS, S>> {
        loop {
            if let Some(current) = self.current.get() {
                return Some(current);
            }
            // A step mid-swap keeps the generation odd until its `set`.  An
            // even generation after an empty slot means the step is over —
            // and its table, published before that store, is visible now:
            // read again rather than take the empty slot for the table's.
            if self.structure.load(Ordering::Acquire) & 1 == 0 {
                return self.current.get();
            }
            spin_loop();
        }
    }

    /// Build the first table, not yet boxed or published: it moves freely
    /// until a slot takes it.  Allocates; changes nothing.
    pub fn build_first(&self) -> Result<Table<WORDS, S>, TphtError> {
        Table::first(self.growth)
    }

    /// Build the table that replaces the current one (the first table, when
    /// there is none): twice the blocks.  Allocates; changes nothing.
    /// [`TphtError::NoMemory`] when it cannot be had, in which case the
    /// current table stays as it is.
    pub fn build_next(&self) -> Result<Table<WORDS, S>, TphtError> {
        match self.current.get() {
            Some(current) => current.double(&self.growth),
            None => self.build_first(),
        }
    }

    /// Install the first table.  A table built for a log that has one by
    /// now comes back unused.
    pub fn install_first(&self, first: Table<WORDS, S>) -> Option<Retired<WORDS, S>> {
        self.stepped(|me| {
            if me.current.get().is_none() {
                me.current.set(first);
                None
            } else {
                Some(Retired::fresh(first))
            }
        })
    }

    /// Install `next` as the table to fill, making the current one the old
    /// table, and move the old blocks up to and including `block`.  Only
    /// while no replacement is in progress, and only when `next` is the
    /// double of the current table ([`Table::doubled`] of its blocks);
    /// otherwise `next` comes back unused and the blocks are moved all the
    /// same.
    ///
    /// The second rule is what keeps a consumer's two critical sections
    /// one step.  A consumer builds `next` outside them (a step builds no
    /// store), and the table it doubled may be replaced whole in that time:
    /// another CPU may finish a replacement, and begin and finish the one
    /// after it.  Installed all the same, such a table would be the
    /// "double" of a table its own size, every block moved into it would
    /// find one block where [`Self::move_one`] counts on two, and the
    /// premise of that method would fail.  A consumer that gets `next` back
    /// builds again, from the table that is there.
    pub fn replace_with(&self, next: Table<WORDS, S>, block: usize) -> Handback<WORDS, S> {
        self.stepped(|me| {
            let mut handback = Handback::default();
            let no_replacement = me.old.get().is_none();
            // Read before the take: inside a step nothing else moves a slot.
            let (previous_blocks, previous) = (me.current.get().map_or(0, Table::blocks), me.current.take());
            match previous {
                Some(previous) if no_replacement && next.blocks() == previous_blocks * 2 => {
                    me.old.set_box(previous);
                    me.current.set(next);
                    me.watermark.store(0, Ordering::Relaxed);
                    me.inserts_since_step.store(0, Ordering::Relaxed);
                }
                Some(previous) => {
                    me.current.set_box(previous);
                    handback.unused = Some(Retired::fresh(next));
                }
                None => handback.unused = Some(Retired::fresh(next)),
            }
            handback.replaced = me.move_up_to(block + 1);
            handback
        })
    }

    /// Move the old blocks up to and including `block` (in the old table's
    /// numbering) while a replacement is in progress.  Nothing otherwise.
    pub fn move_to(&self, block: usize) -> Option<Retired<WORDS, S>> {
        self.stepped(|me| me.move_up_to(block + 1))
    }

    /// Move one old block, once `inserts_per_step` inserts have passed
    /// since the last move.  The replaced table comes back when its last
    /// block has moved.
    pub fn step(&self) -> Option<Retired<WORDS, S>> {
        if !self.step_due() {
            return None;
        }
        self.inserts_since_step.store(0, Ordering::Relaxed);
        self.stepped(Self::move_one)
    }

    /// Move every old block that is left.  The replaced table comes back.
    pub fn finish(&self) -> Option<Retired<WORDS, S>> {
        self.stepped(|me| {
            let blocks = me.old.get().map_or(0, Table::blocks);
            me.move_up_to(blocks)
        })
    }

    /// Take what a walk reads: the old table's blocks that are still there
    /// and the new table, the structure holding still from before the read
    /// to after it.
    pub fn snapshot(&self) -> Snapshot<'_, WORDS, S> {
        self.stable(|me| Snapshot {
            old: me.old.get(),
            watermark: me.watermark.load(Ordering::Relaxed),
            current: me.current.get(),
        })
    }

    /// Call `f` with `(key, value)` for every entry: the old table's blocks
    /// that are still there, then the new table ([`Self::snapshot`] and
    /// [`Snapshot::walk`] one after the other).
    pub fn for_each(&self, f: impl FnMut(u64, [u64; WORDS])) {
        self.snapshot().walk(f);
    }

    /// Forget every entry and drop every table.  For the consumer's
    /// serialised writers, with no reader in the table.
    pub fn clear(&mut self) {
        // The owner's, with no reader in the table: the boxes go back now.
        let (blocks, current) = (self.current.get().map_or(0, Table::blocks), self.current.take());
        drop(current.map(|pointer| Retired::published(pointer, blocks)));
        let (blocks, old) = (self.old.get().map_or(0, Table::blocks), self.old.take());
        drop(old.map(|pointer| Retired::published(pointer, blocks)));
        self.structure.fetch_add(2, Ordering::Release);
        self.watermark.store(0, Ordering::Relaxed);
        self.inserts_since_step.store(0, Ordering::Relaxed);
        self.len.store(0, Ordering::Relaxed);
    }

    /// Run `read` on a structure that held still from before it to after
    /// it; otherwise run it again.
    fn stable<'a, T>(&'a self, mut read: impl FnMut(&'a Self) -> T) -> T {
        loop {
            let before = self.structure.load(Ordering::Acquire);
            if before & 1 != 0 {
                spin_loop();
                continue;
            }
            let value = read(self);
            fence(Ordering::Acquire);
            // Tests: what the test armed, once the first run is over.
            #[cfg(test)]
            self.under_the_next_read();
            if self.structure.load(Ordering::Relaxed) == before {
                return value;
            }
        }
    }

    /// Run `step` as one change of the structure: the generation is odd
    /// while it runs, and even and new when it has.  The consumer's lock
    /// keeps two steps apart: the generation would tell a reader that a
    /// step ran, not that two did.
    fn stepped<T>(&self, step: impl FnOnce(&Self) -> T) -> T {
        let generation = self.structure.load(Ordering::Relaxed);
        self.structure.store(generation.wrapping_add(1), Ordering::Relaxed);
        // A release store orders what came before it, not what follows: the
        // fence is what puts the odd value before every write of the step.
        // Without it a reader could meet a step's write, read the old even
        // value, and take the half-changed structure for whole.
        fence(Ordering::Release);
        let value = step(self);
        self.structure.store(generation.wrapping_add(2), Ordering::Release);
        value
    }

    /// Tests: the step armed for the read in progress, by
    /// [`Self::a_step_runs_under_the_next_read`].  One shot.
    #[cfg(test)]
    fn under_the_next_read(&self) {
        let (what, key, word) = UNDER_THE_NEXT_READ.get();
        if what == 0 {
            return;
        }
        UNDER_THE_NEXT_READ.set((0, 0, 0));
        match what {
            // A block's move, as a consumer's step runs it.
            1 => drop(self.stepped(Self::move_one)),
            // What a move's second loop does to an entry that landed in the
            // old block after its first: takes it out, then moves.
            2 => self.stepped(|me| {
                if let Some(old) = me.old.get() {
                    let _ = old.shard.remove(key, |candidate| candidate[0] == key);
                }
                drop(me.move_one());
            }),
            // What a move's first loop did before a removal met its second:
            // the entry copied to the new table, then moved.
            3 => self.stepped(|me| {
                if let Some(current) = me.current.get() {
                    let mut copied = [0u64; WORDS];
                    copied[0] = key;
                    if WORDS > 1 {
                        copied[1] = word;
                    }
                    current
                        .shard
                        .insert(key, copied, |candidate| candidate[0] == key)
                        .expect("a doubled table has room for the block it takes over");
                }
                drop(me.move_one());
            }),
            _ => unreachable!("no such step"),
        }
    }

    /// Tests: arm a step to run under the next lock-free read, once its
    /// first run is over — `UNDER_THE_NEXT_READ` names the three.
    #[cfg(test)]
    fn a_step_runs_under_the_next_read(&self, what: u8, key: u64, word: u64) {
        UNDER_THE_NEXT_READ.set((what, key, word));
    }

    /// Move the old blocks below `up_to`.  The table a replacement has
    /// emptied comes back.
    fn move_up_to(&self, up_to: usize) -> Option<Retired<WORDS, S>> {
        let mut replaced = None;
        while self.old.get().is_some() && self.watermark.load(Ordering::Relaxed) < up_to {
            replaced = self.move_one();
        }
        replaced
    }

    /// Move the next old block into the new table: its entries go in
    /// first, then leave the old table.  The replaced table comes back when
    /// the last block has moved.
    ///
    /// Every entry goes in at home, so none can fail.  The old block holds
    /// at most two blocks' worth of entries ([`Self::insert`] asks for a
    /// full block's move rather than a longer chain), and the two new blocks
    /// it maps onto are empty until it moves: a key of the old block lives in
    /// the old table exactly while its block is at or past the watermark, so
    /// no entry of the new table is one of its keys yet.
    ///
    /// The first pass holds the block as a writer does
    /// ([`FlattenedTphtShard::for_each_in_block_held`]); the second takes
    /// out every entry the block holds when it comes, a lock-free insert
    /// that landed after the first pass included — that insert's own
    /// placement saw the step and places again where the key lives now.
    fn move_one(&self) -> Option<Retired<WORDS, S>> {
        let block = self.watermark.load(Ordering::Relaxed);
        let old_blocks = {
            let old = self.old.get()?;
            let current = self.current.get().expect("a table is being replaced, so one is waiting");
            let moved = |key: u64, value: [u64; WORDS]| {
                current
                    .shard
                    .insert(key, value, |candidate| candidate[0] == key)
                    .expect("a doubled table has room for the block it takes over");
            };
            // With the block held: what is read here is what the second
            // pass takes out, and an insert that reaches the block after
            // this has seen the step, and starts again.
            old.shard.for_each_in_block_held(block, moved);
            // Tests: what the test armed, between the two loops.
            #[cfg(test)]
            if let (4, key) = AFTER_THE_COPY.get() {
                AFTER_THE_COPY.set((0, 0));
                let _ = old.shard.remove(key, |candidate| candidate[0] == key);
            }
            let mut gone = |key: u64, _value: [u64; WORDS]| {
                // An entry a lock-free removal took between the copy and
                // here is gone already: its copy is that removal's to find
                // again.
                let _ = old.shard.remove(key, |candidate| candidate[0] == key);
            };
            old.shard.for_each_home_in_block(block, |value: [u64; WORDS]| gone(value[0], value));
            old.shard.for_each_spilled_in_block(block, &mut gone);
            old.blocks()
        };
        // No reference into either table is live past the block above: the
        // last block's move takes the old table out of its slot.
        let moved = self.watermark.fetch_add(1, Ordering::Relaxed) + 1;
        if moved == old_blocks {
            self.old.take().map(|pointer| Retired::published(pointer, old_blocks))
        } else {
            None
        }
    }
}

impl<const WORDS: usize, S: TphtStore<WORDS>> Drop for GrowingTpht<WORDS, S> {
    fn drop(&mut self) {
        let (blocks, current) = (self.current.get().map_or(0, Table::blocks), self.current.take());
        drop(current.map(|pointer| Retired::published(pointer, blocks)));
        let (blocks, old) = (self.old.get().map_or(0, Table::blocks), self.old.take());
        drop(old.map(|pointer| Retired::published(pointer, blocks)));
    }
}

/// What a walk reads of the structure, taken once by
/// [`GrowingTpht::snapshot`]: the old table's blocks from `watermark` on,
/// then the current table.
pub struct Snapshot<'a, const WORDS: usize, S: TphtStore<WORDS>> {
    /// The table being replaced, while one is.
    old: Option<&'a Table<WORDS, S>>,
    /// The old blocks already moved.
    watermark: usize,
    /// The table every key lives in once its old block has moved.
    current: Option<&'a Table<WORDS, S>>,
}

impl<const WORDS: usize, S: TphtStore<WORDS>> Snapshot<'_, WORDS, S> {
    /// The old blocks not moved when the snapshot was taken.
    pub fn blocks_to_move(&self) -> usize {
        self.old.map_or(0, |old| old.blocks() - self.watermark)
    }

    /// Call `f` with `(key, value)` for every entry of the snapshot: the
    /// old table's blocks it names, then the new table, each block read
    /// under its own seqlock.  No step may run meanwhile: see the module
    /// documentation.
    pub fn walk(&self, mut f: impl FnMut(u64, [u64; WORDS])) {
        if let Some(old) = self.old {
            for block in self.watermark..old.blocks() {
                old.shard.for_each_home_in_block(block, |value: [u64; WORDS]| f(value[0], value));
                old.shard.for_each_spilled_in_block(block, &mut f);
            }
        }
        if let Some(current) = self.current {
            current.for_each(&mut f);
        }
    }
}

/// The home block of `key` in a table of `blocks` blocks (a power of two).
fn home_block(key: u64, blocks: usize) -> usize {
    feistel::split(key, blocks.trailing_zeros()).0
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use super::super::feistel;
    use super::super::miri_scaled;
    use super::super::store::BoxedStore;
    use super::*;

    type Log = GrowingTpht<2, BoxedStore<2>>;

    fn value(key: u64) -> [u64; 2] {
        [key, key.wrapping_mul(31) | 1]
    }

    /// A growth small enough for Miri: four blocks to start, banks from 32.
    fn small_growth() -> Growth {
        Growth {
            start_blocks: miri_scaled(4, 1),
            banked_from: miri_scaled(32, 2),
            grow_percent: 85,
            inserts_per_step: miri_scaled(4, 1),
            max_blocks: None,
        }
    }

    /// The consumer's protocol for one insert, without a lock: make room
    /// the way the answer asks, insert, and move a block when one is due.
    /// A replaced table would be freed here, outside any critical section.
    fn put(table: &mut Log, key: u64) {
        make_room_and_insert(table, key);
        drop(table.step());
    }

    fn make_room_and_insert(table: &mut Log, key: u64) {
        loop {
            match table.insert(key, value(key)) {
                Ok(Insert::Done) => break,
                Ok(Insert::Replace { block, in_new }) => make_room(table, block, in_new),
                Ok(Insert::Evict { .. }) => panic!("no table in these tests has a cap"),
                Err(TphtError::Exists) => {
                    table.remove(key);
                }
                Err(error) => panic!("unexpected insert error: {error:?}"),
            }
        }
    }

    fn make_room(table: &mut Log, block: usize, in_new: bool) {
        if in_new {
            drop(table.finish());
        }
        if table.replacing() {
            // The block is one of the old table's own: move up to it.
            drop(table.move_to(block));
        } else {
            // Built outside any critical section, installed inside one.
            let next = table.build_next().expect("a boxed table is always had");
            drop(table.replace_with(next, block));
        }
    }

    /// Every key of the model is found with its value, nothing else is
    /// found, the count is right, and a walk meets the model exactly once.
    fn check(table: &Log, model: &BTreeMap<u64, [u64; 2]>, absent: &[u64]) {
        for (&key, &expected) in model {
            assert_eq!(table.lookup(key), Some(expected), "key {key} is not found with its value");
        }
        for &key in absent {
            assert_eq!(table.lookup(key), None, "key {key} is absent and is found");
        }
        assert_eq!(table.len(), model.len(), "the count");
        check_walk(table, model);
    }

    /// A walk meets every entry of the model exactly once.
    fn check_walk(table: &Log, model: &BTreeMap<u64, [u64; 2]>) {
        let mut walked: Vec<(u64, [u64; 2])> = Vec::new();
        table.for_each(|key, value| walked.push((key, value)));
        walked.sort_unstable();
        let mut want: Vec<(u64, [u64; 2])> = model.iter().map(|(&key, &value)| (key, value)).collect();
        want.sort_unstable();
        assert_eq!(walked, want, "a walk meets every entry exactly once");
    }

    /// SplitMix64 with a literal seed, so every randomized test reproduces.
    struct SplitMix64(u64);

    impl SplitMix64 {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }
    }

    #[test]
    fn an_empty_table_holds_nothing_until_the_first_insert() {
        let mut table = Log::new(Growth::LOG);
        assert_eq!(table.len(), 0);
        assert!(table.is_empty());
        assert!(table.needs_table());
        assert_eq!(table.lookup(7), None);
        assert!(!table.remove(7));
        assert_eq!(table.blocks(), 0, "no table is built for an empty log");
        assert!(!table.replacing() && !table.step_due());
        put(&mut table, 7);
        assert_eq!(table.lookup(7), Some(value(7)));
        assert_eq!(table.blocks(), 16, "the first table");
        assert!(!table.has_banks(), "a small table has no banks");
        assert!(!table.needs_table());
        assert_eq!(table.len(), 1);
    }

    #[test]
    fn the_first_table_is_built_before_and_installed_inside() {
        let mut table = Log::new(small_growth());
        let first = table.build_first().expect("a boxed table is always had");
        assert!(table.needs_table(), "building changes nothing");
        assert_eq!(table.lookup(1), None);
        assert!(table.install_first(first).is_none(), "installed");
        assert_eq!(table.blocks(), small_growth().start_blocks);
        let again = table.build_first().expect("a boxed table is always had");
        assert!(table.install_first(again).is_some(), "a second first table is not needed");
        put(&mut table, 1);
        assert_eq!(table.lookup(1), Some(value(1)));
    }

    #[test]
    fn sequential_keys_match_a_map_across_every_replacement() {
        let count = miri_scaled(50_000, 700);
        let mut table = Log::new(Growth::LOG);
        let mut model = BTreeMap::new();
        for key in 0..count as u64 {
            put(&mut table, key);
            model.insert(key, value(key));
        }
        check(&table, &model, &[count as u64 + 1]);
        if !cfg!(miri) {
            assert!(table.has_banks(), "50,000 keys take the table past the banked threshold");
            assert!(table.blocks() >= 4096, "and past several doublings");
        }
        // Every other key goes.
        for key in (0..count as u64).step_by(2) {
            assert!(table.remove(key));
            model.remove(&key);
        }
        check(&table, &model, &[0]);
        // As many again arrive.
        for key in count as u64..2 * count as u64 {
            put(&mut table, key);
            model.insert(key, value(key));
        }
        check(&table, &model, &[0, 2 * count as u64]);
    }

    #[test]
    fn random_keys_and_mixed_operations_match_a_map() {
        let ops = miri_scaled(60_000, 600);
        let mut table = Log::new(small_growth());
        let mut model = BTreeMap::new();
        let mut rng = SplitMix64(0x0000_0000_0000_0a17);
        for step in 0..ops {
            let key = rng.next() % (1 << 35);
            match rng.next() % 4 {
                0 | 1 => {
                    put(&mut table, key);
                    model.insert(key, value(key));
                }
                _ => {
                    let removed = table.remove(key);
                    assert_eq!(removed, model.remove(&key).is_some(), "remove disagrees with the model (step {step}, key {key})");
                }
            }
            if step % 97 == 0 {
                assert_eq!(table.lookup(key), model.get(&key).copied(), "lookup disagrees with the model (step {step})");
            }
        }
        check(&table, &model, &[]);
    }

    #[test]
    fn a_replacement_moves_one_old_block_at_a_time_and_lookups_stay_true() {
        let count = miri_scaled(600, 120);
        let mut table = Log::new(small_growth());
        let mut model = BTreeMap::new();
        let mut moves = 0;
        let mut replacements = 0;
        let mut seen_partial = false;
        for key in 0..count as u64 {
            make_room_and_insert(&mut table, key);
            model.insert(key, value(key));
            if table.step_due() {
                let left = table.blocks_to_move();
                assert!(left >= 1, "a step is due only while old blocks are left");
                if left > 1 {
                    seen_partial = true;
                }
                // The step hands the emptied table back rather than
                // dropping it; nothing is handed back before the last block.
                drop(table.step());
                moves += 1;
                // Mid-replacement, every key ever inserted is still found.
                check(&table, &model, &[count as u64]);
            }
            if !table.replacing() && moves > 0 && model.len() as u64 == key + 1 {
                replacements += 1;
                moves = 0;
            }
        }
        assert!(replacements >= 2, "the table was replaced at least twice ({replacements})");
        assert!(seen_partial, "a replacement was observed part-way");
    }

    /// A walk runs on a snapshot: taken anywhere, part-way through a
    /// replacement included, it meets the model exactly once.
    #[test]
    fn a_snapshot_taken_part_way_through_a_replacement_walks_every_entry_once() {
        let count = miri_scaled(600, 120);
        let mut table = Log::new(small_growth());
        let mut model = BTreeMap::new();
        let mut walked_part_way = false;
        for key in 0..count as u64 {
            make_room_and_insert(&mut table, key);
            model.insert(key, value(key));
            let snapshot = table.snapshot();
            assert_eq!(snapshot.blocks_to_move(), table.blocks_to_move(), "the snapshot is the structure as it stands");
            if snapshot.blocks_to_move() > 1 {
                walked_part_way = true;
            }
            let mut walked: Vec<(u64, [u64; 2])> = Vec::new();
            snapshot.walk(|key, value| walked.push((key, value)));
            walked.sort_unstable();
            let mut want: Vec<(u64, [u64; 2])> = model.iter().map(|(&key, &value)| (key, value)).collect();
            want.sort_unstable();
            assert_eq!(walked, want, "a snapshot walk meets every entry exactly once");
            drop(table.step());
        }
        assert!(walked_part_way, "a snapshot was taken part-way through a replacement");
    }

    #[test]
    fn the_step_that_empties_the_old_table_hands_it_back() {
        let mut table = Log::new(Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: 1, max_blocks: None });
        // Fill block 0 of a two-block table so the table is replaced.
        let mut rng = SplitMix64(0x0000_0000_0000_0e57);
        let mut asked = None;
        while asked.is_none() {
            let key = rng.next();
            if feistel::split(key, 1).0 != 0 {
                continue;
            }
            match table.insert(key, value(key)) {
                Ok(Insert::Done) => {}
                Ok(replace @ Insert::Replace { .. }) => asked = Some((key, replace)),
                Ok(Insert::Evict { .. }) => panic!("no table in these tests has a cap"),
                Err(error) => panic!("unexpected insert error: {error:?}"),
            }
        }
        let (key, Insert::Replace { block, in_new: false }) = asked.expect("an insert asked for room") else {
            panic!("the block is in the old table");
        };
        let next = table.build_next().expect("a boxed table is always had");
        let handback = table.replace_with(next, block);
        assert!(handback.unused.is_none(), "the table was needed");
        assert!(handback.replaced.is_none(), "old block 1 is still there");
        drop(handback);
        make_room_and_insert(&mut table, key);
        // The one block that is left: finishing hands the old table back.
        let replaced = table.finish().expect("the emptied table comes back");
        assert_eq!(replaced.blocks(), 2, "it is the table that was replaced");
        assert!(!table.replacing());
        assert_eq!(table.lookup(key), Some(value(key)));
    }

    #[test]
    fn a_next_table_built_for_a_replacement_already_on_comes_back_unused() {
        let mut table = Log::new(Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: usize::MAX, max_blocks: None });
        let mut rng = SplitMix64(0x0000_0000_0000_0f67);
        // Start a replacement and leave it one block short.
        let mut started = false;
        while !started {
            let key = rng.next();
            if feistel::split(key, 1).0 != 0 {
                continue;
            }
            match table.insert(key, value(key)) {
                Ok(Insert::Done) => {}
                Ok(Insert::Replace { block: 0, in_new: false }) => {
                    let next = table.build_next().expect("a boxed table is always had");
                    drop(table.replace_with(next, 0));
                    started = true;
                }
                Ok(other) => panic!("block 0 is the only one that can be full: {other:?}"),
                Err(error) => panic!("unexpected insert error: {error:?}"),
            }
        }
        assert!(table.replacing());
        let spare = table.build_next().expect("a boxed table is always had");
        let handback = table.replace_with(spare, 0);
        let unused = handback.unused.expect("the spare table is not needed");
        assert_eq!(unused.blocks(), 8, "it would have been the next table");
        assert!(handback.replaced.is_none());
        assert_eq!(table.blocks(), 4, "the replacement in progress is untouched");
        assert!(table.replacing());
    }

    /// A consumer builds the next table outside its critical section, and
    /// another of its CPUs may finish a whole replacement in that time.  A
    /// table doubled from the one that was current then is not the double of
    /// the one it finds, and is not installed: as the "double" of a table
    /// its own size, it would give every moved block one block where the
    /// move counts on two.
    #[test]
    fn a_next_table_doubled_from_a_table_replaced_since_comes_back_unused() {
        let mut table = Log::new(Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: usize::MAX, max_blocks: None });
        let mut model = BTreeMap::new();
        for key in 1..=12u64 {
            put(&mut table, key);
            model.insert(key, value(key));
        }
        assert_eq!(table.blocks(), 2, "twelve keys fit the first table, home-only");

        // What one CPU builds, and what another does before it is installed.
        let next = table.build_next().expect("a boxed table is always had");
        assert_eq!(next.blocks(), 4);
        drop(table.replace_with(table.build_next().expect("a boxed table is always had"), 0));
        drop(table.finish());
        assert_eq!(table.blocks(), 4);
        assert!(!table.replacing());

        let handback = table.replace_with(next, 0);
        let unused = handback.unused.expect("a table the size of the one it finds is not its double");
        assert_eq!(unused.blocks(), 4, "and it is the one that was built");
        assert!(handback.replaced.is_none());
        assert_eq!(table.blocks(), 4, "nothing was installed");
        assert!(!table.replacing(), "no replacement is on");
        drop(unused);
        check(&table, &model, &[13, 14]);

        // Doubled from the table that is there, the next one is taken.
        let next = table.build_next().expect("a boxed table is always had");
        let handback = table.replace_with(next, 0);
        assert!(handback.unused.is_none(), "the double of the current table");
        assert_eq!(table.blocks(), 8);
        assert!(table.replacing());
        drop(table.finish());
        check(&table, &model, &[13, 14]);
    }

    /// A block never holds more than two blocks' worth.  Keys that all land
    /// in one block would otherwise give it a chain as long as the banks,
    /// and the block's move would need the new table's.  The entry that
    /// would be past two blocks' worth asks for the block's move instead,
    /// and the table grows until the keys fit; every block of every table
    /// along the way holds at most that much, so a move never needs a bank.
    #[test]
    fn a_block_never_holds_more_than_two_blocks_worth() {
        // Banks from the first table, so that a chain can exist at all.
        let mut table = Log::new(Growth { start_blocks: 4, banked_from: 4, grow_percent: 85, inserts_per_step: usize::MAX, max_blocks: None });
        let mut rng = SplitMix64(0x0000_0000_0000_1c0f);
        let mut model = BTreeMap::new();
        let mut moves = 0;
        while model.len() < miri_scaled(400, 40) {
            let key = rng.next();
            if feistel::split(key, 2).0 != 0 {
                continue; // not a key of block 0 at four blocks
            }
            let before = table.blocks();
            put(&mut table, key);
            model.insert(key, value(key));
            if table.blocks() != before {
                moves += 1;
            }
            for (name, part) in [("the old table's", table.old.get()), ("the current table's", table.current.get())] {
                if let Some(part) = part {
                    for block in 0..part.blocks() {
                        let load = part.block_load(block);
                        assert!(load <= 2 * super::super::HOME_SLOTS, "{name} block {block} holds {load} entries");
                    }
                }
            }
        }
        // Twice under Miri's forty keys, more with four hundred.
        assert!(moves >= 2, "the keys of one block made the table grow ({moves} doublings)");
        drop(table.finish());
        check(&table, &model, &[1, 2, 3]);
    }

    #[test]
    fn each_old_block_maps_onto_exactly_two_new_blocks() {
        let mut rng = SplitMix64(0x0000_0000_0000_0b27);
        for bits in [0u32, 1, 3, 9, 17] {
            for _ in 0..miri_scaled(4_000, 100) {
                let key = rng.next();
                let (old, _) = feistel::split(key, bits);
                let (new, _) = feistel::split(key, bits + 1);
                assert!(
                    new == old || new == old + (1 << bits),
                    "key {key:#x}: old block {old}, new block {new} at {bits} bits"
                );
            }
        }
    }

    #[test]
    fn small_tables_have_no_banks_until_the_threshold() {
        let growth = small_growth();
        let mut table = Log::new(growth);
        put(&mut table, 1);
        assert_eq!((table.blocks(), table.has_banks()), (growth.start_blocks, false));
        let mut key = 2;
        while table.blocks() < growth.banked_from {
            put(&mut table, key);
            key += 1;
            assert!(table.blocks() <= growth.banked_from, "a doubling lands on the threshold, never past it");
        }
        assert!(table.has_banks(), "from {} blocks a table has banks", growth.banked_from);
    }

    #[test]
    fn a_walk_during_a_replacement_reads_old_then_new_and_misses_nothing() {
        // No step ever falls due: the replacement goes as far as the
        // consumer pushes it and stops there.
        let growth = Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: usize::MAX, max_blocks: None };
        let mut table = Log::new(growth);
        let mut model = BTreeMap::new();
        // Keys of old block 0 only, until the block is full: the insert
        // that finds it full asks for block 0 to be moved, and moving it
        // leaves the table replaced by exactly one block.
        let mut rng = SplitMix64(0x0000_0000_0000_0c37);
        let mut started = false;
        let mut taken = 0;
        while !started {
            let key = rng.next();
            if feistel::split(key, 1).0 != 0 {
                continue;
            }
            match table.insert(key, value(key)) {
                Ok(Insert::Done) => {}
                Ok(Insert::Replace { block: 0, in_new: false }) => {
                    let next = table.build_next().expect("a boxed table is always had");
                    drop(table.replace_with(next, 0));
                    started = true;
                    assert_eq!(table.insert(key, value(key)), Ok(Insert::Done), "the key's block has moved");
                }
                Ok(other) => panic!("block 0 is the only one that can be full: {other:?}"),
                Err(error) => panic!("unexpected insert error: {error:?}"),
            }
            model.insert(key, value(key));
            taken += 1;
        }
        assert_eq!(taken, 17, "sixteen keys fill the block and the seventeenth asks for the move");
        assert!(table.replacing(), "with no step due, old block 1 is still there");
        assert_eq!(table.blocks_to_move(), 1, "only block 0 was moved");
        assert_eq!(table.blocks(), 4, "the new table");
        // Ten more keys of the same old block go to the new table, where
        // no block can fill; the replacement stays one block short.
        for _ in 0..10 {
            let key = loop {
                let key = rng.next();
                if feistel::split(key, 1).0 == 0 {
                    break key;
                }
            };
            assert_eq!(table.insert(key, value(key)), Ok(Insert::Done));
            model.insert(key, value(key));
        }
        assert!(table.replacing(), "still one block to move");
        check(&table, &model, &[]);
        drop(table.finish());
        assert!(!table.replacing());
        check(&table, &model, &[]);
    }

    #[test]
    fn remove_and_replace_during_a_replacement_reach_the_right_table() {
        let mut table = Log::new(small_growth());
        let mut model = BTreeMap::new();
        for key in 0..400u64 {
            put(&mut table, key);
            model.insert(key, value(key));
        }
        // Mid-replacement (a step is due, old blocks are left): remove keys
        // from moved blocks and from blocks still in the old table.
        if table.step_due() {
            let left = table.blocks_to_move();
            assert!(left >= 1);
            let removed: Vec<u64> = (0..400).filter(|k| table.lookup(*k).is_some()).take(37).collect();
            for &key in &removed {
                assert!(table.remove(key));
                model.remove(&key);
            }
            for &key in &removed {
                assert_eq!(table.lookup(key), None);
            }
            put(&mut table, 400);
            model.insert(400, value(400));
            check(&table, &model, &removed);
            drop(table.finish());
            check(&table, &model, &removed);
        }
    }

    #[test]
    fn a_block_full_in_the_new_table_asks_for_the_replacement_to_finish_first() {
        let growth = Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: usize::MAX, max_blocks: None };
        let mut table = Log::new(growth);
        let mut model = BTreeMap::new();
        // Seventeen keys of old block 0 that all share one home block in
        // the doubled table: sixteen fill the new block they move to, and
        // the seventeenth finds that new block full while the replacement
        // is still one block short.
        let mut rng = SplitMix64(0x0000_0000_0000_0d47);
        let mut taken = 0;
        let mut asked_in_new = false;
        while taken < 17 {
            let key = rng.next();
            if feistel::split(key, 1).0 != 0 || feistel::split(key, 2).0 != 0 {
                continue;
            }
            loop {
                match table.insert(key, value(key)) {
                    Ok(Insert::Done) => break,
                    Ok(Insert::Replace { block: 0, in_new }) => {
                        if in_new {
                            asked_in_new = true;
                        }
                        make_room(&mut table, 0, in_new);
                    }
                    Ok(other) => panic!("block 0 is the only block these keys meet: {other:?}"),
                    Err(error) => panic!("unexpected insert error: {error:?}"),
                }
            }
            model.insert(key, value(key));
            taken += 1;
        }
        assert!(asked_in_new, "the seventeenth key found the new block full");
        check(&table, &model, &[]);
        drop(table.finish());
        check(&table, &model, &[]);
    }

    #[test]
    fn clear_forgets_everything_and_the_table_starts_over() {
        let mut table = Log::new(small_growth());
        for key in 0..200u64 {
            put(&mut table, key);
        }
        assert!(table.len() == 200 && table.blocks() > 4);
        table.clear();
        assert_eq!((table.len(), table.blocks(), table.replacing()), (0, 0, false));
        assert!(table.needs_table());
        assert_eq!(table.lookup(5), None);
        put(&mut table, 5);
        assert_eq!(table.lookup(5), Some(value(5)));
        assert_eq!(table.blocks(), small_growth().start_blocks);
    }

    #[test]
    fn an_insert_reports_a_duplicate_and_the_count_follows_removes() {
        let mut table = Log::new(small_growth());
        put(&mut table, 9);
        assert_eq!(table.insert(9, value(9)), Err(TphtError::Exists));
        assert_eq!(table.len(), 1);
        assert!(table.remove(9));
        assert!(!table.remove(9));
        assert_eq!(table.len(), 0);
    }

    /// Every step changes the structure's generation, and it is even
    /// again once the step is over.
    #[test]
    fn every_step_changes_the_structures_generation() {
        let mut table = Log::new(Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: 1, max_blocks: None });
        fn generation(table: &Log) -> u64 {
            table.structure.load(Ordering::Relaxed)
        }
        let start = generation(&table);
        let first = table.build_first().expect("a boxed table is always had");
        drop(table.install_first(first));
        assert_eq!(generation(&table), start + 2);
        let next = table.build_next().expect("a boxed table is always had");
        drop(table.replace_with(next, 0));
        assert_eq!(generation(&table), start + 4);
        assert!(table.replacing());
        // No insert has passed, so no block is due: a step does nothing.
        assert!(table.step().is_none());
        assert_eq!(generation(&table), start + 4, "and is no change");
        drop(table.finish());
        assert_eq!(generation(&table), start + 6);
        assert!(!table.replacing());
        table.clear();
        assert_eq!(generation(&table) & 1, 0, "even after a clear");
        assert!(generation(&table) > start + 6, "and a clear is a change for a reader to see");
    }

    /// `remove` needs no writer: two threads remove their own keys at once.
    #[test]
    fn removals_from_two_threads_each_take_their_own_keys() {
        let threads = miri_scaled(2, 2);
        let per_thread = miri_scaled(2_000, 40);
        let mut table = Log::new(small_growth());
        for thread in 0..threads {
            for i in 0..per_thread {
                put(&mut table, ((thread as u64) << 40) | i as u64);
            }
        }
        let table = Arc::new(table);
        std::thread::scope(|scope| {
            for thread in 0..threads {
                let table = Arc::clone(&table);
                scope.spawn(move || {
                    for i in 0..per_thread {
                        let key = ((thread as u64) << 40) | i as u64;
                        assert!(table.remove(key), "thread {thread}: key {i} is removed once");
                    }
                });
            }
        });
        assert_eq!(table.len(), 0, "every key is removed, counted once each");
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "a growing table's value starts with its key")]
    fn an_insert_whose_value_does_not_start_with_its_key_is_refused() {
        let mut table = Log::new(Growth::LOG);
        let _ = table.insert(1, [2, 3]);
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "a growing table's value starts with its key")]
    fn an_in_place_insert_whose_value_does_not_start_with_its_key_is_refused() {
        let table = Log::new(Growth::LOG);
        let _ = table.insert_in_place(1, [2, 3]);
    }

    /// A table with room for everything the tests below place — home-only,
    /// sixteen slots a block — and no step ever due: placements meet no
    /// structural change.
    fn roomy() -> Log {
        let table = Log::new(Growth { start_blocks: miri_scaled(2048, 16), banked_from: usize::MAX, grow_percent: 100, inserts_per_step: usize::MAX, max_blocks: None });
        drop(table.install_first(table.build_first().expect("a boxed table is always had")));
        table
    }

    /// The module's insert tests, through the shared reference: `Now` where
    /// `insert` says `Done`, `There` where it says `Exists`, and a value
    /// that is not the one offered.
    #[test]
    fn an_insert_in_place_answers_as_insert_does() {
        let table = Log::new(small_growth());
        drop(table.install_first(table.build_first().expect("a boxed table is always had")));
        assert_eq!(table.insert_in_place(9, value(9)), Ok(Placed::Now));
        assert_eq!(table.insert_in_place(9, [9, 99]), Ok(Placed::There(value(9))), "the value that is, not the one offered");
        assert_eq!(table.len(), 1, "the second placed nothing");
        assert!(table.remove(9));
        assert_eq!(table.insert_in_place(9, [9, 99]), Ok(Placed::Now), "removed, the place is open again");
        assert_eq!(table.lookup(9), Some([9, 99]));
        // No table yet: room is asked for, and `block` is 0.
        let empty = Log::new(small_growth());
        assert_eq!(empty.insert_in_place(1, value(1)), Ok(Placed::Full { block: 0, in_new: false }));
    }

    /// A step under a placement: the entry moved with its block is found,
    /// and counted once.
    #[test]
    fn a_placement_a_move_ran_under_finds_its_entry_and_counts_it_once() {
        let mut table = Log::new(Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: usize::MAX, max_blocks: None });
        let mut model = BTreeMap::new();
        // Keys of old block 0 until the insert that finds it full; moving
        // that block leaves block 1 of the old table in place.
        let mut rng = SplitMix64(0x0000_0000_0000_1d07);
        while !table.replacing() {
            let key = rng.next();
            if feistel::split(key, 1).0 != 0 {
                continue;
            }
            make_room_and_insert(&mut table, key);
            model.insert(key, value(key));
        }
        assert_eq!(table.blocks_to_move(), 1, "old block 1 is still there");
        let key = loop {
            let key = rng.next();
            if feistel::split(key, 1).0 == 1 {
                break key;
            }
        };
        assert_eq!(table.lookup(key), None);
        table.a_step_runs_under_the_next_read(1, key, 0);
        let placed = table.insert_in_place(key, value(key)).expect("a boxed table is always had");
        assert!(matches!(placed, Placed::There(v) if v == value(key)), "the entry moved with its block: {placed:?}");
        assert!(!table.replacing(), "the last old block moved");
        assert_eq!(table.len(), model.len() as u64 as usize + 1, "counted once");
        model.insert(key, value(key));
        check(&table, &model, &[]);
    }

    /// A step under a placement: the entry the move's second loop took, as
    /// one that landed after its copy, is placed again, and counted once.
    #[test]
    fn a_placement_a_move_left_behind_is_placed_again_and_counted_once() {
        let mut table = Log::new(Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: usize::MAX, max_blocks: None });
        let mut model = BTreeMap::new();
        let mut rng = SplitMix64(0x0000_0000_0000_1d17);
        while !table.replacing() {
            let key = rng.next();
            if feistel::split(key, 1).0 != 0 {
                continue;
            }
            make_room_and_insert(&mut table, key);
            model.insert(key, value(key));
        }
        let key = loop {
            let key = rng.next();
            if feistel::split(key, 1).0 == 1 {
                break key;
            }
        };
        table.a_step_runs_under_the_next_read(2, key, 0);
        assert_eq!(table.insert_in_place(key, value(key)), Ok(Placed::Now), "placed again, in the table that is");
        assert_eq!(table.lookup(key), Some(value(key)));
        assert_eq!(table.len(), model.len() + 1, "counted once");
        model.insert(key, value(key));
        check(&table, &model, &[]);
    }

    /// A step under a placement loses the entry, and the run that follows
    /// asks for room instead of placing again: the lost entry's count goes
    /// with it.  (Found by the every-CPU test under load, one run in a
    /// hundred.)
    #[test]
    fn a_placement_a_step_lost_is_not_counted_when_the_next_run_asks_for_room() {
        let mut table = Log::new(Growth { start_blocks: 2, banked_from: 2, grow_percent: 85, inserts_per_step: usize::MAX, max_blocks: None });
        let mut model = BTreeMap::new();
        let mut rng = SplitMix64(0x0000_0000_0000_1d47);
        // Keys of old block 0 until the table is at its percentage: that
        // insert starts a replacement, which moves block 0 and stops one
        // block short.
        loop {
            let key = loop {
                let key = rng.next();
                if feistel::split(key, 1).0 == 0 {
                    break key;
                }
            };
            match table.insert(key, value(key)) {
                Ok(Insert::Done) => {}
                Ok(Insert::Replace { block: 0, in_new: false }) => {
                    let next = table.build_next().expect("a boxed table is always had");
                    drop(table.replace_with(next, 0));
                    break;
                }
                other => panic!("block 0 at its percentage is the only answer: {other:?}"),
            }
            model.insert(key, value(key));
        }
        assert!(table.replacing() && table.blocks_to_move() == 1, "old block 1 waits");
        // The new table to its percentage while the old one waits: more
        // keys of the moved block go to the new one, and `insert` does not
        // look at the percentage while a replacement is on.
        while table.len() < 4 * HOME_SLOTS * 85 / 100 {
            let key = loop {
                let key = rng.next();
                if feistel::split(key, 1).0 == 0 {
                    break key;
                }
            };
            assert_eq!(table.insert(key, value(key)), Ok(Insert::Done));
            model.insert(key, value(key));
        }
        // A key of the waiting block: placed into the old table, then lost
        // by the move that ends the replacement — and the next run finds
        // the new table at its percentage.
        let key = loop {
            let key = rng.next();
            if feistel::split(key, 1).0 == 1 {
                break key;
            }
        };
        let before = table.len();
        table.a_step_runs_under_the_next_read(2, key, 0);
        assert!(matches!(table.insert_in_place(key, value(key)), Ok(Placed::Full { block: _, in_new: false })));
        assert!(!table.replacing(), "the move ended the replacement");
        assert_eq!(table.lookup(key), None, "the entry was lost");
        assert_eq!(table.len(), before, "and is not counted");
        check(&table, &model, &[key]);
    }

    /// A step under a removal: the move had copied the entry before the
    /// removal took the original, and the second run meets the copy.  One
    /// entry leaves, and the count says so once.
    #[test]
    fn a_removal_a_move_ran_under_takes_the_entry_once() {
        let mut table = Log::new(Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: usize::MAX, max_blocks: None });
        let mut model = BTreeMap::new();
        let mut rng = SplitMix64(0x0000_0000_0000_1d27);
        while !table.replacing() {
            let key = rng.next();
            if feistel::split(key, 1).0 != 0 {
                continue;
            }
            make_room_and_insert(&mut table, key);
            model.insert(key, value(key));
        }
        let key = make_room_and_insert_key_of_old_block_1(&mut table, &mut model, &mut rng);
        assert_eq!(table.blocks_to_move(), 1, "old block 1 still holds the key");
        table.a_step_runs_under_the_next_read(3, key, value(key)[1]);
        assert!(table.remove(key));
        assert!(!table.replacing(), "the last old block moved");
        assert_eq!(table.lookup(key), None, "the copy went too");
        model.remove(&key);
        assert_eq!(table.len(), model.len(), "the entry left once");
        check(&table, &model, &[key]);
    }

    /// A key of the old table's block 1, placed while block 0's move has
    /// the replacement one block short.
    fn make_room_and_insert_key_of_old_block_1(table: &mut Log, model: &mut BTreeMap<u64, [u64; 2]>, rng: &mut SplitMix64) -> u64 {
        loop {
            let key = rng.next();
            if feistel::split(key, 1).0 != 1 {
                continue;
            }
            make_room_and_insert(table, key);
            model.insert(key, value(key));
            return key;
        }
    }

    /// A lock-free removal that lands between a move's two loops takes the
    /// entry the move just copied.  The move does not insist on it: the
    /// copy is the removal's to find again, and it is what stays.
    #[test]
    fn a_move_lets_a_removal_have_the_entry_it_copied() {
        let mut table = Log::new(Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: usize::MAX, max_blocks: None });
        let mut model = BTreeMap::new();
        let mut rng = SplitMix64(0x0000_0000_0000_1d37);
        while !table.replacing() {
            let key = rng.next();
            if feistel::split(key, 1).0 != 0 {
                continue;
            }
            make_room_and_insert(&mut table, key);
            model.insert(key, value(key));
        }
        let key = make_room_and_insert_key_of_old_block_1(&mut table, &mut model, &mut rng);
        let before = table.len();
        AFTER_THE_COPY.with(|armed| armed.set((4, key)));
        drop(table.finish());
        assert!(!table.replacing());
        assert_eq!(table.lookup(key), Some(value(key)), "the copy is what stays");
        assert_eq!(table.len(), before, "the count follows the entries");
        check(&table, &model, &[]);
    }

    /// Disjoint keys, placed from two threads into a table with room: every
    /// one goes in, each is found, and the count is exact.
    #[test]
    fn placements_from_two_threads_each_take_their_own_keys() {
        let threads = miri_scaled(2, 2);
        let per_thread = miri_scaled(2_000, 20);
        let table = Arc::new(roomy());
        std::thread::scope(|scope| {
            for thread in 0..threads {
                let table = Arc::clone(&table);
                scope.spawn(move || {
                    for i in 0..per_thread {
                        let key = ((thread as u64) << 40) | i as u64;
                        assert_eq!(table.insert_in_place(key, value(key)), Ok(Placed::Now), "thread {thread}: key {i}");
                    }
                });
            }
        });
        let mut model = BTreeMap::new();
        for thread in 0..threads {
            for i in 0..per_thread {
                let key = ((thread as u64) << 40) | i as u64;
                model.insert(key, value(key));
            }
        }
        check(&table, &model, &[1 << 62]);
    }

    /// The same keys from two threads, each offering its own value: a key
    /// goes in once — one `Now` a key — and every other answer names the
    /// value that went in.
    #[test]
    fn the_same_keys_from_two_threads_go_in_once() {
        let keys = miri_scaled(500, 30);
        let table = Arc::new(roomy());
        let nows = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for thread in 0..2u64 {
                let table = Arc::clone(&table);
                let nows = &nows;
                scope.spawn(move || {
                    for key in 0..keys as u64 {
                        let offered = [key, (key.wrapping_mul(31) | 1) ^ (thread << 60)];
                        match table.insert_in_place(key, offered) {
                            Ok(Placed::Now) => {
                                nows.fetch_add(1, Ordering::Relaxed);
                            }
                            Ok(Placed::There(existing)) => {
                                let other = [key, (key.wrapping_mul(31) | 1) ^ ((1 - thread) << 60)];
                                assert_eq!(existing, other, "the other thread's value, not this one's offer");
                            }
                            other => panic!("a table with room: {other:?}"),
                        }
                    }
                });
            }
        });
        assert_eq!(nows.load(Ordering::Relaxed), keys as usize, "one placement a key");
        assert_eq!(table.len(), keys as usize);
        for key in 0..keys as u64 {
            let found = table.lookup(key).expect("every key is in");
            assert!(found[1] == (key.wrapping_mul(31) | 1) || found[1] == ((key.wrapping_mul(31) | 1) ^ (1 << 60)));
        }
    }

    /// The consumer's protocol with inserts from every CPU (plan 09-05b's
    /// page map), as the mapping log runs it: a step due after a placement
    /// and a placement that asks for room both run under the consumer's
    /// lock through the shared reference, a next table is built outside it,
    /// and the tables a step hands back are freed once no reader can be in
    /// them — after the threads.
    struct EveryCpu {
        table: Log,
        lock: std::sync::Mutex<()>,
    }

    /// What one CPU's placements hand back.  Each CPU frees its own once
    /// every CPU is done: a retired table is not `Send`, and never needs
    /// to be — the CPU that steps frees what the step handed back, after
    /// the readers have left.
    type Handed = Vec<Retired<2, BoxedStore<2>>>;

    fn place_from_any_cpu(shared: &EveryCpu, handed: &mut Handed, key: u64) -> Placed<2> {
        loop {
            match shared.table.insert_in_place(key, value(key)) {
                Ok(placed @ (Placed::Now | Placed::There(_))) => {
                    // A step due is run now, under the lock: a replacement
                    // left waiting while inserts pour into the new table
                    // finds its banks full.
                    if shared.table.step_due() {
                        let _step = shared.lock.lock().unwrap();
                        handed.extend(shared.table.step());
                    }
                    return placed;
                }
                Ok(Placed::Full { block, in_new }) => {
                    if shared.table.needs_table() {
                        // Built outside the lock, installed inside it.
                        let first = shared.table.build_first().expect("a boxed table is always had");
                        let _step = shared.lock.lock().unwrap();
                        handed.extend(shared.table.install_first(first));
                        continue;
                    }
                    if in_new {
                        let _step = shared.lock.lock().unwrap();
                        handed.extend(shared.table.finish());
                        continue;
                    }
                    if shared.table.replacing() {
                        let _step = shared.lock.lock().unwrap();
                        handed.extend(shared.table.move_to(block));
                        continue;
                    }
                    let next = shared.table.build_next().expect("a boxed table is always had");
                    let _step = shared.lock.lock().unwrap();
                    let back = shared.table.replace_with(next, block);
                    handed.extend(back.unused);
                    handed.extend(back.replaced);
                }
                Ok(Placed::Evict { .. }) => panic!("no table in these tests has a cap"),
                Err(error) => panic!("unexpected insert error: {error:?}"),
            }
        }
    }

    /// Every CPU inserts, every CPU steps: the model is met, each key once.
    #[test]
    fn inserts_and_steps_from_every_cpu_match_a_map() {
        let threads = miri_scaled(2, 2);
        let per_thread = miri_scaled(3_000, 30);
        let shared = EveryCpu { table: Log::new(small_growth()), lock: std::sync::Mutex::new(()) };
        // How many CPUs are out of their placements — by finishing them or
        // by dying.  A CPU frees what its steps handed back once every CPU
        // is out: no reader can be in a table then.  A CPU that panicked is
        // out too, so the others go on to the scope, which reports it.
        let out = AtomicUsize::new(0);
        struct Out<'a>(&'a AtomicUsize);
        impl Drop for Out<'_> {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }
        std::thread::scope(|scope| {
            for thread in 0..threads {
                let shared = &shared;
                let out = &out;
                scope.spawn(move || {
                    let counted_out = Out(out);
                    let mut handed = Handed::new();
                    for i in 0..per_thread {
                        place_from_any_cpu(shared, &mut handed, ((thread as u64) << 40) | i as u64);
                    }
                    drop(counted_out);
                    while out.load(Ordering::SeqCst) < threads as usize {
                        std::thread::yield_now();
                    }
                    drop(handed);
                });
            }
        });
        // The replacement in progress is finished, as the consumer would;
        // its table goes back with no reader in it.
        {
            let _step = shared.lock.lock().unwrap();
            drop(shared.table.finish());
        }
        assert!(!shared.table.replacing());
        let mut model = BTreeMap::new();
        for thread in 0..threads {
            for i in 0..per_thread {
                let key = ((thread as u64) << 40) | i as u64;
                model.insert(key, value(key));
            }
        }
        check(&shared.table, &model, &[1 << 62]);
    }

    /// The steps through a shared reference, one after another as a
    /// consumer runs them: the generation moves as `&mut self` had it move.
    #[test]
    fn the_steps_through_a_shared_reference_change_the_generation() {
        let shared = EveryCpu { table: Log::new(Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: 1, max_blocks: None }), lock: std::sync::Mutex::new(()) };
        let start = shared.table.structure.load(Ordering::Relaxed);
        let first = shared.table.build_first().expect("a boxed table is always had");
        drop(shared.table.install_first(first));
        assert_eq!(shared.table.structure.load(Ordering::Relaxed), start + 2);
        assert!(shared.table.step().is_none(), "no insert has passed, so no block is due");
        let mut handed = Vec::new();
        let _ = place_from_any_cpu(&shared, &mut handed, 7);
        assert_eq!(shared.table.structure.load(Ordering::Relaxed), start + 2, "a placement with room is no step");
        drop(handed);
    }

    // ---- The cap and the clock (plan 17-01, MEM-19) -----------------------

    /// A growth with a cap of one block, home-only: nothing spills, and
    /// nothing doubles.
    fn capped_growth() -> Growth {
        Growth { start_blocks: 1, banked_from: usize::MAX, grow_percent: 85, inserts_per_step: 4, max_blocks: Some(1) }
    }

    #[test]
    fn at_the_cap_a_full_block_answers_evict() {
        let mut table = Log::new(capped_growth());
        let mut model = BTreeMap::new();
        let mut evicted = None;
        for key in 0..17u64 {
            match table.insert(key, value(key)) {
                Ok(Insert::Done) => {
                    model.insert(key, value(key));
                }
                Ok(Insert::Evict { block }) => {
                    evicted = Some((key, block));
                    break;
                }
                other => panic!("unexpected answer: {other:?}"),
            }
        }
        let (seventeenth, block) = evicted.expect("one home block holds sixteen entries, no more");
        assert_eq!((block, table.blocks(), table.len()), (0, 1, 16), "the cap is not doubled past");
        check(&table, &model, &[seventeenth]);
        // The consumer sweeps the block, takes an entry out, and the
        // seventeenth goes in where it was.
        let sweep = table.sweep_home(0, None);
        let cold = sweep.coldest()[0];
        let words = table.read_slot((0 << 4) | u32::from(cold.ptr.get() - 1)).expect("an occupied slot");
        assert!(table.remove(words[0]), "the named entry is the one removed");
        assert_eq!(table.insert(seventeenth, value(seventeenth)), Ok(Insert::Done));
        model.remove(&words[0]);
        model.insert(seventeenth, value(seventeenth));
        check(&table, &model, &[words[0]]);
    }

    #[test]
    fn below_the_cap_a_full_block_doubles() {
        let mut table = Log::new(Growth { max_blocks: Some(2), ..capped_growth() });
        let mut model = BTreeMap::new();
        let mut evicted = None;
        for key in 0..64u64 {
            match table.insert(key, value(key)) {
                Ok(Insert::Done) => {
                    model.insert(key, value(key));
                }
                Ok(Insert::Replace { block, in_new }) => {
                    assert_ne!(table.blocks(), 2, "a table at the cap is never asked to double");
                    make_room(&mut table, block, in_new);
                    drop(table.step());
                    continue;
                }
                Ok(Insert::Evict { block }) => {
                    evicted = Some(block);
                    break;
                }
                Err(error) => panic!("unexpected answer: {error:?}"),
            }
        }
        let block = evicted.expect("two blocks of sixteen home slots fill, and then evict");
        assert_eq!((block, table.blocks(), table.len()), (block, 2, 32));
        assert!(!table.has_banks(), "home-only at every size");
        check(&table, &model, &[]);
    }

    #[test]
    fn the_cache_s_growth_is_home_only_at_every_size_and_the_log_s_is_as_it_was() {
        assert_eq!(Growth::CACHE.banked_from, usize::MAX, "a cache's every entry sits in a home slot with a clock");
        assert_eq!(Growth::CACHE.max_blocks, None, "no cap until the machine's is set");
        assert_eq!(Growth::CACHE.start_blocks, 64);
        assert_eq!(
            Growth::LOG,
            Growth { start_blocks: 16, banked_from: 256, grow_percent: 85, inserts_per_step: 4, max_blocks: None }
        );
        let growth = Growth { start_blocks: miri_scaled(Growth::CACHE.start_blocks, 2), ..Growth::CACHE };
        let count = miri_scaled(2_000, 60) as u64;
        let mut table = Log::new(growth);
        let mut model = BTreeMap::new();
        for key in 0..count {
            put(&mut table, key);
            model.insert(key, value(key));
        }
        assert!(!table.has_banks());
        assert!(table.blocks() > growth.start_blocks, "a home-only table doubles at its first full block");
        check(&table, &model, &[]);
    }

    #[test]
    fn a_lookup_through_the_shard_touches_its_entry() {
        let mut table = Log::new(capped_growth());
        for key in 0..4u64 {
            put(&mut table, key);
        }
        // A plain lookup touches nothing: the lowest counter is the
        // inserted one, below the floor.  (This sweep ages the block.)
        assert_eq!(table.lookup(0), Some(value(0)));
        assert!(matches!(table.sweep_home(0, Some(8)), Sweep::Cold { len: 3, .. }));
        // A touched lookup takes every entry to fifteen: the block is young.
        for key in 0..4u64 {
            assert_eq!(table.lookup_touched(key), Some(value(key)));
        }
        assert_eq!(table.sweep_home(0, Some(8)), Sweep::Young { lowest: 15 });
        assert_eq!(table.len(), 4, "a touch changes no count");
    }

    #[test]
    fn insert_in_place_exact_reports_now_when_step_moves_entry() {
        let mut table = Log::new(Growth {
            start_blocks: 2,
            banked_from: 64,
            grow_percent: 85,
            inserts_per_step: usize::MAX,
            max_blocks: None,
        });
        let mut model = BTreeMap::new();
        let mut rng = SplitMix64(0x0000_0000_0000_1d07);
        while !table.replacing() {
            let key = rng.next();
            if feistel::split(key, 1).0 != 0 {
                continue;
            }
            make_room_and_insert(&mut table, key);
            model.insert(key, value(key));
        }
        let key = loop {
            let key = rng.next();
            if feistel::split(key, 1).0 == 1 {
                break key;
            }
        };
        table.a_step_runs_under_the_next_read(1, key, 0);
        assert_eq!(table.insert_in_place_exact(key, value(key)), Ok(Placed::Now));
        assert_eq!(table.insert_in_place_exact(key, value(key)), Ok(Placed::There(value(key))));
        assert!(table.compare_exchange_value(key, value(key), [key, 999]));
        assert!(!table.compare_exchange_value(key, value(key), [key, 888]));
        assert_eq!(table.lookup(key), Some([key, 999]));
        assert_eq!(table.len(), model.len() + 1);
    }
}
