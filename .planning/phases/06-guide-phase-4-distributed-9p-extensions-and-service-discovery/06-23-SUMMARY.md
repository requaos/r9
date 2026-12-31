# Plan 06-23 — Certified BulkPage Multipath over Existing `mesh_route` (`DIST-21`)

**Status (2026-12-31): HOST/BUILD VERIFICATION GREEN TWICE AND a64 MULTIPATH LIVE GATE GREEN TWICE CONSECUTIVELY AT REBASED HEAD; x64 MULTIPATH LIVE GATE PASSED TWICE ON THE x86_64 KVM VENUE (see `06-X64-KVM-HANDOFF.md` Results). `DIST-21` remains unticked for 06-24 closure. No push; owner review required.**

- **Baseline:** `58289e55` (owner-approved 06-16 contract freeze); branch now also carries `origin/main` through `9d477937` (CI/gate, refusal-log, and loopback-user fixes).
- **Verified head:** `a0babd26` on `planning/phase-6-decisions-d17-d27` (rebased onto `9d477937`; not pushed).
- **Plan/contract:** `06-23-PLAN.md`, `06-16-PLAN.md` §§2.7/3.5/4, `docs/protocols/9p2000-aead.md`, `docs/mesh/domstate.md`.

## Delivered artifacts

- **Frozen certified offer/policy:** `CERTIFIED_SERVER_FEATURES = 0x27` (`FEAT_BURST_FENCED_WRITES | FEAT_DATAGRAM_WINDOW | FEAT_SACK_NACK | FEAT_MULTIPATH`), `certified_client_policy(require_multipath, datagram_capable)`, dependency-closure/unknown-bit rejection, and `validate_certified_multipath(...)`.
- **Explicit transport policy:** certified client options (`CertifiedClientOptions`, datagram/required-route configuration) and certified server bootstrap use the `0x27` offer with explicit `TransportConfig::datagram`; multipath without datagram semantics or authenticated routes fails closed, never labelled TCP.
- **Production live carrier and mount wiring:** `#m/ctl mount` accepts a comma-separated `<ip>[,<ip>]` endpoint list (single IP keeps the legacy TCP path), opens the production headers-mode UDP carrier (`#I/udp`, 52-byte `Udphdr`), obtains local node IDs through the factotum protected-profile `localnode role=client|server profile=<name>` RPC, installs two authenticated endpoints, and routes BulkPage traffic with round-robin/affinity/failover while Metadata/Control remains on the primary route. The server binds the primary client endpoint from the first datagram and admits secondary endpoints only after full inner authentication (`RouteTable::admit_authenticated`).
- **Route and reliability integration:** `Mnt`/`ExportSession` route installation gates, certified server offer/datagram/rebind handling, shared replay/retention limits, identical inner-packet failover with fresh outer shims, route-aware BulkPage replies, and duplicate/out-of-window BulkPage RREAD handling that stays on the lossy/ack lane. All replies in multipath mode route through the authenticated route table; non-multipath certified mounts keep legacy lanes.
- **Transport/stack fixes discovered live:** smoltcp fragmentation/reassembly capacity raised in `port/Cargo.toml`; `drive_stack` drains immediate egress/fragment backlog within one drive; ARP neighbor state is re-seeded and processed before releasing `STACK` when `update_ip_addrs` flushes the cache after address removal; client ARP warmup probes both local sources to both endpoints and waits for neighbor resolution.
- **Evidence markers (production code):** client `finish_certified_with_options`/`SealedWriteIo`/`pump_reliability` and server `ExportSession::note_inbound_route`/`route_reply` emit the five required lines:
  - `mesh: multipath offer=0x27 routes=2`
  - `mesh: multipath round-robin route0=<n> route1=<n>`
  - `mesh: multipath affinity stream=<id> route=<r>`
  - `mesh: multipath failover route=<r0>-><r1> inner=identical`
  - `mesh: multipath metadata-control primary`
- **Host pins:** `port/tests/certified_multipath.rs` (8 tests) plus existing `aead_p0_resilience`, `aead_p1_reliability`, `aead_p2_multipath`, `certified_export_parity` retained unchanged; `xtask/src/test9p.rs` registers the new target (39 legs / 78 specs).
- **Live-gate assets:** `gates/mesh/two-vm-multipath.expect`, `nix/gates/mesh-multipath-{a64,x64}.sh`, flake apps `boot-r9-mesh-multipath-{a64,x64}`. The gate transfers `/mnt/arm64/bin/cp` in the background, waits for `STREAM-DONE`, drops the secondary endpoint mid-transfer, verifies all marker lines, compares bytes with `/arm64/bin/hcmp`, then reruns hello-after and prints `MP-OK`.

## RED evidence

`06-23-RED.log` (captured at `58289e55`): baseline certified server bootstrap offered only `FEAT_BURST_FENCED_WRITES` and client selected `TransportConfig::legacy`; temporary behavioral probe failed `baseline_certified_offer_probe` / `baseline_datagram_probe`; existing multipath reliability pins stayed green (9 + 29 passes); final `certified_multipath.rs` failed to compile against baseline missing `CERTIFIED_SERVER_FEATURES`, `certified_client_policy`, and `validate_certified_multipath`. No pre-existing pin was weakened.

## GREEN evidence — host/build twice at `a0babd26`

Both consecutive runs executed the same 17-command block as 06-17 with exit 0 and identical counts; focused certified/transport command passed **66 tests** (aead_p0_resilience 8, aead_p1_reliability 12, aead_p2_multipath 9, certified_export_parity 29, certified_multipath 8). `cargo xtask test-9p`: **976 passed / 0 failed / 0 ignored** across 78 result blocks; `cargo xtask test-user`: **1320 passed / 2 ignored** (50 result blocks); `cargo xtask test`: **6112 passed / 0 failed / 11 ignored** (288 result blocks); `check`, `clippy`, and all four x86-64/aarch64 default/q35cpu/virtshell builds exit 0. Raw logs: `.../opencode/wave6-verify-{1,2}.log` (rebased at `a0babd26`). No pre-existing assertion was weakened.

## Live gates

### Multipath a64 — PASSED twice consecutively at `a0babd26`

```sh
nix run .#boot-r9-mesh-multipath-a64
```

- Logs: `.../opencode/mesh-multipath-a64-rebased-final-{1,2}.log`; saved guest captures `.../mesh-multipath-a64-rebased-final-{1,2}-node-{a,b}.log` (current `target/gates/mesh-multipath-a64/` captures are run 2).
- Venue: two-guest L2 `stream` netdev over HVF (host/TCG/QEMU-class evidence, not physical hardware).
- Both runs emitted the exact required evidence lines from production code:
  - `mesh: multipath offer=0x27 routes=2`
  - `mesh: multipath round-robin route0=1 route1=1`
  - `mesh: multipath affinity stream=43 route=1`
  - `mesh: multipath failover route=1->0 inner=identical`
  - `mesh: multipath metadata-control primary`
- In both runs the secondary L2 endpoint (`169.254.9.11`) was removed mid-transfer, the background `/mnt/arm64/bin/cp` stream completed and printed `STREAM-DONE`, `/arm64/bin/hcmp /tmp/mp.before /tmp/mp.after` printed `BYTES-OK`, hello-after passed, and the gate ended `MP-OK`. The first failover in both runs was the expected `route=1->0` (the dropped secondary route).
- Guest capture SHA-256: run 1 `d00ffe01...a7f3` (node A) / `6837c871...538e` (node B); run 2 `8c6383e3...391f` (node A) / `285c5c18...7f34` (node B); full files retained under the paths above.

### Existing single-path stream regression — PASSED twice at `a0babd26` (not multipath evidence)

```sh
nix run .#boot-r9-mesh-two-vm-stream-a64
```

Two consecutive passes at `a0babd26` (`.../opencode/mesh-stream-a64-rebased-final-{1,2}.log`; captures under `target/gates/mesh-two-vm-stream-a64/`). This gate exercises the existing single-path certified mount/exec path over the L2 stream venue; it does not negotiate/claim certified BulkPage multipath and is not evidence for `DIST-21`.

### Multipath x64 — PASSED twice on the KVM venue (2026-12-31)

```sh
nix run .#boot-r9-mesh-multipath-x64
```

Passed twice consecutively from the clean branch checkout (`e3810548`, `R9_ACCEL=kvm`) with all five required markers on the client and the server offer line, `STREAM-DONE`, `BYTES-OK` and `MP-OK` (captures: `target/gates/x64-kvm-final-2026-12-31/mesh-multipath-x64/run{1,2}/`). The gate fixes are in `e3810548`: the fixture client is invited with the projected policy groups (`cpu_access,compute,import`; a gid-0-only credential failed `bind_certified`), `cp`/`hcmp` are staged into the chain image, and the shared driver uses `R9_IMAGE_ARCH`. The optional `boot-r9-mesh-two-vm-x64` also passed twice. Details in `06-X64-KVM-HANDOFF.md` Results.

No physical-hardware, minimega, or external-network evidence is claimed. Host `MeshPeer`/`RouteTable` tests are host evidence only; reliable ordered TCP was never reported as multipath.

## Limitations and remaining work

- Host/build invariants proved: exact `0x27` offer/closure, required-mount fail-closed on missing features/datagram/routes, round-robin/affinity/failover over authenticated routes, identical sealed inner packets with fresh outer shim, shared replay/retention limits, duplicate-inner rejection, and Metadata/Control staying on the primary route.
- Live a64 evidence proves the production UDP carrier/mount path negotiates two authenticated endpoints, keeps Metadata/Control primary, fails over `route=1->0` on secondary drop, completes the mid-transfer stream, and preserves application bytes. It does not claim physical-hardware or x64 venues.
- Remaining before `DIST-21` closure: the x64 multipath gate has passed twice on the x86_64 KVM venue (2026-12-31); `06-24` closes `DIST-21` after owner review. Wave 7 (`06-18`) has not been started; do not self-approve.

No AI/Claude co-author trailer; branch is not pushed.
