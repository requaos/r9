# Plan 17-02 — Swap at 4 KiB: summary

**Status (2026-12-02): EXECUTED and committed on `main`, not pushed — twelve
code commits after `9a5429a` (`c23947b`..`cd86953`), plus this records commit.
All `port/src` and `ds/src/tpht` diffs (Waves 1, 2, 3, and the `port/src/smp.rs`
TCG epoch fix `dcd8600`) were shown to the owner and approved before landing.
GREEN twice on both architectures (`boot-r9-swap-x64` KVM ×2 + TCG ×1;
`boot-r9-swap` aarch64 TCG ×2), all 10 regression gates green, `cargo xtask
test` ×2 green, `a64-host-tests` green, all 3 CI clippy legs at unchanged
baseline warning counts, and Miri clean over `ds::lz4` and `ds::tpht::growing`.
MEM-20, MEM-21, MEM-22, and MEM-23 ticked; awaiting owner push approval.**

## Commits on `main` (ahead of `origin/main` at `9a5429a`)

1. `c23947b` — `feat(ds): safe 4 KiB LZ4 raw block codec (ds/src/lz4.rs)` (Task 4)
2. `b83bba3` — `feat(smp): zero-IPI generational TLB epoch and arch reload/tick acks` (Task 3)
3. `6150849` — `feat(kproc): kernel process primitive and unified block/wake registry` (Task 2)
4. `4056a92` — `feat(swapindex): cold GrowingTpht swap index, address spaces, and D-19 lock ranks` (Task 5)
5. `1d485fc` — `feat(swap): compressed LZ4 zram pool with CRC32C and arch hardware hooks` (Task 6)
6. `4b715f4` — `feat(pageout): portable page-out, page-in, kernel pager, and epoch quarantine` (Task 7 portable)
7. `f5bab97` — `feat(devcons): #c/swap status block, idempotent pager start, and hostowner-gated fd refusal` (Task 9)
8. `fe37b0a` — `feat(arch): wire 4 KiB zram swap, pager, fault fallback, and fork/RFMEM on x86_64 and aarch64` (Tasks 7 & 8 arch)
9. `e9c9f94` — `fix(arch): pin fork source frames, reserve swap headroom, and enforce D-10 pager tiering`
10. `51fae46` — `feat(gate): add swapstress workload and 2-CPU swap gates on x86_64 and aarch64` (Task 10)
11. `dcd8600` — `fix(smp): flush pending TLB epoch before pre-acking in request_shootdown` (owner-approved fix for IG-V01 x86_64 TCG catch)
12. `cd86953` — `fix(aarch64): switch per-CPU TTBR0_EL1 instead of mutating shared slot 511` (fix for IG-V01 aarch64 TCG catch)

## What was built

- **Safe 4 KiB LZ4 raw block codec (`ds/src/lz4.rs`, `c23947b`):** Standard LZ4
  block format (`compress_4k`, `decompress_4k`) under `#[forbid(unsafe_code)]`,
  no heap allocation, caller-supplied `[u16; 2048]` hash table, bounded by
  `ZRAM_MAX_COMPRESSED_BYTES = 3580` (leaves room for the 4-byte CRC32C trailer
  in the largest 3,584-byte size class). Verified bit-for-bit over 10,000
  synthetic 4 KiB pages across 7 content classes plus wire-compatibility against
  an independent reference decoder and 5,000 malformed/truncated fuzz inputs.
- **Zero-IPI generational TLB epoch (`port/src/smp.rs` + arch reload/tick
  hooks, `b83bba3`, hardened `dcd8600`, MEM-23, D-08):** `request_epoch()`
  flushes the calling CPU's TLB, bumps `SHOOTDOWN_SEQ` and `FULL_FLUSH_SEQ`
  under `SHOOTDOWN_CLAIM`, pre-acks the caller, and returns without IPI or spin.
  Remote CPUs acknowledge at CR3/`TTBR0_EL1` reload (`shootdown_seq_before_flush`
  + `ack_full_flush`) or on their timer tick / spin-loop poll
  (`poll_shootdown_if_pending`). Explicit unmaps retain eager
  `request_shootdown`, which drains any pending local epoch before advancing
  `SHOOTDOWN_ACK[my]` (`dcd8600`) and uses `fetch_max` across all ack stores.
- **General kernel process primitive (`port/src/kproc.rs`, `port/src/devpipe.rs`,
  arch `kproc_create`, `6150849`, MEM-20, D-05/D-16):** Lifts
  `seed_kernel_context` out of `#[cfg(dev_churn)]` on both architectures, adds
  `Proc::is_kproc` and `kproc_create(name, entry)` (printing
  `kproc: <name> pid=<n>`, with pager at pid 2), unifies process block/wake/
  timed-sleep hooks in `port/src/kproc.rs` (sharing one registry with
  `devpipe`), and saves `cur.frame` across `sched()`/`block()` so ring-3 faults
  can block and migrate safely across CPUs.
- **Cold swap index, address spaces, and D-19 lock ranks
  (`port/src/swapindex.rs`, `port/src/smp.rs`, `4056a92`):** Adds D-19 ranks
  `SwapStore = 55`, `SwapIndex = 56`, `PageOut = 57` (between `ProcTable = 50`
  and `RunQueue = 60`; none of 55/56/57 ever nest). `AnonKey` packs shared
  (`1 | gen:15 | slot:16 | vpn:32`) and private (`0 | slot:12 | gen:16 | vpn:35`)
  keys; `SpaceTable` allocates/refcounts `SpaceId`; `SwapIndex` stores 1-word
  `SwapHandle` or `Resident(pa)` values in a `GrowingTpht<2, FrameStore<F>>`
  backed by non-evicting frames (`ArchFramesNoEvict`) with lock-free reads;
  `SwapAliases` tracks multi-owner handles on non-RFMEM forks.
- **Compressed LZ4 zram pool with CRC32C (`port/src/swap.rs`,
  `x86_64/src/cpu.rs`, `aarch64/src/registers.rs`, `1d485fc`, D-02/D-11/D-12/
  D-20):** Size-class arena allocator (16 frames = 64 KiB per arena, 14 size
  classes from 64 B to 3,584 B), per-CPU+1 MCS-locked scratch pool, `zram=<size>`
  bootarg parser with D-20 machine-class defaults (256 MiB / 1 GiB / 4 GiB),
  `BlockSwapDevice` hook seam answering `swap: no block device` until Phase 13,
  hardware CRC32C via SSE4.2 (`crc32q`/`crc32b` on x86_64) and ARMv8 CRC32
  (`crc32cx`/`crc32cb` on aarch64) with Castagnoli software fallback in `port`,
  distinguishing `Incompressible` from `SwapFull` and rejecting corrupted units
  with `Corrupt`.
- **Portable page-out engine, quarantine, and `#c/swap`
  (`ds/src/tpht/growing.rs`, `port/src/proclog.rs`, `port/src/palloc.rs`,
  `port/src/pageout.rs`, `port/src/devcons.rs`, `4b715f4`, `f5bab97`,
  MEM-21/MEM-22):** Non-reentrant `walk_block_held` + `for_each_in_block_held`,
  `VpnSet` banding `RoaringBitmap` by `vpn >> 32` for 35-bit user stack VPNs,
  Pass A / Cancel / Pass B state machine, 512-slot pre-allocated epoch
  `Quarantine` drained by the pager and CPU 0's tick, kernel `pager` kproc
  loop, and `#c/swap` (`QID_SWAP = 12`, mode `0664`) serving the donor's 7
  status lines plus `zram:` and `pager:` lines, idempotent `"start"` writes, and
  hostowner-gated decimal fd refusal.
- **Architecture wiring, fork/RFMEM, and SMP hardening
  (`{x86_64,aarch64}/src/{swap_arch,pagealloc,proc,fault,exec,usermem,syscall,sharedseg,maplog,main}.rs`,
  `aarch64/src/vm.rs`, `fe37b0a`, `e9c9f94`, `cd86953`):**
  - Dual `SpaceId` on `Proc` (`private_space` + `shared_data_space`) so RFMEM
    shares `Data`/`Bss` swap entries without aliasing per-process `Stack`/`Tos`
    at `0x7fff_f000_0000`.
  - x86_64 `PTE_A` clock + direct-map arena copies; aarch64 software-managed
    Access Flag (`AF` bit 10, `FSC 8..=11` in `vm::ensure_user_leaf_accessed`),
    boot-pre-mapped `SWAP_ALIAS_VA` (`with_swap_alias`, zero `KERNEL_VM` lock),
    and per-CPU `TTBR0_EL1` switching for inactive user table walks (`cd86953`,
    leaving every user root table's `entries[511]` permanently self-recursive).
  - Closed the Task 1 `validated_only` stack-residency hazard on both
    architectures (`sargs`, `copy_exec_args`, `NOTED`, `UserString::copy_from`).
  - Fault fallback self-reclaims up to 32 count-1 own private anonymous pages
    (local `invlpg`/`tlbi vae1is`, zero IPI, zero epoch) before waiting up to
    20 ms for the background pager and dying with the exact D-13 death string
    (`out of memory: zram full` / `out of memory: nothing to page`).
  - RAII `FramePin` across `rfork_copy_mapping` / `rfork_share_mapping`, 64-frame
    `SWAP_RESERVE_FRAMES` cushion for non-evicting swap metadata, and D-10
    two-tier proportional pager (`heavy_floor = (max_res / 4).max(64)` with
    `cleared_heavy` guard so heavy consumers pay before idle system procs).
- **`swapstress` and 2-CPU swap gates (`sys/src/libstd_r9/examples/swapstress`,
  `sys/src/libstd_r9/{targets/aarch64-unknown-r9.json,ld/aarch64-r9-user.ld}`,
  `xtask/src/std_build.rs`, `xtask/manifests/{amd64/chain,arm64/swap}.toml`,
  `nix/gates/swap-r9{,-x64}.sh`, `gates/{x86_64,aarch64}/swap-r9.expect`,
  `flake.nix`, `51fae46`):** Raw `#![no_std]` program built identically for
  both x86_64 and aarch64. Boots at `-smp 2` with `palloc_max_frames=4096
  zram=8M`, tests `#c/swap` `start` ×2 + fd refusal, dirties 1.4× managed frames
  across private heap + shared segment (50% incompressible noise), prints
  mid-run `#c/swap`, verifies all 5,732 pages byte-for-byte, exercises non-RFMEM
  fork alias verification over swapped pages, confirms post-exit `0/2048 swap`
  and `zram: bytes=0 arenas=0`, then runs `/bin/swapstress oom` to verify the
  D-13 death string (`out of memory: nothing to page`) and `#c/sysstat`
  (`free_failures=0`).

## Measured LZ4 4 KiB host throughput (`ds/src/lz4.rs`, `--release`, pinned to CPU 0)

`taskset -c 0 cargo test -p ds --release lz4 -- --ignored --nocapture`
(256 mixed compressible 4 KiB pages × 200 rounds = 200 MiB, `#[forbid(unsafe_code)]`):
- **Encode:** `1838.1 MiB/s` (`enc_bytes=11803000`)
- **Decode:** `1697.1 MiB/s` (`dec_check=4700400`)

## Gate `#c/swap` and `#c/sysstat` captures (`palloc_max_frames=4096 zram=8M`, `-smp 2`)

| Leg | Mid-run `swap` | Mid-run `zram` | Post-exit `swap` & `zram` | Post-exit `pager` | `#c/sysstat` evictor (`free_failures`) |
|---|---|---|---|---|---|
| x86_64 KVM #1 (`dcd8600`) | `2561/2048` | `139888 B`, `5 arenas` | `0/2048`, `bytes=0 arenas=0` | `passes=357 out=11785 in=5043 incomp=509838` | `reclaimed=34022`, `free_failures=0` |
| x86_64 KVM #2 (`dcd8600`) | `2561/2048` | `139888 B`, `5 arenas` | `0/2048`, `bytes=0 arenas=0` | `passes=349 out=11602 in=5036 incomp=507247` | `reclaimed=33602`, `free_failures=0` |
| x86_64 TCG #1 (`dcd8600`) | `2566/2048` | `140168 B`, `5 arenas` | `0/2048`, `bytes=0 arenas=0` | `passes=618 out=10668 in=4748 incomp=110081` | `reclaimed=8826`, `free_failures=0` |
| aarch64 TCG #1 (`cd86953`) | `2166/2048` | `121240 B`, `5 arenas` | `0/2048`, `bytes=0 arenas=0` | `passes=720 out=8929 in=2914 incomp=17113` | `reclaimed=1043`, `free_failures=0` |
| aarch64 TCG #2 (`cd86953`) | `2162/2048` | `121016 B`, `5 arenas` | `0/2048`, `bytes=0 arenas=0` | `passes=713 out=8550 in=2936 incomp=17453` | `reclaimed=1046`, `free_failures=0` |

Every leg verified all 5,732 dirtied pages byte-for-byte, verified the non-RFMEM
fork child over swapped pages, drained to exact `0/2048 swap` and `zram:
bytes=0 arenas=0` after exit, and printed `user fault: out of memory: nothing
to page` on `/bin/swapstress oom`.

## Deviations from `17-02-PLAN.md`

1. **Cold swap index on `GrowingTpht` (not `ChainedTphtOverflow`):** As flagged
   in `17-02-PLAN.md` §C and approved in Wave 2, `SwapIndex` uses
   `GrowingTpht<2, FrameStore<ArchFramesNoEvict>>` so it grows dynamically from
   2 frames instead of a fixed bank table.
2. **Dual `SpaceId` for RFMEM (`private_space` + `shared_data_space`):** RFMEM
   processes share `Data`/`Bss` while keeping private `Stack`/`Tos` at the same
   high VA (`0x7fff_f000_0000`). Using one private `SpaceId` plus an lazily
   allocated `shared_data_space` on first `rfork(RFMEM)` prevents stack
   collisions across RFMEM threads.
3. **`VpnSet` 35-bit banded `RoaringBitmap` (`port/src/pageout.rs`):** User
   stacks sit at `0x7fff_f000_0000` (`vpn = 0x7_ffff_0000`, 35 bits >
   `u32::MAX`). Banding `RoaringBitmap` by `vpn >> 32` avoids truncation while
   keeping O(1) empty checks.
4. **Allocation-path reclaim & 64-frame swap reserve (`e9c9f94`):** Routing
   `allocate_physpage()` through `evict_re_readable_then_anon` with a 64-frame
   `SWAP_RESERVE_FRAMES` cushion prevents `mapping_log`/`segment.pages` table
   growth and non-evicting zram/index allocations from starving at 0 free frames.
5. **D-10 two-tier proportional pager (`e9c9f94`):** A `heavy_floor = (max_res
   / 4).max(64)` tier with a `cleared_heavy` guard ensures heavy consumers are
   reclaimed before idle system processes (`init`, `paqfs`, `rc`), keeping
   post-exit swap at exact `0/2048` while still falling back to tier 1 under
   true global OOM.
6. **Cross-arch raw `#![no_std]` userland target (`51fae46`):** Enabled raw
   `-Zbuild-std=core` builds for `aarch64-unknown-r9` (`aarch64-unknown-r9.json`
   + `aarch64-r9-user.ld`; full `std` remains gated to plan 09-14) so the same
   `swapstress` source runs on both architectures.
7. **aarch64 per-CPU `TTBR0_EL1` switch (`cd86953`):** Replaced in-place
   slot-511 mutation on `RootPageTableType::User` with per-CPU `TTBR0_EL1`
   switching (see Findings #7 below), plus `holding_kernel_vm()` routing
   `KERNEL_VM`-held allocations to `allocate_physpage_no_evict()`.

## Verification (IG-V01)

- **RED (`17-02-RED.log`):** Task 1 architectural audit + Waves 1–3 RED pins +
  Task 10 RED pin on pre-swap kernel `f5bab97` (`0/0 swap`, `rfork: page alloc
  failed`) + Wave 4 live TCG RED catches on `port/src/smp.rs` (with host RED
  pin) and `aarch64/src/vm.rs`.
- **GREEN on `cd86953` (`dcd8600` for x86_64, byte-identical kernel):**
  - `cargo xtask check`: PASS (`rc=0`).
  - `cargo xtask test` ×2: **1,520 passed; 0 failed; 4 ignored**, twice.
  - `aarch64` host tests (`a64-host-tests.sh`): `default` 92/0, `virtshell` 108/0.
  - All 3 CI clippy legs (`cargo xtask clippy`, `--arch aarch64 --config
    virtshell`, `--arch x86-64 --config q35cpu`): `rc=0`, warning counts at
    exact baseline (`ds` 2, `port` 43, `x86_64` 16 / `q35cpu` 32, `aarch64`
    `virtshell` 50).
  - **Swap gates (`-smp 2`):** `boot-r9-swap-x64` KVM ×2 PASS, TCG ×1 PASS;
    `boot-r9-swap` aarch64 TCG ×2 PASS.
  - **Regression gates (all 10 PASS on `cd86953`):**
    - x86_64 (KVM): `mem-pressure-x64` (14 stages, post-pass clean), `churn-x64`
      (8), `smoke-x64` (38), `std-x64` (46), `smp-stress-x64` (19),
      `services-x64` (15), `net-smoke-x64` (90).
    - aarch64 (TCG): `smoke` (30 stages), `mem-pressure` (13 stages, post-pass
      clean), `net-smoke` (84 stages).
  - **Miri (`-Zmiri-seed=0`, separate target dir):**
    - `ds --lib lz4`: `4 passed; 0 failed; 1 ignored` (zero UB, zero leaks, 183.9 s).
    - `ds --lib tpht::growing`: `35 passed; 0 failed` (zero UB, zero leaks, 179.9 s;
      `walk_block_held` added zero `unsafe` blocks; full 64-seed `tpht` suite
      already verified in 17-01).
    - `port --lib request_shootdown_flushes_pending_epoch_before_pre_acking_self`:
      `1 passed; 0 failed` (zero UB, zero leaks, 3.8 s).
    - `port --lib pageout::tests`: `8 passed; 0 failed` (zero UB, zero data
      races; exit leak report limited to pre-existing test-only `Box::leak` in
      `port/src/smp.rs:476`).

## Findings closed during execution

1. **Test flake in `swapindex` lock-free stress test (`4056a92`):** Reader
   threads could observe `probes == 0` if the writer finished 1,500 inserts
   before readers cleared the barrier; fixed with `while !done || probes == 0`
   (owner-approved, verified 50/50).
2. **`mem-pressure` evictor accounting (`fe37b0a`):** Proactive background pager
   reclaim via `cache.reclaim` bypassed `record_evict_call`/`record_evict_reclaimed`,
   leaving `evict_calls=0` on `mem-pressure-x64`; wired both counters into
   `pager_reclaim_clean_batch` and `drain_quarantine_now`.
3. **Metadata allocation starvation (`e9c9f94`):** `ArchFrames::take()` bypassed
   fault-path reclaim; unified via `evict_re_readable_then_anon` + 64-frame
   `SWAP_RESERVE_FRAMES` reserve + 4-round self-reclaim scan.
4. **2-CPU pager-vs-fork frame reuse (`e9c9f94`):** `rfork_copy_mapping` copied
   `rec.phys` across `alloc_phys_page()` without pinning, allowing reclaim to
   recycle `rec.phys == new_pa`; fixed with RAII `FramePin` + re-check under
   lock on both arches.
5. **Post-exit resident swap from idle procs (`e9c9f94`):** Second-chance clears
   on heavy procs let the pager fall through to small idle procs (`init`/
   `paqfs`/`rc`), leaving 241 pages swapped after `swapstress` exited; closed by
   the D-10 `heavy_floor` + `cleared_heavy` guard.
6. **False epoch ack in `port/src/smp.rs::request_shootdown` (`dcd8600`):**
   Caught live by x86_64 TCG `-smp 2` (`#UD`/`#GP` fetching zeroed bytes through
   a stale `0x200000` TLB entry). `request_shootdown` skipped
   `poll_shootdown_if_pending()` when `SHOOTDOWN_CLAIM` was uncontended and
   pre-acked `SHOOTDOWN_ACK[my]` past a pending `request_epoch()` without
   flushing its own TLB. Fixed with an unconditional `poll_shootdown_if_pending()`
   after claim acquisition, `fetch_max` on ack stores, and a host regression pin.
7. **aarch64 shared slot-511 SMP race (`cd86953`):** Caught live by aarch64 TCG
   `-smp 2` (`DataAbortSameEl`, `far_el1 = 0x0000ffffffe00000`). Concurrent
   `rfork_copy` (mutating `proc.root_table.entries[511]`) and `pager`
   (`evict_user_frame` walking `proc.root_table` through `entries[511]`) collided
   on the shared slot. Fixed by switching only THIS CPU's private `TTBR0_EL1`
   on `RootPageTableType::User`, keeping every user root table's `entries[511]`
   permanently self-recursive (also cutting aarch64 gate wall time substantially
   by avoiding redundant `tlbi vmalle1is` broadcasts on active-table maps).
