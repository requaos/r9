# Plan 06-19 — Replicated `domstate` State Machine, Authenticated Service, Static Deployment & Serving-Node Client (`DIST-17`, `DIST-20`)

**Status (2026-12-31): HOST STATE-MACHINE/CLIENT IMPLEMENTATION AND AARCH64 HVF FOUR-VM LIVE GATE IMPLEMENTED; HOST/BUILD VERIFICATION AND LIVE A64 GATE GREEN TWICE CONSECUTIVELY; x86_64 KVM FOUR-VM GATE PASSED TWICE ON THE OWNER'S VENUE (see `06-X64-KVM-HANDOFF.md` Results). `DIST-17`/`DIST-20` remain unticked for 06-24 closure; no push; owner review required before dependent work.**

- **Baseline:** `06-18` consensus core (`9cb61b68`/`f7f3107b`); branch `planning/phase-6-decisions-d17-d27` (local only, not pushed).
- **Verified code head:** `7baa84fd` (host feature `76faa384`, backup-retention/leader-endpoint fix `75d43ca0`, live four-VM a64 gate `7baa84fd`) after rebase onto `origin/main` `d9db2a35`, absorbing completed `06-15` work; docs commit follows.
- **Plan/contract:** `06-19-PLAN.md`, `06-19-RED.log`.
- **Evidence tier:** host tests/builds plus live aarch64 HVF and x86_64 KVM QEMU four-guest gates (three replica guests + serving-node client guest over vde L2, Noise-authenticated framed TCP, signed static membership/credentials/CRL, per-replica virtio-blk durable disks). The x86_64 KVM gate passed twice on 2026-12-31 (`06-X64-KVM-HANDOFF.md` Results).

## Delivered artifacts

- **Shared records/client crate:** `sys/src/lib/r9-domstate` (`#![no_std]`, `#![forbid(unsafe_code)]`, excluded from root workspace, consumed by `port`):
  - `src/record.rs`: canonical request/reply framing and persisted lease/session/operation/migration records matching the `06-16` golden fixture; bounded lengths, digest checks, tamper/truncation/trailing-byte/unknown-version refusal.
  - `src/client.rs`: leader-redirect retrying client (`Client`), durable local `LocalCheckpoint`, `LocalQuotaClient` restore-with-full-window-charge and stale-generation refusal, asynchronous operation-batch queue that retains unacknowledged batches across transport outage and updates `backed_up_hwm` only after a committed service reply, and cross-node adoption gating on local journal presence plus required backup high-water mark.
- **Replicated service core:** `sys/src/libstd_r9/examples/domstate` (standalone workspace, `#![forbid(unsafe_code)]` in crate):
  - `src/state.rs`: deterministic `DomstateState` implementing meter snapshots/GCRA cursors, one-outstanding allowance lease per complete owner/serving node with incarnation fencing and idempotent acquire/renew/return retries, aggregate reservation bounds, expired unreported spend conservatively charged, FID headroom vs open-FID accounting, anonymous children `0..31`, detached sessions (32/listener, 300 s absolute expiry, rollover refusal, adoption/fencing/journal-HWM/unresolved-intent gates), operation-backup batches/high-water marks and reply retention across snapshot, and migration prepare/commit/abort records with retry/fencing/precondition refusal.
  - `src/service.rs`: authenticated bounded API boundary (`svc://domstate/<domain>/<cluster>` scope, Noise/credential/CRL/publication checks), request-ID dedup/conflict, follower `NotLeader` leader/endpoint redirect, retryable `NoQuorum`, and static-membership discovery state with persisted endpoints and leader endpoint lookup surviving discovery outage.
  - `src/main.rs`: minimal native `domstate` staging entrypoint (`--version`); not a live network daemon in this stop.
  - `src/raft.rs`: fixed snapshot hard-state publication to persist `snapshot.digest` (found by service restart/replay test).
- **Serving-node checkpoint seam:** `port/src/domain_quota.rs` (`BlockCheckpointStore` over `DurableBlockDevice`, `DomainQuotaClient` restore/admit/checkpoint/cross-node gate); `venti` moved to normal `port` dependencies; root workspace excludes `r9-domstate`; root `Cargo.lock` and standalone locks updated.
- **Static deployment staging:** `domstate` staged in `xtask/manifests/amd64/chain.toml` and `xtask/manifests/arm64/bootfs.toml` (suite manifests regenerated); `cargo xtask std --arch x86-64 --program domstate` and `--arch aarch64 --program domstate` produce `domstate.elf`.
- **Live aarch64 gate:** `flake.nix` app `boot-r9-domstate-a64` (vde2 runtime included); `nix/gates/domstate-a64.sh` builds/stages the native binary, generates a fresh signed three-member fixture (never in Nix/argv/logs), creates three virtio-blk replica disks, starts `vde_switch`, boots three replica guests + one client guest, and runs `gates/mesh/four-vm-domstate.expect`. Native `domstate` modes live in `examples/domstate/src/{live,wire}.rs`: `fixture` (host provisioning), `serve` (durable file-backed consensus/service daemon with canonical Noise IK handshake, credential/CRL verification, exact scope + write-group authorization, AEAD-framed TCP, Raft network transport), and `client-step` (probe/redirect/forbidden-scope, quorum write, 1,025-command fill, snapshot catch-up write, no-quorum refusal, idempotent retry after leader change, detached adoption gating, migration retry). `nix/gates/domstate-x64.sh` mirrors the a64 driver over the x86_64 q35 ISO chain image; it is wired in `flake.nix` and awaits the owner x86_64 KVM venue run.
- **Docs:** `docs/mesh/rbac-and-quotas.md`, `docs/r9-mesh-service-discovery.md`, `docs/architecture/live-process-migration.md` updated with the 06-19 boundary and host-only status.

## RED evidence

`06-19-RED.log` (captured before implementation) records real assertion failures for `state_machine_red_pin` and `service_cluster_red_pin`, the initial `r9-domstate` RED skeleton failure, and the initial missing-flake-app failure for `nix run .#boot-r9-domstate-a64`.

## GREEN evidence — host/build twice consecutively at `ede013c2`

Both consecutive runs executed all 11 host/build commands with exit 0 and identical results. Raw logs: `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/wave8-live-final-verify-{1,2}.log` (driver `wave8-live-final-verify-driver.log`).

| Command | Run 1 | Run 2 |
|---|---|---|
| `cargo test --manifest-path sys/src/lib/r9-domstate/Cargo.toml` | 3 passed (0 failed; 3 result blocks) | 3 passed |
| `cargo test --manifest-path sys/src/libstd_r9/examples/domstate/Cargo.toml` | 38 passed (6 lib incl. live Noise/wire tests + 1 main + 14 `raft_core` + 4 `raft_deterministic` + 4 `raft_durability` + 3 `service_cluster` + 6 `state_machine`) | 38 passed |
| `cargo xtask test-user` | 1,364 passed / 0 failed / 2 ignored (58 blocks; domstate unit + integration included) | 1,364 passed / 2 ignored |
| `cargo xtask test-9p` | 976 passed / 0 failed (78 blocks) | 976 passed |
| `cargo xtask test` | 6,157 passed / 0 failed / 11 ignored (296 blocks) | 6,157 passed / 11 ignored |
| `cargo xtask check` | exit 0 | exit 0 |
| `cargo xtask clippy` | exit 0 | exit 0 |
| `cargo xtask build --arch x86-64 --config q35cpu` | exit 0 | exit 0 |
| `cargo xtask build --arch aarch64 --config virtshell` | exit 0 | exit 0 |
| `cargo xtask std --arch x86-64 --program domstate` | exit 0 (`domstate.elf`) | exit 0 (`domstate.elf`) |
| `cargo xtask std --arch aarch64 --program domstate` | exit 0 (`domstate.elf`, 298,304 bytes) | exit 0 (`domstate.elf`, 298,304 bytes) |

Additional host checks at the same source state:
- `cargo clippy --manifest-path sys/src/lib/r9-domstate/Cargo.toml --all-targets -- -D warnings`: exit 0.
- `cargo clippy --manifest-path sys/src/libstd_r9/examples/domstate/Cargo.toml --all-targets -- -D warnings`: exit 0.
- `python3 tools/check-d17-contract.py`: `d17 contract check: clean (39 matrix rows)`.

### Failure-injection and boundary evidence (host deterministic tests)

- `r9-domstate/tests/records.rs`: frozen fixture golden records and tamper/truncation/trailing/version/length refusal; canonical request/reply framing and oversized refusal; redirect retry uses the same request ID; checkpoint restore charges `max_further_bytes`/`max_further_ops` and refuses stale-generation restore; local admission makes zero transport calls; unacknowledged operation batch is retained across transport outage and only removed/advanced after a committed `OperationBackup` reply; mixed/empty/oversized batches are refused; cross-node adoption is false without local journal or sufficient `backed_up_hwm`.
- `examples/domstate/tests/state_machine.rs` (6): duplicate acquire/renew/return retries return identical results without second grants; one outstanding owner/node lease across incarnation changes; oversubscribed aggregate refusal; expired unreported bytes/ops become spent and unused FID headroom expires while open FIDs persist; anonymous children bounded `0..31` with full refusal/release reuse; detached 32-entry capacity, clock rollback, low-HWM/unresolved-intent adoption refusal, fencing/version refusal, 300 s absolute expiry across downtime; backup dedup/high-water/snapshot reply retention; migration prepare/commit/abort retries, wrong version/HWM refusal, commit fencing old owner, abort only while prepared.
- `examples/domstate/tests/service_cluster.rs` (3): unauthenticated/stale-CRL/wrong-scope refusal with no state effect; follower `NotLeader` leader and endpoint-index redirect; leader quorum commit/apply, retry/conflict; discovery outage preserves static endpoints and leader endpoint; one-replica loss survives writes; two-replica loss returns retryable `NoQuorum`; snapshot catch-up and restart replay preserve leases/replies; wiped replica open refuses.
- `raft_core` (14), `raft_durability` (4), `raft_deterministic` (4, 256 seeds × 2,000 steps) continue to pass as `06-18` regressions.

## Live gate results

- **a64 four-VM gate:** **PASSED twice consecutively at `7baa84fd`** — `nix run .#boot-r9-domstate-a64` exited 0 in both runs (`.../opencode/domstate-live-a64-final-{1,2}.log`; captures retained under `target/gates/domstate-a64/`). The gate booted three replica guests + one serving-node client guest over vde L2 with each replica on its own virtio-blk disk. Markers observed in the client live log: `discovery-outage persisted-endpoints ok`, `follower-redirect ok`, `forbidden-scope refused ok`, `leader <idx>`, `probe ok`, `quorum-write ok`, `fill ok`, `compaction-triggered ok`, `snapshot-catchup ok`, `noquorum-refusal ok`, `idempotent-retry ok`, `new-leader-write ok`, `detached-adoption ok`, `migration-retry ok`, `PASS`. It exercised a service-family stop/restart in the guest (reopen of the same durable raw disk; the VM and network stayed up), snapshot catch-up after 1,025 committed commands triggered compaction, leader-change retry returning the byte-identical stored reply, one-replica no-quorum refusal, detached low-HWM refusal/backup/adoption, and migration prepare/commit/abort retry and precondition refusal. No LIVE_SWAP acceptance or `migd` wiring is claimed.
- **x64 four-VM gate:** **PASSED twice on the x86_64 Linux KVM venue (2026-12-31, `e3810548`, `R9_ACCEL=kvm`)** with all live markers through `PASS`. Captures: `target/gates/ds-x64/run{1,2}/` (short `R9_GATE_OUT`; the vde socket path limit is noted in `06-X64-KVM-HANDOFF.md`). The gate fix (`e3810548`) stages the `rm` alias the replica-restart stop-file cleanup needs; details in `06-X64-KVM-HANDOFF.md` Results.

## Deviations, limitations and remaining work

- **x64 live gate:** `nix/gates/domstate-x64.sh` (shared four-VM expect driver, q35 ISO build) passed twice on the x86_64 KVM venue on 2026-12-31 (`e3810548`); the `rm` staging fix and the vde socket-path length limit are recorded in `06-X64-KVM-HANDOFF.md`.
- **a64 gate venue note:** the four replica/client VMs run under HVF; kill/restart is a service-family stop/restart in the guest with durable raw-disk reopen (not a QEMU power-cut; QEMU power-cut durability is Wave 6 evidence). CI wiring for the new live gate is still optional/remaining; `.github/workflows/gates.yml` was not changed in this stop.
- **`xtask/src/test9p.rs` unchanged:** no new port integration test file was assigned to `06-19`; the `port` checkpoint seam has a unit test run by `cargo xtask test`. `06-20` explicitly owns registering `domain_quota` in `PORT_TESTS`. `test-9p` remains 976 passed.
- **x64 venue:** the x86_64 KVM venue results are in `06-X64-KVM-HANDOFF.md`; `boot-r9-domstate-x64` passed twice there.
- **Contract closure:** `DIST-17` and `DIST-20` remain unticked until `06-24`; stop for owner review.

No AI/Claude co-author trailer; branch is not pushed.
