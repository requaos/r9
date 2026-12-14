# Phase 6 — Owner Stop 4 (closing review)

**Date:** 2026-12-13
**Plan:** `06-14` — `BulkPage` sealed-frame demand pager (`DIST-16`)
**Branch:** `phase-06/aead-pager` (worktree `.worktrees/phase-06-aead-pager`)
**State:** implementation complete, verification green twice, **not pushed**.
**Cleared (2026-12-13):** the owner approved merging `phase-06/aead-pager`
into `main`; the pin 8 exec-over-`BulkPage` wiring is accepted as a tracked
follow-up.  No push.

## Addendum (2026-12-13, later) — pin 8 follow-up landed

Branch `phase-06/bulkpage-remote-exec` (worktree
`.worktrees/phase-06-bulkpage-remote-exec`) closes the follow-up:
`exportfs` sends page-aligned `Rread` replies on `MeshLane::BulkPage`;
`devmnt`/`aead_loop` stage their ciphertext into `SealedSegmentPager`s
without RX decryption; and `sys_exec` on a `DEV_MNT` AEAD mount stages the
binary's `Exec`/`Rodata` pages, registers them, and faults them in lazily
through `pager_bridge` + `aead_fault`.  Node B now prints
`mesh: bulkpage exec staged mount=0 pages=45` and
`mesh: bulkpage fault pid=51 va=0x10000` before `hello from std`, and the
rekey gate drains the staged text before scrubbing generation 0.  Host pin:
`aead_exportfs_bulkpage_rread_stages_sealed_and_fault_decrypts`.  All
verification (check, clippy, test, test-9p, test-user, both builds, stream,
rekey, discovery, smoke) is green twice consecutively; details and commit
hashes are in `06-14-SUMMARY.md` §06-15.  **§15.C pin 8 is 100% CLOSED.**

## What is ready for review

1. **`ds/src/aead_pager.rs`** — `#![forbid(unsafe_code)]`.  The ticket state
   machine (`EMPTY -> SEALED -> DECRYPTING -> RESIDENT`), the in-flight
   quiescence + retiring-generation drain, and the abort sweep.  Zero new
   unsafe in `ds/`; `tpht` and `setops_simd` remain the only unsafe modules.
2. **`port/src/pager_bridge.rs`** — `#![forbid(unsafe_code)]`.  Staging of
   verified `BulkPage` ciphertext, the materializer at `1 + 64i`, the
   process/VA pager registry, and `drain_mount_generation`.
3. **`port/src/{chan/transport.rs,devmnt.rs,aead_loop.rs,exportfs.rs}`** —
   the `rekey_step_with_drain` seam.  The drain runs with the retiring
   generation's still-live RX keys, before `handle_marker` zeroizes them.
4. **`{x86_64,aarch64}/src/aead_fault.rs` + `fault.rs`** — the audited
   dual-path store, SIMD scrub, x86_64 AVX2/SSE2/scalar CPUID choice,
   aarch64 `DC CVAU/IC IVAU` maintenance, and the pager-first fault hook.
5. **`migd`** — `DsAeadPager` over the live table with byte-and-counter
   parity against `MockAeadPager`.
6. **Gates** — the two-VM stream, rekey, discovery and smoke gates all
   green; the two-VM scripts assert
   `mesh: bulkpage pager selftest ok faults=1 drained=1` on both guests.
7. **Records** — `06-14-SUMMARY.md`, `06-14-RED.log`,
   `06-WAVE-4-PORT-DIFF.patch` (833 lines, six `port/src` files),
   `UNSAFE-AUDIT.md` delta, `HowItWorks.md`, `REQUIREMENTS.md`,
   `ROADMAP.md`, `STATE.md`.

## Evidence

- RED: `06-14-RED.log` (the pin does not compile before the module/seam).
- GREEN: `port/tests/aead_pager_test.rs` — both pins pass on the default and
  scalar-backend legs of `cargo xtask test-9p` (34 legs, 426 passed).
- `cargo xtask test`: 3,032 passed / 0 failed / 6 ignored.
- `cargo xtask test-user`: 643 passed / 0 failed.
- migd: 19 passed / 0 failed.
- Both kernel builds: aarch64 `virtshell`, x86_64 `q35cpu`.
- All four gates pass twice consecutively; aarch64 logs retain the in-guest
  pager self-test line.

## Decisions requested

1. **Approve the push** of `phase-06/aead-pager` (no push has been run).
2. **Pin 8 scope.**  The mount/remote-exec gate is green on aarch64 and
   the sealed-frame CAS/store/scrub/drain are proven in-guest on real
   frames.  The one step not yet wired is making the **mounted binary's own
   bytes** arrive as staged `BulkPage` frames and registering the exec text
   segment with `pager_bridge` so `rhello`'s text faults decrypt lazily.
   Today those bytes travel the Metadata `Rread` path.  Options:
   - accept the current split (pins 6–7 + in-guest proof) and file the
     exec-over-`BulkPage` wiring as a follow-up, or
   - hold Stop 4 open until that wiring lands (server `Rread` on
     `BulkPage`, client staging into a mount pager, `ByteBacking::Sealed`,
     exec text registration).
   The summary records this as an open item rather than a completed claim.
3. **Phase 6 closure.**  `DIST-01`..`DIST-16` are ticked and the plan is
   checked in `ROADMAP.md`; the phase checkbox itself is left for the owner
   at this stop.

## Reproduce

```sh
cd .worktrees/phase-06-aead-pager
nix develop --command cargo xtask check
nix develop --command cargo xtask clippy
nix develop --command cargo xtask test
nix develop --command cargo xtask test-9p
nix develop --command cargo xtask test-user
nix develop --command cargo test --manifest-path sys/src/libstd_r9/examples/migd/Cargo.toml
nix develop --command cargo xtask build --arch aarch64 --config virtshell
nix develop --command cargo xtask build --arch x86-64 --config q35cpu
nix run .#boot-r9-mesh-two-vm-stream-a64
R9_GATE_OUT=/tmp/r9rk nix run .#boot-r9-mesh-two-vm-stream-rekey-a64
R9_GATE_OUT=/tmp/r9disc nix run .#boot-r9-mesh-discovery-a64
nix run .#boot-r9-smoke
```

Worktree note: the rekey/discovery gate-out paths under this worktree exceed
QEMU's 104-byte Unix-socket `sun_path` limit, hence the `/tmp` override.  No
`nix/gates` or `flake.nix` file was changed (the scope boundary forbids it);
on `main` the default paths are short enough.

## Scope confirmation

No software RAM encryption, `PKEY`/`WRPKRU`, `RFCKEY` or shadow frames.  No
changes to `xtask/manifests/*`, `nix/gates/*`, `flake.nix`,
`tools/retire-check/`, or any `examples/*` crate other than `examples/migd/`.
No AI attribution in any commit; no `git push`.

## Rollback

Revert `0601a74a` and drop the untracked planning records; the branch is
self-contained and `main` still boots to `rio` unchanged.
