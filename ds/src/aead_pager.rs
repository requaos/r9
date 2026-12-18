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
//! ticket travels as atomic fields, never a transmuted struct.

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering, fence};

/// A sealed/plaintext page.
pub const PAGE_SIZE: usize = 4096;

const STATE_EMPTY: u8 = 0;
const STATE_SEALED: u8 = 1;
const STATE_DECRYPTING: u8 = 2;
const STATE_RESIDENT: u8 = 3;

const STATE_MASK: u64 = 0b11;
const SEQ_STEP: u64 = 1 << 2;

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
    /// Authenticated prefix to decrypt for this mapping (1..=PAGE_SIZE).
    pub valid_len: u16,
    /// The physical frame holding the verified ciphertext.
    pub cipher_pfn: u32,
}

impl SealedPageTicket {
    /// Checked RFC 9200 §6.2 start block (`1 + 64 * pkt_page_idx`), ensuring
    /// all 64 ChaCha20 blocks of the 4 KiB page fit within `u32` without wrap.
    #[inline]
    pub const fn checked_chacha_block_counter(&self) -> Option<u32> {
        let Some(offset) = self.pkt_page_idx.checked_mul(64) else {
            return None;
        };
        let Some(counter) = offset.checked_add(1) else {
            return None;
        };
        if counter.checked_add(64).is_none() {
            return None;
        }
        Some(counter)
    }

    /// RFC 9200 §6.2: page `i` starts at ChaCha20 block `1 + 64 * i`.
    /// Saturates to `u32::MAX` (rejected by ChaCha20 as `CounterExhausted`)
    /// if `pkt_page_idx` would overflow a 64-block 4 KiB page counter.
    #[inline]
    pub const fn chacha_block_counter(&self) -> u32 {
        match self.checked_chacha_block_counter() {
            Some(counter) => counter,
            None => u32::MAX,
        }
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

/// Atomic ticket fields published under the slot's sequence word.
mod spin_cell {
    #![forbid(unsafe_code)]

    use super::SealedPageTicket;
    use core::sync::atomic::{AtomicU16, AtomicU64, Ordering};

    pub struct TicketCell {
        // mount_id(16) | lane_id(8) | flags(8) | key_gen(32)
        word0: AtomicU64,
        // packet_seq(64)
        word1: AtomicU64,
        // pkt_page_idx(32) | pfn(32)  (cipher while SEALED, plain while RESIDENT)
        word2: AtomicU64,
        valid_len: AtomicU16,
    }

    impl TicketCell {
        pub const fn new() -> Self {
            Self {
                word0: AtomicU64::new(0),
                word1: AtomicU64::new(0),
                word2: AtomicU64::new(0),
                valid_len: AtomicU16::new(0),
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
            self.valid_len.store(t.valid_len, Ordering::Relaxed);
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
                valid_len: self.valid_len.load(Ordering::Relaxed),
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
    state: AtomicU64,
    ticket: spin_cell::TicketCell,
}

impl AtomicPageSlot {
    const fn new() -> Self {
        Self { state: AtomicU64::new(STATE_EMPTY as u64), ticket: spin_cell::TicketCell::new() }
    }

    #[inline]
    const fn next_state(prev_word: u64, next_tag: u8) -> u64 {
        (prev_word & !STATE_MASK).wrapping_add(SEQ_STEP) | (next_tag as u64)
    }

    /// Snapshot `(state_tag, ticket)` consistently without tearing across a
    /// concurrent restaging or resident-PFN publication.
    fn snapshot(&self) -> (u8, Option<SealedPageTicket>) {
        loop {
            let s1 = self.state.load(Ordering::Acquire);
            let tag = (s1 & STATE_MASK) as u8;
            if tag == STATE_EMPTY || tag == STATE_DECRYPTING {
                return (tag, None);
            }
            let ticket = self.ticket.load_ticket();
            fence(Ordering::Acquire);
            let s2 = self.state.load(Ordering::Acquire);
            if s1 == s2 {
                return (tag, Some(ticket));
            }
            core::hint::spin_loop();
        }
    }

    /// The state predicate and claim must cover the same slot generation.
    fn claim_if(&self, accept: impl Fn(u8) -> bool) -> Option<(u64, u8)> {
        let mut observed = self.state.load(Ordering::Acquire);
        loop {
            let tag = (observed & STATE_MASK) as u8;
            if tag == STATE_DECRYPTING || !accept(tag) {
                return None;
            }
            let next = Self::next_state(observed, STATE_DECRYPTING);
            match self.state.compare_exchange_weak(
                observed,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    fence(Ordering::Release);
                    return Some((next, tag));
                }
                Err(now) => observed = now,
            }
        }
    }

    /// Claim a `SEALED` slot exclusively as `DECRYPTING`.
    fn claim_sealed(&self) -> Result<u64, u8> {
        let mut observed = self.state.load(Ordering::Acquire);
        loop {
            let tag = (observed & STATE_MASK) as u8;
            if tag != STATE_SEALED {
                return Err(tag);
            }
            let next = Self::next_state(observed, STATE_DECRYPTING);
            match self.state.compare_exchange_weak(
                observed,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    fence(Ordering::Release);
                    return Ok(next);
                }
                Err(now) => observed = now,
            }
        }
    }

    #[inline]
    fn finish_claim(&self, decrypt_word: u64, next_tag: u8) {
        self.state.store(Self::next_state(decrypt_word, next_tag), Ordering::Release);
    }
}

struct InFlightGuard<'a>(&'a AtomicUsize);

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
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

    fn enter_in_flight(&self) -> Result<InFlightGuard<'_>, PagerFaultError> {
        self.in_flight.fetch_add(1, Ordering::SeqCst);
        let guard = InFlightGuard(&self.in_flight);
        if self.draining.load(Ordering::SeqCst) {
            return Err(PagerFaultError::ContendedRetry);
        }
        Ok(guard)
    }

    /// Stage verified ciphertext for `vpage_idx` without decrypting it.
    ///
    /// A newer round's frame replaces a sealed or resident one (the caller
    /// owns the release of any superseded frame).  A slot another CPU is
    /// decrypting is not disturbed: staging refuses and the caller retries.
    pub fn stage_verified_ciphertext(&self, vpage_idx: usize, ticket: SealedPageTicket) -> bool {
        self.replace_ticket(vpage_idx, ticket, true).is_ok()
    }

    /// Return the superseded sealed frame under the same claim. A resident
    /// frame may already be entering a user page table, even before note_mapped.
    pub fn stage_before_mapping(
        &self, vpage_idx: usize, ticket: SealedPageTicket,
    ) -> Result<Option<u32>, PagerFaultError> {
        self.replace_ticket(vpage_idx, ticket, false)
    }

    fn replace_ticket(
        &self, vpage_idx: usize, ticket: SealedPageTicket, allow_resident: bool,
    ) -> Result<Option<u32>, PagerFaultError> {
        if !(1..=PAGE_SIZE).contains(&usize::from(ticket.valid_len)) {
            return Err(PagerFaultError::UnmappedSlot);
        }
        let slot = self.slots.get(vpage_idx).ok_or(PagerFaultError::UnmappedSlot)?;
        let _in_flight = self.enter_in_flight()?;
        let (decrypt_word, prior) = slot.claim_if(|tag| allow_resident || tag != STATE_RESIDENT)
            .ok_or(PagerFaultError::ContendedRetry)?;
        let old = (prior != STATE_EMPTY).then(|| slot.ticket.load_ticket().cipher_pfn);
        slot.ticket.store_ticket(&ticket);
        slot.finish_claim(decrypt_word, STATE_SEALED);
        Ok(old)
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

        match slot.snapshot() {
            (STATE_EMPTY, _) => return Err(PagerFaultError::UnmappedSlot),
            (STATE_RESIDENT, Some(t)) => {
                return Ok(FaultResolution::AlreadyResident { plain_pfn: t.cipher_pfn });
            }
            (STATE_DECRYPTING, _) => return Err(PagerFaultError::ContendedRetry),
            _ => {}
        }
        let _in_flight = self.enter_in_flight()?;
        let decrypt_word = match slot.claim_sealed() {
            Ok(word) => word,
            Err(_) => {
                return match slot.snapshot() {
                    (STATE_RESIDENT, Some(t)) => {
                        Ok(FaultResolution::AlreadyResident { plain_pfn: t.cipher_pfn })
                    }
                    (STATE_EMPTY, _) => Err(PagerFaultError::UnmappedSlot),
                    _ => Err(PagerFaultError::ContendedRetry),
                };
            }
        };

        let ticket = slot.ticket.load_ticket();
        let target = dst_pfn.unwrap_or(ticket.cipher_pfn);
        let resolved = materializer.materialize_page(&ticket, target, hot_line.min(63));
        match resolved {
            Ok(()) => {
                slot.ticket.store_resident_pfn(target);
                slot.finish_claim(decrypt_word, STATE_RESIDENT);
                Ok(FaultResolution::Materialized { plain_pfn: target })
            }
            Err(e) => {
                slot.finish_claim(decrypt_word, STATE_SEALED);
                Err(e)
            }
        }
    }

    /// The frame a non-empty slot owns: ciphertext while sealed, plaintext
    /// while resident.
    pub fn slot_pfn(&self, vpage_idx: usize) -> Option<u32> {
        let slot = self.slots.get(vpage_idx)?;
        slot.snapshot().1.map(|t| t.cipher_pfn)
    }

    /// The plaintext frame of a resident page, if it is resident.
    pub fn resident_pfn(&self, vpage_idx: usize) -> Option<u32> {
        let slot = self.slots.get(vpage_idx)?;
        match slot.snapshot() {
            (STATE_RESIDENT, Some(t)) => Some(t.cipher_pfn),
            _ => None,
        }
    }

    /// The ticket of a sealed page, if it is still sealed.
    pub fn sealed_ticket(&self, vpage_idx: usize) -> Option<SealedPageTicket> {
        let slot = self.slots.get(vpage_idx)?;
        match slot.snapshot() {
            (STATE_SEALED, Some(t)) => Some(t),
            _ => None,
        }
    }

    /// How many slots matching `(mount_id, generation)` are still sealed.
    pub fn sealed_count(&self, mount_id: u16, generation: u32) -> usize {
        self.slots
            .iter()
            .filter(|slot| {
                matches!(
                    slot.snapshot(),
                    (STATE_SEALED, Some(t)) if t.mount_id == mount_id && t.key_gen == generation
                )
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
        if self.draining.swap(true, Ordering::SeqCst) {
            return Err(PagerFaultError::ContendedRetry);
        }
        self.drain_gen.store(retiring_gen, Ordering::Release);
        let mut spins = 0usize;
        while self.in_flight.load(Ordering::SeqCst) != 0 {
            core::hint::spin_loop();
            spins += 1;
            if spins > 1_000_000 {
                self.drain_gen.store(NO_DRAIN, Ordering::Release);
                self.draining.store(false, Ordering::SeqCst);
                return Err(PagerFaultError::ContendedRetry);
            }
        }

        let mut drained = 0usize;
        let mut result = Ok(());
        for slot in &self.slots {
            match slot.snapshot() {
                (STATE_SEALED, Some(t)) if t.mount_id == mount_id && t.key_gen == retiring_gen => {}
                _ => continue,
            }
            let Ok(decrypt_word) = slot.claim_sealed() else {
                continue;
            };
            let ticket = slot.ticket.load_ticket();
            if ticket.mount_id != mount_id || ticket.key_gen != retiring_gen {
                slot.finish_claim(decrypt_word, STATE_SEALED);
                continue;
            }
            // Decrypt in place: the ciphertext frame becomes the resident
            // frame, so a page that was never faulted keeps its bytes.
            match materializer.materialize_page(&ticket, ticket.cipher_pfn, 0) {
                Ok(()) => {
                    slot.ticket.store_resident_pfn(ticket.cipher_pfn);
                    slot.finish_claim(decrypt_word, STATE_RESIDENT);
                    drained += 1;
                }
                Err(e) => {
                    slot.finish_claim(decrypt_word, STATE_SEALED);
                    result = Err(e);
                    break;
                }
            }
        }
        self.drain_gen.store(NO_DRAIN, Ordering::Release);
        self.draining.store(false, Ordering::SeqCst);
        result.map(|()| drained)
    }

    /// Drop every staged slot, handing each frame to `release` for scrubbing
    /// and freeing.  The connection teardown / migration rollback path.
    pub fn abort_and_drain_all(&self, mut release: impl FnMut(u32)) -> usize {
        while self.draining.swap(true, Ordering::SeqCst) {
            core::hint::spin_loop();
        }
        while self.in_flight.load(Ordering::SeqCst) != 0 {
            core::hint::spin_loop();
        }
        let mut drained = 0usize;
        for slot in &self.slots {
            let Some((decrypt_word, _)) = slot.claim_if(|tag| tag != STATE_EMPTY) else {
                continue;
            };
            let pfn = slot.ticket.load_ticket().cipher_pfn;
            slot.ticket.store_ticket(&SealedPageTicket::default());
            slot.finish_claim(decrypt_word, STATE_EMPTY);
            release(pfn);
            drained += 1;
        }
        self.draining.store(false, Ordering::SeqCst);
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
            valid_len: PAGE_SIZE as u16,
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
    fn partial_ticket_publication_cannot_replace_a_faulted_mapping() {
        let table = AeadBackingTable::<1>::new();
        let mut tail = ticket(1);
        for bad in [0, PAGE_SIZE as u16 + 1] {
            tail.valid_len = bad;
            assert!(!table.stage_verified_ciphertext(0, tail));
        }
        assert_eq!(table.stage_before_mapping(0, ticket(0)), Ok(None));
        tail.valid_len = 7;
        assert_eq!(table.stage_before_mapping(0, tail), Ok(Some(20)));
        assert_eq!(table.sealed_ticket(0), Some(tail));
        table.resolve_page_fault_in_place(0, 0, &Count(AtomicUsize::new(0))).unwrap();
        assert!(table.stage_before_mapping(0, ticket(2)).is_err());
        assert_eq!(table.resident_pfn(0), Some(21));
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

    #[test]
    fn chacha_block_counter_overflow_and_exhaustion_refused() {
        let mut last_valid = ticket(0x03FF_FFFE);
        assert_eq!(last_valid.chacha_block_counter(), 0xFFFF_FF81);

        // 1 + 64 * 0x03FF_FFFF = 0xFFFF_FFC1; + 64 blocks overflows u32.
        last_valid.pkt_page_idx = 0x03FF_FFFF;
        assert_eq!(last_valid.chacha_block_counter(), u32::MAX);

        // 64 * 0x0400_0000 overflows u32 directly.
        let overflow = ticket(0x0400_0000);
        assert_eq!(overflow.chacha_block_counter(), u32::MAX);
    }

    #[test]
    fn concurrent_restage_never_exposes_ciphertext_pfn_as_resident() {
        use std::sync::{Arc, Barrier};
        use std::thread;

        let table = Arc::new(AeadBackingTable::<1>::new());
        let barrier = Arc::new(Barrier::new(2));

        let t_writer = Arc::clone(&table);
        let b_writer = Arc::clone(&barrier);
        let writer = thread::spawn(move || {
            let count = Count(AtomicUsize::new(0));
            let mut cipher = ticket(0);
            cipher.cipher_pfn = 9_000;
            b_writer.wait();
            for _ in 0..20_000 {
                while !t_writer.stage_verified_ciphertext(0, cipher) {
                    core::hint::spin_loop();
                }
                let _ = t_writer.resolve_page_fault(0, 0, 77, &count);
            }
        });

        let t_reader = Arc::clone(&table);
        let b_reader = Arc::clone(&barrier);
        let reader = thread::spawn(move || {
            let count = Count(AtomicUsize::new(0));
            b_reader.wait();
            for _ in 0..20_000 {
                if let Some(pfn) = t_reader.resident_pfn(0) {
                    assert!(
                        pfn == 77 || pfn == 88,
                        "resident_pfn exposed non-plaintext frame {pfn}"
                    );
                }
                if let Ok(
                    FaultResolution::AlreadyResident { plain_pfn }
                    | FaultResolution::Materialized { plain_pfn },
                ) = t_reader.resolve_page_fault(0, 0, 88, &count)
                {
                    assert!(
                        plain_pfn == 77 || plain_pfn == 88,
                        "resolve_page_fault exposed non-plaintext frame {plain_pfn}"
                    );
                }
            }
        });

        writer.join().unwrap();
        reader.join().unwrap();
    }

    #[test]
    fn drain_waits_for_failing_fault_and_leaves_zero_retiring_sealed_slots() {
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;
        use std::thread;

        struct SyncedFail(Arc<AtomicBool>, Arc<AtomicBool>);
        impl SealedFrameMaterializer for SyncedFail {
            fn materialize_page(
                &self,
                _t: &SealedPageTicket,
                _dst: u32,
                _hot: usize,
            ) -> Result<(), PagerFaultError> {
                self.0.store(true, Ordering::SeqCst);
                while !self.1.load(Ordering::SeqCst) {
                    core::hint::spin_loop();
                }
                Err(PagerFaultError::FrameAllocFailed)
            }
        }

        for _ in 0..2_000 {
            let table = Arc::new(AeadBackingTable::<1>::new());
            assert!(table.stage_verified_ciphertext(0, ticket(0)));
            let entered = Arc::new(AtomicBool::new(false));
            let release_fault = Arc::new(AtomicBool::new(false));

            let tf = Arc::clone(&table);
            let ef = Arc::clone(&entered);
            let rf = Arc::clone(&release_fault);
            let faulter = thread::spawn(move || {
                let mat = SyncedFail(ef, rf);
                let _ = tf.resolve_page_fault(0, 0, 77, &mat);
            });

            while !entered.load(Ordering::SeqCst) {
                core::hint::spin_loop();
            }

            let td = Arc::clone(&table);
            let drainer = thread::spawn(move || {
                let count = Count(AtomicUsize::new(0));
                loop {
                    match td.materialize_retiring_generation(1, 0, &count) {
                        Ok(_) => break,
                        Err(PagerFaultError::ContendedRetry) => core::hint::spin_loop(),
                        Err(e) => panic!("unexpected drain error: {e:?}"),
                    }
                }
            });

            while !table.is_draining() {
                core::hint::spin_loop();
            }
            release_fault.store(true, Ordering::SeqCst);

            drainer.join().unwrap();
            assert_eq!(
                table.sealed_count(1, 0),
                0,
                "retiring generation slot remained SEALED after drain completed"
            );
            faulter.join().unwrap();
            assert_eq!(
                table.sealed_count(1, 0),
                0,
                "faulter restored SEALED after drain completed"
            );
        }
    }
}
