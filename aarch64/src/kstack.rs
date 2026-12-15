//! Guarded kernel-stack windows, one per process-table slot.
//!
//! Boot reserves `MAX_PROCS` windows of `SLOT_BYTES` in kernel VA space.
//! Construction allocates `KSTACK_PAGES` frames but maps only indices 1 and
//! above. The bottom page faults on overflow instead of allowing a write into
//! the next stack. Reaping removes those leaves before the slot or its frames
//! can be reused:
//!
//! - every leaf goes valid → invalid → valid and never valid → valid —
//!   no break-before-make question arises on a reused window;
//! - a window's page-table pages are allocated the first time its slot is
//!   used and never again, so the kernel table stops growing;
//! - between two occupants a window maps nothing, and a stray access to a
//!   dead stack takes the guard's fault;
//! - the root table's own `KZERO + PA` alias is NOT a stack's: it is one
//!   leaf of the kernel's lazy direct map (as for every page the kernel
//!   touches by address), and it stays, as a property of the frame.
//!
//! Who may touch a window: the CPU building the slot's process, before the
//! process exists in the table (the slot is reserved meanwhile —
//! proc.rs's `BUILDING`), and the CPU that ran its exit, from its scheduler
//! stack, after the hand-off left the stack (proc.rs's `reap`); rfork's
//! unwind, on the parent's stack, for a child that never ran.  The slot is
//! freed after the unmap and taken before the map, so no two processes
//! ever share a window.

use core::sync::atomic::{AtomicUsize, Ordering};

use port::mem::{PAGE_SIZE_4K, PhysAddr, PhysRange};
#[cfg(not(test))]
use port::println;

use crate::proc::{KSTACK_PAGES, MAX_PROCS};
use crate::vm::{
    self, Entry, PageSize, PhysPageAllocator, RootPageTableType, VaMapping, VmTraitImpl,
};

/// One window: a stack's pages, the first of them the guard's address.
pub(crate) const SLOT_BYTES: usize = KSTACK_PAGES * PAGE_SIZE_4K;

/// The whole arena: one window per process-table slot.
pub(crate) fn arena_bytes() -> usize {
    MAX_PROCS * SLOT_BYTES
}

/// The arena's base address — 0 until `init` reserved it.
static BASE: AtomicUsize = AtomicUsize::new(0);

/// Reserve the arena from the kernel's device-VA allocator.  Once, at boot,
/// before the first process is built.
pub(crate) fn init() {
    let span = vm::next_free_device_va_span(arena_bytes());
    let VaMapping::Addr(base) = span else {
        unreachable!("next_free_device_va_span answers with an address")
    };
    let was = BASE.swap(base, Ordering::Release);
    assert!(was == 0, "kstack: the arena is reserved twice");
}

/// The arena's base.
fn base() -> usize {
    let base = BASE.load(Ordering::Acquire);
    assert!(base != 0, "kstack: the arena is not reserved (init runs from main9)");
    base
}

/// The first address of `slot`'s window — the guard's.
fn window(slot: u16) -> usize {
    base() + usize::from(slot) * SLOT_BYTES
}

/// The top of the stack in `slot`: the byte after its last page — a
/// process's `kstack_top`.
pub(crate) fn top_va(slot: u16) -> usize {
    window(slot) + SLOT_BYTES
}

/// Install the stack in an empty window, skipping guard page zero. On failure
/// clear the installed prefix; the caller still owns all frames.
pub(crate) fn map(slot: u16, kstack_pas: &[u64; KSTACK_PAGES]) -> Result<(), &'static str> {
    let at = window(slot);
    for (i, &pa) in kstack_pas.iter().enumerate().skip(1) {
        let mut physalloc = PhysPageAllocator {};
        let mut vmt = VmTraitImpl {};
        let mapped = vm::kernel_pagetable().map_phys_range(
            &mut physalloc,
            &mut vmt,
            "prockstack",
            &PhysRange::with_pa_len(PhysAddr::new(pa), PAGE_SIZE_4K),
            VaMapping::Addr(at + i * PAGE_SIZE_4K),
            Entry::rw_kernel_data(),
            PageSize::Page4K,
            RootPageTableType::Kernel,
        );
        if let Err(err) = mapped {
            for mapped in 1..i {
                vm::clear_kernel_leaf(at + mapped * PAGE_SIZE_4K);
            }
            println!("proc: kernel stack map failed at page {i}: {err:?}");
            return Err("proc: kernel stack map failed");
        }
    }
    Ok(())
}

/// Clear every mapped leaf and invalidate it across CPUs. No CPU may still
/// run on this stack. `clear_kernel_leaf` takes the kernel VM lock.
pub(crate) fn unmap(slot: u16) {
    let at = window(slot);
    for i in 1..KSTACK_PAGES {
        vm::clear_kernel_leaf(at + i * PAGE_SIZE_4K);
    }
}
