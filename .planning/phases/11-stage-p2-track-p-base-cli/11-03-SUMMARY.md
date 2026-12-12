---
phase: 11-stage-p2-track-p-base-cli
plan: 03
subsystem: userland-cli
tags: [r9, echo, userland, pure-core, thin-shell, manifests, smoke-gate, flush, blocker]

requires:
  - phase: 11-stage-p2-track-p-base-cli
    provides: "os::r9::exit(&[u8]) and the std's line-buffered stdout (plan 11-01)"
  - phase: 11-stage-p2-track-p-base-cli
    provides: "the cat leaf's 14-manifest swap shape and the two smoke drivers' staged markers (plan 11-02)"
  - phase: 09-milestone-std-libstd-r9-native-standard-library
    provides: "the wc crate template, the image engine's rust/replaces entries, test-user"

provides:
  - "echo's pure core: the donor's one -n flag, the one-blank join, the newline unless -n, one buffer/one write_all/one flush, the stream's error returned to the shell"
  - "echo's thin r9 shell: args_os, echo: write error: ERRSTR on stderr, the write error message status through os::r9::exit"
  - "Harvey's echo replaced by the Rust artifact in all 14 images that stage it (11 amd64 + 3 arm64), suite.toml regenerated on both arches"
  - "both smoke drivers' echo -n flush stage (r9echo1r9echo2 contiguous, no newline between the words)"
  - "11-03-GATE.log with every reference line, every host leg, the smoke attempts and the sweep blocker"

affects: [11-04, 11-05, 11-06, 11-12, 11-13]

actuals:
  tokens: 5665
  tasks: 3
  commits: 4
  plan_head_before: c268e606498577d2f1187161ecd2ae3ff73b1d44
  plan_head_after: 61201391e183234b2b88ffd312e7c6687da4ffe0

tech-stack:
  added: []
  patterns:
    - "a tool with no option parser: only argv[1] == -n is a flag; -- and a second -n are operands"
    - "the line-buffer flush is a live contract: the core flushes and the shell flushes again before os::r9::exit"
    - "an interleaving-tolerant live stage: the two words are joined by rc's ^ in ONE echo so the output marker is contiguous while the typed line never contains it"

key-files:
  created:
    - sys/src/libstd_r9/examples/echo/Cargo.toml
    - sys/src/libstd_r9/examples/echo/src/lib.rs
    - sys/src/libstd_r9/examples/echo/src/main.rs
    - sys/src/libstd_r9/examples/echo/Cargo.lock
    - .planning/phases/11-stage-p2-track-p-base-cli/11-03-RED.log
    - .planning/phases/11-stage-p2-track-p-base-cli/11-03-GATE.log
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
  - "echo -n -n prints -n WITHOUT a newline: argv[1]'s -n suppresses the newline and the second -n is an operand — the donor's echo.c over the plan's prose slip (which said 'and a newline'); the research carries the same slip"
  - "the echo -n live stage joins the two words with rc's ^ in one echo: two separate processes' outputs are never adjacent (the kernel's page-in fault lines interleave), and the plan's contiguity is only observable inside one process's single write"
  - "the 14-entry swap keeps each path and mode, from = target/std/<arch>/echo.elf, replaces = <arch>/bin/echo; the hecho and /boot/tcp9901 entries that also name amd64/bin/echo are other programs' and stay harvey"
  - "echo is a USER_CORES entry with an r9-only shell (the ECHO const), like cat: main.rs uses std::os::r9::exit and builds only for r9"

patterns-established:
  - "A partial-line tool: one byte buffer, one write_all, one flush; the shell flushes again and exits the donor's message status"
  - "A flush stage that is interleaving-proof: rc ^ joins the words into one process's output, so no kernel line can sit between them"

requirements-completed: []

coverage:
  - id: D1
    description: "echo's pure core and thin r9 shell: the donor's single flag, blank join, newline and write-error status, pinned on the host"
    requirement: CLI-05
    verification:
      - kind: unit
        ref: "nix develop -c cargo test --lib --manifest-path sys/src/libstd_r9/examples/echo/Cargo.toml — 11 passed twice (echo -n, a second -n, -n before operands, --, no operands, the one-blank join with an empty operand, blanks kept, non-UTF-8 bytes, one write for the line, a failing write, a failing flush)"
        status: pass
      - kind: integration
        ref: "nix develop -c cargo xtask test-user — echo: 11 tests in 0.00s"
        status: pass
    human_judgment: false
  - id: D2
    description: "Harvey's echo is gone from all 14 images that staged it, in one commit with regenerated suite.toml; every reference list reports r9-replaced: for echo and none reports removed/changed"
    requirement: CLI-07
    verification:
      - kind: e2e
        ref: ".planning/phases/11-stage-p2-track-p-base-cli/11-03-GATE.log — amd64 tier/net/services/churn/auth/cpu and aarch64 bootfs match the reference member list; chain carries r9-replaced: amd64/bin/echo and is red only on the two pre-existing venue additions (hipconfig, ramfs)"
        status: pass
      - kind: unit
        ref: "nix develop -c cargo test -p xtask — 199 + 1 + 93 + 8 + 7 + 7 + 10 + 3, 0 failed (suite.toml vs chain.toml/bootfs.toml, drift, provenance)"
        status: pass
      - kind: e2e
        ref: ".planning/phases/11-stage-p2-track-p-base-cli/11-03-GATE.log — largemem, mempressure, smpstress, suite (amd64) and swap, suite (arm64) assemble with no reference list; held by the engine's drift/provenance checks"
        status: pass
    human_judgment: false
  - id: D3
    description: "echo -n's partial line survives at the console on both architectures, and the golden gate is green at landing"
    requirement: CLI-05
    verification:
      - kind: e2e
        ref: "nix run .#boot-r9-smoke (darwin arm64, HVF) — the echo -n stage PASSES (r9echo1r9echo2 contiguous, no newline after r9echo1, fresh prompt); the 640-fork sweep that wedged at 433-435 Rust echo execs is green twice after 11-03a's devmnt tag-partition fix (640 spawn lines each run; `11-03a-SUMMARY.md`)"
        status: pass
      - kind: e2e
        ref: "env R9_ACCEL=tcg nix run .#boot-r9-smoke-x64 — x86_64 venue pending: CI/owner Linux (the flake defines the app only for x86_64-linux)"
        status: unknown
      - kind: e2e
        ref: "nix develop -c cargo xtask gate --arch x86-64 — pending at landing: golden (owner's Linux host only; no CI golden job)"
        status: unknown
    human_judgment: false

duration: 1h 20m
completed: 2026-12-12
status: complete
---

# Phase 11 Plan 03: echo — the second leaf swap Summary

**Plan 9's `echo` as a Rust pure core and thin r9 shell, its single-flag/join/newline/write-error rules pinned on the host, Harvey's echo removed from all 14 images in one commit, and `echo -n`'s partial line proven flushed at the console — with the swap's aarch64 gate blocked by a pre-existing kernel/mount limiter in the 640-fork sweep.**

## Performance

- **Duration:** ~1 h 20 min (the smoke investigations included)
- **Started:** 2026-12-12T03:36:04Z
- **Completed:** 2026-12-12 (stopped at the blocker)
- **Tasks:** 3 (2 fully green, 1 green in its own stage and blocked at the pre-existing sweep)
- **Files modified:** 21 in the plan's source set + the RED/GATE logs and this summary

## Accomplishments

- `sys/src/libstd_r9/examples/echo/` is the third swapped tool: `src/lib.rs` builds the donor's one byte buffer (only a first `-n` is the flag, one blank between operands, a newline unless `-n`), writes it with one `write_all` and flushes; a write or flush error is returned to the shell. `src/main.rs` reads `args_os`, calls `echo::run` on the locked stdout, says `echo: write error: ERRSTR` on stderr and exits the donor's `write error` status through `std::os::r9::exit`.
- Eleven host pins cover every donor branch, written first and captured failing in `11-03-RED.log` (0 passed; 11 failed), then green twice (11 passed in 0.00 s); `echo` joins `USER_CORES` with an r9-only shell (`ECHO`), and `cargo xtask test-user` runs its pins as `echo: 11 tests in 0.00s`.
- One swap commit switches all 14 manifests — 11 amd64 (auth, chain, churn, cpu, largemem, mempressure, net, services, smpstress, suite, tier) and 3 arm64 (bootfs, swap, suite) — with `suite.toml` regenerated on both arches; no entry was deleted, every path and mode stayed, and the `hecho`/`tcp9901` entries that also read `amd64/bin/echo` were left alone.
- Both smoke drivers gained the `echo -n` flush stage. The aarch64 run proves it: the wire carries `r9echo1r9echo2f` — the concatenated marker, no newline after `r9echo1`, then the kernel's fault line — and the prompt stage follows. The first attempt (the plan's two-process line) already proved the line survived (`r9echo1fault: …`, then `r9echo2`); only the two processes' adjacency was unobservable.

## Task Commits

Each task was committed atomically:

1. **Task 1a: echo's pins, captured failing** — `62a9131f` (test)
2. **Task 1b: the core and flushing shell** — `0eda4b62` (feat)
3. **Task 2: the 14-manifest swap + regenerated suite.toml** — `99184097` (feat)
4. **Task 3a: the echo -n flush stage in both drivers** — `61201391` (test)

**Plan metadata:** the docs commit carrying this summary and `11-03-GATE.log`.

## The swap's reference evidence

Every reference list carries the swap (the engine writes member paths without the leading slash; the recap block in `11-03-GATE.log` carries both spellings):

```
r9-replaced: amd64/bin/echo file 755 254800 1c5dd0ce045815bb97148aa8c8f884fe6f68b74f1f678ff464bb2f7770c1f93a
r9-replaced: arm64/bin/echo file 755 285912 d8e0d7ea13e2d4db0b6e5fe2998dfd205cd2957b55b6a7e804b518ffe673a228
```

- **amd64, reference lists:** tier, net, services, churn, auth and cpu each print `image: x86_64/<name> matches the reference member list` (52 to 4442 members). **chain** carries `r9-replaced: amd64/bin/echo` and is red only on the two pre-existing venue additions (`added: amd64/bin/hipconfig`, `added: amd64/bin/ramfs`), as before this plan; no `removed:` or `changed:` line names echo anywhere.
- **arm64, reference list:** `image: aarch64/bootfs matches the reference member list (151 members)` with `r9-replaced: arm64/bin/echo`.
- **No reference list:** largemem, mempressure, smpstress, suite (amd64) and swap, suite (arm64) assemble with exit 0; held by the engine's two-way drift/provenance checks and suite.toml by `cargo test -p xtask`.

## Gates and their venues

| Gate | Venue | Result |
|---|---|---|
| `cargo test --lib` (echo) | darwin arm64, nix develop | 11 passed twice (RED first: 11 failed) |
| `cargo xtask test-user` | darwin arm64 | pass — `echo: 11 tests in 0.00s` |
| `cargo test -p xtask` | darwin arm64 | pass — 199 + 1 + 93 + 8 + 7 + 7 + 10 + 3, 0 failed |
| `cargo xtask check` | darwin arm64 | pass |
| seven amd64 `--compare-reference` | darwin arm64 (authdomain shim for auth/cpu) | echo replaced in all; six match, chain red only on pre-existing additions |
| `--arch aarch64 --image bootfs --compare-reference` | darwin arm64 | matches, echo replaced |
| `nix run .#boot-r9-smoke` | darwin arm64, HVF/TCG | **RED at the pre-existing sweep** (433-435 Rust echo execs); the new echo -n stage PASSES |
| `env R9_ACCEL=tcg nix run .#boot-r9-smoke-x64` | venue pending: CI/owner Linux | the flake defines it only for x86_64-linux; this host is darwin arm64 |
| `cargo xtask gate --arch x86-64` (golden) | pending at landing: golden | the owner's Linux host only (KVM + drawterm + rio); no CI golden job |

The live flush proof, from the retained capture (`11-03-GATE.log` and `target/11-03-gates/smoke-a64-echo-n-capture.log`):

```
% echo -n r9echo1^r9echo2; echo
fault: ... page-in ...
r9echo1r9echo2fault: text page-in va=0x1e000
...
%
```

**Was the output ever lost?** No: in the first attempt (the plan's two-process line) the wire already carried `r9echo1` in full, immediately followed by the second process's page-in fault line and then `r9echo2` — the flush held. Only the adjacency was unobservable, so the stage was changed to join the words with `^`; the shell needed no change.

## The blocker: the pre-existing 640-fork sweep under a Rust echo

The sweep (plan 09-03's exit sweep: `fn f` forks twice a level, 640 `echo spawn` leaves, 128 more than the 512-slot table) wedges **deterministically at 433-435 Rust echo execs**:

- HVF (attempts 1-2), TCG, `R9_SMP=1`, and the release-profile kernel all fail the same way.
- The control run with the **pre-11-03 driver** (no echo -n stage) wedges the same way, so the new stage is not the trigger.
- The wedge is fully idle: the interactive rc waits, the forked child (name `rc`, pre-exec) is blocked in the kernel, and paqfs is blocked in the kernel.
- The page cache is not accumulating: a chunked diagnostic read `#c/swap` at 431 Rust echo execs and found `palloc.hash: entries=2858 droppable=2858 inserts=3769 insert_failures=0`, `palloc.pool clean=3 dirty=213754 active=3713` — the cache shares the echo image's pages across execs by `image_id`.
- The relevant delta from 11-02's green sweep is the mounted binary's size: r9's root is the paqfs server, and exec of a devmnt binary stages the **whole file** eagerly through the 9P client (`syscall context`); the Rust echo is ~286 KB against Harvey echo's few KB, so 433 execs issue roughly 15,000 mount RPCs against roughly 2,000 before.

`port/src`/kernel edits are forbidden by this plan's prohibition and the phase's standing rule 5 (D-11): the limiter was **recorded, not fixed by this plan**. **RESOLVED 2026-12-12 by `11-03a` at the owner's word ("Fix the kernel limiter now"):** the wedge was a tag-space collision, not a paqfs or page-cache limit — `devmnt`'s client tag allocator wrapped at `NOTAG - 1` and issued `0x8000`, which `Mnt::route` queues as a server callback, so the 32,768th mount RPC waited forever. The allocator now wraps at `CLIENT_TAG_MAX = 0x7FFF` per the 06-03 partition; the 640-fork smoke sweep passed twice (640 `spawn` lines each) with the Rust echo. `11-03a-SUMMARY.md` and `11-KERNEL-TAG-DIFF.patch` carry the fix and the owner's approval.

## Files Created/Modified

- `sys/src/libstd_r9/examples/echo/src/lib.rs` — the core: `NFLAG`, `run`, and the eleven pins.
- `sys/src/libstd_r9/examples/echo/src/main.rs` — the thin shell (`args_os`, `echo::run`, the write-error message, flush, `os::r9::exit`).
- `sys/src/libstd_r9/examples/echo/{Cargo.toml,Cargo.lock}` — its own workspace, no dependencies.
- `xtask/src/testuser.rs` — `ECHO` joins `USER_CORES`; the r9-only-shell list and the exact-list pin updated.
- `xtask/manifests/{amd64,arm64}/*.toml` — 14 echo entries switched to `source = "rust"`, `from = target/std/<arch>/echo.elf`, `replaces = "<arch>/bin/echo"`; both `suite.toml` regenerated.
- `gates/{aarch64,x86_64}/smoke-r9.expect` — the `echo -n` flush stage.
- `.planning/phases/11-stage-p2-track-p-base-cli/11-03-{RED,GATE}.log` — the red evidence, every reference/host line, every smoke attempt and the blocker.

## Decisions Made

- `echo -n -n` prints `-n` with **no** newline: Harvey's `echo.c` sets `nflag` from `argv[1]` and the second `-n` is an operand; the plan's and research's "and a newline" is a prose slip, and the acceptance criterion (byte-identical to the donor) governs.
- The live flush stage uses `echo -n r9echo1^r9echo2; echo`: rc's `^` puts both words in one process's single write, so the contiguous marker is observable; the typed line still never contains the concatenation. Two separate processes can never be adjacent because the kernel prints a page-in fault line between them (attempt 1's capture proves the line itself survived).
- The 14-entry swap keeps each path and mode; `echo` is a `USER_CORES` entry with an r9-only shell (`ECHO`), not a `USER_SHELLS` one.

## Deviations from Plan

1. **[Rule 1 — plan/donor contradiction] `echo -n -n`'s newline.** The plan's Task 1 and the research say it "yields the bytes `-n` and a newline"; Harvey's `echo.c` suppresses the newline whenever `argv[1]` is `-n`, and the must_haves' own rule is "a newline follows unless `-n`". The pin asserts `-n` with no newline (donor parity).
2. **[Rule 1 — unobservable live assertion] the two-process echo -n line.** `echo -n r9echo1; echo r9echo2` can never produce `r9echo1r9echo2` contiguously on this kernel: the second process's page-in fault lines land between the two outputs (the retained capture shows `r9echo1fault: …`). The stage joins the tokens with rc's `^` in one `echo` instead; the flush proof is identical and stronger (the typed line cannot match the marker).
3. **[Rule 4 / D-11 — blocker, resolved] the 640-fork sweep wedged under the Rust echo.** Recorded above; the owner approved `11-03a`'s one-file `devmnt` tag-partition fix on 2026-12-12, and the sweep is green twice.

**Verification-scope note (not a code deviation): the auth and cpu reference runs used the session-only macOS `authdomain-gen` shim** 11-02 recorded (`R9_AUTHDOMAIN_GEN` is unset on the Mac devshell by design; the shim builds the store's donor sources with `encrypt` renamed `p9encrypt` — same algorithm, same bytes). Both images then matched their reference lists. The Linux venue remains authoritative.

## Issues Encountered

- The first smoke attempt timed out at the stage after 600 s because the plan's adjacency marker is unobservable; the retained capture is the flush evidence, and the stage was changed as deviation 2.
- The sweep's wedge is the blocker above; it is not caused by the new stage (control run) and is not a page-cache or accelerator/SMP artifact.

## User Setup Required

None for the code. The x86_64 smoke and the golden gate need the owner's Linux venue at landing; the aarch64 sweep needs the owner's decision on the kernel/mount limiter before 11-13 can land.

## Next Phase Readiness

- `echo` is staged as the Rust artifact in every image that staged Harvey's, with `r9-replaced:` per reference list; its core and shell are proven on the host and at the console.
- `echo -n`'s flush is now a live gate contract the later tools (and `rc`) inherit.
- **Blocked:** the aarch64 smoke's sweep cannot go green until the kernel/mount limiter is fixed or the owner rules on the sweep's venue. 11-04 (`ls`) should not be landed while the sweep is red; its own smoke gate runs the same sweep.

---
*Phase: 11-stage-p2-track-p-base-cli*
*Stopped: 2026-12-12, at the sweep blocker*

## Self-Check: PASSED

- The crate's three sources, its Cargo.lock, the RED log, the GATE log and this summary exist.
- All four task commits are ancestors of HEAD: 62a9131f, 0eda4b62, 99184097, 61201391.
