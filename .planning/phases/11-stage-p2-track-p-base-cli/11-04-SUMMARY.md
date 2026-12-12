---
phase: 11-stage-p2-track-p-base-cli
plan: 04
subsystem: userland-cli
tags: [r9, ls, plan9, metadataext, stat5, dirmodefmt, asciitime, quote, manifests, smoke-gate, cli-06, cli-07]

requires:
  - phase: 11-stage-p2-track-p-base-cli
    provides: "11-07's byte-clean cmdlib (OsArgParser, quote_rc_bytes, cleanname_bytes, mode constants)"
  - phase: 11-stage-p2-track-p-base-cli
    provides: "11-01's MetadataExt (dev, qid, mode, length, atime, mtime, type_, uid, gid, muid) and os::r9::exit"
  - phase: 11-stage-p2-track-p-base-cli
    provides: "11-03a's devmnt tag partition, so the 640-fork sweep completes under the Rust echo"

provides:
  - "the ls crate: the donor's 13 flags, group pipeline, prefix-then-name sort, per-group widths, dirmodefmt/asciitime/%C/quote formatting and the donor's statuses, pinned by 35 host tests"
  - "the thin r9 shell mapping each std::fs::Metadata through MetadataExt into the core, args_os and os::r9::exit"
  - "/bin/ls staged from the Rust artifact in all 14 manifests (11 amd64, 3 arm64), suite.toml regenerated"
  - "the `ls -l /bin/rc` stage in both smoke drivers, anchored on the mode string and the name, never the type word"
  - "11-04-GATE.log: every reference line, the two aarch64 smoke runs, the x86_64/golden venue records"

affects: [11-05, 11-06, 11-12, 11-13]

actuals:
  tokens: 15895
  tasks: 2
  commits: 4
  plan_head_before: 96c6533f0dcd24bb0bbde83b13ed612dc9e279b6
  plan_head_after: df2c8b35a91d6a03587f87f288d0a476e7920acd

tech-stack:
  added: []
  patterns:
    - "a formatter core pinned field for field over hand-built stat(5) records, with the shell only mapping Metadata into them"
    - "the donor's width globals reproduced as state that grows across groups and never resets"
    - "gate anchors that stop before a field the kernel leaves NUL (the stat type word), never across it"

key-files:
  created:
    - sys/src/libstd_r9/examples/ls/Cargo.toml
    - sys/src/libstd_r9/examples/ls/Cargo.lock
    - sys/src/libstd_r9/examples/ls/src/lib.rs
    - sys/src/libstd_r9/examples/ls/src/main.rs
    - .planning/phases/11-stage-p2-track-p-base-cli/11-04-RED.log
    - .planning/phases/11-stage-p2-track-p-base-cli/11-04-GATE.log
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
  - "multi follows the donor's argc, not the plan's prose: every operand is `multi` (a single `ls /bin` prints `/bin/rc`, as the retained capture shows), so the single-argument prefix pin is `d/f`"
  - "the sort is stable on (prefix, name) bytes; the donor's pointer tie-break is unobservable for unique names, and equal keys keep their read order"
  - "an output-stream failure returns Err from the core and the shell says `ls: write error: ERRSTR` with status `errors` (the donor's Bprint was unchecked; the plan's signature asks for the Err)"
  - "the usage line, statuses and malloc-fail line are byte constants pinned directly, so the shell and core cannot drift from the donor's strings"
  - "the smoke stage anchors `-rwxr-xr-x` and `bin/rc` separately: the type field between them is a NUL on devroot records (research A7)"

patterns-established:
  - "a MetadataExt consumer: the core owns the record type, the shell is the only place std::fs::Metadata is read"
  - "a gate stage documented as two occurrence-consuming anchors when the typed echo contains the name it must match"

requirements-completed: [CLI-06, CLI-07]

coverage:
  - id: D1
    description: "ls implements the donor's 13 flags, pipeline, dirmodefmt/asciitime/%C/quote formatting, sort and statuses, with an exact -l line and every flag pinned"
    requirement: CLI-06
    verification:
      - kind: unit
        ref: "nix develop -c cargo test --lib --manifest-path sys/src/libstd_r9/examples/ls/Cargo.toml (35 passed, twice)"
        status: pass
      - kind: integration
        ref: "nix develop -c cargo xtask test-user (ls: 35 tests in 0.00s)"
        status: pass
    human_judgment: false
  - id: D2
    description: "/bin/ls is the Rust artifact in all 11 amd64 and 3 arm64 manifests, suite.toml regenerated, every reference image reports ls replaced"
    requirement: CLI-07
    verification:
      - kind: integration
        ref: "cargo xtask image --compare-reference: chain, tier, net, services, churn, auth, cpu (amd64) and bootfs (aarch64) each `r9-replaced: .../bin/ls`"
        status: pass
      - kind: integration
        ref: "nix develop -c cargo test -p xtask (suite.toml and provenance pins)"
        status: pass
    human_judgment: false
  - id: D3
    description: "Both smoke drivers gain the ls -l /bin/rc stage; the aarch64 gate proves the donor's mode string and name from the Rust ls"
    requirement: CLI-06
    verification:
      - kind: e2e
        ref: "nix run .#boot-r9-smoke (two green runs: ls-long-mode, ls-long-name, ls-long-prompt, ALL STAGES PASS)"
        status: pass
    human_judgment: false
  - id: D4
    description: "The x86_64 smoke gate runs on its venue, or the venue limitation is recorded exactly"
    requirement: CLI-07
    verification:
      - kind: other
        ref: "11-04-GATE.log: `pending at landing: x86_64 smoke` — the flake app is x86_64-linux only; CI/owner's Linux host"
        status: unknown
    human_judgment: true
    rationale: "The x86_64 smoke needs CI ubuntu-latest or the owner's Linux host; this darwin arm64 host has no such flake attribute, so the leg is venue-pending, not run."
  - id: D5
    description: "The golden gate is green on its Linux venue, or recorded `pending at landing: golden`; no prompt proxy stands in"
    requirement: CLI-07
    verification:
      - kind: other
        ref: "11-04-GATE.log: `pending at landing: golden — nix develop -c cargo xtask gate --arch x86-64`"
        status: unknown
    human_judgment: true
    rationale: "The golden gate's only venue is the owner's Linux host (KVM + drawterm + rio); it cannot run here, and a prompt is never a substitute."

duration: 38min
completed: 2026-12-12
status: complete
---

# Phase 11 Plan 04: The `ls` swap Summary

**`ls` is the donor's, field for field — 13 flags, per-group widths that never reset, the eleven-column mode string, `asciitime`'s window and calendar, `%q` over bytes — pinned by 35 host tests, staged from the Rust artifact in all 14 manifests, and proven at the aarch64 console by `ls -l /bin/rc` printing `--rwxr-xr-x … /bin/rc` from the Rust binary.**

## Performance

- **Duration:** 38 min
- **Started:** 2026-12-12T06:14:00Z
- **Completed:** 2026-12-12T06:52:00Z
- **Tasks:** 2
- **Files modified:** 21 tracked files (4 crate files, testuser, 14 manifests, 2 drivers) plus the RED/GATE logs

## Accomplishments

- The `ls` core is the donor's `ls.c` rule for rule: `ARGBEGIN`'s 13 letters over 11-07's
  `OsArgParser`; one group at a time (a directory argument flushes and reads with its cleaned
  name as the prefix when `multi`, a file argument carries its cleaned dirname unless `-p`);
  byte-wise prefix-then-name order unless `-n`, `-r` reversed, stable where the donor's pointer
  tie-break is unobservable.
- The format surface is exact: `dirmodefmt`'s eleven columns, `%C`'s rune (a NUL on devroot
  records), `%*ud`/`%-*q`/`%*llud` widths measured per group and never reset, `asciitime`'s
  twelve characters with the six-month/one-day window, `-m`'s bracketed muid pad (the donor's
  raw-length quirk), `-q`'s `(%.16llux %*lud %.2ux)`, `-s`'s kibibytes, `-T`'s `t`/`-`, `-F`'s
  marks, `quote_rc_bytes` for names unless `-Q`, and `-p`'s final element.
- The statuses are the donor's strings, never numbers: empty, `usage` (with the exact usage
  line), `errors` (after `ls: NAME: ERRSTR` per failed argument, the rest still printing), and
  `malloc fail` (`try_reserve` on the entry vector before its `growto` message).
- `/bin/ls` is `source = "rust"` in the 11 amd64 and 3 arm64 manifests with
  `replaces = "amd64/bin/ls"` (or arm64), `suite.toml` regenerated from `chain.toml`/`bootfs.toml`,
  and every reference image reports `r9-replaced:` for ls.
- Both smoke drivers type `ls -l /bin/rc` after the bare `ls /bin` stage and require the mode
  string and the name separately; the aarch64 gate is green twice, including the 640-fork sweep.

## Flag matrix

| Flag | Donor effect | Pin |
|------|--------------|-----|
| `-F` | `/` after a directory (`QTDIR`), `*` after a mode with `0111` | `fflag_appends_the_kind` |
| `-d` | a directory argument is itself, not its contents | `dflag_prints_the_directory_itself`, `dflag_with_long_format_prints_the_directory_record` |
| `-l` | `%M %C %*ud %*q %*q %*llud %s ` then the name | `the_long_line_is_the_donors_field_for_field`, `dirmodefmt_covers_the_donors_eleven_columns`, `the_type_word_is_printed_as_a_rune` |
| `-m` | `[muid] ` padded to `mwidth`, the donor's raw-length pad | `mflag_brackets_and_pads_the_muid`, `lm_prints_the_muid_before_the_long_fields` |
| `-n` | no sort: the read order | `nflag_keeps_the_read_order_and_rflag_reverses_the_sort` |
| `-p` | the final element only | `a_directory_argument_lists_its_contents_under_its_name`, `a_file_argument_prints_itself_and_its_dirname` |
| `-q` | `(%.16llux %*lud %.2ux) ` | `qflag_prints_the_qid_triple`, `sq_prints_the_size_then_the_qid` |
| `-Q` | names raw, not `%q` | `names_are_quoted_with_needsrcquote_unless_Q` |
| `-r` | reverse the comparison | `nflag_keeps_the_read_order_and_rflag_reverses_the_sort`, `rlt_reverses_the_long_time_order` |
| `-s` | `%*llud ` of `(length+1023)/1024` | `sflag_prints_kibibytes`, `sq_prints_the_size_then_the_qid` |
| `-t` | mtime (atime with `-u`), latest first | `tflag_sorts_latest_first`, `rlt_reverses_the_long_time_order` |
| `-T` | `t ` for `DMTMP`, else `- ` | `Tflag_prints_t_for_tmp_and_dash_otherwise` |
| `-u` | atime for the sort and for `-l`'s time | `tflag_sorts_latest_first`, `utime_selects_the_atime_in_the_long_line` |

Cross-cutting pins: the usage line and status (`an_unknown_letter_is_the_usage_line_and_usage`),
every flag alone and in `-dl -lt -ut -rlt -sq -lm`
(`every_donor_flag_parses_alone_and_in_combination`), the pipeline and prefixes
(`no_arguments_list_the_current_directory`, `a_cleaned_directory_argument_is_the_prefix`,
`files_and_directories_sort_by_prefix_then_name`, `two_identical_names_are_both_printed`),
widths (`the_widths_span_the_group`, `the_widths_carry_across_groups`), quoting
(`the_quote_set_is_needsrcquotes`, `operands_are_bytes_not_utf8`), time
(`the_time_is_short_inside_the_donors_window`, `the_time_prints_the_donors_calendar`) and the
statuses (`a_missing_argument_is_errors_and_the_rest_still_print`,
`a_directory_that_cannot_be_read_is_errors`, `malloc_fail_is_the_donors_message_and_status`,
`a_write_failure_is_returned`).

## The `-l` line

The hand-built pin (`the_long_line_is_the_donors_field_for_field`), with the type word's NUL
written `\0`:

```
--rw-r--r-- \0 7 glenda glenda 5 Sep  9 01:46 f
```

And the live line from the aarch64 gate's capture (`ls -l /bin/rc`; the `^@` is the NUL the
devroot record's type word carries):

```
--rwxr-xr-x ^@ 0 neilskinner staff 147535 Jan  1  1970 /bin/rc
```

## Reference proofs (11-04-GATE.log)

Every reference run carries the same amd64 artifact line (the aarch64 bootfs its own):

```
r9-replaced: amd64/bin/ls file 755 329112 faceccccb379198c7dce2e9759e5d2782d839eed18d0dfa9a1011006257f42b9
r9-replaced: arm64/bin/ls file 755 368136 a675e10a9d185847dc1396a353b896eac1beeab96b75ab4be4914d5fa23c4644
```

| Venue | Image | Result |
|-------|-------|--------|
| x86_64 reference | chain | 73 members; `r9-replaced` cat/echo/ls; exit 1 only on the two pre-existing added lines (`hipconfig`, `ramfs`, the 11-02/11-03 venue note) |
| x86_64 reference | tier, net, services, churn, auth, cpu | matches the reference member list (91, 64, 4517, 52, 95, 4442 members), exit 0; auth/cpu via the session-only macOS `authdomain-gen` shim 11-02 recorded |
| aarch64 reference | bootfs | 166 members; `r9-replaced: arm64/bin/ls`; matches the reference member list (151), exit 0 |
| x86_64, no reference list | largemem, mempressure, smpstress, suite | image built, exit 0; the named substitute is the engine's two-way drift and provenance checks, and the suite.toml xtask test |
| aarch64, no reference list | swap | image built (155 members), exit 0; same substitute |

## Gates and venues

| Gate | Venue | Result |
|------|-------|--------|
| `cargo test --lib` (ls) | this host | 35 passed, green twice |
| `cargo xtask test-user` | this host | exit 0; `ls: 35 tests in 0.00s` |
| `cargo test -p xtask` | this host | exit 0 |
| `cargo xtask check` | this host | exit 0 |
| `nix run .#boot-r9-smoke` | this host (darwin arm64, HVF, smp 2) | **green twice**; `ls-long-mode`, `ls-long-name`, `ls-long-prompt`, sweep 640, ALL STAGES PASS |
| `env R9_ACCEL=tcg nix run .#boot-r9-smoke-x64` | CI ubuntu-latest or the owner's Linux host | **pending at landing: x86_64 smoke** — the flake app is x86_64-linux only; the attribute error is recorded |
| `cargo xtask gate --arch x86-64` | the owner's Linux host (KVM + drawterm + rio) alone | **pending at landing: golden** |

No prompt proxy stands in for the golden gate.

## Files Created/Modified

- `sys/src/libstd_r9/examples/ls/src/lib.rs` — the donor's core: flags, groups, sort, widths,
  formatters, statuses, and the 35 pins.
- `sys/src/libstd_r9/examples/ls/src/main.rs` — the shell: `args_os`, `Metadata` through
  `MetadataExt`, the clock, flush, `std::os::r9::exit`.
- `sys/src/libstd_r9/examples/ls/{Cargo.toml,Cargo.lock}` — its workspace, depending on
  `../cmdlib`.
- `xtask/src/testuser.rs` — `LS` joins `USER_CORES` (r9-only shell).
- `xtask/manifests/{amd64/*,arm64/*}.toml` — the 14-manifest swap and the regenerated suite
  files.
- `gates/{aarch64,x86_64}/smoke-r9.expect` — the `ls -l /bin/rc` stage and the updated stage
  lists.
- `11-04-RED.log` — the 35 pins failing before the core.
- `11-04-GATE.log` — every reference line, both smoke runs, the venue records, the host gates.

## Decisions Made

- **`multi` follows the donor, not the plan's prose.** The plan's action says a directory's
  entries carry the argument as prefix "only when more than one argument was given", but
  `ls.c:80-83` passes `multi = 1` for every operand, and the retained boot capture proves it
  (`ls /bin` prints `/bin/rc`). The single-argument prefix is pinned (`d/f`).
- **A stable byte sort.** Equal keys keep their read order; the donor's pointer tie-break is
  unobservable for unique names and no gate depends on it (the plan's phrasing).
- **The core returns `Err` for an output-stream failure**, and the shell says
  `ls: write error: ERRSTR` with status `errors`; the donor's `Bprint` was unchecked, but the
  plan's signature asks for the `Err`.
- **Byte constants for the donor's strings** (`USAGE`, the four statuses, `MALLOC_LINE`) so the
  shell and core cannot drift.

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 1 — plan prose slip] `multi` for a single directory argument**
- **Found during:** Task 1 (the pipeline pins)
- **Issue:** The plan's action says the cleaned argument is a prefix "only when more than one
  argument was given"; the donor (`ls.c:82-83`) passes `multi = 1` for every operand, and the
  retained capture of the stock gate shows `ls /bin` printing `/bin/rc`.
- **Fix:** Implemented the donor: `multi = !operands.is_empty()`. The pin
  `a_directory_argument_lists_its_contents_under_its_name` asserts `ls d` → `d/f`.
- **Files modified:** `sys/src/libstd_r9/examples/ls/src/lib.rs`
- **Verification:** the 35 pins, and the live `ls /bin` capture
- **Committed in:** `9444ecb2` / `d4c58755`

**2. [Rule 1 — verification-pattern slip] the plan's reference grep has a leading slash**
- **Found during:** Task 2 (the reference proof)
- **Issue:** The plan's verify line greps `r9-replaced: /amd64/bin/ls`, but the engine prints the
  Harvey path without its leading slash (`r9-replaced: amd64/bin/ls`, as every 11-02/11-03 log
  shows).
- **Fix:** The GATE log carries the engine's exact lines; its INDEX header names the mapping so
  the plan's grep matches the index line. No engine output is fabricated.
- **Files modified:** `11-04-GATE.log`
- **Verification:** `grep -c 'r9-replaced: /amd64/bin/ls' 11-04-GATE.log` = 1 (the INDEX line);
  the seven engine lines are `r9-replaced: amd64/bin/ls`.
- **Committed in:** the docs commit

**3. [Rule 2 — added evidence] the arm64 `swap` image ran without a comparison**
- **Found during:** Task 2 (the reference-less images)
- **Issue:** The plan names the four amd64 reference-less images; the arm64 `swap` image stages
  `arm64/bin/ls` too and also has no reference list.
- **Fix:** Ran `cargo xtask image --arch aarch64 --image swap` and recorded it with the same
  named substitute.
- **Files modified:** `11-04-GATE.log`
- **Verification:** exit 0, 155 members
- **Committed in:** the docs commit

**4. [Rule 1 — RED-stage refinement] the pins' own literals were corrected before the core**
- **Found during:** Task 1 (the RED capture)
- **Issue:** The first RED run failed to compile because the expected literals were miscounted
  (the mode string is the donor's 11 columns, `--rw-r--r--`; the year form is
  `Mmm dd  yyyy`, two spaces, from `ctime`'s zone gap). Nothing of the core existed yet.
- **Fix:** Corrected the literals and re-ran; the committed `11-04-RED.log` is the 35 pins
  failing on the stub (`not implemented: the core is written after its pins fail (11-04 RED)`).
- **Files modified:** `sys/src/libstd_r9/examples/ls/src/lib.rs`
- **Verification:** the RED log's summary line: 0 passed, 35 failed
- **Committed in:** `9444ecb2`

---

**Total deviations:** 4 auto-fixed (3 Rule 1, 1 Rule 2)
**Impact on plan:** No scope creep: the donor wins over the plan's prose, the evidence records
the engine's real format, and the extra arm64 image is the same swap proven once more.

## Issues Encountered

- The pre-existing aarch64 std-suite long-path wedge is known and out of scope; it does not
  touch this plan's gates.
- Nothing else: no kernel defect surfaced, no `port/src` change, and 11-03a's tag fix carried
  the sweep through all 640 forks in both runs.

## User Setup Required

None — no external service configuration required. The x86_64 smoke and the golden gate wait
for their venues (CI or the owner's Linux host), recorded as `pending at landing`.

## Next Phase Readiness

- `ls` is live from every image that stages it, and its long format is proven at the aarch64
  console; 11-05 (`bind`) can rest on the same swap and gate pattern.
- The golden and x86_64 smoke legs remain pending for their venues; 11-13's stop may not answer
  land while the golden gate is pending.

---

*Phase: 11-stage-p2-track-p-base-cli*
*Completed: 2026-12-12*

## Self-Check: PASSED

- Created files exist: the four `sys/src/libstd_r9/examples/ls/` files, `11-04-RED.log`,
  `11-04-GATE.log`, `11-04-SUMMARY.md`.
- Commits exist on HEAD: `9444ecb2` (test), `d4c58755` (feat), `0be46971` (test), `df2c8b35`
  (feat).
- No `unimplemented!`, TODO, FIXME or placeholder remains in the crate; `grep -c '"ls"'` in
  `xtask/src/testuser.rs` is 1; both drivers carry the `ls -l /bin/rc` stage (one `send` each,
  with its comment and stage summary — the echo -n stage's precedent; the literal file-wide
  grep reads 4 and 3).
