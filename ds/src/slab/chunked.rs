//! Chunked slab: a growable table of owned values in fixed-size heap chunks.
//!
//! [`ChunkedSlab`] holds `Option<T>` slots in chunks of `CHUNK` slots each,
//! with the occupied indices in a [`RoaringBitmap`]: the lowest free index
//! is `next_absent(0)` and the highest occupied one is `last()`.
//!
//! **Growth never moves a slot.**  Each chunk is its own heap block, so
//! adding one leaves every existing value where it was; only the chunk
//! directory (one fat pointer per chunk) is ever copied.
//!
//! **Growth can be allocated outside the caller's lock.**  `ds/` has no
//! mutex; a caller that serialises the slab with a spin lock asks, under
//! the lock, for a [`GrowPlan`] ([`ChunkedSlab::plan_to_cover`]), builds a
//! [`ChunkReserve`] from it after dropping the lock, and hands the reserve
//! to [`ChunkedSlab::grow_from`] once it holds the lock again.  `grow_from`
//! only moves boxes: the chunks come from the reserve, a directory that is
//! too small is swapped for the reserve's, and the retired directory and
//! any unused chunks stay in the reserve, which the caller drops after the
//! lock.  [`ChunkedSlab::grow_to_cover`] does both halves in one call for a
//! caller with no lock to keep allocation out of.
//!
//! The occupied set's own edits are Roaring array-container edits (a
//! `u16` per occupied index, one chunk key below 65,536 slots): small and
//! amortised, never a slot move.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::roaring::RoaringBitmap;

type Chunk<T> = Box<[Option<T>]>;

/// The smallest chunk directory allocated, so the first few growths reuse it.
const MIN_DIRECTORY: usize = 4;

/// A chunk of `CHUNK` empty slots, built in place on the heap (never a
/// stack temporary of `CHUNK` values).
fn empty_chunk<T, const CHUNK: usize>() -> Chunk<T> {
    let mut slots = Vec::with_capacity(CHUNK);
    slots.resize_with(CHUNK, || None);
    slots.into_boxed_slice()
}

/// What a growth needs: `chunks` new chunks, and a directory of at least
/// `directory` entries when it is nonzero (the current one is too small).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GrowPlan {
    pub chunks: usize,
    pub directory: usize,
}

/// Pre-allocated growth for [`ChunkedSlab::grow_from`]; whatever the
/// growth did not use, and the directory it retired, is freed when the
/// reserve drops.
pub struct ChunkReserve<T, const CHUNK: usize> {
    chunks: Vec<Chunk<T>>,
    directory: Option<Vec<Chunk<T>>>,
}

impl<T, const CHUNK: usize> ChunkReserve<T, CHUNK> {
    /// An empty reserve; allocates nothing.
    pub const fn new() -> Self {
        Self { chunks: Vec::new(), directory: None }
    }

    /// Everything `plan` asks for, allocated now.
    pub fn for_plan(plan: GrowPlan) -> Self {
        let mut chunks = Vec::with_capacity(plan.chunks);
        chunks.resize_with(plan.chunks, empty_chunk::<T, CHUNK>);
        let directory = (plan.directory > 0).then(|| Vec::with_capacity(plan.directory));
        Self { chunks, directory }
    }

    /// The spare chunks held.
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// Whether a directory (spare or retired) is held.
    pub fn holds_directory(&self) -> bool {
        self.directory.is_some()
    }

    fn satisfies(&self, plan: GrowPlan, current_len: usize) -> bool {
        self.chunks.len() >= plan.chunks
            && (plan.directory == 0
                || self
                    .directory
                    .as_ref()
                    .is_some_and(|d| d.is_empty() && d.capacity() >= current_len + plan.chunks))
    }
}

impl<T, const CHUNK: usize> Default for ChunkReserve<T, CHUNK> {
    fn default() -> Self {
        Self::new()
    }
}

/// A growable slab of `Option<T>` slots in `CHUNK`-slot heap chunks, with
/// lowest-free allocation and the highest occupied index tracked by a
/// Roaring occupied set.  Indices are `usize` below `u32::MAX`.
pub struct ChunkedSlab<T, const CHUNK: usize> {
    chunks: Vec<Chunk<T>>,
    occupied: RoaringBitmap,
}

impl<T, const CHUNK: usize> ChunkedSlab<T, CHUNK> {
    const NONZERO: () = assert!(CHUNK > 0, "a chunk holds at least one slot");

    /// A slab with no chunks; allocates nothing.
    pub const fn new() -> Self {
        let () = Self::NONZERO;
        Self { chunks: Vec::new(), occupied: RoaringBitmap::new() }
    }

    /// A slab with enough chunks for `slots` slots (rounded up to whole
    /// chunks), allocated now.
    pub fn with_capacity(slots: usize) -> Self {
        let n = slots.div_ceil(CHUNK);
        let mut chunks = Vec::with_capacity(n.max(MIN_DIRECTORY));
        chunks.resize_with(n, empty_chunk::<T, CHUNK>);
        Self { chunks, occupied: RoaringBitmap::new() }
    }

    /// The slots held: whole chunks.
    pub fn capacity(&self) -> usize {
        self.chunks.len() * CHUNK
    }

    /// The chunks held.
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// The occupied slots.
    pub fn len(&self) -> usize {
        self.occupied.len() as usize
    }

    /// Whether no slot is occupied.
    pub fn is_empty(&self) -> bool {
        self.occupied.is_empty()
    }

    fn slot(&self, index: usize) -> Option<&Option<T>> {
        self.chunks.get(index / CHUNK).map(|chunk| &chunk[index % CHUNK])
    }

    fn slot_mut(&mut self, index: usize) -> Option<&mut Option<T>> {
        self.chunks.get_mut(index / CHUNK).map(|chunk| &mut chunk[index % CHUNK])
    }

    /// The value at `index`; `None` when the slot is empty or past the
    /// capacity.
    pub fn get(&self, index: usize) -> Option<&T> {
        self.slot(index)?.as_ref()
    }

    /// The value at `index`, mutably.
    pub fn get_mut(&mut self, index: usize) -> Option<&mut T> {
        self.slot_mut(index)?.as_mut()
    }

    /// Whether `index` is occupied.
    pub fn contains(&self, index: usize) -> bool {
        u32::try_from(index).is_ok_and(|i| self.occupied.contains(i))
    }

    /// Put `value` at `index`, returning the previous occupant.  An index
    /// past the capacity (or at `u32::MAX` and above) hands `value` back
    /// as `Err`; nothing grows here.
    pub fn replace(&mut self, index: usize, value: T) -> Result<Option<T>, T> {
        let Ok(key) = u32::try_from(index) else { return Err(value) };
        if key == u32::MAX {
            return Err(value);
        }
        let Some(slot) = self.slot_mut(index) else { return Err(value) };
        let old = slot.replace(value);
        self.occupied.insert(key);
        Ok(old)
    }

    /// Take the value out of `index`, leaving the slot empty.
    pub fn take(&mut self, index: usize) -> Option<T> {
        let value = self.slot_mut(index)?.take()?;
        self.occupied.remove(index as u32);
        Some(value)
    }

    /// The lowest empty index at or above `start`; at or past the capacity
    /// when every slot from `start` up is full (the index a growth would
    /// fill).
    pub fn lowest_free_from(&self, start: usize) -> usize {
        let Ok(start) = u32::try_from(start) else { return start };
        self.occupied.next_absent(start).map_or(u32::MAX as usize, |i| i as usize)
    }

    /// The lowest empty index (see [`Self::lowest_free_from`]).
    pub fn lowest_free(&self) -> usize {
        self.lowest_free_from(0)
    }

    /// The highest occupied index, `None` when the slab is empty.
    pub fn max_index(&self) -> Option<usize> {
        self.occupied.last().map(|i| i as usize)
    }

    /// The lowest occupied index, `None` when the slab is empty.
    pub fn min_index(&self) -> Option<usize> {
        self.occupied.first().map(|i| i as usize)
    }

    /// The occupied slots in index order.
    pub fn iter(&self) -> impl Iterator<Item = (usize, &T)> + '_ {
        self.occupied.iter().filter_map(move |i| Some((i as usize, self.get(i as usize)?)))
    }

    /// The occupied slots in index order, mutably (a walk over the capacity).
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (usize, &mut T)> + '_ {
        self.chunks.iter_mut().enumerate().flat_map(|(c, chunk)| {
            chunk.iter_mut().enumerate().filter_map(move |(i, slot)| Some((c * CHUNK + i, slot.as_mut()?)))
        })
    }

    /// Take every value `pred` selects out of its slot, in index order.
    /// The walk stops at the highest occupied index.
    pub fn take_where(&mut self, mut pred: impl FnMut(&T) -> bool) -> Vec<T> {
        let mut out = Vec::new();
        let Some(top) = self.max_index() else { return out };
        for index in 0..=top {
            let picked = self.get(index).is_some_and(&mut pred);
            if picked && let Some(value) = self.take(index) {
                out.push(value);
            }
        }
        out
    }

    /// Take every value, in index order; the chunks stay for reuse.
    pub fn take_all(&mut self) -> Vec<T> {
        self.take_where(|_| true)
    }

    /// What a growth to cover `index` needs; `None` when it is already
    /// covered.
    pub fn plan_to_cover(&self, index: usize) -> Option<GrowPlan> {
        if index < self.capacity() {
            return None;
        }
        let total = index / CHUNK + 1;
        let chunks = total - self.chunks.len();
        let directory = if total > self.chunks.capacity() {
            total.next_power_of_two().max(MIN_DIRECTORY)
        } else {
            0
        };
        Some(GrowPlan { chunks, directory })
    }

    /// Grow to cover `index` from `reserve`, moving only boxes; `false`
    /// (and nothing changed) when the reserve is short of what
    /// [`Self::plan_to_cover`] says now.  The retired directory, and any
    /// chunk not used, stay in `reserve`.
    pub fn grow_from(&mut self, reserve: &mut ChunkReserve<T, CHUNK>, index: usize) -> bool {
        let Some(plan) = self.plan_to_cover(index) else { return true };
        if !reserve.satisfies(plan, self.chunks.len()) {
            return false;
        }
        if plan.directory > 0
            && let Some(mut directory) = reserve.directory.take()
        {
            directory.append(&mut self.chunks);
            reserve.directory = Some(core::mem::replace(&mut self.chunks, directory));
        }
        for _ in 0..plan.chunks {
            if let Some(chunk) = reserve.chunks.pop() {
                self.chunks.push(chunk);
            }
        }
        true
    }

    /// Grow to cover `index`, allocating here (for a caller holding no
    /// lock it must keep allocation out of).
    pub fn grow_to_cover(&mut self, index: usize) {
        if let Some(plan) = self.plan_to_cover(index) {
            let mut reserve = ChunkReserve::for_plan(plan);
            self.grow_from(&mut reserve, index);
        }
    }

    /// The capacity a copy needs: whole chunks through the highest
    /// occupied index, none for an empty slab.
    pub fn copy_capacity(&self) -> usize {
        self.max_index().map_or(0, |top| (top / CHUNK + 1) * CHUNK)
    }

    /// Fill the empty slab `to` with `copy` of every occupied slot, at the
    /// same indices.  `false` (and `to` untouched) when `to` is not empty
    /// or is smaller than [`Self::copy_capacity`] — the caller sizes it,
    /// outside its lock, and asks again.
    pub fn copy_into<U>(&self, to: &mut ChunkedSlab<U, CHUNK>, mut copy: impl FnMut(&T) -> U) -> bool {
        if !to.is_empty() || to.capacity() < self.copy_capacity() {
            return false;
        }
        for (index, value) in self.iter() {
            if let Some(slot) = to.slot_mut(index) {
                *slot = Some(copy(value));
            }
        }
        to.occupied = self.occupied.clone();
        true
    }
}

impl<T, const CHUNK: usize> Default for ChunkedSlab<T, CHUNK> {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    use super::*;
    use crate::tpht::miri_scaled;

    type Slab = ChunkedSlab<u64, 20>;

    /// A value that counts its drops.
    struct Counted(Rc<Cell<usize>>);

    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    #[test]
    fn a_new_slab_allocates_nothing_and_refuses_every_index() {
        let mut slab = Slab::new();
        assert_eq!((slab.capacity(), slab.chunk_count(), slab.len()), (0, 0, 0));
        assert_eq!(slab.replace(0, 7), Err(7));
        assert_eq!(slab.lowest_free(), 0);
        assert_eq!(slab.max_index(), None);
        assert_eq!(slab.plan_to_cover(0), Some(GrowPlan { chunks: 1, directory: MIN_DIRECTORY }));
    }

    #[test]
    fn with_capacity_rounds_up_to_whole_chunks() {
        assert_eq!(Slab::with_capacity(0).capacity(), 0);
        assert_eq!(Slab::with_capacity(1).capacity(), 20);
        assert_eq!(Slab::with_capacity(20).capacity(), 20);
        assert_eq!(Slab::with_capacity(21).capacity(), 40);
    }

    #[test]
    fn lowest_free_reuses_the_lowest_hole_and_max_index_follows_removals() {
        let mut slab = Slab::with_capacity(20);
        for i in 0..5 {
            assert_eq!(slab.replace(slab.lowest_free(), i), Ok(None));
        }
        assert_eq!(slab.lowest_free(), 5);
        assert_eq!(slab.take(2), Some(2));
        assert_eq!(slab.lowest_free(), 2, "the hole is reused first");
        assert_eq!(slab.lowest_free_from(3), 5);
        assert_eq!(slab.max_index(), Some(4));
        slab.take(4);
        assert_eq!(slab.max_index(), Some(3), "the top follows a removal");
        assert_eq!(slab.min_index(), Some(0));
        assert_eq!(slab.take(4), None, "an empty slot takes nothing");
        assert_eq!(slab.take(400), None, "past the capacity takes nothing");
    }

    #[test]
    fn iter_mut_visits_the_occupied_slots_in_index_order() {
        let mut slab = Slab::with_capacity(60);
        for i in [0usize, 3, 19, 20, 41, 59] {
            slab.replace(i, i as u64).unwrap();
        }
        slab.take(20);
        for (i, v) in slab.iter_mut() {
            *v += 1000 * i as u64;
        }
        let seen: Vec<(usize, u64)> = slab.iter().map(|(i, v)| (i, *v)).collect();
        assert_eq!(seen, [0, 3, 19, 41, 59].map(|i| (i, 1001 * i as u64)));
        assert_eq!(Slab::new().iter_mut().count(), 0);
    }

    #[test]
    fn a_full_slab_names_the_index_past_its_capacity() {
        let mut slab = Slab::with_capacity(20);
        for i in 0..20 {
            assert_eq!(slab.replace(i, i as u64), Ok(None));
        }
        assert_eq!(slab.lowest_free(), 20);
        assert_eq!(slab.replace(20, 20), Err(20), "nothing grows on its own");
    }

    #[test]
    fn growth_across_a_chunk_boundary_moves_no_slot() {
        let mut slab = Slab::with_capacity(20);
        for i in 0..20 {
            slab.replace(i, i as u64).unwrap();
        }
        let before: Vec<*const u64> = (0..20).map(|i| slab.get(i).unwrap() as *const u64).collect();
        // Five growths: the directory (capacity 4) is swapped once.
        for step in 1..=5 {
            slab.grow_to_cover(step * 20);
            assert_eq!(slab.capacity(), (step + 1) * 20);
            slab.replace(step * 20, 1000 + step as u64).unwrap();
        }
        let after: Vec<*const u64> = (0..20).map(|i| slab.get(i).unwrap() as *const u64).collect();
        assert_eq!(before, after, "every live slot stays where it was");
        assert_eq!(slab.get(100), Some(&1005));
        assert_eq!(slab.lowest_free(), 21);
    }

    #[test]
    fn grow_from_takes_only_what_the_reserve_holds() {
        let mut slab = Slab::with_capacity(20);
        let mut empty = ChunkReserve::new();
        assert!(slab.grow_from(&mut empty, 19), "a covered index needs nothing");
        assert!(!slab.grow_from(&mut empty, 20), "an empty reserve grows nothing");
        assert_eq!(slab.capacity(), 20);

        // One chunk, directory big enough already (capacity 4).
        let plan = slab.plan_to_cover(20).unwrap();
        assert_eq!(plan, GrowPlan { chunks: 1, directory: 0 });
        let mut reserve = ChunkReserve::for_plan(GrowPlan { chunks: 2, directory: 0 });
        assert!(slab.grow_from(&mut reserve, 20));
        assert_eq!(slab.capacity(), 40);
        assert_eq!(reserve.chunk_count(), 1, "the unused chunk stays in the reserve");

        // Past the directory: a reserve without one is refused...
        let plan = slab.plan_to_cover(99).unwrap();
        assert_eq!(plan, GrowPlan { chunks: 3, directory: 8 });
        let mut short = ChunkReserve::for_plan(GrowPlan { chunks: 3, directory: 0 });
        assert!(!slab.grow_from(&mut short, 99));
        assert_eq!(slab.capacity(), 40, "a refused growth changes nothing");
        // ...and one with it swaps the directory, retiring the old one.
        let mut full = ChunkReserve::for_plan(plan);
        assert!(slab.grow_from(&mut full, 99));
        assert_eq!(slab.capacity(), 100);
        assert_eq!(full.chunk_count(), 0);
        assert!(full.holds_directory(), "the retired directory waits in the reserve");
    }

    #[test]
    fn a_stale_plan_is_refused_and_a_fresh_one_grows() {
        // The caller's plan was made before a sibling grew the slab: the
        // plan for the index it now wants is bigger, and grow_from checks
        // the reserve against the plan of the moment.
        let mut slab = Slab::with_capacity(20);
        let stale = slab.plan_to_cover(20).unwrap();
        slab.grow_to_cover(20);
        let mut reserve = ChunkReserve::for_plan(stale);
        assert!(!slab.grow_from(&mut reserve, 80), "a reserve for one chunk cannot cover three");
        let mut reserve = ChunkReserve::for_plan(slab.plan_to_cover(80).unwrap());
        assert!(slab.grow_from(&mut reserve, 80));
        assert_eq!(slab.capacity(), 100);
    }

    #[test]
    fn take_where_and_take_all_drain_in_index_order_and_keep_the_chunks() {
        let mut slab = Slab::with_capacity(60);
        for i in [0, 3, 21, 22, 45] {
            slab.replace(i, i as u64).unwrap();
        }
        let odd = slab.take_where(|v| v % 2 == 1);
        assert_eq!(odd, [3, 21, 45]);
        assert_eq!(slab.iter().map(|(i, &v)| (i, v)).collect::<Vec<_>>(), [(0, 0), (22, 22)]);
        assert_eq!(slab.take_all(), [0, 22]);
        assert!(slab.is_empty());
        assert_eq!(slab.capacity(), 60, "a drained slab keeps its chunks");
    }

    #[test]
    fn copy_into_sizes_to_the_highest_occupied_index() {
        let mut slab = Slab::with_capacity(100);
        assert_eq!(slab.copy_capacity(), 0, "an empty slab copies into nothing");
        slab.replace(3, 3).unwrap();
        slab.replace(41, 41).unwrap();
        assert_eq!(slab.copy_capacity(), 60, "through index 41: three chunks, not five");

        let mut small: ChunkedSlab<u64, 20> = ChunkedSlab::with_capacity(40);
        assert!(!slab.copy_into(&mut small, |v| v * 10), "too small a copy is refused");
        assert!(small.is_empty());

        let mut copy: ChunkedSlab<u64, 20> = ChunkedSlab::with_capacity(slab.copy_capacity());
        assert!(slab.copy_into(&mut copy, |v| v * 10));
        assert_eq!(copy.iter().map(|(i, &v)| (i, v)).collect::<Vec<_>>(), [(3, 30), (41, 410)]);
        assert_eq!((copy.capacity(), copy.max_index(), copy.lowest_free()), (60, Some(41), 0));
        assert!(!slab.copy_into(&mut copy, |v| *v), "a copy lands only in an empty slab");
    }

    #[test]
    fn values_drop_once_on_take_replace_and_slab_drop() {
        let drops = Rc::new(Cell::new(0));
        let mut slab: ChunkedSlab<Counted, 4> = ChunkedSlab::with_capacity(4);
        for i in 0..4 {
            assert!(slab.replace(i, Counted(drops.clone())).is_ok());
        }
        slab.grow_to_cover(9);
        assert!(slab.replace(9, Counted(drops.clone())).is_ok());
        assert_eq!(drops.get(), 0, "growth drops nothing");
        drop(slab.take(1));
        drop(slab.replace(2, Counted(drops.clone())));
        assert_eq!(drops.get(), 2, "the taken and the replaced value");
        drop(slab);
        assert_eq!(drops.get(), 6, "the slab drops the four it still held");
    }

    #[test]
    fn indices_past_u32_are_refused() {
        let mut slab = Slab::with_capacity(20);
        assert_eq!(slab.replace(usize::MAX, 1), Err(1));
        assert!(!slab.contains(usize::MAX));
        assert_eq!(slab.lowest_free_from(usize::MAX), usize::MAX);
    }

    /// Random edits and growths against a `BTreeMap` model: contents,
    /// lowest free and highest occupied agree after every step.
    #[test]
    fn random_edits_match_the_model() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let mut slab: ChunkedSlab<u64, 7> = ChunkedSlab::new();
        let mut model: BTreeMap<usize, u64> = BTreeMap::new();
        for step in 0..miri_scaled(4000, 300) {
            let index = (next() % 120) as usize;
            match next() % 4 {
                0 | 1 => {
                    if slab.plan_to_cover(index).is_some() {
                        let mut reserve = ChunkReserve::for_plan(slab.plan_to_cover(index).unwrap());
                        assert!(slab.grow_from(&mut reserve, index));
                    }
                    assert_eq!(slab.replace(index, step as u64).unwrap(), model.insert(index, step as u64));
                }
                2 => assert_eq!(slab.take(index), model.remove(&index)),
                _ => {
                    let free = slab.lowest_free();
                    if free < slab.capacity() {
                        slab.replace(free, step as u64).unwrap();
                        model.insert(free, step as u64);
                    }
                }
            }
            let model_free = (0..).find(|i| !model.contains_key(i)).unwrap();
            assert_eq!(slab.lowest_free(), model_free, "step {step}");
            assert_eq!(slab.max_index(), model.keys().next_back().copied(), "step {step}");
            assert_eq!(slab.len(), model.len());
            assert!(slab.iter().map(|(i, &v)| (i, v)).eq(model.iter().map(|(&i, &v)| (i, v))));
        }
    }
}
