# Phase 18 Resume State — Post-Retirement Codebase Audit & Comment Cleanup (2026-12-14)

- **Phase Directory:** `.planning/phases/18-post-retirement-audit-dead-code-and-comment-cleanup/`
- **Plan Index:** [`18-PLAN-INDEX.md`](./18-PLAN-INDEX.md)
- **Source Antigravity Session:** `1286316f-b45c-4d42-bab3-85626dfacac9`
- **Wave 2B (`18-02b`) Status:** **COMPLETE & MERGED** — all 5 branches merged in Tier 3 → Tier 4 order (`W2-T3A` 10 commits, `W2-T3B` 8 commits, `W2-T4A` 10 commits, `W2-T4B` 6 commits, `W2-T4C` 7 commits) plus 4 coordinator integration fixes (`r9-rbac` `allowed_groups64_ceiling` / `PRIN_FLAG_HAS_DROP_ROLES`, `perm-suites` 4 KiB page pad, `factotumtest` `AuthInfo::cap.clone()`). All 5 Antigravity worktrees pruned.
- **Wave 2B Coordinator Gate (PASS):** `cargo xtask check`, `cargo xtask clippy`, `cargo xtask test`, `audit_licenses.py` (499/499, 0 copyleft), `tools/retire-check --strict` (5/5 PASS), `tools/perm-suites` (14/14), `tools/r9term` (92/92), `tools/r9-waybridge` (48/48), and live `nix run .#boot-r9-smoke` (58/58 PASS).
- **Collected False-Comment Logs for Wave 4:** `scratch/false_comments_{t1a,t1b,t1c,t2a,t2b,t2c,t3a,t3b,t4a,t4b,t4c}.md` (all 11 Wave 2 slices!).
- **Next Move:** Launch **Wave 3 (`18-03`)** — 4 parallel dead-code & retired-scaffolding pruning slices (`W3-A..D`) using `scratch/w3_{a,b,c,d}_deadcode.md`.

---

## Wave Status Summary

| Wave | Status | Notes |
| :--- | :--- | :--- |
| **Wave 1** (`W1-A`, `W1-B`, `W1-C`) | **COMPLETE** | Baseline green (`w1a_baseline.md`, `w1b_gates.md`); static hitlists generated. |
| **Wave 2A** (`W2-T1A..C`, `W2-T2A..C`) | **COMPLETE & MERGED** | All 6 kernel subagents merged on `main` (`4dc59c5f`..`e2940a80`, 45 commits). |
| **Wave 2B** (`W2-T3A..B`, `W2-T4A..C`) | **COMPLETE & MERGED** | All 5 branches merged in Tier 3 → Tier 4 order (41 commits + 4 integration fixes); Coordinator Gate 100% PASS; worktrees pruned. |
| **Wave 3** (`W3-A..D`) | **NOT STARTED** | Dead-code hitlists already prepared in `scratch/w3_{a,b,c,d}_deadcode.md`. |
| **Wave 4** (`W4-A..F`) | **NOT STARTED** | 8 `scratch/false_comments_*.md` files already collected from Wave 2A/2B. |
| **Wave 5** (`W5-A`, `W5-B`) | **NOT STARTED** | Waits on Wave 4 merge + full `cargo xtask clippy && cargo xtask test`. |

---

## Completed & Merged on `main` (Wave 2A — `4dc59c5f`..`e2940a80`)

- **W2-T1A (`aarch64`):** 10 commits (`4dc59c5f`..`eeef2df0`) — BulkPage perm faults, semrelease/uptr overflow, leaked `Chan` refs, atomic `Pgrp` claim, `sharedseg` ring refcount, L3→2M BBM, attached-page unwind, PSCI clobbers, GIC SGI affinity, `GPU_EVENT_REGS` lock rank. False comments: `scratch/false_comments_t1a.md`.
- **W2-T1B (`x86_64`):** 5 commits (`bd13100b`..`1e1bdb64`) — user return selectors/SWAPGS, BulkPage/RO livelock, `pml4_map_user` OOM rollback, `rfork`/`exec`/`brk` shootdown & swap bugs, `semrelease`/syscall `Chan` leaks. False comments: `scratch/false_comments_t1b.md`.
- **W2-T1C (`ds` + `crypto` + `port` unsafe/VM/swap):** 7 commits (`44954f7a`..`25a404de`) — `aead_pager` drain/seqlock & `setops` SIMD ordering, `tpht` seqlock wrap + CAS, `crypto` Noise poison/zeroize/CRL validation, `allocator`/`bitmapalloc`/`framestore` bounds, `pagecache` pins + `pager_bridge` rollback, `swapindex`/`pageout` atomicity & Dekker fixes. False comments: `scratch/false_comments_t1c.md`.
- **W2-T2A (`port` VFS/IPC/lifecycle):** 8 commits (`aa3655b9`..`3df06edc`) + cross-cut `e2940a80` — `devdup`, `devsrv`, `devproc`, `devssl`, `namec` mount-snapshot refs, `exportfs`, `attach`, `elf`/`paqfs`/`fid`/`proc_mig`, plus `ring`/`virtioport` `Chan::dup` refcounting and `MREPL`/bind cleanup. False comments: `scratch/false_comments_t2a.md`.
- **W2-T2B (`port` net/9P/mesh):** 7 commits (`d8959718`..`2e4f8d1e`) — `legacy_9p`, `LeaseCache`, Roaring lease membership, `devmnt` lane attribution, plain handshake/sealed reads, `mesh` RootVfs/MappedRing, `devip` `AcceptPool` teardown & announce/connect rollback. False comments: `scratch/false_comments_t2b.md`.
- **W2-T2C (`port` devices):** 7 commits (`3544484a`..`5aa96269`) — `devdraw`, `image`, `devgpu`, `devaudio`/`devvirtioport`, `devvm`, `devsd`/`tod`, `fdt`/`virtio`. False comments: `scratch/false_comments_t2c.md`.

---

## Wave 2B Exact Worktree State (Unmerged — Cut Short Here)

All 5 branches are branched off `e2940a80` under `/Users/neilskinner/.gemini/antigravity/worktrees/1286316f-b45c-4d42-bab3-85626dfacac9/`:

### 1. `W2-T3A` — Security Daemons & RBAC (**PARTIAL — Cut Short Mid-`factotum`**)
- **Branch / Worktree:** `subagent-Security-Daemons---RBAC-Auditor-self-4623c422`
  Path: `/Users/neilskinner/.gemini/antigravity/worktrees/1286316f-b45c-4d42-bab3-85626dfacac9/subagent-Security-Daemons---RBAC-Auditor-self-4623c422`
- **Committed (3 commits):**
  - `253070d9` `fix(r9-rbac): close scope walk/attach normalization bypasses and principal ceiling/UID bugs`
  - `77de3adf` `fix(r9-roads): enforce cert KID, serial, flags, version classification, and claim ceiling`
  - `0f490104` `fix(domctl): harden stateless epoch bumps, scope normalization, and invite validation`
- **Uncommitted in Worktree (also backed up at `scratch/t3a_factotum.patch`):**
  - `sys/src/libstd_r9/examples/factotum/src/{keyring.rs,lib.rs,wire.rs,proto/{mesh_beacon.rs,noise_ik.rs,p9sk1.rs}}`
  - `tools/perm-suites/Cargo.lock`
  - *Action needed:* Run `factotum` + `perm-suites` tests, review/finalize, and commit atomically.
- **Not Yet Audited in `W2-T3A`:**
  - `sys/src/libstd_r9/examples/{enrollsrv,cpusrv,migd,migctl,beacon,discover}`

### 2. `W2-T3B` — Storage, Venus & Mail (**PARTIAL — Cut Short After `fossil`**)
- **Branch / Worktree:** `subagent-Storage--Venus---Mail-Auditor-self-75916c54`
  Path: `/Users/neilskinner/.gemini/antigravity/worktrees/1286316f-b45c-4d42-bab3-85626dfacac9/subagent-Storage--Venus---Mail-Auditor-self-75916c54`
- **Committed (1 commit, clean tree):**
  - `c67df94b` `fix(fossil): enforce open-handle RBAC revalidation, tree bounds, and atomic root rollback`
- **Not Yet Audited in `W2-T3B`:**
  - `venti/`
  - `sys/src/lib/r9-venus`
  - `sys/src/libstd_r9/examples/{fossilsrv,ventisrv,roadssrv,upas,upas-tools}`

### 3. `W2-T4A` — Shell, Boot & Std Overlay (**5 Commits Ready, Clean Tree**)
- **Branch / Worktree:** `subagent-Shell--Boot---Std-Overlay-Auditor-self-d9abe21d`
  Path: `/Users/neilskinner/.gemini/antigravity/worktrees/1286316f-b45c-4d42-bab3-85626dfacac9/subagent-Shell--Boot---Std-Overlay-Auditor-self-d9abe21d`
- **Committed (5 commits):**
  - `96217b93` `fix(init): single-pass Plan 9 unquoting and literal env expansion in newns`
  - `d825acd0` `fix(rc): reject >>[fd=...] / <<[fd=...] and overflowing fd numbers in lexer`
  - `716b7323` `fix(rc): route builtin/diagnostic writes through mapfd and preserve nested heredoc handles`
  - `0a20d222` `fix(ramfs): enforce wstat length bounds, dir create mode, and opened-fid checks`
  - `c55ec0c8` `fix(paqfs): bound corrupt directory graphs, reject malformed entries, and require open fids`
- *Action needed:* Spot-check whether `boot`, `mount`, `bind`, `r9-9p`, `cmdlib`, and `libstd_r9/overlay` need any remaining fixes; otherwise ready to merge after Tier 3.

### 4. `W2-T4B` — Userland CLI Suites (**COMPLETE — 6 Commits Ready, Clean Tree**)
- **Branch / Worktree:** `subagent-Userland-CLI-Suites-Auditor-self-f475c11b`
  Path: `/Users/neilskinner/.gemini/antigravity/worktrees/1286316f-b45c-4d42-bab3-85626dfacac9/subagent-Userland-CLI-Suites-Auditor-self-f475c11b`
- **Committed (6 commits) + `scratch/false_comments_t4b.md`:**
  - `e0fe9ada` `fix(archivetools): validate extraction paths and symlink targets, prevent header panics`
  - `1f9e16cd` `fix(devtools): prevent path traversal during ar archive extraction`
  - `95350bbf` `fix(fstools): prevent ext2 inode 0 panic, ISO9660 short NM panic, and GPT overflow`
  - `648e2fa0` `fix(nettools): prevent HTTP chunk size overflow panic and parse big-endian pcap frames`
  - `22a5465e` `fix(coreutils): prevent BigDec::pow overflow panic, awk empty pattern infinite loop, and pass stdin to bsplit`
  - `1dd9c0bd` `fix(wc): avoid panicking on non-UTF-8 command line arguments`

### 5. `W2-T4C` — Desktop/GUI & Host Tools (**COMPLETE — 7 Commits Ready, Clean Tree**)
- **Branch / Worktree:** `subagent-Desktop--GUI---Host-Tools-Auditor-self-6180cb1a`
  Path: `/Users/neilskinner/.gemini/antigravity/worktrees/1286316f-b45c-4d42-bab3-85626dfacac9/subagent-Desktop--GUI---Host-Tools-Auditor-self-6180cb1a`
- **Committed (7 commits) + `scratch/false_comments_t4c.md`:**
  - `e7769a5b` `fix(r9-waybridge): bound socket path to platform sun_path limit with /tmp fallback` *(fixes W1-A Darwin failure)*
  - `f26fabec` `fix(licenses): sync THIRD_PARTY_LICENSES.md with workspace Cargo.lock inventory` *(fixes W1-A `audit_licenses.py` failure)*
  - `7fb39318` `fix(r9term): harden compound parsing, devdraw image bounds, and JNI surface checks`
  - `5e7a9c1d` `fix(r9-draw): guard frame line lookup and charofpt y-coordinate underflow`
  - `25a6d772` `fix(rio): clamp content and titlebar rects within window on zero/tiny sizes`
  - `fba15a7e` `fix(sam): prevent panics on non-utf8 gap buffer slices and regex advance`
  - `8e925622` `fix(r9sl): eliminate unwraps in virtio blk, gpu, and vm_dev register decoding`

---

## Exact Resume Sequence

1. **Finish & Merge Wave 2B (in Tier 3 → Tier 4 order):**
   - Finish `W2-T3A`: verify & commit the uncommitted `factotum` fix in `subagent-Security-Daemons---RBAC-Auditor-self-4623c422` (or from `scratch/t3a_factotum.patch`), then audit remaining crates (`enrollsrv`, `cpusrv`, `migd`, `migctl`, `beacon`, `discover`).
   - Finish `W2-T3B`: audit remaining crates (`venti`, `r9-venus`, `fossilsrv`, `ventisrv`, `roadssrv`, `upas`, `upas-tools`) on top of `c67df94b`.
   - Spot-check `W2-T4A` remaining crates (`boot`, `mount`, `bind`, `r9-9p`, `cmdlib`, `libstd_r9/overlay`).
   - Merge branches to `main` in strict blast-radius order: `W2-T3A` → `W2-T3B` → `W2-T4A` → `W2-T4B` → `W2-T4C`.
   - Run **Wave 2B Coordinator Gate:** `cargo xtask check && cargo xtask clippy && cargo xtask test`, `audit_licenses.py`, `tools/retire-check --strict`, standalone `sys/src/lib/*` & `tools/*` tests, and `nix run .#boot-r9-smoke`.
   - Prune the 5 Antigravity subagent worktrees once merged.
2. **Execute Wave 3 (`W3-A..D` in parallel):** Prune dead code & retired scaffolding using `scratch/w3_{a,b,c,d}_deadcode.md`, merge, run coordinator gate.
3. **Execute Wave 4 (`W4-A..F` in parallel):** Strictly comment-only audit using `scratch/false_comments_*.md` (verifying `git diff` touches only comments), merge, run coordinator gate.
4. **Execute Wave 5 (`W5-A`, `W5-B` in parallel):** Reconcile `UNSAFE-AUDIT.md` + `HowItWorks.md`, sync `README.md` + `.planning/WINDOWS.md`, and run `graphify update .`.
