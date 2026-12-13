# Phase 6 — Owner Stop 3 (Wave 3)

**Date:** 2026-12-13.  **Status: OPEN — the two-VM discovery gate is RED;
Wave 3 is not complete and Wave 4 must not start.**

**Read this with:** `06-13-SUMMARY.md`, `06-13-RED.log` and
`06-WAVE-3-PORT-DIFF.patch` (the four Wave 3 `port/src/` commits:
`70a119ea`, `4fec24a4`, `3e0150ba`, `b837052b`).

## What is green

- **`beacon` and `discover` pure cores** (`#![forbid(unsafe_code)]`,
  standalone workspaces) pass every matrix pin: the exact 208-byte
  `MeshBeaconV1` round trip and all 1,664 one-bit flips, the 4-node
  relay flood + 60 s duplicate cache + outer hop decrement, the 1-RTT
  `Noise_IKpsk2`/`MeshCert` ingress, the group ACL, the 30 s/330 s
  staged degrade and alternate-route recovery without re-key, the
  Roaring CRL prune and the roaming rebind with a forged-endpoint
  refusal.
- Both shells build for `aarch64` and `x86-64` via `cargo xtask std`;
  `cargo xtask test-user` registers 7 beacon + 11 discover tests and
  builds both host shells.
- `cargo xtask check` / `clippy`, `cargo xtask test` (RC=0),
  `threat_model` **10/10**, `boot-r9-smoke` **PASS**, and the existing
  `boot-r9-mesh-two-vm-stream-a64` **PASS**.
- The manifests stage both programs, `suite.toml` is regenerated, the
  flake apps and CI jobs are wired.

## The blocker (RED)

`boot-r9-mesh-discovery-a64` fails at the kernel mount:

- A prints `mesh: announce ok conv=0; waiting for a call` and both
  guests report `link: 1` on `/net/ether0/ifstats`;
- B's `mesh: dialing 169.254.9.1!564` never reaches A
  (`mesh: incoming call accepted` is absent) and the kernel retries
  until the gate times out;
- the same A/B binary, image, feed shape and QEMU stream venue pass in
  `boot-r9-mesh-two-vm-stream-a64`, so the failure is isolated to the
  discovery gate's two-guest accept path rather than to the beacon /
  discovery wire or host logic.

The exact diagnostics attempted: proper Rust `ramfs` mount (the
existing gate's `ramfs /tmp` operand is invalid after Phase 12; fixed),
feeds before/after the export, 2-VM MACs, `meshscale` via `-append` and
via `/env`, the control script removed, the kernel mount target moved
from `/n/remote` to `/mnt`, and B's namespace binds removed.  None
changed the accept result.

## Owner decision requested

1. Whether to accept the green host evidence (all eight matrix
   invariants + both arches + smoke + the existing certified 2-VM
   stream gate) and clear Wave 3 with the two-VM discovery leg recorded
   as an open harness defect, **or**
2. direct a focused kernel diagnosis of the `#I/tcp` accept path in the
   discovery gate's two guests (A's `#m` listener) before Wave 4.

`DIST-09`, `DIST-10` and `DIST-11` are deliberately **not ticked**.
Do **not** start `06-14` (`aead_pager`) until this stop is cleared.
