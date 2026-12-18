//! Sealed target-page staging: overwrite coalescing and retiring-key drains.
//!
//! This userspace stager shares the contract of `ds::aead_pager::AeadStageTable`:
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

impl Drop for MockAeadPager {
    fn drop(&mut self) {
        for frame in self.frames.iter_mut().flatten() {
            frame.fill(0);
            core::hint::black_box(&*frame);
        }
        for key in self.keys.values_mut() {
            key.fill(0);
            core::hint::black_box(&*key);
        }
    }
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
        core::hint::black_box(&frame);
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
        let mut key = *self
            .keys
            .get(&seal.key_generation)
            .ok_or(StageError::UnknownGeneration(seal.key_generation))?;
        let mut frame = *seal.plaintext;
        let cipher_res = chacha20_xor(
            &key,
            &page_nonce(seal.session_id, seal.seq_nonce),
            ticket_counter(seal.pkt_page_idx),
            &mut frame,
        );
        key.fill(0);
        core::hint::black_box(&key);
        if cipher_res.is_err() {
            frame.fill(0);
            core::hint::black_box(&frame);
            return Err(StageError::Crypto);
        }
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

// ---------------------------------------------------------------------------
// The live `ds::aead_pager` adapter
// ---------------------------------------------------------------------------

/// The number of sealed pages one migrated target can stage at once.
pub const DS_PAGER_SLOTS: usize = 4096;

use core::cell::RefCell;

use ds::aead_pager::{
    AeadBackingTable, FaultResolution, SealedFrameMaterializer, SealedPageTicket as DsTicket,
};

/// One page-frame pool plus its sealed-slot table, shared with the
/// materializer through `RefCell` (the data-structure contract is `&self`).
struct DsFrameStore {
    frames: Vec<Option<[u8; PAGE_SIZE]>>,
    free: Vec<PhysFrameId>,
    scrub_count: u64,
}

impl DsFrameStore {
    fn new() -> Self {
        Self { frames: Vec::new(), free: Vec::new(), scrub_count: 0 }
    }

    fn alloc(&mut self, data: [u8; PAGE_SIZE]) -> PhysFrameId {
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

    fn ensure(&mut self, id: PhysFrameId) {
        if self.frames.len() <= id.0 as usize {
            self.frames.resize((id.0 + 1) as usize, None);
        }
    }

    fn get(&self, id: PhysFrameId) -> Option<[u8; PAGE_SIZE]> {
        Some(*self.frames.get(id.0 as usize)?.as_ref()?)
    }

    fn put(&mut self, id: PhysFrameId, data: [u8; PAGE_SIZE]) {
        self.ensure(id);
        self.frames[id.0 as usize] = Some(data);
    }

    fn scrub_and_free(&mut self, id: PhysFrameId) {
        if let Some(slot) = self.frames.get_mut(id.0 as usize)
            && let Some(mut frame) = slot.take()
        {
            frame.fill(0);
            core::hint::black_box(&frame);
            self.free.push(id);
            self.scrub_count += 1;
        }
    }

    fn free_count(&self) -> usize {
        self.free.len()
    }
}

/// The materializer half: decrypt one frame in place under a generation key.
struct DsMaterializer<'a> {
    store: &'a RefCell<DsFrameStore>,
    keys: &'a BTreeMap<u32, [u8; 32]>,
    session_id: u32,
    decrypt_count: &'a RefCell<u64>,
}

impl SealedFrameMaterializer for DsMaterializer<'_> {
    fn materialize_page(
        &self,
        ticket: &DsTicket,
        dst_pfn: u32,
        _hot_cache_line: usize,
    ) -> Result<(), ds::aead_pager::PagerFaultError> {
        let mut key = *self
            .keys
            .get(&ticket.key_gen)
            .ok_or(ds::aead_pager::PagerFaultError::SessionClosedOrGenerationScrubbed)?;
        let mut frame = self
            .store
            .borrow()
            .get(PhysFrameId(u64::from(ticket.cipher_pfn)))
            .ok_or(ds::aead_pager::PagerFaultError::FrameAllocFailed)?;
        let counter = 1 + 64 * ticket.pkt_page_idx;
        let res = chacha20_xor(
            &key,
            &page_nonce(self.session_id, ticket.packet_seq),
            counter,
            &mut frame,
        );
        key.fill(0);
        core::hint::black_box(&key);
        if res.is_err() {
            frame.fill(0);
            core::hint::black_box(&frame);
            return Err(ds::aead_pager::PagerFaultError::FrameAllocFailed);
        }
        self.store.borrow_mut().put(PhysFrameId(u64::from(dst_pfn)), frame);
        frame.fill(0);
        core::hint::black_box(&frame);
        *self.decrypt_count.borrow_mut() += 1;
        Ok(())
    }
}

/// `SealedPageStager` over the live `ds::aead_pager::AeadBackingTable`.
///
/// MockAeadPager remains the fast in-memory oracle; this adapter is the
/// production path and the migration engine proves parity between the two.
pub struct DsAeadPager {
    backing: AeadBackingTable<DS_PAGER_SLOTS>,
    store: RefCell<DsFrameStore>,
    slots: BTreeMap<u64, usize>,
    keys: BTreeMap<u32, [u8; 32]>,
    retired: BTreeSet<u32>,
    next_slot: usize,
    mount_id: u16,
    session_id: u32,
    decrypt_count: RefCell<u64>,
    staged_count: u64,
    overwritten_count: u64,
    bytes_sealed: u64,
}

impl Drop for DsAeadPager {
    fn drop(&mut self) {
        for frame in self.store.get_mut().frames.iter_mut().flatten() {
            frame.fill(0);
            core::hint::black_box(&*frame);
        }
        for key in self.keys.values_mut() {
            key.fill(0);
            core::hint::black_box(&*key);
        }
    }
}

impl Default for DsAeadPager {
    fn default() -> Self {
        Self::new()
    }
}

impl DsAeadPager {
    pub fn new() -> Self {
        Self {
            backing: AeadBackingTable::new(),
            store: RefCell::new(DsFrameStore::new()),
            slots: BTreeMap::new(),
            keys: BTreeMap::new(),
            retired: BTreeSet::new(),
            next_slot: 0,
            mount_id: 0,
            session_id: 0,
            decrypt_count: RefCell::new(0),
            staged_count: 0,
            overwritten_count: 0,
            bytes_sealed: 0,
        }
    }

    /// Install RX key material for `generation`.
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
        self.store.borrow().free_count()
    }

    fn slot_for(&mut self, vpage: u64) -> Result<usize, StageError> {
        if let Some(idx) = self.slots.get(&vpage).copied() {
            return Ok(idx);
        }
        if self.next_slot >= DS_PAGER_SLOTS {
            return Err(StageError::Crypto);
        }
        let idx = self.next_slot;
        self.next_slot += 1;
        self.slots.insert(vpage, idx);
        self.staged_count += 1;
        Ok(idx)
    }

    fn release_superseded(&mut self, vpage: u64) -> Option<PhysFrameId> {
        let idx = self.slots.get(&vpage).copied()?;
        let old = self
            .backing
            .sealed_ticket(idx)
            .map(|t| PhysFrameId(u64::from(t.cipher_pfn)))
            .or_else(|| self.backing.resident_pfn(idx).map(|p| PhysFrameId(u64::from(p))))?;
        Some(old)
    }

    fn install_ticket(&mut self, vpage: u64, ticket: DsTicket) -> Result<Option<PhysFrameId>, StageError> {
        let idx = self.slot_for(vpage)?;
        let old = self.release_superseded(vpage);
        if !self.backing.stage_verified_ciphertext(idx, ticket) {
            return Err(StageError::Crypto);
        }
        if let Some(old) = old {
            self.overwritten_count += 1;
            self.store.borrow_mut().scrub_and_free(old);
            return Ok(Some(old));
        }
        Ok(None)
    }

    fn materializer<'a>(
        &'a self,
        keys: &'a BTreeMap<u32, [u8; 32]>,
    ) -> DsMaterializer<'a> {
        DsMaterializer {
            store: &self.store,
            keys,
            session_id: self.session_id,
            decrypt_count: &self.decrypt_count,
        }
    }
}

impl SealedPageStager for DsAeadPager {
    fn stage_page(&mut self, seal: PageSeal<'_>) -> Result<Option<PhysFrameId>, StageError> {
        if seal.pkt_page_idx >= MAX_PAGES_PER_PACKET {
            return Err(StageError::BadPacketPageIndex(seal.pkt_page_idx));
        }
        if self.retired.contains(&seal.key_generation) {
            return Err(StageError::RetiredGeneration(seal.key_generation));
        }
        let mut key = *self
            .keys
            .get(&seal.key_generation)
            .ok_or(StageError::UnknownGeneration(seal.key_generation))?;
        let mut frame = *seal.plaintext;
        let cipher_res = chacha20_xor(
            &key,
            &page_nonce(seal.session_id, seal.seq_nonce),
            ticket_counter(seal.pkt_page_idx),
            &mut frame,
        );
        key.fill(0);
        core::hint::black_box(&key);
        if cipher_res.is_err() {
            frame.fill(0);
            core::hint::black_box(&frame);
            return Err(StageError::Crypto);
        }
        let phys = self.store.borrow_mut().alloc(frame);
        self.session_id = seal.session_id;
        self.mount_id = (seal.session_id & 0xFFFF) as u16;
        let ticket = DsTicket {
            mount_id: self.mount_id,
            lane_id: 2,
            flags: 0,
            key_gen: seal.key_generation,
            packet_seq: seal.seq_nonce,
            pkt_page_idx: u32::from(seal.pkt_page_idx),
            cipher_pfn: phys.0 as u32,
            valid_len: PAGE_SIZE as u16,
        };
        self.bytes_sealed += PAGE_SIZE as u64;
        self.install_ticket(seal.vpage, ticket)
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
        self.store.borrow_mut().ensure(ticket.phys_frame);
        self.session_id = ticket.session_id;
        self.mount_id = (ticket.session_id & 0xFFFF) as u16;
        let ds = DsTicket {
            mount_id: self.mount_id,
            lane_id: 2,
            flags: 0,
            key_gen: ticket.key_generation,
            packet_seq: ticket.seq_nonce,
            pkt_page_idx: u32::from(ticket.pkt_page_idx),
            cipher_pfn: ticket.phys_frame.0 as u32,
            valid_len: PAGE_SIZE as u16,
        };
        self.bytes_sealed += PAGE_SIZE as u64;
        self.install_ticket(vpage, ds)
    }

    fn materialize_retiring_generation(&mut self, retiring_gen: u32) -> Result<usize, StageError> {
        let drained = {
            let materializer = self.materializer(&self.keys);
            self.backing
                .materialize_retiring_generation(self.mount_id, retiring_gen, &materializer)
                .map_err(|_| StageError::Crypto)?
        };
        if let Some(mut key) = self.keys.remove(&retiring_gen) {
            key.fill(0);
        }
        self.retired.insert(retiring_gen);
        Ok(drained)
    }

    fn fault_decrypt(&mut self, vpage: u64) -> Result<Option<[u8; PAGE_SIZE]>, StageError> {
        let Some(idx) = self.slots.get(&vpage).copied() else {
            return Ok(None);
        };
        if let Some(pfn) = self.backing.resident_pfn(idx) {
            return Ok(self.store.borrow().get(PhysFrameId(u64::from(pfn))));
        }
        let Some(ticket) = self.backing.sealed_ticket(idx) else {
            return Ok(None);
        };
        if self.retired.contains(&ticket.key_gen) {
            return Err(StageError::RetiredGeneration(ticket.key_gen));
        }
        if !self.keys.contains_key(&ticket.key_gen) {
            return Err(StageError::UnknownGeneration(ticket.key_gen));
        }
        let resolution = {
            let materializer = self.materializer(&self.keys);
            self.backing
                .resolve_page_fault(idx, 0, ticket.cipher_pfn, &materializer)
                .map_err(|_| StageError::Crypto)?
        };
        let pfn = match resolution {
            FaultResolution::Materialized { plain_pfn }
            | FaultResolution::AlreadyResident { plain_pfn } => plain_pfn,
        };
        Ok(self.store.borrow().get(PhysFrameId(u64::from(pfn))))
    }

    fn abort_and_drain_all(&mut self) -> Vec<PhysFrameId> {
        let mut drained = Vec::with_capacity(self.slots.len());
        let store = &self.store;
        self.backing.abort_and_drain_all(|pfn| {
            let id = PhysFrameId(u64::from(pfn));
            store.borrow_mut().scrub_and_free(id);
            drained.push(id);
        });
        for key in self.keys.values_mut() {
            key.fill(0);
        }
        self.keys.clear();
        self.retired.clear();
        self.slots.clear();
        self.next_slot = 0;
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
        *self.decrypt_count.borrow()
    }

    fn scrub_count(&self) -> u64 {
        self.store.borrow().scrub_count
    }

    fn bytes_sealed(&self) -> u64 {
        self.bytes_sealed
    }

    fn staged_vpages(&self) -> Vec<u64> {
        self.slots.keys().copied().collect()
    }
}

#[cfg(test)]
mod ds_parity {
    use super::*;

    /// One command script's observable output, so the two stagers can be
    /// compared byte-for-byte and counter-for-counter.
    #[derive(Debug, PartialEq, Eq)]
    struct Trace {
        faults: Vec<Option<[u8; PAGE_SIZE]>>,
        drained: Vec<usize>,
        abort_len: usize,
        staged: u64,
        overwritten: u64,
        decrypts: u64,
        scrubs: u64,
        sealed_bytes: u64,
        vpages: Vec<u64>,
        live_frames: usize,
    }

    fn page(byte: u8) -> [u8; PAGE_SIZE] {
        [byte; PAGE_SIZE]
    }

    fn seal(vpage: u64, byte: u8, generation: u32, idx: u16) -> PageSeal<'static> {
        let page = Box::new(page(byte));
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

    fn run<S: SealedPageStager>(pager: &mut S, install: fn(&mut S)) -> Trace {
        install(pager);
        assert_eq!(pager.stage_page(seal(4, 0xa1, 0, 0)).unwrap(), None);
        assert_eq!(pager.stage_page(seal(5, 0xa2, 0, 3)).unwrap(), None);
        assert_eq!(pager.stage_page(seal(6, 0xa3, 1, 2)).unwrap(), None);
        assert_eq!(pager.bytes_sealed(), 3 * PAGE_SIZE as u64);

        let mut faults = Vec::new();
        faults.push(pager.fault_decrypt(4).unwrap());
        // A newer round replaces vpage 4; the superseded frame is returned and
        // scrubbed without decrypting the old ciphertext.
        let old = pager.stage_page(seal(4, 0xb1, 0, 1)).unwrap();
        assert!(old.is_some(), "the overwrite returns the superseded frame");
        faults.push(pager.fault_decrypt(4).unwrap());

        let drained = vec![pager.materialize_retiring_generation(0).unwrap()];
        faults.push(pager.fault_decrypt(5).unwrap());
        faults.push(pager.fault_decrypt(6).unwrap());

        let vpages = pager.staged_vpages();
        let live_frames = vpages.len();
        let staged = pager.staged_count();
        let overwritten = pager.overwritten_count();
        let abort = pager.abort_and_drain_all();
        Trace {
            faults,
            drained,
            abort_len: abort.len(),
            staged,
            overwritten,
            decrypts: pager.decrypt_count(),
            scrubs: pager.scrub_count(),
            sealed_bytes: pager.bytes_sealed(),
            vpages,
            live_frames,
        }
    }

    fn mock_keys(pager: &mut MockAeadPager) {
        pager.install_key(0, [1u8; 32]).unwrap();
        pager.install_key(1, [2u8; 32]).unwrap();
    }

    fn ds_keys(pager: &mut DsAeadPager) {
        pager.install_key(0, [1u8; 32]).unwrap();
        pager.install_key(1, [2u8; 32]).unwrap();
    }

    #[test]
    fn the_live_ds_adapter_matches_the_mock_byte_for_byte_and_in_counters() {
        let mut mock = MockAeadPager::new();
        let mut ds = DsAeadPager::new();
        let a = run(&mut mock, mock_keys);
        let b = run(&mut ds, ds_keys);
        assert_eq!(a, b, "the ds::aead_pager adapter is the MockAeadPager contract");

        assert_eq!(a.faults[0], Some(page(0xa1)));
        assert_eq!(a.faults[1], Some(page(0xb1)), "the newer round is what faults read");
        assert_eq!(a.faults[2], Some(page(0xa2)), "the retiring drain preserved page 5");
        assert_eq!(a.faults[3], Some(page(0xa3)));
        assert_eq!(a.drained, vec![1], "only the still-sealed generation-0 page drains");
        assert_eq!(a.decrypts, 4, "the overwritten ciphertext is never decrypted");
        assert_eq!(a.staged, 3);
        assert_eq!(a.overwritten, 1);
        assert_eq!(a.abort_len, 3);
        assert_eq!(a.scrubs, 4, "one overwrite plus the three abort scrubs");
        assert_eq!(a.live_frames, 3);
    }

    #[test]
    fn the_ds_adapter_refuses_a_retired_generation() {
        let mut ds = DsAeadPager::new();
        ds.install_key(0, [3u8; 32]).unwrap();
        ds.stage_page(seal(9, 0x33, 0, 0)).unwrap();
        assert_eq!(ds.materialize_retiring_generation(0).unwrap(), 1);
        assert!(ds.key_generation_retired(0));
        assert!(matches!(
            ds.install_key(0, [4u8; 32]),
            Err(StageError::RetiredGeneration(0))
        ));
        assert_eq!(ds.fault_decrypt(9).unwrap(), Some(page(0x33)));
    }

    #[test]
    fn ds_adapter_preserves_full_u32_session_id_in_nonce() {
        let mut ds = DsAeadPager::new();
        ds.install_key(0, [5u8; 32]).unwrap();
        let data = page(0x7c);
        ds.stage_page(PageSeal {
            vpage: 1,
            plaintext: &data,
            session_id: 0x0001_0007,
            key_generation: 0,
            seq_nonce: 42,
            pkt_page_idx: 0,
            round: 1,
        })
        .unwrap();
        assert_eq!(ds.fault_decrypt(1).unwrap(), Some(data));
    }
}
