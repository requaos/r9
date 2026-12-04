//! `std::alloc::System` for r9: dlmalloc over the Plan 9 break.
//!
//! The heap grows by `brk(2)` from the end of the image's bss (`_end`, a
//! symbol the r9 user linker script defines) up to USTOP; nothing is ever
//! returned to the kernel (the break only moves up), which dlmalloc is told
//! by the allocator callbacks below.
//!
//! A floor module (Phase 9's D-08): the two allocator traits are `unsafe`,
//! and the break is moved under live memory — the kernel's `globalalloc`
//! in the userland's shape.  Every `unsafe` below is under its `SAFETY:`
//! comment, as the kernel's rule has it (`xtask`'s `overlay_lints` reads
//! this file for it).

#![allow(static_mut_refs)]

use crate::alloc::{GlobalAlloc, Layout, System};
use crate::ptr;
use crate::sync::atomic::Ordering::{Acquire, Release};
use crate::sync::atomic::{AtomicBool, AtomicUsize};
use crate::sys::pal::raw;

// SAFETY: the symbol exists in every r9 user program (the linker script
// defines it after .bss).
unsafe extern "C" {
    static _end: u8;
}

/// The break, as this process will next set it: page-aligned, never lower
/// than `_end`.  Zero until the first allocation (a const cannot read a
/// symbol).
static BREAK: AtomicUsize = AtomicUsize::new(0);

/// The lock around dlmalloc: one heap, and (until the thread backend
/// lands) one thread; a spin, so the allocator never sleeps on the thing
/// it allocates for.
static LOCKED: AtomicBool = AtomicBool::new(false);

/// Set the break's starting point from `_end`, once, before the first
/// allocation.  Every caller that finds it unset computes the same value,
/// so the loser of a race stores nothing and reads the winner's.
fn init_break() {
    if BREAK.load(Acquire) != 0 {
        return;
    }
    // `_end` is a link-time constant the linker script defines.
    let end = (&raw const _end).addr();
    let page = (end + 0xfff) & !0xfff;
    let _ = BREAK.compare_exchange(0, page, Release, Acquire);
}

/// Take `size` more bytes from the break, page-rounded: the span given
/// back as `(address, length)`; dlmalloc is told the length it got.
fn grow(size: usize) -> (*mut u8, usize) {
    let base = BREAK.load(Acquire);
    match base.checked_add(size).map(|b| (b + 0xfff) & !0xfff) {
        // SAFETY: the allocator holds the lock, so `base` is the break;
        // the new one is above it and page-aligned, as `brk` requires.
        Some(top) if unsafe { raw::brk(top) } == 0 => {
            BREAK.store(top, Release);
            // The span the break just made is memory no pointer of this
            // program has seen: it is named by the address `brk` answered,
            // as std's other backends name what their kernels hand back.
            (ptr::with_exposed_provenance_mut(base), top - base)
        }
        _ => (ptr::null_mut(), 0),
    }
}

struct Heap;

// SAFETY: `alloc` hands out spans the break just made, never handed out
// before; `remap`, `free_part` and `free` refuse everything, so no span
// this allocator gave is used after (or moved by) a callback; the spans
// are not zero-filled, as `allocates_zeros` says.
unsafe impl dlmalloc::Allocator for Heap {
    fn alloc(&self, size: usize) -> (*mut u8, usize, u32) {
        let (p, len) = grow(size);
        (p, len, 0)
    }

    fn remap(&self, _ptr: *mut u8, _oldsize: usize, _newsize: usize, _can_move: bool) -> *mut u8 {
        ptr::null_mut()
    }

    fn free_part(&self, _ptr: *mut u8, _oldsize: usize, _newsize: usize) -> bool {
        false
    }

    fn free(&self, _ptr: *mut u8, _size: usize) -> bool {
        false
    }

    fn can_release_part(&self, _flags: u32) -> bool {
        false
    }

    fn allocates_zeros(&self) -> bool {
        false
    }

    fn page_size(&self) -> usize {
        0x1000
    }
}

static mut DLMALLOC: dlmalloc::Dlmalloc<Heap> = dlmalloc::Dlmalloc::new_with_allocator(Heap);

struct Lock;

fn lock() -> Lock {
    while LOCKED.swap(true, Acquire) {
        core::hint::spin_loop();
    }
    init_break();
    Lock
}

impl Drop for Lock {
    fn drop(&mut self) {
        LOCKED.store(false, Release);
    }
}

// SAFETY: the impl keeps the trait's contract.  The spans it hands out are
// dlmalloc's, over a break that only grows, and each is live for one owner
// at a time: the lock is held across every call into dlmalloc, so no two
// of them ever touch its state at once.
#[stable(feature = "alloc_system_type", since = "1.28.0")]
unsafe impl GlobalAlloc for System {
    // SAFETY: the caller upholds the trait's contract — `layout` has a
    // non-zero size no larger than `isize::MAX`.
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let _lock = lock();
        // SAFETY: DLMALLOC access is guaranteed to be safe because the lock gives us unique and non-reentrant access.
        // Calling malloc() is safe because preconditions on this function match the trait method preconditions.
        unsafe { DLMALLOC.malloc(layout.size(), layout.align()) }
    }

    // SAFETY: the caller upholds the trait's contract — `layout` has a
    // non-zero size no larger than `isize::MAX`.
    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let _lock = lock();
        // SAFETY: DLMALLOC access is guaranteed to be safe because the lock gives us unique and non-reentrant access.
        // Calling calloc() is safe because preconditions on this function match the trait method preconditions.
        unsafe { DLMALLOC.calloc(layout.size(), layout.align()) }
    }

    // SAFETY: the caller upholds the trait's contract — `ptr` is a span
    // this allocator returned for a block of `layout`'s size.
    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let _lock = lock();
        // SAFETY: DLMALLOC access is guaranteed to be safe because the lock gives us unique and non-reentrant access.
        // Calling free() is safe because preconditions on this function match the trait method preconditions.
        unsafe { DLMALLOC.free(ptr, layout.size(), layout.align()) }
    }

    // SAFETY: the caller upholds the trait's contract — `ptr` is a live
    // span this allocator returned for `layout`, and `new_size` is not
    // zero.
    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let _lock = lock();
        // SAFETY: DLMALLOC access is guaranteed to be safe because the lock gives us unique and non-reentrant access.
        // Calling realloc() is safe because preconditions on this function match the trait method preconditions.
        unsafe { DLMALLOC.realloc(ptr, layout.size(), layout.align(), new_size) }
    }
}
