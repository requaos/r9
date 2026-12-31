# Plan 06-23 — Certified BulkPage Multipath over Existing `mesh_route` (`DIST-21`)

**Status (2026-12-31): HOST IMPLEMENTATION + HOST/BUILD VERIFICATION GREEN TWICE; live multipath gates UNRUN/SKIPPED because production datagram/endpoint wiring and required evidence markers are not yet implemented. `DIST-21` remains unticked. No push; owner review required.**

- **Baseline:** `58289e55` (owner-approved 06-16 contract freeze).
- **Verified head:** `0e8c13ff` on `planning/phase-6-decisions-d17-d27` (not pushed).
- **Plan/contract:** `06-23-PLAN.md`, `06-16-PLAN.md` §§2.7/3.5/4, `docs/protocols/9p2000-aead.md`, `docs/mesh/domstate.md`.

## Delivered artifacts

- **Frozen certified offer/policy:** `CERTIFIED_SERVER_FEATURES = 0x27` (`FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH`), `certified_client_policy(require_multipath, datagram_capable)`, dependency-closure/unknown-bit rejection, and `validate_certified_multipath(negotiated, datagram, routes, required)`.
- **Explicit transport policy:** certified client options (`CertifiedClientOptions`, datagram/required-route configuration) and certified server bootstrap use the `0x27` offer with explicit `TransportConfig::datagram`; multipath without datagram semantics or authenticated routes fails closed, never labelled TCP.
- **Route integration:** `Mnt`/`ExportSession` route installation gates (empty/unauthenticated route set fails closed when required); certified server offer/datagram/rebind handling; rebind rechecks required features and route state. Reuses existing `port/src/mesh_route.rs` (no second scheduler or transport format).
- **Host pins:** `port/tests/certified_multipath.rs` (8 tests) plus existing `aead_p0_resilience`, `aead_p1_reliability`, `aead_p2_multipath`, `certified_export_parity` retained unchanged; `xtask/src/test9p.rs` registers the new target (39 legs / 78 specs).
- **Live-gate assets (not claimed green):** `gates/mesh/two-vm-multipath.expect`, `nix/gates/mesh-multipath-{a64,x64}.sh`, flake apps `boot-r9-mesh-multipath-{a64,x64}` (x64 app in the x86_64-linux section). Shell drivers pass `bash -n`; the expect driver sources its common library for the non-multipath venue refusal.

## RED evidence

`06-23-RED.log` (captured at `58289e55`): baseline certified server bootstrap offered only `FEAT_BURST_FENCED_WRITES` and client selected `TransportConfig::legacy`; temporary behavioral probe failed `baseline_certified_offer_probe` / `baseline_datagram_probe`; existing multipath reliability pins stayed green (9 + 29 passes); final `certified_multipath.rs` failed to compile against baseline missing `CERTIFIED_SERVER_FEATURES`, `certified_client_policy`, and `validate_certified_multipath`. No pre-existing pin was weakened.

## GREEN evidence — host/build twice at `0e8c13ff`

Both consecutive runs executed the same 17-command block as 06-17 with exit 0 and identical counts; focused certified/transport command passed **66 tests** (aead_p0_resilience 8, aead_p1_reliability 12, aead_p2_multipath 9, certified_export_parity 29, certified_multipath 8). `cargo xtask test-9p`: **976 passed / 0 failed / 0 ignored** across 78 result blocks; `cargo xtask test-user`: 1319 passed / 2 ignored; `cargo xtask test`: 6111 passed / 0 failed / 11 ignored; `check`, `clippy`, and all four x86-64/aarch64 default/q35cpu/virtshell builds exit 0. Raw logs: `.../opencode/wave6-verify-{1,2}.log`.

## Live gates

### Existing single-path stream regression — PASSED twice (not multipath evidence)

```sh
nix run .#boot-r9-mesh-two-vm-stream-a64
```

Two consecutive passes at `0e8c13ff` (`.../opencode/mesh-stream-a64-live-{1,2}.log`, captures under `target/gates/mesh-two-vm-stream-a64/`). This gate exercises the existing single-path certified mount/exec path over the L2 stream venue; it does not negotiate/claim certified BulkPage multipath and is not evidence for `DIST-21`.

### Multipath live gates — SKIPPED / UNRUN

```sh
nix run .#boot-r9-mesh-multipath-a64
nix run .#boot-r9-mesh-multipath-x64
```

- The a64 gate is **not runnable yet**: the production `#m/ctl mount` path still uses legacy certified options and does not install two authenticated datagram endpoints or run the live UDP datagram carrier, and no production code emits the gate's required evidence lines (`mesh: multipath offer=0x27 routes=2`, `mesh: multipath round-robin route0=… route1=…`, `mesh: multipath affinity stream=… route=…`, `mesh: multipath failover route=…->… inner=identical`, `mesh: multipath metadata-control primary`). Running it would fail before evidence; it is recorded SKIPPED/unrun, not pass.
- The x64 gate is additionally unavailable on this `aarch64-darwin` host (`boot-r9-mesh-multipath-x64` is defined only in the `x86_64-linux` flake section).
- `nix run .#boot-r9-mesh-two-vm-x64` is likewise SKIPPED on this host (x86_64-linux-only app).

No live multipath, minimega, or physical-network evidence is claimed. Host `MeshPeer`/`RouteTable` tests are host evidence only; reliable ordered TCP was never reported as multipath.

## Limitations and remaining work

- Host invariants proved: exact `0x27` offer/closure, required-mount fail-closed on missing features/datagram/routes, round-robin/affinity/failover over authenticated routes, identical sealed inner packets with fresh outer shim, shared replay/retention limits, duplicate-inner rejection, and Metadata/Control staying on the primary route.
- Remaining before `DIST-21` closure: wire real production certified datagram carrier + authenticated endpoint-list installation into the live mount/rebind path and emit the required evidence markers; then run both multipath live gates twice on available venues (a64 here, x64 on x86_64-linux) and record captures. `06-24` owns final requirement closure.

No AI/Claude co-author trailer; branch is not pushed.
