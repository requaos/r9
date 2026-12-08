# Plan 09-08 — std::thread and thread-local storage over rfork and the Tos page: summary

**Status (2026-12-04): EXECUTED and committed on `main`, not pushed —
`6613064` a hollow assertion of 09-07's `fstest` made to hold, `172c196` the
backend with the kernel's two host tests, `37396b9` the leg.**  RED kept
(`09-08-RED.log`: the backend `unsupported`), GREEN under KVM and under
TCG on the committed sources: the std gate's 84 stages twice through the
flake, the smoke gate's 38, `cargo xtask test` 1,565 passed, 0 failed, 4
ignored.  STD-04 carries a Progress note, not a tick: it names `std::sync`
too, which is plan 09-09, and the tick is the owner's.  One kernel finding
is recorded with a reproduction and not fixed (below).

## What was built

A thread is a process.  `std::thread::spawn` makes one by
`rfork(RFPROC|RFMEM|RFNOWAIT)` — a new process, the data segment and bss
shared by physical page (the heap, and every static), and no wait record to
the parent, so `await(2)` never sees a thread.  The descriptor group is
shared: a descriptor is the family's.

- **The stack** (`pal/r9/rt.rs`, `spawn`): a `memory` segment the kernel
  places — the first hole below USTOP, the top of the heap's room — with a
  read-only page attached below it, the guard.  The fork copies both for
  the child, and the spawner lets its own copies go at once; the kernel
  frees the child's at its exit.  A thread asked for less than 16 KiB gets
  that; none gets a stack whose top is not page-aligned.
- **The first instructions** (`rt.rs`, `r9_thread_start`): the child
  returns from the `rfork` on a copy of the spawner's stack, inside
  `spawn`; a naked function switches it to its own stack and calls the
  entry with the packet in a register.  No slot is published and no lock
  is taken: the packet is the child's copy of what the spawner made, and
  the kernel's hole search is each process's own.
- **The join** (`rt.rs`, `Packet`): one packet on the shared heap — the
  thread's start-up box and a state word.  The joiner claims it
  (`WAITING`) and parks on the kernel's `rendezvous(2)`; the thread's last
  step says it is done (`DONE`) and rendezvouses if someone is waiting.
  The kernel's rendezvous is symmetric, so whichever comes second wakes
  the first.  A handle dropped without a join marks the packet
  `DETACHED`, and whichever side comes last frees it.  One joiner at most:
  `join` takes the handle.
- **Thread-locals** (`thread_local/key/r9.rs`): a table of 256 slots per
  thread, found through the pointer in the top eight bytes of the thread's
  own Tos page (`USTACKTOP - 8`).  The fork copies the spawner's Tos page,
  so the thread's entry empties the slot before its first thread-local,
  and the thread makes its table at its first use.  Keys are one count for
  the family (a `LazyKey` is a static, and the family shares its
  statics).  Destructors are one list for the family, in xous's shape —
  pushed by compare-exchange, run at a thread's exit over that thread's
  table alone, five rounds, then the runtime's own cleanup and the table
  back.
- **The rest of the contract** (`thread/r9.rs`): `available_parallelism`
  is an error — the kernel names no processor count (until 2026-12-04,
  `b2aebff`: `#c/sysstat`'s lines, the note under *Findings for the kernel*);
  `current_os_id` the
  pid from `#c/pid`; `sleep` the kernel's `sleep(2)` in int-sized
  milliseconds; `yield_now` `sleep(0)`.  The stack is 2 MiB when none is
  asked for.
- **The dispatch** (`xtask/src/std_overlay.rs`): fourteen edits now —
  `sys/thread/mod.rs`'s r9 arm, the thread-locals' guard taking the
  no-op arm hermit and xous take (`std` is the only runtime, so a thread's
  entry runs the destructors itself), and the key arm exporting
  `destroy_tls` and `reset`.
- **The floors**: five, as they were.  The thread backend's raw half is
  `rt`'s — the floor the plan names, where the trampoline was to go — and
  `Thread::new` is defined there, `unsafe` by std's own signature (the
  reason `pal/r9/mod.rs` is a floor).  `thread/r9.rs` re-exports `Thread`
  and says `#![forbid(unsafe_code)]`.  `UNSAFE-AUDIT.md` carries the
  counts measured by the rule's own scanner: the overlay 56 unsafe blocks,
  24 unsafe fns, 4 unsafe impls, 1 extern block (30, 19 and 2 before).

**The kernel's part** — two host tests, five unsafe blocks in test code
and nothing else changed under `x86_64/`:

- `exec::tests::the_seed_leaves_the_tos_page_top_to_userland`: after an
  `exec_replace` nothing above the 88-byte `Tos` struct is written, and no
  byte of the struct but `cyclefreq` (the TSC's rate, at Tos offset 40);
  the struct's end is `USTACKTOP - 88`, the page's last eight bytes the
  slot.
- `proc::attach_tests::an_rfmem_fork_keeps_the_tos_page_and_a_memory_segment_the_childs_own`:
  under `RFPROC|RFMEM|RFNOWAIT` the child's Tos page and an attached
  `memory` segment are frames of its own holding the parent's bytes, a
  data page is the parent's frame (two sharers), the child's write to its
  own slot leaves the parent's alone, and the child's exit leaves the data
  page the parent's.

**The leg** — `thrtest`, the chain image's fifth r9-built member, fifteen
named checks: a value through a join; a span of the shared heap the main
thread allocated, filled by a thread and read back after the join;
`Builder`'s name, and its stack size to the byte; a thread-local carried
across by a spawn hook, and none leaking either way; eight threads
counting a hundred times each in their own tables and in one shared
atomic; eight `ThreadId`s; a destructor per thread at its exit; a
thread's thread (a pid of its own); sleep and yield; 64 threads one after
another; a detached thread; `available_parallelism` answering that the
kernel cannot know.  Last, the guard: a detached thread on a 16 KiB stack
publishes its pid, waits for the program's line, and descends past the
stack's foot — the kernel names its death on its own line, which the gate
matches BY THE PID the program printed — and the family goes on: the heap
answers, the program passes.  Threads print nothing (below).

The gate (`gates/x86_64/std-r9.expect`, leg 4d): twenty stages, the std
gate's 64 → 84, and a whole-capture count of the fifteen `ok` lines with a
refusal of any `FAIL`.  The kernel prints an exit line per thread, so its
lines stand between the program's; the leg makes 98 threads (97 spawned
and the guard's).

## The design, and why

**The heap is sound across threads, not merely shared.**  Three facts,
read in the kernel before a line was written: the allocator already held
a spin lock (`alloc/r9.rs`), and under RFMEM its statics are the family's,
so it is one lock for every thread; the kernel's `brk` under RFMEM moves
every family member's break together and maps the growth pages into each,
born shared (`proc::rfmem_brk_set`) — so a thread growing the heap does
not strand the others; and nothing under that lock can block but `brk`
itself.

**The join could not be a `Mutex` and a `Condvar`** — the plan's and the
context's wording — because on r9 `std`'s are the `no_threads` ones until
plan 09-09 (`Mutex { locked: Cell<bool> }` with an assert; a `Condvar`
that panics).  One atomic word and the kernel's rendezvous carry it.  A
`Mutex` on `rendezvous` underneath is 09-09's, and this packet can take it
then.

**The Tos slot is the kernel's address, converted by name.**
`ptr::with_exposed_provenance_mut` on `USTACKTOP - 8`, as the allocator
converts the span `brk` names: no pointer of the program has seen the
page's top eight bytes, and std's own `deny(fuzzy_provenance_casts)`
(reforced by 09-07's repair) would have refused the cast.

**The main thread's thread-locals are never destroyed** — as on xous, and
every other backend that has no thread-exit hook for the first thread.

## The RED, kept (`09-08-RED.log`)

At `5df928b` — the overlay as it stood — `thrtest` stops at its first
check: `thrtest: FAIL spawn-join: operation not supported on this platform`
(the `unsupported` backend's `Thread::new`), exit 1.

## Verification

On the committed sources (`37396b9`), each gate through the flake:

| What | Result |
|---|---|
| std gate, `nix run .#boot-r9-std-x64`, KVM | PASS — 84 stages; `threads ok — 15 checks over rfork and the Tos page, none failed`; the guard thread's line matched by its pid |
| std gate, `R9_ACCEL=tcg nix run .#boot-r9-std-x64` | PASS — 84 stages, the same verdicts |
| smoke gate, `nix run .#boot-r9-smoke-x64`, KVM | PASS — 38 stages (the image gained a member) |
| `cargo xtask test` | 1,565 passed, 0 failed, 4 ignored — the two kernel tests, the overlay's policy scan (`the_overlay_keeps_its_policy`: no finding), the fourteen edits against the toolchain's own sources |
| the leg alone, for stability (the scratch driver, after each change) | 9 of 9 — six under KVM, three under TCG; each with its fifteen `ok` lines, the `PASS` line, one guard death matched by pid and no other fault |
| clean worktrees | `172c196` alone builds from a clean worktree (the chain image assembled, its 57 members; `std` with no warning); `37396b9` from a clean worktree ran the std gate under KVM and under TCG (84 stages each, the verdicts above), the smoke gate (38 stages) and `cargo xtask test` (1,565 passed, 0 failed, 4 ignored) |

The std builds with no warning; `rustfmt --check` (run inside the devshell,
with the repository's config — 09-07's lesson) is clean on every line the
plan wrote; the files it touched keep their pre-existing drift, at HEAD's
counts (`exec.rs` 8, `xtask/src/std_overlay.rs` 7), except `rt.rs`, whose
one drift — its import order — is gone with the rewrite.

**What the live guest caught that no host test had** (each fixed before
any commit, each worth knowing; the last by reading, after the guest):

- the Tos slot, typed one hex digit high: `0x7fff_ffff_fef8` for
  `…_eff8`.  A page above the stack's end — unmapped, in no segment — so
  the kernel killed the main thread at its first thread-local:
  `user fault: unresolvable addr=0x7ffffffffef8 … unmapped`.  Both host
  tests passed against the wrong constant: they pin the kernel's arithmetic,
  not the overlay's.  The slot is `USTACKTOP - 8` by name now.
- the start-up box freed twice: the child's `init.init()` drops it, and
  the joiner freed it again — `lock decq (0)` in an `Arc`'s drop, the
  freed chunk's handle reading null.  The thread clears the packet's field
  when it takes the box.
- `join(self)` freeing the packet and then running the handle's `Drop`,
  which freed it once more.  `join` consumes the handle without its drop.
- the stack size not page-rounded after the restructure — by reading, this
  one: a size to the byte would have handed the thread a misaligned stack
  top.  Rounded, and the leg's `stack-size` check asks for 524,388 bytes.

## Findings for the kernel

> **2026-12-04, later — the family-break finding below is fixed**, at the
> owner's word ("I want the `brk` fix"), in two commits on `main`, not
> pushed: `7878330` the refusal and the attach's gate, `f191db9` the fork's gate.
> The family's break takes its test over every member's attached segments
> now, under the arm, and refuses with `brk: segments overlap` (the
> finding's "small fix", aarch64's twin with it).  Beside it, two races of
> the same arm were found by reading — a handler runs without
> `PROC_TABLE` — and closed with one gate: a sibling's `segattach` could
> land between an arm's test and its mapping, and a sibling's
> `rfork(RFMEM)` could clone the parent's break and its mapping log at
> different instants of an arm (the child left with the new break and no
> grown pages, or the old break with them).  An arm and a join (a member's
> fork or attach) now exclude each other: a second count, `FAMILY_JOINS`,
> and two entries that read the other's count and raise their own under
> the family registry's lock.  Tests: x86_64's four (a real fork; the
> attach through the dispatcher, from an argument block the log names),
> aarch64's three (mocks in a family); each of the six was red before its
> fix.  Verified from clean worktrees at both commits: the kernel host
> suites (x86_64 272, aarch64 108 and 124), `cargo xtask test` 1,569
> passed, and the guest gates — the std gate under KVM and TCG, the swap
> gate, the smoke gate.  Not pushed.

**A family's break maps over a sibling's attached segment — observed, not
fixed** (at this summary's writing; see the note above).  `sys_brk_` checks the caller's attached segments alone
(`break_meets_segment`, plan 09-05: the break cannot grow into an attached
segment), then `rfmem_brk_set` maps the growth pages into every family
member through `pml4_map_user`, which replaces a present leaf in place.  A
scratch host test (not committed — it would pin a defect) with a family of
two and a `memory` segment in the child at `0x402000`, to which the child
wrote `0xa5`:

```
ZZPROBE caller's check: bss end 0x402000, brk to 0x403000, meets its own segments: false
ZZPROBE child's record at 0x402000 before the brk: (Some((140737220136960, Attached)), …)
ZZPROBE the family brk answered: Ok(())
ZZPROBE child's record at 0x402000 after the brk:  (Some((140737220022272, Bss)), …)
ZZPROBE the byte the child reads at the foot of its segment now: 0x0 (it wrote 0xa5)
```

The sibling's page is gone from under it, its record now names the heap's
frame, and the frame it had is never freed.  Reached by: any RFMEM family
in which one member `segattach`es inside the heap's room and another grows
the break past it.  No thread of this backend reaches it — the stacks hang
from `USTOP` down, and the heap would have to grow to within one stack of
128 TiB — and no program in the tree does: the raw examples that call
`brk` make no RFMEM family (`perfbench` forks nothing; `swapstress` forks
with RFPROC alone, after its break, its segments attached below its end),
and the std programs before this plan had no threads.  The fix is small and in
`x86_64/src/syscall.rs`'s RFMEM arm: run the caller's check over every
member's attached list (`rfmem_family_members`) before `rfmem_brk_set`,
answering `brk: segments overlap` — with its aarch64 twin.  It is left for
the owner's word because it changes the `brk` every program makes, and no
plan of this phase needs it.

> **2026-12-04, later — answered**, at the owner's decisions on the file ("move the
> evictor stats to `#c/swap` so `wc -l` works, let's keep it 12 like harvey and
> follow plan 9's lead on it being writable and for a write to reset the
> count"), in two commits on `main`, not pushed: `bb3e85c` — `#c/sysstat` is Plan 9's
> (cons(3)) on both architectures, one line per processor, ten numbers in fields
> twelve wide, 0666, a write resetting every processor's counts, raised at each
> cpu's interrupt, syscall, page fault, pick and TLB flush; the four named
> memory-counter lines are the last lines of `#c/swap`.  `b2aebff` — the backend
> answers the file's line count, read in pieces through the floors, and the leg's
> sixteenth check finds the counts restarted after a write (its parallelism check
> requires 2 at -smp 2).  Load, idle % and interrupt % stand at 0 until Phase 8's
> SMP-14 (`REQUIREMENTS.md`), which defines when.  The limits and the open list
> below are as they were written.

**No processor count — answered 2026-12-04, the note above.**  The plan named `#c/sysstat` for
`available_parallelism`.  r9's `#c/sysstat` is the evictor's counters and
the pool's, not Plan 9's one line per processor; no file of `#c` names the
count.  The backend answers the documented error
(`UNKNOWN_THREAD_COUNT`: "the number of hardware threads is not known for
the target platform"), which the leg pins.  A file that names it would
turn the answer into the count.

## Limits, recorded

None of these is corruption observed; each is a limit of this plan until
the plan named.

> **2026-12-04, later — the first limit below is lifted**, by plan 09-09 (`7d742c7`): the locks park
> in the kernel's rendezvous (`09-09-SUMMARY.md`).  The rest of the list stands.

- **No park (09-09).**  `std`'s `Mutex`, `RwLock`, `Condvar` and `Once`
  are the single-threaded ones, shared by the family as statics: two
  threads that contend on one meet an assert, and the second dies alone.
  The locks a program reaches without asking: the standard output's (a
  thread that prints while another prints) and the error table's (a
  failed call in each of two threads at once).  `thread::park`, scopes and
  channels wait on a `Condvar` that panics.  The leg's threads print
  nothing and fail through their join.
- **A death is silent (the profile aborts).**  A thread that panics dies
  alone, by its own exit, and its joiner waits forever: RFNOWAIT posts no
  record and the handshake never comes.  A thread killed by a fault — the
  guard's — likewise; the gate reads the kernel's line instead.
- **The allocator's lock has no owner.**  A thread killed while it holds
  it leaves the family's heap locked: the next allocation of any thread
  spins.  Nothing under the lock can fault but a stack's guard, so it takes
  a thread overflowing inside `malloc`.
- **The family's heap room.**  Thread stacks hang from the top of the
  room: every live nesting level holds a stack and its guard there
  (2 MiB and a page at the default), and a thread's stack caps the heap at
  its foot.  Sixteen attached segments to a process bound the nesting at
  seven.
- **Names.**  The kernel has no call to rename a process: a thread is named
  by the process it was forked from.  `set_name` is upstream's no-op.
- **Descriptors are the family's.**  REQUIREMENTS' STD-04 line says
  `RFFDG`; the plan and 09-CONTEXT say the group is shared, which is
  Rust's model (a descriptor is the process's) and what is built.

## What differs from the plan

- **No published slot and no spawn lock.**  The plan and 09-CONTEXT have
  the spawner publish `{closure, stack, tls}` in one shared slot under a
  spawn lock, for the child to read.  The `rfork` returns the child onto a
  copy of the spawner's own stack, inside `spawn`, so the packet is the
  child's already: it rides a register into the trampoline.  The kernel's
  hole search is per process, so two spawners cannot race it.
- **The join's packet is one atomic word and a rendezvous**, not a
  `Mutex` and a `Condvar` — r9's are the `no_threads` ones until 09-09.
- **`Thread` lives in `rt`**, and `thread/r9.rs` re-exports it.  The first
  draft made `thread/r9.rs` a sixth floor (twelve blocks, three unsafe
  fns, two unsafe impls); the audit's rule — a new floor is the owner's
  approval — and the plan's own task list ("`rt`/`tls` floors") say
  otherwise, and `Thread::new` cannot be in a file that forbids `unsafe`.
- **`available_parallelism`** is an error, not `#c/sysstat` (above) — until 2026-12-04,
  when it began to answer `#c/sysstat`'s lines (`b2aebff`); no longer a limit.
- **The kernel host test is two tests** — the plan's one, in `exec.rs`,
  and the fork's half in `proc.rs`'s attach tests, where the helpers are.
- **The leg is untimed.**  `std::time::Instant` comes with plan 09-10:
  no check measures a duration, and waits that must end are bounded by
  yields.
- **The leg prints its guard thread's pid first**, and the thread waits
  for that line before it descends: the kernel's death line must follow
  the program's, and a detached thread's death cannot be waited for
  (RFNOWAIT).
- **Five rounds of destructors**, as xous and Windows run them; 09-CONTEXT
  says two.

## Found beside the plan

- **09-07's `fstest` had a hollow assertion.**  `append` built the check
  of its two offsets and dropped the `Result` — `);` where `)?;` belongs —
  so the offsets were never compared (the content check after it was, and
  held).  The compiler said so in this plan's first build (`unused
  `Result` that must be used`).  Fixed in its own commit (`6613064`); the
  assertion holds, and the fs leg still passes its 32 checks.
- **A driver pitfall for `expect-gate-driver-pitfalls`:** a capture's
  `[0-9]+` matches the first digit of a number still arriving — the gate
  took `1` for `104` and waited forever for a pid it had seen.  Anchored
  at its end (`([0-9]+)\r`); and expect keeps its capture array in the
  frame that called `expect`, so a stage that captures returns it from
  inside, under `global expect_out`.

## Open

- STD-04's tick is the owner's — plan 09-09 gave `std::sync` its park (2026-12-04, `7d742c7`); what
  the line leaves is the descriptor group's wording, `RFFDG` against the shared group that is
  built.  *(Settled 2026-12-08 — the owner: "Make sure STD-04 follows what is actually
  built"; the line reads the shared group and `RFSTACK` now, and the tick alone is
  left.)*
- The kernel finding above — fixed 2026-12-04 (the note under *Findings
  for the kernel*): the family's break refuses.
- A processor count the kernel names, for `available_parallelism` — answered
  2026-12-04 (`bb3e85c`, `b2aebff`; the note under *Findings for the kernel*).
- aarch64: the backend is x86_64's alone (the trampoline's assembly) until
  plan 09-14.
- The push: every commit of Phase 9 since `697211a` rides with the next
  push word.
