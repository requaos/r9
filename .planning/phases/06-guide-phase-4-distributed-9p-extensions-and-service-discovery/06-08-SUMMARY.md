# Plan 06-08 — two-VM harness and Owner Stop 1: summary

**Status (2026-12-10).**  **BLOCKED before implementation.**  The
two-VM `9P2000.aead` gate cannot pass because the in-kernel 9P TCP
listener and the `devmnt` TCP/AEAD mount path were deferred out of
06-06 and do not exist in the tree.  This plan's harness scripts, flake
apps and CI jobs are therefore not added; committing them would red
`main`/CI against the Golden Invariant.  `06-08-RED.log` records the
gap and puts the landing-order choice to the owner.

## What Wave 1 delivered (06-02 … 06-07)

| Plan | Requirement | State |
|---|---|---|
| 06-02 | `USER-05` (aarch64) | ticked; `factotumtest` 12/12 in `boot-r9-std-a64` |
| 06-03 | `DIST-13` | ticked; multi-lane wire, two-stage MAC, sentinels, TLVs |
| 06-04 + 06-05 | `DIST-14` | ticked; `Noise_IKpsk2`, `MeshCert`/CRL, `domctl` |
| 06-06 | `DIST-15` Part A | responder + bootstrap drivers + callback demux + poll hook; TCP/mesh `devmnt` and the listener adapter deferred |
| 06-07 | `DIST-07` | ticked; legacy gateway, `RFNOLEGACY` bit 18, N10 record; x86_64 interop gate committed for CI |
| 06-08 | `DIST-15` Part B | **blocked** on the missing listener/AEAD mount path |

## Verification standing at this stop

| Check | Result |
|---|---|
| `cargo xtask test` | 1,962 passed, 0 failed, 4 ignored — twice |
| `cargo xtask test-9p` | 24 legs / 346 tests — twice |
| `cargo xtask check` / `clippy` | rc=0 — twice; both arch clippy legs rc=0 |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| `boot-r9-smoke` | ALL STAGES PASS |
| `boot-r9-std-a64` | ALL STAGES PASS, `factotumtest: PASS 12 checks` |
| `boot-r9-legacy-9p-x64` | committed, not run (x86_64-Linux venue) |
| two-VM gate | not written; blocked (see `06-08-RED.log`) |

## Why no harness files

The plan's `gates/mesh/two-vm-virtionet.expect`,
`nix/gates/mesh-two-vm-{x64,a64}.sh`, flake apps and CI jobs encode a
test that must boot Node A's AEAD service.  With no such service the
test fails at its first stage, and a failing app/job on `main` is the
one thing the standing rules forbid.  The topology and the exact
Node A/B commands are recorded in `06-08-RED.log` and
`06-OWNER-STOP-1.md` so the implementation plan can pick them up
unchanged.

## Next

Owner Stop 1 (`06-OWNER-STOP-1.md`, `06-WAVE-1-PORT-DIFF.patch`).  Work
pauses until the owner chooses one of the three landing orders in
`06-08-RED.log`.  No push.
