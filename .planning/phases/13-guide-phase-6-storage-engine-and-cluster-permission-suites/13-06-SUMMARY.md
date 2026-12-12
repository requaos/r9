---
phase: 13-guide-phase-6-storage-engine-and-cluster-permission-suites
plan: 06
subsystem: storage
tags: [venti, fossil, gc, mark-and-sweep, roaring, trim, consolidation, zstd, no_std, alloc]
requires:
  - phase: 13-02
    provides: "Geometry::arena_of/local_block, the BlockDevice seam, TagTable, the store's tags, and the compressor seam"
  - phase: 13-04
    provides: "Fs::surviving_roots(), the snapshot table at aux_root, and Fs::at for the retained view"
  - phase: 13-05
    provides: "ConsolidationPolicy (below 40%, target Nine), ZstdCodec behind Compressor, and put_with"
provides:
  - "venti/src/gc.rs: ArenaPresence, Referenced, PurgePlan, Run, presence, runs_of, SweepMode and SweepReport, D-24/D-25"
  - "fossil/src/gc.rs: mark over the surviving roots — dir roots, pointer children, data/meta leaves, MarkIncomplete"
  - "venti/src/blockdev.rs: trim(offset, len) and supports_trim() with the Unsupported default"
  - "VentiStore::sweep(roots, mode, policy, mark): consolidation, presence, mark, purge, one TRIM per run"
  - "VentiStore::reencode(score, level) and Entry/entry_of: in-place re-encode by score, D-26"
  - "format::format_with_arena_shift: the tests' small-arena knob"
affects: [13-07, 13-08, 13-09]
actuals:
  tokens: 22179
  tasks: 3
  commits: 3
  plan_head_before: 2f0381e9423582ceead34e6bad69a4a168aadb4d
  plan_head_after: 397a15e3
tech-stack:
  added: []
  patterns:
    - "GC's sets are one RoaringBitmap per arena over arena-local block numbers; the purge is the per-arena difference"
    - "The mark is the caller's callback: venti never depends on fossil, and the roots are directories by contract"
    - "A sweep measures presence, marks, then purges; an incomplete mark returns before a tag clear or trim"
    - "TRIM is one call per contiguous arena-local run, and unsupported TRIM is reported, not fatal"
    - "Consolidation re-encodes only below 40% occupancy at level 9 and clears the old tag; its emptied blocks join the purge plan"
key-files:
  created:
    - venti/src/gc.rs
    - fossil/src/gc.rs
    - venti/tests/gc.rs
    - fossil/tests/gc.rs
    - .planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-06-RED.log
  modified:
    - venti/src/store.rs
    - venti/src/blockdev.rs
    - venti/src/format.rs
    - venti/src/lib.rs
    - fossil/src/lib.rs
    - .planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-CONTEXT.md
key-decisions:
  - "D-24: per-arena presence/referenced as Roaring bitmaps over arena-local blocks; the purge is per arena and a run never crosses one"
  - "D-25: mark or nothing — every surviving root is marked to completion, and MarkIncomplete returns before the first tag clear or trim"
  - "D-26: reencode in place by score; the score does not move, and the old tag's block is fed into the arena's purge plan so one TRIM path reclaims it"
  - "The plan's D-23 was already 13-05's licence decision, so the series continues at D-24 to D-26"
requirements-completed: [STOR-06]
coverage:
  - id: D1
    description: "Presence is exact per arena, and the mark walks every surviving root with shared blocks visited once"
    requirement: STOR-06
    verification:
      - kind: unit
        ref: "venti/tests/gc.rs#presence_names_exactly_the_live_blocks_of_a_small_arena"
        status: pass
      - kind: unit
        ref: "fossil/tests/gc.rs#mark_visits_blocks_shared_by_two_roots_once"
        status: pass
      - kind: unit
        ref: "fossil/tests/gc.rs#mark_follows_pointer_children_and_stops_at_data_leaves"
        status: pass
    human_judgment: false
  - id: D2
    description: "A missing root or pointer child aborts as MarkIncomplete before any tag is cleared or trimmed"
    requirement: STOR-06
    verification:
      - kind: unit
        ref: "fossil/tests/gc.rs#a_missing_root_is_mark_incomplete_and_nothing_moves"
        status: pass
      - kind: unit
        ref: "fossil/tests/gc.rs#a_missing_pointer_child_is_mark_incomplete"
        status: pass
      - kind: unit
        ref: "venti/tests/gc.rs#a_mark_abort_writes_nothing"
        status: pass
    human_judgment: false
  - id: D3
    description: "The purge frees exactly presence minus referenced: tags cleared, index entries removed, later get NotFound"
    requirement: STOR-06
    verification:
      - kind: unit
        ref: "venti/tests/gc.rs#the_purge_is_presence_minus_referenced"
        status: pass
      - kind: unit
        ref: "venti/tests/gc.rs#plan_only_writes_nothing_and_plans_the_same_sweep"
        status: pass
    human_judgment: false
  - id: D4
    description: "TRIM is issued once per contiguous arena-bounded run at the exact byte range; an unsupported device is reported, not fatal"
    requirement: STOR-06
    verification:
      - kind: unit
        ref: "venti/tests/gc.rs#contiguous_purged_blocks_merge_into_one_trim"
        status: pass
      - kind: unit
        ref: "venti/tests/gc.rs#a_run_never_crosses_an_arena_boundary"
        status: pass
      - kind: unit
        ref: "venti/tests/gc.rs#an_unsupported_trim_is_reported_not_fatal"
        status: pass
    human_judgment: false
  - id: D5
    description: "Consolidation re-encodes only a below-40% arena at level 9, keeps every score resolvable, and is a no-op under no codec"
    requirement: STOR-04
    verification:
      - kind: unit
        ref: "venti/tests/gc.rs#a_below_forty_percent_arena_is_reencoded_at_level_nine"
        status: pass
      - kind: unit
        ref: "venti/tests/gc.rs#an_arena_at_fifty_percent_is_not_reencoded"
        status: pass
      - kind: unit
        ref: "venti/tests/gc.rs#with_no_compressor_the_plan_is_recorded_and_nothing_moves"
        status: pass
      - kind: unit
        ref: "venti/tests/gc.rs#reencode_moves_the_entry_and_clears_the_old_tag"
        status: pass
    human_judgment: false
  - id: D6
    description: "A dropped snapshot's unique blocks are purged, the live and retained trees read every byte, and a second sweep purges nothing"
    requirement: STOR-06
    verification:
      - kind: integration
        ref: "fossil/tests/gc.rs#a_dropped_snapshot_purges_only_its_unique_blocks_and_both_trees_read"
        status: pass
    human_judgment: false
duration: 65min
completed: 2026-12-12
status: complete
---

# Phase 13 Plan 06: mark-and-sweep GC and the snapshot-drop leg — Summary

**The store now frees exactly what the surviving roots do not name: a per-arena Roaring presence, a mark over every live and retained root, a tag/index purge, one TRIM per contiguous run, and a level-9 consolidation that leaves every score where it was.**

## Performance

- **Duration:** 65 min
- **Started:** 2026-12-12T01:12:00Z
- **Completed:** 2026-12-12T02:17:01Z
- **Tasks:** 3
- **Files modified:** 11 (5 created, 6 modified across the three commits)

## Accomplishments

1. **Presence and the mark are per-arena (D-24, D-25).** `venti/src/gc.rs` carries `ArenaPresence`, the mark's `Referenced`, `PurgePlan`/`Run`, `presence` (64-slab chunks, non-zero `blake3_tag` is live, an undecodable tag keeps its block live) and `runs_of`. `fossil/src/gc.rs` walks every surviving root: a directory's own tree, its live records' children, a file's `Pointer` chain, `Data`/`Meta` leaves. The visited set is `Referenced` itself, so a shared block counts once; a parsed-root list stops a self-naming record. `format::format_with_arena_shift` is the tests' shift-8 knob.

2. **The purge and the TRIM (STOR-06).** `BlockDevice::trim`/`supports_trim` default to `Unsupported`/`false`, so every existing device compiles. `VentiStore::sweep` measures presence, marks through the caller's callback, plans `presence \ referenced` per arena, and in `Apply` decodes every purged tag before the first clear, removes each score from the index, clears the slab, and issues `trim(arena_start + block * 64 KiB, len * 64 KiB)` once per contiguous run. An unsupported device reports `trim_unsupported` and the purge still happens; `PlanOnly` writes nothing.

3. **Consolidation at level 9 (STOR-04, D-26).** `VentiStore::reencode(score, level)` reads and validates the plaintext, compresses, writes a new super-block and tag, makes the header durable, moves the index, then clears the old tag — the score never moves. `sweep` runs it before presence and the mark, only for an arena below 40%, only in `Apply`; a `NoCompressor` records the plan and moves zero bytes. The emptied old blocks join the arena's purge plan, so the same sweep's one TRIM path reclaims their ranges.

4. **The end-to-end leg.** An `Fs` on a 64-block device with 11 files and two snapshots: retention drops `s1`, `sweep(surviving_roots, Apply, Some(policy))` purges exactly `presence \ mark` (the old root, its unique data, the superseded table and the intermediate roots), every referenced block keeps its tag, the live tree and the retained snapshot read every byte, `Fs::snapshots()` still reads the table, and a second sweep purges nothing.

## Task Commits

Each task was committed atomically:

1. **Task 1: presence and mark** — `fac7dd02` (feat)
2. **Task 2: purge, index removal and TRIM runs** — `46dbdf75` (feat)
3. **Task 3: consolidation and the snapshot-drop leg** — `397a15e3` (feat)

**Plan metadata:** the docs commit that carries this file (SUMMARY only; ROADMAP and REQUIREMENTS are deliberately not ticked).

## Files Created/Modified

- `venti/src/gc.rs` — `ArenaPresence`, `Referenced`, `PurgePlan`, `Run`, `presence`, `runs_of`, `SweepMode`, `SweepReport`, `GcError`, `block_of`; D-24/D-25.
- `fossil/src/gc.rs` — `mark`: dir roots, pointer children, data/meta leaves, `MarkIncomplete`; re-exports `GcError`.
- `venti/src/blockdev.rs` — `trim` and `supports_trim` with the `Unsupported` default.
- `venti/src/store.rs` — `Entry`, `entry_of`, `live_entries`, `read_tag_slabs`, `tags_in_block`, `tag_of_block`, `sweep`, `apply_plan`, `reencode`, `consolidate`.
- `venti/src/format.rs` — `format_with_arena_shift`, the test knob.
- `venti/src/lib.rs`, `fossil/src/lib.rs` — the `gc` modules.
- `venti/tests/gc.rs` — 12 tests: presence, 4/2 purge, merged runs, the arena boundary, `PlanOnly`, unsupported TRIM, mark abort, level-9 re-encode, the 50% refusal, the no-codec no-op, direct `reencode`.
- `fossil/tests/gc.rs` — 5 tests: shared roots, pointer leaves, two abort cases, the snapshot-drop leg.
- `13-06-RED.log` — every red and mutation red verbatim.
- `13-CONTEXT.md` — D-24 to D-26.

## Decisions Made

- **D-24: per-arena sets.** One `RoaringBitmap` per arena over arena-local blocks; `presence \ referenced` per arena; a run never crosses a boundary. `ArenaPresence::blocks` is the capacity (the occupancy denominator); presence scans only `next_block` slabs.
- **D-25: mark or nothing.** A missing/unreadable root or child, a non-64 KiB pointer, or an unparseable directory is `MarkIncomplete` before any clear or trim. The mark is the sweep's callback because `venti` cannot depend on `fossil`; the roots are directories and each record's `kind` names its child (Fossil never writes `BlockType::Dir`).
- **D-26: re-encode by score.** The score is over plaintext and is never recomputed from compressed bytes; the old tag is cleared after the new tag and header are durable; the emptied old blocks join the purge plan so one TRIM path reclaims them.
- **D-23 was taken.** The plan's D-23 to D-25 became D-24 to D-26; the series stays unique.

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 2 - Missing critical functionality] Consolidation's emptied blocks would never be trimmed**
- **Found during:** Task 3 (the 30% re-encode test)
- **Issue:** `reencode` clears the old tag (the plan's D-25), so the old super-block is no longer in `presence` and the sweep's purge can never see or TRIM it. The payload bytes stay on the device, invisible to every future sweep — a permanent space leak in the one operation whose purpose is reclaiming space.
- **Fix:** `consolidate` collects the old blocks it emptied, re-reads each slab after the arena's re-encodes (a block whose slab still holds a new or other tag is kept), and `sweep` unions them into that arena's purge plan; the existing clear-then-TRIM path reclaims their ranges in the same pass.
- **Files modified:** `venti/src/store.rs`
- **Verification:** `a_below_forty_percent_arena_is_reencoded_at_level_nine` asserts one TRIM of the 77-block old generation; the 50% and no-codec tests assert no re-encode and no trim.
- **Committed in:** `397a15e3`

**2. [Rule 3 - Blocking] `sweep` takes the mark as a callback**
- **Found during:** Task 1 (writing the fossil mark)
- **Issue:** The plan's sketch is `sweep(roots, mode, policy)`, but a mark needs Fossil's `dir` parser and `tree::read`; `venti` cannot depend on `fossil`, so the store cannot walk the roots itself.
- **Fix:** `sweep(roots, mode, policy, mark)` takes `FnOnce(&VentiStore, &[Score]) -> Result<Referenced, GcError>`; `fossil::gc::mark` is that callback and the tests' closures are hand-built marks. The roots, mode and policy are the plan's; the mark is the one added argument, recorded in D-25.
- **Files modified:** `venti/src/store.rs`, `venti/src/gc.rs`, `fossil/src/gc.rs`
- **Verification:** the 4/2 purge, the end-to-end leg and the abort tests.
- **Committed in:** `46dbdf75`

**3. [Rule 3 - Blocking] `entry_of` returns the block, not only the tag**
- **Found during:** Task 1 (the mark needs the super-block to build the per-arena set)
- **Issue:** the plan's `entry_of(score) -> Option<TagEntry>` loses the entry offset, so the mark cannot name the block it visited.
- **Fix:** `entry_of(score) -> Option<Entry>` where `Entry { entry_offset, block, tag }`; Task 3's `reencode -> Result<Entry, ...>` uses the same type the plan already names.
- **Files modified:** `venti/src/store.rs`
- **Verification:** the mark tests and the direct re-encode test.
- **Committed in:** `fac7dd02`

**4. [Rule 3 - Blocking] The `Dir` block type is not written**
- **Found during:** Task 1 (the mark cannot tell a directory from a file by its tag)
- **Issue:** Fossil stores a directory as a file of records through `tree::write`, tagged `Data`/`Pointer` (D-14/D-15); the plan's "`Dir` parses it as a directory" assumes a tag byte that 13-03 never writes.
- **Fix:** the kind comes from the caller: the roots are directory roots, and each live record's `kind` names its child as a file tree or a directory. `BlockType::Dir` stays reserved. Recorded in D-25.
- **Files modified:** `fossil/src/gc.rs`
- **Verification:** the shared-root, pointer-child and end-to-end tests.
- **Committed in:** `fac7dd02`

**5. [Rule 3 - Blocking] The small-arena format knob**
- **Found during:** Task 1 (presence needs a 256-block arena)
- **Issue:** `format::format` hard-codes the 1 TiB default arena; the plan's tests ask for `arena_shift = 8`.
- **Fix:** `format::format_with_arena_shift(dev, shift)` with `format` delegating at the default; the knob is not a production default. The plan's action named it; `venti/src/format.rs` was not in `files_modified`.
- **Files modified:** `venti/src/format.rs`
- **Verification:** every `venti/tests/gc.rs` test runs on the shift-8 device.
- **Committed in:** `fac7dd02`

---

**Total deviations:** 5 auto-fixed (4 Rule 3, 1 Rule 2)
**Impact on plan:** All were required for correctness or for the code to exist at all; no scope creep. The one open design note is that consolidation on an already-below-40% arena re-encodes every live block on each `Apply` sweep with a policy (the tag carries no level); see Next Phase Readiness.

## Issues Encountered

- The 30% test first failed with `purged_blocks == 0`: re-encode had already cleared the old tags, so presence no longer saw the old generation. That is the design gap fixed above.
- The end-to-end device is 64 blocks and a directory save costs two 64 KiB super-blocks (the header write and the tail write), so 5 puts a file; 18 files exhausted the device. Sized the workload to 11 files (61 puts) and the sweep leaves 23 blocks spare.
- `RoaringBitmap` implements `Default`, so clippy's `unwrap_or_default` wanted `or_default`; the library seams and the tests are clippy-clean.

## Known Stubs

None. Every set, plan and TRIM range is wired to real tags and a real device; `NoCompressor` is a named, tested no-op, not a stub.

## User Setup Required

None — no external service configuration required.

## Next Phase Readiness

- 13-07 can call `Fs::surviving_roots()` → `fossil::gc::mark` (as the sweep's callback) → `VentiStore::sweep`, and print `SweepReport`. The mount line's GC schedule is the owner's.
- **Deferred to the owner (storage device):** the device seam now has `trim`/`supports_trim`, but `#S`/virtio-blk's DISCARD negotiation is a `port/` change and was refused in 13-01; in-guest legs 13-08/13-09 will report `trim_unsupported` until that lands.
- **For the owner's word:** consolidation is policy-driven, not idempotent by level. A sweep with `Some(policy)` on an arena that stays below 40% re-encodes its live blocks again and reclaims the previous generation in the same pass. A level marker in the tag's six reserved bytes would make it idempotent, but that is a format decision this plan did not take.
- `cargo xtask test` is green (exit 0); `venti` 66 tests and `fossil` 40 tests passed.

## Self-Check: PASSED
