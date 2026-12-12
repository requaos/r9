---
phase: 13-guide-phase-6-storage-engine-and-cluster-permission-suites
plan: 03
subsystem: storage
tags: [fossil, venti, merkle-tree, directory-format, no_std, alloc, blake3]
requires:
  - phase: 13-02
    provides: "VentiStore, Score, BlockType::{Data,Pointer,Dir}, BlockDevice and the header's user_root"
provides:
  - "fossil/ as a workspace member: the Merkle file tree, the bounded block cache, the directory format and the path layer"
  - "STOR-08's file half: a sparse file past 4 GiB written with five puts and holes that read zeros"
  - "STOR-11's host half: 16,384-byte names and a 2,100-byte path created, found, renamed and removed"
  - "STOR-12's host half: 10,000 entries listed, looked up, renamed, removed and pruned to a 16-byte header"
affects: [13-04, 13-05, 13-06, 13-07, 13-08, 13-09]
actuals:
  tokens: 25752
  tasks: 3
  commits: 3
tech-stack:
  added: []
  patterns:
    - "A file is a 64 KiB-block Merkle tree; a zero score is a hole, never an allocation"
    - "A directory is an append-only record log with in-place tombstones; newest wins on lookup"
    - "A path walk loads child directories fresh; only the root is held in memory"
key-files:
  created:
    - fossil/Cargo.toml
    - fossil/src/lib.rs
    - fossil/src/tree.rs
    - fossil/src/cache.rs
    - fossil/src/dir.rs
    - fossil/src/fs.rs
    - fossil/tests/tree.rs
    - fossil/tests/fs.rs
    - fossil/tests/dir_large.rs
  modified:
    - Cargo.toml
    - Cargo.lock
    - xtask/src/main.rs
key-decisions:
  - "D-14: the file tree — 64 KiB Data leaves, 2,048-score Pointer nodes, u64 offsets, zero score as a hole, depth 0 to 5"
  - "D-15: the directory format — R9DIR1 header, rec_len records, byte names to 16,384, in-place tombstones, compaction past half garbage"
  - "D-16: the cache — a byte-bounded FIFO of block bytes, capacity an open option, reads only"
requirements-completed: [STOR-11, STOR-12]
duration: 22min
completed: 2026-12-12
status: complete
---

# Plan 13-03 — the filesystem over Venti: summary

**Status (2026-12-12): EXECUTED and committed on the branch
`phase-13-venti-fossil` over `8d4c4bbf`, not pushed and not landed — three
commits, `8a0aea01` to `8d9ad71f`.**  GREEN: `cargo test -p fossil` 19
passed, 0 failed (`dir_large` 1, `fs` 9, `tree` 9); `cargo xtask test`
2,239 passed, 0 failed over its legs, exit 0; `cargo check -p fossil --lib
--target x86_64-unknown-none` clean (the core is `no_std`); `cargo clippy
-p fossil --all-targets` reports nothing on the new code.  Every red, and
all nine mutation reds, are in `13-03-RED.log` with the command and the
failure verbatim.

**Execution note.**  The worktree was already on `phase-13-venti-fossil`
at `8d4c4bbf`; nothing else moved.  STATE.md, ROADMAP.md and
REQUIREMENTS.md were left alone — this phase's records and ticks are plan
13-09's and the owner's.  `13-CONTEXT.md` carries D-14, D-15 and D-16 as
the plan asked.

## What was built

**The crate (`fossil/Cargo.toml`, `fossil/src/lib.rs`; D-08).**  A
workspace member beside `venti`, edition 2024,
`#![cfg_attr(not(test), no_std)]`, `#![forbid(unsafe_code)]`,
`extern crate alloc`, and exactly three dependencies — `venti`, `crypto`
and `ds`, by path.  `FossilError` names every refusal (`Venti`, `BadOffset`,
`Unformatted`, `NameTooLong`, `NotFound`, `Exists`, `NotDir`, `IsDir`,
`NotEmpty`, `TooLarge`, `Corrupt`, `CorruptEntry`) and its `Display` gives
namec's words: "file does not exist", "file already exists", "not a
directory", "is a directory", "directory not empty", "file name too long".
`--package fossil` joined the `crypto`/`ds`/`venti` leg of `cargo xtask
test`; the root workspace members gained `"fossil"`.

**The file tree (`fossil/src/tree.rs`; D-14, STOR-08's file half).**
`Tree { root: Score, size: u64 }`, `depth_for`, `path_of`, `read`, `write`
and `build`.  A data leaf is one 64 KiB `BlockType::Data` block; a pointer
node is one 64 KiB `BlockType::Pointer` block of 2,048 little-endian 32-byte
scores.  `depth_for` is the smallest `d` with `2,048^d >= blocks` (0 for one
block, 5 for a `u64` byte size); `path_of` checks the depth and the block's
reach and returns the pointer entries root-first.  `read` walks the path,
returns zeros for a zero score without a store lookup, and stops at the
file's end.  `write` splits only the affected block range, reads the old
block for a partial write (a hole reads zeros), puts each data block, then
rewrites the pointer path bottom-up; a depth change puts one new root whose
first entry is the old root, repeated when a sparse write jumps levels.
`offset + len` past `u64::MAX` is `BadOffset`; a pointer block that is not
exactly 64 KiB is `Corrupt`.  `build` constructs a fresh tree from bytes,
used only when a directory's compaction shrinks it below its old depth.

**The cache (`fossil/src/cache.rs`; D-16).**  `BlockCache` is a
`BTreeMap<Score, Vec<u8>>` with a FIFO `VecDeque`.  `put` evicts the oldest
blocks until the new one fits; capacity 0 disables it and a block larger
than the whole cache is not stored.  `get` clones; `used`, `len` and
`capacity` are exposed.  A miss always falls through to the store.

**The directory codec (`fossil/src/dir.rs`; D-15, STOR-11).**  A `R9DIR1`
16-byte header (magic 6, version 1, reserved 1, the file's own `u64` byte
length) and `rec_len`-prefixed records: `kind: u8` (0 tombstone, 1 file,
2 dir), `name_len: u16`, the name bytes, `score: [u8;32]`, `size: u64`,
`mtime: u64`, padded to 8.  `MAX_NAME` is 16,384.  `Dir` keeps the bytes,
the newest record offset per name, the dead-byte count and the dirty range;
`push` appends and turns a same-name record into garbage, `tombstone`
rewrites the record it kills in place (kind and name_len zero, rec_len
kept), `lookup` is the newest live record, `list` yields the newest live
records in file order, and `compact` rewrites the newest live record per
name.  `parse` counts malformed records and stops or skips a
well-bounded one; `Dir::from_bytes` refuses a bad header or a corrupt record
with its offset.  Every record length, name length, kind and slice is
bounds-checked before use (T-13-06).

**The path layer (`fossil/src/fs.rs`; STOR-11, STOR-12).**  `Fs<D, S>` owns
the store, the block cache and the root directory; `Fs::format` formats the
Venti store, writes the root header and sets `user_root`; `Fs::open` reads
`user_root`, discovers the root's length from its first data block, and
parses the directory; a store with no root is `Unformatted`.  Paths are
bytes, split on `/`, empty components skipped, over 16,384 bytes is
`NameTooLong`.  `create`, `mkdir`, `write`, `read`, `lookup`, `list`,
`rename`, `remove` and `root` are the API; `set_mtime` supplies the
caller's time and `into_store` reopens an image.  A path walk loads child
directories from the store; the root is held in memory.  Every mutation
appends to the target parent and rewrites the parent's tree, then walks the
new score up to the root and sets `user_root`.  A directory save writes the
8-byte length and the dirty tail (or a fresh tree when compaction shrank
it).  A rename appends and saves the target record before it tombstones the
source; a remove tombstones and refuses a non-empty directory; a rename to
an existing name is `Exists`, and a directory cannot be renamed into itself.

**The tests.**  `fossil/tests/tree.rs` (9): the depth and path arithmetic,
holes and a short read, a write past 4 GiB with exactly five puts, the
2,048-to-2,049 depth transition with the old root as the new root's first
entry, a partial overwrite and a full replacement, `BadOffset`, cache
bounds/FIFO and the cache serving a second read.  `fossil/tests/fs.rs` (9):
format/open and an unformatted store, nested paths with `//`, a
16,384-byte name, a 2,100-byte path, non-UTF-8 names (including two that a
lossy conversion would conflate), the rename write order on a recording
device, the non-empty-directory refusal, compaction and its trigger, mtime,
`IsDir`/`NotDir`, and a reopened 1,200-entry multi-block root directory.
`fossil/tests/dir_large.rs` (1): the 10,000-entry leg of STOR-12.

## The commits, oldest first (`8d4c4bbf..8d9ad71f`)

- `8a0aea01` — feat(fossil): the crate, the file tree and the bounded cache
  (plan 13-03, step 1).  `fossil/` as a member, `tree`, `cache`, the tree
  tests, the workspace member and the test leg, and the red plus three
  mutation reds.
- `9fbfdfe4` — feat(fossil): the directory format and the path layer (plan
  13-03, step 2).  `dir`, `fs`, the path tests, D-14 to D-16 in
  `13-CONTEXT.md`, and three mutation reds.
- `8d9ad71f` — test(fossil): 10,000 entries created, listed, looked up,
  renamed and pruned (plan 13-03, step 3).  `dir_large`, the missing-target
  red and three mutation reds.

No commit names a path under `port/`, `x86_64/`, `aarch64/` or `riscv64/`;
the diff is `Cargo.toml`, `Cargo.lock`, `xtask/src/main.rs`, `fossil/` and
the phase's two records alone.

## How it was verified

- `nix develop -c cargo test -p fossil` — 19 passed, 0 failed: `dir_large`
  1, `fs` 9, `tree` 9, lib 0.
- `nix develop -c cargo test -p fossil --test dir_large -- --nocapture` —
  25.1 s: 10,000 creates in 5.78 s, 10,000 per-name lookups caught up by
  5.78 s (the in-memory root map), 10,000 removes done at 24.8 s; the root
  directory is 720,016 bytes, 11 blocks and depth 1, and it compacts to the
  16-byte header.
- `nix develop -c cargo xtask test` — exit 0, 2,239 passed over 111
  result lines, 0 failed; the fossil leg ran `dir_large`, `fs` and `tree`
  in place.  The two pre-existing `ds`/`crypto` warnings noted by plan
  13-02 remain, neither this plan's.
- `nix develop -c cargo check -p fossil --lib --target x86_64-unknown-none`
  — clean, so the core is `no_std` for a kernel target.  It is not added to
  `cargo xtask check`'s cross legs: the plan changed only the test leg.
- `nix develop -c cargo clippy -p fossil --all-targets` — nothing on
  `fossil/src` or `fossil/tests`.
- `grep -R "std::fs" fossil/src` — empty.  `grep -Rn "unsafe" fossil/src` —
  only `#![forbid(unsafe_code)]`.  `fossil/Cargo.toml`'s dependency lines
  name `venti`, `crypto` and `ds` alone.
- Mutation reds, each applied, run and caught, in `13-03-RED.log`:
  every intervening block walked on the 4 GiB write (`StoreFull`); a zero
  score fetched instead of a hole (`NotFound`); the read-modify-write merge
  skipped (the untouched bytes lost); the rename tombstone before the new
  record (the recording device's order); names compared lossily (`Exists`
  for a distinct byte name); the `MAX_NAME` bound dropped (`Ok(())` from the
  codec); the first lookup match instead of the newest (the old size wins);
  compaction dropped (the pruned directory 734,416 bytes); the live-name
  filter dropped from `list` (10,100 entries for 10,000 names).

## What was found (and what the code did about it)

- **The root directory's length had nowhere else to live.**  `user_root`
  names one `Score`, and a tree root does not carry the file's logical
  length.  The 16-byte header's reserved bytes therefore hold the
  directory file's own `u64` byte length: `open` follows pointer entry 0 to
  the first data block, reads the header, and reads exactly that many
  bytes.  A save writes the 8-byte length and the dirty tail as two tree
  writes (one when the file is a single block), and compaction rebuilds the
  tree.  This is D-15 and the reason the 10,000 creates take 5.8 s.  The
  reversible alternative — derive the root length from the highest used
  leaf — assumes a dense log and was not taken.
- **A tombstone must sit on the record it kills.**  The plan says "kind 0
  is a tombstone and name_len is 0 there"; an appended nameless tombstone
  cannot shadow a live name, so the tombstone is written in place over the
  record (rec_len kept, kind/name_len zero, score/size/mtime cleared).  A
  rename appends and saves the new record first, then tombstones; a remove
  tombstones the one record.  The recording-device test pins the order.
  D-15 records the reading; it is reversible before any directory image
  exists.
- **A shrinking rewrite needs a fresh tree.**  `Tree::write` returns
  `max(old_size, offset + len)` and never lowers the depth, so a directory
  compacted from depth 1 to its 16-byte header would leave a pointer block
  where a data block is read.  `tree::build` builds the tree from bytes for
  that one case (D-14); it is not a second format.
- **Child directories are not cached by score.**  Two empty sibling
  directories are byte-identical and have the same score; a cache keyed by
  score would conflate two mutable identities and lose one directory's
  writes.  The root is held in memory (the 10,000-entry hot path); every
  path walk loads its child directories fresh.  D-16 records the choice;
  if 13-07's mount needs cached children, the key must be the path, not the
  score.
- **The 10,000-entry test needed no source change.**  Task 2's format and
  path layer already carry STOR-12, so Task 3's initial red is "no test
  target named `dir_large`" and the three mutation reds are the proof that
  the test has teeth.  The root spans 720,016 bytes — eleven 64 KiB blocks
  and one pointer block with eleven entries — which is the plan's "more
  than one block and more than one pointer entry".
- **`PATHMAX` and `MAX_NAME` are both 16,384.**  A name of exactly
  `MAX_NAME` bytes is addressable only as a whole path (no leading slash,
  no parent); the test creates it bare.  A parent plus that name is over
  the path bound and is `NameTooLong`, as the 9P `u16` length and the
  plan's PATHMAX imply.
- **Rename to an existing name refuses `Exists`.**  The plan did not say
  whether a rename replaces an existing target; POSIX would replace a file.
  Refusing is the safe choice recorded here for the owner's word.  A
  directory renamed under itself is refused as `Corrupt`.
- **`Fs::lookup`, `list` and `read` take `&mut self`** because the block
  cache is mutable.  The store is not changed by a read.
- **`mtime` is the caller's** through `Fs::set_mtime` (default 0), as the
  plan says: no clock in the core.
- **The workspace lockfile moved.**  `Cargo.lock` gained the member and its
  three path dependencies; no external dependency was added.
- **Formatting** was run through the workspace's rustfmt; no behavior
  changed.

## What is put to the owner

- **D-15's two readings** — the directory's length in its own header, and
  an in-place tombstone — are the only ones this code found that keep
  `user_root` a score and a nameless tombstone able to hide its name.  Both
  are reversible now, before any directory image exists; after one exists,
  changing the header layout or the tombstone rule is a format change.
- **Rename over an existing name** refuses `Exists` rather than replacing.
  If a POSIX replace is wanted, it is a small change in `Fs::rename`.
- **The block cache's capacity is still an open option.**  This plan takes
  it in `FsOptions` and the tests pass 4 blocks or 256 KiB; 13-07 sets the
  rule and prints it (D-16).
- **The directory grows linearly until compaction.**  10,000 entries are
  720,016 bytes (~72 bytes an entry) and 11 blocks; 100,000 would be ~7 MB,
  1,000,000 ~72 MB.  Compaction bounds the garbage, not the live set; if
  the mount needs a different trigger than "past half", that is 13-07's
  rule or a later plan's.
- **No ticks, no landing, no push.**  STOR-11 and STOR-12 are met on the
  host; their in-guest legs are 13-08/13-09, and the ticks and the roadmap
  records are 13-09's and the owner's.

## Not in this plan

A compression codec (13-05), Fossil's snapshots (13-04), GC and TRIM
(13-06), the mount (13-07), the in-guest legs (13-08/13-09), the permission,
lease and federation suites, the 12-node testbed, and any disk-backed
index.  The filesystem's crash consistency is the stated record ordering
and nothing more.

## Where things are

`fossil/Cargo.toml`, `fossil/src/{lib,tree,cache,dir,fs}.rs`,
`fossil/tests/{tree,fs,dir_large}.rs`.  The records: this file,
`13-03-PLAN.md`, `13-03-RED.log` (every red with its command and its
verbatim failure), and `13-CONTEXT.md` (D-14 to D-16).

## Self-Check: PASSED

Every file the plan names exists at `8d9ad71f` (and after it): the crate,
`tree.rs`, `dir.rs`, `fs.rs`, `cache.rs`, `dir_large.rs` and
`13-03-RED.log`; every commit this summary names is an ancestor of HEAD;
the verification runs above were taken at the committed tree.  The only
records not written are the ROADMAP/REQUIREMENTS ticks, left to plan 13-09
by the run's word.
