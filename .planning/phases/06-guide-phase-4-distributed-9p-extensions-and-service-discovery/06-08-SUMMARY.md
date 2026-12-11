# Plan 06-08 — two-VM harness and Owner Stop 1: summary

**Status (2026-12-11).**  **The transport gate is green on aarch64;
`DIST-15` Part B's certified-auth half remains open.**  Option 1's
listener/dialer (`#m`), the shared sealed client, the TCP/AEAD mount and
the two-guest gate are in.  The Twrite hang was a kernel-stack overrun
from the ~2 KiB BLAKE3 transcript in `ServerBootstrapDriver`; boxing the
driver fixed it (`06-08-RED.log`).

## Commits

1. `8cf7f79c` — `#m` listener/dialer, shared `finish_mount`, fid-aware
   `ExportVfs::walk`, D-05 epoch tail, devip pre-established read fix.
2. `9c8069fe` — the non-console `BOOT_STAGE` marker (`#m/status` and the
   aarch64 halt dump).
3. `1f182ce5` — **box the bootstrap driver**: the live TWRITE absorb no
   longer overruns the kernel stack.
4. `e6e75d12` — the two-guest gate: `gates/mesh/two-vm-virtionet.expect`,
   the aarch64 and x86_64 wrappers, the flake apps, the two TCG CI jobs,
   the chain image's `hipconfig`, and the regenerated suite manifest.

## The gate

Two slirp guests, no root, no host bridge:

- Node A: `-netdev user,hostfwd=tcp:127.0.0.1:19564-:564`; binds
  `#l`/`#I`, configures 10.0.2.15/24, then `echo export 564 > '#m/ctl'`
  (the write blocks in the kernel serve loop).
- Node B: `-netdev user`; configures 10.0.2.15/24, then
  `echo mount 10.0.2.2 19564 /mnt > '#m/ctl'; /mnt/arm64/bin/rhello`.

The driver is `gates/mesh/two-vm-virtionet.expect`; the wrappers are
`nix/gates/mesh-two-vm-{a64,x64}.sh`; the apps are
`boot-r9-mesh-two-vm-{a64,x64}`; the CI jobs are the same names under
explicit TCG.

## Verification

| Check | Result |
|---|---|
| `boot-r9-mesh-two-vm-a64` | **HVF ×2 and TCG ×2 — PASS**, remote `hello from std on r9: 1 argument(s), pid 11` |
| host-driven TWRITE | `Rwrite` received after the fix |
| `cargo xtask test` | 1,962 passed, 0 failed, 4 ignored — twice after the fix |
| `cargo xtask test-9p` | 24 legs / 346 tests |
| `cargo xtask check` / `clippy` | rc=0 |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| `boot-r9-smoke` | ALL STAGES PASS |
| `boot-r9-mesh-two-vm-x64` | committed for the Linux/CI venue, not run on this Mac |

## Open

- `DIST-15` Part B's **Noise_IKpsk2 + MeshCert + CRL** leg: the gate
  uses the D-16 fixed-secret seam.  The responder/dialer seam is the
  `FactotumRpcChan` trait; the certified variant and `domctl` CA/certs
  and the revocation leg are the remaining work.
- The legacy gateway's live interop and the x86_64 gates are CI tasks.

## Owner Stop 1

`06-OWNER-STOP-1.md` and the regenerated
`06-WAVE-1-PORT-DIFF.patch` carry the cumulative `port/src` diff.  The
new commits are local (not pushed) pending the owner's word.
