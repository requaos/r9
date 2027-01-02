# Plan 06-24 — Integrated evidence ledger

**Branch:** `fix/06-24-closure` (worktree `/Users/neilskinner/code/r9-06-24-closure`).
**Baseline:** `ea148c8a` (approved follow-up baseline from `06-D17-D27-PLAN.md`).
**Verified code head:** `30608310` (`fix(gates): stage quota fixture and warm allowance in multipath gate` over `27b96b0a feat(9p): add integrated multi-node gate, host scenarios and docs sync`).
**Date:** 2027-01-01/02. **Owner stop:** `06-OWNER-STOP-5.md`; **no push.**

This ledger separates host/model, QEMU, and unexecuted/skipped venue evidence. A host codec or model result is never promoted into a live migration, physical power-loss, minimega, or physical-network claim. Every unavailable venue is named `SKIPPED` or `FAILED` with its exact error/reason. Historical execution records are preserved; the earlier blanket certified-export `LIVE_SWAP` rejection remains factual for its dated scope.

## 1. RED-first evidence (`06-24-RED.log`)

Captured before any documentation or gate-wiring update at baseline `f3033b28`:

- New host/model targets `port/tests/domstate_integration.rs` (8 named tests) and `sys/src/libstd_r9/examples/domstate/tests/multinode.rs` (5 named tests) run green on the inherited `06-17`..`06-23` implementation (no production assertion weakened; `xtask/src/test9p.rs` registers `domstate_integration`, 45 default/twin legs / 90 specs).
- `python3 gates/mesh/domstate-multinode.py --selftest` passes all 10 deliberate mutations with their named failures: `MUTATION_UNSUPPORTED_FLUSH_DURABLE_SUCCESS`, `MUTATION_TORN_RECORD_ACCEPTED`, `MUTATION_QUORUMLESS_WRITE_ACCEPTED`, `MUTATION_STALE_CHECKPOINT_RESPEADS_CREDIT`, `MUTATION_USED_FID_TOTAL_CHANGED`, `MUTATION_UNRESOLVED_INTENT_DISCARDED`, `MUTATION_UNTICKETED_LIVE_SWAP_COMMITS`, `MUTATION_LEASE_REVOKE_EMITTED`, `MUTATION_METADATA_ROUTE_CHANGED`, `MUTATION_MULTIPATH_TCP_DOWNGRADE`.
- `python3 gates/mesh/domstate-multinode.py --check-docs` fails before updates with the captured stale phrasing/missing anchor (`STALE_UNCONDITIONAL_CERTIFIED_LIVE_SWAP_REJECTION` and `MISSING_EXT_MIGRATION_TICKET_DOC`); after docs sync it passes.

## 2. Frozen result names and matrix mapping

Top-level result names:
- `INTEGRATED_THREE_REPLICA_TWO_SERVER_CLIENT`
- `REGRESSION_FULL_HOST_AND_BUILDS`

Retained upstream row families (all mapped below to executable tests/gates):
- `HOST_DURABILITY_*`, `RAFT_*`, `DOMSTATE_*`, `ALLOWANCE_*`, `OPID_*`, `RECOVERY_*`, `COMPOUND_*`, `CERTIFIED_*`, `MULTIPATH_*`.

| Leg | Host/model scenario(s) and frozen rows | Result |
|---|---|---|
| 1 Durability | `durability_barrier` 8; `domstate_integration::HOST_DURABILITY_BARRIER_TORN_RECORD_AND_UNSUPPORTED_REFUSAL`; `domstate` storage/raft durability | PASS (host crash model; unsupported flush never `Ok`, torn record rejected) |
| 2 Consensus | `multinode::INTEGRATED_THREE_REPLICA_TWO_SERVER_CLIENT`, `RAFT_FOLLOWER_SNAPSHOT_RECOVERY_AND_SERVING_NODE_ISOLATION`, `RAFT_OFFLINE_REPLACEMENT_REQUIRES_SIGNED_CONFIG_AND_SNAPSHOT`; `r9-domstate` 4; `domstate` 45 (incl. `raft_core`, `raft_durability`, `raft_deterministic`, `service_cluster`, `state_machine`) | PASS (quorum progress, leader kill/partition, two-replica-loss refusal, serving-node isolation, snapshot catch-up, signed offline replacement) |
| 3 Allowance | `multinode::ALLOWANCE_STALE_CHECKPOINT_RESTORE_CHARGES_LIABILITY_WINDOW`, `ALLOWANCE_FID_ACCOUNTING_ATOMIC_MOVE_TOTAL_CONSTANT`, `INTEGRATED...` aggregate two-server limits; `domain_quota` and `exportfs_multi_client`/`exportfs_rbac_reclaim` | PASS (one lease per owner/node, aggregate limits, crash liability, FID headroom vs open count, atomic moved total) |
| 4 Fairness/congestion | `domstate_integration::ANON_DOMAIN_CHILDREN_AND_CONGESTION_POLICY`; `domain_quota`; `quota_enforcer` | PASS (32 domain children, four QoS classes, elastic borrow, congestion defer/refuse, control exemption) |
| 5 Detached sessions | `domstate_integration::RECOVERY_DETACHED_SESSION_REGISTRY_BOUND_EXPIRY_ROTATION_AND_FENCING`; `exportfs_multi_client` 29; `domstate` state-machine/service tests | PASS (300 s/32 bound, selector rotation/fencing, adoption gating, unresolved-intent/high-water gates) |
| 6 Mutation/recovery | `domstate_integration::OPID_MUTATION_RECOVERY_BOUNDARIES`; `operation_journal`; `compound_quota`; `aead_semantics`; `aead_p5b_burst`; `aead_p6c_forward`; `certified_live_swap` 3 | PASS (intent/reply barriers, semantic replay, conflict, NotApplied/Applied/RetryLater, unsupported refusal, burst/forward identity) |
| 7 Compound/burst/forward | `domstate_integration::COMPOUND_BURST_FORWARD_WHOLE_SCRIPT_AND_RECOVERY_BOUNDARIES`; `compound_quota`; `aead_p5b_burst`; `aead_p6c_forward` | PASS (whole-script reservation, status 122 zero effects, burst v2/key quarantine, server cursor, no sync-only clear) |
| 8 Migration | `certified_live_swap` 3 (`CERTIFIED_LIVE_SWAP_VALID`, `CERTIFIED_LIVE_SWAP_NEGATIVE_CRL_TICKET`, `CERTIFIED_LIVE_SWAP_RETRY_ABORT`); `domstate_integration::CERTIFIED_LIVE_SWAP_TICKET_FENCE_ROLLBACK_AND_REVOKES_POLICY`; domstate/migd ticketed suites | PASS host/model only (ticket/CRL rejection, old-source fence, unchanged lease generations/zero unrelated revokes, atomic used-FID move, rollback/thaw, retries) |
| 9 Multipath | `domstate_integration::MULTIPATH_CERTIFIED_OFFER_EXPLICIT_DATAGRAM_AND_SINGLE_PATH_METADATA`; `certified_multipath` 8; live a64 multipath twice | PASS host/model + live a64 below; no TCP or physical-network claim |

## 3. Host/userland/build/docs matrix — GREEN twice consecutively at `30608310`

Command driver `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/verify-06-24-host.sh`; full raw logs under `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/v24-host/run1/` and `run2/` (each command has `NN.log`; `summary.log` records exit 0 and `RUN 1 FAIL=0` / `RUN 2 FAIL=0`). Both runs had identical counts.

| Exact command | Run 1 | Run 2 |
|---|---|---|
| `cargo test -p port --test domstate_integration --test certified_live_swap --test certified_multipath --test exportfs_multi_client --test exportfs_rbac_reclaim` | 76 passed / 0 failed (domstate_integration 8, certified_live_swap 3, certified_multipath 8, exportfs_multi_client 29, exportfs_rbac_reclaim 28) | same |
| `cargo test -p port --test durability_barrier` | 8 passed / 0 failed | same |
| `cargo test --manifest-path sys/src/lib/r9-domstate/Cargo.toml` | 4 passed / 0 failed | same |
| `cargo test --manifest-path sys/src/libstd_r9/examples/domstate/Cargo.toml` | 45 passed / 0 failed (incl. `multinode` 5) | same |
| `cargo test --manifest-path sys/src/libstd_r9/examples/migd/Cargo.toml` | 35 passed / 0 failed | same |
| `cargo test --manifest-path sys/src/libstd_r9/examples/r9-9p/Cargo.toml` | 110 passed / 0 failed | same |
| `cargo test --manifest-path sys/src/libstd_r9/examples/factotum/Cargo.toml` | 99 passed / 0 failed / 1 ignored | same |
| `cargo xtask test-9p` | 1,062 passed / 0 failed / 0 ignored (90 blocks) | same |
| `cargo xtask test-user` | 1,375 passed / 0 failed / 2 ignored (59 blocks) | same |
| `cargo xtask check` | exit 0 | exit 0 |
| `cargo xtask clippy` | exit 0 | exit 0 |
| `cargo xtask test` | 6,318 passed / 0 failed / 11 ignored (316 blocks) | same |
| `cargo xtask build --arch x86-64 --config q35cpu` | exit 0 | exit 0 |
| `cargo xtask build --arch aarch64 --config virtshell` | exit 0 | exit 0 |
| `cargo xtask std --arch x86-64 --program domstate` | exit 0 | exit 0 |
| `cargo xtask std --arch aarch64 --program domstate` | exit 0 | exit 0 |
| `cargo xtask std --arch x86-64 --program migd` | exit 0 | exit 0 |
| `cargo xtask std --arch aarch64 --program migd` | exit 0 | exit 0 |
| `cargo xtask std --arch x86-64 --program factotum` | exit 0 | exit 0 |
| `cargo xtask std --arch aarch64 --program factotum` | exit 0 | exit 0 |
| `cargo test --test threat_model` | 10 passed / 0 failed | same |
| `python3 tools/check-d17-contract.py` | clean (39 matrix rows) | same |
| `python3 tools/check-docs-links.py` | 79 canonical pages valid | same |
| `python3 tools/check-mermaid.py` | 168 diagrams rendered | same |
| `python3 tools/check-docs-terminology.py` | 81 files clean | same |
| `bash gates/mesh/canonical-export-rexec-clients.sh` | `ALL STAGES PASS` | same |
| `bash -n nix/gates/domstate-multinode-a64.sh nix/gates/domstate-multinode-x64.sh` | exit 0 | exit 0 |
| `python3 -m py_compile gates/mesh/domstate-multinode.py` | exit 0 | exit 0 |
| `python3 gates/mesh/domstate-multinode.py --selftest` | all 10 mutations caught | same |
| `python3 gates/mesh/domstate-multinode.py --check-docs` | PASS | PASS |
| `git diff --check` | clean | clean |

Notes: the first host attempt at `334f73d3` exposed a duplicated matrix row in `docs/mesh/domstate.md` via `check-d17-contract.py` (fixed and amended into `27b96b0a` before the final green pair); the gate harness fix commit `30608310` changes only `nix/gates/mesh-multipath-a64.sh`, `gates/mesh/two-vm-multipath.expect`, and `gates/mesh/two-vm-l2-common.tcl`. No Rust production assertion was weakened.

## 4. Live gates — executed, skipped, failed

Host environment: `Darwin-arm64` (`aarch64-darwin`), QEMU virt with `R9_ACCEL=hvf`. The exact commands, status, and captures are below. Captures copied under `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/v24-live/captures/`; raw gate-out directories retained under `/tmp/r9v24-*`.

### 4.1 aarch64 forced QEMU power-cut durability — PASS twice at `27b96b0a`

```sh
R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9v24-a1-dur nix run .#boot-r9-durability-powerfail-a64
R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9v24-a2-dur nix run .#boot-r9-durability-powerfail-a64
```

Both exited 0 with `== step 5/5: durability-powerfail-a64 PASS — forced QEMU kills only (not physical hardware)`. Each `matrix.tsv` has 16 data rows (writeback/writethrough × 8 cuts) and identical SHA-256 `aeab36deb6e2dff00ca3263669a448ab5a70d193dcbf8d165f77c4ef1c510fd7`. Logs: `.../v24-live/run{1,2}/dur_a64.log`; captures `.../captures/dur-a64-run{1,2}/matrix.tsv` and `/tmp/r9v24-a{1,2}-dur/`. **Venue:** forced QEMU/HVF kills only; not physical-media power loss.

### 4.2 aarch64 four-guest domstate consensus service — PASS twice at `27b96b0a`

```sh
R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9v24-a1-ds nix run .#boot-r9-domstate-a64
R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9v24-a2-ds nix run .#boot-r9-domstate-a64
```

Both exited 0 with `== domstate-a64 PASS (hvf)`. Required `client.log` markers reached `domstate-live: PASS` after `discovery-outage persisted-endpoints ok`, `follower-redirect ok`, `forbidden-scope refused ok`, `probe ok`, `quorum-write ok`, `fill ok`, `compaction-triggered ok`, `snapshot-catchup ok`, `noquorum-refusal ok`, `idempotent-retry ok`, `new-leader-write ok`, `detached-adoption ok`, `migration-retry ok`. `client.log` SHA-256 run 1 `16c34399926819b273b9cbe51d880b78586d4d6f60f0faf783031f8673b57155`, run 2 `f59311f40dc82598c2cfd38cb4a0a24e391e31d41cf0c9ff44edda9107927753`. Captures: `.../captures/domstate-a64-run{1,2}/client.log`, `/tmp/r9v24-a{1,2}-ds/`. **Venue:** aarch64 HVF QEMU virt, not physical or minimega.

### 4.3 aarch64 six-guest two-serving-node quota — PASS twice at `27b96b0a`

```sh
R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9v24-a1-quota nix run .#boot-r9-domstate-quota-a64
R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9v24-a2-quota nix run .#boot-r9-domstate-quota-a64
```

Both exited 0 with `== domstate-quota-a64 PASS (hvf)`. Witness markers reached `quota-witness: PASS`:
- `preflight-pass ... grants=12000/1200/12 limits=12000/1200/12`
- `aggregate-ceiling ok`
- `fid-headroom ok OK open=1 headroom=0`
- `outage-local-spend ok spent-a=60 spent-b=60`
- `outage-expiry-and-control ok`
- `quorum-renewal-recovery ok`
- `anon-children-rebind-exhaust ok`
- `congestion-defer-refuse-control ok wait_ns=1000000000`
- `stale-checkpoint-liability ok liability=4096/64 before=5999/600 after=1903/536`
- `shutdown-requested ok`

Capture SHA-256 (run 1 / run 2): witness `3ae0f957af3eb8a095b33ae360a53d666adb19ed57e0b88e3b2e722bfd5de3d7` / `e0d4fa98217e7091b7bfc995c8da7a75583510cf9d06131a2141ec9c59a38866`; serving A `8d03136c5b3d6824d29418674f46a9273af49bac4379b77d2b7228e8d3cb53dd` / `84946a716ebef320dfd92a467aa613c0ce7095199752701ce9e083eb9efb7a38`; serving B `34a678157b567f578483f2687809fb453817e3e87750425ecf823e661629cc3c` / `c99e985fe801a18730eee9165779c6c4133ef210fa527ec6ae7bd754772d1d1c` (full hashes in `.../v24-live/run{1,2}/quota_a64.log` and captures). Captures: `.../captures/quota-a64-run{1,2}/{witness,a,b}.log`, `/tmp/r9v24-a{1,2}-quota/`. **Boundary:** serving-node guests run the native `quotanode` agent over shared `port` transport/runtime/state and `#S` checkpoint disks; the kernel `#I` adapter/listener/worker path is host/build-tested, not the live guest executable. No physical/minimega claim.

### 4.4 aarch64 certified multipath — PASS twice at `30608310`

Initial attempts at `27b96b0a` found harness drift: the multipath expect driver still invoked `rc /mesh/export.rc 564` without the mandatory `quota=` fixture and did not stage loopback domstate replicas; it failed with `mesh: certified export refused`/quota-unavailable before any marker. Committed harness fix `30608310` stages the loopback three-replica fixture and `quota-a.cfg`/disks, warms the serving-node allowance with a clean single-path TCP mount, and resets the log-offset before the client marker wait; no production assertion was weakened.

```sh
R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9v24-mpf1 nix run .#boot-r9-mesh-multipath-a64
R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9v24-mpf2 nix run .#boot-r9-mesh-multipath-a64
```

Both exited 0 with `== mesh-multipath-a64 PASS (stream, hvf)`. Both emitted production markers: `mesh: multipath offer=0x27 routes=2` (both nodes), `mesh: multipath round-robin route0=1 route1=1`, `mesh: multipath affinity stream=43 route=1`, `mesh: multipath failover route=1->0 inner=identical` (run 1) / `route=0->1 inner=identical` (run 2), and `mesh: multipath metadata-control primary`; background stream completed (`STREAM-DONE`), `/arm64/bin/hcmp` printed `BYTES-OK`, hello-after and `MP-OK` passed. `node-a.log`/`node-b.log` SHA-256: run 1 `d38ed6ffb78252a46be2765583998c4c700d90ecab78a587643787fa8f86dea0` / `b5897315c9172c008dcd16c3dab728b2a9241d30da6effa537778d8906f1b8d9`; run 2 `a3c2710bc4f2e6785b7520d2c06cf32c68db635607d58d2f40d31fad7df3a173` / `b051d1080671a3898a4eb4fb091686c7876c08e8f2aa47407289e9ac5c2d7478`. Logs: `.../v24-live/multipath_a64_final{1,2}.log`; captures `.../captures/multipath-a64-final-run{1,2}/`. **No TCP multipath or physical-network claim.**

### 4.5 aarch64 two-guest single-path stream regression — PASS twice at `27b96b0a`

```sh
R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9v24-a1-stream nix run .#boot-r9-mesh-two-vm-stream-a64
R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9v24-a2-stream nix run .#boot-r9-mesh-two-vm-stream-a64
```

Both exited 0 with `== mesh-two-vm-stream-a64 PASS (stream)`. Captures show `mesh: announce ok`, `mesh: bulkpage exec staged mount=0 pages=45`, `mesh: bulkpage fault ...`, `hello from std on r9`, and `ALL STAGES PASS` from the companion canonical loopback gate; log hashes `de9aa2cceb3ea9c48eaddf0ea8339d694141e5ee6a786c8c05bc4f9e792b5288`/`32467442029ec4a5d9aa7b03dcbbc072fa54be53d811adbddb22c532e1ffaef0` (run 1), `fea8a4e271093934146e3a930f43bb4d729ab97c4ffac8de7c334977c3444c52`/`37a677e493f0cb9260a0c8a46373355928c6f346a9eb9767a187289a6ceb7617` (run 2). This is single-path stream regression only, not multipath evidence.

### 4.6 aarch64 general-purpose two-VM migration — FAILED twice in pre-check (NOT CLAIMED)

```sh
nix develop -c env R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9v24-a1-mig gates/mig/mig-two-vm-a64.sh
nix develop -c env R9_ACCEL=hvf R9_GATE_OUT=/tmp/r9v24-a2-mig gates/mig/mig-two-vm-a64.sh
```

Both exited 1 before any migration scenario completed: `mig-orchestrator: FAIL: [node-b] r9-cc never answered on .../node-b-cc.sock`; guest capture `r9-cc: session error on /tmp/virtio-ports/cc: cc port read timed out` then repeated `devvirtioport: host is not connected (os error 6)`. Logs: `.../v24-live/run{1,2}/mig_a64.log`; raw captures `/tmp/r9v24-a{1,2}-mig/`. This is a harness/venue pre-check failure, **not** a migration pass. It is also not the certified ticketed `LIVE_SWAP` venue: production `migd --migrate` remains the separate classic transport path and the three-replica certified-export assertions are not wired. `DIST-20` remains open; no live certified migration claim is made.

### 4.7 New integrated multi-node gate entrypoints — SKIPPED twice (named failure, never PASS)

```sh
nix develop -c nix/gates/domstate-multinode-a64.sh
nix develop -c nix/gates/domstate-multinode-x64.sh
```

Both exited 2 twice with: `domstate-multinode: SKIPPED (aarch64|x86_64) — the integrated three-replica/two-serving-node live driver is not available in this checkout; ... Skipped is never reported as PASS and no live pass is claimed.` Logs: `.../v24-live/run{1,2}/multinode_a64.log`, `multinode_x64.log`. The new gate's deterministic host/model rows, frozen names, mutation selftests and docs assertions are green through the host targets and `domstate-multinode.py --selftest/--check-docs`; the live driver is explicitly recorded skipped.

### 4.8 x86_64 KVM venues — SKIPPED (host mismatch)

All x86_64 live commands in the 06-24 matrix are skipped on this `aarch64-darwin` host (no `x86_64-linux` KVM venue):

```sh
nix run .#boot-r9-durability-powerfail-x64
nix run .#boot-r9-domstate-x64
nix run .#boot-r9-domstate-quota-x64
nix run .#boot-r9-mesh-multipath-x64
nix run .#boot-r9-mesh-two-vm-x64
nix develop -c gates/mig/mig-two-vm-x64.sh
```

The historical x86_64 KVM runs recorded in `06-X64-KVM-HANDOFF.md` (durability 16-row matrix, four-guest domstate, six-guest quota, multipath and stream, all twice) remain dated historical records; they were not rerun at `30608310` and are not presented as fresh 06-24 captures. `DIST-20` is not supported by any live migration pass on either architecture.

### 4.9 Unexecuted physical/minimega venues

- Physical NVMe/SD power-cut durability: **SKIPPED / unclaimed** (no physical hardware/media venue here).
- Native minimega cluster orchestration: **SKIPPED / unclaimed** (planning only in this checkout; no `gates/minimega` implementation/CI lane).
- Physical network / non-QEMU L2: **SKIPPED / unclaimed**; QEMU `stream`/HVF is not minimega or physical hardware.
- Cross-node journal adoption / uncertified restart replay / live certified `LIVE_SWAP`: **not claimed**; host/model only as recorded above.

## 5. Evidence-honesty and closure boundary

- Host/model green twice at `30608310`; recorded QEMU a64 gates green twice at `27b96b0a` (multipath green twice at `30608310` after harness fix); no x86_64 fresh 06-24 runs; no physical/minimega runs.
- The integrated live driver is skipped (exit 2); live certified migration is failed in pre-check and not claimed; legacy migration is not evidence for `DIST-20`.
- Host crash models and QEMU forced kills are not physical-media proof; QEMU L2 is not minimega or physical-network proof; no TCP multipath is claimed.
- `DIST-17`, `DIST-18`, `DIST-19`, `DIST-21` are supported for proposed closure with the recorded host/model + available QEMU evidence and explicit limits; `DIST-20` remains open pending the live ticketed certified migration venue and production `migd`/certified-export harness wiring. `DIST-15` and `06-08` statuses are untouched; `06-15` was already completed on the x86_64 KVM venue and landed on `main` 2026-12-31 (`06-15-SUMMARY.md`, commits through `d9db2a35`), so the 06-24 plan's set-aside note was stale and it is not an open item; the Phase 6 checkbox is not marked complete.
