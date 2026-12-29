# General-Purpose Live Process Migration Plan (`r9`)

> **Media-mobility alignment (2026-12-29):** Native process migration and NixOS/r9sl VM migration are separate tracks. The media program in `.planning/media-mobility/` must not edit this wave's native process/`migd` files from NixOS, storage, Waybridge, or window assignments. Current live transport and descriptor limitations follow `docs/architecture/live-process-migration.md`, not the older “ready” language alone. Any future native media-process research is scheduled independently.

* **Scope:** End-to-end live migration of general-purpose `libstd_r9` single- and multi-threaded (`RFMEM | RFSTACK`) user processes across two `r9` guests (`Node A -> Node B`) with zero new syscalls, symmetric `aarch64` + `x86_64` parity, full `PSNAP_WIRE_V2` & `PSNAP_WIRE_V3` (`port::principal`) compatibility, fail-safe rollback, and `2x GREEN` live two-VM QEMU verification.
* **Pillars Covered:** Memory restoration, stacks & thread execution state, descriptors (growable `FdGroup` + `shared_off`), namespace reconstruction (`Pgrp` `ChunkedSlab` + `MountLabel` + `noattach` / `EnvGroup` / `slash` / `dot` / `RFNOLEGACY`), rollback & atomicity, and live two-guest verification.
* **Execution Model:** Wave-based subagent series optimized for 256k-context models with maximum parallelism and zero file overlap within every parallel wave.

---

## 1. Verified Baseline & Gaps (Synced to `main` Post-IS-5 / PR #1)

| Component | Current Files | Landed Today | Remaining Gaps Closed by This Plan |
|---|---|---|---|
| Wire & portable seam | `port/src/migration_wire.rs`, `port/src/proc_mig.rs`, `port/src/devproc.rs`, `port/src/principal.rs` | `R9DIRTY1`, `R9PSNAP1` v1/v2/v3 (`u32` `fd_count`/`ns_mount_count`/`mount_slot`, `MAX_SNAP_BYTES = 1_048_552`, `PSNAP_WIRE_V3` + `R9LOGIN3` principal binding), `SLOTS = 16` (`note=1..ns=8`), `ctl` (`kill`, `dirtylog`, `freeze`, `thaw`), `private`/`noswap` refusal, register-only ARM64 `ChecksumResume` (`migsum`) | No `/proc/migclone`, `/proc/<pid>/{mem,aead_stage,segments}` (slots `9..=11`), `snap` write, or `ctl` `commit`/`reap`; `NsMountEntry.flags` hardcoded `0`; no extended process/thread/pipe/FD-aux codecs or `decode_proc_snap` |
| Arch hooks | `aarch64/src/proc_mig.rs`, `x86_64/src/proc_mig.rs` | Dirty PTE harvest + SMP TLB shootdown, `RFMEM` freeze/thaw, `principal::check_member` + `chan.shared_offset()`, read-only `Ureg`/`TrapFrame` + `FpState` | No general-purpose container create/restore/commit/reap; no memory read/write; `capture_proc_snap` tags every FD as `LocalSynthetic { sub_kind: chan.dev as u8 }`; no per-thread `Tos` / private stack capture; `blocked_in_kernel` not quiesced |
| Namespace, FDs & pipes | `port/src/pgrp.rs`, `port/src/fdgrp.rs`, `port/src/devpipe.rs`, `port/src/devenv.rs` | `ChunkedSlab` `Pgrp` with `MountLabel`, `ns_text()`, `noattach`; growable `ChunkedSlab` `FdGroup` (`install_at`, `copy_of`); `Chan::shared_offset()`; `Pipe` & `EnvGroup` | `mount_snapshot()` still omits bind/mount order, `MCREATE`/`MCACHE`/`MNT_MESH_SOFT`, `MountLabel`, `noattach`, and emits `mountid == 0`; no pipe queue snapshot/restore |
| `migd` / `migctl` | `sys/src/libstd_r9/examples/{migd,migctl,r9-9p}/` | 5-phase `engine::migrate`, `MigFs` 9P server (`MAX_SNAP_BYTES` single-write enforcement), `DsAeadPager`, `r9_9p::client::Client`, `migd --send-v3/--receive-v3` (`live.rs` for `migsum`) | `migd --serve` runs `SimTarget`; `vfs.rs` discards thread `ureg`/`fpu` bytes on `snap` write; no `OsSource`, `OsTarget`, or `RemoteTarget`; no Round 0 non-Venti immutable page transfer |
| Live two-VM gates | `gates/mig/`, `gates/mesh/is5-migrate.expect` | `gates/mig/` boots 2 aarch64 `-smp 2` VMs over L2 stream + `#P/cc` (ping, 8B magics, `private+noswap`, `migd` liveness); `is5-migrate.expect` exercises register-only `migsum` v3 cutover | `gates/mig/` does not migrate general-purpose stateful workloads (`compute`, `threads`, `nsfd`) with rollback and zero-leak checks; no `x86_64` launcher |

---

## 2. Six-Pillar Technical Summary

1. **Memory Restoration:** Round 0 transfers non-Venti immutable (`Text`/`Rodata`) and clean `Data` pages via `/proc/<pid>/mem` (Venti-backed segments skip the wire via 32B BLAKE3 score); Rounds 1..R stream dirty pages (`PTE_D` on `x86_64`, `AP[2]` + conservative writable kinds on `aarch64`) into `/proc/<target>/mem` or sealed `/proc/<target>/aead_stage` (integrating with `port::pager_bridge` `BulkPageSegment`/`unregister_process` + `ds/src/aead_pager.rs`). Target enforces W^X and ARMv8 `clean_dcache_to_pou` + `invalidate_icache_all` on `Text` pages (WINDOWS #49).
2. **Stacks & Thread State:** Freeze quiesces `blocked_in_kernel` threads (`sys_sleep` via `freeze_interrupt`) or fails closed and thaws — never snapshotting a live kernel stack. Captures/restores per-thread private 4 KiB `Tos` page (preserving `libstd_r9` TLS) and re-stamps `Tos.cyclefreq` (offset `40`) to the target node's timer frequency (`raw_counter_freq()` / `tsc_hz()`), plus private `!RFSTACK` stacks, `FpState` (`528B` NEON / `832B` XSAVE-or-FXSAVE with MXCSR sanitize), `TrapFrame` (`user_return_psr`) / `Ureg` (`force_user_return`), notes, `errstr`, `argv`, `name`, `p.user`, and `PSNAP_WIRE_V3` `port::principal` binding.
3. **Descriptors (Growable `FdGroup` + `shared_off`):** Classifies `DEV_MNT` (`StatelessCap` 0-RPC vs `StatefulHandle` via Phase 4 `Treclaim(LIVE_SWAP)`), `DEV_CONS`/`DEV_ROOT`/`DEV_ENV`/`DEV_DUP` with exact walked path + `chan.shared_offset()` + shared-offset group ID (`dup` semantics) + `mode` + `cexec`, intra-group `DEV_PIPE` (verified by `Arc::strong_count`, preserving unread ring buffers and shared `Arc`), installs via `fdgrp::install_at` (with outside-the-lock `ChunkReserve`), and fails closed on non-migratable local descriptors (`DEV_IP`, `DEV_ETHER`, `DEV_CAP`, external pipes/procs).
4. **Namespace Reconstruction (`Pgrp` + `EnvGroup` + `noattach` + `RFNOLEGACY`):** Latches `RFNOLEGACY` first; captures `Pgrp::detailed_mount_snapshot()` reusing `self.order()`, `anchor` order detection, `MountLabel`, and `noattach` (skipping `mountid == 0`, sorted by ascending `mount_id`); replays into target `Pgrp` (closing evicted chans outside locks) and sets `noattach` after replay if source had it; restores `EnvGroup`, `slash`, and `dot` (`cwd`).
5. **Rollback & Atomicity:** Source remains `Frozen` until target `COMMIT ACK`. Any Phase 1–4 failure aborts target (`reap_frozen_group`: `rfmem_leave` -> `remove_proc_rmaps` -> `pager_bridge::unregister_process` -> drain/zeroize staged frames -> free `mapping_log` frames outside `PROC_TABLE` -> close `FdGroup`/`Pgrp` chans outside locks -> `principal::exit(pid)` -> `release_proc_spaces` -> `free_root_table_and_kstack` -> `free_dead_slot`) and thaws source (`dirtylog off` then `thaw`). Zero leaked PIDs, frames, kstacks, principals, or `Chan`s.
6. **Live Two-Guest Verification:** `migd --serve --live` (`OsTarget`) on Node B + `migd --migrate <pid> --to <ip:port>` (`OsSource` -> `RemoteTarget` over `r9_9p::client::Client`) on Node A migrating `migwork` (`compute`, `threads`, `nsfd`), plus `--fail-before-commit` rollback and security fail-closed checks, passing `2x GREEN` on `gates/mig/mig-two-vm-a64.sh` (with symmetric `mig-two-vm-x64.sh`) while preserving `migd --send-v3/--receive-v3` and `is5-migrate.expect`.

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
| **P0** | `wave-0-port-contract.md` | `../wt-mig-w0` / `mig-w0-port` | `port/src/{devpipe,devproc,pgrp,principal,proc_mig}.rs`, `port/tests/{migration_wire_test,proc_mig_test,proc_snap_wire_v2_test}.rs` | `main` |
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

### `#p` Synthetic Files (Locked by P0 — `SLOTS = 16`, Existing `1..=8` Preserved)
- `/proc/migclone` (`0o600`, root qid `1`): open allocates frozen container, read returns `<target_pid>\n`.
- Existing per-pid slots `1..=8` UNTOUCHED: `note=1`, `status=2`, `args=3`, `ctl=4`, `dirty=5`, `snap=6`, `notepg=7`, `ns=8`.
- New per-pid migration slots `9..=11` (hidden when `!proc_mig::is_supported()`):
  - `/proc/<pid>/mem` (`SLOT_MEM = 9`, `0o600`, `OREAD|OWRITE`): 4 KiB-aligned page read/write at `offset = vpage << 12`.
  - `/proc/<pid>/aead_stage` (`SLOT_AEAD_STAGE = 10`, `0o200`, `OWRITE`): `AeadStageRecord` for sealed lazy-decrypt staging.
  - `/proc/<pid>/segments` (`SLOT_SEGMENTS = 11`, `0o600`, `OREAD|OWRITE`): `R9SEGS01` (`MigSegmentsLayout`).
- `/proc/<pid>/snap` (`SLOT_SNAP = 6`, `0o600`, `OREAD|OWRITE`): single-write `<= MAX_SNAP_BYTES` (`1_048_552`), supports `PSNAP_WIRE_VERSION` (v2) AND `PSNAP_WIRE_V3` (`R9LOGIN3` principal trailer) with `R9PEXT01` inside `ns_blob`.
- `/proc/<pid>/ctl` (`SLOT_CTL = 4`, `0o640`, `OWRITE`): preserves `pri`, `fixedpri`, `private`, `kill`, `noswap`, `waitstop`, `dirtylog on|off`, `freeze`, `thaw`; adds `commit` and `reap`.

### Guest CLI Contract (Locked Across P1C, P1D, P2C)
- Existing `migd --send-v3` / `--receive-v3` (`migd/src/live.rs` for `migsum` / `is5-migrate.expect`) MUST remain intact.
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
4. **Lock ordering:** Never hold `PROC_TABLE` across `pagealloc`, TLB shootdown IPIs, or `close_chan`; never hold `FdGroup`, `Pgrp`, or `EnvGroup` across blocking ops, `ChunkReserve` allocation, or `close_chan`.
5. **1:1 `UNSAFE-AUDIT.md` lockstep:** P1A/P1B/P2A/P2B report every new `unsafe` block (`file:line` + invariant) in their summary; P3 reconciles `UNSAFE-AUDIT.md` in one conflict-free pass.
6. **Commit discipline:** `RED -> Implement -> 2x GREEN`; **NEVER** add AI/Claude attribution trailers (`Co-Authored-By`, etc.) to commits.
