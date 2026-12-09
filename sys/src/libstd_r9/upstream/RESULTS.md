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
kept in a file and read back whole.

The table is what the gate's driver marked in one capture
(`gates/x86_64/std-suite.expect`; `cargo xtask std-upstream-report
<capture>` writes it here, between the two marks).  A row is a target: its
size in the image, the counts of libtest's last `test result:` line, and
what it came to.  A dash is no number — a program without the harness
prints no result line, and a run the capture never ended has none.
<!-- r9-upstream-results:begin -->
| target | bytes | passed | failed | ignored | filtered out | what it came to |
|---|---:|---:|---:|---:|---:|---|
| ambiguous-hash_map | 1130032 | 0 | 0 | 0 | 0 | ok |
| builtin-clone | 1131848 | 1 | 0 | 0 | 0 | ok |
| create_dir_all_bare | 1149560 | 1 | 0 | 0 | 0 | ok |
| env | 1150336 | 6 | 0 | 0 | 0 | ok |
| env_modify | 1156632 | 6 | 0 | 2 | 0 | ok |
| eq-multidispatch | 1130328 | 1 | 0 | 0 | 0 | ok |
| error | 1261200 | 14 | 0 | 0 | 0 | ok |
| floats | 1219024 | 41 | 0 | 0 | 0 | ok |
| istr | 1131456 | 5 | 0 | 0 | 0 | ok |
| log-knows-the-names-of-variants-in-std | 1131776 | 1 | 0 | 0 | 0 | ok |
| minmax-stability-issue-23687 | 1138296 | 1 | 0 | 0 | 0 | ok |
| num | 1144960 | 25 | 0 | 0 | 0 | ok |
| panic | 1130232 | 1 | 0 | 0 | 0 | ok |
| path | 1277856 | 26 | 2 | 0 | 0 | 2 failed (test_push, test_set_file_name) |
| pipe-subprocess | 231272 | — | — | — | — | not applicable on r9 — its `main` is `cfg(all(not(miri), any(unix, windows), …))`: an empty program, run to its end (`$status` `0`) |
| process_spawning | 1148608 | 0 | 1 | 0 | 0 | 1 failed (issue_15149) |
| run-time-detect | 1134808 | 1 | 0 | 0 | 0 | ok |
| seq-compare | 1135776 | 1 | 0 | 0 | 0 | ok |
| slice-from-array-issue-113238 | 1130280 | 1 | 0 | 0 | 0 | ok |
| switch-stdout | 1130024 | 0 | 0 | 0 | 0 | not applicable on r9 — `#![cfg(any(target_family = "unix", target_family = "windows"))]`: an empty program |
| sync | 2434296 | 273 | 0 | 33 | 24 | ok; 24 filtered out by the driver's filters — the table holds 24 — RESULTS.md names them and says why |
| thread | 1148064 | 5 | 0 | 0 | 0 | ok |
| thread_local | 1233896 | 11 | 0 | 0 | 0 | ok |
| time | 1173248 | 14 | 0 | 0 | 0 | ok |
| type-name-unsized | 1130336 | 1 | 0 | 0 | 0 | ok |
| volatile-fat-ptr | 1130488 | 1 | 0 | 0 | 0 | ok |
| win_delete_self | 1130032 | 0 | 0 | 0 | 0 | not applicable on r9 — `#![cfg(windows)]`: an empty program |
| windows | 1130000 | 0 | 0 | 0 | 0 | not applicable on r9 — `#![cfg(windows)]`: an empty program |
| **all 28** | 32704664 | 437 | 3 | 35 | 24 | 28 ran, 25 with none failed |
<!-- r9-upstream-results:end -->

## The tests the gate leaves out, and why

Twenty-four tests of `sync` are left out by the driver's skips
(`xtask::std_upstream::FILTERS`); the toolchain's own file says which, and
a test holds the two together.

* **Three whose receiver parks.**  `mpmc::oneshot_multi_thread_recv_close_stress`,
  `mpsc::oneshot_multi_thread_recv_close_stress` and
  `mpsc_sync::oneshot_multi_thread_recv_close_stress`: the test passes and
  its process exits — and a thread of its is still parked in
  `rendezvous(2)`, where the exit's `kill` does not reach it: the kernel
  looks for no note there, where the donor's `postnote` pulls the sleeper
  out (`sys/src/9k/port/proc.c`).  The thread outlives its family's exit
  holding the family's one descriptor table, and the harness, reading the
  pipes of a test that passed, never sees their end.  The std's own suite
  pins the fact
  (`thread::limit_a_kill_note_does_not_end_a_process_parked_in_rendezvous`).
* **Twenty-two of `mpsc_sync` at capacity zero.**  Upstream's rendezvous
  channel (`sync::mpmc::zero`) passes each message in a packet it keeps on
  the BLOCKING side's stack.  On r9 a thread's stack is mapped in that
  thread alone (`sys/pal/r9/rt.rs`: the spawner detaches its own copy at
  the spawn).  So a thread that blocks first is handed a packet on a stack
  its family cannot write — `user fault: unresolvable address` — and
  where the spawner blocks first and siblings write, the write lands in a
  copy and the receiver spins in `wait_ready`; the spawner blocking first
  with one other thread works.  The twenty-two: `mpsc_sync::smoke_threads`,
  `mpsc_sync::port_gone_concurrent`,
  `mpsc_sync::port_gone_concurrent_shared`,
  `mpsc_sync::chan_gone_concurrent`, `mpsc_sync::stress`,
  `mpsc_sync::stress_recv_timeout_two_threads`,
  `mpsc_sync::stress_recv_timeout_shared`, `mpsc_sync::stress_shared`,
  `mpsc_sync::oneshot_multi_task_recv_then_send`,
  `mpsc_sync::oneshot_multi_task_recv_then_close`,
  `mpsc_sync::oneshot_multi_thread_close_stress`,
  `mpsc_sync::oneshot_multi_thread_send_close_stress`,
  `mpsc_sync::oneshot_multi_thread_recv_close_stress`,
  `mpsc_sync::oneshot_multi_thread_send_recv_stress`,
  `mpsc_sync::stream_send_recv_stress`,
  `mpsc_sync::shared_chan_stress`, `mpsc_sync::test_nested_recv_iter`,
  `mpsc_sync::test_recv_iter_break`, `mpsc_sync::destroy_upgraded_shared_port_when_sender_still_active`,
  `mpsc_sync::send1`, `mpsc_sync::send2` and `mpsc_sync::send4`.  One test
  of the file at capacity zero is kept
  (`ZERO_CAPACITY_KEPT`): `mpsc_sync::oneshot_single_thread_recv_chan_close`,
  whose channel is made inside the one thread that uses it.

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

## What running them found

Four defects of the kernel's, all on the one descriptor table a family's
threads share, each fixed in the plan with its red kept — the std's README
names them (`sys/src/libstd_r9/README.md`, "Upstream's tests") — and two
things that stand, above: a rendezvous sleeper takes no note, and
upstream's zero-capacity channel keeps its packet on a thread's own stack.
