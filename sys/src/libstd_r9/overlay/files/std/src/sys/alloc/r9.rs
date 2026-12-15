//! `std::alloc::System` for r9: dlmalloc over the Plan 9 break, and large
//! buffers in one shared segment.
//!
//! The heap grows by `brk(2)` from the end of the image's bss (`_end`, a
//! symbol the r9 user linker script defines) up to USTOP; nothing is ever
//! returned to the kernel (the break only moves up), which dlmalloc is told
//! by the allocator callbacks below.
//!
//! A large buffer — a layout of LARGE bytes or more — is whole pages of
//! another piece, the arena: one segment of the `shared` class with
//! `SG_CEXEC`, `segattach(2)`'d once, at a process's first allocation
//! (plan 09-17: STD-06's "large buffers via `segattach(2)`").  What the
//! segment gives that the break does not:
//!
//! * pages on demand, and given back.  The `brk` maps every page of a
//!   growth as it is asked for; a page of the arena is taken at its first
//!   touch, and a freed buffer's go back to the kernel at once
//!   (`segfree(2)`), to come back zero when they are taken again;
//! * a thread sees them.  The kernel shows an attached segment to the
//!   process that attaches it and to the forks made after it — a segment
//!   one thread attaches is in no other thread's page tables — so the
//!   arena is attached before the process has a thread, and every thread
//!   (each a fork) has it.  The `shared` class is one page map for every
//!   holder: a thread shares the buffers as it shares the heap, where a
//!   private segment is copied page for page at each fork, and a child
//!   forked to exec copies none of them — `SG_CEXEC` releases the arena
//!   in the child at its exec, and the new image attaches its own at its
//!   own first allocation;
//! * a dense 2 MiB window of a shared segment is given a block — one leaf
//!   — at its 64th fault (Phase 17's D-14); the break's pages stay at 4 KiB.
//!
//! What it costs, and what it cannot do:
//!
//! * a child forked to exec shares the arena with its parent until the
//!   exec, so that child allocates nothing and frees nothing in between
//!   (`pal::r9::rt::fork_child` states the discipline) — an allocation
//!   there would carve the pages the parent may be carving;
//! * a child forked to stay in this image (`std::os::r9::fork`, plan
//!   09-19) takes leave of the arena at its fork — `left_the_parent`,
//!   called there before any of its code runs — and attaches a segment
//!   of its own at its first large allocation: the copy's bookkeeping
//!   would have described its parent's pages.  A large buffer of the
//!   parent's is not the child's to read, write or drop after that;
//! * the unit is the page: a buffer is rounded up to one;
//! * the heap serves what the arena cannot — a buffer asked for before the
//!   segment could be attached, or after its `segattach` failed; one past
//!   the segment's end; one that finds the table of spans full (SPANS of
//!   them); a layout aligned above the page.
//!
//! A floor module (Phase 9's D-08): the two allocator traits are `unsafe`,
//! and the break and the segment's pages are managed under live memory —
//! the kernel's `globalalloc` in the userland's shape.  Every `unsafe`
//! below is under its `SAFETY:` comment, as the kernel's rule has it
//! (`xtask`'s `overlay_lints` reads this file for it).

#![allow(static_mut_refs)]

use crate::alloc::{GlobalAlloc, Layout, System};
use crate::cell::UnsafeCell;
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

/// The lock around dlmalloc and the arena: one heap, one arena, and the
/// family shares both; a spin, so the allocator never sleeps on the thing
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
    match base.checked_add(size).and_then(|b| b.checked_add(0xfff)).map(|b| b & !0xfff) {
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
    init_arena();
    Lock
}

impl Drop for Lock {
    fn drop(&mut self) {
        LOCKED.store(false, Release);
    }
}

// ---------------------------------------------------------------------------
// The arena: large buffers in one shared segment (plan 09-17).
// ---------------------------------------------------------------------------

/// A layout of this many bytes or more is a large buffer, the arena's.
///
/// The kernel's window: a 2 MiB window of a shared segment that faults 64
/// times takes a block (Phase 17's D-14), so a buffer from here up fills
/// whole windows where it is written through.
const LARGE: usize = 2 * 1024 * 1024;

/// The page, the kernel's (`PAGE_SIZE_4K`).
const PAGE: usize = 0x1000;

/// The arena's length, as asked of the kernel and as it comes: a whole
/// gibibyte less one page.  `segattach(2)`'s length is a full 64-bit
/// `usize` since the five-argument ABI, and the kernel rounds a length
/// up to a page, so this asks for exactly what it gets.  Nothing is
/// mapped for it until a page is touched.
const ARENA_LEN: usize = 0xffff_f000;

/// The spans the arena is cut into, at most: a buffer that finds the table
/// full takes the heap.
const SPANS: usize = 1024;

/// The arena's first byte, and one past its last: published once, at the
/// attach, the top first; read without the lock, since they never move.
/// A pointer in their range is a large buffer's first byte and nothing
/// else's — the break cannot cross an attached segment.  Both zero until
/// the attach, and for ever when it failed.
static ARENA_BASE: AtomicUsize = AtomicUsize::new(0);
static ARENA_TOP: AtomicUsize = AtomicUsize::new(0);

/// What a span of the arena is to a buffer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    /// Given out.
    Used,
    /// Going back: its pages are being returned to the kernel, outside the
    /// lock, and no buffer may take the span meanwhile.
    Freeing,
    /// Free.
    Free,
}

/// Whole pages of the arena, from their first byte.
#[derive(Clone, Copy)]
struct Span {
    start: usize,
    bytes: usize,
    state: State,
    /// The pages read as zeros: not written since the kernel last filled
    /// them, so `alloc_zeroed` has nothing to do.
    zero: bool,
}

/// The arena's bookkeeping: every field is read and written under the
/// allocator's lock alone.
struct Arena {
    /// One past the segment's last byte.
    top: usize,
    /// The first byte no span holds: the spans end here, and the rest of
    /// the segment is untouched.
    cursor: usize,
    /// Whether the segment was asked for: once, whatever the kernel said.
    tried: bool,
    /// The spans by address — a partition of the arena's first byte to
    /// `cursor`, so each starts where the one before ends and no two free
    /// ones stand side by side.
    spans: [Span; SPANS],
    len: usize,
}

impl Arena {
    const EMPTY: Span = Span { start: 0, bytes: 0, state: State::Free, zero: true };

    const fn new() -> Arena {
        Arena { top: 0, cursor: 0, tried: false, spans: [Self::EMPTY; SPANS], len: 0 }
    }

    /// A span at `at`, the ones after it moved up; `false` when the table
    /// is full.
    fn insert(&mut self, at: usize, span: Span) -> bool {
        if self.len == SPANS {
            return false;
        }
        self.spans.copy_within(at..self.len, at + 1);
        self.spans[at] = span;
        self.len += 1;
        true
    }

    /// The span at `at` out, the ones after it moved down.
    fn remove(&mut self, at: usize) {
        self.spans.copy_within(at + 1..self.len, at);
        self.len -= 1;
    }

    /// The span of the buffer that starts at `ptr`, when it is given out.
    fn given(&self, ptr: usize) -> Option<usize> {
        (0..self.len).find(|&i| self.spans[i].start == ptr && self.spans[i].state == State::Used)
    }

    /// `bytes` (a multiple of the page) for a buffer: the first free span
    /// that holds them, else the untouched tail.  Where the span starts,
    /// and whether its pages read as zeros; `None` when neither can.
    fn take(&mut self, bytes: usize) -> Option<(usize, bool)> {
        let found = (0..self.len)
            .find(|&i| self.spans[i].state == State::Free && self.spans[i].bytes >= bytes);
        let Some(i) = found else {
            if self.len == SPANS {
                return None;
            }
            let start = self.cursor;
            let end = start.checked_add(bytes).filter(|&end| end <= self.top)?;
            self.spans[self.len] = Span { start, bytes, state: State::Used, zero: true };
            self.len += 1;
            self.cursor = end;
            return Some((start, true));
        };
        let span = &mut self.spans[i];
        let extra = span.bytes - bytes;
        let zero = span.zero;
        span.state = State::Used;
        span.bytes = bytes;
        if extra != 0 {
            // What is left over stays free, after the buffer, when the
            // table has room for it; else the buffer takes it too.
            let rest = Span { start: span.start + bytes, bytes: extra, state: State::Free, zero };
            if !self.insert(i + 1, rest) {
                self.spans[i].bytes = bytes + extra;
            }
        }
        Some((self.spans[i].start, zero))
    }

    /// The buffer at `ptr` begins to go back: marked so that nothing takes
    /// its span while its pages are returned outside the lock.  The span.
    fn begin_free(&mut self, ptr: usize) -> Option<(usize, usize)> {
        let i = self.given(ptr)?;
        self.spans[i].state = State::Freeing;
        Some((self.spans[i].start, self.spans[i].bytes))
    }

    /// The pages of the span at `start`, which was going back, are the
    /// kernel's again — or it would not take them, and then `zero` is
    /// false.  The span is free, and joins its free neighbours and the
    /// untouched tail.
    fn end_free(&mut self, start: usize, zero: bool) {
        let Some(mut i) = (0..self.len)
            .find(|&j| self.spans[j].start == start && self.spans[j].state == State::Freeing)
        else {
            return;
        };
        self.spans[i].state = State::Free;
        self.spans[i].zero = zero;
        if i + 1 < self.len && self.spans[i + 1].state == State::Free {
            self.spans[i].bytes += self.spans[i + 1].bytes;
            self.spans[i].zero &= self.spans[i + 1].zero;
            self.remove(i + 1);
        }
        if i > 0 && self.spans[i - 1].state == State::Free {
            self.spans[i - 1].bytes += self.spans[i].bytes;
            self.spans[i - 1].zero &= self.spans[i].zero;
            i -= 1;
            self.remove(i + 1);
        }
        // A free last span that reaches the cursor is the tail.
        let last = self.len - 1;
        if self.spans[last].state == State::Free
            && self.spans[last].start + self.spans[last].bytes == self.cursor
        {
            self.cursor = self.spans[last].start;
            self.remove(last);
        }
    }

    /// The buffer at `ptr` grown by `bytes`, in place: from the free span
    /// after it, or from the untouched tail when it is the last.  `false`
    /// when neither holds.
    fn grow(&mut self, ptr: usize, bytes: usize) -> bool {
        let Some(i) = self.given(ptr) else { return false };
        if i + 1 < self.len {
            if self.spans[i + 1].state != State::Free || self.spans[i + 1].bytes < bytes {
                return false;
            }
            self.spans[i].bytes += bytes;
            self.spans[i + 1].start += bytes;
            self.spans[i + 1].bytes -= bytes;
            if self.spans[i + 1].bytes == 0 {
                self.remove(i + 1);
            }
            true
        } else {
            let Some(end) = self.cursor.checked_add(bytes).filter(|&end| end <= self.top) else {
                return false;
            };
            self.spans[i].bytes += bytes;
            self.cursor = end;
            true
        }
    }

    /// The buffer at `ptr` cut down to `bytes`: the pages cut off stand as
    /// a span of their own, already going back, to be returned outside the
    /// lock.  `None` when nothing comes off, or the table has no room for
    /// the span.  The span.
    fn begin_shrink(&mut self, ptr: usize, bytes: usize) -> Option<(usize, usize)> {
        let i = self.given(ptr)?;
        let cut = self.spans[i].bytes.checked_sub(bytes).filter(|&cut| cut != 0)?;
        let rest = Span {
            start: self.spans[i].start + bytes,
            bytes: cut,
            state: State::Freeing,
            zero: true,
        };
        self.spans[i].bytes = bytes;
        if !self.insert(i + 1, rest) {
            self.spans[i].bytes = bytes + cut;
            return None;
        }
        Some((rest.start, cut))
    }
}

/// The arena's bookkeeping behind the allocator's lock.
struct LockedArena(UnsafeCell<Arena>);

// SAFETY: the cell is reached through `arena` alone, and every caller of it
// holds the allocator's lock.
unsafe impl Sync for LockedArena {}

static ARENA: LockedArena = LockedArena(UnsafeCell::new(Arena::new()));

/// The arena's bookkeeping, mutably.  The caller holds the allocator's lock.
fn arena() -> &'static mut Arena {
    // SAFETY: the reference's exclusivity is the lock's — every caller of
    // this function holds it, and the cell has no other access.
    unsafe { &mut *ARENA.0.get() }
}

/// Attach the arena, once, before the process has a thread: a segment one
/// thread attaches is in no other thread's page tables, and every thread
/// is a fork made after this.
fn init_arena() {
    let base = ARENA_BASE.load(Acquire);
    let a = arena();
    if base != 0 || a.tried {
        return;
    }
    a.tried = true;
    let base = raw::segattach(raw::SG_CEXEC, b"shared\0", 0, ARENA_LEN);
    if base <= 0 {
        // The heap serves everything, as it did before the arena.
        return;
    }
    let base = base as usize;
    a.top = base + ARENA_LEN;
    a.cursor = base;
    ARENA_TOP.store(a.top, Release);
    ARENA_BASE.store(base, Release);
}

/// A forked child's own arena, away from its parent's (plan 09-19:
/// `std::os::r9::fork`).  Called in the child alone, at its fork, before
/// any of its code runs.  A `shared` segment is one page map for every
/// process that forks with it attached, and the child's copy of this
/// module's bookkeeping — the range, the table of spans — would describe
/// its parent's pages, to hand out again.  So the child lets the parent's
/// arena go, and its bookkeeping is what it was before any allocation:
/// its first large one attaches a segment of its own.
///
/// Nothing is allocated and no lock is taken: this runs in a forked
/// child, where a lock another thread held is held by nobody.  A pointer
/// into the old range — a large buffer of the parent's — maps nothing
/// from here on in the child.
pub(crate) fn left_the_parent() {
    let base = ARENA_BASE.load(Acquire);
    if base != 0 {
        // SAFETY: the segment's first byte is in it, as `segdetach(2)`
        // asks; what the range's losing its mapping means is this
        // function's own to answer for, as its documentation does.
        let _ = unsafe { raw::segdetach(base) };
    }
    // SAFETY: the forked child has the one thread its parent's caller
    // had — the fork's own discipline — so nobody else reaches the cell.
    let arena = unsafe { &mut *ARENA.0.get() };
    arena.top = 0;
    arena.cursor = 0;
    arena.tried = false;
    arena.len = 0;
    ARENA_TOP.store(0, Release);
    ARENA_BASE.store(0, Release);
}

/// Whether `ptr` is a large buffer's first byte: in the arena's range,
/// which nothing else is ever in.
fn in_arena(ptr: *mut u8) -> bool {
    let base = ARENA_BASE.load(Acquire);
    let at = ptr as usize;
    base != 0 && at >= base && at < ARENA_TOP.load(Acquire)
}

/// The layout's size, rounded up to the page, when it is a large buffer's;
/// `None` for a small layout, or one aligned above the page (the heap
/// aligns within its own chunks).
fn large(layout: Layout) -> Option<usize> {
    (layout.size() >= LARGE && layout.align() <= PAGE)
        .then(|| (layout.size() + PAGE - 1) & !(PAGE - 1))
}

/// The first byte of the arena's page at `start`.  The segment's memory is
/// named by the address the kernel answered at the attach, as `grow` names
/// what the `brk` answers.
fn at(start: usize) -> *mut u8 {
    ptr::with_exposed_provenance_mut(start)
}

/// Pages of the arena back to the kernel; whether they will read as zeros
/// when they are taken again.
fn release(start: usize, bytes: usize) -> bool {
    debug_assert!(start % PAGE == 0 && bytes % PAGE == 0 && bytes <= u32::MAX as usize);
    // SAFETY: the span is whole pages of the arena, marked so that no
    // buffer holds it, and what its contents go means is nothing's.
    unsafe { raw::segfree(start, bytes) == 0 }
}

/// A large buffer back: its pages to the kernel.  The lock is dropped for
/// the syscall — another thread's allocation must not spin through it —
/// and the span is marked so that nothing takes it meanwhile.
fn arena_give_back(ptr: usize) {
    let span = {
        let _lock = lock();
        arena().begin_free(ptr)
    };
    let Some((start, bytes)) = span else { return };
    let zero = release(start, bytes);
    let _lock = lock();
    arena().end_free(start, zero);
}

/// A large buffer resized.  In place when the arena can grow it or cut it;
/// else a buffer of the new size with the old bytes carried, the old one
/// given back; and the heap's when the arena has no room for the new size
/// (null then on failure, the old buffer left as it was).
fn arena_realloc(ptr: *mut u8, old_size: usize, align: usize, new_size: usize) -> *mut u8 {
    let start = ptr as usize;
    let bytes = (new_size + PAGE - 1) & !(PAGE - 1);
    enum Step {
        /// The buffer stays as it is.
        Same,
        /// The pages cut off the buffer's end, to go back.
        Cut(usize, usize),
        /// A new buffer in the arena.
        Moved(*mut u8),
        /// The heap's.
        Heap,
    }
    let step = {
        let _lock = lock();
        let a = arena();
        let Some(i) = a.given(start) else { return ptr };
        let old_bytes = a.spans[i].bytes;
        if bytes <= old_bytes {
            match a.begin_shrink(start, bytes) {
                Some(span) => Step::Cut(span.0, span.1),
                None => Step::Same,
            }
        } else if a.grow(start, bytes - old_bytes) {
            Step::Same
        } else {
            match a.take(bytes) {
                Some((new, _)) => Step::Moved(at(new)),
                None => Step::Heap,
            }
        }
    };
    match step {
        Step::Same => ptr,
        Step::Cut(start, cut) => {
            let zero = release(start, cut);
            let _lock = lock();
            arena().end_free(start, zero);
            ptr
        }
        Step::Moved(new) => {
            // SAFETY: `new` is a buffer just taken, longer than the old
            // one (the rounding grew), and `ptr` is the caller's live
            // block of `old_size` bytes; the two are spans of the arena
            // that do not overlap.
            unsafe { ptr::copy_nonoverlapping(ptr, new, old_size) };
            arena_give_back(start);
            new
        }
        Step::Heap => {
            let _lock = lock();
            // SAFETY: DLMALLOC access is guaranteed to be safe because the lock gives us unique and nonreentrant access.
            // Calling malloc() is safe because preconditions on this function match the trait method preconditions.
            let new = unsafe { DLMALLOC.malloc(new_size, align) };
            if new.is_null() {
                return new;
            }
            // SAFETY: `new` is the heap's fresh block of `new_size` bytes
            // and `ptr` the caller's live block of `old_size`, one on the
            // heap and one in the arena.
            unsafe { ptr::copy_nonoverlapping(ptr, new, old_size) };
            drop(_lock);
            arena_give_back(start);
            new
        }
    }
}

// SAFETY: the impl keeps the trait's contract.  The spans it hands out are
// the heap's or the arena's, each live for one owner at a time: the lock is
// held across every call into dlmalloc and every change to the arena, so no
// two of them ever touch its state at once.  A span of the arena is marked
// before its pages go back, under the lock, and no other thread is given it
// until they are back.
#[stable(feature = "alloc_system_type", since = "1.28.0")]
unsafe impl GlobalAlloc for System {
    // SAFETY: the caller upholds the trait's contract — `layout` has a
    // non-zero size no larger than `isize::MAX`.
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if let Some(bytes) = large(layout) {
            let taken = {
                let _lock = lock();
                arena().take(bytes)
            };
            if let Some((start, _)) = taken {
                return at(start);
            }
        }
        let _lock = lock();
        // SAFETY: DLMALLOC access is guaranteed to be safe because the lock gives us unique and nonreentrant access.
        // Calling malloc() is safe because preconditions on this function match the trait method preconditions.
        unsafe { DLMALLOC.malloc(layout.size(), layout.align()) }
    }

    // SAFETY: the caller upholds the trait's contract — `layout` has a
    // non-zero size no larger than `isize::MAX`.
    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if let Some(bytes) = large(layout) {
            let taken = {
                let _lock = lock();
                arena().take(bytes)
            };
            if let Some((start, zero)) = taken {
                let p = at(start);
                if !zero {
                    // SAFETY: `p` is the buffer just taken, `bytes` long,
                    // and no pointer into it exists.
                    unsafe { ptr::write_bytes(p, 0, bytes) };
                }
                return p;
            }
        }
        let _lock = lock();
        // SAFETY: DLMALLOC access is guaranteed to be safe because the lock gives us unique and nonreentrant access.
        // Calling calloc() is safe because preconditions on this function match the trait method preconditions.
        unsafe { DLMALLOC.calloc(layout.size(), layout.align()) }
    }

    // SAFETY: the caller upholds the trait's contract — `ptr` is a span
    // this allocator returned for a block of `layout`'s size.
    #[inline]
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if in_arena(ptr) {
            arena_give_back(ptr as usize);
            return;
        }
        let _lock = lock();
        // SAFETY: DLMALLOC access is guaranteed to be safe because the lock gives us unique and nonreentrant access.
        // Calling free() is safe because preconditions on this function match the trait method preconditions.
        unsafe { DLMALLOC.free(ptr, layout.size(), layout.align()) }
    }

    // SAFETY: the caller upholds the trait's contract — `ptr` is a live
    // span this allocator returned for `layout`, and `new_size` is not
    // zero.
    #[inline]
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if in_arena(ptr) {
            return arena_realloc(ptr, layout.size(), layout.align(), new_size);
        }
        // A block of the heap's grown into a large buffer: the arena's
        // when it can, with the old bytes carried and the old block freed.
        if let Some(bytes) = Layout::from_size_align(new_size, layout.align()).ok().and_then(large)
        {
            let taken = {
                let _lock = lock();
                arena().take(bytes)
            };
            if let Some((start, _)) = taken {
                let new = at(start);
                let _lock = lock();
                // SAFETY: `new` is the buffer just taken, `bytes >= new_size`
                // long, and `ptr` the caller's live block on the heap of
                // `layout.size()` bytes; `min(layout.size(), new_size)` fits
                // in both.
                unsafe {
                    ptr::copy_nonoverlapping(ptr, new, layout.size().min(new_size));
                    DLMALLOC.free(ptr, layout.size(), layout.align());
                }
                return new;
            }
        }
        let _lock = lock();
        // SAFETY: DLMALLOC access is guaranteed to be safe because the lock gives us unique and nonreentrant access.
        // Calling realloc() is safe because preconditions on this function match the trait method preconditions.
        unsafe { DLMALLOC.realloc(ptr, layout.size(), layout.align(), new_size) }
    }
}
