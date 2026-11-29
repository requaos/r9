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
//! **Reads are lock-free; writes and steps are the consumer's to serialise.**
//! [`GrowingTpht::lookup`], [`GrowingTpht::remove`] and
//! [`GrowingTpht::for_each`] take `&self` and take no lock of their own
//! beyond a home block's seqlock.  [`GrowingTpht::insert`] and the methods
//! that change the structure — [`GrowingTpht::replace_with`],
//! [`GrowingTpht::move_to`] and [`GrowingTpht::step`], of which
//! [`GrowingTpht::finish`] is a run — take `&mut self`.  In Rust that is the
//! whole contract: no `&self` is live beside a `&mut self`.  A consumer that
//! lets another CPU read while it writes, through its own discipline (a
//! kernel), has three things to know, and the rest follows from them:
//!
//! - *The structure is a seqlock.*  `structure` is odd while a step runs and
//!   changes with every step; a lookup or a removal reads it before and
//!   after and starts again if it changed, so a block moved under a read is
//!   never taken for an absent key.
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
//!   empties it returns it, for the consumer to free once no reader can be
//!   in it.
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
use core::ptr::null_mut;
use core::sync::atomic::fence;
use core::sync::atomic::{AtomicPtr, AtomicU64, AtomicUsize, Ordering};

use super::feistel;
use super::flattened::{FlattenedTphtShard, banks_for_occupancy};
use super::store::TphtStore;
use super::{HOME_SLOTS, NoProbe, TphtError};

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
}

impl Growth {
    /// The mapping log's sizing: 16 blocks (two frames) without banks to
    /// start; banks and doubling at 85% from 256 blocks; one old block moved
    /// every four inserts during a replacement.
    pub const LOG: Growth = Growth { start_blocks: 16, banked_from: 256, grow_percent: 85, inserts_per_step: 4 };

    /// The page cache's sizing: 64 blocks to start; banks and doubling at
    /// 85% from 256 blocks, as the log's; one old block moved every four
    /// inserts during a replacement.
    pub const CACHE: Growth = Growth { start_blocks: 64, banked_from: 256, grow_percent: 85, inserts_per_step: 4 };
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
}

/// What a step hands back, for the consumer to free once no reader can be in
/// it.
pub struct Handback<const WORDS: usize, S: TphtStore<WORDS>> {
    /// A table the step did not need: a replacement was already on, or the
    /// table is not the double of the one it would replace.
    pub unused: Option<Table<WORDS, S>>,
    /// The table a replacement has emptied.
    pub replaced: Option<Table<WORDS, S>>,
}

/// One owned table, published to lock-free readers by an atomic pointer.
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
        // SAFETY: the pointer is null, or was produced by `Box::into_raw`
        // in `set` for a box this slot owns; the box is released only by
        // `take`, which a caller reaches through `&mut self` or the slot's
        // drop, and either excludes a live `&self` borrow of the slot.
        unsafe { self.pointer.load(Ordering::Acquire).as_ref() }
    }

    /// Put `table` in the slot, which must be empty.  Only from the
    /// owner's `&mut self` methods, like `take`.
    fn set(&mut self, table: Table<WORDS, S>) {
        // (`Box::into_raw` is safe: it only passes ownership to the pointer.)
        let pointer = Box::into_raw(Box::new(table));
        self.pointer.store(pointer, Ordering::Release);
    }

    /// Take the table out, if any.  It takes `&mut self`, so the borrow
    /// checker keeps every `get` reference from outliving it.
    fn take(&mut self) -> Option<Table<WORDS, S>> {
        let pointer = self.pointer.swap(null_mut(), Ordering::AcqRel);
        if pointer.is_null() {
            return None;
        }
        // SAFETY: a non-null pointer was stored by `set` from
        // `Box::into_raw`, and the swap took it: this is the one release.
        Some(*unsafe { Box::from_raw(pointer) })
    }
}

impl<const WORDS: usize, S: TphtStore<WORDS>> Drop for Slot<WORDS, S> {
    fn drop(&mut self) {
        drop(self.take());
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
        self.stable(|me| {
            if let Some(old) = me.old.get()
                && home_block(key, old.blocks()) >= me.watermark.load(Ordering::Relaxed)
            {
                return old.get(key);
            }
            me.current.get()?.get(key)
        })
    }

    /// Remove the entry under `key`; whether one was removed.  Lock-free,
    /// like [`Self::lookup`]: a block moved under a removal makes it start
    /// again, so the entry is removed from wherever it ended up.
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
                removed = true;
                me.len.fetch_sub(1, Ordering::Relaxed);
            }
        });
        removed
    }

    /// Insert `value` under `key` without changing the structure.
    ///
    /// For the consumer's serialised writers.  A consumer that must not
    /// take a store's memory inside its critical section installs the first
    /// table with [`Self::build_first`] and [`Self::install_first`]
    /// beforehand; built here otherwise.  `Err(Exists)` when the key is
    /// present (this is not
    /// an upsert: remove first).  `Ok(Insert::Replace { .. })` when the
    /// table must make room; the consumer then runs the protocol the
    /// variant's documentation names, and calls this again.
    /// [`TphtError::NoMemory`] when a table cannot be built.
    pub fn insert(&mut self, key: u64, value: [u64; WORDS]) -> Result<Insert, TphtError> {
        debug_assert_eq!(value[0], key, "a growing table's value starts with its key");
        if self.needs_table() {
            self.current.set(self.build_first()?);
        }
        if self.old.get().is_none()
            && let Some(current) = self.current.get()
            && current.banked
            && self.len() >= current.blocks() * HOME_SLOTS * usize::from(self.growth.grow_percent) / 100
        {
            return Ok(Insert::Replace { block: home_block(key, current.blocks()), in_new: false });
        }
        let in_old = self
            .old
            .get()
            .is_some_and(|old| home_block(key, old.blocks()) >= self.watermark.load(Ordering::Relaxed));
        let (table, in_new) = match (in_old, self.old.get(), self.current.get()) {
            (true, Some(old), _) => (old, false),
            (_, _, Some(current)) => (current, self.old.get().is_some()),
            _ => unreachable!("a table is built above"),
        };
        let home = home_block(key, table.blocks());
        // A block never holds more than a doubled table can take over at
        // home, two blocks' worth: that is what makes `move_one`'s premise
        // hold for every distribution of keys, not only for spread ones.
        // The entry that would be past it asks for its block to be moved (or
        // the table doubled) instead of a place at the end of the chain.
        if table.shard.block_holds_two_blocks_worth(home) {
            return Ok(Insert::Replace { block: home, in_new });
        }
        match table.shard.insert(key, value, |candidate| candidate[0] == key) {
            Ok(_) => {
                self.len.fetch_add(1, Ordering::Relaxed);
                self.inserts_since_step.fetch_add(1, Ordering::Relaxed);
                Ok(Insert::Done)
            }
            Err(TphtError::HomeFull | TphtError::BanksFull) => {
                Ok(Insert::Replace { block: home, in_new })
            }
            Err(error) => Err(error),
        }
    }

    /// Build the first table.  Allocates; changes nothing.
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
    pub fn install_first(&mut self, first: Table<WORDS, S>) -> Option<Table<WORDS, S>> {
        self.stepped(|me| {
            if me.current.get().is_none() {
                me.current.set(first);
                None
            } else {
                Some(first)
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
    pub fn replace_with(&mut self, next: Table<WORDS, S>, block: usize) -> Handback<WORDS, S> {
        self.stepped(|me| {
            let mut handback = Handback::default();
            match me.current.take() {
                Some(previous) if me.old.get().is_none() && next.blocks() == previous.blocks() * 2 => {
                    me.old.set(previous);
                    me.current.set(next);
                    me.watermark.store(0, Ordering::Relaxed);
                    me.inserts_since_step.store(0, Ordering::Relaxed);
                }
                Some(previous) => {
                    me.current.set(previous);
                    handback.unused = Some(next);
                }
                None => handback.unused = Some(next),
            }
            handback.replaced = me.move_up_to(block + 1);
            handback
        })
    }

    /// Move the old blocks up to and including `block` (in the old table's
    /// numbering) while a replacement is in progress.  Nothing otherwise.
    pub fn move_to(&mut self, block: usize) -> Option<Table<WORDS, S>> {
        self.stepped(|me| me.move_up_to(block + 1))
    }

    /// Move one old block, once `inserts_per_step` inserts have passed
    /// since the last move.  The replaced table comes back when its last
    /// block has moved.
    pub fn step(&mut self) -> Option<Table<WORDS, S>> {
        if !self.step_due() {
            return None;
        }
        self.inserts_since_step.store(0, Ordering::Relaxed);
        self.stepped(Self::move_one)
    }

    /// Move every old block that is left.  The replaced table comes back.
    pub fn finish(&mut self) -> Option<Table<WORDS, S>> {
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
        drop(self.current.take());
        drop(self.old.take());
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
            if self.structure.load(Ordering::Relaxed) == before {
                return value;
            }
        }
    }

    /// Run `step` as one change of the structure: the generation is odd
    /// while it runs, and even and new when it has.
    fn stepped<T>(&mut self, step: impl FnOnce(&mut Self) -> T) -> T {
        let generation = self.structure.load(Ordering::Relaxed);
        self.structure.store(generation + 1, Ordering::Relaxed);
        // A release store orders what came before it, not what follows: the
        // fence is what puts the odd value before every write of the step.
        // Without it a reader could meet a step's write, read the old even
        // value, and take the half-changed structure for whole.
        fence(Ordering::Release);
        let value = step(self);
        self.structure.store(generation + 2, Ordering::Release);
        value
    }

    /// Move the old blocks below `up_to`.  The table a replacement has
    /// emptied comes back.
    fn move_up_to(&mut self, up_to: usize) -> Option<Table<WORDS, S>> {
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
    fn move_one(&mut self) -> Option<Table<WORDS, S>> {
        let block = self.watermark.load(Ordering::Relaxed);
        let old = self.old.get()?;
        let current = self.current.get().expect("a table is being replaced, so one is waiting");
        let mut moved = |key: u64, value: [u64; WORDS]| {
            current
                .shard
                .insert(key, value, |candidate| candidate[0] == key)
                .expect("a doubled table has room for the block it takes over");
        };
        old.shard.for_each_home_in_block(block, |value: [u64; WORDS]| moved(value[0], value));
        old.shard.for_each_spilled_in_block(block, &mut moved);
        let mut gone = |key: u64, _value: [u64; WORDS]| {
            debug_assert!(old.shard.remove(key, |candidate| candidate[0] == key), "a moved entry is still in the old block");
        };
        old.shard.for_each_home_in_block(block, |value: [u64; WORDS]| gone(value[0], value));
        old.shard.for_each_spilled_in_block(block, &mut gone);
        let moved = self.watermark.fetch_add(1, Ordering::Relaxed) + 1;
        if moved == old.blocks() {
            self.old.take()
        } else {
            None
        }
    }
}

impl<const WORDS: usize, S: TphtStore<WORDS>> Drop for GrowingTpht<WORDS, S> {
    fn drop(&mut self) {
        drop(self.current.take());
        drop(self.old.take());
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
        let mut table = Log::new(Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: 1 });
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
        let mut table = Log::new(Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: usize::MAX });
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
        let mut table = Log::new(Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: usize::MAX });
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
        let mut table = Log::new(Growth { start_blocks: 4, banked_from: 4, grow_percent: 85, inserts_per_step: usize::MAX });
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
        let growth = Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: usize::MAX };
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
        let growth = Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: usize::MAX };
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
        let mut table = Log::new(Growth { start_blocks: 2, banked_from: 64, grow_percent: 85, inserts_per_step: 1 });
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
}
