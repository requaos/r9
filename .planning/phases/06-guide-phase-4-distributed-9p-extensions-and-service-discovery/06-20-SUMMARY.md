# Plan 06-20 — Kernel Domain Allowances, FID Headroom, Anonymous Children & Congestion Enforcement (`DIST-17`, `DIST-19`)

**Status (2026-12-31): HOST STATE-MACHINE/EXPORTFS INTEGRATION IMPLEMENTED AND HOST/BUILD VERIFICATION GREEN TWICE CONSECUTIVELY; LIVE TWO-SERVING-NODE KERNEL QUOTA GATE IS A BLOCKED SCAFFOLD. x86_64 KVM AND aarch64 LIVE QUOTA VENUES ARE SKIPPED/DEFERRED; `06-21` NOT STARTED PENDING OWNER REVIEW. `DIST-17`/`DIST-19` remain unticked for `06-24` closure; no push; owner review required before dependent work.**

- **Baseline:** `06-19` state machine/client seam and live aarch64 four-VM gate (`ccc73666`); rebased onto owner x86_64 KVM venue results `366d5f26` (`59a124fc` devmnt lease-revoke race fix, `e3810548` x64 gate fixes, then `366d5f26` records 06-17/06-19/06-23 x64 passes twice). Branch `planning/phase-6-decisions-d17-d27` (local only, not pushed for Wave 9).
- **Plan/contract:** `06-20-PLAN.md`, `06-20-RED.log`.
- **Verified code head:** pre-rebase `b8d6ab6a`; current rebased head `f8252cc0` (host allowance/FID/anonymous/congestion integration, tests, blocked live gate scaffold, docs) on `366d5f26`. Post-rebase `cargo test -p port --lib` is 773 passed / 2 ignored (including the new `59a124fc` raced-revoke test) and `cargo xtask check` exits 0.
- **Evidence tier:** host deterministic two-serving-node fixtures and port/exportfs integration plus host builds; live kernel two-serving-node quota/congestion gate is not wired and is an explicit exit-2 scaffold (`gates/mesh/domstate-quota.expect`, `nix/gates/domstate-quota-{a64,x64}.sh`). No host fixture is called live multi-node evidence.

## Delivered artifacts

- **`DomainQuotaClient` / allowance view (`port/src/domain_quota.rs`):**
  - One shared client per serving authority in the bounded registry alongside the one shared `PrincipalMeterTable`.
  - Explicit local reservation receipts (`reserve_allowance`, `reconcile_reservation`, `commit_reservation`, `cancel_reservation`) carrying owner, lease id, serving node/incarnation, policy sequence, meter generation, and reserved bytes/ops; control needs no reservation and remains exempt.
  - Acquire/renew/return service operations use the `domstate` `ServiceTransport` seam with idempotent request IDs outside all allowance locks; local charges make zero service calls.
  - One outstanding lease per owner/node; spent/expired leases refuse new data; unused return/expiry drops headroom; expired used FID slots survive detach/expiry; clunk/session expiry release exactly once; atomic migration move; policy narrowing blocks only new opens.
  - Anonymous children `0..31` allocate/bind/release, preserve child across rebind (`bind_anonymous_session`), refuse the 33rd connection, and bound parent aggregate bytes/ops separately from per-child lease.
  - Block-device checkpoint store; checkpoint snapshots/durable writes run outside the allowance lock; restore validates and charges the full liability window before admission; stale replay refused before state mutation.
- **Shared exportfs request path (`port/src/exportfs.rs`, `port/src/exportfs/certified.rs`, `port/src/quota_enforcer.rs`):**
  - `set_rbac_policy` no longer creates a private `PrincipalMeterTable`; certified setup never substitutes a private fallback (tests install explicit fixture tables).
  - `ChargeReceipt` carries optional local domain reservation and domain FID token; `settle_receipt` reconciles local short-read/commit and domain reservation/FID exactly once; rollback cancels both; FID metadata retirement clunks domain FID tokens.
  - `ExportSession` carries the shared `DomainQuotaClient`; `ExportInstance::load`/certified Agent attaches the registry's shared client to every certified session; `from_components` remains the explicit test seam without an implicit domain fallback.
  - `quota_admit`/stream admission reserve domain allowance before local dispatch (control exempt); exhausted/expired/absent domain allowance refuses data with `quota allowance unavailable` while control operations progress.
  - Anonymous connection state uses the bound domain child, not a caller-selected child 0; FID metadata, deferred entries, detached adoption and rebind preserve it; final teardown releases the domain child.
  - Heavy-congestion anonymous/bulk-policy stream opens no longer fail immediately: they defer within `MAX_SERVER_PACE_NS`/deadline, re-evaluate on coherent scale changes, and refuse at the bound with the quota congestion error while control progresses.
- **Coherent congestion publication (`port/src/mesh.rs`, `port/src/mesh/certified.rs`):**
  - `ServingFeedbackPublisher` samples a node `RateAccumulatorRing`, publishes one `CachedFeedbackCell` generation, registers export sessions, and applies coherent `ClassFeedbackScales` to all sessions; certified sessions use the shared cell in `quota_scales_now`, and refinement/adoption preserve the cell.
  - Fixed the publication poll-gate host test condvar/poison bug (`READ_GO_WAIT`) discovered during Wave 9 lib verification.
- **Tests:**
  - `port/tests/domain_quota.rs` (7 tests): two-node aggregate grants/one lease per owner/no service RPC; outage/expiry/control/quorum renewal; FID headroom/open count/detach/expiry/clunk/narrowing/migration; crash checkpoint liability + stale replay + boundary loop; anonymous child allocation/rebind/exhaustion/parent bound; heavy-congestion deferral/refusal/four QoS/publisher coherence; shared registry client identity.
  - `port/tests/exportfs_rbac_reclaim.rs`: added end-to-end `DomainQuotaClient` exportfs test (lease exhaustion before backend, control clunk progress, domain FID release) and heavy-congestion stream deferral/refusal/control/nominal resume test; explicit quota fixture tables after Q6 private-table removal.
  - `port/tests/quota_enforcer.rs`, `port/tests/quota_enforcer_findings.rs`, `port/tests/mesh_telemetry_stress.rs`: heavy-congestion bounded deferral/deadline refusal and coherent publisher generation regression pins.
  - Existing RBAC/certified/multipath tests updated to install explicit fixture tables or bind explicit anonymous children; `xtask/src/test9p.rs` registers `domain_quota` (80 legs / 40 default-twin pairs; test-9p passes 996 tests across 80 blocks).
- **Gates/docs:** flake apps `boot-r9-domstate-quota-{a64,x64}` wired to blocked exit-2 scaffold scripts; `gates/mesh/domstate-quota.expect` explicit blocked scaffold; `docs/mesh/rbac-and-quotas.md` updated to distinguish host integration from unrun live venue.

## RED evidence

`06-20-RED.log` records the captured real RED assertion failure for heavy-congestion anonymous bulk (old immediate `BulkDeniedOnCongestion` vs bounded deferral). The expanded deterministic suites were developed against the host seam and are green in the verification matrix below.

## GREEN evidence — host/build twice consecutively

Raw logs: `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/wave9-0620-verify-{1,2}-*.log` (driver `wave9-0620-verify-summary.log`).

| Command | Run 1 | Run 2 |
|---|---|---|
| `cargo test -p port --test domain_quota` | 7 passed / 0 failed | 7 passed / 0 failed |
| `cargo test -p port --test quota_enforcer` | 7 passed / 0 failed | 7 passed / 0 failed |
| `cargo test -p port --test quota_enforcer_findings` | 5 passed / 0 failed | 5 passed / 0 failed |
| `cargo test -p port --test exportfs_multi_client` | 29 passed / 0 failed | 29 passed / 0 failed |
| `cargo test -p port --test mesh_telemetry_stress` | 5 passed / 0 failed | 5 passed / 0 failed |
| `cargo xtask test-9p` | 996 passed / 0 failed (80 blocks) | 996 passed / 0 failed (80 blocks) |
| `cargo xtask test` | 6,200 passed / 0 failed / 11 ignored (299 blocks) | 6,200 passed / 0 failed / 11 ignored (299 blocks) |
| `cargo xtask test-user` | 1,364 passed / 0 failed / 2 ignored (58 blocks) | 1,364 passed / 0 failed / 2 ignored (58 blocks) |
| `cargo xtask check` | exit 0 | exit 0 |
| `cargo xtask clippy` | exit 0 | exit 0 |
| `cargo xtask build --arch x86-64 --config q35cpu` | exit 0 | exit 0 |
| `cargo xtask build --arch aarch64 --config virtshell` | exit 0 | exit 0 |

## Host scenario measurements and traces

- **Aggregate grant/overshoot bound:** limit `1000 bytes / 100 ops / 4 FIDs`; node A acquires `600/60/2`, node B acquires `400/40/2`; a third acquisition is refused `BoundExceeded` before effect. Local charges `300/30` and `200/20` leave `(300,30)` and `(200,20)` with zero additional service calls (one outstanding lease per owner/node is the only overshoot allocation). Duplicate acquire with same request ID returns the identical lease; no second lease on a new lease id or incarnation while outstanding. Return of B's lease frees unused headroom for a new owner's `400/40/2` grant.
- **Outage/expiry:** after service becomes unavailable, existing `100/10` lease continues local spend (`60/6`, then `40/4`), then refuses; control `AllowanceRequest::Control` succeeds. An isolated new client has no fallback allowance. At `now_ms=31_000` the 30 s lease is expired and data refuses while control succeeds. Quorum renewal at `31_000` restores `200/20/1` and data resumes.
- **FID headroom/open count:** 2-slot grant mints two open FIDs (domain open count 2); second serving node cannot obtain another FID grant; detach and lease expiry leave open count 2 and refuse new mint/data; clunk releases exactly once (double clunk refused); `max_stateful_fids=1` narrowing refuses new mint while existing open FID remains; renewal restores headroom; atomic migration moves one used FID count from owner 42 to 43 and session expiry releases it exactly once.
- **Crash liability trace:** lease `1000 bytes / 100 ops / 1 FID`; spend `100/10`; checkpoint records remaining `900/90`, `max_further_bytes=900`, `max_further_ops=64`. Recovery charges the complete window leaving `100 bytes / 36 ops`; `101` bytes refused, `100/36` admitted; replaying the same snapshot on the recovered client and on a fresh durable store is refused without respending; boundary loop over admissions `0..3` keeps `remaining <= 1000 - max_further` and refuses `max_further + 1`.
- **Anonymous children/parent:** 32 connections receive distinct children `0..31`; rebind returns same child without consuming a slot; 33rd allocation refused; release reuses slot 0; parent budget `100 bytes/10 ops` accepts `80/8`, refuses `30/3`, retains child lease remaining `920/92` and parent spent `80/8` after commit.
- **Congestion/deadline:** heavy scales with `DENY_BULK_ON_CONGESTION` gives bounded `Pace` (`1 <= wait_ns <= MAX_SERVER_PACE_NS`) for bulk stream open; expired deadline and soft-mount/hard-reject refuse with `BulkDeniedOnCongestion`; control is `Allow`. Exportfs defers a live stream open (`deferred_len=1`), control `Tflush` still returns `Rflush`, `poll_deferred` at the 1 s bound returns `Rerror("link congested: scavenger bulk stream deferred")`, and switching to nominal feedback lets a new bulk open return `Rstream` with positive credit.
- **Four QoS/elastic borrow:** scales `[1024,768,512,256]` with elastic `[1024,1536,1280,1024]` yield rates `1024/768/512/256` and elastic class-1 `1536`; publisher generation is identical across two readers and unchanged for same-tick samples.
- **Exportfs domain enforcement trace:** lease `10 bytes / 4 ops / 1 FID`; attach+walk+open consume 3 ops and mint the one FID; read 8 bytes spends locally leaving `(2 bytes, 1 op)`; next 8-byte read returns `quota allowance unavailable` before VFS; control `Tclunk` succeeds and releases domain open FID count to 0.

## Deviations, limitations and remaining work

- **Live two-serving-node kernel quota gate not wired:** `gates/mesh/domstate-quota.expect` and both `nix/gates/domstate-quota-{a64,x64}.sh` are explicit blocked exit-2 scaffolds. `flake.nix` exposes `boot-r9-domstate-quota-{a64,x64}` but `nix run` is intentionally not runnable until the live kernel quota transport and guest provisioning fixture land. This is a deviation from plan task 6; host fixtures are not live evidence. Owner x86_64 KVM results are now integrated (`366d5f26`) and prove the 06-17 durability, 06-19 four-VM domstate, 06-23 multipath, and optional two-VM gates twice; they do not cover this not-yet-wired 06-20 quota gate, so both quota venues remain blocked/skipped, not simulated.
- **CI wiring:** `.github/workflows/gates.yml` was not given a failing job for the blocked scaffold; no CI live quota evidence is claimed.
- **Service-backed acquire latency/retry in exportfs:** `DomainQuotaClient` exposes explicit acquire/renew/return over `ServiceTransport` and enforces already-installed shared leases in `ExportSession`; the kernel listener does not yet have a live `domstate` network transport or background renewal/return loop. Outage behavior is proven at the shared client/exportfs level with installed leases and host fixtures.
- **Open-FID persistence across local restart:** used open-FID counts and FID tokens live in the shared client/session state; the fixed 192-byte local checkpoint carries byte/op liability only. Restart recovery of open-FID count through detached-session/service records is not live-gate proven here.
- **`xtask/src/test9p.rs` count updates:** registering `domain_quota` brings the listed leg count to 80 (40 default/twin pairs) and the test-9p pins pass; actual test-9p green count is 996 in 80 blocks.
- **Existing tests touched outside the plan list:** `exportfs_rbac_reclaim.rs`, `certified_export_parity.rs`, `certified_multipath.rs`, and `audit_t2a_exportfs.rs` received explicit quota-table/anonymous-child fixtures required by Q6 (no production fallback); no assertions were weakened.
- **Contract closure / Wave 9 continuation:** stop for owner review per `autonomous: false`. `06-21` (operation IDs/journal/compound quota) has not been started pending owner approval of this host-only stop; `DIST-17`/`DIST-19` remain open for `06-24`.
