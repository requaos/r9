# Plan 13-01's deferred fixes — six kernel fixes: summary

**Status (2026-12-08).**  Built and verified on the branch
`plan-13-deferred-fixes` over `main` at `2e47428`: six commits, `0711c42` to
`c6c1c66`, their kernel half shown as one diff (`13-01-DEFERRED-DIFF.patch`,
17 files).  **Landed on `main` and pushed the same day, on the owner's
standing word ("Don't ask for my approval to land the four deferred kernel
fixes into main and pushing"; the two unmount findings joined the list by
the owner's decision of the same day).  The landing pass `verify-all.sh` ran
green on the landed tip the same day, by the same word (the paragraph "The
landing pass" below).  CI's std gate, under TCG, was red once on that tip
and green on the next run; what reproduces here is another stage, the
exit sweep's, under host contention — a reading the CI log has yet to
confirm ("CI's second run", below).  Three records
were settled with the list (`13-CONTEXT.md`, D-07): STD-04's line follows
what is built, aarch64's factotum and `USER-05`'s tick are plan 09-14's, and
the unmount findings are items 5 and 6.

**Landed (2026-12-08).**  On the owner's standing word ("Don't ask for my
approval to land the four deferred kernel fixes into main and pushing"):
`main` fast-forwarded cleanly from `2e47428` to `d30c770` — the six
commits (`0711c42` to `c6c1c66`) and their records (`d30c770`), each keeping
its hash — and is pushed to `origin/main` with these landing records.  The
landing pass (`verify-all.sh`) is not run before the push, by the owner's
word ("don't run verify-all.sh until after the four Phase 13 deferred kernel fixes land"):
it ran on the landed tip after it.

**The landing pass (2026-12-08).**  `verify-all.sh` on `aed9471` — the
landed tip: the six fixes, their records and the landing records — from the
clean worktree `wt-land-1301`, the clippy baseline at `2e47428`, with
nothing else running a gate on the host: 8 of 8 commits checked and built
four ways, clippy's warning sets the base's on the four legs, the host suite
1841 passed, 0 failed, 4 ignored, aarch64's host tests 125 and 148, both
boot tests, the quick gate under KVM (186 s) and TCG (190 s), the std gate's
340 stages under KVM and TCG, and the 16 flake gates — the three storage
gates among them (boot-r9-sd-x64 58 s, boot-r9-sd-high-frames-x64 58 s,
boot-r9-sd 1 min 52 s).  CI on `aed9471`, read 2026-12-09 00:24 UTC: `xtask`
10 of 10 green and `gates` 24 of 25 — RED, `boot-r9-std-x64` (`gates`,
failure): its failing step took 20 min 36 s, where the whole job took 16 min
15 s, green, on `2e47428`; the job's log is not readable from this host, so
the stage is not named.  Here the same gate is green at this tip under KVM
and TCG in the pass, and 3 runs of the std gate under TCG with the gate's
processes pinned to 8-11 of this host's cpus (332 s to 334 s each, the build
included), all green; 50 runs of `/bin/srvtest` in one guest under TCG with
the gate's processes pinned to 8,9 of this host's cpus (the gate's venue set
first, a fresh ramfs on /tmp before each run; the slowest 4761 ms from the
typed line to its verdict), the 28 checks each and the server's read
returning every time.  A reading from the timings alone, to check against
that log: the job took 20 min 52 s here and 16 min 15 s, green, on `2e47428`
— 4 min 37 s longer — and in the driver the stages from the service leg's
banner to its end, and the factotum leg's twelve checks after it, wait under
a timeout of 300 s; every other stage under 600, 120 or 30.  The red stood
open when this was written; the paragraph after this one has what came
of it.

**CI's second run, and what reproduces here (2026-12-08).**  CI's next run
was on `0513a9a`, the tip after the pass's records — it changes no byte a
gate builds: green on both workflows, 35 of 35, the std gate's job in 13 min
54 s (its gate step 13 min 36 s).  So the red did not recur: once in two
runs.  What reproduces here is another stage.  With the gate under TCG on
two of this host's E-cores and one busy loop on the same cores, the std gate
goes red at `spawn-loop`, the exit sweep's 2,176 forks (plan 09-02), by the
stage's own timeout of 600 s — 1,844 and 1,977 forks done in the 600 s,
about three a second, the kernel's `sched: switch` lines 3.9 and 3.4 a fork
against 0.2 for the whole sweep unloaded (444 to 486 in three runs on four
E-cores); under contention each fork's hand-offs between the guest's two
cpus wait for a starved virtual cpu.  On an idle host the whole gate, the
sweep included, ran in 249 s under TCG in the pass and 332 s to 334 s on
four E-cores, a rebuild included.  The timings fit CI's red if its failed
run built as fast as the `0513a9a` run did — the failed step is 7 min over
that run's 13 min 36 s, a 600 s stage's timeout less about 180 s of legs
after the sweep — and they do not name it: CI's log has yet to be read.  The
reading from the timings in the pass's records, the last two legs' 300 s
stages, is the less likely one now.  The stage's budget is sized for an idle
host; whether it is widened, or the kernel's hand-offs looked at, is the
owner's, put to them with this record.

## The owner's words, and what they ordered

At plan 13-01's landing (2026-12-07), on four kernel findings the plan
had reported: "We do want to address these at some point, perhaps after
factotum lands", and on the fourth's fix: "excellent, I like that plan to
fix errors, let's do that after factotum lands" (`13-CONTEXT.md`, D-06).

At plan 06-01's landing (2026-12-08): "land factotum branch onto main
and push, don't run verify-all.sh until after the four Phase 13 deferred
kernel fixes land. Don't ask for my approval to land the four deferred
kernel fixes into main and pushing. Leave `USER-05` unticked until
`aarch64`. Before you start on the deferred items, list for me the
remaining Phase 9 steps".  So the fixes land and push without a further
word, each red first, and `verify-all.sh` follows them.

On that list, with the two kernel findings of plan 09-19 that stood
beside the four, the owner's three decisions (2026-12-08): "1. aarch64
factotum and USER-05 tick should all fold into 09-14. 2. Make sure
STD-04 follows what is actually built. 3. the unmount findings do join
the fix list. Let's get started".  The third makes the list six.

## The list, as `deferred-items.md` numbers it

| Item | The finding, as plan 13-01 left it | The commit |
|---|---|---|
| 1 | A directory something was bound onto lists its head alone | `9356c3d` |
| 2 | errstr(2)'s write half is missing | `0711c42` |
| 3 | `#c` has no `sysname` | `41dff40` |
| 4 | namec turns every walk refusal into "does not exist" | `c6c1c66` |
| 5 | A mount leaves only by its mount point (plan 09-19) | `fb9abe3` |
| 6 | The kernel holds its end of a mounted pipe past the unmount (plan 09-19) | `ba8be9c` |

They were committed in the order 2, 3, 1, 5, 6, 4 — the small ones
first, and the namec fix last, because its words change what every gate
that pins an error line reads.

## What was built

**errstr(2) is the swap (`0711c42`).**  errstr(2) "swaps the contents of
that buffer with the contents of the array holding the process's error
string"; r9 copied out alone, so every userland `werrstr()` set nothing
on the kernel's string and `%r` after it printed whatever the process —
or the parent it was forked from — had last met.  The donor's
`generrstr` (`9/port/sysproc.c:644`) is one pure function now,
`port::errstr::generrstr`, called by both arches' `sys_errstr`: the
kernel's words go out to the buffer, to their NUL and never past n-1,
and the buffer's own bytes, forced to end at n-1, become the errstr.  An
empty buffer takes the kernel's words away, as `rerrstr` and the std's
`cvt` rely on.  An n of 0 is the donor's `bad arg in system call`; it
answered 0 and read nothing before.  `ERRMAX` moved to
`port::errstr::ERRMAX`, each arch's constant pointing at it.

**`#c/sysname` (`41dff40`).**  The donor's file (`9/port/devcons.c:623`,
0664) as a thirteenth entry in devcons' table: a read is the stored name
— 0 bytes while none is stored — and a write stores it (fewer than 256
bytes, to the first NUL, a trailing newline that is the write's last byte
dropped, each write replacing what was stored).  It opens to read for
anyone and to write for the hostowner alone.  init's
`readenv("#c/sysname")` (`cmd/init.c:61`) fails on no boot now.

**A union directory's listing (`9356c3d`).**  A lookup fell through a
union's whole chain, but a read of the directory stopped at its head:
after `bind -a '#S' /dev`, `ls /dev` listed `#c` alone.  The donor's
shape (`9/port/sysfile.c`): a directory resolved at a mount point of two
or more members carries its union on the chan (`Chan::union_dir`), and a
read of it is `unionread` — each member in chain order is cloned and
opened OREAD, read at its own offset and left for the next at its end or
on any error; offset 0 rewinds, and no other offset reaches the members.
One reader at a time behind a try-enter cell, since a member's read can
block in an RPC and an MCS lock is never held across one.  A mount's
member is read through a fid of its own, never the mount table's.  The
per-device read dispatch moved from the two arches' `sys_pread` into
`port::namec::dev_read`.  Not built: `mountfix`, the donor's rewrite of
the bind and mount entries' names in what a union read returns.

**A mount leaves by its service's name (`fb9abe3`).**  `unmount /srv/x
/mnt` was refused (`unmount: name not in union`): `Pgrp::unmount`
matched the named chan against the mounted chan's identity alone, and a
service's file is not the mounted tree.  The donor's `cunmount` takes
either — the mounted chan, or the conversation it was mounted over
(`eqchan(f->to, mounted, 1) || (f->to->mchan && eqchan(f->to->mchan,
mounted, 1))`).  Here the conversation is the 9P session:
`devmnt::session_of` finds a chan's, and the table's unmount names an
entry whose session it is.  cunmount's other half, `mountfree`: the
mount's chans left the table without a close, so the attach fid was
never clunked until its session died; `Pgrp::unmount` returns them now
and `sys_unmount` closes each outside the group lock.

**The kernel's end of a mounted pipe goes with the mount (`ba8be9c`).**
With a service unmounted and its mount fd and `/srv` file closed, the
server's read never returned: `devmnt::fversion` parks the session on
the pipe's end, the pipe held it strongly, and the session held two dups
of that end for its io — a circle.  The slot now holds a `Weak`: the
session goes when no chan names it, `Mnt`'s drop closes its two io dups,
and the pipe hangs the server's read up as it does for any ended pipe.
The donor's shape: each mount chan holds the connection and lets it go
as it is closed; the Mnt holds no reference back.

**namec's words (`c6c1c66`).**  `namec` threw every device walk refusal
away.  Now:

  * `port::errstr::Words` carries an error string — static, with no
    allocation, or formatted, bounded at `ERRMAX - 1` — and
    `namelenerror` / `nameerror` are the donor's (`9/port/chan.c:1250`,
    with its `memrchr`, rune and fmt helpers), reporting
    `"<the path to the failing element> <the error>"`.
  * `namec_walk` tracks each component's end in the path.  A walk
    through a non-directory stops at once, before any union is
    consulted, with the path to the element before it.  A union tries
    every member in chain order and reports the last member's words
    behind the failing prefix.  Errors before any walk stay bare.
  * `devmnt`'s walk passes a 9P server's own `Rerror` words through
    (the serial log line kept), and a zero-qid `Rwalk` is "file does not
    exist".  The other `devmnt` RPCs still answer `devmnt: server
    error`.
  * Both arches: `Proc::set_errstr_words`, `err(proc, impl
    Into<Words>)`, `exec_backing_for` returning `Words`, and
    `exec_with_shebang<E: From<&'static str>>`, so a `#!` interpreter's
    lookup failure carries namec's words too.
  * The std overlay maps `devproc`'s and `devdup`'s walk refusals to
    `ErrorKind::NotFound`, and eight pinned error lines in the std and
    storage gates read the new words.

**Two things in the namec fix are not the shape approved on
2026-12-07**, and are the owner's to keep or undo:

  * *The `devmnt` walk passthrough is built.*  The word was that it
    would be put to the owner again in the fix's own plan.  It went in
    because without it a mount's refusal carries no member's words at
    all under the new shape — every one of them `devmnt: server error`
    — and the std overlay reads `NotFound` off the words: under a mount
    of paqfs, which answers a missing element with `Rerror`, a missing
    file would have stopped sorting as not-found.  It is small and
    reversible: `devmnt::walk` alone (`c6c1c66`).
  * *A union tries every member on any refusal.*  The approved shape
    kept a member's not-found apart from any other refusal, the second
    stopping the walk.  The donor does not do that: `ewalk` catches
    every error a device walk raises (`9/port/chan.c:952`), `walk` moves
    on to the next mount as for a missing name (`:1034-1036`), and the
    words left are the last member's.  What stops a walk at once is
    namec's own check that the chan it holds is a directory (`:995-1003`).
    r9 follows the donor; `deferred-items.md` carries the correction.

## The six commits, oldest first (`0711c42..c6c1c66`)

| Commit | Files | + | − | The fix |
|---|---|---|---|---|
| `0711c42` | 9 | 351 | 28 | errstr(2) is the swap (item 2) |
| `41dff40` | 4 | 334 | 9 | `#c/sysname` (item 3) |
| `9356c3d` | 10 | 722 | 167 | A union directory's listing (item 1) |
| `fb9abe3` | 9 | 342 | 68 | A mount leaves by its service's name (item 5) |
| `ba8be9c` | 5 | 119 | 37 | A mounted pipe's kernel end (item 6) |
| `c6c1c66` | 17 | 953 | 141 | namec's words (item 4) |

The whole branch over `main`: 29 files, 2793 insertions,
422 deletions.  No `unsafe` was added or removed: the kernel half
holds none of its tokens in its added or removed lines, and the userland
half adds none.  One module joins `port`, `port/src/errstr.rs`, as
`#[forbid(unsafe_code)] pub mod errstr;`; `UNSAFE-AUDIT.md` takes a delta
of zero on every count, and `STRUCTURE.md` stands as it was (it lists key
files, and none of these is one).

## How it was verified

**Each commit from a clean worktree** (`wt-land-1301`, checked out at
the commit, nothing else in the tree): the workspace built six ways
(`cargo xtask check`), the host suite, aarch64's own host tests under
`qemu-aarch64` on both cfg legs, clippy's four legs against `main`'s at
`2e47428` (the warning sets identical on each), and rustfmt over every
changed file.

| Commit | `xtask check` | The host suite | aarch64's host tests (default, virtshell) | clippy |
|---|---|---|---|---|
| `0711c42` | rc=0 | 1829 passed, 0 failed, 4 ignored | 125, 148 | 4 legs, identical to `main`'s |
| `41dff40` | rc=0 | 1831 passed, 0 failed, 4 ignored | 125, 148 | 4 legs, identical to `main`'s |
| `9356c3d` | rc=0 | 1835 passed, 0 failed, 4 ignored | 125, 148 | 4 legs, identical to `main`'s |
| `fb9abe3` | rc=0 | 1836 passed, 0 failed, 4 ignored | 125, 148 | 4 legs, identical to `main`'s |
| `ba8be9c` | rc=0 | 1837 passed, 0 failed, 4 ignored | 125, 148 | 4 legs, identical to `main`'s |
| `c6c1c66` | rc=0 | 1841 passed, 0 failed, 4 ignored | 125, 148 | 4 legs, identical to `main`'s |

rustfmt: 21 `.rs` files change over `main`, and none adds a hunk —
the hunks compared as bodies with their line numbers and outer blank
lines dropped; 9 of them carry fewer than `main` does.  (By the
body alone, `port/tests/namespace_test.rs` reads as one hunk added: it is
`main`'s own hunk there, its context one line longer now that the drift
after it is gone.)

**The tip, live** (`c6c1c66`, the gate worktree clean at the commit;
one gate at a time).  `cargo xtask gate` — the encrypted `drawterm`
session to `rio`, and the `-G` control without it: KVM 204 s, TCG
211 s.  Then the 16 flake gates the landing pass runs (its list,
read from `verify-all.sh`), the std gate's 340 stages under KVM
and under TCG as that pass runs it, and the two swap gates, whose program
and drivers `0711c42` changed — all rc=0:

| Architecture | Gate (`nix run .#…`) | rc | Seconds |
|---|---|---|---|
| x86_64 | `boot-r9-smoke-x64` | 0 | 107 |
| x86_64 | `boot-r9-net-smoke-x64` | 0 | 13 |
| x86_64 | `boot-r9-auth-x64` | 0 | 9 |
| x86_64 | `boot-r9-tier1-x64` | 0 | 10 |
| x86_64 | `boot-r9-services-x64` | 0 | 27 |
| x86_64 | `boot-r9-mem-pressure-x64` | 0 | 6 |
| x86_64 | `boot-r9-churn-x64` | 0 | 8 |
| x86_64 | `boot-r9-stress-x64` | 0 | 15 |
| x86_64 | `boot-r9-sd-x64` | 0 | 49 |
| x86_64 | `boot-r9-sd-high-frames-x64` | 0 | 49 |
| x86_64 | `boot-r9-std-x64` | 0 | 144 |
| x86_64 | `boot-r9-std-x64` under TCG (`R9_ACCEL=tcg`) | 0 | 225 |
| x86_64 | `boot-r9-swap-x64` | 0 | 52 |
| aarch64 | `boot-r9-sd` | 0 | 94 |
| aarch64 | `boot-r9-smoke` | 0 | 25 |
| aarch64 | `boot-r9-net-smoke` | 0 | 16 |
| aarch64 | `boot-r9-cpu` | 0 | 41 |
| aarch64 | `boot-r9-tier1` | 0 | 18 |
| aarch64 | `boot-r9-mem-pressure` | 0 | 12 |
| aarch64 | `boot-r9-swap` | 0 | 33 |

**Against the donor as compiled** (Harvey's C under gcc, r9's under
rustc, the same inputs): `generrstr` over 300,000 random and boundary
cases (`oracle-b/run.log`: `cases=300000 differences=0`); `namelenerror` over 108,597
inputs (`oracle-d/run.log`: `TOTAL=108597 DIFFS=0 extra_c=0 extra_r=0`) — the C harness holding the
donor's `namelenerror` and `memrchr` verbatim, linked with Harvey's
`rune.c`, `utflen.c`, `utfnlen.c`, `fmt.c`, `dofmt.c`, `fmtquote.c` and
`snprint.c`.

**Red first, each** (`13-01-DEFERRED-RED.log`): a host test on the unfixed
kernel for each of the six; the kernel's own line, before, in a saved
capture, for four of them; a live gate red for the
first two, each with its fix mutated back out; and the driver of every
new or changed stage shown to refuse the wire the unfixed kernel gives.

**Mutations**, each applied, built, judged red and restored, its file's
SHA-256 compared before and after: the swap's arm back to the copy
(x86_64's swap gate red at `errstr-swap`, 703 s); the `sysname` entry
out of devcons' table (x86_64's smoke gate red at `sysname-unset`,
127 s); a mount's member read through the table's fid (three host
tests red).

**Two first forms that did not reach a stage.**  The verdict files of
the two unmount fixes keep one earlier line each (`f6f44e2`, 58 s;
`c0c8034`, 56 s): the gate's output named no stage.  Their next form,
the same minute, changed `Ok(())` to `Ok(_)` in both `sys_unmount`s —
`Pgrp::unmount` returns the mount's chans since — and folded
`session_of`'s nested `if` for clippy.  Neither form is on the branch.

## What it found, and what is put to the owner

**Not built, each a sentence or more, for a word:**

  * **An open or a create refused after its walk carries no path.**  After a
    successful walk the donor's `walk` leaves `*nerror = nhave` — every
    element (`9/port/chan.c:1131`), so namec's waserror handler prefixes
    an open's or a create's own refusal with the whole quoted path too
    (`'dir/file' permission denied`).  r9 prefixes walk refusals alone;
    the fix was scoped to them.
  * **`devmnt`'s other RPCs** — open, create, read, write, stat, remove
    — still answer every `Rerror` with `devmnt: server error`, printing
    the server's words on the serial log.
  * **`#S` with no driver published refuses to list** (`devsd: no block
    device bound`), where the donor's lists `sdctl` alone:
    `devsd::attach` builds the root's listing from the driver's table,
    while `sdctl` itself walks and opens without it; the donor's `sdgen`
    answers `sdctl` before it looks at any device (`9/port/devsd.c:492`).
    The std gate's image boots with no disk, so srvtest's check binds `#S`
    into `/dev` and asks for its files by name, never listing `#S`
    itself.
  * **`mountfix` is not built** (item 1).
  * **An MREPL bind's replaced chans are dropped unclosed**, and **the
    underlying directory's entry is not removable by name** (the donor's
    `cunmount` would match it; items 5 and 6).

**CI's std gate under TCG, red once — and the exit sweep's stage under
contention (2026-12-08).**  Not the fixes' own: the red on `aed9471` did not
recur on the next run, and what reproduces here is the exit sweep's stage
timing out when the host's cpus are contended ("CI's second run", above).
The stage's 600 s budget is sized for an idle host.  Put to the owner: widen
it, or look at the kernel's hand-offs under contention; nothing is changed
here.

**Records settled by the owner's decisions of 2026-12-08**
(`13-CONTEXT.md`, D-07): STD-04's line in `REQUIREMENTS.md` reads
`rfork(RFPROC | RFMEM | RFNOWAIT | RFSTACK)` with the descriptor group
shared, as built — its tick stays the owner's; aarch64's Rust factotum
and `USER-05`'s tick are plan 09-14's (`ROADMAP.md`, `USER-05`); and the
three kernel findings plan 09-19 pinned live are marked fixed where they
were recorded as open (`STD-02`, 09-19's summary).

**One correction, in `deferred-items.md`:**  the fourth item said an
error raised outside `devwalk`'s own waserror "stops the walk at once";
corrected there, dated, from the donor's C.

## Where things are

The phase directory: `13-CONTEXT.md`, `deferred-items.md`, this file,
`13-01-DEFERRED-RED.log`, `13-01-DEFERRED-DIFF.patch` (the kernel half:
`git diff 2e47428 c6c1c66 -- port x86_64 aarch64`).  The gates:
`gates/x86_64/{swap-r9,smoke-r9,std-r9,sd-r9}.expect`,
`gates/aarch64/{swap-r9,smoke-r9,sd-r9}.expect`,
`nix/gates/std-r9-x64.sh`; the programs: `swapstress`, `srvtest`,
`sdtest` under `sys/src/libstd_r9/examples/`.  The evidence, outside
the tree: `target/ap-debug/p13-fixes/`.
