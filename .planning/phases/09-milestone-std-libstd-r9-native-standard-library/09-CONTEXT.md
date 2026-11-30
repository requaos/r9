# Phase 9: Milestone STD - libstd_r9 Native Standard Library - Context

**Gathered:** 2026-11-29
**Status:** DRAFT for the owner's discussion — every decision below is a
question with a recommendation; none is taken.  The plans come after the
owner answers them.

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

**What the research found this phase must add that no requirement
names** — the kernel work without which the std is a toy: the exit
sweep (process-table slots reused), a wall clock on x86_64 and
`#c/bintime`, and the image manifest's way to stage an r9-built program.
Each is the owner's to place (Q-02, Q-05, Q-07).

**Out of this phase** (as today): the POSIX layer (IG-L01 forbids it);
`segattach` and its ring (Phase 6's D-12 — Q-04); TCP and UDP over IPv6
in the stack (Phase 6's third wave — Q-05); a Rust libc; the Track P
programs, factotum included (Phase 6, Phases 10 to 12); a native
toolchain (Phase 15); self-hosting.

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

## Decisions for the owner

Each is the owner's; the recommendation is mine.  "Against" marks where
the planning text or my first reading differs.

**Q-01 — How `std` is built for r9.**  The roadmap leaves it "a planning
decision".
*Recommendation:* **upstream `std` with an r9 overlay** — a custom target
(`x86_64-unknown-r9.json`, `"os": "r9"`, no `target-family`), the r9
backends as a tree under `sys/src/libstd_r9/` that nix overlays onto a
copy of the pinned `rust-src`, `cargo -Zbuild-std=std,panic_abort
-Zbuild-std-features=compiler-builtins-mem`, then `elf2aout`.  Plan 9
syscalls directly, no libc, no POSIX layer — IG-L01 as written, and the
mechanism the slice proved.  The alternative is the unix route Redox
takes (`target-family = "unix"` plus a Rust libc with POSIX semantics):
no std patch to maintain, and a libc to write and keep forever.  A
compiler fork (patched rustc built in nix) is a third way, at hours a
change.
*Against:* nothing; the design text never reconciled "a full Rust `std`"
with "a crate `libstd_r9` whose lib.rs exposes std module re-exports".

**Q-02 — The kernel work this phase carries.**  `std` with threads and
processes cannot run on a kernel whose process table is a per-boot
budget: every thread is a process, and the test harness runs each test in
one.  No STD requirement names a kernel change, and each requirement maps
to exactly one phase.
*Recommendation:* **Phase 9 carries its prerequisites as leading plans**,
each its own commit with its gate — the exit sweep on both architectures
first, then the clock of Q-05 — recorded as new requirement rows
(amended before planning, the D-35 discipline) rather than a phase of
their own.

**Q-03 — Thread-local storage.**  STD-04 says "TLS via `%gs` /
`FS_BASE`"; the kernel offers no way to set either, user GS must stay 0
(the kernel's own `swapgs` contract), and the design's `x86_64/src/mmu.rs`
does not exist.
*Recommendation:* **software TLS through the Tos page** —
`has-thread-local: false`; each thread finds its table through the
pointer in the top eight bytes of its own Tos page, an r9 ABI convention
the kernel already provides and a test will pin; `std`'s key-based
thread-locals on top of it.  No syscall, no kernel change; a load and an
index per access.  STD-04's words are amended.  *The alternative:* native
TLS — the kernel saves and restores FS_BASE (x86_64) and TPIDR_EL0
(aarch64) per process and a new syscall sets it: faster, what the
requirement says, and a syscall joins the locked table for good.

**Q-04 — `segattach` in this phase.**  STD-04 wants "`segattach` stacks
and guard pages"; STD-06 wants "large buffers via `segattach(2)`".  Slot
30 is `None`; the owner's amendment that lets it join the table is
recorded under Phase 6 (D-12), the phase after this one.
*Recommendation:* **Phase 9 does not need it.**  Thread stacks come from
the shared heap (under RFMEM it is one heap); large buffers grow the
break, which reaches USTOP.  Guard pages need a protection change the
syscall list does not have, `segattach` or not.  STD-04 and STD-06 are
amended to say so; `segattach` stays Phase 6's, where the ring needs it.

**Q-05 — The wall clock and IPv6 before Phase 6.**  STD-06's
`SystemTime` reads `#c/bintime`, which does not exist, on a machine whose
`nsec()` says "no RTC"; STD-03's IPv6 dial form meets a kernel that
rejects TCP and UDP over v6.  Both were placed in Phase 6 (D-13, and its
third wave).
*Recommendation:* **the clock comes forward, IPv6 stays.**  Phase 9 reads
the RTC on x86_64 (Phase 6's D-13, an `x86_64/` change), serves
`#c/bintime` (a small `port/src/devcons.rs` change), and `SystemTime`
is met here.  `std::net` parses and prints both dial forms — the
kernel's unbracketed `fec0::15!80` among them — and STD-03's live IPv6
leg is verified where the stack gets it, in Phase 6 (the requirement
amended to say so).

**Q-06 — The exit status convention.**  A Plan 9 process exits with a
message; `std::process::ExitStatus::code()` is a number; libtest's child
exits 50.
*Recommendation:* **the code is spelled in the message** — 0 is the
empty message, any other code its decimal — which the slice showed
end to end (`process 5 exited: "7"`, then `$status` is `7` in rc); a
message that is not a number is a failure whose text `ExitStatus`
carries; `await` is the wait.  Every Rust program on r9 shares it, and
rc shows what it shows today.  *The alternatives:* a tagged message
(`rust:exit=7`, clearer in a log, a token in `$status`), or a numeric
status field added to the kernel's await record (a kernel change on both
architectures).

**Q-07 — How an r9-built program enters an image.**  A manifest `rust`
entry must `replaces` a Harvey file (HARN-05), and the default image
stays all-Harvey.
*Recommendation:* **a gate image of this phase's own** (the chain image
plus its std programs), and a `rust` manifest entry that needs no
`replaces` when no Harvey member occupies its path — the provenance
check extended so a Rust member must be built from this tree.  The chain,
tier, services and other images are not touched until a Track P swap
replaces a Harvey binary by the one-entry-per-commit rule.

**Q-08 — The unsafe policy for the userland runtime.**  The kernel's
policy names `port/`'s floor modules and `ds/`'s two; nothing covers
`sys/src/libstd_r9/`.
*Recommendation:* the same shape — per-module `forbid(unsafe_code)`
with the floor modules named (`raw`, the syscall wrappers; `rt`, the
entry and the thread start; `tls`), `[lints] workspace = true`,
`undocumented_unsafe_blocks = deny`, every block listed in
`UNSAFE-AUDIT.md`; the overlay's files, compiled inside `std` where the
workspace lint cannot reach, audited by the same list.

**Q-09 — Architectures.**  STD-07 says "under multi-CPU"; the success
criteria name q35; every new kernel boot gate runs on q35 and virt.
*Recommendation:* **both in this phase, x86_64 first** — the slice is
x86_64; aarch64 gets its target spec, its `SVC` stubs and its own gate
as the last plans, as the std's second proof.

**Q-10 — What "the std test suite" is (STD-07).**  Upstream's
`library/std` tests number about a hundred files; many need what r9
does not have.
*Recommendation:* **r9's own tests of every backend, run by libtest in
the guest under `-smp 2`, plus the upstream `library/tests` files that
build for r9 — each file's result recorded** (passes, or why not
applicable).  libtest runs each test in a subprocess, which needs the
exit sweep, `Command::output()` and Q-06.

**Carried, not re-asked:** the `port/src` rule is the standing one
(diff-first, the diff shown before each edit — Phase 9's `port/src`
edits are few: `#c/bintime`, whatever the exit sweep needs in the page
cache); say the word if the Phase 5 waiver is wanted again.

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
- **The exit sweep.**  A slot is freed when the exiting CPU has left it
  and the parent has its record — under the table lock, since every
  cross-CPU reader holds it and tests `state != Moribund`.  The reverse
  map and the mapping log must carry no entry of the dead process by
  then.  Pinned by a test that forks the table empty and fills it again;
  the churn profile's 2048 is a gate, not a budget.
- **A thread is a process that shares the heap.**  The parent allocates
  the stack from the shared heap and publishes `{closure, stack, tls}`
  in one shared slot under the spawn lock; the child reads it, switches
  stack, writes its table pointer into its own Tos page, and runs the
  closure.  Join is a packet (`Arc`, `Mutex`, `Condvar`) — `rendezvous`
  underneath; the thread-process exits by `exits("")` under RFNOWAIT, so
  no zombie and no await record competes with the children's.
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
