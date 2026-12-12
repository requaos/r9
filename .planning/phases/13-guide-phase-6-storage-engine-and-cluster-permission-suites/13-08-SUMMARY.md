---
phase: 13-guide-phase-6-storage-engine-and-cluster-permission-suites
plan: 08
subsystem: storage
tags: [venti, fossil, virtio-blk, r9, sparse-file, scale, names]

requires:
  - phase: 13-07
    provides: the budgeted SizingPlan, the mount report and the host 300 TiB sparse-file proof
  - phase: 13-01
    provides: "#S and the write-through cache policy (D-03)"
provides:
  - "ventitest: the r9 program with the #S-backed BlockDevice and the mount, scale, names and dirs legs"
  - "13-08-RED.log: the build red, the host greens, every mutation red and the licence staging's red/green"
affects: [13-09, STOR-09, STOR-10, STOR-11, STOR-12]

actuals:
  tokens: 24428
  tasks: 3
  commits: 6
  plan_head_before: 3cc47aa1cbe17c8e88e9375b4855cfaf735a47fc
  plan_head_after: c2817cea49f84c3f1581c1f88930f86e656b2468

tech-stack:
  added: []
  patterns:
    - "The store's BlockDevice over `#S`'s data file: std::fs seek/read/write, size from the file's end, flush a no-op, trim Unsupported"
    - "VENTITEST_DEVICE: a host-only device seam that runs the same four legs off-guest for the RED log; the gate never sets it"

key-files:
  created:
    - sys/src/libstd_r9/examples/ventitest/Cargo.toml
    - sys/src/libstd_r9/examples/ventitest/Cargo.lock
    - sys/src/libstd_r9/examples/ventitest/src/main.rs
    - .planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-08-RED.log
  modified:
    - .planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-CONTEXT.md

key-decisions:
  - "D-30: ventitest takes a leg and a MiB budget; SdDevice is the whole #S seam; the mount leg prints every SizingPlan line and round-trips three blocks"
  - "D-31: STOR-09 reads a 1 TiB + 4 GiB + 1 MiB file with 8 x 64 KiB extents (3 at 0, 3 at 4 GiB + 64 KiB, 2 at size - 128 KiB), whole back in 64 KiB chunks, 16,842,768 chunks; 320.8 s host, CPU-bound"
  - "D-32: the 2,100-byte names and path, the 16,384-byte maximum (addressed bare, PATHMAX is 16,384), 10,000 entries listed/renamed/removed and the directory compacted to its header"
  - "D-33: `Source::Workspace` stages one workspace-relative file so the chain image ships THIRD_PARTY_LICENSES.md beside ventitest; the staged licence is byte-identical and both members are r9-owned in the reference comparison"

patterns-established:
  - "A live leg's deterministic line per check, `ventitest: <name> ok`, and one `ventitest: PASS <leg>` the gate can pin"
  - "A host device seam behind an env var so the engine legs are red/green before the guest gate exists"

requirements-completed: []  # STOR-09/11/12 are ticked by 13-09's gate, not here

coverage:
  - id: D1
    description: "ventitest builds for x86_64 and the ELF is an ELF64"
    requirement: "STOR-09"
    verification:
      - kind: integration
        ref: "nix develop -c cargo xtask std --arch x86-64 --program ventitest; file target/std/x86_64/ventitest.elf"
        status: pass
  - id: D2
    description: "The mount leg formats, prints every mount-report line, round-trips three 64 KiB blocks and sets the user root"
    verification:
      - kind: e2e
        ref: "VENTITEST_DEVICE=/tmp/vt/scale.img cargo run ... -- mount 64 (host)"
        status: pass
    human_judgment: true
    rationale: "The in-guest mount over #S is 13-09's gate; this host run is the same engine over a file."
  - id: D3
    description: "The scale leg: 300 TiB, block_count 4,955,731,456, a 1 TiB + 4 GiB + 1 MiB sparse file read back whole and removed"
    requirement: "STOR-09"
    verification:
      - kind: e2e
        ref: "VENTITEST_DEVICE=/tmp/vt/scale.img cargo run ... -- scale 64 (host, 320.8 s)"
        status: pass
    human_judgment: true
    rationale: "The live device path and the TCG timing are 13-09's gate; the owner decides any timeout change there."
  - id: D4
    description: "The names and dirs legs: the 2,100-byte names/path, the 16,384-byte maximum, 10,000 entries to empty"
    requirement: "STOR-11, STOR-12"
    verification:
      - kind: e2e
        ref: "VENTITEST_DEVICE=/tmp/vt/scale.img cargo run ... -- names 64; -- dirs 64 (host)"
        status: pass
    human_judgment: true
    rationale: "The live guest run is 13-09's gate."
  - id: D5
    description: "The chain image stages /amd64/bin/ventitest and /lib/THIRD_PARTY_LICENSES.md (75 members); the staged licence is byte-identical to the root file"
    requirement: "STOR-09"
    verification:
      - kind: integration
        ref: "nix develop -c cargo xtask image --arch x86-64 --image chain; cmp THIRD_PARTY_LICENSES.md target/images/x86_64/chain.stage/lib/THIRD_PARTY_LICENSES.md"
        status: pass

duration: 60min
completed: 2026-12-12
status: complete
---

# Phase 13 Plan 08: The Venti/Fossil Engine on r9 (`ventitest`) Summary

**The engine's four live legs over an `SdDevice` on `#S`'s data file — the mount report and three-block round trip, the 300 TiB sparse file read back whole, the 2,100-byte names and the 10,000-entry directory — built for x86_64, red/green on the host, and staged in the chain image with the owner's third-party licence, byte-compared.**

## Performance

- **Duration:** 60 min
- **Started:** 2026-12-12T02:05Z
- **Completed:** 2026-12-12T03:05Z
- **Tasks:** 3, plus the owner-approved staging extension
- **Files modified:** 9

## Accomplishments

- `ventitest` is a std program for r9: `SdDevice` implements `venti::blockdev::BlockDevice` over `#S/sdF0/data` with seek/read/write, its size from the file's end, a no-op `flush` (D-03's write-through) and `trim` `Unsupported`. It builds by `cargo xtask std` into a 676,528-byte ELF64 at `target/std/x86_64/ventitest.elf`.
- `mount 64` formats a store, prints every `SizingPlan` mount-report line (at 300 TiB: 4,955,731,456 blocks, the 16 MiB head floor, a 16 MiB pool, an 8 MiB cache and a 2 MiB presence), puts and gets three 64 KiB blocks and sets and reads the user root.
- `scale 64` proves STOR-09's reading: a 300 TiB store (`block_count > u32::MAX`), a 1 TiB + 4 GiB + 1 MiB file with 8 x 64 KiB extents at 0, 4 GiB + 64 KiB and the last 128 KiB, read back whole in 16,842,768 chunks (524,288 written bytes compared, 1,103,807,119,360 hole bytes zeroed), then removed. The host run is 320.8 s and CPU-bound; the measurement is 13-09's timeout input.
- `names 64` creates, finds, renames and removes a 2,100-byte element name and a 2,102-byte three-component path, and creates/finds/removes the 16,384-byte maximum name; a 16,385-byte name is `NameTooLong`. `dirs 64` creates 10,000 entries, checks the exact listing set, looks each up, renames 100, removes all and asserts the root directory compacted to its 16-byte header.
- The RED log keeps the pre-source build red, the no-device named failure, and every mutation red the plan names (fixed size, skipped seek, erroring flush, 4 GiB-exact file, skipped zero comparison, truncated block count, non-zero hole, dropped name byte, first-record list, no compaction).
- The chain image carries `/amd64/bin/ventitest` and `/lib/THIRD_PARTY_LICENSES.md`: 75 members, sha256 `af84e1e0…` (per bake; mkpaqfs embeds a time, the members are identical across runs); the staged licence is byte-for-byte the root file (13,358 bytes, sha256 `bbc489…`). The image engine gained `Source::Workspace` (D-33) at the owner's word to stage one repository file.

## Task Commits

Each task was committed atomically:

1. **Task 1: the program, the `#S` device and the mount leg** - `e74ee909` (feat)
2. **Task 2: the 300 TiB leg** - `0b91d8a4` (feat)
3. **Task 3: the names and 10,000-entry legs** - `99e967b0` (feat)

**Finishing Task 1's staging (owner-approved, D-33):**

4. **The workspace image source** - `100c5f32` (feat)
5. **The chain staging** - `c2817cea` (feat)

**Plan metadata:** the docs commit that adds this file (its own hash cannot be in it)

## Files Created/Modified

- `sys/src/libstd_r9/examples/ventitest/Cargo.toml` - the standalone workspace with `venti` and `fossil` by path.
- `sys/src/libstd_r9/examples/ventitest/Cargo.lock` - the generated lock (no crates.io dependency is named by the example).
- `sys/src/libstd_r9/examples/ventitest/src/main.rs` - `SdDevice`, the mount/scale/names/dirs legs, the deterministic check lines and the host-only `VENTITEST_DEVICE` seam.
- `13-08-RED.log` - every red, mutation and green with its command and the measured times.
- `13-CONTEXT.md` - D-30 to D-33.
- `xtask/src/image.rs` - `Source::Workspace`, one repository file, with validation, staging, r9-owned comparison and unit tests (D-33).
- `xtask/manifests/amd64/chain.toml` - `/amd64/bin/ventitest` and `/lib/THIRD_PARTY_LICENSES.md`.
- `xtask/manifests/amd64/suite.toml` - regenerated from the changed chain manifest.
- `.planning/WINDOWS.md` - the staging deviation recorded and closed.

## Decisions Made

- **D-30:** the program, its `#S` device and the budget (64 MiB; the mount report printed line by line).
- **D-31:** STOR-09's reading, the extent distribution and the 300 TiB / 1 TiB read-back measurement.
- **D-32:** the names and dirs legs, including the bare-name addressing of the 16,384-byte maximum (`PATHMAX` is 16,384, so a leading slash would make it 16,385).
- **D-33:** the workspace image source and the licence staging (the owner's D-23 condition met).

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 2 - missing critical test seam] `VENTITEST_DEVICE`**
- **Found during:** Task 1
- **Issue:** this host is `aarch64-darwin`; the flake exposes no x86_64 kernel package, ISO builder or `boot-r9-sd-x64` app, so the same legs could not be red/green in a guest here. The plan's reds and mutation reds still had to be taken verbatim.
- **Fix:** the program reads `VENTITEST_DEVICE` when set and opens that file instead of `#S/sdF0/data`; the gate never sets it, so the guest path is unchanged. Every host run in the RED log uses it.
- **Files modified:** `sys/src/libstd_r9/examples/ventitest/src/main.rs`
- **Commit:** the Task 1 commit.

### Owner-Approved Extension (D-33)

**The workspace image source and the licence staging.**  The owner's D-23 condition requires `THIRD_PARTY_LICENSES.md` in the same commit that stages `ventitest`.  The first entry used `[[file]] source = "tree"`, which the image engine rejected:

```
image manifest for "chain": entry /lib/THIRD_PARTY_LICENSES.md names source = "tree"; a [[tree]] table expands a directory, use that instead
```

`Source::Tree` is a Harvey-tree `[[tree]]` directory expansion, with no single-file form.  At the owner's word, `xtask/src/image.rs` gained `Source::Workspace` (D-33): one workspace-relative file; absolute paths, `.`/`..` components and paths resolving outside the workspace are refused; `replaces`/`test`/generator fields are refused; the file must exist and be a regular file at assemble time; the mode defaults to `0644`.  A workspace member is r9-owned in the reference comparison, like a `rust` build.

The chain manifest now stages both members (75-member image, sha256 `af84e1e0…`, per bake — mkpaqfs embeds a time; the members are identical across runs), `suite.toml` was regenerated by `cargo xtask std-upstream-manifest`, and the staged licence is byte-for-byte the root file (13,358 bytes, sha256 `bbc489…`).  The licence condition is met; no blocker remains.  The only `--compare-reference` differences are the two pre-existing deliberate Harvey additions (`hipconfig`, `ramfs`), exactly as before.

## Issues Encountered

- The host is `aarch64-darwin`; there is no x86_64 guest here (no x64 kernel package, ISO builder or gate app, and no aarch64 chain image), so the in-guest proof is 13-09's.  The RED log says so.
- One scale re-run was corrupted by my own concurrent `mount`/`names`/`dirs` on the same image (the stores formatted the same file mid-read), which the engine reported as `Corrupt("tag names another score")`.  The legs must run on one image at a time; the clean dedicated-image run on the formatted source is the 320.8 s evidence.

## User Setup Required

None - the gate's inputs are the flake's pinned store paths.

## Next Phase Readiness

- 13-09 can write the gate and its driver; the program is built, staged at `/amd64/bin/ventitest`, and the mount report lines are pinned by the RED log. The licence ships beside it at `/lib/THIRD_PARTY_LICENSES.md`.
- STOR-09/11/12 stay unticked here (13-09 owns the records); STOR-10's kernel-heap half remains deferred.

## Self-Check: PASSED
