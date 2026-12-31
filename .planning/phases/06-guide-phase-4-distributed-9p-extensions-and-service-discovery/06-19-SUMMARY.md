# Plan 06-19 — Replicated `domstate` State Machine, Authenticated Service, Static Deployment & Serving-Node Client (`DIST-17`, `DIST-20`)

**Status (2026-12-31): HOST STATE-MACHINE/CLIENT IMPLEMENTATION AND HOST/BUILD VERIFICATION GREEN TWICE CONSECUTIVELY; LIVE FOUR-VM GATE BLOCKED (NOT PASSED). `DIST-17`/`DIST-20` remain unticked for 06-24 closure; no push; owner review required before dependent work.**

- **Baseline:** `06-18` consensus core (`9cb61b68`/`f7f3107b`); branch `planning/phase-6-decisions-d17-d27` (local only, not pushed).
- **Verified code head:** `ede013c2` (host feature commit `d65d3269` plus backup-retention/leader-endpoint fix `ede013c2`).
- **Plan/contract:** `06-19-PLAN.md`, `06-19-RED.log`.
- **Evidence tier:** host tests and cross-builds only; four-VM live gate scripts are explicit blocked scaffolds that exit 2. No live daemon, Noise listener, provisioning fixture, or four-guest run is claimed.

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
- **Gate scaffolding:** `flake.nix` apps `boot-r9-domstate-a64` (aarch64-darwin/linux) and `boot-r9-domstate-x64` (x86_64-linux only, matching existing x64 gate convention); `nix/gates/domstate-a64.sh`, `nix/gates/domstate-x64.sh`, and `gates/mesh/four-vm-domstate.expect` explicitly report the unwired live fixture and exit 2. They never simulate a live pass.
- **Docs:** `docs/mesh/rbac-and-quotas.md`, `docs/r9-mesh-service-discovery.md`, `docs/architecture/live-process-migration.md` updated with the 06-19 boundary and host-only status.

## RED evidence

`06-19-RED.log` (captured before implementation) records real assertion failures for `state_machine_red_pin` and `service_cluster_red_pin`, the initial `r9-domstate` RED skeleton failure, and the initial missing-flake-app failure for `nix run .#boot-r9-domstate-a64`.

## GREEN evidence — host/build twice consecutively at `ede013c2`

Both consecutive runs executed all 11 host/build commands with exit 0 and identical results. Raw logs: `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/wave8-final-verify-{1,2}.log` (driver `wave8-final-verify-driver.log`).

| Command | Run 1 | Run 2 |
|---|---|---|
| `cargo test --manifest-path sys/src/lib/r9-domstate/Cargo.toml` | 3 passed (0 failed; 3 result blocks) | 3 passed |
| `cargo test --manifest-path sys/src/libstd_r9/examples/domstate/Cargo.toml` | 35 passed (3 lib + 1 main + 14 `raft_core` + 4 `raft_deterministic` + 4 `raft_durability` + 3 `service_cluster` + 6 `state_machine`) | 35 passed |
| `cargo xtask test-user` | 1,358 passed / 0 failed / 2 ignored (58 blocks; domstate unit + integration included) | 1,358 passed / 2 ignored |
| `cargo xtask test-9p` | 976 passed / 0 failed (78 blocks) | 976 passed |
| `cargo xtask test` | 6,151 passed / 0 failed / 11 ignored (296 blocks) | 6,151 passed / 11 ignored |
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

## Live gate results — BLOCKED / SKIPPED (not passed)

- **a64 four-VM gate:** `nix run .#boot-r9-domstate-a64` built the Nix app and exited **2** twice at `ede013c2` with `domstate-a64: live four-VM gate blocked: daemon transport/provisioning fixture not wired in plan 06-19 host stop`. Logs: `.../opencode/wave8-final-gate-a64-{1,2}.log`. This is a blocked scaffold, not a pass.
- **x64 four-VM gate:** **SKIPPED** — `boot-r9-domstate-x64` is exposed only on `x86_64-linux`; this host is `aarch64-darwin` and the flake does not provide the app here. Log: `.../opencode/wave8-gate-x64-unavailable.log`.
- **Live behavior:** no four-guest run exists. Quorum/one-replica-loss/NoQuorum, redirect/retry, catch-up, discovery outage, detached adoption gating, and migration-record retry are demonstrated only by the host deterministic cluster/state-machine tests above, not by live VMs. No LIVE_SWAP acceptance or `migd` wiring is claimed.

## Deviations, limitations and remaining work

- **Live daemon/provisioning fixture not implemented:** `main.rs` is a staging entrypoint; there is no live Noise/CRL service listener, durable block-device provisioning in the guest, three-replica member fixture, or four-VM client harness. The gate scripts and `.expect` file are intentionally honest exit-2 blockers. Implementing these and running `boot-r9-domstate-{a64,x64}` twice on available venues is required before a live claim; `06-24` owns final closure.
- **CI wiring withheld:** `.github/workflows/gates.yml` was intentionally not modified because adding jobs that invoke the exit-2 blocked gates would fail CI; wire them once the live fixture exists.
- **`xtask/src/test9p.rs` unchanged:** no new port integration test file was assigned to `06-19`; the `port` checkpoint seam has a unit test run by `cargo xtask test`. `06-20` explicitly owns registering `domain_quota` in `PORT_TESTS`. `test-9p` remains 976 passed.
- **x64 venue:** unavailable on this `aarch64-darwin` host; must run twice on x86_64-linux after the live fixture lands.
- **Contract closure:** `DIST-17` and `DIST-20` remain unticked until `06-24`; stop for owner review.

No AI/Claude co-author trailer; branch is not pushed.
