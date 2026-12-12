# Plan 13-02 — the Venti store's foundation: summary

**Status (2026-12-12): EXECUTED and committed on the branch
`phase-13-venti-fossil` over `d5282520`, not pushed and not landed — three
commits, `944bb5fc` to `6c2f76b0`.**  GREEN: `cargo test -p venti` 33
passed, 0 failed; `cargo xtask test` 2,220 passed, 0 failed across its legs;
`cargo check -p venti --lib --target x86_64-unknown-none` clean (the crate
is `no_std` for a kernel target); `cargo clippy -p venti --all-targets`
reports nothing on the new code.  Every red, and all seven mutation reds,
are in `13-02-RED.log` with the command and the failure verbatim.

**Execution note.**  The worktree arrived with HEAD detached at `d5282520`
(the branch `phase-13-venti-fossil` named for this run did not exist as a
ref).  The branch was created at that spawn HEAD, so the three commits live
on it; nothing else moved.  STATE.md, ROADMAP.md and REQUIREMENTS.md were
left alone — this phase's records are plan 13-09's task, and the tick is the
owner's.

## What was built

**The crate (`venti/Cargo.toml`, `venti/src/lib.rs`; D-08).**  A workspace
member beside `crypto` and `ds`, edition 2024, `#![cfg_attr(not(test),
no_std)]`, `#![forbid(unsafe_code)]`, `extern crate alloc`, and exactly two
dependencies — `crypto` and `ds`, by path.  The feature `heap` (default)
mounts the host/userland index constructor; the core names only
`TphtStore`.  The lint contract's R4 checks only `port`, `aarch64`,
`x86_64` and `riscv64`, so the direct edge is the engines' by right, as the
plan read it; when the engine is mounted the edge runs through `port`.

**The seam (`venti/src/blockdev.rs`; D-13).**  `BlockDevice` is
`read_at`/`write_at`/`flush` over `u64` byte offsets and `size() -> u64`,
with `DevError { OutOfRange, Io, Unsupported }`; every range is checked
with `checked_add`, so a `u64` offset cannot wrap.  Two alloc-only devices
are part of the crate, no feature and no std: `MemDevice` (one flat `Vec`)
and `SparseDevice` (a `BTreeMap<u64, Box<[u8; 4096]>>` reporting an
arbitrary `u64` size, unwritten pages reading zero), which is what makes the
300 TiB geometry host-testable without 300 TiB of memory.  No `std::fs`
anywhere under `venti/src` (`grep` empty).

**The score (`venti/src/score.rs`; D-09, STOR-01).**  `Score = [u8; 32]`;
`score_of` calls `crypto::mac::blake3_hash` and nothing else; `head_fold` is
bytes 0..8 little-endian, `chain_fold` bytes 8..16, `score_words` the four
`u64` words.  The score is over the plaintext and computed before any
compression; the test pins `score_of(b"abc")` to `blake3_hash(b"abc")` and
shows the same score under a `COMPRESS_NONE` tag and a `Zstd`-tagged one.

**The 64-byte tag (`venti/src/tag.rs`; D-10, STOR-03, STOR-08).**
`TagEntry` is `#[repr(C)]` with the agreed order — `blake3_tag: [u8;32]`,
`offset: u64`, `compressed_size: u64`, `original_size: u64`,
`block_type: u8`, `compression_algo: u8`, `_reserved: [u8;6]` — and a
`const` assertion that `size_of::<TagEntry>() == 64` (the field offsets are
also asserted).  No nonce; the 80-byte alternative stays recorded in
`13-CONTEXT.md` (D-10).  `encode`/`decode` are explicit little-endian reads
and writes, never pointer casts; `decode` refuses `offset + compressed_size`
past 65,536, an `original_size` past 65,536, an unknown block type or
compression byte, and the reserved bytes always encode as zero.  `TagTable`
wraps a length-checked slab (a short one is `ShortSlab`; slot ≥ 16 is
`SlotOutOfRange`; a zeroed slot is `Empty`) and `tag_addr` /
`block_slot_of_tag_addr` are checked, with the 2^33-block address
(8,796,093,088,704) and a 4 GiB+ address proven in `tag_codec.rs`.

**The index (`venti/src/index.rs`; D-11, STOR-02).**
`VentiTphtIndex<S: TphtStore<5>>` holds `ChainedTphtOverflow<5, S>`, `slots`
and `index_bits`.  The head is `feistel::split(head_fold(score),
index_bits).0`; the chain key is `chain_fold` — the second fold, because
`ChainedTphtOverflow::insert` refuses a duplicate full `u64` key; the value
is the four score words plus the entry offset.  `insert` reports
`Insert::AlreadyPresent` only when all four words match and refuses
`HintCollision` otherwise; `lookup` re-checks all four words; `remove` reads
and checks the value before unlinking, so a head-fold collision cannot
remove the other block.  `plan_index` implements the plan's rule exactly:
16 MiB / 8,388,608 two-byte heads at the floor (the guide's "16M" counts
one-byte heads), `want = next_pow2(store_blocks / 2)`, the slot count
clamped to the floor and to the next power of two down from half the head
cap, `head_bytes + pool_bytes = budget`, `banks = pool / bank_layout::<5>()`
(≥ 64), `capacity = banks * 255`; the `rule` string carries every number.
`IndexFull` is a named error, never a silent drop.  `HeapIndex` and
`heap_index` live inside `#[cfg(feature = "heap")] pub mod heap`, so the
core never names `BoxedStore`'s sibling.

**The geometry (`venti/src/format.rs`; D-12, STOR-08).**  A 4 KiB header at
offset 0 — magic `R9VENTI1`, version 1, block size, `arena_shift`,
`block_count`, `tag_start = 65,536`, `arena_start`, `next_block`, two
named-root slots (Fossil's filesystem root, the snapshot table's), and a
BLAKE3 checksum over the whole 4 KiB with the checksum field zeroed — then
60 KiB of zero padding to the 64 KiB tag region.  `block_count =
floor((size - 64 KiB) / 66,560)`, rounded down to a multiple of 64:
300 TiB gives exactly **4,955,731,456** super-blocks (> `u32::MAX`), a
16 MiB device gives 192.  `arena_start = 65,536 + block_count * 1,024` is
64 KiB-aligned by that rounding.  `Geometry` gives `tag_addr`,
`payload_addr`, `arena_of` (a shift) and `local_block` (a mask); `format`
writes the header and the padding, `open` refuses a bad magic, version,
block size, checksum or a geometry that does not fit the device.  The tag
region is deliberately not zeroed at format; see "What was found".

**The store (`venti/src/store.rs`, `venti/src/compress.rs`; STOR-07,
D-13).**  `VentiStore<D, S>` with `OpenOptions { budget_bytes }` (required,
no default), an `OpenReport { store_blocks, index: IndexPlan,
replay_blocks, next_block }` and `PutOutcome { score, entry_offset,
already_present }`.  `open` plans the index, replays every tag slab below
`next_block` into it (a tag that does not decode, a fold collision or
`IndexFull` refuses the open as `Corrupt` — never a silent skip), and
re-opens the last super-block when it still has room.  `put` scores, returns
the existing entry on a hit, compresses through `NoCompressor`
(`COMPRESS_NONE`, `CompressLevel::Three`), writes payload → flush → tag →
flush → header (only when `next_block` moved) → index; a tag never names
bytes the device was not told about.  `get` reads the tag, checks the
tag's score against the requested one, bounds every size before allocating,
decompresses, re-hashes the plaintext and refuses a mismatch as `Corrupt`.
`remove` drops the index entry and zeroes the tag (the payload stays until
13-06's GC); `set_user_root`/`set_aux_root` rewrite the checksummed header.
`VentiStore::open_heap` is the gated host/userland constructor.

**The tests.**  `venti/tests/tag_codec.rs` (9), `venti/tests/index.rs` (8),
`venti/tests/store.rs` (14, with `support/mod.rs` holding the
`CountingDevice` and `RecordingDevice`), and 2 unit tests in `index.rs`.
`store.rs` runs the round trip, a 64 KiB block, dedup with a counting
device proving zero payload bytes on the second put, reopen and replay, a
corrupted payload, two out-of-bounds tags refused at open, the write order
on a recording device, `remove`, the 300 TiB `SparseDevice` geometry with a
put/get near its start, the header's past-32-bit `next_block` and roots, the
named roots across reopen, the `OpenReport`'s rule, a block over 64 KiB,
and the geometry's tag helper against `tag::tag_addr`.

## The commits, oldest first (`d5282520..6c2f76b0`)

- `944bb5fc` — feat(venti): the store's crate, device seam, BLAKE3 score
  and 64-byte tag (plan 13-02, step 1).  `venti/` as a member, `blockdev`,
  `score`, `tag`, the `tag_codec` tests, and `--package venti` added to the
  `crypto`/`ds` leg of `cargo xtask test`; D-08 to D-11 and D-13 went into
  `13-CONTEXT.md`.
- `533fa051` — feat(venti): `VentiTphtIndex` — the fold is a hint, the full
  score decides (plan 13-02, step 2).  The index, `plan_index`, the `heap`
  module, the index tests, and the three mutation reds.
- `6c2f76b0` — feat(venti): the store — geometry, super-blocks, tag slabs,
  dedup and reopen (plan 13-02, step 3).  `format`, `store`, `compress`,
  the store tests and support devices, D-12, and the four mutation reds.

No commit names a path under `port/`, `x86_64/`, `aarch64/` or `riscv64/`
(`git diff --name-only d5282520..6c2f76b0` is `Cargo.toml`, `Cargo.lock`,
`xtask/src/main.rs`, `venti/` and the phase's records alone).

## How it was verified

- `nix develop -c cargo test -p venti` — 33 passed, 0 failed: lib 2,
  `index` 8, `store` 14, `tag_codec` 9.
- `nix develop -c cargo xtask test` — green end to end, 2,220 passed and
  0 failed summed over its legs; the `venti` leg ran the four binaries above
  in place.  (The leg's output also carries two pre-existing warnings from
  `ds` (`SEQ_INC` unused, `ds/src/slab.rs:76`) and `crypto`
  (`zeroize::Zeroizing` unused in a test), neither of them this plan's.)
- `nix develop -c cargo check -p venti --lib --target x86_64-unknown-none`
  — clean, so the core is `no_std` for a kernel target.  It is not added to
  `cargo xtask check`'s cross legs: the plan changed only the test leg, and
  the hand-run above is the proof.
- `nix develop -c cargo clippy -p venti --all-targets` — no warning on
  `venti/src` or `venti/tests`.
- `grep -R "std::fs" venti/src` — empty.  `grep -Rn "unsafe" venti/src` —
  only `#![forbid(unsafe_code)]`.  `venti/Cargo.toml`'s dependency lines
  name `crypto` and `ds` alone.
- Mutation reds, each applied, run and caught, in `13-02-RED.log`: the
  dedup lookup skipped; the payload hash check dropped; the tag and data
  write order swapped; the four-word score compare dropped; the chain keyed
  by the head fold; the entry offset truncated to `u32`; `next_block`
  truncated to `u32`.

## What was found (and what the code did about it)

- **A 300 TiB store cannot address block 2^33.**  Its block count is
  4,955,731,456, below 2^33 = 8,589,934,592, so `Geometry::tag_addr` (which
  bounds `block < block_count` per T-13-01) correctly answers `None` for
  block 2^33 on that device.  The plan's "the 2^33 tag address through
  `Geometry`" therefore became: the free `tag::tag_addr` and the index test
  keep block 2^33 and its 8.8 TiB address; the geometry-side test uses block
  2^22, whose tag address is already past 4 GiB.  The past-32-bit proof is
  unchanged; only the example block moved.
- **The tag region is not zeroed at `format`.**  A 300 TiB image would need
  4.9 GB of slab pages to zero.  Instead every new data super-block zeroes
  its 1 KiB slab before its first tag, so a replay below `next_block` can
  never read a stale tag out of a region the format pass did not touch.
  This adds one 1 KiB write per 64 KiB super-block (~1.5%) and one write the
  plan's ordering did not name; it is in D-12 and D-13, and the recording
  device asserts the payload → tag → header order around it.
- **The plan's index formula makes 32 MiB the smallest workable budget, not
  "the floor plus 64 banks" (~17.4 MiB).**  The slot count must be a power
  of two at or below `budget / 4` slots (two bytes a head), so a budget
  below 32 MiB cannot reach the 8,388,608-head floor even though 17.4 MiB
  would hold 16 MiB of heads plus 64 banks.  `plan_index` refuses below
  32 MiB with `NoMemory { needed: 33,554,432, budget }`, and names the
  arithmetic in `MIN_BUDGET_BYTES`; the tests pin both sides of the
  boundary.  If the owner would rather allow 17.4 MiB, the slot bound is
  the one line to change.
- **The in-memory index's capacity is named and partial.**  At the owner's
  target and a 128 MiB budget the plan yields 33,554,432 heads (64 MiB),
  4,694 banks and a **1,196,970-entry** pool against 4,955,731,456 blocks;
  at 1 TiB and 32 MiB it is 1,173 banks and 299,115 entries.  `put` returns
  `IndexFull` at that capacity, and a disk-backed index is a later plan's
  work (STOR-10's seed; SCALE-03 stays partial).  The `rule` string carries
  these numbers so 13-07's mount line can print them.
- **`TagTable` needed a length-checked slab.**  With `&[u8; 1024]` the
  plan's "a short slab is refused" case is not constructible, so the table
  wraps `&mut [u8]` and `new` refuses anything shorter than 1 KiB.  The slab
  is still exactly sixteen 64-byte records; only the type is a slice.
- **`BoxedStore` stays out of the core.**  It is named only inside
  `#[cfg(feature = "heap")] pub mod heap` in `index.rs` and the gated
  `open_heap` in `store.rs`; `venti` is outside R7's scan anyway, and the
  name is kept out of the production path as the plan asked.
- **The workspace lockfile moved.**  `Cargo.lock` gained the new member and
  its two path dependencies; no external dependency was added.
- **The two pre-existing warnings** above (`ds`'s `SEQ_INC`, `crypto`'s
  test import) are out of this plan's scope and were not touched.

## What is put to the owner

- **The 64-byte tag drops the guide's 12-byte nonce** (D-10).  If a
  per-block nonce is wanted later, the reversible alternative is an 80-byte
  record (32+12+8+8+8+1+1+10); it must be chosen before any store image
  exists, because it changes the tag slab's arithmetic.
- **The head floor is 16 MiB / 8,388,608 two-byte heads**, where the guide's
  "16M" counts one-byte heads (D-11).  The rule is reversible to 32 MiB /
  16M heads at a word; the arithmetic is in `IndexPlan` and the tests.
- **The in-memory index cannot cover the target**: capacity 1,196,970
  entries at 128 MiB against 4.96 billion blocks, with `IndexFull` the named
  limit.  A full 300 TiB store needs a disk-backed index; that is a new
  plan's work and is flagged, not silently cut.
- **The 32 MiB minimum index budget** that the plan's own slot formula
  implies (above).  If the budget the mount will pass is smaller, the rule
  needs the change first.
- **The landing and the push** wait for the owner's word; the branch and its
  three commits are the record.  The phase's requirement ticks and roadmap
  records are plan 13-09's.

## Not in this plan

A compression codec (13-05's decision checkpoint; the tag byte and the
`Compressor` seam are already carried), Fossil's filesystem (13-03), the
snapshots (13-04), GC and TRIM (13-06), the mount (13-07), the permission
suites, the 12-node testbed, and any disk-backed index.  The store's crash
consistency is the stated ordering and nothing more.

## Where things are

`venti/Cargo.toml`, `venti/src/{lib,blockdev,score,tag,index,format,store,compress}.rs`,
`venti/tests/{tag_codec,index,store}.rs`, `venti/tests/support/mod.rs`.  The
records: this file, `13-02-PLAN.md`, `13-02-RED.log` (every red with its
command and its verbatim failure), and `13-CONTEXT.md` (D-08 to D-13).

## Self-Check: PASSED

Every file the plan names exists at `6c2f76b0` (and after it), every
commit the summary names is an ancestor of HEAD, and the verification runs
above were taken at the committed tree.  The only record not written here
is the ROADMAP/REQUIREMENTS tick, left to plan 13-09 by the run's word.
