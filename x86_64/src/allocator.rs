#[cfg(not(test))]
mod global {
    use core::cell::SyncUnsafeCell;
    use core::mem;
    use port::println;
    use port::allocator::{
        Block, BumpAlloc, QuickFit, global::GlobalHeap, global::GlobalQuickAlloc,
    };

    // The heap arena and the QuickFit state live in SyncUnsafeCell
    // statics (never `static mut`, matching aarch64).  GlobalQuickAlloc's
    // IrqSpinLock (port::globalalloc, LockRank::HeapAlloc) is the sole
    // synchronized access path; the cells' pointers are published into it
    // here at static-init time, before any allocation can run (SMP-03).
    static HEAP: SyncUnsafeCell<GlobalHeap> = SyncUnsafeCell::new(GlobalHeap::new());
    static ALLOC: SyncUnsafeCell<QuickFit> = SyncUnsafeCell::new(QuickFit::new(
        // SAFETY: the Block spans HEAP — a static arena alive for the
        // kernel's whole lifetime — from its base for its full size, so
        // the pointer is valid and exclusively owned (this one-time
        // static initializer runs before any allocation exists) and the
        // base is aligned to GlobalHeap's own alignment by the static's
        // type.
        BumpAlloc::new(unsafe {
            Block::new_from_raw_parts(HEAP.get().cast(), mem::size_of::<GlobalHeap>())
        }),
    ));

    #[global_allocator]
    pub(crate) static GLOBAL_ALLOCATOR: GlobalQuickAlloc = GlobalQuickAlloc::new(ALLOC.get());

    /// Read-only heap-arena stats off the live global allocator (the
    /// services-venue oom hunt's probe, 15-03): (bump-cursor bytes,
    /// arena size).  Serialized under the heap's IrqSpinLock and
    /// allocating nothing (SMP-03).
    pub(crate) fn heap_stats() -> (usize, usize) {
        GLOBAL_ALLOCATOR.arena_stats()
    }

    /// The live/pooled block census (17-02, the churn leak hunt): which
    /// size classes are genuinely outstanding vs parked on the free
    /// lists — the leak-vs-fragmentation fingerprint.  The tally runs
    /// under the heap lock into fixed stack arrays and the Vec copies
    /// happen after it is released, so the census never allocates under
    /// the lock (SMP-03).
    #[cfg(all(dev_churn, not(dev_bootchain)))]
    pub(crate) fn heap_census() -> (alloc::vec::Vec<(usize, usize)>, alloc::vec::Vec<(usize, usize)>) {
        GLOBAL_ALLOCATOR.split_census()
    }

    /// From here on the heap grows: an allocation the first extent
    /// cannot satisfy takes a run of frames from the page allocator
    /// (SCALE-AUDIT M6; until 2026-11-29 the heap was the 32 MiB static
    /// arena and its exhaustion was a panic).  Boot context, after the
    /// page allocator is seeded and before the first allocation that
    /// could need it.  The rank order holds by construction: the shim
    /// asks for the extent with the heap lock released, and never from
    /// inside the page allocator's critical section.
    pub(crate) fn heap_grows_from_the_page_allocator() {
        GlobalQuickAlloc::set_extent_supplier(|bytes| {
            crate::pagealloc::heap_extent(bytes).map(|at| {
                // SAFETY: the frames are the heap's from here on (the
                // allocator marked them active and hands them to nobody
                // else), the kernel's map reaches every managed frame
                // (pagealloc::heap_extent resolved the address), and a
                // run is contiguous in the map as in memory.
                unsafe { Block::new_from_raw_parts(at as *mut u8, bytes) }
            })
        });
    }

    /// The growth leg, by the `heapselftest=1` boot token: more blocks
    /// live at once than the first extent holds, every one freed at once
    /// (more headers than the side table used to have), and as many
    /// taken back with their contents kept.  One line for the gate.
    pub(crate) fn heap_selftest() {
        const BLOCK: usize = 2048;
        const COUNT: usize = 48 * 1024;
        const MIB: usize = 1024 * 1024;
        let tag_of = |i: usize| (i as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let (_, first_extent) = GLOBAL_ALLOCATOR.arena_stats();
        let (_, slots_before) = GLOBAL_ALLOCATOR.table_stats();
        let mut blocks: alloc::vec::Vec<alloc::boxed::Box<[u8; BLOCK]>> = alloc::vec::Vec::with_capacity(COUNT);
        for i in 0..COUNT {
            let mut block = alloc::boxed::Box::new([0u8; BLOCK]);
            block[..8].copy_from_slice(&tag_of(i).to_le_bytes());
            block[BLOCK - 8..].copy_from_slice(&tag_of(i).to_le_bytes());
            blocks.push(block);
        }
        let (_, grown) = GLOBAL_ALLOCATOR.arena_stats();
        for (i, block) in blocks.iter().enumerate() {
            let tag = tag_of(i).to_le_bytes();
            assert_eq!(&block[..8], &tag, "heap selftest: block {i}'s first bytes");
            assert_eq!(&block[BLOCK - 8..], &tag, "heap selftest: block {i}'s last bytes");
        }
        // Every block freed at once: COUNT headers on the quick list.
        drop(blocks);
        let (chunks, slots_after) = GLOBAL_ALLOCATOR.table_stats();
        assert!(slots_after >= COUNT, "every freed block's header: {slots_after} slots for {COUNT} blocks");
        let mut back: alloc::vec::Vec<alloc::boxed::Box<[u8; BLOCK]>> = alloc::vec::Vec::with_capacity(COUNT);
        for i in 0..COUNT {
            let mut block = alloc::boxed::Box::new([0u8; BLOCK]);
            block[..8].copy_from_slice(&tag_of(i.wrapping_add(1)).to_le_bytes());
            back.push(block);
        }
        for (i, block) in back.iter().enumerate() {
            assert_eq!(&block[..8], &tag_of(i.wrapping_add(1)).to_le_bytes(), "heap selftest: the block taken back {i}");
        }
        drop(back);
        println!(
            "heap: selftest ok — {COUNT} blocks of {BLOCK} bytes live at once ({} MiB): the heap grew from {} MiB to {} MiB, every block freed at once and as many taken back; the side table grew from {slots_before} to {slots_after} slots ({chunks} chunks of the tail, {} KiB)",
            COUNT * BLOCK / MIB,
            first_extent / MIB,
            grown / MIB,
            chunks * 8,
        );
    }
}

// The module is kernel-only (the host test harness cannot link the
// global allocator), so the re-export rides the same cfg — an ungated
// `use global::…` is E0432 under cfg(test) and broke the canonical
// `cargo test -p x86_64 --bins` battery (15-regression catch).
#[cfg(not(test))]
pub(crate) use global::{heap_grows_from_the_page_allocator, heap_selftest, heap_stats};
#[cfg(all(not(test), dev_churn, not(dev_bootchain)))]
pub(crate) use global::heap_census;
