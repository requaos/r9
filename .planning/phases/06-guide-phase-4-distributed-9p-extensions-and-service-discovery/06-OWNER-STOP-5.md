# Phase 6 — Owner Stop 5 (Wave 6 review)

**Date:** 2026-12-31. **Status: AWAITING OWNER REVIEW — not self-approved; no push.**
**Scope:** Wave 6 plans `06-17` (durability barriers, `DIST-17`/`DIST-18`) and `06-23` (certified BulkPage multipath, `DIST-21`).
**Branch:** `planning/phase-6-decisions-d17-d27`, rebased onto `origin/main` `9d477937`, verified code head `a0babd26` (ahead of origin; not pushed).
**Baseline:** `58289e55` (06-16 contract freeze approved); rebased work also includes `origin/main` CI/gate fixes through `9d477937` (`fix(mesh)` accepted-refusal logging, `fix(aeadloop)` fixed-user loopback attach).

## What is ready for review

1. **06-17 durability implementation** — fd 52 `SYNC` ABI + std `fsync`/`datasync`; `DEV_MNT`/`DEV_SD` routing; `SdDurability` capability matrix with real virtio FLUSH/write-through and explicit unsupported backends; `venti::blockdev::{DurabilityCapability, DurableBlockDevice, require_durable}`; Fossil/Venti `FileBlockDev` + `fossilsrv::Handler::sync`; local-extended `devmnt` fenced sync with lease-revoke callback servicing/pumping; opt-in `fstest --durability-probe/--durability-verify`; forced power-cut gate harness and `docs/architecture/storage-durability.md`.
2. **06-17 live evidence** — `nix run .#boot-r9-durability-powerfail-a64` passed twice consecutively at `a0babd26` over all 16 cases (writeback/FLUSH + write-through × 8 cut points), identical matrix SHA-256 `aeab36deb6e2dff00ca3263669a448ab5a70d193dcbf8d165f77c4ef1c510fd7`; logs `.../opencode/durability-a64-rebased-final-{1,2}.log`, matrix TSVs `.../opencode/durability-a64-rebased-matrix-{1,2}.tsv`, captures under `target/gates/durability-powerfail-a64/`.
3. **06-23 multipath implementation + live wiring** — certified `0x27` server offer and policy, explicit datagram transport validation, required-multipath fail-closed route installation on `Mnt`/`ExportSession`, certified rebind checks, reuse of `mesh_route`, production headers-mode UDP carrier, `#m/ctl mount` comma-separated endpoint list, factotum `localnode` RPC identity, authenticated endpoint admission, route-aware reply/markers, ARP neighbor restoration across address removal, and 8 new host pins (`certified_multipath.rs`) preserving all existing multipath/transport/export pins.
4. **06-23 live evidence** — `nix run .#boot-r9-mesh-multipath-a64` passed twice consecutively at `a0babd26`: two authenticated L2 endpoints, all five required marker lines (including `mesh: multipath failover route=1->0 inner=identical` after dropping the secondary endpoint), background `/mnt/arm64/bin/cp` transfer completed (`STREAM-DONE`), `hcmp` confirmed `BYTES-OK`, hello-after and `MP-OK` passed. Logs `.../opencode/mesh-multipath-a64-rebased-final-{1,2}.log`; captures `.../mesh-multipath-a64-rebased-final-{1,2}-node-{a,b}.log`.
5. **Evidence records** — `06-17-SUMMARY.md`, `06-23-SUMMARY.md`, `06-17-RED.log`, `06-23-RED.log`, `docs/architecture/storage-durability.md`.

## Verified host/build evidence (twice consecutively at `a0babd26`)

All 17 plan commands exited 0 in both runs with identical results: focused durability suites (`durability_barrier` 8, `devsd_tests` 28, `virtio_blk_tests` 21, `nvme_tests` 21, `venti blockdev` 5, fossilsrv 15, ventisrv 21), focused certified/transport suites (66 passed: 8/12/9/29/8), `cargo xtask test-9p` 976 passed / 78 result blocks, `cargo xtask test-user` 1320 passed / 2 ignored (50 blocks), `cargo xtask test` 6112 passed / 0 failed / 11 ignored (288 blocks), `check`/`clippy`, and all four x86-64/aarch64 builds. Logs: `.../opencode/wave6-verify-{1,2}.log`.

## Live gates and explicit skips

- **a64 durability power-cut:** **PASSED twice** at `a0babd26` (`durability-a64-rebased-final-{1,2}.log`; matrix TSVs `durability-a64-rebased-matrix-{1,2}.tsv`, 17 rows / 16 data rows, identical SHA-256 `aeab36de…0fd7`). QEMU forced kills only; no physical-hardware claim.
- **x64 durability power-cut:** **SKIPPED** — `nix run .#boot-r9-durability-powerfail-x64` requires x86_64-linux; this host is aarch64-darwin. Must run twice on x86_64-linux/KVM before closure.
- **a64 existing stream regression:** **PASSED twice** at `a0babd26` (`mesh-stream-a64-rebased-final-{1,2}.log`) — single-path certified mount/exec only, **not** multipath evidence.
- **a64 multipath live gate:** **PASSED twice consecutively** at `a0babd26` (`mesh-multipath-a64-rebased-final-{1,2}.log`) — production two-endpoint authenticated UDP carrier, round-robin/affinity, first failover `1->0` on secondary drop with identical inner packets, Metadata/Control primary, mid-transfer background stream completed, byte comparison passed, hello-after and `MP-OK` passed. QEMU/HVF L2 venue only; no physical-network claim.
- **x64 multipath live gate:** **SKIPPED** — `boot-r9-mesh-multipath-x64` is x86_64-linux-only; unavailable on this aarch64-darwin host. Must run twice on x86_64-linux/KVM before closure.
- **x64 stream regression:** **SKIPPED** — x86_64-linux-only flake app.

## Open items / decisions requested

1. **Review and approve Wave 6** (or reject with required revisions), including the `origin/main` rebase through `9d477937` and restored merge-resolved branch content at `a0babd26`.
2. **Decide how to handle the remaining live-evidence gaps before Wave 7:** (a) `06-23` x64 multipath gate needs an x86_64-linux host, and (b) `06-17` x64 QEMU power-cut gate needs an x86_64-linux host. `DIST-17`, `DIST-18`, and `DIST-21` are intentionally unticked; `06-24` owns final closure, and `06-18` (Wave 7 consensus core) has not been started.
3. **No push has been performed.** Awaiting owner direction; no AI/Claude attribution trailers were added.
