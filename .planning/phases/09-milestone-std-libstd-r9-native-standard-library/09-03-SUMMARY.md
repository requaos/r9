---
phase: 09-milestone-std-libstd-r9-native-standard-library
plan: 03
subsystem: kernel-proc
tags: [proc, exit-sweep, process-table, kstack, aarch64, smp, gate]
requires:
  - phase: 05
    provides: "the kernel that boots the Harvey chain image at -smp 2 with the deferred moribund reap; the image engine and the gate apps"
  - plan: 09-02
    provides: "the audit, the sweep's shape and PageCache::rmap_count_for"
provides:
  - "the exit sweep on aarch64: a dead process's table slot goes back on the CPU that ran its exit, the last step of the deferred reap"
  - "aarch64's kernel-stack windows: a process's stack lives in its table slot's own window of kernel addresses, mapped when it is built and unmapped when it is swept (aarch64/src/kstack.rs)"
  - "Proc.parent as ParentRef on aarch64; the RFMEM arm count on aarch64"
  - "the aarch64 smoke gate's sweep leg: 640 forks in one boot at the 512-slot table, each one counted"
affects: [09-04 (the next prerequisite), 09-08, 09-11, 09-13 (each thread and each test a process, on both architectures now)]
---

# Plan 09-03 — the exit sweep on aarch64

## Dependency graph

STD-K01's aarch64 half, on plan 09-02's: the same audit, the same two
fixes, the same sweep, and one part x86_64 did not need (the stack
windows, below).  Everything under `aarch64/src` and the gates;
`port/src` is untouched — the reverse-map query 09-02's approval landed
serves both.

# Actuals

actuals:
  tokens: 22000                     # chars/4 over the realized code diff (328e0f9..e3a4b2e)
  tasks: 4
  commits: 4 (+ this records commit)
  plan_head_before: 328e0f9
  plan_head_after: e3a4b2e

tech-stack:
  added: []
  patterns:
    - "A process's kernel address is its table slot's: the stack windows of kstack.rs — what x86_64's arena gives for free, on an architecture that maps each page by hand"
    - "A table slot is reserved (BUILDING) before anything is built in it that needs the slot's own addresses, and the process installed when that stands"

key-files:
  created:
    - aarch64/src/kstack.rs
  modified:
    - aarch64/src/proc.rs
    - aarch64/src/syscall.rs
    - aarch64/src/smp.rs
    - aarch64/src/main.rs
    - aarch64/src/platform/virt/churngate.rs
    - gates/aarch64/smoke-r9.expect

key-decisions:
  - "The sweep mirrors x86_64's exactly: the last step of the deferred reap, on the CPU that ran the exit; the pid checked in every build; the Proc taken under the lock and dropped after it; the log and the reverse map asserted empty first"
  - "A stack's addresses are its slot's (per-slot windows), not a bump allocator's: the bump never came back, so every process born would have cost a kernel leaf for good and left a dead stack's frames mapped"
  - "A window's leaves go valid → invalid → valid only: unmapped at the reap, mapped at the next build, so a reused window never raises break-before-make"
  - "The root table's KZERO + PA alias stays: it is the kernel's lazy direct map, a property of the frame, not of the process"
  - "The leg forks 640, not 2,176: the aarch64 gates boot the virtshell kernel, whose table is 512 (x86_64's chain image boots the churn profile's 2,048)"
  - "The host tests stand the kernel in with mock processes placed in the table directly (no page tables exist on the host): the table's part of the sweep is tested there, the frames and the window by the gates"

patterns-established:
  - "`aarch64/src/proc.rs::test_support`: mock_in_table, empty_table_slot, slot_names, set_state — the table-level host tests' stand-ins (the x86_64 crate's mock-proc doctrine, for what needs no page tables)"
  - "On aarch64 a slot's kernel-stack window is taken down in `reap` and in rfork's unwind before the frames go back; a new site that frees a proc's frames must go through one of them"

requirements-completed: [STD-K01]

coverage:
  - id: T1
    kind: unit
    refs: "aarch64/src/proc.rs tests under qemu: a wait record reaches the parent it names and nobody else; a family member leaves under no arm; slots are used again past the table size (512 + 100 births and deaths through free_dead_slot); the sweep frees a slot only for the pid that died in it; a note to a dead process fails; a wait record after the sweep reaches no one"
  - id: T2
    kind: unit-red
    refs: "with the sweep's last step a no-op, two tests fail — one at the table filling; with the arm's wait skipped, its test fails at the member getting past it"
  - id: T3
    kind: gate
    refs: "boot-r9-smoke: RED once on 8125326 (09-03-RED-task3.log), GREEN twice under TCG, 29 stages"
  - id: T4
    kind: gate-regression
    refs: "tier-1 (12), net-smoke (41), cpu (18), smp-stress (17), mem-pressure (13) under TCG, before and after the sweep — their usual counts"
  - id: T5
    kind: host-suite
    refs: "cargo xtask check; four clippy legs at their usual counts (aarch64 51 on virtshell, virtcpu and virtchurn); cargo xtask test, 1,400 passed"

# Commits

| Commit | What |
|---|---|
| `cfa8aee` | fix(aarch64): a child's parent is named by slot and pid, not by a pointer into the table |
| `6aefd60` | fix(aarch64): a brk arm cannot outlive an RFMEM member's exit |
| `8125326` | fix(aarch64): a process's kernel stack lives in its table slot's own window of kernel addresses |
| `e3a4b2e` | feat(aarch64,gates): the exit sweep — a dead process's table slot is used again |

# Tasks

| # | Task | Status | Notes |
|---|---|---|---|
| 1 | The audit in aarch64's own code | done | below; it made three fixes prerequisites (commits 1 to 3) |
| 2 | The sweep, mirrored | done | `reap` → `free_dead_slot`; the stack window goes down first |
| 3 | The host tests and the gate leg | done | seven tests under qemu (CI's arm runner runs them natively); the smoke gate's leg; RED then GREEN |
| 4 | Records | done | UNSAFE-AUDIT, STATE.md, ROADMAP, REQUIREMENTS, this summary |

# Verification (IG-V01)

- **RED** (`09-03-RED-task3.log`, kept): the smoke gate's new leg on the
  kernel without the sweep (`8125326`: the three fixes, no slot ever
  freed), the virtshell kernel (512 slots), virt at `-smp 2`, TCG.
  Process 512 exits; rc's next fork fails — `rc: try again: proc: table
  full` — and the driver stops on its fatal marker.  503 `spawn` lines
  for 640 forks.  59 s.
- **GREEN** on `e3a4b2e`'s kernel, through the flake app, twice under
  TCG (67 s with the kernel's nix build, 24 s): 29 stages each —
  `sweep (640 processes born and exited in one boot at a 512-slot
  table)`; no `proc: exit sweep` line, no assertion, on any wire.
- **The other aarch64 gates**, before the sweep (on `8125326`'s tree)
  and after: tier-1 12 stages, net-smoke 41, cpu 18, smp-stress 17,
  mem-pressure 13 under TCG — their usual counts.
- **Host**: the aarch64 crate's tests under qemu 81 and 97 at the two
  cfg legs (seven more than before this plan); `cargo xtask check`
  clean; the clippy legs at their usual counts; `cargo xtask test`
  1,400 passed, 0 failed, 55 binaries.
- **CI** (GitHub's arm runner runs the aarch64 host tests natively):
  not yet — none of this plan's commits is pushed.
- **The HVF quick pass** is the owner's, on the Mac (the standing rule);
  not run.

# Deviations

1. **A part x86_64 did not need: the kernel-stack windows** (commit 3).
   x86_64 gives every process a stack out of a boot-reserved arena at a
   permanent alias.  aarch64 bumped eight kernel addresses per process
   and never took the mapping down.  With slots reused, that would have
   left eight kernel leaves onto reallocated frames per process born and
   grown the kernel table for the machine's life — found by the audit's
   first question ("what does a husk still own?"), sized by reading
   `vm.rs`, fixed as its own commit before the sweep.
2. **Three fixes first, not two** — the audit found x86_64's two hazards
   present verbatim and a third of aarch64's own.
3. **The leg is on the smoke gate and forks 640**, where x86_64's is on
   the std gate and forks 2,176: there is no aarch64 std gate yet (plan
   09-14), and the kernel the aarch64 gates boot has 512 slots.
4. **The host tests use mock processes in the table**, not
   `new_user_proc` and `reap` end to end as x86_64's do: aarch64 has no
   host seam for its page tables (it reads the kernel table out of
   TTBR1), so the frames and the window are the gates' to show.
5. **The churn driver's race fixed in passing** (commit 1), as on x86_64:
   it set the child's parent after `exec_into`, which is what makes the
   child schedulable on aarch64.

## Task 1 — the audit (recorded before any edit, 2026-11-30)

Read in full for this: `aarch64/src/proc.rs` (4,289 lines), the exit
path of `syscall.rs`, the three kill paths of `trap.rs` and the
unresolvable-fault kill of `fault.rs` (`exit_tail` is reached from
fault context on aarch64, not only from a syscall), the exec kill of
`exec.rs`, the churn driver, the kernel-table side of `vm.rs`
(`map_to`, `map_phys_range`, `clear_leaf_pte`, `clear_kernel_leaf`,
`retarget_kernel_leaf`, the device-VA bump allocator, `KERNEL_VM`),
and `smp.rs`'s per-CPU reap slot.

### The two hazards of plan 09-02, both present

| # | Reference | Verdict |
|---|---|---|
| 1 | `Proc.parent: *mut Proc` — set by `rfork_copy` (3728) and the churn driver (423), dereferenced by `post_wait_record` under the lock (3134) and by the wedge dump (2367) | **Hazard**, as on x86_64: an orphan's exit would post its wait record into the slot's next occupant once slots are used again. |
| 2 | `rfmem_family_members` → `Vec<*mut Proc>`, used by `rfmem_brk_set` after the lock drops (the multi-member arm maps pages into every member; the lone-member arm only moves the break, through the pointer all the same) | **Hazard**, as on x86_64: a member exiting in the window is written to through the pointer. |
| 3 | `pick_next`'s `Resume::Return(*mut TrapFrame)` / `Resume::Switch(*mut Context)`, returned after the lock | Safe, as x86_64's context: the proc is `Running` with `on_cpu` set under the lock; only its own CPU sweeps it, after the swtch / the `trap_return` that follows. |
| 4 | `PerCpu::current_proc`, `ProcGuard`, the FPU owner | The owning CPU only; `release_left_proc` consumes the pointer before `reap_moribund`, on the scheduler stack. |

### aarch64's own: what a husk still maps

x86_64 gives every process a kernel stack out of a boot-reserved arena
at a permanent alias, so a slot can change occupant with nothing left
behind.  aarch64 builds each process's kernel stack page by page:

- `new_user_proc` takes **KSTACK_PAGES (8) kernel virtual addresses
  from the device-VA bump allocator** (`vm::next_free_device_page4k`,
  one 4 KiB step per page — a plain `fetch_add` on a counter that
  starts at `KZERO + 16 TiB` and never comes back) and maps the seven
  usable pages of a fresh stack there in the kernel table (the eighth
  is the guard, a VA with no leaf); and
- it maps the process's **root page table at `KZERO + PA`** in the
  kernel table, through which every later edit of that table is made.

Neither is torn down.  `free_root_table_and_kstack`'s doc says so on
purpose: "The kernel-side VA mappings … are deliberately NOT torn down:
nobody resolves them again."  That was sound while no slot was used
again and the physical pages were never reused either.  With the sweep
it is not:

- every process born leaves **eight kernel leaves that map the frames
  of a dead stack after those frames have gone back to the allocator** —
  a kernel address onto memory that becomes someone else's (a user
  page, a page table, a heap extent); and
- the kernel table **grows for as long as the machine lives**: one more
  level-2 table page for every 64 processes ever born (the bump never
  reuses an address), 64 bytes per birth for ever.

The root table's `KZERO + PA` alias is different: it is one leaf of
aarch64's lazy direct map — the image pages a fork copies, the mapping
log's frames, brk's growth pages, the pager's zeroing alias are all
mapped the same way (`map_kernel_alias`, `VaMapping::Offset(KZERO)`),
and `map_to` replaces an existing leaf, so an alias is a property of the
physical page, not of the process.  It stays, as the direct map does on
x86_64.

So the aarch64 sweep has a part x86_64's did not: **a process's kernel
stack lives in its table slot's own window of kernel virtual addresses**
— `MAX_PROCS` windows of 32 KiB, reserved once from the bump allocator —
mapped when the slot's occupant is built and unmapped when it is
reaped.  Every leaf then goes valid → invalid → valid, never valid →
valid (no break-before-make question), the window's table pages are
allocated once per slot and never again, and the guard page is the
window's first page, which is never mapped.

Three things make it safe:

- the slot is **reserved** (`BUILDING`) before its window is mapped and
  freed only after the window is unmapped, so no two processes ever map
  the same window, and the unmap runs while the slot is still taken;
- the unmap runs where the reap runs — on the CPU that ran the exit,
  from its scheduler stack, after `release_left_proc` retracted
  `cur_kstack` and `cur_frame` — and nowhere else, bar rfork's unwind,
  which runs on the parent's stack over a child that never ran;
- the pick tripwire compares `cur_kstack` with the proc's `kstack_top`,
  and a reused window has the same top as its last occupant: the last
  occupant's CPU wrote 0 there before the reap, so the comparison still
  says what it did.

A stack's frames come back to the allocator's dirty pool and are
zeroed into the clean pool before the next hand-out (`alloc_clean`), so
a reused window's new pages start zeroed — the property x86_64's
`kstack::free` had to restore by hand.

### The rest of the husk

As on x86_64: `exit_tail` has let go of the fd group, the rendezvous
entry, every user page and page-table entry of the root table, every
reverse-map entry, the log's records, the groups and chans, `argv` and
the two queues.  At `reap_moribund` the husk owns its slot; its root
page and eight stack frames (the deferred reap record, freed there);
the eight stack mappings (above); `user` (its name is an inline array
on aarch64, not a heap allocation) and the retained capacity of its two
queues; four references to the shared empty groups; and a fresh, empty
log.  The churn driver on aarch64 sets its child's parent after
`exec_into` — which is what makes the child schedulable on this
architecture — the same race as x86_64's.

### Rules the sweep keeps here

- `KERNEL_VM` (rank 25) is taken by `map_to` on the kernel table and by
  `clear_kernel_leaf`; both are called with no other lock held (the
  reap runs on the scheduler stack, the construction before the table
  lock is taken for the install).
- The reverse-map question is asked before `PROC_TABLE`, as on x86_64.
- The aarch64 gates boot the `virtshell` kernel, whose table is 512
  slots — the 2,048 of `dev_churn` is the churn profile's.  The leg
  forks 640.
