//! aarch64/src/maplog.rs — a proc's user mappings, keyed by virtual
//! address, on the shared growing log; and the frames the kernel's TPHT
//! tables are built from.
//!
//! The log is `port::proclog::ProcLog`: a growing Flattened TPHT in page
//! frames, safe between two CPUs (the protocol is documented there: reads
//! lock-free behind a reader ticket, inserts and steps under the process
//! table's lock with the next table built before it, no step under a
//! walk).  The store is `port::framestore::FrameStore`, the one the page
//! cache's table is built on too.  An architecture gives them three
//! things, and they are this file:
//!
//! - the frames ([`ArchFrames`]): one zeroed page from the allocator, with
//!   its `KZERO + pa` alias mapped in the kernel table.  aarch64 has no
//!   permanent mapping of RAM: a page is reached at `KZERO + pa` once its
//!   alias is mapped (as the fork's copy loop maps the pages it copies
//!   through).  A table frame's alias lasts exactly as long as the table
//!   holds the frame: `give` tears it down before the page goes back, since
//!   back in the allocator it may be anyone's page next.  On the host there
//!   is no allocator and no kernel table: the frames are heap pages;
//! - the lock ([`Procs`]): `PROC_TABLE`;
//! - the record ([`MappingRecord`]): a page's number, then its frame in
//!   the low 48 bits of a word with the segment kind above them.
//!
//! Indexing by VA avoids a linear scan on every fault. Table growth consumes
//! page frames rather than the fixed kernel heap.

use port::framestore::{Frames, NoFrame};
use port::mcslock::LockNode;
use port::mem::PAGE_SIZE_4K;
use port::proclog::{LogLock, ProcLog, Record};

#[cfg(not(test))]
use port::mem::{PhysAddr, PhysRange};
#[cfg(not(test))]
use crate::pagealloc::{allocate_physpage, allocate_physpage_no_evict, deallocate_physpage};
#[cfg(not(test))]
use crate::param::KZERO;
use crate::proc::{MappingRecord, SegKind, PROC_TABLE};
#[cfg(not(test))]
use crate::vm::{
    self, Entry, PageSize, PhysPageAllocator, PhysPageAllocatorNoEvict, RootPageTableType,
    VaMapping, VmTraitImpl,
};

/// A record's frame is the low 48 bits of its word.
const PA_MASK: u64 = 0x0000_ffff_ffff_ffff;
/// The segment kind sits above the frame.
const KIND_SHIFT: u64 = 48;

/// The kernel's frames: one zeroed page from the allocator, its `KZERO + pa`
/// alias mapped for exactly as long as the table holds it, then given back
/// to the allocator with the alias gone.
pub struct ArchFrames;

/// Map (or idempotently re-map) a page's `KZERO + pa` alias in the kernel
/// table, read/write, as `proc::map_kernel_alias` does for the fork.
#[cfg(not(test))]
fn alias(pa: u64) -> Result<(), vm::PageTableError> {
    let mut physalloc = PhysPageAllocator {};
    let mut vmt = VmTraitImpl {};
    vm::kernel_pagetable()
        .map_phys_range(
            &mut physalloc,
            &mut vmt,
            "tphtframe",
            &PhysRange::with_pa_len(PhysAddr::new(pa), PAGE_SIZE_4K),
            VaMapping::Offset(KZERO),
            Entry::rw_kernel_data(),
            PageSize::Page4K,
            RootPageTableType::Kernel,
        )
        .map(|_| ())
}

/// Prove the frames' contract on this machine, once, with one frame:
/// taken, the frame is written through its alias (so the alias is mapped);
/// given back, the alias is gone.  Called from the one-shot boot
/// information line, after the console exists; every lock it takes it
/// takes alone.
#[cfg(not(test))]
pub fn selftest() {
    let Ok(pa) = <ArchFrames as Frames>::take() else {
        port::println!("maplog: frame selftest skipped, no frame to take");
        return;
    };
    // SAFETY: by the contract of `Frames`, the page `take` handed out is
    // zeroed, held by this caller alone, and mapped read/write at `at(pa)`
    // for `PAGE_SIZE_4K` bytes until `give`.
    unsafe { core::ptr::write_bytes(<ArchFrames as Frames>::at(pa), 0x5a, PAGE_SIZE_4K) };
    <ArchFrames as Frames>::give(pa);
    let va = (pa as usize).wrapping_add(KZERO);
    assert!(!vm::clear_kernel_leaf(va), "maplog: a frame's alias outlived its frame ({va:#x})");
    port::println!("maplog: frame alias selftest ok (pa {pa:#x})");
}

// The host's frames: page-sized, page-aligned heap allocations, counted
// per thread so a test can prove a structure gave every frame back.
#[cfg(test)]
mod seam {
    use std::alloc::{Layout, alloc, dealloc, handle_alloc_error};
    use std::cell::Cell;

    use super::NoFrame;
    use super::PAGE_SIZE_4K;

    thread_local! {
        /// Frames this thread has taken and not given back.  A frame may be
        /// given back on another thread than it was taken (a table one
        /// thread built is dropped by another), so the count saturates at
        /// zero rather than fail.
        static OUT: Cell<usize> = const { Cell::new(0) };
    }

    fn layout() -> Layout {
        Layout::from_size_align(PAGE_SIZE_4K, PAGE_SIZE_4K).expect("a page's layout")
    }

    pub(super) fn take() -> Result<u64, NoFrame> {
        // SAFETY: the layout is non-zero (a constant 4 KiB).
        let page = unsafe { alloc(layout()) };
        if page.is_null() {
            handle_alloc_error(layout());
        }
        // SAFETY: `page` is `PAGE_SIZE_4K` bytes just allocated, as the
        // layout says.
        unsafe { page.write_bytes(0, PAGE_SIZE_4K) };
        OUT.with(|out| out.set(out.get() + 1));
        Ok(page as u64)
    }

    pub(super) fn give(pa: u64) {
        // SAFETY: `pa` came from `take`'s `alloc` with this layout, and is
        // given back once here.
        unsafe { dealloc(pa as *mut u8, layout()) };
        OUT.with(|out| out.set(out.get().saturating_sub(1)));
    }

    pub(super) fn outstanding() -> usize {
        OUT.with(Cell::get)
    }
}

// SAFETY: in the kernel, `allocate_physpage` hands out a page that is
// zeroed and that nobody else reads or writes until `deallocate_physpage`
// returns it, and `take` maps that page read/write at `KZERO + pa` in the
// kernel table before returning, so `at` is a mapped address for as long
// as the page is held; `give` tears that alias down before the page goes
// back, so nothing reaches the page through the kernel's table once the
// allocator may hand it to anyone.
// On the host, `take` hands out a zeroed, page-aligned, exclusively held
// heap allocation and `give` returns it once.
unsafe impl Frames for ArchFrames {
    fn take() -> Result<u64, NoFrame> {
        #[cfg(not(test))]
        {
            let pa = allocate_physpage().map_err(|_| NoFrame)?.addr();
            if alias(pa).is_err() {
                let _ = deallocate_physpage(PhysAddr::new(pa));
                return Err(NoFrame);
            }
            // The allocator's zero_frame is best-effort during its one-time
            // alias setup; the Frames contract promises a zeroed frame, so
            // zero it here through the alias just mapped.
            // SAFETY: alias(pa) just mapped this exclusively owned frame
            // read/write at KZERO + pa for PAGE_SIZE_4K bytes.
            unsafe {
                core::ptr::write_bytes((pa as usize).wrapping_add(KZERO) as *mut u8, 0, PAGE_SIZE_4K);
            }
            Ok(pa)
        }
        #[cfg(test)]
        {
            seam::take()
        }
    }

    fn give(pa: u64) {
        #[cfg(not(test))]
        {
            // The alias goes down before the page goes back: it runs under
            // the kernel VM lock with nothing else held (a replaced table
            // is freed after the lock that guarded it), and a frame taken
            // and given back without its alias (the map failed) has none
            // to clear.
            let va = (pa as usize).wrapping_add(KZERO);
            let _ = vm::clear_kernel_leaf(va);
            if let Err(err) = deallocate_physpage(PhysAddr::new(pa)) {
                port::println!("maplog: give back frame {pa:#x}: {err:?}");
            }
        }
        #[cfg(test)]
        {
            seam::give(pa);
        }
    }

    fn at(pa: u64) -> *mut u8 {
        #[cfg(not(test))]
        {
            (pa as usize).wrapping_add(KZERO) as *mut u8
        }
        #[cfg(test)]
        {
            pa as *mut u8
        }
    }
}

/// Non-evicting frames for `SwapIndex` (`GrowingTpht<2, FrameStore<ArchFramesNoEvict>>`):
/// allocates both the frame and any intermediate kernel alias page tables without
/// invoking eviction, so page-out never recurses into eviction.
pub struct ArchFramesNoEvict;

#[cfg(not(test))]
fn alias_no_evict(pa: u64) -> Result<(), vm::PageTableError> {
    let mut physalloc = PhysPageAllocatorNoEvict {};
    let mut vmt = VmTraitImpl {};
    vm::kernel_pagetable()
        .map_phys_range(
            &mut physalloc,
            &mut vmt,
            "swapidxframe",
            &PhysRange::with_pa_len(PhysAddr::new(pa), PAGE_SIZE_4K),
            VaMapping::Offset(KZERO),
            Entry::rw_kernel_data(),
            PageSize::Page4K,
            RootPageTableType::Kernel,
        )
        .map(|_| ())
}

// SAFETY: same lifetime and exclusive-ownership contract as `ArchFrames`,
// differing only in using non-evicting allocation.
unsafe impl Frames for ArchFramesNoEvict {
    fn take() -> Result<u64, NoFrame> {
        #[cfg(not(test))]
        {
            let pa = allocate_physpage_no_evict().map_err(|_| NoFrame)?.addr();
            if alias_no_evict(pa).is_err() {
                let _ = deallocate_physpage(PhysAddr::new(pa));
                return Err(NoFrame);
            }
            // SAFETY: alias_no_evict(pa) just mapped this exclusively owned
            // frame read/write at KZERO + pa for PAGE_SIZE_4K bytes.
            unsafe {
                core::ptr::write_bytes((pa as usize).wrapping_add(KZERO) as *mut u8, 0, PAGE_SIZE_4K);
            }
            Ok(pa)
        }
        #[cfg(test)]
        {
            seam::take()
        }
    }

    fn give(pa: u64) {
        <ArchFrames as Frames>::give(pa)
    }

    fn at(pa: u64) -> *mut u8 {
        <ArchFrames as Frames>::at(pa)
    }
}

/// The process table's lock: every change to a log's structure runs under
/// it, so the evictor, which reads and removes a record under the same
/// lock, never meets a structure half changed.  Taken with nothing else
/// held: the order is ascending to `PAGE_ALLOC`, and nothing that runs
/// under it may take a frame.
pub struct Procs;

impl LogLock for Procs {
    fn held<R>(f: impl FnOnce() -> R) -> R {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        let value = f();
        drop(table);
        value
    }
}

/// The segment kinds' codes inside a record: three bits, 48 to 50 of the
/// record's second word (bits 52 to 63 are written by nothing).
pub(crate) fn kind_code(kind: SegKind) -> u64 {
    match kind {
        SegKind::Text => 0,
        SegKind::Data => 1,
        SegKind::Bss => 2,
        SegKind::Stack => 3,
        SegKind::Tos => 4,
        SegKind::Attached => 5,
        SegKind::AttachedReadOnly => 6,
        // The last code the three bits hold.
        SegKind::Rodata => 7,
    }
}

pub(crate) fn kind_of(code: u64) -> SegKind {
    match code {
        0 => SegKind::Text,
        1 => SegKind::Data,
        2 => SegKind::Bss,
        3 => SegKind::Stack,
        4 => SegKind::Tos,
        5 => SegKind::Attached,
        6 => SegKind::AttachedReadOnly,
        _ => SegKind::Rodata,
    }
}

/// Bit 51 of the record word marks a 2 MiB superpage mapping (`PAGE_SIZE_2M`).
const LARGE_2M_BIT: u64 = 1 << 51;

impl Record for MappingRecord {
    fn page(&self) -> usize {
        self.va
    }

    fn words(&self) -> [u64; 2] {
        debug_assert!(self.va & (PAGE_SIZE_4K - 1) == 0, "mapping log: {:#x} is not a page", self.va);
        debug_assert!(self.phys < 1usize << 48, "mapping log: {:#x} does not fit a record", self.phys);
        let size_bit = if self.size == port::mem::PAGE_SIZE_2M { LARGE_2M_BIT } else { 0 };
        [
            (self.va >> 12) as u64,
            (self.phys as u64) & PA_MASK | (kind_code(self.kind) << KIND_SHIFT) | size_bit,
        ]
    }

    fn from_words(key: u64, word: u64) -> Self {
        let size = if word & LARGE_2M_BIT != 0 {
            port::mem::PAGE_SIZE_2M
        } else {
            PAGE_SIZE_4K
        };
        MappingRecord {
            va: (key << 12) as usize,
            phys: (word & PA_MASK) as usize,
            size,
            kind: kind_of((word >> KIND_SHIFT) & 7),
        }
    }
}

/// Look up the mapping covering `va`: checks the exact 4 KiB page first (zero
/// extra overhead for 4 KiB pages), then falls back to the 2 MiB window base
/// when `va` lies inside a promoted 2 MiB block.
pub(crate) fn lookup_mapping(log: &MappingLog, va: usize) -> Option<MappingRecord> {
    if let Some(rec) = log.get(va) {
        return Some(rec);
    }
    let base = va & !(port::mem::PAGE_SIZE_2M - 1);
    log.get(base).filter(|rec| rec.size == port::mem::PAGE_SIZE_2M)
}

/// A proc's user mappings, by page.
pub type MappingLog = ProcLog<MappingRecord, ArchFrames, Procs>;

#[cfg(test)]
mod tests {
    use super::seam::outstanding;
    use super::*;

    /// The host frames are heap pages: one taken is found at its own
    /// address, zeroed, and given back once.
    #[test]
    fn the_host_frames_are_zeroed_pages_given_back_once() {
        let before = outstanding();
        let pa = <ArchFrames as Frames>::take().expect("a page");
        assert_eq!(outstanding(), before + 1);
        let page = <ArchFrames as Frames>::at(pa) as usize;
        assert_eq!(page, pa as usize, "on the host a frame's address is the page");
        // SAFETY (test): `take`'s page is `PAGE_SIZE_4K` zeroed bytes for
        // as long as it is held, by the `Frames` contract.
        let bytes = unsafe { core::slice::from_raw_parts(page as *const u8, PAGE_SIZE_4K) };
        assert!(bytes.iter().all(|&byte| byte == 0), "a frame comes zeroed");
        <ArchFrames as Frames>::give(pa);
        assert_eq!(outstanding(), before, "given back once");
    }

    /// The record through the log's two words and back, for every segment
    /// kind, and a log's frames back through the seam when it drops.
    #[test]
    fn a_mapping_record_round_trips_through_the_log_for_every_kind() {
        let before = outstanding();
        let kinds = [
            SegKind::Text,
            SegKind::Data,
            SegKind::Bss,
            SegKind::Stack,
            SegKind::Tos,
            SegKind::Attached,
            SegKind::AttachedReadOnly,
            SegKind::Rodata,
        ];
        let mut log = MappingLog::new();
        for (i, kind) in kinds.iter().enumerate() {
            let va = 0x7fff_ffff_f000 - i * 0x20_0000;
            let frame = 0x1234_5000 + i * PAGE_SIZE_4K;
            log.insert(MappingRecord::at(va, frame, *kind)).expect("insert");
            assert_eq!(log.get(va), Some(MappingRecord { va, phys: frame, size: PAGE_SIZE_4K, kind: *kind }));
            assert_eq!(log.get(va + 0x123).map(|rec| (rec.va, rec.kind)), Some((va, *kind)));
        }
        assert_eq!(log.len(), kinds.len());
        drop(log);
        assert_eq!(outstanding(), before, "every frame goes back through the seam");
    }

    /// A 2 MiB MappingRecord round-trips its size bit and
    /// `lookup_mapping` resolves any interior VA of the 2 MiB window.
    #[test]
    fn mapping_record_2m_round_trips_and_resolves_interior_vas() {
        let before = outstanding();
        let mut log = MappingLog::new();
        let base_va = 0x0000_0000_4020_0000;
        let block_pa = 0x0000_0000_8040_0000;
        let rec = MappingRecord::at_2m(base_va, block_pa, SegKind::Attached);
        log.insert(rec).expect("insert 2m record");
        assert_eq!(log.get(base_va), Some(rec));
        assert_eq!(log.get(base_va + 7 * PAGE_SIZE_4K), None);
        assert_eq!(lookup_mapping(&log, base_va), Some(rec));
        assert_eq!(lookup_mapping(&log, base_va + 7 * PAGE_SIZE_4K), Some(rec));
        assert_eq!(lookup_mapping(&log, base_va + port::mem::PAGE_SIZE_2M - 1), Some(rec));
        assert_eq!(lookup_mapping(&log, base_va + port::mem::PAGE_SIZE_2M), None);
        drop(log);
        assert_eq!(outstanding(), before);
    }
}
