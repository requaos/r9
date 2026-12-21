---
last_mapped_commit: 9f8125c69f8fef08a37dc56486e0047fbf19e024
last_mapped_at: 2026-11-30
---
# Codebase Concerns

**Analysis Date:** 2026-11-30

Scope: the whole repository at `main` = `9f8125c` (one records commit ahead of
`origin/main` = `ad9cc5f`). Sources read: `UNSAFE-AUDIT.md`, `.planning/STATE.md`,
`.planning/ROADMAP.md`, `.planning/SCALE-AUDIT.md`, the `.planning/debug/` records,
`.planning/phases/05-*/` and `.planning/phases/09-*/` summaries, the frozen
`.planning/legacy/WINDOWS.md` ledger, and the kernel sources themselves.

**How to read status.** Every item says whether it was checked in the tree on
2026-11-30 or is taken from a record. Three statuses are used:
- **Open (verified)** — the code shape is in the tree today.
- **Open (recorded)** — a record says open; not reproduced here.
- **Fixed** — the fix is on `main`; listed so it is not re-opened.

The records lag the tree in both directions. Section "Stale records" under
Tech Debt lists what they still call open that is fixed.

---

## Tech Debt

**Two architecture crates carry the same logic twice:**
- Issue: `x86_64/src/` and `aarch64/src/` share 21 identically-named modules
  (`proc.rs`, `syscall.rs`, `exec.rs`, `fault.rs`, `maplog.rs`, `kstack.rs`,
  `attach.rs`, `pagealloc.rs`, `fpu.rs`, `smp.rs`, `usermem.rs`, ...). The portable
  layer is `port/src/`, but process, VM and syscall logic is "the same code shaped
  twice" (09-05-SUMMARY.md section 6). `x86_64/src/attach.rs` (502 lines) and
  `aarch64/src/attach.rs` (506 lines) differ in 4 lines (measured: `diff`).
- Files: `x86_64/src/proc.rs` (5,817 lines), `aarch64/src/proc.rs` (5,293),
  `x86_64/src/syscall.rs` (3,401), `aarch64/src/syscall.rs` (3,009),
  `x86_64/src/attach.rs`, `aarch64/src/attach.rs`.
- Impact: every fix lands twice and the second one lags. Plan 09-03 found x86_64's
  two slot-reuse hazards "present verbatim" on aarch64 plus one of aarch64's own
  (kernel stacks never unmapped). Plan 09-05's `len` width bug (`fcb52eb`) and the
  private-page shared-segment bug (`9c8411e`) each had to be fixed on both sides.
- Fix approach: the duplication is policy-driven, not accidental. Edits under
  `port/src/` need the owner's approval with a diff shown first, and lint rule R4
  forbids an arch crate depending on `ds`. Lift shared pure logic in small
  diff-first plans. `attach.rs` is already offered to the owner as a move and two
  `use`s (09-05-SUMMARY.md, Question 4). Treat it as the template for the rest.

**Stale comments that state a false invariant:**
- Issue and files (all verified in the tree):
  - `port/src/smp.rs:258-262` (the lock-rank table's doc) and
    `port/src/globalalloc.rs:223-225` both say the heap "never reaches back into the
    page allocator — no PageAlloc <-> HeapAlloc cycle can exist (its arena is the
    static GlobalHeap)". False since `23b863f` (2026-11-29): the heap grows from
    the page allocator through `EXTENT_SUPPLIER`. The true invariant is in the same
    file: the supplier runs with the heap lock RELEASED and never from inside the
    page allocator's critical section (`globalalloc.rs:237-245`, `:286-296`, the
    `held_on_this_cpu` guard at `:269`).
  - `port/src/devip/stack.rs:54-59`, `:146-147`, `:155`: the clock bridge is
    described as the arch's 1 ms tick counter
    (`aarch64::platform::timer::ticks`). x86_64 registers `timer::millis`
    (`x86_64/src/main.rs:855`) after the ten-times-slow bug of 2026-11-29; aarch64
    still registers raw `ticks` (`aarch64/src/main.rs:971`). Recorded open since
    then ("a `port/src` edit: the owner's").
  - `port/src/devether.rs:558-563` and `:670-672`: "on this kernel syscalls run
    IRQ-masked, so no ingress can interleave between the empty check and the waiter
    registration — a wakeup is un-losable". True for the same CPU only; see Known
    Bugs.
  - `port/src/netif.rs:357-359`: `MAX_WAITERS` is "sized ... to the LIVE proc table,
    512 on both arches". The churn profile's table is 2,048
    (`x86_64/src/proc.rs:191`, `aarch64/src/proc.rs:125`) and every x86_64 image
    gate boots that kernel.  *2026-12-01: FIXED (`e4127fa`) — the comment states
    both profiles and the constant follows them.*
  - `port/src/devcons.rs:43` and `:94`: `// XXX: Just for testing.` sits on the
    kernel's production console print path (`Console::putstr`, `print`).
  - `x86_64/src/dat.rs:273`: `#[allow(unused)] // XXX: remove soon.` on `Intr(u8)`.
  - `port/src/dat.rs:394`: `// TODO(cross): block linkage.` on `Block`.
- Impact: the rank table is the document a new lock author reads. Two of its
  readers already relied on the heap claim in writing.
- Fix approach: rewrite the two heap comments to the "supplier with the lock
  released" rule. State the unit at `devip::stack::set_clock` (milliseconds) and
  name both registrations. All are `port/src` edits: show the diff first.
  *2026-11-30: the two heap comments are FIXED (`321eefd`, a diff the owner
  approved); the devether comments are rewritten by the ether fix
  (`38c6923`, see Known Bugs); the rest stay open.*

**The lock-rank table does not carry the kernel's real ordering rules:**
- Issue: `port/src/smp.rs:242-279` documents twelve ranks and "strictly increasing".
  Four stronger rules that the summaries treat as law live only in
  `.planning/phases/09-.../09-02-SUMMARY.md`, `09-03-SUMMARY.md` and the debug
  knowledge base:
  1. Nothing may take a frame under `PROC_TABLE` (50): the frame allocator runs the
     evictor, which takes `PAGE_CACHE` (20) below it.
  2. The page cache's reverse-map question is asked BEFORE `PROC_TABLE`, never under it.
  3. No allocation and no free under `NetIrq` (90) or `Console` (100).
  4. A spin with IRQs masked that waits on another CPU must call
     `poll_shootdown_if_pending`; the first non-lock spin (the `FAMILY_ARMS` wait)
     deadlocked without it.
- Files: `port/src/smp.rs:20-47` (module doc), `:238-279` (table),
  `port/src/globalalloc.rs`, `x86_64/src/proc.rs` (`free_dead_slot`).
- Impact: the next lock added to the kernel has no single place to check.
- Fix approach: add the four rules to the `LockRank` doc comment in the same edit
  that fixes the heap sentence.

**Formatting drift with no gate:**
- Issue: repo-wide `cargo fmt --all -- --check` is red and nothing in
  `cargo xtask check`, `cargo xtask test` or CI runs it.
- Files: `rustfmt.toml`, `xtask/src/main.rs` (no fmt step), `.github/workflows/xtask.yml`.
- Impact: formatting-only changes mix into feature diffs; the "pre-existing and
  carried" note has stood since 2026-11-25 (STATE.md; the legacy CONCERNS.md
  counted about 439 diff sites on 2026-11-13). Not re-measured here: `cargo` is
  not on the PATH outside the nix devshell.
- Fix approach: one formatting-only commit, then a fmt leg in `cargo xtask check`.

**Clippy warnings are tolerated by count:**
- Issue: the workspace enforces one lint only (`undocumented_unsafe_blocks = "deny"`,
  `Cargo.toml:25-26`). Every summary reports the clippy legs "at their usual
  counts" (port 43, x86_64 55, aarch64 51 on 2026-11-30; CI's two legs at 150 and
  129 on 2026-11-28). Nothing fails when the number rises.
- Files: `Cargo.toml:25-26`, `xtask/src/main.rs:3745-3780` (`ClippyStep`).
- Impact: a new warning is invisible unless someone compares two numbers by hand.
- Fix approach: a ratchet: `-D warnings` per crate with an allow-list file that may
  only shrink.

**The monolithic xtask:**
- Issue: `xtask/src/main.rs` is 5,622 lines holding dispatch and every step (build,
  test, clippy, gate, image). `xtask/src/image.rs` is 3,817 lines,
  `xtask/src/pcap.rs` 2,564, `xtask/src/config.rs` 1,454.
- Impact: the one known test flake in the host suite lives here (Known Bugs), and
  the host suite runs ~55 binaries on every push.
- Fix approach: split by step into modules when a step is next touched; no
  standalone refactor is warranted.

**Scratch and branch pile in and around the tree (verified):**
- Untracked `.planning/phases/01-stage-p0-cross-build-harness/`: 63 files, 1.6 MB
  of spike logs and PNG captures.
- `result` at the root is a root-owned symlink from an earlier `nix build`
  (gitignored).
- Six git worktrees: three under `target/ap-debug/` (`wt` on
  `docs/ci-gates-2026-11-28`, `wt2` on `test/port-steal-pin-host-scheduling`,
  `p9-04/ci-877e772` detached), two under `.git/r9-p03-stop/`, one outside the
  repository at `/home/req/r9-p02-stop/run`.
- 21 local branches are not merged into `main`: 14 `kvm-evidence-*`, six
  `witness-*`, and `phase-02/design-lock` (one old commit on a diverged history;
  STATE.md records it as deliberately not pushed).
- Impact: none at run time; a stale worktree can be mistaken for the tree under
  test.
- Fix approach: `git worktree prune` and delete the evidence branches once the
  owner confirms they are no longer wanted. Do not push or delete anything without
  the owner's word.

**The device virtual-address "allocator" on aarch64:**
- Issue: a monotonic counter from `KZERO + 0x100000000000` that never reuses an
  address and has no free path. `// TODO this needs to be a real virtual address
  allocator...` has stood since the crate's first era.
- Files: `aarch64/src/vm.rs:717-739` (`next_free_device_page4k`,
  `next_free_device_va_span`).
- Impact: each calls `.expect()` on exhaustion; in a release build `current + len`
  has no overflow check. Since plan 09-03 the kernel-stack windows reserve
  `MAX_PROCS × 32 KiB` from it once (`aarch64/src/kstack.rs`).
- Fix approach: replace with a real allocator when aarch64's device work needs it;
  until then, make the exhaustion a named panic in both profiles.

**Deferred design: lazily shared segments:**
- Issue: a `shared`-class attached segment is shared WHOLE at the fork since
  `9c8411e` (2026-11-30): every page the parent lacks is materialised at every
  fork. "Right for a thread's stack, wrong for a segment of gigabytes."
- Files: `x86_64/src/proc.rs`, `aarch64/src/proc.rs` (`rfork_copy`'s tail),
  `x86_64/src/attach.rs`, `aarch64/src/attach.rs`.
- Impact: plan 09-08 (`std::thread`) attaches stacks through it; a large shared
  segment costs a frame per untouched page per fork.
- Fix approach: the donor's shape (one `Segment` object, a page map shared by the
  family) needs a lock and a rank. Open owner decision (09-05-SUMMARY.md,
  Question 5): a plan of its own.
  *Decided 2026-11-30 (`09-CONTEXT.md`, D-16), after this map was drawn:
  its own plan, next; the page map on the mapping log's kind of
  frame-backed table, lock-free throughout; `segfree` frees for every
  sharer; the RFMEM frame table holds the count.*

**Stale records:**
- Issue: the planning records list as open what the tree has fixed, and the
  defect ledger is frozen.
- Files and what the tree shows on 2026-11-30:
  - STATE.md's "v3.1 backlog from the v3.0 audit" still lists INT-03/INT-04
    (`test-9p` and the xtask tests not in `cargo xtask test`), WR-04, and
    `04-VALIDATION.md` as draft. Fixed: `xtask/src/main.rs:3668-3679` runs
    `cargo test --package xtask`, `:3736-3740` runs `test9p::run`, and
    `.github/workflows/xtask.yml:39` runs `cargo xtask test` on every push;
    `.planning/milestones/v3.0-phases/04-*/04-VALIDATION.md` reads
    `status: validated`; `docs/threat-model.md:179` carries the amended text. No
    `c787ce9` pin remains in `docs/`, `README.md` or `HowItWorks.md`. INT-02 and
    INT-05 were not checked.
  - STATE.md's standing rule for an x86_64 kernel byte change "until `boot-iso`
    is a pure derivation" is inoperative: `flake.nix:691-700` is the pure
    derivation (CORR-02).
  - `.planning/legacy/WINDOWS.md` (last updated 2026-11-22; 51 open, 4 waived, 17
    fixed) — open entries describing states fixed since: #53 (x86_64 demand
    paging, 05-19), #54 (x86_64 `nsec`, `9eca3b6`), #21/#23 (stat records carry
    `muid`: `port/src/devroot.rs:296`, `devenv.rs:511`, `devproc.rs:302`), #11,
    #12, #19, #36, #52. #67 and #68 describe the symptom the owner's defect (4)
    was named by and were most likely fixed with it (`d63c2a4`, 2026-11-28:
    the services gate has been green at 15 stages since) — inferred, not proven.
- Impact: a planner that trusts STATE.md or the ledger re-opens finished work or
  misjudges what is broken.
- Fix approach: reconcile the STATE.md backlog bullet; re-home the ledger's open
  entries to a live file and close the fixed ones with dates (STATE.md already
  asks for this before any update).

---

## Known Bugs

**The console mis-delivers `=` typed at rc's prompt (deterministic):**
- Symptoms: the token that reaches rc is `=` followed by the word before it less
  its first character; what followed the `=` is gone (`echo exit=7` arrives as
  `=xit`, `echo a=1` as `=`). The same in one write and character by character at
  30, 100 and 200 ms. Every other character tried arrives intact. A line typed
  inside single quotes works.
- Files: the console path — `port/src/devcons.rs:1080-1231` (`cons_read`),
  `aarch64/src/platform/virt/pl011.rs:124-144` (the RX ring),
  `x86_64/src/uart16550.rs`.
- Trigger: type `=` at the prompt, in cooked mode.
- Workaround: every gate keeps `=` out of what it types. Plan 09-02's sweep leg
  is an rc function rather than a shell loop because `i=0` cannot be typed.
- Status: open (recorded 2026-11-29, `09-RESEARCH.md:198-214`); the mechanism is
  not established and no plan is placed. It blocks any gate that types an
  assignment.

**A program's read of the console returns 0 bytes at once:**
- Symptoms: `/bin/rhello read`, with a line typed after it, printed `read: 0
  bytes` before the line was consumed, and rc took the typed line as its next
  command.
- Files: `port/src/devcons.rs` (`cons_read`, `:1080`); not localised.
- Trigger: a program reads `/dev/cons` while rc is the shell.
- Status: open (recorded 2026-11-29, `09-RESEARCH.md:215-222`); for plan 09-11 to
  establish on both architectures. Blocks any program that reads standard input
  from the console.

**`devether.rs` block loops can lose a wakeup on two CPUs (verified in the tree):**
- Symptoms: a reader parks forever with a frame queued (or a writer with ring
  space free).
- Files: `port/src/devether.rs:564-580` (`read_data`), `:663-682` (`write_data`),
  `port/src/netif.rs:783-796` (`pop_frame`), `:815-819` (`register_rx_waiter`).
- Trigger: `pop_frame` finds the queue empty and drops `INGRESS`; before
  `register_rx_waiter` takes it again, the sibling CPU's IRQ queues a frame and
  drains an empty waiter set, so no wake is sent; the reader registers and blocks.
- Evidence in the tree: neither loop calls `crate::smp::prepare_block()`, though
  `netif.rs:761-767` and `:811-814` say the caller must, before registering. The
  three paths that plan 05-08 did treat call it: `port/src/devcons.rs:1261`,
  `port/src/devpipe.rs:395` and `:477`, `port/src/devip/conv.rs:163`.
- Workaround: none. No gate has shown it.
- Status: FIXED 2026-11-30 (`38c6923`); was open, acknowledged 2026-11-26
  (`.planning/phases/05-*/deferred-items.md`, first entry — closed there).
- Fix: the check and the registration in one `INGRESS` critical section,
  `prepare_block()` before it, and a re-test of the predicate. A `port/src` edit:
  diff first.
  *2026-11-30, the owner's word "sort the lost wake up in the ether device":
  FIXED (`38c6923`, a diff the owner approved; RED kept in
  `09-05-ETHER-RED.log`).  The read's
  check and registration are one `INGRESS` section (`netif::pop_frame_or_register`);
  the write's check cannot share it (the driver's `tx_post` takes a lock of
  INGRESS's own rank), so it registers, re-tests the ring once, then parks;
  `WaitSet::register` clears the wake flag first.  A host test injects the
  sibling's interrupt through the `current` hook both loops call in the gap.*

**The aarch64 net-smoke gate flakes under TCG:**
- Symptoms: about 3 runs in 100 fail at `netip: FAIL udpwrite`. Caught twice with
  tracing: the kernel's connect handler received `connect 127.0.0.1!0
  127.0.0.1!244` — the fixture's `cat /net/udp/N/local` printed the file twice in
  one open, before and after the server's announce picked its port.
- Files: `gates/aarch64/smoke-r9-net.expect`, `nix/gates/smoke-r9-net.sh`,
  `port/src/devip/conv.rs`.
- Status: open (recorded 2026-11-28; "Known flakes" in `05-OWNER-STOP-4.md` on
  2026-11-29). Sixty further runs with every network read's offset traced did not
  reproduce it.
- Impact: CI has no `continue-on-error` (`.github/workflows/gates.yml:24`, by
  design), so each fire reddens `main` and the job's log cannot be read from the
  development host (it needs a login).

**A pre-existing flake in the xtask host suite:**
- Symptoms: 1 run in 480 on four cores fails
  `image::tests::a_second_bake_overwrites_the_creds_with_new_values` with
  `spawn …/fake-authdomain-gen …: Text file busy`.
- Files: `xtask/src/image.rs`.
- Status: open (recorded 2026-11-29, `09-01-SUMMARY.md`, finding 3).

**`quick-gate-tcg` was red once on `877e772` (2026-11-30), unexplained:**
- Symptoms: the job failed after 680 s — by the arithmetic, one 600 s stage timeout
  early in its rio leg. The same command passed 4 of 4 in a clean worktree at
  that commit and was green on the next commit.
- Files: `.github/workflows/gates.yml` (the `quick-gate-tcg` job).
- Status: open only as far as its log is wanted; "not a flake until the log says
  so". Every earlier red of that job was a real defect.

**Characters go missing from one early boot line on very large guests:**
- Symptoms: at 100G and 128G, `palloc: managed_frames=… low_water=…` reaches the
  serial console truncated (`low_water=4`, `40`, `409`); seen once at 8G under
  KVM. The kernel's own line is whole in its buffer. It has never failed the gate.
- Files: `nix/gates/large-memory-r9-x64.sh`, the boot line's printer in
  `x86_64/src/pagealloc.rs`.
- Status: open (recorded 2026-11-29); cause not established.

**A bare `faulttrace` as the first boot-line word panics the boot (verified):**
- Files: `x86_64/src/platform/q35/mb2.rs:641-649` returns `InvalidBootconfToken`
  for a word with no `=` when no pair precedes it; `x86_64/src/main.rs:903-904`
  turns that into `panic!("bootconf: mb2 cmdline parse failed …")`. The trace
  itself is read at `x86_64/src/main.rs:265`.
- Trigger: `-append faulttrace` as the first token.
- Workaround: write `faulttrace=1`. No gate's command line carries it.
- Fix: have `boot_token` accept the bare word, or document the token as
  `key=value` only.

**WINDOWS #70 — aarch64's scheduler returns to EL0 with no note boundary:**
- Symptoms: a note posted while a process was off the CPU waits for its next tick,
  syscall or demand fault.
- Files: `aarch64/src/proc.rs:2647` (`Resume::Return(frame) => trap_return(frame)`),
  the loop at `:2596`.
- Status: open; deferred by the owner to Phase 8 (SMP-06). Needs its own design:
  delivering from scheduler context.

**WINDOWS #66 — x86_64 silent triple fault under 8-way concurrent bulk transfer:**
- Symptoms: a CPU reset with no trap dump, about 25 s into the burst.
- Files: the instrument is in the tree and not in CI: `nix/gates/stress-r9-net-x64.sh`,
  `gates/x86_64/stress-r9.expect`, the flake app `boot-r9-stress-x64`
  (`flake.nix:1317-1328`).
- Status: waived in the ledger on 2026-11-13 but live (about 8 % a run under the
  instrument); the owner ruled on 2026-11-22 that it is fixed on an x86_64 host
  venue (Phase 8, SMP-06). Not re-run against the two-CPU fixes of 2026-11-27
  (`667b545`, `9a2b5a3`, `3ff89ab`), so whether those cured it is unknown.
  Priority: high — a silent reset class with a reproduction instrument.

**Fixed — do not re-open:**

| Defect | Fixed | Commit |
|---|---|---|
| x86_64 SIPI trampoline's expand-down data segment; APs started twice; collapsed bring-up delays | 2026-11-27 | `debug/x86_64-ap-bringup`, on `main` with `9daa0d5` |
| x86_64 two CPUs on one kernel stack; scheduler ran on a process's page-table root (triple fault at 600 cats) | 2026-11-27 | `667b545`, `9a2b5a3`, `3ff89ab` |
| RFMEM fork's sweep zero-filled the page the data segment ends in (owner's defect 4; every 9P server the chain forks died at pc=0) | 2026-11-28 | `d63c2a4` |
| Kernel stack overflow into the neighbouring arena slot on `ls '#M'` | 2026-11-28 | `b13744a` (32 KiB stacks with a guard page) |
| A pipe write larger than 4 KiB never accepted | 2026-11-28 | `87c9efd` |
| `sys_sleep` reported its first wake as interrupted | 2026-11-27 | `fix/x86_64-sleep-wake`, on `main` |
| aarch64 evictor reclaimed nothing under pressure; mappedness-blind FIFO livelock | 2026-11-27 | `667170b` |
| aarch64 `-smp 2` under HVF: two kernel-stack ownership violations | 2026-11-26 | `339036f` |
| Heap allocation under the `NetIrq`-ranked INGRESS lock | 2026-11-26 | `c42a66f` |
| Both evictors scanned every process's log per victim; reverse map unsafe | 2026-11-28 | `fix/evictor-reverse-map`, on `main` since 2026-11-29 |
| A fork child's copy of a written page was droppable; exit leaked written data frames | 2026-11-28 | `9b44557`, `e6bb100`, `ae3b144` |
| A growing TPHT installed a table doubled from one replaced meanwhile; a crafted key set could panic the kernel | 2026-11-29 | `fix/growing-table-stale-double` |
| Two memory-model defects in the kernel's most used lock (found by Miri's first run over `port`) | 2026-11-29 | `912a420` |
| x86_64 network stack's clock ran ten times slow | 2026-11-29 | `5246d5a` |
| Raw parent pointer and a brk arm outliving an RFMEM member's exit (x86_64) | 2026-11-30 | `73513c3`, `2f8a62b`; aarch64 `cfa8aee`, `6aefd60` |
| aarch64 kernel stacks never unmapped | 2026-11-30 | `8125326` |
| A returned kernel-stack slot not zeroed, and never released in release builds | 2026-11-30 | `0217c16` |
| `segattach`'s `len` read whole (32-bit on the wire) | 2026-11-30 | `fcb52eb` |
| WINDOWS #49: fork child ran stale instructions (I-cache, `CTR_EL0.DIC=0`) | 2026-11-21 | `79c55b1` + `46a5c87`; left open only until the full HVF series (Phase 8) |

---

## Security Considerations

**No IOMMU driver; DMA uses untranslated physical addresses:**
- Risk: the kernel programs no IOMMU. On a machine whose firmware left a unit
  translating, device DMA writes physical addresses "which may not reach their
  frames". On every machine, any device can DMA to any frame.
- Files: `x86_64/src/platform/q35/acpi.rs` (DMAR parse; an AMD IVRS table is noted,
  not parsed), `x86_64/src/platform/q35/dmar.rs` (each unit's status),
  `nix/gates/smoke-r9-net-x64.sh` (the `boot-r9-net-smoke-iommu-x64` leg).
- Current mitigation: detection and a boot line only. aarch64's SMMUv3 is neither
  read nor reported.
- Recommendations: the recorded owner decision — identity contexts or switch
  translation off — before any driver relies on DMA through a translating unit
  (`.planning/SCALE-AUDIT.md` section 10, M12; `05-OWNER-STOP-4.md` section 6.1).

**Frame hand-out order is lowest-first and predictable:**
- Risk: a burst's pages are consecutive physical frames and freed frames are
  reused in address order.
- Files: `port/src/palloc.rs` (`alloc_clean` ends in `pop_first`;
  `refill_clean_batch` takes the lowest dirty frames), `ds/src/roaring.rs`.
- Current mitigation: none built. Measured on the development host that the order
  makes no cache-set difference (STATE.md, Pending Todos, 2026-11-28).
- Recommendations: the owner's preferred shape — a salted odd stride of at least 3
  over the pools; it needs `first_at_or_after` in the Roaring bitmap and two words
  of state. Constraint: the kernel heap's extents (`PageAlloc::take_run`) must stay
  physically contiguous. Still to decide: the stride's size and the boot salt on
  each architecture.

**Page 0 is mapped on raspi3b:**
- Risk: a kernel NULL dereference through `unsafe` does not fault.
- Files: `aarch64/src/pre_mmu/vminit.rs:214` (`// TODO leave the first page
  unmapped to catch null pointer dereferences in unsafe code`),
  `aarch64/src/kmem.rs:19-33` (the non-virt base is PA 0).
- Current mitigation: on virt, where every gate runs, the map starts at the
  kernel's load address and page 0 is unmapped.
- Recommendations: make the unmapped page 0 the rule for every platform when
  raspi3b is next verified (WINDOWS #5, #7).

**`RFNOLEGACY` is reserved but not enforced:**
- Risk: a process created with it can still mount, bind or walk a legacy-gateway
  channel.
- Files: `port/src/rfork.rs`, `docs/threat-model.md:146` ("not implemented").
- Current mitigation: `rfork` rejects the bit.
- Recommendations: DIST-07 in Phase 6.

**The booted kernel speaks plain 9P2000:**
- Risk: the `9P2000.aead` engine is selected only at mount negotiation by a peer
  that offers it; the in-kernel server is boot-gated (`aeadloop=1`), synchronous
  and single-client.
- Files: `port/src/chan/transport.rs`, `port/src/fid.rs`.
- Current mitigation: by recorded decision (D-16/D-23), not an oversight.

**riscv64 is outside the unsafe policy:**
- Risk: 11 `unsafe` tokens and one `static mut` are never compiled by a gate and
  the crate has no lint opt-in.
- Files: `riscv64/src/` (300 lines), `UNSAFE-AUDIT.md:1194-1204`, `.github/workflows/xtask.yml`
  (`build-riscv64` builds only).
- Current mitigation: none; the audit horizon is the Phase 7 sync.

**The overlay's unsafe lint may be inert where a program includes the floor:**
- Risk: the workspace's deny cannot reach a `std` built by `-Zbuild-std`, so the
  policy rides on each file's attributes. For a program that includes
  `pal/r9/raw.rs` by path, the floor's `deny(undocumented_unsafe_blocks)` is "a
  lint only the compiler's own crates know (`unknown_lints`)".
- Files: `sys/src/libstd_r9/overlay/files/std/src/sys/pal/r9/raw.rs`,
  `sys/src/libstd_r9/examples/segtest/src/main.rs` (12 unsafe blocks).
- Current mitigation: every block carries a `SAFETY:` comment; nothing checks it.
- Recommendations: confirm with a deliberate undocumented block in a scratch
  program; if nothing fires, move the deny to the program crate.

**No secret-bearing files in the tree (verified):** no `.env`, credential,
key or package-manager auth file exists within three levels of the root.

**Supply-chain pins are sound (verified):** all 51 GitHub Actions `uses:` are
40-hex commit pins (`actions/checkout` ×30, `DeterminateSystems/nix-installer-action` ×21).

---

## Performance Bottlenecks

**A console print on every preempting switch:**
- Problem: each preemption prints `sched: switch {from}->{pid}` under the console
  lock from the timer tick's context.
- Files: `x86_64/src/proc.rs:3192-3195`, `aarch64/src/proc.rs:2822`,
  `aarch64/src/platform/virt/timer.rs:156-159`.
- Cause: the line is gate evidence (drivers read it), not diagnostics. Under HVF
  every UART byte is an MMIO exit, and this print "stretched the window" of the
  kernel-stack ownership bug of 2026-11-26.
- Improvement path: a counter in `#c/sysstat` or behind a boot token, with the
  gates reading that. Both the x86_64 and the aarch64 print change together.

**Eager materialisation at fork:**
- Problem: under RFMEM the fork materialises every data and bss page the parent
  lacks; since `9c8411e` a shared-class attached segment materialises every
  untouched page at every fork.
- Files: `aarch64/src/proc.rs:3896-3940` (the RFMEM sweep), `x86_64/src/proc.rs:4089`
  and the shared-segment tail of `rfork_copy` on both.
- Cause: correctness — without the sweep each process faulted such a page in
  privately.
- Improvement path: a lazily shared segment object (the deferred design above).

**Heap growth is not a constant-time allocation:**
- Problem: `find_run_excluding` walks a chunk's values under `PAGE_ALLOC` with
  IRQs masked — tens of milliseconds on a fragmented 128 GiB machine with no long
  run — and the new 32 MiB extent is then zeroed in the allocating context (not
  measured).
- Files: `port/src/palloc.rs`, `port/src/globalalloc.rs:286-296`.
- Improvement path: grow from a background watermark rather than at exhaustion.

**Frame-backed TPHT costs (recorded, stated by the owners of the change):**
- The next table is built outside the lock: up to 33 ms on the host at 32,768
  blocks. A dense mapping holds 4–6× the tree it replaced at 50–75 % of a
  power-of-two table. A fault that records a mapping takes `PROC_TABLE` per page-in.
- Files: `ds/src/tpht/growing.rs`, `port/src/framestore.rs`, `port/src/proclog.rs`,
  `port/src/pagecache.rs`.

**`PageCache::rmap_count_for` scans every reverse-map entry per exit (debug only):**
- Files: `port/src/pagecache.rs`; the only caller is under
  `#[cfg(debug_assertions)]` in `free_dead_slot`. Every gate kernel pays it on
  every process exit; a release build does not.

**aarch64 has no direct map:**
- Each frame the kernel touches needs its own alias under `KERNEL_VM`
  (`map_kernel_alias`), where x86_64 addresses all RAM through one map
  (`x86_64/src/directmap.rs`). `brk` also maps every grown page eagerly.

**`WaitSet::register` is a linear scan under a rank-90 lock:**
- Files: `port/src/netif.rs:373-391` (`pids.contains(&pid)` over 512 entries).
  Minor at today's waiter counts.  *2026-12-01 (`e4127fa`): under the churn
  profile the scan is over 2,048 entries — four times the work per
  registration there; still minor at today's counts.*

---

## Fragile Areas

**The lock-order protocol:**
- Files: `port/src/smp.rs:238-279` (the rank table), `:285-568` (the rank stack
  and watchdog, `#[cfg(debug_assertions)]` only), `:570-599`
  (`cpu_debug_identity_is_real`).
- Why fragile: the rank checker catches only rank inversions, not the four
  stronger rules above. It is live only once the arch calls `register_port_smp()`
  — the netif inversion shipped through every gate while the checker was dormant.
  Host integration tests under `port/tests/` skip the checks entirely (every
  thread reports cpu 0).
- Safe modification: for every new lock, name its rank and every lock taken while
  it is held; add the pair to `smp.rs`'s tests. Never allocate or free under
  `NetIrq` or `Console`. Ask the page cache nothing under `PROC_TABLE`.
- Test coverage: `smp.rs` unit tests for the stack; gates for the kernel.

**The two-CPU hand-off:**
- Files: `aarch64/src/proc.rs`, `aarch64/src/smp.rs`, `aarch64/src/trap.rs`,
  `x86_64/src/proc.rs`, `x86_64/src/smp.rs` (`Proc::on_cpu`, `release_left_proc`,
  the IRQ-masked sched loop, EOI-before-preempt).
- Why fragile: three bugs of this class in two days, each visible only under real
  interrupt timing (HVF). TCG, the CI venue, never showed one.
- Safe modification: keep `on_cpu` set only by the owning CPU; publish a preempted
  process only after the CPU is off its stack; keep the sched loop IRQ-masked.
- Test coverage: `pick_next`'s debug tripwire (panics by name); HVF smoke 8/8 is
  the end-to-end witness and is the owner's to run, on a Mac.

**Kernel-stack geometry and ownership:**
- Files: `x86_64/src/kstack.rs` (an arena of 32 KiB slots at a permanent alias,
  a 4 KiB guard below each), `aarch64/src/kstack.rs` (per-slot windows mapped at
  build and unmapped at the reap), `aarch64/src/vm.rs`.
- Why fragile: the in-kernel 9P loopback's crypto path runs deeper than 16 KiB;
  an over-deep stack is a named fault now, and one overflow reached the next
  slot's frames before that.
- Safe modification: any new deep kernel path (a new crypto or 9P loop) needs a
  measured stack depth; a returned slot must come back zeroed.
- Test coverage: the heap-growth gate's selftest; no stack-depth pin.

**Process-table slot reuse:**
- Files: `x86_64/src/proc.rs` (`ParentRef`, `FAMILY_ARMS`, `free_dead_slot`),
  `aarch64/src/proc.rs` (the same).
- Why fragile: until 2026-11-30 a slot was never freed, and several SAFETY
  comments said so. Now any reference to a `Proc` that outlives `PROC_TABLE` is a
  use-after-free or a foreign wait record.
- Safe modification: a reference that must outlive the lock is a (slot, pid) pair
  resolved under the lock where it is used — never a pointer into the table. Work
  on other processes through pointers runs under an arm count.
- Test coverage: five host tests per architecture, each with its RED.

**The growing TPHT's "built outside, installed inside" protocol:**
- Files: `ds/src/tpht/growing.rs` (`replace_with`), `port/src/pagecache.rs`
  (`make_room`), `port/src/proclog.rs` (`insert`).
- Why fragile: it needs a four-thread interleaving about once in forty suite runs
  to show. The first CI run of the stack was the first hundred-run sample.
- Safe modification: a value computed outside a lock and acted on inside it is
  re-validated inside the lock. A seam shared by parallel tests must be per thread.
- Test coverage: the three `ANOTHER_CPU_REPLACES_IN_THE_GAP` tests, each failing
  with the guard removed; Miri over `ds/src/tpht` (8 seeds).

**The reverse map's publication order:**
- Files: `port/src/pagecache.rs`, `x86_64/src/fault.rs`, `aarch64/src/fault.rs`.
- Why fragile: five distinct bugs came from this seam on 2026-11-28, and the gate
  that shows them fails 40–80 % of runs.
- Safe modification: the entry goes in before the frame is droppable; the record
  is published last; nothing calls a frame gone before `EvictOutcome::Dropped`.
- Test coverage: nine page-cache pins and five x86_64 evictor tests; the aarch64
  memory-pressure gate run in a loop (22 of 22 after the fix).

**aarch64's two alias regimes:**
- Files: `aarch64/src/kmem.rs:130-142` (`physaddr_as_ptr_mut_offset_from_kzero`,
  used at about fifteen sites in `exec.rs`, `textcopy.rs`, `proc.rs`, `vm.rs`),
  `aarch64/src/proc.rs:4168` (`map_kernel_alias`), `aarch64/src/maplog.rs`,
  `aarch64/src/pagealloc.rs:227-240`.
- Why fragile: most aliases are permanent (the "lazy direct map"), but a TPHT
  frame's alias is torn down when the frame goes back. `KZERO + pa` is valid only
  for a page whose alias is mapped. `from_virt_to_physaddr` carries its own
  warning: "TODO: Remove this altogether, otherwise it'll get used when it
  shouldn't" (`kmem.rs:137-142`).
- Safe modification: derive a kernel address through the helper that knows the
  alias's regime; never assume `KZERO + pa` for a frame the framestore gave.
- Test coverage: one frame proves both halves at boot (`maplog::selftest`).

**`rfmem_brk_set`'s raw member pointers:**
- Files: `x86_64/src/proc.rs`, `aarch64/src/proc.rs` — six unsafe blocks per
  architecture, each guarded by `FAMILY_ARMS`.

**The gate harness:**
- Files: `gates/**/*.expect` (21 files use `expect_before`), `nix/gates/*.sh`.
- Why fragile:
  - `expect_before` matches `panic` on the first chunk and kills qemu mid-drain,
    so the capture holds `panicked at` and no location. It cost two debug attempts
    (knowledge base, `aarch64-net-smoke-regression`). Drive qemu through a raw pty
    when a panic's text matters.
  - Flake gates build from git-tracked files only: an untracked new source is
    `error[E0583]: file not found for module …` (every flake gate red at once).
  - A capture read back through Tcl has no CR in it; `expect -timeout N { … }`
    before a braced block breaks the block.
  - Only `nix/gates/boot-r9.sh` and `boot-r9-x64.sh` read `R9_SMP`; the memory,
    stress and std drivers hard-code `-smp 2`.
- Safe modification: `git add` new sources before any gate; let kernel lines stand
  between a typed command and its answer.

---

## Scaling Limits

**Memory:**
- Current capacity: x86_64 guests of 8, 32, 100 and 128 GiB boot to the prompt with
  the whole RAM managed; frames above 4 GiB are handed out first under
  `palloc_high_first=1`.
- Limit: the frame number is `u32` (16 TiB; `port/src/palloc.rs:144`, `:609`, `:628`);
  the direct map covers 128 TiB; a 1 TiB guest does not start on the development
  host. aarch64's memory model above one gibibyte is not built to the same leg.
- Scaling path: SCALE-01 is ticked; widen the frame number with the storage work.

**The process table:**
- Current capacity: 512 slots by default, 2,048 in the churn profile
  (`x86_64/src/proc.rs:180`, `:191`; `aarch64/src/proc.rs:114`, `:125`). A `Proc`
  is 3,136 bytes (1.53 MiB / 6.1 MiB of `.bss`). The kernel-stack arena withholds
  16 MiB / 64 MiB from the pools. Slots are reused since 2026-11-30: 2,176 forks in
  one boot on x86_64, 640 on aarch64.
- Limit: a fixed table, sized at compile time; a small guest feels the arena (the
  mem-pressure guest has 256 MiB).

**Waiter sets:**
- Current capacity: `MAX_WAITERS = 512` per set (`port/src/lib.rs:263`), against a
  2,048-slot table in the churn profile.
  *2026-12-01: FIXED (`e4127fa`, the owner's design begun in the tree and
  finished at their word): the sets follow the table — 2,048 under the churn
  profile, compile-time asserted against `MAX_PROCS` on both arches — and
  drain in 64-pid stack chunks, lock released before every wake; the cost is
  about 0.95 MiB more kernel image under the churn profile.  No gate has more
  than 512 waiters on one set, and CI runs no tests under `dev_churn`, so the
  capacity is carried by the assert and the capacity pins.*
- Limit: a full set drops the registration, counts and prints it, and "the caller
  still blocks" (`port/src/netif.rs:373-391`) — a proc parked until some other wake.
- Scaling path: size the sets from the table, or make a registration refuse by
  name so the caller re-tests.

**CPUs:**
- Current capacity: two. `MAX_CPUS` is 64 (`port/src/smp.rs:57`) but no gate brings
  up more than one AP.
- Scaling path: Phase 8 (SMP-05, SMP-10).

**Paths and arguments:**
- Current capacity: `port::namec::PATHMAX` is 16 KiB (`port/src/namec.rs:53`). On
  x86_64 exec's arguments are bounded by `EXEC_ARGS_BYTES`
  (`x86_64/src/exec.rs:66`).
- Limit: aarch64's exec still takes 32 arguments of 128 bytes and seeds one page
  (`aarch64/src/syscall.rs:1502`), so SCALE-02's "paths past 2048 characters" is
  unmet there for an argument. The userland shell builds a command name in a
  1024-byte buffer and reports no reason when it does not fit. An element name is
  at most 64 KiB on the wire (left to the storage design).

**The kernel heap:**
- Current capacity: one QuickFit over as many as 64 extents, 65,536 side-table
  slots, a `u16` slot index (`port/src/globalalloc.rs`, `port/src/allocator.rs`).
- Limit: aarch64 publishes no supplier — its heap stays its first 32 MiB. On
  x86_64 a first growth after the tail is exactly spent may still fail in the page
  allocator's own bookkeeping (256 KiB of kept room makes that rare).

**Console input:**
- Current capacity: a 256-byte RX ring on aarch64
  (`aarch64/src/platform/virt/pl011.rs:160`, `CONS_RX_CAP`).
- Limit: a longer burst truncates mid-line; the overrun is counted (`:140`) and no
  reader-visible signal follows, so the cooked line never completes (WINDOWS #48:
  a 316-character line arrived as 255).

**aarch64's kernel table grows monotonically:**
- Current capacity: aliases are permanent (`aarch64/src/proc.rs:1748-1749`: "The
  root table's `KZERO + PA` alias stays"; `aarch64/src/pagealloc.rs:229-230`: "no
  unmap path") and the device-VA counter never reuses.
- Limit: with slot reuse, every process born takes a fresh root-table frame and
  leaves one more alias leaf. Bounded by the frame count, never reclaimed. Not
  measured.
- Scaling path: a real direct map, or alias teardown at the reap as the kernel
  stacks have.

**Outside the kernel:** the user library's malloc caps a process's heap at
3,839 MiB and one allocation below 2 GiB; the page cache's page index is 32-bit (a
bound on a program's virtual size, not on stored files).

**Storage:** none exists. SCALE-03 and STOR-08 to STOR-13 are Phase 13's.

---

## Dependencies at Risk

**The pinned nightly and the std overlay:**
- Risk: `rust-toolchain.toml` pins `nightly-2026-01-30`; `cargo xtask std` applies
  nine exact-string dispatch edits to that toolchain's own `std` sources.
- Impact: every toolchain bump fails by name until the anchors are re-anchored;
  `RawWakerVTable::new` being a safe `const fn` is also noted as true only on this
  pin.
- Migration plan: `xtask/src/std_overlay.rs` counts each anchor and has a drift
  guard; bump the pin and the overlay in one plan, never separately.

**The growing table's slot (dated note, 2026-12-01):** RESOLVED by plan
09-05b (`1f1f1c3`): `Slot::take` moved the table out of its box and freed
the box inside a step while a lock-free reader on another CPU could hold
a `&Table` into it — a latent use-after-free at every step of the mapping
log and the page cache.  A published table now never moves (`Retired`,
released in its drop after the readers leave).  A second finding, a
move's first pass read without the block held, is `4db70a8` (approved).
`09-05b-SUMMARY.md` has both.

**The Harvey userland supply:**
- Risk: the chain image's C programs come from a GitHub input (`requaos/harvey`,
  locked at `c697666b…` in `flake.lock`), the owner's fork of a dormant upstream.
- Impact: every composed gate depends on it; the r9-built members (`rhello`,
  `segtest`) are the first two of the replacement set.
- Migration plan: Track P (Phases 10 to 12) and Phase 16's retirement checklist.

**GRUB and OVMF in the UEFI gate:**
- Risk: the EFI leg's loader is a GRUB built with one patch
  (`nix/grub2-efi-leave-module-pages-alone.patch`) because GRUB 2.14's text
  protection faults on its own relocator under OVMF 202608.
- Impact: a nixpkgs bump of either can break the leg or make the patch inapplicable.
- Migration plan: the owner's call — keep until upstream fixes it, or drop the leg
  (`05-OWNER-STOP-4.md` section 6.2).

**Exact-pinned crypto crates:**
- Risk: `sha2 =0.11.1`, `chacha20 =0.10.2`, `blake3 =1.8.7`, `hkdf =0.13.0`,
  `hmac =0.13.0`, `zeroize =1.9.2` and their transitives carry upstream `unsafe`
  that is deliberately not audited (`UNSAFE-AUDIT.md:934-986`).
- Impact: unknown by record; the kernels run the scalar paths, which
  `cargo xtask test` pins in their own leg (`xtask/src/main.rs:3654-3666`).
- Migration plan: none needed while the pins hold; any bump re-runs that leg.

**smoltcp 0.14:**
- Risk: its `Instant` is in milliseconds; a unit mismatch at the arch registration
  ran every x86_64 TCP timer ten times slow for the life of the stack, unseen by
  any gate.
- Migration plan: state the unit at `set_clock` (Tech Debt); on a new architecture
  grep `set_clock`, `set_tick_hook` and `ticks()` consumers first.

**riscv64 (`sbi-rt`):** compiled by one CI build job and nothing else.

---

## Missing Critical Features

**IPv6 for TCP and UDP** — plan 09-06 (STD-K04), written, not executed.

**Writes to `#c/bintime`** — the file is read-only and says so; the owner: "we can
and should soon" (D-12). No plan is placed.

**The segattach family's gate leg on aarch64** — the kernel side is host-tested;
its leg waits for plan 09-14's userland target (STD-K03 is ticked with that note).

**A heap supplier on aarch64** — the kernel-side function is about twelve lines on
x86_64 (`x86_64/src/allocator.rs:58`); when it is wanted is the owner's to time.

**`poll` and non-blocking I/O** — none; two pipes cannot be drained at once except
through a thread per pipe (`09-RESEARCH.md:611`). It shapes plan 09-11's
`std::process`.

**A 9P server in a default boot, a kernel 9P listener, a mount client that can
receive a server's message, and a two-guest venue** — Phase 6's fourteen absent
premises (`06-RESEARCH.md`). CI's slirp carries one guest and no multicast.

**A block device driver and a storage stack** — Phase 13.

**An IOMMU or SMMU driver** — detection only.

**Lazily shared segments** — the eager sweep stands in.

**Stack-safe note delivery, and note delivery from aarch64's scheduler** —
PROC-04 in Phase 7; WINDOWS #70 in Phase 8.

**riscv64 at parity** — Phase 7.

**Syscalls still loud-unimplemented** — the dispatch table's `None` entries:
  9 (`_FSESSION`), `fauth` (10), 33 and 36 answer the loud `syscall <n>
  unimplemented` line (`x86_64/src/syscall.rs:238`); pinned by
  `other_loud_none_slots_stay_unarmed` (`:2841`).

**A real virtual-address allocator on aarch64** — the bump counter above.

---

## Test Coverage Gaps

**The release-profile kernel is compiled by nothing (verified):**
- What's not tested: every build in CI, in the flake and in the gates uses the
  default debug profile (`flake.nix:422`, `:480`, `:609`, `:935`;
  `.github/workflows/xtask.yml:47-117`; no gate passes `--release`). In a release
  build the rank checker, the watchdog, `pick_next`'s tripwire and the sweep's
  reverse-map assertion do not exist.
- Files: `port/src/smp.rs:611-684` (the no-op arms), `xtask/src/main.rs:97-184`.
- Risk: a release-only bug has already happened — a returned kernel-stack slot's
  bit was cleared inside a `debug_assert!`, so no slot ever came back
  (`0217c16`, 2026-11-30).
- Priority: high. Add one release-profile smoke leg per architecture.
  *2026-11-30: FIXED (`3087128`).  The flake builds `kernel-x64-release` and
  `kernel-virt-release`; `boot-r9-smoke-x64-release` and `boot-r9-smoke-release`
  boot them through the composed smoke gate; `gates.yml` runs both on every push.
  Green here at the debug smoke gates' stage counts (38 and 30).  Not covered: the
  quick gate (rio) and the net gates in release.*

**No KVM in CI, and six x86_64 gates are host-only (verified):**
- What's not tested: every CI gate job runs TCG. `boot-r9-churn-x64`,
  `boot-r9-services-x64`, `boot-r9-tier1-x64`, `boot-r9-stress-x64`,
  `boot-r9-net-soak-x64` and `boot-r9-x64` are flake apps with no CI job; they run
  under KVM on the owner's host.
- Files: `.github/workflows/gates.yml`, `flake.nix`.
- Risk: the per-commit check never sees KVM timing, and the churn gate — the one
  that reached the two-CPU triple fault — is not on it.
- Priority: high for churn and services; medium for the rest.

**The HVF venue is the owner's alone:**
- What's not tested: the whole class that only real interrupt timing shows.
- Risk: the next bug of that class waits for a Mac session.
- Priority: medium (it is the design; recorded so it is not forgotten).

**aarch64's host tests never compile on the development host:**
- What's not tested: only CI's `test-aarch64-host` job on the arm runner builds
  them; locally they run under qemu through scratch scripts under `target/ap-debug/`.
- Priority: medium. Know which job compiles a crate's tests before relying on CI.

**aarch64 has no host page-table seam:**
- What's not tested: every path that maps or clears a leaf is the gates' only
  (`aarch64/src/fault.rs`, `aarch64/src/proc.rs`, `aarch64/src/vm.rs`).
- Priority: medium.

**The heap's growth path has no host test:**
- What's not tested: `GlobalQuickAlloc` is `cfg(not(test))`, so the growth path's
  first exercise was the kernel, where two slips surfaced (`!raw == 0`; an extent
  addressed through the direct map, which does not reach the first gibibyte).
- Files: `port/src/globalalloc.rs`, `x86_64/src/pagealloc.rs`.
- Mitigation in place: `boot-r9-net-smoke-heap-growth-x64` requires its selftest line.
- Priority: medium.

**The `devether` lost wakeup** — no test and no gate reaches it. Priority: high
  once fixed: a host test through the `prepare_block` seam, as `devpipe` and
  `devip/conv` have.

**The two console defects** — no test; every gate is written around them.

**WINDOWS #66's instrument is not in CI and has not been re-run** since the
  two-CPU fixes. Priority: high (run `boot-r9-stress-x64` under KVM on the fix).

**Miri's reach is narrow (recorded):**
- Clean: `ds/src/tpht` (8 seeds), `allocator_tests`, `palloc::`, `mcslock`,
  `proclog`, `sched`, `smp`.
- Not runnable or impractical: `pagecache` (2 h 10 m for 18 tests),
  `the_first_run_clear_of_two_sets_matches_the_model` (83 minutes on one seed
  without finishing), every crypto module (one test ran 26 minutes).
- Run it one seed at a time for tests that drive an oracle, and read the
  harness's own `test result:` line — never a wrapper's exit status.

**Known flakes have no isolation:**
- The aarch64 net-smoke flake, the xtask flake and the one `quick-gate-tcg` red
  fail `main` with no retry or quarantine, and their logs need a login the host
  does not have (`gh auth login`).
- The lesson the records carry: a gate that has ever failed is green after N runs,
  not one; and the first CI run of a stack is a verification step of its own.

**Smaller gaps (recorded):** the `#!` recursion cap has no test; the
`find_run_excluding` model test is not under Miri; host integration tests skip the
rank and watchdog checks (`port/src/smp.rs:578-587`); raspi3b boots are unverified
(WINDOWS #5, #7).

---

## Update 2026-12-21 — Phase 14 and launch-base open items

- **T6 / Contract 6 on x86_64 (desktop-x64 gate, manual only):** E-BOOT-1/2,
  E-LOGIN-1, E-RES-1 and E-PROGS-1 as written are met; E-INPUT-3 is partly met
  ("named clients intact" not checked); E-LIVE-1..3, E-INPUT-1/2,
  E-FALLBACK-1, E-ACME-1, E-PLUMB-1 and E-SAM-1 are NOT RUN; T5's resize rule
  is NOT MET (recorded, not enforced — the desktop keeps its boot-time extent
  after the GTK window grows); the live `boot-r9-desktop-x64` proof reconciles
  the 99-name manifest row while S-C computes E-PROGS-1 from the node as 100
  catalog bins (+ `/bin/ip/ipconfig`). The gate has no flake app or CI job and
  its first boot is 738–807 s on a Fossil root under KVM (plan 14-02 T6).
  S-C action still open on the x86_64 KVM host: re-run `desktop-x64` and
  `gfx05-x64` 2× GREEN on the post-D-33/`netmgr`/S-C tree (§9.5).
- **S-C is done (2026-12-21):** `boot-r9-desktop` aliases `r9-vm` for both
  arches (`desktop-a64` / `desktop-x64`); the legacy paqfs desktop path and
  manifests/scripts retired; `gfx05-a64` release 2× GREEN; `desktop-a64` 2×
  GREEN on `a762a18f`. The aarch64 GL/Venus override stall at boot 2's
  live-switch leg is recorded in §9.5 (`desktop-a64.nix` remains HVF 2D).
- **T7:** release `gfx05-a64` fix is in `main` (`68a39824`; 1-line
  `port/src/devgpu.rs` heap allocation flagged for owner diff review); the
  oracle check and `#G`/`#I` owner/RBAC checks (`81e44241`, `931baffa`) are
  in-tree; `gfx05` is not enabled in the default desktop set (the release app
  enables `programs.gfx05.enable`); `tools/mig-verify` does not compile since
  T3 removed `host_blit` (plan T7 finding 7); the `x86_64` crate's tests do
  not compile under a q35 desktop cfg (plan §7 gap 8b).
- **LB-4 remaining legacy apps (23 of 61 attrs):** `boot-r9-mem-pressure`
  stays legacy on the documented paqfs exception (owner chose `r9-vm` with
  `boot.root.method = "paqfs"`, but no flake derivation supplies arm64
  `bootfs.paq` and `r9-vm` cannot build it; same gap holds
  `boot-r9-mem-pressure-x64`); `boot-r9-legacy-9p-x64` stays off base by
  design; four swap gates blocked on resident-daemon footprint; `boot-r9-bootstrap`
  / `-x64` LB-2 legacy; 11 Step 5 multi-guest/cpu-session apps (ten
  `mesh.rs:1278 RootVfs` blockers, `cpu-session-x64` venue); Step 3 held
  `boot-r9-services-x64` (pre-existing H20 `B-cs-5`/`B-cs-7`/sentinel
  shadowing), `boot-r9-tier1-x64` and `boot-r9-std-suite-x64` unblocked by
  `9e01afbd` + Lane C fixes but not moved. No CI leg runs the desktop or GL
  device (D-32). Full tables: `docs/r9-x64-gate-venues.md`.
- **Closing records:** `docs/r9-x64-gate-venues.md` has the LB-4 closing
  counts and retired-script list; `docs/r9-nix-options-reference.md`
  regenerated at 395 leaves and verified; owner ticks remain in
  `REQUIREMENTS.md`/`ROADMAP.md` (lines in `14-02-SUMMARY.md`).

---

*Concerns audit: 2026-11-30; launch-base and Phase 14 update: 2026-12-21*
