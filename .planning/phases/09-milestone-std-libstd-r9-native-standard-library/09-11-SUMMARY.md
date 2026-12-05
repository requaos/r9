# Plan 09-11 — `std::process`, `std::env` and pipes over a fork and an exec: summary

**Status (2026-12-05): EXECUTED at the owner's word ("Fix the race in
devcons::tests::swap_reports_the_memory_counters and push, then begin
09-11"), in two halves — and both LANDED the same day, at the owner's word
on them ("I approve the kernel change … I approve the push of all
committed work").**

- **The std half is on `main`**: `2218ff2` the RED (the example and its
  manifest entry), `c4f3834` the backend, `88ff58e` the leg, `c4ccc9a` the
  overlay's README, HowItWorks and UNSAFE-AUDIT.  RED kept
  (`09-11-RED.log`), GREEN under KVM and under TCG on the committed
  sources: the std gate's 137 stages, `cargo xtask test` 1,585 passed, 0
  failed, 4 ignored, the backend alone and the tip each from a clean
  worktree.
- **The kernel half is on `main` too**: the branch's own three commits —
  `a277368` the kernel (`x86_64/src/exec.rs`, `aarch64/src/exec.rs`: five
  statements moved), `1e786c4` the leg (proctest's `kill-at-once`),
  `d99f628` the docs — with `main`'s records commit (`fc31c42`) replayed
  below them, so they keep the hashes these records named when they were
  a diff (`09-11-EXEC-NOTE-DIFF.patch` is kept).  Its RED is kept
  (`09-11-KERNEL-RED.log`: on the kernel before it, the check fails in
  three boots of three) and its GREEN was taken on the branch.
- **What the owner asked of two decisions is in the leg since `388d7df`**:
  two checks more, sixteen in all — a child born with descriptors 0, 1
  and 2 alone spawns and awaits a child of its own; a status's message
  reaches a file — and a stage that has rc send a program's stdout to a
  file.

**STD-05 is ticked** (2026-12-05): `std::process`, `std::env`, `std::io`'s
pipes and stdio work on x86_64, and the kill's window is closed.  aarch64
is plan 09-14's.

## What was built

Four dispatch edits (twenty-four) select r9's backends: `sys/process/mod.rs`
→ `process/r9.rs` (with `waitmsg.rs`), `sys/pipe/mod.rs` → `pipe/r9.rs`,
and `sys/env/mod.rs` (two: `mod common` compiled for r9 too, and the arm)
→ `env/r9.rs`.  Each holds no `unsafe` (`#![forbid(unsafe_code)]`).

- **A child is a fork and an exec.**  `spawn` builds in the parent what
  the child will use — the program's name, argv as the kernel reads it (a
  NULL-terminated array of pointers to NUL-terminated strings), the
  directory, the variables to remove and to set, the streams' descriptors
  — and a waiter thread forks it under
  `RFPROC|RFFDG|RFNAMEG|RFENVG|RFNOTEG|RFREND` (`rt::fork_child`).
  Between the fork and the exec the child touches no lock and no heap: it
  dup's each stream onto 0, 1 or 2, closes every other descriptor,
  `chdir`s, removes and creates its variables, and execs.  A failure at
  any step writes one byte naming it and the kernel's `errstr` to the
  status pipe, and ends the child.
- **Whether the exec took: a pipe.**  One end is opened again through the
  dup device with OCEXEC — `open("#d/N", OWRITE|OCEXEC)` — and the
  kernel's close-on-exec sweep closes it (`x86_64/src/exec.rs`:
  `close_on_exec_fds`).  End of file is an exec that took; a byte names a
  step that failed, and the spawn answers with the kernel's words (the
  exec's as the `io::Error` of its `errstr`, so a program that is not
  there is `NotFound`).  It is the donor's protocol: libthread's
  `procexec` opens its status pipe's write end `OWRITE|OCEXEC` and reads
  it for the same two answers, and the kernel's comment on the sweep
  names it.
- **Who waits: a thread of its own.**  `await(2)` hands a record to the
  process that forked, and every `std::thread` is a process (plan 09-08),
  so a `Child` could be waited only from the thread that spawned it.
  Each child is forked by a waiter thread made for it: the waiter reads
  the exec's status, awaits its one child, and puts the status in a slot
  the `Child` shares (`Arc<Slot>`: a `Mutex<State>` and a `Condvar`).
  `try_wait` is exact — the slot says whether the record is in — and a
  `Child` dropped unwrapped leaves no record for nobody, since the waiter
  takes it all the same (the kernel's table slot goes back only when the
  parent has the record).
- **A status is the exit message** (D-06): empty is the code 0, a decimal
  is the code, anything else is a message that is no code.  The record is
  `{pid} 0 0 0 {msg}`, the message %q-quoted when it is empty or holds a
  byte at or below a space or a quote (`x86_64/src/syscall.rs`:
  `quote_status`); `waitmsg.rs` takes the quoting off and refuses a text
  the kernel did not write.  `ExitStatus { code: Option<i32>, message:
  Option<&'static str> }` is `Copy` as the public one derives, so a
  message that is no code is kept once and by address; its `Display` is
  `exit status: N`, `exit message: <text>` or `exit status: unknown`.
- **`Child::kill`** writes the note `kill` to `/proc/<pid>/note`
  (`port/src/devproc.rs`: `write` → `post_note`).  A note is delivered
  when the child next returns to ring 3, so a sleeping child wakes for it
  and ends with `kill` as its exit message.  A child gone by itself —
  its record taken — answers `Ok(())`, as the unix backend answers a
  child already waited for, and so does the kernel's `devproc: no such
  process` (a child dying, its record not read yet; or one whose slot is
  gone).
- **`Command::output()`** drains two pipes with two threads, as the unix
  backend's does, and waits.
- **`std::env` is `/env`**: a variable is a file in the environment device
  (`#e`), read whole — a NUL inside it a space, as the donor's `getenv`
  reads a list — and written by a `create`, which opens an existing name
  emptied; the fork's `RFENVG` gives the child a group of its own, so a
  child never alters its parent's environment.  `set_var` and
  `remove_var` are `unsafe fn` in `std::env` since edition 2024; their
  backend halves are declared in the floor (`pal/r9/mod.rs`: `setenv`,
  `unsetenv`) with bodies that hold no unsafe operation.  The lock is
  std's (a `RwLock`), held for the read across the fork, as the unix
  backend holds its own.
- **`io::pipe()` is `pipe(2)`**: two ends, each a descriptor closed when
  dropped; `try_clone` is a `dup`.
- **`current_exe()` is `argv[0]`** as the exec spelled it (`sys::args`),
  where the plan had `/proc/<pid>/args`: that file joins the arguments
  with spaces at the read (`port/src/devproc.rs`: `args_text`), so an
  argument with a space in it would not come back as it went in.
- **A thread's stack is attached `SG_CEXEC`** (`rt.rs`): a fork copies
  every attached segment of its process, and the exec'ing child releases
  what the parent's threads had — 09-05's division — instead of carrying
  its parent's stacks for its life.

The floor's gain: `raw.rs` `exec` (the unsafe fn: its argv is the
caller's to vouch for — a `# Safety` section) and `pipe`; `rt.rs` `Exec`
(the image with its argv built before the fork and kept alive for the
call) and `fork_child` (the child's return from `rfork` goes into a
closure that never returns); `mod.rs` `setenv` and `unsetenv`.  No new
floor: the overlay is 66 unsafe blocks, 28 unsafe fns, 5 unsafe impls
(`UNSAFE-AUDIT.md`).

### The kernel half: the exec's note reset before its close-on-exec sweep

`exec_replace` on both architectures closes the close-on-exec
descriptors, frees the old image, and only then resets the note machinery
(`notify_handler = None`, `note_queue.clear()` — the donor's `sysexec`
clears the queue too: 9/port and 9k both set `nnote = 0`).  A note that
arrives between the sweep and the reset is dropped with the old image's.

The kernel half moves the five statements to right before the sweep —
after everything that can still fail with the old image intact, so an
error above still leaves a process its notes and its handler — and
nothing else.  The sweep keeps its place before the segment frees (a
device close can block in an RPC that needs the address space live, as
aarch64's comment on it says).  No `unsafe` added or moved.

With it `spawn`'s end of file means what the unix backend's does: the
exec is committed, and a kill posted on that news is delivered to the new
image.  `process/r9.rs`'s "A kill" says so, and `proctest`'s fourteenth
check, `kill-at-once`, posts twenty kills at once, each of which must be
the child's end.

## Landed at the owner's word, and what the owner asked (2026-12-05)

The owner's word: "I approve the kernel change. I think requiring
`Display` to see a status message, as long as the value can be piped to a
file for logging if invoked with the stdio/stderr piped to a file
captures the status's message. if a child only keeping descriptors 0, 1
and 2 works functionally and does not prevent a child from creating its
own child fork/exec. NUL interpretation as a space char in env vars seems
reasonable. I approve the push of all committed work. I approved the
plan 09-10 kernel diff as well."

- **The kernel half landed** (decision 5): `main` was replayed onto the
  branch, so `a277368`, `1e786c4` and `d99f628` stand on `main` as they
  stood on it.
- **Decisions 1 and 2 were accepted with a condition each, and each
  condition holds** — a check in the leg since `388d7df`:
  - *A status's message can be piped to a file.*  A program that prints
    its child's status, spawned with each stream a file of its own
    (`Stdio::from(File)`), leaves its line in each file — `status: exit
    status: 7`, and for a killed child `status: exit message: kill`: a
    message that is no code reaches a file as a code does.  From the
    shell the same: the program run as
    `proctest --child of quick 7 > /tmp/proctest-rc-status`, and the file
    holds the line (a stage).
  - *A child keeping descriptors 0, 1 and 2 can create a child of its
    own.*  A std child — born with 0, 1 and 2 alone — spawns, awaits and
    reports a child of its own: the line its child wrote comes up through
    it, and the code two forks down is its own (the child mode
    `of <mode> …`).
- **Decisions 3 and 4 stand as built**: a NUL inside an environment
  value reads as a space; what a failed spawn is.
- **Plan 09-10's kernel half landed with it**, at the same word —
  `09-10-SUMMARY.md`.
- **The tree with both halves on it, verified before the push**:
  `cargo xtask check`, `clippy` and `test` (1,598 passed, 0 failed, 4
  ignored — the thirteen of `#c/bintime`'s writes among them); the std
  gate's 146 stages under KVM (the kill 0 ms, the longest of twenty at
  once 1 ms) and under TCG (3 ms and 4 ms) — timetest's eleven checks and
  proctest's sixteen in one boot; x86_64's smoke gate and its swap gate
  under KVM; aarch64's smoke gate under TCG.  The two commits the landing
  cut by hand — `60dce53`, plan 09-10's kernel cherry-picked, and `fb67103`, its
  leg with the gate's driver merged by hand — were each built alone from
  a clean worktree: `cargo xtask check` clean, and the std gate's 139 and
  141 stages under KVM.

## The design, and why

**The parent builds, the child only arranges.**  A fork of a program with
threads copies locks held by threads that are not in the child; so the
child between the fork and the exec makes raw syscalls on memory the
parent prepared, and nothing else — the unix backend's discipline,
sharper here because the fork copies the address space page for page.

**A waiter thread per child, not a registry.**  The plan's risk had a
queue in user space keyed by pid, drained by whoever waits, because
`await` hands over any child's record.  Reading the kernel settled it:
the record goes to the process that forked (`post_wait_record`, by the
`ParentRef` the rfork recorded), so no queue in the parent's memory could
ever see another thread's child's record.  A thread per child is what
makes a `Child` waitable from any thread, and it costs one thread's spawn
— 0.29 ms under KVM (finding 2).

**The exec's answer through a close-on-exec pipe, not `/proc`.**  The
sweep is the kernel's own word that the exec is under way; it needs no
polling; and it is what the donor's userland already stands on.

**What the end of file means, said exactly.**  The sweep is early in the
kernel's exec, and what follows it cannot fail but by killing the child,
whose status then says so.  A `spawn` that answers `Ok` has a child that
took the sweep and may still die of its exec's seeding — as a unix child
may after its point of no return.  On the kernel of `main` it also leaves
the kill's window open (finding 1).

**The child keeps 0, 1 and 2 and nothing else.**  Plan 9's fork and exec
hand a child every descriptor its parent has, and one pipe's end living
on in a sibling would hold that pipe open for ever — `no-sibling-pipe-leak`
(decision 2).

## The RED, kept

`09-11-RED.log` — the example on the overlay as it stood at `16403c9`:
`std::process`, `std::pipe` and `std::env` have no r9 arm, so the first
check ends at its first question — `current_exe: operation not supported
on this platform` — and thirteen checks never ran.  Behind that refusal:
`Command::spawn` is the `unsupported` backend's, `io::pipe()` answers the
refusal, `env::set_var` panics over the backend's refusal.

`09-11-KERNEL-RED.log` — the kernel half's: the branch's program (fourteen
checks) on the kernel of `main`, three boots of KVM.  The five checks
before it pass and `kill-at-once` fails each time — `a kill posted at
once was not the child's end: exit status: 0 … after 3.05 s`.

## Verification

| What | How it stood |
|---|---|
| The RED | `09-11-RED.log`: one clean refusal, thirteen checks never ran |
| The std gate, KVM | 137 stages, `ALL STAGES PASS`, twice on the working tree and once from a clean worktree at the tip; the kill 0 ms to the child's exit each time |
| The std gate, TCG | 137 stages, `ALL STAGES PASS`, twice; the kill 2 ms and 3 ms |
| `cargo xtask test` | 1,585 passed, 0 failed, 4 ignored (1,578 and the seven of `process_waitmsg`); the overlay's lints clean |
| `cargo xtask clippy` | clean; no finding in a file this plan touched |
| rustfmt (in the devshell, the repository's `rustfmt.toml`) | clean on every file the plan wrote — 23 hunks of drift formatted away, the tool proven by them; `xtask/src/std_overlay.rs` keeps its seven pre-existing hunks, one of this plan's formatted away |
| The std's build | no warning of the overlay's own |
| The backend alone (`c4f3834`), a clean worktree | `cargo xtask test` 1,585 passed, 0 failed, 4 ignored; `cargo xtask clippy` clean; the std builds |
| The kernel half, on the branch | `cargo xtask check` and `clippy` clean over every configuration; `cargo xtask test` 1,585 passed, 0 failed, 4 ignored; the std gate's 139 stages under KVM (the longest of twenty kills at once 1 ms) and under TCG (4 ms); aarch64's smoke gate under TCG |

The leg's twenty-two stages: the banner, each check's `ok` line, the line
a child wrote on the console it inherits, the kernel's two lines for the
kill — `note: pid N has no notify handler` (the pid read from it) and
`process N exited: "kill"` (the pid checked in it) — the time the program
measured from the kill to the wait (judged under 1,500 ms), the two failed
spawns in the kernel's words, the PASS line and the prompt.  The
whole-capture pass counts the thirteen `ok` lines and refuses a `FAIL`.
The leg runs after the exit sweep, on a table whose slots the sweep has
just used again.

## Findings for the kernel

Measured in the course of the plan, none of it corruption observed; the
first is what the kernel half closes, the other two are the owner's to
weigh.

1. **A kill posted at once after a spawn is dropped by the exec** —
   observed, 23 of 40.  *The mechanism:* `exec_replace` closes the
   close-on-exec descriptors, and the waiter's end of file on the status
   pipe — which ends `spawn` — is that sweep; the exec then frees the old
   image (`free_user_mappings`, `alloc_space`, the released handles) and
   only then clears `note_queue`.  A `kill` the parent posts when
   `spawn` answers lands between the two and is dropped with the old
   image's notes; the child runs on and exits as if nothing came.  The
   donor's `sysexec` has the same order (`fdclose` of the CEXEC files,
   then `up->nnote = 0`), so the kernel is as its donor is; what is new is
   a userland that kills on the sweep's news.  *How it was shown:* a
   scratch kernel with a line at the reset — `20 of 30` kills posted at
   once were lost in one boot, and each lost round had its line, `drops 1
   queued note(s), the first "kill"`; `3 of 10` in the boot before.  None
   posted 200 µs or later was lost (10 each at 200 µs, 2 ms and 50 ms),
   and none posted after the child said it was asleep (10 of 10 ended
   with `kill`, each within 1 ms).  On the scratch kernel with the reset
   moved above the sweep: `30 of 30` at once, `10 of 10` at 200 µs, `10 of
   10` after the line, no dropped note.  *The fix is the kernel half,
   landed:* five statements moved, on both architectures; its leg is
   `kill-at-once`, red on the kernel before it in three boots of three.
2. **A spawn costs the fork's eager copy** — measured, KVM, `-smp 2`, the
   medians of 50 or 200 spawns of a child that exits at once (`quick 0`):

   | the parent's heap, touched | a child's `spawn()` | `spawn()` and `wait()` | a thread's spawn |
   |---|---|---|---|
   | 0 MiB | 7.3–7.9 ms | 8.4–9.1 ms | 0.29 ms |
   | 4 MiB | 10.7 ms | 12.4 ms | |
   | 16 MiB | 21.5 ms | 25.2 ms | |
   | 64 MiB | 70.1 ms | 79.7 ms | 26.4 ms |

   About 3.8 µs a page for a child (its fork's copy and its exec's free)
   and 1.6 µs a page for a thread's `RFMEM` fork; the waiter thread is
   0.3 ms of a spawn and no more, and sixteen parked threads change a
   spawn's cost by 3 % (7.6 ms against 7.4).  The 7 ms at no ballast is
   the parent's own pages — a std program's image, heap and stacks.  Not
   located further from user space: which of the fork's copy, the exec's
   free and the seeding holds the per-page cost is the kernel's to
   measure.  (The unix backends pay a page-table copy instead: a `fork`
   that shares by count and an `exec` that drops a count.)  A child
   forked under `RFMEM`, as a thread is, would halve the per-page cost by
   the thread's number; whether the kernel's exec frees a shared page
   right is not built and not measured.
3. **A console line per exec of a std child.**  `exec: releasing 2
   attached segment(s), keeping 0` (`x86_64/src/exec.rs`, 09-05b's line)
   stands on the console at every spawn by a std program, since every
   thread's stack is an attached segment now released at the exec: 10
   lines in the leg's run (one per child that exec'd).  The kernel's to
   keep or quiet.

Facts read beside them, none a defect: `devproc`'s walk checks no pid (a
`/proc/<pid>/note` opens for any number, and the write says `devproc: no
such process`), which the kill's answer for a gone child stands on; a
process dying is `Moribund` from its exit tail until its record is read,
and `push_note` refuses it with the same words; a std process has no note
handler until the sync backend's first timed park (09-09), so a killed
one is ended by the kernel's default and the console says so; `rc`'s
`echo kill > /proc/N/note` carries its newline, and the child's exit
message is `kill\n` (a probe's artefact, kept out of the leg).

## Decisions for the owner

Each is a choice the plan made and the owner may reverse.

1. **A status's message is read through `Display` alone.**  `ExitStatus`'s
   `message()` is the backend's own (`pub(crate)`): the plan's line names
   it, but a public accessor is a new `std::os::r9` module with an
   `ExitStatusExt` trait — a new public surface, as the floors are.
2. **A child keeps 0, 1 and 2 and nothing else.**  Every other descriptor
   the parent had is closed before the exec (the descriptor table holds
   32).  Plan 9's fork and exec hand a child everything; `std`'s own
   programs assume a pipe's end does not outlive its `Child`.
3. **`getenv`'s rule for a NUL inside a value**: a space, as the donor's
   `getenv` reads a Plan 9 list; a value set with a NUL inside is
   refused (`InvalidInput`), and so is a name with a slash or a NUL, or
   an empty one.
4. **What a failed spawn is.**  An exec that fails before its image is
   freed — the kernel's `-1`, among them a program that is not there —
   is a spawn error, in the kernel's words.  One that fails after is the
   child's death, and `spawn` has answered `Ok`: the child's status says
   what killed it, as a unix child's does past the point of no return.
5. **The kernel half's word**: given 2026-12-05 — landed (above).

**The owner's answers (2026-12-05)**: 1 and 2 accepted with a condition
each, both conditions checked in the leg; 3 accepted ("seems
reasonable"); 4 not spoken to, and it stands as built; 5 given.

## Limits, recorded

- **A kill posted at once after the spawn** ends the child since the
  kernel half landed: twenty of twenty in the leg, the longest 1 ms under
  KVM and 4 ms under TCG.
- **A child may catch the note `kill`** and live, as any Plan 9 program
  may; nothing of r9's makes a child proof against it.
- **No `std::os::fd` on r9 yet** (09-07's limit stands): a pipe's ends
  are `Pipe` and a child's streams are `ChildStdin`, `ChildStdout` and
  `ChildStderr` over it; `Stdio::from` takes a `File`, a pipe's end,
  `io::Stdout` and `io::Stderr`, and no `OwnedFd`.
- **A spawn's cost** is finding 2's.
- **`current_exe()` is `argv[0]`**, as the caller of `exec` spelled it —
  relative or short — not a resolved name.
- **aarch64**: the std is plan 09-14's; the kernel half's aarch64 side is
  by reading, the workspace's checks and its smoke gate, with no std
  program on it yet.

## What differs from the plan

- **The wait is a waiter thread per child**, not the plan's risk's queue
  in user space keyed by pid (the design, above).
- **`current_exe()` is `argv[0]`**, not `/proc/<pid>/args` (above).
- **`try_wait` reads the slot**, not `/proc/<pid>/status`.
- **`Child::kill` answers a child that is gone as done** — after the
  wait, and by itself — where the plan's line said only "kill by a note
  to `/proc/<pid>/note`".
- **The leg's kill check changed after the RED**: its sleeper says
  `asleep` on its stderr before it sleeps, and the kill is posted once
  that line is read — the RED's check killed at once, which finding 1
  drops more often than not.  The check also gained a child that went by
  itself.
- **`ExitStatus::message()` is the backend's own** (decision 1).

## Found beside the plan

- **The overlay's README said nineteen dispatch edits where the builder
  carried twenty**: plan 09-10's one was never counted there.  Twenty-four
  now, in the README, HowItWorks and the builder.
- **The two floor functions had no `# Safety` section at first.**  The
  audit's scanner (`xtask::overlay_lints`) found them before any gate
  ran — `cargo xtask test` would have refused the tree; the guest cannot
  see a comment.
- **Tools** (scratch, `target/ap-debug/p9-11/`): `kill-probe.expect` (a
  note posted to a sleeping program from `rc`, `ps` before and after),
  `window-probe.expect` (a list of commands typed at the prompt, each
  answer's summary line printed — the kill window and the spawn's cost
  were measured through it), `run-guest.sh` (a scratch boot over one
  checkout's image and one kernel), `kverify.sh` (the kernel half's
  checks in its own worktree).

## Open

- Findings 2 and 3: what a spawn costs, and the console line per exec.
- **The push is made** at the owner's word ("I approve the push of all
  committed work"), in the push these records ride in: `main`, with both
  kernel halves on it, and the two branches.  CI is read after it.
- aarch64: the std is plan 09-14's; the kernel half's aarch64 side stands
  on the workspace's checks and aarch64's smoke gate, with no std program
  on it yet.
- Next: plan 09-12 (`std::net`).
