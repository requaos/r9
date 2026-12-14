//! Cold anonymous swap index, address-space identities, and alias counts
//! (`MEM-21`, D-07, D-19, plan 17-02 task 5).
//!
//! Keeps swapped-page metadata completely off the hot resident path:
//! - [`SpaceId`] / [`SpaceTable`]: identifies an address space (shared across
//!   `RFMEM` siblings; fresh for every non-`RFMEM` fork), recycling slots with
//!   a rising generation when the last member leaves.
//! - [`AnonKey`]: 64-bit key packing either a shared segment page
//!   (`1 | gen:15 | slot:16 | vpn:32`) or a private address-space page
//!   (`0 | slot:12 | gen:16 | vpn:35`).
//! - [`SwapHandle`] / [`SwapEntry`]: 64-bit value tagging Tier 1 zram, Tier 2
//!   block swap, Tier 3 inline fill (top two bits never `0b00`), or
//!   `Resident(PhysAddr)` (`0b00`, used while `RFMEM` sharers map a restored
//!   frame).
//! - [`SwapIndex`]: a [`GrowingTpht`] over [`FrameStore`] (starts at 16 home
//!   blocks = 2 frames; lock-free `get` and `remove` via reader tickets;
//!   structural steps serialized at `LockRank::SwapIndex` with tables built and
//!   retired outside the lock).  Differs from the prose plans' fixed
//!   `ChainedTphtOverflow` so a multi-GiB pool never hits a fixed bank ceiling.
//! - [`SwapAliases`]: `IrqSpinLock<BTreeMap<SwapHandle, usize>>` at
//!   `LockRank::SwapIndex`, holding only handles shared by two or more owners
//!   (non-`RFMEM` fork copy-on-fault of swapped pages).
//!
//! Safe Rust only (mounted under `#[forbid(unsafe_code)]` in `port/src/lib.rs`).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::hint::spin_loop;
use core::sync::atomic::{AtomicUsize, Ordering, fence};

use ds::tpht::TphtError;
use ds::tpht::growing::{Growth, GrowingTpht, Placed as PlacedInTable, Retired};

use crate::attach::SharedId;
use crate::framestore::{FrameStore, Frames};
use crate::mcslock::{IrqSpinLock, LockNode};
use crate::mem::PhysAddr;
use crate::smp::LockRank;

/// Maximum live address spaces (`1 << 12 = 4,096`, exceeding `MAX_PROCS = 2048`
/// and matching the 12-bit slot field in [`AnonKey::private`]).
pub const MAX_SPACES: usize = 1 << 12;

/// Maximum private virtual page number (35 bits = 128 TiB user VA half at 4 KiB).
pub const MAX_PRIVATE_VPN: u64 = (1u64 << 35) - 1;

/// Maximum shared-segment generation bits carried in [`AnonKey::shared`].
pub const SHARED_GEN_MASK: u32 = (1u32 << 15) - 1;

/// Tier tags in the top two bits (`63..=62`) of a [`SwapEntry`] word.
pub const TIER_RESIDENT: u64 = 0;
pub const TIER_ZRAM_ARENA: u64 = 1;
pub const TIER_BLOCK_SWAP: u64 = 2;
pub const TIER_INLINE_FILL: u64 = 3;

const WORDS: usize = 2;
const NO_FRAME: &str = "swapindex: no frame for table";

// ---------------------------------------------------------------------------
// Address spaces (`SpaceId` / `SpaceTable`)
// ---------------------------------------------------------------------------

/// Address-space identity for private anonymous pages (`SpaceTable` slot +
/// generation).  An `RFMEM` fork retains the parent's `SpaceId`; a non-`RFMEM`
/// fork allocates a fresh one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpaceId {
    /// Slot index in `0..MAX_SPACES` (fits in 12 bits).
    pub slot: u16,
    /// Generation stamped when the slot was allocated (wraps across reuse,
    /// skipping 0).
    pub generation: u16,
}

struct SpaceSlot {
    generation: u16,
    refs: u32,
}

struct SpaceTableState {
    slots: Vec<SpaceSlot>,
    free: Vec<u16>,
}

impl SpaceTableState {
    const fn new() -> Self {
        Self { slots: Vec::new(), free: Vec::new() }
    }
}

/// Allocates and reference-counts [`SpaceId`] handles at `LockRank::SwapIndex`.
pub struct SpaceTable {
    state: IrqSpinLock<SpaceTableState>,
}

impl SpaceTable {
    /// An empty table; slots grow lazily on first allocation up to [`MAX_SPACES`].
    pub const fn new() -> Self {
        Self { state: IrqSpinLock::new("space_table", LockRank::SwapIndex, SpaceTableState::new()) }
    }

    /// Allocate a fresh address-space identity with reference count 1.
    pub fn alloc(&self) -> Option<SpaceId> {
        let node = LockNode::new();
        let mut st = self.state.lock(&node);
        if let Some(slot) = st.free.pop() {
            let entry = &mut st.slots[usize::from(slot)];
            debug_assert_eq!(entry.refs, 0);
            entry.refs = 1;
            return Some(SpaceId { slot, generation: entry.generation });
        }
        if st.slots.len() >= MAX_SPACES {
            return None;
        }
        let slot = st.slots.len() as u16;
        st.slots.push(SpaceSlot { generation: 1, refs: 1 });
        Some(SpaceId { slot, generation: 1 })
    }

    /// Increment the member count for an existing `RFMEM` address space.
    /// Returns `false` if `id` is stale or freed.
    pub fn retain(&self, id: SpaceId) -> bool {
        let node = LockNode::new();
        let mut st = self.state.lock(&node);
        let Some(entry) = st.slots.get_mut(usize::from(id.slot)) else {
            return false;
        };
        if entry.generation != id.generation || entry.refs == 0 {
            return false;
        }
        entry.refs = entry.refs.saturating_add(1);
        true
    }

    /// Drop one member of `id`.  Returns `true` when the last member has left
    /// and the slot is recycled (with a bumped generation), signaling the
    /// caller to drain swapped pages belonging to `id`.
    pub fn release(&self, id: SpaceId) -> bool {
        let node = LockNode::new();
        let mut st = self.state.lock(&node);
        let Some(entry) = st.slots.get_mut(usize::from(id.slot)) else {
            return false;
        };
        if entry.generation != id.generation || entry.refs == 0 {
            return false;
        }
        entry.refs -= 1;
        if entry.refs == 0 {
            let mut next = entry.generation.wrapping_add(1);
            if next == 0 {
                next = 1;
            }
            entry.generation = next;
            st.free.push(id.slot);
            true
        } else {
            false
        }
    }

    /// Current live member count of `id` (0 if stale or freed).
    pub fn refs(&self, id: SpaceId) -> u32 {
        let node = LockNode::new();
        let st = self.state.lock(&node);
        st.slots
            .get(usize::from(id.slot))
            .filter(|e| e.generation == id.generation)
            .map_or(0, |e| e.refs)
    }
}

impl Default for SpaceTable {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Anonymous page key (`AnonKey`)
// ---------------------------------------------------------------------------

/// 64-bit cold-index key naming either a shared segment page or a private
/// address-space page (plan 17-02 section C).
///
/// Bit layout:
/// - Shared (`bit 63 == 1`): `1 | gen:15 | slot:16 | vpn:32`
/// - Private (`bit 63 == 0`): `0 | slot:12 | gen:16 | vpn:35`
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AnonKey(pub u64);

impl AnonKey {
    /// Pack a shared segment page (`id` + 4 KiB `page_index` within the segment).
    #[inline]
    pub const fn shared(id: SharedId, page_index: u32) -> Self {
        let gen15 = (id.generation & SHARED_GEN_MASK) as u64;
        let slot16 = id.slot as u64;
        let vpn32 = page_index as u64;
        Self((1u64 << 63) | (gen15 << 48) | (slot16 << 32) | vpn32)
    }

    /// Pack a private address-space page (`space` + 35-bit virtual page number
    /// `va >> 12`).
    #[inline]
    pub const fn private(space: SpaceId, vpn: u64) -> Self {
        let slot12 = (space.slot as u64) & 0x0FFF;
        let gen16 = space.generation as u64;
        let vpn35 = vpn & MAX_PRIVATE_VPN;
        Self((slot12 << 51) | (gen16 << 35) | vpn35)
    }

    /// True if this key names a shared segment page.
    #[inline]
    pub const fn is_shared(self) -> bool {
        (self.0 >> 63) != 0
    }

    /// Unpack a shared key into `(slot, gen15, page_index)`.
    #[inline]
    pub const fn unpack_shared(self) -> Option<(u16, u16, u32)> {
        if !self.is_shared() {
            return None;
        }
        let gen15 = ((self.0 >> 48) & 0x7FFF) as u16;
        let slot16 = ((self.0 >> 32) & 0xFFFF) as u16;
        let page_index = (self.0 & 0xFFFF_FFFF) as u32;
        Some((slot16, gen15, page_index))
    }

    /// Unpack a private key into `(SpaceId, vpn)`.
    #[inline]
    pub const fn unpack_private(self) -> Option<(SpaceId, u64)> {
        if self.is_shared() {
            return None;
        }
        let slot = ((self.0 >> 51) & 0x0FFF) as u16;
        let generation = ((self.0 >> 35) & 0xFFFF) as u16;
        let vpn = self.0 & MAX_PRIVATE_VPN;
        Some((SpaceId { slot, generation }, vpn))
    }
}

// ---------------------------------------------------------------------------
// Swap handle & index entry (`SwapHandle`, `SwapEntry`)
// ---------------------------------------------------------------------------

/// Opaque 64-bit swap backing handle whose top two bits (`63..=62`) encode the
/// backing tier (`TIER_ZRAM_ARENA = 1`, `TIER_BLOCK_SWAP = 2`,
/// `TIER_INLINE_FILL = 3` — never `0`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SwapHandle(pub u64);

impl SwapHandle {
    /// Backing tier tag (`1..=3`).
    #[inline]
    pub const fn tier(self) -> u64 {
        self.0 >> 62
    }

    /// Raw 64-bit representation.
    #[inline]
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// One-word value stored in [`SwapIndex`] alongside [`AnonKey`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapEntry {
    /// Page resides in swap tier 1, 2, or 3 (`word >> 62 != 0`).
    Swapped(SwapHandle),
    /// Page was restored to a physical frame and awaits mapping into remaining
    /// `RFMEM` siblings (`word >> 62 == 0`, bit 51 == 0).
    Resident(PhysAddr),
    /// Whole 2 MiB block swapped to 512 units whose `SwapHandle`s live in one
    /// pinned 4 KiB handle-table frame (`word >> 62 == 0`, bit 51 == 1; D-06).
    HandleTable(PhysAddr),
}

impl SwapEntry {
    const PA_MASK: u64 = (1u64 << 48) - 1;
    const HANDLE_TABLE_BIT: u64 = 1u64 << 51;

    /// Pack into one 64-bit TPHT payload word.
    #[inline]
    pub fn to_word(self) -> u64 {
        match self {
            SwapEntry::Swapped(handle) => {
                debug_assert_ne!(handle.tier(), TIER_RESIDENT, "SwapHandle tier must be non-zero");
                handle.0
            }
            SwapEntry::Resident(pa) => {
                debug_assert_eq!(pa.addr() >> 48, 0, "physical address must fit in 48 bits");
                pa.addr() & Self::PA_MASK
            }
            SwapEntry::HandleTable(pa) => {
                debug_assert_eq!(pa.addr() >> 48, 0, "handle-table PA must fit in 48 bits");
                (pa.addr() & Self::PA_MASK) | Self::HANDLE_TABLE_BIT
            }
        }
    }

    /// Decode from one 64-bit TPHT payload word.
    #[inline]
    pub fn from_word(word: u64) -> Self {
        if (word >> 62) == TIER_RESIDENT {
            if (word & Self::HANDLE_TABLE_BIT) != 0 {
                SwapEntry::HandleTable(PhysAddr::new(word & Self::PA_MASK))
            } else {
                SwapEntry::Resident(PhysAddr::new(word & Self::PA_MASK))
            }
        } else {
            SwapEntry::Swapped(SwapHandle(word))
        }
    }
}

// ---------------------------------------------------------------------------
// Cold swap index (`SwapIndex<F>`)
// ---------------------------------------------------------------------------

/// RAII reader ticket matching `ProcLog::Reader`: incremented with `SeqCst`
/// before touching the growing table, decremented with `Release` on drop.
struct Reader<'a>(&'a AtomicUsize);

impl<'a> Reader<'a> {
    #[inline]
    fn enter(readers: &'a AtomicUsize) -> Self {
        readers.fetch_add(1, Ordering::SeqCst);
        Self(readers)
    }
}

impl Drop for Reader<'_> {
    #[inline]
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Release);
    }
}

/// Cold swap index mapping [`AnonKey`] -> [`SwapEntry`] on a frame-backed
/// [`GrowingTpht`] (plan 17-02 section C, task 5).
///
/// - Starts empty (0 frames); first insert allocates a 16-block (2-frame)
///   table outside any lock.
/// - `get`, `remove`, and in-place `insert` (when room exists) are lock-free
///   under a reader ticket + seqlock.
/// - Structural steps (`install_first`, `replace_with`, `move_to`, `step`,
///   `finish`) serialize under `step_lock` at `LockRank::SwapIndex` (56); every
///   table allocation and retired-table drop runs outside `step_lock`.
pub struct SwapIndex<F: Frames> {
    table: GrowingTpht<WORDS, FrameStore<F>>,
    readers: AtomicUsize,
    step_lock: IrqSpinLock<()>,
}

impl<F: Frames> SwapIndex<F> {
    /// An empty swap index; no frames are taken until the first insert.
    pub const fn new() -> Self {
        Self {
            table: GrowingTpht::new(Growth::LOG),
            readers: AtomicUsize::new(0),
            step_lock: IrqSpinLock::new("swap_index", LockRank::SwapIndex, ()),
        }
    }

    /// Number of entries currently stored.
    pub fn len(&self) -> usize {
        self.table.len()
    }

    /// True when no entries are stored.
    pub fn is_empty(&self) -> bool {
        self.table.is_empty()
    }

    /// Current home-block count of the active table (0 before first insert).
    pub fn blocks(&self) -> usize {
        let _reader = Reader::enter(&self.readers);
        self.table.blocks()
    }

    /// Look up `key` lock-free.
    pub fn get(&self, key: AnonKey) -> Option<SwapEntry> {
        let _reader = Reader::enter(&self.readers);
        self.table.lookup(key.0).map(|words| SwapEntry::from_word(words[1]))
    }

    /// Remove `key` lock-free, returning its previous entry if present.
    pub fn remove(&self, key: AnonKey) -> Option<SwapEntry> {
        let _reader = Reader::enter(&self.readers);
        let prev = self.table.lookup(key.0).map(|words| SwapEntry::from_word(words[1]));
        if prev.is_some() && self.table.remove(key.0) {
            prev
        } else {
            None
        }
    }

    /// Visit every entry under the index's step lock.  Structural steps are
    /// held off for the walk, so a spill sees a stable set; the callback must
    /// not insert or remove.
    pub fn for_each(&self, mut f: impl FnMut(AnonKey, SwapEntry)) {
        let node = LockNode::new();
        let _step = self.step_lock.lock(&node);
        let _reader = Reader::enter(&self.readers);
        self.table.for_each(|key, words| f(AnonKey(key), SwapEntry::from_word(words[1])));
    }

    /// Replace `key`'s entry with `new` only when it is still `expected`.
    /// The replacement is in place under the step lock, so a spill never
    /// needs a frame (and never loses the old entry to an allocation
    /// failure).  The caller serialises writes to the key (the pager's
    /// `evicting` / `paging_in` / `spilling` protocol).
    pub fn remap_swapped(
        &self,
        key: AnonKey,
        expected: SwapHandle,
        new: SwapHandle,
    ) -> Result<bool, &'static str> {
        let node = LockNode::new();
        let _step = self.step_lock.lock(&node);
        let _reader = Reader::enter(&self.readers);
        Ok(self.table.compare_exchange_value(
            key.0,
            [key.0, SwapEntry::Swapped(expected).to_word()],
            [key.0, SwapEntry::Swapped(new).to_word()],
        ))
    }

    /// Insert or replace `key -> entry`.  Returns the prior entry if `key` was
    /// already present.  Fails only if no frame can be allocated to build or
    /// double the backing table.
    pub fn insert(&self, key: AnonKey, entry: SwapEntry) -> Result<Option<SwapEntry>, &'static str> {
        let value = [key.0, entry.to_word()];
        let mut replaced_entry = None;
        loop {
            if self.table.needs_table() {
                let first = self.table.build_first().map_err(|_| NO_FRAME)?;
                let unused = {
                    let node = LockNode::new();
                    let _g = self.step_lock.lock(&node);
                    self.table.install_first(first)
                };
                self.release(unused);
            }
            let placed = {
                let _reader = Reader::enter(&self.readers);
                self.table.insert_in_place_exact(key.0, value)
            };
            match placed {
                Ok(PlacedInTable::Now) => break,
                Ok(PlacedInTable::There(existing)) => {
                    // Upsert in place under the bucket seqlock so concurrent
                    // lock-free readers never see a transient `None` gap and
                    // an OOM cannot drop the prior entry.
                    let updated = {
                        let _reader = Reader::enter(&self.readers);
                        self.table.compare_exchange_value(key.0, existing, value)
                    };
                    if updated {
                        replaced_entry = Some(SwapEntry::from_word(existing[1]));
                        break;
                    }
                    continue;
                }
                Ok(PlacedInTable::Full { block, in_new }) => {
                    if self.table.needs_table() {
                        continue;
                    }
                    self.make_room(block, in_new)?;
                }
                Ok(PlacedInTable::Evict { .. }) => {
                    unreachable!("swap index has no cap: never Evict");
                }
                Err(TphtError::NoMemory) => return Err(NO_FRAME),
                Err(TphtError::BadBlockCount) => return Err("swapindex: table cannot double again"),
                Err(TphtError::Exists) => {
                    unreachable!("insert_in_place answers There for an existing key");
                }
                Err(TphtError::HomeFull | TphtError::BanksFull) => {
                    unreachable!("growing table asks for room, never HomeFull/BanksFull");
                }
            }
        }
        self.step_if_due();
        Ok(replaced_entry)
    }

    fn make_room(&self, block: usize, in_new: bool) -> Result<(), &'static str> {
        if in_new {
            let retired = {
                let node = LockNode::new();
                let _g = self.step_lock.lock(&node);
                self.table.finish()
            };
            self.release(retired);
        }
        loop {
            if self.table.replacing() {
                let retired = {
                    let node = LockNode::new();
                    let _g = self.step_lock.lock(&node);
                    if self.table.replacing() { self.table.move_to(block) } else { None }
                };
                self.release(retired);
                break;
            }
            let next = self.table.build_next().map_err(|_| NO_FRAME)?;
            let back = {
                let node = LockNode::new();
                let _g = self.step_lock.lock(&node);
                self.table.replace_with(next, block)
            };
            self.release(back.replaced);
            let retry = back.unused.is_some();
            self.release(back.unused);
            if !retry {
                break;
            }
        }
        Ok(())
    }

    fn step_if_due(&self) {
        if !self.table.step_due() {
            return;
        }
        let retired = {
            let node = LockNode::new();
            let _g = self.step_lock.lock(&node);
            if self.table.step_due() { self.table.step() } else { None }
        };
        self.release(retired);
    }

    /// Wait for all in-flight lock-free readers to leave, then drop a retired
    /// table outside `step_lock`.
    fn release(&self, retired: Option<Retired<WORDS, FrameStore<F>>>) {
        let Some(retired) = retired else { return };
        fence(Ordering::SeqCst);
        while self.readers.load(Ordering::Acquire) != 0 {
            spin_loop();
        }
        drop(retired);
    }

    /// Total frames currently held by the index's tables (host tests).
    #[cfg(test)]
    pub(crate) fn frames_held(&self) -> usize {
        let node = LockNode::new();
        let _g = self.step_lock.lock(&node);
        let mut held = 0;
        self.table.each_store(&mut |store: &FrameStore<F>| held += store.held());
        held
    }
}

impl<F: Frames> Default for SwapIndex<F> {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Shared-handle alias table (`SwapAliases`)
// ---------------------------------------------------------------------------

/// Reference counts for [`SwapHandle`]s shared by two or more owners (non-`RFMEM`
/// fork of swapped pages; plan 17-02 section C & G).
///
/// Unaliased handles (count 1) occupy no entry here.
pub struct SwapAliases {
    map: IrqSpinLock<BTreeMap<SwapHandle, usize>>,
}

impl SwapAliases {
    /// An empty alias table at `LockRank::SwapIndex` (56).
    pub const fn new() -> Self {
        Self { map: IrqSpinLock::new("swap_aliases", LockRank::SwapIndex, BTreeMap::new()) }
    }

    /// Record one additional owner of `handle` (first share inserts count 2;
    /// later shares increment).
    pub fn acquire(&self, handle: SwapHandle) {
        let node = LockNode::new();
        let mut map = self.map.lock(&node);
        *map.entry(handle).or_insert(1) += 1;
    }

    /// Drop one owner of `handle`.  Returns `true` when this was the last owner
    /// (unaliased — the caller must free `handle` in the swap store), and
    /// `false` while at least one other owner still references it.
    pub fn release(&self, handle: SwapHandle) -> bool {
        let node = LockNode::new();
        let mut map = self.map.lock(&node);
        let Some(count) = map.get_mut(&handle) else {
            return true;
        };
        *count -= 1;
        if *count <= 1 {
            map.remove(&handle);
        }
        false
    }

    /// Effective owner count of `handle` (`1` when not present in the map).
    pub fn count(&self, handle: SwapHandle) -> usize {
        let node = LockNode::new();
        let map = self.map.lock(&node);
        map.get(&handle).copied().unwrap_or(1)
    }

    /// Number of handles currently aliased by two or more owners.
    pub fn len(&self) -> usize {
        let node = LockNode::new();
        self.map.lock(&node).len()
    }

    /// True when no handle is aliased.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Default for SwapAliases {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;
    use alloc::sync::Arc;
    use core::sync::atomic::AtomicBool;
    use std::sync::Barrier;

    use crate::framestore::test_frames::{HeapFrames, outstanding};

    fn zram_handle(slot: u64) -> SwapHandle {
        SwapHandle((TIER_ZRAM_ARENA << 62) | (slot << 12) | 512)
    }

    #[test]
    fn anon_key_packing_round_trips_at_every_boundary() {
        // Shared boundaries: max 15-bit gen, max u16 slot, max u32 page_index.
        for &(slot, generation, page) in &[
            (0u16, 0u32, 0u32),
            (1, 1, 1),
            (u16::MAX, SHARED_GEN_MASK, u32::MAX),
            (0xA55A, 0x7FFF, 0xDEAD_BEEF),
        ] {
            let key = AnonKey::shared(SharedId { slot, generation }, page);
            assert!(key.is_shared());
            assert_eq!(key.unpack_shared(), Some((slot, generation as u16, page)));
            assert_eq!(key.unpack_private(), None);
        }

        // Private boundaries: max 12-bit slot (4095), max u16 gen, max 35-bit vpn.
        for &(slot, generation, vpn) in &[
            (0u16, 1u16, 0u64),
            (1, 2, 0x0000_0001_0000),
            ((MAX_SPACES - 1) as u16, u16::MAX, MAX_PRIVATE_VPN),
            (0x0ABC, 0xBEEF, 0x0007_1234_5678),
        ] {
            let space = SpaceId { slot, generation };
            let key = AnonKey::private(space, vpn);
            assert!(!key.is_shared());
            assert_eq!(key.unpack_private(), Some((space, vpn)));
            assert_eq!(key.unpack_shared(), None);
        }

        // Shared and private keys never collide even with identical low bits.
        let s = AnonKey::shared(SharedId { slot: 0, generation: 0 }, 0);
        let p = AnonKey::private(SpaceId { slot: 0, generation: 0 }, 0);
        assert_ne!(s, p);
    }

    #[test]
    fn swap_entry_round_trips_resident_and_all_swap_tiers() {
        let resident = SwapEntry::Resident(PhysAddr::new(0x0000_007F_DEAD_0000));
        assert_eq!(SwapEntry::from_word(resident.to_word()), resident);

        let handle_table = SwapEntry::HandleTable(PhysAddr::new(0x0000_007F_BEEF_0000));
        assert_eq!(SwapEntry::from_word(handle_table.to_word()), handle_table);
        assert_ne!(handle_table.to_word(), resident.to_word());

        for tier in [TIER_ZRAM_ARENA, TIER_BLOCK_SWAP, TIER_INLINE_FILL] {
            let h = SwapHandle((tier << 62) | 0x0123_4567_89AB);
            assert_eq!(h.tier(), tier);
            let e = SwapEntry::Swapped(h);
            assert_eq!(SwapEntry::from_word(e.to_word()), e);
        }
    }

    #[test]
    fn space_table_recycles_slot_at_last_member_with_new_generation() {
        let table = SpaceTable::new();
        let s0 = table.alloc().expect("first space");
        assert_eq!(s0, SpaceId { slot: 0, generation: 1 });
        assert_eq!(table.refs(s0), 1);

        // RFMEM sibling shares the address space.
        assert!(table.retain(s0));
        assert_eq!(table.refs(s0), 2);
        assert!(!table.release(s0), "not the last member yet");
        assert_eq!(table.refs(s0), 1);
        assert!(table.release(s0), "last member releases and recycles slot");
        assert_eq!(table.refs(s0), 0);

        // Stale handle is refused by retain and release.
        assert!(!table.retain(s0));
        assert!(!table.release(s0));

        // Next alloc reuses slot 0 with bumped generation.
        let s0_reused = table.alloc().expect("reused slot");
        assert_eq!(s0_reused.slot, 0);
        assert_eq!(s0_reused.generation, 2);
        assert_ne!(s0_reused, s0);
        assert!(table.release(s0_reused));
    }

    #[test]
    fn swap_index_grows_from_two_frames_and_matches_btreemap_model() {
        let base_frames = outstanding();
        let index: SwapIndex<HeapFrames> = SwapIndex::new();
        assert_eq!(index.blocks(), 0);
        assert_eq!(index.frames_held(), 0);

        let space = SpaceId { slot: 3, generation: 1 };
        let k0 = AnonKey::private(space, 0);
        let e0 = SwapEntry::Swapped(zram_handle(1));
        assert_eq!(index.insert(k0, e0).unwrap(), None);
        assert_eq!(index.blocks(), 16, "starts at 16 home blocks");
        assert_eq!(index.frames_held(), 2, "16 home blocks take two frames");
        assert_eq!(index.get(k0), Some(e0));

        // Upsert replaces in place (e.g. Swapped -> Resident for RFMEM).
        let res = SwapEntry::Resident(PhysAddr::new(0x10_0000));
        assert_eq!(index.insert(k0, res).unwrap(), Some(e0));
        assert_eq!(index.get(k0), Some(res));

        // Grow past several doublings and verify against a BTreeMap oracle.
        let mut model = BTreeMap::new();
        model.insert(k0, res);
        for vpn in 1..2_000u64 {
            let key = AnonKey::private(space, vpn);
            let entry = SwapEntry::Swapped(zram_handle(vpn + 10));
            assert_eq!(index.insert(key, entry).unwrap(), None);
            model.insert(key, entry);
        }
        assert!(index.blocks() > 16, "table doubled as entries grew");
        assert_eq!(index.len(), model.len());
        for (&k, &v) in &model {
            assert_eq!(index.get(k), Some(v));
        }

        // Remove every other key and re-verify.
        for vpn in (0..2_000u64).step_by(2) {
            let key = AnonKey::private(space, vpn);
            assert_eq!(index.remove(key), model.remove(&key));
        }
        assert_eq!(index.len(), model.len());
        for vpn in 0..2_000u64 {
            let key = AnonKey::private(space, vpn);
            assert_eq!(index.get(key), model.get(&key).copied());
        }

        drop(index);
        assert_eq!(outstanding(), base_frames, "every table frame returns on drop");
    }

    #[test]
    fn swap_index_lock_free_get_sees_consistent_entries_while_inserts_step() {
        let index = Arc::new(SwapIndex::<HeapFrames>::new());
        let space = SpaceId { slot: 7, generation: 2 };
        let committed = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(AtomicBool::new(false));
        let start = Arc::new(Barrier::new(3));

        let mut readers = Vec::new();
        for _ in 0..2 {
            let idx = Arc::clone(&index);
            let comm = Arc::clone(&committed);
            let dn = Arc::clone(&done);
            let bar = Arc::clone(&start);
            readers.push(std::thread::spawn(move || {
                bar.wait();
                let mut probes = 0usize;
                while !dn.load(Ordering::Acquire) || probes == 0 {
                    let hi = comm.load(Ordering::Acquire);
                    if hi > 0 {
                        let vpn = (probes % hi) as u64;
                        let key = AnonKey::private(space, vpn);
                        let want = SwapEntry::Swapped(zram_handle(vpn + 1));
                        assert_eq!(idx.get(key), Some(want), "committed key {vpn} vanished during step");
                        probes += 1;
                    } else {
                        std::thread::yield_now();
                    }
                }
                probes
            }));
        }

        start.wait();
        for vpn in 0..1_500u64 {
            let key = AnonKey::private(space, vpn);
            let entry = SwapEntry::Swapped(zram_handle(vpn + 1));
            index.insert(key, entry).expect("insert succeeds");
            committed.store((vpn + 1) as usize, Ordering::Release);
            if vpn % 256 == 0 {
                std::thread::yield_now();
            }
        }
        done.store(true, Ordering::Release);
        for r in readers {
            assert!(r.join().expect("reader thread") > 0);
        }
        assert_eq!(index.len(), 1_500);
        assert!(index.blocks() > 16);
    }

    #[test]
    fn swap_aliases_holds_only_shared_handles_and_frees_only_at_last_release() {
        let aliases = SwapAliases::new();
        let h = zram_handle(77);

        // Unaliased handle is not stored; releasing frees immediately.
        assert!(aliases.is_empty());
        assert_eq!(aliases.count(h), 1);
        assert!(aliases.release(h));

        // First fork (2 owners), second fork (3 owners).
        aliases.acquire(h);
        assert_eq!(aliases.len(), 1);
        assert_eq!(aliases.count(h), 2);
        aliases.acquire(h);
        assert_eq!(aliases.count(h), 3);

        // First release: 2 remain -> do not free.
        assert!(!aliases.release(h));
        assert_eq!(aliases.count(h), 2);
        // Second release: 1 remains -> map empties, still do not free!
        assert!(!aliases.release(h));
        assert!(aliases.is_empty());
        assert_eq!(aliases.count(h), 1);
        // Final owner's release -> free the swap slot!
        assert!(aliases.release(h));
    }

    #[test]
    fn concurrent_remap_and_upsert_never_expose_none_gap_to_readers() {
        use std::sync::{Arc, Barrier};
        use std::sync::atomic::AtomicBool;
        use std::thread;

        let index = Arc::new(SwapIndex::<HeapFrames>::new());
        let key = AnonKey::private(SpaceId { slot: 42, generation: 1 }, 7);
        assert_eq!(index.insert(key, SwapEntry::Swapped(zram_handle(1))).unwrap(), None);

        let barrier = Arc::new(Barrier::new(2));
        let done = Arc::new(AtomicBool::new(false));

        let idx_r = Arc::clone(&index);
        let bar_r = Arc::clone(&barrier);
        let done_r = Arc::clone(&done);
        let reader = thread::spawn(move || {
            bar_r.wait();
            while !done_r.load(Ordering::Acquire) {
                assert!(
                    idx_r.get(key).is_some(),
                    "concurrent remap/upsert exposed transient None gap"
                );
            }
        });

        barrier.wait();
        let mut cur = zram_handle(1);
        for step in 2..=5_000u64 {
            let next = zram_handle(step);
            if step % 2 == 0 {
                assert!(index.remap_swapped(key, cur, next).unwrap());
            } else {
                assert_eq!(
                    index.insert(key, SwapEntry::Swapped(next)).unwrap(),
                    Some(SwapEntry::Swapped(cur))
                );
            }
            cur = next;
        }
        done.store(true, Ordering::Release);
        reader.join().unwrap();
    }
}
