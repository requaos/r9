#![forbid(unsafe_code)]
#![allow(clippy::duplicated_attributes)]

//! Demand-paged sealed-frame tracker (`ds/src/aead_pager.rs`, DIST-16).
//!
//! `AeadBackingTable` holds the per-page state of a `MeshLane::BulkPage`
//! backing segment.  The ingress path stages verified wire ciphertext while
//! the page is still sealed; the first `#PF` (or data abort) on a page claims
//! it through an atomic CAS state machine:
//!
//! ```text
//! EMPTY -> SEALED -> DECRYPTING -> RESIDENT
//! ```
//!
//! Exactly one faulting CPU runs ChaCha20: every other contender observes
//! `DECRYPTING` and retries until the winner publishes `RESIDENT` (SMP-03;
//! `RFMEM | RFSTACK` shared-address-space faults).
//!
//! A generation cutover is the second lifecycle hazard.  The transport
//! scrubs a retiring generation's RX keys as soon as its in-band marker
//! arrives, so [`AeadBackingTable::materialize_retiring_generation`] walks
//! every still-sealed slot bound to `(mount_id, generation)` and materializes
//! it *before* the keys are wiped.  It first quiesces faults
//! (`draining` + the in-flight counter), so no decrypt can be holding key
//! material across the scrub.
//!
//! Every byte of this module is safe Rust: the state is atomics and the
//! ticket travels as three `AtomicU64` words, never a transmuted struct.

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicUsize, Ordering};

/// A sealed/plaintext page.
pub const PAGE_SIZE: usize = 4096;

const STATE_EMPTY: u8 = 0;
const STATE_SEALED: u8 = 1;
const STATE_DECRYPTING: u8 = 2;
const STATE_RESIDENT: u8 = 3;

const NO_DRAIN: u32 = u32::MAX;

/// The cryptographic coordinates of one sealed 4 KiB page.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct SealedPageTicket {
    /// The mount the frame arrived on.
    pub mount_id: u16,
    /// `MeshLane` byte (`BulkPage = 2`).
    pub lane_id: u8,
    /// The frame's validated `FrameFlags`.
    pub flags: u8,
    /// The transport generation the RX keys belong to.
    pub key_gen: u32,
    /// The packet's `SeqNonce`.
    pub packet_seq: u64,
    /// The page's index inside the packet's data area.
    pub pkt_page_idx: u32,
    /// The physical frame holding the verified ciphertext.
    pub cipher_pfn: u32,
}

impl SealedPageTicket {
    /// RFC 9200 §6.2: page `i` starts at ChaCha20 block `1 + 64 * i`.
    #[inline]
    pub const fn chacha_block_counter(&self) -> u32 {
        1 + 64 * self.pkt_page_idx
    }
}

/// The architecture-specific half of a page materialization: read the
/// ciphertext frame, run the dual-path store and scrub the SIMD registers.
pub trait SealedFrameMaterializer {
    /// Decrypt `ticket`'s page into `dst_pfn`, writing the faulting
    /// `hot_cache_line` cache-hot and the remaining lines non-temporally.
    fn materialize_page(
        &self,
        ticket: &SealedPageTicket,
        dst_pfn: u32,
        hot_cache_line: usize,
    ) -> Result<(), PagerFaultError>;
}

/// Why a fault could not be resolved.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PagerFaultError {
    /// No staged frame backs this virtual page.
    UnmappedSlot,
    /// Another CPU owns `DECRYPTING`; retry the fault.
    ContendedRetry,
    /// The session closed, or the generation's keys were already scrubbed.
    SessionClosedOrGenerationScrubbed,
    /// The frame allocator or the crypto step refused the page.
    FrameAllocFailed,
}

impl core::fmt::Display for PagerFaultError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            PagerFaultError::UnmappedSlot => "no sealed frame backs the page",
            PagerFaultError::ContendedRetry => "another CPU is decrypting the page",
            PagerFaultError::SessionClosedOrGenerationScrubbed => {
                "the session closed or the generation was scrubbed"
            }
            PagerFaultError::FrameAllocFailed => "the page materialization failed",
        })
    }
}

/// The outcome of a resolved page fault.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FaultResolution {
    /// This fault ran the decryption and published `plain_pfn`.
    Materialized {
        /// The plaintext frame now installed.
        plain_pfn: u32,
    },
    /// Another fault (or the retiring-generation drain) materialized it.
    AlreadyResident {
        /// The plaintext frame already installed.
        plain_pfn: u32,
    },
}

/// A ticket's three 64-bit atomic words (`spin_cell::TicketCell`).
mod spin_cell {
    #![forbid(unsafe_code)]

    use super::SealedPageTicket;
    use core::sync::atomic::{AtomicU64, Ordering};

    pub struct TicketCell {
        // mount_id(16) | lane_id(8) | flags(8) | key_gen(32)
        word0: AtomicU64,
        // packet_seq(64)
        word1: AtomicU64,
        // pkt_page_idx(32) | pfn(32)  (cipher while SEALED, plain while RESIDENT)
        word2: AtomicU64,
    }

    impl TicketCell {
        pub const fn new() -> Self {
            Self {
                word0: AtomicU64::new(0),
                word1: AtomicU64::new(0),
                word2: AtomicU64::new(0),
            }
        }

        pub fn store_ticket(&self, t: &SealedPageTicket) {
            let w0 = (t.mount_id as u64)
                | ((t.lane_id as u64) << 16)
                | ((t.flags as u64) << 24)
                | ((t.key_gen as u64) << 32);
            let w2 = (t.pkt_page_idx as u64) | ((t.cipher_pfn as u64) << 32);
            self.word0.store(w0, Ordering::Relaxed);
            self.word1.store(t.packet_seq, Ordering::Relaxed);
            self.word2.store(w2, Ordering::Relaxed);
        }

        pub fn load_ticket(&self) -> SealedPageTicket {
            let w0 = self.word0.load(Ordering::Relaxed);
            let w1 = self.word1.load(Ordering::Relaxed);
            let w2 = self.word2.load(Ordering::Relaxed);
            SealedPageTicket {
                mount_id: (w0 & 0xFFFF) as u16,
                lane_id: ((w0 >> 16) & 0xFF) as u8,
                flags: ((w0 >> 24) & 0xFF) as u8,
                key_gen: (w0 >> 32) as u32,
                packet_seq: w1,
                pkt_page_idx: (w2 & 0xFFFF_FFFF) as u32,
                cipher_pfn: (w2 >> 32) as u32,
            }
        }

        /// Publish the plaintext frame, keeping the page index in word2's low
        /// half (so `load_ticket().cipher_pfn` names the resident frame).
        pub fn store_resident_pfn(&self, pfn: u32) {
            let low = self.word2.load(Ordering::Relaxed) & 0xFFFF_FFFF;
            self.word2.store(low | ((pfn as u64) << 32), Ordering::Relaxed);
        }
    }
}

struct AtomicPageSlot {
    state: AtomicU8,
    ticket: spin_cell::TicketCell,
}

impl AtomicPageSlot {
    const fn new() -> Self {
        Self { state: AtomicU8::new(STATE_EMPTY), ticket: spin_cell::TicketCell::new() }
    }

    fn observe(&self) -> u8 {
        self.state.load(Ordering::Acquire)
    }

    /// Claim a non-`DECRYPTING` slot for a new staging or a materialization.
    fn claim(&self) -> bool {
        let mut observed = self.observe();
        loop {
            if observed == STATE_DECRYPTING {
                return false;
            }
            match self.state.compare_exchange_weak(
                observed,
                STATE_DECRYPTING,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return true,
                Err(now) => observed = now,
            }
        }
    }
}

/// The page-state table backing one `MeshLane::BulkPage` segment.
pub struct AeadBackingTable<const PAGES: usize> {
    slots: [AtomicPageSlot; PAGES],
    /// A generation drain is in progress: refuse new materializations until
    /// it completes so no fault can hold retiring key material.
    draining: AtomicBool,
    /// The generation being drained (`NO_DRAIN` when idle).
    drain_gen: AtomicU32,
    /// Materializations between their CAS claim and their `RESIDENT` publish.
    in_flight: AtomicUsize,
}

impl<const PAGES: usize> Default for AeadBackingTable<PAGES> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const PAGES: usize> AeadBackingTable<PAGES> {
    pub const fn new() -> Self {
        #[allow(clippy::declare_interior_mutable_const)]
        const INIT: AtomicPageSlot = AtomicPageSlot::new();
        Self {
            slots: [INIT; PAGES],
            draining: AtomicBool::new(false),
            drain_gen: AtomicU32::new(NO_DRAIN),
            in_flight: AtomicUsize::new(0),
        }
    }

    /// Stage verified ciphertext for `vpage_idx` without decrypting it.
    ///
    /// A newer round's frame replaces a sealed or resident one (the caller
    /// owns the release of any superseded frame).  A slot another CPU is
    /// decrypting is not disturbed: staging refuses and the caller retries.
    pub fn stage_verified_ciphertext(&self, vpage_idx: usize, ticket: SealedPageTicket) -> bool {
        let Some(slot) = self.slots.get(vpage_idx) else {
            return false;
        };
        if !slot.claim() {
            return false;
        }
        slot.ticket.store_ticket(&ticket);
        slot.state.store(STATE_SEALED, Ordering::Release);
        true
    }

    /// Resolve one page fault.  `fault_va` selects the cache-hot line;
    /// `dst_pfn` is the frame the fault path allocated for the mapping.
    pub fn resolve_page_fault<M: SealedFrameMaterializer>(
        &self,
        vpage_idx: usize,
        fault_va: usize,
        dst_pfn: u32,
        materializer: &M,
    ) -> Result<FaultResolution, PagerFaultError> {
        self.resolve_fault(vpage_idx, fault_va, Some(dst_pfn), materializer)
    }

    /// Resolve one page fault into the frame that holds the sealed ciphertext
    /// (the exec path pre-allocates that frame at staging time).
    pub fn resolve_page_fault_in_place<M: SealedFrameMaterializer>(
        &self,
        vpage_idx: usize,
        fault_va: usize,
        materializer: &M,
    ) -> Result<FaultResolution, PagerFaultError> {
        self.resolve_fault(vpage_idx, fault_va, None, materializer)
    }

    fn resolve_fault<M: SealedFrameMaterializer>(
        &self,
        vpage_idx: usize,
        fault_va: usize,
        dst_pfn: Option<u32>,
        materializer: &M,
    ) -> Result<FaultResolution, PagerFaultError> {
        let slot = self.slots.get(vpage_idx).ok_or(PagerFaultError::UnmappedSlot)?;
        let hot_line = (fault_va & (PAGE_SIZE - 1)) >> 6;

        match slot.observe() {
            STATE_EMPTY => return Err(PagerFaultError::UnmappedSlot),
            STATE_RESIDENT => {
                return Ok(FaultResolution::AlreadyResident {
                    plain_pfn: slot.ticket.load_ticket().cipher_pfn,
                });
            }
            STATE_DECRYPTING => return Err(PagerFaultError::ContendedRetry),
            _ => {}
        }
        if self.draining.load(Ordering::Acquire) {
            return Err(PagerFaultError::ContendedRetry);
        }
        if slot
            .state
            .compare_exchange(STATE_SEALED, STATE_DECRYPTING, Ordering::Acquire, Ordering::Acquire)
            .is_err()
        {
            return match slot.observe() {
                STATE_RESIDENT => Ok(FaultResolution::AlreadyResident {
                    plain_pfn: slot.ticket.load_ticket().cipher_pfn,
                }),
                _ => Err(PagerFaultError::ContendedRetry),
            };
        }

        self.in_flight.fetch_add(1, Ordering::AcqRel);
        let ticket = slot.ticket.load_ticket();
        let target = dst_pfn.unwrap_or(ticket.cipher_pfn);
        let resolved = materializer.materialize_page(&ticket, target, hot_line.min(63));
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
        match resolved {
            Ok(()) => {
                slot.ticket.store_resident_pfn(target);
                slot.state.store(STATE_RESIDENT, Ordering::Release);
                Ok(FaultResolution::Materialized { plain_pfn: target })
            }
            Err(e) => {
                slot.state.store(STATE_SEALED, Ordering::Release);
                Err(e)
            }
        }
    }

    /// The frame a non-empty slot owns: ciphertext while sealed, plaintext
    /// while resident.
    pub fn slot_pfn(&self, vpage_idx: usize) -> Option<u32> {
        let slot = self.slots.get(vpage_idx)?;
        (slot.observe() != STATE_EMPTY).then(|| slot.ticket.load_ticket().cipher_pfn)
    }

    /// The plaintext frame of a resident page, if it is resident.
    pub fn resident_pfn(&self, vpage_idx: usize) -> Option<u32> {
        let slot = self.slots.get(vpage_idx)?;
        (slot.observe() == STATE_RESIDENT).then(|| slot.ticket.load_ticket().cipher_pfn)
    }

    /// The ticket of a sealed page, if it is still sealed.
    pub fn sealed_ticket(&self, vpage_idx: usize) -> Option<SealedPageTicket> {
        let slot = self.slots.get(vpage_idx)?;
        (slot.observe() == STATE_SEALED).then(|| slot.ticket.load_ticket())
    }

    /// How many slots matching `(mount_id, generation)` are still sealed.
    pub fn sealed_count(&self, mount_id: u16, generation: u32) -> usize {
        self.slots
            .iter()
            .filter(|slot| {
                if slot.observe() != STATE_SEALED {
                    return false;
                }
                let ticket = slot.ticket.load_ticket();
                ticket.mount_id == mount_id && ticket.key_gen == generation
            })
            .count()
    }

    /// Materialize every still-sealed slot bound to `(mount_id, retiring_gen)`
    /// before the caller scrubs that generation's RX keys.
    ///
    /// The drain quiesces concurrent faults first.  A fault that begins after
    /// the drain completes observes the scrubbed keys and fails with
    /// [`PagerFaultError::SessionClosedOrGenerationScrubbed`] from the
    /// materializer, which is a protocol-closed condition, never silent
    /// plaintext loss.
    pub fn materialize_retiring_generation<M: SealedFrameMaterializer>(
        &self,
        mount_id: u16,
        retiring_gen: u32,
        materializer: &M,
    ) -> Result<usize, PagerFaultError> {
        if self.draining.swap(true, Ordering::AcqRel) {
            return Err(PagerFaultError::ContendedRetry);
        }
        self.drain_gen.store(retiring_gen, Ordering::Release);
        let mut spins = 0usize;
        while self.in_flight.load(Ordering::Acquire) != 0 {
            core::hint::spin_loop();
            spins += 1;
            if spins > 1_000_000 {
                self.drain_gen.store(NO_DRAIN, Ordering::Release);
                self.draining.store(false, Ordering::Release);
                return Err(PagerFaultError::ContendedRetry);
            }
        }

        let mut drained = 0usize;
        let mut result = Ok(());
        for slot in &self.slots {
            if slot.observe() != STATE_SEALED {
                continue;
            }
            let ticket = slot.ticket.load_ticket();
            if ticket.mount_id != mount_id || ticket.key_gen != retiring_gen {
                continue;
            }
            if slot
                .state
                .compare_exchange(
                    STATE_SEALED,
                    STATE_DECRYPTING,
                    Ordering::Acquire,
                    Ordering::Relaxed,
                )
                .is_err()
            {
                continue;
            }
            // Decrypt in place: the ciphertext frame becomes the resident
            // frame, so a page that was never faulted keeps its bytes.
            match materializer.materialize_page(&ticket, ticket.cipher_pfn, 0) {
                Ok(()) => {
                    slot.ticket.store_resident_pfn(ticket.cipher_pfn);
                    slot.state.store(STATE_RESIDENT, Ordering::Release);
                    drained += 1;
                }
                Err(e) => {
                    slot.state.store(STATE_SEALED, Ordering::Release);
                    result = Err(e);
                    break;
                }
            }
        }
        self.drain_gen.store(NO_DRAIN, Ordering::Release);
        self.draining.store(false, Ordering::Release);
        result.map(|()| drained)
    }

    /// Drop every staged slot, handing each frame to `release` for scrubbing
    /// and freeing.  The connection teardown / migration rollback path.
    pub fn abort_and_drain_all(&self, mut release: impl FnMut(u32)) -> usize {
        self.draining.store(true, Ordering::Release);
        while self.in_flight.load(Ordering::Acquire) != 0 {
            core::hint::spin_loop();
        }
        let mut drained = 0usize;
        for slot in &self.slots {
            if slot.observe() == STATE_EMPTY {
                continue;
            }
            if !slot.claim() {
                continue;
            }
            release(slot.ticket.load_ticket().cipher_pfn);
            slot.state.store(STATE_EMPTY, Ordering::Release);
            drained += 1;
        }
        self.draining.store(false, Ordering::Release);
        drained
    }

    /// True while a retiring-generation drain owns the table.
    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::Acquire)
    }

    /// The generation a drain is retiring, if one is in flight.
    pub fn draining_generation(&self) -> Option<u32> {
        let generation = self.drain_gen.load(Ordering::Acquire);
        (generation != NO_DRAIN).then_some(generation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::sync::atomic::AtomicUsize;

    struct Count(AtomicUsize);

    impl SealedFrameMaterializer for Count {
        fn materialize_page(
            &self,
            _t: &SealedPageTicket,
            _dst: u32,
            _hot: usize,
        ) -> Result<(), PagerFaultError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn ticket(page: u32) -> SealedPageTicket {
        SealedPageTicket {
            mount_id: 1,
            lane_id: 2,
            flags: 0,
            key_gen: 0,
            packet_seq: 5,
            pkt_page_idx: page,
            cipher_pfn: 20 + page,
        }
    }

    #[test]
    fn state_machine_materializes_once_then_reports_resident() {
        let table = AeadBackingTable::<4>::new();
        let count = Count(AtomicUsize::new(0));
        assert!(table.stage_verified_ciphertext(1, ticket(0)));
        let first = table.resolve_page_fault(1, 0x1000, 77, &count).unwrap();
        assert_eq!(first, FaultResolution::Materialized { plain_pfn: 77 });
        let second = table.resolve_page_fault(1, 0x1000, 78, &count).unwrap();
        assert_eq!(second, FaultResolution::AlreadyResident { plain_pfn: 77 });
        assert_eq!(count.0.load(Ordering::SeqCst), 1);
        assert_eq!(table.resident_pfn(1), Some(77));
    }

    #[test]
    fn retiring_generation_only_drains_matching_sealed_slots() {
        let table = AeadBackingTable::<4>::new();
        let count = Count(AtomicUsize::new(0));
        assert!(table.stage_verified_ciphertext(0, ticket(0)));
        let mut other = ticket(1);
        other.key_gen = 1;
        assert!(table.stage_verified_ciphertext(1, other));
        assert_eq!(table.sealed_count(1, 0), 1);
        assert_eq!(table.materialize_retiring_generation(1, 0, &count).unwrap(), 1);
        assert_eq!(count.0.load(Ordering::SeqCst), 1);
        assert_eq!(table.sealed_count(1, 0), 0);
        assert_eq!(table.sealed_count(1, 1), 1);
    }

    #[test]
    fn abort_releases_every_frame() {
        let table = AeadBackingTable::<4>::new();
        for i in 0..4 {
            assert!(table.stage_verified_ciphertext(i as usize, ticket(i as u32)));
        }
        let mut released = alloc::vec::Vec::new();
        assert_eq!(table.abort_and_drain_all(|pfn| released.push(pfn)), 4);
        released.sort_unstable();
        assert_eq!(released, [20, 21, 22, 23]);
    }
}
