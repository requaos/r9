# Wave 1/2 (`P2C`): Live Two-Guest QEMU Verification Harness (`gates/mig/`)

* **Worktree / Branch:** `../wt-mig-gates` / `mig-gates` (branched from merged Wave 0)
* **Exclusive Scope:** `gates/mig/{mig-two-vm-a64.sh,mig-two-vm-x64.sh,mig_orchestrator.py,README.md}`
* **Parallelism:** Runs 100% in parallel with `P1A`, `P1B`, `P1C`, `P1D`, `P2A`, `P2B`.

## Hard Rules
- Edit ONLY files under `gates/mig/`. Do NOT edit kernel or Rust userland files.
- Preserve `mig-two-vm-a64.sh`'s `LOCK_BACKUP` / `restore_locks` and `pkill` cleanup traps!
- Keep QEMU UNIX socket paths inside short `/tmp/r9mig-*` (macOS 104-byte socket cap!).
- NEVER add AI/Claude attribution lines to commit messages.

## Read First (Context Budget: ~25k Tokens)
1. `gates/mig/README.md`
2. `gates/mig/mig-two-vm-a64.sh`
3. `gates/mig/mig_orchestrator.py`
4. `gates/mig/dev-vport-rustc.sh`

## Locked CLI Contract (Matches `P1C` & `P1D`)
- Node B server: `/<bin>/migd --serve --live --listen 0.0.0.0:564`
- Node A migrator: `/<bin>/migd --migrate <pid> --to 169.254.9.2:564 [--fail-before-commit]`
  - Success stdout contains `MIGRATED src_pid=<pid> dst_pid=<dst_pid>`
  - `--fail-before-commit` exits non-zero with `ROLLBACK-INJECTED` on stderr
- Workloads:
  - `/<bin>/migwork compute --ticks 40 --delay-ms 150 --out /tmp/work.log` -> `TICK <n> HASH <hex>`, finishes `MIGWORK-COMPUTE-PASS`
  - `/<bin>/migwork threads --ticks 30 --delay-ms 150` -> `THREADS-TICK <n>`, finishes `MIGWORK-THREADS-PASS`
  - `/<bin>/migwork nsfd --ticks 30 --delay-ms 150 --work-dir /tmp/migwork-ns` -> `NSFD-READY`, finishes `MIGWORK-NSFD-PASS`

---

## Tasks
1. Update `gates/mig/mig-two-vm-a64.sh`:
   - Add `migwork` to the built & staged guest program list (`r9-cc migd migctl r9-rebuild rhello migwork`).
2. Update `gates/mig/mig_orchestrator.py`:
   - Parameterize `--arch {aarch64,x86_64}` (switching `/arm64/bin` vs `/amd64/bin`, QEMU binary, machine/CPU, `PONG <arch>`).
   - Keep existing checks (ping, L2 ICMP, `private+noswap` refusal, `r9-rebuild check`, `migctl status`).
   - Start live `migd --serve --live --listen 0.0.0.0:564` on Node B and confirm liveness.
   - Add **5 live migration verification checks**:
     1. `check_live_compute_migration`: start `migwork compute` on Node A, wait for `TICK 3`, run `migd --migrate <pid> --to <node_b_ip>:564`, verify `<pid>` gone from Node A `/proc`, `<dst_pid>` alive on Node B `/proc`, and Node B completes with `MIGWORK-COMPUTE-PASS` with strictly monotonic `TICK`s.
     2. `check_live_threads_migration`: start `migwork threads` on Node A, wait for `THREADS-TICK 2`, migrate to Node B, verify `MIGWORK-THREADS-PASS` on Node B.
     3. `check_live_nsfd_migration`: start `migwork nsfd` on Node A, wait for `NSFD-READY`, migrate to Node B, verify `MIGWORK-NSFD-PASS` on Node B.
     4. `check_live_rollback`: record Node B `/proc` PID count, start `migwork compute` on Node A, run `migd --migrate <pid> --to <node_b_ip>:564 --fail-before-commit`, assert non-zero exit + `ROLLBACK-INJECTED`, assert Node A source process finishes with `MIGWORK-COMPUTE-PASS`, and assert Node B `/proc` PID count returns to baseline (0 leaked containers!).
     5. `check_security_fail_closed`: retain `private+noswap` refusal + open `/proc/migclone` on Node B, write corrupt/truncated `R9PSNAP1` to `/proc/<cid>/snap` asserting error, write `reap` to `/proc/<cid>/ctl`, and assert 0 leaked PIDs.
3. Add symmetric `gates/mig/mig-two-vm-x64.sh` mirroring `mig-two-vm-a64.sh` for `q35` (`x86_64`), and update `gates/mig/README.md`.

---

## Verification
```sh
python3 -m py_compile gates/mig/mig_orchestrator.py
bash -n gates/mig/mig-two-vm-a64.sh
bash -n gates/mig/mig-two-vm-x64.sh
```
Commit cleanly on `mig-gates`.
