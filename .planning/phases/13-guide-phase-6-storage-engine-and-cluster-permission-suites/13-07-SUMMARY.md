---
phase: 13-guide-phase-6-storage-engine-and-cluster-permission-suites
plan: 07
subsystem: storage
tags: [venti, fossil, sizing, budget, mount-report, sparse-file, 300-tib, no_std, alloc, host-test]
requires:
  - phase: 13-02
    provides: "Geometry::new's one block-count formula, plan_index's 16 MiB head floor and rule, OpenOptions/OpenReport"
  - phase: 13-03
    provides: "Fs, FsOptions and the byte-bounded BlockCache"
  - phase: 13-06
    provides: "the per-arena presence sized at 1 bit a block and the sweep's arena width"
provides:
  - "venti/src/plan.rs: SizingPlan, PlanError, for_store, fits, mount_report, store_blocks and the share constants (D-27, D-28)"
  - "venti/src/store.rs: OpenOptions.sizing and OpenReport.sizing; a plan for another store is PlanMismatch"
  - "fossil/src/fs.rs: Fs::open_with(plan) — the store and the cache from one plan"
  - "venti/tests/support/file_device.rs: a std-only sparse-file BlockDevice with allocated_bytes and Drop"
  - "venti/tests/scale.rs: the 300 TiB host proof — past u32::MAX, addresses past 4 GiB, small allocation (D-29)"
affects: [13-08, 13-09]
actuals:
  tokens: 12993
  tasks: 3
  commits: 3
  plan_head_before: f65993676515188dc398dfae7e6ca6a71907e065
  plan_head_after: ba3bf60b
tech-stack:
  added: []
  patterns:
    - "Every structure whose size depends on the store or the machine comes from one SizingPlan::for_store(store_bytes, arena_shift, budget_bytes); the report prints each size and its rule"
    - "The index takes budget/2 but never less than its 32 MiB minimum; the cache takes budget/8 (floor 1 MiB) and yields; presence is one arena at max(1 MiB, 2^shift/8); 1 MiB is reserved"
    - "OpenOptions carries the plan; a plan built for another store size, block count or arena shift is PlanMismatch, never re-planned silently"
    - "A host scale test uses a create_new sparse file, positional I/O and MetadataExt::blocks, and removes the file in Drop"
key-files:
  created:
    - venti/src/plan.rs
    - venti/tests/plan.rs
    - venti/tests/scale.rs
    - venti/tests/support/file_device.rs
    - .planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-07-RED.log
  modified:
    - venti/src/lib.rs
    - venti/src/store.rs
    - fossil/src/fs.rs
    - venti/tests/support/mod.rs
    - venti/tests/store.rs
    - venti/tests/gc.rs
    - venti/tests/compress.rs
    - fossil/tests/tree.rs
    - fossil/tests/gc.rs
    - fossil/tests/fs.rs
    - fossil/tests/snapshot.rs
    - fossil/tests/dir_large.rs
    - .planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-CONTEXT.md
key-decisions:
  - "D-27: one budget, three shares — index budget/2 with a 32 MiB floor, cache max(1 MiB, budget/8) reduced toward its floor, one arena's presence at max(1 MiB, 2^shift/8), and a 1 MiB reserve; the sum never exceeds the budget"
  - "D-28: fail closed — OpenOptions carries the plan, a different store is PlanMismatch, and a budget below the floors is NoMemory { needed, budget, structure }, never a clamp"
  - "D-29: the host sparse-file proof — a 300 TiB create_new file formats at block_count 4,955,731,456 > u32::MAX, writes and reads past 4 GiB, reopens replaying five slabs, allocates 400 KiB and removes itself"
  - "The plan's D-26 to D-28 became D-27 to D-29 because 13-06 had taken D-26; 13-08's D-29 to D-31 therefore shift by one"
requirements-completed: []
coverage:
  - id: D1
    description: "One plan sizes the index, the cache and GC's presence at two store/machine sizes; the parts re-sum under the budget and the report names each size and its rule"
    requirement: STOR-10
    verification:
      - kind: unit
        ref: "venti/tests/plan.rs#two_store_sizes_get_different_slots_capacities_and_caches_and_fit_the_budget"
        status: pass
      - kind: unit
        ref: "venti/tests/plan.rs#the_mount_report_names_each_size_and_what_set_it"
        status: pass
    human_judgment: false
  - id: D2
    description: "A budget below the floors is NoMemory, a 40 MiB budget holds the 16 MiB head floor, and a plan for another store is PlanMismatch"
    requirement: STOR-10
    verification:
      - kind: unit
        ref: "venti/tests/plan.rs#a_budget_below_the_head_floor_fails_closed"
        status: pass
      - kind: unit
        ref: "venti/tests/plan.rs#a_forty_mib_budget_holds_the_sixteen_mib_head_floor"
        status: pass
      - kind: unit
        ref: "venti/tests/plan.rs#the_open_records_the_plan_and_refuses_a_plan_for_another_store"
        status: pass
    human_judgment: false
  - id: D3
    description: "A 300 TiB sparse file formats and round-trips on the host with block_count past u32::MAX, addresses past 4 GiB and only a few allocated bytes; the file is removed"
    requirement: STOR-09
    verification:
      - kind: integration
        ref: "venti/tests/scale.rs#a_300_tib_sparse_file_formats_round_trips_and_reopens"
        status: pass
    human_judgment: false
  - id: D4
    description: "The same 300 TiB store opens under 64 MiB and 256 MiB with different head counts and capacities, and the open path names no fixed slot constant, no fixed literal and no static structure"
    requirement: STOR-10
    verification:
      - kind: unit
        ref: "venti/tests/plan.rs#one_store_opens_under_two_budgets_with_different_sizes"
        status: pass
      - kind: unit
        ref: "venti/tests/plan.rs#the_open_path_names_no_fixed_slot_count_and_no_static_structure"
        status: pass
    human_judgment: false
  - id: D5
    description: "STOR-10's kernel-heap half is recorded as deferred, so an owner reading REQUIREMENTS does not read it as fully met"
    human_judgment: true
    rationale: "The deferral is a statement about what is not measured (the kernel mount); only the owner can accept STOR-10 as a partial."
    verification: []
duration: 5min
completed: 2026-12-12
status: complete
---

# Phase 13 Plan 07: one budgeted sizing plan and the 300 TiB host proof — Summary

**Every structure that grows with the store now comes from one stated budget: the index takes half with a 16 MiB floor, the cache an eighth, GC's presence one arena and a 1 MiB reserve; the mount report prints each size and its rule, and a real 300 TiB sparse file round-trips on this host with `block_count = 4,955,731,456 > u32::MAX` and 400 KiB allocated.**

## Performance

- **Duration:** 5 min
- **Started:** 2026-12-12T02:18:10Z
- **Completed:** 2026-12-12T02:23:00Z
- **Tasks:** 3
- **Files modified:** 18 (5 created, 13 modified across the three commits)

## Accomplishments

1. **One plan, three shares (STOR-10's rule half, D-27).** `venti/src/plan.rs` carries `SizingPlan::for_store(store_bytes, arena_shift, budget_bytes)`: `store_blocks` from `Geometry::new`'s one formula; the index from `plan_index(store_blocks, budget / 2)`, never below its own 32 MiB minimum; the cache at `max(1 MiB, budget / 8)`, reduced toward 1 MiB if the parts would exceed the budget; GC's presence at `max(1 MiB, 2^arena_shift / 8)` — 2 MiB at the default shift 24; and a 1 MiB reserve. The cache yields first; the index and the presence never do. `fits()` re-sums every part.
2. **The mount report (STOR-10).** `mount_report()` prints the store, index, cache and presence lines in the shapes 13-08/13-09 grep, plus the index's `IndexPlan.rule` verbatim. The 300 TiB / 256 MiB plan reports 33,554,432 heads (64 MiB), a 64 MiB pool (4,694 banks, 1,196,970 entries), a 32 MiB cache and 2 MiB of presence; the 1 TiB / 64 MiB plan differs in all three sizes.
3. **Fail closed (D-28).** `OpenOptions { budget_bytes, sizing }`; `open` builds a plan when none is given and refuses one whose store size, block count or arena shift differs (`PlanMismatch`). A 4 MiB budget is `NoMemory { needed: 37,748,736, budget: 4,194,304, structure: "index" }`; a 40 MiB budget opens with the 16 MiB head floor and a 5 MiB cache. `OpenReport` carries the plan and keeps the index row; `Fs::open_with(plan)` sizes the store and the block cache.
4. **The 300 TiB host proof (STOR-09's host half, D-29).** `venti/tests/scale.rs` truncates a `create_new` temp file to `329,853,488,332,800` bytes, formats it, asserts `block_count = 4,955,731,456 > u32::MAX`, puts three 64 KiB and two small blocks interleaved so five tags live in five super-blocks, reads them, reopens and reads again (the replay is five slabs, not 4.9 billion), asserts the last block's tag address is past 4 GiB, and measures 65,536 allocated bytes (128 blocks) after the format and 409,600 bytes (800 blocks) after the blocks and reopen; a bare 300 TiB truncate allocates 0 blocks on this APFS. `Drop` removes the file and the test asserts its absence. Elapsed 94–97 ms across the runs.
5. **No fixed size (D-27's gate).** The same 300 TiB store opens under 64 MiB and 256 MiB with different slot counts and capacities, and a source scan over `plan.rs`, `store.rs` and `index.rs` holds the open path to no `VENTI_INDEX_SLOTS`, no fixed head literal and no `static` structure, with the 16 MiB floor derived from `size_of::<AtomicU16>()`.

## Task Commits

Each task was committed atomically:

1. **Task 1: the `SizingPlan` and the mount report at two sizes** — `81a49571` (feat)
2. **Task 2: the 300 TiB sparse-file proof on the host** — `7e54a864` (test)
3. **Task 3: the no-fixed-size gate and the kernel-heap deferral** — `ba3bf60b` (test)

**Plan metadata:** the docs commit that carries this file (SUMMARY only; ROADMAP and REQUIREMENTS are deliberately not ticked).

## Files Created/Modified

- `venti/src/plan.rs` — `SizingPlan`, `PlanError` (`NoMemory`, `PlanMismatch`), `for_store`, `fits`, `mount_report`, `store_blocks`, `INDEX_SHARE`/`CACHE_SHARE`/`CACHE_FLOOR`/`PRESENCE_FLOOR`/`RESERVE_BYTES`; D-27/D-28.
- `venti/src/lib.rs` — the `plan` module and `VentiError::Plan`.
- `venti/src/store.rs` — `OpenOptions.sizing`, `OpenReport.sizing`, the mismatch check, the plan built at open, `report()` naming it.
- `fossil/src/fs.rs` — `Fs::open_with(plan)`; `Fs::open` rides the same plan with its options.
- `venti/tests/plan.rs` — 7 tests: two sizes, the report, `NoMemory`, the 40 MiB floor, the open's plan and `PlanMismatch`, two budgets on one 300 TiB store, and the source gate.
- `venti/tests/scale.rs` — the 300 TiB sparse-file proof with its printed measurements.
- `venti/tests/support/file_device.rs` (and `support/mod.rs`) — the std-only sparse `BlockDevice`; test code, not the crate.
- `venti/tests/{store,gc,compress}.rs`, `fossil/tests/{tree,gc,fs,snapshot,dir_large}.rs` — the fixtures that opened at 32 MiB move to 64 MiB (the plan's minimum).
- `13-07-RED.log` — the first red per task, the five mutation reds and the two-size/sparse-file measurements.
- `13-CONTEXT.md` — D-27 to D-29 and STOR-10's kernel-heap deferral.

## Decisions Made

- **D-27: one budget, three shares.** The index gets `budget / 2` with a 32 MiB minimum (the 16 MiB head floor and a 64-bank pool); the cache `max(1 MiB, budget / 8)` reduced toward 1 MiB; presence one arena at `max(1 MiB, 2^shift / 8)`; 1 MiB reserve. The cache yields; the index and presence never do.
- **D-28: fail closed.** The plan is required at open (built when absent, checked when present); a different store is `PlanMismatch`; a budget below the floors is `NoMemory` with the structure named.
- **D-29: the host sparse-file proof.** The 300 TiB file, the five interleaved blocks, the reopen, the last tag address past 4 GiB and the small allocation; the in-guest leg repeats it over `#S`.
- **The plan's D-26 to D-28 became D-27 to D-29** because 13-06 had already taken D-26 (its re-encode decision).

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 3 - Blocking] The index's share cannot be a bare `budget / 2` at 40 MiB**
- **Found during:** Task 1 (the 40 MiB behaviour and the first open at 32 MiB)
- **Issue:** `plan_index` (13-02's rule) needs a 32 MiB budget for the 16 MiB head floor, because its head cap is half the budget. The plan's behaviour says a 40 MiB budget with "a 20 MiB index share" succeeds; a 20 MiB share cannot hold the floor, and a `clamp` would have panicked or silently under-sized. A 32 MiB budget also fails once presence, cache and reserve are added.
- **Fix:** the index's share is `max(budget / 2, 32 MiB)`; the cache yields to its 1 MiB floor and the plan fails closed if even that does not fit. `plan_index` and its 13-02 test are untouched; a 40 MiB budget opens with a 32 MiB index and a 5 MiB cache; every fixture that opened at 32 MiB now opens at 64 MiB.
- **Files modified:** `venti/src/plan.rs`, `venti/tests/{plan,store,gc,compress}.rs`, `fossil/tests/{tree,gc,fs,snapshot,dir_large}.rs`
- **Verification:** `a_forty_mib_budget_holds_the_sixteen_mib_head_floor`, `a_budget_below_the_head_floor_fails_closed`, and the venti/fossil suites green.
- **Committed in:** `81a49571`

**2. [Rule 3 - Blocking] `OpenOptions` gained a field, so every literal was updated**
- **Found during:** Task 1 (the compiler)
- **Issue:** adding `sizing: Option<SizingPlan>` invalidates every `OpenOptions { budget_bytes }` literal and drops `Copy` (the plan holds a `String`).
- **Fix:** `Clone` instead of `Copy` and `sizing: None` at the five test/fs sites; no behaviour changes.
- **Files modified:** `fossil/src/fs.rs`, the five test files
- **Verification:** `cargo test -p venti -p fossil` green.
- **Committed in:** `81a49571`

**3. [Rule 3 - Blocking] The `FileDevice` uses positional I/O, not `seek` + `read`/`write`**
- **Found during:** Task 2 (the trait's `read_at` takes `&self`)
- **Issue:** `BlockDevice::read_at(&self, ...)` cannot seek a `File` without interior mutability; the plan's sketch says `seek` + `read`/`write`.
- **Fix:** `std::os::unix::fs::FileExt::read_exact_at`/`write_all_at` (pread/pwrite) — the same semantics, no `RefCell`, no `unsafe`; `flush` is `sync_data`.
- **Files modified:** `venti/tests/support/file_device.rs`
- **Verification:** the 300 TiB test round-trips five blocks and reopens.
- **Committed in:** `7e54a864`

**4. [Rule 2 - Missing critical] The report adds the index rule as a fifth line**
- **Found during:** Task 1 (the plan says both "exactly these shapes" and "`IndexPlan.rule` reused verbatim")
- **Issue:** the four shapes name the floor and the store's want but not the full rule; dropping the rule leaves the report thinner than the plan's Shape asks.
- **Fix:** the four grep-able lines are emitted exactly, and a fifth `venti: index rule ...` line carries `IndexPlan.rule` verbatim. The line is additive and 13-08/13-09's greps still match.
- **Files modified:** `venti/src/plan.rs`
- **Verification:** `the_mount_report_names_each_size_and_what_set_it` asserts all four shapes and the rule text.
- **Committed in:** `81a49571`

---

**Total deviations:** 4 (3 Rule 3, 1 Rule 2)
**Impact on plan:** All were required to make the stated behaviour and the trait signatures hold; no scope creep. The one design consequence is the 64 MiB test budget (the 32 MiB index minimum plus 4 MiB of presence, cache and reserve), recorded in D-28.

## Issues Encountered

- The first open test used the old 32 MiB fixture and failed with `NoMemory { needed: 37,748,736, budget: 33,554,432, structure: "gc presence" }` — the discovery that led to deviation 1. Nothing else failed once the minimum was understood.
- The u32 mutation red fires the exact block-count assertion before the `> u32::MAX` assertion; both catch it, and the log records the actual first failure.
- `git status`/the worktree's `STATE.md` belongs to Phase 6 (its `current_phase: 6` and stopped-at Wave 1); it was deliberately left untouched, as were `ROADMAP.md` and `REQUIREMENTS.md` (the user's instruction; 13-09 owns the ticks).

## Known Stubs

None. The `SizingPlan` is built at every open, the report is printed from a real plan, the sparse file is a real file, and the only named no-op (`NoCompressor`) is 13-05's tested one.

## Threat Flags

None beyond the plan's register: the temp file is T-13-20 (removed in `Drop` and asserted), and the sizing arithmetic is T-13-19 (checked `u64`, a geometry-derived block count, the two-size re-sum).

## User Setup Required

None — no external service configuration required.

## Next Phase Readiness

- **13-08/13-09:** `OpenOptions { budget_bytes, sizing: None }` builds the plan at open; `report.sizing.mount_report()` (or `report.sizing` directly) gives the lines `ventitest` prints; `Fs::open_with(plan)` sizes the filesystem's store and cache; `venti::format::format` remains the formatter.
- **STOR-10 is partial by design:** the rule, the budget, the two-size report and the userland heap are proven; the kernel-heap half and the mount lines read in a kernel boot are deferred to the plan that mounts the engine (with STOR-13's engine half). Do not tick STOR-10.
- **STOR-09 is host-half only:** the sparse-file proof is here; the in-guest `#S` leg is 13-08/13-09's, and 13-09 owns the tick.
- **For the owner's word:** the plan's decision numbers were D-26 to D-28 but 13-06 had taken D-26, so this plan's are D-27 to D-29; 13-08's plan text (D-29 to D-31) and 13-09's references (D-30's reading, D-32's gate) therefore need a one-number shift when they run. Nothing was pushed or landed.
- **The full green:** `nix develop -c cargo xtask test` exit 0 (118 green result lines; `venti` 74 tests, `fossil` 40 tests, 0 failed), and the 300 TiB leg's final run measured 94 ms.

## Self-Check: PASSED
