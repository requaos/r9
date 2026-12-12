---
phase: 11-stage-p2-track-p-base-cli
plan: 05
subsystem: userland-cli
tags: [r9, bind, clitest, plan9, namespace, mountflags, manifests, smoke-gate, cli-02, cli-07]

requires:
  - phase: 11-stage-p2-track-p-base-cli
    provides: "11-04's MetadataExt and the OsArgParser the core parses with"
  - phase: 11-stage-p2-track-p-base-cli
    provides: "11-01's os::r9::{bind, unmount, MountFlags, rfork_self, fork, wait, exit} and CommandExt::exec"
  - phase: 11-stage-p2-track-p-base-cli
    provides: "11-03a's devmnt tag partition, so the 640-fork sweep completes"

provides:
  - "the bind crate: the donor's four letters and clusters, its two-operand and after/before rules, its usage line, its three-way failure wording and -q, pinned by 13 host tests"
  - "the thin r9 shell: Flags mapped to std::os::r9::MountFlags, exists by std::fs::metadata, flush and os::r9::exit"
  - "/bin/bind staged from the Rust artifact in nine manifests (auth, chain, cpu, net, services, bootfs, swap and both regenerated suites); chain gains bind for the first time with replaces"
  - "clitest, a new r9-only harness member on chain and bootfs: a private name space, nine fork-and-exec bind checks and unmount by name, ending clitest: PASS 9 checks"
  - "the clitest stage in both smoke drivers, with a fail-fast marker for an absent binary, and 11-05-GATE.log's reference and venue records"

affects: [11-06, 11-12, 11-13]

actuals:
  tokens: 14591
  tasks: 3
  commits: 6
  plan_head_before: f8508576683597a72b312e9ec32cb1d2a31a26cb
  plan_head_after: 7337f81683f1847becee46765566b0f2d8a3272a

tech-stack:
  added: []
  patterns:
    - "a name-space tool's live proof as a self-checking program: RFNAMEG first, fork and exec the image's real /bin/bind, read the pipes, wait with os::r9::wait"
    - "an accumulating check sequence ordered so a replace cannot discard what a union check builds"
    - "a gate fail-fast marker for a missing binary, because the kernel's idle dumps reset a stage's clock"

key-files:
  created:
    - sys/src/libstd_r9/examples/bind/Cargo.toml
    - sys/src/libstd_r9/examples/bind/Cargo.lock
    - sys/src/libstd_r9/examples/bind/src/lib.rs
    - sys/src/libstd_r9/examples/bind/src/main.rs
    - sys/src/libstd_r9/examples/clitest/Cargo.toml
    - sys/src/libstd_r9/examples/clitest/Cargo.lock
    - sys/src/libstd_r9/examples/clitest/src/main.rs
    - .planning/phases/11-stage-p2-track-p-base-cli/11-05-RED.log
    - .planning/phases/11-stage-p2-track-p-base-cli/11-05-GATE.log
  modified:
    - xtask/src/testuser.rs
    - xtask/manifests/amd64/auth.toml
    - xtask/manifests/amd64/chain.toml
    - xtask/manifests/amd64/cpu.toml
    - xtask/manifests/amd64/net.toml
    - xtask/manifests/amd64/services.toml
    - xtask/manifests/amd64/suite.toml
    - xtask/manifests/arm64/bootfs.toml
    - xtask/manifests/arm64/swap.toml
    - xtask/manifests/arm64/suite.toml
    - gates/aarch64/smoke-r9.expect
    - gates/x86_64/smoke-r9.expect

key-decisions:
  - "the leg's unmount-by-name step is named (clitest: ok unmount-by-name) but is not one of the nine counted checks: 11-06 adds seven, for PASS 16 as the plan index says"
  - "-q is a success in the core: the status is empty and nothing is written, whatever the bind or access said"
  - "the shell answers exists with std::fs::metadata, the donor's access(name, 0); the kernel's bind is the only mutation"
  - "the child inherits clitest's stdin, never Stdio::null: by the second check the private /dev is #e and /dev/null is not there"
  - "the drivers fail fast on can't exec '/bin/clitest': the kernel's idle dumps reset a stage's clock, so a bare timeout would never name a missing binary"
  - "chain's bind carries replaces (the Harvey tree has the file) while the comparison still reports it r9-built, its reference bake never staging it"

patterns-established:
  - "a live name-space leg in a private group: nothing the harness binds reaches the shell or a sibling"
  - "a gate stage whose exact verdict line carries the count, plus a named fail-fast for the binary's absence"

requirements-completed: [CLI-02, CLI-07]

coverage:
  - id: D1
    description: "bind implements the donor's four letters and clusters, its two-operand and after/before refusals, its usage line, its three failure wordings and -q, with an exact status word each"
    requirement: CLI-02
    verification:
      - kind: unit
        ref: "nix develop -c cargo test --lib --manifest-path sys/src/libstd_r9/examples/bind/Cargo.toml (13 passed, twice)"
        status: pass
      - kind: integration
        ref: "nix develop -c cargo xtask test-user (bind: 13 tests in 0.00s)"
        status: pass
    human_judgment: false
  - id: D2
    description: "/bin/bind is the Rust artifact in every image that stages it and chain gains it; both suite files regenerated; every reference image reports bind replaced or built"
    requirement: CLI-07
    verification:
      - kind: integration
        ref: "cargo xtask image --compare-reference: chain and bootfs r9-built bind/clitest lines; net, services, auth, cpu, bootfs r9-replaced bind"
        status: pass
      - kind: integration
        ref: "nix develop -c cargo test -p xtask (manifest parse and suite-generation holds)"
        status: pass
    human_judgment: false
  - id: D3
    description: "clitest proves the bind flags, the usage refusal, the three wordings, -q and unmount by name in a private name space, live, on aarch64"
    requirement: CLI-02
    verification:
      - kind: e2e
        ref: "nix run .#boot-r9-smoke twice: nine clitest: ok lines, clitest: PASS 9 checks, ALL STAGES PASS, sweep 640"
        status: pass
    human_judgment: false
  - id: D4
    description: "The x86_64 smoke gate runs on its venue, or the venue limitation is recorded exactly"
    requirement: CLI-07
    verification:
      - kind: other
        ref: "11-05-GATE.log: pending at landing: x86_64 smoke — the flake app is x86_64-linux only; the attribute error is retained"
        status: unknown
    human_judgment: true
    rationale: "The x86_64 smoke needs CI ubuntu-latest or the owner's Linux host; this darwin arm64 host has no such flake attribute."
  - id: D5
    description: "The golden gate is green on its Linux venue, or recorded pending at landing: golden; no prompt proxy stands in"
    requirement: CLI-07
    verification:
      - kind: other
        ref: "11-05-GATE.log: pending at landing: golden — nix develop -c cargo xtask gate --arch x86-64"
        status: unknown
    human_judgment: true
    rationale: "The golden gate's only venue is the owner's Linux host (KVM + drawterm + rio); it cannot run here, and a prompt is never a substitute."

duration: 1h45min
completed: 2026-12-12
status: complete
---

# Phase 11 Plan 05: The `bind` Swap and `clitest`'s Bind Leg Summary

**`bind` is the donor's, rule for rule — four letters and their clusters, the two-operand and after/before refusals, the exact usage line, the three-way failure wording and `-q`'s silent success — staged from the Rust artifact in every image that carries it, and proven live by a new `clitest` that takes a private name space, forks and execs the image's own `/bin/bind`, runs nine named checks and leaves by `unmount`.**

## Performance

- **Duration:** 1 h 45 min
- **Started:** 2026-12-12T06:59:39Z
- **Completed:** 2026-12-12T08:44:00Z
- **Tasks:** 3
- **Files modified:** 20 tracked files (8 crate files, testuser, 9 manifests, 2 drivers) plus the RED/GATE logs

## Accomplishments

- The `bind` core is the donor's `bind.c` rule for rule: `-a`/`-b`/`-c`/`-q` through
  `OsArgParser` (clusters and `-q` riding along), exactly two operands and never after *and*
  before, the usage line to the byte with status `usage`, the three failure wordings
  (`bind: NEW: ERR`, `bind: OLD: ERR`, `bind NEW OLD: ERR`) from `Sys::exists`, `-q` swallowing
  a failure into an empty status, and names carried as bytes.  Thirteen host pins.
- The shell is 49 lines: `args_os`, `Flags` → `MountFlags` (`MREPL`/`MBEFORE`/`MAFTER`/
  `MCREATE`), `exists` by `std::fs::metadata`, a flush, and `std::os::r9::exit`.  It is the
  only place the kernel is called; `bind` is in `USER_CORES`, and its shell is r9-only so it
  stays out of `USER_SHELLS`.
- `clitest` is a new r9-only harness member: its first act is a private name-space group, then
  nine checks that build one accumulating namespace — `-c` with the default replace first,
  a bare replace, `-a`, `-b`, the `-a -b` usage, the three wordings and `-q` — each in a child
  forked from the single-threaded process and exec'd through `CommandExt::exec`, the parent
  reading the pipes and waiting with `os::r9::wait`.  It leaves by `unmount` in reverse and
  prints the exact `clitest: PASS 9 checks` the gates require.
- `/bin/bind` is `source = "rust"` in auth, cpu, net, services (amd64), bootfs and swap
  (arm64), all with `replaces` and mode 0755; chain gains bind for the first time with
  `replaces` (the Harvey tree has the file, the reference never staged it); clitest joins
  chain and bootfs as a new member with no `replaces`; both suite files were regenerated.
- Both smoke drivers type `clitest` after the `ls` stages and require the exact verdict; a
  fail-fast marker names an absent `/bin/clitest` at once.

## The nine bind checks

| # | Check | What it proves | Line |
|---|-------|----------------|------|
| 1 | `bind -c #e /dev` | `-c` accepted with the default replace; `/dev/path` resolves to `#e/path` | `clitest: ok bind-c-default-replace` |
| 2 | `bind #e /dev` | the bare replace, after check 1's `-c` | `clitest: ok bind-replace-after-c` |
| 3 | `bind -a #d /dev` | `#d` unioned after; `/dev/0` resolves | `clitest: ok bind-a-after-replace` |
| 4 | `bind -b #c /dev` | `#c` unioned before; `/dev/cons` resolves | `clitest: ok bind-b-before-union` |
| 5 | `bind -a -b x y` | the usage line and status `usage`, the tool's check before the kernel's | `clitest: ok bind-a-b-usage` |
| 6 | `bind /no/such /dev` | `bind: /no/such: ERR`, status `bind` | `clitest: ok bind-missing-new-wording` |
| 7 | `bind #e /no/such` | `bind: /no/such: ERR` (the old name), status `bind` | `clitest: ok bind-missing-old-wording` |
| 8 | `bind #e /dev/cons` | `bind #e /dev/cons: ERR`, status `bind` | `clitest: ok bind-file-target-wording` |
| 9 | `bind -q /no/such /dev` | the empty status and nothing written | `clitest: ok bind-q-silent` |

The leg then leaves by name in reverse — `#c`, `#d`, `#e` at `/dev` through
`std::os::r9::unmount` — named `clitest: ok unmount-by-name` but not counted: 11-06 raises the
verdict to `PASS 16 checks` with its seven mount checks.

## The manifest set

| Image | Entry | Source | replaces |
|-------|-------|--------|----------|
| amd64 auth, cpu, net, services | `/amd64/bin/bind` | rust, `target/std/x86_64/bind.elf` | `amd64/bin/bind` |
| amd64 chain (new member) | `/amd64/bin/bind` | rust, `target/std/x86_64/bind.elf` | `amd64/bin/bind` |
| amd64 chain (new member) | `/amd64/bin/clitest` | rust, `target/std/x86_64/clitest.elf` | none |
| arm64 bootfs, swap | `/arm64/bin/bind` | rust, `target/std/aarch64/bind.elf` | `arm64/bin/bind` |
| arm64 bootfs (new member) | `/arm64/bin/clitest` | rust, `target/std/aarch64/clitest.elf` | none |

`cargo xtask std-upstream-manifest` rewrote both suite files from `chain.toml`/`bootfs.toml`.

## Reference proofs (11-05-GATE.log)

```
r9-built:    amd64/bin/bind    file 755 260720 db450040feb47402d32552b6d056ace611fae9937116a210f40664459dc05ec7
r9-built:    amd64/bin/clitest file 755 337008 294722eeecf85e7362d87a277a62d5899cc60e629df7536bcb2fe1031bbaccbc
r9-replaced: amd64/bin/bind    file 755 260720 db450040feb47402d32552b6d056ace611fae9937116a210f40664459dc05ec7
r9-built:    arm64/bin/clitest file 755 377720 30bb5143bdca85f131ded1e482ca8700a838260dada64e90812b1898a9658ec1
r9-replaced: arm64/bin/bind    file 755 292608 74267b73622ded80959ea1612cbf870e8593236fe115e2f79e9eb4afe53c3092
```

| Venue | Image | Result |
|-------|-------|--------|
| x86_64 reference | chain | 75 members; bind and clitest **r9-built**; exit 1 only on the two pre-existing added lines (hipconfig, ramfs) |
| x86_64 reference | net, services, auth, cpu | bind **r9-replaced**; matches the reference member list (64, 4517, 95, 4442), exit 0; auth/cpu via the session-only macOS authdomain-gen shim 11-02 recorded |
| aarch64 reference | bootfs | 167 members; bind **r9-replaced**, clitest **r9-built**; matches the reference member list (151), exit 0 |
| x86_64, no reference list | suite | image built (104 members), exit 0; the engine's drift and provenance checks are the proof, plus the suite-manifest xtask test |
| aarch64, no reference list | swap, suite | images built (155, 196 members), exit 0; same named substitute |

## Gates and venues

| Gate | Venue | Result |
|------|-------|--------|
| `cargo test --lib` (bind) | this host | 13 passed, green (twice: directly and via test-user) |
| `cargo xtask test-user` | this host | exit 0; `bind: 13 tests in 0.00s` |
| `cargo test -p xtask` | this host | exit 0: 199 + 1 + 93 + 8 + 7 + 7 + 10 + 3 passed |
| `cargo xtask check` | this host | exit 0 |
| `nix run .#boot-r9-smoke` | this host (darwin arm64, HVF, smp 2) | **green twice**; `clitest: PASS 9 checks`, 49 stage-ok lines, sweep 640, ALL STAGES PASS |
| `env R9_ACCEL=tcg nix run .#boot-r9-smoke-x64` | CI ubuntu-latest or the owner's Linux host | **pending at landing: x86_64 smoke** — the flake app is x86_64-linux only; the attribute error is retained |
| `cargo xtask gate --arch x86-64` | the owner's Linux host (KVM + drawterm + rio) alone | **pending at landing: golden** |

No prompt proxy stands in for the golden gate.

## Files Created/Modified

- `sys/src/libstd_r9/examples/bind/src/lib.rs` — the donor's core: flags, arity, usage,
  three wordings, `-q`, and the 13 pins.
- `sys/src/libstd_r9/examples/bind/src/main.rs` — the 49-line shell over `os::r9`.
- `sys/src/libstd_r9/examples/bind/{Cargo.toml,Cargo.lock}` — its workspace.
- `sys/src/libstd_r9/examples/clitest/src/main.rs` — the private-name-space harness and the
  nine bind checks.
- `sys/src/libstd_r9/examples/clitest/{Cargo.toml,Cargo.lock}` — its workspace, no core.
- `xtask/src/testuser.rs` — `BIND` joins `USER_CORES`; clitest is in neither list.
- `xtask/manifests/{amd64,arm64}/*.toml` — the nine-manifest swap and both regenerated suites.
- `gates/{aarch64,x86_64}/smoke-r9.expect` — the clitest stage, its fail-fast marker, and the
  updated stage lists.
- `11-05-RED.log` — the 13 pins failing, and the gate red with the binary absent.
- `11-05-GATE.log` — the nine check lines, every reference line, both smoke runs, the venues.

## Decisions Made

- **The unmount-by-name step is not counted.**  The plan's nine checks plus 11-06's seven must
  make `PASS 16`; the leg's `unmount` assertion is named (`ok unmount-by-name`) and fails the
  program, but the count stays nine.
- **`-q` is a success in the core.**  `Status::Ok` and an empty status word, with nothing
  written, whatever the bind and access said — the donor's `exits(0)`.
- **The child inherits stdin.**  `Stdio::null()` opens `/dev/null` inside the exec, and after
  check 1 the private `/dev` is the environment device: there is no `/dev/null` to open.  bind
  never reads stdin, so inheritance is faithful and safe.
- **The drivers fail fast on an absent binary.**  The kernel's idle dumps reset an expect
  stage's clock, so the stage would never time out; `can't exec: '/bin/clitest'` now names it.

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 1 — bug] the child's `Stdio::null()` died after the first replace**
- **Found during:** the first aarch64 green attempt
- **Issue:** check 1 replaces the private `/dev` with `#e`; check 2's child exec then tried to
  open `/dev/null` (the std's null stream) and failed with
  `'/dev/null' devenv: name not found`, status `exec`.
- **Fix:** the child inherits clitest's stdin; bind never reads it, and the private name space
  cannot take it away.  Pinned by the live leg itself (checks 2–9 now run).
- **Files modified:** `sys/src/libstd_r9/examples/clitest/src/main.rs`
- **Commit:** `7337f816`
- **Evidence:** the failed attempt's lines are in `11-05-GATE.log`

**2. [Rule 2 — missing fail-fast] a missing `/bin/clitest` never failed the stage**
- **Found during:** the first red run
- **Issue:** with the binary absent, rc and init said so and the prompt returned, but the
  kernel's periodic idle dumps reset expect's clock, so the 600 s stage timeout never fired.
- **Fix:** both drivers carry an `expect_before` rule that names
  `can't exec: '/bin/clitest'` and exits 1 at once; the clean red was then captured.
- **Files modified:** `gates/aarch64/smoke-r9.expect`, `gates/x86_64/smoke-r9.expect`
- **Commit:** `9ec20d72` (amended)
- **Evidence:** `11-05-RED.log`

**3. [Rule 1 — verification-pattern slip] the reference line has no leading slash**
- **Found during:** Task 3 (the reference proof)
- **Issue:** the plan names `r9-replaced: /amd64/bin/bind`; the engine prints the Harvey path
  without its leading slash (`r9-replaced: amd64/bin/bind`), as every earlier log shows.
- **Fix:** the GATE log's INDEX line maps the plan's grep to the engine's exact lines; no
  engine output is fabricated.
- **Files modified:** `11-05-GATE.log`
- **Commit:** the docs commit

**4. [Rule 2 — added evidence] the amd64 `suite` image ran without a comparison too**
- **Found during:** Task 3 (the reference-less images)
- **Issue:** the plan names arm64 `swap` and `suite`; the amd64 `suite` is also generated and
  reference-less.
- **Fix:** ran `cargo xtask image --arch x86-64 --image suite` and recorded it with the same
  named substitute (the engine's drift and provenance checks, plus the suite xtask test).
- **Files modified:** `11-05-GATE.log`
- **Verification:** exit 0, 104 members
- **Commit:** the docs commit

---

**Total deviations:** 4 auto-fixed (2 Rule 1, 2 Rule 2)
**Impact on plan:** No scope creep: the donor's semantics stand, the gate is stronger (a missing
binary fails at once), and the evidence records the engine's real format and every venue.

## Issues Encountered

- The pre-existing aarch64 std-suite long-path wedge is known and out of scope; it does not
  touch this plan's gates.
- The kernel's idle `wedgedbg` dumps reset an expect stage's clock; the clitest stage carries
  its own fail-fast rather than relying on a timeout.

## Self-Check: PASSED
