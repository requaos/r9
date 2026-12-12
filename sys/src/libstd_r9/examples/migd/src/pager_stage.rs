//! Sealed target-page staging: overwrite coalescing and retiring-key drains.
//!
//! This is the userspace mirror of `ds/src/aead_pager.rs`'s `AeadStageTable`
//! (Phase 6 `06-14`) with the same contract:
//!
//! * installing a newer round's page for a `vpage` returns the superseded
//!   frame and scrubs it *without decrypting* the old ciphertext;
//! * [`SealedPageStager::materialize_retiring_generation`] decrypts every
//!   still-sealed ticket bound to a retiring key generation before that key is
//!   zeroized, so a `Trekey(MARKER)` loses no page;
//! * [`SealedPageStager::abort_and_drain_all`] zeroizes and frees every staged
//!   frame, sealed or plaintext, on rollback.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crypto::page::chacha20_xor;

/// A 4 KiB page.
pub const PAGE_SIZE: usize = 4096;
/// Pages in one `BulkPage` `Tstream` packet.
pub const MAX_PAGES_PER_PACKET: u16 = 64;

/// An opaque physical 4 KiB frame token managed by the frame allocator.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct PhysFrameId(pub u64);

/// The cryptographic coordinates of one sealed page.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SealedPageTicket {
    pub phys_frame: PhysFrameId,
    pub session_id: u32,
    pub key_generation: u32,
    pub seq_nonce: u64,
    pub pkt_page_idx: u16,
    pub round: u16,
}

impl SealedPageTicket {
    /// RFC 9200 §6.2: this page starts at ChaCha20 block `1 + 64 * idx`.
    #[inline]
    pub const fn chacha_block_counter(&self) -> u32 {
        1u32 + 64u32 * (self.pkt_page_idx as u32)
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum StagedSlotState {
    /// Ciphertext verified under the packet MAC, awaiting a fault or a drain.
    Sealed(SealedPageTicket),
    /// Plaintext materialized by a retiring-generation drain or a fault.
    PlaintextReady(PhysFrameId),
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum StageError {
    UnknownGeneration(u32),
    RetiredGeneration(u32),
    BadPacketPageIndex(u16),
    UnknownPage(u64),
    Crypto,
}

impl fmt::Display for StageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StageError::UnknownGeneration(g) => write!(f, "no key for generation {g}"),
            StageError::RetiredGeneration(g) => write!(f, "key generation {g} is retired"),
            StageError::BadPacketPageIndex(i) => write!(f, "packet page index {i} exceeds 63"),
            StageError::UnknownPage(v) => write!(f, "no staged page for vpage {v}"),
            StageError::Crypto => f.write_str("page cipher failed"),
        }
    }
}

impl std::error::Error for StageError {}

/// A page arriving from the source: plaintext to seal into a fresh frame.
#[derive(Copy, Clone, Debug)]
pub struct PageSeal<'a> {
    pub vpage: u64,
    pub plaintext: &'a [u8; PAGE_SIZE],
    pub session_id: u32,
    pub key_generation: u32,
    pub seq_nonce: u64,
    pub pkt_page_idx: u16,
    pub round: u16,
}

/// The staging surface the migration engine drives.  A real target implements
/// it over `ds/src/aead_pager.rs`; [`MockAeadPager`] implements it in memory.
pub trait SealedPageStager {
    fn stage_page(&mut self, seal: PageSeal<'_>) -> Result<Option<PhysFrameId>, StageError>;
    fn stage_sealed_page(
        &mut self,
        vpage: u64,
        ticket: SealedPageTicket,
    ) -> Result<Option<PhysFrameId>, StageError>;
    fn materialize_retiring_generation(&mut self, retiring_gen: u32) -> Result<usize, StageError>;
    fn fault_decrypt(&mut self, vpage: u64) -> Result<Option<[u8; PAGE_SIZE]>, StageError>;
    fn abort_and_drain_all(&mut self) -> Vec<PhysFrameId>;
    fn staged_count(&self) -> u64;
    fn overwritten_count(&self) -> u64;
    fn decrypt_count(&self) -> u64;
    fn scrub_count(&self) -> u64;
    fn bytes_sealed(&self) -> u64;
    fn staged_vpages(&self) -> Vec<u64>;
}

#[inline]
fn page_nonce(session_id: u32, seq_nonce: u64) -> [u8; 12] {
    let mut nonce = [0u8; 12];
    nonce[0..4].copy_from_slice(&session_id.to_le_bytes());
    nonce[4..12].copy_from_slice(&seq_nonce.to_le_bytes());
    nonce
}

/// An in-memory pager: real ChaCha20 sealing per page, an explicit frame pool,
/// and counters the host tests pin.
pub struct MockAeadPager {
    frames: Vec<Option<[u8; PAGE_SIZE]>>,
    free: Vec<PhysFrameId>,
    slots: BTreeMap<u64, StagedSlotState>,
    keys: BTreeMap<u32, [u8; 32]>,
    retired: BTreeSet<u32>,
    staged_count: u64,
    overwritten_count: u64,
    decrypt_count: u64,
    scrub_count: u64,
    bytes_sealed: u64,
}

impl Default for MockAeadPager {
    fn default() -> Self {
        Self::new()
    }
}

impl MockAeadPager {
    pub const fn new() -> Self {
        Self {
            frames: Vec::new(),
            free: Vec::new(),
            slots: BTreeMap::new(),
            keys: BTreeMap::new(),
            retired: BTreeSet::new(),
            staged_count: 0,
            overwritten_count: 0,
            decrypt_count: 0,
            scrub_count: 0,
            bytes_sealed: 0,
        }
    }

    /// Install RX key material for `generation`.  A retired generation can
    /// never be installed again.
    pub fn install_key(&mut self, generation: u32, key: [u8; 32]) -> Result<(), StageError> {
        if self.retired.contains(&generation) {
            return Err(StageError::RetiredGeneration(generation));
        }
        self.keys.insert(generation, key);
        Ok(())
    }

    pub fn key_generation_retired(&self, generation: u32) -> bool {
        self.retired.contains(&generation)
    }

    pub fn live_frames(&self) -> usize {
        self.slots.len()
    }

    pub fn free_frame_count(&self) -> usize {
        self.free.len()
    }

    fn alloc_frame(&mut self, data: [u8; PAGE_SIZE]) -> PhysFrameId {
        if let Some(id) = self.free.pop() {
            if let Some(slot) = self.frames.get_mut(id.0 as usize) {
                *slot = Some(data);
            }
            id
        } else {
            let id = PhysFrameId(self.frames.len() as u64);
            self.frames.push(Some(data));
            id
        }
    }

    fn frame_mut(&mut self, id: PhysFrameId) -> Option<&mut [u8; PAGE_SIZE]> {
        self.frames.get_mut(id.0 as usize)?.as_mut()
    }

    fn scrub_and_free(&mut self, id: PhysFrameId) -> bool {
        let Some(slot) = self.frames.get_mut(id.0 as usize) else {
            return false;
        };
        let Some(mut frame) = slot.take() else {
            return false;
        };
        frame.fill(0);
        self.free.push(id);
        self.scrub_count += 1;
        true
    }

    fn install(
        &mut self,
        vpage: u64,
        ticket: SealedPageTicket,
    ) -> Result<Option<PhysFrameId>, StageError> {
        match self.slots.insert(vpage, StagedSlotState::Sealed(ticket)) {
            Some(StagedSlotState::Sealed(old)) => {
                self.overwritten_count += 1;
                let old_frame = old.phys_frame;
                self.scrub_and_free(old_frame);
                Ok(Some(old_frame))
            }
            Some(StagedSlotState::PlaintextReady(old_frame)) => {
                self.overwritten_count += 1;
                self.scrub_and_free(old_frame);
                Ok(Some(old_frame))
            }
            None => {
                self.staged_count += 1;
                Ok(None)
            }
        }
    }
}

impl SealedPageStager for MockAeadPager {
    fn stage_page(&mut self, seal: PageSeal<'_>) -> Result<Option<PhysFrameId>, StageError> {
        if seal.pkt_page_idx >= MAX_PAGES_PER_PACKET {
            return Err(StageError::BadPacketPageIndex(seal.pkt_page_idx));
        }
        if self.retired.contains(&seal.key_generation) {
            return Err(StageError::RetiredGeneration(seal.key_generation));
        }
        let key = *self
            .keys
            .get(&seal.key_generation)
            .ok_or(StageError::UnknownGeneration(seal.key_generation))?;
        let mut frame = *seal.plaintext;
        chacha20_xor(
            &key,
            &page_nonce(seal.session_id, seal.seq_nonce),
            ticket_counter(seal.pkt_page_idx),
            &mut frame,
        )
        .map_err(|_| StageError::Crypto)?;
        let ticket = SealedPageTicket {
            phys_frame: self.alloc_frame(frame),
            session_id: seal.session_id,
            key_generation: seal.key_generation,
            seq_nonce: seal.seq_nonce,
            pkt_page_idx: seal.pkt_page_idx,
            round: seal.round,
        };
        self.bytes_sealed += PAGE_SIZE as u64;
        self.install(seal.vpage, ticket)
    }

    fn stage_sealed_page(
        &mut self,
        vpage: u64,
        ticket: SealedPageTicket,
    ) -> Result<Option<PhysFrameId>, StageError> {
        if ticket.pkt_page_idx >= MAX_PAGES_PER_PACKET {
            return Err(StageError::BadPacketPageIndex(ticket.pkt_page_idx));
        }
        if self.retired.contains(&ticket.key_generation) {
            return Err(StageError::RetiredGeneration(ticket.key_generation));
        }
        self.bytes_sealed += PAGE_SIZE as u64;
        self.install(vpage, ticket)
    }

    fn materialize_retiring_generation(&mut self, retiring_gen: u32) -> Result<usize, StageError> {
        let pending: Vec<u64> = self
            .slots
            .iter()
            .filter_map(|(&vpage, state)| match state {
                StagedSlotState::Sealed(ticket) if ticket.key_generation == retiring_gen => {
                    Some(vpage)
                }
                _ => None,
            })
            .collect();
        if pending.is_empty() {
            // Nothing to drain: retire whatever key material remains.
            if let Some(mut key) = self.keys.remove(&retiring_gen) {
                key.fill(0);
            }
            self.retired.insert(retiring_gen);
            return Ok(0);
        }
        let key =
            *self.keys.get(&retiring_gen).ok_or(StageError::UnknownGeneration(retiring_gen))?;
        for vpage in &pending {
            let ticket = match self.slots.get(vpage) {
                Some(StagedSlotState::Sealed(ticket)) => *ticket,
                _ => continue,
            };
            let frame = self.frame_mut(ticket.phys_frame).ok_or(StageError::UnknownPage(*vpage))?;
            chacha20_xor(
                &key,
                &page_nonce(ticket.session_id, ticket.seq_nonce),
                ticket.chacha_block_counter(),
                frame,
            )
            .map_err(|_| StageError::Crypto)?;
            self.decrypt_count += 1;
            self.slots.insert(*vpage, StagedSlotState::PlaintextReady(ticket.phys_frame));
        }
        if let Some(mut key) = self.keys.remove(&retiring_gen) {
            key.fill(0);
        }
        self.retired.insert(retiring_gen);
        Ok(pending.len())
    }

    fn fault_decrypt(&mut self, vpage: u64) -> Result<Option<[u8; PAGE_SIZE]>, StageError> {
        let state = match self.slots.get(&vpage).copied() {
            Some(state) => state,
            None => return Ok(None),
        };
        match state {
            StagedSlotState::PlaintextReady(frame) => Ok(self.frame_mut(frame).map(|f| *f)),
            StagedSlotState::Sealed(ticket) => {
                let key = *self
                    .keys
                    .get(&ticket.key_generation)
                    .ok_or(StageError::UnknownGeneration(ticket.key_generation))?;
                let frame =
                    self.frame_mut(ticket.phys_frame).ok_or(StageError::UnknownPage(vpage))?;
                chacha20_xor(
                    &key,
                    &page_nonce(ticket.session_id, ticket.seq_nonce),
                    ticket.chacha_block_counter(),
                    frame,
                )
                .map_err(|_| StageError::Crypto)?;
                let plaintext = *frame;
                self.decrypt_count += 1;
                self.slots.insert(vpage, StagedSlotState::PlaintextReady(ticket.phys_frame));
                Ok(Some(plaintext))
            }
        }
    }

    fn abort_and_drain_all(&mut self) -> Vec<PhysFrameId> {
        let mut drained = Vec::with_capacity(self.slots.len());
        for (_, state) in core::mem::take(&mut self.slots) {
            let frame = match state {
                StagedSlotState::Sealed(ticket) => ticket.phys_frame,
                StagedSlotState::PlaintextReady(frame) => frame,
            };
            self.scrub_and_free(frame);
            drained.push(frame);
        }
        for key in self.keys.values_mut() {
            key.fill(0);
        }
        self.keys.clear();
        self.retired.clear();
        self.staged_count = 0;
        drained
    }

    fn staged_count(&self) -> u64 {
        self.staged_count
    }

    fn overwritten_count(&self) -> u64 {
        self.overwritten_count
    }

    fn decrypt_count(&self) -> u64 {
        self.decrypt_count
    }

    fn scrub_count(&self) -> u64 {
        self.scrub_count
    }

    fn bytes_sealed(&self) -> u64 {
        self.bytes_sealed
    }

    fn staged_vpages(&self) -> Vec<u64> {
        self.slots.keys().copied().collect()
    }
}

#[inline]
fn ticket_counter(pkt_page_idx: u16) -> u32 {
    1u32 + 64u32 * (pkt_page_idx as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seal(vpage: u64, byte: u8, generation: u32, idx: u16) -> PageSeal<'static> {
        // Leak-free enough for a unit test: the array lives in a Box that we
        // forget only inside this test process's small fixture.
        let page = Box::new([byte; PAGE_SIZE]);
        PageSeal {
            vpage,
            plaintext: Box::leak(page),
            session_id: 7,
            key_generation: generation,
            seq_nonce: vpage,
            pkt_page_idx: idx,
            round: 1,
        }
    }

    #[test]
    fn chacha_counter_matches_rfc9200() {
        let ticket = SealedPageTicket {
            phys_frame: PhysFrameId(0),
            session_id: 1,
            key_generation: 0,
            seq_nonce: 2,
            pkt_page_idx: 63,
            round: 1,
        };
        assert_eq!(ticket.chacha_block_counter(), 1 + 64 * 63);
    }

    #[test]
    fn overwrite_returns_superseded_frame_without_decrypting() {
        let mut pager = MockAeadPager::new();
        pager.install_key(0, [9u8; 32]).unwrap();
        assert_eq!(pager.stage_page(seal(4, 0xaa, 0, 0)).unwrap(), None);
        let old = pager.stage_page(seal(4, 0xbb, 0, 1)).unwrap();
        assert!(old.is_some());
        assert_eq!(pager.decrypt_count(), 0);
        assert_eq!(pager.staged_count(), 1);
        assert_eq!(pager.overwritten_count(), 1);
        assert_eq!(pager.fault_decrypt(4).unwrap(), Some([0xbb; PAGE_SIZE]));
    }

    #[test]
    fn retiring_generation_drains_only_unfaulted_tickets() {
        let mut pager = MockAeadPager::new();
        pager.install_key(0, [1u8; 32]).unwrap();
        pager.install_key(1, [2u8; 32]).unwrap();
        pager.stage_page(seal(10, 0x10, 0, 0)).unwrap();
        pager.stage_page(seal(11, 0x11, 0, 1)).unwrap();
        pager.stage_page(seal(12, 0x12, 1, 2)).unwrap();
        assert_eq!(pager.fault_decrypt(10).unwrap(), Some([0x10; PAGE_SIZE]));
        assert_eq!(pager.materialize_retiring_generation(0).unwrap(), 1);
        assert_eq!(pager.decrypt_count(), 2);
        assert!(pager.key_generation_retired(0));
        assert_eq!(pager.fault_decrypt(11).unwrap(), Some([0x11; PAGE_SIZE]));
        assert_eq!(pager.fault_decrypt(12).unwrap(), Some([0x12; PAGE_SIZE]));
    }

    #[test]
    fn abort_drains_every_frame() {
        let mut pager = MockAeadPager::new();
        pager.install_key(0, [3u8; 32]).unwrap();
        for i in 0..64 {
            pager.stage_page(seal(i, i as u8, 0, i as u16)).unwrap();
        }
        let drained = pager.abort_and_drain_all();
        assert_eq!(drained.len(), 64);
        assert_eq!(pager.staged_count(), 0);
        assert_eq!(pager.scrub_count(), 64);
        assert!(pager.staged_vpages().is_empty());
        assert_eq!(pager.free_frame_count(), 64);
    }
}
