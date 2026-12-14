//! The allocator's GlobalAlloc shim — the named
//! unsafe floor of the allocator pair.
//!
//! Everything raw-pointer lives here and ONLY here:
//! - `Block::new_from_raw_parts` — the arena-edge raw→Block constructor
//!   (aarch64/allocator.rs's static init calls it over the 4 MiB heap).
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
    /// The caller must ensure that the pointer and length given
    /// are appropriate for the construction of a new block.
    pub const unsafe fn new_from_raw_parts(ptr: *mut u8, len: usize) -> Block {
        // SAFETY: the caller contract (above) — ptr is non-null and names
        // len bytes of the owned region (every call site is an arena or a
        // host test buffer).
        let ptr = unsafe { NonNull::new_unchecked(ptr) };
        Block::from_nonnull(ptr, len)
    }
}

// SAFETY: QuickFit's internals are the index model's plain data — the lists,
// the watermarks, the chunk count — and, since the heap grows (2026-11-29),
// two kinds of memory it owns and reaches only through `&mut self`: each
// extent's base as a `NonNull<u8>` (turned into the pointer malloc returns,
// never dereferenced by QuickFit itself) and the side table's chunks as
// `&'static mut [Slot; N]` (indexed only through the table's own `Index`,
// under `&mut self`).  Nothing is read or written through `&self` except
// plain data, and the only sharing path is GlobalQuickAlloc's IrqSpinLock,
// which serializes every access across all cpus with IRQs masked (SMP-03).
// (The impl lives here so port::allocator stays forbid(unsafe_code)-clean;
// the SyncUnsafeCell<QuickFit> statics in the arch allocator.rs modules
// need it.)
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
    /// This has a small optimization for the most common case,
    /// where a block is being realloc'd to grow as data is
    /// accumulated: it's subtle, but if the original block was
    /// allocated from one of the quick lists, and the new size
    /// can be accommodated by the existing allocation, simply
    /// return the existing block pointer.  Otherwise, allocate
    /// a new block, copy, and free the old block.
    ///
    /// Note that the case of a reduction in size might result
    /// in a new allocation.  This is because we rely on the
    /// accuracy of the `Layout` to find the correct quicklist
    /// to store the block onto on free.  If we reduced below
    /// the size of the current block, we would lose the layout
    /// information and potentially leak memory.  But this is
    /// very uncommon.
    ///
    /// We make no effort to optimize the case of a `realloc` in
    /// a `misc` block, as a) it is relatively uncommon to do so
    /// and b) there may not be a buffer tag for such a block
    /// yet (one isn't allocated until the block is freed), and
    /// the implementation would need to be more complex as a
    /// result.
    ///
    /// # Safety
    /// Must be called with a valid block pointer, layout, and
    /// size.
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
            // (np was just allocated; the copy precedes the free — the
            // 05 copy-then-free order).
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
        // SAFETY: unreachable by the documented contract (bump allocators
        // never free); the panic is the implementation.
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

    // 32 MiB (15-03's services-venue raise, measured): the 4 MiB
    // era-sized for the 36 KB leg-1 image + a handful of procs; the
    // services venue measured 0x3ff000/0x400000 exhausted mid-sweep
    // (exec staging peaks of the 100-400 KB h* binaries + resident
    // daemons + ~70 procs' residue — evidence/15-03's oom print).  The
    // arena is .bss (NOBITS — no file weight, no runtime cost until
    // carved); the per-proc exit-residue LEAK audit stays Phase 17's
    // (the plan's RFMEM-OOM-leaks boundary), the raise only removes the
    // artificial capacity ceiling.
    // The live `#P/cc` gate opens the console port once per NDJSON request
    // (r9-cc's responder reopens after each stream); give that venue 64 MiB
    // so the M.8 two-VM gate never hits the 32 MiB ceiling mid-check.  The
    // array remains .bss, below the 0x48000000 initrd window.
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
    /// census across all cpus with IRQs masked; 80 sits above every lock
    /// that may allocate while held and below only the never-allocating
    /// NetIrq/Console ranks.  The static GlobalHeap is the first extent;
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

    // SAFETY: every trait method runs under with_allocator's exclusive,
    // IRQ-masked borrow (the IrqSpinLock discipline, SMP-03);
    // malloc/free/realloc's own contracts are their docs.  The trait's
    // caller contract (valid layouts, owned blocks) is the Rust
    // allocation protocol.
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
