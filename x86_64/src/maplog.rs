//! x86_64/src/maplog.rs — a proc's user mappings, keyed by virtual
//! address, on the shared growing log.
//!
//! The log is `port::proclog::ProcLog`: a growing Flattened TPHT in page
//! frames, safe between two CPUs (the protocol is documented there: reads
//! lock-free behind a reader ticket, inserts and steps under the process
//! table's lock with the next table built before it, no step under a
//! walk).  An architecture gives it three things, and they are this file:
//!
//! - the frames ([`ArchFrames`]): the page allocator behind `proc`'s seam
//!   and the kernel's alias of a frame (`KZERO` below 1 GiB, the direct
//!   map above) — on the host, the seam's heap pages;
//! - the lock ([`Procs`]): `PROC_TABLE`;
//! - the record ([`MappingRecord`]): a page's number, then its frame in
//!   the low 48 bits of a word with the segment kind above them.
//!
//! So nothing of the table, its frames or its handshake is the
//! architecture's own; both architectures run the one log.

use port::framestore::{Frames, NoFrame};
use port::mcslock::LockNode;
use port::mem::PAGE_SIZE_4K;
use port::proclog::{LogLock, ProcLog, Record};

use crate::proc::{
    MappingRecord, SegKind, PROC_TABLE, alloc_phys_page, alloc_phys_page_no_evict, free_phys_page,
    phys_ptr_mut,
};

/// A record's frame is the low 48 bits of its word.
const PA_MASK: u64 = 0x0000_ffff_ffff_ffff;
/// The segment kind sits above the frame.
const KIND_SHIFT: u64 = 48;
/// The user half: 128 TiB of virtual address.
const USER_VA_LIMIT: usize = 1 << 47;

/// The kernel's frames: one zeroed page from the allocator, given back
/// to it, and reached through the kernel's alias.
pub struct ArchFrames;

// SAFETY: `alloc_phys_page` hands out a page that is zeroed and that
// nobody else reads or writes until `free_phys_page` returns it (the
// seam's contract, the same in the kernel and in the tests); `phys_ptr_mut`
// is that page's kernel address, mapped for as long as it is held.
unsafe impl Frames for ArchFrames {
    fn take() -> Result<u64, NoFrame> {
        alloc_phys_page().map_err(|_| NoFrame)
    }

    fn give(pa: u64) {
        free_phys_page(pa)
    }

    fn at(pa: u64) -> *mut u8 {
        phys_ptr_mut(pa)
    }
}

/// Non-evicting frames for `SwapIndex` (`GrowingTpht<2, FrameStore<ArchFramesNoEvict>>`):
/// never recurses into eviction while paging out (plan 17-02).
pub struct ArchFramesNoEvict;

// SAFETY: `alloc_phys_page_no_evict` hands out a zeroed owned page with the
// same lifetime contract as `ArchFrames`, without invoking eviction.
unsafe impl Frames for ArchFramesNoEvict {
    fn take() -> Result<u64, NoFrame> {
        alloc_phys_page_no_evict().map_err(|_| NoFrame)
    }

    fn give(pa: u64) {
        free_phys_page(pa)
    }

    fn at(pa: u64) -> *mut u8 {
        phys_ptr_mut(pa)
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
        // Plan 09-18: the last code the three bits hold.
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
        debug_assert!(
            self.va < USER_VA_LIMIT && self.va & (PAGE_SIZE_4K - 1) == 0,
            "mapping log: {:#x} is not a user page",
            self.va
        );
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
    use super::*;
    use crate::proc::frames_outstanding;

    const K: usize = PAGE_SIZE_4K;

    /// The record through the log's two words and back, for every segment
    /// kind: the page, the frame and the kind, and the page rounded down
    /// by the log, not by the record.
    #[test]
    fn a_mapping_record_round_trips_through_the_log_for_every_kind() {
        let before = frames_outstanding();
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
            let frame = 0x1234_5000 + i * K;
            log.insert(MappingRecord::at(va, frame, *kind)).expect("insert");
            assert_eq!(log.get(va), Some(MappingRecord { va, phys: frame, size: K, kind: *kind }));
            assert_eq!(log.get(va + 0x123).map(|rec| (rec.va, rec.kind)), Some((va, *kind)));
        }
        assert_eq!(log.len(), kinds.len());
        drop(log);
        assert_eq!(frames_outstanding(), before, "every frame goes back through the seam");
    }

    /// Plan 17-03 Task 3: a 2 MiB MappingRecord round-trips its size bit and
    /// `lookup_mapping` resolves any interior VA of the 2 MiB window.
    #[test]
    fn mapping_record_2m_round_trips_and_resolves_interior_vas() {
        let before = frames_outstanding();
        let mut log = MappingLog::new();
        let base_va = 0x0000_0020_0020_0000;
        let block_pa = 0x0000_0000_0440_0000;
        let rec = MappingRecord::at_2m(base_va, block_pa, SegKind::Attached);
        log.insert(rec).expect("insert 2m record");
        assert_eq!(log.get(base_va), Some(rec));
        assert_eq!(log.get(base_va + 7 * K), None, "exact lookup only hits base");
        assert_eq!(lookup_mapping(&log, base_va), Some(rec));
        assert_eq!(lookup_mapping(&log, base_va + 7 * K), Some(rec));
        assert_eq!(lookup_mapping(&log, base_va + port::mem::PAGE_SIZE_2M - 1), Some(rec));
        assert_eq!(lookup_mapping(&log, base_va + port::mem::PAGE_SIZE_2M), None);
        drop(log);
        assert_eq!(frames_outstanding(), before);
    }

    /// The frames are the proc seam's pages: a page taken is found at its
    /// own address and given back once.
    #[test]
    fn the_frames_are_the_seam_s_pages() {
        let before = frames_outstanding();
        let pa = <ArchFrames as Frames>::take().expect("a page");
        assert_eq!(frames_outstanding(), before + 1);
        assert_eq!(<ArchFrames as Frames>::at(pa) as u64, pa, "on the host a frame's address is the page");
        <ArchFrames as Frames>::give(pa);
        assert_eq!(frames_outstanding(), before, "given back once");
    }
}
