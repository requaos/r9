# Wave 1 (`S1A`): Disk-Backed Venti Score Index (`venti/` ONLY — `STOR-10` / D-11)

* **Worktree / Branch:** `../wt-stor-10` / `feat/stor-10-disk-index` (from `main`)
* **Exclusive Scope:** `venti/src/*`, `venti/tests/disk_index.rs`
* **Parallelism:** Runs 100% in parallel with `S1B`, `S1C`, and Venus GL bringup.

## Hard Rules
- Edit ONLY files inside `venti/`. Do NOT touch `fossil/`, `port/`, `aarch64/`, `x86_64/`, `sys/`, or `gates/`.
- `#![forbid(unsafe_code)]`. Zero `unsafe`.
- Keep ALL existing `venti` APIs (`VentiTphtIndex<S>`, `VentiStore::open`, `SizingPlan::for_store`) and existing 74+ tests 100% backwards-compatible and green!
- Every bucket index, offset, and count is `u64` (`STOR-08`).
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~35k Tokens)
1. `venti/src/lib.rs`
2. `venti/src/index.rs`
3. `venti/src/format.rs`
4. `venti/src/plan.rs`
5. `venti/src/store.rs`
6. `venti/src/blockdev.rs`

---

## Tasks (RED -> Implement -> 2x GREEN)

### Task 1: Abstract `ScoreIndex` Trait (`venti/src/index.rs`)
Define a clean safe trait implemented by both the existing RAM index and the new disk-backed index:
```rust
pub trait ScoreIndex {
    fn lookup(&mut self, score: &Score) -> Result<Option<u64>, IndexError>;
    fn insert(&mut self, score: &Score, entry_offset: u64) -> Result<Insert, IndexError>;
    fn remove(&mut self, score: &Score) -> Result<bool, IndexError>;
    fn flush(&mut self) -> Result<(), IndexError> { Ok(()) }
    fn indexed_next_block(&self) -> Option<u64> { None }
    fn set_indexed_next_block(&mut self, _next_block: u64) -> Result<(), IndexError> { Ok(()) }
}
```
Implement `ScoreIndex` for `VentiTphtIndex<S>` (zero behavior change for existing callers). Add `IndexError::Device(DevError)` / `IndexError::BadFormat(&'static str)` variants as needed.

### Task 2: On-Disk `R9VIDX01` Format & `DiskIndex<I>` (`venti/src/disk_index.rs`)
1. **Header (4 KiB at byte 0, little-endian, BLAKE3-checksummed over `0..4064`):**
   - `magic: [u8; 8]` = `*b"R9VIDX01"`
   - `version: u32` = `1`
   - `bucket_bytes: u32` = `4096`
   - `store_block_count: u64`
   - `bucket_count: u64` (power of two; e.g. 75% of device buckets rounded down to power of two, leaving >= 25% for overflow buckets)
   - `overflow_start_bucket: u64` (`1 + bucket_count`)
   - `total_buckets: u64` (`device_size / 4096`)
   - `next_overflow_bucket: u64` (starts at `overflow_start_bucket`)
   - `indexed_next_block: u64` (watermark of highest contiguous arena super-block committed to disk index)
   - `checksum: [u8; 32]` at bytes `4064..4096`
2. **4 KiB Hash Buckets (bucket `b` sits at byte offset `b * 4096`):**
   - 16B header: `count: u16`, `flags: u16`, `reserved: u32`, `overflow_bucket: u64` (`0` = end of chain).
   - Up to **85 entries × 48B** = `4,080` bytes: `score: [u8; 32]`, `entry_offset: u64`, `flags: u32` (`1 = ACTIVE`, `2 = TOMBSTONE`), `reserved: u32`.
   - Enforce `16 + 85 * 48 == 4096` with a `const _: () = assert!(...)`.
3. **Bounded Hot RAM Cache inside `DiskIndex<I>`:**
   - Fixed-capacity map/ring cache (e.g. `cache_entries: usize` strictly derived from `ram_budget_bytes / 64`, floor `64` entries for unit tests, **zero unbounded `Vec`/`BTreeMap` growth**).
   - **Lookup(`score`):**
     1. Check hot RAM cache; if hit, return `Ok(Some(offset))` with 0 disk I/O.
     2. Compute `primary = 1 + (head_fold(score) & (bucket_count - 1))`. Walk bucket chain (`primary` -> `overflow_bucket`) reading 4 KiB per hop; match exact 32-byte `score` where `flags == ACTIVE`.
     3. On match, insert into hot RAM cache (evicting one victim entry if at cap — NEVER `IndexFull`!) and return `Ok(Some(offset))`.
   - **Insert(`score`, `entry_offset`):**
     1. Walk bucket chain; if an `ACTIVE` exact `score` match exists, return `Ok(Insert::AlreadyPresent(existing))`.
     2. Write into the first `TOMBSTONE` slot or free slot (`count < 85`) in the chain; if every bucket in the chain is full, allocate `next_overflow_bucket` (returning `IndexError::IndexFull` ONLY when the disk index device itself is out of buckets!), link `overflow_bucket`, write the new bucket, flush, and update RAM cache (evicting if full).
   - **Remove(`score`):**
     1. Remove from RAM cache.
     2. Walk bucket chain; if `ACTIVE` match found, mark `TOMBSTONE` (or swap with last active entry), write bucket back, return `Ok(true)`.
   - **`format_index(dev, store_block_count)`** and **`DiskIndex::open(dev, ram_budget_bytes)`**: validate header magic/version/checksum/geometry cleanly.

### Task 3: Integrate `ScoreIndex` into `VentiStore` & `SizingPlan` (`venti/src/{store,plan}.rs`)
1. Generalize `VentiStore` (or add `VentiStoreWithIndex<D, I: ScoreIndex>` / default type parameter `I = VentiTphtIndex<BoxedStore<WORDS>>` so existing `VentiStore<D, S>` calls compile unchanged!).
2. Add `VentiStore::open_with_index(dev, index, options)`:
   - Reads `start_block = index.indexed_next_block().unwrap_or(0).min(header.next_block)`.
   - Replays ONLY `start_block..header.next_block` tag slabs (fast crash-tail recovery!), setting `replay_blocks = header.next_block - start_block`.
   - Advances `index.set_indexed_next_block(header.next_block)` and calls `index.flush()` after replay and on `flush()`/`commit`.
3. Update `SizingPlan::mount_report()` (or add `mount_report_with_disk_index`) to report disk-index buckets, overflow capacity, and bounded RAM cache size.

---

## RED-First Tests & Verification (`venti/tests/disk_index.rs`)
Write failing tests FIRST, then implement:
1. `disk_index_exceeds_ram_cache_without_index_full`: 64-entry RAM cache, insert **2,048 unique blocks** (> 32× RAM cap), verify 0 `IndexFull`, 100% dedup on re-put, bit-exact `get` of evicted and hot blocks, and RAM cache entry count `<= 64`.
2. `disk_index_overflow_chain_and_gc_reuse`: force hash collisions into a single bucket past 85 entries (triggering overflow chaining), remove half via GC, re-insert new scores verifying tombstone reuse and zero orphaned blocks.
3. `disk_index_fast_tail_replay_after_crash`: write 20 blocks, flush index watermark, write 5 more blocks without flushing index watermark, reopen store, assert `report.replay_blocks == 5` (not 25!) and all 25 blocks read back bit-exact.
4. `disk_index_64bit_entry_offsets`: round-trip `entry_offset > (1u64 << 33)` and `store_block_count` for a 300 TiB geometry.

Run TWICE consecutively:
```sh
cargo test -p venti
cargo test -p venti
cargo xtask check
cargo xtask clippy
```
Commit cleanly on `feat/stor-10-disk-index`.
