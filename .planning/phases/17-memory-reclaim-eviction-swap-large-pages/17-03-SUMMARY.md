# Plan 17-03 — The 2 MiB block class: summary

**Status (2026-12-03): EXECUTED and PUSHED — 33 code commits after `0d58675`
(`44e11be`..`5667d8f`) and the records commit `8383fc6`; the three
`port/src` diffs of the plan (`44e11be`, `4d85b74`, `fd5836f`) were shown to
the owner and approved before landing, and the later commits touch the two
architectures and the gate's program alone.  GREEN twice on both
architectures (`boot-r9-swap-x64` KVM ×2 + TCG ×1; `boot-r9-swap` aarch64
TCG ×2) on the final commit, all ten regression gates green at their stage
counts, the large-memory series green at 8G/32G/100G/128G, `cargo xtask
test` 1,534 passed and 0 failed, the aarch64 host legs 97 and 113, the
three CI clippy legs at the 17-02 warning counts save three `port` findings
(cleared after the records, `51bdb92`).  Then, at the owner's word of 2026-12-03
("I approve the diffs and the push"), the twenty commits above it — the three
`port/src` commits of the performance reading ("The performance reading"
below) among them — so `origin/main` = `dabb942`.  CI on `dabb942`: the
`gates` workflow green; the `xtask` workflow red in its `tests` job alone
("Open", below).  On `main`, not pushed, eight commits above it: the fallback
tier's quota panic (`5012d63`), the look-then-use gap on x86_64 (`d36ad34`)
and on aarch64 (`6fd3f24`) — A7 closed —, the pager's heavy floor through a
fork (`aa46221`) and a batch whose deficit is gone by its commit
(`39adde4`) — the swap gate's post-exit reading —, the gate program's
two steadings, bigblock's wait for the pager's block (`3fbba68`) and its
table step made again (`e2c9a44`), and a test's own defect (`0ca2896`).
One `port/src` diff waits on the branch
`gap-port` for the owner's approval: the pin counts' orderings.  MEM-24
ticked, with one clause of it amended by this plan and confirmed by the
owner ("fine until we get block-backed swap").  The aarch64 HVF pass is the
owner's.**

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

## The performance reading (2026-12-03)

The owner's words on these records: "you need to prove that you didn't
just add some slow and expensive mechanism that only introduces bugs,
locks and latency.  Never freeing a process's intermediate page tables on
`aarch64` is a glaring issue and cloning the whole `Segments` struct on
every page fault sounds wrong too.  I want to keep any additional
functionality we have added but to give it a thorough look over from a
performance perspective trying to keep the hot-path lock-free where
possible.  Fix the wedge while you do this because we want to resume
Phase 9 in a nice state."

Both faults named are closed on `main` — the clone (`a91ce2a`) and
aarch64's tables (`6bd3ee3`) — and so is the wedge (`b96e251`).  The
reading took five more costs off the hot paths, each removed where no
lock is needed (`e0d5f0b`, `2a34694`, `38e32ff`, `d80716c`, and the pin
counts on the branch), and met a second wedge, which the faster pager
exposed (`af79eac`); that fix carried a liveness defect of its own, which
a gate run found at the end of the day and `b64e1ca` closes.  On `main`
the reading's code ends at **`b64e1ca`**: with its records seventeen
commits above `8383fc6`, twelve of code since the follow-ups' records.  What could not be done
without touching `port/src` is on the branch **`perf-port`** for the
owner's word: `b64e1ca` plus three commits — `5e705f4` (a page cache
defect), `f0deadf` (an allocation batch) and `3238567` (the lock-free
pin counts).

**The answer to the owner's question, in one table** (x86_64 under KVM,
a debug build, the std gate's boot, nanoseconds an operation, medians of
three runs):

| Operation | before Phase 17 (`281e3f4`) | `main`'s tip (`b64e1ca`) | the branch's tip |
|---|---|---|---|
| `pwrite` 100 B | 1102 | 2084 | **747** |
| `pwrite` 4 KiB | 1115 | 2088 | **780** |
| `pwrite` 12 KiB | 2356 | 3578 | **929** |
| `pread` 12 KiB | 26373 | 31479 | 26496 |
| first touch, shared segment, rounds 1 / 2 | 3848 / 5396 | 2679 / 2684 | 1515 / 1832 |
| segattach + segdetach, one page | 698 | 4004 | 1909 |
| segattach + segdetach, shared | 269923 | 7349 | 5155 |
| first touch, private segment, rounds 1 / 2 | 2449 / 2318 | 10129 / 9641 | 3077 / 2741 |
| `brk` grow, rounds 1 / 2 | 1413 / 1567 | 9846 / 10075 | 1807 / 1736 |
| rfork, exits and await, a 65,000-page parent | 588370 | 1266850 | 633438 |

With the branch, a syscall over a user buffer costs less than it did
before Phase 17 had any of this: pwrite of 100 bytes 32 % less, of 12 KiB
61 % less.  What is left over the tree before Phase 17 is small and
named: segattach + segdetach 1.2 µs more (the release of the segment's
page and its table, and the attached list under `PROC_TABLE`); a private
segment's first touch 0.4–0.6 µs a page more, and `brk`'s growth 0.2–0.4
µs, which is the sub-block batch's last and the pool's deficit reading;
rfork with exits 8 % more.  The shared segment's first touch is 60–66 %
faster than before Phase 17 (the 2 MiB leaf maps seven pages in eight
without a fault) and its attach + detach 50 times faster.

### The measure

`perfbench` (`430dace`) is a raw program in both images: the syscall
floor (`nsec`), rfork with the children's exits and the parent's await
while the parent is one image, `pwrite` and `pread` through the
user-buffer path by size, a first touch of 4096 pages of a shared and of
a private segment, `brk` grown over 4096 pages and shrunk back in one
call, and segattach + segdetach of one page, private and shared.  Three
hand-run drivers boot it (`gates/*/perfbench*.expect`); no gate runs it.

Every figure on this page: x86_64 under KVM on this host, a debug build,
a 1 GiB guest at `-smp 2`, nanoseconds an operation by the guest's own
clock, medians of three runs; aarch64 under TCG, one run each.  The
columns are commits, each booted through the same driver:

- **K0** — `281e3f4`, the tree before plan 17-01, carrying the final
  program alone.
- **K1** — `8383fc6`, the pushed tip: Phase 17 as its records left it.
- **K3** — `34eb751`: the clone, the wedge and aarch64's tables closed.
- **K4** — `d80716c`: the four costs removed, the livelock closed.
- **K4+B7** — K4 with the branch's sub-block batch applied (a tree: the
  commit is `f0deadf` on `perf-port`, not on `main`).
- **K5** — `b64e1ca`: `main`'s tip.
- **the branch's tip** — K5 plus `5e705f4`, `f0deadf`, `3238567`.

The message of `430dace` carries figures from the program's first form
(pwrite of 100 bytes 1.26 → 2.9 µs; a shared segment's first touch 3.7 →
20 µs a page; segattach + segdetach 0.93 → 5.0 µs); the tables supersede
them.  Two rows are not like the others: `brk`'s shrink at K0 only
lowered the recorded break and released nothing (its own comment said
so), so its `0` is not a measurement; and segattach + segdetach of a
shared segment at K0 and K1 is a console line per release, which predates
Phase 17 and which `38e32ff` removed.  The spread between two boots of
one tree is 5–14 per cent on a syscall (`nsec` itself 72 against 74, K4's
1828 against K5's 2084 for a `pwrite` of 100 bytes, between commits that
touch no syscall): the columns of one session, back to back, are the ones
to read a difference from.

### Phase 17 as pushed, and the reading's steps on `main`

The std gate's boot:

| Operation (ns) | K0 | K1 | K3 | K4 | K4+B7 |
|---|---|---|---|---|---|
| `nsec`: the syscall floor | 73 | 76 | 85 | 72 | 74 |
| `pwrite` 100 B | 1102 | 2550 | 2195 | 1828 | 1802 |
| `pwrite` 4 KiB | 1115 | 2730 | 2164 | 1831 | 1790 |
| `pwrite` 12 KiB | 2356 | 4813 | 3776 | 3170 | 3035 |
| `pread` 12 KiB | 26373 | 32227 | 30928 | 29759 | 27560 |
| first touch, shared, round 1 | 3848 | 20926 | 18625 | 2569 | 1617 |
| first touch, shared, round 2 | 5396 | 19529 | 19492 | 2502 | 1742 |
| `pwrite` 100 B of a shared page | 1142 | 2939 | 2482 | 2319 | 2133 |
| first touch, private, round 1 | 2449 | 10249 | 10218 | 9426 | 2928 |
| first touch, private, round 2 | 2318 | 9772 | 10016 | 8959 | 2733 |
| `brk` grow, round 1 | 1413 | 9530 | 10118 | 9318 | 1850 |
| `brk` grow, round 2 | 1567 | 9682 | 10260 | 9422 | 1732 |
| `brk` shrink, rounds 1 / 2 | 0 / 0 | 823 / 765 | 1206 / 1208 | 1141 / 1159 | 1021 / 1126 |
| segattach + segdetach, one page | 698 | 4117 | 4160 | 3860 | 3670 |
| segattach + segdetach, shared | 269923 | 305535 | 303403 | 6801 | 6392 |
| rfork, exits and await | 588370 | 1245240 | 1222100 | 1207780 | 659653 |

The swap gate's boot (200,000 managed frames, zram configured), the same
shape:

| Operation (ns) | K1 | K3 | K4 | K4+B7 | K5 | the branch's tip |
|---|---|---|---|---|---|---|
| `nsec` | 76 | 71 | 71 | 79 | 75 | 73 |
| `pwrite` 100 B | 2762 | 2065 | 1751 | 1905 | 1834 | 688 |
| `pwrite` 4 KiB | 2762 | 2074 | 1767 | 1946 | 1840 | 719 |
| `pwrite` 12 KiB | 4985 | 3587 | 3018 | 3290 | 3189 | 852 |
| `pread` 12 KiB | 32342 | 28565 | 27409 | 29750 | 28531 | 27203 |
| first touch, shared, rounds 1 / 2 | 19818 / 19517 | 20033 / 21774 | 2406 / 2115 | 1535 / 1747 | 2524 / 2580 | 1789 / 1871 |
| `pwrite` 100 B of a shared page | 3051 | 2193 | 2157 | 2319 | 2199 | 1160 |
| first touch, private, rounds 1 / 2 | 9848 / 9330 | 9031 / 8631 | 8968 / 8503 | 3001 / 2697 | 9371 / 8952 | 3027 / 2564 |
| `brk` grow, rounds 1 / 2 | 9482 / 9255 | 8680 / 8917 | 9135 / 8922 | 1782 / 1898 | 9015 / 9136 | 1796 / 1832 |
| `brk` shrink, rounds 1 / 2 | 740 / 788 | 1095 / 1051 | 1162 / 1077 | 1393 / 1258 | 1122 / 1134 | 1169 / 1125 |
| segattach + segdetach, one page | 3846 | 3570 | 3597 | 3771 | 3582 | 1880 |
| segattach + segdetach, shared | 329916 | 284168 | 6572 | 6792 | 6610 | 4850 |
| rfork, exits and await | 1262180 | 1106340 | 1151810 | 696146 | 1224820 | 602570 |

The std boot's last three columns are in the first table (K5 and the
branch's tip; K4+B7 is above).

aarch64 under TCG, one run each:

| Operation (ns) | K1 | K4 | K5 | the branch's tip |
|---|---|---|---|---|
| `nsec` | 1798 | 1618 | 1706 | 1564 |
| `pwrite` 100 B / 4 KiB / 12 KiB | 26202 / 25269 / 46462 | 21781 / 21457 / 34904 | 27884 / 25449 / 44721 | 13634 / 11727 / 14982 |
| `pread` 12 KiB | 291060 | 272492 | 272144 | 250044 |
| first touch, shared, rounds 1 / 2 | 37139 / 36025 | 30530 / 31239 | 33821 / 33745 | 32972 / 35087 |
| `pwrite` 100 B of a shared page | 25876 | 25743 | 30897 | 16418 |
| first touch, private, rounds 1 / 2 | 209902 / 190925 | 179853 / 172336 | 193549 / 189689 | 173937 / 153574 |
| `brk` shrink, rounds 1 / 2 | 1395 / 1440 | 1150 / 1143 | 1817 / 1417 | 1080 / 1082 |
| segattach + segdetach, one page | 44421 | 48140 | 49785 | 26728 |
| segattach + segdetach, shared | 184304 | 155142 | 154663 | 47595 |
| rfork, exits and await | 3.47 ms | 3.17 ms | 3.29 ms | 2.93 ms |

(`brk`'s growth rows on aarch64 were lost to a parse of the driver's
capture and are not tabulated; under TCG one run's spread is about 20 per
cent — K5 against K4 shows it.)

### Where the time went

On `34eb751` under KVM, the swap boot, with a TSC mark at each step of
the user-buffer path (an instrumented tree, never committed; its marks
cost of their own — the tree reads 2961 ns where the table's K3 reads
2065 — so the split is the instrument's and the proportions are what is
taken from it).  A `pwrite` of 100 bytes, 2961 ns:

| Step | ns |
|---|---|
| validate, ×2 | 30 |
| `ensure_user_resident`, ×2 | 564 |
| pin, ×2 | 783 |
| unpin, ×2 | 755 |
| the write itself | 460 |
| entry, dispatch and return (the rest) | 369 |

The ×2 is the finding of the day.  One `pwrite` builds two `UserSlice`s:
the buffer's, and `sargs`' — the reader of the syscall's argument block,
40 bytes on the caller's own stack, on 35 call sites.  Until `fe37b0a`
(plan 17-02) `sargs` was `validated_only`; with swap it became a full
slice — validate, residency, pin, unpin — so that the stack page cannot
be paged out under the read.  The pin is right; its cost was not seen: by
the marks a pin and its unpin are 768 ns a slice, three quarters of it
`PAGE_ALLOC` and a `BTreeMap` node, and so more than half of what Phase
17 added to every syscall that takes an argument block — every one with a
user buffer included.

The rest, by the same marks and the ablations of the day:

- A shared segment's first touch, 19.8 µs a page at K1: 95 per cent the
  promotion's wait for a TLB epoch — 9.6 ms a promotion, eight
  promotions among 504 first touches.  On q35 a sleep is one 10 ms tick
  whatever was asked for.
- A private segment's first touch, 4.0–4.4 µs a page at the median and
  30 → 102 µs a page once in sixteen allocations: `alloc_clean`'s
  sub-block batch (the branch's `f0deadf`).
- segattach + segdetach, 5063 ns, of which the fresh `Vec` of
  `push_attached` is 537 (A4, dropped: below).
- With the pin and the unpin replaced by bare atomic counters on the
  same instrumented tree (the ablation the branch's `3238567` was fixed
  from): pwrite of 100 bytes 2961 → 1800 ns; segattach + segdetach
  5063 → 3978 ns.

### The commits on `main`, each verified alone

1. `b96e251` — **the wedge before `dirtied`.**  The page fault handler
   runs with its cpu's interrupts masked, and `first_touch`'s retry loop
   waited there for a pin the pager holds across an epoch that only this
   cpu's tick could pass: cpu 0 spun at 95 %, cpu 1 idle, every lock
   free.  The first eight retries spin; every later one costs a tick
   asleep.  Pin red before: 100 retries and 0 sleeps; green: 8 and 92.
   No cost to a path that does not loop.
2. `a91ce2a` — **no `Segments` clone per fault; a present leaf cancels
   nothing under `PROC_TABLE`.**  Every fault cloned 104 bytes (a frame
   and two heap operations for a process with an attached segment) to
   classify one address three times; `ensure_user_resident` took
   `PROC_TABLE` and the engine's state lock for every resident page a
   syscall touched.  K1 → K3 on x86_64, where this is the only commit of
   the three that touches a syscall: pwrite of 100 bytes 2550 → 2195, of
   4 KiB 2730 → 2164, of 12 KiB 4813 → 3776; `pread` of 12 KiB 32227 →
   30928.  The clone's own saving is not separated: a first touch's time
   is the promotion's wait.
3. `6bd3ee3` — **aarch64's intermediate page tables go back at exit and
   exec.**  Forty-eight children that fork and exit left 288 frames, six
   an image; now `leak=0`.  The walk runs once, at exit and exec, and
   allocates a `Vec`.  `e5d864c` guards it for a proc with no root (the
   host suite's mocks): `6bd3ee3`..`430dace` carry that suite red, its
   filtered legs having verified them.
4. `34eb751` — bigblock's partial segfree meets a block again when the
   pager took it (run 67 of the wedge's proof, one in 120).
5. `430dace` — `perfbench`.
6. `af79eac` — **a process waiting for a frame keeps its accessed
   pages.**  The OOM leg's livelock, found because `d80716c` made the
   pager twice as fast: one frame passing between the probe's text page
   and its own untouched segment page forever, 7 runs in 7 (the trace is
   in `17-03-RED.log`).  `Proc::frame_wait` counts the proc's own waits;
   while it is non-zero the pager's second chance leaves an accessed
   page alone without clearing its bit, and the clean sweep skips it.
   No lock and no cost on a path that does not wait: one relaxed load a
   candidate in the pager and the sweep.
7. `38e32ff` — an empty shared segment's release prints nothing:
   segattach + segdetach of a shared segment 303 → 6.8 µs (the line cost
   about 160 µs a release).
8. `e0d5f0b` — a resident page costs one walk of the table: the syscalls
   K3 → K4 by 315–370 ns (pwrite of 100 bytes 2195 → 1828 at the std
   boot, 2065 → 1751 at the swap boot), the only one of the six commits
   between that touches a syscall's per-page work.  The wait for a
   promotion stays in front of every look: a promotion marks its window
   before it clears a leaf.
9. `2a34694` — one reading of the pool per page allocation: a private
   segment's first touch and `brk`'s growth 790–1,060 ns a page less
   (K3 → K4).
10. `d80716c` — **an epoch waiter asks the other CPUs and spins before it
    sleeps.**  Alone, at the swap boot against `2a34694`: a shared
    segment's first touch 19635 → 2656 ns a page (round 1) and 19560 →
    2492 (round 2); the syscalls within the noise of two boots.  By the
    marks: the promotion's wait 9.6 ms → 127 µs, a promotion 410 µs, the
    first touch 1.78 µs a page.  A cpu that cannot answer (interrupts
    masked, outside a spin loop's poll) is waited for exactly as before.
11. `b64e1ca` — **the waiter keeps its pages, not its blocks.**  The one
    defect this reading left behind and found again.  `af79eac`'s rule
    reached the 2 MiB block walk on both architectures: there it is
    wrong.  A process that faults on every step of its work is waiting at
    almost every look of the pager, and a 2 MiB leaf counts as accessed
    when any one page of the window was — so its blocks were never aged,
    the pager fed on the program's cold text instead (a page-in of its
    text a line on the guest's console), and no block ever went out.  The
    aarch64 swap gate met it once in ten runs on the tree with the pin
    counts: `bigblock: FAIL: expected whole-block swap (block_out=0->0
    block_in=0->0)`; then eight runs green on that tree and eight on
    `d80716c`, main not having met it in its runs.  Forced — bigblock
    counted as waiting at every look — the stage fails 3 runs in 3 on
    `d80716c` and passes 3 in 3 with the fix.  (The same forcing on
    x86_64 passes before and after, 2 and 2: its stage's block swaps did
    not wait on the pager's look; which of its paths fed them was not
    traced.)  A block is not a page the waiter runs next, and its
    page-out frees 512 frames for the one page-in it answers: nothing can
    cycle.  The block walk ages any holder's block now; the page's rule
    is the page's still.  Pin red before: "a waiting holder's block is
    aged: its accessed bit cleared".  Verified on the tree of the commit:
    the x86_64 host suite 261 passed, aarch64 bare 102 and virtshell
    118; the aarch64 swap gate ten times, the x86_64 swap gate twice
    under KVM and once under TCG (36 stages each, the OOM leg among
    them), std-x64 (46) and smoke-x64 (38) all PASS.

### What the reading found in `port/` — landed (`aab81ce`, `55fd3ed`, `dabb942`)

`port/src` is the owner's to approve, so the three commits stood on the
branch `perf-port` until the owner's word of 2026-12-03 ("I approve the
diffs and the push"), and went to `origin/main` with the stack around them,
rebased: `5e705f4` is `aab81ce`, `f0deadf` is `55fd3ed` and `3238567` is
`dabb942` (the bullets below keep the branch's names).  Each red first,
verified together on the branch's tip: 324 port tests, Miri over `palloc`
(29 passed), the three clippy legs at baseline, and the five gates (std-x64
46, the x86_64 swap gate under KVM and under TCG 36 each, the aarch64 swap
gate 36, smoke-x64 38).

- **`5e705f4` — a page reads back as the kind it was cached as** (a
  defect, found by reading the page cache while measuring it).
  `decode()` read a record's kind from the generation's low bit while
  `insert_entry_locked` stores it in the bit above: every odd insert
  read back as the other kind — a text page with two or more mappers
  skipped as untouched data, a private data page flushed on every cpu as
  shared text.  Red: `text, generation 1: left: UntouchedData, right:
  SharedText`.  Green: 320 port tests.
- **`f0deadf` — the sub-block batch comes straight off `dirty`.**
  `alloc_clean`'s refill took the difference of `dirty` and
  `pinned ∪ active` — two bitmaps the size of the machine's active frames,
  30 µs at 9,000 active and 102 µs at 75,000 — every sixteenth allocation
  for as long as `clean` stayed empty.  Measured at both boots: a private
  segment's first touch 9.4 → 2.9 µs a page, `brk`'s growth 9.3 → 1.85 µs
  a page, rfork with exits 1.21 → 0.66 ms (most of what Phase 17 had
  added to it).
- **`3238567` — the pin counts take no lock.**  A pin is one
  `fetch_update`, an unpin another, `is_pinned` a load.  The counts live
  in a table of 65,536 `AtomicU16` per 256 MiB chunk of the managed span,
  made when the chunk's first frame is pinned (under the lock, once) and
  never freed: 128 KiB for each chunk that has ever held a pinned frame
  and 8 bytes for each of the rest — neither the dense `u32` per frame of
  the whole address span that SCALE-AUDIT's M5 removed, nor a map node
  per pin.  The tables and the managed map are published through
  `OnceStatic`, which gains a `republish` (a store) for a re-seed.  The
  readers under the lock ask the counts; `refill_clean_batch` takes its
  frames straight off `dirty` as the sub-block batch does.  A count is
  `u16`: a 65,536th holder of one frame is refused by name where the
  map's `u32` took it.  Measured above: a `pwrite` of 100 bytes 2084 →
  747 ns on one boot, 1834 → 688 on the other; segattach + segdetach
  4004 → 1909 ns; on aarch64 under TCG 27884 → 13634 ns.  Miri over
  `palloc` with `-Zmiri-ignore-leaks`: a published table is never
  dropped, it being the kernel's for its life (and a test's allocator
  its own).  No new `unsafe` site: `palloc` stays free of it and
  `republish` is a store.

Dropped: `push_attached`'s fresh `Vec` (A4), 537 ns on a cold path
(segattach), where growing the list in place would need an allocation
under `PROC_TABLE` — which the table's rule forbids — or a deferred free
of the old buffer.

### A7, the look-then-use gap: closed (`5012d63`, `d36ad34`, `6fd3f24`)

The kernel's own accesses to user memory had a look-then-use gap against
the pager: `UserSlice::new` made a range resident and pinned its pages
with no look after the pin, and a taker looked for pins before it cleared
a leaf.  Between the pager's look and its clear a pin could arrive: the
frame went to zram with the kernel's write lost, and stayed `active` for
good; a promotion cleared every holder's leaves with no look at all.
Never observed — no gate or run showed either half — and the owner's word
was "fix the gap".

The finding that shaped the fix: the kernel dereferences user pointers
through the process's own tables, and a kernel-origin fault on a user
address parks the kernel (`trap.rs`: "Synchronous exception … dump once,
then park").  So clear, check and restore is not a protocol — a confirmed
pin's leaf would be absent for a moment — and the take became *mark, look,
clear*.  A taker marks every leaf that maps the frame with a software bit
and leaves it present (`PTE_RETIRING`, bit 11, on x86_64; `ENTRY_RETIRING`,
bit 55, on aarch64: software's in every configuration), fences, and reads
the pin counts.  A pin: it marks off, keeps the page resident and takes
nothing.  None: it clears the marked leaves only.  A pin counts up, then
reads its leaf back — present, mapping the frame, unmarked — and stands;
otherwise it unpins, takes the process table as a barrier (every taker
holds it from its mark to its clear or its let-go), makes the page resident
again and retries, four times, then `usermem: the pager kept the page`.
With a taker and a pin on the two CPUs, the taker's mark is ordered against
the pin's count by the table barrier, and each reads the other's write or
the other's step: one of the two always sees the other first.

The sites: the heavy tier's private and RFMEM pages, the shared tier's
4 KiB pages and whole blocks, the fallback tier, the inline reclaim
(`reclaim_own_anon_pages`, `reclaim_own_shared_pages`,
`page_out_one_block_for_self`), the commit closures of shared pages and
blocks, the clean sweep's `evict_user_frame`, and a window's promotion
(`promote_window`: a pinned old page defers it, `PromoteOutcome::Deferred`).
The block tier reads the pins of all 512 frames; it read the base frame's
only.  The pins are keyed by frame address; the host suite's mock processes
have records and no leaves, so there a record stands for a leaf under
`cfg!(test)`.

Found on the way: the fallback tier's per-process quota clamped
`(res_len / 32)` into `(2, max_pick - ncand)` and asked `min > max` when
one pick was left — a panic the control test of the new scan seams met at
once (`5012d63`, both architectures, the test kept).

Pins: on x86_64 five scan tests red first on the tree before (a pinned
page kept its leaf; a pinned block was left alone; the clean sweep and a
commit each left a pinned page resident), and the promotion's deferral red
("not promoted under the pin"); on aarch64 the take through `take_leaves`
and `evict_user_frame`.  The suites 262 and 102 at `6fd3f24`; the five
lint legs at baseline; the six gates on `6fd3f24` (smoke-x64 38, the x86_64
swap gate 36 under KVM and 36 under TCG, std-x64 46, the aarch64 swap gate
36, smoke 30), and smoke-x64 with the x86_64 swap gate again on `5012d63`
alone and on `d36ad34` alone.

**The orderings (the branch `gap-port`, `2c6b71d`, for approval).**  The
argument above stands on one total order of the taker's mark and fence and
the pin's count-up and look.  On the hardware it holds as the code stands
— the count-up is a locked instruction on x86_64, a store-release beside
`ldar` on aarch64 — and in the memory model `holds` loaded `Acquire` while
`count_up` was `AcqRel`; the argument wants `SeqCst` on both.  Two lines
in `port/src/palloc.rs`; 30 `palloc` tests and Miri over the pin tests (27
passed, seed 0, 821 s, `-Zmiri-ignore-leaks`).

Residuals, by reading: the fork's copy arm pins a source frame without
the confirming look (the worst case a frame the pager cannot free, never
corruption); a pin taken on a frame in the nanoseconds of its freed window
can make one later free refuse (one leaked frame); a demotion keeps frames.


### The swap gate's post-exit reading: a fork window in the pager (`aa46221`)

`#c/swap` after swapstress exits read `4/2048` or `7/2048` instead of
`0/2048`, about one run in fifteen on every tree ("Open", before).  The
owner's word: "swapstress should have consistent exits, so this smells like
an issue, I think it should exit 0".  swapstress itself does: it exits 0
in every run, and the pages left were other processes'.  Measured in three
steps:

1. *Whose pages.*  swapstress releases every unit of its own (a hunt of
   sixteen with the owners of the stored units printed at each reading,
   `post/resid-a`); the pages left were `rc`'s and `paqfs`'s — three and
   four of their cold stack pages (`0x7fff_ffff_e4000` and below), taken in
   the last moments of swapstress's run.
2. *Which tier.*  Not the fallback tier: a summary printed whenever it took
   a page showed nothing in thirty runs, one of which read `4/2048`
   (`post/fix/fallback-hunt`).  The heavy tier took them, under three guests
   beside: `part1 took 3 from pid=5 name=rc res=103 heavy_floor=102 …
   largest log pid=76 res=409`, and `4 from pid=4 name=paqfs res=129
   heavy_floor=84 … largest log pid=76 res=336` — three runs of sixty, each
   of them a `7/2048` or `4/2048` reading.  `dabb942` under two guests: one
   of forty.
3. *Why then.*  The lines land between `swapstress: verified 5732 pages` and
   `fork child verified 64 pages`: inside Step B's `rfork(RFPROC)`.  A fork
   without RFMEM is an eager page-for-page copy, and under pressure each
   copy's frame comes from the parent's own pages (D-10's self-reclaim): the
   parent's log falls from about 2,576 to 336 as the copy goes, while the
   child's, which is what those pages became, counts for nothing until the
   fork is done.  A pager pass in that window sees the largest log at
   336–409 pages, makes a floor of 84–102, and `rc` (103 resident pages) and
   `paqfs` (129) stand above it.

The fix: `rfork_clone` marks the copy in flight, per CPU, with its pid and
what the process had resident when the copy began (`swap_arch::FORK_IN_FLIGHT`,
held to the child's enqueue); a pass under the mark keeps a quarter of that
in its heavy floor, counts the forking process heavy whatever it holds now,
and holds its fallback tier while the fork began with more than the table
shows.  A fork that began small, or none, changes nothing.  Red on x86_64:
with the fork in flight and the forker out of pages, the fallback tier took
the bystander's page (1 where 0 was due); green, and the fork done, the
bystander's page is the fallback tier's as before.  aarch64 has the same
scan and no leaf for a mock's page on the host: its pins are the floor's
arithmetic (red: `(84, false)` for the fork window) and the mark's
mechanics.  Host suites 263 and 104; the gates on `aa46221`: smoke-x64 38,
the x86_64 swap gate 36 under KVM and 36 under TCG, std-x64 46, smoke 30;
the aarch64 swap gate once in five alone (a flake of its own, "The gate
program's two steadings", below).

Measured in the gate, three guests beside, sixty runs on `aa46221` with a
print whenever the heavy tier took a page from a process with fewer than
512 pages (`post/fix/fallback-hunt-{fixa,fixb,fixc}`): fifty-nine read
`0/2048`, and both takes inside a fork were the forker's own pages —
`part1 took 4 from pid=76 name=swapstress res=484 heavy_floor=815
fork_entry=3261`, and once 13 at `fork_entry=3263` — never a bystander's.
The sixtieth (`fixc` run 18) read `4/2048`, with
no fork in flight: `part1 took 4 from pid=4 name=paqfs res=129
heavy_floor=104 fork_entry=0 largest log pid=76 res=417`, between `fork
child verified 64 pages` and `process 77 exited`.  The second window.

### The second window: the fork's child exits (`39adde4`)

The fork's child exits as soon as it has verified its pages.  Its records
go as it releases them, and its frames count for the pool again only when
the epoch quarantine drains; in between the largest log is the parent's
(about 400 pages), the heavy floor about a hundred, and `rc` and `paqfs`
stand above it.  Pass A marked their pages, the epoch was waited for —
which is when the quarantine drains — and Pass B paged them out for a
deficit that was gone.

The rule: *a batch whose deficit is gone by its commit takes nothing*.  One
reading of `deficit_to_target()` after `wait_for_epoch`; when it is 0,
every candidate and block Pass A marked is restored as a refused commit
restores it (`restore_pass_b_candidate`, `restore_pass_b_block`) and the
pass returns 0.  No lock and no state are new — the reading is the pool's,
taken for a read as the pager's loop takes it at the head of every pass.  A
faulter waiting the while gets its frame at its next poll from the pool, as
it does whenever no deficit stands.  A deficit that shrank but stands is
answered by the whole batch, as before.

Red on x86_64 (`post/fix/RED-pressure-x64.log`: `nothing goes out: left 1,
right 0`): with the pressure marked gone through a test seam, a scan over a
private page returns 0; its leaf stands with its accessed bit, as a refused
commit leaves it; its record stays; nothing is left `evicting` and nothing
is swapped; the next scan is the page's second chance and the one after
pages it out.  (The pin's tail asked the very next scan to take the page
the first time: wrong, and corrected before the commit.)  aarch64 has the
same guard; its host has no page tables and no scan over a mock's page, so
its pin is the seam (`a_batch_s_pressure_is_the_test_s_word`).  Host
suites x86_64 264, aarch64 105; the six gates on `39adde4`: smoke-x64 38,
the x86_64 swap gate 36 under KVM and 36 under TCG, std-x64 46, the aarch64
swap gate 36, smoke 30.

Measured as before, sixty runs with a print at every commit — the deficit
at the batch's entry and at its commit, the batch's size and its private
candidates' pids (`post/fix/fallback-hunt-{pga,pgb,pgc}`,
`pg-tally.py`): fifty-eight runs read `0/2048`; two died earlier, at
bigblock's Step 5 ("The gate program's two steadings").  The guard fired in
67 of 5,273 commits, about once a run, each time with a deficit of 1 to 523
at entry and 9,158 marked pages put back in all.  In no run did a committed
batch hold a page of `rc` or `paqfs`.  In one run (`pgc` 17) the batch held
exactly the pages of the window: `part1 took 4 from pid=4 name=paqfs
res=129 heavy_floor=99 fork_entry=0 largest log pid=76 res=397`, then
`passB entry=383 commit=0 ncand=9` — `rc`'s three pages, `paqfs`'s four,
the parent's two — then `process 77 exited`.  All nine went back; the
reading was `0/2048`.  Without the guard that is the `7/2048`.

**Not taken: the pager bringing zram home (the branch `bring-home`,
`064c5a2`, kept and not landed).**  Built first, as the direct way to a
quiet reading: with memory plentiful and nothing to reclaim, the pager
decompressed up to a batch of stored pages into frames of their own and
parked each as `Resident(pa)` — the shape an RFMEM sibling's page-in leaves
— for its owner's next touch, which maps it without decompressing.  It did
what it was for: nineteen of twenty runs read `0/2048` with `bytes=0
arenas=0`.  The twentieth read `18446744073709551615/2048 swap`: a slot
freed twice.  A release (`drain_span`, `destroy_owner`) drains `swapped`
with no look at `paging_in`, so it freed a unit's slot while the pager was
between `begin_page_in` and `park_resident`, whose `aliases.release` then
freed it again (`SwapAliases::release` answers `true` for a handle it does
not know): the inline-fill counter wrapped.  An arena slot reallocated in
between would have lost its unit; none was seen.  Three defects beside it: a
stale shared count on a fresh frame (a `share_anchor` assertion, one run in
eight under TCG, not once in seven with the counts shadowed and every free
checked); bigblock's frame accounting under a pager that never parks while
anything is stored (`segdetach returned 16 frames for a page and its
table`); and by reading, the `Resident` arm's RFMEM branch takes a
private-space unit of a process in an RFMEM family and leaves a count of one
behind.  A parked page is also one the pager cannot take back.  Declined on
the owner's standard — a mechanism is to be shown not "slow and expensive",
and to bring only "bugs, locks and latency" — this one brought a double
free and unmakeable frames, for a reading.

### The gate program's two steadings (`3fbba68`, `e2c9a44`)

Neither is the kernel's; both are the gate's program reading counters while
the pager runs under the guest's own pressure.

**bigblock waits, within a bound, for the pager's block (`3fbba68`).**  The
aarch64 swap gate under TCG failed at `bb-swap` — `bigblock: FAIL: expected
whole-block swap (block_out=0->0 block_in=0->0)` — on `dabb942` three runs
in eight beside another guest and green in CI's one run, and on `aa46221`
one in five alone.  An instrumented tree prints the mechanism: the first
five promotions of Step 2 assemble their blocks out of free 4 KiB frames
(3,198 free, then 2,686, 2,174, 1,662, 1,150; no free block, no deficit, so
no page-out), and every promotion after that answers `NoBlock`
(`pagealloc::allocate_physblock` fails, and a window's promotion pages
nothing out for itself), while the program's touches drive the pool down.
The pager clears a block's accessed bits on one pass and takes the block on
the next, once a deficit exists: when the deficit appeared one window
before the last (451 free, a deficit of 163) five blocks went out in time;
when it appeared at the last window (409 free, a deficit of 205) the
counters were read before the pager's second pass.  The edge is about forty
frames wide, and it closed when `6bd3ee3` began to return the page tables
of the 48 forked children (about 290 frames), which had made the pressure a
window early: ten of ten had passed on the strength of it.  Step 2 now
waits for the pager's first block before it reads the counters, for at most
three seconds; the bound keeps a missing page-out a failure and not a hang.
Green: the aarch64 swap gate under TCG, two guests at a time, sixteen of
sixteen (block_out 2 to 5, promotions 5 to 6); the x86_64 gates on the same
tree (the swap gate 36 under KVM and 36 under TCG, smoke 38, std 46).

**bigblock's table step is made again (`e2c9a44`).**  Step 5 (MEM-24)
reads the used count, attaches one `memory` page in a 2 MiB window of its
own, touches it, and reads again: the page and its table page, two to four
frames with the window's upper tables; the detach is to return the page and
the table, exactly two.  Its comment held that nothing else moves the count
between the readings; under a loaded host the pager does — it frees what it
paged out as the quarantine drains — in three runs of about a hundred on
`6fd3f24` under three guests (`one page took 0 frames, not 2 to 4 (3477
3470)`, `segdetach returned 6 frames for a page and its table (3478 3481
3475)`), none in forty on `dabb942` under two, and in two of the sixty on
`39adde4` (`(3488 2980)`: a block's frames; `segdetach returned 1 frames
… (3478 3481 3480)`).  An attempt whose counts are off is made again, up to
eight times, each attempt's readings kept in the log; the pass line is as
before.  The retry forced once in a scratch tree, the first attempt refused
on purpose (`post/fix/gates/tableforce-swap64.out`): `table attempt 0:
touch=3 (2 to 4 due), back=2 (2 due), used 3014 3017 3015); made again`,
then `table ok (touch=2 back=2)`, the gate's 36 stages.  The six gates on
`e2c9a44` from a clean checkout: smoke-x64 38, the x86_64 swap gate 36
under KVM and 36 under TCG, std-x64 46, the aarch64 swap gate 36, smoke
30.  And the final tree under three guests beside, sixty runs of the x86_64
swap gate (`post/fix/fallback-hunt-t5{a,b,c}`): sixty at `0/2048`, no
failed stage, the step needing no second attempt in them.

### The test leg: an epoch test answered by its neighbours (`0ca2896`)

`cargo xtask test` went red on the final tree with one test, on a quiet
host: `smp::epoch_wait_tests::an_epoch_waiter_asks_the_other_cpus_before_it_sleeps`
(`(2, 10141, false)` for `(2, 16384, true)`) — the test `d80716c` brought,
seen twice before under a load and passed over as one.  It is the test's
own: its "never answers" arm was no hook, and with no hook the port
answers from its own epoch, which is every test's — the scans of other
tests request theirs while this one spins, and once seven had been
requested epoch 7 had passed.  Most likely CI's red `tests` job on
`dabb942` too.  Never is a hook that answers false, and the test requests
seven epochs first so that the port's answer would have been "passed":
red on the tree before with `(2, 0, false)`.  `port::smp`'s own
parallel-test flake ("Open") is its sibling in shape and is not this one.

**Verification of the code tip** (`0ca2896`; its difference from `e2c9a44`
is inside a test module): the six gates as above; `check` and the three
clippy legs at the counts of `6fd3f24` (x86_64 16 and 32 warnings, aarch64
49, port 43); `cargo xtask test` 1,552 passed, 0 failed, 4 ignored; the
host suites x86_64 264 and aarch64 105.

perfbench at the std gate's boot (x86_64 KVM, debug builds, medians of
three runs, two boots of each tree back to back; `post/perf-pb{1,2}-{base,tip}.txt`):
pwrite 100 B 609 and 605 on `dabb942` against 711 and 691 on the tip — the
pin's read of its leaf back, one walk of the table for each of a syscall's
two pinned pages: about 95 ns, 15 per cent, on a small-buffer syscall, and
no lock (still 36 per cent under the 1,102 before Phase 17); pwrite 4 KiB
653 and 658 against 709 and 693; every other line within the spread of two
boots of one tree (a shared segment's first touch: 1,444 and 1,614 on one
tree).  Not built: the pin could take its leaf's slot from the walk
`ensure_user_resident` already makes — one load in place of a walk.

### The fork's arms: look, pin, look again (`299597f`, `0d6fd0c`, `9ce923b`) (2026-12-04)

The owner's word: "please push and approve the gap-port. For completeness
before we resume phase 9, can we look at `port::smp`'s own parallel-test
flake and just sort out if 'fork's copy arm pins without the confirming
look'".  The nine commits were pushed (`origin/main` = `71aa5f6`), the
branch `gap-port` landed as `299597f` (six gates, five legs; Miri over the
pin tests 27 passed), and the reading of "Open" 5 became an observation.

**The leak, observed.** `rfork_copy_mapping` pinned the parent's frame
and looked at the mapping record alone.  A pin taken after the pager's
look at the counts stood on a page the pager was about to commit: Pass B
removed the record, and `free_phys_page` — which never frees a pinned
frame — refused it: `proc: deallocate page …: NotAllocated`.  Nothing
freed it after.  In the x86_64 swap gate on `299597f`, under TCG, three
guests beside: 68 runs reached swapstress and 16 refused 28 frees, five
at most in a run (`post/fix/leak-t{a..i}`).  An instrumented tree printed
ten of them (`leak-scratch.py`: the call site, the pin state, the fork
mark): each the pager's own Pass B free (`swap_arch.rs:2461`), a fork in
flight, the frame pinned at the print in eight.  swapstress forks
without RFMEM, so the arm was the copy arm.

**aarch64, worse and silent.** Its `swap_arch::free_phys_page` drops the
result.  With a print put in (a scratch tree): 24 gates on `299597f`
refused 575 frees in 15 of them, eight to eighty-six in a run, every one
the pager's Pass B free (`swap_arch.rs:2343`), the frame pinned at the
print in 546 of the 575 (`post/fix/leak-ab{1,2,3}`).

The bytes were right in both: a pinned frame is not handed out again,
the parent's page comes back from zram, and the children verified their
pages.  A frame lost to the pool, and no more seen.  The share arm
(RFMEM) had the same window and worse at the end of it — it maps the
frame into the child's table, and the commit then frees a frame the
child maps — read, not seen: no gate program forks with RFMEM under a
pager busy at its commit.

**The first cut met a mark the sweep had left (`0d6fd0c`).** With the
copy arm reading its leaf back, an ordinary fork failed: `rc: try again:
rfork: the pager kept the page`, on KVM and TCG.  The leaf stood —
present, mapping its frame, `evicting=false swapped=false` — with
`PTE_RETIRING` set and no taker in flight.  The clean sweep's two aborts
(a holder's leaf not there to clear, a leaf the CPU has dirtied) put
back what `pte_clear_retiring` returned, and that was the entry with the
mark still in it; from `d36ad34` on.  From then on `leaf_holds` was false
for that leaf: no syscall's pin and no fork's stood on the page, and each
of the pin's four tries waited the pager out for a taker that was not
there.  In 553 saved logs no syscall printed it; the fork's confirming
look found it at once.  On the pushed tip it is the same: a syscall's
pin on such a leaf fails after four tries.  The clear returns the entry
as it stood before the mark.  aarch64's sweep has no such abort (its
let-go is `leaf_unretire`, and its restores build fresh entries); it has
no host pin of its own for lack of leaves, and no twin by reading.

**The first cut still leaked (`9ce923b`).** With the look after the pin
alone, the gate refused nine frees in 66 runs (`leak-k{a,b,c}`), none
with the mark left.  A second scratch kept the last 32,768 frame events
(`leak2-scratch.py`): thirteen refusals in nine of 71 runs, every one
the same shape — a frame swapstress had faulted back in, then the fork's
pin taken and given back, then the pager's free refused; the frame
active, nobody's.  The pager keeps the record until it frees the frame,
and the arm meets such pages throughout the commit: a pin taken on a
leaf that does not stand is one the arm gives back a moment later, and
the commit's free lands inside that moment.  So the arms read the leaf
before the pin as well: a leaf that does not stand is the pager's, and
no pin is taken on it — the pager is waited out, the page is settled by
`try_cancel_evicting` (which never wrote the proc: `&Proc` now), and it
is asked for again.  On the final tree, 72 runs, 70 reaching
swapstress: no refused free (`leak-n{a,b,c}`); aarch64, 16 gates: none
(`leak-aa{1,2}`).

Red on the trees before: the old arm, "the page is the pager's no
longer" (`post/fix/RED-forkpin-x64.log`); the pin before the first
look, two pins taken for the one page (`RED-lookfirst-x64.log`); the
sweep's two aborts, the leaf given back does not hold a pin
(`RED-mark-x64.log`, `RED-mark2-x64.log`).  `FramePin` is the host
tests' own pin count now.  A page nobody wants costs two reads of the
record and two leaf walks; no lock.

**An amend before the gates.** The first amend of `9ce923b` did not
build the kernel: a test-only counter sat outside `cfg(test)` in
`pagealloc.rs`, and the host suites, a `cfg(test)` build, could not see
it.  The gates did, at once; it was amended again after six green gates.
The order is the invariant's, not a formality.

**A reading made again (`7971304`).** Twice in about 140 loaded runs the
gate's post-bigblock reading of `#c/swap` was `9/2048 swap` with `zram:
bytes=0 arenas=0`, and `process 75 exited` landed after it: the churn
driver's child, starved under the gate program's pressure, runs out once
the program has exited, and its units go with it.  The driver waited its
whole timeout for a reading that was not coming.  Once on the first cut
(`leak-lc/run-23`), once on the final tree (`leak-nc/run-17`); none in
the seventy-two runs of `299597f`; no fault of the kernel's — a
bystander alive at the reading.  The drivers (x86_64, aarch64) read
again after the churn's next exit, eight times, then fail at once; the
patterns are anchored at a word.  Forced on a scratch kernel: each of
the first two clean readings made again, PASS; every reading one high,
eight and the FAIL in 145 s.

**`port::smp`'s flake is the test's own (the branch `smp-port`,
`1b091ba`; `port/src`, for the owner's approval).** The test read the
initiator's LAST flush and required a full one.  An initiator waiting
for the claim polls, and a poll services whatever generation stands —
the epoch first, then another test's single page — so the last flush is
another test's page: `Some(20480)` for `None` (0x5000, the page
`smp_shootdown_poll_flushes_target_va_and_acks` injects), twice in four
full `port` runs under load and in none of eleven quiet.  The hooks keep
the first flush that carried the thread's ack to or past an epoch it is
armed with; that is the flush the property is about, whichever poll made
it.  The interleaving is a test of its own now, made to happen, on cpus
of its own (the first sets its remote's ack back to zero at its start):
red under the old reading (`post/fix/RED-smp-port2.log`).  Under three
TCG guests beside: ten full `port` suites (325 passed each) and thirty
runs of the smp tests, green.

**Verification of the tip.** The six gates at `9ce923b` (smoke-x64 38,
swap-x64 36 KVM and 36 TCG, std 46, swap-a64 36, smoke-a64 30); the
host suites x86_64 266, aarch64 105; the hunts above.  The six gates again at `4e10cac` — the same six, green (38, 36, 36, 46, 36, 30);
`check` and the three clippy legs at the counts of `6fd3f24` (x86_64 16
and 32 warnings, aarch64 49, port 43) — after `4e10cac`, two call sites
that lent the settle a `&mut` it no longer takes; `cargo xtask test` 55
legs, 1,554 passed, 0 failed, 4 ignored.

**Still open.** (1) CI on `71aa5f6`: the `xtask` workflow's `tests` job
and the `gates` workflow's `quick-gate-tcg` are red, and their logs want
admin rights this token lacks.  Reproduced here in part, and by timing.  The
`tests` job died at 83 seconds on `71aa5f6`, where a pass takes about
150: its first leg is `port`, and the one flake of the port suite under a
load is `port::smp`'s own test — failed here twice in four loaded runs
and in none of eleven quiet; the branch above fixes it.  `quick-gate-tcg`
is the drawterm quick gate under TCG (`cargo xtask gate --arch x86-64
--accel tcg`: the q35cpu kernel to rio, and a control); it failed on CI
seven and a half minutes in, where the pass on `dabb942` took eleven.
Here it passed on `dabb942` twice, on `299597f` four times — once under
three TCG guests beside, its capture holding no "kept the page" — and on
`7971304` twice (the tip's code, before its two call sites;
`post/fix/ci-quick-seq.txt`); two at once fail each other on the
driver's fixed port 5670.  A slower runner lengthens every window
the nine commits opened — the sweep's, for the mark the fork's first cut
met, which the pushed tip carries — and that is the most this host can
say.  The push of the tip will. (2) bigblock's table step
reads the pool under the pager and loses its eight attempts in one
loaded TCG run of about twenty — four of seventy-two on `299597f`, six
of the first cut, one of the final tree: older than today's changes, and
a gate program's question.  (3) `pin_page` of a syscall pins before it
looks, as the fork's arms did: the same shape, in a window of about a
hundred nanoseconds between `ensure_user_resident` and the count, and the
pager's commit comes hundreds after its take.  Not seen outside the
fork in any hunt.  The same look first would cost a syscall one leaf
walk for each of its two pinned pages (the 95 ns of "The performance
reading", again); an option for the owner, not built.  (4) The aarch64
HVF pass: the owner's machine's.

## Open

1. **CI on `71aa5f6`**: two jobs red, their logs wanting admin rights this
   token lacks — `xtask`'s `tests` (most likely the port leg: `port::smp`'s
   own test, fixed on the branch `smp-port`; it died at 83 seconds, where a
   pass takes about 150, and `port` is the first leg) and `gates`'
   `quick-gate-tcg` (the drawterm quick gate under TCG; not reproduced here
   in eight passes, one of them under a load; two at once fail each other
   on the driver's fixed port 5670).  The push of the tip will say.
2. **The branch `smp-port`** (`1b091ba`, on `299597f`; it rebases clean on
   the tip): `port/src/smp.rs` — a test's reading, a second test, two
   thread-local hooks — for the owner's approval.
3. **bigblock's table step** reads the pool under the pager and loses its
   eight attempts in one loaded TCG run of about twenty (four of
   seventy-two on `299597f`, before any of today's changes).  The gate
   program's question.
4. **`pin_page` of a syscall** pins before it looks, as the fork's arms did:
   the same shape, in a window of about a hundred nanoseconds between
   `ensure_user_resident` and the count, and the pager's commit comes
   hundreds after its take.  Not seen outside the fork in any hunt.  The
   same look first would cost a syscall one leaf walk for each of its two
   pinned pages; an option for the owner, not built.
5. **The aarch64 HVF pass** over the swap gate: the owner's machine's.
6. With bring-home declined, a page the pager takes from a process beside a
   heavy one stays in zram until its owner touches it — as it was.

Closed since the last records: the fork's copy arm and the share arm
(observed on both architectures, and fixed by look, pin, look again), the
mark the clean sweep left on a leaf it gave back, the swap gate's reading
spoiled by a bystander, `gap-port` (landed as `299597f`), and — on its
branch — `port::smp`'s parallel-test flake, the test's own.
