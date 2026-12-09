# Phase M.4: Revoke-Free `Treclaim(LIVE_SWAP)`, Widened 64-Byte `FidEntry` & Atomic Two-Phase `ClientSet::swap_client`

* **Series:** ADR-008 (Rev 2) Live Migration & Mesh Cluster Verification — Phase M.4 of M.8
* **Date:** 2026-12-08
* **Status:** Ready for Implementation (`RED` $\to$ Implement $\to$ `2x GREEN`)
* **Depends On:**
  * **Phase M.2:** `port/src/migration_wire.rs` (`TreclaimBatchHdr`, `ReclaimSwapEntry`, `RreclaimBatchHdr`, `ReclaimSwapResult`)
  * Existing `ds/src/slab.rs` (64B Boehm seqlock sharded generational slab, `CORR-03`), `ds/src/tpht/` (`FlattenedTphtShard` + `ClockNibble`), `port/src/fid.rs`, `port/src/exportfs.rs`, and `crypto/` (`Keyed BLAKE3`, `ScrubBytes`)
* **Unlocks:**
  * **Phase M.5:** Single-RTT `Fgrp` cutover in `migd` with **0 `Tlease_revoke` storms** on `fossil01` and **0 RPCs** on `venti01..03`
  * **Phase M.6:** Stationary remote `#G` compute handle handoff (`r9-infer` Stage 2 `/n/node2/dev/gpu` migration)
  * **Phase M.7:** Seamless `user/r9sl` host `9P2000.aead` handle transfer backing Linux guest `v9fs` mounts
* **Governed By:** v3.0 Agentic Developer Rules (Closed syscall table, `#![no_std]` + `#![forbid(unsafe_code)]` in `port/`, `ds/`, and `crypto/`, zero new `unsafe` blocks, symmetric `x86_64` + `aarch64` behavior, **owner diff review required on `port/src/{fid.rs,lease.rs,reclaim_batch.rs,exportfs.rs}`**)

---

## 1. Architectural Problem Statement & Rev 2 Alignment

When a running process (or `user/r9sl` microVM) migrates from `cpu01` (`src_client_id`, `src_node_id`) to `cpu02` (`dst_client_id`, `dst_node_id`), its open file descriptor table (`Fgrp`) holds active handles to remote `9P2000.aead` servers (`fossil01`, remote `#G` nodes, `/srv` pipes).

If `cpu02` naively re-walked and re-opened those paths while `cpu01` clunked them:
1. **Cluster-Wide `Tlease_revoke` Storms:** Re-opening an `ExclusiveWrite` (or upgrading a `SharedRead`) file on `fossil01` under a new `client_id` appears as a conflicting second writer, bumping `LeaseRecord.generation` and blasting `Tlease_revoke` (`134`) across `cpu03..cpu06`.
2. **Broken `Tcompound` Invariant in ADR-008 v1:** ADR-008 v1 proposed packing multi-FID atomic swaps inside `Tcompound(OP_BATCH_RECLAIM)`. However, **RFC 9200 §6.3.1** strictly limits `Tcompound` to NFSv4-style prefix execution with *at most one state-mutating op* and no multi-shard rollback.
3. **Pooled Multi-Tenant Node Channels & Shared Cohort Edge Case:** On the r9 mesh, `cpu01` and `cpu02` maintain pooled node-to-node `9P2000.aead` transport sessions to `fossil01` multiplexed across principals via `EXT_CAP_TOKEN`. Two subtleties immediately arise on pooled channels:
   * **Subtlety A (Duplicate Reader Cohort):** Another process already running on `cpu02` may *already* hold a `SharedRead` lease on `/lib/font/...` or `/usr/moe/collab/plan.txt`! When the migrating process arrives on `cpu02`, `ClientSet` must deduplicate `(cpu01, cpu02) -> (cpu02)` cleanly—and **only** drop `cpu01` from `LeaseRecord.sharers` if `cpu01` has zero *other* remaining open FIDs on that `qid_path`!
   * **Subtlety B (Source Handle Invalidation):** Once cutover commits on `fossil01`, any late or reordered datagram/packet arriving from `cpu01` referencing the old `StatefulHandle` must deterministically fail `port/src/fid.rs`'s lock-free single-cache-line `resolve()` check (`gen` mismatch or `client_id` mismatch).
4. **Mid-Flight Emergency CRL Revocation (`da01` / `revoked.roar`):** Between pre-copy start and stop-and-copy cutover, Domain Authority `da01` may revoke the user's `principal_uid` or either node's `MeshCert` serial in `/n/dom/<dom>/revoked.roar`. `Treclaim(LIVE_SWAP)` must enforce an $O(1)$ `RoaringBitmap` CRL check inside Phase 1 validation before mutating a single slab slot.

### How Phase M.4 Solves All Four Cleanly
* **Dedicated Control-Lane `Treclaim (136)` / `Rreclaim (137)` Mode:** Uses `TreclaimBatchHdr` (`RECLAIM_FLAG_LIVE_SWAP | RECLAIM_FLAG_ATOMIC_2PL`) on `MeshLane::Control`, leaving `Tcompound` untouched while sharing `Opcode::Treclaim` cleanly with post-reboot epoch recovery (discriminated by `R9_TRECLAIM_MAGIC` / `RECLAIM_FLAG_LIVE_SWAP`).
* **64-Byte `AtomicSlabSlot` Alignment (`FidEntry.lease_gen: u64`):** Widens `lease_gen` from `u32` to `u64` inside `port/src/fid.rs`'s 56-byte payload (+ 8-byte Boehm seqlock header = exact 64-byte cache line) so 64-bit `EXT_QID_VOLATILITY` `lease_generation` values never truncate.
* **Per-`(client_id, qid_path)` Active FID Reference Counting (`ClientPinCount`):** Prevents `ClientSet::swap_client` from accidentally stripping `cpu01`'s `SharedRead` lease if an unrelated local process on `cpu01` still holds an open FID to the same file on the pooled connection!
* **Deadlock-Free Sorted Two-Phase Locking (2PL) + Zero-Mutation Phase 1:** Acquires `FidShard` writer locks in strictly ascending `shard_id` (`0..32`) order, followed by `LeaseShard` locks in strictly ascending `(lease_shard_id, qid_path)` order. Phase 1 validates CRLs, `handoff_proof`, target shard capacity, handle liveness, and lease generations; Phase 2 commits infallibly with **zero heap allocations on the hot path** and **zero `Tlease_revoke` emissions**.

```text
====================================================================================================
             PHASE M.4 ATOMIC 2PL `Treclaim(LIVE_SWAP)` EXECUTION ON `fossil01`
====================================================================================================

  Target migd (cpu02, dst_client_id = 1002)                  Server: fossil01 (port/src/exportfs.rs)
  ─────────────────────────────────────────                  ───────────────────────────────────────
  Sends Treclaim (136) on MeshLane::Control:
    • EXT_CAP_TOKEN (32B user capability grant)
    • TreclaimBatchHdr ("R9TRCLM1", 96B):
        src_node_id = cpu01, dst_node_id = cpu02
        batch_nonce, handoff_proof[32]
    • ReclaimSwapEntry[0..N] (N * 24B)  ───────────────────► 1. Idempotency Cache Lookup (TPHT):
                                                                Hit? -> Replay cached Rreclaim!
                                                             2. O(1) Security Gate:
                                                                • Check EXT_CAP_TOKEN & cert serials
                                                                  against `revoked.roar`
                                                                • Verify Keyed BLAKE3 `handoff_proof`
                                                             3. Canonical Lock Sort (Deadlock-Free):
                                                                • Asc `FidShard` IDs (0..K)
                                                                • Asc `LeaseTable` buckets / qid_paths
                                                             4. PHASE 1 (Zero-Mutation Validation):
                                                                • Every old_handle OCCUPIED, gen!=0,
                                                                  epoch==server_epoch, owner==1001,
                                                                  principal_uid==cap_uid
                                                                • Target shard free slots >= needed
                                                                • LeaseRecord.gen == expected_gen &
                                                                  pending_revokes == 0
                                                                (Any error -> Unlock & emit ABORTED!)
                                                             5. PHASE 2 (Infallible Commit):
                                                                • Mint new StatefulHandle for 1002
                                                                  (or re-gen in place if same shard)
                                                                • Clunk 1001 slot (scrubs + gen++)
                                                                • Reference-counted ClientSet update:
                                                                  0 Tlease_revoke! 0 lease_gen bump!
  ◄───────────────────────────────────────────────────────── 6. Cache & Emit Rreclaim (137) COMMITTED
```

---

## 2. Exact 64-Byte Generational Slab Widening (`port/src/fid.rs`)

Under **CORR-03 (`ds/src/slab.rs` + `port/src/fid.rs`)**, every `AtomicSlabSlot` occupies **exactly 64 bytes** (one CPU cache line on both `x86_64` and `aarch64`):
* **Bytes `0..8` (`AtomicU64` Seqlock Control Word):** `gen: u16` (`1..=65535`, wraps `65535 -> 1`, never `0`), `state_flags: u16` (`OCCUPIED`, `RECLAIMED`), `epoch: u16`, `shard_id: u8`, `pad: u8`.
* **Bytes `8..64` (56-Byte Payload Words — `[AtomicU64; 7]`):** Previously stored `lease_gen: u32` alongside `14` reserved bytes. Phase M.4 widens `lease_gen` to `u64` (`8` bytes), consuming `4` of the reserved bytes while keeping the slot size locked at **64 bytes** and preserving single-cache-line lock-free `resolve()`.

```rust
// port/src/fid.rs (#![no_std], #![forbid(unsafe_code)])

/// Decoded 56-byte value snapshot stored inside `ds/src/slab.rs`'s 64-byte `AtomicSlabSlot`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct FidEntry {
    pub qid_path: u64,          // Word 0 (8B): Server inode / synthetic resource path
    pub offset_or_cookie: u64,  // Word 1 (8B): Directory walk cookie or synthetic stream cursor
    pub lease_gen: u64,         // Word 2 (8B): WIDENED u32 -> u64 (matches EXT_QID_VOLATILITY!)
    pub client_id: u32,         // Word 3 lo (4B): Owning connection client_id (D-08)
    pub principal_uid: u32,     // Word 3 hi (4B): Owning user principal_uid (EXT_CAP_TOKEN scope)
    pub qid_vers: u32,          // Word 4 lo (4B): Qid.vers
    pub mount_dev_id: u32,      // Word 4 hi (4B): Exporting device / volume authority_id
    pub qid_type: u8,           // Word 5[0]: Plan 9 Qid.qtype (untouched by volatility per D-27)
    pub volatility: u8,         // Word 5[1]: VolatilityClass (0x20, 0x40, 0x80)
    pub open_mode: u8,          // Word 5[2]: Plan 9 open mode (OREAD/OWRITE/ORDWR/ORCLOSE)
    pub lease_mode: u8,         // Word 5[3]: 0 = None, 1 = SharedRead, 2 = ExclusiveWrite
    pub chan_flags: u16,        // Word 5[4..6]: CHAN_OPEN | CHAN_UNTRUSTED_WIRE | ...
    pub _reserved_w5: u16,      // Word 5[6..8]: Must be 0
    pub aux_tag: u64,           // Word 6 (8B): Device context ID (e.g. #G ctx_id) or 0
}

impl FidEntry {
    pub const PAYLOAD_WORDS: usize = 7; // 7 * 8B = 56B (+ 8B slab header = 64B cache line)

    pub fn pack_words(&self) -> [u64; Self::PAYLOAD_WORDS] {
        let w3 = (self.client_id as u64) | ((self.principal_uid as u64) << 32);
        let w4 = (self.qid_vers as u64) | ((self.mount_dev_id as u64) << 32);
        let w5 = (self.qid_type as u64)
            | ((self.volatility as u64) << 8)
            | ((self.open_mode as u64) << 16)
            | ((self.lease_mode as u64) << 24)
            | ((self.chan_flags as u64) << 32);
        [
            self.qid_path,
            self.offset_or_cookie,
            self.lease_gen,
            w3,
            w4,
            w5,
            self.aux_tag,
        ]
    }

    pub fn unpack_words(w: &[u64; Self::PAYLOAD_WORDS]) -> Self {
        Self {
            qid_path: w[0],
            offset_or_cookie: w[1],
            lease_gen: w[2],
            client_id: (w[3] & 0xFFFF_FFFF) as u32,
            principal_uid: (w[3] >> 32) as u32,
            qid_vers: (w[4] & 0xFFFF_FFFF) as u32,
            mount_dev_id: (w[4] >> 32) as u32,
            qid_type: (w[5] & 0xFF) as u8,
            volatility: ((w[5] >> 8) & 0xFF) as u8,
            open_mode: ((w[5] >> 16) & 0xFF) as u8,
            lease_mode: ((w[5] >> 24) & 0xFF) as u8,
            chan_flags: ((w[5] >> 32) & 0xFFFF) as u16,
            _reserved_w5: 0,
            aux_tag: w[6],
        }
    }
}
```

### In-Shard Atomic Re-Gen Optimization (`rotate_handle_owner_in_place`)
Notice a major cache-locality win made possible by `ds/src/slab.rs`:
* Because `StatefulHandle` carries `(slot_idx, gen, shard_id, flags, epoch)`, transferring ownership of a handle from `src_client_id` (`cpu01`) to `dst_client_id` (`cpu02`) on `fossil01` **does not even need to allocate a separate slot**!
* Under the `FidShard` writer lock, `FidShard::rotate_owner_locked(slot_idx, expected_gen, dst_client_id)`:
  1. Increments the slot's Boehm seqlock to odd (writer-active),
  2. Updates `client_id = dst_client_id` in Word 3,
  3. Advances the handle generation `new_gen = if old_gen == u16::MAX { 1 } else { old_gen + 1 }` (never `0`!),
  4. Publishes the even seqlock header with `new_gen`.
* **Why This Is strictly stronger than Allocate + Free:**
  * **Zero Slab Capacity Failure:** Cannot fail mid-batch due to free-list exhaustion because the slot is already allocated!
  * **Instant Source Fencing:** Any stale packet in flight from `cpu01` carrying `old_handle` (`old_gen`) fails lock-free `resolve()` on **both** `gen != new_gen` **and** `client_id != src_client_id` in a single L1 cache-line read!
  * **$O(1)$ Zero-Fragmentation:** Touching 1 cache line instead of 2 halves memory bus traffic during a 1,024-FID cutover.

---

## 3. Reference-Counted `ClientSet` & Revoke-Free Lease Swap (`port/src/lease.rs`)

### 3.1 Solving Pooled-Channel Co-Tenancy (`retain_src_reader`)

Suppose Process A (migrating `cpu01` $\to$ `cpu02`) and Process B (staying on `cpu01`) **both** hold open `SharedRead` FIDs on `/usr/moe/collab/plan.txt` over `cpu01`'s pooled connection (`client_id = 1001`), while Process C on `cpu02` (`client_id = 1002`) may or may not already hold a `SharedRead` FID on the same file.

Each `LeaseRecord` maintains open-FID reader counts per client (`reader_fid_refs`, inline for $\le 4$ clients, spilling cleanly alongside `ClientSet::Roaring`), yielding exact transition semantics with **zero `Tlease_revoke` emissions**:

| Lease Mode of Migrating FID | `src_client` Other Local FIDs on File | `dst_client` Already in `ClientSet`? | Exact `ClientSet` Mutation | `lease_generation` Bump? | `Tlease_revoke` Sent? |
|---|---|---|---|---|---|
| `SharedRead (1)` | `0` remaining (`retain_src == false`) | No | `swap_client(src, dst)` (in-place replace) | **No (`+0`)** | **0 packets** |
| `SharedRead (1)` | `0` remaining (`retain_src == false`) | Yes | `swap_client(src, dst)` removes `src`, compacts `Inline`/`Roaring` | **No (`+0`)** | **0 packets** |
| `SharedRead (1)` | $\ge 1$ remaining (`retain_src == true`) | No / Yes | `insert(dst)` (keeps `src` intact for Process B!) | **No (`+0`)** | **0 packets** |
| `ExclusiveWrite (2)` | Must be `0` (exclusive invariant) | Must be `Empty` | `exclusive_owner = Some(dst)` | **No (`+0`)** | **0 packets** |

### 3.2 `#![forbid(unsafe_code)]` Implementation (`port/src/lease.rs`)

```rust
// port/src/lease.rs
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::vec::Vec;
use ds::RoaringBitmap;

#[repr(u8)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum LeaseMode {
    None           = 0,
    SharedRead     = 1,
    ExclusiveWrite = 2,
}

impl LeaseMode {
    pub const fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(Self::None),
            1 => Some(Self::SharedRead),
            2 => Some(Self::ExclusiveWrite),
            _ => None,
        }
    }
}

/// RFC 9200 §7.2 Reader Cohort Tracker: zero heap allocation for <= 4 concurrent reader nodes;
/// spills seamlessly to compressed RoaringBitmap for cluster-wide shared files.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClientSet {
    Empty,
    Single(u32),
    Inline { count: u8, ids: [u32; 4] },
    Roaring(Box<RoaringBitmap>),
}

impl ClientSet {
    pub const fn new() -> Self {
        Self::Empty
    }

    pub fn contains(&self, client_id: u32) -> bool {
        match self {
            Self::Empty => false,
            Self::Single(id) => *id == client_id,
            Self::Inline { count, ids } => {
                let n = (*count as usize).min(4);
                let mut i = 0;
                while i < n {
                    if ids[i] == client_id {
                        return true;
                    }
                    i += 1;
                }
                false
            }
            Self::Roaring(bmap) => bmap.contains(client_id),
        }
    }

    pub fn len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::Single(_) => 1,
            Self::Inline { count, .. } => *count as usize,
            Self::Roaring(bmap) => bmap.cardinality() as usize,
        }
    }

    pub fn insert(&mut self, client_id: u32) -> bool {
        if self.contains(client_id) {
            return false;
        }
        match self {
            Self::Empty => {
                *self = Self::Single(client_id);
                true
            }
            Self::Single(existing) => {
                let a = *existing;
                *self = Self::Inline {
                    count: 2,
                    ids: [a, client_id, 0, 0],
                };
                true
            }
            Self::Inline { count, ids } if (*count as usize) < 4 => {
                let idx = *count as usize;
                ids[idx] = client_id;
                *count += 1;
                true
            }
            Self::Inline { count, ids } => {
                let mut bmap = RoaringBitmap::new();
                let n = (*count as usize).min(4);
                for &id in &ids[..n] {
                    bmap.insert(id);
                }
                bmap.insert(client_id);
                *self = Self::Roaring(Box::new(bmap));
                true
            }
            Self::Roaring(bmap) => bmap.insert(client_id),
        }
    }

    pub fn remove(&mut self, client_id: u32) -> bool {
        match self {
            Self::Empty => false,
            Self::Single(id) if *id == client_id => {
                *self = Self::Empty;
                true
            }
            Self::Single(_) => false,
            Self::Inline { count, ids } => {
                let n = (*count as usize).min(4);
                let Some(pos) = ids[..n].iter().position(|&x| x == client_id) else {
                    return false;
                };
                ids[pos] = ids[n - 1];
                ids[n - 1] = 0;
                *count -= 1;
                if *count == 1 {
                    *self = Self::Single(ids[0]);
                } else if *count == 0 {
                    *self = Self::Empty;
                }
                true
            }
            Self::Roaring(bmap) => {
                if !bmap.remove(client_id) {
                    return false;
                }
                if bmap.cardinality() == 0 {
                    *self = Self::Empty;
                }
                true
            }
        }
    }

    /// Atomically replaces `old_client` with `new_client` in-place with zero heap allocations
    /// across `Single`, `Inline`, and `Roaring` states. Automatically compacts if `new_client`
    /// already holds a concurrent `SharedRead` lease on the target node!
    pub fn swap_client(&mut self, old_client: u32, new_client: u32) -> bool {
        if old_client == new_client {
            return self.contains(old_client);
        }
        match self {
            Self::Empty => false,
            Self::Single(id) if *id == old_client => {
                *id = new_client;
                true
            }
            Self::Single(_) => false,
            Self::Inline { count, ids } => {
                let n = (*count as usize).min(4);
                let mut old_pos = None;
                let mut new_exists = false;
                for (i, &slot) in ids[..n].iter().enumerate() {
                    if slot == old_client {
                        old_pos = Some(i);
                    }
                    if slot == new_client {
                        new_exists = true;
                    }
                }
                match (old_pos, new_exists) {
                    (Some(idx), false) => {
                        ids[idx] = new_client;
                        true
                    }
                    (Some(idx), true) => {
                        // Target node already in reader set; compact inline array
                        ids[idx] = ids[n - 1];
                        ids[n - 1] = 0;
                        *count -= 1;
                        if *count == 1 {
                            *self = Self::Single(ids[0]);
                        }
                        true
                    }
                    (None, _) => false,
                }
            }
            Self::Roaring(bmap) => {
                if !bmap.remove(old_client) {
                    return false;
                }
                bmap.insert(new_client);
                true
            }
        }
    }
}

/// Server-side per-inode lease state stored inside sharded `LeaseTable`.
pub struct LeaseRecord {
    pub qid_path: u64,
    pub generation: u64,
    pub exclusive_owner: Option<u32>,
    pub sharers: ClientSet,
    /// Number of outstanding `Tlease_revoke` callbacks awaiting `Rlease_ack`.
    /// Must be `0` for `Treclaim(LIVE_SWAP)` Phase 1 validation to succeed.
    pub pending_revokes: u32,
    /// Sorted `(client_id, open_reader_fid_count)` tracking pooled-connection co-tenancy.
    reader_pin_counts: Vec<(u32, u32)>,
}

impl LeaseRecord {
    pub fn new(qid_path: u64, initial_gen: u64) -> Self {
        Self {
            qid_path,
            generation: initial_gen,
            exclusive_owner: None,
            sharers: ClientSet::new(),
            pending_revokes: 0,
            reader_pin_counts: Vec::new(),
        }
    }

    pub fn reader_pins_for(&self, client_id: u32) -> u32 {
        match self.reader_pin_counts.binary_search_by_key(&client_id, |&(c, _)| c) {
            Ok(idx) => self.reader_pin_counts[idx].1,
            Err(_) => 0,
        }
    }

    pub fn add_reader_pin(&mut self, client_id: u32) {
        self.sharers.insert(client_id);
        match self.reader_pin_counts.binary_search_by_key(&client_id, |&(c, _)| c) {
            Ok(idx) => {
                self.reader_pin_counts[idx].1 = self.reader_pin_counts[idx].1.saturating_add(1);
            }
            Err(ins) => {
                self.reader_pin_counts.insert(ins, (client_id, 1));
            }
        }
    }

    /// Phase 1 dry-run check: verifies `src_client` actually holds `mode` at `expected_gen`
    /// with zero in-flight revocations, and ensures `delta_pins` will not underflow `reader_pin_counts`.
    pub fn validate_live_swap(
        &self,
        src_client: u32,
        mode: LeaseMode,
        expected_gen: u64,
        migrating_reader_fids_for_qid: u32,
    ) -> bool {
        if self.pending_revokes != 0 || self.generation != expected_gen {
            return false;
        }
        match mode {
            LeaseMode::None => true,
            LeaseMode::SharedRead => {
                self.exclusive_owner.is_none()
                    && self.sharers.contains(src_client)
                    && self.reader_pins_for(src_client) >= migrating_reader_fids_for_qid
            }
            LeaseMode::ExclusiveWrite => {
                self.exclusive_owner == Some(src_client) && self.sharers.len() == 0
            }
        }
    }

    /// Phase 2 infallible commit: transfers `1` FID's lease interest from `src_client` to `dst_client`
    /// WITHOUT bumping `self.generation` and WITHOUT emitting `Tlease_revoke`.
    pub fn commit_live_swap_one_fid(
        &mut self,
        src_client: u32,
        dst_client: u32,
        mode: LeaseMode,
    ) {
        match mode {
            LeaseMode::None => {}
            LeaseMode::ExclusiveWrite => {
                debug_assert_eq!(self.exclusive_owner, Some(src_client));
                self.exclusive_owner = Some(dst_client);
            }
            LeaseMode::SharedRead => {
                let mut src_remaining = 0u32;
                if let Ok(idx) =
                    self.reader_pin_counts.binary_search_by_key(&src_client, |&(c, _)| c)
                {
                    let next = self.reader_pin_counts[idx].1.saturating_sub(1);
                    src_remaining = next;
                    if next == 0 {
                        self.reader_pin_counts.remove(idx);
                    } else {
                        self.reader_pin_counts[idx].1 = next;
                    }
                }

                // Increment dst_client pin count
                match self.reader_pin_counts.binary_search_by_key(&dst_client, |&(c, _)| c) {
                    Ok(idx) => {
                        self.reader_pin_counts[idx].1 =
                            self.reader_pin_counts[idx].1.saturating_add(1);
                    }
                    Err(ins) => {
                        self.reader_pin_counts.insert(ins, (dst_client, 1));
                    }
                }

                if src_remaining == 0 {
                    // Last reader FID on `src_client` moved -> atomic in-place ClientSet swap!
                    let swapped = self.sharers.swap_client(src_client, dst_client);
                    debug_assert!(swapped);
                } else {
                    // Another co-tenant process on `src_client` still has an open reader FID!
                    // Keep `src_client` in `sharers` and add `dst_client`.
                    self.sharers.insert(dst_client);
                }
            }
        }
    }
}
```

---

## 4. Cryptographic Authorization, CRL Check & Bounded Idempotency (`port/src/reclaim_batch.rs`)

### 4.1 `handoff_proof` & $O(1)$ `revoked.roar` CRL Verification

Why is `EXT_CAP_TOKEN` alone insufficient without `handoff_proof`?
Because on a pooled cluster fabric, user `larry` might run processes on both `cpu01` and `cpu04`. Binding `TreclaimBatchHdr.handoff_proof` to **both** the user's 32-byte `EXT_CAP_TOKEN` **and** the exact `(src_node_id, dst_node_id, batch_nonce, entries_blake3)` tuple guarantees:
1. Only a migration explicitly authorized for `(src_node_id -> dst_node_id)` under `larry`'s capability token can claim `larry`'s handles from `src_client_id`.
2. Replaying or splicing a subset of `ReclaimSwapEntry` records fails constant-time Keyed BLAKE3 verification immediately.

**Canonical `handoff_proof` Derivation (`"r9 live fid swap"`):**
$$\text{entries\_hash} = \text{BLAKE3}(\text{raw\_entry\_bytes}[0 \dots 24 \times N])$$
$$\text{handoff\_proof} = \text{Keyed\_BLAKE3}(\text{key} = \text{cap\_token},\ \text{context\_prefix} = \text{"r9 live fid swap"},\ \text{src\_node\_id}[16] \parallel \text{dst\_node\_id}[16] \parallel \text{batch\_nonce\_le}[8] \parallel \text{entries\_hash}[32])$$

*(Note: Passing `entries_hash[32]` directly after `TreclaimBatchHdr::build_proof_input()` (`40B`) feeds a fixed 72-byte input into Keyed BLAKE3 so every single `fgrp_fd`, `StatefulHandle`, and `expected_lease_gen` in the batch is cryptographically bound against tampering!)*

### 4.2 Bounded TPHT Idempotency Cache (Retry Safety Over Lossy Mesh Links)

If `fossil01` commits Phase 2 (`slot.gen` rotated to `new_gen`, `client_id` updated to `dst_client_id`) and the outbound `Rreclaim (137)` response is dropped across a multi-hop wireless mesh relay or TCP reconnect, `cpu02`'s retry of the exact same `Treclaim(LIVE_SWAP)` packet would otherwise see `old_gen != new_gen` and fail!

To make `Treclaim(LIVE_SWAP)` strictly **idempotent**:
* `ReclaimIdempotencyCache` stores the serialized `Rreclaim` payload keyed by `BLAKE3(src_node_id || dst_node_id || batch_nonce_le)` in a fixed-capacity 256-entry ring / `ClockNibble`-aged table bounded to `IDEMPOTENCY_TTL_NS` (`30` seconds, matching `EXT_CAP_TOKEN` / `Treclaim` grace window).
* On duplicate `(src_node_id, dst_node_id, batch_nonce)` arrival:
  1. The server still re-verifies `EXT_CAP_TOKEN`, `revoked.roar` CRL status, and `handoff_proof` in constant time (so an unauthenticated peer can never probe the idempotency cache!).
  2. If valid, it immediately returns the cached `Rreclaim` frame without re-running 2PL.

---

## 5. Complete `#![forbid(unsafe_code)]` Batch Engine (`port/src/reclaim_batch.rs`)

> **Standing Rule Reminder:** Because `port/src/reclaim_batch.rs` resides in `port/src/`, this file enforces `#![no_std]` and `#![forbid(unsafe_code)]` and **requires explicit owner diff review** before landing.

```rust
// port/src/reclaim_batch.rs
#![no_std]
#![forbid(unsafe_code)]

extern crate alloc;

use alloc::vec::Vec;

use crate::lease::{LeaseMode, LeaseRecord};
use crate::migration_wire::{
    MigWireError, ReclaimSwapEntry, ReclaimSwapResult, RreclaimBatchHdr, TreclaimBatchHdr,
    MAX_RECLAIM_BATCH, RECLAIM_STATUS_ABORTED_CONFLICT, RECLAIM_STATUS_ABORTED_CRL,
    RECLAIM_STATUS_ABORTED_VALIDATION, RECLAIM_STATUS_COMMITTED,
};
use crate::fid::FidEntry;
use crate::wire_aead_v2::StatefulHandle;
use ds::RoaringBitmap;

pub const LIVE_SWAP_MAC_LABEL: &[u8; 16] = b"r9 live fid swap";
pub const IDEMPOTENCY_CACHE_SLOTS: usize = 128;
pub const IDEMPOTENCY_TTL_NS: u64 = 30_000_000_000; // 30s mesh retry window

/// Cryptographic & CRL verifier trait injected by `exportfs.rs` (backed by `crypto/` + `revoked.roar`).
pub trait LiveSwapAuthorizer {
    /// Checks `principal_uid`, `src_cert_serial`, and `dst_cert_serial` against `revoked.roar` in O(1).
    fn is_revoked_in_crl(
        &self,
        principal_uid: u32,
        src_cert_serial: u32,
        dst_cert_serial: u32,
    ) -> bool;

    /// Constant-time verification of `handoff_proof` over `(proof_input_40b || entries_blake3_32b)`
    /// keyed by the caller's verified 32-byte `EXT_CAP_TOKEN`.
    fn verify_handoff_proof(
        &self,
        cap_token: &[u8; 32],
        proof_input_40b: &[u8; 40],
        raw_entries_slice: &[u8],
        claimed_proof: &[u8; 32],
    ) -> bool;
}

/// Abstract multi-shard locking interface over `port/src/fid.rs` and `LeaseTable`
/// enforcing canonical ascending lock acquisition order.
pub trait BatchSwapBackend {
    fn server_epoch(&self) -> u16;
    fn num_fid_shards(&self) -> usize;
    fn num_lease_shards(&self) -> usize;
    fn lease_shard_for_qid(&self, qid_path: u64) -> usize;

    /// Executes closure `f` while holding exclusive writer locks on `sorted_fid_shards` (in ascending
    /// `shard_id` order) followed by `sorted_lease_shards` (in ascending `lease_shard_id` order).
    fn with_canonical_2pl<R, F>(
        &self,
        sorted_fid_shards: &[u8],
        sorted_lease_shards: &[usize],
        f: F,
    ) -> R
    where
        F: FnOnce(&mut dyn LockedFidAndLeaseView) -> R;
}

/// View presented inside `with_canonical_2pl` once all required shard locks are held in sorted order.
pub trait LockedFidAndLeaseView {
    /// Inspects an occupied slot without mutating state.
    fn inspect_slot(&self, handle: StatefulHandle) -> Option<FidEntry>;

    /// Rotates `(client_id -> dst_client_id)` and increments `gen` (`65535 -> 1`) in-place
    /// within the 64-byte seqlock slab slot, returning the updated `StatefulHandle`.
    fn rotate_slot_owner_in_place(
        &mut self,
        old_handle: StatefulHandle,
        dst_client_id: u32,
    ) -> StatefulHandle;

    /// Looks up mutable `LeaseRecord` for `qid_path` within its locked lease shard.
    fn get_lease_mut(&mut self, qid_path: u64) -> Option<&mut LeaseRecord>;
}

/// Caller connection & principal context bound by `exportfs.rs` on `MeshLane::Control`.
#[derive(Copy, Clone, Debug)]
pub struct ReclaimCallerCtx {
    pub src_client_id: u32,
    pub dst_client_id: u32,
    pub dst_node_id: [u8; 16],
    pub principal_uid: u32,
    pub src_cert_serial: u32,
    pub dst_cert_serial: u32,
    pub cap_token: [u8; 32],
    pub now_mono_ns: u64,
}

struct CachedBatchReply {
    valid: bool,
    src_node_id: [u8; 16],
    dst_node_id: [u8; 16],
    batch_nonce: u64,
    principal_uid: u32,
    expires_mono_ns: u64,
    clock_nibble: u8,
    wire_reply: Vec<u8>,
}

impl CachedBatchReply {
    const fn empty() -> Self {
        Self {
            valid: false,
            src_node_id: [0u8; 16],
            dst_node_id: [0u8; 16],
            batch_nonce: 0,
            principal_uid: 0,
            expires_mono_ns: 0,
            clock_nibble: 0,
            wire_reply: Vec::new(),
        }
    }
}

/// Bounded 128-slot `ClockNibble`-evicted idempotency cache for `COMMITTED` `Rreclaim` responses.
pub struct ReclaimIdempotencyCache {
    slots: Vec<CachedBatchReply>,
    hand: usize,
}

impl ReclaimIdempotencyCache {
    pub fn new() -> Self {
        let mut slots = Vec::with_capacity(IDEMPOTENCY_CACHE_SLOTS);
        for _ in 0..IDEMPOTENCY_CACHE_SLOTS {
            slots.push(CachedBatchReply::empty());
        }
        Self { slots, hand: 0 }
    }

    pub fn lookup(
        &mut self,
        src_node_id: &[u8; 16],
        dst_node_id: &[u8; 16],
        batch_nonce: u64,
        principal_uid: u32,
        now_mono_ns: u64,
    ) -> Option<Vec<u8>> {
        for slot in &mut self.slots {
            if slot.valid
                && slot.expires_mono_ns > now_mono_ns
                && slot.batch_nonce == batch_nonce
                && slot.principal_uid == principal_uid
                && &slot.src_node_id == src_node_id
                && &slot.dst_node_id == dst_node_id
            {
                slot.clock_nibble = (slot.clock_nibble + 1).min(15);
                return Some(slot.wire_reply.clone());
            }
        }
        None
    }

    pub fn insert(
        &mut self,
        src_node_id: [u8; 16],
        dst_node_id: [u8; 16],
        batch_nonce: u64,
        principal_uid: u32,
        now_mono_ns: u64,
        wire_reply: Vec<u8>,
    ) {
        let len = self.slots.len();
        for _ in 0..(len * 2) {
            let idx = self.hand;
            self.hand = (self.hand + 1) % len;
            let slot = &mut self.slots[idx];
            if !slot.valid || slot.expires_mono_ns <= now_mono_ns || slot.clock_nibble == 0 {
                *slot = CachedBatchReply {
                    valid: true,
                    src_node_id,
                    dst_node_id,
                    batch_nonce,
                    principal_uid,
                    expires_mono_ns: now_mono_ns.saturating_add(IDEMPOTENCY_TTL_NS),
                    clock_nibble: 1,
                    wire_reply,
                };
                return;
            }
            slot.clock_nibble -= 1;
        }
        // Fallback overwrite at current clock hand
        let idx = self.hand;
        self.slots[idx] = CachedBatchReply {
            valid: true,
            src_node_id,
            dst_node_id,
            batch_nonce,
            principal_uid,
            expires_mono_ns: now_mono_ns.saturating_add(IDEMPOTENCY_TTL_NS),
            clock_nibble: 1,
            wire_reply,
        };
    }
}

/// Executes a full `Treclaim(LIVE_SWAP)` request body and produces the serialized `Rreclaim` body.
/// Guarantees strict atomicity: either 100% of handles swap with 0 `Tlease_revoke` emissions,
/// or 0% of handles mutate and the exact `first_failed_idx` + abort status is returned.
pub fn execute_treclaim_live_swap<A: LiveSwapAuthorizer, B: BatchSwapBackend>(
    req_body: &[u8],
    caller: &ReclaimCallerCtx,
    auth: &A,
    backend: &B,
    idem_cache: &mut ReclaimIdempotencyCache,
) -> Result<Vec<u8>, MigWireError> {
    let hdr = TreclaimBatchHdr::decode(req_body)?;
    let count = hdr.entry_count as usize;
    let needed_bytes = TreclaimBatchHdr::LEN + count * ReclaimSwapEntry::LEN;
    if req_body.len() != needed_bytes {
        return Err(MigWireError::BufferTooSmall {
            needed: needed_bytes,
            got: req_body.len(),
        });
    }

    // Destination node binding check: prevent a hijacked peer from claiming handles onto a third node!
    if hdr.dst_node_id != caller.dst_node_id || caller.src_client_id == caller.dst_client_id {
        return encode_abort_reply(
            RECLAIM_STATUS_ABORTED_VALIDATION,
            0,
            backend.server_epoch(),
            hdr.batch_nonce,
        );
    }

    // Step 1: O(1) RoaringBitmap CRL check (`revoked.roar`) BEFORE cache hit or lock acquisition!
    if auth.is_revoked_in_crl(
        caller.principal_uid,
        caller.src_cert_serial,
        caller.dst_cert_serial,
    ) {
        return encode_abort_reply(
            RECLAIM_STATUS_ABORTED_CRL,
            0,
            backend.server_epoch(),
            hdr.batch_nonce,
        );
    }

    // Step 2: Constant-time Keyed BLAKE3 `handoff_proof` verification over header + all raw entries
    let raw_entries_slice = &req_body[TreclaimBatchHdr::LEN..needed_bytes];
    let proof_input = hdr.build_proof_input();
    if !auth.verify_handoff_proof(
        &caller.cap_token,
        &proof_input,
        raw_entries_slice,
        &hdr.handoff_proof,
    ) {
        return encode_abort_reply(
            RECLAIM_STATUS_ABORTED_VALIDATION,
            0,
            backend.server_epoch(),
            hdr.batch_nonce,
        );
    }

    // Step 3: Idempotency Replay Check (safe now that CRL + proof succeeded!)
    if let Some(cached) = idem_cache.lookup(
        &hdr.src_node_id,
        &hdr.dst_node_id,
        hdr.batch_nonce,
        caller.principal_uid,
        caller.now_mono_ns,
    ) {
        return Ok(cached);
    }

    // Step 4: Decode all entries & check for duplicate `(shard_id, slot_idx)` handles in the same batch
    let mut entries = Vec::with_capacity(count.min(MAX_RECLAIM_BATCH as usize));
    let mut fid_shard_bmap = RoaringBitmap::new();
    for i in 0..count {
        let off = TreclaimBatchHdr::LEN + i * ReclaimSwapEntry::LEN;
        let entry = ReclaimSwapEntry::decode(&req_body[off..off + ReclaimSwapEntry::LEN])?;
        if (entry.handle.shard_id as usize) >= backend.num_fid_shards() {
            return encode_abort_reply(
                RECLAIM_STATUS_ABORTED_VALIDATION,
                i as u16,
                backend.server_epoch(),
                hdr.batch_nonce,
            );
        }
        // Reject duplicate handle in same batch (prevents double-decrementing reader_pin_counts!)
        for prev in &entries {
            let p: &ReclaimSwapEntry = prev;
            if p.handle.shard_id == entry.handle.shard_id
                && p.handle.slot_idx == entry.handle.slot_idx
            {
                return encode_abort_reply(
                    RECLAIM_STATUS_ABORTED_VALIDATION,
                    i as u16,
                    backend.server_epoch(),
                    hdr.batch_nonce,
                );
            }
        }
        fid_shard_bmap.insert(entry.handle.shard_id as u32);
        entries.push(entry);
    }

    let mut sorted_fid_shards = Vec::with_capacity(fid_shard_bmap.cardinality() as usize);
    for s in 0..(backend.num_fid_shards() as u32) {
        if fid_shard_bmap.contains(s) {
            sorted_fid_shards.push(s as u8);
        }
    }

    // Lock all lease shards touched (or all lease shards in ascending order if bounded <= 64 shards;
    // locking only needed lease shards requires knowing `qid_path`, so we lock all lease shards in
    // strictly ascending order `0..num_lease_shards` when `num_lease_shards <= 32`, giving O(1)
    // deterministic deadlock-free 2PL without a two-pass TOCTOU window!).
    let sorted_lease_shards: Vec<usize> = (0..backend.num_lease_shards()).collect();
    let srv_epoch = backend.server_epoch();

    // Step 5: Execute Canonical 2PL (Phase 1 Validate -> Phase 2 Infallible Commit)
    let reply_bytes = backend.with_canonical_2pl(
        &sorted_fid_shards,
        &sorted_lease_shards,
        |locked| -> Result<Vec<u8>, MigWireError> {
            // Tally how many SharedRead FIDs per `qid_path` are migrating in this batch
            let mut reader_fids_per_qid: Vec<(u64, u32)> = Vec::new();
            let mut resolved_qids: Vec<(u64, LeaseMode)> = Vec::with_capacity(entries.len());

            // ---------------- PHASE 1: ZERO-MUTATION PRE-VALIDATION ----------------
            for (i, entry) in entries.iter().enumerate() {
                if entry.handle.epoch != srv_epoch {
                    return encode_abort_reply(
                        RECLAIM_STATUS_ABORTED_VALIDATION,
                        i as u16,
                        srv_epoch,
                        hdr.batch_nonce,
                    );
                }
                let Some(fid_snap) = locked.inspect_slot(entry.handle) else {
                    return encode_abort_reply(
                        RECLAIM_STATUS_ABORTED_VALIDATION,
                        i as u16,
                        srv_epoch,
                        hdr.batch_nonce,
                    );
                };

                // Enforce owning connection AND owning principal UID (pooled channel isolation!)
                if fid_snap.client_id != caller.src_client_id
                    || fid_snap.principal_uid != caller.principal_uid
                    || fid_snap.volatility != (entry.volatility as u8)
                {
                    return encode_abort_reply(
                        RECLAIM_STATUS_ABORTED_VALIDATION,
                        i as u16,
                        srv_epoch,
                        hdr.batch_nonce,
                    );
                }

                let Some(mode) = LeaseMode::from_u8(entry.requested_lease_mode) else {
                    return encode_abort_reply(
                        RECLAIM_STATUS_ABORTED_VALIDATION,
                        i as u16,
                        srv_epoch,
                        hdr.batch_nonce,
                    );
                };
                if fid_snap.lease_mode != (mode as u8) {
                    return encode_abort_reply(
                        RECLAIM_STATUS_ABORTED_CONFLICT,
                        i as u16,
                        srv_epoch,
                        hdr.batch_nonce,
                    );
                }

                if mode == LeaseMode::SharedRead {
                    match reader_fids_per_qid
                        .binary_search_by_key(&fid_snap.qid_path, |&(q, _)| q)
                    {
                        Ok(pos) => reader_fids_per_qid[pos].1 += 1,
                        Err(ins) => reader_fids_per_qid.insert(ins, (fid_snap.qid_path, 1)),
                    }
                }
                resolved_qids.push((fid_snap.qid_path, mode));
            }

            // Validate every LeaseRecord precondition before mutating a single slab or lease!
            for (i, entry) in entries.iter().enumerate() {
                let (qid_path, mode) = resolved_qids[i];
                if mode == LeaseMode::None {
                    continue;
                }
                let Some(lease_rec) = locked.get_lease_mut(qid_path) else {
                    return encode_abort_reply(
                        RECLAIM_STATUS_ABORTED_CONFLICT,
                        i as u16,
                        srv_epoch,
                        hdr.batch_nonce,
                    );
                };
                let batch_readers = reader_fids_per_qid
                    .binary_search_by_key(&qid_path, |&(q, _)| q)
                    .map(|idx| reader_fids_per_qid[idx].1)
                    .unwrap_or(0);

                if !lease_rec.validate_live_swap(
                    caller.src_client_id,
                    mode,
                    entry.expected_lease_gen,
                    batch_readers,
                ) {
                    return encode_abort_reply(
                        RECLAIM_STATUS_ABORTED_CONFLICT,
                        i as u16,
                        srv_epoch,
                        hdr.batch_nonce,
                    );
                }
            }

            // ---------------- PHASE 2: INFALLIBLE ATOMIC COMMIT ----------------
            let out_len = RreclaimBatchHdr::LEN + entries.len() * ReclaimSwapResult::LEN;
            let mut out = Vec::with_capacity(out_len);
            out.resize(out_len, 0);

            let resp_hdr = RreclaimBatchHdr {
                status: RECLAIM_STATUS_COMMITTED,
                committed_count: entries.len() as u16,
                first_failed_idx: 0,
                server_epoch: srv_epoch,
                batch_nonce: hdr.batch_nonce,
            };
            resp_hdr.encode(&mut out[0..RreclaimBatchHdr::LEN])?;

            for (i, entry) in entries.iter().enumerate() {
                let (qid_path, mode) = resolved_qids[i];
                let new_handle =
                    locked.rotate_slot_owner_in_place(entry.handle, caller.dst_client_id);

                let inherited_gen = if mode != LeaseMode::None {
                    let lease_rec = locked
                        .get_lease_mut(qid_path)
                        .expect("validated in Phase 1");
                    lease_rec.commit_live_swap_one_fid(
                        caller.src_client_id,
                        caller.dst_client_id,
                        mode,
                    );
                    lease_rec.generation
                } else {
                    entry.expected_lease_gen
                };

                let res = ReclaimSwapResult {
                    fgrp_fd: entry.fgrp_fd,
                    granted_lease_mode: mode as u8,
                    active_handle: new_handle,
                    inherited_lease_gen: inherited_gen,
                };
                let off = RreclaimBatchHdr::LEN + i * ReclaimSwapResult::LEN;
                res.encode(&mut out[off..off + ReclaimSwapResult::LEN])?;
            }

            Ok(out)
        },
    )?;

    // Cache ONLY committed responses so transient lock/revoke conflicts can be retried after backoff
    if reply_bytes.len() >= RreclaimBatchHdr::LEN {
        if let Ok(rhdr) = RreclaimBatchHdr::decode(&reply_bytes[..RreclaimBatchHdr::LEN]) {
            if rhdr.status == RECLAIM_STATUS_COMMITTED {
                idem_cache.insert(
                    hdr.src_node_id,
                    hdr.dst_node_id,
                    hdr.batch_nonce,
                    caller.principal_uid,
                    caller.now_mono_ns,
                    reply_bytes.clone(),
                );
            }
        }
    }

    Ok(reply_bytes)
}

fn encode_abort_reply(
    status: u16,
    first_failed_idx: u16,
    server_epoch: u16,
    batch_nonce: u64,
) -> Result<Vec<u8>, MigWireError> {
    let mut out = alloc::vec![0u8; RreclaimBatchHdr::LEN];
    let hdr = RreclaimBatchHdr {
        status,
        committed_count: 0,
        first_failed_idx,
        server_epoch,
        batch_nonce,
    };
    hdr.encode(&mut out)?;
    Ok(out)
}
```

---

## 6. Control-Lane Dispatch Integration (`port/src/exportfs.rs`)

In `port/src/exportfs.rs`, `Opcode::Treclaim (136)` now dispatches cleanly between the two `Treclaim` modes without opcode ambiguity:

1. **Lane & Extension Precondition:** `Treclaim` **MUST** arrive on **`MeshLane::Control` (`0`)** and carry a verified **`EXT_CAP_TOKEN` (`0x0002`)** in `ParsedExtensions`. Arrival on `Metadata` or `BulkPage` (or without `EXT_CAP_TOKEN`) immediately returns `Rerror("Treclaim requires Control lane + EXT_CAP_TOKEN")`.
2. **Mode Discriminator (First 8 Bytes of Decrypted Body):**
   * **If `body.len() >= 96 && &body[0..8] == b"R9TRCLM1"`:**
     Resolves `src_client_id` from the server's active `NodeId -> client_id` session registry (`TreclaimBatchHdr.src_node_id`), binds `dst_client_id` and `dst_node_id` from the authenticated transport channel carrying the `Treclaim` request, and invokes `reclaim_batch::execute_treclaim_live_swap(...)`, replying with `Opcode::Rreclaim (137)`.
   * **Else (`body.len() == 42` — Post-Reboot Grace Window Recovery, RFC 9200 §6.2.4):**
     Executes standard single-handle server-failover recovery (`old_handle[8] || target_epoch[2] || client_token[32]`) into `reclaimed_fids`.

---

## 7. TDD Implementation Sequence & Exit Gates (`RED` $\to$ Implement $\to$ `2x GREEN`)

### Step-by-Step Landing Order
1. **Step M.4a (`RED` — Write 8 Concurrency, Security & Coherence Pin Tests First):**
   Add unit and multi-threaded host stress tests in `port/src/lease.rs`, `port/src/reclaim_batch.rs`, and `gates/tests/reclaim_live_swap.rs`. Confirm `cargo xtask test` fails (`RED`) against stubbed bodies.
2. **Step M.4b (`GREEN` — Land Slab Widening, `ClientSet`, & 2PL Engine + Owner Diff Review):**
   * Widen `FidEntry.lease_gen` (`u32 -> u64`) in `port/src/fid.rs` (verifying `size_of::<AtomicSlabSlot>() == 64` at compile time).
   * Land `port/src/lease.rs`, `port/src/reclaim_batch.rs`, and the `Opcode::Treclaim (136)` Control-lane dispatcher in `port/src/exportfs.rs`.
   * **Pause for mandatory owner diff review on all `port/src/` changes.**
   * Confirm `UNSAFE-AUDIT.md` requires **zero modifications** (`#![forbid(unsafe_code)]` throughout).
3. **Step M.4c (`2x GREEN` — Symmetric 2-VM + 3-VM `virtio-net` Lease Coherence Gate):**
   Run `cargo xtask check`, `cargo xtask test`, and `cargo xtask test-9p` twice consecutively (`2x GREEN`) across host + `x86_64` and `aarch64` QEMU targets.

### Mandatory Exit Gate Matrix

| Gate ID | Command | Assertions Pinned | Symmetry Requirement |
|---|---|---|---|
| **M4-G1** | `cargo xtask check` | Zero `unsafe` across `port/src/{fid.rs,lease.rs,reclaim_batch.rs,exportfs.rs}`; compile-time assertion `AtomicSlabSlot::SIZE == 64` holds with `lease_gen: u64`; `UNSAFE-AUDIT.md` 1:1 lockstep. | Host + `x86_64` & `aarch64` kernel builds |
| **M4-G2** | `cargo xtask test` | 1. `fid_entry_widened_u64_lease_gen_preserves_64b_cacheline_slot`<br>2. `clientset_swap_client_handles_single_inline_compaction_and_roaring_zero_alloc`<br>3. `lease_live_swap_preserves_src_reader_when_cotenant_fid_remains_open`<br>4. `reclaim_live_swap_atomic_rollback_mutates_zero_fids_when_last_entry_fails`<br>5. `reclaim_live_swap_fences_late_source_packets_via_rotated_slab_gen`<br>6. `reclaim_live_swap_blocks_midflight_roaring_crl_revocation_in_o1`<br>7. `reclaim_live_swap_rejects_cross_tenant_uid_theft_on_pooled_channel`<br>8. `reclaim_live_swap_16_thread_overlapping_shards_zero_deadlock_zero_revoke` (16 host threads executing 10,000 randomized overlapping multi-shard swaps concurrently; asserts **0 deadlocks**, **0 `Tlease_revoke` emissions**, **0 `lease_generation` bumps**, and idempotent retry parity) | Host unit & 16-thread stress suite (`2x GREEN`) |
| **M4-G3** | `cargo xtask test-9p --suite live-swap --arch x86-64`<br>`cargo xtask test-9p --suite live-swap --arch aarch64` | Boots 3 QEMU nodes (`fossil01`, `cpu01`, `cpu02`) + observer `cpu03` over `virtio-net` controlled via Phase M.1 `r9-cc`:<br>1. `cpu01` and `cpu03` open `/shared/dataset.bin` (`SharedRead`, `QTLEASED`); `cpu01` also opens `/shared/out.log` (`ExclusiveWrite`).<br>2. `cpu02` executes `Treclaim(LIVE_SWAP)` on `MeshLane::Control` transferring both `StatefulHandle`s from `cpu01` $\to$ `cpu02`.<br>3. Verifies **`cpu03` receives 0 `Tlease_revoke` frames**, `LeaseRecord.generation` stays unchanged, `cpu01`'s old `StatefulHandle` immediately fails `Tread`/`Twrite` resolution on `fossil01`, and `cpu02` reads/appends seamlessly using the rotated `StatefulHandle`s. | Must pass `2x GREEN` on **both** `x86_64` (`q35`) and `aarch64` (`virt`) |

---

## 8. Files Touched Summary

* `port/src/fid.rs` *(Widen `FidEntry.lease_gen` to `u64` inside 64B `AtomicSlabSlot` + add `rotate_slot_owner_in_place` — `#![forbid(unsafe_code)]`, **owner diff review required**)*
* `port/src/lease.rs` *(Add `ClientSet::swap_client`, pooled-channel `reader_pin_counts`, and `LeaseRecord::{validate_live_swap,commit_live_swap_one_fid}` — `#![forbid(unsafe_code)]`, **owner diff review required**)*
* `port/src/reclaim_batch.rs` *(New — sorted 2PL `execute_treclaim_live_swap`, `LiveSwapAuthorizer` CRL/`handoff_proof` gate, `ReclaimIdempotencyCache` — `#![forbid(unsafe_code)]`, **owner diff review required**)*
* `port/src/exportfs.rs` & `port/src/lib.rs` *(Wire `Opcode::Treclaim (136)` Control-lane `R9TRCLM1` dispatch — `#![forbid(unsafe_code)]`, **owner diff review required**)*
* `gates/tests/reclaim_live_swap.rs` *(New — 8 normative coherence, CRL, co-tenancy, and 16-thread stress pins)*