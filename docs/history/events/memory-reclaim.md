# Memory reclaim: clock eviction, compressed swap, and 2 MiB blocks

> **Status:** Complete historical feature event; disk-backed swap and some performance goals were deliberately deferred.
> **Planning and decisions:** 2026-12-01; execution 2026-12-02 to 2026-12-03, with follow-ups through 2026-12-04.
> **Milestone boundary:** clock eviction, kernel-process primitive, compressed swap and `#c/swap`, zero-IPI TLB epochs, and 2 MiB block allocation complete.
> **Verified against:** `8383fc6` and subsequent owner-approved follow-ups; measurements are venue-specific.

## Driving plan and event boundary

The shared-segment and two-tier swap plans asked for reclaim that did not turn memory pressure into failed faults: a clock sweep in the page cache, anonymous pages in compressed RAM, a kernel pager, and dense shared segments on 2 MiB leaves. The work ran beside the native-std effort and used the early-SMP frame pools rather than the retired cryptographic-memory design.

## Execution and actual outcome

- Replaced the droppable FIFO with TPHT clock nibbles and home-only capped caching. Unmapped pages are preferred, then cold mapped pages; batched reclaim runs on both architectures.
- Added a general kernel-process primitive, zero-IPI generational TLB epochs, a cold GrowingTpht swap index, and explicit lock ranks for swap store/index/page-out.
- Implemented safe 4 KiB LZ4, per-unit CRC32C, size-class compressed-RAM arenas, page-out/page-in state, `#c/swap`, fault fallback, fork alias handling, and quarantine draining.
- Added 2 MiB block allocation, adaptive promotion at the 64th fault, whole-block swap through a pinned handle-table frame, and demotion for partial `segfree`/exec and incompressible blocks.
- Closed a real Pass-A/first-touch race that could leave a stale leaf pointing at a freed frame, with detector evidence and repeated green runs.
- Verified swap on x86_64 KVM twice + TCG once and aarch64 TCG twice, with all 5,732 dirtied pages compared byte-for-byte, post-exit swap drained to zero, and `free_failures=0`. Large-memory gates passed at 8G/32G/100G/128G.

The final 2 MiB measurement did not show a read-speed win: on one P-core of an i7-1260P, the stride scan was 7–14% slower and dense reads were within run-to-run spread. The benefit recorded is metadata and batching—one record for 512 pages, one block allocation/free, and one swap index entry—not an invented performance improvement.

## Deviations and evidence boundaries

| Evidence class | What was established | Limit |
|---|---|---|
| Host | LZ4 oracle/fuzz tests, Miri on TPHT/LZ4/page-out, 1,500+ host tests, allocator and race pins | Clock insertion at 7 made new data immediately eviction-eligible; this was recorded as a tuning issue, not hidden. |
| QEMU x86_64 | Swap twice KVM + once TCG; large-memory series and bigblock checks | No block-device swap tier was implemented here. |
| QEMU aarch64 | Swap twice TCG, including fork aliases and OOM behavior | The owner retained the HVF pass as a separate venue obligation. |
| Minimega | None | No cluster memory-pressure proof. |
| Physical | None | No power-cut or real disk durability test. |
| Performance | Named KVM benchmark of 4 KiB vs 2 MiB reads | Results are not a universal claim that large pages are faster. |

The design was amended where reality required it: incompressible 2 MiB blocks can demote in place so the 4 KiB pager can reclaim their pages, promotions restore swapped pages, and promotion/demotion serialize with the pager. Empty page-table reclaim helpers initially had no caller and were wired only on release paths after review.

## Deferrals and superseding decisions

- Block-device swap was designed as a later storage-driver tier; authenticated disk swap waited for native std and factotum. A userland pager daemon, file-server swap, hibernation, compaction, and deferred-invalidated explicit unmaps were excluded.
- The owner allowed all anonymous memory to be paged out and accepted a kernel pager process, superseding the earlier “no kprocs by design” rule.
- The original “whole block always resident or wholly swapped” rule gained the incompressible-block demotion exception. Current docs should describe that actual behavior, not the earlier simplification.
- Per-CPU accounting and SMP scale-out remained separate work.

## Current documentation

- [Kernel, SMP, and memory](../../architecture/kernel-and-memory.md)
- [Data structures](../../architecture/data-structures.md)
- [Storage: Fossil and Venti](../../storage/fossil-and-venti.md)
- [Two-tier swap plan](../../two-tier-swap-subsystem-plan.md)
- [Shared segment plan](../../shared-segment-plan.md)

## Original records

- [Clock-sweep summary](../../../.planning/phases/17-memory-reclaim-eviction-swap-large-pages/17-01-SUMMARY.md)
- [Compressed-swap summary](../../../.planning/phases/17-memory-reclaim-eviction-swap-large-pages/17-02-SUMMARY.md)
- [2 MiB block summary](../../../.planning/phases/17-memory-reclaim-eviction-swap-large-pages/17-03-SUMMARY.md)
- [Memory-reclaim context and decisions](../../../.planning/phases/17-memory-reclaim-eviction-swap-large-pages/17-CONTEXT.md)
- [Current requirements ledger](../../../.planning/REQUIREMENTS.md)
