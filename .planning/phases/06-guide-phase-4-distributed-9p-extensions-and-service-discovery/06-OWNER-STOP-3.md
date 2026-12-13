# Phase 6 — Owner Stop 3 (Wave 3)

**Date:** 2026-12-13.  **Status: CLEARED by the owner.**
**Scope:** plans 06-12, 06-13.
**Commits:** `70a119ea` (06-12), `4fec24a4`, `3e0150ba`, `b837052b`
(06-13 pre-start gates), `7f8bbb15`, `fa944a80`, `f8961b84`, `fa1461e8` (06-13).
Merged to `origin/main` at `fa1461e8`.

**Read this with:** `06-13-SUMMARY.md`, `06-13-RED.log` and
`06-WAVE-3-PORT-DIFF.patch` (the four Wave 3 `port/src/` commits).

## What is green

- `beacon` and `discover` (`#![forbid(unsafe_code)]`, standalone
  workspaces) pass all eight matrix invariants on the host: the exact
  208-byte `MeshBeaconV1` and all 1,664 one-bit flips, the 4-node relay
  flood/hop decrement/60 s duplicate cache, 1-RTT
  `Noise_IKpsk2`/`MeshCert`, the group ACL, the 30 s/330 s staged
  degrade and alternate-route recovery without re-key, the Roaring CRL
  prune and the roaming rebind with a forged-endpoint refusal.
- `cargo xtask test-user` (beacon 7, discover 11, both host shells),
  `cargo xtask check` / `clippy`, `cargo xtask test` (RC=0),
  `threat_model` 10/10, both arches via `cargo xtask std`,
  `boot-r9-smoke` **PASS**, and `boot-r9-mesh-two-vm-stream-a64`
  **PASS**.
- Both programs are staged in the amd64 chain and arm64 bootfs
  manifests; `suite.toml` is regenerated; the flake apps and CI jobs are
  wired.

## Owner-accepted open harness defect

The live two-VM discovery gate (`boot-r9-mesh-discovery-{a64,x64}`)
is **RED at the kernel `#m` mount**: A prints `mesh: announce ok` and
both guests report `link: 1`, but B's `mesh: dialing` never reaches A's
`mesh: incoming call accepted` and the mount times out.  The same A/B
image, feed shape and QEMU stream venue pass the existing 2-VM stream
gate.  This is recorded as an **open harness defect**, not a defect in
the beacon/discovery wire or host logic.

The owner cleared Wave 3 on the host evidence above and ticked
`DIST-09`, `DIST-10` and `DIST-11`.  Wave 4 (`06-14`, `aead_pager`)
may start; the discovery CI jobs are deferred until the harness defect
is fixed.

## Owner decision

Host evidence accepted; live two-VM discovery leg recorded as an open
harness defect; Wave 3 cleared and the three requirements ticked.
