---
phase: 09-milestone-std-libstd-r9-native-standard-library
plan: 05
subsystem: kernel-vm
tags: [segattach, segments, fault, fork, exec, x86_64, aarch64, gate, raw-program]
requires:
  - phase: 05
    provides: "the per-process address space, the demand pager, the mapping log, the exit sweep's teardown"
  - plan: 09-02
    provides: "free_user_mappings as the one exit path for a process's mappings"
  - plan: 09-03
    provides: "the same on aarch64"
  - plan: 09-01
    provides: "cargo xtask std, elf2aout, the overlay's syscall floor, a rust member in the chain image"
provides:
  - "segattach (30), segdetach (31) and segfree (32) on both architectures, with the donor's semantics (STD-K03): x86_64 9af4f47 + fcb52eb, aarch64 b263d7c"
  - "a shared segment is shared whole at the fork (9c8411e, both architectures)"
  - "attached segments in Segments: class memory or shared, SG_RONLY and SG_CEXEC; demand-zero pages; a read-only page that kills a writing process by name"
  - "the segattach family's gate leg on x86_64 (270b887): /bin/segtest, a RAW program, ten stages in the std gate"
affects: [09-08 (std::thread stacks with a read-only guard page below each — two attached segments per stack), 09-11, 09-14 (aarch64's gate program needs its userland target; its leg waits there)]
---

# Plan 09-05 — `segattach`, `segdetach` and `segfree` join the table

## Dependency graph

STD-K03, executed on both architectures; the leg on x86_64.  Five
commits over `877e772`, pushed at the owner's word the same day — the tip's
CI green, `xtask` 10 of 10 and `gates` 20 of 20:
`9af4f47` x86_64's kernel side, `fcb52eb` its width fix, `b263d7c`
aarch64's kernel side, `9c8411e` the shared-segment fix on both, and
`270b887` the gate leg.  Plan 09-08 (`std::thread`) attaches its stacks through
them; plan 09-14 gives aarch64 the program its leg needs.

## Actuals

- x86_64's kernel side: done, with its own tests through the mock-proc
  seam.
- aarch64's kernel side: done, with host tests through the segment map
  and the log (aarch64 has no host page tables; the paths that map or
  clear a leaf are the gates').
- The gate leg: done on x86_64 (RED kept, GREEN three times).  Not on
  aarch64 — it needs a program that calls the family, and aarch64's
  userland target, entry and stubs are plan 09-14's.
- Two things the first design got wrong, each found by a test or the
  gate and fixed in its own commit: `len` is 32-bit on the wire
  (`fcb52eb`), and a shared segment must share pages touched after the
  fork (`9c8411e`).  Three more the manual page settles against the
  donor's code or the plan's own text — under Findings.

# Task 1 — the design (written before any edit, 2026-11-30; corrected where the execution found it wrong)

Read for this: the donor's `segment.c` (`segattach`, `newseg`, `dupseg`),
`sysproc.c` (`syssegattach`, `syssegdetach`, `syssegfree`, `sysexec`), the
`segattach(2)` page and `libc.h`'s `SG_RONLY`/`SG_CEXEC`; r9's
`Segments`/`classify`/`validate_user_range`, `fault.rs`'s entry on both
architectures, `exec.rs`'s `install_image`/`exec_replace`, `rfork_copy`'s
log walk, `free_user_mappings`, `maplog.rs`'s record encoding, the
`DISPATCH` table and its pins, and the address-space constants.

### 1. What the donor does

- `segattach(attr, class, va, len)`: a free slot among the process's 16;
  `va` rounded down and `va + len` rounded up (zero is an error); with
  `va == 0` a hole is found from the stack segment's base downward, below
  every segment it would overlap; `va >= USTKTOP` or (non-zero and
  rounding to 0) is an error; overlap is `Esoverlap`; an unknown class is
  `Ebadarg`; `attr` keeps only its attribute bits and takes the class's
  type (`SG_BSS` for `memory`, `SG_SHARED` for `shared`); the segment's
  pages are demand-zero; it returns the base.  *(Corrected: the donor's
  CODE rounds `len` alone — `PGROUND(len)` — and so falls short of
  `va + len` whenever `va` is unaligned; its manual page says "va + len
  is rounded up", and r9 follows the page.)*
- Fork: a private segment's pages are copied; a `shared` one is the same
  segment in the child — "inherited by the children … and remain
  untouched across a fork", pages touched after the fork included.
  *(Corrected: the first design shared only the records resident at the
  fork — see Findings.)*
- Exec: a segment with `SG_CEXEC` is released; one overlapping the new
  image is released; otherwise inherited — with its pages.  *(Corrected:
  the donor's `sysexec` keeps every attached segment without `SG_CEXEC`,
  of either class, with no overlap test at all; its manual page says a
  shared one overlapping the new image is released.  r9 applies the
  page's rule to both classes — a survivor overlapping the image would
  map its zero pages over the new text.)*
- `segdetach(addr)`: the segment containing `addr` (never the initial
  stack) goes with its pages.
- `segfree(va, len)`: the frames of the page-aligned span inside the
  segment are released; the range stays valid and fills with zeros at
  the next touch.

### 2. Where the record lives

`Segments` (each arch's `proc.rs`) gains `attached: Vec<AttachedSeg>`:

    pub struct AttachedSeg { pub base: usize, pub top: usize, pub shared: bool, pub ronly: bool, pub cexec: bool }

at most **16** to a process (the donor's `NSEG` is 16 for everything);
the range is a plain pair so the record is `Copy` (`VirtRange` is not).
`classify` answers for the five image ranges first, then the attached
ones.  The class and the attributes are the segment's; the per-page fact
the rest of the kernel needs — the leaf — is the log record's, so:

- **`SegKind` gains two kinds, `Attached` and `AttachedReadOnly`** (the
  plan says one): a record must name its leaf on its own, because the
  fork's copy arm maps by the record's kind, and the evictor, `brk` and
  the residency path all read kinds without the segment list.  Both are
  anonymous: never cached (`mapping_page_key` answers `None`), never in
  the reverse map.  The log's record encoding gives them codes 5 and 6
  (three bits hold them; 7 stays unused, and reads back as a corrupt
  table, not a kind).
- The leaf: `SegKind::pte()` on x86_64 (`Attached` → the read-write
  no-execute leaf, `AttachedReadOnly` → the same without `PTE_RW`), and
  `SegKind::entry()` on aarch64 (`Entry::ro_user_data()`).

`attach.rs`, one file per architecture (`x86_64/src/attach.rs`,
`aarch64/src/attach.rs` — word for word the same), holds the arithmetic
and nothing else: the two classes, the two attributes, the rounding, the
overlap test, the hole search, the three refusals and their errstrs,
exec's division of the list, and the span `segfree` releases.  Nothing in
it is the architecture's; one copy in `port/src` would serve both, and
that is the owner's decision (`port/src` is edited with a diff shown
first).

### 3. The fault path

- **x86_64**: a not-present page in an attached segment pages in zeroed
  with the leaf its kind names.  A write to a present read-only attached
  page reaches the `already_mapped` arm, which kills the process with
  `unresolvable(…, access)`; the arm names the guard instead:
  "write to a read-only segment".  A fetch from an attached page faults
  again once the page is present (no-execute) and dies as an access
  fault, as a fetch from bss does.
- **aarch64**: the same two arms through its own `user_fault`.  The first
  touch maps the read-write leaf, fills the page through it (EL1 cannot
  write through a read-only leaf), and then maps the kind's own.
- `ensure_user_resident` (a kernel read or write through a syscall
  buffer) pages an attached page in with its kind's leaf, and refuses a
  kernel WRITE into a read-only attached page ("usermem: write to a
  read-only segment"), as it refuses a write to text — so `read(fd,
  guard_page, n)` errors instead of mapping the guard writable.
- `validate_user_range` accepts a range wholly inside one attached
  segment.

### 4. Fork, exec, exit

- **Fork** (`rfork_copy`'s walk of the parent's log): a record of an
  attached kind inside a `shared`-class segment is shared — the parent's
  frame mapped into the child with the record's leaf and refcounted in
  the RFMEM table (`rfork_share_mapping`) — and any other attached record
  is copied (`rfork_copy_mapping` maps the copy with the record's leaf).
  `Segments`' `clone` carries the list.  *(Added by `9c8411e`: after the
  walk, every page of each shared-class segment that the parent lacks is
  materialized for it and shared — the whole segment, as the page
  promises.)*
- **Exec** (`exec_replace`): the image's five ranges are known from the
  header before anything is freed (`read_aout` runs first).  The
  attached segments are divided — those with `SG_CEXEC` or overlapping
  any new range are released with everything else; the rest are
  inherited with their pages: their records come off the log and their
  leaves out of the table BEFORE `free_user_mappings` (so their frames
  are not freed), and after `install_image` has built the new tables each
  page is mapped again and its record put back.  `install_image` carries
  the surviving list into the new `Segments`.  (x86_64 builds new tables
  for the new image and tracks their pages; aarch64 keeps the root
  table, and the re-map goes through the active-table helper a fault
  uses, `fault::map_active_user`, now `pub(crate)`.)
- **Exit**: `free_user_mappings` frees every record, attached kinds
  included, and `segments = None` drops the list.  Nothing new.
- **`brk`**: the break must not grow into an attached segment — the
  private arm refuses a growth that would overlap one ("brk: segments
  overlap").  The RFMEM family arm checks the caller's segments (a
  family's members share one segment list by construction).

### 5. The syscalls

| Slot | Call | Arguments | Errors (r9's errstr) |
|---|---|---|---|
| 30 | `segattach(attr, class, va, len)` | 4: `attr`, `class` (a NUL-terminated string in user memory), `va`, `len` | `va >= USTOP` or rounding to 0, an unknown class, `len` rounding to 0: "bad arg in system call"; overlap: "segments overlap"; 16 attached already, or no hole below USTOP: "virtual memory exhausted" |
| 31 | `segdetach(addr)` | 1 | no attached segment contains `addr`: "bad arg in system call" |
| 32 | `segfree(va, len)` | 2 | `va` in no segment, the span leaving it, or a page of an image-backed kind in it: "bad arg in system call" |

- The wire's widths *(corrected by `fcb52eb`)*: `attr` is an `int` and
  `len` a `ulong` in `libc.h` — 32-bit in Plan 9 C on every
  architecture, so the slot's upper half is the C compiler's stack
  garbage and both are masked, as every other handler masks its int-width
  arguments.  `class`, `va` and `addr` are pointers, full slots.
- `va == 0`: the first hole below `USTOP`, from the top down — the
  donor's walk from the stack's base, which in r9 is `USTOP`.
- `segfree` releases the frames of the zero-filled kinds in the span
  (`Bss`, `Stack`, `Tos`, both attached kinds): the leaf goes, the record
  goes, the frame returns (a shared one through the RFMEM pivot); the
  range stays valid and fills with zeros at the next touch.  Image-backed
  pages are the evictor's, so a span that names one is refused.
- The table's pins: x86_64's `other_loud_none_slots_stay_unarmed` lists
  33 (and 9, 10, 36) instead of 30 and 31; a new test on each
  architecture names the three slots and the decision — PROJECT.md's
  dated row of 2026-11-29, the owner's D-04.  aarch64 had no such list;
  its new pin also leaves 33 loud-None.

### 6. The two architectures' differences

The segment list, the syscalls' arithmetic, the fork/exec/exit rules and
the log's kinds are the same code shaped twice (each arch has its own
`proc.rs`); what differs is the leaf, the unmap and the re-map calls, the
first touch's fill (x86_64 fills through the kernel alias; aarch64
through the writable leaf it maps first), and the fault's classification
of a write to a present read-only page: on x86_64 `#PF` with the present
and write bits; on aarch64 a data abort from EL0 with `WnR` on a leaf
that is present.

### 7. The allocator's part

None new: frames come from the seam at the page's first touch and go
back to it at `segfree`, `segdetach`, exec's releases and exit; a shared
class segment's frames are refcounted in the RFMEM table.  *(Since
`9c8411e`: a fork takes a frame for every untouched page of every
shared-class segment the parent holds — the RFMEM bss sweep's cost.)*

### 8. The leg, and what it needs

The leg the plan asks for needs a program that calls the three syscalls
and `rfork`: no Harvey binary in the image does, and std's process and
thread backends are plans 09-08 and 09-11.  So the gate program is a
**raw program** — no std, its `_start` and its syscalls from the
overlay's own floor (`sys/src/libstd_r9/overlay/…/pal/r9/raw.rs`,
included by path), built by the same xtask path as `rhello` and put in
the chain image by a `rust` entry.  *(Corrected: the plan's task says "a
memory segment with a read-only first page, writes the rest" — `SG_RONLY`
is the SEGMENT's, whole, so a read-only segment has no writable page.
The leg attaches a stack of four pages where the kernel places it and a
one-page `SG_RONLY` segment at its foot — which is what a std thread's
stack will be.)*  The guard reads, the stack's first page takes a write
and keeps it; a child that writes the guard dies by name (the kernel's
line is a stage of its own) and the parent reaps it; `segfree`'s page
fills with zeros; a `shared` segment shows a child's write; the three
refusals are the page's; detach; exit with the empty message.

**The open point for the owner:** that floor is x86_64's alone — the
aarch64 target, entry and syscall stubs are plan 09-14's.  So this plan
lands x86_64's leg now and aarch64's kernel side with its unit tests,
and aarch64's leg when plan 09-14 gives it a program — unless the owner
would rather 09-14's aarch64 userland target come forward into this plan.

# Commits

Over `877e772`, pushed at the owner's word ("push", 18:29 UTC); this
record's commit is the sixth (`ad9cc5f`, `origin/main`):

| Commit | What |
|---|---|
| `9af4f47` | feat(x86_64): segattach, segdetach and segfree — attached segments, the kernel's side |
| `fcb52eb` | fix(x86_64): segattach's `len` is a ulong on the wire — 32 bits, masked |
| `b263d7c` | feat(aarch64): segattach, segdetach and segfree — attached segments, the kernel's side (the mask from its first line) |
| `9c8411e` | fix(x86_64,aarch64): a shared segment is shared whole at the fork |
| `270b887` | feat(x86_64,gates,xtask,sys): segtest — the segattach family's gate leg, a raw program |

# Tasks

1. **The design, written first** — task 1 above.
2. **x86_64** — `9af4f47` and `fcb52eb`: `SegKind`'s two kinds and
   `pte()`, `Segments.attached` (cap 16) with `classify`, `attached_at`
   and `image_ranges`, `mapping_page_key`, `validate_user_range`, the
   fault path's three arms, `release_pages` / `detach_attached_pages` /
   `free_detached_pages` / `remap_attached_pages` on `Proc`, the fork's
   share-or-copy rule, exec's division in `exec_replace` (with
   `image_ranges(aout)` factored out of `install_image`), the three
   handlers and `brk`'s refusal, the log's codes, the pins.  No
   `port/src` edit was needed: `SegKind` lives in each arch's `proc.rs`.
3. **aarch64** — `b263d7c`: the same through its own paths, as section 6
   says.
4. **Tests and the leg** — the arithmetic (ten tests per architecture,
   the same file), x86_64's seven through the mock-proc seam (the
   classification and validation, the guard's leaf, fork's
   copy-or-share with the frame's sharers counted, exec's division with
   every frame accounted, release, the failed exec's path, and — since
   `9c8411e` — a shared segment's untouched pages shared at the fork),
   the width discipline on the real handlers through the mock stack
   (`fcb52eb`'s RED/GREEN), aarch64's four through the segment map and
   the log, the log's round trip on both, the handler pin on both; the
   leg on x86_64 (`270b887`).  aarch64's leg is plan 09-14's (section 8).
5. **Records** — this file, `UNSAFE-AUDIT.md`, the research's syscall
   record, the roadmap, the state, the requirement.

# What was built

## The kernel side (`9af4f47`, `fcb52eb`, `b263d7c`)

As the design says (sections 2–7).  The errors are the page's — "bad
arg in system call", "segments overlap", "virtual memory exhausted" —
and `segattach` returns the segment's base.

## The shared-segment fix (`9c8411e`)

The first design shared a `shared`-class segment by the records that
stood at the fork.  A page nobody had touched had no record, so each
process faulted it in afterwards, privately.  The std gate measured it
the first time its leg ran: the child wrote `0xfeedface` into a page
neither process had touched, and its parent read `0`.

The fork now materializes every page of each shared-class segment the
parent lacks (`ensure_user_resident` on the parent's own table) and
shares it through the arm the resident pages take — the rule the RFMEM
sweep laid down for bss.  The cost is the segment's pages at every fork:
a lazily shared segment, the donor's one `Segment` object with its own
page map, is the design for a large one, and it needs a lock that is not
this fix's to add (Findings).

## The gate leg (`270b887`)

- **The floor** (`raw.rs`) gains the family's wrappers: `rfork`, which
  returns twice, is `unsafe` as `brk` is; `segdetach` and `segfree`,
  which take mappings and their contents away, are `unsafe` with it;
  `segattach` and `await_child` are safe.  `ERRMAX` is published.  Every
  block carries its `SAFETY:` comment, and the lengths past 32 bits are
  refused, as the floor's other wrappers refuse them.
- **A raw program's build** (`xtask/src/std_build.rs`): a program whose
  root says `#![no_std]` is built against `core` alone
  (`-Zbuild-std=core`), by the same three steps and to the same `a.out`
  as a std one.  `is_raw` is unit-tested.
- **`elf2aout`** takes a program with no writable static: its data and
  bss are empty, at the address the loader maps data anyway.  The
  kernel's exec sizes nothing from the data segment's presence
  (`data_va` is the boundary above the text; the ranges are empty).
  Tested.
- **`/bin/segtest`** (`sys/src/libstd_r9/examples/segtest`) is the chain
  image's second r9-built member — a second `rust` entry in
  `xtask/manifests/amd64/chain.toml`, which the assembler builds as it
  builds `rhello`.  Its `_start` is the overlay's `rt.rs` without the
  runtime, alone in `.text._start`.
- **The std gate** (`gates/x86_64/std-r9.expect`) requires ten lines
  more, `segtest-attached` through `segtest-prompt`: the stack and its
  guard; "the guard page reads 0, the stack's first page keeps
  0x5a5a1234"; the kernel's own `user fault: unresolvable addr=… pc=…
  write to a read-only segment pid=N name=segtest`; the reaped child
  (`N 0 0 0 fault`); segfree's zero; the shared segment's
  `0xfeedface`; the three refusals; "detached 0 0"; the empty exit; the
  prompt.

# Verification (IG-V01)

- **RED** (kept: `09-05-RED-task4.log`): the new image on the kernel of
  `877e772`, in a clean worktree — `syscall 30 unimplemented (pid 9
  segtest)`, the program's `segattach failed: syscall not implemented`,
  and the stage `segtest-attached` times out.
- **GREEN, the leg**: the std gate through the flake app three times —
  KVM twice, TCG once — 30 stages each (20 before this plan).  The
  capture holds exactly one unresolvable fault, the child's, by name,
  and no other gate's capture holds any.
- **The other gates**: x86_64's eight image gates under KVM (smoke 38,
  tier1 11, services 15, net-smoke 47, auth 33, mem-pressure 14, churn 8,
  smp-stress 19 stages) and aarch64's seven runs under TCG (smoke twice,
  30; tier1 12; net-smoke 41; cpu 18; smp-stress 17; mem-pressure 13) —
  every one at its usual count, run after the last code change.
- **Host**: the x86_64 crate's 245 tests (20 new); the aarch64 crate's
  host tests under qemu, 96 and 112 at the two cfg legs (15 new on
  each); `cargo xtask test` 1,434 passed (22 new); `cargo xtask check`;
  the clippy legs at their usual counts; `rhello` still builds with the
  longer floor.
- **RED/GREEN on the two fixes**: `fcb52eb`'s test answers `-1` on
  `9af4f47` with garbage above the 32 bits of `attr` and `len`, and
  attaches after; `9c8411e`'s test, with the sweep disabled, finds no
  record for the untouched page, and after it the child maps the parent's
  frame with two sharers counted.

# Deviations

- **No `port/src` edit.**  The plan allowed one for `SegKind` ("the diff
  shown first"); `SegKind` lives in each arch's `proc.rs`, so none was
  needed.  `attach.rs` is two files; the lift into `port/src` is offered
  to the owner (below).
- **aarch64's leg is not here.**  The plan asks for "a gate leg on each
  arch" and GREEN "twice per arch"; aarch64 has no program that can call
  the family until plan 09-14's userland target.  Its kernel side is
  host-tested and every aarch64 gate is green; the leg lands with 09-14
  unless the owner brings that target forward.  STD-K03 is ticked with
  that note — the owner's to undo.
- **Two log kinds**, where the plan says "a new `SegKind`": the leaf must
  be the record's own (the design's section 2).
- **The leg's segment** is two, where the plan's task says one "with a
  read-only first page" (the design's section 8).
- **xtask and the overlay** changed, beyond the plan's file list: the raw
  program's build mode, `elf2aout`'s empty data, the floor's wrappers,
  the manifest's second `rust` entry.
- **Two fixes as their own commits** after the first of each side:
  `fcb52eb` and `9c8411e`.

# Findings for the phase

- **`ulong` and `int` are 32-bit on the wire, on every architecture.**
  `segattach(int, char*, void*, ulong)` and `segfree(void*, ulong)` in
  the donor's `libc.h`; the libc stubs (`9syscall/mkfile`) store the C
  compiler's arguments as they are, and the compiler's 32-bit store
  leaves the slot's upper half as stack garbage.  The first x86_64 commit
  read `len` whole and would have refused every real caller's segment
  (`va + len` overflowing); a program of our own, passing a clean 64-bit
  value, cannot show it — the test that does drives the real handlers
  through the mock stack.  Plan 09-08's thread backend passes its flags and
  lengths the same masked way (the floor's wrappers refuse a value past
  32 bits).
- **`SG_RONLY` is the segment's.**  "allows only read access on the
  segment": a read-only segment has no writable page above a guard.  A
  std thread's guarded stack is two adjacent attached segments — a
  one-page `SG_RONLY` one at the foot, the writable stack above it —
  attached by address, the second at `base − 4096`.  The first GREEN run
  of the leg showed the parent dying on its own write into the second
  page of a "read-only-first-page" segment.
- **A shared segment after the fork** was private until `9c8411e`; the
  fix is eager (every page at every fork), and a lazily shared segment
  object is an open design (Questions).
- **The manual page and the donor's code disagree twice** — rounding and
  exec's rule (the design's section 1) — and r9 follows the page both
  times, as it did for `#c/bintime`'s byte order (D-11).
- **A raw program on r9**, measured: the floor's `deny` of an
  undocumented unsafe block is a lint only the compiler's own crates
  know (`unknown_lints` where the program includes the floor, allowed on
  the module); a program with no writable static has no writable segment
  and converts to an `a.out` with empty data and bss (the kernel loads
  it); `#[path]` is relative to the including file's directory; the
  entry is `_start` alone in `.text._start`, as the overlay's `rt.rs`
  puts it.
- **The gate's fatal scan and the named kill.**  The std gate's markers
  include "unresolvable fault"; the kernel's line for a user process's
  kill is "user fault: unresolvable addr=…", which does not match it.  A
  guard-page kill in any gate is therefore not a fatal marker by itself
  — a thread overflowing its stack in plan 09-08's gates will print this
  line, and a stage that requires it is how a driver tells it from a
  kernel fault.
- **CI on `877e772` is not all green**: the `gates` run 46457039419 is 19
  of 20 — `quick-gate-tcg` (job 141982744747) failed after 680 s, where
  the previous run took 517 s: one 600 s stage timeout early in its rio
  leg, by the arithmetic.  The same command in a clean worktree at
  `877e772` (`nix develop -c cargo xtask gate --arch x86-64 --accel tcg`)
  passed four times here, both legs each.  Job logs need a login the
  host does not have.  Every earlier red of that job was a real defect
  (the two-CPU fix stack), so it is not to be called a flake without the
  log.

# Questions for the owner

1. **The CI red on `877e772`** — *changed:* the same job was green on
   `ad9cc5f` (624 s), and the tip's CI is green end to end (`xtask` 10 of
   10, `gates` 20 of 20).  The one red stands unexplained — 4 of 4 here at
   `877e772` itself.  Open only as far as its log is wanted (`gh auth
   login` on the host would let it be read here).
2. **The push** — *done, at the owner's word.*
3. **aarch64's leg** — *decided (D-13): with plan 09-14.*
4. **`attach.rs` in `port/src`?** — *decided (D-14): lifted, as a diff
   shown first; no copies.*  The lift is proven in a worktree and shown
   as `09-05-PORT-DIFF.patch`.
5. **Shared segments, lazily** — *decided (D-16), in two rounds: its own
   plan, next, before 09-06; the page map on the mapping log's kind of
   frame-backed table; lock-free throughout (a lock-free insert in the
   table — new `unsafe` in `ds/src/tpht`, shown first); `segfree` frees
   for every sharer (the segment keeps its holder list); the reference
   count in the RFMEM frame table.*  The second round came after the
   codebase map (`.planning/codebase/`, `c98c338`) and the graph were
   rebuilt, and it opened with a correction: the kernel heap is not
   fixed — it grows by extents since `23b863f` (x86_64 only), and the two
   comments saying otherwise are corrected as a diff
   (`09-05-PORT-HEAP-DIFF.patch`).
6. **D-12**, the `#c/bintime` writes — *decided (D-15): plan 09-10
   carries them.*
