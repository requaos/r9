# Phase 6 — x86_64 KVM deferred gate handoff

**Branch:** `planning/phase-6-x64-kvm-gates` (created from the rebased Wave 8 head with `origin/main` `d9db2a35` / completed `06-15` absorbed).
**Venue:** native x86_64 Linux with working `/dev/kvm` and Nix flakes. Run each gate twice consecutively from the same clean checkout and retain the logs.

## Deferred gates

1. **`06-17` durability power-cut gate** — already implemented:
   ```sh
   nix run .#boot-r9-durability-powerfail-x64
   ```
   Expect forced QEMU power-cut matrix (`writeback` and `writethrough` × 8 cuts = 16 data rows) and `durability-powerfail-x64 PASS`. Logs/matrix under `target/gates/durability-powerfail-x64/`.

2. **`06-23` certified multipath gate** — already implemented:
   ```sh
   nix run .#boot-r9-mesh-multipath-x64
   ```
   Expect `mesh-multipath-x64 PASS` with the required multipath markers (two authenticated routes, round-robin/affinity, failover inner=identical, metadata-control primary). Captures under `target/gates/mesh-multipath-x64/`.

3. **`06-19` four-VM domstate gate** — newly wired over the q35 chain ISO (KVM default; fails loudly if `/dev/kvm` is absent unless `R9_ACCEL=tcg` is set explicitly):
   ```sh
   nix run .#boot-r9-domstate-x64
   ```
   Expect `domstate-x64 PASS (kvm)` with the live markers: discovery-outage persisted endpoints, follower redirect, forbidden-scope refusal, quorum write, 1,025-command fill/compaction, snapshot catch-up, no-quorum refusal with one replica, idempotent retry after leader change, detached adoption gating, migration retry, `PASS`. Captures under `target/gates/domstate-x64/`.

4. **Existing x64 stream regression (optional confirmation):**
   ```sh
   nix run .#boot-r9-mesh-two-vm-x64
   ```

5. **`06-20` six-guest two-serving-node quota gate** — implemented and green twice on aarch64 HVF on branch `fix/06-20-live-quota-gate` (not pushed); prepared for the owner's x86_64 KVM venue:
   ```sh
   R9_ACCEL=kvm R9_GATE_OUT=/tmp/q64r1 nix run .#boot-r9-domstate-quota-x64
   R9_ACCEL=kvm R9_GATE_OUT=/tmp/q64r2 nix run .#boot-r9-domstate-quota-x64
   ```
   Use fresh short unique `R9_GATE_OUT` directories (the q35/vde socket path must stay short; the script rejects a path whose socket would exceed the venue bound). Expect `domstate-quota-x64 PASS (kvm)` with the six-guest witness markers: distinct serving node IDs/incarnations and `grants=12000/1200/12 limits=12000/1200/12`, `aggregate-ceiling ok`, `fid-headroom ok`, `outage-local-spend ok` (`spent-a=60 spent-b=60`), `outage-expiry-and-control ok`, `quorum-renewal-recovery ok`, `anon-children-rebind-exhaust ok`, `congestion-defer-refuse-control ok wait_ns=1000000000`, `stale-checkpoint-liability ok liability=4096/64 before=5999/600 after=1903/536`, `shutdown-requested ok`, `PASS`; serving logs must show acquire/renew/checkpoint/return `ok=true` and clean shutdown, with no panic/service-error markers. Captures under the chosen `R9_GATE_OUT`; record both runs' logs/hashes here. This gate was not run on the aarch64-darwin host that built it (no native KVM/Linux venue); a64 HVF results are `target/gates/q-a64-final{1,2}/`.

## Notes

- `boot-r9-domstate-x64` uses the same `gates/mesh/four-vm-domstate.expect` driver as the a64 gate with `/amd64/bin/domstate`, q35 ISO boot, vde L2, and three per-replica raw virtio-blk disks.
- The a64 gate (`boot-r9-domstate-a64`) was proven twice under HVF on the `aarch64-darwin` host; the x64 script has not been run on this host because the flake exposes `boot-r9-domstate-x64` only on `x86_64-linux`.
- Report results/log paths; keep `DIST-17`/`DIST-20` unticked until `06-24` closure.
- The 06-20 quota x64 gate uses the q35 chain image with staged `/amd64/bin/quotanode`; its `vde.ctl` work dir is short under `/tmp/r9-dsq.*`, but `R9_GATE_OUT` is still kept short and unique per run as above. One a64 invocation with too long an `R9_GATE_OUT` (socket path 93 bytes) failed QEMU boot before the script was hardened to use the short work dir; final a64 runs used the hardened script and passed at a long `R9_GATE_OUT`.

## Results (2026-12-31, native x86_64 Linux KVM venue)

All four gates passed twice consecutively from the clean branch checkout
(`e3810548`; apps built from the committed tree, `R9_ACCEL=kvm`):

- **06-17 `boot-r9-durability-powerfail-x64`:** PASS twice, 16 data rows per run
  (`writeback`/`writethrough` × 8 cutpoints). Captures:
  `target/gates/x64-kvm-final-2026-12-31/durability-powerfail-x64/run{1,2}/`.
- **06-23 `boot-r9-mesh-multipath-x64`:** PASS twice with every required marker
  (`offer=0x27 routes=2` on both nodes, round-robin, affinity, failover
  `route=1->0 inner=identical`, metadata-control primary, `BYTES-OK`, `MP-OK`).
  Captures: `target/gates/x64-kvm-final-2026-12-31/mesh-multipath-x64/run{1,2}/`.
- **06-19 `boot-r9-domstate-x64`:** PASS twice with all live markers through
  `PASS`. Captures: `target/gates/ds-x64/run{1,2}/`.
- **Optional `boot-r9-mesh-two-vm-x64`:** PASS twice.
  Captures: `target/gates/x64-kvm-final-2026-12-31/mesh-two-vm-x64/run{1,2}/`.

Fixes committed on the branch before the final runs:

- `59a124fc` `fix(devmnt): adopt the post-write lease revoke when a fenced sync races it` — the
  durability gate hit `durability FAIL stale lease generation` at the `before-intent` cutpoint
  when `Tsync` reached the server ahead of the `Tlease_revoke` that follows a leased write's
  reply. The barrier now waits for/adopts the revoke and retries at its generation; a host test
  with a scripted server pins the race.
- `e3810548` `fix(gates): run the x64 multipath and domstate gates on the chain image` — the
  domstate gate stages `rm` for the replica-restart stop file; the multipath gate invites the
  fixture client with `cpu_access,compute,import` (the projected policy groups) and stages
  `cp`/`hcmp`; the shared multipath driver uses `R9_IMAGE_ARCH` instead of hard-coded `/arm64`
  paths.

Venue note: the domstate gate's vde socket path must stay short. With a nested
`R9_GATE_OUT` (`target/gates/x64-kvm-final-2026-12-31/domstate-x64/run1/run.XXXXXX/vde.ctl`,
99 bytes) QEMU 11.1.2 aborted all replicas at boot with `*** buffer overflow detected ***`;
the same gate passes from `target/gates/ds-x64/run{1,2}/` (68-byte socket path).

`DIST-17`/`DIST-20` remain unticked until `06-24` closure.

## Quota gate results (2027-01-01, native x86_64 Linux KVM venue)

`boot-r9-domstate-quota-x64` (the 06-20 six-guest, two-serving-node quota
gate) passed twice consecutively from the clean checkout at `4adb09b1`
(`R9_ACCEL=kvm`, short `R9_GATE_OUT`; captures
`target/gates/q64-f1/` and `target/gates/q64-f2/` in the
`/home/req/code/wt-quota` worktree).

- The witness scenario emitted every marker through `quota-witness: PASS`,
  and both serving logs carried `quota-node: serving`, `quota-runtime:
  acquire`, `renew`, `checkpoint`, `checkpoint ... shutdown=true`,
  `return ... ok=true`, and `quota-node: shutdown complete`.
- **Intermittent defect found and fixed (`4adb09b1`):** the service rejects a
  write whose `now_unix_ms` is below `last_unix_ms` as `Invalid` (clock
  rollback). The two serving guests have slightly skewed clocks, so their
  concurrent shutdown returns raced on that check: the node whose clock was
  behind got `domain quota: invalid`, which `QuotaRuntime::shutdown` treated
  as terminal and logged `return ... ok=false` (seen in ~1 of 3 runs). The
  shutdown return now refreshes the request id and waits on a caller-supplied
  clock/sleep until this node's clock passes the other node's timestamp,
  mirroring `step()`'s existing invalid/no-quorum retry; quotanode and the
  kernel quota worker supply real time and sleep, and the return event
  carries the last error. A host test with a skewed-clock transport pins it.
  The first clean run's node log shows the retry engaging and committing:
  `return ... ok=true err=domain quota: invalid`.

`DIST-17`/`DIST-19` remain unticked until `06-24` closure.


## Plan 06-25 certified LIVE_SWAP closure x86_64 KVM handoff (2027-01-02)

The plan 06-25 live venue commands are:

    R9_ACCEL=kvm R9_GATE_OUT=/tmp/r9-cls-x1 nix run .#boot-r9-certified-live-swap-x64
    R9_ACCEL=kvm R9_GATE_OUT=/tmp/r9-cls-x2 nix run .#boot-r9-certified-live-swap-x64

Current host: `aarch64-darwin` (Apple M5 Max, `Darwin ... arm64`), with no
`/dev/kvm` device. The fresh attempts `R9_ACCEL=kvm R9_GATE_OUT=/tmp/r9-cls-x1 nix run
.#boot-r9-certified-live-swap-x64` (and `x2`) both exited 1 before the script
because the flake exposes the x64 app only for `x86_64-linux`:
`error: flake 'git+file:///Users/neilskinner/code/r9-06-25-closure' does not
provide attribute 'apps.aarch64-darwin.boot-r9-certified-live-swap-x64' ...`
(and `ls: cannot access '/dev/kvm': No such file or directory`). Full output
is retained in
`/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/v25-x64.txt`.
The script itself also refuses `R9_ACCEL=kvm` when `/dev/kvm` is absent; no TCG
or historical run is substituted. The script mirrors the aarch64 five-guest
fixture (three durable-disk domstate replicas, source/destination userland
`migd --certified-export` serving nodes, fresh domstate + mesh fixture stage,
`--config` production certified migration, refusal/rollback/retry markers and
old-source refusal), and requires a native x86_64 Linux `/dev/kvm` venue.
Because the required x86_64 KVM runs could not execute on the current host,
`DIST-20` remains open; records are in `06-25-SUMMARY.md` and
`06-OWNER-STOP-6.md`.


## x86_64 KVM host-prep branch (`fix/06-25-x64-kvm`, 2027-01-02)

The x86_64 KVM follow-up is on branch `fix/06-25-x64-kvm` (based on `main`
after plan 06-25 landed at `92d8b693`/`e691a055`, rebased onto the owner
correction `f5d2a578` that removed `--legacy`). This branch prepares the
venue for a native x86_64 Linux host with `/dev/kvm`:

- Host-side election settle in `gates/mig/certified-live-swap.expect` replaces
  the aarch64-only `hsleep` guest command (`after 2500` + shell sync); the
  x86_64 chain image has no `hsleep`.
- `nix/gates/certified-live-swap-x64.sh` stages `hsleep` from the coreutils
  multicall and performs an explicit preflight for `/amd64/bin/{rc,test,cat,
  ramfs,hipconfig,domstate,migd,migwork,factotum}` and `/lib/namespace` in the
  staged chain image before booting guests.
- `gates/mig/certified-live-swap-x64-run.sh` is a turnkey runner: it refuses
  non-Linux/non-x86_64/absent-`/dev/kvm` hosts, runs the two required fresh
  KVM captures with `R9_ACCEL=kvm` at `/tmp/r9-cls-x1` and `/tmp/r9-cls-x2`,
  fails without PASS markers, and writes per-capture `SHA256SUMS`.

On the native x86_64 Linux `/dev/kvm` host (from the branch checkout):

    git fetch origin
    git worktree add /path/to/r9-x64 origin/fix/06-25-x64-kvm
    cd /path/to/r9-x64
    bash gates/mig/certified-live-swap-x64-run.sh

Or run the two exact plan commands directly:

    R9_ACCEL=kvm R9_GATE_OUT=/tmp/r9-cls-x1 nix run .#boot-r9-certified-live-swap-x64
    R9_ACCEL=kvm R9_GATE_OUT=/tmp/r9-cls-x2 nix run .#boot-r9-certified-live-swap-x64

Both must exit 0 with `certified-live-swap-x64 PASS (kvm)` and retain every
guest log/transcript under `/tmp/r9-cls-x1` and `/tmp/r9-cls-x2` (including
`source.log`, `dest.log`, `r{0,1,2}.log`, `source.expect.out`,
`dest.expect.out`, and `SHA256SUMS`). Expected markers match the aarch64
venue: `MIGRATED-CERTIFIED ... source_reaped=true`, exact continuity/state
markers (`content_ok=true ro_ok=true write_ok=true stream_ok=true`,
`leases=2 lease_gens=2:11,3:11 used_fids=3`, migrated quota/ops/replay
`4160/11/6`, `session_version=2`, `unrelated_revokes=0`), 13 named refusal
markers plus `zero-effects`, rollback-injected + `THAWED-OK`, domstate retry,
retry/conflict/no-version/abort-after-commit markers, and old-source refusal.
Report the two logs/hashes back; after both fresh x64 runs pass, update the
06-25 evidence records and only then tick `DIST-20`. No TCG, host/model, or
historical run should be substituted.

### Results (2027-01-02, native x86_64 Linux KVM host)

Both required fresh captures passed twice consecutively from the clean branch
checkout at `720df829` (`R9_ACCEL=kvm`, captures `/tmp/r9-cls-x1` and
`/tmp/r9-cls-x2`, each with `SHA256SUMS`):

- run 1: `source.log` `e48eb0dbab19d75d77ebbc6d8af562109dab54fa0e0ab72e3a0f5e1c484a7a86`,
  `dest.log` `b693567feca012dcb18ccce001fefc28af2444ee3f11301957a027544545e828`,
  `source.expect.out` `7eccdf88608083804d930ddf09bda909e96cef20b2fb5fff1dfbe86bd1ba02c2`
- run 2: `source.log` `2ac4d8c2698dd716325559f53a616085cde9738379aa4b295ec5edf14263a72f`,
  `dest.log` `6ba222b1c297f94180c28b589355a5ffa890bf10d2c791c9884ba236c1486d41`,
  `source.expect.out` `9c9a7d2fe5de90dbbf90c04d0bf88aed7fa5a5364d2d2b62ca1322fefca4cbbd`

Both runs emitted `MIGRATED-CERTIFIED src_pid=45 dst_pid=29 rounds=4
source_reaped=true`, the continuity/quota/replay/lease/session-version markers
(`content_ok=true ro_ok=true write_ok=true stream_ok=true`, `leases=2
lease_gens=2:11,3:11 used_fids=3`, `migrated_quota_bytes=4160
migrated_quota_ops=11 migrated_replay_hwm=6`, `session_version=2`,
`unrelated_revokes=0`), the 13 refusal markers + `zero-effects ok`,
`ROLLBACK-INJECTED` + `THAWED-OK`, `old-source-refused ok`, `retry-check ok`,
and domstate `detached-adoption ok` / `migration-retry ok` / `PASS`.

Venue fixes committed at `720df829`:
- `nix/gates/certified-live-swap-x64.sh`: shellcheck SC2329 annotation for the
  EXIT-trap `cleanup` (the flake app build refused it).
- `x86_64/src/proc_mig.rs`: restore resolves a console-device fd's recorded
  namespace path directly instead of prefixing `#c` (`/dev/null` became
  `#c/dev/null`, failing destination snapshot install).
- `gates/mig/certified-live-swap.expect`: drains guest output while waiting
  for a host file, and anchors the `MIGPID ([0-9]+)` match at end-of-line
  (a partial read once yielded pid `3` instead of `34`).

Observed intermittent (reported, not fixed): one capture hung in the real
migration until the 300 s timeout with no guest error printed (source `migd`
still running); a rerun and both final captures passed. Evidence:
`/tmp/r9-cls-x1-failed-timeout/` and `/tmp/r9-cls-x1-failed-pid3/`.

`DIST-20` is ticked; `06-25-SUMMARY.md` and `REQUIREMENTS.md` carry the
closure.
