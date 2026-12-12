// Copyright 2021  The Hypatia Authors
// All rights reserved
//
// Use of this source code is governed by an MIT-style
// license that can be found in the LICENSE file or at
// https://opensource.org/licenses/MIT.

#![allow(clippy::too_long_first_doc_paragraph)]

use alloc::alloc::Layout;
use core::ptr::NonNull;
use core::ptr;
use core::sync::atomic::AtomicUsize;
use core::sync::atomic::Ordering as AtomicOrdering;

/// The allocator works in terms of an owned region of memory
/// that is represented by a Block, which describes the region
/// in terms of a non-nil pointer and a length.  A Block is an
/// analogue of a mutable slice.
///
/// Block's fields are constructed
/// directly (never through raw-pointer reinterpretation) — the ONLY
/// raw-to-Block constructor is `new_from_raw_parts`, homed in the
/// GlobalAlloc shim module (`globalalloc.rs`) so this module is
/// unsafe-free (`#[forbid(unsafe_code)]`, lib.rs).
#[derive(Clone, Copy, Debug)]
pub struct Block {
    ptr: NonNull<u8>,
    len: usize,
}

impl Block {
    /// The crate-internal constructor over an already-valid NonNull region
    /// (the arena base, or a sub-block carve of one — the parent's validity
    /// covers the sub-region).
    pub(crate) const fn from_nonnull(ptr: NonNull<u8>, len: usize) -> Block {
        Block { ptr, len }
    }

    /// Splits a block into two sub-blocks.
    pub fn split_at_mut(self, offset: usize) -> Option<(Block, Block)> {
        let len = self.len();
        if offset > len {
            return None;
        }
        // Sub-regions of a live block: plain field construction — offset <=
        // len keeps both inside the owned region; the wrapping_add can never
        // leave the arena, let alone wrap to null (the arena invariant).
        let a = Block { ptr: self.ptr, len: offset };
        let b = Block {
            ptr: NonNull::new(self.ptr.as_ptr().wrapping_add(offset)).expect("arena sub-block"),
            len: len - offset,
        };
        Some((a, b))
    }

    /// Returns a raw mutable pointer to the beginning of the
    /// owned region.
    pub fn as_ptr(self) -> *mut u8 {
        self.ptr.as_ptr()
    }

    /// The NonNull view (crate-internal — the shim's slice construction).
    pub(crate) const fn as_nonnull(self) -> NonNull<u8> {
        self.ptr
    }

    /// Returns the length of the region.
    pub(crate) const fn len(self) -> usize {
        self.len
    }
}

/// A Bump Allocator takes ownership a region of memory, called
/// an "arena", represented by a Block, and maintains a cursor
/// into that region.  The cursor denotes the point between
/// allocated and unallocated memory in the arena.
pub struct BumpAlloc {
    arena: Block,
    cursor: AtomicUsize,
}

impl BumpAlloc {
    /// Creates a new bump allocator over the given Block.
    /// Takes ownership of the provided region.
    pub const fn new(arena: Block) -> BumpAlloc {
        BumpAlloc { arena, cursor: AtomicUsize::new(0) }
    }

    /// Allocates the requested number of bytes with the given
    /// alignment.  Returns `None` if the allocation cannot be
    /// satisfied, otherwise returns `Some` of a pair of blocks:
    /// the first contains the prefix before the (aligned) block
    /// and the second is the requested block itself.
    ///
    /// The parameter ORDER was `(align, size)` while BOTH call
    /// sites pass `(size, align)` — `align_offset` then ran on the SIZE
    /// and panicked ("align is not a power-of-two") on the first big
    /// non-power-of-two tail allocation (devmnt's ~250 KB exec staging
    /// buffer).  The names now match the call sites; the alignment
    /// (always a power of two, from the Layout) is what align_offset
    /// consumes.)
    pub fn try_alloc(&self, size: usize, align: usize) -> Option<(Block, Block)> {
        let base = self.arena.as_ptr();
        let mut first = ptr::null_mut();
        let mut adjust = 0;
        self.cursor
            .fetch_update(AtomicOrdering::Relaxed, AtomicOrdering::Relaxed, |current| {
                first = base.wrapping_add(current);
                adjust = first.align_offset(align);
                let offset = current.checked_add(adjust).expect("alignment overflow");
                let next = offset.checked_add(size).expect("size overflow");
                (next <= self.arena.len()).then_some(next)
            })
            .ok()?;
        // The fetch_update above proved next <= arena.len(), so both
        // sub-regions lie inside the arena (the cursor never passes the
        // end) — plain field construction.
        let prefix = Block::from_nonnull(NonNull::new(first).expect("arena cursor"), adjust);
        let ptr = first.wrapping_add(adjust);
        let block = Block::from_nonnull(NonNull::new(ptr).expect("arena block"), size);
        Some((prefix, block))
    }
}

// # QuickFit allocator for small objects.
//
// This is an implementation of the QuickFit[Wei88] allocator
// for small objects, suitable for managing small heaps in
// memory constrained environments, such as boot loaders and
// standalone debuggers.
//
// [Wei88] Charles B. Weinstock and William A. Wulf. 1988.
// Quick Fit: An Efficient Algorithm for Heap Storage
// Allocation.  ACM SIGPLAN Notices 23, 10 (Oct. 1988),
// 141-148.  https://doi.org/10.1145/51607.51619

const ALLOC_UNIT_SHIFT: usize = 6;
const ALLOC_UNIT_SIZE: usize = 1 << ALLOC_UNIT_SHIFT;
const MIN_ALLOC_SIZE: usize = ALLOC_UNIT_SIZE;
const MAX_QUICK_SHIFT: usize = 14;
const MAX_QUICK_SIZE: usize = 1 << MAX_QUICK_SHIFT;

const NUM_QLISTS: usize = 14 - ALLOC_UNIT_SHIFT + 1;
const NUM_HASH_BUCKETS: usize = 31; // Prime.

// The header side table grows with the heap (2026-11-29; until then it
// was one fixed table of 4096 main and 1024 reserve slots inside this
// struct, exhausted for good at that many freed blocks).  It is made of
// chunks of CHUNK_SLOTS slots, each carved from the heap's own tail the
// first time a slot in it is taken.  The main region (every chunk but
// the last RESERVE_CHUNKS) serves every taker; the RESERVE region serves
// only frees (the index-model equivalent of free_misc's
// carve-from-the-freed-block emergency header), so a full main table
// never wedges a free.  Every chunk carved, or no room left to carve
// one, and nothing free -> the loud named panic (never a wrap, never a
// corruption).
pub const CHUNK_SLOTS: usize = 256;
/// The most chunks: the slot index is a u32, so 1,048,576 slots can be
/// addressed; the live #P/cc gate needs more than the old 65,536.
pub const MAX_CHUNKS: usize = 1024;
const RESERVE_CHUNKS: usize = 4;
const RESERVE_FROM: usize = MAX_CHUNKS - RESERVE_CHUNKS;
const HEADER_TOTAL: usize = MAX_CHUNKS * CHUNK_SLOTS;

// The heap is one QuickFit over as many as MAX_EXTENTS extents, each no
// larger than EXTENT_SPACE.  A block's address in a slot carries both:
// the extent's index above EXTENT_SHIFT bits, the offset inside the
// extent below them.  The first extent is the tail QuickFit is built
// on (the kernel's static arena); [`QuickFit::add_extent`] adds the
// rest, each a run of frames the owner takes from the page allocator
// when the tail is spent (2026-11-29: until then the heap was the one
// fixed arena, and exhaustion was a panic).
const EXTENT_SHIFT: u32 = 26;
/// The address space one extent gets: 64 MiB.
pub const EXTENT_SPACE: usize = 1 << EXTENT_SHIFT;
pub const MAX_EXTENTS: usize = (u32::MAX as usize >> EXTENT_SHIFT) + 1;

/// A header slot index into the side table (u32: HEADER_TOTAL is
/// MAX_CHUNKS * CHUNK_SLOTS, beyond one u16 index).
type Idx = u32;

/// One extent: where its memory is and how much of it there is.  The
/// base is carried as a `NonNull`, never dereferenced here: the extent
/// is a live region the owner gave the heap, and the public API edge is
/// where it becomes a pointer.
#[derive(Debug, Clone, Copy)]
struct Extent {
    base: NonNull<u8>,
    len: usize,
}

const NO_EXTENT: Extent = Extent { base: NonNull::dangling(), len: 0 };

/// A block's metadata — a SIDE-TABLE entry (headers never
/// live inside blocks anymore; the intrusive-pointer era's `repr(C,
/// align(64))` Header is gone).  `next` links the slot's current chain —
/// a quick/misc/hash chain when used, a free-slot chain when free.
///
/// As in the pointer model: for irregularly sized allocations the header
/// tracks the block's layout data, its address (an arena OFFSET now), and
/// the link; such a header is either in no list (newly allocated and not
/// yet freed) or always in exactly one of two lists: the free list, or a
/// hash chain of allocated blocks.  The side table preserves the
/// allocation size without adding complexity to allocation.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Slot {
    next: Option<Idx>,
    /// The block's address: its extent's index and its offset inside it.
    addr: u32,
    size: usize,
    align: usize,
    used: bool,
}

pub(crate) const EMPTY_SLOT: Slot = Slot { next: None, addr: 0, size: 0, align: 0, used: false };

/// The bytes one table chunk takes from the tail.
pub(crate) const CHUNK_BYTES: usize = CHUNK_SLOTS * core::mem::size_of::<Slot>();

/// Turns a block of tail into a zeroed table chunk.  The function lives
/// in `globalalloc` (the allocator pair's unsafe floor): it is the one
/// place the side table's storage is materialized, so this module stays
/// unsafe-free.
const CARVE_CHUNK: fn(Block) -> &'static mut [Slot; CHUNK_SLOTS] = crate::globalalloc::carve_chunk;

/// The side table: the chunks carved so far, in slot order.
struct SlotTable {
    chunks: [Option<&'static mut [Slot; CHUNK_SLOTS]>; MAX_CHUNKS],
    /// How many chunks are carved: `chunks[..carved]` are Some.
    carved: usize,
}

impl SlotTable {
    const fn new() -> SlotTable {
        SlotTable { chunks: [const { None }; MAX_CHUNKS], carved: 0 }
    }

    /// Carve the next chunk from `tail`.  False when every chunk is
    /// carved or the tail has no room for one.
    fn carve(&mut self, tail: &mut BumpAlloc) -> bool {
        if self.carved == MAX_CHUNKS {
            return false;
        }
        let Some((_, block)) = tail.try_alloc(CHUNK_BYTES, core::mem::align_of::<Slot>()) else {
            return false;
        };
        self.chunks[self.carved] = Some(CARVE_CHUNK(block));
        self.carved += 1;
        true
    }

    /// Every slot of every carved chunk.
    fn carved_slots(&self) -> impl Iterator<Item = &Slot> {
        self.chunks[..self.carved].iter().flat_map(|chunk| chunk.as_ref().expect("a carved chunk").iter())
    }
}

impl core::ops::Index<usize> for SlotTable {
    type Output = Slot;

    fn index(&self, i: usize) -> &Slot {
        &self.chunks[i / CHUNK_SLOTS].as_ref().expect("a carved chunk")[i % CHUNK_SLOTS]
    }
}

impl core::ops::IndexMut<usize> for SlotTable {
    fn index_mut(&mut self, i: usize) -> &mut Slot {
        &mut self.chunks[i / CHUNK_SLOTS].as_mut().expect("a carved chunk")[i % CHUNK_SLOTS]
    }
}

/// The QuickFit allocator itself — the index/arena model:
/// the bump tail plus the free lists and hash chains as Option<Idx>
/// chains over the growing side table.  Blocks are referenced by their
/// ADDRESS (the extent's index and the offset inside it, u32); the only
/// pointer materialization is base+offset at the public API edge
/// (malloc's `*mut u8` return).  Internals carry no raw-pointer
/// free-list surgery.
#[repr(C)]
pub struct QuickFit {
    /// The extent allocations are carved from now: always the last one added.
    tail: BumpAlloc,
    /// The extents, the first `nextent` of them live.
    extents: [Extent; MAX_EXTENTS],
    nextent: usize,
    /// What the tails before the current one had carved when they were
    /// left (for the stats).
    left_behind: usize,
    slots: SlotTable,
    /// Free-slot chains (through Slot.next of unused slots) + the
    /// never-linked watermarks.  The reserve chain covers the slots of
    /// the reserve chunks.
    free_main: Option<Idx>,
    free_reserve: Option<Idx>,
    high_main: Idx,
    high_reserve: Idx,
    qlists: [Option<Idx>; NUM_QLISTS],
    misc: Option<Idx>,
    allocated_misc: [Option<Idx>; NUM_HASH_BUCKETS],
}

impl QuickFit {
    /// Constructs a QuickFit from the given tail, which is its first extent.
    pub const fn new(tail: BumpAlloc) -> QuickFit {
        let len = tail.arena.len();
        assert!(len <= EXTENT_SPACE, "the first extent exceeds its address space");
        let qlists = [None; NUM_QLISTS];
        let misc = None;
        let allocated_misc = [None; NUM_HASH_BUCKETS];
        let mut extents = [const { NO_EXTENT }; MAX_EXTENTS];
        extents[0] = Extent { base: tail.arena.as_nonnull(), len };
        QuickFit {
            tail,
            extents,
            nextent: 1,
            left_behind: 0,
            slots: SlotTable::new(),
            free_main: None,
            free_reserve: None,
            high_main: 0,
            high_reserve: (RESERVE_FROM * CHUNK_SLOTS) as Idx,
            qlists,
            misc,
            allocated_misc,
        }
    }

    /// Give the heap another extent: `block` becomes the tail the next
    /// allocations are carved from, and its freed blocks come back
    /// through the same lists as every other extent's.  False, and
    /// nothing changed, when every extent is taken or the block does
    /// not fit an extent's address space.
    pub fn add_extent(&mut self, block: Block) -> bool {
        if self.nextent == MAX_EXTENTS || block.len() == 0 || block.len() > EXTENT_SPACE {
            return false;
        }
        self.left_behind += self.tail.cursor.load(AtomicOrdering::Relaxed);
        self.extents[self.nextent] = Extent { base: block.as_nonnull(), len: block.len() };
        self.nextent += 1;
        self.tail = BumpAlloc::new(block);
        true
    }

    /// Whether another extent can be added.
    pub fn can_grow(&self) -> bool {
        self.nextent < MAX_EXTENTS
    }

    /// The side table's size: the chunks carved and the slots in them.
    pub fn table_stats(&self) -> (usize, usize) {
        (self.slots.carved, self.slots.carved * CHUNK_SLOTS)
    }

    /// The bytes left in the tail, for the owner to grow the heap ahead
    /// of its exhaustion.
    pub fn tail_room(&self) -> usize {
        self.tail.arena.len() - self.tail.cursor.load(AtomicOrdering::Relaxed)
    }

    /// Allocates a block of memory of the requested size and
    /// alignment.  Returns a pointer to such a block, or nil if the
    /// block cannot be allocated.
    pub fn malloc(&mut self, layout: Layout) -> *mut u8 {
        let (size, align) = Self::adjust(layout);
        let p = self.alloc_quick(size, align);
        p.or_else(|| self.alloc_tail(size, align)).unwrap_or(ptr::null_mut())
    }

    /// Adjusts the given layout so that blocks allocated from
    /// one of the quick lists are appropriately sized and
    /// aligned.  Otherwise, returns the original size and
    /// alignment.
    pub(crate) fn adjust(layout: Layout) -> (usize, usize) {
        let size = layout.size();
        let align = layout.align();
        if size > MAX_QUICK_SIZE {
            return (size, align);
        }
        let size = usize::max(MIN_ALLOC_SIZE, size.next_power_of_two());
        let align = usize::max(layout.align(), size);
        (size, align)
    }

    /// Materialize the block pointer for a block's address — the ONLY
    /// address-to-pointer step, and it is pure arithmetic (the extent is
    /// a live region; the offset was bounds-proven at its carving).
    fn block_at(&self, addr: u32) -> *mut u8 {
        let extent = &self.extents[(addr >> EXTENT_SHIFT) as usize];
        let at = (addr as usize & (EXTENT_SPACE - 1)) as u64;
        debug_assert!((at as usize) < extent.len, "allocator: an address past its extent");
        extent.base.as_ptr().wrapping_add(at as usize)
    }

    /// The block's address: its extent's index and its offset inside
    /// it.  A bogus free (in no extent) is a LOUD panic, never silent
    /// corruption — hardening on an invalid input (valid inputs are
    /// unchanged).
    fn offset_of(&self, block: *mut u8) -> Option<u32> {
        if block.is_null() {
            return None;
        }
        let at = block.addr();
        let (k, extent) = self.extents[..self.nextent]
            .iter()
            .enumerate()
            .find(|(_, extent)| {
                let base = extent.base.as_ptr().addr();
                base <= at && at - base < extent.len
            })
            .expect("allocator: free outside the heap");
        Some(((k as u32) << EXTENT_SHIFT) | ((at - extent.base.as_ptr().addr()) as u32))
    }

    /// Take a header slot: the main free chain, then a slot no one has
    /// used (carving its chunk from the tail when it is the chunk's
    /// first), then — frees only, the emergency-header fallback's index
    /// equivalent — the reserve.  Nothing free, nothing left to carve,
    /// and no room to carve it: the loud named panic (never a wrap,
    /// never a corruption).
    fn take_slot(&mut self, for_free: bool) -> Idx {
        if let Some(i) = self.free_main {
            self.free_main = self.slots[i as usize].next;
            self.slots[i as usize].next = None;
            self.slots[i as usize].used = true;
            return i;
        }
        if (self.high_main as usize) < RESERVE_FROM * CHUNK_SLOTS && self.fresh_slot(false) {
            let i = self.high_main;
            self.high_main += 1;
            self.slots[i as usize].used = true;
            return i;
        }
        if for_free {
            if let Some(i) = self.free_reserve {
                self.free_reserve = self.slots[i as usize].next;
                self.slots[i as usize].next = None;
                self.slots[i as usize].used = true;
                return i;
            }
            if (self.high_reserve as usize) < HEADER_TOTAL && self.fresh_slot(true) {
                let i = self.high_reserve;
                self.high_reserve += 1;
                self.slots[i as usize].used = true;
                return i;
            }
        }
        panic!("allocator: header table exhausted");
    }

    /// Whether the slot a watermark points at is in a carved chunk,
    /// carving that chunk from the tail if it is not yet.  Carving
    /// takes the tail's front, so the chunk that holds the reserve's
    /// first slot is carved only by a free.
    fn fresh_slot(&mut self, reserve: bool) -> bool {
        let next = if reserve { self.high_reserve } else { self.high_main } as usize;
        let want = next / CHUNK_SLOTS;
        while self.slots.carved <= want {
            if !self.slots.carve(&mut self.tail) {
                return false;
            }
        }
        true
    }

    /// Return a slot to its region's free chain (the main region below
    /// the reserve's first slot, the reserve at or above it — a slot
    /// never changes regions).
    fn release_slot(&mut self, i: Idx) {
        let s = &mut self.slots[i as usize];
        s.used = false;
        s.next = if (i as usize) < RESERVE_FROM * CHUNK_SLOTS {
            self.free_main.replace(i)
        } else {
            self.free_reserve.replace(i)
        };
    }

    /// Attempts to allocate from an existing list: for requests
    /// that can be satisfied from one of the quick lists, try
    /// and do so; otherwise, attempt an allocation from the
    /// misc list.
    fn alloc_quick(&mut self, size: usize, align: usize) -> Option<*mut u8> {
        if size <= MAX_QUICK_SIZE && align == size {
            let k: usize = size.ilog2() as usize - ALLOC_UNIT_SHIFT;
            let (node, list) = Self::unlink(&mut self.slots, self.qlists[k].take(), |_| true);
            self.qlists[k] = list;
            // The popped header's slot goes back to the free pool (the
            // pointer model's header-in-the-block vanishing act).
            node.map(|i| {
                let addr = self.slots[i as usize].addr;
                self.release_slot(i);
                self.block_at(addr)
            })
        } else {
            self.alloc_misc(size, align)
        }
    }

    /// Allocates a block from the misc list.  This is a simple
    /// first-fit allocator.
    fn alloc_misc(&mut self, size: usize, align: usize) -> Option<*mut u8> {
        let (node, list) =
            Self::unlink(&mut self.slots, self.misc.take(), |n| size <= n.size && align <= n.align);
        self.misc = list;
        node.map(|i| {
            // Move the header onto its allocated hash chain (the slot
            // stays taken — the block's registration for free time).
            let k = Self::hash(self.slots[i as usize].addr);
            self.slots[i as usize].next = self.allocated_misc[k].take();
            self.allocated_misc[k] = Some(i);
            self.block_at(self.slots[i as usize].addr)
        })
    }

    /// Allocates an aligned block of size `size` from `tail`.
    /// If `tail` is not already aligned to the given alignment,
    /// then we try to free blocks larger than or equal in size
    /// to the minimum allocation unit into the quick lists
    /// until it is.
    fn alloc_tail(&mut self, size: usize, align: usize) -> Option<*mut u8> {
        let (prefix, block) = { self.tail.try_alloc(size, align)? };
        self.free_prefix(prefix);
        Some(block.as_ptr())
    }

    /// Frees a prefix that came from a tail allocation.  This
    /// attempts to store blocks into the quick lists.
    fn free_prefix(&mut self, prefix: Block) {
        let mut prefix = Self::align_prefix(prefix);
        while let Some(rest) = self.try_free_prefix(prefix) {
            prefix = rest;
        }
    }

    /// Aligns the prefix to the minimum allocation size.
    ///
    /// The `offset <= len` assert fired on a ZERO-LENGTH
    /// prefix when the tail cursor was not 64-aligned (a small-align
    /// request after a non-64-multiple-sized tail block — e.g. the
    /// Vec-doubling 65 328-byte staging step — leaves the cursor
    /// misaligned; the next align-1 tail alloc has a 0-length prefix
    /// whose 64-alignment offset exceeds it).  Clamp instead: a prefix
    /// shorter than the alignment offset has nothing carveable — the
    /// bytes stay unused at the tail boundary (a tiny leak, never a
    /// panic, never corruption).
    fn align_prefix(prefix: Block) -> Block {
        let ptr = prefix.as_ptr();
        let len = prefix.len();
        let offset = ptr.align_offset(MIN_ALLOC_SIZE).min(len);
        // A sub-region of the prefix block — plain field construction.
        Block {
            ptr: NonNull::new(ptr.wrapping_add(offset)).expect("arena prefix"),
            len: len - offset,
        }
    }

    /// Tries to free the largest section of the prefix that it
    /// can, returning the remainder if it did so.  Otherwise,
    /// returns None.
    fn try_free_prefix(&mut self, prefix: Block) -> Option<Block> {
        let ptr: *mut u8 = prefix.as_ptr();
        for k in (0..NUM_QLISTS).rev() {
            let size = 1 << (k + ALLOC_UNIT_SHIFT);
            if prefix.len() >= size && ptr.align_offset(size) == 0 {
                let (_, rest) = prefix.split_at_mut(size)?;
                self.free(ptr, Layout::from_size_align(size, size).unwrap());
                return (rest.len() >= MIN_ALLOC_SIZE).then_some(rest);
            }
        }
        None
    }

    /// Frees a block of memory characterized by the `layout`
    /// argument.  If the block can be freed to one of the
    /// quick lists, it is; otherwise, it is treated as a misc
    /// block and freed there.
    pub fn free(&mut self, block: *mut u8, layout: Layout) {
        let Some(addr) = self.offset_of(block) else {
            return;
        };
        let (size, align) = Self::adjust(layout);
        if size <= MAX_QUICK_SIZE && align == size {
            let k: usize = size.ilog2() as usize - ALLOC_UNIT_SHIFT;
            // The header lives in the side table, never in
            // the freed block — the pointer model's Header-alignment
            // assert on the block is moot here (no header is written
            // into block memory at all).
            let i = self.take_slot(true);
            self.slots[i as usize] =
                Slot { next: self.qlists[k].take(), addr, size, align, used: true };
            self.qlists[k] = Some(i);
        } else {
            self.free_misc(addr, size, align);
        }
    }

    /// Frees a block to the misc list.  This looks up the given
    /// address in the hash of allocated misc blocks to find its
    /// header.
    ///
    /// If the block header is not found in the hash table, the block
    /// was allocated from the tail and this is its first free: take a
    /// fresh side-table slot for it (the reserve when the main table is
    /// empty — the emergency carve's index equivalent; the
    /// loud panic when both are empty).
    ///
    /// The carve-from-the-freed-block variant is GONE: headers are
    /// table-resident, so a freed misc block is always freed WHOLE
    /// (the carve shrank it by a header's width — a semantic cleanup
    /// the pin tests never depended on).
    fn free_misc(&mut self, addr: u32, size: usize, align: usize) {
        let i = match self.unlink_allocated_misc(addr) {
            // Reuse the block's registered header — its size/align are
            // the FIRST free's record, preserved across the misc→hash→
            // misc journey exactly like the pointer model (the reused
            // header's fields were never rewritten).
            Some(i) => i,
            None => {
                let i = self.take_slot(true);
                self.slots[i as usize].size = size;
                self.slots[i as usize].align = align;
                i
            }
        };
        let slot = &mut self.slots[i as usize];
        slot.addr = addr;
        slot.next = self.misc.take();
        slot.used = true;
        self.misc = Some(i);
    }

    /// Unlinks the header for the given address from the hash
    /// table for allocated misc blocks and returns it, if such
    /// a header exists.  If the block associated with the
    /// address has not been freed yet, it's possible that no
    /// header for it exists yet, in which case we return None.
    fn unlink_allocated_misc(&mut self, addr: u32) -> Option<Idx> {
        let k = Self::hash(addr);
        let (node, list) = Self::unlink(&mut self.slots, self.allocated_misc[k].take(), |n| {
            n.addr == addr
        });
        self.allocated_misc[k] = list;
        node
    }

    /// Unlinks the first node matching the given predicate from
    /// the given list, if it exists, returning the node, or
    /// None, and the list head.  The list head will be None if
    /// the list is empty.
    fn unlink<F>(
        slots: &mut SlotTable,
        list: Option<Idx>,
        predicate: F,
    ) -> (Option<Idx>, Option<Idx>)
    where
        F: Fn(&Slot) -> bool,
    {
        let mut prev: Option<Idx> = None;
        let head = list;
        let mut cur = list;
        // Head-preserving mid-list removal (splice
        // prev→next, return the ORIGINAL head), head removal returns the
        // next node, and a no-match walk returns the list UNCHANGED
        // (never wiped).  The tripwire stays as a permanent guard while
        // the gate's latent-wedge hunt continues: a cycled chain panics
        // loudly instead of hanging the kernel silently.  (A valid
        // acyclic chain visits each of the HEADER_TOTAL slots at most
        // once; the 100_000 bound is the pointer model's verbatim one —
        // far past any legit chain, never reached in practice.)
        let mut spins = 0usize;
        while let Some(i) = cur {
            spins += 1;
            if spins > 100_000 {
                let n = slots[i as usize];
                // The heap's lock is held, interrupts masked, a wake from
                // an interrupt on this path: a report, not a print.
                crate::iprintln!("allocator: unlink spin — free-list cycle (slot {} addr {} size {} align {})", i, n.addr, n.size, n.align);
                panic!("allocator: free-list cycle detected");
            }
            let (matches, next) = {
                let node = &mut slots[i as usize];
                (predicate(node), node.next)
            };
            if matches {
                let next = slots[i as usize].next.take();
                match prev {
                    // Mid-list removal: splice prev→next; head unchanged.
                    Some(p) => {
                        slots[p as usize].next = next;
                        return (Some(i), head);
                    }
                    // Head removal: the next node becomes the head.
                    None => return (Some(i), next),
                }
            }
            prev = Some(i);
            cur = next;
        }
        // No match: the list is returned UNCHANGED (never wiped).
        (None, head)
    }

    /// Hashes an arena offset.  This is the bit mixing algorithm
    /// from Murmur3 (the pointer model hashed the pointer; the offset
    /// mixes identically — the choice only affects lookup speed).
    fn hash(addr: u32) -> usize {
        let mut k = addr as usize;
        k ^= k >> 33;
        k = k.wrapping_mul(0xff51afd7ed558ccd);
        k ^= k >> 33;
        k = k.wrapping_mul(0xc4ceb9fe1a85ec53);
        (k >> 33) % NUM_HASH_BUCKETS
    }

    /// The test hook (cfg(test) only, port's crate-root test
    /// module): splice a CYCLE into the misc list (its last node's next
    /// back to the head) — pure index writes, safe by construction.  The
    /// tripwire's no-fit walk then spins and panics loudly (never the
    /// wedge).
    #[cfg(test)]
    pub(crate) fn test_hook_cycle_misc(&mut self) {
        let Some(head) = self.misc else {
            return;
        };
        let mut last = head;
        while let Some(next) = self.slots[last as usize].next {
            last = next;
        }
        self.slots[last as usize].next = Some(head);
    }
}

/// The GlobalAlloc shim's re-export (the shim's unsafe lives
/// in the sibling `globalalloc` module so THIS module is unsafe-free;
/// the `port::allocator::global::...` path is preserved for the
/// aarch64/allocator.rs static init).
#[cfg(not(test))]
pub mod global {
    pub use crate::globalalloc::{GlobalHeap, GlobalQuickAlloc};
}

// Diagnostic surface (15-03, the services-venue oom hunt): read-only
// arena stats off the live QuickFit.  tail.cursor is the bump
// high-water mark (bytes carved from the arena's front, irreversibly
// for blocks still allocated AND for the never-reused prefix holes);
// arena.len() is the fixed GLOBAL_HEAP_SIZE.  The difference is NOT
// "free" in a bump sense (freed blocks recycle through the quick/misc
// lists, and the cursor only ever grows) — the pair still localizes a
// leak: a cursor that climbs with every proc while live allocations
// stay flat names a permanent-burn bug's slope.

/// The fixed capacity of one side of a [`CensusSnapshot`] (live or
/// pooled): distinct (size, count) classes recorded under the heap lock
/// without allocating (SMP-03).  Generous against the kernel's real class
/// count (9 quick classes plus the misc block sizes actually in play);
/// classes beyond the cap fold into the snapshot's overflow counter.
pub const CENSUS_SNAPSHOT_CAP: usize = 256;

/// A non-allocating tally of the live/pooled block census (SMP-03): the
/// counts land in fixed arrays under the heap lock, and the Vec copies
/// happen after the lock is released, so the census can never re-enter
/// the allocator from inside its own lock.
#[derive(Clone, Copy)]
pub struct CensusSnapshot {
    pub live: [(usize, usize); CENSUS_SNAPSHOT_CAP],
    pub live_len: usize,
    /// Blocks whose size classes did not fit in `live` (count of BLOCKS,
    /// not classes — the leak fingerprint's magnitude).
    pub live_overflow: usize,
    pub pooled: [(usize, usize); CENSUS_SNAPSHOT_CAP],
    pub pooled_len: usize,
    /// Blocks whose size classes did not fit in `pooled`.
    pub pooled_overflow: usize,
}

impl CensusSnapshot {
    const fn new() -> CensusSnapshot {
        CensusSnapshot {
            live: [(0, 0); CENSUS_SNAPSHOT_CAP],
            live_len: 0,
            live_overflow: 0,
            pooled: [(0, 0); CENSUS_SNAPSHOT_CAP],
            pooled_len: 0,
            pooled_overflow: 0,
        }
    }

    fn add_live(&mut self, size: usize) {
        Self::add(&mut self.live, &mut self.live_len, &mut self.live_overflow, size);
    }

    fn add_pooled(&mut self, size: usize) {
        Self::add(&mut self.pooled, &mut self.pooled_len, &mut self.pooled_overflow, size);
    }

    fn add(table: &mut [(usize, usize)], len: &mut usize, overflow: &mut usize, size: usize) {
        for (sz, n) in table[..*len].iter_mut() {
            if *sz == size {
                *n += 1;
                return;
            }
        }
        if *len < table.len() {
            table[*len] = (size, 1);
            *len += 1;
        } else {
            *overflow += 1;
        }
    }

    fn sort(&mut self) {
        self.live[..self.live_len].sort_unstable();
        self.pooled[..self.pooled_len].sort_unstable();
    }
}

impl QuickFit {
    /// Count every slot of a free list as pooled and un-mark it.
    fn census_list(&mut self, head: Option<Idx>, snap: &mut CensusSnapshot) {
        let mut cur = head;
        while let Some(i) = cur {
            let s = &mut self.slots[i as usize];
            cur = s.next;
            snap.add_pooled(s.size);
            s.used = false;
        }
    }

    /// The bump cursor (bytes carved from the arena front so far) and
    /// the arena size.  The cursor read is a single atomic load
    /// (Relaxed); the caller's diagnostic context holds the heap's
    /// IrqSpinLock (05-07, HeapAlloc 80).
    pub fn arena_stats(&self) -> (usize, usize) {
        let total = self.extents[..self.nextent].iter().map(|extent| extent.len).sum();
        (self.left_behind + self.tail.cursor.load(AtomicOrdering::Relaxed), total)
    }

    /// A read-only census of blocks by size class (17-02, the churn
    /// leak hunt), split LIVE vs POOLED: a slot's header is "used" both
    /// while the block is allocated AND while it sits on a quick/misc
    /// FREE list (free() parks freed blocks there via their header), so
    /// used-ness alone cannot name a leak.  LIVE = used and on NO free
    /// list (a quick/tail allocation in service, or a misc block on its
    /// allocated hash chain); POOLED = the free lists' recyclable
    /// capacity.  Returns (live census, pooled census), each (size,
    /// count) ascending — a cursor that climbs while LIVE stays flat
    /// names fragmentation, not a leak; a LIVE class that climbs names
    /// the leaking allocation.  Runs under the heap's IrqSpinLock
    /// (05-07, HeapAlloc 80 — the globalalloc caller holds it across the
    /// snapshot), so the header walk sees no concurrent alloc/free.
    pub fn split_census(
        &mut self,
    ) -> (alloc::vec::Vec<(usize, usize)>, alloc::vec::Vec<(usize, usize)>) {
        let snap = self.split_census_snapshot();
        let mut live = alloc::vec::Vec::with_capacity(snap.live_len);
        live.extend_from_slice(&snap.live[..snap.live_len]);
        let mut pooled = alloc::vec::Vec::with_capacity(snap.pooled_len);
        pooled.extend_from_slice(&snap.pooled[..snap.pooled_len]);
        (live, pooled)
    }

    /// The non-allocating form of the census (SMP-03): the tally runs into
    /// a fixed-capacity stack snapshot, so the caller can hold the heap
    /// lock across it without a re-entrant `Vec::push` self-deadlock.
    /// Classes beyond `CENSUS_SNAPSHOT_CAP` per side fold into the
    /// snapshot's overflow counters (the cap is generous against the
    /// kernel's real class count — 9 quick classes plus the misc block
    /// sizes actually in play).
    pub fn split_census_snapshot(&mut self) -> CensusSnapshot {
        let mut snap = CensusSnapshot::new();
        // Two passes over the carved slots, and no bitmap of them: the
        // table grows to 65536 slots, which would not fit the kernel's
        // stack beside the snapshot.  The first walks the free lists and
        // the misc list (free() parks freed blocks there via their
        // header) and un-marks each slot it finds; the second counts
        // what is still marked.  `used` is read nowhere else, so leaving
        // the list slots un-marked is the census's own bookkeeping.
        for q in self.qlists {
            self.census_list(q, &mut snap);
        }
        self.census_list(self.misc, &mut snap);
        for s in self.slots.carved_slots() {
            if s.used {
                snap.add_live(s.size);
            }
        }
        snap.sort();
        snap
    }

}
