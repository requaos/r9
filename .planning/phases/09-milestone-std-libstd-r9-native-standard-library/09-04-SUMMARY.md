---
phase: 09-milestone-std-libstd-r9-native-standard-library
plan: 04
subsystem: kernel-time
tags: [rtc, clock, nsec, bintime, tos, x86_64, aarch64, gate]
status: in progress — part A (the x86_64 clock) committed; part B (#c/bintime) proven in a worktree, its port/src diff awaiting the owner's approval
requires:
  - phase: 05
    provides: "the kernel that measures the TSC's rate at boot and prints it; the timer module"
  - plan: 09-03
    provides: "a boot whose exits are swept, so the gate can fork freely"
provides:
  - "x86_64: a wall clock — the mc146818 RTC read once at boot and anchored to the TSC; nsec() answers (platform/q35/rtc.rs, 9eca3b6)"
  - "tos->cyclefreq: the TSC rate the timer measured, written into the Tos exec seeds"
  - "(proven, not applied) #c/bintime on both architectures: 24 bytes, three big-endian 8-byte numbers, a read leaving the offset alone"
affects: [09-10 (std::time: Instant from the TSC at tos->cyclefreq, SystemTime from #c/bintime), 09-11, 09-14]
---

# Plan 09-04 — the wall clock on x86_64 and `#c/bintime`

## Dependency graph

STD-K02.  Part A is x86_64's alone; part B is one `port/src` file (the
console device's `#c/bintime`) and, on each architecture, a hook that
answers it.

## Part A — the x86_64 clock (`9eca3b6`, committed)

- `x86_64/src/platform/q35/rtc.rs`: the mc146818 RTC (ports 0x70/0x71)
  read ONCE, at boot, right after the timer's init (the TSC rate must be
  known) and never again.  The time registers are read outside the
  update cycle and re-read if the second turned under them; the fields
  decode as status register B declares them (BCD or binary, 12 or 24
  hours), the century comes from register 0x32 where it holds one and
  from the 19xx/20xx rule where — as under QEMU — it does not, and a
  reading that names no valid time (a field out of range, February 30,
  a BCD digit above 9, a year before 1970) is refused.  The epoch second
  is anchored against the TSC: `anchor_ns = epoch_ns − tsc_ns(now)`, and
  `nsec()` is the anchor plus the counter's nanoseconds.  Eight unit
  tests: the calendar arithmetic against Python's (days from the epoch
  and back), QEMU's BCD 24-hour shape, binary and 12-hour readings, the
  century register, eleven refused readings, the scaling's range.
- `timer.rs` publishes the rate it resolved (`TimerState::tsc_hz`).
- `syscall.rs`: `nsec_now()` is `rtc::nsec_epoch()`; a boot whose RTC
  gave no time keeps the error "nsec: no RTC".
- `exec.rs`: `tos->cyclefreq` (offset 40 of Tos, after the 40-byte
  `prof`) carries the TSC rate — the one Tos field the kernel writes;
  zero when the calibration failed, the header's "0 otherwise".
  Harvey's libc reads the field in one place, to scale a profile.
- Two boot lines: the date the RTC gave, and `nsec()` answering.

## Part B — `#c/bintime` (proven in a worktree; NOT applied)

`09-04-PORT-DIFF.patch` beside this summary is the `port/src` diff, for
the owner's approval; `09-04-ARCH-DIFF.patch` is the architecture side
and the gate stages that go with it (no approval needed; kept beside it
so the whole change is in one place).  Both apply to `9eca3b6`.

What it does, in `port/src/devcons.rs`:

- a file `bintime` (qid path 11, mode 0444) beside the others, in the
  walk table and so in the directory listing;
- an arch-side clock hook — `BinTime { nsec, ticks, hz }`,
  `set_clock_hook(fn() -> Option<BinTime>)` — the pid hook's idiom: port
  cannot see an architecture's RTC anchor or counter;
- the read: 24 bytes, three big-endian 8-byte numbers; as many WHOLE
  numbers as the buffer holds, always from the record's start; the
  chan's offset is not moved (the arm returns before the offset
  advance); a write is refused.

On the architectures: x86_64's hook reads the TSC once and reports its
count with the nanoseconds derived from that same count; aarch64's does
the same with the generic timer (its `nsec_epoch` was refactored to take
the count, so ticks and nanoseconds share one reading).  Each boot
registers the hook and then runs a self-test that walks, opens and
reads the file twice, two milliseconds apart, and says on the console
whether the nanoseconds and the ticks advanced together — through the
file's own read path, as a program would (until a std program can, plan
09-10).  The x86_64 std gate and the aarch64 smoke gate stage that line.

## Verification (IG-V01)

- **RED, part A** (`09-04-RED-task4.log`, kept): the std gate's new
  stages on the kernel without the clock (`5d8f58a`, whose `nsec()`
  answers "nsec: no RTC"): `TIMEOUT at stage: clock-epoch` — no
  `clock:` line on that kernel at all.
- **GREEN, part A** (`9eca3b6`'s kernel, through the flake app): KVM
  twice (32, 27 s), TCG twice (93, 93 s); 19 stages each; the boot line
  read `2026-11-30 14:56:11 UTC` at a host time of 14:56, and `nsec()`
  `1796050571000516929`; the other eight x86_64 image gates at their
  usual stage counts, each capture stamped by the new line (15:00:44 to
  15:02:18, in order).
- **Part B, in the worktree** (`9eca3b6` + both patches): the four
  bintime tests and the full host suite (1,412 passed, 0 failed); the
  aarch64 crate's tests under qemu (81, 97); clippy at its usual counts
  (port 43, x86_64 55, aarch64 51); the x86_64 std gate under KVM and
  TCG (20 stages) and the aarch64 smoke gate under TCG (30 stages), each
  capture carrying `#c/bintime answers … — advancing`, the two readings
  in each agreeing with each other: x86_64 KVM Δ 4,996,584 ticks =
  2.0017 ms against Δ 2,001,699 ns; aarch64 Δ 157,494 ticks = 2.52 ms
  against Δ 2,519,904 ns.
- **Host, part A**: the x86_64 crate's 225 tests (eight more);
  `cargo xtask test` 1,408 passed, 0 failed; the clippy legs at their
  usual counts.
- **CI** on `5d8f58a` (plan 09-03's push): `xtask` 10 of 10, `gates`
  20 of 20.  `9eca3b6` is not pushed.

## Findings

1. **The donor's `#c/bintime` reports the fast clock.**  Its "clock
   ticks" and "clock frequency" are `fastticks` and `fasthz` — on a PC
   the TSC and its rate — with the nanoseconds taken at the same
   counter reading ("ticks and nsec are synchronized"): a program reads
   the record once and scales its own counter reads thereafter.  So the
   ticks are the TSC's on x86_64 (which a program can read itself:
   `RDTSC` is unprivileged) and the generic timer's on aarch64, not the
   100 Hz or 1 kHz scheduler tick.
2. **The donor's manual page and its code disagree on the byte order.**
   cons(3) says "all integers read or written from bintime are in big
   endian order"; the donor's `readbintime` writes little-endian
   (`vlong2le`).  The requirement quotes the page; this plan follows it.
   The std's reader (plan 09-10) must agree with this kernel, and does
   by construction; a program ported from Harvey that decodes
   little-endian would read a wrong time.
3. **`#c/bintime`'s writes are not served** (the donor's set-the-time,
   trim, set-the-frequency): the file is 0444 here, since the RTC is
   read once at boot and nothing sets the time (the plan's prohibition).
4. **The donor's reader serves whole numbers only** — a 7-byte read
   returns 0.  The draft's own test caught the first version serving a
   partial number.
5. **On aarch64 the console hooks are registered before the second CPU
   comes online**, so a boot line printed from that point precedes the
   `smp:` markers; the smoke gate's new stage sits before them (the
   first run sat after them and the line was already consumed — the
   guest then idled at its prompt for 100 s).
6. **Two-digit years below 80 are 20xx**: the RTC's own pivot.  A
   reading with year register 0x69 is 2069, not 1969; only the century
   register can say 19xx (the test for "before 1970" goes through it).
