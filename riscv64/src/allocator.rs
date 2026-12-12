#[cfg(not(test))]
mod global {
    use core::mem;
    use port::allocator::{
        Block, BumpAlloc, QuickFit, global::GlobalHeap, global::GlobalQuickAlloc,
    };

    // The GlobalQuickAlloc::new constructor publishes the arena-owned
    // QuickFit into the irq-safe global allocator (SMP-03).
    #[global_allocator]
    static GLOBAL_ALLOCATOR: GlobalQuickAlloc = GlobalQuickAlloc::new({
        static mut HEAP: GlobalHeap = GlobalHeap::new();
        static mut ALLOC: QuickFit = QuickFit::new(BumpAlloc::new(
            // SAFETY: HEAP is a static that lives for the whole kernel and
            // the block covers exactly its size; QuickFit only carves that
            // memory.
            unsafe {
                Block::new_from_raw_parts((&raw mut HEAP).cast(), mem::size_of::<GlobalHeap>())
            },
        ));
        &raw mut ALLOC
    });
}
