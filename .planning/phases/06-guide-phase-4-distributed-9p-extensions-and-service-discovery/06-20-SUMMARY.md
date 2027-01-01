# Plan 06-20 — Kernel Domain Allowances, FID Headroom, Anonymous Children & Congestion Enforcement (`DIST-17`, `DIST-19`)

**Status (2027-01-01): HOST STATE-MACHINE/EXPORTFS INTEGRATION AND LIVE SIX-GUEST TWO-SERVING-NODE QUOTA GATE IMPLEMENTED; HOST/BUILD VERIFICATION AND LIVE aarch64 HVF QUOTA GATE GREEN TWICE CONSECUTIVELY; x86_64 KVM QUOTA GATE PASSED TWICE ON THE OWNER'S VENUE (see `06-X64-KVM-HANDOFF.md` Quota gate results). `06-21` NOT STARTED PENDING OWNER REVIEW. `DIST-17`/`DIST-19` remain unticked for `06-24` closure; no push.**

- **Baseline:** `06-19` state machine/client seam and owner x86_64 KVM venue results `366d5f26`; rebased 06-20 host integration was at local `planning/phase-6-decisions-d17-d27` `c6d9d30f`, untouched. Work tree `/Users/neilskinner/code/r9-06-20-live-quota-gate` on branch `fix/06-20-live-quota-gate` from `c6d9d30f`; commits local only, never pushed.
- **Plan/contract:** `06-20-PLAN.md`, `06-20-RED.log`, `.planning/STATE.md`, `docs/mesh/rbac-and-quotas.md`, `06-X64-KVM-HANDOFF.md`.
- **Evidence tier:** deterministic host fixtures/integration and host builds twice; live aarch64 HVF six-guest fixture twice with retained captures. Host evidence is never presented as live evidence, and the live serving-node guests run the native `quotanode` agent linked to the shared `port` transport/runtime/state rather than the kernel `#I` adapter/`ExportInstance` listener path (boundary below).

## Delivered artifacts

- **Live serving-node transport (`port/src/quota_transport.rs`, `#[forbid(unsafe_code)]`):**
  - `DomstateFixture::load` verifies pinned domain/issuer/kid, signed 276-byte membership digest and signature, voters/endpoints, serving credential group `900` WRITE, CRL verification/freshness at the publication timestamp, and server key-to-voter pinning; it derives the actual credential `serving_node_id`.
  - `KernelQuotaLink`/`KernelQuotaLinkFactory` over `mesh::dial` (`#I/tcp`); generic `QuotaLink`/`QuotaLinkFactory` seam for host/live harness.
  - Noise IK handshake with node credential, fresh CRL, current publication, exact `svc://domstate/<domain>/<cluster>` WRITE-scoped envelope, bounded length-prefixed sealed frames (`r9 domstate live frame\0` domain tag), strict inner/outer length and tag checks, bounded endpoint hints and leader redirects (4 attempts), retryable `NoQuorum` reply preservation, request-id reply matching, injected clock/randomness for deterministic tests and userland.
- **Background quota lifecycle (`port/src/quota_runtime.rs`, `#[forbid(unsafe_code)]`):**
  - `QuotaRuntime`/`QuotaLifecycle` drive demand acquisition outside locks, renewal at 10,000 ms lease age or low byte/op headroom, 30,000 ms TTL, 5,000 ms checkpoint cadence, terminal/non-terminal reply classification, and bounded clean shutdown.
  - Lost-reply transport retries keep the exact request id and body (service deduplicates and returns the original lease); `NoQuorum`/rollback-invalid replies refresh the request id/time because they were not committed, avoiding stale frozen clock rollback after another node writes.
  - Shutdown checkpoints before return, retries the same return request id bounded (3 tries), and emits `acquire`/`renew`/`checkpoint`/`return` lifecycle markers; events carry only public owner/lease first-byte/grant data, never keys/tokens/secrets.
- **Shared allowance/FID/child/checkpoint state (`port/src/domain_quota.rs`):**
  - `SwapCheckpointDev` over `#S` raw block device with explicit flush barrier; `BlockCheckpointStore` stays durable-only; checkpoint store I/O runs outside the allowance lock.
  - Service reply status mapping (`no quorum`, `invalid`, `conflict`, `bound exceeded`, etc.), `retire_lease_local`, crash-restart `restore_checkpoint_recovery` under configured owner with full liability window charged and carried as a hold against the next renewal grant; stale replay rejected before mutation.
  - Registry `try_registry_domain_for_node_key` attaches the actual distinct serving node id/incarnation and keeps a configured authority identity immutable; fixture `[0xA1;16]` identity remains only the explicit test/default helper, never the production `quota=` load path.
- **Kernel listener wiring (`port/src/mesh/certified.rs`):**
  - `ExportConfig` gains ordered optional trailing `quota=<absolute-path>`; production `ExportInstance::load` now requires `quota=` and loads the authenticated fixture/config through the publication namespace, attaches the registry-owned shared client with actual node id/incarnation, opens the `#S` checkpoint store through `publication.open_rw`/`devsd::open_swap_device`, runs checkpoint recovery when a snapshot is present (requires configured `owner=`), and queues a `QuotaWorker` job with listener start progress, stop flag, bounded teardown wait, and clean checkpoint/return.
  - `ExportInstance::from_components` remains the explicit test seam; no implicit production fallback table/domain is added. `quota=` parser tests pin quota-last grammar and reject malformed/duplicate/misplaced forms.
- **Live six-guest fixture and gate:**
  - `sys/src/libstd_r9/examples/quotanode`: native serving-node agent (`serve --config --listen`) and witness (`witness STEP ...`) linking the shared `port` transport/runtime/domain/quota-enforcer code over a std TCP link adapter (bounded dial through a helper thread because r9 std has only the kernel 120 s connect deadline, with short failed-endpoint cache), durable `#S/sdF0/data` checkpoints, and a witness scenario covering every required assertion.
  - `gates/mesh/domstate-quota.expect` roles `replica` (three durable-disk domstate replicas), `serving` (A/B clean shutdown), and `witness` (marker/error/prompt checks; host-file replica kill/restart coordination for no-quorum/outage).
  - `nix/gates/domstate-quota-{a64,x64}.sh` replaced exit-2 scaffolds: stage signed fixture + `limits.txt` (`bytes=12000 ops=1200 fids=12`) + two distinct configs (`slot=0/1`, `incarnation=101/202`, `bytes=6000 ops=600 fids=6`, checkpoint `#S/sdF0/data`, owner `1:0:1001`), create three 8 MiB replica disks and two 1 MiB serving checkpoint disks, boot six guests over vde, and fail on panic/service error/missing marker/partial scenario. VDE socket work dir uses short `/tmp/r9-dsq.*`; x64 still validates a short `R9_GATE_OUT` for the venue. `flake.nix` quota apps include `pkgs.vde2` and `R9_VDE_SWITCH`.
  - `xtask/manifests/{arm64/bootfs,amd64/chain}.toml` stage `/arm64/bin/quotanode` and `/amd64/bin/quotanode`; generated `suite.toml` refreshed with `cargo xtask std-upstream-manifest`; existing four-VM domstate gate/scripts untouched.
- **Host tests:**
  - `port/tests/domain_quota.rs` now 12 tests: original host matrix plus live-flight runtime acquire/renew/checkpoint/clean return, lost-reply identical retry/duplicate-lease refusal, `NoQuorum` fresh request-id recovery proving no stale clock rollback, crash-recovery liability hold across renewal, and registry configured-node identity replacement/immutability.
  - `port/tests/quota_live.rs` 6 tests: Noise/auth/scope refusal, malformed/wrong-tag/trailing frames fail closed, NoQuorum preserved, leader redirect and endpoint hint, bounded self-redirect loop, live transport runtime acquisition with actual serving-node id/incarnation asserted on wire and local no-RPC charge, transport outage with existing local allowance/control.
  - Existing `exportfs_rbac_reclaim.rs`/quota/telemetry/exportfs suites retained; `ExportConfig` test literals gained `quota: None`; parser quota tests added.

## RED evidence

`06-20-RED.log` retains the original heavy-congestion host RED assertion and appends three new captured real assertion failures from mutation RED runs on the final tests:
1. `runtime_noquorum_refreshes_request_id_and_never_defaults_to_stale_rollback` fails when `NoQuorum` retry keeps the same stale request id/time (pre-fix liveness bug seen live when node B froze and was rejected as clock rollback after node A renewed).
2. `checkpoint_recovery_charges_liability_and_holds_it_across_renewal` fails with left `(1000, 100)` vs right `(100, 36)` when crash-recovery forgets the renewal liability hold.
3. `transport_refuses_noquorum_malformed_and_wrong_frames_without_granting` fails when the live frame tag check is removed.

## GREEN evidence — host/build twice consecutively on final work tree

Raw logs retained at `/private/var/folders/b_/d_zl68v16258dhmmjqgfqd2w0000gn/T/opencode/q-host-verify-{1,2}/` plus `q-host-verify-{1,2}-summary.log` (driver `run-q-host-verify.sh`); both runs `FAIL=0`.

| Command | Run 1 | Run 2 |
|---|---|---|
| `cargo test -p port --test domain_quota` | 12 passed / 0 failed | 12 passed / 0 failed |
| `cargo test -p port --test quota_enforcer` | 7 passed / 0 failed | 7 passed / 0 failed |
| `cargo test -p port --test quota_enforcer_findings` | 5 passed / 0 failed | 5 passed / 0 failed |
| `cargo test -p port --test exportfs_multi_client` | 29 passed / 0 failed | 29 passed / 0 failed |
| `cargo test -p port --test mesh_telemetry_stress` | 5 passed / 0 failed | 5 passed / 0 failed |
| `cargo test -p port --test quota_live` | 6 passed / 0 failed | 6 passed / 0 failed |
| `cargo test -p r9-domstate` | 3 passed / 0 failed | 3 passed / 0 failed |
| `cargo test --manifest-path sys/src/libstd_r9/examples/domstate/Cargo.toml` | 38 passed / 0 failed (all targets) | 38 passed / 0 failed |
| `cargo test --manifest-path sys/src/libstd_r9/examples/quotanode/Cargo.toml` | build ok / 0 tests | build ok / 0 tests |
| `cargo xtask test-9p` | 1,006 passed / 0 failed (80 blocks) | 1,006 passed / 0 failed (80 blocks) |
| `cargo xtask test` | 6,223 passed / 0 failed / 11 ignored (300 blocks) | 6,223 passed / 0 failed / 11 ignored (300 blocks) |
| `cargo xtask test-user` | 1,364 passed / 0 failed / 2 ignored (58 blocks) | 1,364 passed / 0 failed / 2 ignored (58 blocks) |
| `cargo xtask check` | exit 0 | exit 0 |
| `cargo xtask clippy` | exit 0 | exit 0 |
| `cargo xtask build --arch x86-64 --config q35cpu` | exit 0 | exit 0 |
| `cargo xtask build --arch aarch64 --config virtshell` | exit 0 | exit 0 |

Note: the first matrix attempt exposed a stale generated `xtask/manifests/{amd64,arm64}/suite.toml` after adding `quotanode` to the image manifests; refreshed with `cargo xtask std-upstream-manifest` and both complete runs above are green.

## GREEN evidence — live six-guest aarch64 HVF gate twice consecutively

Both runs used `R9_ACCEL=hvf R9_GATE_OUT="$PWD/target/gates/q-a64-final{1,2}" nix run .#boot-r9-domstate-quota-a64` on the final tree; both exited 0 and printed `== domstate-quota-a64 PASS (hvf)`. Captures retained at `target/gates/q-a64-final1/` and `target/gates/q-a64-final2/` (console logs alongside `.console.log`).

| Artifact (sha256) | Run 1 `q-a64-final1` | Run 2 `q-a64-final2` |
|---|---|---|
| witness.log | `0fec1daefe46baddfdac826ac079ff1f05fdfc79da06665ad85fa741568fffb7` | `ae2f64cf1fd453b2d89a21725f6f28b2c2f2516609789339564ee8239c42acaa` |
| a.log | `b239564514f29d45fd23317e60cdf7941fe3669cbb1c75cec6c8e480fa417d9a` | `1c1e8986b4eaead29d427ba86f4888e4a041c0ab981ac79f966e29f59a28355c` |
| b.log | `f4709dd19c6ab41e7d510321f290c766cb76e5100b73be2e0e5ef20b06675d85` | `daf14054ae24fa0df3a9a356b6fb2ff77d6a46bbb398387e22d5dce990326fcd` |
| console.log | `8d51debd41f534f4c28362daac6903f09dca7e74208d210e2a64520efa8d846b` | `9b964fee4035a14e0a43caccc3a046029d8b7ea6cbe17b46b2fabbf16e365619` |

Run-2 live measurements (`target/gates/q-a64-final2/witness.log`; run-1 values identical except rotating node IDs/lease bytes/capture hashes):
- **Fixture:** three domstate replicas with 8 MiB durable virtio-blk disks at `169.254.9.11-13:17020`; serving A `169.254.9.21:18020` (`quota-a.cfg`, slot 0, incarnation 101, serving node `8b85dfdf4650c69f1d821f644c5249ff`); serving B `169.254.9.22:18020` (`quota-b.cfg`, slot 1, incarnation 202, serving node `4f928e2b5e39522cc61c3c28532be4fc`); witness `169.254.9.30`. Both serving nodes use distinct credentials and per-node 1 MiB `#S/sdF0/data` durable checkpoint disks.
- **Aggregate/overshoot:** service limits `12000 bytes / 1200 ops / 12 FIDs`; two leases `6000/600/6` each saturate the aggregate exactly (`grants=12000/1200/12 limits=12000/1200/12`); `LEASE_COUNT count=1` on each serving node; a third-owner acquire probe on each node is refused `BoundExceeded`; one outstanding lease per owner/node is the demonstrated cross-node overshoot bound.
- **FID headroom/open count:** each node mints its full `fids=6` headroom (open=6, headroom=0, extra mint refused); clunk drops open to 4 and double clunk is refused without count change; policy narrowing (`max=0` and `max=current`) refuses new opens preserving existing open FIDs; detach preserves open count; leaving one used FID per node survives lease expiry/detach; clunk after expiry releases exactly once; session expiry on B releases `released=1`, a second expiry reports `released=0`.
- **Outage/expiry/control/recovery:** replicas 1 and 2 killed (no quorum); both serving nodes spend local allowance to exhaustion (`spent-a=60`, `spent-b=60` 100-byte/10-op operations, plus 1/1 demand spend; subsequent 1-byte data refused); control admitted on both at exhaustion and after 30 s expiry; after restarting the two replicas both nodes renew and resume data via quorum renewal (`quorum-renewal-recovery ok`).
- **Anonymous/congestion:** 32 sessions bind distinct children `0..31`, rebind preserves child, 33rd refused, release reuses child 0 while existing sessions keep children; heavy-congestion anonymous bulk is deferred with `wait_ns=1000000000` (`MAX_SERVER_PACE_NS`), expired-deadline and soft-mount variants refuse `BulkDeniedOnCongestion`, control `ALLOW`.
- **Stale checkpoint/liability:** fresh checkpoint generation observed after recovery; restore charges `liability=4096/64` while replay is refused (`first=ok replay=err`), with lease headroom moving `before=5999/600` → `after=1903/536`; admission of `after_bytes+1` refused and control remains `OK`.
- **Lifecycle:** both serving logs carry `quota-node: serving`, `quota-runtime: acquire`, `renew`, recurring `checkpoint`, clean-shutdown `checkpoint ... shutdown=true`, `return ... ok=true`, and `quota-node: shutdown complete`; no panic/service-error markers.

## Host-vs-live boundary and deviations

- **Live serving-node transport uses shared `port` code through a native guest adapter:** the live six-guest gate runs `quotanode`, which links `port::quota_transport::DomstateTransport`, `port::quota_runtime::QuotaRuntime`, `port::domain_quota::DomainQuotaClient`, and `port::quota_enforcer`, using the std TCP `QuotaLinkFactory` and a file-backed `CheckpointStore` over `#S`. The kernel-only `KernelQuotaLink` (`#I/tcp`), `SwapCheckpointDev` wait/barrier adapter, `ExportInstance::load` listener wiring and `QuotaWorker` stop/join are verified by host/build (`check`/`clippy`/kernel builds) and the new kernel unit tests, but are not the live guest executable path. This boundary is explicit; no claim is made that the kernel listener ran as A/B in the live gate.
- **Production `quota=` config:** `ExportInstance::load` now requires a quota config path; existing export lines without `quota=` fail closed at listener load instead of attaching the fixture `[0xA1;16]` client. Parser remains optional so pure grammar tests and legacy control parsing are unchanged; `docs/mesh/cpu-service.md`/`rbac-and-quotas.md` record the added trailing option.
- **x86_64 KVM quota gate:** **PASSED twice on the x86_64 Linux KVM venue (2027-01-01, `4adb09b1`, `R9_ACCEL=kvm`)** with every witness marker through `quota-witness: PASS` and both serving logs showing `return ... ok=true`. Captures: `target/gates/q64-f1/`, `target/gates/q64-f2/` (in `/home/req/code/wt-quota`). The intermittent shutdown `domain quota: invalid` (clock-rollback race between the two serving nodes' skewed guest clocks) is fixed in `4adb09b1` and pinned by a host test; details in `06-X64-KVM-HANDOFF.md` Quota gate results.
- **Open-FID restart persistence:** used open-FID counts/FID tokens remain shared-client/session state; the fixed 192-byte checkpoint carries byte/op liability only. Recovery charges liability and holds it across the next renewal; open-FID count reconstruction through detached/service records remains outside this plan's proof (still open).
- **CI:** no failing CI job added for quota gates; `.github/workflows/gates.yml` unchanged. Existing four-VM domstate gate/scripts remain intact.
- **Contract closure / Wave 9 continuation:** stop for owner review per `autonomous: false`. `06-21` not started; `DIST-17`/`DIST-19` remain unticked for `06-24`.
