# Phase 18 State — Post-Retirement Codebase Audit, Dead-Code Pruning & Comment Cleanup (CLOSED 2026-12-15)

- **Status:** **COMPLETE & CLOSED** (all 6 plans / 5 waves merged on `main`, `ad074146..79513238`, 116 non-merge commits / 133 total commits; nothing pushed to `origin/main`)
- **Phase Directory:** `.planning/phases/18-post-retirement-audit-dead-code-and-comment-cleanup/`
- **Plan Index:** [`18-PLAN-INDEX.md`](./18-PLAN-INDEX.md)
- **Closing Summary:** [`18-SUMMARY.md`](./18-SUMMARY.md)
- **Source Antigravity Session:** `1286316f-b45c-4d42-bab3-85626dfacac9`
- **Final Code/Doc Merge Commit:** `79513238` (`merge: land Phase 18 Wave 5 W5-B README and issue ledger sync`)
- **Knowledge Graph:** `graphify-out/` rebuilt at `79513238` (`63,369` nodes · `136,706` edges · `2,273` communities; gitignored)
- **Worktrees:** Zero Phase 18 subagent worktrees or branches remain.

---

## Wave Status Summary

| Plan / Wave | Status | Merge Range / Notes |
| :--- | :--- | :--- |
| **`18-01` Wave 1** (`W1-A`, `W1-B`, `W1-C`) | **COMPLETE** | Baseline green (`w1a_baseline.md`, `w1b_gates.md`); Miri 1,280 runs; live `boot-r9-smoke` 58/58; static hitlists generated. |
| **`18-02a` Wave 2A** (`W2-T1A..C`, `W2-T2A..C`) | **COMPLETE & MERGED** | All 6 kernel subagents merged on `main` (`4dc59c5f`..`e2940a80`, 45 commits). |
| **`18-02b` Wave 2B** (`W2-T3A..B`, `W2-T4A..C`) | **COMPLETE & MERGED** | All 5 branches merged in Tier 3 → Tier 4 order (41 commits + 4 cross-crate fixes through `028d9031`); full Coordinator Gate + live `boot-r9-smoke` PASS; Antigravity worktrees pruned. |
| **`18-03` Wave 3** (`W3-A..D`) | **COMPLETE & MERGED** | 12 dead-code/warning pruning commits across 4 merges (`9e11bb63` `W3-A`, `af0af0f0` `W3-B`, `10bca2f1` `W3-C`, `4b82766c` `W3-D`). |
| **`18-04` Wave 4** (`W4-A..F`) | **COMPLETE & MERGED** | 6 strictly comment-only merges (`568b3e24` `W4-A`, `1f28c981` `W4-B`, `ad5f4dac` `W4-C`, `a84dc35f` `W4-D`, `7b72e00a` `W4-E`, `de29ffc2` `W4-F`) + 2 doc fixes (`cc016297`, `34ec05da`); `check`, `clippy`, `test` (3,187 passes, 6 ignored) and ARM64 QEMU smoke green at `34ec05da`. |
| **`18-05` Wave 5** (`W5-A`, `W5-B`) | **COMPLETE & MERGED** | `b93215a7` (`W5-A`: `UNSAFE-AUDIT.md` + `HowItWorks.md`), `79513238` (`W5-B`: `README.md` + `.planning/WINDOWS.md`), and `graphify update .` at `79513238`. |

---

## Completed & Merged Wave Ledger

### Wave 2A — Kernel Core (`4dc59c5f`..`e2940a80`, 45 commits)
- **W2-T1A (`aarch64`):** 10 commits (`4dc59c5f`..`eeef2df0`) — BulkPage perm faults, semrelease/uptr overflow, leaked `Chan` refs, atomic `Pgrp` claim, `sharedseg` ring refcount, L3→2M BBM, attached-page unwind, PSCI clobbers, GIC SGI affinity, `GPU_EVENT_REGS` lock rank.
- **W2-T1B (`x86_64`):** 5 commits (`bd13100b`..`1e1bdb64`) — user return selectors/SWAPGS, BulkPage/RO livelock, `pml4_map_user` OOM rollback, `rfork`/`exec`/`brk` shootdown & swap bugs, `semrelease`/syscall `Chan` leaks.
- **W2-T1C (`ds` + `crypto` + `port` unsafe/VM/swap):** 7 commits (`44954f7a`..`25a404de`) — `aead_pager` drain/seqlock & `setops` SIMD ordering, `tpht` seqlock wrap + CAS, `crypto` Noise poison/zeroize/CRL validation, `allocator`/`bitmapalloc`/`framestore` bounds, `pagecache` pins + `pager_bridge` rollback, `swapindex`/`pageout` atomicity & Dekker fixes.
- **W2-T2A (`port` VFS/IPC/lifecycle):** 8 commits (`aa3655b9`..`3df06edc`) + cross-cut `e2940a80` — `devdup`, `devsrv`, `devproc`, `devssl`, `namec` mount-snapshot refs, `exportfs`, `attach`, `elf`/`paqfs`/`fid`/`proc_mig`, plus `ring`/`virtioport` `Chan::dup` refcounting and `MREPL`/bind cleanup.
- **W2-T2B (`port` net/9P/mesh):** 7 commits (`d8959718`..`2e4f8d1e`) — `legacy_9p`, `LeaseCache`, Roaring lease membership, `devmnt` lane attribution, plain handshake/sealed reads, `mesh` RootVfs/MappedRing, `devip` `AcceptPool` teardown & announce/connect rollback.
- **W2-T2C (`port` devices):** 7 commits (`3544484a`..`5aa96269`) — `devdraw`, `image`, `devgpu`, `devaudio`/`devvirtioport`, `devvm`, `devsd`/`tod`, `fdt`/`virtio`.

### Wave 2B — Daemons, Storage, Libs, Userland & Host Tools (`1af652e9`, 41 + 4 commits)
- **W2-T3A (10 commits):** `r9-rbac`, `r9-roads`, `domctl`, `factotum`, `enrollsrv`, `cpusrv`, `migd`, `migctl`, `beacon`, `discover`.
- **W2-T3B (8 commits):** `fossil`, `venti`, `r9-venus`, `fossilsrv`, `ventisrv`, `roadssrv`, `upas`, `upas-tools`.
- **W2-T4A (10 commits):** `init`, `rc` (×2), `ramfs`, `paqfs`, `r9-9p`, `cmdlib`, `boot`, `libstd_r9/overlay` (×2).
- **W2-T4B (6 commits):** `archivetools`, `devtools`, `fstools`, `nettools`, `coreutils`, `wc`.
- **W2-T4C (7 commits):** `r9-waybridge`, `THIRD_PARTY_LICENSES.md`, `r9term`, `r9-draw`, `rio`, `sam`, `r9sl`.
- **Coordinator Integration Fixes (4 commits):** `0d34e1bd` & `a402ee4c` (`r9-rbac`), `eb280a09` (`perm-suites`), `028d9031` (`factotumtest`).

### Wave 3 — Dead-Code & Retired-Scaffolding Pruning (`9e11bb63`..`4b82766c`, 12 commits)
- **W3-A (`9e11bb63`):** `48546a2b`, `8bde1b9c`, `c8146ebc`, `6c33aa57` — cleared live `aarch64`/`x86_64` `dead_code` & unused-import warnings and pruned retired `spl`/port-IO helpers and stale allowances (40 files).
- **W3-B (`af0af0f0`):** `d2c0d1c0`, `9aebfc68`, `3905b9c8` — removed dead `ds::slab::SEQ_INC` + duplicated forbid attribute, pruned dead `port` lib items/allows, and cleared `port` test target warnings (36 files).
- **W3-C (`10bca2f1`):** `cd41afe4`, `52a0caee`, `673b56ba` — removed unused `venti` `ArenaId` import, deleted dead scratch shims/helpers in userland examples, and dropped no-op `#[allow(dead_code)]` attributes (13 files).
- **W3-D (`4b82766c`):** `fcec1b10`, `af2ce498` — dropped unread `xtask` pcap classifier fields and dead `mig-verify` / `r9-waybridge` helpers (3 files).

### Wave 4 — Strictly Comment-Only Audit (`568b3e24`..`34ec05da`, 8 commits / 6 merges)
- **W4-A (`568b3e24`, `85e467a0`):** `aarch64` + `x86_64` paging, stack ownership & IRQ safety comments (72 files, `-4,169 / +1,512`).
- **W4-B (`1f28c981`, `e0441f8d`):** `port` core & `ds` lock, paging, VFS & wire comments (65 files, `-1,840 / +698`).
- **W4-C (`ad5f4dac`, `df5cdba6`):** `port` network, mesh & device wire/DMA contracts (38 files, `-1,859 / +728`).
- **W4-D (`a84dc35f`, `2c68f796`):** `crypto`, `fossil`, `venti` & `sys/src/lib/*` invariants (66 files, `-852 / +378`).
- **W4-E (`7b72e00a`, `27cf6b3b`):** `sys/src/libstd_r9/*` & `sys/src/cmd/*` contracts & diary trimming (115 files, `-870 / +447`).
- **W4-F (`de29ffc2`, `55eeb182`):** `xtask`, `tools/*`, `nix/` & root `Cargo.toml` post-retirement refresh (75 files, `-3,717 / +719`).
- **Doc-lint follow-ups:** `cc016297` (`ds`: restored Funnel Hashing restriction), `34ec05da` (kernel rustdoc list formatting).

### Wave 5 — Truth-Source Doc & Knowledge-Graph Sync (`b93215a7`, `79513238`)
- **W5-A (`b93215a7`, `c779e400`):** Reconciled `UNSAFE-AUDIT.md` at `34ec05da` (1,190 tracked Rust files, 125 paths with sites, 1,332 sites, 1,468 `unsafe` keywords; 875 sites across the 7 workspace lint opt-ins) and updated `HowItWorks.md` for native boot & runtime paths.
- **W5-B (`79513238`, `4b467918`, `6ff9d7bb`):** Synced post-retirement `README.md`, reconciled `.planning/WINDOWS.md` (20 fixed, 3 waived, 6 open), and rebuilt `graphify-out/` at `79513238`.

---

## Deferred Follow-Ups Recorded in `.planning/WINDOWS.md`

Three non-blocking items surfaced during Wave 4 static review are tracked as open in `.planning/WINDOWS.md` (not altered during the comment-only pass):
- **#27** (`x86_64/src/kstack.rs:204`): **FIXED** in `a0082d1d` (relaxed `live::init` assert to `2 MiB`, `host::layout` alignment to `PAGE_SIZE_4K`, updated `kstack.rs` & `proc.rs:6355` tests for `KSTACK_PAGES = 12`).
- **#28** (`sys/src/libstd_r9/examples/upas-tools/src/imap.rs:808`): **FIXED** in `8c748a77` (`ImapServer::search` resolves and intersects UID sequence sets via `resolve_set(set, true)`).
- **#29** (`sys/src/libstd_r9/examples/discover/src/lib.rs:1100`): **FIXED** in `38c8720b` (reworded to `"the R9CR CRL payload reloads"`).
