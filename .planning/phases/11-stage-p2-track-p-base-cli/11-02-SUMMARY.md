---
phase: 11-stage-p2-track-p-base-cli
plan: 02
subsystem: userland-cli
tags: [r9, cat, userland, pure-core, thin-shell, manifests, smoke-gate, exit-status]

requires:
  - phase: 11-stage-p2-track-p-base-cli
    provides: "os::r9::exit(&[u8]) — the donor's exits with a message status (plan 11-01)"
  - phase: 09-milestone-std-libstd-r9-native-standard-library
    provides: "the wc crate template, the image engine's rust/replaces entries, test-user"
  - phase: 13-phase-13
    provides: "the mount table and union listing every image's /bin resolves through"

provides:
  - "cat's pure core: a 16 KiB copy loop over injected readers, a Files source and a writer, the donor's three sysfatal messages as the error that is the status"
  - "cat's thin r9 shell: args_os, File::open, cat: MSG on stderr, both streams flushed, std::os::r9::exit(MSG)"
  - "Harvey's cat replaced by the Rust artifact in all 14 images that stage it (11 amd64 + 3 arm64), suite.toml regenerated on both arches"
  - "both smoke drivers' cat missing-file/status stage: cat: can't open /no/such: and $status the same message"
  - "11-02-GATE.log with every r9-replaced: line and each gate's venue"

affects: [11-03, 11-04, 11-05, 11-06, 11-12, 11-13]

actuals:
  tokens: 9137
  tasks: 3
  commits: 4
  plan_head_before: c07f2ab4e9c3faa9ebfc9cf1e0de27b37d84b3ba
  plan_head_after: 7a4c0c2426faa9ccedfdcfad2ff2651881275e29

tech-stack:
  added: []
  patterns:
    - "a core whose error is the process's status: Message holds the donor's bytes, Display for the shell, as_bytes() for os::r9::exit"
    - "the swap set proven by --compare-reference per image; a reference-less image named with its substitute proof"

key-files:
  created:
    - sys/src/libstd_r9/examples/cat/Cargo.toml
    - sys/src/libstd_r9/examples/cat/src/lib.rs
    - sys/src/libstd_r9/examples/cat/src/main.rs
    - sys/src/libstd_r9/examples/cat/Cargo.lock
    - .planning/phases/11-stage-p2-track-p-base-cli/11-02-RED.log
    - .planning/phases/11-stage-p2-track-p-base-cli/11-02-GATE.log
  modified:
    - xtask/src/testuser.rs
    - xtask/manifests/amd64/auth.toml
    - xtask/manifests/amd64/chain.toml
    - xtask/manifests/amd64/churn.toml
    - xtask/manifests/amd64/cpu.toml
    - xtask/manifests/amd64/largemem.toml
    - xtask/manifests/amd64/mempressure.toml
    - xtask/manifests/amd64/net.toml
    - xtask/manifests/amd64/services.toml
    - xtask/manifests/amd64/smpstress.toml
    - xtask/manifests/amd64/suite.toml
    - xtask/manifests/amd64/tier.toml
    - xtask/manifests/arm64/bootfs.toml
    - xtask/manifests/arm64/swap.toml
    - xtask/manifests/arm64/suite.toml
    - gates/aarch64/smoke-r9.expect
    - gates/x86_64/smoke-r9.expect

key-decisions:
  - "The core's error is the donor's message as bytes (Message), Display for saying it, as_bytes() for os::r9::exit — the status is the message, not a code"
  - "A read failure is fatal at once (the donor's sysfatal): unlike wc, a later file is not attempted after a failed read or open"
  - "The 16 KiB buffer is a public const and pinned: the loop asks for it every read; a full buffer is written before the next read"
  - "cat is a USER_CORES entry with an r9-only shell (CAT const), not a USER_SHELLS entry: main.rs uses std::os::r9::exit and builds only for r9"
  - "The manifest entries keep their explicit mode 0755 beside source/from/replaces (the swap.toml precedent) — path, kind and mode stay as the reference"

patterns-established:
  - "A tool whose status is a message: the core returns the message, the shell flushes and calls os::r9::exit(message)"
  - "Two-occurrence smoke staging for an error line and its $status: the same anchor consumed once per stage"

requirements-completed: [CLI-04, CLI-07]

coverage:
  - id: D1
    description: "cat's pure core and thin r9 shell: the donor's copy loop, <stdin> label, the three sysfatal messages, no option parsing and no - stdin alias"
    requirement: CLI-04
    verification:
      - kind: unit
        ref: "nix develop -c cargo test --lib --manifest-path sys/src/libstd_r9/examples/cat/Cargo.toml — 10 passed (one file, two in order, stdin, a literal -, an open error's name, a mid-file read failure, a shut writer, no trailing newline, the 16 KiB buffer, a file larger than it)"
        status: pass
      - kind: integration
        ref: "nix develop -c cargo xtask test-user — cat: 10 tests in 0.00s"
        status: pass
    human_judgment: false
  - id: D2
    description: "Harvey's cat is gone from all 14 images that staged it, in one commit with regenerated suite.toml; every reference list reports r9-replaced: for cat and none reports removed/changed"
    requirement: CLI-07
    verification:
      - kind: e2e
        ref: ".planning/phases/11-stage-p2-track-p-base-cli/11-02-GATE.log — amd64 tier/net/services/churn/auth/cpu and aarch64 bootfs match the reference member list; chain carries r9-replaced: amd64/bin/cat and is red only on the two pre-existing venue additions (hipconfig, ramfs)"
        status: pass
      - kind: unit
        ref: "nix develop -c cargo test -p xtask — 199 + 93 + … passed, 0 failed (suite.toml vs chain.toml, manifest drift, provenance)"
        status: pass
      - kind: e2e
        ref: ".planning/phases/11-stage-p2-track-p-base-cli/11-02-GATE.log — largemem, mempressure, smpstress, suite (amd64) and swap, suite (arm64) assemble with no reference list; held by the engine's drift/provenance checks"
        status: pass
    human_judgment: false
  - id: D3
    description: "The donor's message status is proven at the console: cat /no/such prints cat: can't open /no/such: and echo $status prints the same text without the prefix"
    requirement: CLI-04
    verification:
      - kind: e2e
        ref: "nix run .#boot-r9-smoke (darwin arm64, HVF/TCG) — ALL STAGES PASS, incl. cat-missing-file and cat-missing-status"
        status: pass
      - kind: e2e
        ref: "env R9_ACCEL=tcg nix run .#boot-r9-smoke-x64 — x86_64 venue pending: CI/owner Linux (the flake defines the app only for x86_64-linux)"
        status: unknown
      - kind: e2e
        ref: "nix develop -c cargo xtask gate --arch x86-64 — pending at landing: golden (owner's Linux host only; no CI golden job)"
        status: unknown
    human_judgment: true
    rationale: "The x86_64 smoke gate and the golden gate run only on the owner's Linux venue; this darwin host cannot supply them, so the two-venue claim needs the landing record."

duration: 19min
completed: 2026-12-12
status: complete
---

# Phase 11 Plan 02: cat — the first leaf swap Summary

**Plan 9's `cat` as a Rust pure core and thin r9 shell, its message-as-status pinned on the host and proven at the aarch64 console, and Harvey's cat removed from all 14 images that stage it in one commit with `r9-replaced:` evidence per reference list.**

## Performance

- **Duration:** 19 min
- **Started:** 2026-12-12T03:12:13Z
- **Completed:** 2026-12-12T03:31:00Z
- **Tasks:** 3
- **Files modified:** 22 (4 in the crate, 1 xtask, 14 manifests, 2 expect drivers, 1 RED log; plus this summary and the GATE log)

## Accomplishments

- `sys/src/libstd_r9/examples/cat/` is the second swapped tool: `src/lib.rs` copies over injected readers with the donor's 16 KiB loop and its three `sysfatal` messages (`can't open`, `error reading`, `write error copying`), the error being the message itself; `src/main.rs` is a 38-line shell that flushes both streams and calls `std::os::r9::exit(message)`.
- Ten host pins cover every donor branch, written first and captured failing in `11-02-RED.log` (0 passed; 10 failed), then green (10 passed in 0.00 s); `cat` joins `USER_CORES` as the first r9-only-shell core and `cargo xtask test-user` runs its pins.
- One swap commit switches all 14 manifests — 11 amd64 (auth, chain, churn, cpu, largemem, mempressure, net, services, smpstress, suite, tier) and 3 arm64 (bootfs, swap, suite) — with `suite.toml` regenerated on both arches by `cargo xtask std-upstream-manifest`; no entry was deleted, every path and mode stayed.
- Both smoke drivers gained the missing-file/status stage after `cat /lib/namespace`; the aarch64 gate passed end to end with the Rust cat in the image.

## Task Commits

Each task was committed atomically:

1. **Task 1a: the cat pins, captured failing** — `566deae6` (test)
2. **Task 1b: the core and thin shell** — `a5303210` (feat)
3. **Task 2: the 14-manifest swap + regenerated suite.toml** — `1705068e` (feat)
4. **Task 3a: the cat missing-file/status stage in both drivers** — `7a4c0c24` (test)

**Plan metadata:** the docs commit that carries this summary, `11-02-GATE.log`, STATE.md and ROADMAP.md.

## The swap's reference evidence

Every line below is the engine's, copied from `11-02-GATE.log` (the engine writes member paths without the leading slash; the recap block in the log carries both spellings):

```
r9-replaced: amd64/bin/cat file 755 325264 12594707f464ca0e79c597e3783a5b082a44e0c79ebd62d7ec4b11b04f1f8f22
r9-replaced: arm64/bin/cat file 755 359032 2c4b7610abd6b227c16816526a6c579bb751950aea6c2c870235103830d7249a
```

- **amd64, reference lists:** tier, net, services, churn, auth and cpu each print `image: x86_64/<name> matches the reference member list` (95 to 4442 members). **chain** carries the same `r9-replaced: amd64/bin/cat` line and is red only on the two pre-existing venue additions (`added: amd64/bin/hipconfig`, `added: amd64/bin/ramfs`), both documented in `chain.toml` and red on the branch before this plan; no `removed:` or `changed:` line names cat anywhere.
- **arm64, reference list:** `image: aarch64/bootfs matches the reference member list (151 members)` with `r9-replaced: /arm64/bin/cat`.
- **No reference list:** largemem, mempressure, smpstress, suite (amd64) and swap, suite (arm64) assemble clean; they are held by the engine's two-way drift and Rust provenance checks, and suite.toml by `cargo test -p xtask` — a venue fact, not a skipped check.

## Gates and their venues

| Gate | Venue | Result |
|---|---|---|
| `cargo test --lib` (cat) | darwin arm64, nix develop | 10 passed |
| `cargo xtask test-user` | darwin arm64 | pass — `cat: 10 tests in 0.00s`, every other core unchanged |
| `cargo test -p xtask` | darwin arm64 | pass — 199 + 93 + 8 + 7 + 7 + 10 + 3 + 1, 0 failed |
| `cargo xtask check` | darwin arm64 | pass |
| seven amd64 `--compare-reference` | darwin arm64 (authdomain shim for auth/cpu, below) | cat replaced in all; six match, chain red only on pre-existing additions |
| `--arch aarch64 --image bootfs --compare-reference` | darwin arm64 | matches, cat replaced |
| `nix run .#boot-r9-smoke` | darwin arm64, HVF/TCG | **ALL STAGES PASS**, incl. `cat-missing-file` + `cat-missing-status` |
| `env R9_ACCEL=tcg nix run .#boot-r9-smoke-x64` | venue pending: CI/owner Linux | the flake defines `boot-r9-smoke-x64` only for x86_64-linux; this host is darwin arm64 |
| `cargo xtask gate --arch x86-64` (golden) | pending at landing: golden | the owner's Linux host only (KVM + drawterm + rio); no CI golden job |

The live status proof, from the retained capture (`target/gates/smoke-r9/smoke-r9.log`):

```
cat: can't open /no/such: '/no' devroot: name not found (os error 1)
process 11 exited: "can't open /no/such: '/no' devroot: name not found (os error 1)"
% echo $status
can't open /no/such: '/no' devroot: name not found (os error 1)
```

## Files Created/Modified

- `sys/src/libstd_r9/examples/cat/src/lib.rs` — the core: `BUFFER`, `STDIN`, `Message`, `Files`, `copy`, `run`, and the ten pins.
- `sys/src/libstd_r9/examples/cat/src/main.rs` — the thin shell (`args_os`, `File::open`, `cat: MSG`, flush, `os::r9::exit`).
- `sys/src/libstd_r9/examples/cat/{Cargo.toml,Cargo.lock}` — its own workspace, no dependencies.
- `xtask/src/testuser.rs` — `CAT` joins `USER_CORES`; the r9-only-shell list and the exact-list pin updated.
- `xtask/manifests/{amd64,arm64}/*.toml` — 14 cat entries switched to `source = "rust"`, `from = target/std/<arch>/cat.elf`, `replaces = "<arch>/bin/cat"`; both `suite.toml` regenerated.
- `gates/{aarch64,x86_64}/smoke-r9.expect` — the `cat /no/such` error and `$status` stages.
- `.planning/phases/11-stage-p2-track-p-base-cli/11-02-{RED,GATE}.log` — the red evidence and every gate line with its venue.

## Decisions Made

- The core's error type holds the donor's message as bytes; `Display` says it for the shell, `as_bytes()` hands it to `os::r9::exit` — the status is the message, byte for byte.
- A read failure stops at once, as the donor's `sysfatal` does; a later operand is not attempted (unlike `wc`, which continues).
- The `mode = "0755"` line stays on each switched entry (the `swap.toml` precedent) rather than relying on the rust default, so the manifest reads as path, kind and mode unchanged.
- `cat` is listed as a core with an r9-only shell via a named `CAT` constant; the test-user leg preflights its `lib.rs` and skips the host shell build it cannot do.

## Deviations from Plan

**Verification-scope note (not a code deviation): the auth and cpu reference runs used a session-only macOS `authdomain-gen` shim.** `R9_AUTHDOMAIN_GEN` is unset on the Mac devshell by design (the flake builds the generator only where the donor `encrypt` does not collide with `<unistd.h>`); the shim compiled the store's donor sources with that symbol renamed `p9encrypt` — same algorithm, same bytes — and both images then matched their reference lists (95 and 4442 members) with `r9-replaced: amd64/bin/cat`. This is the same class of session-only shim plan 01-19 recorded (there, run inside Linux), and it is written out in `11-02-GATE.log`. The Linux venue remains the authoritative run.

No code deviation was needed: the plan executed as written.

## Issues Encountered

- `chain --compare-reference` is red on two `added:` members (hipconfig, ramfs) that predate this plan and are documented in `chain.toml` as deliberate r9 venue members; the swap's own check (cat replaced, never removed/changed) passes. Recorded as a pre-existing condition, not fixed here.
- The first attempt at the reference-less loop mis-split the `arch image` pair under zsh and logged six `exit status: 2` lines; those operator-error sections were removed from the log before the correct runs were appended.

## User Setup Required

None — no external service configuration required. The x86_64 smoke and golden gates need the owner's Linux venue at landing.

## Next Phase Readiness

- `cat` is live from every image that stages it, on both architectures' manifests; `echo` (plan 11-03) repeats the same four-part shape.
- The message-status seam is proven end to end, so `echo`, `ls`, `bind`, `mount` and `rc` can return the donor's words through `os::r9::exit`.
- Both smoke drivers now carry the two-occurrence error/status pattern the next leaves extend.

---
*Phase: 11-stage-p2-track-p-base-cli*
*Completed: 2026-12-12*

## Self-Check: PASSED

- All six created/recorded files exist (the cat crate's three sources, the RED log, the GATE log, this summary).
- All four task commits are ancestors of HEAD: 566deae6, a5303210, 1705068e, 7a4c0c24.
