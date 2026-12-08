# Plan 09-09 — std::sync over the kernel's rendezvous: summary

**Status (2026-12-04): EXECUTED and committed on `main`, not pushed —
7d742c7 the backend, bdbf8d2 the waiter queue's host test, a582153 the
example's eleventh check, a76e58d the leg, 9bad0d1 the overlay's README,
HowItWorks and UNSAFE-AUDIT.**  RED kept (`09-09-RED.log`: the locks
are `std`'s `no_threads` ones), GREEN under KVM and under TCG on the
committed sources: the std gate's 99 stages, `cargo xtask test` 1,578
passed, 0 failed, 4 ignored.  STD-04 carries its Progress note and still
no tick: the descriptor group's wording is the owner's to settle, and
aarch64 is plan 09-14's.  No kernel byte changed and no kernel finding
needs a fix.

## What was built

`std::sync` works: `Mutex`, `RwLock`, `Condvar`, `Once`, `mpsc` and the
thread parker are upstream's futex-shaped locks, compiled as they are —
five more dispatch arms (`mutex`, `condvar`, `rwlock`, `once`,
`thread_parking`; nineteen edits) — over a futex of the overlay's own,
`pal/r9/futex.rs`.  The uncontended path is upstream's own: one
compare-exchange in user space.

- **The park.**  A waiter calls `futex_wait(&futex, expected)`: it
  queues a node on the futex's address, looks at the futex once more
  (changed, and nobody has picked the node: it leaves at once), and
  sleeps in the kernel's `rendezvous(2)` on a tag only it uses — from a
  counter that never repeats (the join's tags are heap addresses, far
  above it).
- **The wake.**  `futex_wake` takes the queue's first node nobody has
  picked, marks it, and calls rendezvous on that waiter's tag with
  `WOKEN`.  The waiter is parked and wakes; or it is still on its way,
  and finds the waker asleep on the tag and wakes it.  Either way one
  wake reaches exactly the waiter that was picked.
  `futex_wake_all` takes one cut of the counter at its call and wakes
  every waiter below it.
- **The queue** (`pal/r9/waiters.rs`): per address an entry, a FIFO of
  heap nodes — `Park` (rendezvous, or a note to a pid), `picked`,
  `next` — and the operations the futex asks of it (`queue`, `pick`,
  `state`, `take`, `posted`).  Plain memory under one spin lock
  (`Locked`, `pal/r9/mod.rs`), reached only by `futex.rs`; a node and an
  entry are made before the lock and freed after it, so nothing under
  the lock allocates or makes a syscall.
- **A timed park** (`Condvar::wait_timeout`, `thread::park_timeout`): the
  waiter installs the floor's one note handler (`notify`), queues a
  node carrying its pid, sleeps its timeout (`sleep(2)`, which a note
  ends), and leaves woken only once a waker's note has reached this
  thread: the waker writes the overlay's wake note to
  `/proc/<pid>/note`, then marks the node `posted`.  The handler
  (`raw.rs`: a naked entry the kernel calls with the message's address,
  and `note_taken`) answers `NCONT` for the wake note and `NDFLT` —
  the default action, as with no handler — for any other.
- **No clock is read.**  A timeout is one `sleep(2)` of its length: as
  long as the kernel's tick rounds it.  `std::time::Instant` is plan
  09-10's, so `recv_timeout` is still ahead.

## The design, and why

**The plan's protocol would pair two waiters.**  The plan (and its own
risk note) has a tag per futex's address with a sleeper count beside
it.  r9's `rendezvous(2)` is symmetric — of two callers on one tag the
first sleeps and the second wakes it, whatever each came for — so two
*waiters* on one tag wake each other and each returns as called, and a
tag hashed from an address loses wakes across addresses.  The shape
built is the donor's own `qlock`: every waiter sleeps on a tag only it
uses, and a table keyed by the address holds the waiters a waker picks
from.  A sleeper count cannot say *which* waiter a wake is for; a node
can.

**No wake is lost between the look and the park.**  The waiter queues
its node under the lock and loads the futex after it; a waker changes
the futex (a release store) before it takes the lock to pick.  So
either the waker's pick comes after the queueing — and takes the node —
or it came before, and the waiter's load, ordered after the waker's
store through the lock, sees the change and leaves.  This is the
argument Linux's futex gets from its hash-bucket lock; here the lock
is the overlay's own.

**A waker may sleep.**  When a waker reaches the tag before its
waiter's syscall, the waker parks and the waiter's own call wakes it.
That costs an unlock a wait for a descheduled waiter (bounded by the
waiter's arrival, since a queued node is always followed by its
syscall), and it is why the node is marked before the call: the waiter
sees the mark and keeps its appointment instead of leaving.

**The lock is the overlay's.**  No lock of `std` can be under `std`'s
own locks, so the queue has `Locked`: a spin on one `AtomicBool`, a
spinner yielding the processor every 1024 turns (`sleep(0)`).  Its one
`unsafe` is the handoff of the data behind it, under a `SAFETY:`
comment; `Sync` for `Locked<T>` where `T: Send`.  A floor gains no
module: `futex.rs` and `waiters.rs` forbid `unsafe`.

**A timed park is a note.**  `rendezvous` is not interruptible — a note
readies a rendezvous sleeper, which re-blocks — and `sleep(2)` is: 0 at
the deadline, -1 at a note.  The waker says "the note is out" in the
node after posting it, and a waiter that wakes by its deadline waits
for that word, so no note is left on its way to interrupt whatever the
thread does next.  The handler is installed by the first timed wait,
not at a thread's start: a thread that never waits with a timeout never
asks for it.  (The kernel's alternative — 9front's `trendezvous(2)`, a
rendezvous with a timeout — would make a timed park one syscall and no
note; an option for a later plan, not a finding.)

**The queue is its own file, and it runs on the host.**  A lost waiter
in a guest is only a hang, and that is how the first queue was caught
(below).  `waiters.rs` is plain memory, so `xtask`'s
`tests/futex_waiters.rs` compiles it by path — the way the raw examples
compile `raw.rs` — with `std`'s `crate::boxed` answered by one module of
the test.

## The RED, kept (`09-09-RED.log`)

At `7b3dec1` — the overlay as it stood — `synctest` passes its three
uncontended checks and `mutex-contended` by timing, and dies at
`condvar-wake`: the waiter panics in `Condvar::wait` ("condvar wait not
supported") holding the pair's mutex; the main thread meets it held and
its own panic printing panics.  No `PASS` and no `FAIL`: the stage times
out.  Six checks never ran.

## Verification

On the committed sources, each through the flake:

| What | Result |
|---|---|
| std gate, `nix run .#boot-r9-std-x64`, KVM | PASS — 99 stages (86 + the leg's 13); `sync ok — 11 checks over the futex-shaped locks on rendezvous, none failed`; 99 s from the clean worktree |
| std gate, `R9_ACCEL=tcg nix run .#boot-r9-std-x64` | PASS — 99 stages, the same verdicts; 126 s from the clean worktree |
| `cargo xtask test` | 1,578 passed, 0 failed, 4 ignored — the seven of the queue's host test among them; the overlay's policy scan (no finding); the nineteen edits against the toolchain's own sources |
| the queue's host test, against the old removals | 4 of 7 fail — the three removal checks and the eight threads' — and 7 of 7 pass with the fix |
| the leg alone, for stability (the scratch driver, untraced) | after the two-line fix 5 of 5 under KVM (ten checks); after the queue's split and the eleventh check 8 of 8 — five under KVM, three under TCG — each with its eleven `ok` lines and its `PASS` line |
| rustfmt, in the devshell | clean on `futex.rs`, `waiters.rs`, `mod.rs`, `raw.rs`, the example and the host test; `xtask/src/std_overlay.rs` keeps its seven pre-existing hunks |
| clean worktrees | `7d742c7` alone: the chain image builds and its own gate passes under KVM (86 stages — the gate before the leg); `bdbf8d2` alone: the host test, 7 passed; `a582153` alone: the image builds; `a76e58d`, the code's tip: the two gates and `cargo xtask test` above |

**What the live guest caught that no host test had** — the waiter
queue's first removal, found as a hang and read out of a held guest:

- With the backend built, `synctest` passed its first six checks and
  hung at `rwlock-contended` in most untraced guests — some threads
  parked for good while the rest ran to completion (one writer all 500
  writes, the other readers all 1,000 reads).  No fault, no panic.  A
  synchronous syscall trace passed; a lock-free ring trace passed; the
  hang hid from tracing.
- What the held guests said (gdb on the kernel's table, the guest kept
  by a driver that waits for a file): the stuck threads were `Blocked`
  with `wake_pending` 0 and `rendval` 0 — parked as first callers on
  their tags and never paired — and the rendezvous group's sleeper
  table held exactly them and the main thread's join: tags `0x20`,
  `0x21`, `0x84`, `0x85` in one guest, `0x6`, `0x7`, `0x25`, `0x26` in
  another, where the tag counter had handed out 39.  So the hang was in
  the first waits of the RwLock check, and no waker ever called
  rendezvous on those tags.
- What showed it: the queue read from the *family's* memory, through a
  stuck thread's page tables (`pml4_pa` walked by hand, each physical
  page read at the kernel's `KZERO + pa`) — **empty** (`entries = 0`),
  under four threads parked on tags no node was left for.
- The cause: `take` removed a waiter with `link.take()` and handed the
  node back to its waiter, who freed it — but the node *owned* every
  waiter queued behind it, so they went with it; `drop_if_empty` did the
  same to the chain of entries.  The first waiter woken on a futex
  erased whoever had queued behind it.  Both removals now put the tail
  back on the link before the node returns.  Two lines; five untraced
  KVM guests passed.
- Then the queue became its own file with the host test, which was run
  against the old bodies put back for a moment: four of seven red (the
  three removal checks and the eight threads'), all green with the fix.
- The lesson is the one 09-08 wrote: a list of boxes is a tree, and a
  node handed out of it carries its children.  The removals are now
  three lines each with a comment that says why.

## Findings for the kernel

None that asks for a change.  Read or measured while the hang was
looked for, and worth keeping:

- **The rendezvous wake holds under this load.**  With the queue fixed,
  every untraced guest and every gate run below ended with every thread
  joined and no fault, and the counts that stand on the wakes came out
  exact: 80,000 raises under one Mutex, a 64-row table written 1,000
  times under two writers while eight readers read it, 4,000 values
  through a channel.  A waker races its waiter's syscall throughout.
  The handshake (`wake_locked`'s `wake_pending` and `sched()`'s consume
  under `PROC_TABLE`) is what the futex stands on, unmodified.
- **A process woken from rendezvous keeps `wake_pending` set.**  The
  waker's store lands after the sleeper's consume, and nothing clears
  it on the way out.  `sys_rendezvous` re-checks its entry and sleeps
  again, and `sys_sleep` clears the flag before it arms, so neither is
  misled; a new blocking syscall that can follow a rendezvous wake and
  calls `sched()` without such a loop would return from its first
  `sched()` without sleeping.
- **A thread's text is its own frames.**  In the page tables read
  above, the one text page five threads were executing had five
  frames.  The kernel's comment on the family says RFMEM shares the
  Data/Bss pages, and this is that, observed; what a thread's text
  costs (a copy at the fork or at each page's first touch) was not
  measured — a question for the benchmark that decides what it costs
  to depend on threads.

## Limits, recorded

None of these is corruption observed; each is a limit of this plan
until the plan named.

- **No clock (09-10).**  A timeout is one `sleep(2)` of its length: as
  long as the kernel's tick rounds it (10 ms on x86_64), and no shorter
  wait than a tick is meaningful.  A timed park's wake is a note, so
  the first timed wait of a thread installs the floor's one handler.
  `recv_timeout` and every `Instant` are ahead.  *(Lifted by plan 09-10,
  2026-12-05: `Instant` is the TSC at the rate the kernel publishes in the
  Tos, and `recv_timeout` works; the timed park keeps this backend's shape
  — the `Duration` that remains is computed from `Instant` upstream and
  slept as one `sleep(2)` — so a timeout is still as long as the tick
  rounds it, and its wake is still a note.)*
- **A waiter that dies between queueing and its syscall leaves its
  node.**  Nothing of the image sends a thread a note, but a fault or
  the console's interrupt in that window would: the next waker of that
  futex picks the node and parks on a tag nobody will come to.
- **`Locked` has no owner.**  A thread killed holding it — nothing
  under it can fault but a stack's guard — leaves every lock of the
  family asleep for good.
- **A waker may wait for its waiter.**  An unlock whose waiter has not
  reached its syscall blocks until it does; the cost was not measured.
- **A thread that panics dies alone** (the profile aborts), and its
  joiner waits: unchanged from 09-08.
- **x86_64 only.**  The overlay's `sys::pal::r9` is selected for
  x86_64 alone; aarch64 is plan 09-14.

## What differs from the plan

- **The file.**  The plan names `…/sys/sync/r9.rs` with a `pub fn park`;
  built as `sys/pal/r9/futex.rs` (the futex) and `waiters.rs` (its
  queue), because that is the shape upstream's locks select: each
  lock's `mod.rs` picks a futex arm, and the pal holds the futex.
- **The tags.**  "Per-packer, from the address": from a counter, one a
  waiter — the address keys the queue a waker picks from (above).
- **The handler.**  "A notify handler per thread, set at thread start":
  installed at a thread's first timed wait, by the thread.
- **The leg.**  "N threads contend on one mutex and a channel with
  timeouts": the mutex is eight threads and 80,000 raises, the channel
  is eight senders and 4,000 values without a timeout (`Instant`), and
  the timed waits are a `Condvar`'s — one that times out and one a
  notify answers.
- **`mpsc`** needed nothing of r9's: it is upstream's list channel over
  the Mutex and Condvar.

## Found beside the plan

- **The gate's final line said fifteen checks for `thrtest`**: sixteen
  since the processor count.  Corrected with the leg.
- **The leg's `condvar-wake` stage is anchored at its line's end**: its
  name is the head of `condvar-wake-timed`'s.
- **A way to read a family's memory from the kernel's gdb**: a stuck
  thread's `pml4_pa` walked by hand, each table and page read at
  `KZERO + pa` (the first GiB's linear map), with the ELF's symbols for
  the addresses (`futex::TABLE`, `futex::NEXT_TAG`).  gdb's `sizeof` for
  `Option<Proc>` is not the slot's stride (3167 against 3200): index
  the array, never compute.

## Open

- STD-04's tick is the owner's; the descriptor group's wording
  (`RFFDG` against the shared group that is built) is the owner's to
  settle.  *(Settled 2026-12-08 — the owner: "Make sure STD-04 follows what is
  actually built"; the line reads the shared group now.)*
- Plan 09-10: `std::time` — and with it `recv_timeout`, `Instant`, and
  whether a timed park stays a note.  *(Done 2026-12-05,
  `09-10-SUMMARY.md`: the timed park stays a note.)*
- aarch64: the backend is x86_64's alone until plan 09-14.
- The push: every commit of Phase 9 since `697211a` rides with the next
  push word.
