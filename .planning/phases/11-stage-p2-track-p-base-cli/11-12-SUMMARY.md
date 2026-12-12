---
phase: 11-stage-p2-track-p-base-cli
plan: 12
subsystem: rc (the shell) — the swap and its live matrix
tags: [rc, swap, rcmain, here-document, del, cpurc, golden, tier1, manifests, suite]
requires:
  - 11-02..11-06 (cat, echo, ls, bind, mount staged; the smoke drivers' legs)
  - 11-11 (the rcr drop-in's proof of /rc/lib/rcmain under the same rc.elf)
provides:
  - "/bin/rc is the Rust shell in all 11 amd64 and 3 arm64 manifests; rcr is gone"
  - "the here-document machinery wired in the shell (parse sink, SysHeres, deferred unlink)"
  - "the smoke stages' rcmain proof at the prompt (run on /bin/rc, not a second name)"
  - "the live here-document leg in both suite drivers"
affects:
  - 11-13 (the phase stop reads this plan's venue ledger; the swap's evidence is complete but the Linux venues are pending)
tech-stack:
  added: []
  patterns:
    - "a swap is one commit: the 14 manifests, the rcr removal, both suite files regenerated, the reference proof per image"
    - "the live acceptance is the boot: rcmain's own $prompt/$#prompt and the -c cflag branch, DEL, the 640-fork sweep and the exit-restart on the swapped shell"
    - "here documents: the parser's sink writes the body through the shell's Sys; the unlink waits for the frame's pop because ramfs frees an open fid's file at remove"
key-files:
  created:
    - .planning/phases/11-stage-p2-track-p-base-cli/11-12-RED.log
    - .planning/phases/11-stage-p2-track-p-base-cli/11-12-GATE.log
  modified:
    - xtask/manifests/amd64/{auth,chain,churn,cpu,largemem,mempressure,net,services,smpstress,suite,tier}.toml
    - xtask/manifests/arm64/{bootfs,swap,suite}.toml
    - xtask/src/testuser.rs
    - gates/aarch64/smoke-r9.expect
    - gates/x86_64/smoke-r9.expect
    - gates/aarch64/std-suite.expect
    - gates/x86_64/std-suite.expect
    - sys/src/libstd_r9/examples/rc/src/{main,startup,interp,parse,here,builtins,harness}.rs
    - sys/src/libstd_r9/examples/rc/src/{startup,interp}/tests.rs
decisions:
  - "The swap is one commit for the 14 manifests, the rcr removal and both regenerated suite files; /rc/lib/rcmain stays a Harvey-staged data file, untouched, and the gate proves it through rcmain's own $prompt and $#prompt."
  - "`whatis sigexit` is `sigexit: not found`: rcmain's `fn sigexit` (no body) removes the function (syn.y:72, Xdelfn, exec.c:906-918), measured by 11-11 and again on this plan's wire; the plan's `fn sigexit` line and its golden --serial-check were corrected, and `whatis prompt` is the positive rcmain proof."
  - "The prompt is $prompt(1) before every command and $prompt(2) only for a construct's continuation lines — the donor's Xrdcmds reset (exec.c:955-963) and pprompt (lex.c:99-114); the live boot found the loop kept $prompt(2) from the second command on."
  - "The shell's dup opens #d/N in the referenced fd's own access mode (OREAD, OWRITE, ORDWR tried in turn): devdup refuses a mode the chan is not, and '> #c/sysname' exposed it."
  - "Here documents are wired where the input is a whole script: '.' parses with a Here sink over the shell's Sys and the redirection unlinks at the frame's pop, because Harvey's ramfs frees an open fid's file at remove; a Plan 9 server is unharmed by the later unlink."
  - "A here document in -c/eval text and on the interactive console still parses without a sink (their sources are not whole in-memory scripts); recorded as the remaining gap, not hidden."
metrics:
  duration: "2h00m (2026-12-12T10:04Z to 12:11Z)"
  completed: 2026-12-12
  tasks: 3
  commits: 6
  plan_head_before: 5d54f73bd9709784efb3a8d26a0734907463641d
  plan_head_after: c54ba9d9ac2008f6768cbbea53e070c5e8cb45d1
actuals:
  tokens: 19765
  tasks: 3
  commits: 6
status: complete
---

# Phase 11 Plan 12: the `rc` swap and its live matrix Summary

Harvey's `rc` is out of every image: `/bin/rc` is the Rust shell in all
14 manifests, the `rcr` drop-in is gone, both suite files are
regenerated, and a live aarch64 boot runs the unmodified `/rc/lib/rcmain`
under it — `-c` through rcmain's `$cflag` branch, `$prompt` and
`$#prompt` from rcmain itself, DEL, the 640-fork sweep and the
exit-restart — green twice, with a here document proven live on a ramfs
`/tmp` and the x86_64 venues recorded as pending at landing.

## The swap (one commit, 929deecf)

| image set | entries | entry |
|---|---|---|
| amd64: auth, chain, churn, cpu, largemem, mempressure, net, services, smpstress, suite, tier | 11 | `source = "rust"`, `from = target/std/x86_64/rc.elf`, `replaces = "amd64/bin/rc"`, mode 0755 |
| arm64: bootfs, swap, suite | 3 | `target/std/aarch64/rc.elf`, `replaces = "arm64/bin/rc"` |

- The temporary `/amd64/bin/rcr` and `/arm64/bin/rcr` members left chain
  and bootfs in the same commit; `cargo xtask std-upstream-manifest`
  regenerated both `suite.toml` files from them.
- Every `/rc/lib/rcmain` entry is untouched: `source = "harvey"`,
  `from = "rc/lib/rcmain"`, mode 0644, in chain, bootfs and both
  generated suite files.
- `rc` is in `USER_CORES` (`xtask/src/testuser.rs`), so `test-user` now
  runs its 264 tests; `USER_SHELLS` is unchanged (the shell is r9-only).
- The reference proof is in `11-12-GATE.log`: chain, tier, net, services,
  churn, auth, cpu and bootfs each report `r9-replaced` for `/bin/rc`,
  with no removed or changed line (chain's exit 1 is the two standing
  venue additions, `hipconfig` and `ramfs`). The reference-less images
  (largemem, mempressure, smpstress, suite, arm64 swap and suite) got the
  image command and the engine's provenance line.

## The live matrix — the venue ledger

| leg | where | result |
|---|---|---|
| aarch64 smoke, run 1 | here, `nix run .#boot-r9-smoke`, HVF/TCG auto | **PASS** (exit 0), 2026-12-12T11:0xZ |
| aarch64 smoke, run 2 | here, same | **PASS** (exit 0), 2026-12-12T11:1xZ; every stage line-identical |
| aarch64 smoke, run 3 | here, same, on the tip's rc (952,056 B, after the here wiring) | **PASS** (exit 0), 2026-12-12T12:3xZ |
| aarch64 smoke, run 4 | here, same | **PASS** (exit 0), 2026-12-12T12:4xZ |
| aarch64 here-document leg | here, `nix run .#boot-r9-std-suite-a64` twice | **PASS** both runs (`stage ok — here document … body once, status 0`) |
| aarch64 suite's 29 binaries | here, same runs | all ran, every `$status` 0; checker 21 of 29 (see below, pre-existing) |
| x86_64 smoke (chain + cpurc ladder) | CI / the owner's Linux host | **pending at landing** |
| x86_64 suite gate (with the here leg) | CI / the owner's Linux host | **pending at landing** |
| tier sweep (`boot-r9-tier1-x64`) | CI / the owner's Linux host | **pending at landing** |
| golden (`cargo xtask gate --arch x86-64`) | the owner's Linux host alone (KVM + drawterm + rio) | **pending at landing: golden** |
| host legs (`cargo test -p xtask`, `test-user`, `check`, rc `test --lib`, fmt) | here | green (table below) |

### The rcmain proof and DEL (aarch64; every stage identical on all four runs)

```
% ls -l /bin/rc
-rwxr-xr-x   0 neilskinner staff 952056 Dec 12 12:3x /bin/rc      (the tip's Rust rc; pre-swap 147535;
                                                                  runs 1-2 were the 954,608-byte rc)
% /bin/rc -c 'echo rc-cflag-$x'
rc-cflag-ok                        (rcmain's $cflag branch ran and exited)
whatis sigexit
sigexit: not found                 (rcmain's fn sigexit removes the function — the donor truth)
% whatis prompt
prompt=('% ' '<tab>')              (only rcmain's switch($#prompt) sets the pair)
% echo prompt-count $#prompt
prompt-count 2
fnord<DEL>
% echo r9delok
r9delok                            (the interrupt note re-prompts; the partial did not corrupt the line)
...
init: starting /bin/rc             (exit → init's restart loop; a fresh prompt follows)
```

640 `spawn` lines counted whole-capture; every stage in `11-12-GATE.log`.

### The here document (both suite drivers; aarch64 live)

The venue mounts `ramfs` on `/tmp`; the driver writes
`/tmp/heretest.rc` with `echo >`/`>>` and runs `/bin/rc` on it. The here
body — `cat <<TAG` with an unquoted tag, so rc substitutes `$x` — appears
**exactly once** in the capture, and the run's zero status follows. This
is the live settlement of Pitfall 8: the smoke images' `/tmp` is the
read-only paqfs, so this is the only venue `<<` can be exercised. The
x86_64 twin carries the same leg, pending its venue.

### The suite's pin verdicts (pre-existing; recorded for 11-13)

The checker held 21 of 29; every binary ran and every `$status` was 0.
The eight not held:

- `stdsuite` printed **149 passed; 0 failed; 15 ignored** — the pin says
  137: 11-01's twelve new stdsuite pins were never folded into
  `std_upstream`'s table (11-01 recorded the gate as unable to complete
  then, because of a deep-path stat wedge). The wedge did **not**
  reproduce here: all 149 ran in 10.89 s.
- `ambiguous-hash_map`, `floats`, `run-time-detect`, `switch-stdout`,
  `sync`, `win_delete_self`, `windows`: each printed its pinned counts
  exactly (0/41/0/297/0/0/0), but the `test result:` line is **torn** in
  the capture by this host's debug kernel printing page-in fault lines
  mid-line (`test result: okfault: rodata page-in va=…`), deterministically
  in both runs and in both of the driver's two `cat` copies. The driver's
  own header records the race; it is a kernel/console line-tearing on the
  debug boot, not a test failure and not a shell behavior.

Both are outside this plan's scope (the pin table and the gate's
line-tearing); they are recorded in `11-12-GATE.log` and named for the
phase stop. No kernel edit was made.

## Deviations from the plan

### The plan's lines corrected against the donor and the wire

1. **`whatis sigexit` is `sigexit: not found`, not `fn sigexit`.**
   rcmain's `fn sigexit` has no body; Harvey's `syn.y:72` makes that
   `tree1(FN, $2)` and `code.c:181-195` emits `Xdelfn` (exec.c:906-918),
   so it removes the definition. 11-11 measured it; this plan's wire shows
   it again. The stage keeps the command and asserts the donor's output;
   `whatis prompt` (`('% ' '<tab>')`) and `$#prompt` (`2`) are the
   positive rcmain proofs. The golden gate's console check therefore reads
   `--serial-check 'whatis sigexit=sigexit: not found'`, **not** the plan's
   `fn sigexit`.
2. **The reference grep's key.** The plan's
   `grep -c 'r9-replaced: /amd64/bin/rc'` — the engine prints the path
   without a leading slash (`r9-replaced: amd64/bin/rc …`). The GATE log
   records both forms; the seven verbatim amd64 lines and the bootfs line
   are the proof.
3. **The here-document marker.** `''` in rc is one literal quote (plan9port
   agrees), so the wire's body marker is `r9-here-'ok`, not `r9-here-ok`;
   the driver names `r9-here-ok` in its comment (the plan's grep key) and
   matches the quoted form at runtime.

### Rule 1 fixes the live boot found in the Rust rc (no swap change, no revert)

4. **R1-a — the per-command prompt.** First post-swap boot: `TIMEOUT at
   stage: echo-prompt`; rc printed `$prompt(2)` (a tab) from the second
   command on. The donor's `Xrdcmds` resets `promptstr` to `$prompt`'s first
   word at every command read (exec.c:955-963) and `pprompt` advances it
   only mid-construct (lex.c:99-114). Fixed with a `continuing` flag; pinned
   by `every_new_command_gets_the_first_prompt_again` and
   `a_continuation_line_gets_the_second_prompt`.
   **Files:** `startup.rs`, `startup/tests.rs`. **Commit:** `2063420c`.
5. **R1-b — the dup's access mode.** Second boot: `rc: can't dup 4 to 1:
   devdup: mode mismatch with the referenced fd (os error 1)` on
   `> '#c/sysname'`. The `#d/N` dup opened OREAD always; devdup's donor
   `fdtochan` check refuses an access the chan is not (or ORDWR). `dup_open`
   tries OREAD, OWRITE, ORDWR in turn; the returned chan keeps its own mode.
   **Files:** `main.rs`. **Commit:** `2063420c`.
6. **R1-c — here documents were never wired.** The suite leg's first run:
   `rc: /tmp/heretest.rc:4: missing newline at end of line` — `.` parsed
   with no here sink, so the body lines were parsed as commands. Fixed:
   `Here::names` + `Parser::into_heres`; `here::SysHeres` (`HereFiles` over
   the shell's `Sys`); `Interp::parse_with_heres` (`.` parses with the sink
   and records the names). **Commit:** `3ee2822b`.
7. **R1-c2 — the here file's unlink order.** Next run: `cat: error reading
   <stdin>: devmnt: server error (os error 1)`. The donor unlinks at once
   (Plan 9 keeps an open chan alive); Harvey's `ramfs` `rremove` calls
   `realremove` immediately, freeing the data under every open fid
   (ramfs.c:601-648). The shell now unlinks at the redirection frame's pop,
   after the body read it — the one order both servers honour. Pinned by
   `a_here_file_is_unlinked_when_its_redirection_ends` and
   `a_scripts_here_body_is_written_through_the_process`. **Commit:** `3ee2822b`.

No auto-fix was needed in the manifests, the image engine or the gates'
existing stages; nothing of another plan's swap was touched.

## Known stubs / recorded limits

| item | file | why it remains |
|---|---|---|
| `<<` in `-c`/`eval` text and on the interactive console | `interp.rs` (`eval_text`), `startup.rs` (`interactive`) | their sources are not whole in-memory scripts (the console reads a line at a time); the donor reads here bodies from a streaming `runq->cmdfd`. The plan's leg and every dotted script are wired; recorded here, not hidden. |

No placeholder, no mock data path, no unwired component that the plan's
goal depends on. The swap's own goal (rc owns every boot and console
dialogue, rcmain unmodified) is achieved and proven live on aarch64.

## Threat surface

No surface beyond the plan's `<threat_model>`. T-11-38 is the drop-in's
proof plus the two smoke runs' green before the swap was claimed; T-11-39
is the single commit's 14 manifests, the rcr removal, the regenerated
suites and the reference proof; T-11-40 is the venue ledger (each leg: run
here, or pending at landing with its stage list); T-11-SC unchanged (no
registry dependency). The here file's name is the donor's
`/tmp/hereXXXX.XXXX` at mode 0666 (Plan 9 has no umask) and is unlinked at
the frame's pop.

## Verification

| command | result |
|---|---|
| `nix develop -c cargo test -p xtask` | rc=0 (199 + 1 + 93 + 8 + 7 + 7 + 10 + 3 passed) |
| `nix develop -c cargo test --lib` (rc) | 264 passed, 0 failed (the 11-11 261 + three of this plan's pins) |
| `nix develop -c cargo xtask test-user` | rc=0, 25 cores; `test-user: rc: 264 tests` |
| `nix develop -c cargo xtask check` | rc=0 (the pre-existing `ds` dead-code warning) |
| `nix develop -c cargo fmt -- --check` (rc crate) | rc=0 |
| `nix develop -c cargo fmt -- --check` (root) | rc=1 — pre-existing drift in 1,799 files, none of this plan's |
| `nix develop -c cargo xtask std-upstream-manifest` | both suite files written; the diff is the swap and the rcr removal |
| `nix develop -c cargo xtask image --arch x86-64 --image chain --compare-reference` | `r9-replaced: amd64/bin/rc`; exit 1 only on the standing additions |
| `… tier / net / services / churn / auth / cpu --compare-reference` | exit 0 each; `r9-replaced: amd64/bin/rc`; no removed/changed |
| `nix develop -c cargo xtask image --arch aarch64 --image bootfs --compare-reference` | exit 0; `r9-replaced: arm64/bin/rc`; matches (151 members + 17 r9-built) |
| `nix run .#boot-r9-smoke` (aarch64) | PASS four times — runs 1-2 on the post-R1-a/R1-b rc, runs 3-4 on the tip's 952,056-byte rc |
| `nix run .#boot-r9-std-suite-a64` (aarch64) | the here leg PASS twice; 29/29 binaries ran, statuses 0; checker 21/29 (pre-existing, above) |
| `env R9_ACCEL=tcg nix run .#boot-r9-smoke-x64` | **pending at landing: x86_64 smoke** — the app is x86_64-linux only (`does not provide attribute 'apps.aarch64-darwin.boot-r9-smoke-x64'`). Its chain leg carries the four rc stages; its cpu leg must show `cpurc: PAIR-OK`, `ETHER-OK`, `KEYFS-OK`, `AUTHSRV-LISTEN`, `FACTOTUM-OK`, `LISTEN-17010`, `DONE`, the post-cpurc prompt, zero `cpurc: FAIL`. |
| `nix run .#boot-r9-tier1-x64` | **pending at landing: tier** — x86_64-linux only (`does not provide attribute 'apps.aarch64-darwin.boot-r9-tier1-x64'`); its full pass is the roadmap's "Harvey tier sweeps" half. |
| `nix run .#boot-r9-std-suite-x64` | **pending at landing: x86_64 suite** — x86_64-linux only; carries the same here leg. |
| `nix develop -c cargo xtask gate --arch x86-64` | **pending at landing: golden** — `GATE-VENUE not-linux` (D-13: the Mac is not the witness); on the owner's Linux host it assembles image:cpu (all six tools Rust) and proves rio, with `--serial-check 'whatis sigexit=sigexit: not found'`. |

## Self-check

- The 14 manifest entries, the two removed `rcr` members, `testuser.rs`,
  the four drivers and the three records exist in the six commits
  `28df5bb4`, `929deecf`, `2063420c`, `2c8f3db3`, `3ee2822b`, `c54ba9d9`.
- `/rc/lib/rcmain` entries: unchanged in chain and bootfs (and both suite
  files, generated from them).
- `11-12-RED.log` (pre-swap: 147,535-byte Harvey rc, rcr the only Rust rc)
  and `11-12-GATE.log` (the full matrix and ledger) are on the branch.

## Self-Check: PASSED

- `11-12-RED.log`, `11-12-GATE.log`, `11-12-SUMMARY.md`, both smoke
  drivers and both suite drivers exist.
- Commits `28df5bb4` (RED), `929deecf` (the swap), `2063420c` (R1-a/R1-b),
  `2c8f3db3` (the retargeted stages), `3ee2822b` (the here wiring) and
  `c54ba9d9` (the here leg) are ancestors of HEAD.
- No `/rc/lib/rcmain` entry changed; no `rcr` member remains in any
  manifest.
