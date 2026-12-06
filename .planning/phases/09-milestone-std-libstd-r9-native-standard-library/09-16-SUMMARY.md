# Plan 09-16 — `RFSTACK`: a thread runs on the stack pages of the thread that spawned it: summary

**Status (2026-12-06).**  The std gap plan 09-12's records left to the
owner is closed, in four commits on the branch `plan-09-16-rfstack` over
`b327747` — `82d8a08` the kernel half, `ec706d4` the leg, `d700082` the std
half, `569d43f` the documents — and **none of them is on `main`**: the kernel
change is `port`'s rule, shown as one diff for the owner's word
(`09-16-RFSTACK-DIFF.patch`, 1,594 lines, the kernel commit's eleven files
alone; it applies to `main`'s tree and to the tree with plan 09-17).  The leg
and the std half use the flag, so they wait on the branch with it.  The tip
was verified from a clean worktree.  The owner's word that asked for it
(2026-12-05): "The std gap needs to be closed in the kernel."

**Landed on `main` 2026-12-06 at the owner's word** ("land `RFSTACK`"): `56b036a` the kernel half, `100c9f5` the leg, `331b5d3` the std half and `2e68179` the documents — `main` had been
published past the branch's base, so the branch went onto `main`, each commit's patch kept (the
kernel half's and the std half's by patch-id) and the two conflicts with plan 09-17 resolved inside
the commits that carried them — the leg's driver with both plans' counts (eight COUNTS, thrtest's
twenty, the summary line with both additions) and the audit's rows with both plans' cells, its totals
the scanner's on the merged tree (72 unsafe blocks, 28 fns, 6 impls, 1 extern block).  Every commit
built for both architectures from a clean worktree (16 builds); the tip verified there — the host suite
1,608 passed, the std gate's 203 stages under KVM and TCG, thrtest's twenty checks in each, the quick gate
under KVM, aarch64's host tests 109/125.

## What was built

- **The kernel half (`82d8a08`).**  `RFSTACK` (1 << 19, r9's own, after
  `RFNOLEGACY`) is taken with `RFPROC|RFMEM` and brings a second argument off
  the wire: the stack pointer the child starts on (non-zero, under USTACKTOP,
  16 bytes aligned).  Under it the fork's walk shares every Stack-kind page of
  the parent with the child — on x86_64 the Tos page excepted, since the
  thread-local pointer there must be the thread's own — and the attached
  segment the parent is running on is made shared-class first, in both lists,
  so every later fork shares it.  Stack pages the pager holds are brought in
  before the walk; a page shared this way is never paged out while either
  holds it (both pager tiers skip the Stack pages of a process whose stack is
  shared).  A failed fork undoes the parent's residue.  x86_64's exec seeds
  its argument block one page lower, under the Tos page: a thread now starts
  at the top of its stack segment, and the spawner's seed — argc and argv,
  which a family member may read — must not be in a page a fork shares.
  aarch64 has a Tos segment of its own and needs no such change.
  `rfork.h` carries the flag (xtask's generator and its pins;
  `port/tests/rfork_test.rs`: fourteen flags, the seen mask `0xc7c7f`).
- **The leg (`ec706d4`).**  `thrtest`'s four scope checks, each a
  `thread::scope` lending an `AtomicU32` that stands on a frame:
  `scope-write` (the scoped thread stores 1 to 10 into the main thread's
  frame, the main thread reads its last write after the scope), `scope-read`
  (the other way), `scope-thread` (`scope-write` on a spawned thread's own
  frame, whose stack is an attached segment) and `scope-nested` (a grandchild
  writes the main thread's frame, two forks away).  The std gate takes the
  four stages and counts twenty `ok` lines.
- **The std half (`d700082`).**  `raw::rfork_stack` is the naked trap a
  thread's fork stands on: the flag and the stack pointer on the stack after
  the return address, where the kernel reads its arguments, the number in
  `rbp` as the wrappers below it load it; the entry and the packet travel in
  `r12` and `r13`, which the kernel hands the child as they stood at the call.
  The parent gets the child's pid and returns once; the child does not return
  — with its stack pointer already the one it was given, it calls the entry
  with the packet.  `rt::spawn` calls it with
  `RFPROC|RFMEM|RFNOWAIT|RFSTACK` and the top of the stack segment attached for
  the thread.  The naked trampoline `r9_thread_start` is gone, and
  `thread_entry` takes the packet as `*mut c_void`.
- **The documents (`569d43f`).**  UNSAFE-AUDIT's two floor rows that moved
  and its delta, HowItWorks's RFORK line and Threads bullet, the overlay's
  README.

### The plan's must-haves, each to where it stands

- *A scoped thread's borrow holds* — thrtest's four checks pass; the red on
  the std before the plan is kept below.
- *`RFSTACK` and its second argument* — in both kernels, host-pinned on both
  (x86_64: the stack pages shared and the Tos page not, the running segment
  shared, a failed fork undone, the pager never taking a shared stack page,
  the exec's seed under the Tos page; aarch64: the running segment made shared
  and a failed fork undone, on both cfg legs).
- *Never paged out under one holder* — both pager tiers skip those pages;
  pinned on x86_64.
- *The kernel change lands at the owner's word* — it landed 2026-12-06, with the leg and the std
  half (`56b036a`, `100c9f5`, `331b5d3`, `2e68179`).

## The RED, kept

`09-16-RED.log`: on the tree with the kernel half and the std as it was
(`ec706d4`), the std gate under KVM runs the nine checks before the scope's
pass and the first scope check ends the program — `scope-write: the scoped
thread's last write left 0 in the main thread's frame, want 10` — and the
driver waits for its TIMEOUT at the stage `thr-scope-write` (71 stages).  The
same from the clean worktree in the tip's verification
(`p9-16/verify-RED-std-gate.log`, 2026-12-05: rc 1 at 712 s).  With the std half, thrtest passes 20 checks.

## Findings

- **The gap itself (observed, deterministic).**  A `thread::scope`'s thread
  borrowed a copy of the spawner's frame: the fork copies the stack the thread
  was spawned from while it shares the heap and the statics.  Plan 09-12 saw
  it first as a barrier that was two; here as an `AtomicU32` that stayed 0.
  Fixed on the branch.
- **Found while verifying — in the branch's own tests, before the tip was
  cut.**  Two faults my filtered host runs had missed and the full
  `cargo xtask test` found: `rfork_flags_do_not_overlap` expected `0x87c7f`
  where the right mask is `0xc7c7f` (RFSTACK is bit 19, which the old
  expectation did not leave room for), and
  `exec_replace_seeds_argv_order_verbatim` asserted the seed in the top page
  the plan had moved it out of — rewritten over the kernel's `read_user` seam
  with a local `word(proc, va)`.  Both are in `82d8a08`.

## Verification

From one clean worktree, in order (`p9-16/verify.sh`, 2026-12-05/06):

| Step | Result |
|---|---|
| The RED at `ec706d4` (the std gate) | rc 1 at 712 s; 71 stages; `TIMEOUT at stage: thr-scope-write` |
| `cargo xtask check`, `clippy` ×3 (x86_64, aarch64 virtshell, q35cpu), `build` aarch64 | rc 0 each |
| `cargo xtask test` | 1,602 passed, 0 failed, 4 ignored (main: 1,598) |
| aarch64's host tests, both cfg legs, no filter | default 109 passed; virtshell 125 passed |
| The std gate, KVM ×2 and TCG ×1 | 178 stages each, `ALL STAGES PASS`, thrtest 20 checks |
| The 18 gates | rc 0 each |

Clippy's warnings as sets of (message, path) were identical to main's on the
three legs (100, 132, 116) and the kernel built at 0 warnings; rustfmt added
no drift line (`x86_64/src/syscall.rs` 19 hunks down to 18).

One gate of that batch, the std gate, was killed by a cleanup meant for
another worktree's — the same driver's name in a process pattern — and passed
alone after it (174 stages in that run; the three above are the clean tree's).

## Decisions taken (each reversible)

- **The flag and its number.**  `RFSTACK` is r9's own, `1 << 19`, after
  `RFNOLEGACY`; it is taken with `RFPROC|RFMEM` and means nothing alone.
- **The second argument is the stack pointer.**  Not a stack segment: the std
  attaches the thread's stack and knows its top; the kernel only starts the
  child there.
- **The Tos page is the thread's own.**  It carries the thread-local pointer;
  on x86_64 it is a Stack-kind page at the top of the stack segment, so it is
  excepted by address.
- **The running segment is made shared-class**, so the share survives later
  forks of the family and the lazily shared segment's page map is the one
  every holder maps.
- **The wire form.**  The number in `rbp` and the arguments on the stack, as
  every trap; the entry and the packet in `r12` and `r13` across the trap —
  callee-saved, so the kernel returns them as they stood.
- **x86_64's exec seed moves one page lower.**  aarch64's does not.

## Limits, recorded

- aarch64 carries the kernel half, host-tested; its std leg is plan 09-14's.
- The branch stands on `b327747`.  When it lands it will be carried over plan
  09-17's commits: the driver's counts (thrtest's twenty and alloctest's
  twelve in one capture) and the three documents both plans touched are
  reconciled there, and the landing is verified again.
- What the share is: the child starts at the top of the segment attached for
  it and grows down inside it to its own guard; the pages it shares with its
  spawner are the spawner's, below where the child starts, and it never runs
  on them unless it leaves its own segment.

## What differs from the plan

The plan was written after the work, as its record: the four commits are the
plan.  Nothing was dropped and nothing was added beyond the two test repairs.

## Found beside the plan

- **The first wrapper put the syscall's number in `rax`**, and the guest
  answered `syscall 524400 unimplemented` — 0x80070, the flag, in `rbp`: on
  r9 the number travels in `rbp` and the arguments on the stack after the
  return address.  The corrected wrapper is the one in the commit.
- **A cleanup by process pattern killed another worktree's gate**: the std
  gate of the verification batch, by a `pgrep -f` pattern that named this
  plan's driver and matched that one.  Patterns name the worktree now, and
  PIDs are read before a kill.
- **A filtered host run is not the suite.**  Two test faults stood until the
  unfiltered `cargo xtask test` ran; it is the gate, and a plan's summary
  says "host tests green" only after it.
- **New code brought rustfmt drift** in six places; each was laid out by the
  tool's own output.

## Open

- **Landed 2026-12-06 at the owner's word** — the four commits on `main` as `56b036a`, `100c9f5`, `331b5d3` and
  `2e68179`; `git rebase plan-09-16-rfstack main` would have rewritten a published `main`, so the
  branch went onto it instead (the paragraph at the top).
- aarch64's std leg (plan 09-14).
- Nothing of the plan is on `main`; nothing is pushed.
