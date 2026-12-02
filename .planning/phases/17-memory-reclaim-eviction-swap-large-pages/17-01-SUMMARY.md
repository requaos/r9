# Plan 17-01 — The clock sweep in the page cache: summary

**Status (2026-12-02): EXECUTED and committed on `main`, not pushed — three
commits after `281e3f4` (`b660255` the clock, `25f97d7` the cap and the
cache, `67b4107` the architectures' wiring and the batched reclaim), plus
this records commit.  The three diffs were shown to the owner and approved
together with the push of `cd9aed7..281e3f4` and Task 5's switch to
`cache.reclaim(..., target)`.  GREEN twice on `main` at `67b4107`.**

## What was built

- **The nibble protocol** (`ds/src/tpht/flattened.rs`, `b660255`).  The
  Flattened TPHT's header carries sixteen 4-bit counters in the word the
  layout reserved and never used: an entry enters at 7 (`CLOCK_INSERTED`),
  a lookup takes its slot to 15 (`CLOCK_TOUCHED`), a removal zeroes it.
  `touch(key, ptr)` is one load of the word and one read-modify-write only
  while the counter is below 15 — no writer section, since every writer is
  a read-modify-write.  `sweep_home(block, min_before) -> Sweep` is one
  writer section: it answers `Empty`, `Young { lowest }` (the block's
  coldest entry at or above the floor — nothing written, nothing aged), or
  `Cold { coldest: [Cold; 3], len }` (the three coldest occupied slots by
  counter, then position), and ages every occupied slot by one via a CAS
  retried if a touch lands inside the section.  An emptied slot is never a
  candidate.  The header stays 64 bytes (`size_of`/`align_of` asserts).
- **A home-only table with a cap** (`ds/src/tpht/growing.rs`, `25f97d7`).
  `Growth` gains `max_blocks: Option<usize>`.  `Growth::CACHE` is
  home-only at every size (`banked_from: usize::MAX`), so every cached
  page sits in a home slot with a clock — a spilled entry has none.
  `Growth::LOG` is untouched (`max_blocks: None`).  Below the cap a full
  block doubles the table as before; at the cap it answers
  `Insert::Evict { block }` / `Placed::Evict { block }`, and the cache
  sweeps that block for room.  `GrowingTpht` gains `lookup_touched`,
  `sweep_home`, and `read_slot`.
- **The page cache without its queue** (`port/src/pagecache.rs`,
  `port/src/proclog.rs`, `25f97d7`).  The FIFO `droppable` queue is gone.
  A victim is chosen by the clock from a hand in three rounds: unmapped
  pages first (gated by `unmapped_hint`, set on insert or last rmap
  removal and cleared when a whole unmapped round finds none), then
  mapped pages from blocks whose coldest entry is below `YOUNG_BELOW` (8),
  then anything (`min_before = None`).  `mark_data_dirty` finds a written
  page's entry through a `pa -> key` `BTreeMap` of untouched-data pages
  instead of walking the queue.  `reclaim(is_pinned, evict, want)` takes
  up to `want` victims in one call; `evict_one` stays as the one-victim
  form.  `record_cache_droppable` reports `state.table.len()`.
- **The cap, the hooks, and the batched evictor call**
  (`x86_64/src/pagealloc.rs`, `aarch64/src/pagealloc.rs`,
  `x86_64/src/proc.rs`, `aarch64/src/fault.rs`, `67b4107`).  Each
  architecture registers `ReclaimHooks { is_pinned, free_frame }` at boot
  and caps `PAGE_CACHE` at `cache_cap_for(total_managed)` — one block per
  twelve managed frames rounded down to a power of two, at least 64
  (2,048 frames → 128 blocks; 217,534 → 16,384; 26.2M / 100 GiB →
  2,097,152).  A full block at the cap gives its coldest unmapped,
  unpinned entry back (removed under `PAGE_CACHE`, freed after the lock
  through the hooks); if none is unmapped and unpinned, insert returns
  `Err(PageCacheError::Full)`.  Both arch evictors call
  `cache.reclaim(..., target)` once where they looped `evict_one` per
  frame (Task 5); each victim is still flushed and freed in turn.
- **Records**: `HowItWorks.md` (the page cache's clock), `UNSAFE-AUDIT.md`
  (no new site: the counters are atomics; `ds/src/tpht` keeps its two
  sites in `growing.rs` — 8 `unsafe` tokens before and after).

## Deviations from `17-01-PLAN.md`

1. **Table-wide unmapped-first via three rounds + `unmapped_hint`:** The
   plan described unmapped-before-mapped within each block.  The cache
   preserves the queue's table-wide preference for unmapped pages via
   `Round::{Unmapped, Mapped, Any}` gated by `unmapped_hint` so unmapped
   rounds do not repeat once all remaining pages are mapped.  Approved
   with the diffs.
2. **`ReclaimHooks` lock (`port/src/pagecache.rs`):** Insert-time eviction
   at the cap needs `is_pinned` and `free_frame` from the arch.  Stored in
   an unranked leaf lock (`RECLAIM_HOOKS`, matching `devproc`/`devenv`/
   `devether`) so no SMP rank is added before 17-02's D-19 ranks.
   Approved with the diffs.
3. **`mark_data_dirty` via `untouched: BTreeMap<u64, PageKey>`:** Replaces
   the FIFO queue's O(n) scan.  Approved with the diffs.
4. **Miri test-only fixes (no production code changed):**
   - `TouchingProbe` in `ds/src/tpht/flattened.rs` held a strong
     `Arc<ClockWork>` cycle back to `shard`, caught by Miri's leak
     detector at seed 8 (zero UB/data races).  Changed to `Weak<ClockWork>`.
   - `the_cache_s_growth_is_home_only_at_every_size_and_the_log_s_is_as_it_was`
     in `ds/src/tpht/growing.rs` was unscaled under Miri (`2_000` inserts
     from 64 blocks); scaled with `miri_scaled` like the other `growing`
     tests (host still tests 64 blocks / 2,000 keys verbatim).
5. **`port/src/palloc.rs` doc comments:** Two doc lines on `CacheStats::droppable`
   and `record_cache_droppable` still mention "the droppable FIFO"; left
   untouched because `port/src/palloc.rs` was outside the approved diffs.

## Before and after (`#c/sysstat` at end of mem-pressure gates, 8 MiB pool)

Every number below is read directly from the retained gate logs
(`17-01-RED.log` / `baseline-mp-*.run` before; `main-*mem-pressure*.run`
at `67b4107` after):

| Counter | x86_64 baseline | x86_64 after (pass 1 / pass 2) | aarch64 baseline | aarch64 after (pass 1 / pass 2) |
|---|---|---|---|---|
| `evict_calls` | 3 | 4 / 4 | 6 | 8 / 8 |
| `reclaimed` | 48 | 64 / 64 | 96 | 124 / 124 |
| `dropped_text` | 38 | 34 / 33 | 61 | 58 / 58 |
| `dropped_data` | 10 | 30 / 31 | 35 | 66 / 66 |
| `pinned_skipped` | 0 | 0 / 0 | 0 | 0 / 0 |
| `free_failures` | 0 | 0 / 0 | 0 | 0 / 0 |
| `palloc.hash entries` | 61 | 55 / 56 | 70 | 76 / 76 |
| `palloc.hash inserts` | 112 | 128 / 128 | 185 | 219 / 219 |
| `palloc.hash hits` | 199 | 195 / 196 | 417 | 417 / 417 |
| `palloc.hash misses` | 245 | 280 / 279 | 304 | 372 / 372 |
| `palloc.pool clean` | 294 | 301 / 301 | 147 | 147 / 147 |

The plan also noted checking table-frame overhead at 77% doubling load via
`std-r9-x64`; `std-r9.expect` does not print `#c/sysstat`, and at the
8 MiB mem-pressure pool `inserts` stays well below 64 blocks × 16 slots
(1,024 slots), so `Growth::CACHE` never doubled there.

## Verification (IG-V01)

- **RED** (`17-01-RED.log`): baseline mem-pressure counters above; Task 2
  pins (32 compile errors before diff); Task 3 pins (15 compile errors
  before diff); Task 4 hot-page pin RED on the FIFO queue (oldest page
  evicted regardless of touch).
- **GREEN, twice, on `main` at `67b4107`**:
  - `cargo xtask check`: `rc=0` (unsafe gate green; `ds/src/tpht` holds 8
    `unsafe` tokens before and after).
  - CI clippy legs (`cargo xtask clippy`, `--arch aarch64 --config virtshell`,
    `--arch x86-64 --config q35cpu`): all `rc=0`, warning counts unchanged
    (`ds` 2, `port` 43, `x86_64` 17 / `q35cpu` 32, `aarch64` `virtshell` 51).
  - `cargo xtask test` ×2: `1,483 passed; 0 failed; 3 ignored`, twice.
  - `aarch64` host tests (`a64-host-tests.sh`, matching CI's arm job):
    `default` 90 passed / 0 failed; `virtshell` 106 passed / 0 failed.
  - `boot-r9-mem-pressure-x64` (KVM) ×2: PASS, 14 stages, twice.
  - `boot-r9-mem-pressure` (aarch64 TCG) ×2: PASS, 13 stages, twice;
    post-pass confirmed no `unresolvable` fault or panic.
  - `boot-r9-std-x64` (KVM) ×2: PASS, 46 stages, twice.
  - `boot-r9-smoke-x64` (KVM) ×2: PASS, 38 stages, twice.
  - `boot-r9-churn-x64` (KVM) ×2: PASS, 8 stages, twice.
  - `boot-r9-smoke` (aarch64 TCG) ×2: PASS, 30 stages, twice.
- **Miri over `ds/src/tpht`** (all 64 seeds in four chunks of 16 on `67b4107`):
  - All 11 new `tpht` tests (`0..64`): `rc=0`.
  - Full `tpht` module (78 passed, 0 failed, 2 ignored per seed; 16/16 seeds confirmed per chunk):
    - `0..16`: `rc=0` (1,152 s)
    - `16..32`: `rc=0` (1,302 s)
    - `32..48`: `rc=0` (2,170 s)
    - `48..64`: `rc=0` (2,277 s)

## Findings

1. **`dropped_text` fell while `dropped_data` and `palloc.hash misses` rose
   at the 8 MiB mem-pressure venue** (`misses` 245 → 280/279 on x86_64
   [+14%], 304 → 372 on aarch64 [+22%]; `evict_calls` 3 → 4 and 6 → 8).
   Root cause: `CLOCK_INSERTED = 7` is strictly below `YOUNG_BELOW = 8`.
   Shared text pages hit by a second lookup (`lookup_touched`) jump to 15
   and protect their block as `Young`, so `dropped_text` fell (38 → 34/33
   on x86_64, 61 → 58 on aarch64); freshly faulted `UntouchedData` pages
   enter at 7 and are immediately eligible in `Round::Mapped` on the very
   next sweep, causing `hsort` to drop and refault its own newly loaded
   data pages.  Recorded as the `YOUNG_BELOW` tuning knob the plan flagged
   (e.g. raising `CLOCK_INSERTED` to 8 or lowering `YOUNG_BELOW` to 7, or
   re-measuring under 17-02's 1.4× anonymous swap-pressure venue).
2. **Miri leak catch on test probe:** `TouchingProbe` initially stored
   `Arc<ClockWork>` inside the shard's own probe (reference cycle, caught
   at seed 8); fixed to `Weak<ClockWork>`.
3. **`miri_scaled` discipline:** Unscaled 2,000-key `Growth::CACHE` test
   in `growing.rs` took ~25 s/seed under Miri; scaling with `miri_scaled`
   brought chunk runtime down from ~116 min to ~19 min.

## Open

- Push of `b660255`, `25f97d7`, `67b4107`, and this records commit awaits
  an explicit push word from the owner.
- Next plan in Phase 17: `17-02-PLAN.md` (swap at 4 KiB: kernel process,
  zero-IPI epoch, compressed RAM, pager, `#c/swap`).
