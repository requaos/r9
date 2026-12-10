# Plan 09-13 — the std test suite on r9, x86_64 (`STD-07`): summary

**Status (2026-12-10).**  Built on two branches over `main` at `f98b345`
— `plan-09-13-kernel`, five commits (`aa61f89` to `2bb29ab`), and
`plan-09-13-std-suite` on top of it, thirteen commits (`f2e8014` to
`b5d6ba6`) plus these records — and **landed on `main` at the owner's
word** ("get both branches merged into main and push"; "and fold the two
lines in for deviation 13"; the word on 2026-12-09 and the landing the
next day): each branch onto `main` at `cc5fc01`, `main` fast-forwarded
to the landed tip, verified again from a clean worktree there — every
step green but one run of the suite gate, red by one unsteady upstream
test and landed on the owner's word ("The landing").  The kernel half
was put to the owner first as its diffs
(`09-13-WAITSTOP-PORT-DIFF.patch`, `09-13-WAITSTOP-X86-64-DIFF.patch`,
`09-13-WAITSTOP-AARCH64-DIFF.patch` for the verb,
`09-13-FIXES-DIFF.patch` for the four fixes after it).  The tables below
and the red log name the pre-landing hashes by design — they are the
commits the runs were taken at; "The landing" gives each its hash on
`main`.  Not pushed at the writing; pushed right after the landing
records were committed, as the word asked.  STD-07's tick waits for
aarch64 (plan 09-14).

**What stands.**  The std's own suite — `stdsuite`, 152 tests
in a module per backend, a member of the chain image — passes in a guest
at `-smp 2` in libtest's own mode, each test a process of its own.
Upstream's own `library/std/tests`, twenty-eight programs built for r9,
run after it with no test left out: 28 ran, 461 passed,
3 failed (the tests' own assumptions, `RESULTS.md`),
35 ignored, 0 filtered out.  One gate,
`boot-r9-std-suite-x64`, holds every binary to what is pinned for it.
Building it found four defects of the kernel's on the one descriptor table
a family's threads share — fixed on the kernel branch, each red first —
and three of the std's own, fixed in the overlay.  One fact of the
kernel's stands, pinned: a note pulls no process out of `rendezvous(2)`.

## The owner's three decisions (2026-12-09; `09-CONTEXT.md`, D-23)

1. **The suite in the chain image, the rest apart.**  `stdsuite` is built
   with the chain's members and staged as `/amd64/bin/stdsuite` (the
   `test` key of a manifest's `rust` entry).  Upstream's twenty-eight go
   into a gate image of their own, `xtask/manifests/amd64/suite.toml`:
   the chain's entries and `/t/<name>`.
2. **The join is fixed inside 09-13.**  A std-only hook could not do it (a
   guard-page death is a kernel kill with no note to user space), so the
   kernel has the donor's verb: a write of `waitstop` to `#p/<pid>/ctl`
   returns when the process has exited, however it exited (`aa61f89`).
3. **A program's exit ends its threads.**  `pal/r9/family.rs` keeps the
   family's thread pids; the exit posts `kill` to each thread other than
   itself and waits, bounded, until they are gone (`a88b43c`).  Two threads
   a `kill` does not end kept the family's one descriptor table — with it
   the pipes a parent reads the program's output through — so where any
   slot of the table is still taken, named or only taken for, the exit
   closes the program's descriptors itself (`093c37a`; "What running it
   found", below).

## Commits on `plan-09-13-kernel` (over `main` at `f98b345`)

The hashes in this table and the next are the branches' before the landing;
"The landing" gives those on `main`.

| Commit | Files | + | − | What |
|---|---|---|---|---|
| `aa61f89` | 7 | 257 | 2 | the verb `waitstop`: `#p/<pid>/ctl`'s write returns when the process has exited, however it exited |
| `6dd8fe4` | 6 | 223 | 48 | `pipe(2)` finds and fills its two descriptors under one lock |
| `67c0db9` | 6 | 138 | 64 | `fstat`, `fwstat` and `seek` keep the fd's chan in its slot — the op rides a reference |
| `2f0b551` | 2 | 109 | 4 | the last sharer of a descriptor table claims it in one step |
| `2bb29ab` | 2 | 73 | 2 | `await(2)` takes a note |

Each commit's message is its full account — the donor's shape, what
changed on each architecture, the red kept first, the host test that holds
it.  `09-13-KERNEL-DIFF.patch` is the five by path (`port/`, `x86_64/`,
`aarch64/`); the verb's three and the fixes' one are cut for reading.

## Commits on `plan-09-13-std-suite` (on the kernel branch)

| Commit | Files | + | − | What |
|---|---|---|---|---|
| `f2e8014` | 8 | 634 | 61 | a test target builds and runs on r9 — libtest's harness runs each test in a process of its own |
| `abc8e07` | 2 | 82 | 0 | three tests of `waitstop`: the suite's first module |
| `a88b43c` | 14 | 1117 | 91 | a join answers a thread that died without its last step; a program's exit ends its threads; thrtest 20 → 25 checks |
| `b65d1aa` | 2 | 23 | 17 | thrtest's join check says `abort` — the std gate's net reads `panic` out of `panicking` |
| `f3162a7` | 4 | 43 | 17 | `create_dir` closes its descriptor; a path is absolute by its root on r9 |
| `b1d5291` | 16 | 2248 | 2 | the std's own suite: a module per backend, green in a guest, the kernel's facts pinned |
| `8a7c9a8` | 5 | 140 | 6 | the suite pins the kernel's fixes — a descriptor is its own thread's; a program that leaves a grandchild running ends |
| `e47f906` | 8 | 2411 | 18 | upstream's own tests of the std, built for r9 and run in a guest — what they found |
| `8ec7397` | 4 | 267 | 23 | a rendezvous channel's packet is in the heap the family shares |
| `093c37a` | 6 | 208 | 25 | the exit releases the program's descriptors where a thread is left — named or only taken for |
| `d1438e9` | 3 | 107 | 434 | no test of upstream's is left out of the suite's run |
| `b4a0c76` | 8 | 1061 | 61 | the gate `boot-r9-std-suite-x64` and its CI job — every binary held to a pin |
| `b5d6ba6` | 2 | 8 | 6 | the gate's two comments say what the rig measured — its whole image fifty-eight minutes, and the rule would give a binary hours there |

## What the suite is

- **`sys/src/libstd_r9/tests`**, the package `stdsuite`: one libtest
  target, a module per backend (`alloc`, `env`, `fs`, `io`, `net`, `os_r9`,
  `path`, `process`, `sync`, `thread`, `time`), beside `pal` (the
  platform's own surface) and `harness` (the suite's shape itself);
  `support` holds what they share.  A test is one behaviour and is named
  for it.  152 tests: 137 run and 15
  are `#[ignore]`d fixtures, run by the test named in their `ignore` the
  way libtest runs a test — `__RUST_TEST_INVOKE` — and exiting `50` when
  they pass, libtest's own answer.
- **What is not built is pinned by name**, `not_built_…`: `Command` searches
  no `PATH`; `home_dir` is `None`; `split_paths` panics; `join_paths`
  answers `Err`.  **What the kernel keeps as it has it is pinned**,
  `limit_…`, the mechanism and the donor's shape in each comment: a sleep
  may end a tick early; a note pulls no process out of `rendezvous(2)`,
  so `Child::kill` does not end a child parked on a mutex, a channel or a
  condvar; through a mount a file server's error is `devmnt: server
  error`, its own words on the console.
- **The venue a test may assume is the gate's:** two processors, `/tmp` a
  mounted `ramfs`, the loopback addressed.  No test draws a random number;
  no timing is asserted tighter than a kernel tick (`support::TICK`); a
  test's directory under `/tmp` is its own.
- **Upstream's own tests:** `xtask::std_upstream` declares the targets as
  `library/std/Cargo.toml` declares them and writes a package over the
  overlaid copy of `library/std`; `library/std` is never built in-tree.
  The tests' own edits are six in four files (`TEST_EDITS` in
  `xtask/src/std_overlay.rs`): the three files that drew from `rand` draw
  from a xorshift — the tree builds no crate of the registry — and
  `lazy_lock_deref_mut_panic` takes the ignore its two neighbours carry.
  `sync` needs a gate its file does not declare; the build names
  `feature(sync_poison_mod)` and the file stays as upstream wrote it.
- **`upstream/RESULTS.md`** is what they came to, a row each, written from
  the gate's capture by `cargo xtask std-upstream-report`:
  28 ran, 461 passed, 3 failed, 35
  ignored, 0 filtered out; 25 with none failed.
  The three failures are the tests' own assumptions: `path`'s `test_push`
  and `test_set_file_name` name unix, wasi and sgx and not r9, and
  `process_spawning`'s `issue_15149` asks the environment for a `PATH`.
  They are pinned at 101, the gate's to hold.

## What running it found

**Four defects of the kernel's, fixed on the kernel branch — each red
first, in a guest under KVM unless said, and each held by a host test and
by the suite:**

1. **`pipe(2)` under two locks** (`6dd8fe4`).  It took the family's table's
   lock twice — to find the two lowest free slots, and to fill them after
   both ends were opened — and between the two a sibling's open took a
   slot: the pipe's write-back replaced that chan without closing it.
   Red: `piperace`, a scratch program — `piperace: RED — after 1 opens,
   #c/pid came back with mode 384`.  The donor's `syspipe` does it in one
   visit.
2. **Three syscalls took the fd's chan out of its slot** (`67c0db9`):
   `fstat`, `fwstat` and `seek`.  For the op's duration the slot was free
   to a sibling's pipe.  Red: `proc: fd 3 occupied at write-back — closing
   the evicted chan`, then `fstat: bad fd`.  They ride an op-reference now,
   as `pread` and `pwrite` have since 08-08.
3. **The last sharer of a table was decided by a count read while the
   reader held its own reference** (`2f0b551`).  Two leaving together each
   stood aside, and the table was dropped with every chan in it unclosed.
   Red: on the host, `round 960: the writer was closed 0 times` (three of
   six runs); in a guest, `mpmc::oneshot_multi_thread_recv_close_stress`
   held after its exit.
4. **`await(2)` took no note** (`2bb29ab`).  A `Command`'s child waiter
   awaiting a child that stayed outlived its family's exit holding the one
   descriptor table.  Red: the suite in libtest's own mode — `test
   thread::limit_a_kill_note_… has been running for over 60 seconds` on
   every kernel of this plan before the fix; a held guest: the waiter
   `Blocked` in `sys_await`, `children_live=1`, `notes queued=1`.

**Three defects of the std's own, fixed in the overlay:**

1. `DirBuilder::mkdir` dropped the descriptor its `create(2)` opened:
   a descriptor leaked a directory, and the suite's chain of 176
   directories met `create: no free fd` (`f3162a7`).
2. `Path::is_absolute()` answered false for every r9 path — r9 was not on
   `sys/path/unix.rs`'s `cfg!` list of the targets that take the unix
   rule (`f3162a7`; the overlay's thirtieth edit).
3. **The rendezvous channel's packet** (`8ec7397`).  `sync_channel(0)`
   handed each message over in a packet on the side that parks first — on
   that side's *stack*, which on r9 a thread maps alone.  From a thread's
   spawner the hand-over was a user fault — `user fault: unresolvable
   addr=0x7ffefefffdbd pc=0x238def` — and between two siblings a silent
   hang, the two sides spinning for good.  The overlay's three edits to
   `sync/mpmc/zero.rs` put the packet in the heap, which the family shares.
   A kernel's answer would be a family's threads mapping one another's
   stacks; not this plan's to choose.

**Built past the plan's letter — the exit's release** (`093c37a`).  The
exit ends the threads it can name.  Two it cannot, and each kept the
family's one descriptor table, so a child that had exited never came back
from `Command::output()`:

- a thread **parked in `rendezvous(2)`** — on a mutex, a channel's
  receive, a condvar — where the kernel's `kill` does not reach it.  Red:
  the suite's own fixture, a child that leaves a thread parked and aborts —
  `process 19 exited: "rust: abort"`, and `SU stdsuite TIMEOUT after 45s`.
- a thread **only taken for.**  A slot is reserved before a thread's fork
  and filled after the fork answers, and a spawner the `kill` takes on
  that answer's return to user space never fills it: the thread it forked
  is in the kernel and nothing names it.  Upstream's `sync` leaves one so
  in `mpmc::` and `mpsc_sync::oneshot_multi_thread_recv_close_stress`.
  Read from a held guest: the receiver `Blocked` in `RendezGroup::park`
  with `notes queued=0`, its spawner gone, and it the one holder of its
  process's table, where fds 1 and 2 were the write ends of the two pipes
  the harness sat on.  The first cut of the release, for a NAMED thread
  alone, let this shape through: upstream's `sync` ran out its 600 s.

`os::end` asks the family's table whether any slot is still taken, and
`os::release` closes all 32 of the kernel's table when one is.

**Stands — the owner's to decide in the kernel:**

- **A note pulls no process out of `rendezvous(2)`** (`sys_rendezvous`
  looks for no note; the donor's `postnote` readies the sleeper).  The
  suite pins it (`thread::limit_a_kill_note_does_not_end_a_process_parked_in_rendezvous`).
  The release makes a parent's read independent of it; the thread itself
  stays — a process of the kernel's, with its stack and its slot in the
  family's table — and one a killed spawner never named is in no table to
  end: one leaked kernel process for each such exit.
- **`fversion` and `mount` still take the fd's chan out of its slot**
  (`67c0db9`'s message): the window `fstat`'s fix closed, left for the two
  that transform the chan itself.  Not observed — nothing in the suite or
  the gates runs either from a thread — so reported, not guessed at.

**Observed or reasoned, none fixed here:**

- **The rig.**  On two E-cores beside one busy loop — the `ci-repro` rig,
  where the std gate's one red at CI was reproduced — the suite image
  takes 3500 s there against 487 s on the two cores alone (`stdsuite` 1220.4 s against 54.9 s, `sync` 1528.7 s against 71.7 s), and three tests with a bound on time fail there:
  two of the suite's by their four-second bound
  (`a_child_s_exit_ends_its_threads_the_pipes_close_at_once`,
  `a_child_s_abort_ends_its_threads_too`) and upstream's
  `sync::oneshot::recv_time_passed` (a receiver's 100 ms timeout,
  answered after more than 300 ms).  A probe on the same rig bounds the
  two (`09-13-RED.log`, "The rig"): a fixture's `output()` takes 4.0 s to
  6.5 s there by the guest's own clock — 24 of the two tests' 32 runs
  over the bound, 8 under — where thrtest's two checks of the same
  shape take 18 ms and 23 ms under KVM (`probe-step3-green.out`); and
  from a fixture's exit to the next exit of its parent, the harness's
  reader of its output, was never more than 0.78 s in 48 samples, the
  driver on the rig's cores or off them, its clock and the guest's
  within 0.4 s a run.
  Where inside those seconds the time goes was not measured.  **One
  reading of the first capture is withdrawn:** by the driver's receive
  times the reader's exit had come 15.6 s and 9.9 s after the fixture's,
  which the tests' own clock forbids (the whole `output()` took 8.46 s
  and 5.36 s, the fixture's exit inside it) and which the probe did not
  show again; what those times were is not established, and nothing is
  held against the kernel for them.  None of the three is seen under
  KVM, TCG unpinned or TCG on two E-cores alone.
- **The host's own flake.**  `devcons::tests::sysname_reads_empty_until_a_write_stores_the_name`
  failed once in a clean worktree's host suite — `OWRITE #c/sysname:
  "devcons: sysname is the hostowner's to write"` — while
  `sysname_is_the_hostowners_to_write` ran beside it: the two tests of the
  file take one mutex (`SYSNAME_TESTS`) and share the file's state; which
  of it carried the refusal into the other test is not established.
  Green on the rerun and in every other run (`host-09-13-k4{,b}.test.log`).
- **The console under two processors.**  The kernel prints beside a
  program's lines: in a capture of upstream's `sync`
  (`probe-up-fin.capture.log`), libtest's `test result:` line came out as
  `test result: ` | a kernel line | `ok` | a kernel line | `. 273 passed;
  …`.  The gate keeps a binary's output in a file and reads it back, and
  reads it twice.

## The gate: `boot-r9-std-suite-x64`

`nix/gates/std-suite-x64.sh`, `gates/x86_64/std-suite.expect`, the flake
app `boot-r9-std-suite-x64`, and a CI job under explicit TCG
(`timeout-minutes: 150`).  The driver boots the suite image,
sets the venue, and runs `/amd64/bin/stdsuite --test-threads 2` and then
each `/t/<name>` in the foreground, each within its budget; a binary's
output is kept in a file and read back between two markers.  The verdict
is the capture's, read by `cargo xtask suite-check`: every binary began
and ended, rc's `$status` is the pinned one and libtest's counts are the
pinned ones — a test that went missing, or one that began to fail, is
red.  The pins are `xtask::std_upstream::PINS`; `cargo xtask suite-args`
is the table the driver reads.  The fatal vocabulary is the kernel's
panic at the start of a line, `WATCHDOG:`, `lock rank`, `unresolvable
fault`, `proc: table full` — never bare `panic`, which libtest prints for
every failed test.

**The budgets.**  Each binary's is the larger of 600 s and eight times its
time under TCG on two E-cores alone: 29 of 29 sit
at the floor (the largest alone time is `sync`'s, 71.7 s).
The plan had them set from the rig, and there they cannot come from
("The rig", above): the rule on the rig's times gives `stdsuite` 2.7 h
and `sync` 3.4 h, more than a job waits, and the whole image's fifty-eight
minutes there are red at its first budget — `stdsuite` at twice the
floor.  What the driver can say of that day it does: it counts each
process the guest ends during the wait, and a budget spent says how many
came — many, a slow runner's day; none, a standstill.

**What a run costs** (one guest of 1 GiB; a binary's time is the driver's,
from its command's first character to rc's answer after it — the typing
and a settle in it):

| | KVM | TCG, unpinned | TCG, two E-cores alone | TCG, the rig |
|---|---|---|---|---|
| `stdsuite` | 9.1 s | 44.3 s and 44.0 s | 54.9 s | 1220.4 s |
| `sync` | 9.0 s | 51.8 s and 53.3 s | 71.7 s | 1528.7 s |
| `time` | 1.8 s | 7.7 s and 7.7 s | 13.7 s | 39.8 s |
| the other twenty-six, summed | 45.7 s | 63.5 s and 63.9 s | 65.9 s | 361.4 s |
| the twenty-nine, summed | 65.6 s | 167.3 s and 168.9 s | 206.2 s | 3150.3 s |

The whole image takes longer than the sum: the boot and the venue before
the first binary, the output read back after each.  On two E-cores alone
that whole was 487.0 s (the app's own timer, the image step in it);
on the rig, 58 minutes (3500 s).  The rig's column is the whole image's run on the rig, every binary's cap lifted to measure it; two binaries came back off their pins, a test failed by a bound on time in each ("The rig", above).

## The stub's must-haves, each to where it stands

- *"libtest runs on r9: each test in a subprocess (SpawnPrimary) under
  panic=abort, with the exit-code mapping patched so a code of 50 is
  success; the harness's threads, capture and timeouts work."*  It runs,
  each test a process of its own under panic=abort — and the mapping
  needed no patch: libtest counts an exit code of 50 as success on every
  target (`library/test/src/test_result.rs`).  The builder chooses the
  harness for rustc, `-Zpanic-abort-tests`: without it the generated main
  runs every test on a thread of the harness's own process, and one that
  aborts leaves the harness waiting for a result that never comes.  The
  harness has no timeout of its own; the gate's budgets are the timeouts.
- *"The suite is r9's tests of every backend (fs, net, thread, sync, process,
  env, time, alloc, io, pal) plus the upstream `library/tests` files that
  build for r9; each upstream file's result is recorded in a table
  (passes, or not applicable and why)."*  152 tests in eleven backends' modules
  and `pal`; twenty-eight upstream programs, each a row in `RESULTS.md`.
- *"The gate leg builds the suite binary, stages it in the chain image, runs
  it with --test-threads 2 at -smp 2 and requires "test result: ok" with
  every listed test passed; the leg asks the host for a boot and nothing
  more."*  `boot-r9-std-suite-x64` does, and holds the counts to pins as
  well as the `ok`.
- *"The suite's run forks more processes than the old table held."*  One
  run ends 3,949 processes (KVM; 3,962 under TCG), each a
  table slot used again: nearly twice the old table's 2,048.
- *"The leg is one any runner can back (no large memory, no long CPU)"* —
  verified, the stub's way, by the job's time under TCG here pinned to two
  cores: the whole image in 487.0 s on two E-cores alone.

## Deviations from the approved plan

Each is in the report to the owner with this summary.

1. **The budgets** (above): the plan's rule stands with "idle" read as the
   slowest idle runner measured, two E-cores alone; its step 6 said "set
   from the rig", which the rig's measurement rules out.
2. **No test is left out.**  The plan let a test stand out for a fact of
   the kernel's; none does: the two reasons there were (the parked
   receiver, the packet on a stack) are answered — one in the std's exit,
   one in the overlay — and the fact that stands is pinned by the suite
   while its tests run.
3. **Four kernel fixes** beyond the plan's kernel half (`waitstop`):
   `pipe(2)`, the three syscalls, the last sharer, `await(2)`.  Each was
   needed for the suite to come back in libtest's own mode.
4. **Three overlay edits the plan did not list** (`sync/mpmc/zero.rs`: the
   packet in the heap), and the exit's release (`os::release`), an
   extension of the third decision to a thread the exit cannot name.
5. **`thrtest` goes from 20 checks to 25**, five as the plan said — its
   base was 20, not 16.
6. **The join's check is `join-abort`, not `join-panic`**: the std gate's
   net is the bare word `panic`, and thrtest's own line carried it.
7. **The exit's wait is bounded** (`END_LIMIT`, 250 ms): a thread the
   `kill` does not end must not hold the exit.
8. **Step 4's green was `--nocapture` alone**, which gives a test's process
   the harness's own streams; in libtest's own mode the suite met
   `await(2)` (fix 3) — recorded in `e47f906`'s message.
9. **The gate's shape:** the verdict is xtask's, read from the capture
   (`suite-check`), not the driver's; a binary's output is kept in a file;
   the END marker carries a bare status, not `status=<n>` (this rc
   refuses an `=` inside any word but an assignment); the gate is not in
   `xtask gate --full`'s `FULL_APPS_*` tables; at a TIMEOUT the driver
   kills the guest after asking once for the output so far.
10. **`suite.toml` is generated and tracked**, and `sync` is built with a
    gate its file does not declare.
11. **aarch64's `waitstop` hook refuses** until plan 09-14, as the plan
    said; the suite has no aarch64 leg until then.
12. **A thirteenth commit after the gate's** (`b5d6ba6`): the gate's two
    comments on the budgets were written before the rig's whole run had
    ended, and said "hours" where it measured fifty-eight minutes.
13. **One commit adds a rustfmt hunk:** `abc8e07`'s leaves one in the
    suite's `pal.rs` (two `use` lines in the other order; read through
    `main.rs`), which `b1d5291` set right.  The plan's "zero new rustfmt
    hunks" is not met at that one commit; the two lines are to be folded
    into it at the landing rebase, when every hash changes anyway.
    **Closed at the landing**, on the owner's word ("and fold the two lines in for deviation 13"): the lines
    are folded into the commit, which reads no hunk on `main`, and the
    next commit's patch no longer touches the file ("The landing").

## Mutations

Each applied, rebuilt, run and restored; the file's SHA-256 before and
after in the record named.

* **Step 2, the verb's wake** (`mut-step2.record`): the wake removed from `exit_tail` and the kernel rebuilt, the first waiter never returned.
* **Step 3, the join and the exit** (`mut-step3.record`): the join ignoring the state after its wait, and the exit skipping its threads.
* **Step 5, a `TEST_EDITS` anchor dropped** (`mut-step5.record`): the host's count pin fires and the build of `sync` refuses.
* **Step 6, one binary's count unpinned** (`mut-step6.verdict.txt`, `mut-step6.record`): `num`'s 25 passed pinned as 26 — the saved real capture is judged NOT HELD, the gate live under KVM through its own app is red at its `suite-check` step, and the file's SHA-256 is the original's again.

## Verification

| Commit | clippy, four legs against the base's | `cargo xtask check` | the host suite | aarch64's host tests (default, virtshell) | rustfmt in the files named |
|---|---|---|---|---|---|
| `aa61f89` | IDENTICAL | rc 0 | 1842 passed, 0 failed, 4 ignored | 125 passed, 0 failed, 148 passed, 0 failed | `aarch64/src/main.rs` 162, `aarch64/src/proc.rs` 27, `port/src/devproc.rs` 2, `port/tests/devproc_test.rs` 1, `x86_64/src/main.rs` 288, `x86_64/src/proc.rs` 78, `x86_64/src/syscall.rs` 17 |
| `6dd8fe4` | IDENTICAL | rc 0 | 1844 passed, 0 failed, 4 ignored | 125 passed, 0 failed, 148 passed, 0 failed | `aarch64/src/proc.rs` 27, `aarch64/src/syscall.rs` 10, `port/tests/fdgroup_test.rs` 1, `x86_64/src/proc.rs` 78, `x86_64/src/syscall.rs` 17 |
| `67c0db9` | IDENTICAL | rc 0 | 1845 passed, 0 failed, 4 ignored | 125 passed, 0 failed, 148 passed, 0 failed | `aarch64/src/proc.rs` 27, `aarch64/src/syscall.rs` 10, `port/tests/fdgroup_test.rs` 1, `x86_64/src/proc.rs` 78, `x86_64/src/syscall.rs` 17 |
| `2f0b551` | IDENTICAL | rc 0 | 1846 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | `aarch64/src/proc.rs` 27, `aarch64/src/syscall.rs` 10, `port/tests/fdgroup_test.rs` 1, `x86_64/src/proc.rs` 78, `x86_64/src/syscall.rs` 17 |
| `2bb29ab` | IDENTICAL | rc 0 | 1847 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | `aarch64/src/syscall.rs` 10, `x86_64/src/syscall.rs` 17 |
| `f2e8014` | IDENTICAL | rc 0 | 1853 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | `xtask/src/image.rs` 59, `xtask/src/main.rs` 100, `xtask/src/std_build.rs` 1 |
| `abc8e07` | IDENTICAL | rc 0 | 1853 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | `sys/src/libstd_r9/tests/stdsuite/main.rs` 1, `sys/src/libstd_r9/tests/stdsuite/pal.rs` 1 |
| `a88b43c` | IDENTICAL | rc 0 | 1861 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | `xtask/src/std_overlay.rs` 7 |
| `b65d1aa` | IDENTICAL | rc 0 | 1861 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | none |
| `f3162a7` | IDENTICAL | rc 0 | 1861 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | `xtask/src/std_overlay.rs` 7 |
| `b1d5291` | IDENTICAL | rc 0 | 1861 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | none |
| `8a7c9a8` | IDENTICAL | rc 0 | 1861 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | none |
| `e47f906` | IDENTICAL | rc 0 | 1882 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | `xtask/src/lib.rs` 127, `xtask/src/main.rs` 100, `xtask/src/std_build.rs` 1, `xtask/src/std_overlay.rs` 7 |
| `8ec7397` | IDENTICAL | rc 0 | 1883 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | `xtask/src/std_overlay.rs` 7 |
| `093c37a` | IDENTICAL | rc 0 | 1883 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | `xtask/src/std_overlay.rs` 7 |
| `d1438e9` | IDENTICAL | rc 0 | 1879 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | `xtask/src/std_overlay.rs` 7 |
| `b4a0c76` | IDENTICAL | rc 0 | 1881 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | `xtask/src/main.rs` 100 |
| `b5d6ba6` | IDENTICAL | rc 0 | 1881 passed, 0 failed, 4 ignored | 126 passed, 0 failed, 149 passed, 0 failed | none |

Before the landing one commit added a rustfmt hunk, named below; no other did — each file's count held against the console before it, the first against the base's own count (`fmt-base.json`).  The hunks listed are the tree's before the plan: `xtask/src/std_overlay.rs`'s seven, the two `syscall.rs`', `main.rs`'s and `image.rs`'s drift.  Every console above is its commit's at the hash the commit had before the landing (`cleanverify-09-13-*.out` under `p9-13/`); six of the std's were taken first at earlier hashes of their own, the branch having been rebuilt over an amended kernel commit, and again at these.

The one commit: `abc8e07`'s console reads one hunk in the suite's `main.rs` — the hunk itself is in `pal.rs`, two `use` lines in the other order — where the console before it read none; `b1d5291`, the next commit to touch either file, reads none, and both files are unchanged from it to the tip.  The two lines were folded into that commit at the landing, on the owner's word; on `main` the commit reads no hunk ("The landing").

The guests:

- **the suite gate through its own app** (`nix run .#boot-r9-std-suite-x64`), on the tree that became the step-6 commit (`b4a0c76` — the runs were taken before it was committed, and their tree is held to the commit's by its diff's digest): under KVM — 29 of 29 binaries, each held to its pin, rc 0 in 267 s; under TCG twice — rc 0 in 392 s and 395 s, the same twenty-nine held (`gate-6.verdict.txt`; the runs on cpus 0-7, the rig's measurement beside them on cpus 8,9).  `stdsuite` 9.1 s under KVM, 44.3 s and 44.0 s under TCG.
- **the std gate** at the tip's tree (`b5d6ba6`, its two lines in `std-gate-6.verdict.txt` carrying the tip's hash and a clean tree), KVM and TCG: `ALL STAGES PASS` both, thrtest's twenty-five checks among them.
- **the quick gate** at the kernel tip `2bb29ab` (`quick-gates-k7.out`), under KVM and under TCG: `ALL STAGES PASS` — and at each kernel commit before it.
- **two E-cores alone**, at `d1438e9`'s tree: the whole image under TCG through the std gate's app with the suite gate's driver, 29 of 29 came back (`loaded-c.verdict.txt`).

## The landing (2026-12-10)

The owner's word of 2026-12-09, in answer to the report that put the kernel
half's diffs first: "get both branches merged into main and push"
and "and fold the two lines in for deviation 13".  `main` stood at `origin/main` = `cc5fc01`,
16 commits past the base these branches were built on and sharing no
file with them; each branch went onto that tip — the kernel branch
first, the std's onto it — and `main` fast-forwarded to the std
branch's tip.  The hashes before the landing and on `main`:

| before | on `main` | the commit |
|---|---|---|
| `aa61f89` | `ce585aa` | feat(kernel): #p/<pid>/ctl takes waitstop — the write returns when the process has exited, however it exited (plan 09-13, step 2) |
| `6dd8fe4` | `cace953` | fix(kernel): pipe(2) finds and fills its two descriptors under one lock — the table is a family's threads' one (plan 09-13, step 5) |
| `67c0db9` | `72a19f7` | fix(kernel): fstat, fwstat and seek keep the fd's chan in its slot — the op rides a reference (plan 09-13, step 5) |
| `2f0b551` | `d461d7b` | fix(kernel): the last sharer of a descriptor table claims it in one step — two leaving together drained it nobody (plan 09-13, step 5) |
| `2bb29ab` | `e60ee41` | fix(kernel): `await(2)` takes a note — a process awaiting a child that stayed could be ended by nothing (plan 09-13, step 5) |
| `f2e8014` | `9270ffe` | feat(std): a test target builds and runs on r9 — libtest's harness runs each test in a process of its own (plan 09-13, step 1, STD-07) |
| `abc8e07` | `e662042` | test(suite): three tests of #p/<pid>/ctl's waitstop — the suite's first module (plan 09-13, step 2's leg) |
| `a88b43c` | `9e357f8` | feat(std): a join answers a thread that died without its last step, and a program's exit ends its threads (plan 09-13, step 3) |
| `b65d1aa` | `2135866` | fix(std): thrtest's join check says `abort` — the std gate's net reads `panic` out of `panicking` (plan 09-13, step 3) |
| `f3162a7` | `bdecf61` | fix(std): create_dir closes the directory's descriptor, and a path is absolute by its root on r9 — two defects the std's own suite found (plan 09-13, step 4) |
| `b1d5291` | `64edb49` | test(suite): the std's own suite — a module per backend, green in a guest, the kernel's facts pinned (plan 09-13, step 4, STD-07) |
| `8a7c9a8` | `c5ee6c7` | test(suite): the suite pins plan 09-13's kernel fixes — a descriptor is its own thread's, and a program that leaves a grandchild running ends (plan 09-13, step 5) |
| `e47f906` | `6649482` | feat(std): upstream's own tests of the std, built for r9 and run in a guest — what they found (plan 09-13, step 5) |
| `8ec7397` | `b89d50b` | fix(std): a rendezvous channel's packet is in the heap the family shares — upstream keeps it on the parked side's stack, which no other thread maps on r9 (plan 09-13, step 5) |
| `093c37a` | `fb9f89a` | fix(std): the exit releases the program's descriptors where a thread is left — named in the family's table or only taken for (plan 09-13, step 5) |
| `d1438e9` | `11eee9b` | test(std): no test of upstream's is left out of the suite's run — the gate's table gives libtest the threads alone (plan 09-13, step 5) |
| `b4a0c76` | `eae41d2` | feat(gate): the suite gate `boot-r9-std-suite-x64` and its CI job — every binary held to what is pinned for it (plan 09-13, step 6, STD-07) |
| `b5d6ba6` | `1277e03` | docs(gate): say what the rig measured — its whole image is fifty-eight minutes, and the rule would give a binary hours there |
| `1a60f88` | `b941acc` | docs(planning): plan 09-13's records — the std test suite on r9, x86_64 (`STD-07`), built and verified on two branches for the owner's word on the kernel half |

Seventeen of the nineteen are their before-commit's patch by patch-id
and every one keeps its author; no code commit's message names a hash
of its own branch, and the records commit's does — the pre-landing ones,
as the tables and the red log above do, by design.

**Deviation 13, closed here — the fold.**  The two others are the
commits it was folded across.  On `main` `e662042` carries `pal.rs` as `64edb49`
leaves it — its diff is its before-commit's in every path but that file,
where the two `use` lines stand in rustfmt's order — and `64edb49`'s patch no
longer touches the file (its diff is its before-commit's outside it; its
message loses the one clause that claimed the import order).  From `64edb49`
on every tree is its commit's own, and the landed tip's tree is the
pre-landing tip's with the base's changes and nothing else: `git diff`
from the one to the other is equal, byte for byte, to the diff of
`f98b345..cc5fc01`, the base's change.  rustfmt, read through the suite's
`main.rs` at the landed `e662042`, reports no hunk in either file, where the
pre-landing `abc8e07` reports one in each (`p9-13/fold-fmt.out`;
`p9-13/fold-13.py` did the fold and holds these proofs).

The landing's pass, from a clean worktree at `b941acc` with nothing else
running a gate (`e-quick/land/verify-all.sh`, the clippy baseline at
`cc5fc01`):

- Every commit of `cc5fc01..b941acc` checked and built four ways: 19 of 19 green, the builds' warning counts 26/41/38/45 on each.
- The host suite 1,881 passed, 0 failed, 4 ignored; aarch64's host tests 126 and 149 passed on the two cfg legs.
- Clippy's warning sets: the base's on each of the four legs (101 → 101, 117 → 117, 125 → 125, 137 → 137 warnings by message and path).
- Both boot tests green (27 s, 11 s).
- CI's quick gate command green under KVM (188 s) and TCG (192 s).
- The std gate's 355 stages green under KVM (188 s) and TCG (225 s).
- The suite gate green under KVM twice (273 s, 261 s) and under TCG once (328 s): 29 of 29 binaries held to their pins each time.
- The suite gate's TCG run 1 is **red** (354 s), and is **landed with
  it, on the owner's word** ("wrap this up so I can move to the other
  hos to continue 09-14", given 2026-12-10 after the pass): 28 of 29
  binaries held to its pins.  Upstream's `sync` came back at status 101
  — 296 passed; 1 failed; 33 ignored; 0 filtered out — where its pin is
  297 passed; 0 failed; 33 ignored; 0 filtered out
  (`e-quick/names/verify-0913L.out.suite-tcg-1.log`); its one failure
  is `mpsc::stress_recv_timeout_two_threads`, `assertion failed:
  got_timeout` at `library/std/tests/sync/mpsc.rs:457`.
- The flake's gates, one after another: 16 green.

**The red run's one test is unsteady on r9; it is recorded here, not fixed.**
Read from the code, and measured no further than by the counts here:
the kernel counts a sleep in ticks and rounds up
(`x86_64/src/syscall.rs`, `ms_to_ticks`; the q35 tick is ten
milliseconds), so the receiver's 5 ms `recv_timeout` — a `sleep(2)` in
the std — and the other thread's 10 ms `thread::sleep` are one tick
each, and when they begin in one tick, as they nearly always do here,
the one tick interrupt readies them both (`x86_64/src/proc.rs`,
`tick_timeouts`).  Whichever of the two gets to its check first decides
that cycle: the receiver first finds the channel empty and reports the
timeout, as the test asks; the other thread first lands both its sends
before the receiver looks, and that cycle reports a value instead.  The
test fails only when no cycle of the run reports a timeout — a run
fails whole or passes whole — and what tips a run one way was not
measured.  It is not a defect this plan brought: the suite carried the
test to r9, and the tick's accounting is the one the suite's own
`support::TICK` states and its `limit_` tests pin ("a sleep is counted
in ticks from the one that is running, so it may end as much as one
tick early").  It failed in one of the landing pass's four runs of the
gate and in none of the other three.  Before it, in step 6's four runs
of the whole gate on this same kernel and std (two under KVM, two under
TCG) and in 12 further runs of that binary in one guest under TCG at
the landed tip, it failed not once (`p9-13/gate-6.verdict.txt`,
`p9-13/sync-series.verdict.txt`).  CI runs this gate under TCG, so its
job can go red on this test.  The owner's to decide, not done here: the
kernel's sleep accounting (kernel bytes, on its own word), or the
gate's pin of that one binary learning the second outcome.

A pass begun on the pre-landing tip was stopped at the owner's word, since
that tip would not land: it had built 19 commits green five ways with
clippy's sets the base's on the four legs and the host suite at 1,881 passed
(`e-quick/names/verify-0913-prelanding.out`), and went no further.


## Not built, recorded

- aarch64: the `waitstop` hook's answer, the suite's leg, the gate — plan
  09-14.
- `Command` does not search `PATH`; `split_paths`, `join_paths`,
  `home_dir` are not built (pinned by name).
- A detached thread that dies without its last step leaks its closure; a
  `thread::scope` does not return round such a thread (the README).
- A main thread the kernel kills outright leaves its threads: only a
  kernel-side family end closes that.
