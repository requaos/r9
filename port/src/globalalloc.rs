//! The allocator's GlobalAlloc shim — the named
//! unsafe floor of the allocator pair.
//!
//! Everything raw-pointer lives here and ONLY here:
//! - `Block::new_from_raw_parts` — the arena-edge raw→Block constructor
//!   used for the static heap and additional extents.
//! - `QuickFit::realloc` — the `unsafe fn` trait-edge surface (its
//!   caller contract), with the byte copy homed here too.
//! - `unsafe impl Sync for QuickFit` — the SyncUnsafeCell static's proof.
//! - `GlobalHeap` / `GlobalQuickAlloc` / the `GlobalAlloc` impl — the
//!   trait's unsafe fn surface + the IrqSpinLock guard discipline.
//! - `carve_chunk` — the side table's storage, and `GlobalQuickAlloc`'s
//!   extent supplier's publication (a function pointer in an atomic).
//!
//! `port::allocator` itself is unsafe-free and carries
//! `#[forbid(unsafe_code)]` (lib.rs's regression lock).

use alloc::alloc::Layout;
use core::ptr::NonNull;
use crate::allocator::{Block, BumpAlloc, QuickFit, CHUNK_SLOTS, Slot, EMPTY_SLOT};

/// Turn a block of the heap's tail into a zeroed side-table chunk (the
/// one place the table's storage is materialized: `port::allocator` is
/// unsafe-free, and its chunks are `&'static mut` slices it only
/// indexes).
pub(crate) fn carve_chunk(block: Block) -> &'static mut [Slot; CHUNK_SLOTS] {
    let mut chunk = block.as_nonnull().cast::<[Slot; CHUNK_SLOTS]>();
    assert_eq!(chunk.as_ptr() as usize % core::mem::align_of::<Slot>(), 0, "a table chunk is aligned");
    assert!(block.len() >= core::mem::size_of::<[Slot; CHUNK_SLOTS]>(), "a table chunk's block is whole");
    // SAFETY: the block was just carved from the tail by the table's
    // own request (BumpAlloc hands out fresh, non-overlapping regions),
    // so the chunk is exclusively ours and unaliased; it belongs to the
    // heap's arena, which lives as long as the kernel (host tests keep
    // their arenas alive beside the QuickFit), and every later access
    // is through the side table under the heap's one lock.
    unsafe {
        core::ptr::write(chunk.as_ptr(), [EMPTY_SLOT; CHUNK_SLOTS]);
        chunk.as_mut()
    }
}

impl Block {
    /// Creates a new block from raw parts.  This is analogous
    /// to `core::slice::from_raw_parts`.
    ///
    /// # Safety
    /// `ptr` must be non-null. Before using the block as an arena, ensure
    /// its `len` bytes are writable and exclusive to the allocator and
    /// its clients for the lifetime of all derived allocations.
    pub const unsafe fn new_from_raw_parts(ptr: *mut u8, len: usize) -> Block {
        // SAFETY: the caller guarantees non-nullness; no memory is accessed here.
        let ptr = unsafe { NonNull::new_unchecked(ptr) };
        Block::from_nonnull(ptr, len)
    }
}

// SAFETY: shared QuickFit access does not dereference the extent base
// pointers or mutate the side table. GlobalQuickAlloc serializes mutable
// access to the static allocator under its IRQ-masking heap lock.
unsafe impl Sync for QuickFit {}

/// Copy `n` live bytes from `src` to `dst` — the realloc byte move, homed
/// at the floor (both regions are live arena allocations of the caller's
/// proven sizes).
///
/// # Safety
/// Both regions must be valid for `n` bytes and non-overlapping (the
/// realloc contract: dst is a fresh allocation).
pub(crate) unsafe fn copy_live_bytes(src: *mut u8, dst: *mut u8, n: usize) {
    // SAFETY: the caller contract above.
    unsafe { core::ptr::copy(src, dst, n) };
}

impl QuickFit {
    /// Attempts to reallocate the given block to a new size.
    ///
    /// Reuse the pointer if the adjusted new layout matches `layout`.
    /// Otherwise even shrinking can require a fresh block: free uses the
    /// layout to choose its list. Failure leaves the original block live.
    ///
    /// # Safety
    /// A non-null `block` must be a live, exclusively owned allocation
    /// from this heap with the supplied layout. A null pointer requests
    /// `malloc(layout)` instead, ignoring `new_size`.
    pub unsafe fn realloc(&mut self, block: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if block.is_null() {
            return self.malloc(layout);
        }
        let Ok(new_layout) = Layout::from_size_align(new_size, layout.align()) else {
            return core::ptr::null_mut();
        };
        let (size, align) = Self::adjust(new_layout);
        if size == layout.size() && align == layout.align() {
            return block;
        }
        let np = self.malloc(new_layout);
        if !np.is_null() {
            // SAFETY: copy_live_bytes' contract — block names
            // layout.size() live bytes and np names new_size live bytes
            // (np is fresh and the copy precedes the free).
            unsafe {
                copy_live_bytes(block, np, usize::min(layout.size(), new_size));
            }
            self.free(block, layout)
        }
        np
    }
}

/// BumpAlloc implements the allocator interface, and is
/// suitable for e.g. page allocators and so forth.  Dealloc is
/// unimplemented and will panic.  (Homed here — the
/// trait impl's unsafe fn surface is the floor's.)
///
/// SAFETY: allocate returns arena memory owned by the BumpAlloc, never
/// aliased while the cursor discipline holds (each fetch_update carves a
/// fresh, non-overlapping region); deallocate's panic is the documented
/// contract.
unsafe impl alloc::alloc::Allocator for BumpAlloc {
    fn allocate(
        &self,
        layout: Layout,
    ) -> Result<NonNull<[u8]>, alloc::alloc::AllocError> {
        let (_, block) =
            self.try_alloc(layout.size(), layout.align()).ok_or(alloc::alloc::AllocError)?;
        Ok(NonNull::slice_from_raw_parts(block.as_nonnull(), block.len()))
    }

    unsafe fn deallocate(&self, _ptr: NonNull<u8>, _layout: Layout) {
        // This allocator has no individual free operation.
        unimplemented!();
    }
}

#[cfg_attr(test, allow(dead_code))]
mod global {
    use crate::allocator::{Block, QuickFit, EXTENT_SPACE};
    use crate::mcslock::{IrqSpinLock, LockNode};
    use crate::smp::LockRank;
    use alloc::alloc::{GlobalAlloc, Layout};
    use core::sync::atomic::{AtomicUsize, Ordering};

    // The first extent lives in .bss. `#P/cc` reopens the console port
    // per request, so dev_vport reserves twice the usual 32 MiB.
    const GLOBAL_HEAP_SIZE: usize = if cfg!(dev_vport) {
        64 * 1024 * 1024
    } else {
        32 * 1024 * 1024
    };

    /// A GlobalHeap is an aligned wrapper around an owned
    /// buffer.
    #[repr(C, align(4096))]
    pub struct GlobalHeap([u8; GLOBAL_HEAP_SIZE]);
    impl GlobalHeap {
        pub const fn new() -> GlobalHeap {
            Self([0u8; GLOBAL_HEAP_SIZE])
        }
    }

    impl Default for GlobalHeap {
        fn default() -> Self {
            Self::new()
        }
    }

    /// What gives the heap another extent: `bytes` of kernel-addressable,
    /// zeroed memory, or None when the machine has no such run to give.
    pub type ExtentSupplier = fn(bytes: usize) -> Option<Block>;

    /// The extent supplier, published once at boot by the architecture
    /// (x86_64: a run of frames from the page allocator, reached through
    /// the direct map); none, and the heap stays its first extent.
    static EXTENT_SUPPLIER: AtomicUsize = AtomicUsize::new(0);

    fn extent_supplier() -> Option<ExtentSupplier> {
        let raw = EXTENT_SUPPLIER.load(Ordering::Acquire);
        (raw != 0).then(|| {
            // SAFETY: `raw` is a function pointer stored by
            // `set_extent_supplier` (the only writer), never a data pointer.
            unsafe { core::mem::transmute::<usize, ExtentSupplier>(raw) }
        })
    }

    /// GlobalQuickAlloc is a wrapper around a QuickFit over a GlobalHeap
    /// guarded by an IRQ-safe ranked spin lock (SMP-03, D-22): the
    /// single-CPU `AtomicPtr::swap` trick it replaces panicked on a
    /// concurrent second-CPU allocation.  The `IrqSpinLock` at
    /// `LockRank::HeapAlloc` (80) serializes malloc/free/realloc/stats/
    /// census across all CPUs with local IRQs masked. Locks above rank 80
    /// must not allocate. The static GlobalHeap is the first extent;
    /// the heap grows by asking the extent supplier for more (`grow`,
    /// below) with this lock RELEASED and never from inside the page
    /// allocator's critical section — so no PageAlloc <-> HeapAlloc cycle
    /// can exist (05-RESEARCH §3.2).
    pub struct GlobalQuickAlloc {
        inner: IrqSpinLock<*mut QuickFit>,
    }
    impl GlobalQuickAlloc {
        /// `ptr` names the arena-owned QuickFit for the kernel's whole
        /// lifetime (the arch allocator's static); const-constructible so
        /// the global-allocator static needs no runtime init.
        pub const fn new(ptr: *mut QuickFit) -> GlobalQuickAlloc {
            GlobalQuickAlloc { inner: IrqSpinLock::new("heap_alloc", LockRank::HeapAlloc, ptr) }
        }

        /// Publish the extent supplier: from now on, an allocation the
        /// heap cannot satisfy grows it instead of failing.  The heap
        /// keeps room ahead of exhaustion for the page allocator's own
        /// bookkeeping (it allocates from the heap, with its lock held:
        /// the rank order's PageAlloc-then-HeapAlloc), and the heap
        /// never takes the page allocator's lock with its own held —
        /// the supplier runs with the heap lock RELEASED, and never
        /// from inside the page allocator's critical section, where
        /// taking that lock again would not return.
        pub fn set_extent_supplier(supplier: ExtentSupplier) {
            EXTENT_SUPPLIER.store(supplier as usize, Ordering::Release);
        }

        /// The bytes one extent asks for, and the room the heap keeps in
        /// its tail: an allocation that leaves less than that grows the
        /// heap while there is still room for the page allocator's
        /// bookkeeping (which the supplier's own run of frames makes
        /// use of).  A block larger than the room is served by an
        /// on-demand extent all the same.
        pub const EXTENT_BYTES: usize = 32 * 1024 * 1024;
        pub const TAIL_ROOM: usize = 256 * 1024;

        /// The growth of an allocation that found no block: an extent
        /// asked for with the heap lock RELEASED, then the block again.
        /// Null, and nothing asked for, when the machine has no extent
        /// left to give, when the block could not fit one (past
        /// [`EXTENT_SPACE`]), or from inside the page
        /// allocator's own critical section (its bookkeeping,
        /// allocating): the supplier would take that lock again, on the
        /// cpu that holds it.
        fn allocate(&self, layout: Layout) -> *mut u8 {
            let (size, _) = QuickFit::adjust(layout);
            if size > EXTENT_SPACE || crate::palloc::held_on_this_cpu() {
                return core::ptr::null_mut();
            }
            if !self.with_allocator(|quick| quick.can_grow()) {
                return core::ptr::null_mut();
            }
            // An extent is EXTENT_BYTES, or the block's own size rounded
            // up to pages when that is larger.
            self.grow(Self::EXTENT_BYTES.max(size.next_multiple_of(64 * 1024)));
            self.with_allocator(|quick| quick.malloc(layout))
        }

        /// Ask for an extent of `bytes` and make it the tail.  The heap
        /// lock is released around the supplier (the rank order: the
        /// page allocator may take the heap's lock, never the reverse),
        /// and this is called only from outside that allocator's
        /// critical section.
        fn grow(&self, bytes: usize) {
            let Some(block) = extent_supplier().and_then(|supplier| supplier(bytes)) else {
                return;
            };
            self.with_allocator(|quick| {
                if !quick.add_extent(block) {
                    // No extent left to take: the frames stay the heap's,
                    // unused (the heap is then at its 64 extents).
                }
            });
        }

        /// Grow the heap ahead of its exhaustion: after an allocation
        /// left less than [`Self::TAIL_ROOM`] in the tail, while the page
        /// allocator's bookkeeping still has that room to allocate in
        /// (it allocates from the heap, with its own lock held, when the
        /// supplier's run of frames is taken).  One compare under the
        /// lock each allocation already holds, and nothing else when the
        /// tail is not low.
        fn keep_room(&self, low: bool) {
            if low && !crate::palloc::held_on_this_cpu() && self.with_allocator(|quick| quick.can_grow() && quick.tail_room() < Self::TAIL_ROOM) {
                self.grow(Self::EXTENT_BYTES);
            }
        }

        fn with_allocator<F, R>(&self, thunk: F) -> R
        where
            F: FnOnce(&mut QuickFit) -> R,
        {
            let node = LockNode::new();
            let guard = self.inner.lock(&node);
            let ptr: *mut QuickFit = *guard;
            // SAFETY: the IrqSpinLock guard held here gives this context
            // exclusive, IRQ-masked access to the QuickFit across ALL
            // cpus (SMP-03); ptr names the arena-owned QuickFit published
            // by GlobalQuickAlloc::new, live for the kernel's lifetime.
            // The thunk must not allocate (re-entry deadlocks; the debug
            // rank checker panics on it first, HeapAlloc <= HeapAlloc).
            let r = thunk(unsafe { &mut *ptr });
            drop(guard);
            r
        }

        /// Read-only heap-arena stats — (bump-cursor bytes, arena size) —
        /// serialized under the heap lock; allocates nothing (SMP-03).
        pub fn arena_stats(&self) -> (usize, usize) {
            self.with_allocator(|quick| quick.arena_stats())
        }

        /// The side table's size — (chunks carved, slots in them) — under
        /// the same lock; allocates nothing.
        pub fn table_stats(&self) -> (usize, usize) {
            self.with_allocator(|quick| quick.table_stats())
        }

        /// The live/pooled block census.  The tally runs under the lock
        /// into fixed-capacity stack arrays (no allocation, so no
        /// re-entrant self-deadlock); the Vec copies happen here, after
        /// the guard has dropped (SMP-03).
        pub fn split_census(
            &self,
        ) -> (alloc::vec::Vec<(usize, usize)>, alloc::vec::Vec<(usize, usize)>) {
            let snap = self.with_allocator(|quick| quick.split_census_snapshot());
            let mut live = alloc::vec::Vec::with_capacity(
                snap.live_len + usize::from(snap.live_overflow > 0),
            );
            live.extend_from_slice(&snap.live[..snap.live_len]);
            if snap.live_overflow > 0 {
                live.push((usize::MAX, snap.live_overflow));
            }
            let mut pooled = alloc::vec::Vec::with_capacity(
                snap.pooled_len + usize::from(snap.pooled_overflow > 0),
            );
            pooled.extend_from_slice(&snap.pooled[..snap.pooled_len]);
            if snap.pooled_overflow > 0 {
                pooled.push((usize::MAX, snap.pooled_overflow));
            }
            (live, pooled)
        }
    }

    // SAFETY: `with_allocator` serializes QuickFit mutations. Growth calls
    // the supplier outside the lock; the fallback copy uses only the
    // caller's live allocation and its fresh, unpublished replacement.
    unsafe impl GlobalAlloc for GlobalQuickAlloc {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            let (p, low) = self.with_allocator(|quick| {
                let p = quick.malloc(layout);
                (p, !p.is_null() && quick.can_grow() && quick.tail_room() < Self::TAIL_ROOM)
            });
            if !p.is_null() {
                self.keep_room(low);
                return p;
            }
            self.allocate(layout)
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            self.with_allocator(|quick| quick.free(ptr, layout));
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            let (grown, low) = self.with_allocator(|quick| {
                // SAFETY: QuickFit::realloc's caller contract is met
                // (ptr is a live allocation of layout, per the trait
                // protocol).
                let p = unsafe { quick.realloc(ptr, layout, new_size) };
                (p, !p.is_null() && quick.can_grow() && quick.tail_room() < Self::TAIL_ROOM)
            });
            if !grown.is_null() {
                self.keep_room(low);
                return grown;
            }
            // The Fallback extent path: `new_size` may be larger OR smaller
            // than `layout.size()` (shrinking when the first extent's tail
            // cannot fit the smaller class's fresh block), so copy at most
            // `min(layout.size(), new_size)` bytes.
            let Ok(new_layout) = Layout::from_size_align(new_size, layout.align()) else {
                return core::ptr::null_mut();
            };
            let p = self.allocate(new_layout);
            if !p.is_null() {
                // SAFETY: the new block is `new_size` bytes and the old
                // `layout.size()`, distinct and live (the trait protocol);
                // copying `min(layout.size(), new_size)` stays in bounds of both.
                unsafe {
                    core::ptr::copy_nonoverlapping(ptr, p, usize::min(layout.size(), new_size));
                }
                self.with_allocator(|quick| quick.free(ptr, layout));
            }
            p
        }
    }
}

pub use global::{GlobalHeap, GlobalQuickAlloc};
