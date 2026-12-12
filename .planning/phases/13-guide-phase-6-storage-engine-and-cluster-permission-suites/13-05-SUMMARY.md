---
phase: 13-guide-phase-6-storage-engine-and-cluster-permission-suites
plan: 05
subsystem: storage
tags: [venti, codec, zstd, structured-zstd, compression, consolidation, no_std, alloc, licence]
requires:
  - phase: 13-02
    provides: "the compressor seam, the 64-byte tag with compression_algo, NoCompressor, and the score over plaintext"
  - phase: 13-04
    provides: "put_with(PutOptions) and set_compressor; the D-18 recorder proves the level in fossil's test"
provides:
  - "venti/src/compress.rs: the Compressor seam with algo() over caller buffers, NoCompressor, ZstdCodec (structured-zstd 0.4.4) and the consolidation policy"
  - "venti/src/store.rs: level-3 ingest, the exact D-22 fallback with PutOutcome::stored_raw, tag_of, and dispatch on the tag with original_size-sized decompression"
  - "venti/tests/compress.rs: the round-trips, the score across compression states, the fallback and the lying-tag refusal"
  - "venti/tests/consolidate.rs: the 40%-occupancy policy proof"
  - "THIRD_PARTY_LICENSES.md: the Apache-2.0 text and the NOTICE record D-23 requires of release images"
affects: [13-06, 13-07, 13-08, 13-09]
tech-stack:
  added:
    - "structured-zstd 0.4.4 (Apache-2.0, pure Rust, no_std, kernel-scalar, zero mandatory deps, no build script)"
  patterns:
    - "The codec sits behind Compressor: no crate type reaches the store or the format"
    - "put asks level 3; the codec's NotSmaller and a codec error both store raw and name the reason in the outcome"
    - "get takes original_size from the validated tag, allocates exactly it, and dispatches on compression_algo"
    - "Consolidation is a pure plan: below 40% occupancy and at least one live block, target level 9"
key-files:
  created:
    - .planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-COMPRESSION-DECISION.md
    - .planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-05-RED.log
    - THIRD_PARTY_LICENSES.md
    - venti/tests/compress.rs
    - venti/tests/consolidate.rs
  modified:
    - venti/Cargo.toml
    - Cargo.lock
    - venti/src/compress.rs
    - venti/src/store.rs
    - venti/src/lib.rs
    - venti/tests/support/mod.rs
    - fossil/src/snapshot.rs
    - fossil/tests/snapshot.rs
    - .planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-CONTEXT.md
key-decisions:
  - "D-20: the codec is structured-zstd 0.4.4, exact-pinned with default-features = false, features = [\"kernel-scalar\"]; the owner's word, 2026-12-12"
  - "D-21: every put asks level 3; ConsolidationPolicy defaults to below 40% occupancy, target level 9; plan is pure and a no-op under NoCompressor"
  - "D-22: compressed_size >= original_size stores raw and tags COMPRESS_NONE; PutOutcome::stored_raw names NoCodec/NotSmaller/Codec; get allocates original_size exactly"
  - "D-23: THIRD_PARTY_LICENSES.md carries the Apache-2.0 text and the no-NOTICE record; every release binary/image must ship it"
requirements-completed: [STOR-04]
actuals:
  tokens: 22880
  tasks: 3
  commits: 6
  plan_head_before: c35d253705dcfd322884d83b4e2b192e6a3c89db
  plan_head_after: 78a06ae5
duration: 35min
completed: 2026-12-12
status: complete
---

# Phase 13 Plan 05: the codec and the consolidation policy — Summary

**The store now compresses at level 3 through a pinned pure-Rust Zstd codec, stores incompressible blocks raw with the reason named, sizes decompression from the validated `original_size`, and plans level-9 consolidation only below 40% occupancy.**

## Performance

- **Duration:** 35 min (Task 1's survey, then the owner's decision and Tasks 2-3)
- **Started:** 2026-12-12 (plan 13-05 Task 1)
- **Completed:** 2026-12-12T02:06:26Z
- **Tasks:** 3 (Task 1 survey; Task 2 seam and ingest; Task 3 policy)
- **Files modified:** 14 (5 created, 9 modified)

## Accomplishments

1. **The codec decided and pinned (D-20).** `13-COMPRESSION-DECISION.md` surveys the pure-Rust Zstd field, the C bindings and the in-tree LZ4, records the three options with exact dependency lines, and now carries the owner's word, the package-legitimacy record (licence, `no_std`, zero deps, no build script, checksum, downloads, probe) and the probe: `structured-zstd 0.4.4` built for `lib/x86_64-unknown-none-elf.json` and `lib/aarch64-unknown-none-elf.json` on the pinned `nightly-2026-01-30` with `default-features = false, features = ["kernel-scalar"]`. The survey refuted the plan's assumption that no pure-Rust no_std Zstd encoder exists; two do.

2. **The seam is real (`venti/src/compress.rs`).** `Compressor` gains `algo()` and a `Result` over caller buffers; `NoCompressor` stays the default; `ZstdCodec` wraps the crate at levels 1/3/9 and never leaks a crate type past the trait.

3. **Level-3 ingest and the exact fallback (`venti/src/store.rs`).** `put` asks `Three`; `put_with` passes its level. If the codec's output is not smaller (`>=`) or the codec fails, the plaintext is stored and tagged `COMPRESS_NONE`, and `PutOutcome::stored_raw` names `NoCodec`, `NotSmaller` or `Codec(error)`. The score is BLAKE3 over the plaintext before compression, so it is identical across compression states and dedup ignores them.

4. **Decompression is bounded by the tag.** `get` reads the tag through `TagEntry::decode` (which bounds `original_size <= 64 KiB` and `offset + compressed_size <= 64 KiB`), allocates exactly `original_size`, dispatches on `compression_algo`, refuses an algorithm this build does not carry, and refuses a malformed frame rather than handing back partial plaintext (T-13-13).

5. **The consolidation policy (D-21).** `ConsolidationPolicy::default()` is `below_occupancy_pct: 40, target: CompressLevel::Nine`; `plan()` is pure, returns `Some` only below 40% with at least one live block, and `reencodes_under(None)` is false, so a `NoCompressor` store plans but re-encodes zero bytes.

6. **The licence obligation (D-23).** Root `THIRD_PARTY_LICENSES.md` carries the full Apache-2.0 text from the packaged `LICENSE` (202 lines, verbatim) and records that the published `structured-zstd 0.4.4` package has **no NOTICE file**, with the crate's `license = "Apache-2.0"` metadata quoted verbatim instead, per the owner's fallback. The file says every release binary/image staging must ship it; 13-08/13-09 carry the image half.

## Test results

| Command | Result |
|---|---|
| `nix develop -c cargo test -p venti --test compress` | 14 passed, 0 failed |
| `nix develop -c cargo test -p venti --test consolidate` | 7 passed, 0 failed |
| `nix develop -c cargo test -p venti` | 54 passed, 0 failed (unit 2, compress 14, consolidate 7, index 8, store 14, tag_codec 9) |
| `nix develop -c cargo test -p fossil` | 35 passed, 0 failed (dir_large 1, fs 9, snapshot 16, tree 9) |
| `nix develop -c cargo xtask test` | green — 0 failures across every leg; the venti compress leg 14 passed, consolidate 7 |
| `nix develop -c cargo check -p venti --lib --target x86_64-unknown-none` | finished, no errors |
| `nix develop -c cargo check -p venti --lib --target aarch64-unknown-none` | finished, no errors |

The six mutation reds the plan names are in `13-05-RED.log`, each applied, run and caught: tag the codec when not smaller; hash the compressed bytes; allocate from `compressed_size`; `<= 40`; plan at 50% (threshold 51); target level 3.

## Files created and modified

- **Created:** `13-COMPRESSION-DECISION.md`, `13-05-RED.log`, `THIRD_PARTY_LICENSES.md`, `venti/tests/compress.rs`, `venti/tests/consolidate.rs`.
- **Modified:** `venti/Cargo.toml` (the exact pin and its provenance), `Cargo.lock` (exactly one new package, checksum `5541de74…`), `venti/src/compress.rs`, `venti/src/store.rs`, `venti/src/lib.rs`, `venti/tests/support/mod.rs`, `fossil/src/snapshot.rs`, `fossil/tests/snapshot.rs`, `13-CONTEXT.md`.

## Deviations from Plan

1. **[Rule 3 - Blocking] The trait change reached two fossil files.** `CompressLevel` gained `Nine`, so `fossil/src/snapshot.rs::level_byte` needed its arm (a value no commit uses yet), and the D-18 test recorder in `fossil/tests/snapshot.rs` had to implement the new `Compressor` shape (`algo()` and `Result`). No production behaviour in fossil changed; the recorder still stores raw and the level assertions still pass.

2. **The codec allocates internally (recorded, not hidden).** `structured-zstd` allocates its frame once per `put`; the plan's "no heap allocation in the codec path" is literally true only of the in-tree LZ4. The store's own compression scratch stays one `BLOCK_SIZE` buffer, and decompression writes into a buffer sized exactly from `original_size`. Recorded in `13-COMPRESSION-DECISION.md` §2 and D-20.

3. **The policy type landed with the module in Task 2's commit.** `ConsolidationPolicy`/`ConsolidationPlan` are in `venti/src/compress.rs`, committed with the seam; Task 3's commit carries `venti/tests/consolidate.rs`, the D-21 record and the policy's reds. The behaviour is the plan's; the commit split follows the file, not the task boundary.

4. **Task 1 has no RED.** It was a survey and named no test; its evidence (probes, licences, ratios) is in `13-COMPRESSION-DECISION.md`. RED begins at Task 2, as `13-05-RED.log` states.

## Authentication gates

None.

## Known Stubs

None. `NoCompressor` is a deliberate default, not a stub: D-21/D-22 make it the pass-through and the tests prove the seam under it.

## Threat Flags

None beyond the plan's register. T-13-13 is covered by the `original_size` bound and the exact-sized buffer; T-13-15/T-13-SC by the owner's `blocking-human` word and the package-legitimacy record; T-13-14 stays accepted and is documented.

## Licence and NOTICE

- **Path:** `THIRD_PARTY_LICENSES.md` (repository root).
- **Source:** the full Apache-2.0 text is copied byte-for-byte from the packaged `structured-zstd 0.4.4` `LICENSE` (sha256 `6a69a82de3d46af3c2ebac592569cc611dd242553a68144c48df61f1f753648c`).
- **NOTICE:** the published package contains none (`find . -iname "*notice*"` empty); the README's reference to an upstream `NOTICE` is recorded, and the crate's `license = "Apache-2.0"` metadata is quoted verbatim. Fetching the upstream NOTICE is a separate owner's word; it was not invented.
- **Shipping:** any release binary or image carrying the crate must stage this file; the image half is 13-08/13-09's.

## Self-Check: PASSED

- `13-COMPRESSION-DECISION.md`, `13-05-RED.log`, `THIRD_PARTY_LICENSES.md`, `venti/tests/compress.rs`, `venti/tests/consolidate.rs` all exist.
- Commits `81cff60c`, `02ec8667`, `ac229516`, `355bf04f`, `957300b3`, `78a06ae5` are ancestors of HEAD.
- `git diff --exit-code venti/Cargo.toml Cargo.lock` against Task 1's tree shows only the owner's pin; `Cargo.lock` adds exactly `structured-zstd v0.4.4`.
- No file under `port/`, `x86_64/` or `aarch64/` changed; no `unsafe` was added; no `std::fs`.
