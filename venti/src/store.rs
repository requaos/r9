//! store — `VentiStore`: the append-only arena and the put/get/remove path
//! with deduplication (STOR-07, D-12, D-13).
//!
//! A put scores the plaintext, returns the existing entry when the score is
//! already indexed, otherwise writes the payload into the open super-block
//! (opening and zeroing a new slab when it is full), flushes, writes the
//! 64-byte tag, flushes, and rewrites the header when `next_block` moved.
//! A tag never names bytes the device was not told about; crash consistency
//! beyond that ordering is not claimed (D-13).
//!
//! `get` re-hashes the plaintext and refuses a payload that does not match
//! its score (T-13-04); every size a corrupt tag names is bounded before an
//! allocation (T-13-03).  `remove` clears the tag and drops the index entry;
//! the payload bytes stay until GC (T-13-02, 13-06).

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use ds::roaring::RoaringBitmap;
use ds::tpht::store::TphtStore;

use crate::VentiError;
use crate::blockdev::{BlockDevice, DevError};
use crate::compress::{
    CompressError, CompressLevel, Compressor, ConsolidationPolicy, NoCompressor,
};
use crate::format::{self, Geometry, Header};
use crate::gc::{
    ArenaId, ArenaPresence, GcError, PurgePlan, Referenced, SweepMode, SweepReport, block_of,
    plan_purge, presence, runs_of,
};
use crate::index::{IndexError, IndexPlan, Insert, VentiTphtIndex, WORDS};
use crate::plan::SizingPlan;
use crate::score::{Score, score_of};
use crate::tag::{
    BLOCK_SIZE, BlockType, COMPRESS_NONE, CompressionAlgo, TAG_ENTRY_SIZE, TAG_SLAB_SIZE,
    TAGS_PER_SLAB, TagEntry, TagError, TagTable, tag_addr,
};

/// What a store is opened with.  `budget_bytes` and the optional plan are
/// required to size the index, the cache and GC's presence (D-27): a plan
/// that was built for another store is refused rather than re-planned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenOptions {
    /// The memory budget in bytes; the plan's budget when `sizing` is set.
    pub budget_bytes: u64,
    /// The plan to open with; built from the store and `budget_bytes` when
    /// absent.
    pub sizing: Option<SizingPlan>,
}

/// What an open found and what it built.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenReport {
    /// The store's data super-blocks.
    pub store_blocks: u64,
    /// The index plan, including the rule that set each size.
    pub index: IndexPlan,
    /// Every structure's size and the rule that set it (STOR-10).
    pub sizing: SizingPlan,
    /// Super-blocks whose tag slabs were replayed.
    pub replay_blocks: u64,
    /// The first super-block that has not been opened.
    pub next_block: u64,
}

/// What a put is asked for: the block's type and the compression level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PutOptions {
    /// The block's type, written into its tag.
    pub block_type: BlockType,
    /// The level the compressor is asked for.
    pub level: CompressLevel,
}

impl PutOptions {
    /// The options for a `block_type` block at `level`.
    pub const fn new(block_type: BlockType, level: CompressLevel) -> PutOptions {
        PutOptions { block_type, level }
    }
}

/// What a put did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PutOutcome {
    /// The block's score.
    pub score: Score,
    /// The tag's address: the block's entry offset in the index.
    pub entry_offset: u64,
    /// Whether identical plaintext was already stored.
    pub already_present: bool,
    /// Why the payload was stored uncompressed, when it was (D-22).
    pub stored_raw: Option<StoredRaw>,
}

/// Why a put stored its payload uncompressed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StoredRaw {
    /// No codec is installed; `COMPRESS_NONE` is the store's only encoding.
    NoCodec,
    /// The codec's output was not smaller than the plaintext (D-22).
    NotSmaller,
    /// The codec refused; the plaintext was stored and tagged `COMPRESS_NONE`.
    Codec(CompressError),
}

/// The super-block a put may still append to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OpenSuper {
    block: u64,
    /// Bytes used: the highest `offset + size` of its tags.
    used: u32,
    /// The next free tag slot.
    slots: u32,
}

/// A stored block's tag and the super-block it lives in: GC's view of an
/// entry (13-06).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Entry {
    /// The tag's address: its entry offset in the index.
    pub entry_offset: u64,
    /// The data super-block the tag lives in.
    pub block: u64,
    /// The tag's record.
    pub tag: TagEntry,
}

/// The content-addressed store over one `BlockDevice` and one index store.
pub struct VentiStore<D: BlockDevice, S: TphtStore<WORDS>> {
    dev: D,
    geometry: Geometry,
    header: Header,
    index: VentiTphtIndex<S>,
    open_super: Option<OpenSuper>,
    compressor: Box<dyn Compressor>,
    scratch: Vec<u8>,
    sizing: SizingPlan,
    replay_blocks: u64,
}

impl<D: BlockDevice, S: TphtStore<WORDS>> VentiStore<D, S> {
    /// Open a formatted device: plan the index, replay every tag slab below
    /// `next_block`, and report what was built.
    pub fn open(
        dev: D,
        options: OpenOptions,
    ) -> Result<(VentiStore<D, S>, OpenReport), VentiError> {
        let (geometry, header) = format::open(&dev)?;
        let sizing = match options.sizing {
            Some(plan) => {
                if plan.store_bytes != dev.size()
                    || plan.store_blocks != geometry.block_count
                    || plan.arena_shift != geometry.arena_shift
                {
                    return Err(VentiError::Plan(crate::plan::PlanError::PlanMismatch {
                        planned: plan.store_bytes,
                        store: dev.size(),
                    }));
                }
                plan
            }
            None => SizingPlan::for_store(dev.size(), geometry.arena_shift, options.budget_bytes)?,
        };
        let index = VentiTphtIndex::new(sizing.index.slots, sizing.index.banks)?;
        let replay_blocks = header.next_block;
        let mut store = VentiStore {
            dev,
            geometry,
            header,
            index,
            open_super: None,
            compressor: Box::new(NoCompressor),
            scratch: vec![0u8; BLOCK_SIZE],
            sizing: sizing.clone(),
            replay_blocks,
        };
        store.replay()?;
        let report = OpenReport {
            store_blocks: geometry.block_count,
            index: sizing.index.clone(),
            sizing,
            replay_blocks,
            next_block: store.header.next_block,
        };
        Ok((store, report))
    }

    /// Replay the tag slabs below `next_block` into the index.
    ///
    /// A tag that does not decode, and a fold collision between two stored
    /// blocks, refuse the open as `Corrupt`: a store with two names for one
    /// entry must not be used.  `IndexFull` is named, never a silent skip.
    fn replay(&mut self) -> Result<(), VentiError> {
        let mut slab = [0u8; TAG_SLAB_SIZE];
        for block in 0..self.header.next_block {
            let base = self.geometry.tag_addr(block, 0).ok_or(VentiError::Corrupt("tag region"))?;
            self.dev.read_at(base, &mut slab)?;
            let table = TagTable::new(&mut slab)?;
            let mut used = 0u32;
            let mut slots = 0u32;
            for slot in 0..TAGS_PER_SLAB as u8 {
                if table.is_empty(slot).map_err(|_| VentiError::Corrupt("replayed tag"))? {
                    continue;
                }
                let tag = table.entry(slot).map_err(|_| VentiError::Corrupt("replayed tag"))?;
                let offset = tag_addr(self.geometry.tag_start, block, slot)
                    .ok_or(VentiError::Corrupt("replayed tag address"))?;
                match self.index.insert(&tag.blake3_tag, offset) {
                    Ok(_) => {}
                    Err(IndexError::IndexFull) => {
                        return Err(VentiError::Corrupt("index full during replay"));
                    }
                    Err(IndexError::HintCollision) => {
                        return Err(VentiError::Corrupt("fold collision during replay"));
                    }
                    Err(other) => return Err(VentiError::Index(other)),
                }
                used = used.max((tag.offset + tag.compressed_size) as u32);
                slots = slots.max(slot as u32 + 1);
            }
            if block + 1 == self.header.next_block
                && slots < TAGS_PER_SLAB as u32
                && (used as usize) < BLOCK_SIZE
            {
                self.open_super = Some(OpenSuper { block, used, slots });
            }
        }
        Ok(())
    }

    /// Store `plaintext` as a `block_type` block at the default level,
    /// deduplicating by score.
    pub fn put(
        &mut self,
        block_type: BlockType,
        plaintext: &[u8],
    ) -> Result<PutOutcome, VentiError> {
        self.put_with(PutOptions::new(block_type, CompressLevel::Three), plaintext)
    }

    /// Store `plaintext` as `options.block_type` at `options.level`,
    /// deduplicating by score.
    pub fn put_with(
        &mut self,
        options: PutOptions,
        plaintext: &[u8],
    ) -> Result<PutOutcome, VentiError> {
        if plaintext.len() > BLOCK_SIZE {
            return Err(VentiError::BlockTooLarge);
        }
        let score = score_of(plaintext);
        if let Some(entry_offset) = self.index.lookup(&score) {
            return Ok(PutOutcome { score, entry_offset, already_present: true, stored_raw: None });
        }

        // D-22: the score is computed before compression and the codec's
        // `NotSmaller` is an ordinary answer, not a failure.  A real codec
        // error is not fatal either: the plaintext is stored and the reason
        // is named in the outcome.
        let compressor_algo = self.compressor.algo();
        let mut stored_raw = None;
        let (algo, len) = if compressor_algo == CompressionAlgo::None {
            stored_raw = Some(StoredRaw::NoCodec);
            (COMPRESS_NONE, plaintext.len())
        } else {
            match self.compressor.compress(plaintext, options.level, &mut self.scratch) {
                Ok(len) if len < plaintext.len() => (compressor_algo as u8, len),
                Ok(_) => {
                    stored_raw = Some(StoredRaw::NotSmaller);
                    (COMPRESS_NONE, plaintext.len())
                }
                Err(CompressError::NotSmaller) => {
                    stored_raw = Some(StoredRaw::NotSmaller);
                    (COMPRESS_NONE, plaintext.len())
                }
                Err(error) => {
                    stored_raw = Some(StoredRaw::Codec(error));
                    (COMPRESS_NONE, plaintext.len())
                }
            }
        };
        if len > BLOCK_SIZE {
            return Err(VentiError::BlockTooLarge);
        }

        let (block, slot, offset, opened) = self.reserve(len)?;
        let payload_at = self
            .geometry
            .payload_addr(block, offset as u64)
            .ok_or(VentiError::Corrupt("payload address"))?;
        let data: &[u8] = if algo == COMPRESS_NONE { plaintext } else { &self.scratch[..len] };
        self.dev.write_at(payload_at, data)?;
        self.dev.flush()?;

        let entry = TagEntry {
            blake3_tag: score,
            offset: offset as u64,
            compressed_size: len as u64,
            original_size: plaintext.len() as u64,
            block_type: options.block_type as u8,
            compression_algo: algo,
            _reserved: [0; 6],
        };
        let mut tag_bytes = [0u8; TAG_ENTRY_SIZE];
        entry.encode(&mut tag_bytes);
        let tag_at =
            self.geometry.tag_addr(block, slot as u8).ok_or(VentiError::Corrupt("tag address"))?;
        self.dev.write_at(tag_at, &tag_bytes)?;
        self.dev.flush()?;

        if opened {
            let mut next = self.header;
            next.next_block = block + 1;
            self.write_header_value(&next)?;
            self.header = next;
        }
        let next_used = offset + len as u32;
        let next_slots = slot + 1;
        self.open_super = if (next_used as usize) < BLOCK_SIZE && next_slots < TAGS_PER_SLAB as u32
        {
            Some(OpenSuper { block, used: next_used, slots: next_slots })
        } else {
            None
        };

        match self.index.insert(&score, tag_at) {
            Ok(Insert::Inserted) => {
                Ok(PutOutcome { score, entry_offset: tag_at, already_present: false, stored_raw })
            }
            Ok(Insert::AlreadyPresent(entry_offset)) => {
                Ok(PutOutcome { score, entry_offset, already_present: true, stored_raw })
            }
            // The block is written but unindexed; the tag stays, and a later
            // replay finds it (stated: this put reports the error).
            Err(error) => Err(VentiError::Index(error)),
        }
    }

    /// Replace the store's compressor: the tests' recorder, and 13-05's codec.
    pub fn set_compressor(&mut self, compressor: Box<dyn Compressor>) {
        self.compressor = compressor;
    }

    /// Flush the device: every completed write is durable when this returns.
    /// The put path already flushes after each payload and tag; this is the
    /// protocol's `Tsync` edge.
    pub fn flush(&mut self) -> Result<(), VentiError> {
        self.dev.flush()?;
        Ok(())
    }

    /// Reserve `len` bytes in the open super-block, or open a new one.
    ///
    /// A new super-block's 1 KiB slab is zeroed before its first tag, so a
    /// tag slab a format pass never touched cannot replay as garbage.
    fn reserve(&mut self, len: usize) -> Result<(u64, u32, u32, bool), VentiError> {
        if let Some(open) = self.open_super
            && (open.used as usize) < BLOCK_SIZE
            && open.used as usize + len <= BLOCK_SIZE
            && open.slots < TAGS_PER_SLAB as u32
        {
            return Ok((open.block, open.slots, open.used, false));
        }
        let block = self.header.next_block;
        if block >= self.geometry.block_count {
            return Err(VentiError::StoreFull);
        }
        let slab_at = self.geometry.tag_addr(block, 0).ok_or(VentiError::Corrupt("tag region"))?;
        let zeros = [0u8; TAG_SLAB_SIZE];
        self.dev.write_at(slab_at, &zeros)?;
        self.dev.flush()?;
        Ok((block, 0, 0, true))
    }

    /// Read the block whose score is `score`, refusing corruption.
    pub fn get(&self, score: &Score) -> Result<Vec<u8>, VentiError> {
        let (entry_offset, tag) = self.find_tag(score)?;
        let (block, _slot) = self
            .geometry
            .block_slot_of_tag_addr(entry_offset)
            .ok_or(VentiError::Corrupt("index names no tag slot"))?;
        let payload_at = self
            .geometry
            .payload_addr(block, tag.offset)
            .ok_or(VentiError::Corrupt("payload address"))?;
        let mut stored = vec![0u8; tag.compressed_size as usize];
        self.dev.read_at(payload_at, &mut stored)?;

        // `TagEntry::decode` already bounded `original_size <= 64 KiB` and
        // `offset + compressed_size <= 64 KiB`; the decompression buffer is
        // sized from the former, never from the stored size (T-13-13).
        let mut plaintext = vec![0u8; tag.original_size as usize];
        let algo = CompressionAlgo::from_u8(tag.compression_algo)
            .ok_or(VentiError::Corrupt("compression algorithm"))?;
        match algo {
            CompressionAlgo::None => {
                if stored.len() != plaintext.len() {
                    return Err(VentiError::Corrupt("stored size disagrees with the tag"));
                }
                plaintext.copy_from_slice(&stored);
            }
            _ if algo == self.compressor.algo() => {
                let written = self
                    .compressor
                    .decompress(&stored, plaintext.len(), &mut plaintext)
                    .map_err(|_| VentiError::Corrupt("the compressed frame does not decode"))?;
                if written != plaintext.len() {
                    return Err(VentiError::Corrupt("the frame is the wrong size"));
                }
            }
            _ => return Err(VentiError::Corrupt("compression algorithm not built")),
        }
        if score_of(&plaintext) != *score {
            return Err(VentiError::Corrupt("payload does not match its score"));
        }
        Ok(plaintext)
    }

    /// The tag that names `score`, decoded and validated, without reading
    /// the payload.  The tests' window on the algorithm and the sizes; GC
    /// and consolidation read tags the same way.
    pub fn tag_of(&self, score: &Score) -> Result<TagEntry, VentiError> {
        self.find_tag(score).map(|(_, tag)| tag)
    }

    /// The entry that names `score`, with the super-block it lives in, or
    /// `None` when the index does not hold it (13-06).
    pub fn entry_of(&self, score: &Score) -> Option<Entry> {
        let entry_offset = self.index.lookup(score)?;
        let (block, _slot) = self.geometry.block_slot_of_tag_addr(entry_offset)?;
        let mut tag_bytes = [0u8; TAG_ENTRY_SIZE];
        self.dev.read_at(entry_offset, &mut tag_bytes).ok()?;
        let tag = TagEntry::decode(&tag_bytes).ok()?;
        if tag.blake3_tag != *score {
            return None;
        }
        Some(Entry { entry_offset, block, tag })
    }

    /// How many non-zero tags the store holds below `next_block`.
    pub fn live_entries(&self) -> Result<u64, VentiError> {
        let mut count = 0u64;
        for block in 0..self.header.next_block {
            for tag in self.tags_in_block(block)? {
                if tag.blake3_tag != [0u8; 32] {
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    /// Read `count` consecutive tag slabs starting at `first_block` into
    /// `buf`, which must be exactly `count * 1,024` bytes.  Presence pulls
    /// 64 KiB at a time this way (13-06).
    pub fn read_tag_slabs(
        &self,
        first_block: u64,
        count: u64,
        buf: &mut [u8],
    ) -> Result<(), VentiError> {
        if count == 0 {
            return Ok(());
        }
        let end = first_block.checked_add(count).ok_or(VentiError::Corrupt("tag slabs"))?;
        if end > self.geometry.block_count {
            return Err(VentiError::Corrupt("tag slabs"));
        }
        let want =
            count.checked_mul(TAG_SLAB_SIZE as u64).ok_or(VentiError::Corrupt("tag slabs"))?;
        if buf.len() as u64 != want {
            return Err(VentiError::Corrupt("tag slab buffer"));
        }
        let at = self.geometry.tag_addr(first_block, 0).ok_or(VentiError::Corrupt("tag region"))?;
        self.dev.read_at(at, buf)?;
        Ok(())
    }

    /// Every live tag in `block`, decoded; a tag that does not decode is
    /// `Corrupt`/`Tag`, never a silent skip (13-06).
    pub fn tags_in_block(&self, block: u64) -> Result<Vec<TagEntry>, VentiError> {
        let at = self.geometry.tag_addr(block, 0).ok_or(VentiError::Corrupt("tag region"))?;
        let mut slab = [0u8; TAG_SLAB_SIZE];
        self.dev.read_at(at, &mut slab)?;
        let table = TagTable::new(&mut slab)?;
        let mut tags = Vec::new();
        for slot in 0..TAGS_PER_SLAB as u8 {
            match table.entry(slot) {
                Ok(tag) => tags.push(tag),
                Err(TagError::Empty) => {}
                Err(error) => return Err(VentiError::Tag(error)),
            }
        }
        Ok(tags)
    }

    /// The first live tag of `arena`'s `local` block, if the block holds one.
    pub fn tag_of_block(&self, arena: u64, local: u32) -> Result<Option<TagEntry>, VentiError> {
        let block =
            block_of(&self.geometry, arena, local).ok_or(VentiError::Corrupt("arena block"))?;
        Ok(self.tags_in_block(block)?.into_iter().next())
    }

    /// The tag's address and record, with the tag's score checked.
    fn find_tag(&self, score: &Score) -> Result<(u64, TagEntry), VentiError> {
        let entry_offset = self.index.lookup(score).ok_or(VentiError::NotFound)?;
        self.geometry
            .block_slot_of_tag_addr(entry_offset)
            .ok_or(VentiError::Corrupt("index names no tag slot"))?;
        let mut tag_bytes = [0u8; TAG_ENTRY_SIZE];
        self.dev.read_at(entry_offset, &mut tag_bytes)?;
        let tag = TagEntry::decode(&tag_bytes).map_err(|_| VentiError::Corrupt("tag"))?;
        if tag.blake3_tag != *score {
            return Err(VentiError::Corrupt("tag names another score"));
        }
        Ok((entry_offset, tag))
    }

    /// Remove `score`: clear its tag and drop its index entry.  The payload's
    /// bytes remain until GC purges them (13-06).
    pub fn remove(&mut self, score: &Score) -> Result<bool, VentiError> {
        let Some(entry_offset) = self.index.lookup(score) else {
            return Ok(false);
        };
        let zeros = [0u8; TAG_ENTRY_SIZE];
        self.dev.write_at(entry_offset, &zeros)?;
        self.dev.flush()?;
        self.index.remove(score);
        Ok(true)
    }

    /// Re-encode the block whose score is `score` at `level`: read the
    /// plaintext (validating the payload), compress it, write a new
    /// super-block, point the index at the new tag and clear the old one.
    ///
    /// The score is BLAKE3 over the plaintext and is not recomputed from the
    /// compressed bytes, so it does not move and no tree that names it is
    /// touched (D-26).  Under no codec the re-encode is a tag-preserving
    /// no-op.  The old tag is cleared only after the new one and the header
    /// are durable, so a crash leaves a readable entry either way.
    pub fn reencode(&mut self, score: &Score, level: CompressLevel) -> Result<Entry, GcError> {
        let existing = self.entry_of(score).ok_or(VentiError::NotFound)?;
        let algo_of = self.compressor.algo();
        if algo_of == CompressionAlgo::None {
            return Ok(existing);
        }
        let plaintext = self.get(score)?;
        let (algo, len) = match self.compressor.compress(&plaintext, level, &mut self.scratch) {
            Ok(len) if len < plaintext.len() => (algo_of as u8, len),
            _ => (COMPRESS_NONE, plaintext.len()),
        };
        if len > BLOCK_SIZE {
            return Err(VentiError::BlockTooLarge.into());
        }
        let (block, slot, offset, opened) = self.reserve(len)?;
        let payload_at = self
            .geometry
            .payload_addr(block, offset as u64)
            .ok_or(VentiError::Corrupt("payload address"))?;
        let data: &[u8] = if algo == COMPRESS_NONE { &plaintext } else { &self.scratch[..len] };
        self.dev.write_at(payload_at, data)?;
        self.dev.flush()?;
        let entry = TagEntry {
            blake3_tag: *score,
            offset: offset as u64,
            compressed_size: len as u64,
            original_size: plaintext.len() as u64,
            block_type: existing.tag.block_type,
            compression_algo: algo,
            _reserved: [0; 6],
        };
        let mut tag_bytes = [0u8; TAG_ENTRY_SIZE];
        entry.encode(&mut tag_bytes);
        let tag_at =
            self.geometry.tag_addr(block, slot as u8).ok_or(VentiError::Corrupt("tag address"))?;
        self.dev.write_at(tag_at, &tag_bytes)?;
        self.dev.flush()?;
        if opened {
            let mut next = self.header;
            next.next_block = block + 1;
            self.write_header_value(&next)?;
            self.header = next;
        }
        let next_used = offset + len as u32;
        let next_slots = slot + 1;
        self.open_super = if (next_used as usize) < BLOCK_SIZE && next_slots < TAGS_PER_SLAB as u32
        {
            Some(OpenSuper { block, used: next_used, slots: next_slots })
        } else {
            None
        };

        let old = self.index.remove(score).ok_or(VentiError::NotFound)?;
        if let Err(error) = self.index.insert(score, tag_at) {
            let _ = self.index.insert(score, old);
            return Err(VentiError::Index(error).into());
        }
        let zeros = [0u8; TAG_ENTRY_SIZE];
        self.dev.write_at(old, &zeros)?;
        self.dev.flush()?;
        Ok(Entry { entry_offset: tag_at, block, tag: entry })
    }

    /// Re-encode every live block of an arena the policy says is below its
    /// occupancy threshold, at the policy's target level, and return the old
    /// blocks the re-encode emptied (per arena) so the sweep's purge trims
    /// their ranges in the same pass.
    ///
    /// The plan is recorded in the report even under no codec (where the
    /// re-encode moves a tag and zero bytes) and under `PlanOnly` (which
    /// writes nothing), so a dry run names what it would rewrite (D-26).
    fn consolidate(
        &mut self,
        policy: &ConsolidationPolicy,
        mode: SweepMode,
        presences: &[ArenaPresence],
        referenced: &Referenced,
        report: &mut SweepReport,
    ) -> Result<BTreeMap<ArenaId, RoaringBitmap>, GcError> {
        let no_codec = self.compressor.algo() == CompressionAlgo::None;
        let mut freed: BTreeMap<ArenaId, RoaringBitmap> = BTreeMap::new();
        for measured in presences {
            let arena = measured.arena;
            if measured.blocks == 0 {
                continue;
            }
            let occupancy = (measured.live.len() * 100 / measured.blocks) as u8;
            let live: Vec<u32> =
                measured.live.iter().filter(|&local| referenced.contains(arena, local)).collect();
            let Some(plan) = policy.plan(arena, occupancy, &live) else {
                continue;
            };
            report.consolidation_planned += plan.blocks.len() as u64;
            if no_codec || mode == SweepMode::PlanOnly {
                continue;
            }
            let mut old_blocks = RoaringBitmap::new();
            for local in plan.blocks {
                let block = block_of(&self.geometry, arena, local)
                    .ok_or(VentiError::Corrupt("consolidated block"))?;
                let scores: Vec<Score> = self
                    .tags_in_block(block)?
                    .into_iter()
                    .filter(|tag| tag.blake3_tag != [0u8; 32])
                    .map(|tag| tag.blake3_tag)
                    .collect();
                for score in scores {
                    let old = self
                        .entry_of(&score)
                        .ok_or(VentiError::Corrupt("consolidated score"))?
                        .block;
                    if self.geometry.arena_of(old) == arena {
                        old_blocks.insert(self.geometry.local_block(old));
                    }
                    self.reencode(&score, plan.target)?;
                    report.reencoded_blocks += 1;
                }
            }
            for local in old_blocks.iter() {
                let block = block_of(&self.geometry, arena, local)
                    .ok_or(VentiError::Corrupt("consolidated block"))?;
                if self.tags_in_block(block)?.is_empty() {
                    freed.entry(arena).or_default().insert(local);
                }
            }
        }
        Ok(freed)
    }

    /// Run one mark-and-sweep pass: measure every arena the store has
    /// started, mark the surviving roots through `mark`, and in `Apply` purge
    /// `presence \ referenced` and trim each contiguous run.
    ///
    /// An incomplete mark (`MarkIncomplete`) returns before a single tag is
    /// cleared; `PlanOnly` returns the same plans with no write at all.  The
    /// mark is the caller's because only Fossil knows its block types and its
    /// directory format (D-25).
    pub fn sweep<F>(
        &mut self,
        roots: &[Score],
        mode: SweepMode,
        policy: Option<ConsolidationPolicy>,
        mark: F,
    ) -> Result<SweepReport, GcError>
    where
        F: FnOnce(&VentiStore<D, S>, &[Score]) -> Result<Referenced, GcError>,
    {
        let mut report = SweepReport::default();
        let mut presences = Vec::new();
        for arena in 0..self.touched_arenas() {
            let measured = presence(&*self, arena)?;
            report.arenas += 1;
            report.presence_blocks += measured.live.len();
            presences.push(measured);
        }
        let referenced = mark(&*self, roots)?;
        report.referenced_blocks = referenced.blocks();
        let freed = match policy {
            Some(policy) => {
                self.consolidate(&policy, mode, &presences, &referenced, &mut report)?
            }
            None => BTreeMap::new(),
        };
        let mut plans = Vec::with_capacity(presences.len());
        for measured in &presences {
            let mut plan = plan_purge(measured, &referenced);
            if let Some(freed) = freed.get(&measured.arena) {
                let mut grew = false;
                for local in freed.iter() {
                    grew |= plan.blocks.insert(local);
                }
                if grew {
                    plan.runs = runs_of(&plan.blocks);
                }
            }
            report.purged_blocks += plan.blocks.len();
            report.runs += plan.runs.len() as u64;
            plans.push(plan);
        }
        if mode == SweepMode::Apply {
            for plan in &plans {
                let (calls, bytes, unsupported) = self.apply_plan(plan)?;
                report.trim_calls += calls;
                report.trim_bytes += bytes;
                report.trim_unsupported += unsupported;
            }
        }
        report.plans = plans;
        Ok(report)
    }

    /// The arenas the store has opened a super-block in.
    fn touched_arenas(&self) -> u64 {
        match self.header.next_block {
            0 => 0,
            next => self.geometry.arena_of(next - 1) + 1,
        }
    }

    /// Clear one arena's purge: every tag in every purged block, its score out
    /// of the index, then one TRIM per contiguous run.  Every purged tag is
    /// decoded before the first clear, so a corrupt tag leaves the arena
    /// untouched (T-13-16).
    fn apply_plan(&mut self, plan: &PurgePlan) -> Result<(u64, u64, u64), GcError> {
        let geometry = self.geometry;
        let mut blocks = Vec::with_capacity(plan.blocks.len() as usize);
        for local in plan.blocks.iter() {
            let block = block_of(&geometry, plan.arena, local)
                .ok_or(VentiError::Corrupt("purged block"))?;
            self.tags_in_block(block)?;
            blocks.push(block);
        }
        for block in blocks {
            let at = geometry.tag_addr(block, 0).ok_or(VentiError::Corrupt("tag region"))?;
            let mut slab = [0u8; TAG_SLAB_SIZE];
            self.dev.read_at(at, &mut slab)?;
            {
                let mut table = TagTable::new(&mut slab)?;
                for slot in 0..TAGS_PER_SLAB as u8 {
                    if table.is_empty(slot)? {
                        continue;
                    }
                    let tag = table.entry(slot)?;
                    if tag.blake3_tag != [0u8; 32] {
                        self.index.remove(&tag.blake3_tag);
                    }
                    table.clear(slot)?;
                }
            }
            self.dev.write_at(at, &slab)?;
            self.dev.flush()?;
            if self.open_super.is_some_and(|open| open.block == block) {
                self.open_super = None;
            }
        }
        let mut calls = 0u64;
        let mut bytes = 0u64;
        let mut unsupported = 0u64;
        for run in &plan.runs {
            let block = block_of(&geometry, plan.arena, run.first)
                .ok_or(VentiError::Corrupt("trim run"))?;
            let offset = geometry
                .arena_start
                .checked_add(
                    block.checked_mul(BLOCK_SIZE as u64).ok_or(VentiError::Corrupt("trim run"))?,
                )
                .ok_or(VentiError::Corrupt("trim run"))?;
            let len = u64::from(run.len) * BLOCK_SIZE as u64;
            calls += 1;
            match self.dev.trim(offset, len) {
                Ok(()) => bytes += len,
                Err(DevError::Unsupported) => unsupported += 1,
                Err(error) => return Err(GcError::Venti(VentiError::Device(error))),
            }
        }
        Ok((calls, bytes, unsupported))
    }

    /// Store Fossil's filesystem root in the header.
    pub fn set_user_root(&mut self, root: &Score) -> Result<(), VentiError> {
        let mut next = self.header;
        next.user_root = Some(*root);
        self.write_header_value(&next)?;
        self.header = next;
        Ok(())
    }

    /// Store the snapshot table's root in the header.
    pub fn set_aux_root(&mut self, root: &Score) -> Result<(), VentiError> {
        let mut next = self.header;
        next.aux_root = Some(*root);
        self.write_header_value(&next)?;
        self.header = next;
        Ok(())
    }

    /// Fossil's filesystem root, if one was stored.
    pub fn user_root(&self) -> Option<Score> {
        self.header.user_root
    }

    /// The snapshot table's root, if one was stored.
    pub fn aux_root(&self) -> Option<Score> {
        self.header.aux_root
    }

    /// The store's geometry.
    pub fn geometry(&self) -> &Geometry {
        &self.geometry
    }

    /// The store's header.
    pub fn header(&self) -> &Header {
        &self.header
    }

    /// What the open found and built.
    pub fn report(&self) -> OpenReport {
        OpenReport {
            store_blocks: self.geometry.block_count,
            index: self.sizing.index.clone(),
            sizing: self.sizing.clone(),
            replay_blocks: self.replay_blocks,
            next_block: self.header.next_block,
        }
    }

    /// The device, for a test's corruption or inspection.
    pub fn into_device(self) -> D {
        self.dev
    }

    fn write_header_value(&mut self, header: &Header) -> Result<(), VentiError> {
        let mut bytes = [0u8; format::HEADER_SIZE];
        header.encode(&mut bytes);
        self.dev.write_at(0, &bytes)?;
        self.dev.flush()?;
        Ok(())
    }
}

/// The host and userland constructor: a store over a `BoxedStore` index.
#[cfg(feature = "heap")]
impl<D: BlockDevice> VentiStore<D, ds::tpht::store::BoxedStore<WORDS>> {
    /// Open a formatted device with a heap-backed index.
    pub fn open_heap(
        dev: D,
        options: OpenOptions,
    ) -> Result<(VentiStore<D, ds::tpht::store::BoxedStore<WORDS>>, OpenReport), VentiError> {
        VentiStore::open(dev, options)
    }
}
