---
phase: 13-guide-phase-6-storage-engine-and-cluster-permission-suites
plan: 09
subsystem: storage
tags: [venti, fossil, virtio-blk, scale, sparse-file, qemu, expect, ci, records]

requires:
  - phase: 13-08
    provides: "ventitest's four #S legs and the chain image staging of /amd64/bin/ventitest and /lib/THIRD_PARTY_LICENSES.md"
  - phase: 13-07
    provides: "the budgeted SizingPlan, the mount report and the 300 TiB host proof"
  - phase: 13-01
    provides: "#S and the write-through cache policy (D-03)"
provides:
  - "nix/gates/venti-scale-x64.sh: the 300 TiB sparse image, the QEMU boot and the pass/fail cleanup"
  - "gates/x86_64/venti-scale-r9.expect: the four legs, the exact 1 TiB read-back pin and the elapsed lines"
  - "the boot-r9-venti-scale-x64 flake app and its 180-minute TCG CI job"
  - "13-09-RED.log: the host selftests, the image staging and GATE-VENUE not-linux"
  - "the engine plan set's records: STOR-01..08 ticked, STOR-09/11/12 pending the live gate, STOR-10/13/SCALE-03 pending, PERM untouched"
affects: [13, SCALE-03, STOR-09, STOR-10, STOR-11, STOR-12, STOR-13, PERM-01, PERM-02, PERM-03, PERM-04, PERM-05]

actuals:
  tokens: 27680
  tasks: 3
  commits: 3
  plan_head_before: 9e8d6d0bbeadf524d0dfff7599087bc875d79137
  plan_head_after: 46c5c352bef8b460b7b94e04bc304bac58da47a3

tech-stack:
  added: []
  patterns:
    - "A live gate's pinning is exercised on the host by replaying a fixture through the same expect stages (R9_VENTI_TRANSCRIPT) and by running the shell's capture checks over a file (R9_VENTI_CHECK_CAPTURE); a fixture is a pinning selftest, never a guest run"
    - "A measurement-derived timeout: host elapsed x a stated TCG factor x 1.5, rounded, with the arithmetic in the driver, the CI comment and the RED log"
    - "The full read-back is pinned by its exact chunk and byte counts; any other read line fails at once instead of waiting out the stage"

key-files:
  created:
    - nix/gates/venti-scale-x64.sh
    - gates/x86_64/venti-scale-r9.expect
    - gates/x86_64/venti-scale-r9.selftest.txt
    - .planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-09-RED.log
    - .planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-09-SUMMARY.md
  modified:
    - flake.nix
    - .github/workflows/gates.yml
    - .planning/REQUIREMENTS.md
    - .planning/ROADMAP.md
    - .planning/STATE.md
    - .planning/WINDOWS.md
    - .planning/phases/13-guide-phase-6-storage-engine-and-cluster-permission-suites/13-CONTEXT.md
    - README.md

key-decisions:
  - "D-34: the gate is one boot, four legs, killed — a 300 TiB raw sparse image at virtio-blk slot 3, mount/scale/names/dirs 64 typed at rc, the exact 1 TiB read-back pinned, QEMU killed and the image removed on pass"
  - "The timeouts are measurement-derived: scale 5,000 s (320.835 s x 10 TCG x 1.5, rounded; 13-08's own note says its 2,400 s starting point is below a 10x factor), mount 120 s, names 300 s, dirs 600 s"
  - "The CI job is 180 minutes: the four stages' worst case is 6,020 s (100.3 min), the builds add ~30 min, and ~50 min remain"
  - "STOR-09, STOR-11 and STOR-12 stay unticked until the live leg runs; the host halves and the gate are done, the green is not claimed"
  - "STOR-01..08 are ticked with their host evidence; STOR-10 is partial, STOR-13 is pending, SCALE-03 is pending, and PERM is untouched"

patterns-established:
  - "A gate's exact pin is its anti-weakening guard: the expected line wins, a general pattern for the same line fails with the capture's words"
  - "A gate that cannot run on the host records GATE-VENUE with the exact command and error, and substitutes host-side pinning selftests only under a name that says so"

requirements-completed: []  # STOR-09/11/12 and SCALE-03 are this plan's requirements and none is complete: the live leg is pending. STOR-01..08 are ticked by the records task, not by this plan's frontmatter.

coverage:
  - id: D1
    description: "The gate runner creates a 300 TiB raw sparse image, boots the chain ISO once with it at virtio-blk slot 3, runs the four legs, and removes the image on pass / keeps it on failure"
    requirement: "STOR-09"
    verification:
      - kind: integration
        ref: "nix/gates/venti-scale-x64.sh; truncate -s 300T on APFS = 329,853,488,332,800 bytes, 0 KiB allocated"
        status: pass
      - kind: integration
        ref: "nix/gates/venti-scale-x64.sh; check_capture over gates/x86_64/venti-scale-r9.selftest.txt"
        status: pass
    human_judgment: false
  - id: D2
    description: "The driver types mount/scale/names/dirs 64 in one boot and pins the 300 TiB device line, the mount report's index and presence, each elapsed line and each PASS, and the exact 16,842,768-chunk / 1,103,807,119,360-zero read-back"
    requirement: "STOR-09, STOR-11, STOR-12"
    verification:
      - kind: integration
        ref: "R9_VENTI_TRANSCRIPT=... expect gates/x86_64/venti-scale-r9.expect; 19 stages ok"
        status: pass
      - kind: integration
        ref: "weakened-read fixture: FAIL (scale-read) — the read-back is not the full 1 TiB"
        status: pass
      - kind: integration
        ref: "wrong-block-count fixture: FAIL (scale-blocks)"
        status: pass
    human_judgment: false
  - id: D3
    description: "The boot-r9-venti-scale-x64 app and the 180-minute TCG CI job exist and evaluate; the app is x86_64-linux only"
    requirement: "STOR-09"
    verification:
      - kind: integration
        ref: "nix flake show --all-systems --json | grep boot-r9-venti-scale-x64; nix eval .#apps.\"x86_64-linux\".boot-r9-venti-scale-x64.program"
        status: pass
      - kind: integration
        ref: "ruby -ryaml YAML.load_file(.github/workflows/gates.yml); grep -n boot-r9-venti-scale-x64"
        status: pass
    human_judgment: false
  - id: D4
    description: "The chain image stages /amd64/bin/ventitest and /lib/THIRD_PARTY_LICENSES.md, byte-identical to the root licence"
    requirement: "STOR-09"
    verification:
      - kind: integration
        ref: "cargo xtask image --arch x86-64 --image chain; 75 members; cmp THIRD_PARTY_LICENSES.md target/images/x86_64/chain.stage/lib/THIRD_PARTY_LICENSES.md"
        status: pass
    human_judgment: false
  - id: D5
    description: "The records tell the truth: STOR-01..08 ticked with host evidence, STOR-09/11/12 pending the live gate, STOR-10 partial, STOR-13/SCALE-03 pending, PERM untouched"
    requirement: "SCALE-03"
    verification:
      - kind: other
        ref: "grep '^\\- \\[.\\]' .planning/REQUIREMENTS.md; git diff .planning/REQUIREMENTS.md | grep PERM (none)"
        status: pass
    human_judgment: false
  - id: D6
    description: "The live leg: one boot of the four legs over the 300 TiB #S image, with the exact read-back and GATE-PASS venti-scale"
    requirement: "STOR-09, STOR-11, STOR-12"
    verification:
      - kind: e2e
        ref: "nix run .#boot-r9-venti-scale-x64"
        status: unknown
    human_judgment: true
    rationale: "The gate has not run: this host is aarch64-darwin and the app is x86_64-linux (GATE-VENUE not-linux). The live green is CI's or an x86_64-linux host's; the ticks wait for it."

duration: 15min
completed: 2026-12-12
status: complete
---

# Phase 13 Plan 09: The Live Venti/Fossil 300 TiB Gate and the Records Summary

**One 300 TiB `#S` gate with `ventitest`'s four legs and the exact 1 TiB read-back pinned, plus the engine plan set's honest records — built and evaluated here, the live leg pending an x86_64-linux venue.**

## Performance

- **Duration:** 15 min
- **Started:** 2026-12-12T03:04Z
- **Completed:** 2026-12-12T03:16Z
- **Tasks:** 3
- **Files modified:** 13

## Accomplishments

- `nix/gates/venti-scale-x64.sh` creates one 300 TiB raw sparse image with `truncate -s 300T` (329,853,488,332,800 bytes; 0 KiB allocated on this APFS), composes the chain ISO, boots q35 once with the image at virtio-blk slot 3, runs the driver, checks the capture, and removes the image on pass.  A failure keeps the image, the ISO and the capture; an ext4 workspace that cannot back 300 TiB stops with a named venue error rather than shrinking STOR-09.
- `gates/x86_64/venti-scale-r9.expect` types `/bin/ventitest mount 64`, `scale 64`, `names 64`, `dirs 64` at rc in one boot.  It pins the guest's own `#S/sdF0/data: 329853488332800 bytes`, the mount report's `venti: index` and `gc: presence`, each `elapsed LEG MS` and each `ventitest: PASS LEG`, and the scale leg's exact `read 16842768 chunks back (524288 written bytes and 1103807119360 zero bytes compared) ok`.  A different read line or block count fails at once, with the capture's line, instead of waiting out the stage.
- The `boot-r9-venti-scale-x64` app is in `flake.nix` beside the storage apps, with the kernel, ISO builder, Harvey tree, mkpaqfs, QEMU, expect and coreutils.  `nix eval` names it on `x86_64-linux`; `nix flake show --all-systems` names it; `nix flake check --no-build` is green.
- `.github/workflows/gates.yml` gains `boot-r9-venti-scale-x64` on `ubuntu-latest` under explicit TCG, `timeout-minutes: 180`.  The number: the scale stage is 5,000 s (320.835 s x 10 TCG x 1.5 = 4,812 s, rounded; 13-08's own note says its 2,400 s starting point is below a 10x factor), the four stages' worst case is 6,020 s (100.3 min), the builds add ~30 min, and ~50 min remain.
- The records are honest.  `STOR-01`..`STOR-08` are ticked with the host evidence each names (13-02/13-04/13-05/13-06/13-07).  `STOR-09`, `STOR-11` and `STOR-12` stay **pending**: their live `#S` legs are built into the gate but have not run.  `STOR-10` stays **partial** (rule/budget/report half 13-07; kernel-heap half deferred), `STOR-13` stays **pending** (storage half 13-01; engine/UEFI half deferred), and `SCALE-03` stays **pending** until STOR-09..13 are.  `PERM-01`..`PERM-05` are untouched.  `ROADMAP` lists 13-01..13-09 and the decided 64-byte `TagEntry` (no nonce, reversible to 80), the landed `venti/`/`fossil/` crates, the index's in-memory capacity limit, STOR-09's D-31 reading and what remains; `STATE` and `README` tell the same story.  `13-CONTEXT.md` carries D-34 and the D-08..D-34 index; `.planning/WINDOWS.md` carries the unrun live verify.

## Task Commits

Each task was committed atomically:

1. **Task 1: the gate runner, the driver and the flake app** - `c881b78e` (feat)
2. **Task 2: the TCG CI job, sized from the measurement** - `078e9bdb` (chore)
3. **Task 3: the records — every tick and every deferral** - `46c5c352` (docs)

**Post-summary fix:** `440fd2ae` (fix) — the missing-program stage names only `namec:` or `/bin/ventitest`'s own not-found words, so a bare `rc:` in the boot log cannot fail the gate.  The 19-stage transcript selftest and the FAIL red were re-run after it.  The `actuals.commits: 3` above is the task-commit count measured when this file was written.

**Plan metadata:** the docs commit that adds this file (its own hash cannot be in it)

## Files Created/Modified

- `nix/gates/venti-scale-x64.sh` - the 300 TiB image, the QEMU boot, the capture pins and the pass/fail cleanup.
- `gates/x86_64/venti-scale-r9.expect` - the four legs, the exact read-back pin and the elapsed lines.
- `gates/x86_64/venti-scale-r9.selftest.txt` - a synthetic transcript for the pinning selftest (not a guest capture).
- `flake.nix` - the `boot-r9-venti-scale-x64` app.
- `.github/workflows/gates.yml` - the 180-minute TCG job.
- `.planning/REQUIREMENTS.md` - STOR-01..08 ticked; STOR-09/11/12 pending; STOR-10 partial; STOR-13/SCALE-03 pending; PERM untouched.
- `.planning/ROADMAP.md` - Phase 13's plans line, open questions and the progress row.
- `.planning/STATE.md` - the branch's plan 13-09 section and the venue.
- `.planning/WINDOWS.md` - the unrun live verify (open).
- `13-CONTEXT.md` - D-34 and the D-08..D-34 index.
- `README.md` - the storage line and the live leg's venue; the phase checkbox stays unticked.
- `13-09-RED.log` - the selftests, the image staging, the timeout arithmetic and GATE-VENUE not-linux.

## Decisions Made

- **D-34:** one boot, four legs, killed; the full 1 TiB read is pinned by its exact counts and is never weakened.
- **Timeouts from measurement:** scale 5,000 s, mount 120 s, names 300 s, dirs 600 s; the arithmetic is in the driver, the CI comment and the RED log.
- **The records' honesty rule:** a tick needs the evidence the requirement names; the live legs of STOR-09/11/12 are not claimed from a host run.

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 2 - missing test seam] The host-side pinning selftests**
- **Found during:** Task 1
- **Issue:** this host is `aarch64-darwin`; the live gate cannot run, and the plan's only evidence for the pinning would be an unrun boot.
- **Fix:** `R9_VENTI_TRANSCRIPT` replays a fixture through the same expect stages, and `R9_VENTI_CHECK_CAPTURE` runs the shell's capture checks over a file.  Both are host-only and named as selftests; the gate and CI never set them.  The fixture is synthetic and labelled so.
- **Files modified:** `gates/x86_64/venti-scale-r9.expect`, `nix/gates/venti-scale-x64.sh`, `gates/x86_64/venti-scale-r9.selftest.txt`
- **Verification:** 19 stages green; three reds (FAIL, weakened read, wrong block count); shell capture check green and two reds.
- **Committed in:** `c881b78e` (part of Task 1)

**2. [Rule 3 - blocking] The size check used a `stat` form the app's coreutils shadows**
- **Found during:** Task 1
- **Issue:** `stat -c %s` is GNU, `stat -f %z` is BSD; the app's PATH has coreutils first, so a single fallback would misread the file on one platform.
- **Fix:** branch on `uname -s`: `/usr/bin/stat -f %z` on Darwin, `stat -c %s` elsewhere.  The app is `x86_64-linux`; the selftest path stays portable.
- **Files modified:** `nix/gates/venti-scale-x64.sh`
- **Verification:** `bash -n`, shellcheck, the 300 TiB truncate/stat on APFS.
- **Committed in:** `c881b78e` (part of Task 1)

**3. [Rule 3 - venue] The live leg did not run**
- **Found during:** Task 1
- **Issue:** the flake exposes `boot-r9-venti-scale-x64` only on `x86_64-linux`; `nix run` on this `aarch64-darwin` host answers `does not provide attribute 'apps.aarch64-darwin.boot-r9-venti-scale-x64'`.
- **Fix:** no faked green.  `13-09-RED.log` records `GATE-VENUE not-linux` with the exact command and error; the gate, app and CI job are built and evaluated; the live red and green are CI's or an `x86_64-linux` host's.  `.planning/WINDOWS.md` carries the unrun verify.
- **Files modified:** `13-09-RED.log`, `.planning/WINDOWS.md`, `REQUIREMENTS.md`, `STATE.md`, `README.md`
- **Verification:** the exact errors above; the selftests and flake evaluation.
- **Committed in:** `c881b78e` (log), `46c5c352` (records)

**4. [Deviation - timeout] The scale stage is 5,000 s, not the plan's 2,400 s starting point**
- **Found during:** Task 1
- **Issue:** 13-08's own note says 2,400 s is below a 10x TCG factor on its measured 320.8 s host leg.
- **Fix:** 320.835 s x 10 x 1.5 = 4,812 s, rounded up to 5,000 s, with the arithmetic in the driver's header and the CI comment.  The full read is not shrunk; this is a larger bound, not a weaker gate.
- **Files modified:** `gates/x86_64/venti-scale-r9.expect`, `.github/workflows/gates.yml`, `13-09-RED.log`
- **Verification:** the arithmetic and the plan's own 10x warning.
- **Committed in:** `c881b78e`, `078e9bdb`

**5. [Rule 3 - remote-builder venue] The app's build attempt failed in a pre-existing dependency**
- **Found during:** Task 1
- **Issue:** the configured remote `x86_64-linux` builder fails `harvey-tree-amd64`'s proot run (`/bin/sh: can't open '/guest.sh'`), so the app's own derivation was not reached.
- **Fix:** recorded in `13-09-RED.log`; the new shell's shellcheck is green locally and the flake evaluates.  This is a builder/venue failure, not the app; CI's native runner builds the same tree for the other x86_64 gates.
- **Files modified:** `13-09-RED.log`
- **Verification:** the exact builder log; shellcheck; `nix eval`; `nix flake show --all-systems`.
- **Committed in:** `c881b78e` (log)

---

**Total deviations:** 5 (2 test/portability auto-adds, 1 venue, 1 timeout sizing, 1 builder venue)
**Impact on plan:** No requirement is claimed beyond its evidence; the live leg remains the one unmet piece.

## Issues Encountered

- **`GATE-VENUE not-linux`.**  The live red/green is not taken here.  The gate's red before `/bin/ventitest` was staged is the driver's `namec:`/`rc:` failure shape; the live green is CI's or an x86_64-linux host's.  Both are recorded as pending, not passed.
- **A CI runner's workspace may be ext4.**  ext4 caps a file at 16 TiB; the 300 TiB image cannot exist there.  The gate stops with a named venue error rather than shrinking STOR-09.  `R9_VENTI_IMG` can name a pre-made 300 TiB raw image on a filesystem that backs it; an image-format change (qcow2 with a 300 TiB virtual size) is the owner's word.  This is the one question before CI can close the ticks.
- **The remote builder's Harvey tree** fails its proot venue (above); no app or shellcheck failure was found.
- The `scale` leg is the long pole.  The 5,000 s stage covers a 10x TCG factor with 50% margin; if the real TCG leg is slower, the driver names `scale-read`/`scale-elapsed` and the owner decides, never a shortened read.

## Known Stubs

None.  The live leg is pending by venue, not a stub: it is recorded as pending in `REQUIREMENTS.md`, `STATE.md`, `README.md`, `13-09-RED.log` and `.planning/WINDOWS.md`.

## User Setup Required

None for the host-side work.  Before CI can close STOR-09/11/12, the runner needs a 300 TiB-capable filesystem or an image named by `R9_VENTI_IMG`; the owner's word covers any image-format change.

## Next Phase Readiness

- The gate is ready for an `x86_64-linux` host or CI: `env R9_ACCEL=tcg nix run .#boot-r9-venti-scale-x64`.
- The permission suites (`PERM-01`..`PERM-05`) and the minimega testbed are untouched and remain the phase's other half.
- STOR-13's engine/UEFI half (the disk-backed root's boot decision), STOR-10's kernel-heap half and a disk-backed index remain for the kernel-mount plan.
- Nothing is pushed; the branch and its three commits are the record.

---
*Phase: 13-guide-phase-6-storage-engine-and-cluster-permission-suites*
*Completed: 2026-12-12*

## Self-Check: PASSED

- All five created files exist.
- All three task commits are ancestors of HEAD (`c881b78e`, `078e9bdb`, `46c5c352`).
- The SUMMARY's YAML parses (`plan 09`, `status complete`, `actuals.commits 3`).

## Addendum (2026-12-12): the owner removes the gate from CI

**D-35.**  The owner has no hardware that can back a 300 TiB image, and CI must stay fast and cheap: "please don't run even a 1 TiB test in CI because I need those tests to run quickly and not consume many resources."  The 180-minute `boot-r9-venti-scale-x64` job is therefore **removed from `.github/workflows/gates.yml`**; the flake app and `nix/gates/venti-scale-x64.sh` remain as a manual harness for a venue that can back the image (`R9_VENTI_IMG`).  The live red/green is not claimed, and STOR-09, STOR-11 and STOR-12 stay unticked; `WINDOWS.md` carries the item as waived with this reason.  The cheap 13-07 sparse-file host leg remains in `cargo xtask test` (it allocates under 1 MiB, runs in about 100 ms, and does not read 1 TiB).  The records in `REQUIREMENTS.md`, `ROADMAP.md`, `STATE.md`, `README.md` and `13-CONTEXT.md` were updated in the same commit.
