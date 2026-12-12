---
phase: 13-guide-phase-6-storage-engine-and-cluster-permission-suites
plan: 04
subsystem: storage
tags: [fossil, venti, snapshots, gfs-retention, commit, no_std, alloc, blake3]
requires:
  - phase: 13-02
    provides: "VentiStore with user_root and aux_root, Score, BlockType::Meta, CompressLevel and the compressor seam"
  - phase: 13-03
    provides: "Fs<D> with the live root in user_root, the Merkle file tree, the directory format and the path layer"
provides:
  - "fossil/src/snapshot.rs: the R9SNAP1 snapshot table, SnapshotTable encode/decode and GFS plan_retention"
  - "Fs::commit: a commit names the live root, applies retention and writes the table at aux_root at level 3"
  - "Fs::at(root): the read-only SnapshotView that serves lookup/read/list and refuses every mutator"
  - "Fs::surviving_roots(): the exact mark set 13-06's GC walks (live root, table block, retained snapshot roots)"
  - "VentiStore::put_with(PutOptions) and set_compressor: the level request and the replaceable compressor"
affects: [13-05, 13-06, 13-07, 13-08, 13-09]
actuals:
  tokens: 15404
  tasks: 3
  commits: 3
  plan_head_before: d32a79a96ca4ea490acdf3e4e0a5c4435d9eecf0
  plan_head_after: 93567ed3
tech-stack:
  added: []
  patterns:
    - "A snapshot is a saved root score plus a row; its blocks are already in Venti, so a commit costs one table block and the header"
    - "The snapshot table is one BlockType::Meta block at aux_root, rewritten with only the survivors per commit"
    - "Retention is a pure function of the rows and the policy; the row just committed is always kept"
key-files:
  created:
    - fossil/src/snapshot.rs
    - fossil/tests/snapshot.rs
  modified:
    - fossil/src/fs.rs
    - fossil/src/lib.rs
    - venti/src/store.rs
key-decisions:
  - "D-17: GFS two-tier retention — the last 7 daily and 4 weekly buckets, the latest row per bucket, the tiers unioned, the last row always kept, pure from the epoch"
  - "D-18: the snapshot table — R9SNAP1 header (magic, version, row count) and unpadded 45+name rows, one Meta block at aux_root, MAX_ROWS 1,456, corrupt rows refused by index"
  - "D-19: the snapshot view — Fs::at(root) holds only &Fs, serves read/lookup/list and returns ReadOnly for every mutator; surviving_roots is live root, table block, snapshots newest first, deduplicated, as a Result"
requirements-completed: [STOR-05]
duration: 12min
completed: 2026-12-12
status: complete
---

# Phase 13 Plan 04: commits and GFS snapshots — Summary

**Fossil commits name the live root in a bounded snapshot table kept on two tiers, a snapshot reads its committed tree while the live tree moves on, and `surviving_roots()` is the exact mark set GC will walk.**

## Performance

- **Duration:** 12 min
- **Started:** 2026-12-12T01:37:39Z
- **Completed:** 2026-12-12T01:49:14Z
- **Tasks:** 3
- **Files modified:** 7 (2 created, 5 modified)

## Accomplishments

- `fossil/src/snapshot.rs`: the `R9SNAP1` table codec and `plan_retention`. Every `rec_len` and `name_len` is bounds-checked before a slice; a malformed row is `CorruptSnapshot(index)` (T-13-10).
- `Fs::commit(name, epoch, level)` reads `aux_root` (empty if unset), appends the row naming the live root, applies the retention plan, writes the survivors as one new `BlockType::Meta` block and sets `aux_root`. The tree's blocks are already in Venti, so a commit costs one table block and the header.
- Retention is deterministic from the epoch alone (D-17): the latest row in each of the last seven daily buckets and four weekly buckets, unioned; the row just committed is always kept; the live root is not a row and is never droppable.
- `Fs::at(root)` returns a read-only `SnapshotView` that serves `lookup`/`read`/`list` at a committed root through a zero-capacity local cache and returns `ReadOnly` for `write`, `create`, `mkdir`, `rename` and `remove`. The view holds only `&Fs`, so no write-through shape exists.
- `Fs::surviving_roots()` is the exact GC input: the live root first, the snapshot table's own block second, then every retained snapshot's root newest first, deduplicated by score. It is a `Result` because a corrupt table must refuse rather than hand GC a short set (T-13-11).
- A commit asks the store for compression level 3 through `PutOptions`, and the tag records `COMPRESS_NONE`: the level is a recorded policy, not a claim about the bytes. 13-05's codec honours it without a format change.

## Task Commits

Each task was committed atomically:

1. **Task 1: the snapshot table and the commit (STOR-05)** - `796ed2c6` (feat)
2. **Task 2: Son/Father retention, deterministic and the live root never dropped** - `6095bd53` (feat)
3. **Task 3: the read-only snapshot view and the surviving roots** - `93567ed3` (feat)

**Plan metadata:** the SUMMARY commit (docs: complete plan).

RED evidence, with each mutation applied, run and caught, is
`.planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-04-RED.log`.

## Files Created/Modified

- `fossil/src/snapshot.rs` (new, 294 lines) — `Snapshot`, `SnapshotTable` (encode/decode/append/lookup/retain), `Retention`/`RetentionPlan`/`plan_retention`, `DAY`/`WEEK`, `MAX_ROWS`.
- `fossil/src/fs.rs` — `commit`, `snapshots`, `snapshot_table`, `surviving_roots`, `at`, `SnapshotView` (reads plus the `ReadOnly` mutators), the shared `walk_at`/`read_dir` helpers.
- `fossil/src/lib.rs` — `CorruptSnapshot(usize)`, `TableFull`, `ReadOnly` and their messages; `pub mod snapshot`.
- `fossil/tests/snapshot.rs` (new, 474 lines) — 16 host tests over `SparseDevice`: the empty commit, both views after a write, two commits across reopen, a corrupt row by index, the two retention series and their edge cases, the refusals, the roots before and after a drop, and the level-3 request through a recording compressor.
- `venti/src/store.rs` — `PutOptions`/`put_with` and `set_compressor` (see Deviations); `put` keeps its meaning.
- `13-CONTEXT.md` — D-17, D-18, D-19.
- `13-04-RED.log` — the reds and every mutation red.

## Decisions Made

D-17, D-18 and D-19 are recorded in `13-CONTEXT.md`. In brief: retention is two independent tiers unioned, anchored at the newest epoch and pure; the table is one unpadded `R9SNAP1` Meta block rewritten per commit; the view is a shared borrow of `Fs` whose every mutator returns `ReadOnly`, and `surviving_roots` is the mark set that pairs with it.

## Deviations from Plan

### 1. `venti/src/store.rs` gained `PutOptions`/`put_with`/`set_compressor` (Rule 3 — blocking seam)

- **Found during:** Task 3.
- **Issue:** the plan's behaviour requires a recording compressor to prove that a commit asks for level 3, and the store's compressor was a concrete private `NoCompressor` with the level hardcoded in `put`. Neither was observable or replaceable from `fossil`.
- **Fix:** the smallest seam: `PutOptions { block_type, level }` with `put_with`, `put` delegating at `CompressLevel::Three`, and `set_compressor(Box<dyn Compressor>)` with the field widened to `Box<dyn Compressor>`. No format change, no new dependency (`Box` is `alloc`), `put`'s behaviour unchanged.
- **Verification:** the level test installs a recorder, sees exactly `[Three]` for the commit's one put, and reads the tag back as `COMPRESS_NONE`; `cargo xtask test` stays green.
- **Committed in:** `93567ed3`.
- **Why the owner should know:** the plan's `files_modified` names `fossil/` and the phase records alone, and its prohibition says the commits name fossil/ alone. This one commit also names `venti/src/store.rs`. It is the seam 13-05's codec needs anyway, but it is a file outside the plan's list and is put here for the owner's word.

### 2. `surviving_roots()` returns `Result<Vec<Score>>`, not `Vec<Score>` (Rule 2 — correctness)

- **Found during:** Task 3.
- **Issue:** the plan's Shape writes `surviving_roots() -> Vec<Score>`, but reading the table can fail. A `Vec` signature would have to swallow a corrupt table and return a short set, which is exactly what lets GC free blocks a snapshot still names (T-13-11).
- **Fix:** `Result<Vec<Score>>`; the error is the table's own (`CorruptSnapshot`/`Corrupt`), and a caller cannot mistake refusal for an empty or short set.
- **Committed in:** `93567ed3`.

### 3. The view's read half landed in Task 1

- **Found during:** Task 1.
- **Issue:** Task 1's own behaviour — "a snapshot reads the tree as of its commit while the live tree moves on" and "a commit on an empty filesystem ... is readable" — cannot be tested without a way to read a committed root, and `Fs` only opens at `user_root`.
- **Fix:** `Fs::at` and the view's `read`/`lookup`/`list` landed with Task 1; Task 3 added the `ReadOnly` mutators, `surviving_roots` and the level seam, which is where the plan put the view's name.
- **Committed in:** `796ed2c6`, completed in `93567ed3`.

### 4. Two test choices the green records (not product changes)

- The task-1 second-commit test's epochs moved a day apart when retention landed: two commits in one day correctly keep only the later row, and that test is about the second row surviving.
- The daily retention series starts on a week boundary: the Father tier independently keeps each week's latest row, so a series starting mid-week legitimately keeps the first partial week's representative.

**Total deviations:** 1 seam outside the plan's file list (recorded above for the owner), 1 signature strengthened for safety, 1 sequencing choice inside the plan's own behaviour.

## Issues Encountered

- The first mutation of "commit names the root from before the live writes" was caught only by the second-commit test, because the snapshot-read test used the commit's return value rather than the root the table stored. The read test now reads `rows[0].root` from the table — where the plan's words put it — and the mutation is caught by the read, as named. Recorded in `13-04-RED.log`.
- The plan's "the idle-year test catches the dropped newest-row rule" is not quite true: an idle series' newest row is its largest epoch and sits inside the window either way. The rule is made observable by an out-of-order last row (a commit with an older epoch than the table's maximum), and that case is tested and catches the mutation. Recorded in `13-04-RED.log`.
- No authentication, no package install, no new dependency.

## Known Stubs

None. The `COMPRESS_NONE` tag is not a stub: the level is recorded policy and 13-05's codec is the plan that honours it (D-18).

## User Setup Required

None.

## Next Phase Readiness

- STOR-05's host half is complete: a commit names the live root, the table retains daily and weekly snapshots, a snapshot reads its committed tree, and `surviving_roots()` is exact and deterministic.
- 13-06's mark phase can consume `surviving_roots()` directly; dropping a snapshot removes its root in the same commit, and the table's own block is always in the set.
- 13-05 can install its codec through `set_compressor` and find level-3 blocks through the row's `level` byte; no format change is needed.
- STATE.md and ROADMAP.md were deliberately left alone: 13-09 owns ticking REQUIREMENTS/ROADMAP for this phase, and this worktree's branch records the run.

## Self-Check: PASSED

Verified after writing this summary: `fossil/src/snapshot.rs`, `fossil/tests/snapshot.rs`,
`fossil/src/fs.rs`, `fossil/src/lib.rs`, `venti/src/store.rs`, `13-04-RED.log` and this file
exist; `796ed2c6`, `6095bd53` and `93567ed3` are ancestors of HEAD; D-17 to D-19 are in
`13-CONTEXT.md`.
