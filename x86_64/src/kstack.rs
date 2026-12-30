//! Every CR3 maps each boot-reserved kernel stack slot at `KZERO + pa`.
//! MCS waiters write their predecessor's stack node on another
//! CPU; a private per-process alias could name the wrong node.
//!
//! `arm_guards` splits the boot alias and leaves the lowest page of each
//! `KSTACK_PAGES` slot unmapped. An overflow faults before it can corrupt the
//! adjacent stack. Returning a slot requires no page-table changes or
//! shootdown. The exiting CPU must switch to the scheduler stack before
//! `reap_moribund` can zero the usable pages and release the slot.
//!
//! Host tests use an allocated block with the identity alias.

use core::sync::atomic::{AtomicU64, Ordering};

use port::mem::PAGE_SIZE_4K;

use crate::proc::{KSTACK_PAGES, MAX_PROCS};

/// One kernel stack slot: its pages, contiguous; the lowest is the
/// unmapped guard page below the stack (the module header).
pub const SLOT_BYTES: u64 = (KSTACK_PAGES * PAGE_SIZE_4K) as u64;

/// Whether `va` lies on a stack's guard page: the first page of a slot
/// of the arena whose first byte is at `base_va`.  A fault names one
/// byte of the page, so the page is what is classified.
fn is_guard_page(base_va: u64, va: u64) -> bool {
    let page = va & !(PAGE_SIZE_4K as u64 - 1);
    let off = page.wrapping_sub(base_va);
    page >= base_va && off < arena_bytes() && off.is_multiple_of(SLOT_BYTES)
}

/// The arena holds one slot per process-table entry: a proc can never
/// fail for want of a stack while the table has room.
const WORDS: usize = MAX_PROCS.div_ceil(64);

/// The free slots, one bit each (set = taken).  Lock-free: a slot is
/// taken with a CAS on its word and returned with a bit clear.
struct Bitmap {
    used: [AtomicU64; WORDS],
}

impl Bitmap {
    const fn new() -> Bitmap {
        Bitmap { used: [const { AtomicU64::new(0) }; WORDS] }
    }

    /// The lowest free slot, or None when every slot is taken.
    fn alloc(&self) -> Option<usize> {
        for (w, word) in self.used.iter().enumerate() {
            let mut bits = word.load(Ordering::Relaxed);
            while bits != !0 {
                let bit = bits.trailing_ones() as usize;
                match word.compare_exchange_weak(
                    bits,
                    bits | 1 << bit,
                    Ordering::AcqRel,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => return Some(w * 64 + bit),
                    Err(now) => bits = now,
                }
            }
        }
        None
    }

    /// Return a slot.  False when it was already free — a double free,
    /// or a PA that never came from [`alloc`](Bitmap::alloc).
    fn free(&self, slot: usize) -> bool {
        let Some(word) = self.used.get(slot / 64) else { return false };
        word.fetch_and(!(1 << (slot % 64)), Ordering::AcqRel) & (1 << (slot % 64)) != 0
    }
}

/// The arena's size: one slot per process-table entry.
pub fn arena_bytes() -> u64 {
    MAX_PROCS as u64 * SLOT_BYTES
}

#[cfg(not(test))]
mod live {
    use core::sync::atomic::{AtomicU64, Ordering};

    use port::mem::PAGE_SIZE_4K;

    use super::{Bitmap, MAX_PROCS, SLOT_BYTES};
    use crate::proc::{KZERO, phys_ptr_mut};

    /// The arena's base PA — 0 until `init`.
    static BASE: AtomicU64 = AtomicU64::new(0);
    static FREE: Bitmap = Bitmap::new();
    static GUARDS: AtomicU64 = AtomicU64::new(0);

    /// Split the kernel alias around the arena at `base` and leave a
    /// guard page below every slot; the table pages come from `pages`
    /// `[start, end)`, a run in the first GiB.  Runs once at boot, before
    /// any AP starts and any proc exists, so every page table shares the
    /// result (each copies the boot PML4's kernel half).
    pub fn arm(base: u64, pages: (u64, u64)) -> Result<(), &'static str> {
        assert!(base.is_multiple_of(2 << 20), "kstack: arena base {base:#x} is not 2 MiB-aligned");
        let bytes = super::arena_bytes();
        let split = crate::directmap::arm_guards(base, bytes, SLOT_BYTES, pages)?;
        GUARDS.store(split.guards as u64, Ordering::Release);
        Ok(())
    }

    /// Publish the reserved, armed arena only after clearing the mapped pages of
    /// each slot. Skip the unmapped guard at the base of each slot.
    pub fn init(base: u64) {
        assert!(base != 0, "kstack: arena base is zero");
        assert!(base.is_multiple_of(2 << 20), "kstack: arena base {base:#x} is not 2 MiB-aligned");
        for slot in 0..MAX_PROCS as u64 {
            let start = base + slot * SLOT_BYTES + PAGE_SIZE_4K as u64;
            // SAFETY: the boot reservation names the arena at `base`,
            // inside the alias window (the page allocator's seeding chose
            // it there and holds it out of its pools); `start` is the
            // first mapped page of one slot and the length is the rest
            // of it.  Nothing else references the span until the first
            // alloc below.
            unsafe {
                core::ptr::write_bytes(
                    phys_ptr_mut(start),
                    0,
                    (SLOT_BYTES - PAGE_SIZE_4K as u64) as usize,
                );
            }
        }
        BASE.store(base, Ordering::Release);
    }

    /// Whether `va` is one of the guard pages below a stack — the
    /// signature of a kernel path that ran off the bottom of its stack.
    pub fn is_guard(va: usize) -> bool {
        let base = BASE.load(Ordering::Acquire);
        base != 0 && super::is_guard_page(KZERO + base, va as u64)
    }

    /// `(slots, slot bytes, guard pages)` for the boot line.
    pub fn info() -> (usize, u64, usize) {
        (MAX_PROCS, SLOT_BYTES, GUARDS.load(Ordering::Acquire) as usize)
    }

    /// Take a slot; its base PA.  None once every slot is taken.
    pub fn alloc() -> Option<u64> {
        let base = BASE.load(Ordering::Acquire);
        assert!(base != 0, "kstack: alloc before init");
        FREE.alloc().map(|slot| base + slot as u64 * SLOT_BYTES)
    }

    /// Clear only the mapped pages before releasing the slot bit: another CPU may
    /// seed a new frame immediately. The caller runs on the scheduler stack or
    /// the parent's stack during construction unwind.
    pub fn free(base_pa: u64) {
        let base = BASE.load(Ordering::Acquire);
        let in_arena = base != 0
            && base_pa >= base
            && base_pa < base + super::arena_bytes()
            && (base_pa - base).is_multiple_of(SLOT_BYTES);
        debug_assert!(in_arena, "kstack: {base_pa:#x} is not an arena slot");
        if !in_arena {
            return;
        }
        let slot = ((base_pa - base) / SLOT_BYTES) as usize;
        // SAFETY: `base_pa` names a slot of the arena the boot
        // reservation holds out of the frame allocator (`init`'s
        // contract, the same span `init` zeroes); the span written is its
        // mapped part, the guard page below it left alone; and no CPU runs
        // on it — the slot's bit is still set, so only the caller can be
        // returning it, and the caller is where the doc above says (the
        // deferred reap, or an unwind), never on this stack.
        unsafe {
            core::ptr::write_bytes(
                phys_ptr_mut(base_pa + PAGE_SIZE_4K as u64),
                0,
                (SLOT_BYTES - PAGE_SIZE_4K as u64) as usize,
            );
        }
        // Evaluated in every build: the bit is what lets the slot be taken
        // again (inside a `debug_assert!` it was not evaluated in release,
        // and no slot ever came back there).
        let returned = FREE.free(slot);
        debug_assert!(returned, "kstack: slot {base_pa:#x} returned twice");
    }

    /// The stack's top VA — the alias of the byte after its last page.
    pub fn top_va(base_pa: u64) -> usize {
        (KZERO + base_pa + SLOT_BYTES) as usize
    }
}

#[cfg(not(test))]
pub use live::{alloc, arm, free, info, init, is_guard, top_va};

/// The host-test seam: a page-aligned, zeroed host block stands in
/// for the slot, its address for the PA, and the alias is the identity.
/// No page tables exist on the host, so nothing is ever a guard there.
#[cfg(test)]
mod host {
    use alloc::alloc::{Layout, alloc_zeroed, dealloc};

    use port::mem::PAGE_SIZE_4K;

    use super::SLOT_BYTES;

    fn layout() -> Layout {
        Layout::from_size_align(SLOT_BYTES as usize, PAGE_SIZE_4K).unwrap()
    }

    pub fn alloc() -> Option<u64> {
        // SAFETY: the layout has a non-zero size.
        let p = unsafe { alloc_zeroed(layout()) } as u64;
        (p != 0).then_some(p)
    }

    pub fn free(base_pa: u64) {
        // SAFETY: `base_pa` is a live block this module's `alloc` returned
        // for exactly this layout.
        unsafe { dealloc(base_pa as *mut u8, layout()) };
    }

    pub fn top_va(base_pa: u64) -> usize {
        (base_pa + SLOT_BYTES) as usize
    }
}

#[cfg(test)]
pub use host::{alloc, free, top_va};

#[cfg(test)]
pub fn is_guard(_va: usize) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::{
        Bitmap, KSTACK_PAGES, MAX_PROCS, PAGE_SIZE_4K, SLOT_BYTES, arena_bytes, is_guard_page,
    };

    #[test]
    fn arena_is_one_slot_per_process_table_entry() {
        assert_eq!(arena_bytes(), MAX_PROCS as u64 * SLOT_BYTES);
    }

    /// Check the slot size and the first-page guard at both arena boundaries,
    /// including a page-aligned base that is not a multiple of SLOT_BYTES (the
    /// host's block; a 2 MiB base is whole 64 KiB slots).
    #[test]
    fn a_slot_is_kstack_pages_and_its_first_page_is_the_guard() {
        assert_eq!(SLOT_BYTES, (KSTACK_PAGES * PAGE_SIZE_4K) as u64);
        assert_eq!(SLOT_BYTES, 64 * 1024);
        assert!((2u64 << 20).is_multiple_of(SLOT_BYTES));
        let base = 0xffff_ff00_0020_1000u64;
        assert!(base.is_multiple_of(PAGE_SIZE_4K as u64));
        assert!(!base.is_multiple_of(SLOT_BYTES));
        let top = base + arena_bytes();
        assert!(is_guard_page(base, base), "the first slot's guard");
        assert!(is_guard_page(base, base + 8), "the pushed frame's second qword");
        assert!(is_guard_page(base, base + PAGE_SIZE_4K as u64 - 8), "the page's last qword");
        assert!(is_guard_page(base, base + SLOT_BYTES), "the second slot's guard");
        assert!(is_guard_page(base, top - SLOT_BYTES + 0x1f0), "the last slot's guard");
        // the stack's own pages, the page above the arena and everything below it
        assert!(!is_guard_page(base, base + 4096));
        assert!(!is_guard_page(base, base + SLOT_BYTES - 4096));
        assert!(!is_guard_page(base, top));
        assert!(!is_guard_page(base, base - 4096));
        assert!(
            !is_guard_page(base, base + SLOT_BYTES + PAGE_SIZE_4K as u64),
            "the second page of the second slot"
        );
    }

    #[test]
    fn host_alloc_and_free_succeed_for_non_power_of_two_slot() {
        let base = super::alloc().expect("host kstack alloc");
        assert!(base.is_multiple_of(PAGE_SIZE_4K as u64));
        assert_eq!(super::top_va(base) as u64, base + SLOT_BYTES);
        super::free(base);
    }

    #[test]
    fn slots_are_handed_out_lowest_first_and_run_out() {
        let b = Bitmap::new();
        let first: Vec<usize> = (0..200).map(|_| b.alloc().unwrap()).collect();
        assert_eq!(first, (0..200).collect::<Vec<_>>());
        for _ in 200..MAX_PROCS {
            assert!(b.alloc().is_some());
        }
        assert!(b.alloc().is_none(), "every process-table entry already has its slot");
    }

    #[test]
    fn a_returned_slot_is_reused_and_a_second_return_is_refused() {
        let b = Bitmap::new();
        assert_eq!(b.alloc(), Some(0));
        assert_eq!(b.alloc(), Some(1));
        assert!(b.free(0));
        assert!(!b.free(0), "a double return must be visible");
        assert_eq!(b.alloc(), Some(0), "the freed slot is the lowest free one again");
        assert!(!b.free(MAX_PROCS), "a slot index past the arena is refused");
    }

    #[test]
    fn words_are_independent() {
        // Slots straddling word boundaries (64, 128, 192): a set bit in
        // one word must not hide a free bit in the next.
        let b = Bitmap::new();
        for _ in 0..64 {
            b.alloc().unwrap();
        }
        assert_eq!(b.alloc(), Some(64));
        assert!(b.free(63));
        assert_eq!(b.alloc(), Some(63));
        assert_eq!(b.alloc(), Some(65));
    }
}
