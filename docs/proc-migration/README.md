# General-Purpose Live Process Migration Plan (`r9`)

* **Scope:** End-to-end live migration of general-purpose `libstd_r9` single- and multi-threaded (`RFMEM | RFSTACK`) user processes across two `r9` guests (`Node A -> Node B`) with zero new syscalls, symmetric `aarch64` + `x86_64` parity, fail-safe rollback, and `2x GREEN` live two-VM QEMU verification.
* **Pillars Covered:** Memory restoration, stacks & thread execution state, descriptors (`FdGroup<32>`), namespace reconstruction (`Pgrp`/`EnvGroup`/`slash`/`dot`/`RFNOLEGACY`), rollback & atomicity, and live two-guest verification.
* **Execution Model:** Wave-based subagent series optimized for 256k-context models with maximum parallelism and zero file overlap within every parallel wave.

---

## 1. Verified Baseline & Gaps

| Component | Current Files | Landed Today | Remaining Gaps Closed by This Plan |
|---|---|---|---|
| Wire & portable seam | `port/src/migration_wire.rs`, `port/src/proc_mig.rs`, `port/src/devproc.rs` | `R9DIRTY1`, `R9PSNAP1`, `TreclaimBatchHdr`, read-only `/proc/<pid>/{dirty,snap}`, `ctl` (`dirtylog`, `freeze`, `thaw`), `private`/`noswap` refusal | No `/proc/migclone`, `/proc/<pid>/{mem,segments,aead_stage}`, `snap` write, or `ctl` `commit`/`reap`; Qid stride `pid * 8 + slot` has only 1 free slot; `NsMountEntry.flags` hardcoded `0`; no extended process/thread/pipe/FD-aux codecs |
| Arch hooks | `aarch64/src/proc_mig.rs`, `x86_64/src/proc_mig.rs` | Dirty PTE harvest + SMP TLB shootdown, `RFMEM` freeze/thaw, read-only `Ureg`/`TrapFrame` + `FpState` | No container create/restore/commit/reap; no memory read/write; `capture_proc_snap` tags every FD as `LocalSynthetic { sub_kind: chan.dev as u8 }`; no per-thread `Tos` / private stack capture; `blocked_in_kernel` not quiesced |
| Namespace & pipes | `port/src/pgrp.rs`, `port/src/devpipe.rs`, `port/src/devenv.rs` | `Pgrp::mount_snapshot()`, `Pipe`, `EnvGroup` | `mount_snapshot` loses `MREPL`/`MBEFORE`/`MAFTER`/`MCREATE`/`MNT_MESH_SOFT` and includes `mountid == 0`; no pipe queue snapshot/restore |
| `migd` / `migctl` | `sys/src/libstd_r9/examples/{migd,migctl}/` | 5-phase `engine::migrate`, `MigFs` 9P server, `MockAeadPager`, `SimProcess`/`SimTarget` | `migd --serve` runs `SimTarget`; `vfs.rs` discards thread `ureg`/`fpu` bytes on `snap` write; no `OsSource`, `OsTarget`, or `RemoteTarget`; no Round 0 non-Venti immutable page transfer |
| Live two-VM gate | `gates/mig/{mig-two-vm-a64.sh,mig_orchestrator.py}` | Boots 2 aarch64 `-smp 2` VMs over L2 stream + `#P/cc`, checks ping, 8B magics, `private+noswap`, `migd` liveness | Does not migrate a live workload Node A -> Node B, does not verify memory/stacks/FDs/namespace/rollback, no `x86_64` launcher |

---

## 2. Six-Pillar Technical Summary

1. **Memory Restoration:** Round 0 transfers non-Venti immutable (`Text`/`Rodata`) and clean `Data` pages via `/proc/<pid>/mem` (Venti-backed segments skip the wire via 32B BLAKE3 score); Rounds 1..R stream dirty pages (`PTE_D` on `x86_64`, `AP[2]` + conservative writable kinds on `aarch64`) into `/proc/<target>/mem` or sealed `/proc/<target>/aead_stage` (`ds/src/aead_pager.rs` overwrite coalescing + lazy `#PF` decrypt). Target enforces W^X and ARMv8 `clean_dcache_to_pou` + `invalidate_icache_all` on `Text` pages (WINDOWS #49).
2. **Stacks & Thread State:** Freeze quiesces `blocked_in_kernel` threads (e.g. `sys_sleep` via `freeze_interrupt`) or fails closed and thaws — never snapshotting a live kernel stack. Captures/restores per-thread private 4 KiB `Tos` page (preserving `libstd_r9` TLS) and re-stamps `Tos.cyclefreq` (offset `40`) to the target node's timer frequency (`raw_counter_freq()` / `tsc_hz()`), plus private `!RFSTACK` stacks, `FpState` (`528B` NEON / `832B` XSAVE-or-FXSAVE with MXCSR sanitize), `TrapFrame` (`user_return_psr`) / `Ureg` (`force_user_return`), notes, `errstr`, `argv`, and `name`.
3. **Descriptors (`FdGroup<32>`):** Classifies `DEV_MNT` (`StatelessCap` 0-RPC vs `StatefulHandle` via Phase 4 `Treclaim(LIVE_SWAP)`), `DEV_CONS`/`DEV_ROOT`/`DEV_ENV`/`DEV_DUP` with exact walked path + `offset` + `mode` + `cexec`, intra-group `DEV_PIPE` (verified by `Arc::strong_count`, preserving unread ring buffers and shared `Arc`), and fails closed on non-migratable local descriptors (`DEV_IP`, `DEV_ETHER`, `DEV_CAP`, external pipes/procs).
4. **Namespace Reconstruction:** Latches `RFNOLEGACY` first; captures `Pgrp::detailed_mount_snapshot()` skipping `mountid == 0`, preserving `MREPL|MBEFORE|MAFTER|MCREATE|MCACHE|MNT_MESH_SOFT` and entry kind (`LocalBind` / `DevAttach` / `Remote9p`) sorted by ascending `mount_id`; replays into target `Pgrp` (closing evicted chans outside locks); restores `EnvGroup`, `slash`, and `dot` (`cwd`).
5. **Rollback & Atomicity:** Source remains `Frozen` until target `COMMIT ACK`. Any Phase 1–4 failure aborts target (`reap_frozen_group`: `rfmem_leave` -> `remove_proc_rmaps` -> drain/zeroize `AeadStageTable` -> free `mapping_log` frames outside `PROC_TABLE` -> close `FdGroup`/`Pgrp` chans outside locks -> `release_proc_spaces` -> `free_root_table_and_kstack` -> `free_dead_slot`) and thaws source (`dirtylog off` then `thaw`). Zero leaked PIDs, frames, kstacks, or `Chan`s.
6. **Live Two-Guest Verification:** `migd --serve --live` (`OsTarget`) on Node B + `migd --migrate <pid> --to <ip:port>` (`OsSource` -> `RemoteTarget`) on Node A migrating `migwork` (`compute`, `threads`, `nsfd`), plus `--fail-before-commit` rollback and security fail-closed checks, passing `2x GREEN` on `gates/mig/mig-two-vm-a64.sh` (with symmetric `mig-two-vm-x64.sh`).

---

## 3. Parallelized Wave & Subagent Execution Map

```text
Wave 0 (Serial — Contract Lock & Single `port/src/` Owner Diff Review)
  └─ [P0] docs/proc-migration/wave-0-port-contract.md
       │
       ├──────────────────────┬───────────────────────┬──────────────────────┬────────────────────┐
       ▼                      ▼                       ▼                      ▼                    ▼
Wave 1 (Up to 5× Parallel — ZERO Overlapping Files)
  [P1A] wave-1a-aarch64-      [P1B] wave-1b-x86_64-   [P1C] wave-1c-migd-    [P1D] wave-1d-       [P2C]* wave-2c-
        mem-rollback.md             mem-rollback.md         os-backend.md          migwork-binary.md     two-guest-gates.md
       │                      │                       │                      │                    │
       ▼                      ▼                       │                      │                    │
Wave 2 (Parallel Arch Completion on P1A/P1B Worktrees)│                      │                    │
  [P2A] wave-2a-aarch64-      [P2B] wave-2b-x86_64-   │                      │                    │
        snap-ns-fd.md               snap-ns-fd.md     │                      │                    │
       │                      │                       │                      │                    │
       └──────────────────────┴───────────────────────┴──────────────────────┴────────────────────┘
                                                      ▼
Wave 3 (Serial — Merge, UNSAFE-AUDIT.md Lockstep & Live 2x GREEN Gate)
  └─ [P3] docs/proc-migration/wave-3-integration-gate.md
```

*\*`P2C` depends only on the locked CLI contract below and can execute in Wave 1 (5× parallel) or Wave 2 (3× parallel).*

### Exclusive File Ownership Per Track

| ID | Plan File | Worktree / Branch | Exclusive File Scope | Depends On |
|---|---|---|---|---|
| **P0** | `wave-0-port-contract.md` | `../wt-mig-w0` / `mig-w0-port` | `port/src/{dat,devpipe,devproc,pgrp,proc_mig}.rs`, `port/tests/migration_wire_test.rs` | `main` |
| **P1A** | `wave-1a-aarch64-mem-rollback.md` | `../wt-mig-a64` / `mig-a64` | `aarch64/src/{proc,proc_mig,fault,syscall}.rs` | P0 merged |
| **P1B** | `wave-1b-x86_64-mem-rollback.md` | `../wt-mig-x64` / `mig-x64` | `x86_64/src/{proc,proc_mig,fault,syscall}.rs` | P0 merged |
| **P1C** | `wave-1c-migd-os-backend.md` | `../wt-mig-migd` / `mig-migd` | `sys/src/libstd_r9/examples/{migd,migctl}/**` | P0 merged |
| **P1D** | `wave-1d-migwork-binary.md` | `../wt-mig-work` / `mig-migwork` | `sys/src/libstd_r9/examples/migwork/**` | P0 merged |
| **P2A** | `wave-2a-aarch64-snap-ns-fd.md` | `../wt-mig-a64` / `mig-a64` | `aarch64/src/proc_mig.rs` (+ minimal arch visibility) | P1A |
| **P2B** | `wave-2b-x86_64-snap-ns-fd.md` | `../wt-mig-x64` / `mig-x64` | `x86_64/src/proc_mig.rs` (+ minimal arch visibility) | P1B |
| **P2C** | `wave-2c-two-guest-gates.md` | `../wt-mig-gates` / `mig-gates` | `gates/mig/{mig-two-vm-a64.sh,mig-two-vm-x64.sh,mig_orchestrator.py,README.md}` | P0 |
| **P3** | `wave-3-integration-gate.md` | `../wt-mig-int` / `mig-integration` | Merge all 5 branches + `UNSAFE-AUDIT.md` + live fixes | P1C, P1D, P2A, P2B, P2C |

---

## 4. Locked Cross-Track Contracts

### `#p` Synthetic Files (Locked by P0)
- `/proc/migclone` (`0o600`): open allocates frozen container, read returns `<target_pid>\n`.
- `/proc/<pid>/dirty` (`0o400`, `OREAD`): `R9DIRTY1`.
- `/proc/<pid>/segments` (`0o600`, `OREAD|OWRITE`): `R9SEGS01` (`MigSegmentsLayout`).
- `/proc/<pid>/mem` (`0o600`, `OREAD|OWRITE`): 4 KiB-aligned page read/write at `offset = vpage << 12`.
- `/proc/<pid>/aead_stage` (`0o200`, `OWRITE`): `AeadStageRecord` for sealed lazy-decrypt staging.
- `/proc/<pid>/snap` (`0o600`, `OREAD|OWRITE`): `R9PSNAP1` + `R9PEXT01` inside `ns_blob`.
- `/proc/<pid>/ctl` (`0o640`, `OWRITE`): `dirtylog on|off`, `freeze`, `thaw`, `commit`, `reap`, `private`, `noswap`, `waitstop`, `pri N`, `fixedpri N`.

### Guest CLI Contract (Locked Across P1C, P1D, P2C)
- Node B server: `migd --serve [--live | --sim] [--listen <addr:port>]` (default `--live` on `r9`, `--sim` on host).
- Node A migrator: `migd --migrate <pid> --to <ip:port> [--fail-before-commit]`
  - Success stdout: `MIGRATED src_pid=<pid> dst_pid=<target_pid> rounds=<r>`
  - `--fail-before-commit`: aborts target, thaws source, exits non-zero with `ROLLBACK-INJECTED` on stderr.
- Guest test binary `migwork`:
  - `migwork compute [--ticks <N>] [--delay-ms <MS>] [--out <PATH>]` -> `TICK <n> HASH <hex16>`, finishes `MIGWORK-COMPUTE-PASS final_hash=<hex16>`
  - `migwork threads [--ticks <N>] [--delay-ms <MS>]` -> `THREADS-TICK <n> sum=<val>`, finishes `MIGWORK-THREADS-PASS`
  - `migwork nsfd [--ticks <N>] [--delay-ms <MS>] [--work-dir <DIR>]` -> `NSFD-READY pid=<pid>`, `NSFD-TICK <n>`, finishes `MIGWORK-NSFD-PASS`

---

## 5. Standing Guardrails (All Waves)

1. **Zero new syscalls.** Do not add syscall numbers in `{aarch64,x86_64}/src/syscall.rs`.
2. **`#![forbid(unsafe_code)]`** in `port/`, `ds/`, `crypto/`, `migd/`, `migctl/`, `migwork/`.
3. **Owner diff review on `port/src/`:** P0 stops after `git diff --stat port/src/` so the owner can review the single portable diff before Wave 1 fans out (unless pre-approved).
4. **Lock ordering:** Never hold `PROC_TABLE` across `pagealloc`, TLB shootdown IPIs, or `close_chan`; never hold `FdGroup`, `Pgrp`, or `EnvGroup` across blocking ops or `close_chan`.
5. **1:1 `UNSAFE-AUDIT.md` lockstep:** P1A/P1B/P2A/P2B report every new `unsafe` block (`file:line` + invariant) in their summary; P3 reconciles `UNSAFE-AUDIT.md` in one conflict-free pass.
6. **Commit discipline:** `RED -> Implement -> 2x GREEN`; **NEVER** add AI/Claude attribution trailers (`Co-Authored-By`, etc.) to commits.
