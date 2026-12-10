# Phase 9: Milestone STD - libstd_r9 Native Standard Library - Context

**Gathered:** 2026-11-29
**Decided:** 2026-11-29 — the owner answered all ten questions below
(D-01 to D-10); the plans come next.  Three went against the
recommendation and say so: D-04, D-05 and D-07.
**Amended 2026-12-06** — the owner's word reversing the `a.out`-only
decision (D-21): r9-built programs are ELF64, and the kernel loads them
itself (plan 09-18, STD-K06).  The decisions and the paragraphs below
that name the converter, or `a.out` as the only format, say what was
true when they were gathered.
**Amended 2026-12-08** — plan 09-19's four defaults and D-22 (the
overlay lint's signature directories: `std/src/os/fd` and `std/src/os/r9`,
no new floor module).

Research: `09-RESEARCH.md` beside this file (four read-only passes over
`main` at `b557cad`, and a `std` program built in scratch and booted on
r9).  The owner's word that started the phase: "start the Rust `std` for
r9" (2026-11-29), on the decision of the same day that the std comes
before Phase 6 and factotum is its first consumer (Phase 6's `06-CONTEXT.md`,
D-03).

## Phase Boundary

The roadmap's goal: "A Rust program using ordinary `std` builds for r9,
runs as an `a.out` without `#![no_std]`, and uses files, networking,
threads, processes, time and environment through Plan 9 primitives."
Seven requirements, STD-01 to STD-07 (`.planning/REQUIREMENTS.md:111-121`);
the exit gate, "Test suite for `std` passes; idiomatic Rust binaries run
without `#![no_std]`".  Depends on Phase 5 (at its fourth stop, approval
pending).  Runs before Phase 6: factotum is built on it there as its
first consumer.

**In, by requirement:** a Rust program built for an r9 target, converted
to `a.out` by `xtask/src/elf2aout.rs`, loaded by the kernel (01);
`std::fs` over the mounted 9P tree (02); `std::net` over `/net/tcp` and
`/net/udp` (03); `std::thread` and `std::sync` over `rfork(RFPROC|RFMEM)`
and `rendezvous` (04); `std::process`, `env`, `io` and stdio over
`rfork`+`exec`, pipes and `/env` (05); `std::alloc` and `std::time` over
`sbrk`, `RDTSC` and a wall clock (06); a test suite under multi-CPU
(07).

**What no STD requirement named, added by the decisions of 2026-11-29**
— the kernel work without which the std is a toy, now STD-K01 to
STD-K05 in `.planning/REQUIREMENTS.md`: the exit sweep (process-table
slots reused), a wall clock on x86_64 and `#c/bintime`, the `segattach`
family armed, TCP and UDP over IPv6, and the manifest's way to stage an
r9-built program (D-02, D-04, D-05, D-07).

**Out of this phase** (as today): the POSIX layer (IG-L01 forbids it);
the ring `segattach` was amended for (Phase 6's D-12, whose syscall half
moved here by D-04); a Rust libc; the Track P programs, factotum
included (Phase 6, Phases 10 to 12); a native toolchain (Phase 15);
self-hosting.

## What exists today, in one paragraph each

**A `std` program has run on r9** (`09-RESEARCH.md` §1): upstream `std`
with eight dispatch edits and ten new files overlaid on the pinned
sources, a custom target (`"os": "r9"`), `cargo -Zbuild-std`, a 109-line
converter and a 56-line linker script.  `println!`, `Vec`, `HashMap`,
`env::args()`, `process::id()`, `eprintln!`, the heap through `brk_`, and
an exit code that reaches rc's `$status`.  All of it in scratch; none of
it is the committed shape.

**The kernel's ABI** (`§2`): Harvey's wire contract (number in BP,
arguments at SP+8, `SYSCALL`, result in AX, `errstr` on failure); 35 of
55 syscall slots; a.out only; `rfork(RFPROC|RFMEM)` shares the heap by
physical page and keeps stack and Tos private; no TLS mechanism of any
kind; process slots never reused; no wall clock on x86_64.

**Three facts that shape the design**, each verified in the kernel:

- the top eight bytes of every process's private Tos page are written by
  nothing — thread-private storage with no syscall (`§2.6`);
- `exits(msg)` is the only exit, and `await` the only wait — the slice
  showed a numeric code spelled in the message reaching rc as `$status`
  (`§1`);
- an exited process keeps its table slot forever: "a boot-session fork
  BUDGET, not a concurrency bound" of 512 (`§2.5`).

**The toolchain** (`§4`, `§5`): rustc accepts an unknown OS name; `std`
does not compile for one without arms in four places; cargo takes
build-std's sources from the sysroot's `library/` or one environment
variable; a `std` crate must stay out of the kernel's Cargo workspace;
the image manifest cannot stage an r9-built file at a new path;
`elf2aout` does not exist.

## Decisions (the owner's, 2026-11-29)

Each was put as a question with a recommendation; the owner's answer is
the decision.  Three went against the recommendation and say so: D-04,
D-05 and D-07.  The numbers are this phase's own, as the other phases'
contexts number theirs; another phase's decision is named with its phase.

**D-01 — `std` is upstream `std` with an r9 overlay.**  A custom target
(`x86_64-unknown-r9`, `"os": "r9"`, no `target-family`); the r9
backends as a tree under `sys/src/libstd_r9/` that nix overlays onto a
copy of the pinned `rust-src`; `cargo -Zbuild-std=std,panic_abort
-Zbuild-std-features=compiler-builtins-mem`; then `elf2aout`.  Plan 9
syscalls directly: no libc, no POSIX layer — IG-L01 as written, and the
mechanism the slice proved.  What `libstd_r9` is, settled: the r9
target's `std` — upstream plus the overlay — with the raw syscall layer
and the entry point inside the overlay itself.  A compiler fork and the
unix route (a libc) are not taken.

**D-02 — Phase 9 carries its kernel prerequisites as leading plans.**
Each is its own commit with its gate, recorded as requirement rows
amended before planning (STD-K01 to STD-K05 in `.planning/REQUIREMENTS.md`):
the exit sweep first, then the clock, then `segattach`, then IPv6.  A
separate phase was the alternative; not taken.

**D-03 — Thread-local storage is software, through the Tos page.**
`has-thread-local: false`.  Each thread finds its table through the
pointer in the top eight bytes of its own Tos page — the private page
the kernel already gives every process, whose top eight bytes nothing
writes (x86_64 `[USTACKTOP − 8, USTACKTOP)`; the aarch64 address is
research item 3).  This is an r9 ABI convention; a kernel test pins
that nothing seeds those bytes and that `rfork` keeps the page private.
`std`'s key-based thread-locals run on it.  No syscall, no kernel change.
STD-04's "TLS via `%gs` / `FS_BASE`" is amended to say so.  Native TLS
(the kernel saving FS_BASE and TPIDR_EL0, a syscall to set them) stays a
recorded option for later.

**D-04 — `segattach`, `segdetach` and `segfree` join the table now.**
*(Against the recommendation to leave them to Phase 6.)*  The owner's
amendment of Phase 6's D-12 moves forward: slots 30, 31 and 32 are armed
in this phase, and the std uses them for thread stacks and large
buffers (STD-K03).  Their semantics are this phase's to define, in the
plan that arms them: an attached segment is a named, page-aligned range
at a chosen address, private or shared per the `rfork` rules, freed with
the process; a guard page is an address the segment leaves unmapped.
The ring they were amended for stays Phase 6's.  IG-D03's lock record
carries the dated row (PROJECT.md).

**D-05 — The clock and IPv6 both come forward.**  *(Against "the clock
forward, IPv6 stays".)*  Phase 9 reads the RTC on x86_64 (Phase 6's
D-13), serves `#c/bintime` (STD-K02), and brings TCP and UDP over IPv6
into the stack (Phase 6's third wave, STD-K04), so STD-03's IPv6 leg
and STD-06's `SystemTime` are both met here.  Dial text is the
kernel's — unbracketed — unless the IPv6 plan makes the bracketed form
parse too.  Phase 6 keeps discovery and its venue.

**D-06 — A Rust process spells its exit code in its exit message.**
0 is the empty message; any other code its decimal.  A message that is
not a number is a failure whose text `ExitStatus` carries; `await` is
the wait.  Shown end to end in the slice (`process 5 exited: "7"`, then
`$status` is `7` in rc).  Every Rust program on r9 shares it; libtest's
child exits 50 on it.  STD-05's "`#c/wait` or `/proc/<pid>/wait`" is
amended to `await`.

**D-07 — r9-built programs enter the chain image.**  *(Against a
dedicated gate image.)*  The chain image — the one every x86_64 shell
gate boots — gains this phase's Rust programs as manifest members, and
the default image stops being all-Harvey.  The manifest's `rust` entry
learns to stand at a new path (no `replaces` needed when no Harvey
member occupies it), with the provenance check extended so a Rust
member must be built from this tree (HARN-05 amended; the dated row in
PROJECT.md).  Harvey binaries are still never replaced by this phase.

**D-08 — The unsafe policy takes the kernel's shape for the userland
runtime.**  Per-module `forbid(unsafe_code)` under
`sys/src/libstd_r9/`, with the floor modules named — `raw` (the syscall
wrappers), `rt` (the entry point and the thread start), `tls` —
`[lints] workspace = true`, `undocumented_unsafe_blocks = deny`, every
block listed in `UNSAFE-AUDIT.md`.  The overlay's files, compiled inside
`std` where the workspace lint cannot reach, are audited by the same
list.  A new floor module is the owner's approval, as in `port/`.

**D-09 — Both architectures, x86_64 first.**  The target spec, the
stubs and the gates for x86_64 lead; aarch64's target, its `SVC` stubs,
its Tos-page address and its own gate close the phase — the std's second
proof.  New gates run at `-smp 2` on q35 and virt.

**D-10 — "The std test suite" is r9's own tests of every backend plus
the upstream files that build.**  r9's tests of fs, net, thread, sync,
process, env, time and alloc run by libtest in the guest under `-smp 2`;
the upstream `library/tests` files that build for r9 run too, each
file's result recorded (passes, or why not applicable).  libtest's
subprocess-per-test needs the exit sweep (D-02), `Command::output()` and
D-06.

**D-11 — `#c/bintime`'s numbers are in the processor's native byte
order.**  *(The owner, 2026-11-30, on plan 09-04's diff: "the
endian-ness is processor dependent. x86_64 should follow its native
byte-order which I believe is little-endian, but please verify first and
also check what aarch64 native endian-ness is.")*  Verified before it was
written: x86_64's target is `target-endian: little` and the architecture
has no other; aarch64 runs little-endian at both exception levels — the
kernel's entry only ORs the cache and MMU bits into `SCTLR_EL1`, never
its EE or E0E, and the user frame's processor state is seeded zero.  The
donor's code writes little-endian too (`vlong2le`); its manual page
alone, and STD-K02's first wording, said big-endian.  STD-K02 amended;
the plan's reader and writer agree by construction (`09-04-SUMMARY.md`).

**D-12 — `#c/bintime`'s writes are a feature to build soon.**  *(The
owner, 2026-11-30: "The donor lets a write set the time as a feature, we
just havn't implemented that yet, though we can and should soon.")*  The
donor's three writes — set the time, trim it over a period, set the
frequency interpreted for the ticks — are not served by plan 09-04: the
file is read-only and says so.  The plan that carries them is to be
placed; plan 09-10 (`std::time`) is the nearest, and the RTC anchor is
the one thing a write would move.

**D-13 — aarch64's gate leg waits for plan 09-14.**  *(The owner,
2026-11-30, on plan 09-05's report: "aarch64's leg waits for
09-14".)*  STD-K03 stands ticked with its note: the family is host-tested
on aarch64 and every aarch64 gate is green; the leg that calls it from a
program waits for the userland target 09-14 brings.

**D-14 — `attach.rs` lives in `port/src`, once.**  *(The owner: "lift as a
diff is fine no copies".)*  The per-architecture copies are one module —
nothing in it is the architecture's.  The lift is shown as a diff first
and proven in a worktree (`09-05-PORT-DIFF.patch`); the two copies go.

**D-15 — Plan 09-10 carries the `#c/bintime` writes (D-12).**  *(The
owner: "plan 09-10 carries the `#c/bintime` writes (D-12)".)*

**D-16 — Lazily shared segments get their own plan, next, before plan
09-06: plan 09-05b.**  *(The owner, 2026-11-30, in two rounds of
questions; the second after the codebase map and the graph were rebuilt
— "We need to update the codebase map and graph, then after considering
that new data, re-present these questions"; and the same day, "call the
lazy plan 09-05b".)*  What replaces the eager fork sweep of `9c8411e`:

- the page map is a frame-backed table of the mapping log's kind
  (`port/src/proclog.rs`), keyed by page index — nothing of it from the
  heap;
- it is lock-free THROUGHOUT: a page's first appearance takes no lock —
  a lock-free insert in the table itself, new `unsafe` in `ds/src/tpht`
  (the one unsafe-holding module), every diff shown first;
- `segfree` on a shared segment frees for every sharer: the entry leaves
  by a lock-free removal, each holder's mapping and leaf go with the TLB
  shot down as the evictor does — modelled on the evictor, which works
  from the reverse map attached pages never enter, so the segment keeps
  its own list of holders;
- the reference count is the RFMEM frame table's (`SHARED_PAGES`): the
  segment holds one reference, each holder's mapping one, the frame
  frees at the last; a first touch racing a `segfree` is closed by one
  re-check after the mapping is recorded.

The owner's tell in that round is honoured in the records: the kernel
heap is not fixed — it has grown by extents since `23b863f` (x86_64
only; aarch64 publishes no supplier).  The two comments that still said
otherwise — the HeapAlloc paragraph of `port/src/smp.rs` and the note in
`port/src/globalalloc.rs` — are corrected now, as a diff
(`09-05-PORT-HEAP-DIFF.patch`), not with the plan.

**Carried, not re-asked:** the `port/src` rule is the standing one —
diff-first, the diff shown before each edit; Phase 9's `port/src` edits
are many in the IPv6 plan and few elsewhere.  Phase 4's D-16 and D-27
stand; Phase 6's D-03 (the std first) is this phase's reason;
IG-D02, IG-D04 locked; IG-D03 carries its new dated row (D-04).

**D-17 — The shared reference count's home is `SHARED_PAGES`, as an
ordered map.**  *(The owner, 2026-12-01, answering plan 09-05b's first
reading — "Make it a `BTreeMap`".)*  D-16's count stays in the RFMEM
frame table, and the table stops being a linear `Vec`:
`SharedPages.map` becomes a `BTreeMap<u64, usize>` on both architectures,
in plan 09-05b, as its own commit.  Why: the `Vec`'s scan is sized for
"a handful" of RFMEM pages (`aarch64/src/proc.rs`'s own comment), and a
lazily shared segment holds one entry per touched page — n pages cost
n²/2 comparisons across their touches and as much again at release; 2 GiB
is 1.4 × 10¹¹.  `share`, `share_new` and `release` keep their meanings and
their lock (`rfmem`, VmShared); a share and a release cost no scan.

**D-18 — "Lock-free throughout" is the first appearance's, not the
structure's.**  *(The owner, 2026-12-01, answering the plan's second
reading — "a first appearance takes no lock unless the table must grow;
while it is growing, that is one locked step per four appearances".)*  A
page's first appearance takes no lock beyond its home block's while the
table has room.  When the table must change — no table yet, a bank at
its grow percent, a block holding two blocks' worth, the block or the
banks full — the step runs under the process table's lock as the mapping
log's steps do (`inserts_per_step` is 4), and the next appearance is
lock-free again.  What this asks of the table, found while the plan was
written: its steps and `Slot::take` take `&mut self` today only so the
borrow checker keeps a `get` reference from outliving a `take`
(`ds/src/tpht/growing.rs`, `Slot::get`'s SAFETY comment).  In the plan
they take `&self`, the consumer's lock is the exclusivity, Miri is the
proof, and the rule that replaces the borrow checker's — a step holds no
`get` reference across a `set` or a `take` — is written where that
comment is.  A lock-free growing table, the structure too, is not this
plan's.

**D-19 — CI runs no test leg under `dev_churn`; the churn-cfg tests run
locally as needed.**  *(The owner, 2026-12-01 — "don't worry about running
dev_churn in CI, we can run that locally as needed".)*  The question
`e4127fa` left open is closed: port's tests under the churn cfg (268 on
2026-12-01) are a local step when a change touches the waiter sets, not
a CI job.

**D-20 — The std gap is closed in the kernel: `RFSTACK`.**  *(The owner,
2026-12-05: "The std gap needs to be closed in the kernel.")*  A scoped
thread's borrow of a local of the stack it was spawned from was a copy:
a thread is a fork, and the fork copied the stack while it shared the
heap and the statics.  `RFSTACK` (r9's own, `1 << 19`) shares the parent's
stack pages with the child — the Tos page excepted, on x86_64 — and starts
the child on the stack pointer of its second argument; a page shared this
way is never paged out while either holds it.  Plan 09-16, placed after the
suite's plans and executed before them: its four commits are on the branch
`plan-09-16-rfstack`, and its kernel half is one diff for the owner's word
(`09-16-RFSTACK-DIFF.patch`), as `port`'s rule is.

**D-21 — r9-built programs are ELF64, and the kernel loads them itself.**
*(The owner, 2026-12-06: "I want to reverse my decision on only
supporting `a.out` binaries, as we should execute our rust userland
binaries as ELF64 natively for better metadata and debug handling.")*
IG-D02 is amended by the owner's own reversal, recorded as its dated row
in `PROJECT.md`.  Six answers shape what follows: the loader takes any
static ELF64; a shipped program carries its symbols and no DWARF, and
`cargo xtask symbolize` names a fault's address through them; Plan 9's
`a.out` stays for Harvey's binaries, both formats through one image
table, and `xtask/src/elf2aout.rs` is deleted; factotum is replaced now
(Phase 6's plan 06-01); the std grows — `std::os::fd` and a new
`std::os::r9`, the `unsafe` in the two floors there already, no new
floor module (plan 09-19); and `noise_ik` and the sealed-frame pager are
their own plans, after.  Plan 09-18 is a leading plan like D-02's five
(STD-K06): its kernel half is one diff for the owner's word
(`09-18-ELF64-DIFF.patch`), as `port`'s rule is — landed 2026-12-07 at the
owner's word.  B runs while A's diff waits, since it touches no kernel
byte; C after both are on `main`.

**D-22 — Signature directories in the overlay lint, and plan 09-19's four defaults.**
*(Approved via plan 09-19 on 2026-12-08; landed on `main` 2026-12-08 at the owner's word, `10794b4`..`256908f`.)*
`std::os::fd` must declare upstream's `unsafe fn` signatures (`FromRawFd::from_raw_fd`,
`BorrowedFd::borrow_raw`), and `std::os::r9::fork` declares its own — whose bodies hold
no unsafe operation.  The plan proposed `#![forbid(unsafe_code)]` on those files, but
rustc rejects an `unsafe fn` declaration itself under `forbid(unsafe_code)`, and a
module file's attribute reaches submodules.  `xtask/src/overlay_lints.rs` instead
widens its root from `std/src/sys` to `std/src` and defines `SIGNATURES` (`os/fd` and
`os/r9`): no unsafe operation (`block`, `unsafe impl`, `unsafe trait`, `extern` block)
may appear there; every file under a signature directory says
`#![deny(unsafe_op_in_unsafe_fn)]`, so rustc proves every body holds no unsafe
operation; and a signature directory declaring no signature fails the lint, reviewed
like `FLOORS`.  No new floor module is added (`FLOORS` remains the five).  The plan's
other three defaults stand as built: `fork` takes a closure `FnOnce() -> !` (`rt::fork_under`,
detaching the parent's shared arena via `alloc::left_the_parent()`), `r9-9p` is a
`#![forbid(unsafe_code)]` std crate beside `cmdlib` (socket types get `AsFd`/`AsRawFd`
alone), and `post_service` is the donor's `postfd` (0600, `OCEXEC|ORCLOSE`, returning
the posting `File`, decimal digits alone).

**D-23 — The std's test suite: three decisions for plan 09-13.**  *(The owner, 2026-12-09, on the plan's two findings — a join that never answers a thread that died without its last step, and an exit that leaves its threads: "Suite in chain, rest apart (Recommended)"; "Fix the join inside 09-13"; "Exit ends the threads (Recommended)".)*  The std's own suite is built with the chain's members and staged in the chain image as `/amd64/bin/stdsuite`; upstream's own `library/std/tests` go into a gate image of their own, the suite gate's.  The join is answered in the kernel: `#p/<pid>/ctl` takes the donor's `waitstop` (Harvey's `procstopwait`), and on r9, where there is no stop, the write returns when the process has exited, however it exited.  A program's exit ends its threads: the note `kill` to each, a bounded wait, and — where a thread is left the exit cannot end — the program's descriptors closed, so a parent reading its output sees the end.  The kernel half is five commits on the branch `plan-09-13-kernel` (`aa61f89` the verb, `6dd8fe4` to `2bb29ab` four defects the suite found on the one descriptor table a family's threads share), one diff for the owner's word as `port`'s rule is: nothing of the plan lands or pushes without it (`09-13-SUMMARY.md`).  The word came the
same day ("get both branches merged into main and push"; "and fold the two lines in for deviation 13"): both branches onto `main` at `cc5fc01`, `main`
fast-forwarded to them, the landed tip verified again from a clean worktree, and the two
lines of deviation 13 folded in (`09-13-SUMMARY.md`, "The landing").

**D-24 — Plan 09-14 starts from here; it is executed on another host.**
*(The owner, 2026-12-09, at plan 09-13's landing: "I want to execute plan
09-14 on another host, so make sure you stop before then and record where we
are in the plan so the other host can resume execution right at plan
09-14".)*  Nothing of plan 09-14 is begun.
Its stub (`09-14-PLAN.md`) is the phase's own, written at the phase's
planning, and it is grounded and approved on the host that executes it, as
every plan is: its truths read against `main`, the owner's questions
asked, the plan approved before any of it is built.  What the stub does
not yet hold, each read from `main` at this record:

1. **aarch64's `waitstop`.**  Plan 09-13 put the donor's verb in
   `#p/<pid>/ctl` for the std's join (D-23).  x86_64 has it —
   `x86_64/src/proc.rs`, `Proc::exit_waiter` and `proc_wait_stop`, the wake
   in the exit tail, the host test
   `a_waitstop_writer_is_woken_by_the_exit_it_waits_for` — and aarch64's
   hook refuses: `aarch64/src/proc.rs`, `proc_wait_stop`, answers
   `devproc: waitstop is not on aarch64 until plan 09-14`.
   So on aarch64 today a join of a thread that has not finished answers
   `Err` at once and frees nothing (`pal/r9/rt.rs`, `join` — "the thread's
   end could not be waited for"): its thread may be alive.  Nothing joins a
   thread on aarch64 in the tree — there is no aarch64 std gate, and the
   std programs the arm64 images carry
   (`bigblock`, `elftest`, `perfbench`, `swapstress`)
   spawn none — so nothing is red; the first one that does needs the hook.
   aarch64's exit tail, its `sched` and its wake critical section are its
   own, and its MockStack is not host-runnable: the hook's proof is the
   suite's, in a guest.
2. **What plan 09-13 built for the std, on x86_64 and untried on aarch64:**
   the join through `waitstop`; a program's exit ending its threads
   (`pal/r9/family.rs`, `os::end`, `os::release`); the rendezvous channel's
   packet in the heap; and four kernel fixes made on both architectures and
   held by host tests on both — `pipe(2)` under one lock,
   `fstat`/`fwstat`/`seek` riding a reference, the last sharer's claim,
   `await(2)` taking a note — but run in a guest on x86_64 alone.  The
   suite's pins of them (`stdsuite`: `thread::limit_a_kill_note_…`,
   `process::a_program_that_leaves_a_grandchild_running_ends…`) are their
   aarch64 proof once the suite has its leg; `thrtest` has 25 checks since
   09-13, five of them the join's and the exit's.
3. **The suite on aarch64.**  `stdsuite` and upstream's twenty-eight
   programs are built and run on x86_64 alone
   (`xtask/manifests/amd64/{chain,suite}.toml`, the gate
   `boot-r9-std-suite-x64`, the pins `xtask::std_upstream::PINS`); the
   overlay builds for x86-64 only (`xtask::std_build::build_test` refuses
   another architecture in so many words), and the flake has no aarch64
   std app.  The pins and the budgets for aarch64 are to be measured
   there; x86_64's are the larger of 600 s and eight times a binary's time
   under TCG on two E-cores alone (`09-13-SUMMARY.md`, "The gate").  The
   stub's third truth still stands for the driver's argument lines:
   aarch64's exec takes 32 arguments of 128 bytes.
4. **The Rust factotum and `USER-05`** (Phase 6's D-16, Phase 13's D-07):
   aarch64's `bootfs` and `swap` images still stage Harvey's `hfactotum`
   (`xtask/manifests/arm64/`); they take r9's Rust `factotum`
   (`sys/src/libstd_r9/examples/factotum` — `#![forbid(unsafe_code)]`, no
   crate of the registry) and its `factotumtest` leg once the std reaches
   aarch64, and the tick is the owner's.
5. **The ticks are the owner's:** STD-01 (aarch64's proof), STD-04 (its
   line follows what is built), STD-07 (after aarch64's leg of the suite) —
   REQUIREMENTS' lines and rows say so.
6. **Open and the owner's, to carry** (`09-13-SUMMARY.md`, "What running it
   found" and "The landing"): a note pulls no process out of `rendezvous(2)`
   (`port/src/rendez.rs`, both architectures), so the std's exit leaves a
   parked thread behind and one a killed spawner never named is leaked;
   `fversion` and `mount` still take the fd's chan out of its slot; three
   tests with a bound on time fail on two E-cores beside a busy loop; and
   upstream's `mpsc::stress_recv_timeout_two_threads` is unsteady on
   x86_64 — the landing pass's suite gate was red on it once, in four
   runs — because the kernel counts a sleep in ticks and x86_64's is ten
   milliseconds, so the test's 5 ms `recv_timeout` and its other
   thread's 10 ms `sleep` are one tick each, readied together.  It is
   recorded, not fixed, and CI's suite job runs under TCG and can go
   red on it.  aarch64's tick is a millisecond (`stdsuite`'s
   `support::TICK`), so whether the test is steady there is the
   suite's aarch64 leg's to show.
7. **The evidence is where it was made.**  Plan 09-13's runs, captures and
   scripts are under `target/ap-debug/p9-13/` on the host that built it —
   not tracked, not on another host — and its records name the commits the
   runs were taken at, the pre-landing ones, kept only there
   (`refs/backup/plan-09-13-{kernel,std-suite}-pre-landing`).  The landed
   hashes are in `09-13-SUMMARY.md`, "The landing".

## Specific Ideas

- **The committed slice first (STD-01).**  `sys/src/libstd_r9/` holds the
  overlay (`std/` tree plus the assembler that copies the pinned
  `library/` and applies it — every edit an exact-string insertion with
  its anchor counted, so a moved toolchain fails loudly), the target
  specs, the user linker scripts, and the runtime: `_start`, the raw
  syscalls.  `xtask/src/elf2aout.rs` converts; one xtask command builds a
  program end to end; the gate boots the chain image with the program in
  it and requires its lines (RED pin first).  A Cargo workspace of its
  own under `sys/`, never a member of the kernel's.
- **`restricted_std` goes away by overlay**: `r9` joins the targets
  `std/build.rs` lists as having a stable std, so user programs write no
  feature line for it.
- **`_start` lives in the overlay**, as the other no-crt targets have
  it: `pal/r9` exports the entry point in module assembly, alone in its
  section at 0x200028, so a program links nothing but `std`.  The
  thread trampoline — the child's first instructions on its new stack —
  is beside it.
- **The exit sweep.**  A slot is freed when the exiting CPU has left it
  and the parent has its record — under the table lock, since every
  cross-CPU reader holds it and tests `state != Moribund`.  The reverse
  map and the mapping log must carry no entry of the dead process by
  then.  Pinned by a test that forks the table empty and fills it again;
  the churn profile's 2048 is a gate, not a budget.
- **A thread is a process that shares the heap.**  The parent attaches
  the stack (`segattach`, D-04) with a guard page below it, or takes it
  from the shared heap until that plan lands, and publishes `{closure,
  stack, tls}` in one shared slot under the spawn lock; the child reads
  it, switches stack, writes its table pointer into its own Tos page,
  and runs the closure.  Join is a packet (`Arc`, `Mutex`, `Condvar`) —
  `rendezvous` underneath; the thread-process exits by `exits("")` under
  RFNOWAIT, so no await record competes with the children's (research
  item 2).
- **Keys on the Tos page.**  A fixed table of 256 slots per thread (the
  slice's shape), a global key counter, destructors run by the runtime
  at thread exit in `std`'s two-round contract.
- **Parking on `rendezvous`.**  The futex-shaped `Parker`: the waiter
  parks on a per-packer tag; a timeout is a waker — `sleep` is
  note-interruptible and `rendezvous` is not, so the timed wait sleeps
  on a flag and the unparker posts it a note.
- **The filesystem needs no `Dir` in the kernel.**  `stat(5)` records
  decoded in the std; `dirread` is directory reads through `pread`.
- **The network as conversation files.**  `TcpStream::connect`:
  `/net/tcp/clone`, read the number, `connect` on ctl, `data` for I/O;
  `TcpListener::accept` is an open of `listen`, then `remote` for the
  peer; UDP in `headers` mode.  Dial text is the kernel's: unbracketed
  IPv6.  Two pipes drained at once is two threads.
- **`Instant` from the TSC**, calibrated once against `sleep` — or the
  kernel writing `tos->cyclefreq` (it computes the rate and publishes
  it nowhere; one line of `x86_64/`), which is the Plan 9 way.

## Deferred Ideas

- Native TLS (Q-03's alternative) as a later optimisation with its own
  decision; a larger descriptor table than 32 when a gate needs it; the
  console's dropped characters on the input path (the slice's 31-
  character line) as a kernel defect to record; unwinding; a faster
  allocator than dlmalloc.

## Canonical References

- Phase definition: `.planning/ROADMAP.md` (Phase 9), `.planning/REQUIREMENTS.md`
  (STD-01 to STD-07), the order decision (Phase 6's `06-CONTEXT.md` D-03).
- The design text: `.planning/intel/constraints.md` (IG-D02, IG-D03,
  IG-D04, IG-L01), `.planning/r9-implementation-guide-amended-v3.md`
  (§2, §8, §9), `.planning/r9-architecture-and-code-v4.md` (§8), the two
  v3.0 documents in `docs/` (which outrank everything where they differ,
  and say of the std only that `a.out` is sole, the syscall list closed,
  and `elf2aout` in-tree).
- The kernel as it stands: `09-RESEARCH.md` §2, with its anchors.
- `std` as it stands: `09-RESEARCH.md` §4, with its anchors into the
  pinned sources.
- Policy and audit: `UNSAFE-AUDIT.md`, `.planning/PROJECT.md` (the locked
  decisions, the standing rules), `.planning/STATE.md` (the standing
  rules as applied).
- What earlier phases left: `.planning/phases/05-…/05-OWNER-STOP-4.md`
  (Phase 5 at its stop), `.planning/phases/06-…/06-CONTEXT.md` (D-03,
  D-09, D-12, D-13), `.planning/milestones/v3.0-phases/01-…/spikes/S6-FINDINGS.md`
  (the first Rust a.out on r9).

## Research must confirm (before the plans)

1. The exit sweep's true extent: what in the page cache's reverse map,
   the mapping log and the frame store still names a dead process's slot
   when its CPU has left it, on both architectures.
2. Whether RFNOWAIT children are reaped without an `await` once slots
   are reusable — the thread design relies on it.
3. The Tos page on aarch64: its address, and that its top bytes are as
   free as x86_64's.
4. What `std`'s `fs` backend needs of `stat(5)` that the kernel's writer
   does not give (mtimes are always 0; `DMAPPEND` and `DMEXCL` are not
   defined).
5. How much of upstream `library/tests` builds for r9 once the backends
   land (Q-10's list).
6. What factotum needs of `std` first (Phase 6's D-03 left it to this
   phase): the `p9sk1` protocol over files, a factotum's RPC, the
   `/proc` devices it reads.
