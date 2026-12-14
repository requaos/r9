//! User-memory access — the SINGLE validated entry point for every kernel
//! read or write of the calling proc's user address space.
//!
//! Every constructor FUSES the two checks the cold-buffer class made
//! per-site (and therefore forgettable): `Proc::validate_user_range` (the
//! segment-membership proof) and `fault::ensure_user_resident`
//! (explicit zero-page-in so an in-segment but never-touched demand page
//! can never abort the kernel at EL1h mid-access).  After this module, a
//! call site cannot forget residency — the constructor will not hand out
//! anything dereferenceable without both steps.
//!
//! The ONLY raw-pointer/slice materializations of user VAs in the kernel
//! live in this file, each behind its own SAFETY comment.  The invariant
//! they share: the calling proc's TTBR0 is live (we are inside its
//! syscall), so its user VAs are directly dereferenceable by the kernel —
//! the justification the old `user_slice` comment carried, generalized.
//!
//! Zero-behavior-change migration rule: two sites in
//! the measured set historically validated WITHOUT forcing residency — the
//! syscall argument block at SP+8 (always resident by construction: the
//! stub wrote through it to make the call) and NOTED's saved-ureg window
//! (forced resident at delivery time by deliver_notes).  Those use the
//! documented `validated_only` constructors so their exact shape survives.

use alloc::vec::Vec;

use port::mem::PAGE_SIZE_4K;
use port::mcslock::LockNode;

use crate::fault;
use crate::proc::{PROC_TABLE, Proc};

/// RAII pin of every physical frame backing a user buffer (MEM-10, D-21).
///
/// The common syscall buffer (<= 16 KiB, four 4 KiB pages) pins in the
/// inline `[u64; 4]` array of frame addresses with zero heap allocation;
/// larger buffers spill to an owned `Vec`.  `Drop` unpins each frame, so a path that sleeps while
/// holding a `UserSlice`/`UserSliceMut` keeps the concurrent evictor away
/// from its pages, and nested/overlapping slices work through the per-frame
/// atomic pin counts.
pub struct PinGuard {
    inline: [u64; 4],
    len: u8,
    overflow: Option<Vec<u64>>,
}

impl PinGuard {
    /// No pages pinned (the `validated_only` non-sleeping constructors).
    pub const fn empty() -> Self {
        Self { inline: [0; 4], len: 0, overflow: None }
    }

    fn push(&mut self, frame: u64) {
        if (self.len as usize) < self.inline.len() {
            self.inline[self.len as usize] = frame;
            self.len += 1;
        } else {
            self.overflow.get_or_insert_with(Vec::new).push(frame);
        }
    }

    /// Unpin every recorded frame (also the rollback path on a mid-span
    /// error).
    fn unpin_all(&mut self) {
        for index in 0..self.len as usize {
            let _ = crate::pagealloc::unpin_frame(self.inline[index]);
        }
        self.len = 0;
        if let Some(frames) = self.overflow.take() {
            for frame in frames {
                let _ = crate::pagealloc::unpin_frame(frame);
            }
        }
    }
}

impl Drop for PinGuard {
    fn drop(&mut self) {
        self.unpin_all();
    }
}

/// Pin every resident page of `[va, va + len)`, rolling back on any error.
/// A frame is named by its address.
fn pin_user_span(
    proc: &mut Proc,
    va: u64,
    len: u64,
    writable: bool,
) -> Result<PinGuard, &'static str> {
    let mut guard = PinGuard::empty();
    if len == 0 {
        return Ok(guard);
    }
    let start = (va as usize) & !(PAGE_SIZE_4K - 1);
    let end = (va as usize).wrapping_add(len as usize);
    let mut page = start;
    while page < end {
        guard.push(pin_page(proc, page, writable)?);
        page += PAGE_SIZE_4K;
    }
    Ok(guard)
}

/// One page's frame, pinned: looked up in the log, pinned, and — the step
/// the look-then-use gap lacked — read back from the leaf.  The pager looks
/// at the pins before it marks a leaf; a pin taken after that look would
/// stand on a page the pager is about to clear and free, and the kernel
/// reads a pinned buffer through the proc's own tables (a kernel-origin
/// fault on a user address parks the kernel).  So the leaf is read past the
/// pin: valid, mapping the frame and unmarked, the pin stands — a taker
/// that marked it before this read reads the count here and lets the page
/// go.  A marked or cleared leaf means a taker has the page: the pin is
/// given back, the taker is waited out, the page is made resident again
/// (which cancels an eviction in flight), and the page is asked for again.
/// (x86_64's `usermem::pin_page` is the pair.)
fn pin_page(proc: &mut Proc, page: usize, writable: bool) -> Result<u64, &'static str> {
    for _ in 0..PIN_TRIES {
        // Fault and pin one page at a time: the whole-range page-in before
        // the pin walk left earlier pages open to the second-chance clock
        // while later pages were still faulting in (the two-walk window).
        fault::ensure_user_resident(proc, page, page + PAGE_SIZE_4K, writable)?;
        // A 2 MiB record names the block: the page's frame is inside it.
        // `lookup_mapping` resolves that cover (the exact page first, then
        // its 2 MiB window); `.get(page)` alone missed a page in a promoted
        // block, and srvtest's fork-arena leg found it: the child's pipe
        // write from the last byte of a 3 MiB arena refused "bad user
        // buffer" (plan 09-14).
        let rec = crate::maplog::lookup_mapping(&proc.mapping_log, page)
            .ok_or("usermem: page not resident")?;
        let phys = rec.phys as u64 + (page - rec.va) as u64;
        if crate::pagealloc::pin_frame(phys).is_err() {
            return Err("usermem: pin failed");
        }
        if fault::leaf_holds(proc, page, phys) {
            return Ok(phys);
        }
        // The second-chance sweep may have cleared AF=0 before this pin:
        // with the pin held, set it again (the sweep's post-clear look
        // sees the pin and restores it).  A marked or cleared leaf still
        // fails the confirmation and goes around.
        let _ = crate::vm::ensure_user_leaf_accessed(page);
        if fault::leaf_holds(proc, page, phys) {
            return Ok(phys);
        }
        let _ = crate::pagealloc::unpin_frame(phys);
        // Wait out a taker's mark: every taker holds `PROC_TABLE` from its
        // mark to its clear or its let-go.
        let node = LockNode::new();
        drop(PROC_TABLE.lock(&node));
    }
    Err("usermem: the pager kept the page")
}

/// How many times a page is asked for again under a taker before the pin
/// gives up.  One take costs one: the taker finishes under `PROC_TABLE`
/// (cleared, or let go), and the page is made resident again.  Four covers
/// a take that meets another.
const PIN_TRIES: usize = 4;

/// A validated, resident, read-only view of a byte range in the calling
/// proc's user space.  Holds the raw VA + length; `as_slice` materializes
/// the slice on demand so no `&[u8]` with a fabricated lifetime is stored.
pub struct UserSlice {
    ptr: *const u8,
    len: usize,
    _pin: PinGuard,
}

impl UserSlice {
    /// The fused constructor: validate the range against the
    /// proc's segment map, force its pages resident, then pin every frame
    /// across the syscall (including any sleep it takes).
    pub fn new(proc: &mut Proc, va: u64, len: u64) -> Result<UserSlice, &'static str> {
        proc.validate_user_range(va, len, false)?;
        let pin = pin_user_span(proc, va, len, false)?;
        Ok(UserSlice { ptr: va as *const u8, len: len as usize, _pin: pin })
    }

    /// Validate-only variant (kept for host unit tests; live syscall callers
    /// use [`Self::new`] so swapped stack pages are paged in and pinned).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn validated_only(proc: &Proc, va: u64, len: u64) -> Result<UserSlice, &'static str> {
        proc.validate_user_range(va, len, false)?;
        Ok(UserSlice { ptr: va as *const u8, len: len as usize, _pin: PinGuard::empty() })
    }

    /// The materialized read-only slice.  Valid only for the duration of
    /// the owning syscall (the proc's TTBR0 is live in its syscall
    /// context).
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: the constructor validated [ptr, ptr+len) against the
        // calling proc's segment map and (except validated_only, whose
        // residency holds by construction) forced every page resident; the
        // proc's TTBR0 is live for the syscall's duration and its user
        // pages are never unmapped under a live syscall (unmapping happens
        // only at EXEC/EXITS of THIS proc, which diverges).
        unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
    }

    /// Read a single `u64` at byte offset `off` within the range.
    /// Callers bounds-check via the Option (the arg-slot walk's shape).
    pub fn read_u64(&self, off: usize) -> Option<u64> {
        if off.checked_add(8)? > self.len {
            return None;
        }
        // SAFETY: off+8 <= len is checked above; the range was validated +
        // resident at construction; the proc's TTBR0 is live (as_slice's
        // invariant).  User memory is ordinary Normal-cacheable, so an
        // unaligned-unchecked u64 read via read_unaligned is exact.
        Some(unsafe { self.ptr.add(off).cast::<u64>().read_unaligned() })
    }
}

/// A validated, resident, writable view of a byte range in the calling
/// proc's user space (the kernel's write targets: pread buffers, errstr,
/// await records, fd2path, pipe's fd array, stat wire bytes).
pub struct UserSliceMut {
    ptr: *mut u8,
    len: usize,
    _pin: PinGuard,
}

impl UserSliceMut {
    /// The fused constructor (writable variant): validate with the
    /// writable flag, force resident (promoting clean `SegKind::Data` pages
    /// to `AllRw` + dirty so EL1 writes never fault — Pitfall 2), then pin
    /// every frame across the syscall.
    pub fn new(proc: &mut Proc, va: u64, len: u64) -> Result<UserSliceMut, &'static str> {
        proc.validate_user_range(va, len, true)?;
        let pin = pin_user_span(proc, va, len, true)?;
        Ok(UserSliceMut { ptr: va as *mut u8, len: len as usize, _pin: pin })
    }

    /// The materialized writable slice (valid for the syscall's duration —
    /// UserSlice::as_slice's invariant).
    pub fn as_slice_mut(&mut self) -> &mut [u8] {
        // SAFETY: UserSlice::as_slice's invariant, plus the range validated
        // writable at construction.
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
    }

    /// A read-only view of the same range (fversion's pre-write inspect).
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: as_slice_mut's invariant.
        unsafe { core::slice::from_raw_parts(self.ptr.cast_const(), self.len) }
    }

    /// Write a single `u64` at byte offset `off` within the range (seek's
    /// `*rv` write-back; pipe's fd-pair write uses as_slice_mut).
    pub fn write_u64(&mut self, off: usize, val: u64) -> Option<()> {
        if off.checked_add(8)? > self.len {
            return None;
        }
        // SAFETY: off+8 <= len is checked; validated writable + resident at
        // construction; the proc's TTBR0 is live (as_slice_mut's
        // invariant).
        unsafe { self.ptr.add(off).cast::<u64>().write_unaligned(val) };
        Some(())
    }
}

/// A validated pointer to a single typed value in user memory (kept for host
/// tests; live exec argv reads use [`UserSlice::new`]).
#[cfg_attr(not(test), allow(dead_code))]
pub struct UserPtr {
    ptr: *const u8,
}

#[cfg_attr(not(test), allow(dead_code))]
impl UserPtr {
    /// Validate-only constructor for one `u64`-sized read (the argv slot
    /// walk: the argv block is user stack/data the process itself wrote —
    /// the same residency-by-construction shape as the arg block).
    pub fn validated_only(proc: &Proc, va: u64) -> Result<UserPtr, &'static str> {
        proc.validate_user_range(va, 8, false)?;
        Ok(UserPtr { ptr: va as *const u8 })
    }

    /// Read the pointed-to `u64`.
    pub fn read_u64(&self) -> u64 {
        // SAFETY: the constructor validated [ptr, ptr+8) against the
        // proc's segment map; the argv block's pages are resident by
        // construction (EL0 wrote the slots); the proc's TTBR0 is live.
        unsafe { self.ptr.cast::<u64>().read_unaligned() }
    }
}

/// Bounded NUL-terminated string copy out of user memory (the
/// `copy_user_str` loop, homed here): each byte's page membership is
/// validated BEFORE the byte is read, the length is bounded at
/// `max`, and the returned bytes EXCLUDE the terminator.  Validate-only
/// per byte — the historical shape (path/arg strings live on pages the
/// process itself wrote).
pub struct UserString;

impl UserString {
    /// Copy the NUL-terminated string at `va` into an owned Vec, excluding
    /// the terminator.  Forces each page resident and pins it across the copy
    /// so a background pager cannot swap it out mid-read (plan 17-02, D-01).
    pub fn copy_from(proc: &mut Proc, va: u64, max: usize) -> Result<Vec<u8>, &'static str> {
        let mut out = Vec::new();
        if va == 0 {
            return Err("null string pointer");
        }
        let mut ensured: Option<usize> = None;
        let mut _pin = PinGuard::empty();
        loop {
            if out.len() >= max {
                return Err("string too long");
            }
            let addr = va.checked_add(out.len() as u64).ok_or("bad user address")?;
            proc.validate_user_range(addr, 1, false)?;
            let page = addr as usize & !(PAGE_SIZE_4K - 1);
            if ensured != Some(page) {
                _pin = PinGuard::empty();
                crate::fault::ensure_user_resident(proc, page, page + PAGE_SIZE_4K, false)?;
                _pin = pin_user_span(proc, page as u64, 1, false)?;
                ensured = Some(page);
            }
            // SAFETY: this byte's page membership was just validated, forced
            // resident, and pinned; the proc's TTBR0 is live in syscall context.
            let b = unsafe { (addr as *const u8).read() };
            if b == 0 {
                return Ok(out);
            }
            out.push(b);
        }
    }
}
