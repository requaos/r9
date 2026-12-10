# Upstream's tests of the std, on r9

Upstream's own tests of the `std` — `library/std/tests` of the pinned
nightly — built for r9 (plan 09-13, STD-07).  `xtask/src/std_upstream.rs`
declares the twenty-eight targets as `library/std/Cargo.toml` declares them
and writes a package for them over the overlaid copy of `library/std`, where
the tests' own edits have been applied (`TEST_EDITS` in
`xtask/src/std_overlay.rs`: the three files that drew from `rand` draw from
a xorshift that `tests/common/mod.rs` holds — the tree builds no crate of
the registry — and `lazy_lock_deref_mut_panic` takes the ignore its two
neighbours carry, since under a profile that aborts its first panic ends
the test's process).  The suite image stages them as `/t/<name>`
(`xtask/manifests/amd64/suite.toml`), and the gate `boot-r9-std-suite-x64`
runs each after the std's own suite, `--test-threads 2`, a program's output
kept in a file and read back whole.  No test is skipped: the gate gives
libtest no `--skip` (`cargo xtask suite-args` names the threads alone), and
a row that says a target filtered some is a finding, not a choice.

The table is what the gate's driver marked in one capture
(`gates/x86_64/std-suite.expect`; `cargo xtask std-upstream-report
<capture>` writes it here, between the two marks).  A row is a target: its
size in the image, the counts of libtest's last `test result:` line, and
what it came to.  A dash is no number — a program without the harness
prints no result line, and a run the capture never ended has none.
<!-- r9-upstream-results:begin -->
| target | bytes | passed | failed | ignored | filtered out | what it came to |
|---|---:|---:|---:|---:|---:|---|
| ambiguous-hash_map | 1129752 | 0 | 0 | 0 | 0 | ok |
| builtin-clone | 1131560 | 1 | 0 | 0 | 0 | ok |
| create_dir_all_bare | 1153384 | 1 | 0 | 0 | 0 | ok |
| env | 1150056 | 6 | 0 | 0 | 0 | ok |
| env_modify | 1160448 | 6 | 0 | 2 | 0 | ok |
| eq-multidispatch | 1130040 | 1 | 0 | 0 | 0 | ok |
| error | 1260912 | 14 | 0 | 0 | 0 | ok |
| floats | 1218736 | 41 | 0 | 0 | 0 | ok |
| istr | 1131176 | 5 | 0 | 0 | 0 | ok |
| log-knows-the-names-of-variants-in-std | 1131488 | 1 | 0 | 0 | 0 | ok |
| minmax-stability-issue-23687 | 1142104 | 1 | 0 | 0 | 0 | ok |
| num | 1148768 | 25 | 0 | 0 | 0 | ok |
| panic | 1129944 | 1 | 0 | 0 | 0 | ok |
| path | 1277568 | 26 | 2 | 0 | 0 | 2 failed (test_push, test_set_file_name) |
| pipe-subprocess | 231400 | — | — | — | — | not applicable on r9 — its `main` is `cfg(all(not(miri), any(unix, windows), …))`: an empty program, run to its end (`$status` `0`) |
| process_spawning | 1148328 | 0 | 1 | 0 | 0 | 1 failed (issue_15149) |
| run-time-detect | 1134520 | 1 | 0 | 0 | 0 | ok |
| seq-compare | 1135488 | 1 | 0 | 0 | 0 | ok |
| slice-from-array-issue-113238 | 1129992 | 1 | 0 | 0 | 0 | ok |
| switch-stdout | 1129736 | 0 | 0 | 0 | 0 | not applicable on r9 — `#![cfg(any(target_family = "unix", target_family = "windows"))]`: an empty program |
| sync | 2438096 | 297 | 0 | 33 | 0 | ok |
| thread | 1151880 | 5 | 0 | 0 | 0 | ok |
| thread_local | 1241808 | 11 | 0 | 0 | 0 | ok |
| time | 1177056 | 14 | 0 | 0 | 0 | ok |
| type-name-unsized | 1130048 | 1 | 0 | 0 | 0 | ok |
| volatile-fat-ptr | 1130200 | 1 | 0 | 0 | 0 | ok |
| win_delete_self | 1129744 | 0 | 0 | 0 | 0 | not applicable on r9 — `#![cfg(windows)]`: an empty program |
| windows | 1129712 | 0 | 0 | 0 | 0 | not applicable on r9 — `#![cfg(windows)]`: an empty program |
| **all 28** | 32733944 | 461 | 3 | 35 | 0 | 28 ran, 25 with none failed |
<!-- r9-upstream-results:end -->

## What fails, and why

* `path`: `test_push` and `test_set_file_name`.  The tests' own `cfg!`
  lists name the targets that take the unix-shaped answer — unix, wasi,
  sgx — and r9 is not on them, so each expects the other shape
  (`pushing "bar" onto "foo": Expected "foo\\bar", got "foo/bar"`).  The
  std's answer is the unix one; the lists are upstream's to extend.
* `process_spawning`: `issue_15149` asks `env::var_os("PATH")` of a guest
  whose environment has none, and `Command` searches no `PATH` (the
  std's own suite pins it:
  `process::not_built_a_bare_program_name_is_not_searched_for_in_a_path`).
* An empty program on r9 is not applicable and is run to its end:
  `pipe-subprocess` (built without the harness), `switch-stdout`,
  `win_delete_self` and `windows`; `ambiguous-hash_map` has no test to run.

## aarch64 parity (plan 09-14, 2026-12-10)

`cargo xtask std-upstream-manifest` generates `xtask/manifests/arm64/suite.toml` alongside `amd64/suite.toml`, and `boot-r9-std-suite-a64` (`gates/aarch64/std-suite.expect`) runs `/arm64/bin/stdsuite` plus all 28 upstream programs under HVF and TCG at `-smp 2`. Every binary holds its pin (`29 of 29` held under both HVF and TCG): `stdsuite` matches `137 passed; 0 failed; 15 ignored`, and the 28 upstream binaries match x86_64 identically except `run-time-detect`, which is `#![cfg(any(target_arch = "x86", target_arch = "x86_64"))]` and therefore pinned at `0` passed on aarch64 (`460 passed; 3 failed; 35 ignored` across the 28 upstream programs).

## What running them found

Four defects of the kernel's, all on the one descriptor table a family's
threads share, each fixed in the plan with its red kept — the std's README
names them (`sys/src/libstd_r9/README.md`, "Upstream's tests") — and two
defects of the std's own, fixed in the overlay:

* **The rendezvous channel's packet.**  Upstream's `sync::mpmc::zero` passed
  each message in a packet on the side that parks first — on that side's
  stack, which on r9 a thread maps alone — so from a thread's spawner the
  hand-over was a user fault (`user fault: unresolvable addr=…`) and
  between siblings a silent hang, the two sides spinning for good.  The
  overlay's three edits to `sync/mpmc/zero.rs` put the packet in the heap
  the family shares; the std's own suite holds the fix
  (`sync::a_zero_channel_hands_over_…`), and the std's README has the
  mechanism ("A channel of capacity zero").
* **The exit's release.**  A test's process exits with a thread of its left
  behind, and the thread kept the family's one descriptor table — with it
  the pipes the harness reads the test through, so a test that passed
  never came back.  Two shapes.  A thread parked in `rendezvous(2)`, where
  the kernel's `kill` does not reach it (the kernel looks for no note
  there, where the donor's `postnote` pulls the sleeper out):
  `mpsc_sync::stream_send_recv_stress`, measured at the hang — the test's
  process exited `50`, three of its threads `Blocked` with the harness
  waiting on their pipes.  And a thread no kill of the exit's names, its
  spawner taken by the `kill` on the return of its own fork:
  `mpmc::` and `mpsc_sync::oneshot_multi_thread_recv_close_stress`, read
  from a held guest — the receiver `Blocked` in `rendezvous(2)` with no
  note queued, its process gone and its table whole.  `pal/r9/os.rs` now
  closes the program's descriptors at an exit that leaves any slot of the
  family's table taken; the std's own suite pins both shapes
  (`process::a_child_that_leaves_a_thread_parked_answers_output_whole_at_its_exit`
  and
  `process::a_child_that_leaves_a_thread_its_thread_spawned_answers_output_whole_at_its_exit`).

One thing of the kernel's stands, not fixed: a note pulls no process out of
`rendezvous(2)`.  The release makes the harness independent of it; the
thread itself stays — a process of the kernel's, with its stack — until the
kernel's note reaches a sleeper.  The std's own suite pins the fact
(`thread::limit_a_kill_note_does_not_end_a_process_parked_in_rendezvous`);
the kernel's answer is the donor's, and the owner's to decide.
