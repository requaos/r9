//! aarch64/src/kstack.rs — where a process's kernel stack lives in the
//! kernel's own address space.
//!
//! Every process's kernel stack is 32 KiB — `KSTACK_PAGES` pages (proc.rs),
//! the lowest of them the GUARD: an address with no leaf, so a kernel path
//! that runs off the bottom of its stack takes a named translation fault
//! instead of writing into a neighbour's.  The pages are the process's own:
//! eight frames from the page allocator when it is built, back to the
//! allocator when it is swept, zeroed again before the next hand-out.
//!
//! The addresses are the process's TABLE SLOT's.  `MAX_PROCS` windows of
//! 32 KiB are reserved from the kernel's device-VA allocator once, at boot
//! (`init`); the process built in slot N has its stack in window N, mapped
//! when it is built (`map`) and unmapped when it is swept (`unmap`).
//!
//! Until 2026-11-30 each stack was mapped wherever the device-VA bump
//! allocator next pointed (eight steps of `vm::next_free_device_page4k`),
//! and the mapping was never taken down: "nobody resolves them again".
//! That held while no slot was ever used again and a dead stack's frames
//! were never handed out either.  The exit sweep (plan 09-03) changes both:
//! a slot takes its next process, and the allocator hands a dead stack's
//! frames to whoever asks.  Left as it was, every process born would have
//! left eight kernel leaves onto frames that become someone else's, and a
//! level-2 table page for every 64 processes born, for as long as the
//! machine runs.  With the windows:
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

/// Map a freshly built stack's pages into its slot's window: the guard
/// (page 0) gets no leaf, the other seven get theirs.  The window must
/// map nothing before the call (`unmap` ran, or the slot was never used):
/// every leaf goes invalid → valid.  A failure takes down what this call
/// mapped and leaves the window mapping nothing; the frames stay the
/// caller's to give back.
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

/// Take `slot`'s window down: its seven leaves go, each invalidated on
/// every CPU.  Runs where nothing stands on the stack and nothing holds
/// another lock (`vm::clear_kernel_leaf` takes the kernel table's own).
pub(crate) fn unmap(slot: u16) {
    let at = window(slot);
    for i in 1..KSTACK_PAGES {
        vm::clear_kernel_leaf(at + i * PAGE_SIZE_4K);
    }
}
