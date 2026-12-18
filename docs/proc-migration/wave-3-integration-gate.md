# Wave 3 (`P3`): Integration Merge, `UNSAFE-AUDIT.md` Lockstep & Live `2x GREEN` Gate

* **Worktree / Branch:** `../wt-mig-int` / `mig-integration` (branched from merged Wave 0)
* **Depends On:** `P1C` (`mig-migd`), `P1D` (`mig-migwork`), `P2A` (`mig-a64`), `P2B` (`mig-x64`), `P2C` (`mig-gates`)
* **Parallelism:** Serial final integration & verification gate.

## Hard Rules
- Preserve `#![forbid(unsafe_code)]` in `port/`, `ds/`, `crypto/`, `migd/`, `migctl/`, `migwork/`.
- ZERO new syscalls.
- NEVER weaken assertions in `gates/mig/mig_orchestrator.py`, `migwork`, `migd/tests/vfs.rs` (`MAX_SNAP_BYTES`), or `gates/mesh/is5-migrate.expect` — fix root causes!
- Every `unsafe` block added in `aarch64/` and `x86_64/` MUST match `UNSAFE-AUDIT.md` 1:1 (file, line, invariant).
- NEVER add AI/Claude attribution lines to commit messages.

---

## Step 1: Merge All Five Parallel Branches
From `mig-base` (merged Wave 0), create `mig-integration` and merge cleanly:
1. `mig-a64`
2. `mig-x64`
3. `mig-migd`
4. `mig-migwork`
5. `mig-gates`

Verify `git diff --stat mig-base` has zero conflict markers and only expected files.

## Step 2: Reconcile `UNSAFE-AUDIT.md`
Inspect `git diff mig-base -- aarch64/ x86_64/` for every new `unsafe` block and update `UNSAFE-AUDIT.md` with exact 1:1 file/line/invariant rows.

## Step 3: Static & Host Verification (`2x GREEN`)
```sh
cargo xtask check
cargo xtask clippy
cargo xtask test
cargo xtask test
cargo xtask test-user
cargo xtask test-user
```
Verify all existing tests remain green (including `port/tests/proc_snap_wire_v2_test.rs`, `port/src/principal_tests.rs`, `port/tests/devproc_notepg_test.rs`, `port/tests/pgrp_table_test.rs`, `port/tests/fdgrp_growth_test.rs`, and `migd/tests/vfs.rs`).

## Step 4: Live Two-Guest QEMU Verification (`2x GREEN`)
Run TWICE consecutively:
```sh
nix develop -c gates/mig/mig-two-vm-a64.sh
nix develop -c gates/mig/mig-two-vm-a64.sh
```
Both runs MUST print `MIG-TWO-VM PASS` with ALL 5 live scenarios green:
1. `migwork compute` (heap + stack + FPU/SIMD hash continuous across Node A -> Node B)
2. `migwork threads` (`RFMEM | RFSTACK` + per-thread `Tos` TLS + target `cyclefreq` monotonicity)
3. `migwork nsfd` (`Pgrp` bind/mount + `EnvGroup` + `cwd` + intra-group `Pipe` buffered bytes + seeked FD)
4. Rollback fault-injection (`--fail-before-commit`: source survives & passes, Node B leaks 0 PIDs/frames)
5. Security fail-closed (`private+noswap` + corrupt `R9PSNAP1` refusal)

Also confirm the existing IS-5 register-only migration regression remains unbroken (`migd --send-v3/--receive-v3` compiles & `gates/mesh/is4-live-a64.sh` if venue supports it).

If a live QEMU failure occurs:
- Inspect `target/gates/mig-two-vm-a64/run-*/node-{a,b}-serial.log` and guest `migd` logs.
- Write a targeted host regression test first, fix cleanly, re-run `cargo xtask check && cargo xtask test`, and re-run `gates/mig/mig-two-vm-a64.sh` twice consecutively until `2x GREEN`.

## Step 5: Cleanup & Final Report
Verify `git status` is clean (no stray `Cargo.lock` modifications, no orphaned QEMU children) and report:
- Merged commit hashes per track
- `cargo xtask check` / `clippy` / `test` (×2) / `test-user` (×2) verdicts
- Both consecutive `mig-two-vm-a64.sh` transcripts (`MIG-TWO-VM PASS` ×2)
- `x86_64` build/clippy status and readiness of `gates/mig/mig-two-vm-x64.sh` for the `x86_64-linux` venue.
