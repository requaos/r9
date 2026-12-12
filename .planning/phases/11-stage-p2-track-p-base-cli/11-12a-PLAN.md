---
phase: 11-stage-p2-track-p-base-cli
plan: 12a
type: execute
wave: 8a
depends_on:
  - "11-12"
files_modified:
  - xtask/src/std_upstream.rs
  - .planning/phases/11-stage-p2-track-p-base-cli/11-12a-RED.log
  - .planning/phases/11-stage-p2-track-p-base-cli/11-12a-SUMMARY.md
autonomous: true
requirements:
  - CLI-01
estimate:
  tokens: 16000
  raw_tokens: 16000
  tasks: 2
  confidence: high
must_haves:
  truths:
    - "The stdsuite pin is 149 passed, 0 failed, 15 ignored, 0 filtered — 11-01's twelve new pins folded into the table"
    - "The suite checker reads a `test result:` line torn by a kernel page-in line on either side: `test result: okfault: …` + `. N passed; …`, and `test result: fault: …` + `ok. N passed; …`, and `test result: ok. N passed; …fault: …`; the counts are the test's and the verdict is 29/29"
    - "The aarch64 suite gate's checker holds 29 of 29 binaries on the tip, and the here-document leg stays green"
  prohibitions:
    - statement: "No kernel edit and no change to the suite driver's line-copy discipline: only the xtask reader and its pin change"
      status: resolved
      verification: the diff is xtask/src/std_upstream.rs and records; no port/, x86_64/ or aarch64/ path
    - statement: "No weakening of the pins: every other target's counts stay exactly as they are"
      status: resolved
      verification: `cargo test -p xtask` and the suite checker's other 28 verdicts stay green
  artifacts:
    - path: "xtask/src/std_upstream.rs"
      provides: "the stdsuite pin and the torn-result reader"
      contains: "fault:"
    - path: ".planning/phases/11-stage-p2-track-p-base-cli/11-12a-SUMMARY.md"
      provides: "the pin change, the tear cases and the 29/29 suite evidence"
  key_links:
    - from: "xtask/src/std_upstream.rs::run_named"
      to: "xtask/src/std_upstream.rs::Counts::parse"
      via: "a torn result line is joined with its next line or has its fault tail removed before parsing"
---

<objective>
Close the two suite-gate verdict gaps 11-12 recorded: 11-01's twelve new stdsuite pins were never folded into `std_upstream`'s table (137 vs the actual 149), and the debug kernel's page-in lines tear seven upstream `test result:` lines mid-capture so the reader drops their counts. Fold the pin and make the reader tolerate the tear on either side of the result line. Re-run the aarch64 suite gate to 29/29.

Purpose: the phase's final matrix needs `nix run .#boot-r9-std-suite-a64` green; both causes are test-harness facts, not tool or kernel behavior. No kernel edit is made.

Output: the pin, the torn-result reader, its host pins, `11-12a-SUMMARY.md`, and the suite gate's 29/29 evidence.
</objective>

<execution_context>
@/Users/neilskinner/.config/opencode/gsd-core/workflows/execute-plan.md
@/Users/neilskinner/.config/opencode/gsd-core/templates/summary.md
</execution_context>

<context>
@.planning/phases/11-stage-p2-track-p-base-cli/11-12-SUMMARY.md
@.planning/phases/11-stage-p2-track-p-base-cli/11-12-GATE.log
@xtask/src/std_upstream.rs
@gates/aarch64/std-suite.expect
</context>

<tasks>

<task type="auto">
  <name>Task 1: The stdsuite pin and the torn-result reader, red first</name>
  <read_first>
    - xtask/src/std_upstream.rs
    - .planning/phases/11-stage-p2-track-p-base-cli/11-12-SUMMARY.md
  </read_first>
  <files>xtask/src/std_upstream.rs, .planning/phases/11-stage-p2-track-p-base-cli/11-12a-RED.log</files>
  <action>
    In `xtask/src/std_upstream.rs`:
    1. Set the `stdsuite` pin to `Pin::tests(600, 0, 149, 0, 15, 0)` (11-01's twelve new stdsuite pins).
    2. Make `run_named` read a torn result line. Add a helper that takes the line and its successor and answers `Option<(bool, Counts)>`:
       - first `Counts::parse(line)`;
       - if the line contains `test result: ` and `fault: ` and the next line's trimmed start is `.`, join the line's text before `fault: ` with the next line's `. …` and parse the joined `test result: …`;
       - if the line's text after `test result: ` starts with `fault: `, parse `test result: ` + the next line;
       - if the fault text follows the counts on the same line, parse the text before `fault: `.
       Use it in `run_named`'s loop (with the next line) instead of the bare `Counts::parse`.
    3. Write host pins first and capture them failing in `11-12a-RED.log`: a capture with a normal result line; the three torn shapes above (the exact strings from `11-12-GATE.log`/the suite log, including `test result: okfault: rodata page-in va=0xe8000` + `. 149 passed; 0 failed; 15 ignored; 0 measured; 0 filtered out`, `test result: fault: text page-in va=0x1e000` + `ok. 0 passed; …`, and `test result: ok. 1 passed; …filtered outfault: text page-in va=0x1f000`); a genuine FAILED counts line still parses; a line with no `test result:` is ignored. The existing `std_upstream` tests stay green.
    Run `nix develop -c cargo test -p xtask` (typo guard: `xtask`) and `nix develop -c cargo test -p xtask` and record both; the RED log is the pre-fix run.
  </action>
  <verify>
    <automated>grep -c 'Pin::tests(600, 0, 149, 0, 15, 0)' xtask/src/std_upstream.rs # [HEAD=0 EXPECT==1]</automated>
    <automated>nix develop -c cargo test -p xtask</automated>
    <automated>test -s .planning/phases/11-stage-p2-track-p-base-cli/11-12a-RED.log</automated>
  </verify>
  <acceptance_criteria>
    - The pin is 149/0/15/0; every torn shape parses to its counts; a real FAILED line still parses; the existing reader pins are green.
    - The RED log shows the torn shapes failing before the helper.
  </acceptance_criteria>
  <done>The pin and the reader understand the debug kernel's tear.</done>
</task>

<task type="auto">
  <name>Task 2: The aarch64 suite gate to 29/29, and the summary</name>
  <read_first>
    - nix/gates/std-suite-a64.sh
    - gates/aarch64/std-suite.expect
  </read_first>
  <files>.planning/phases/11-stage-p2-track-p-base-cli/11-12a-SUMMARY.md</files>
  <action>
    Run `nix run .#boot-r9-std-suite-a64` twice (the suite image must be rebuilt from the branch tip). Require the here-document leg green, every binary's `$status` 0, and the checker's verdict 29 of 29 (the stdsuite 149/0/15 and the seven formerly torn targets now held). Record the checker line and each target's verdict in `11-12a-SUMMARY.md`, plus the pin change, the three tear shapes and their exact strings, the RED log, and the two runs' stage lines. Run `cargo xtask check` and record it. Commit as `test(11-12a): fold the stdsuite pin and read the torn result lines` and `docs(11-12a): …`, no AI attribution.
    Do not touch the suite driver's copy discipline, the kernel, or any target's counts. If a different target fails, record it and stop; do not widen the pin table.
  </action>
  <verify>
    <automated>nix run .#boot-r9-std-suite-a64</automated>
    <automated>grep -cE '29 of 29|29/29' .planning/phases/11-stage-p2-track-p-base-cli/11-12a-SUMMARY.md # [HEAD=0 EXPECT>0]</automated>
    <automated>nix develop -c cargo xtask check</automated>
  </verify>
  <acceptance_criteria>
    - Two aarch64 suite runs hold 29 of 29, with the here-document leg green.
    - The summary names the pin, the tear cases and the venue; no kernel-side path changed.
  </acceptance_criteria>
  <done>The suite gate is green and the phase's last verdict gap is closed.</done>
</task>

</tasks>

<verification>
- `nix develop -c cargo test -p xtask`
- `nix develop -c cargo test -p xtask` typo guard: `nix develop -c cargo xtask check`
- `nix run .#boot-r9-std-suite-a64` ×2 — 29 of 29, here leg green
- `git diff --name-only b7c8f0e9..HEAD -- port/ x86_64/ aarch64/` — unchanged by this plan
</verification>

<success_criteria>
- The stdsuite pin is 149/0/15/0.
- The reader holds the three torn result shapes; 29 of 29 on the aarch64 suite gate twice.
- No kernel edit.
</success_criteria>

<output>
Create `.planning/phases/11-stage-p2-track-p-base-cli/11-12a-SUMMARY.md` when done.
</output>
