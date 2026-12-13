# Phase 6 — Owner Stop 3 (Wave 3)

**Date:** 2026-12-13.  **Status: CLEARED by the owner.**
**Scope:** plans 06-12, 06-13.
**Commits:** `70a119ea` (06-12), `4fec24a4`, `3e0150ba`, `b837052b`
(06-13 pre-start gates), `7f8bbb15`, `fa944a80`, `f8961b84`, `fa1461e8` (06-13),
`f3838678` (06-13 live-gate close-out).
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

## Harness defect — CLOSED (2026-12-13)

The live two-VM discovery gate is **GREEN** on HVF ×2 and TCG.  The
defect was in the harness and in the mesh exporter's reconnect path, not
in the beacon/discovery wire logic (the host pins were green throughout):

- A's PTY drain plus the `R9_A_READY`/`R9_STOP` handshake;
  `/proc/$bpid/note` for the beacon stop; the two-argument
  `ipifc remove` and a direct `ipifc add` to the bound
  `/net/ipifc/0/ctl` for the roam address; explicit `/env/meshscale`;
  `/n/remote/lib/namespace`; the non-transitional x64 NIC.
- `beacon`/`discover` factotum RPC reads are ≥64 bytes (factotum's
  `MIN_RPC_READ`); discover drives the server's plain
  `Tversion`/`Tauth`/`Twrite`/`Tread` aead bootstrap through `r9-9p`,
  accepting the Rversion epoch tail and the page-padded `Rread`, and
  decodes `ok done ok|revoked`.
- The mesh exporter keeps one `ExportSession` per authenticated peer
  node, adopts the new Noise transport on reconnect, issues its
  capability token in `EXT_CAP_TOKEN` on new-fid replies, seals those
  with the fid's stateful handle, and answers the plain `Treclaim`
  (`handle[8] epoch[2] token[32]`).  The `ExportSession` is heap-held in
  the bootstrap and the kernel stack is 12 pages on both arches.
- The gate schedule gives an unhealthy-only first outage, a dead second
  outage and a later roam outage; the B assertions use ordered log
  offsets (`wait_marker`) so the relay/probe console flood cannot skip a
  stage, and the CRL revoke is matched from before the write.

Live evidence (2026-12-13): `nix run .#boot-r9-mesh-discovery-a64`
**PASS** (HVF run 1 and run 2), `R9_ACCEL=tcg nix run
.#boot-r9-mesh-discovery-a64` **PASS**, and
`boot-r9-mesh-two-vm-stream-a64` **PASS**.  The discovery CI jobs
`boot-r9-mesh-discovery-{a64,x64}` are re-enabled under explicit TCG.

## Owner decision

Host evidence accepted; the live two-VM discovery leg is green and the
harness defect is CLOSED.  Wave 3 is cleared and the three requirements
are ticked.
