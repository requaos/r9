# Data structures

> **Status:** Current implementation; verification boundaries noted below.
> **Verified against:** 2026-12-28 canonical source check.
> **Scope:** `ds/src` and its direct consumers: TPHT, generational slabs, Roaring and canonical `IdSet64` (`R9IDSET\0`), `ClientSet`, wait queues, bulk/LZ4, sealed pager, rate rings, GCRA, and SIMD safety. Performance figures in source comments are measurements, not targets or guarantees.

`ds` is `no_std + alloc`. Most modules are mounted under `#[forbid(unsafe_code)]`. The two explicit exceptions are growing-TPHT table pointers and the SIMD kernel module; their contracts matter as much as the algorithms. The page cache, FID table, frame allocator, swap index, mount table, sealed pager and telemetry code reuse the same safe cores on the host and in the kernel.

## TPHT: succinct concurrent hash tables

### Home layout and lookup

`ds/src/tpht` implements Feistel quotienting, flattened home blocks, two-choice overflow banks, and incremental growth.

```mermaid
flowchart LR
    K["64-bit full key"] --> F["One-round Feistel<br/>mixed half L′ = L xor f(R)"]
    F --> H["Home block<br/>low index bits of L′"]
    F --> Q["Remainder → 16-bit fingerprint"]
    H --> HDR["64-byte aligned header"]
    Q --> HDR
    HDR --> S["16 home slots<br/>occupied/spilled masks, quotients, tiny pointers, clock nibbles"]
    S --> A["Flat value arena<br/>16 slots per home block"]
    S -->|past spill threshold| B["Two candidate overflow banks<br/>255 nodes each"]
    B --> FULL["Full 64-bit key checked"]
    A --> FULL
```

The mixed half, not the unmixed low bits of the permuted key, selects the home block. This keeps structured keys such as `id << 32` distributed. A home slot stores a 16-bit fingerprint, not the full key; the caller's `same` closure verifies every fingerprint match. `split`/`join` is lossless even though the fingerprint alone cannot reconstruct a key.

`TphtBucketHeader` is exactly 64 bytes and 64-byte aligned. It contains a seqlock, occupied and spilled masks, 16 quotients, 16 tiny pointers, and sixteen 4-bit clock counters packed in one `AtomicU64`. Home tiny pointers are `1..=16`; zero means empty. The generic tiny-pointer range is `1..=255`, with zero unrepresentable. `deref_tiny(key, ptr)` computes the block and reads one arena slot without reading the header.

That fast path has two important limits:

- it is valid only while the `(key, ptr)` entry is live. Removal zeroes the old arena words, but slot reuse can return the new occupant;
- each word is atomic, but a multiword read racing reuse can mix occupants. Use `lookup` for a seqlock-validated snapshot, and keep retired tables alive until every possible reader has quiesced. Seqlock validation proves snapshot consistency, not allocation lifetime.

### Overflow and growth

Each overflow bank holds 255 nodes. A home block maps to two candidate banks; insertion chooses the one with more free nodes and reports `BanksFull` only when both are full. A node is claimed as `WRITING` (`0xFF`), filled, published with a Release store, then linked. Readers treat free or writing nodes as absent. One block's chain mutations are serialized by its home seqlock.

`GrowingTpht` doubles rather than reallocating every entry at once. During replacement, old blocks below a watermark have moved; the rest remain in the old table. Every old block maps to exactly two new blocks. Structural steps are serialized by the consumer, while lookup, removal and in-place placement retry when the structure generation changes. A replaced table is returned as `Retired`; the consumer must not drop it until readers drain.

Two sizing profiles are current:

- `Growth::LOG`: 16 initial home-only blocks, banks from 256 blocks, growth at 85%, one old block moved per four inserts. Mapping logs and the swap index use this authoritative, uncapped form.
- `Growth::CACHE`: 64 initial home-only blocks, one old block moved per four inserts, and an optional machine-specific cap. The page cache stays home-only so every entry has a clock.

The page cache's counters start at 7 on insertion and 15 on a hit. A sweep names up to three cold candidates and ages occupied counters by one. At the cap, full blocks are swept for unmapped, unpinned victims. See [Kernel, SMP, and memory](kernel-and-memory.md) for the reclaim rounds and rmap protocol.

## Generational slabs and FID handles

`ds/src/slab.rs` provides a flat, power-of-two array of 64-byte seqlock slots. The default slot has one atomic state word and seven atomic payload words. The state layout is exact:

| Bits | Meaning |
|---|---|
| 0 | `WRITING` |
| 1 | `OCCUPIED` |
| 2..=17 | 16-bit generation |
| 18..=63 | 46-bit sequence |

Generation starts at 1 and wraps `65535 -> 1`, never zero. Allocation and in-place update preserve generation and increment sequence. Clunk zeroes the payload, clears occupancy, advances generation and sequence, and returns the slot to the free list. A stale handle therefore fails validation instead of aliasing a reused slot. Writers are externally serialized by a shard lock; readers use the Boehm fence-paired seqlock and do not touch allocation metadata.

`port/src/fid.rs` puts a 56-byte `FidEntry` in those seven payload words. Its server-assigned 8-byte `StatefulHandle` is `slot_idx:u16 | gen:u16 | shard_id:u8 | flags:u8 | epoch:u16`, little-endian. Resolve checks epoch, shard, generation and owning nonzero `client_id`. Allocation begins on the calling CPU's shard and falls over round-robin. Current tiers are 256 slots × 4 shards for synthetic mounts, 1,024 × 8 for the default workstation/q35 boot, and 4,096..=16,384 × 16..=32 for the cluster tier. The shard-count helper is `(num_cpus * 2).next_power_of_two().clamp(4, 256)`.

A separate 36-byte `StatelessCap` carries qid, mode, epoch, authority id and a 16-byte keyed-BLAKE3 tag. It is a bearer capability within its domain, verified without a shard lookup. It is not interchangeable with the stateful slab handle.

## Roaring bitmap and `IdSet64`

### In-memory Roaring

`ds/src/roaring.rs` splits a `u32` into a high-16-bit chunk key and low-16-bit container value. Chunks are sorted and nonempty. Containers have three forms:

- sorted array, at most 4,096 values;
- bitmap, 1,024 `u64` words (8,192 bytes) plus cardinality;
- run list of `(start, additional)` pairs covering `start..=start + additional`.

Array-to-bitmap conversion occurs above 4,096 values, and bitmap-to-array at 4,096 on removal. A fragmented run list converts to a bitmap when its pairs would exceed the bitmap's bytes. `run_optimize` chooses the smallest form, preferring array, then run, then bitmap on ties. Set operations create array or bitmap results rather than preserving representation history. `insert_run` builds whole chunks as one run where possible, which keeps initial physical-memory ranges compact.

`find_run_excluding`, `next_absent`, `first`/`last`, and ordered iteration support physical-frame and slot allocation. `ClientSet` and `IdSet64` build on the same algebra.

### `IdSet64` and the frozen `R9IDSET\0` frame

`ds/src/roaring/idset64.rs` represents every `u64` id, including `u64::MAX`. It splits an id into `high32:middle16:low16`: a sorted sparse directory keyed by `high32`, with each low-32 set held as `ClientSet` for up to four values and `RoaringBitmap` after promotion. `len()` returns `u128`, so even the full universe cannot wrap. Iteration is strictly increasing. Union, intersection and difference merge bucket keys in order.

The wire format is a **Frozen contract**, documented in [ds/IDSET64.md](../../ds/IDSET64.md) and implemented in `ds/src/roaring/idset64/wire.rs`:

- 32-byte frame header: 8-byte magic `R9IDSET\0`, `frame_bytes:u64`, `bucket_count:u64`, `cardinality:u64`;
- 8-byte bucket header: `high32:u32`, `container_count:u32`;
- 8-byte container header: `middle16:u16`, kind (`0` array, `1` run, `2` bitmap), reserved zero, `cardinality_minus_one:u16`, `payload_bytes:u16`;
- canonical payload selected by encoded size, with array before run before bitmap on ties. Arrays are limited to 4,096 members, runs to `(start, additional)` pairs, and bitmaps to 8,192 bytes.

The decoder requires one exact frame and rejects noncanonical but equivalent encodings. `Limits` bounds bytes, buckets, containers, members and charge (`bytes + 64*buckets + 128*containers`). `decode_charged` deducts from a shared budget only on success; a failed frame leaves the budget unchanged. There is no unbounded network default and no partial set on error. `R9IDSET\0` is not a portable Roaring file or a concatenation of CRL bodies.

## `ClientSet`

`ds/src/clientset.rs` optimizes small reader cohorts. Its canonical forms are `Empty`, `Single`, sorted `Inline` for two to four ids, and `Roaring` from the fifth distinct id. The type is at most 24 bytes and the inline forms allocate nothing. Once promoted to Roaring, a set does not downgrade when members are removed.

Every Roaring insert uses `insert_compact`, so contiguous ids collapse into one run container. `swap_client(src, dst, keep_src)` first verifies that `src` exists, deduplicates an existing destination, and removes the source only when `keep_src` is false. This preserves a pooled co-tenant's interest without allocating for cohorts of four or fewer.

`port/src/pgrp.rs` also uses `ClientSet` for mount-point hash buckets, and lease code uses it for reader sets.

## Wait queues

`ds/src/waitqueue.rs` is a small FIFO ticket queue, not the native-std futex implementation. It has a 64-entry cache of optional pids. `register(pid, previous)` re-arms a live ticket or allocates the next wrapping `u64` ticket. A skipped ticket rejoins at the tail. `front` reports the oldest outstanding ticket; `front_pid` is `None` when the head is outside the pid cache. `pop` clears the head pid and advances with wrapping arithmetic.

The queue's contract is deliberately limited: callers must retry on a timer. The pid cache does not make every ticket's pid available forever, and wraparound must not alias the head. The native-std futex queue is instead in `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/waiters.rs`, with host tests in `xtask/tests/futex_waiters.rs`.

## Bulk layout and safe LZ4

### Bulk coding

`ds/src/bulk.rs` defines a version-1 layout for 1..=8 pages, at most 32 KiB logical data. The TLV value is 8 bytes plus two bytes per chunk: version, flags, chunk count, logical length, then stored lengths.

- length 0 means an all-zero full page;
- a shorter-than-full length means raw LZ4 block data;
- length equal to the chunk length means raw bytes;
- a partial final page is always raw, including trailing zeroes.

`Layout::new` rejects overhead that is not smaller than the original. `ds/src/bulk/lz4.rs` opts in only when at least one page saves at least 64 bytes. Scratch is heap-backed, not a page-sized stack buffer. Expansion requires the exact stored length and rejects malformed or implicit-zero output. Compression is restricted to non-sensitive, single-principal data because stored lengths reveal compressibility; expansion belongs after authentication and decryption.

### Raw 4 KiB LZ4 blocks

`ds/src/lz4.rs` is a safe raw-block codec for exactly 4,096-byte pages. Its hash table has 4,096 `u16` entries (8 KiB), supplied by the caller so compression allocates nothing. The decoder bounds every access and returns `UnexpectedEof`, `OutputOverflow`, `InvalidOffset`, or `SizeMismatch` rather than panicking. It supports overlapping matches and requires exactly 4 KiB reconstructed output. There is no LZ4 frame header or checksum in this module; swap adds CRC32C separately.

The raw block format and the bulk TLV layout are different surfaces. Tier-1 swap stores the raw block plus a 4-byte CRC32C, not the bulk TLV.

## Sealed pager

`ds/src/aead_pager.rs` tracks ciphertext before plaintext exists. `port/src/pager_bridge.rs` joins that state machine to authenticated `BulkPage` transport and architecture fault handlers.

```mermaid
stateDiagram-v2
    [*] --> EMPTY
    EMPTY --> SEALED: verified ciphertext + ticket staged
    SEALED --> DECRYPTING: one fault claims CAS
    DECRYPTING --> RESIDENT: plaintext PFN published
    DECRYPTING --> SEALED: retryable materialization error
    DECRYPTING --> QUARANTINED: integrity mismatch
    QUARANTINED --> SEALED: clean, different restage
    SEALED --> RESIDENT: retiring-generation drain
    RESIDENT --> [*]: mapping owns frame
    EMPTY --> [*]: abort releases every frame
```

A `SealedPageTicket` records mount, lane, flags, key generation, packet sequence, packet page index, valid prefix length and cipher PFN. The counter calculation is checked: page `i` starts at ChaCha20 block `1 + 64*i`. Only the parameter block is decrypted at counter 0 during ingress. Data pages remain sealed until a fault or a generation drain.

After both header and payload MAC stages verify, ingress stages ciphertext and a ticket. A fault claims one slot; other CPUs see `DECRYPTING` and retry. The materializer decrypts only `valid_len`, zeroes the suffix, optionally verifies a manifest BLAKE3 digest over the full canonical page, and only then calls the architecture commit. A mismatch quarantines the slot and does not map a page. A clean, different restage is required; an unchanged quarantined ticket cannot simply be retried.

Before retiring RX keys are scrubbed, `materialize_retiring_generation` sets `draining`, waits for in-flight work, and materializes every sealed slot of that mount/generation. A mismatch during this drain fails closed and releases the other sealed slots rather than attempting network refetch. Recovery is bounded at three attempts and requires an installed `PageRefetcher`; it is not automatically available for every mount. No network RPC runs in trap context.

Architecture commits in `{x86_64,aarch64}/src/aead_fault.rs` keep the faulting 64-byte line cache-hot and stream the remaining lines with non-temporal stores and the required fences. SIMD scratch registers are scrubbed before user state resumes. Out-of-place allocation can carry a fault-local NUMA hint; in-place materialization retains staging placement.

## Rate rings and feedback

`ds/src/rate_ring.rs` has 16 cache-line-aligned 64 ms buckets. A bucket stores sequence, tick-plus-one, RX/TX bytes, RTT sum/count, authenticated drops and security rejects. A writer claims with CAS and validates the tick **under the claim**, preventing a delayed writer from charging a bucket recycled 16 ticks later. Readers use at most four seqlock probes.

The completed window is 15 buckets, or 960 ms. Snapshots distinguish completed-window totals from the active bucket, with independent RX/TX fallback and warm-up timing. Totals saturate. Authenticated deadline/loss drops are separate from MAC/replay/route-header security rejects: only the former participates in congestion feedback. RTT state uses packed EWMA (`srtt = (7*old + sample)/8`, variance `(3*old + |old-sample|)/4`), and minimum-RTT epochs last 256 ticks (16.384 seconds).

`CachedFeedbackCell` in `ds/src/gcra.rs` publishes two slots with a generation descriptor. A refresh writes the inactive slot and flips publication; a stale or in-progress refresh returns the previous generation instead of blocking. The shared fixed-point curve covers nominal, elastic headroom, mild queueing and heavy congestion, including the 0.25..0.35 jitter gap without elastic borrowing. Q8 encoding is nearest, ties-up.

## GCRA meters

`GcraMeter` is an 8-byte theoretical-arrival-time (TAT) meter using CAS retry; it is lock-free, not wait-free. For cost `c`, rate `r`, and burst `b`, it computes nanosecond increment `c*1e9/r` and tolerance `b*1e9/r` with wide checked arithmetic. Decisions are:

- `Allowed` when the next arrival is within tolerance;
- `Pace { wait_ns }` when it is within `max_pace_ns`;
- `Throttle { retry_after_ns }` for oversize cost, zero rate/burst, overflow, or excessive wait.

Zero cost and unlimited rate (`u64::MAX`) allow without reservation. Reservations install debt by CAS and can be committed or cancelled. `rebase_debt` preserves outstanding debt across live rate changes, and `reset_if_idle` clears an expired TAT. Cancellation never moves TAT below `now_ns`.

The pure feedback and GCRA modules are used by the mesh telemetry path. Their host tests prove arithmetic and state transitions, not a universal congestion-control outcome.

## SIMD safety

`ds/src/setops.rs` keeps scalar bitmap `and`, `or`, `andnot` and array intersection behind one seam. `ds/src/setops_simd.rs` holds AVX2 and NEON kernels for the 8,192-byte bitmap containers.

- x86_64 enables AVX2 only after the CPU-feature/XSAVE decision; `qemu64` remains scalar.
- aarch64 uses NEON, mandatory on ARMv8, with EL1 FP/SIMD enabled.
- Kernel execution is inside the registered `fpu::with_simd` bracket, which parks user FP/SIMD state and masks IRQs. x86_64 issues `vzeroupper`; pager paths scrub their scratch registers.
- Inline `asm!` is intentional. `#[target_feature]` is not used because it can silently scalarize on the soft-float x86_64 target and is ABI-unsound on aarch64.
- The scalar reference and vector path are compared bit-for-bit, including cardinality, in host tests and `selftest_simd_matches_scalar`.

The unsafe SIMD module is a sibling of the safe `setops` and `roaring` modules because `forbid(unsafe_code)` propagates to submodules. This is a safety boundary, not permission to introduce vector instructions elsewhere.

## Evidence and verification boundaries

This page was checked against the current canonical source; no test suite was rerun solely for this documentation update. The table separates current implementation from the venues and boundaries that remain unverified.

| Area | Implementation | Host evidence boundary | QEMU aarch64 | QEMU x86_64 | minimega | Physical | Remaining work |
|---|---|---|---|---|---|---|---|
| TPHT, slabs, sets, wait queues, bulk/LZ4 | **Current implementation** | Host suites include `cargo test -p ds` plus bulk, IdSet64, rate-ring, GCRA, and `port` integration tests; not rerun here | Not claimed by this page | Not claimed by this page | Not established by this page | Not established by this page | Miri-scale and architecture-specific interleavings remain separate evidence |
| Sealed pager and SIMD | **Current implementation** | Host suites include `cargo test -p port --test aead_pager_test` and `ds` SIMD/scalar equivalence tests; not rerun here | Pager selftests exist in current boot paths; not rerun here | Same; not rerun here | Not established by this page | Not established by this page | Keep vector feature detection and fault-context restrictions tied to guest runs |
| NUMA and swap | **Current implementation** | Host suites include `cargo test -p port --test numa_test --test two_tier_swap`; not rerun here | Swap apps are listed in the root README; not rerun here | Same; not rerun here | Not established by this page | Not established by this page | Host block models are not power-cut or physical durability evidence |
| Rate ring and GCRA | **Current implementation** | Host suites include `ds/tests/rate_ring.rs` and `ds/tests/gcra.rs`; not rerun here | `docs/mesh-telemetry/VERIFICATION.md` records two aarch64 HVF two-guest telemetry passes and two 1000-probe soak passes as historical evidence | The x86_64 app is registered but requires an x86_64-linux venue; not run by this page | **Pending** in the telemetry ledger | **Pending** in the telemetry ledger | Shaping, security-flood, quiescence, x86_64, fleet, and physical evidence remain distinct gates |

This documentation pass did not execute QEMU, minimega, or physical hardware. The telemetry ledger is [docs/mesh-telemetry/VERIFICATION.md](../mesh-telemetry/VERIFICATION.md); it separates host, QEMU, fleet, and physical evidence and is not a universal performance guarantee.
