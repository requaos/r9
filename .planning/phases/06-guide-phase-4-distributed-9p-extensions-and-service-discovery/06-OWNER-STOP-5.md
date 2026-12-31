# Phase 6 — Owner Stop 5 (Wave 6 review)

**Date:** 2026-12-31. **Status: AWAITING OWNER REVIEW — not self-approved; no push.**
**Scope:** Wave 6 plans `06-17` (durability barriers, `DIST-17`/`DIST-18`) and `06-23` (certified BulkPage multipath, `DIST-21`).
**Branch:** `planning/phase-6-decisions-d17-d27` at verified head `0e8c13ff` (ahead of origin; not pushed).
**Baseline:** `58289e55` (06-16 contract freeze approved).

## What is ready for review

1. **06-17 durability implementation** — fd 52 `SYNC` ABI + std `fsync`/`datasync`; `DEV_MNT`/`DEV_SD` routing; `SdDurability` capability matrix with real virtio FLUSH/write-through and explicit unsupported backends; `venti::blockdev::{DurabilityCapability, DurableBlockDevice, require_durable}`; Fossil/Venti `FileBlockDev` + `fossilsrv::Handler::sync`; local-extended `devmnt` fenced sync with lease-revoke callback servicing/pumping; opt-in `fstest --durability-probe/--durability-verify`; forced power-cut gate harness and `docs/architecture/storage-durability.md`.
2. **06-17 live evidence** — `nix run .#boot-r9-durability-powerfail-a64` passed twice consecutively at `0e8c13ff` over all 16 cases (writeback/FLUSH + write-through × 8 cut points), identical matrix SHA-256 `aeab36deb6e2dff00ca3263669a448ab5a70d193dcbf8d165f77c4ef1c510fd7`; captures under `target/gates/durability-powerfail-a64/`.
3. **06-23 host implementation** — certified `0x27` server offer and policy, explicit datagram transport validation, required-multipath fail-closed route installation on `Mnt`/`ExportSession`, certified rebind checks, reuse of `mesh_route`, and 8 new host pins (`certified_multipath.rs`) preserving all existing multipath/transport/export pins.
4. **Evidence records** — `06-17-SUMMARY.md`, `06-23-SUMMARY.md`, `06-17-RED.log`, `06-23-RED.log`, `docs/architecture/storage-durability.md`.

## Verified host/build evidence (twice consecutively at `0e8c13ff`)

All 17 plan commands exited 0 in both runs with identical results: focused durability suites (`durability_barrier` 8, `devsd_tests` 28, `virtio_blk_tests` 21, `nvme_tests` 21, `venti blockdev` 5, fossilsrv 15, ventisrv 21), focused certified/transport suites (66 passed: 8/12/9/29/8), `cargo xtask test-9p` 976 passed / 78 result blocks, `cargo xtask test-user` 1319 passed / 2 ignored, `cargo xtask test` 6111 passed / 0 failed / 11 ignored, `check`/`clippy`, and all four x86-64/aarch64 builds. Logs: `.../opencode/wave6-verify-{1,2}.log`.

## Live gates and explicit skips

- **a64 durability power-cut:** **PASSED twice** (`durability-a64-live-19.log`, `-20.log`; 16/16 matrix rows both runs). QEMU forced kills only; no physical-hardware claim.
- **x64 durability power-cut:** **SKIPPED** — `nix run .#boot-r9-durability-powerfail-x64` requires x86_64-linux; this host is aarch64-darwin. Must run twice on x86_64-linux/KVM before closure.
- **a64 existing stream regression:** **PASSED twice** (`mesh-stream-a64-live-1.log`, `-2.log`) — single-path certified mount/exec only, **not** multipath evidence.
- **x64 stream regression:** **SKIPPED** — x86_64-linux-only flake app.
- **multipath live gates (`boot-r9-mesh-multipath-a64`, `-x64`): SKIPPED/UNRUN** — production `#m/ctl mount`/datagram carrier and authenticated endpoint-list wiring are not yet live and the gate's required evidence markers are not emitted. Scripts parse but running would fail before evidence; no live multipath result is claimed.

## Open items / decisions requested

1. **Review and approve Wave 6 host work** (or reject with required revisions).
2. **Decide how to handle the two live-evidence gaps before Wave 7:** (a) `06-23` needs production live datagram/endpoint carrier wiring + multipath gates run twice, and (b) `06-17` x64 QEMU power-cut gate needs an x86_64-linux host. `DIST-17`, `DIST-18`, and `DIST-21` are intentionally unticked; `06-18` (Wave 7 consensus core) has not been started.
3. **No push has been performed.** Awaiting owner direction; no AI/Claude attribution trailers were added.
