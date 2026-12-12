# Phase 13: Storage Engine and Cluster Permission Suites - Context

**Gathered:** 2026-12-07, for its first plan alone (13-01).  The
phase's other work — the engine, the permission suites, the scale — is
not planned yet; this file records what plan 13-01 rested on and what it
decided, and is extended when they are.

**Decided:** 2026-12-07 — the owner's word that pulled the block device
forward, a plan approved with its two defaults (D-01 and D-02), and, at the
landing, the deferral of four findings and the fourth's fix (D-06).  D-07
(2026-12-08) is the owner's standing word at plan 06-01's landing and three
decisions.

The owner's word that started the plan (2026-12-07, after plan 09-18
was landed and pushed): "I'd like to push main and then since were going
to work on std::od::fd, then we might want to implement virtio-blk
first, so we can actually persist to block storage via qemu/kvm
attached storage."  So the phase's first work is not the engine but the
device under it: a guest that keeps its bytes across a kill.

Every fact below was read in `main` at `d5ebd72` on 2026-12-07.

## Phase Boundary

The roadmap's goal: "Storage is content-addressed by BLAKE3 with
deduplication, snapshots and garbage collection, the cluster's
permission, lease and federation behaviour is verified on a 12-node
testbed, and the engine is sized for the owner's target."  Nineteen
requirements in `.planning/REQUIREMENTS.md` when this plan began:
STOR-01 to STOR-07 (the engine), STOR-08 to STOR-13 and SCALE-03 (the
owner's target, set 2026-11-27), PERM-01 to PERM-05 (the suites).  It
depends on Phase 5, Phase 6 and Phase 12.

**In, by plan:** 13-01, virtio-blk and `#S` — the block device the
engine and swap's disk tier will stand on: executed 2026-12-07 on the
branch `plan-13-01-virtio-blk` (its kernel half shown first as one diff for the owner's word, `13-01-DIFF.patch`; landed on `main` 2026-12-07 at the owner's word, "let's get everything into main and then push").  It adds a twentieth
row, **STOR-14** (the block device), and carries the storage half of
STOR-13.  The engine, the permission suites and the scale work are
unplanned.

**The owner's target for storage (SCALE-03, STOR-08 to STOR-13)** is
met in part by this plan and says where: a device's BAR and its DMA
above 4 GiB on a large machine (STOR-13's storage half, by the
high-frames gate).  The plan's six deferred kernel fixes — four findings
of the plan and two of plan 09-19 — are built and verified (2026-12-08) on the
branch `plan-13-deferred-fixes` over `main` at `2e47428`
(`13-01-DEFERRED-SUMMARY.md`; the kernel half one diff,
`13-01-DEFERRED-DIFF.patch`), and landed on `main` on the owner's standing word (D-07), the same day.
The store's own size, its names and its large
directories are the engine's plans.

## What the first plan found before it planned (2026-12-07)

Measured on QEMU 11.1.2, on the gates' machine shape (the gate's NIC,
then one 64 MiB raw disk), before any kernel booted with a disk:

| Machine | Slot | `virtio-blk-pci` | `-non-transitional` | INTx | BARs |
|---|---|---|---|---|---|
| x86_64 q35 | 3 | `0x1001` | `0x1042` | INTA (GSI 23 by `root_route`) | BAR4 mem 16 KiB, BAR1 mem 4 KiB, BAR0 I/O 128 B (transitional only) |
| aarch64 virt | 2 | `0x1001` | `0x1042` | INTA (SPI 5 in the DTS) | same |

Read in `main` at `d5ebd72`:

- `port/src/virtio.rs` was modern-only and INTx-only; its ring was
  net-shaped (two-descriptor chains, a 12-byte header) and `negotiate`
  took one fixed net mask.
- Both arch drivers knew one device and one IRQ arm; aarch64's walk
  stopped at the NIC.
- The kernel had no `#S`.  `port/src/swap.rs` carried an unattached
  block seam.  No gate attached a `-drive`.
- The queue is 256 entries (the device's `queue-size` property, the
  transport's `MAX_QSIZE`).
- **Not measurable before the first bind:** the host's features.
  `x-query-virtio-status` makes this QEMU abort.  The first bind's
  line was the first reading, and the same on both architectures:
  offered `0x10130007e54`, negotiated `0x100000a00` — the driver takes
  VERSION_1 (32), FLUSH (9) and CONFIG_WCE (11), and refuses every
  other bit: SEG_MAX, GEOMETRY, BLK_SIZE, TOPOLOGY, DISCARD,
  WRITE_ZEROES and the rest are offered and not taken.  RO (5) is not
  offered: the gates' disks are writable.
- qemu virt's device tree gives a disk's INTA the SPI `3 + slot mod 4`,
  so a later slot is not a higher number: the NIC at slot 1 has INTID
  36, the disks at slots 3 and 4 have 38 and 35.

## Decisions

- **D-01 (2026-12-07): both device ids, through the modern interface.**
  A default taken at planning (its question went unanswered) and
  approved with the plan.  The transitional `0x1001` offers the same
  modern BARs, and the owner's own mesh test plan uses plain
  `virtio-blk-pci`.  Modern-only (`0x1042`, as the NIC is since its
  D-03) was the alternative.
- **D-02 (2026-12-07): the plan's scope is the driver, `#S` and the
  persistence gate.**  Swap's disk tier (MEM-22's fd attach) and a
  filesystem are their own plans.  Harvey's `kfs` is not built in the
  supply on this host and is in no manifest.
- **D-03 (2026-12-07, written in the plan): the cache.**  CONFIG_WCE,
  when offered, sets the device's write-back byte to 0 — write-through,
  since Plan 9 has no fsync and `#S` is where a guest keeps what must
  survive a kill.  Without CONFIG_WCE a FLUSH follows every write.  A
  disk that offers neither is refused: nothing could promise that its
  writes persist.
- **D-04 (2026-12-07, the owner's standing rule applied to this plan):**
  the kernel half (`port/`, both arches, their config TOMLs) goes on its
  own branch and is shown as one diff (`13-01-DIFF.patch`); it lands at
  the owner's word.  The gate side does not wait for it.  Nothing is
  pushed without a word.
- **D-05 (2026-12-07, taken in the plan):** one transfer at a time a
  unit, and 4 KiB of bounce a request — the cost measured in the gate
  under KVM and TCG and recorded, not optimized (`13-01-SUMMARY.md`).
- **D-06 (2026-12-07, the owner, at the landing):** four kernel findings the plan reported are deferred to after factotum lands, and the fix of the fourth is approved in shape for the same time — "We do want to address these at some point, perhaps after factotum lands" and "excellent, I like that plan to fix errors, let's do that after factotum lands" — the union directory's listing, errstr(2)'s write half, `#c/sysname` and namec's walk refusals (`deferred-items.md`: each with its mechanism, the donor's own behaviour and the fix's shape).
- **D-07 (2026-12-08, the owner, at plan 06-01's landing):** the standing
  word "land factotum branch onto main and push, don't run verify-all.sh
  until after the four Phase 13 deferred kernel fixes land. Don't ask for
  my approval to land the four deferred kernel fixes into main and pushing.
  Leave `USER-05` unticked until `aarch64`. Before you start on the deferred
  items, list for me the remaining Phase 9 steps" — and, on that list, with
  the two kernel findings of plan 09-19 that stood beside the four, three
  decisions: "1. aarch64 factotum and USER-05 tick should all fold into
  09-14. 2. Make sure STD-04 follows what is actually built. 3. the
  unmount findings do join the fix list. Let's get started".  So D-06's four
  are six — the list is `deferred-items.md`'s items 1 to 6 — and they are
  built, each its own commit and red first, on the branch
  `plan-13-deferred-fixes` over `main` at `2e47428` (`0711c42` to `c6c1c66`;
  `13-01-DEFERRED-SUMMARY.md`, `13-01-DEFERRED-RED.log`, the kernel half one
  diff in `13-01-DEFERRED-DIFF.patch`); they land on `main` and push on that
  standing word the same day, without asking, and the landing pass
  `verify-all.sh` ran green on the landed tip after them, the same day.  The second and third decisions are records: REQUIREMENTS'
  STD-04 line reads as built (`rfork(RFPROC|RFMEM|RFNOWAIT|RFSTACK)`, the
  descriptor group shared — its tick stays the owner's), aarch64's Rust
  factotum and `USER-05`'s tick are plan 09-14's, and 09-19's three pinned
  kernel findings are marked fixed where they stood as open.  Two things in
  the namec fix are not the shape D-06 approved and are the owner's to keep
  or undo, both put to them in the summary: the `devmnt` walk passthrough,
  which the word was to ask about again, and a union's trying every member
  on any refusal, as the donor does.  One sentence of the fourth item's
  text was wrong and is corrected in place, dated.
- **D-08 (2026-12-11, taken in plan 13-02): the engine crates.**  `venti/`
  and `fossil/` are workspace members, `no_std + alloc`,
  `#![forbid(unsafe_code)]`, with `crypto` and `ds` by path and no other
  dependency.  R4's static edge — "only `port` may depend on crypto/ or
  ds/" — checks only `port`, `aarch64`, `x86_64` and `riscv64`
  (`xtask/src/lintcontract.rs:351`); the engines are not kernel crates, so
  the direct edge is theirs, and when the engine is mounted in the kernel
  that edge runs through `port`, which R4 already permits.  A future engine
  dependency (13-05's codec) still passes the package-legitimacy gate and a
  `gate="blocking-human"` checkpoint before `cargo add`.
- **D-09 (2026-12-11, taken in plan 13-02): the score.**
  `Score = [u8; 32] = crypto::mac::blake3_hash(plaintext)`, computed before
  compression, over the uncompressed block; no second hash and no new hash
  dependency.  "Parallel BLAKE3 Merkle" is the tree mode the pinned crate
  already implements, and the pinned feature set (`pure`, every `no_*`
  SIMD feature off, `crypto/Cargo.toml`) runs the portable backend, so host
  and guest score the same bytes the same way.
- **D-10 (2026-12-11, taken in plan 13-02): the 64-byte tag, the nonce
  dropped.**  `TagEntry` is exactly 64 bytes: `blake3_tag: [u8;32]`,
  `offset: u64` (byte offset within the 64 KiB super-block),
  `compressed_size: u64`, `original_size: u64`, `block_type: u8`,
  `compression_algo: u8`, `_reserved: [u8;6]`, compile-time asserted.  The
  guide's AC superset `nonce: [u8;12]` is dropped: encryption at rest is not
  this layer, and 32+12+8+8+8+1+1 does not fit 64.  The reversible
  alternative is an 80-byte record (32+12+8+8+8+1+1+10) if the owner later
  wants a per-block nonce; it is recorded here so the decision can be
  reversed before any store image exists.
- **D-11 (2026-12-11, taken in plan 13-02): two folds, two levels.**  The
  head is `feistel::split(head_fold(score), index_bits).0`, where `head_fold`
  is score bytes 0..8 LE; the chain key is `chain_fold(score)`, bytes 8..16
  LE.  The first fold chooses the head because a 64-bit collision is
  ordinary at the target size — 300 TiB at 64 KiB is 4,955,731,456 blocks,
  where the birthday expectation of a 64-bit collision is already ~0.7 — and
  `ChainedTphtOverflow` refuses a duplicate full `u64` key, so the second
  fold is the chain key and the four score words in the value are the
  full-score check.  A collision on both folds (a 128-bit hint, expected
  only past ~2^64 blocks) is refused as `HintCollision` rather than
  conflating two blocks; every candidate match compares all four words.
  The guide's "16M heads" counts one-byte heads; the ds chain head is
  `u16`, so the same **16 MiB** floor is **8,388,608 heads**, and the rule
  is reversible to 32 MiB / 16M heads at the owner's word (the arithmetic
  is in `IndexPlan`, and the capacity limit — an in-memory index cannot
  cover 300 TiB, so `put` returns `IndexFull` at the named capacity — is
  stated there and put to the owner).
- **D-12 (2026-12-11, taken in plan 13-02): the on-disk geometry.**  A
  4 KiB header at offset 0 (magic `R9VENTI1`, version 1, block size,
  `arena_shift`, `block_count`, `tag_start = 64 KiB`, `arena_start`,
  `next_block`, and a BLAKE3 checksum over the whole 4 KiB with the checksum
  field zeroed); 64 KiB of zero padding so the tag region is 64 KiB-aligned;
  one 1 KiB tag slab per data super-block (`tag_start + block * 1024`); the
  arena after the tag region, 64 KiB-aligned.
  `block_count = floor((size - 64 KiB) / (64 KiB + 1 KiB))`, rounded down to
  a multiple of 64 — 300 TiB gives exactly 4,955,731,456 super-blocks and a
  16 MiB device gives 192.  Arenas are implicit fixed ranges of
  `1 << arena_shift` blocks (default 24, 1 TiB), so a block's arena and
  arena-local index are a shift and a mask, not a table — the shape GC's
  per-arena Roaring sets need at 300 TiB.  The tag region is not zeroed at
  format (a 300 TiB image would need 4.9 GB of slab pages); every new
  super-block zeroes its own 1 KiB slab before its first tag, so a replay
  below `next_block` can never read a stale tag.  Two named-root slots
  (Fossil's filesystem root, the snapshot table's) live in the header from
  the start, so 13-03/13-04 need no format change.
- **D-13 (2026-12-11, taken in plan 13-02): the seam and the ordering.**
  `BlockDevice` is the only device edge: `read_at`/`write_at`/`flush` over
  `u64` byte offsets and lengths and `size() -> u64`; no `std::fs` in the
  core.  A put writes payload, flushes, writes the tag, flushes, and
  rewrites the header only when `next_block` moves, so a tag never names
  bytes the device was not told about.  Crash consistency beyond that
  ordering is not claimed.  A new super-block's 1 KiB slab is zeroed before
  its first tag, so a replay can never read a stale tag out of a region the
  format pass did not touch.
- **D-14 (2026-12-12, taken in plan 13-03): the file tree.**  A file is a
  Merkle tree of 64 KiB Venti blocks: `BlockType::Data` leaves and
  `BlockType::Pointer` nodes of 2,048 `Score`s (64 KiB / 32).  The root is a
  single `Score` in the directory entry; a zero score is a hole and reads
  as zeros without a store lookup.  Depth is the smallest `d` with
  `2,048^d >= blocks` (0 for a file that fits one data block, and 5 is the
  most a `u64` byte size can need); a depth change is one new root pointer
  block whose first entry is the old root, repeated when a sparse write
  jumps several levels.  A write touches only the blocks on its path:
  partial blocks are read-modify-write (a hole reads zeros), data blocks
  are put, then the pointer path is rewritten bottom-up.  `put` reporting
  the block already present keeps the existing score; dedup is the store's.
  A directory's compaction may shrink the file below its old depth, so
  `tree::build` constructs a fresh tree from bytes for that one case; it is
  otherwise the same format.
- **D-15 (2026-12-12, taken in plan 13-03): the directory format.**  A
  `R9DIR1` 16-byte header (magic 6, version 1, reserved 1, the file's own
  `u64` byte length) and an append-only log of records: `rec_len: u16`
  (the whole record padded to 8), `kind: u8` (0 tombstone, 1 file, 2 dir),
  `name_len: u16`, the name bytes, `score: [u8;32]`, `size: u64`,
  `mtime: u64`; `name_len <= 16_384`.  A live record's `rec_len` is at least
  the 53-byte fixed part plus its name.  **A tombstone is written in place
  over the record it kills**, not appended: it keeps the record's `rec_len`,
  sets `kind` and `name_len` to 0 and clears the score/size/mtime, so the
  plan's "`name_len` is 0 there" holds and a lookup from the end never
  matches it.  A rename appends the new record and saves it before it
  tombstones the old record; a remove tombstones the one record; a non-empty
  directory refuses removal with namec's words.  Lookup scans from the end
  (newest wins) and compares names as bytes, never as strings.  Compaction
  triggers when garbage — tombstones plus superseded same-name records —
  passes half the file, and rewrites the newest live record per name in
  file order.  The header's size field is the deviation the root needs:
  `user_root` names a score and not a length, so the root directory's length
  lives in its own header and every directory save rewrites those eight
  bytes; child directories also carry it (the parent record's size is
  checked against it on load).
- **D-17 (2026-12-12, taken in plan 13-04): GFS two-tier retention.**
  `Retention { sons: 7, fathers: 4 }` — the Plan 9 `fossil` defaults, an
  open option the owner can change without a format change (13-07 sets it
  from the machine rule). `plan_retention(rows, retention)` is a pure
  function of the rows and the policy: no clock is read. The windows end at
  the newest epoch in the table — the last `sons` daily buckets
  (`epoch / 86_400`) and the last `fathers` weekly buckets
  (`epoch / 604_800`) — and in each bucket the latest row is kept (largest
  epoch, ties by the lexicographically greater name). The two tiers are
  independent and their winners are unioned, so a week's representative can
  be older than the seven-day window: that is the Father saving the week.
  The row just committed — the last row in table order — is always kept,
  whatever epoch its caller passed, so a commit can never vanish; a dropped
  row leaves the table in the same write that drops it. The live root is not
  a table row and is never droppable.
- **D-18 (2026-12-12, taken in plan 13-04): the snapshot table.**  One Venti
  `BlockType::Meta` block named by the header's `aux_root`, so GC marks it
  as a leaf and never mistakes it for a directory.  The header is 16 bytes:
  magic `R9SNAP1` (7), version 1, and the row count as a `u64`.  A row is
  unpadded — `rec_len: u16` (the whole row, `45 + name_len`), `epoch: u64`,
  `level: u8`, `name_len: u16`, the name, `root: [u8;32]` — with names to
  `dir::MAX_NAME` and `MAX_ROWS = (BLOCK_SIZE - 16) / 45 = 1,456`;
  `TableFull` past it, `NameTooLong` past 16,384.  A commit appends its row,
  applies the retention plan, and writes the survivors as one new block, so
  a dropped snapshot leaves the table and `surviving_roots()` in the same
  commit.  Newest wins by name on lookup (scan from the end).  `decode`
  bounds-checks every `rec_len` and `name_len` before a slice and refuses a
  malformed row as `CorruptSnapshot(index)`; a bad header is
  `Corrupt("the snapshot table's ...")`.  Because a real compression codec
  arrives in 13-05, `commit` passes its level to the store through
  `put_with(PutOptions { block_type, level })` and the store's compressor is
  replaceable (`set_compressor`), both additions to `venti/src/store.rs`:
  `put` keeps its meaning (level `Three`), and the recorder in the host
  tests installs itself to prove the level and read the tag's
  `COMPRESS_NONE` byte.
- **D-19 (2026-12-12, taken in plan 13-04): the snapshot view.**  `Fs::at(root)`
  returns a `SnapshotView` holding a shared `&Fs` and the root's score and
  size, discovered from the root directory's own header; `read`, `lookup`
  and `list` resolve paths at that root through a zero-capacity local cache,
  and `write`, `create`, `mkdir`, `rename` and `remove` each return
  `ReadOnly` — the live `Fs` is untouched by a view, and there is no
  ownership shape in which it could write through.  Beside the view,
  `Fs::surviving_roots()` is the exact mark set 13-06's GC walks: the live
  root first, the snapshot table's own block second, then every retained
  snapshot's root newest first, deduplicated by score; it returns
  `Result<Vec<Score>>` rather than the plan's bare `Vec` because a corrupt
  table must refuse — a silently short set would let GC free blocks a
  snapshot still names (T-13-11).
- **D-20 (2026-12-12, taken in plan 13-05, the owner's word): the codec.**
  The Venti store's Zstd codec is `structured-zstd 0.4.4`, pinned exact and
  trimmed to `default-features = false, features = ["kernel-scalar"]` — the
  crate refuses its SIMD tiers on the soft-float none-elf targets.  It is
  Apache-2.0, pure Rust, `no_std`, zero mandatory dependencies and no build
  script, and it built with exactly this feature set for
  `lib/x86_64-unknown-none-elf.json` and `lib/aarch64-unknown-none-elf.json`
  on the pinned `nightly-2026-01-30` (probe and package-legitimacy record in
  `13-COMPRESSION-DECISION.md`).  It stays behind `compress::Compressor`; no
  crate type reaches `store.rs` or the format.  Recorded deviation: the codec
  allocates its frame internally once per put — the zero-heap ideal is not
  literally met by any real Zstd crate — while the store's own compression
  scratch is one `BLOCK_SIZE` buffer and decompression writes into a buffer
  sized exactly from the tag's validated `original_size`.
- **D-21 (2026-12-12, taken in plan 13-05): level 3 ingest, 9-15 only in
  consolidation.**  Every `put` requests `CompressLevel::Three`; `put_with`
  passes the caller's level through.  `ConsolidationPolicy::default()` is
  `below_occupancy_pct: 40, target: CompressLevel::Nine` (the 9-15 band's
  floor), and `plan(arena, occupancy_pct, live_blocks)` returns `Some` only
  when `occupancy_pct < 40` and at least one live block exists; at or above
  40%, or empty, it is `None`.  The plan is pure and deterministic, lists the
  arena-local indices in the caller's order, and `reencodes_under(None)` is
  false: with `NoCompressor` the plan exists but the rewrite re-encodes zero
  bytes.  The rewrite itself is 13-06's.
- **D-22 (2026-12-12, taken in plan 13-05): the incompressibility fallback is
  exact.**  If the codec's output is not smaller than the plaintext
  (`compressed_size >= original_size`), the block is stored raw and tagged
  `COMPRESS_NONE`; a reader never sees a compressed tag over a non-smaller
  block.  The score is BLAKE3 over the plaintext, computed before
  compression, so dedup and the score are identical across compression
  states.  `PutOutcome::stored_raw` names why a put stored raw: `NoCodec`,
  `NotSmaller`, or `Codec(error)` (a codec failure is not fatal).  `get`
  takes `original_size` from the tag — `TagEntry::decode` already bounds it
  to 64 KiB and `offset + compressed_size` to the super-block — allocates
  exactly it, dispatches on `compression_algo`, refuses an algorithm this
  build does not carry, and refuses a malformed frame never handing back a
  partial plaintext (T-13-13).
- **D-23 (2026-12-12, taken in plan 13-05, the owner's word): the licence
  file ships with every release.**  The owner's condition, verbatim:
  "whenever you ship binaries/images (or vendor the crate), you must include:
  A copy of the Apache-2.0 license text, and the contents of structured-zstd's
  NOTICE file (e.g., in a NOTICE or THIRD_PARTY_LICENSES file shipped with
  releases)."  The repository root now carries `THIRD_PARTY_LICENSES.md`: the
  full Apache-2.0 text from the packaged `LICENSE`, and the record that the
  published `structured-zstd 0.4.4` package contains **no NOTICE file** (its
  README refers to an upstream `NOTICE`, absent from the crate), with the
  crate's licence metadata quoted verbatim instead.  Any release binary or
  image that carries the crate must stage the file; 13-08/13-09 carry the
  image half.  Reproducing the upstream NOTICE is a separate owner's word,
  never a silent reconstruction.
- **D-24 (2026-12-11, taken in plan 13-06): per-arena sets.**  `ArenaPresence`
  and the mark's `Referenced` are one `RoaringBitmap` per arena over
  arena-local block numbers, keyed by a `BTreeMap`; `PurgeSet = presence \
  referenced` is computed per arena, and a run never crosses an arena
  boundary.  The shape is forced: a 300 TiB store is ~5.0 billion blocks, past
  `ds::roaring`'s `u32` key, while a 1 TiB arena is 2^24 blocks.  One arena is
  in memory at a time; `ArenaPresence::blocks` is the arena's capacity and the
  occupancy denominator, while presence scans only blocks below `next_block`,
  in 64-slab / 64 KiB chunks.  A block with a non-zero `blake3_tag` is live,
  and a tag that does not decode keeps its block live — an unreadable tag must
  never make a purge.  A super-block holds up to 16 tags; the purge is at
  super-block granularity, so one referenced tag keeps the block and its other
  tags.  `format::format_with_arena_shift` is the tests' small-arena knob
  (shift 8), never a production default.  The cost is stated: presence reads
  `next_block` tag slabs store-wide, not one arena's whole tag region.
- **D-25 (2026-12-11, taken in plan 13-06): mark or nothing.**  A sweep
  measures presence, then marks every surviving root to completion, and a
  missing or unreadable root or pointer child, a pointer block that is not
  64 KiB, and a directory that does not parse all return `MarkIncomplete`
  before the first tag clear or trim: a GC that cannot see everything purges
  nothing.  The mark is the caller's, passed to `VentiStore::sweep` as its
  final callback, because the directory walk needs Fossil's `dir` parser and
  `venti` must not depend on `fossil`; `fossil::gc::mark` is that callback and
  `surviving_roots()` is its input.  The visited set is `Referenced` itself,
  so a block shared by two roots is visited once, and a parsed-root list stops
  a corrupt record naming its own root from recursing for ever.  Fossil never
  writes `BlockType::Dir` — a directory is a file of records, tagged
  `Data`/`Pointer` like any file (D-14/D-15) — so the kind comes from the
  caller: the roots are directories and a record's `kind` names its child.
  The `Dir` tag byte stays reserved.  `sweep(roots, mode, policy, mark)`
  therefore has one more argument than the plan's sketch; its roots, mode and
  policy are the plan's.
- **D-26 (2026-12-11, taken in plan 13-06): re-encode in place by score.**
  `VentiStore::reencode(score, level)` reads the plaintext (which validates
  the payload and the score), compresses at `level` with the installed
  compressor, writes a new super-block, writes the new tag, makes the header
  durable when the block opened, points the index at the new tag and only
  then clears the old one.  The score is BLAKE3 over the plaintext and is not
  recomputed from the compressed bytes, so it does not move and no tree that
  names it is touched.  Under `NoCompressor` the re-encode is a
  tag-preserving no-op: the policy's plan is still recorded
  (`consolidation_planned`), and zero bytes change.  `sweep` runs
  consolidation before presence and the mark, only for an arena below the
  policy's 40%, and only in `Apply`; `PlanOnly` records the plan and writes
  nothing.  **The old tag is cleared by the re-encode, so the old block leaves
  presence and the purge cannot see it**: `consolidate` therefore collects
  the old blocks it emptied (re-read after the arena's re-encodes, so a block
  whose slab still holds a new or other tag is kept), and the sweep unions
  them into that arena's purge plan so the one TRIM path reclaims their
  ranges.  A `reencode` that moved the index but left the old tag live is
  caught by the direct test; through a sweep it would double-count the block
  instead, so the direct test is the guard.  The plan's phrase "the old
  entries are already unreferenced when the purge runs" is met in the form
  that matters: the old blocks are empty by the time the plan is built, and
  their bytes are trimmed in the same pass.

**Plan 13-07's numbering:** the plan names its three decisions D-26 to
D-28; 13-06 had already taken D-26, so they are recorded as D-27 to D-29,
and plan 13-08's three (the plan's D-29 to D-31) as D-30 to D-32, with its
image-source decision as D-33.  Plan 13-09's gate decision, written as D-32,
therefore shifts to D-34.

- **D-27 (2026-12-12, taken in plan 13-07): one budget, three shares.**
  `SizingPlan::for_store(store_bytes, arena_shift, budget_bytes)` divides
  the caller's explicit budget.  The index gets `budget / 2`, but never less
  than its own 32 MiB minimum (the 16 MiB two-byte-head floor plus a 64-bank
  pool; `plan_index`'s floor and rule are 13-02's and are unchanged).  The
  Fossil cache gets `max(1 MiB, budget / 8)`, reduced toward 1 MiB if the
  parts would otherwise exceed the budget; GC's presence gets one arena's
  bitmap, `max(1 MiB, 2^arena_shift / 8)` — 2 MiB at the default shift 24 —
  and 1 MiB is reserved.  The cache yields first; the index and the presence
  are never reduced, and a plan never clamps silently.  The store's block
  count, from `Geometry::new`'s one formula, sets the index's want, not a
  boot-image constant.  A 40 MiB budget therefore opens with the 16 MiB
  head floor and a 5 MiB cache: the plan's phrase "a 20 MiB index share"
  cannot reach the floor under `plan_index`'s half-the-budget head cap, so
  the index's minimum is honoured and the cache yields.  `mount_report()`
  prints the store, index, cache and presence lines in the shapes 13-08 and
  13-09 grep, plus the index's `rule` verbatim.
- **D-28 (2026-12-12, taken in plan 13-07): fail closed.**  `OpenOptions`
  requires `budget_bytes` and carries an optional `SizingPlan`; `open` builds
  the plan when absent and refuses a plan whose store size, block count or
  arena shift differs (`PlanMismatch`), never re-planning silently.  A budget
  below the structures' floors is `NoMemory { needed, budget, structure }`.
  `OpenReport` carries the plan, and the caller prints it (the `ventitest`
  program in 13-08/13-09).  `Fs::open_with(plan)` sets the store and the
  cache from the plan; `Fs::open` keeps the 13-03 options for tests but rides
  the same plan, so the existing test budgets moved from 32 MiB to 64 MiB
  (the index's 32 MiB minimum plus 2 MiB presence, 1 MiB cache and 1 MiB
  reserve).
- **D-29 (2026-12-12, taken in plan 13-07): the host sparse-file proof.**
  `venti/tests/scale.rs` formats a 300 TiB `FileDevice` — a `create_new`
  temp file truncated to `329,853,488,332,800` bytes — and asserts
  `Geometry::block_count = 4,955,731,456 > u32::MAX`; puts five interleaved
  blocks so five tags live in five super-blocks at addresses past 4 GiB;
  reopens and reads them all back, asserting the replay is five slabs and
  not the store's billions; asserts the last block's tag address is past
  4 GiB; and asserts the file allocated 65,536 bytes after the format and
  409,600 bytes after the blocks and the reopen (this worktree's APFS,
  94–97 ms in the plan's runs).  The `FileDevice`'s `Drop` removes the path
  and the test asserts its absence.  The in-guest leg (13-08/13-09) repeats
  the proof over `#S`.
- **D-30 (2026-12-12, taken in plan 13-08): `ventitest`, the device and the
  budget.**  The program takes the leg name and a budget in MiB (`mount 64`,
  `scale 64`, `names 64`, `dirs 64`; 64 MiB leaves room in the gate's 256 MiB
  guest).  `SdDevice` is the whole device seam — `BlockDevice` over
  `#S/sdF0/data`, seek/read/write through `std::fs`, its size from the file's
  end, `flush()` `Ok` because `#S` is write-through (D-03) and `trim`
  `Unsupported` (no DISCARD).  The mount leg formats, prints every
  `SizingPlan` mount-report line after the program's own `ventitest: ` prefix
  (so the gate can grep `venti: index` and `gc: presence`), puts and gets
  three 64 KiB blocks and sets and reads the user root.  `VENTITEST_DEVICE`,
  when set, names the device file instead of `#S/sdF0/data`: it is the host's
  seam for the reds and green runs in `13-08-RED.log`, and the gate never sets
  it.  The program builds by `cargo xtask std` into
  `target/std/x86_64/ventitest.elf`; the chain manifest stages it at
  `/amd64/bin/ventitest` and the image is 75 members (D-33).
- **D-31 (2026-12-12, taken in plan 13-08): the STOR-09 reading.**  The file
  is `1 TiB + 4 GiB + 1 MiB` = 1,103,807,643,648 bytes.  The 8 × 64 KiB
  written extents are distributed three at offset 0, three at 4 GiB + 64 KiB
  and two at `size - 128 KiB` (the last terabyte; all eight stay inside the
  file).  The whole file is then read in 64 KiB chunks: 16,842,768 chunks,
  every byte compared — 524,288 written bytes against `pattern_at(offset) =
  (offset as u8) ^ 0x5A`, and 1,103,807,119,360 hole bytes against zero —
  then removed and `lookup` is `NotFound`.  The host measurement is 320.8 s
  (CPU-bound: 312.5 s user), the number 13-09 sizes its TCG timeout from; no
  size or read is shrunk without the owner's word, and 13-09's 2,400 s
  starting point is expected to be too small under TCG.
- **D-32 (2026-12-12, taken in plan 13-08): the names and dirs legs.**  The
  2,100-byte element name is created, found, renamed to a second 2,100-byte
  name and removed; the path of three 700-byte components (2,102 bytes) is
  three directories/files deep, found, renamed and removed; the 16,384-byte
  maximum name is created, found and removed, and a 16,385-byte name is
  `NameTooLong`.  The maximum name is addressed as a bare name (no leading
  slash): `/` + 16,384 bytes is 16,385 and `PATHMAX` is 16,384, a finding of
  the leg.  `dirs` creates `f00000`..`f09999`, checks the listing count and
  exact name set, looks each up, renames 100 (`g00000`..`g00099`), removes
  all, lists empty, and asserts the root directory compacted to its 16-byte
  header (`646,416` bytes without compaction is the red).  Host timings:
  names 7 ms, dirs 22.5 s.
- **D-33 (2026-12-12, taken in plan 13-08 at the owner's word): the workspace
  image source and the licence staging.**  The owner's D-23 condition needs
  `THIRD_PARTY_LICENSES.md` in the same commit that stages `ventitest`.  The
  named `[[file]] source = "tree"` entry was rejected — `Source::Tree` is a
  Harvey-tree `[[tree]]` directory expansion, with no single-file form — so the
  owner directed the engine extension: `xtask/src/image.rs` gains
  `Source::Workspace`, one workspace-relative file.  Validation rejects an
  absolute `from`, `.`/`..` components and `replaces`/`test`/generator fields;
  staging requires a regular file whose resolved path stays inside the
  workspace and defaults the mode to `0644`; a workspace member is r9-owned in
  the reference comparison (like a `rust` build), never a difference.  The
  chain manifest stages `/amd64/bin/ventitest` (`rust`) and
  `/lib/THIRD_PARTY_LICENSES.md` (`workspace`, `0644`); `suite.toml` is
  regenerated by `cargo xtask std-upstream-manifest`.  The image is 75
  members, sha256 `af84e1e0…` (per bake; mkpaqfs embeds a time, the members are identical across runs); the staged licence compares byte-for-byte with
  the root file (13,358 bytes, sha256 `bbc489607e762cb968aa1a59633ebe60d1feae742f867ea76bc61c72da5ba289`).
  The compare-reference check names both new members r9-owned; its only
  differences are the two pre-existing deliberate Harvey additions
  (`hipconfig` and `ramfs`), as before.

- **D-34 (2026-12-12, taken in plan 13-09): the live gate is one boot, four
  legs, killed.**  `boot-r9-venti-scale-x64` creates one 300 TiB raw sparse
  image with `truncate -s 300T`, attaches it at virtio-blk slot 3, boots the
  chain ISO once at 256M and types `/bin/ventitest mount|scale|names|dirs 64`
  at rc; each leg formats a fresh store on the same image.  The driver pins
  the guest's own `#S/sdF0/data: 329853488332800 bytes` line, the mount
  report's `venti: index` and `gc: presence` lines, each leg's `elapsed LEG
  MS` and `ventitest: PASS LEG`, and the scale leg's exact read-back:
  `read 16842768 chunks back (524288 written bytes and 1103807119360 zero
  bytes compared) ok`.  A different read line fails at once — the full
  1 TiB + 4 GiB + 1 MiB read is never weakened.  Timeouts are from 13-08's
  measured host leg (D-31): mount 120 s (the plan's floor; measured 3 ms),
  scale 5,000 s (320.835 s x 10 TCG x 1.5 = 4,812 s, rounded; 13-08's own
  note says its 2,400 s starting point is below a 10x factor), names 300 s
  (measured 7 ms), dirs 600 s (22.469 s x 10 x 1.5 = 337 s, rounded).  QEMU
  is killed after the last PASS; the image, ISO and capture are kept on
  failure and the image is removed on pass.  The CI job is 180 minutes:
  the four stages' worst case is 6,020 s (100.3 min), the builds add
  ~30 min, and ~50 min remain.  The gate's transcript mode
  (`R9_VENTI_TRANSCRIPT`) replays the same pinning over a fixture; it is a
  host selftest, never the live leg and never named as one.  On this host
  (`aarch64-darwin`) the app is not exposed (it is `x86_64-linux`), so the
  live leg is pending CI or an x86_64-linux venue; STOR-09, STOR-11 and
  STOR-12 stay unticked until it runs.  A runner workspace on ext4 caps a
  file at 16 TiB: the gate stops with a named venue error rather than
  shrinking the image, and `R9_VENTI_IMG` can name a pre-made 300 TiB raw
  image on a filesystem that backs it (an image-format change, e.g. qcow2,
  is the owner's word).

### What the engine plan set decided (D-08..D-34)

- **D-08** — `venti/` and `fossil/` are workspace members, `no_std + alloc`,
  `#![forbid(unsafe_code)]`, with `crypto` and `ds` by path.
- **D-09** — `Score = BLAKE3(plaintext)`, computed before compression; the
  pinned pure backend scores host and guest the same.
- **D-10** — the 64-byte `TagEntry`; the guide's 12-byte nonce is dropped,
  and the reversible 80-byte shape is recorded.
- **D-11** — two folds: the head is score bytes 0..8, the chain key 8..16;
  a full 32-byte compare on every candidate; 16 MiB is 8,388,608 two-byte
  heads; the in-memory index's capacity limit is stated (`IndexFull`).
- **D-12** — the on-disk geometry: 4 KiB header, 64 KiB-aligned tag region,
  1 KiB tag slab per data super-block, implicit 1 TiB arenas, two root slots.
- **D-13** — `BlockDevice` is the only device edge; payload/flush, tag/flush,
  header only when `next_block` moves; no broader crash-consistency claim.
- **D-14** — the file tree: 64 KiB Data leaves, 2,048-score Pointer nodes,
  u64 offsets, zero score as a hole, depth 0..5.
- **D-15** — the directory: `R9DIR1` header, append-only records, byte names
  to 16,384, in-place tombstones, compaction past half garbage.
- **D-16** — the cache: a byte-bounded FIFO of block bytes, capacity an open
  option, reads only (13-03).
- **D-17** — GFS retention: the last 7 daily and 4 weekly buckets, latest
  row per bucket, tiers unioned, the last commit always kept, pure from epoch.
- **D-18** — the snapshot table: `R9SNAP1` header and unpadded 45+name rows
  in one Meta block at `aux_root`, 1,456 rows, corrupt rows refused.
- **D-19** — the snapshot view: `Fs::at(root)` is read-only; `surviving_roots`
  is the live root, the table block and every retained root, deduplicated.
- **D-20** — the codec is `structured-zstd 0.4.4`, exact-pinned,
  `kernel-scalar`, behind `compress::Compressor` (the owner's word).
- **D-21** — every put asks level 3; consolidation plans only below 40%
  occupancy at level 9; the plan is pure and a no-op under `NoCompressor`.
- **D-22** — `compressed_size >= original_size` stores raw and tags
  `COMPRESS_NONE`; `get` allocates exactly `original_size`.
- **D-23** — `THIRD_PARTY_LICENSES.md` carries Apache-2.0 and the no-NOTICE
  record; every release image that carries the crate stages it.
- **D-24** — per-arena Roaring presence/referenced; the purge is per arena
  and a run never crosses an arena boundary.
- **D-25** — mark or nothing: `MarkIncomplete` returns before the first tag
  clear or trim; `fossil::gc::mark` is the caller's callback.
- **D-26** — re-encode in place by score; the old tag's block joins the
  arena's purge plan so the one TRIM path reclaims it.
- **D-27** — one budget, three shares: index `budget/2` with a 32 MiB floor,
  cache `max(1 MiB, budget/8)`, one arena's presence, 1 MiB reserve.
- **D-28** — fail closed: `OpenOptions` carries the plan, a different store
  is `PlanMismatch`, a budget below the floors is `NoMemory`, never a clamp.
- **D-29** — the host proof: a 300 TiB `create_new` file formats at
  `block_count 4,955,731,456`, writes and reads past 4 GiB, reopens five
  slabs, allocates ~400 KiB and removes itself.
- **D-30** — `ventitest` takes a leg and a MiB budget; `SdDevice` is the
  whole `#S` seam; `VENTITEST_DEVICE` is the host-only red/green seam.
- **D-31** — STOR-09's reading: 1 TiB + 4 GiB + 1 MiB, 8 x 64 KiB extents,
  the whole file in 64 KiB chunks — 16,842,768 chunks, 320.8 s host.
- **D-32** — the names and dirs legs: 2,100-byte names and path, the 16,384
  maximum, 10,000 entries listed/renamed/removed and compacted to header.
- **D-33** — `Source::Workspace` stages one repository file so the chain
  image ships the licence beside `ventitest`; both members are r9-owned.
- **D-34** — the gate above: one boot, four legs, the 300 TiB image, the
  exact 1 TiB read-back, measurement-derived timeouts, and the live leg
  pending an x86_64-linux venue.
- **D-35 (2026-12-12, the owner): the live scale gate is manual only and
  never runs in CI.**  The owner has no hardware that can back a 300 TiB
  image, and CI must stay fast and cheap: "please don't run even a 1 TiB
  test in CI because I need those tests to run quickly and not consume
  many resources."  So the 180-minute `boot-r9-venti-scale-x64` CI job is
  removed; `nix/gates/venti-scale-x64.sh` and the flake app remain as the
  manual harness for a venue that can back the image (`R9_VENTI_IMG`).
  STOR-09, STOR-11 and STOR-12's live legs are not run and stay unticked;
  the cheap host-side proofs remain in `cargo xtask test` (the 13-07
  sparse-file leg allocates <1 MiB and runs in ~100 ms and does not read
  1 TiB).

- **STOR-10's kernel-heap half is deferred (2026-12-12, plan 13-07).**  The
  engine is a userland library here and there is no kernel mount in these
  plans, so "the kernel heap's use does not grow with the store's block
  count" cannot be measured.  This plan proves the rule, the budget, the
  two-size report and the userland heap; the kernel-mount leg belongs to the
  later plan that mounts the engine in the kernel (with STOR-13's engine
  half).  STOR-10 must not be read as fully met.


## The donor

Harvey's `sys/src/9/port/devsd.c`, read whole: the flat tree (`sdctl`,
`sdF<n>/ctl`, `sdF<n>/data`, named partitions), the qid packing,
`part`/`delpart`, the `ctl` text and `sdbio`'s arithmetic are
transcribed from it with line citations in the code.  It is kernel C
and is not run here; the oracle that runs is the disk image itself,
compared byte for byte with a model the gate builds on the host.  Its
`sdvirtio.c` drives the legacy interface, so only its SD-level
semantics are taken.

## Where the records are

`13-01-PLAN.md` (the plan as approved), `13-01-SUMMARY.md` (what was
built, how it was verified, what it found), `13-01-RED.log` (every red
with its provenance), `13-01-DIFF.patch` (the kernel half as one diff).  Of the deferred fixes
(2026-12-08): `13-01-DEFERRED-SUMMARY.md` (what was built, how it was
verified, what it found, what is put to the owner), `13-01-DEFERRED-RED.log`
(every red with its provenance), `13-01-DEFERRED-DIFF.patch` (their kernel
half as one diff), and `deferred-items.md` (each item with its dated line,
the correction, and what is left for a word).
