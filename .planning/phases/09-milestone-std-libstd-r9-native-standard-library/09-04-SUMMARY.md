---
phase: 09-milestone-std-libstd-r9-native-standard-library
plan: 04
subsystem: kernel-time
tags: [rtc, clock, nsec, bintime, tos, x86_64, aarch64, gate]
requires:
  - phase: 05
    provides: "the kernel that measures the TSC's rate at boot and prints it; the timer module"
  - plan: 09-03
    provides: "a boot whose exits are swept, so the gate can fork freely"
provides:
  - "x86_64: a wall clock — the mc146818 RTC read once at boot and anchored to the TSC; nsec() answers (platform/q35/rtc.rs, 9eca3b6)"
  - "tos->cyclefreq: the TSC rate the timer measured, written into the Tos exec seeds"
  - "#c/bintime on both architectures: 24 bytes, three 8-byte numbers in the processor's native byte order, a read leaving the offset alone, through a clock hook each architecture registers (2e9b314)"
affects: [09-10 (std::time: Instant from the TSC at tos->cyclefreq, SystemTime from #c/bintime — its reader must use the native byte order), 09-11, 09-14]
---

# Plan 09-04 — the wall clock on x86_64 and `#c/bintime`

## Dependency graph

STD-K02, complete.  `9eca3b6` is x86_64's clock; `2e9b314` is
`#c/bintime` — one `port/src` file (the console device), and on each
architecture a hook that answers it and a boot-time proof through the
file's own read path.

## Actuals

actuals:
  tokens: 19000                     # chars/4 over the realized code diff (5d8f58a..2e9b314)
  tasks: 5
  commits: 2 (+ two records commits)
  plan_head_before: 5d8f58a
  plan_head_after: 2e9b314

tech-stack:
  added: []
  patterns:
    - "A wall clock is a one-time anchor plus a counter: the RTC read once at boot, anchored against the counter the timer already calibrated; every reading is anchor + counter, with ticks and nanoseconds from ONE counter read"
    - "A device file that needs an architecture's state takes a hook registered at boot (the pid hook's idiom); a boot self-test reads the file through its real walk/open/read path and says on the console what a program would see"

key-files:
  created:
    - x86_64/src/platform/q35/rtc.rs
  modified:
    - x86_64/src/platform/q35/timer.rs
    - x86_64/src/syscall.rs
    - x86_64/src/exec.rs
    - x86_64/src/main.rs
    - aarch64/src/platform/virt/rtc.rs
    - aarch64/src/main.rs
    - port/src/devcons.rs
    - gates/x86_64/std-r9.expect
    - gates/aarch64/smoke-r9.expect

key-decisions:
  - "The RTC is read once, at boot, and never again; nothing in the kernel sets the time (the plan's prohibition)"
  - "`#c/bintime`'s numbers are in the processor's native byte order — the owner's decision of 2026-11-30 (D-11), verified first: little-endian on x86_64 and on aarch64 as r9 runs it; the requirement's big-endian wording amended"
  - "The record's ticks are the fast clock's (the TSC on x86_64, the generic timer on aarch64), as the donor reports them — the owner: 'You did the right thing for what ticks means'"
  - "`#c/bintime`'s writes are not served yet: the owner (2026-11-30) — a feature to build soon (D-12); until then the file is read-only and says so"
  - "The leg is a boot self-test through the file's own read path, not a userland read: the std program reads the file in plan 09-10, as intended"
  - "The self-test also proves the byte order: the record's frequency must decode, natively, to the rate the clock itself reports"

requirements-completed: [STD-K02]

coverage:
  - id: T1
    kind: unit
    refs: "x86_64/src/platform/q35/rtc.rs: eight tests — the calendar arithmetic against Python's, QEMU's BCD 24-hour shape, binary and 12-hour readings, the century register, eleven refused readings, the scaling's range"
  - id: T2
    kind: unit
    refs: "port/src/devcons.rs: four tests — the record in the native byte order (least significant byte first, pinned), short reads give whole numbers only, reads do not move the offset, read-only and listed"
  - id: T3
    kind: gate
    refs: "boot-r9-std-x64: RED once on 5d8f58a (09-04-RED-task4.log); GREEN with the clock twice under KVM and twice under TCG (19 stages), and with #c/bintime twice under KVM and once under TCG (20 stages)"
  - id: T4
    kind: gate
    refs: "boot-r9-smoke (aarch64): #c/bintime twice under TCG (30 stages); tier-1, net-smoke, cpu, smp-stress, mem-pressure unchanged on both runs"
  - id: T5
    kind: gate-regression
    refs: "the other eight x86_64 image gates at their usual stage counts, each capture stamped by the clock's lines"
  - id: T6
    kind: host-suite
    refs: "cargo xtask check; the clippy legs at their usual counts (port 43, x86_64 55, aarch64 51); cargo xtask test, 1,412 passed; the aarch64 crate's tests under qemu, 81 and 97"

# Commits

| Commit | What |
|---|---|
| `9eca3b6` | feat(x86_64,gates): a wall clock — the RTC read once at boot, nsec(), and tos->cyclefreq |
| `2e9b314` | feat(port,aarch64,x86_64,gates): #c/bintime — the binary time in the processor's byte order |
| `298ce08`, and this record | docs(planning): the plan's records |

# Tasks

| # | Task | Status | Notes |
|---|---|---|---|
| 1 | The RTC | done | `platform/q35/rtc.rs`, read once at boot, anchored to the TSC; eight tests on the decoding |
| 2 | `#c/bintime` | done | the `port/src` diff shown first and approved (2026-11-30), with the byte order changed to the native one at the owner's word |
| 3 | `tos->cyclefreq` | done | the timer publishes the TSC rate; exec writes it at Tos offset 40 |
| 4 | The leg | done | the std gate's two clock stages and the bintime stage; the aarch64 smoke gate's bintime stage; RED kept, GREEN on both architectures |
| 5 | Records | done | UNSAFE-AUDIT, STATE.md, ROADMAP, REQUIREMENTS, the context's D-11 and D-12, this summary |

# What was built

## The x86_64 clock (`9eca3b6`)

`x86_64/src/platform/q35/rtc.rs`: the mc146818 RTC (ports 0x70/0x71)
read ONCE, at boot, right after the timer's init (the TSC rate must be
known) and never again.  The time registers are read outside the update
cycle and re-read if the second turned under them; the fields decode as
status register B declares them (BCD or binary, 12 or 24 hours), the
century comes from register 0x32 where it holds one and from the
19xx/20xx rule where — as under QEMU — it does not, and a reading that
names no valid time is refused.  The epoch second is anchored against
the TSC: `anchor_ns = epoch_ns − tsc_ns(now)`, and `nsec()` is the
anchor plus the counter's nanoseconds.  The timer publishes the rate it
resolved (`TimerState::tsc_hz`), and exec writes it into `tos->cyclefreq`
— the one Tos field the kernel writes (offset 40, after the 40-byte
`prof`); Harvey's libc reads the field in one place, to scale a profile.

## `#c/bintime` (`2e9b314`)

In `port/src/devcons.rs`: a file `bintime` (qid path 11, mode 0444) in
the walk table and so in the listing; an arch-side clock hook
(`BinTime { nsec, ticks, hz }`, `ClockHook`, `set_clock_hook`) — the pid
hook's idiom, since port cannot see an architecture's RTC anchor or
counter; the read — 24 bytes, three 8-byte numbers in the processor's
native byte order, as many WHOLE numbers as the buffer holds, always
from the record's start, the chan's offset not moved (the arm returns
before the offset advance); a write refused.

On each architecture the hook reads its counter once and reports the
count with the nanoseconds derived from that same count — the TSC on
x86_64, the generic timer on aarch64 (its `nsec_epoch` was refactored to
take the count).  Each boot registers the hook and runs a self-test
that walks, opens and reads the file twice, two milliseconds apart:
it checks that the record's frequency decodes, in the kernel's own byte
order, to the rate the clock reports (a record read in the wrong order
names a byte-swapped rate), and says whether the nanoseconds and the
ticks advanced together.  The x86_64 std gate and the aarch64 smoke gate
stage that line.

# Verification (IG-V01)

- **RED** (`09-04-RED-task4.log`, kept): the std gate's new stages on
  the kernel without the clock (`5d8f58a`, whose `nsec()` answers
  "nsec: no RTC"): `TIMEOUT at stage: clock-epoch` — no `clock:` line
  on that kernel at all.
- **GREEN, the clock** (`9eca3b6`'s kernel, through the flake app): KVM
  twice (32, 27 s), TCG twice (93, 93 s); 19 stages each; the boot line
  read `2026-11-30 14:56:11 UTC` at a host time of 14:56, and `nsec()`
  `1796050571000516929`.
- **GREEN, `#c/bintime`** (`2e9b314`'s tree, through the flake app):
  the std gate under KVM twice (72, 27 s) and TCG once (93 s), 20
  stages; the aarch64 smoke gate under TCG twice (66, 24 s), 30 stages;
  tier-1 12, net-smoke 41, cpu 18, smp-stress 17, mem-pressure 13 on
  aarch64; the other eight x86_64 image gates at their usual counts.
  Every capture carries `#c/bintime answers … — advancing`, the two
  readings agreeing with each other: x86_64 KVM 4,996,789 ticks at
  2,496,493,660 Hz against 2,001,523 ns; x86_64 TCG 5,712,423 ticks
  at 2,496,722,840 Hz against 2,287,968 ns; aarch64 151,174 ticks at
  62,500,000 Hz against 2,418,784 ns.
- **Host**: `cargo xtask check` clean; the clippy legs at their usual
  counts; `cargo xtask test` 1,412 passed, 0 failed; the aarch64
  crate's tests under qemu 81 and 97; the x86_64 crate's 225.
- **CI**: on `5d8f58a` (plan 09-03's push) `xtask` 10 of 10 and `gates`
  20 of 20; on this plan's commits — read after the push (the owner's
  word: "apply it, re-verify, commit, and tick STD-K02, then push").
- **The HVF pass** is the owner's, on the Mac.

# Deviations

1. **The byte order changed between the draft and the landing.**  The
   requirement quoted Harvey's cons(3) ("big endian order") and the
   draft followed it.  The owner's decision on the draft: a processor's
   native order, verified first.  Verified: x86_64's target is
   `target-endian: little` and the architecture has no other; aarch64
   runs little-endian at both exception levels because the kernel's
   entry (`l.S`) only ORs the cache and MMU bits into SCTLR_EL1 — never
   its EE (bit 25) or E0E (bit 24) — and the user frame's processor
   state is seeded zero (`seed_el0_entry`).  The donor's code writes
   little-endian too (`vlong2le`); only its manual page says otherwise.
   The requirement's wording is amended; the context carries D-11.
2. **The writes are not served** — and are now a recorded feature to
   build (the owner: "we just havn't implemented that yet, though we
   can and should soon"; the context's D-12).  The plan's prohibition
   ("the RTC is read once; no path re-reads it") stands for the read
   side; a write that sets the time changes the anchor, which is a
   small step once its plan is placed.
3. **The leg is a boot self-test through the file's own read path**, as
   the plan allowed ("until then a line the kernel prints"); the std
   program reads the file in plan 09-10, as the owner confirmed.
4. **The first draft served a partial number to a short buffer**; its
   own test caught it (the donor's reader serves whole numbers only).
5. **On aarch64 the smoke gate's stage moved before the SMP markers**:
   the hooks are registered, and the self-test run, ahead of the second
   CPU's bring-up; after them the line was already consumed and the
   guest idled at its prompt for 100 s.

# Findings for the phase

1. **The donor's `#c/bintime` reports the fast clock** — `fastticks`
   and `fasthz` with the nanoseconds at the same reading ("ticks and
   nsec are synchronized"): a program reads the record once and scales
   its own counter reads thereafter.  So the ticks are the TSC's on
   x86_64 (unprivileged to read: `RDTSC`) and the generic timer's on
   aarch64, not the scheduler tick.
2. **Two-digit RTC years below 80 are 20xx** — the RTC's own pivot.  A
   year register of 0x69 is 2069; only the century register says 1969.
3. **The TSC's rate is now published** (`timer::tsc_hz()`): the std's
   `Instant` (plan 09-10) takes it from `tos->cyclefreq`, or from
   `#c/bintime`'s frequency.
