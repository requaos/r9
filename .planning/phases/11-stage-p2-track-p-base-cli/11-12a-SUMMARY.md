---
phase: 11-stage-p2-track-p-base-cli
plan: 12a
subsystem: the std suite gate — the stdsuite pin and the torn-result reader
tags: [std-upstream, suite, pins, libtest, console-tearing, aarch64, gate]
requires:
  - 11-12 (the suite gate's live venue and its 21-of-29 ledger)
  - 11-01 (the twelve stdsuite pins the table never took)
provides:
  - "the stdsuite pin is 149 passed / 0 failed / 15 ignored / 0 filtered"
  - "run_named reads libtest's test result line torn by the debug kernel's page-in line after the verdict, at the head, or after the counts"
  - "the aarch64 suite gate holds 29 of 29 twice (12:24:47Z and 12:35:39Z), the here-document leg green"
affects:
  - 11-13 (the phase stop's final matrix: this gate's last verdict gap is closed)
tech-stack:
  added: []
  patterns:
    - "a torn result line is read as its fragments: the verdict head joined with the continuation, the head fault joined with the ok. line, the counts cut before a same-line fault tail"
    - "a tear puts the kernel's own lines (fault:, sched:, process, exec:, devmnt:) between the fragments; the reader skips them to the first program line"
key-files:
  created:
    - .planning/phases/11-stage-p2-track-p-base-cli/11-12a-RED.log
  modified:
    - xtask/src/std_upstream.rs
decisions:
  - "The stdsuite pin is 149/0/15/0: 11-01's twelve new pins fold into the one table (137 was never the tip's count)."
  - "The tear's continuation is the first program line past the kernel's own, not the literal next line: the wire puts a fault: line between the head-fault fragment and the ok. line (measured, both captures)."
  - "Only the reader and the pin change: no kernel edit, no suite-driver copy change, no other target's counts, no push/land."
metrics:
  duration: "28m (2026-12-12T12:12:34Z to 12:40Z)"
  completed: 2026-12-12
  tasks: 2
  commits: 1
  plan_head_before: 84cc1fa175eae2dfbc6653f17750f67c892631a5
  plan_head_after: cd0d559d6adc066682534fce858bd8e96d3fbb27
actuals:
  tokens: 14018
  tasks: 2
  commits: 1
status: complete
---

# Phase 11 Plan 12a: the stdsuite pin and the torn-result reader Summary

11-01's twelve stdsuite pins are folded into the one table (137 → **149
passed / 0 failed / 15 ignored**), and the suite checker now reads libtest's
`test result:` line torn mid-write by the debug kernel's page-in lines —
after the verdict word, at the head, or after the counts — so the aarch64
suite gate holds **29 of 29 twice** with the here-document leg green. No
kernel, port or tree-source edit; no suite-driver copy change; no other
target's counts touched.

## The pin

`xtask/src/std_upstream.rs`, `PINS[0]`:
`Pin::tests(600, 0, 137, 0, 15, 0)` → `Pin::tests(600, 0, 149, 0, 15, 0)`
(11-01's twelve: 11-12's live run measured 149). Every other row is
unchanged; `the_pins_are_the_gate_s_binaries` still holds the table's shape
and the two 101s.

## The tear and the reader

The three shapes, exact strings from run 2's wire
(`target/std-suite-a64-run2.log`):

1. **After the verdict word** — `stdsuite` (149), `floats` (41), `sync`
   (297):

   ```
   test result: okfault: rodata page-in va=0xe8000
   . 149 passed; 0 failed; 15 ignored; 0 measured; 0 filtered outfault: text page-in va=0x6c000
   ```

2. **At the head** — `ambiguous-hash_map`, `run-time-detect`,
   `switch-stdout`, `win_delete_self`, `windows`; note the kernel's own
   `fault:` line between the fragments:

   ```
   test result: fault: text page-in va=0x1e000
   fault: rodata page-in va=0x89000
   ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered outfault: text page-in va=0x1f000
   ```

3. **After the counts** — on many already-held targets (`env_modify`,
   `path`, `process_spawning`, `floats`, … too):

   ```
   test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered outfault: text page-in va=0x1f000
   ```

The reader (`torn_result(&body[at..])`, used by `run_named` in place of the
bare `Counts::parse`):

- a line without `fault: ` is `Counts::parse`'s, as before (a whole line, a
  real `FAILED.` line, or none where the line is no result line);
- line's head `test result:` → the first following program line that starts
  `ok. ` or `FAILED. ` is the continuation, parsed as `test result: <it>`;
- the line's text before `fault: ` parses whole → the fault landed after
  the counts, and the head is the line libtest wrote;
- otherwise the verdict head is joined with the first following program
  line that starts `. ` (the counts' continuation).

`kernel_line` names the tear's own lines — empty, `fault: `, `sched: `,
`process `, `exec: `, `devmnt: ` — and the scan stops at the first program
line, so it never crosses into libtest's own output.

Host pins: `a_torn_result_line_is_read` pins the three shapes as the wire
prints them (a kernel line between the head fault and the `ok.` line
included), a whole result line, a genuine `FAILED.` line, and a line
without `test result:`; the existing reader pins stay green.

## RED

`11-12a-RED.log` holds two red runs, in order:

- **RED 1** (before any reader): `a_torn_result_line_is_read` fails —
  the torn head is `None`; 199 passed, 1 failed.
- **RED 2** (against the first line+successor reader, after the pin): the
  head-fault pin fails `None` — the kernel's `fault:` line sits between the
  fragments on the real wire. This is the measured correction to the
  plan's "next line" wording.

Gate-level RED: run 1 (pre-fix reader) was here-leg green with 29 of 29
binaries back, and the checker held **24 of 29** — `ambiguous-hash_map`,
`run-time-detect`, `switch-stdout`, `win_delete_self`, `windows`: `NOT
HELD — no test result: line`.

## The aarch64 suite gate

| run | booted | here-document leg | binaries | checker | exit |
|---|---|---|---|---|---|
| 1 (pre-fix, recorded) | 12:16:33Z | stage ok | 29 of 29 came back | 24 of 29 held | 1 |
| 2 (final tip) | 12:24:47Z | stage ok | 29 of 29 came back | **29 of 29 held** | 0 |
| 3 (final tip) | 12:35:39Z | stage ok | 29 of 29 came back | **29 of 29 held** | 0 |

Both final runs: `suite: 29 of 29 binaries held to their pins` and
`stage ok — the capture: none of the kernel's failure words in it`; the
two checker blocks are line-identical. Venue: `virt,gic-version=3
accel=hvf cpu=host mem=1024M`.

Each target's verdict (run 2; run 3 identical):

```
suite stdsuite: held — rc's `$status` 0; 149 passed; 0 failed; 15 ignored; 0 filtered out
suite ambiguous-hash_map: held — rc's `$status` 0; 0 passed; 0 failed; 0 ignored; 0 filtered out
suite builtin-clone: held — rc's `$status` 0; 1 passed; 0 failed; 0 ignored; 0 filtered out
suite create_dir_all_bare: held — rc's `$status` 0; 1 passed; 0 failed; 0 ignored; 0 filtered out
suite env: held — rc's `$status` 0; 6 passed; 0 failed; 0 ignored; 0 filtered out
suite env_modify: held — rc's `$status` 0; 6 passed; 0 failed; 2 ignored; 0 filtered out
suite eq-multidispatch: held — rc's `$status` 0; 1 passed; 0 failed; 0 ignored; 0 filtered out
suite error: held — rc's `$status` 0; 14 passed; 0 failed; 0 ignored; 0 filtered out
suite floats: held — rc's `$status` 0; 41 passed; 0 failed; 0 ignored; 0 filtered out
suite istr: held — rc's `$status` 0; 5 passed; 0 failed; 0 ignored; 0 filtered out
suite log-knows-the-names-of-variants-in-std: held — rc's `$status` 0; 1 passed; 0 failed; 0 ignored; 0 filtered out
suite minmax-stability-issue-23687: held — rc's `$status` 0; 1 passed; 0 failed; 0 ignored; 0 filtered out
suite num: held — rc's `$status` 0; 25 passed; 0 failed; 0 ignored; 0 filtered out
suite panic: held — rc's `$status` 0; 1 passed; 0 failed; 0 ignored; 0 filtered out
suite path: held — rc's `$status` 101; 26 passed; 2 failed; 0 ignored; 0 filtered out
suite pipe-subprocess: held — rc's `$status` 0; a program without the harness
suite process_spawning: held — rc's `$status` 101; 0 passed; 1 failed; 0 ignored; 0 filtered out
suite run-time-detect: held — rc's `$status` 0; 0 passed; 0 failed; 0 ignored; 0 filtered out
suite seq-compare: held — rc's `$status` 0; 1 passed; 0 failed; 0 ignored; 0 filtered out
suite slice-from-array-issue-113238: held — rc's `$status` 0; 1 passed; 0 failed; 0 ignored; 0 filtered out
suite switch-stdout: held — rc's `$status` 0; 0 passed; 0 failed; 0 ignored; 0 filtered out
suite sync: held — rc's `$status` 0; 297 passed; 0 failed; 33 ignored; 0 filtered out
suite thread: held — rc's `$status` 0; 5 passed; 0 failed; 0 ignored; 0 filtered out
suite thread_local: held — rc's `$status` 0; 11 passed; 0 failed; 0 ignored; 0 filtered out
suite time: held — rc's `$status` 0; 14 passed; 0 failed; 0 ignored; 0 filtered out
suite type-name-unsized: held — rc's `$status` 0; 1 passed; 0 failed; 0 ignored; 0 filtered out
suite volatile-fat-ptr: held — rc's `$status` 0; 1 passed; 0 failed; 0 ignored; 0 filtered out
suite win_delete_self: held — rc's `$status` 0; 0 passed; 0 failed; 0 ignored; 0 filtered out
suite windows: held — rc's `$status` 0; 0 passed; 0 failed; 0 ignored; 0 filtered out
suite: 29 of 29 binaries held to their pins
```

## Deviations from the plan

**1. [Rule 1 - Bug] The tear's continuation is not the literal next line.**
- **Found during:** Task 2, run 1's checker verdict (24 of 29).
- **Issue:** The plan's helper takes "the line and its successor"; the wire
  puts one kernel `fault:` line between the head-fault fragment and the
  `ok. …` line (`test result: fault: text page-in va=0x1e000` / `fault:
  rodata page-in va=0x89000` / `ok. 0 passed; …`), so the five head-fault
  targets stayed unread.
- **Fix:** `torn_result` takes the line window and `continuation` scans
  past the kernel's own lines to the first program line; the host pin grew
  the wire's exact three-line head-fault shape (RED 2), and the gate went
  to 29 of 29.
- **Files modified:** `xtask/src/std_upstream.rs`,
  `11-12a-RED.log`.
- **Commit:** `cd0d559d`.

**2. [Recorded, not a deviation] Run 1 was kept as the gate-level RED.**
It is the pre-fix reader's run (here leg green, 29 of 29 back, 24 of 29
held) and is named above; runs 2 and 3 are the two required green runs on
the final tip.

## Verification

| command | result |
|---|---|
| `nix develop -c cargo test -p xtask` | rc=0 — 200 lib + 1 + 93 + 8 + 7 + 7 + 10 + 3 passed |
| `nix develop -c cargo xtask check` | rc=0 (the pre-existing `ds` dead-code warning) |
| `nix run .#boot-r9-std-suite-a64` (runs 2, 3) | exit 0 both; `suite: 29 of 29 binaries held to their pins`; here leg stage ok |
| `grep -c 'Pin::tests(600, 0, 149, 0, 15, 0)' xtask/src/std_upstream.rs` | 1 |
| `git diff --name-only 84cc1fa1..HEAD -- port/ x86_64/ aarch64/` | empty — no kernel or tree-source path touched |
| `git diff --name-only 84cc1fa1..HEAD` | `xtask/src/std_upstream.rs`, `11-12a-RED.log` only |

## Known stubs

None — no placeholder, no mock data path, no unwired component. The pin and
the reader are the goal, and both are proven on the wire.

## Threat surface

No surface beyond the plan's `<threat_model>`: the change is a test-harness
reader and a pin, no network endpoint, no auth path, no file-access pattern
and no schema at a trust boundary.

## Self-Check: PASSED

- `xtask/src/std_upstream.rs` holds `Pin::tests(600, 0, 149, 0, 15, 0)`
  once and the torn-result reader used by `run_named`.
- `11-12a-RED.log` holds both red runs; the commit `cd0d559d` is HEAD's
  test commit and an ancestor.
- The two final gate runs' captures are at
  `target/std-suite-a64-run{2,3}.log` (target/ is not tracked); the
  checker's 29 of 29 lines are quoted above.
