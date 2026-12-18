#![forbid(unsafe_code)]

//! Disk-backed score index: a 4 KiB header plus 4 KiB hash buckets with
//! overflow chains and a bounded hot RAM cache.
//!
//! The header carries the geometry and the committed arena watermark.
//! Primary buckets are a power of two carved out of the device, leaving the
//! rest for overflow buckets allocated on demand.

use alloc::boxed::Box;
use alloc::vec;

use crypto::mac::blake3_hash;

use crate::blockdev::BlockDevice;
use crate::index::{IndexError, Insert, ScoreIndex};
use crate::score::{Score, head_fold};

/// The index header's size: one 4 KiB page at byte offset zero.
pub const INDEX_HEADER_SIZE: usize = 4096;
/// The magic that names this index format.
pub const INDEX_MAGIC: [u8; 8] = *b"R9VIDX01";
/// The format version.
pub const INDEX_VERSION: u32 = 1;
/// The bucket page size in bytes.
pub const BUCKET_BYTES: usize = 4096;
/// The number of bytes in a bucket header.
pub const BUCKET_HEADER_SIZE: usize = 16;
/// The number of bytes in one bucket entry.
pub const BUCKET_ENTRY_SIZE: usize = 48;
/// The number of entries one bucket holds.
pub const ENTRIES_PER_BUCKET: usize = 85;
/// An active entry flag.
pub const FLAG_ACTIVE: u32 = 1;
/// A tombstone entry flag.
pub const FLAG_TOMBSTONE: u32 = 2;
/// The RAM-cache charge per cached entry in bytes.
pub const CACHE_ENTRY_BYTES: u64 = 64;
/// The smallest RAM cache, in entries.
pub const MIN_CACHE_ENTRIES: usize = 64;

#[allow(clippy::assertions_on_constants, clippy::eq_op)]
const _: () = assert!(16 + 85 * 48 == 4096);
const _: () = assert!(BUCKET_HEADER_SIZE + ENTRIES_PER_BUCKET * BUCKET_ENTRY_SIZE == BUCKET_BYTES);

const O_MAGIC: usize = 0;
const O_VERSION: usize = 8;
const O_BUCKET_BYTES: usize = 12;
const O_STORE_BLOCK_COUNT: usize = 16;
const O_BUCKET_COUNT: usize = 24;
const O_OVERFLOW_START_BUCKET: usize = 32;
const O_TOTAL_BUCKETS: usize = 40;
const O_NEXT_OVERFLOW_BUCKET: usize = 48;
const O_INDEXED_NEXT_BLOCK: usize = 56;
const O_CHECKSUM: usize = INDEX_HEADER_SIZE - 32;

const B_O_COUNT: usize = 0;
const B_O_FLAGS: usize = 2;
const B_O_RESERVED: usize = 4;
const B_O_OVERFLOW: usize = 8;
const B_O_ENTRIES: usize = BUCKET_HEADER_SIZE;

const E_O_SCORE: usize = 0;
const E_O_ENTRY_OFFSET: usize = 32;
const E_O_FLAGS: usize = 40;
const E_O_RESERVED: usize = 44;

/// The fixed on-disk header of a disk-backed score index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskIndexHeader {
    /// `R9VIDX01`.
    pub magic: [u8; 8],
    /// Format version, 1.
    pub version: u32,
    /// Bucket bytes, 4096.
    pub bucket_bytes: u32,
    /// The store's data super-block count.
    pub store_block_count: u64,
    /// The number of primary hash buckets: a power of two.
    pub bucket_count: u64,
    /// The first overflow bucket: `1 + bucket_count`.
    pub overflow_start_bucket: u64,
    /// The index device's total 4 KiB buckets.
    pub total_buckets: u64,
    /// The next overflow bucket to allocate.
    pub next_overflow_bucket: u64,
    /// The highest contiguous arena super-block committed to the index.
    pub indexed_next_block: u64,
    /// BLAKE3 over bytes `0..4064`.
    pub checksum: [u8; 32],
}

impl DiskIndexHeader {
    /// Encode the 4 KiB header, checksum included, and update `self.checksum`.
    pub fn encode(&mut self, out: &mut [u8; INDEX_HEADER_SIZE]) {
        out.fill(0);
        out[O_MAGIC..O_MAGIC + 8].copy_from_slice(&INDEX_MAGIC);
        out[O_VERSION..O_VERSION + 4].copy_from_slice(&INDEX_VERSION.to_le_bytes());
        out[O_BUCKET_BYTES..O_BUCKET_BYTES + 4]
            .copy_from_slice(&(BUCKET_BYTES as u32).to_le_bytes());
        out[O_STORE_BLOCK_COUNT..O_STORE_BLOCK_COUNT + 8]
            .copy_from_slice(&self.store_block_count.to_le_bytes());
        out[O_BUCKET_COUNT..O_BUCKET_COUNT + 8].copy_from_slice(&self.bucket_count.to_le_bytes());
        out[O_OVERFLOW_START_BUCKET..O_OVERFLOW_START_BUCKET + 8]
            .copy_from_slice(&self.overflow_start_bucket.to_le_bytes());
        out[O_TOTAL_BUCKETS..O_TOTAL_BUCKETS + 8]
            .copy_from_slice(&self.total_buckets.to_le_bytes());
        out[O_NEXT_OVERFLOW_BUCKET..O_NEXT_OVERFLOW_BUCKET + 8]
            .copy_from_slice(&self.next_overflow_bucket.to_le_bytes());
        out[O_INDEXED_NEXT_BLOCK..O_INDEXED_NEXT_BLOCK + 8]
            .copy_from_slice(&self.indexed_next_block.to_le_bytes());
        let checksum = blake3_hash(&out[..O_CHECKSUM]);
        out[O_CHECKSUM..O_CHECKSUM + 32].copy_from_slice(&checksum);
        self.checksum = checksum;
        self.magic = INDEX_MAGIC;
        self.version = INDEX_VERSION;
        self.bucket_bytes = BUCKET_BYTES as u32;
    }

    /// Decode and validate a 4 KiB header against `device_size`.
    pub fn decode(
        bytes: &[u8; INDEX_HEADER_SIZE],
        device_size: u64,
    ) -> Result<DiskIndexHeader, IndexError> {
        if bytes[O_MAGIC..O_MAGIC + 8] != INDEX_MAGIC {
            return Err(IndexError::BadFormat("disk index magic"));
        }
        let version = u32_le(&bytes[O_VERSION..O_VERSION + 4]);
        if version != INDEX_VERSION {
            return Err(IndexError::BadFormat("disk index version"));
        }
        let bucket_bytes = u32_le(&bytes[O_BUCKET_BYTES..O_BUCKET_BYTES + 4]);
        if bucket_bytes != BUCKET_BYTES as u32 {
            return Err(IndexError::BadFormat("disk index bucket size"));
        }
        let mut stored = [0u8; 32];
        stored.copy_from_slice(&bytes[O_CHECKSUM..O_CHECKSUM + 32]);
        if blake3_hash(&bytes[..O_CHECKSUM]) != stored {
            return Err(IndexError::BadFormat("disk index checksum"));
        }
        let header = DiskIndexHeader {
            magic: INDEX_MAGIC,
            version,
            bucket_bytes,
            store_block_count: u64_le(&bytes[O_STORE_BLOCK_COUNT..O_STORE_BLOCK_COUNT + 8]),
            bucket_count: u64_le(&bytes[O_BUCKET_COUNT..O_BUCKET_COUNT + 8]),
            overflow_start_bucket: u64_le(
                &bytes[O_OVERFLOW_START_BUCKET..O_OVERFLOW_START_BUCKET + 8],
            ),
            total_buckets: u64_le(&bytes[O_TOTAL_BUCKETS..O_TOTAL_BUCKETS + 8]),
            next_overflow_bucket: u64_le(
                &bytes[O_NEXT_OVERFLOW_BUCKET..O_NEXT_OVERFLOW_BUCKET + 8],
            ),
            indexed_next_block: u64_le(&bytes[O_INDEXED_NEXT_BLOCK..O_INDEXED_NEXT_BLOCK + 8]),
            checksum: stored,
        };
        header.validate(device_size)?;
        Ok(header)
    }

    /// Validate magic/version/fields/geometry against the device.
    pub fn validate(&self, device_size: u64) -> Result<(), IndexError> {
        if self.magic != INDEX_MAGIC {
            return Err(IndexError::BadFormat("disk index magic"));
        }
        if self.version != INDEX_VERSION {
            return Err(IndexError::BadFormat("disk index version"));
        }
        if self.bucket_bytes != BUCKET_BYTES as u32 {
            return Err(IndexError::BadFormat("disk index bucket size"));
        }
        if !device_size.is_multiple_of(BUCKET_BYTES as u64) {
            return Err(IndexError::BadFormat("disk index device size"));
        }
        let total_buckets = device_size / BUCKET_BYTES as u64;
        if self.total_buckets != total_buckets {
            return Err(IndexError::BadFormat("disk index total buckets"));
        }
        let expected = bucket_count_for(total_buckets)?;
        if self.bucket_count != expected {
            return Err(IndexError::BadFormat("disk index bucket count"));
        }
        let overflow_start =
            self.bucket_count.checked_add(1).ok_or(IndexError::BadFormat("overflow start"))?;
        if self.overflow_start_bucket != overflow_start || overflow_start > total_buckets {
            return Err(IndexError::BadFormat("disk index overflow start"));
        }
        if self.next_overflow_bucket < overflow_start || self.next_overflow_bucket > total_buckets {
            return Err(IndexError::BadFormat("disk index next overflow"));
        }
        if self.indexed_next_block > self.store_block_count {
            return Err(IndexError::BadFormat("disk index watermark"));
        }
        Ok(())
    }
}

fn u32_le(bytes: &[u8]) -> u32 {
    let mut array = [0u8; 4];
    array.copy_from_slice(bytes);
    u32::from_le_bytes(array)
}

fn u64_le(bytes: &[u8]) -> u64 {
    let mut array = [0u8; 8];
    array.copy_from_slice(bytes);
    u64::from_le_bytes(array)
}

/// The disk index's derived sizing plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskIndexPlan {
    /// Bucket bytes: 4096.
    pub bucket_bytes: u32,
    /// The store's data super-block count.
    pub store_block_count: u64,
    /// The index device's total 4 KiB buckets.
    pub total_buckets: u64,
    /// The primary hash buckets: a power of two.
    pub bucket_count: u64,
    /// The first overflow bucket.
    pub overflow_start_bucket: u64,
    /// Overflow buckets available beyond the primaries.
    pub overflow_buckets: u64,
    /// Entry capacity of the primary buckets.
    pub primary_capacity_entries: u64,
    /// Entry capacity of the overflow buckets.
    pub overflow_capacity_entries: u64,
    /// Total entry capacity of the device.
    pub total_capacity_entries: u64,
    /// The bounded hot RAM cache's entry count.
    pub cache_entries: usize,
    /// The RAM cache's charged bytes.
    pub cache_bytes: u64,
}

/// A snapshot of a disk index's counters and geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DiskIndexStats {
    /// The RAM cache's fixed capacity in entries.
    pub cache_capacity: usize,
    /// The RAM cache's current entry count.
    pub cache_used: usize,
    /// The RAM cache's charged bytes.
    pub cache_bytes: u64,
    /// Lookups answered from the RAM cache.
    pub cache_hits: u64,
    /// Lookups that missed the RAM cache.
    pub cache_misses: u64,
    /// Cached entries displaced by new inserts.
    pub cache_evictions: u64,
    /// Primary hash buckets.
    pub buckets: u64,
    /// Total 4 KiB buckets on the index device.
    pub total_buckets: u64,
    /// Overflow buckets available beyond the primaries.
    pub overflow_buckets: u64,
    /// Overflow buckets allocated so far.
    pub overflow_allocated: u64,
    /// Entry capacity of the overflow buckets.
    pub overflow_capacity_entries: u64,
}

/// The bounded RAM-cache entry count for `ram_budget_bytes`.
pub fn cache_entries_for_budget(ram_budget_bytes: u64) -> usize {
    let entries = (ram_budget_bytes / CACHE_ENTRY_BYTES).max(MIN_CACHE_ENTRIES as u64);
    usize::try_from(entries).unwrap_or(usize::MAX)
}

fn prev_pow2(value: u64) -> u64 {
    if value == 0 { 0 } else { 1u64 << (63 - value.leading_zeros()) }
}

fn bucket_count_for(total_buckets: u64) -> Result<u64, IndexError> {
    let target = ((total_buckets as u128 * 3) / 4) as u64;
    let bucket_count = prev_pow2(target);
    if bucket_count == 0 {
        return Err(IndexError::BadFormat("disk index device too small"));
    }
    let overflow_start =
        bucket_count.checked_add(1).ok_or(IndexError::BadFormat("bucket count"))?;
    if overflow_start > total_buckets {
        return Err(IndexError::BadFormat("disk index device too small"));
    }
    Ok(bucket_count)
}

fn plan_with_cache(header: &DiskIndexHeader, cache_entries: usize) -> DiskIndexPlan {
    let overflow_buckets = header.total_buckets.saturating_sub(header.overflow_start_bucket);
    let per = ENTRIES_PER_BUCKET as u64;
    let primary_capacity_entries = header.bucket_count.saturating_mul(per);
    let overflow_capacity_entries = overflow_buckets.saturating_mul(per);
    DiskIndexPlan {
        bucket_bytes: BUCKET_BYTES as u32,
        store_block_count: header.store_block_count,
        total_buckets: header.total_buckets,
        bucket_count: header.bucket_count,
        overflow_start_bucket: header.overflow_start_bucket,
        overflow_buckets,
        primary_capacity_entries,
        overflow_capacity_entries,
        total_capacity_entries: primary_capacity_entries.saturating_add(overflow_capacity_entries),
        cache_entries,
        cache_bytes: (cache_entries as u64).saturating_mul(CACHE_ENTRY_BYTES),
    }
}

/// Derive the disk index plan for a `device_size`-byte index device, a
/// `store_block_count`-block store and a `ram_budget_bytes` RAM budget.
pub fn plan_disk_index(
    device_size: u64,
    store_block_count: u64,
    ram_budget_bytes: u64,
) -> Result<DiskIndexPlan, IndexError> {
    if !device_size.is_multiple_of(BUCKET_BYTES as u64) {
        return Err(IndexError::BadFormat("disk index device size"));
    }
    let total_buckets = device_size / BUCKET_BYTES as u64;
    let bucket_count = bucket_count_for(total_buckets)?;
    let overflow_start_bucket = bucket_count + 1;
    let header = DiskIndexHeader {
        magic: INDEX_MAGIC,
        version: INDEX_VERSION,
        bucket_bytes: BUCKET_BYTES as u32,
        store_block_count,
        bucket_count,
        overflow_start_bucket,
        total_buckets,
        next_overflow_bucket: overflow_start_bucket,
        indexed_next_block: 0,
        checksum: [0; 32],
    };
    Ok(plan_with_cache(&header, cache_entries_for_budget(ram_budget_bytes)))
}

/// Format `dev` as a `R9VIDX01` index device for a `store_block_count` store.
pub fn format_index<D: BlockDevice>(
    dev: &mut D,
    store_block_count: u64,
) -> Result<DiskIndexHeader, IndexError> {
    let plan = plan_disk_index(dev.size(), store_block_count, 0)?;
    let mut header = DiskIndexHeader {
        magic: INDEX_MAGIC,
        version: INDEX_VERSION,
        bucket_bytes: BUCKET_BYTES as u32,
        store_block_count,
        bucket_count: plan.bucket_count,
        overflow_start_bucket: plan.overflow_start_bucket,
        total_buckets: plan.total_buckets,
        next_overflow_bucket: plan.overflow_start_bucket,
        indexed_next_block: 0,
        checksum: [0; 32],
    };
    let mut bytes = [0u8; INDEX_HEADER_SIZE];
    header.encode(&mut bytes);
    dev.write_at(0, &bytes)?;
    dev.flush()?;
    Ok(header)
}

#[derive(Clone, Copy)]
struct BucketEntry {
    score: Score,
    entry_offset: u64,
    flags: u32,
    reserved: u32,
}

impl BucketEntry {
    const EMPTY: BucketEntry =
        BucketEntry { score: [0; 32], entry_offset: 0, flags: 0, reserved: 0 };

    fn active(score: &Score, entry_offset: u64) -> BucketEntry {
        BucketEntry { score: *score, entry_offset, flags: FLAG_ACTIVE, reserved: 0 }
    }
}

struct Bucket {
    count: u16,
    flags: u16,
    overflow_bucket: u64,
    entries: [BucketEntry; ENTRIES_PER_BUCKET],
}

impl Bucket {
    fn empty() -> Bucket {
        Bucket {
            count: 0,
            flags: 0,
            overflow_bucket: 0,
            entries: [BucketEntry::EMPTY; ENTRIES_PER_BUCKET],
        }
    }

    fn encode(&self, out: &mut [u8; BUCKET_BYTES]) {
        out.fill(0);
        out[B_O_COUNT..B_O_COUNT + 2].copy_from_slice(&self.count.to_le_bytes());
        out[B_O_FLAGS..B_O_FLAGS + 2].copy_from_slice(&self.flags.to_le_bytes());
        let reserved = 0u32;
        out[B_O_RESERVED..B_O_RESERVED + 4].copy_from_slice(&reserved.to_le_bytes());
        out[B_O_OVERFLOW..B_O_OVERFLOW + 8].copy_from_slice(&self.overflow_bucket.to_le_bytes());
        for (index, entry) in self.entries.iter().take(self.count as usize).enumerate() {
            let at = B_O_ENTRIES + index * BUCKET_ENTRY_SIZE;
            out[at + E_O_SCORE..at + E_O_SCORE + 32].copy_from_slice(&entry.score);
            out[at + E_O_ENTRY_OFFSET..at + E_O_ENTRY_OFFSET + 8]
                .copy_from_slice(&entry.entry_offset.to_le_bytes());
            out[at + E_O_FLAGS..at + E_O_FLAGS + 4].copy_from_slice(&entry.flags.to_le_bytes());
            out[at + E_O_RESERVED..at + E_O_RESERVED + 4]
                .copy_from_slice(&entry.reserved.to_le_bytes());
        }
    }

    fn decode(bytes: &[u8; BUCKET_BYTES]) -> Result<Bucket, IndexError> {
        let count = u16::from_le_bytes([bytes[B_O_COUNT], bytes[B_O_COUNT + 1]]);
        if count as usize > ENTRIES_PER_BUCKET {
            return Err(IndexError::BadFormat("bucket count"));
        }
        let flags = u16::from_le_bytes([bytes[B_O_FLAGS], bytes[B_O_FLAGS + 1]]);
        let overflow_bucket = u64_le(&bytes[B_O_OVERFLOW..B_O_OVERFLOW + 8]);
        let mut entries = [BucketEntry::EMPTY; ENTRIES_PER_BUCKET];
        for (index, entry) in entries.iter_mut().enumerate().take(count as usize) {
            let at = B_O_ENTRIES + index * BUCKET_ENTRY_SIZE;
            let mut score = [0u8; 32];
            score.copy_from_slice(&bytes[at + E_O_SCORE..at + E_O_SCORE + 32]);
            *entry = BucketEntry {
                score,
                entry_offset: u64_le(&bytes[at + E_O_ENTRY_OFFSET..at + E_O_ENTRY_OFFSET + 8]),
                flags: u32_le(&bytes[at + E_O_FLAGS..at + E_O_FLAGS + 4]),
                reserved: u32_le(&bytes[at + E_O_RESERVED..at + E_O_RESERVED + 4]),
            };
        }
        Ok(Bucket { count, flags, overflow_bucket, entries })
    }
}

#[derive(Clone, Copy)]
struct CacheEntry {
    score: Score,
    entry_offset: u64,
}

/// A disk-backed score index over one `BlockDevice`.
pub struct DiskIndex<D: BlockDevice> {
    dev: D,
    header: DiskIndexHeader,
    cache: Box<[Option<CacheEntry>]>,
    cache_next: usize,
    cache_hits: u64,
    cache_misses: u64,
    cache_evictions: u64,
}

impl<D: BlockDevice> DiskIndex<D> {
    /// Open a formatted index device with a RAM cache bounded by `ram_budget_bytes`.
    pub fn open(dev: D, ram_budget_bytes: u64) -> Result<DiskIndex<D>, IndexError> {
        let mut bytes = [0u8; INDEX_HEADER_SIZE];
        dev.read_at(0, &mut bytes)?;
        let header = DiskIndexHeader::decode(&bytes, dev.size())?;
        let cache_entries = cache_entries_for_budget(ram_budget_bytes);
        let cache = vec![None; cache_entries];
        Ok(DiskIndex {
            dev,
            header,
            cache: cache.into_boxed_slice(),
            cache_next: 0,
            cache_hits: 0,
            cache_misses: 0,
            cache_evictions: 0,
        })
    }

    /// The on-disk header.
    pub fn header(&self) -> &DiskIndexHeader {
        &self.header
    }

    /// The derived disk-index plan for this device and cache.
    pub fn plan(&self) -> DiskIndexPlan {
        plan_with_cache(&self.header, self.cache.len())
    }

    /// The store's data super-block count recorded in the header.
    pub fn store_block_count(&self) -> u64 {
        self.header.store_block_count
    }

    /// The primary hash-bucket count.
    pub fn bucket_count(&self) -> u64 {
        self.header.bucket_count
    }

    /// The index device's total 4 KiB buckets.
    pub fn total_buckets(&self) -> u64 {
        self.header.total_buckets
    }

    /// Overflow buckets allocated so far.
    pub fn overflow_allocated(&self) -> u64 {
        self.header.next_overflow_bucket.saturating_sub(self.header.overflow_start_bucket)
    }

    /// The RAM cache's fixed capacity in entries.
    pub fn cache_capacity(&self) -> usize {
        self.cache.len()
    }

    /// The RAM cache's current entry count.
    pub fn cache_len(&self) -> usize {
        self.cache.iter().filter(|slot| slot.is_some()).count()
    }

    /// Lookups answered from the RAM cache.
    pub fn cache_hits(&self) -> u64 {
        self.cache_hits
    }

    /// Lookups that missed the RAM cache.
    pub fn cache_misses(&self) -> u64 {
        self.cache_misses
    }

    /// Cached entries displaced by new inserts.
    pub fn cache_evictions(&self) -> u64 {
        self.cache_evictions
    }

    /// A snapshot of this index's counters and geometry.
    pub fn stats(&self) -> DiskIndexStats {
        let plan = self.plan();
        DiskIndexStats {
            cache_capacity: self.cache.len(),
            cache_used: self.cache_len(),
            cache_bytes: plan.cache_bytes,
            cache_hits: self.cache_hits,
            cache_misses: self.cache_misses,
            cache_evictions: self.cache_evictions,
            buckets: plan.bucket_count,
            total_buckets: plan.total_buckets,
            overflow_buckets: plan.overflow_buckets,
            overflow_allocated: self.overflow_allocated(),
            overflow_capacity_entries: plan.overflow_capacity_entries,
        }
    }

    fn primary_bucket(&self, score: &Score) -> u64 {
        let mask = self.header.bucket_count - 1;
        1 + (head_fold(score) & mask)
    }

    fn cache_lookup(&self, score: &Score) -> Option<u64> {
        for slot in self.cache.iter() {
            if let Some(entry) = slot
                && entry.score == *score
            {
                return Some(entry.entry_offset);
            }
        }
        None
    }

    fn cache_insert(&mut self, score: &Score, entry_offset: u64) {
        for slot in self.cache.iter_mut() {
            if let Some(entry) = slot
                && entry.score == *score
            {
                entry.entry_offset = entry_offset;
                return;
            }
        }
        if self.cache.is_empty() {
            return;
        }
        let at = self.cache_next % self.cache.len();
        if self.cache[at].is_some() {
            self.cache_evictions += 1;
        }
        self.cache[at] = Some(CacheEntry { score: *score, entry_offset });
        self.cache_next = (at + 1) % self.cache.len();
    }

    fn cache_remove(&mut self, score: &Score) {
        for slot in self.cache.iter_mut() {
            if let Some(entry) = slot
                && entry.score == *score
            {
                *slot = None;
            }
        }
    }

    fn read_bucket(&self, bucket_index: u64) -> Result<Bucket, IndexError> {
        if bucket_index == 0 || bucket_index >= self.header.total_buckets {
            return Err(IndexError::BadFormat("bucket index"));
        }
        let offset = bucket_index
            .checked_mul(BUCKET_BYTES as u64)
            .ok_or(IndexError::BadFormat("bucket offset"))?;
        let mut bytes = [0u8; BUCKET_BYTES];
        self.dev.read_at(offset, &mut bytes)?;
        Bucket::decode(&bytes)
    }

    fn write_bucket(&mut self, bucket_index: u64, bucket: &Bucket) -> Result<(), IndexError> {
        if bucket_index == 0 || bucket_index >= self.header.total_buckets {
            return Err(IndexError::BadFormat("bucket index"));
        }
        let offset = bucket_index
            .checked_mul(BUCKET_BYTES as u64)
            .ok_or(IndexError::BadFormat("bucket offset"))?;
        let mut bytes = [0u8; BUCKET_BYTES];
        bucket.encode(&mut bytes);
        self.dev.write_at(offset, &bytes)?;
        self.dev.flush()?;
        Ok(())
    }

    fn write_header(&mut self) -> Result<(), IndexError> {
        let mut bytes = [0u8; INDEX_HEADER_SIZE];
        self.header.encode(&mut bytes);
        self.dev.write_at(0, &bytes)?;
        self.dev.flush()?;
        Ok(())
    }

    fn next_overflow_hint(&self, bucket: &Bucket) -> Result<Option<u64>, IndexError> {
        if bucket.overflow_bucket == 0 {
            return Ok(None);
        }
        if bucket.overflow_bucket < self.header.overflow_start_bucket
            || bucket.overflow_bucket >= self.header.total_buckets
        {
            return Err(IndexError::BadFormat("overflow bucket"));
        }
        Ok(Some(bucket.overflow_bucket))
    }
}

impl<D: BlockDevice> ScoreIndex for DiskIndex<D> {
    fn lookup(&mut self, score: &Score) -> Result<Option<u64>, IndexError> {
        if let Some(entry_offset) = self.cache_lookup(score) {
            self.cache_hits += 1;
            return Ok(Some(entry_offset));
        }
        self.cache_misses += 1;
        let mut current = self.primary_bucket(score);
        let mut hops = 0u64;
        loop {
            hops += 1;
            if hops > self.header.total_buckets {
                return Err(IndexError::BadFormat("bucket chain"));
            }
            let bucket = self.read_bucket(current)?;
            for entry in bucket.entries.iter().take(bucket.count as usize) {
                if entry.flags == FLAG_ACTIVE && entry.score == *score {
                    let entry_offset = entry.entry_offset;
                    self.cache_insert(score, entry_offset);
                    return Ok(Some(entry_offset));
                }
            }
            match self.next_overflow_hint(&bucket)? {
                Some(next) => current = next,
                None => return Ok(None),
            }
        }
    }

    fn insert(&mut self, score: &Score, entry_offset: u64) -> Result<Insert, IndexError> {
        let primary = self.primary_bucket(score);
        let mut current = primary;
        let mut candidate: Option<(u64, usize)> = None;
        let mut hops = 0u64;
        loop {
            hops += 1;
            if hops > self.header.total_buckets {
                return Err(IndexError::BadFormat("bucket chain"));
            }
            let bucket = self.read_bucket(current)?;
            for (index, entry) in bucket.entries.iter().take(bucket.count as usize).enumerate() {
                if entry.flags == FLAG_ACTIVE {
                    if entry.score == *score {
                        let existing = entry.entry_offset;
                        self.cache_insert(score, existing);
                        return Ok(Insert::AlreadyPresent(existing));
                    }
                } else if candidate.is_none() {
                    candidate = Some((current, index));
                }
            }
            if candidate.is_none() && (bucket.count as usize) < ENTRIES_PER_BUCKET {
                candidate = Some((current, bucket.count as usize));
            }
            match self.next_overflow_hint(&bucket)? {
                Some(next) => current = next,
                None => break,
            }
        }

        if let Some((bucket_index, slot)) = candidate {
            let mut bucket = self.read_bucket(bucket_index)?;
            bucket.entries[slot] = BucketEntry::active(score, entry_offset);
            if slot >= bucket.count as usize {
                bucket.count += 1;
            }
            self.write_bucket(bucket_index, &bucket)?;
        } else {
            let new_bucket_index = self.header.next_overflow_bucket;
            if new_bucket_index >= self.header.total_buckets {
                return Err(IndexError::IndexFull);
            }
            self.header.next_overflow_bucket = new_bucket_index + 1;
            let mut new_bucket = Bucket::empty();
            new_bucket.entries[0] = BucketEntry::active(score, entry_offset);
            new_bucket.count = 1;
            self.write_bucket(new_bucket_index, &new_bucket)?;
            let mut tail = self.read_bucket(current)?;
            tail.overflow_bucket = new_bucket_index;
            self.write_bucket(current, &tail)?;
            self.write_header()?;
        }
        self.cache_insert(score, entry_offset);
        Ok(Insert::Inserted)
    }

    fn remove(&mut self, score: &Score) -> Result<bool, IndexError> {
        self.cache_remove(score);
        let mut current = self.primary_bucket(score);
        let mut hops = 0u64;
        loop {
            hops += 1;
            if hops > self.header.total_buckets {
                return Err(IndexError::BadFormat("bucket chain"));
            }
            let mut bucket = self.read_bucket(current)?;
            for entry in bucket.entries.iter_mut().take(bucket.count as usize) {
                if entry.flags == FLAG_ACTIVE && entry.score == *score {
                    entry.flags = FLAG_TOMBSTONE;
                    entry.entry_offset = 0;
                    entry.reserved = 0;
                    self.write_bucket(current, &bucket)?;
                    return Ok(true);
                }
            }
            match self.next_overflow_hint(&bucket)? {
                Some(next) => current = next,
                None => return Ok(false),
            }
        }
    }

    fn flush(&mut self) -> Result<(), IndexError> {
        self.write_header()
    }

    fn indexed_next_block(&self) -> Option<u64> {
        Some(self.header.indexed_next_block)
    }

    fn set_indexed_next_block(&mut self, next_block: u64) -> Result<(), IndexError> {
        if next_block > self.header.store_block_count {
            return Err(IndexError::BadFormat("indexed next block past store"));
        }
        self.header.indexed_next_block = next_block;
        Ok(())
    }

    fn disk_stats(&self) -> Option<DiskIndexStats> {
        Some(self.stats())
    }
}
