---
phase: 09-milestone-std-libstd-r9-native-standard-library
plan: 02
subsystem: kernel-proc
tags: [proc, exit-sweep, process-table, x86_64, smp, gate]
requires:
  - phase: 05
    provides: "the kernel that boots the Harvey chain image at -smp 2 with the deferred moribund reap; the image engine and the gate apps"
provides:
  - "the exit sweep on x86_64: a dead process's table slot goes back on the CPU that ran its exit, the last step of the deferred reap, with the husk's last heap payloads"
  - "Proc.parent as ParentRef — table slot and pid — found under the lock where the wait record is posted; a dead parent takes no record"
  - "the RFMEM arm count: a brk arm cannot outlive a member's exit or exec"
  - "a returned kernel-stack slot comes back zeroed, and is released in release builds"
  - "the std gate's sweep leg: 2,176 forks in one boot at the 2,048-slot table, each one counted"
  - "PageCache::rmap_count_for — how many mappings a table slot still has; the sweep's question, answered before the slot is given back"
affects: [09-03 (aarch64's sweep carries this audit), 09-08 (a thread is a process: the table bounds what exists, not a session), 09-11, 09-13 (libtest runs each test in a process of its own)]
---

# Plan 09-02 — the exit sweep on x86_64

## Dependency graph

STD-K01's x86_64 half.  Everything under `x86_64/src` and the gates,
and one read-only query in `port/src/pagecache.rs` — `port/src`, so its
diff was shown first and it landed with the owner's approval of
2026-11-30 (`5517368`).

# Actuals

actuals:
  tokens: 17450                     # chars/4 over the realized code diff (fbed249..5517368)
  tasks: 6
  commits: 5 (+ two records commits)
  plan_head_before: fbed249
  plan_head_after: 5517368

tech-stack:
  added: []
  patterns:
    - "A reference to a process that has to outlive the table's lock is a (table slot, pid) pair, resolved under the lock where it is used — never a pointer to the slot"
    - "Work on other processes through pointers taken under the lock runs under an arm count: raised before the list is read; the one that leaves removes itself first and then waits the arms out"
    - "A spin with IRQs masked that waits on another CPU polls the TLB shootdown, as the lock loops do"

key-files:
  modified:
    - x86_64/src/proc.rs
    - x86_64/src/kstack.rs
    - x86_64/src/syscall.rs
    - x86_64/src/platform/q35/churngate.rs
    - gates/x86_64/std-r9.expect
    - nix/gates/std-r9-x64.sh
    - port/src/pagecache.rs

key-decisions:
  - "The sweep is the last step of the deferred reap, on the CPU that ran the exit: it is the one place where every reference to the process that can outlive the lock is known to be gone"
  - "The Proc is taken under PROC_TABLE and dropped after the lock: the slot is empty the moment the lock releases, and the heap frees run with no lock held"
  - "The pid is checked before the slot is freed in every build; a slot found holding another process is left alone and named on the console"
  - "The two hazards the audit found are fixed first, each its own commit (the plan's risk section)"
  - "The gate leg is an rc function typed at the prompt, not a shell loop: a loop needs `i=0`, and `=` typed at rc's prompt does not arrive (plan 09-01's finding)"
  - "The reverse-map assertion rides on one read-only query on the page cache (`PageCache::rmap_count_for`); `port/src` is the owner's to approve, so the diff was shown first, proven in a scratch worktree, and landed as its own commit"
  - "The question is asked BEFORE the process table's lock is taken and never under it: the reverse map is behind PAGE_CACHE (20), which the evictor holds on its way to PROC_TABLE (50)"

patterns-established:
  - "`ParentRef { slot, pid }` for a child's parent; `FAMILY_ARMS` for an arm through a family"
  - "Gate drivers: a stage that relates a typed command to its answer lets kernel lines stand between them; a capture read back through Tcl has no CR in it"

requirements-completed: [STD-K01 (x86_64, complete; aarch64 is plan 09-03)]

coverage:
  - id: T1
    kind: unit
    refs: "x86_64/src/proc.rs tests: a wait record reaches the parent it names and nobody else (before and after the slot is swept and used again); a family member leaves under no arm; slots are used again past the table size (512 + 100 births and deaths through `reap`, every frame back); a note to a dead process fails; an unwound fork child gives its slot back.  port/src/pagecache.rs: a slot's entries are counted until exit removes them, and not after"
  - id: T2
    kind: unit-red
    refs: "with the sweep's last step a no-op, three of those tests fail — the first at `the table never fills: \"proc: table full\"`; with the arm's wait skipped, its test fails at the member getting past it"
  - id: T3
    kind: gate
    refs: "boot-r9-std-x64: RED once on 2f8a62b (09-02-RED-task5.log), GREEN four times under KVM and twice under TCG, 17 stages; with the reverse-map assertion in the kernel, twice more under KVM and once under TCG"
  - id: T4
    kind: gate-regression
    refs: "churn (8), smp-stress (19) under KVM and TCG; smoke (38), tier1 (11), services (15), net-smoke (47), auth (33), mem-pressure (14) under KVM — their usual counts"
  - id: T5
    kind: host-suite
    refs: "cargo xtask check; four clippy legs at their usual counts (x86_64 32 on q35cpu, 55 on q35churnshell); cargo xtask test, 1,399 passed, then 1,400 with the page cache's test"

# Commits

| Commit | What |
|---|---|
| `73513c3` | fix(x86_64): a child's parent is named by slot and pid, not by a pointer into the table |
| `2f8a62b` | fix(x86_64): a brk arm cannot outlive an RFMEM member's exit |
| `0217c16` | fix(x86_64): a returned kernel-stack slot comes back zeroed, and is released in release builds |
| `53dafea` | feat(x86_64,gates): the exit sweep — a dead process's table slot is used again |
| `5517368` | feat(pagecache,x86_64): the exit sweep asks the reverse map, and the answer is nothing (the owner's approval of the `port/src` edit, 2026-11-30) |

# Tasks

| # | Task | Status | Notes |
|---|---|---|---|
| 1 | Read and record | done | the audit below, written before any edit |
| 2 | Release what the husk still pins | done | nothing was pinned but its heap payloads (the sweep drops them); the audit made two fixes prerequisites instead (commits 1 and 2) |
| 3 | The sweep | done | `reap` → `free_dead_slot`, the last step of `reap_moribund`; the reverse-map check landed with the owner's approval (`5517368`) |
| 4 | Tests | done | five new or extended host tests, each with its RED |
| 5 | The leg | done | the std gate's stage 5; RED kept, GREEN six times |
| 6 | Records | done | UNSAFE-AUDIT, STATE.md, ROADMAP, REQUIREMENTS, this summary |

# Verification (IG-V01)

- **RED** (`09-02-RED-task5.log`, kept): the std gate's new leg on the
  kernel without the sweep (`2f8a62b`: the two fixes, no slot ever
  freed), chain image, q35 at `-smp 2`, KVM.  Process 2,048 exits; rc's
  next fork fails — `rc: try again: proc: table full` — and the driver
  stops on its fatal marker.  2,040 `spawn` lines for 2,176 forks.
- **GREEN** on `53dafea`'s kernel, through the flake app: KVM four
  times (25, 28, 70 and 258 s — the long ones include the kernel's
  nix build), TCG twice (78, 77 s); 17 stages each; `sweep ok — 2,176
  processes born and exited in one boot at a 2,048-slot table`; no
  `proc: exit sweep` line on any wire.
- **The other gates** on the same kernel: churn 8 stages (KVM, TCG),
  smp-stress 19 (KVM, TCG), smoke 38, tier1 11, services 15, net-smoke
  47, auth 33, mem-pressure 14 — every one its usual count.
- **With the reverse-map assertion in the kernel** (`5517368`): the std
  gate under KVM twice and TCG once, 17 stages, `sweep ok — 2,176` each;
  churn 8 and smp-stress 19 under KVM and TCG; smoke 38, tier1 11,
  services 15, net-smoke 47, auth 33, mem-pressure 14 under KVM; the
  assertion never fired on any of them.  `cargo xtask test` 1,400
  passed.
- **The heap**: the kernel's per-exit marker line
  (`churngate: heap exit <used> <total>`) grew by 128 bytes at 2,026 of
  the 2,039 sweep exits in the RED capture — the husk's name and user;
  it is unchanged at 2,162 of 2,175 in the GREEN capture (the rest are
  the heap's own growth events, the same ones in both).
- **Host**: the x86_64 crate's 217 tests (five more than before; 60
  loops of the proc tests at eight threads and 15 of the whole binary
  without a failure); `cargo xtask check` clean; the clippy legs at
  their usual counts; `cargo xtask test` 1,399 passed, 0 failed, 55
  binaries.
- **Pin advance**: the boot line `kstack: slots=2048 slot=0x8000
  guards=2048` is unchanged in shape.

# Deviations

1. **Two fixes came first, each its own commit** — the plan's risk
   section asked for exactly that if the audit found a reader.  It found
   two (below).
2. **A third fix the audit missed** (commit 3): the contents of a
   returned kernel-stack slot.  `kstack::init` zeroes each slot once, at
   boot, and its promise that every stack "starts from the same state
   the page allocator's zeroed pages used to give" held only while no
   slot was used again.  Found while writing the list of what a husk
   owns into this summary.  The same function cleared the slot's bit
   inside a `debug_assert!`, which a release build does not evaluate:
   there, no slot ever came back.
3. **The gate kernel's table is 2,048, not 512.**  The plan's fifth
   truth and its task 5 speak of "the default 512-slot profile".  The
   flake's `kernel-x64` — the kernel every x86_64 image gate boots — is
   built with `q35churnshell`, whose `dev_churn` makes `MAX_PROCS` 2,048
   (the `churngate: heap exit` lines in every capture say so).  The
   requirement (STD-K01) says "more than 2048 under the churn profile"
   and was right; the leg forks 2,176.  The 512-slot table is the host
   test's (512 + 100 births and deaths through `reap`).
4. **The leg is a typed rc function, not "a shell loop typed by the
   driver … until a std program can fork".**  A loop needs `i=0`, and `=`
   typed at rc's prompt does not arrive where it was typed (plan 09-01's
   finding).  A function that forks twice at every level needs no `=`:
   `fn f {if(~ $#* 0) echo spawn; if not {f $*(2-); f $*(2-)}}`, then
   `f` with eleven words and again with seven.  (A first attempt shrank
   one CHARACTER per level through `$1(2-)` and printed two leaves
   instead of sixteen: rc gives an empty word for that.  The argument
   LIST shrinks now.)
5. **The reverse-map assertion landed as its own commit, after the
   first four.**  The plan asks for "a debug check in the sweep" over
   the reverse map; the map is behind the page cache's lock and private
   to `port/src/pagecache.rs`, which is the owner's to approve.  The
   diff was shown in the first record of this plan
   (`09-02-PORT-DIFF.patch`, since removed), proven in a scratch
   worktree, and approved the same day.
6. **A driver fragility of plan 09-01 fixed on the way**: the status
   stage required rc's answer to follow the echoed `echo $status`
   directly; under TCG a tick preempted rc in between and `pick_next`
   printed `sched: switch 3->8` there — a timeout in an old stage, not
   the new one.  The stage lets kernel lines stand between now.

# The reverse-map assertion (`5517368`, the owner's approval)

One read-only query on the page cache, two doc comments brought up to
date, a unit test, and the sweep's assertion:

```rust
// port/src/pagecache.rs
pub fn rmap_count_for(&self, proc_slot: u16) -> usize {
    self.under(|state, _| {
        state.rmap.values().map(|entries| entries.iter().filter(|entry| entry.proc_slot == proc_slot).count()).sum()
    })
}

// x86_64/src/proc.rs, the first thing free_dead_slot does
#[cfg(debug_assertions)]
if let Some(cache) = crate::pagealloc::page_cache() {
    let left = cache.rmap_count_for(slot);
    debug_assert!(left == 0, "proc: pid {pid} left {left} mappings in the reverse map");
}
```

Asked BEFORE the process table's lock is taken, never under it (the
reverse map is behind `PAGE_CACHE`, rank 20; the evictor holds it on its
way to `PROC_TABLE`, rank 50), and only where debug assertions are
compiled — the profile the gates boot.  The module docs it corrected
said a table slot "is one process for as long as the table lives".

# Findings for the phase

1. **A TLB shootdown waits for every CPU's ack**
   (`port::smp::request_shootdown` is synchronous).  Any spin that runs
   with IRQs masked and waits on another CPU must service it —
   `poll_shootdown_if_pending`, as every lock loop does.  The arm's wait
   is the first spin in the kernel that is not a lock's; without the
   poll it and an arm's evictor would deadlock (a cycle: the arm waits
   for the ack, the leaver for the arm).
2. **Every x86_64 image gate runs the churn profile's kernel.**  A
   profile-specific number (the table's size, the heap marker) is in
   every capture; the "default" 512-slot build is not what the gates
   boot.
3. **The kernel's per-exit heap residue was 128 bytes** — the name and
   the user each husk kept — and is zero now (the marker line, flat
   across 2,176 exits).
4. **A capture read back by an expect driver has no CR in it**: Tcl's
   file channel translates CRLF and CR to a newline by default.  Patterns
   matched against the live stream keep `\r+\n`; patterns over the file
   must not require a CR (the first sweep count read 0 for 2,176).
5. **The churn driver set its child's parent after making the child
   schedulable** (commit 1): a child that exited at once posted its
   record to no parent, and the driver's wait ran to its watchdog.  A
   race of `dev_churn` only.

# Task 1 — the audit (recorded before any edit, 2026-11-30)

Read in full for this: `x86_64/src/proc.rs` (4,888 lines), `maplog.rs`,
`kstack.rs`, the exit/await/rfork/brk/sem paths of `syscall.rs`, the
exec kill path of `exec.rs`, the churn driver, the trap and SMP hooks;
`port/src/proclog.rs` (the log's protocol, `new`, `take`, `Drop`),
`pagecache.rs` (the reverse map), `palloc.rs` (`free_frame`).

## What a Moribund husk still owns where `reap_moribund` runs

`exit_tail` (syscall.rs) has already, before the hand-off swtch:

- detached the fd group (`release_fd_group`: the last sharer drains and
  close-dispatches every chan);
- `rendez_remove`: the pid is off its rendezvous group;
- `free_user_mappings`: taken the mapping log under `PROC_TABLE`, walked
  it (each leaf cleared, then the frame released — an RFMEM-sharer's
  only when it is the last), removed every reverse-map entry of the
  slot (`cache.remove_proc_rmaps`), unlinked the user half, freed the
  intermediate tables, dissolved the RFMEM family membership
  (`rfmem_leave`), dropped the segment map and the byte source;
- emptied `argv`, `wait_records`, `note_queue`, and swapped the pgrp,
  env and rendezvous handles and slash/dot for the shared singletons
  (`sweep_husk_payloads`);
- set `Moribund` and posted the wait record to the parent.

So at `reap_moribund` the husk owns exactly:

1. **its table slot** — the static `Option<Proc>`: 3,136 bytes (measured
   on the host), two 832-byte FPU images, the note and errstr buffers
   and the switch context most of it; the default table is 1.53 MiB of
   `.bss`, the churn profile's 6.1 MiB;
2. **the PML4 page and the kernel-stack slot** — the deferred reap
   record; freed there today;
3. **four heap allocations**: `name`, `user`, and the retained capacity
   of `note_queue` and `wait_records` (emptied, not freed);
4. **four references to the shared empty groups** — refcounts only;
5. **a fresh, empty mapping log** — `take()` left `ProcLog::new()`
   behind, which is lazy (no frame until an insert), so nothing;
6. *(added after the first writing)* **the frames on its kernel
   stack** — the slot was never zeroed on its way back.  Commit 3.

The sleep state (`sleep_until`, `alarm_at`, `cons_waiting`) may be
stale on the husk; `tick_timeouts` and `cons_input_wake` reach a husk
through `wake_locked`, which sets `wake_pending` and enqueues only a
`Blocked` proc — a husk never is one. `push_note` refuses `Moribund`.
A pid-keyed registry (`SEM_WAITERS`, pipe waiter lists, the cons
readers) can hold a dead pid only harmlessly: `next_pid` is monotonic,
so a stale pid never names a later process. No entry of the husk's
remains in the reverse map: it is removed before the slot could be.

## Every reference to a `Proc` that can outlive `PROC_TABLE`

Only `proc.rs` touches the table (verified: no other file names
`PROC_TABLE` outside comments; `port/` cannot see it and works through
pid-keyed hooks).

| # | Reference | Verdict |
|---|---|---|
| 1 | `Proc.parent: *mut Proc`, set by `rfork_copy`, dereferenced by `post_wait_record` under the lock | **Hazard.** A parent that exits before its children leaves every child's `parent` pointing at its slot. Today the pointer still names the husk (the record is posted into a dead proc: a leak). With reuse it names a freed `Option` (use-after-free on `None`) or **an unrelated new process, which receives a foreign wait record**. Fixed, commit 1. |
| 2 | `rfmem_family_members` → `Vec<*mut Proc>`, mutated by `rfmem_brk_set` after the lock drops | **Hazard, already latent.** A member that exits on another CPU between the snapshot and the use is written to through the pointer: its user half has been unlinked, and after that CPU's reap its PML4 page is freed — PTEs are then written into a page the allocator may have handed out again. With reuse the slot can hold an unrelated live process, whose break and page table the arm would then edit. Fixed, commit 2. |
| 3 | `pick_next`'s `*mut swtch::Context`, returned after the lock | Safe. Set `Running` + `on_cpu` under the lock; only the CPU that runs a proc can make it `Moribund`, and only that CPU sweeps it, from its scheduler stack. |
| 4 | `Mach.current_proc`, `ProcGuard`, the handlers' `&mut Proc`, the FPU owner | Safe. The owning CPU only; `release_left_proc` consumes the pointer before `reap_moribund` runs, on the same stack. |
| 5 | The churn driver's `child.parent = current_proc()` (`dev_churn`) | Hazard 1's shape. Fixed with it. |
| 6 | `dump_proc_states` reading `p.parent` under the lock, with a range check against the table | Adapts with 1. |
| 7 | Port hooks (`devproc`, `devcons`, `devpipe`, `devmnt`, `devip`'s waker) | Safe: pids and the calling proc only. |
| 8 | The log's lock-free readers (`ProcLog::get`/`remove`) | Safe. On another proc's log they run only under `PROC_TABLE` (the evictor); the rest are the owner's own CPU. The taken log is dropped after the lock, by the owner, alone. |

Two rules the sweep keeps, found on the way:

- **Nothing may take a frame under `PROC_TABLE`** (the frame allocator
  runs the evictor, which takes `PAGE_CACHE` (20) below it), and a log
  insert takes `PROC_TABLE` itself. Giving a frame back is legal there
  (`PAGE_ALLOC` is 70), but the husk's `Proc` is dropped AFTER the lock:
  the slot is `None` the moment the lock releases and nothing can reach
  the taken value.
- **The reverse-map check cannot run under `PROC_TABLE`**: the reverse
  map is behind `PAGE_CACHE` (20). It runs before the lock is taken,
  in the ascending order the evictor itself uses.

## What the audit made the plan do

- Fixes first, each its own commit: the parent by table slot and pid
  (`ParentRef`), found under the lock at the one place it is used; and
  an arm count that an RFMEM member's exit (or exec) waits out before it
  touches its own mappings.
- The reap record carries the slot and the pid.
- `rfork_clone`'s mid-copy unwind frees the child's slot at once: that
  child is freed in place and never reaches a CPU's reap slot.
- The reverse-map assertion asks the page cache through one read-only
  query; `port/src` is the owner's, and it landed with the approval
  (`5517368`).
