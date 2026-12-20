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
    const NO_GROW_CPU: usize = usize::MAX;

    struct GrowGuard<'a>(&'a AtomicUsize);
    impl Drop for GrowGuard<'_> {
        fn drop(&mut self) {
            self.0.store(NO_GROW_CPU, Ordering::Release);
        }
    }

    pub struct GlobalQuickAlloc {
        inner: IrqSpinLock<*mut QuickFit>,
        growing_cpu: AtomicUsize,
    }
    impl GlobalQuickAlloc {
        /// `ptr` names the arena-owned QuickFit for the kernel's whole
        /// lifetime (the arch allocator's static); const-constructible so
        /// the global-allocator static needs no runtime init.
        pub const fn new(ptr: *mut QuickFit) -> GlobalQuickAlloc {
            GlobalQuickAlloc {
                inner: IrqSpinLock::new("heap_alloc", LockRank::HeapAlloc, ptr),
                growing_cpu: AtomicUsize::new(NO_GROW_CPU),
            }
        }

        pub fn set_extent_supplier(supplier: ExtentSupplier) {
            EXTENT_SUPPLIER.store(supplier as usize, Ordering::Release);
        }

        #[cfg(test)]
        pub(crate) fn clear_extent_supplier() {
            EXTENT_SUPPLIER.store(0, Ordering::Release);
        }

        pub const EXTENT_BYTES: usize = 32 * 1024 * 1024;
        const MIN_FALLBACK_EXTENT_BYTES: usize = 2 * 1024 * 1024;
        pub const TAIL_ROOM: usize = 512 * 1024;
        const RESERVE_TAIL: usize = 128 * 1024;

        fn reserve_tail(quick: &QuickFit) -> usize {
            if quick.current_extent_len() >= Self::TAIL_ROOM * 2 {
                Self::RESERVE_TAIL
            } else {
                0
            }
        }

        fn can_grow_from_here(&self) -> bool {
            !crate::palloc::held_on_this_cpu()
                && extent_supplier().is_some()
                && self.growing_cpu.load(Ordering::Acquire) != crate::smp::current_cpu_id()
        }

        fn allocate(&self, layout: Layout) -> *mut u8 {
            let (size, align) = QuickFit::adjust(layout);
            if size > EXTENT_SPACE {
                return core::ptr::null_mut();
            }
            if self.can_grow_from_here() {
                let min_needed = size
                    .saturating_add(align)
                    .saturating_add(Self::RESERVE_TAIL)
                    .min(EXTENT_SPACE);
                let min_extent = min_needed.next_multiple_of(64 * 1024).min(EXTENT_SPACE);
                let preferred = Self::EXTENT_BYTES.max(min_extent);
                self.grow_inner(preferred, min_extent, min_needed, true);
            }
            let (p, low) = self.with_allocator(|quick| {
                let p = quick.malloc(layout);
                let low = !p.is_null() && quick.can_grow() && quick.tail_room() < Self::TAIL_ROOM;
                (p, low)
            });
            if !p.is_null() {
                self.keep_room(low);
            }
            p
        }

        fn grow_inner(
            &self,
            preferred_bytes: usize,
            min_bytes: usize,
            need_room: usize,
            wait_if_busy: bool,
        ) {
            if crate::palloc::held_on_this_cpu() || extent_supplier().is_none() {
                return;
            }
            let me = crate::smp::current_cpu_id();
            if self.growing_cpu.load(Ordering::Acquire) == me {
                return;
            }
            loop {
                match self.growing_cpu.compare_exchange(
                    NO_GROW_CPU,
                    me,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => {
                        let _guard = GrowGuard(&self.growing_cpu);
                        let still_needed = self.with_allocator(|quick| {
                            quick.can_grow() && quick.tail_room() < need_room
                        });
                        if !still_needed {
                            return;
                        }
                        let Some(supplier) = extent_supplier() else {
                            return;
                        };
                        let mut attempt = preferred_bytes.min(EXTENT_SPACE);
                        let floor = min_bytes.max(Self::MIN_FALLBACK_EXTENT_BYTES).min(attempt);
                        let mut block = supplier(attempt);
                        while block.is_none() && attempt > floor {
                            attempt = (attempt / 2).max(floor);
                            block = supplier(attempt);
                        }
                        if let Some(block) = block {
                            self.with_allocator(|quick| {
                                let _ = quick.add_extent(block);
                            });
                        }
                        return;
                    }
                    Err(owner) => {
                        if !wait_if_busy || owner == me {
                            return;
                        }
                        crate::smp::poll_shootdown_if_pending();
                        core::hint::spin_loop();
                        if self.growing_cpu.load(Ordering::Acquire) == NO_GROW_CPU {
                            let done = self.with_allocator(|quick| {
                                !quick.can_grow() || quick.tail_room() >= need_room
                            });
                            if done {
                                return;
                            }
                        }
                    }
                }
            }
        }

        fn keep_room(&self, low: bool) {
            if low && self.can_grow_from_here() {
                self.grow_inner(
                    Self::EXTENT_BYTES,
                    Self::MIN_FALLBACK_EXTENT_BYTES,
                    Self::TAIL_ROOM,
                    false,
                );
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
            let can_defer = self.can_grow_from_here();
            let (p, low) = self.with_allocator(|quick| {
                let reserve = if can_defer && quick.can_grow() {
                    Self::reserve_tail(quick)
                } else {
                    0
                };
                let p = quick.malloc_keeping_reserve(layout, reserve);
                let low = !p.is_null() && quick.can_grow() && quick.tail_room() < Self::TAIL_ROOM;
                (p, low)
            });
            if !p.is_null() {
                self.keep_room(low);
                return p;
            }
            self.allocate(layout)
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            let (freed, low) = self.with_allocator(|quick| {
                if quick.can_free_without_growth() {
                    quick.free(ptr, layout);
                    let low = quick.can_grow() && quick.tail_room() < Self::TAIL_ROOM;
                    (true, low)
                } else {
                    (false, true)
                }
            });
            if freed {
                self.keep_room(low);
                return;
            }
            if self.can_grow_from_here() {
                let min_room = crate::allocator::CHUNK_BYTES
                    + core::mem::align_of::<crate::allocator::Slot>();
                self.grow_inner(Self::EXTENT_BYTES, min_room, min_room, true);
            }
            self.with_allocator(|quick| quick.free(ptr, layout));
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
            if ptr.is_null() {
                // SAFETY: GlobalAlloc::alloc contract matches caller's layout.
                return unsafe { self.alloc(layout) };
            }
            let Ok(new_layout) = Layout::from_size_align(new_size, layout.align()) else {
                return core::ptr::null_mut();
            };
            let can_defer = self.can_grow_from_here();
            enum FastRealloc {
                Same(*mut u8),
                Done(*mut u8, bool),
                CopiedNeedFree(*mut u8),
                NeedFallback,
            }
            let outcome = self.with_allocator(|quick| {
                let (size, align) = QuickFit::adjust(new_layout);
                if size == layout.size() && align == layout.align() {
                    return FastRealloc::Same(ptr);
                }
                let reserve = if can_defer && quick.can_grow() {
                    Self::reserve_tail(quick)
                } else {
                    0
                };
                let np = quick.malloc_keeping_reserve(new_layout, reserve);
                if np.is_null() {
                    return FastRealloc::NeedFallback;
                }
                // SAFETY: ptr is live for layout.size() bytes and np is a fresh,
                // non-overlapping allocation of new_size bytes.
                unsafe {
                    crate::globalalloc::copy_live_bytes(
                        ptr,
                        np,
                        usize::min(layout.size(), new_size),
                    );
                }
                if quick.can_free_without_growth() {
                    quick.free(ptr, layout);
                    let low = quick.can_grow() && quick.tail_room() < Self::TAIL_ROOM;
                    FastRealloc::Done(np, low)
                } else {
                    FastRealloc::CopiedNeedFree(np)
                }
            });
            match outcome {
                FastRealloc::Same(p) => p,
                FastRealloc::Done(np, low) => {
                    self.keep_room(low);
                    np
                }
                FastRealloc::CopiedNeedFree(np) => {
                    // SAFETY: ptr was live for layout; bytes were copied to np.
                    unsafe { self.dealloc(ptr, layout) };
                    np
                }
                FastRealloc::NeedFallback => {
                    let p = self.allocate(new_layout);
                    if !p.is_null() {
                        // SAFETY: p is a fresh new_size-byte allocation distinct
                        // from live ptr (layout.size() bytes).
                        unsafe {
                            core::ptr::copy_nonoverlapping(
                                ptr,
                                p,
                                usize::min(layout.size(), new_size),
                            );
                        }
                        // SAFETY: ptr was live for layout; bytes were copied to p.
                        unsafe { self.dealloc(ptr, layout) };
                    }
                    p
                }
            }
        }
    }
}

pub use global::{GlobalHeap, GlobalQuickAlloc};
