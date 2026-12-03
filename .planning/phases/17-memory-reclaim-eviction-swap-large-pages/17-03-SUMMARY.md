# Plan 17-03 — The 2 MiB block class: summary

**Status (2026-12-03): EXECUTED, PUSHED and CI green — 33 code commits
after `0d58675` (`44e11be`..`5667d8f`) and the records commit `8383fc6`;
`origin/main` = `8383fc6` since the owner's approval.  The three
`port/src` diffs of the plan (`44e11be`, `4d85b74`, `fd5836f`) were shown
to the owner and approved before landing; the later commits touch the
two architectures and the gate's program alone.  GREEN twice on both
architectures (`boot-r9-swap-x64` KVM ×2 + TCG ×1; `boot-r9-swap`
aarch64 TCG ×2) on the final commit, all ten regression gates green at
their stage counts, the large-memory series green at 8G/32G/100G/128G,
`cargo xtask test` 1,534 passed and 0 failed, the aarch64 host legs 97
and 113, the three CI clippy legs at the 17-02 warning counts save three
`port` findings (cleared after the records, `51bdb92`).  MEM-24 ticked,
with one clause of it amended by this plan and confirmed by the owner
("fine until we get block-backed swap").  Three follow-up commits made
after the records (`51bdb92`, `f609e84`, `fbd3da8`, "After the records"
below) are on `main`, not pushed.  The aarch64 HVF pass is the owner's.**

## Task 1: the walkers, read on both architectures

Read before the first edit and read again on the final code; the table
is the second reading, with the tree at `0d58675` for "before".

**x86_64**

| Walker (`x86_64/src/proc.rs`) | Before | Now |
|----|----|----|
| `pml4_leaf_slot` (`:1058`) | the level-3 slot for `va`, nothing else | the slot alone of `pml4_leaf_slot_with_size`: for any address of a promoted window it is the page-directory slot |
| `pml4_leaf_slot_with_size` (`:1032`) | — | the leaf slot and its size: a level-2 entry with `PTE_PS` answers that slot with `PAGE_SIZE_2M`, else the level-3 slot with `PAGE_SIZE_4K` |
| `pml4_pd_slot` (`:1066`) | — | the level-2 slot for a 2 MiB-aligned address, `Some` while the entry is zero (a restore after Pass A) |
| `pte_swap_zero` (`:1171`) | `swap(0)` on whatever slot it was given | a CAS loop that refuses a `PTE_PS` slot and returns 0 without touching it |
| `pte_swap_zero_block` (`:1191`) | — | a CAS loop that refuses any slot without `PTE_PS` |
| `pml4_unmap_user` (`:978`) | walks three levels and clears the level-3 entry | returns `false` on a level-2 `PTE_PS` entry: it never clears a 2 MiB leaf |
| `pml4_unmap_user_2m` (`:1004`) | — | clears a present `PTE_PS` leaf at a 2 MiB-aligned address |
| `pml4_map_user_2m` (`:894`), `pml4_demote_user_2m_with_table` (`:1086`) | — | the leaf written into the level-2 slot; demotion through a table page the caller holds, the entry replaced by one Release store |
| `pml4_reclaim_empty_pt` (`:1141`) | absent | exists, pinned by its test (`proc.rs:6626`), **called by no kernel path** (below) |
| `lookup_mapping` (`maplog.rs:164`) | — | the page's own record, then the window's base when that record is 2 MiB: the one way an address inside a promoted window finds its record |

`PTE_PS` occurred in `directmap.rs` alone before.  Now it is in
`proc.rs`'s walkers and in the two files that clear, restore and read a
block leaf by its size, `sharedseg.rs` and `swap_arch.rs`, and in no
fourth file.

The callers, by what they are given.  Every `pte_swap_zero(pml4_leaf_slot(..))`
site works on a 4 KiB record or an unmapped address, where the slot is a
level-3 one: the self-reclaims' candidates and skipped pages
(`reclaim_own_shared_pages`, `swap_arch.rs:1302`;
`reclaim_own_anon_pages`, `:1413`, `:1469`), the private pages of Pass A
and of its fallback tier (`pager_reclaim_anon_batch`, `:1707`, `:1993`),
the holders' leaves of a segment page being evicted (`:1888`, `:1909`) or
committed (`commit_pass_b_candidate`, `:2390`, guarded
`sz == PAGE_SIZE_4K`), `promote_window`'s clearing of the old 4 KiB
leaves (`sharedseg.rs:998`), `settle`'s own rollback (`:1306`, guarded the
same way), and the fault-path swap of plan 17-02 (`proc.rs:1282`).  Had
any of them been handed a `PTE_PS` slot it would now refuse.  The 4 KiB
cancel (`try_cancel_evicting_with`, `swap_arch.rs:567`) is reached only
when the record is not 2 MiB; the restores beside it (`:589`, `:603`,
`:611`) take 4 KiB records.  A 2 MiB leaf is cleared by
`pte_swap_zero_block` on a slot `pml4_leaf_slot_with_size` reported as
2 MiB — the demotion of every holder (`sharedseg.rs:1569`),
`settle_block`'s rollback (`:1230`), Pass A on a block and the fault-path
page-out (`pager_reclaim_anon_batch`, `swap_arch.rs:1831`;
`page_out_one_block_for_self`, `:2268`), the block's commit
(`commit_pass_b_block`, `:2167`) — or by `free_span`, which picks its
clearing by the record's size (`sharedseg.rs:1741`).  It is restored
through `pml4_pd_slot` (`try_cancel_evicting_with`, `swap_arch.rs:558`;
`restore_pass_b_block`, `:2199`).  `pml4_unmap_user`'s callers unwind
4 KiB records (`fault.rs:368`; `try_page_in_private`, `swap_arch.rs:659`,
`:713`, `:736`, `:763`; `fork_alias_swapped`, `:2584`;
`proc.rs:1716`..`:4709`; `sharedseg.rs:1277`); `pml4_unmap_user_2m`'s take
2 MiB records (`proc.rs:2465`, `:2549`, `:2580`, `:4456`;
`sharedseg.rs:1092`, `:1166`, `:1214`).

**aarch64**

- `map_to` (`vm.rs:548`) has three arms.  `Page4K` walks to level 3 and
  sets the page bit; `Page2M` walks to level 2 and writes the block
  descriptor there; `Page1G` to level 1.  Before this plan the `Page2M`
  arm's only callers were the kernel's own ranges (`map_phys_range`,
  `pre_mmu/vminit.rs`); no user address had been given a 2 MiB entry on
  this kernel.  `map_user_2m_replacing_l3` (`:852`) is its user caller
  now — through `map_active_user_2m` (`fault.rs:617`) — and hands back
  the level-3 table it displaces, for the quarantine.  `demote_2m`
  (`:955`) fills a new level-3 table and swaps it under the entry;
  `unmap_2m` (`:971`) clears a block descriptor.
- `leaf_entry_with_size_mut` (`:723`) is the one leaf walker: a valid
  level-2 block answers its descriptor with `PageSize::Page2M`, anything
  else walks to the level-3 descriptor.  `leaf_entry_mut` is the same
  walk returning the slot alone.  `with_user_leaf_with_size_mut` (`:769`),
  `with_user_leaf_mut` (`:798`) and `with_user_l2_slot_mut` (`:809`) run
  the walk through the calling CPU's own `TTBR0_EL1`, interrupts off,
  allocating nothing; in a host test they answer `None`.
- `unmap_user` (`proc.rs:3820`) writes an empty level-3 descriptor through
  `map_to`; `unmap_user_2m` (`:3833`) is `unmap_2m`.  `reclaim_empty_l3`
  (`vm.rs:1000`) exists, is pinned by its test (`vm.rs:1849`) and, as on
  x86_64, is called by no kernel path.
- The callers: `restore_proc_leaf`, `check_and_clear_af_on_proc` and
  `clear_leaf_on_proc` (`swap_arch.rs:470`, `:1509`, `:1534`), and the
  self-reclaim's own leaf clear (`:1336`), take a 4 KiB leaf and check
  the address it names; their `_2m` twins (`:519`, `:1558`, `:1580`)
  require `Page2M`; `promote_window` clears only `Page4K` descriptors
  (`sharedseg.rs:954`), the demotion only block descriptors (`:1544`);
  `settle` and `settle_block` roll back by size (`:1202`, `:1278`);
  `unmap_user_2m`'s callers hold 2 MiB records (`proc.rs:1652`,
  `:1738`, `:1769`, `:3805`; `sharedseg.rs:1048`, `:1139`, `:1183`,
  `:1697`).

**A window's interior.**  A 2 MiB record is keyed at the window's base, so
`mapping_log.get` by a page inside the window misses it.  The process's
own records are found through `lookup_mapping` on both architectures
(`x86_64/src/maplog.rs:164`, `aarch64/src/maplog.rs:335`): the fault
handler's "already mapped" test and `first_touch_step`'s first look.  The
segment's block record is keyed by the window's offset, and the pager's
Pass A reads it with that key.  The one path that reads neither — a
holder with no record of the window faulting inside it while the pager
evicts the block — is the race closed in `f38848a` (below).

**The empty table page.**  A promotion leaves each holder's level-3 table
for the window empty, and a demotion allocates each holder a new one.  The
plan says a promoted window's table page is freed when its last entry
leaves.  The helper that does it is built and pinned on both
architectures; nothing called it.  Wired after the records, on the
release paths alone, by the owner's choice (`fbd3da8`, below).

## Commits on `main` (ahead of `origin/main` at `0d58675`)

The plan's tasks:

1. `44e11be` — `feat(palloc): add 2 MiB block class backed by SuperpageResidency` (Task 2)
2. `c454bb4` — `feat(vm): add 2 MiB user leaves, PTE_PS/L2 walkers, demotion, and empty-table reclaim` (Task 3)
3. `dfc35f8` — `feat(sharedseg): add adaptive 2 MiB window promotion` (Task 4)
4. `4d85b74` — `feat(swap): add whole-block 2 MiB swap via pinned handle-table frames` (Task 5)
5. `fbd593a` — `feat(sharedseg): add in-place 2 MiB demotion on partial segfree and cutting exec partition` (Task 6)
6. `fd5836f` — `feat(gate): add #c/sysstat blocks line and bigblock 2 MiB leg on both arches` (Task 7's leg)

Found while the plan ran, each its own commit: `8acb543`, `704767b`,
`4ed7de5`, `19e3ebd`, `8f8d223`, `883474a`, `be289a3`, `84fc5fe`,
`9474d00`, `881b319`, `8645a95`, `db5d708`, `c425274`, `1d708ae`,
`e6eecb6`, `ff588a1`, `d9a3d3d`, `e33b498`, `975ac95`, `9c0a669`,
`4c7c1d8`, `7612227`, `e3cc056` — the crash's fix `f38848a` — and after
it `0e22294` (the fix's host tests), `1d64e69` (the plan's lints cleared
on both architectures) and `5667d8f` (the bench's dense scan).

## What was built

- **The block class** (`port/src/palloc.rs`, `port/src/superpage.rs`,
  `44e11be`, MEM-24): one `SuperpageResidency` line of 512 bits per 2 MiB
  window of managed RAM, taken at `init_ranges`; a window whose line is
  empty is a block of `blocks_free`, its 512 frames in no 4 KiB pool.
  `alloc_block` takes one and sets the line full; `free_block` is the
  reset; `demote_block` makes a live block 512 active 4 KiB frames on the
  same frames.  The free that empties a clean window and the refill that
  zeroes a dirty frame form a block; a 4 KiB allocation never carves one
  while a frame is free in any pool and carves one when none is; the
  managed count, the low water and the high-water target count a block as
  512; `palloc_high_first` reverses the blocks' order and nothing else;
  `block_reserve=<n>` (default 64) is what the pool reports.  Every module
  of it stays under `#[forbid(unsafe_code)]`.
- **The leaf and the demotion** (both architectures, `c454bb4`): the
  walkers of the table above; `MappingRecord::at_2m` and
  `lookup_mapping`; a 2 MiB leaf maps its 512 pages with its kind's
  permissions; demotion yields 512 leaves to the same frames and the
  block entry is gone; `invlpg` of any address in the window.
- **The promotion** (`sharedseg.rs`, `fault.rs`, both, `dfc35f8`, D-14):
  thresholds 64, 128, 256, 384 and 448 faults a window; at one the
  faulting process promotes — the mark (a first touch answers `Again`, a
  resident page's fault blocks and is woken), every holder's leaves
  cleared under `PROC_TABLE`, one epoch, the block taken, the pages
  copied, one block record, one 2 MiB leaf and record in every holder
  that had mappings there, the old frames and the replaced tables to the
  quarantine.  No block free at the 64th fault: the window retries at its
  next threshold.
- **Whole-block swap** (`port/src/pageout.rs`, `port/src/swapindex.rs`,
  both, `4d85b74`, D-06): Pass A marks a block record `evicting` and
  clears every holder's block leaf; Pass B compresses the 512 units into
  one pinned 4 KiB handle-table frame, puts one `SwapEntry::HandleTable`
  in the index for the window, and frees the block once.  Page-in takes a
  fresh block — none free: the fault pages out another block, its own
  segments' first (`page_out_one_block_for_self`, D-10), and with none
  anywhere dies `out of memory: no 2 MiB block` (D-13) — decompresses the
  512 units with each checksum checked, and frees the handle table.  A
  fault during Pass A cancels; a corrupted unit kills with `swap: corrupt
  page` and maps nothing.
- **Demotion by `segfree` and by exec** (both, `fbd593a`): a span that
  cuts a window demotes it and the other 511 pages read right; a
  whole-window `segfree` does not; an exec partition that cuts a window
  demotes and one that does not, does not; a table frame that cannot be
  had frees nothing and answers `out of memory`.
- **The leg** (`fd5836f`, `883474a`, `881b319`, `4ed7de5`): `/bin/bigblock`,
  a raw program of the chain image on both architectures, proves the
  sequence through `#c/sysstat`'s `blocks` line — 63 faults promote
  nothing and the 64th promotes with its 63 pages intact and a forked
  child reading the promoted window; whole blocks page out and back
  byte for byte; a whole-window `segfree` demotes nothing and a one-page
  one demotes once with pages 1..63 intact — and the swap gate runs it
  before swapstress on both architectures.
- **The zram-only demotion** (`db5d708`, `e6eecb6`, `975ac95`): with no
  block device, a block whose 512 units do not fit the pool is demoted in
  place instead of being left whole and resident, so the 4 KiB pager takes
  its compressible pages and the noise stays.
- **The counters**: `#c/sysstat` prints `blocks free= reserve= promotions=
  demotions= block_out= block_in= no_block=` on both architectures, the
  live pool's on x86_64 and aarch64 alike, with `block_stats` registered
  as `devcons`'s hook where `dev_exec` is set.

## The crash, and what closed it

swapstress's fork leg killed the aarch64 gate under TCG at `-smp 2`
(`e3cc056`): two trap dumps in one boot, both `DataAbortSameEl`, at
`far_el1` `0x000480000c3aa592` and `0x000480000c3aa60a` — `KZERO + tag +
0x38`, a read of a mapping-log directory through a frame that is not
one.  Read against the kernel's ELF, the two are the pager (pid 2) on
CPU 0 and swapstress (pid 13) on CPU 1, each through the same corrupted
directory; the last page-in the step printed is page 3129 of the
segment, and page 3130's write never faulted.

The cause, shared by both architectures and closed in `f38848a`.  Pass A
marks a shared 4 KiB page `evicting` whether or not a holder has a leaf
to clear; after a zram-incompressible block is demoted in place, every
sub-page is a first touch for its holder.  Inside the epoch wait before
Pass B that holder faults, and `settle` mapped the page without a look at
`evicting`.  The commit then took the segment's record and the holder's
fresh one and freed the frame without clearing the leaf Pass A had never
seen.  The leaf outlived `segdetach` — it has no record to release — and
the next user write at that address went through it into whatever the
frame had become.

Measured on `e3cc056` with a detector at the commit (`17-03-RED.log`): 24
leaves in 8 of 8 gate runs, and not one of the 24 addresses faulted in
the step that reused them.  Two of the eight runs failed, both
`fork child mismatch` — in one of them the leaf stood at page 3432 of the
segment and the fork child read page 3432's pattern at page 3290: the
stale leaf's frame had been taken again as a live page of the same
process, and the write through the leaf overwrote it.  Since the fix, 10
of 10 runs of its tree are green and 7 more of a diagnostic build of it,
on top of the matrix below.  By counts alone that is suggestive and no
more; the detector's lines are the evidence.

The fix: a first touch cancels an in-flight eviction of the page or the
window it is about to map and restores the leaves Pass A cleared, before
it takes a reference; `settle` and `settle_block` re-check under
`PROC_TABLE` that the record still stands and nothing promotes or evicts
it, and otherwise undo their own leaf and record there; the pager's
commits clear each holder's leaf as they take its record.  `0e22294` pins
both layers for a page and for a block window on x86_64 — red on
`e3cc056` at `the touch cancelled the eviction` and at `no holder keeps a
leaf to the freed frame` — and the engine's side on aarch64, where a host
test has no page tables.  The same commit, by reading and seen in no
gate: a pager demotion runs with no holder of its own, so the last
holder's `release` could free the segment under it (it is pinned now, and
`release` waits); the pager counted a segment's pages through
`for_each_in_block_held` without `PROC_TABLE`, which it requires; a 4 KiB
cancel restored one holder's leaf where every holder's had been cleared.

## Measured

**256 MiB read on 4 KiB leaves and on promoted 2 MiB leaves** —
`/bin/bigblock bench` under KVM (`q35`, `-cpu host`, `-smp 2`), a 1 GiB
guest with 200,000 managed frames, on one P-core of an i7-1260P (the
guest pinned to it; the unpinned runs agree).  Five runs, 128 promotions
in each, both leaves reading the same bytes.

| Scan | 4 KiB leaves | 2 MiB leaves | 2 MiB against 4 KiB, per run |
|----|----|----|----|
| Stride: one word per 4 KiB page, 16 passes (1,048,576 reads) | 15.98 ms (15.7–16.2) | 17.69 ms (17.2–18.0) | 1.066–1.142, mean 1.107 |
| Dense: one word per 64-byte line, 4 passes (1 GiB) | 45.8 ms (45.1–48.2) | 46.6 ms (44.1–51.4) | 0.964–1.132, mean 1.017 |

The plan asked for a measured number, not a stage, and this is it.  On
this host a promoted leaf buys nothing in the cost of reading: the
stride scan — every access a TLB miss, whichever leaf maps the page —
is 7 to 14 % *slower* through a 2 MiB leaf in every run, and the dense
read does not differ outside the run-to-run spread.  The bench mode
measured the stride scan only until `5667d8f` added the dense one; four
earlier pinned runs of the stride scan alone agree (15.7–15.9 against
16.9–18.3 ms).  What the block class is for is elsewhere: one record for
512 pages in the log, 512 frames taken and returned as one, and a
block's page-out as one index entry and one handle-table frame.

**The swap gates' captures** (`palloc_max_frames=4096 zram=8M`, `-smp 2`,
final commit).  `bigblock`: 63 faults promote nothing; the 64th promotes
(`promotions=1 free=0`); `swap ok (block_out=5 block_in=2..3
promotions=6..7)`; `demote ok (demotions=1)`; `PASS` — in every one of
the five runs.  `#c/sysstat` after all three workloads, and the leg's
own line after its page-out:

| Gate | `blocks` line | `bigblock: swap ok` |
|----|----|----|
| aarch64 TCG ×2 | `free=0 reserve=64 promotions=9 demotions=4 block_out=5 block_in=4 no_block=22` | `block_out=5 block_in=2 promotions=6`, both |
| x86_64 KVM ×2 | `free=0 reserve=64 promotions=7 demotions=2 block_out=6 block_in=4 no_block=25..26` | `block_out=5 block_in=3 promotions=6`, both |
| x86_64 TCG ×1 | `free=0 reserve=64 promotions=8 demotions=2 block_out=6 block_in=4 no_block=17` | `block_out=5 block_in=3 promotions=7` |

**The large-memory series** (`boot-r9-large-memory-x64`, KVM, `-smp 2`,
with the 1 GiB load; the backing by the gate's rule):

| Guest | Backing | Frames managed | Heap cursor of 33,554,432 | `blocks` line |
|----|----|----|----|----|
| 8G | memory | 2,052,061 | 2,387,968 | `free=31 reserve=64 promotions=0 demotions=0 block_out=0 block_in=0 no_block=0` |
| 32G | a sparse file | 8,343,517 | 3,178,496 | the same |
| 100G | a sparse file | 26,169,309 | 5,541,888 | the same |
| 128G | a sparse file | 33,509,341 | 6,451,200 | the same |

Thirty-one free blocks (62 MiB) from 8G to 128G: the class takes nothing
from the machine's size, and the heap's cursor spreads 4,063,232 bytes
across the series, under the gate's 8 MiB.

## Deviations from `17-03-PLAN.md`

1. **Demotion is not only a `segfree`'s or an exec's.**  The plan: "only
   a `segfree` or an exec partition that cuts a window demotes it", and
   "a block is wholly in RAM or wholly out".  With zram alone, a block
   holding incompressible units could never leave as one unit, and whole
   blocks of noise stayed resident under pressure.  `db5d708` demotes such
   a block in place when its page-out answers `Incompressible` — or
   `SwapFull` with arenas still to be had — so the 4 KiB pager takes its
   compressible pages.  The plan's rule stands for every other case.
2. **A promotion restores the window's swapped pages** (`9474d00`).  The
   plan's step 4 copies the resident pages; under memory pressure some of
   a window's 4 KiB pages are in zram when its 64th fault comes, and
   without this they would have been lost silently.
3. **A promotion or demotion is serialised with the pager**
   (`9474d00`, `8645a95`, `9c0a669`, `f38848a`): a `PromoFlight` held
   across it, the pager's scans skipping the segment meanwhile, and the
   promotion first waiting for any eviction of the window to clear.  The
   plan's steps name no such wait.
4. **The leg runs before swapstress**, and its program touches 448 pages
   of a window in 64-fault steps (`883474a`, `881b319`): swapstress
   scatters long-lived 4 KiB pages across every window of a 16 MiB pool,
   and after it the leg found no whole block to page out.
5. **The pager's floors and batches moved while the leg ran** — the
   metadata floor, the size of Pass A's anonymous batch, the share of it
   reserved for shared segments, the reserve of frames for swap's own
   tables, the hot-text floor at the reserve's edge, the self-reclaim
   keeping a process's own stack and Tos and taking its shared segment's
   pages too.  Each is one of the commits above; none changes a rule the
   plan states.
6. **The bench measures a dense read as well as the stride** (`5667d8f`):
   the plan says "the time to scan 256 MiB", and a 4 KiB stride is the one
   pattern where a larger leaf cannot help.
7. **Lint**: `1d64e69` clears the warnings the plan's own commits added
   in the two architectures; the three in `port/src/palloc.rs` wait.

## Verification (IG-V01)

- **RED (`17-03-RED.log`):** Tasks 2–6's pins on the tree before each
  diff, each a build refusing the missing item by name; the leg on the
  kernel of plan 17-02 (`bigblock: FAIL: no blocks line in #c/sysstat`);
  and the crash — the abort itself, the detector's 24 leaves in 8 runs,
  and the fix's own pins red on `e3cc056`.
- **GREEN on `5667d8f`** (the tree byte-identical to the commit on every
  gate run):
  - `cargo xtask check`: PASS (`rc=0`).
  - `cargo xtask test`: **1,534 passed; 0 failed; 4 ignored** (1,520 at
    17-02; the x86_64 leg 251).
  - aarch64 host tests (`a64-host-tests.sh`): `default` 97/0, `virtshell`
    113/0 (92 and 108 at 17-02).
  - All 3 CI clippy legs: `rc=0`.  Warning counts `ds` 2, `x86_64` 16 /
    `q35cpu` 32, `aarch64` `virtshell` 49 — the 17-02 baseline less one.
    `port` 46 against 43: three `manual_is_multiple_of` in
    `port/src/palloc.rs`, whose diff waits for approval.
  - **Swap gates (`-smp 2`):** `boot-r9-swap-x64` KVM ×2 PASS, TCG ×1
    PASS; `boot-r9-swap` aarch64 TCG ×2 PASS — 34 stages in each, `bigblock: PASS` and `swapstress: PASS` in each.  The same five
    on `0e22294`, the test commit alone.
  - **Regression gates (all 10 PASS):** x86_64 (KVM) `mem-pressure-x64`
    (14 stages), `churn-x64` (8), `smoke-x64` (38), `std-x64` (46),
    `smp-stress-x64` (19), `services-x64` (15), `net-smoke-x64` (90);
    aarch64 (TCG) `smoke` (30), `mem-pressure` (13), `net-smoke` (84).
  - **The large-memory gate** on x86_64: the series above, PASS at every
    size, the block lines at 100 GiB of managed frames as the plan asked.
  - Miri: not run — `ds/` is untouched, the plan's one condition for it.
- **Unsafe** (`UNSAFE-AUDIT.md`, the plan's note): zero new sites in
  `ds/` and `port/`; +25 lint-visible blocks in `x86_64/` (10 in
  production code, 15 in tests) and +32 in `aarch64/` (24 and 8), each
  with its `// SAFETY:` contract under the workspace's
  `undocumented_unsafe_blocks = deny`.

## After the records (2026-12-03)

The owner's words on the records: the push approved (`0d58675..8383fc6`;
`origin/main` = `8383fc6`, CI green on both workflows), the `port/src`
lint approved, MEM-24's amendment "fine until we get block-backed swap",
the empty table page "only on release paths", and the block class's
value stated as "one record per 512 pages and a page-out as one unit",
to be leaned on "without depending on it for any expected read speed
advantage" — which is what the bench above measured.

1. `51bdb92` — `style(palloc): use PhysAddr::is_multiple_of for the 2 MiB
   block alignment checks`: the `port` clippy leg returns to its 17-02
   baseline of 43.
2. `f609e84` — `fix(syscall): change a process's attached-segment list
   under PROC_TABLE`.  The owner asked whether the unlocked mutations had
   corrupted anything, or were lock-free by design.  Neither is the case.
   `attached` is a plain `Vec`, pushed by `segattach` and cut by
   `segdetach` through a `ProcGuard` that holds no lock, while the pager
   reads it on the other CPU under `PROC_TABLE` — Pass A, every commit,
   `release`, the promotion and demotion loops.  No run showed it, and no
   gate could have: every gate program changes the list at its tail
   alone (appended, or the last element removed), where the worst a
   reader sees is one element more or less.  The shapes no gate runs — a
   push past the capacity, which frees the buffer a reader may be in; a
   removal from the middle, which shifts an element under a reader
   looking for an earlier one — end as `f38848a` did, with a holder missed
   at the commit and its leaf left on a freed frame.
   `push_attached` builds the new list before the lock and swaps it in
   whole, the old buffer dropping after it; `remove_attached` shifts in
   place under the lock.  The pins, red on the tree before
   (`17-03-RED.log`), are on both architectures.
3. `fbd3da8` — `feat(vm): an emptied 4 KiB table goes back on the
   release paths (MEM-24)`: the empty table page, by the owner's choice
   of the release paths.  After `release_pages` clears a 4 KiB leaf
   (`segdetach`, `segfree`, the brk shrink), a look with no lock asks
   whether the table over it is empty; if so the unlink is made under
   `PROC_TABLE` and the page goes back after the lock.  `bigblock` sees
   it on both architectures (`table ok (touch=3..4 back=2)`), and the
   x86_64 pin counts the frame.

Verified on `fbd3da8`: `cargo xtask check` and the three clippy legs exit
0 at the 17-02 baselines (`ds` 2, `port` 43, `x86_64` 16 / `q35cpu` 32,
`aarch64 virtshell` 49); `cargo xtask test` 1,536 passed, 0 failed,
4 ignored; aarch64 host tests 98/0 and 114/0; the swap gates ×5 at 35
stages, `smoke-x64`, `std-x64` and aarch64 `smoke` all PASS.  The
follow-ups add no site in `ds/`, `port/` or `x86_64/`, and five in
`aarch64/`'s production code and one in its tests (`UNSAFE-AUDIT.md`).

**Two intermittent failures of the swap gate were met while verifying
these, and each reproduces on the tree before them** (`8383fc6`'s
kernel; `17-03-RED.log` has the counts):

- After swapstress exits, `#c/swap` has read `4/2048` and `9/2048`
  stored where the driver requires `0`.  About one run in fifteen, the
  same on the baseline tree and on each of today's trees.  Each time the
  used pages read lower by the same number (761 for 765 with four, 756
  with nine): the shape of pages belonging to processes still alive that
  the pager paged out under swapstress's 1.1× fork leg, not of a leaked
  slot.  That reading is an inference from the two numbers; which
  process owns the units was not measured.
- Once on the baseline tree, in forty runs, swapstress stopped in its
  first phase: `/bin/swapstress` printed `start` and never `dirtied`,
  for the driver's 600 seconds.  A wedge under paging, on the unmodified
  kernel; whether the guest was spinning or idle was not recorded.

Neither is in CI: the swap gates have no job there.

## Open

1. **The swap gate's two intermittent failures** (above): the post-exit
   reading and the wedge.  The first costs ten minutes of waiting each
   time it lands, the second is a kernel defect by all appearances.
2. **aarch64 never returns a process's intermediate page tables.**  By
   reading the code: `Proc` keeps no list of them (x86_64's
   `mapping_tables` has no counterpart), `free_user_mappings` clears the
   leaves and nothing else, and the deferred reap frees the root page and
   the stack's frames alone.  Not measured.
3. **`cargo xtask test` failed twice today in its `port` leg**, on
   `smp::tests::request_shootdown_flushes_pending_epoch_before_pre_acking_self`
   (`pending epoch requires a full flush on the initiator`: left
   `Some(20480)`, right `None`), green in the two runs after each time
   and in 25 runs of that module alone: a parallel test's epoch leaking
   into this one, the shape 17-02's record already names.
4. **The aarch64 HVF pass** over the swap gate: the owner's machine's.
