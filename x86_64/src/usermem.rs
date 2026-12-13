//! User-memory access — the SINGLE validated entry point for every kernel
//! read or write of the calling proc's user address space.
//!
//! Every constructor FUSES the two checks the cold-buffer class made
//! per-site (and therefore forgettable): the segment-membership proof
//! (`validate_user_range`) and explicit zero-page-in
//! (`ensure_user_resident`) so an in-segment but never-touched demand
//! page can never fault the kernel mid-access.  After this module, a
//! call site cannot forget residency — the constructor will not hand
//! out anything dereferenceable without both steps.
//!
//! The ONLY raw-pointer/slice materializations of user VAs in the kernel
//! live in this file, each behind its own SAFETY comment.  The invariant
//! they share (the aarch64 sibling's TTBR0-live justification, re-keyed
//! to x86_64): the calling proc's CR3 is loaded — its user half is
//! visible in kernel context through the per-process PML4 — so its user
//! VAs are directly dereferenceable by the kernel.  This is PROJECT.md's
//! locked per-process live-user-memory model: NO Linux-style copy layer.
//!
//! Zero-behavior-change migration rule: two sites in
//! the measured set historically validated WITHOUT forcing residency — the
//! syscall argument block at SP+8 (always resident by construction: the
//! stub wrote through it to make the call) and NOTED's saved-ureg window
//! (forced resident at delivery time by deliver_notes).  Those use the
//! documented `validated_only` constructors so their exact shape survives.
//!
//! The validation predicate is the `UserAddressSpace` trait — the exact
//! aarch64 `Proc::validate_user_range(va, len, writable)` shape — so this
//! module compiles ahead of the proc port; 14-04's `Proc` implements it
//! (its segment-map walk plugs in without interface churn here).

use alloc::vec::Vec;

use port::mem::PAGE_SIZE_4K;

/// The fused-constructor predicate: the calling proc's user-address-space
/// checks.  Mirrors the aarch64 pair `Proc::validate_user_range` /
/// `fault::ensure_user_resident(proc, ...)` signature-for-signature; the
/// x86_64 proc implements this for the real `Proc` (segments from exec,
/// mapping log for residency/pinning).
pub trait UserAddressSpace {
    /// Prove `[va, va+len)` lies inside one of the proc's segments (the
    /// segment-membership proof).  `writable` selects the write-intent
    /// flag.  Errors are loud named `&'static str`s.
    fn validate_user_range(&self, va: u64, len: u64, writable: bool) -> Result<(), &'static str>;

    /// Force every page in `[start, end)` resident (explicit demand-page-in
    /// of never-touched pages) before anything is dereferenceable.  A
    /// writable range rejects text and marks touched Data pages dirty.
    fn ensure_user_resident(
        &mut self,
        start: usize,
        end: usize,
        writable: bool,
    ) -> Result<(), &'static str>;

    /// The physical address backing a resident user page (the PinGuard's
    /// per-frame lookup).
    fn resident_phys(&self, page_va: usize) -> Option<u64>;

    /// Whether `page`'s leaf is present, maps `phys` and carries no taker's
    /// mark: what a pin reads of the leaf once it is taken (the mark-then-use
    /// step, `pin_page`).  A read with no lock.
    fn leaf_holds(&self, page_va: usize, phys: u64) -> bool;

    /// Wait out a taker's mark on one of this proc's leaves: every taker
    /// holds `PROC_TABLE` from its mark to its clear or its let-go.
    fn wait_out_the_pager(&self);
}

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
/// A frame is named by its address, which is what the pin counts are keyed
/// by in the host tests too (their "frames" are host pointers).
fn pin_user_span(
    proc: &mut impl UserAddressSpace,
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

/// One page's frame, pinned: looked up in the log, pinned, and — the
/// step the look-then-use gap lacked — read back from the leaf.  The pager
/// looks at the pins before it marks a leaf; a pin taken after that look
/// would stand on a page the pager is about to clear and free, and the
/// kernel reads a pinned buffer through the proc's own tables (a
/// kernel-origin fault on a user address parks the kernel).  So the leaf is
/// read past the pin: present, mapping the frame and unmarked, the pin
/// stands — a taker that marked it before this read reads the count here
/// and lets the page go.  A marked or cleared leaf means a taker has the
/// page: the pin is given back, the taker is waited out, the page is made
/// resident again (which cancels an eviction in flight), and the page is
/// asked for again.
fn pin_page(
    proc: &mut impl UserAddressSpace,
    page: usize,
    writable: bool,
) -> Result<u64, &'static str> {
    for _ in 0..PIN_TRIES {
        // Fault and pin one page at a time: the whole-range page-in before
        // the pin walk left earlier pages open to the second-chance clock
        // while later pages were still faulting in (the two-walk window).
        proc.ensure_user_resident(page, page + PAGE_SIZE_4K, writable)?;
        let phys = proc.resident_phys(page).ok_or("usermem: page not resident")?;
        if crate::pagealloc::pin_frame(phys).is_err() {
            return Err("usermem: pin failed");
        }
        if proc.leaf_holds(page, phys) {
            return Ok(phys);
        }
        let _ = crate::pagealloc::unpin_frame(phys);
        proc.wait_out_the_pager();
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
    pub fn new(
        proc: &mut impl UserAddressSpace,
        va: u64,
        len: u64,
    ) -> Result<UserSlice, &'static str> {
        proc.validate_user_range(va, len, false)?;
        let pin = pin_user_span(proc, va, len, false)?;
        Ok(UserSlice { ptr: va as *const u8, len: len as usize, _pin: pin })
    }

    /// Validate-only variant (documented; zero-behavior-change): for ranges
    /// whose residency is guaranteed by construction — the syscall arg
    /// block at SP+8 (the stub wrote through it) and NOTED's saved-ureg
    /// window (forced resident at delivery).  Never use for a cold buffer.
    pub fn validated_only(
        proc: &impl UserAddressSpace,
        va: u64,
        len: u64,
    ) -> Result<UserSlice, &'static str> {
        proc.validate_user_range(va, len, false)?;
        Ok(UserSlice { ptr: va as *const u8, len: len as usize, _pin: PinGuard::empty() })
    }

    /// The materialized read-only slice.  Valid only for the duration of
    /// the owning syscall (the proc's CR3 is live in its syscall
    /// context).
    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: the constructor validated [ptr, ptr+len) against the
        // calling proc's segment map and (except validated_only, whose
        // residency holds by construction) forced every page resident; the
        // proc's CR3 is live for the syscall's duration — its user half
        // walks the per-process PML4 — and its user pages are never
        // unmapped under a live syscall (unmapping happens only at
        // EXEC/EXITS of THIS proc, which diverges).
        unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
    }

    /// Read a single `u64` at byte offset `off` within the range.
    /// Callers bounds-check via the Option (the arg-slot walk's shape).
    pub fn read_u64(&self, off: usize) -> Option<u64> {
        if off.checked_add(8)? > self.len {
            return None;
        }
        // SAFETY: off+8 <= len is checked above; the range was validated +
        // resident at construction; the proc's CR3 is live (as_slice's
        // invariant).  User memory is ordinary WB-cacheable on x86_64, so
        // an unaligned-unchecked u64 read via read_unaligned is exact.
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
    /// writable flag, force resident (marking touched Data pages dirty so a
    /// kernel write into an untouched buffer is never dropped), then pin
    /// every frame across the syscall.
    pub fn new(
        proc: &mut impl UserAddressSpace,
        va: u64,
        len: u64,
    ) -> Result<UserSliceMut, &'static str> {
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
        // construction; the proc's CR3 is live (as_slice_mut's
        // invariant).
        unsafe { self.ptr.add(off).cast::<u64>().write_unaligned(val) };
        Some(())
    }
}

/// A validated pointer to a single typed value in user memory (exec's argv
/// slot walk).  Read-only; residency is the caller's documented variant.
pub struct UserPtr {
    ptr: *const u8,
}

impl UserPtr {
    /// Validate-only constructor for one `u64`-sized read (the argv slot
    /// walk: the argv block is user stack/data the process itself wrote —
    /// the same residency-by-construction shape as the arg block).
    pub fn validated_only(proc: &impl UserAddressSpace, va: u64) -> Result<UserPtr, &'static str> {
        proc.validate_user_range(va, 8, false)?;
        Ok(UserPtr { ptr: va as *const u8 })
    }

    /// Read the pointed-to `u64`.
    pub fn read_u64(&self) -> u64 {
        // SAFETY: the constructor validated [ptr, ptr+8) against the
        // proc's segment map; the argv block's pages are resident by
        // construction (ring 3 wrote the slots); the proc's CR3 is live —
        // the user half of its PML4 is visible in kernel context.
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
    /// the terminator.  Errors: null pointer, string longer than `max`, or
    /// a byte outside the proc's segments.  Each page is forced resident
    /// (text/data literals are demand-loaded; a cold literal page passed to
    /// a syscall must page in here, never fault the kernel mid-copy).
    pub fn copy_from(
        proc: &mut impl UserAddressSpace,
        va: u64,
        max: usize,
    ) -> Result<Vec<u8>, &'static str> {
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
            let addr = va + out.len() as u64;
            proc.validate_user_range(addr, 1, false)?;
            let page = addr as usize & !(PAGE_SIZE_4K - 1);
            if ensured != Some(page) {
                _pin = PinGuard::empty();
                proc.ensure_user_resident(page, page + PAGE_SIZE_4K, false)?;
                _pin = pin_user_span(proc, page as u64, 1, false)?;
                ensured = Some(page);
            }
            // SAFETY: this byte's page membership was just validated and
            // the page forced resident; the proc's CR3 is live in its
            // syscall context — the user half of its PML4 is visible in
            // kernel context.
            let b = unsafe { (addr as *const u8).read() };
            if b == 0 {
                return Ok(out);
            }
            out.push(b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;

    /// A space of one resident page whose leaf the test holds.  The pager's
    /// hand is counted: `takes` pages it clears the moment the pin's lookup
    /// is done (the gap itself), `marks` leaves it has marked and not yet
    /// cleared; `never_again` is a pager that takes the page back every time
    /// it is made resident.  `holds` is what `leaf_holds` answers.
    struct Page {
        holds: Cell<bool>,
        retiring: Cell<bool>,
        takes: Cell<usize>,
        marks: Cell<usize>,
        never_again: bool,
        ensures: Cell<usize>,
        waits: Cell<usize>,
    }

    const PA: u64 = 0x20_0000_0000;

    impl Page {
        fn new(takes: usize, marks: usize, never_again: bool) -> Self {
            Self {
                holds: Cell::new(true),
                retiring: Cell::new(false),
                takes: Cell::new(takes),
                marks: Cell::new(marks),
                never_again,
                ensures: Cell::new(0),
                waits: Cell::new(0),
            }
        }
    }

    impl UserAddressSpace for Page {
        fn validate_user_range(&self, _va: u64, _len: u64, _writable: bool) -> Result<(), &'static str> {
            Ok(())
        }

        fn ensure_user_resident(&mut self, _start: usize, _end: usize, _writable: bool) -> Result<(), &'static str> {
            self.ensures.set(self.ensures.get() + 1);
            // A page made resident again: its leaf is back, unmarked.
            self.retiring.set(false);
            if !self.never_again {
                self.holds.set(true);
            }
            Ok(())
        }

        fn resident_phys(&self, _page_va: usize) -> Option<u64> {
            // The pager's hand, the moment the lookup is done.
            if self.takes.get() > 0 {
                self.takes.set(self.takes.get() - 1);
                self.holds.set(false);
            } else if self.marks.get() > 0 {
                self.marks.set(self.marks.get() - 1);
                self.retiring.set(true);
            }
            Some(PA)
        }

        fn leaf_holds(&self, _page_va: usize, _phys: u64) -> bool {
            self.holds.get() && !self.retiring.get()
        }

        fn wait_out_the_pager(&self) {
            self.waits.set(self.waits.get() + 1);
            self.retiring.set(false);
        }
    }

    fn pins_held() -> usize {
        crate::pagealloc::test_pins_held()
    }

    /// The gap: the pager clears the page right after the pin's lookup.  The
    /// pin reads the leaf back, finds it gone, gives its count back, waits
    /// the pager out, has the page made resident again, and stands the
    /// second time: on a present leaf, holding one pin.
    #[test]
    fn a_pin_reads_the_leaf_back_and_asks_again_for_a_page_taken_under_it() {
        assert_eq!(pins_held(), 0);
        let mut page = Page::new(1, 0, false);
        let slice = UserSlice::new(&mut page, 0x1000, 8).expect("the pin stands the second time");
        assert_eq!(page.ensures.get(), 2, "resident once more after the take");
        assert_eq!(page.waits.get(), 1, "the pager waited out once");
        assert!(page.holds.get(), "the slice stands on a present leaf");
        assert_eq!(pins_held(), 1, "one pin for the page");
        assert_eq!(slice.as_slice().as_ptr() as usize, 0x1000);
        drop(slice);
        assert_eq!(pins_held(), 0, "the pin goes with the slice");
    }

    /// A taker's mark on the leaf (the pager between its mark and its
    /// clear): the same wait and the same second ask.
    #[test]
    fn a_pin_waits_out_a_marked_leaf() {
        assert_eq!(pins_held(), 0);
        let mut page = Page::new(0, 1, false);
        let slice = UserSliceMut::new(&mut page, 0x1000, 8).expect("the pin stands the second time");
        assert_eq!(page.waits.get(), 1);
        assert_eq!(page.ensures.get(), 2);
        assert_eq!(pins_held(), 1);
        drop(slice);
        assert_eq!(pins_held(), 0);
    }

    /// A page a taker keeps: the pin gives up after its tries, releases
    /// every count it took, and the constructor says so.  The fused loop
    /// faults and pins one page a try, so the asks are exactly PIN_TRIES.
    #[test]
    fn a_pin_gives_up_on_a_page_the_pager_keeps() {
        assert_eq!(pins_held(), 0);
        let mut page = Page::new(usize::MAX, 0, true);
        let err = UserSlice::new(&mut page, 0x1000, 8).err().expect("the pager kept the page");
        assert_eq!(err, "usermem: the pager kept the page");
        assert_eq!(page.ensures.get(), PIN_TRIES, "one fused fault-and-pin a try");
        assert_eq!(page.waits.get(), PIN_TRIES);
        assert_eq!(pins_held(), 0, "no count is left on the frame");
    }
}
