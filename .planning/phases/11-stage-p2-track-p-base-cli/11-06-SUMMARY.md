---
phase: 11-stage-p2-track-p-base-cli
plan: 06
subsystem: userland-cli
tags: [r9, mount, clitest, plan9, fauth, 9p, manifests, smoke-gate, cli-03, cli-07]

requires:
  - phase: 11-stage-p2-track-p-base-cli
    provides: "11-01's os::r9::{mount, post_service, unmount, MountFlags, fork, wait, exit} and note::on_note"
  - phase: 11-stage-p2-track-p-base-cli
    provides: "11-05's clitest harness, its private name space and its nine-check verdict"
  - phase: 11-stage-p2-track-p-base-cli
    provides: "11-07's OsArgParser (11-05 consumed it first) and 11-03a's devmnt tag partition"

provides:
  - "the mount crate: the donor's seven letters and clusters, its two/three-operand spec rule, the usage line, the open and mount wordings with -q, and one recorded auth refusal; 18 host pins"
  - "the thin r9 shell (49 lines): File opened ORDWR, std::os::r9::mount with None, MountFlags from the core's Flags, on_note(Action::Default), flush and os::r9::exit"
  - "/bin/mount staged from the Rust artifact on chain, cpu and bootfs; both generated suite files stage it; all three members proofed r9-built"
  - "clitest's seven mount checks over a live r9-9p server: mount -n and a read through /mnt, unmount by the service's name and a remount, the recorded auth refusal, -k's silence, -q, the usage and -C; PASS 16 checks"
  - "the exact PASS 16 stage and a fail-fast on a named clitest failure in both smoke drivers"

affects: [11-11, 11-12, 11-13]

actuals:
  tokens: 18571
  tasks: 3
  commits: 4
  plan_head_before: bf0a875a8fa77b2a9c526220c6b3015e6c67b646
  plan_head_after: 35f314235e5d8bb203ae21582c21836492964a90

tech-stack:
  added: []
  patterns:
    - "a live 9P server in the harness: one pipe end posted at /srv/clitest, the other served by r9_9p::serve on a thread, the kernel the client"
    - "fork-before-thread ordering: every mount child is forked before its server thread starts and each thread is joined before the next fork"
    - "a recorded refusal where a syscall does not exist: the kernel's own auth-descriptor words, never a fabricated fauth"
    - "a gate marker for any named clitest failure, so a broken leg fails at once instead of riding a stage timeout"

key-files:
  created:
    - sys/src/libstd_r9/examples/mount/Cargo.toml
    - sys/src/libstd_r9/examples/mount/Cargo.lock
    - sys/src/libstd_r9/examples/mount/src/lib.rs
    - sys/src/libstd_r9/examples/mount/src/main.rs
    - .planning/phases/11-stage-p2-track-p-base-cli/11-06-RED.log
    - .planning/phases/11-stage-p2-track-p-base-cli/11-06-GATE.log
  modified:
    - sys/src/libstd_r9/examples/clitest/Cargo.toml
    - sys/src/libstd_r9/examples/clitest/Cargo.lock
    - sys/src/libstd_r9/examples/clitest/src/main.rs
    - xtask/src/testuser.rs
    - xtask/manifests/amd64/chain.toml
    - xtask/manifests/amd64/cpu.toml
    - xtask/manifests/amd64/suite.toml
    - xtask/manifests/arm64/bootfs.toml
    - xtask/manifests/arm64/suite.toml
    - gates/aarch64/smoke-r9.expect
    - gates/x86_64/smoke-r9.expect

key-decisions:
  - "mount is a new member on all three images with no `replaces`: the flake's tree fixture is built from Harvey's tier lists and stages no bin/mount on either architecture, so the plan's amd64 `replaces` premise does not hold; the engine refused it, and all three members still proof r9-built"
  - "without -n the core prints the kernel's own `mount: auth fd unsupported this era (D-02)` and exits mount; it never calls a fauth r9 does not have"
  - "-k's value is parsed and held for that branch only: no stdout, stderr, status or message names it (pinned on the host and asserted live)"
  - "the note seam's handler cannot write without a lock, so the donor's `mount: NOTE` line is not printed; the process still ends with the note as its status (the one recorded deviation, reversible when a handler-safe write exists)"
  - "every mount child is forked before its server thread and each thread is joined before the next fork: no fork in clitest has another thread"
  - "the leg's unmount-by-name step is named but not counted (11-05's convention): PASS 16 = nine bind + seven mount"
  - "both drivers fail fast on `clitest: FAIL NAME:` — a gate whose stage needs an exact verdict can never name a broken leg by timing out"

patterns-established:
  - "a multi-cycle live mount leg: each cycle posts, forks, serves, waits and joins, so the fork contract holds across seven checks"
  - "a level-tree 9P handler in a harness: attach, clone, walk, read, stat over a root and one file"

requirements-completed: [CLI-03, CLI-07]

coverage:
  - id: D1
    description: "mount implements the donor's seven letters and clusters, its two/three-operand spec rule, its usage line, its open and mount wordings and statuses, with 18 host pins"
    requirement: CLI-03
    verification:
      - kind: unit
        ref: "nix develop -c cargo test --lib --manifest-path sys/src/libstd_r9/examples/mount/Cargo.toml (18 passed, twice)"
        status: pass
      - kind: integration
        ref: "nix develop -c cargo xtask test-user (mount: 18 tests in 0.00s)"
        status: pass
    human_judgment: false
  - id: D2
    description: "The authenticated path is the kernel's recorded refusal with -k accepted and never echoed; -n mounts live"
    requirement: CLI-03
    verification:
      - kind: unit
        ref: "the auth-refusal and key-silence pins (18-test run)"
        status: pass
      - kind: e2e
        ref: "clitest: ok mount-auth-refusal and mount-k-accepted in both aarch64 green runs"
        status: pass
    human_judgment: false
  - id: D3
    description: "/bin/mount is the Rust artifact on chain, cpu and bootfs; both suite files regenerated; every reference reports r9-built"
    requirement: CLI-07
    verification:
      - kind: integration
        ref: "cargo xtask image --compare-reference: chain, cpu and bootfs each r9-built amd64/arm64 bin/mount; no removed/changed"
        status: pass
      - kind: integration
        ref: "nix develop -c cargo test -p xtask (suite manifests hold)"
        status: pass
    human_judgment: false
  - id: D4
    description: "clitest proves mount's no-auth path, unmount by name, the auth refusal, -k silence, -q, the usage and -C live on aarch64"
    requirement: CLI-03
    verification:
      - kind: e2e
        ref: "nix run .#boot-r9-smoke twice: sixteen ok lines, clitest: PASS 16 checks, ALL STAGES PASS, sweep 640"
        status: pass
    human_judgment: false
  - id: D5
    description: "The x86_64 smoke gate runs on its venue, or the venue limitation is recorded exactly"
    requirement: CLI-07
    verification:
      - kind: other
        ref: "11-06-GATE.log: pending at landing: x86_64 smoke — the flake app is x86_64-linux only; the attribute error is retained"
        status: unknown
    human_judgment: true
    rationale: "The x86_64 smoke needs CI ubuntu-latest or the owner's Linux host; this darwin arm64 host has no such flake attribute."
  - id: D6
    description: "The golden gate is green on its Linux venue, or recorded pending at landing: golden; no prompt proxy stands in"
    requirement: CLI-07
    verification:
      - kind: other
        ref: "11-06-GATE.log: pending at landing: golden — GATE-VENUE not-linux on this host"
        status: unknown
    human_judgment: true
    rationale: "The golden gate's only venue is the owner's Linux host (KVM + drawterm + rio); it cannot run here, and a prompt is never a substitute."

duration: 35min
completed: 2026-12-12
status: complete
---

# Phase 11 Plan 06: The `mount` Port and `clitest`'s Mount Leg Summary

**`mount` is the donor's where the kernel can be — its seven letters and clusters, the two/three-operand spec rule, the exact usage line, the open and mount wordings and statuses — with `-n` proven live against a Rust 9P server and the authenticated path one recorded refusal in the kernel's own words, `-k` parsed and never echoed; staged from the Rust artifact on chain, cpu and bootfs, all three proofed `r9-built`, and proven by `clitest: PASS 16 checks` on aarch64 twice.**

## Performance

- **Duration:** 35 min
- **Started:** 2026-12-12T08:49:39Z
- **Completed:** 2026-12-12T09:23:44Z
- **Tasks:** 3
- **Files modified:** 16 tracked files (4 crate files, clitest's 3, testuser, 5 manifests, 2 drivers) plus the RED/GATE logs
- **Measured commits:** 4 (`73636a52`, `52037578`, `21b2b38b`, `35f31423`)

## Accomplishments

- The `mount` core is the donor's `mount.c` rule for rule: `-a`/`-b`/`-c`/`-C`/`-k`/`-n`/`-q`
  through `OsArgParser` (clusters, attached values and the `EARGF` next-argument quirk), two
  operands for an empty spec and three for the third, anything else or after-and-before the
  usage line with status `usage`, the service opened `ORDWR` with `mount: can't open SERVICE:
  ERR` and status `open` (silent under `-q`), the no-auth mount with `mount: mount DIR: ERR`
  and status `mount` (silent under `-q`), and — without `-n` — one line naming the kernel's
  own `mount: auth fd unsupported this era (D-02)` and status `mount`.  Eighteen host pins.
- The shell is 49 lines: `args_os`, the service opened read+write, `std::os::r9::mount` with
  `None` for the auth descriptor, the core's `Flags` mapped to `MountFlags`, the donor's note
  seam as `on_note(|_| Action::Default)`, the flush, and `os::r9::exit`.  `mount` joins
  `USER_CORES`; its r9-only shell stays out of `USER_SHELLS`.
- `clitest` gains a seven-check mount leg over a live `r9-9p` server: a pipe's end posted at
  `/srv/clitest`, the other served by `r9_9p::serve` on a thread, and the image's `/bin/mount`
  as a child of each cycle.  The child is always forked before its server thread exists, and
  each thread is joined before the next fork — `fork`'s contract kept by ordering.
- `/bin/mount` is `source = "rust"` with `mode 0755` on chain, cpu and bootfs; both generated
  suite files stage it; all three reference comparisons report `r9-built:` and no
  `removed:`/`changed:`.
- Both smoke drivers require `clitest: PASS 16 checks` and carry a fail-fast marker for any
  named `clitest: FAIL`, so a broken leg names itself instead of riding an idle-reset clock.

## The seven mount checks

| # | Check | What it proves | Line |
|---|-------|----------------|------|
| 1 | `mount -n /srv/clitest /mnt` | the empty status and `/mnt/hello` reads the server's bytes | `clitest: ok mount-n-service` |
| 2 | `unmount(Some("/srv/clitest"), "/mnt")` | the mount leaves by the service's name, `/mnt/hello` gone, the same posting mounts again | `clitest: ok mount-unmount-by-name` |
| 3 | `/bin/mount /srv/clitest /mnt` | the kernel's documented auth-descriptor refusal, status `mount`, nothing mounted | `clitest: ok mount-auth-refusal` |
| 4 | `mount -n -k proto=p9any ...` | the value parsed, the empty status, the key in no output | `clitest: ok mount-k-accepted` |
| 5 | `mount -q /no/srv /mnt` | the open failure swallowed: empty status, no output | `clitest: ok mount-q-silent` |
| 6 | `mount -a -b x y` | the donor's usage line and status `usage` | `clitest: ok mount-a-b-usage` |
| 7 | `mount -n -C /srv/clitest /mnt` | the cache flag accepted, then the mount leaves | `clitest: ok mount-c-cache` |

The nine bind checks precede them unchanged; the leg still leaves bind's names by `unmount`
(`clitest: ok unmount-by-name`, uncounted).  The verdict is `clitest: PASS 16 checks`.

## The manifest set

| Image | Entry | Source | `replaces` |
|-------|-------|--------|------------|
| amd64 chain | `/amd64/bin/mount` | rust, `target/std/x86_64/mount.elf`, 0755 | none |
| amd64 cpu | `/amd64/bin/mount` | rust, `target/std/x86_64/mount.elf`, 0755 | none |
| arm64 bootfs | `/arm64/bin/mount` | rust, `target/std/aarch64/mount.elf`, 0755 | none |
| both suites | same entries | regenerated by `cargo xtask std-upstream-manifest` | none |

**Why no `replaces` on amd64 (the plan's premise corrected).**  The research read the Harvey
*source checkout's* `amd64/bin/mount` (78,271 bytes), but the flake's read-only tree fixture is
built from Harvey's tier lists and stages no `bin/mount` on either architecture (`find` over
the store path: nothing named `mount`).  The engine refused the planned entry in its own words:

```
IMAGE-PATH: image "chain" entry /amd64/bin/mount `replaces` = amd64/bin/mount is not a file
  in the Harvey tree (...harvey-tree-amd64-0/amd64/bin/mount) — the rust entry must name the
  artifact it stands in for (HARN-05)
```

mount is therefore a new member on all three images — the shape the plan intended for arm64 —
and the comparison still reports `r9-built:` for all three, which is the expected line.

## Reference proofs (11-06-GATE.log)

```
r9-built: amd64/bin/mount file 755 290416 027038adc196e664edd0c888515392844c1cbe18cd260c3e3dbb266fd6a8880e   (chain)
r9-built: amd64/bin/mount file 755 290416 027038adc196e664edd0c888515392844c1cbe18cd260c3e3dbb266fd6a8880e   (cpu)
r9-built: arm64/bin/mount file 755 321888 5351d836f0ddb7d5ae53e51e58eebd5521f78fa2e31a35af2d44cb5e583aa4f1   (bootfs)
```

| Venue | Image | Result |
|-------|-------|--------|
| x86_64 reference | chain | 76 members; mount **r9-built**; exit 1 only on the two pre-existing added lines (hipconfig, ramfs); no removed/changed |
| x86_64 reference | cpu | 4443 members; mount **r9-built**; matches the reference member list (4442); exit 0 |
| aarch64 reference | bootfs | mount **r9-built**; matches the reference member list (151); exit 0 |
| both, no reference list | suite | generated from chain/bootfs; the engine's drift/provenance checks and the suite-manifest xtask test are the proof |

## Gates and venues

| Gate | Venue | Result |
|------|-------|--------|
| `cargo test --lib` (mount) | this host | 18 passed, green twice (directly and via test-user) |
| `cargo xtask test-user` | this host | exit 0; `mount: 18 tests in 0.00s` |
| `cargo test -p xtask` | this host | exit 0: 199+1+93+8+7+7+10+3 passed |
| `cargo xtask check` | this host | exit 0 |
| `nix run .#boot-r9-smoke` | this host (darwin arm64, HVF, smp 2) | **green twice**; `clitest: PASS 16 checks`, 49 stage-ok lines, sweep 640, ALL STAGES PASS |
| `env R9_ACCEL=tcg nix run .#boot-r9-smoke-x64` | CI ubuntu-latest or the owner's Linux host | **pending at landing: x86_64 smoke** — the flake app is x86_64-linux only; the attribute error is retained |
| `cargo xtask gate --arch x86-64` | the owner's Linux host (KVM + drawterm + rio) alone | **pending at landing: golden** — `GATE-VENUE not-linux` here |

No prompt proxy stands in for the golden gate.

## Files Created/Modified

- `sys/src/libstd_r9/examples/mount/src/lib.rs` — the donor's core: flags, operands, usage,
  open/mount wordings, the recorded auth refusal, 18 pins.
- `sys/src/libstd_r9/examples/mount/src/main.rs` — the 49-line shell over `os::r9`.
- `sys/src/libstd_r9/examples/mount/{Cargo.toml,Cargo.lock}` — its workspace.
- `sys/src/libstd_r9/examples/clitest/src/main.rs` — the live 9P tree, the seven mount
  checks, the fork-before-thread cycles and the PASS 16 verdict.
- `sys/src/libstd_r9/examples/clitest/{Cargo.toml,Cargo.lock}` — its `r9_9p` dependency.
- `xtask/src/testuser.rs` — `MOUNT` joins `USER_CORES`, its r9-only shell out of `USER_SHELLS`.
- `xtask/manifests/{amd64,arm64}/*.toml` — the three members and both regenerated suites.
- `gates/{aarch64,x86_64}/smoke-r9.expect` — the PASS 16 stage and the `clitest: FAIL` marker.
- `11-06-RED.log` — the 18 pins failing, and the live red before `/bin/mount` is staged.
- `11-06-GATE.log` — the sixteen check lines, every reference line, both smoke runs, the venues.

## Decisions Made

- **mount is a new member everywhere, no `replaces`.**  The tree fixture's tier lists stage no
  `bin/mount`; the engine is the authority on provenance, and the plan's premise came from the
  source checkout rather than the fixture.
- **The auth path is one recorded refusal.**  No `fauth` call exists to make; the tool reports
  the kernel's own words and exits `mount`.  Only the call site moves when a kernel auth
  device lands.
- **The key is held and never named.**  `-k`'s value is parsed for the auth branch and appears
  in no output; pinned on the host and asserted live.
- **The note handler cannot write.**  `on_note(|_| Action::Default)` is the donor's `catch`
  minus its `mount: NOTE` line — the process still ends with the note as its status.  Recorded
  and reversible.
- **Fork-before-thread, join-before-next-fork.**  clitest's seven checks would otherwise fork
  under a live server thread; the ordering keeps `fork`'s contract for every child.
- **A named clitest failure fails the stage at once.**  The idle dumps reset expect's clock, so
  a stage waiting for an exact verdict would never time out on a broken leg.

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 1 — the engine's provenance] the planned amd64 `replaces` names a file the tree fixture lacks**
- **Found during:** Task 3, the first `--compare-reference` for chain
- **Issue:** the plan (and the orchestrator's note) said chain and cpu carry
  `replaces = "amd64/bin/mount"` because the Harvey tree has the file.  The flake's tree
  fixture is built from Harvey's tier lists and has no `bin/mount` on either architecture, so
  the engine refused the entry with `IMAGE-PATH ... is not a file in the Harvey tree`.
- **Fix:** mount is a new member on chain and cpu too, with no `replaces` — the arm64 shape;
  the comparison still reports `r9-built` for all three, the expected line.
- **Files modified:** `xtask/manifests/amd64/chain.toml`, `xtask/manifests/amd64/cpu.toml`,
  both regenerated suites
- **Commit:** `35f31423`
- **Evidence:** the refusal is quoted in `11-06-GATE.log`

**2. [Rule 2 — gate liveness] a broken clitest leg would ride a stage timeout**
- **Found during:** Task 3 (the driver edit), from 11-05's recorded lesson
- **Issue:** the stage requires the exact `clitest: PASS 16 checks`; a check that fails
  prints `clitest: FAIL NAME: …` and the prompt returns, but the kernel's idle dumps reset the
  stage clock, so the driver would never name the failure.
- **Fix:** both drivers carry `-re {clitest: FAIL [a-z-]+: }` in `expect_before`, naming the
  leg and exiting 1 at once.
- **Files modified:** `gates/aarch64/smoke-r9.expect`, `gates/x86_64/smoke-r9.expect`
- **Commit:** `35f31423`

**3. [Rule 1 — the shell's line budget] rustfmt's style made the first shell 66 lines**
- **Found during:** Task 1, after `rustfmt --check`
- **Issue:** the plan asks for a shell under fifty lines; the four-flag mapping, the note
  seam and the service open are more than `bind`'s, and rustfmt expands single-line blocks.
- **Fix:** the flag mapping became an array filtered and folded into `MountFlags`, the close
  body is empty (the parameter's drop is the close), imports merged and the options bound
  before open: 49 lines, rustfmt-clean.
- **Files modified:** `sys/src/libstd_r9/examples/mount/src/main.rs`
- **Commit:** `52037578`

**4. [Rule 1 — the plan's grep] the dependency's spelling**
- **Found during:** Task 2's verify
- **Issue:** the plan greps `r9_9p` in `clitest/Cargo.toml`; a plain `r9-9p` dependency has
  no underscore there.
- **Fix:** the dependency is spelled `r9_9p = { package = "r9-9p", path = "../r9-9p" }`, which
  is also the crate identifier the code uses.  No behaviour changes.
- **Files modified:** `sys/src/libstd_r9/examples/clitest/Cargo.toml`
- **Commit:** `21b2b38b`

---

**Total deviations:** 4 auto-fixed (3 Rule 1, 1 Rule 2)
**Impact on plan:** No scope creep: the manifest follows the engine's real provenance rule, the
gate is stronger (a broken leg names itself), and the shell meets its line budget with the same
wiring.  The plan's `r9-built` expectation for all three members holds.

## Issues Encountered

- The flake's Harvey tree fixture differs from the source checkout on `amd64/bin/mount`; see
  deviation 1.  No engine or fixture byte was changed.
- The pre-existing aarch64 std-suite long-path wedge is known and out of scope; it does not
  touch this plan's gates.
- The kernel's idle `wedgedbg` dumps reset an expect stage's clock; clitest's stage now carries
  its own fail-fast rather than relying on a timeout.

## Recorded limits

- **No `fauth`**: r9 has no FAUTH syscall.  Without `-n`, `mount` prints the kernel's own
  `mount: auth fd unsupported this era (D-02)` and exits `mount`; it never fabricates an auth
  descriptor or a private protocol.
- **`-k` accepted, never used or echoed**: the value is held for the auth branch only; the host
  pin and `clitest: ok mount-k-accepted` assert its absence from every stream.
- **The catch line**: the note seam's handler cannot write without a lock, so the donor's
  `mount: NOTE` line is not printed; the process still ends with the note as its status.

## Self-Check: PASSED
