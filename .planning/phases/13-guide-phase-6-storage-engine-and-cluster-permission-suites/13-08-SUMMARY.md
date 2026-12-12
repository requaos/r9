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
  - "13-08-RED.log: the build red, the host greens, every mutation red and the blocked staging"
affects: [13-09, STOR-09, STOR-10, STOR-11, STOR-12]

actuals:
  tokens: 15022
  tasks: 3
  commits: 3
  plan_head_before: 3cc47aa1cbe17c8e88e9375b4855cfaf735a47fc
  plan_head_after: 99e967b01e1fb8743d85e17d38cb134d0bdaaba0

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
    description: "The chain image stages /amd64/bin/ventitest (74 members) with the licence entry still blocked"
    requirement: "STOR-09"
    verification:
      - kind: integration
        ref: "nix develop -c cargo xtask image --arch x86-64 --image chain (working-tree manifest)"
        status: pass
    human_judgment: true
    rationale: "The owner's licence condition withholds the manifest commit; the owner chooses the staging mechanism."

duration: 50min
completed: 2026-12-12
status: partial
blocked: true
blocked-by: "The image engine rejects the owner's single-file `source = \"tree\"` entry; the ventitest manifest staging is withheld until the owner chooses the mechanism."
---

# Phase 13 Plan 08: The Venti/Fossil Engine on r9 (`ventitest`) Summary

**The engine's four live legs over an `SdDevice` on `#S`'s data file — the mount report and three-block round trip, the 300 TiB sparse file read back whole, the 2,100-byte names and the 10,000-entry directory — built for x86_64 and red/green on the host, with the chain staging withheld on the owner's licence condition.**

## Performance

- **Duration:** 50 min
- **Started:** 2026-12-12T02:05Z
- **Completed:** 2026-12-12T02:55Z
- **Tasks:** 3 (Task 1's staging entry is blocked)
- **Files modified:** 5

## Accomplishments

- `ventitest` is a std program for r9: `SdDevice` implements `venti::blockdev::BlockDevice` over `#S/sdF0/data` with seek/read/write, its size from the file's end, a no-op `flush` (D-03's write-through) and `trim` `Unsupported`. It builds by `cargo xtask std` into a 676,528-byte ELF64 at `target/std/x86_64/ventitest.elf`.
- `mount 64` formats a store, prints every `SizingPlan` mount-report line (at 300 TiB: 4,955,731,456 blocks, the 16 MiB head floor, a 16 MiB pool, an 8 MiB cache and a 2 MiB presence), puts and gets three 64 KiB blocks and sets and reads the user root.
- `scale 64` proves STOR-09's reading: a 300 TiB store (`block_count > u32::MAX`), a 1 TiB + 4 GiB + 1 MiB file with 8 x 64 KiB extents at 0, 4 GiB + 64 KiB and the last 128 KiB, read back whole in 16,842,768 chunks (524,288 written bytes compared, 1,103,807,119,360 hole bytes zeroed), then removed. The host run is 320.8 s and CPU-bound; the measurement is 13-09's timeout input.
- `names 64` creates, finds, renames and removes a 2,100-byte element name and a 2,102-byte three-component path, and creates/finds/removes the 16,384-byte maximum name; a 16,385-byte name is `NameTooLong`. `dirs 64` creates 10,000 entries, checks the exact listing set, looks each up, renames 100, removes all and asserts the root directory compacted to its 16-byte header.
- The RED log keeps the pre-source build red, the no-device named failure, and every mutation red the plan names (fixed size, skipped seek, erroring flush, 4 GiB-exact file, skipped zero comparison, truncated block count, non-zero hole, dropped name byte, first-record list, no compaction).

## Task Commits

Each task was committed atomically:

1. **Task 1: the program, the `#S` device and the mount leg** - `e74ee909` (feat)
2. **Task 2: the 300 TiB leg** - `0b91d8a4` (feat)
3. **Task 3: the names and 10,000-entry legs** - `99e967b0` (feat)

**Plan metadata:** the docs commit that adds this file (its own hash cannot be in it)

## Files Created/Modified

- `sys/src/libstd_r9/examples/ventitest/Cargo.toml` - the standalone workspace with `venti` and `fossil` by path.
- `sys/src/libstd_r9/examples/ventitest/Cargo.lock` - the generated lock (no crates.io dependency is named by the example).
- `sys/src/libstd_r9/examples/ventitest/src/main.rs` - `SdDevice`, the mount/scale/names/dirs legs, the deterministic check lines and the host-only `VENTITEST_DEVICE` seam.
- `13-08-RED.log` - every red, mutation and green with its command and the measured times.
- `13-CONTEXT.md` - D-30 to D-32 and the open licence staging item.

## Decisions Made

- **D-30:** the program, its `#S` device and the budget (64 MiB; the mount report printed line by line).
- **D-31:** STOR-09's reading, the extent distribution and the 300 TiB / 1 TiB read-back measurement.
- **D-32:** the names and dirs legs, including the bare-name addressing of the 16,384-byte maximum (`PATHMAX` is 16,384, so a leading slash would make it 16,385).

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 2 - missing critical test seam] `VENTITEST_DEVICE`**
- **Found during:** Task 1
- **Issue:** this host is `aarch64-darwin`; the flake exposes no x86_64 kernel package, ISO builder or `boot-r9-sd-x64` app, so the same legs could not be red/green in a guest here. The plan's reds and mutation reds still had to be taken verbatim.
- **Fix:** the program reads `VENTITEST_DEVICE` when set and opens that file instead of `#S/sdF0/data`; the gate never sets it, so the guest path is unchanged. Every host run in the RED log uses it.
- **Files modified:** `sys/src/libstd_r9/examples/ventitest/src/main.rs`
- **Commit:** the Task 1 commit.

### Blocked

**The chain staging and the licence (the owner's word needed).**  The owner's D-23 condition requires `THIRD_PARTY_LICENSES.md` in the same commit that stages `ventitest`, via a `[[file]] source = "tree"` entry for `/lib/THIRD_PARTY_LICENSES.md`.  The image engine rejects it verbatim:

```
image manifest for "chain": entry /lib/THIRD_PARTY_LICENSES.md names source = "tree"; a [[tree]] table expands a directory, use that instead
```

`Source::Tree` is a `[[tree]]` directory expansion whose `from` must resolve inside the Harvey tree; there is no single-file tree source, and the repository root is not the Harvey tree.  Per the owner's instruction the condition is not dropped: the `ventitest` manifest entry is withheld from the commit (it staged a 74-member image in the working tree, sha256 `01621bce…`) until the owner chooses between extending `xtask/src/image.rs` with a workspace-relative single-file `source = "tree"` and another staging route.  Staging it later also needs `cargo xtask std-upstream-manifest` to regenerate `xtask/manifests/amd64/suite.toml`, which `cargo xtask test` holds to `chain.toml`.  13-09's gate cannot run `ventitest` until this is resolved.

The prepared entries (not committed):

```toml
[[file]]
path = "/amd64/bin/ventitest"
source = "rust"
from = "target/std/x86_64/ventitest.elf"

# The owner's D-23 licence condition: the image ships structured-zstd's licence.
[[file]]
path = "/lib/THIRD_PARTY_LICENSES.md"
source = "tree"
from = "THIRD_PARTY_LICENSES.md"
mode = "0644"
```

The `/lib` directory entry already exists in `chain.toml`.

## Issues Encountered

- The host is `aarch64-darwin`; there is no x86_64 guest here (no x64 kernel package, ISO builder or gate app, and no aarch64 chain image), so the in-guest proof is 13-09's.  The RED log says so.
- One scale re-run was corrupted by my own concurrent `mount`/`names`/`dirs` on the same image (the stores formatted the same file mid-read), which the engine reported as `Corrupt("tag names another score")`.  The legs must run on one image at a time; the clean dedicated-image run on the formatted source is the 320.8 s evidence.

## User Setup Required

None - the gate's inputs are the flake's pinned store paths.

## Next Phase Readiness

- 13-09 can write the gate and its driver; the program is built and the mount report lines are pinned by the RED log. The gate cannot run until the licence staging is decided and the manifest entry lands.
- STOR-09/11/12 stay unticked here (13-09 owns the records); STOR-10's kernel-heap half remains deferred.

## Self-Check: PASSED
