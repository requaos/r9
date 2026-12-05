# Plan 09-10 — std::time over the TSC and #c/bintime: summary

**Status (2026-12-05): EXECUTED at the owner's word ("good to push, then
proceed with the plan"), in two halves.**

- **The std half is committed on `main`, pushed 2026-12-05 at the owner's
  second word, with its records `d8d22e2` and the race's fix `5682158`**: `efac712` the std's
  own warnings (found in the pushed 09-09), `e486e00` the RED (the example
  and its manifest entry), `f162930` the backend, `5f4e1f5` the leg,
  `60a6cca` the overlay's README, HowItWorks and UNSAFE-AUDIT.  RED kept
  (`09-10-RED.log`: `Instant::now` panics in std's `unsupported`
  backend), GREEN under KVM and under TCG on the committed sources: the
  std gate's 115 stages, `cargo xtask test` 1,578 passed, 0 failed, 4
  ignored, every commit alone from a clean worktree.
- **The kernel half — `#c/bintime`'s three writes (D-12, D-15) — is on
  `main` since 2026-12-05**, landed at the owner's word ("I approved the
  plan 09-10 kernel diff as well") as `60dce53`, `fb67103` and `0386e26`,
  the branch's three commits cherry-picked over plan 09-11's halves and
  verified with them on one tree before the push.  It was built, proven
  and shown as a diff from its own branch, `plan-09-10-bintime-writes`:
  `1063cd7` the kernel (`port/src/tod.rs`, the console device's writes,
  both architectures' clocks), `8dfdd66` the leg (timetest's two checks on
  the writes; 117 stages), `1aa6afc` the docs.  It touches `port/`,
  `x86_64/` and `aarch64/`, so it was shown as a diff first —
  `09-10-TOD-DIFF.patch`, the branch's whole difference from the `main`
  of its day — before it landed.
  Its RED is kept (`09-10-KERNEL-RED.log`: the write-open fails, "devcons:
  user/pid/random/urandom/bintime are read-only") and its GREEN was taken
  on the branch: `cargo xtask check` and `clippy` over every
  configuration, the std gate's 117 stages under KVM and under TCG over
  the patched kernel, `cargo xtask test` 1,591 passed, 0 failed, 4
  ignored, aarch64's smoke gate under TCG with its clock self-test
  reading `#c/bintime` advancing.

**STD-06's time half is complete; the line is not ticked.**  The std's
two clocks work and are gated, and the writes the owner added to this
plan are applied and gated with them (timetest's eleven checks).  The
line's other half — the allocator's large buffers through `segattach` —
was never built (dlmalloc lives on `brk_` alone, plan 09-01), and is
named in REQUIREMENTS.md as the line's one open item: the owner's to
build, or to retire if the kernel's growing `brk` makes it needless.
Four facts of the kernel were measured in the course of it and
are recorded below — three of the kernel's clock and tick, none fixed; the
fourth, a host test that raced, was fixed at the owner's word the same day
(`5682158`).

## What was built

`std::time` works on r9: the twentieth dispatch edit selects
`sys/time/r9.rs` for r9, which holds no `unsafe`
(`#![forbid(unsafe_code)]`).

- **`Instant` is the processor's time-stamp counter**, scaled by the rate
  the kernel publishes in the Tos (`tos->cyclefreq`, read once into a
  `OnceLock`; a `u128` product and divide, the kernel's own `tsc_ns`).
  No syscall: 16–42 ns under KVM in the leg, 101–238 ns under TCG.  It
  panics, with the kernel's fact in the message, only when the published
  rate is 0.
- **`SystemTime` is `#c/bintime`'s first eight bytes** — nanoseconds
  since the epoch — read as the donor's `nsec()` reads the file: opened,
  read once from its start, closed.  Three syscalls a reading (3.2–7.6 µs
  under KVM, 29–34 µs under TCG), and no descriptor of the program's is
  kept.  The shape is the unix backend's (`Timespec`, seconds signed): the
  day before the epoch is one `SystemTime`, and `MIN` and `MAX` are that
  shape's ends.  A read that fails panics with the kernel's words; the one
  way there is a process out of its 32 descriptors.
- **The floor** (`pal/r9/raw.rs`) gains the two reads, x86_64's by `cfg`:
  `rdtsc` (no privilege, no memory) and `cyclefreq` — the aligned word the
  kernel writes at every exec in the stack's top page, `USTACKTOP - 96 +
  40` (Harvey's 88-byte `Tos` placed 16-aligned 96 bytes below the
  exclusive top, `cyclefreq` after its 40-byte `prof` struct).
- **A timed wait keeps the sync backend's shape.**  Upstream computes what
  remains of a timeout from `Instant`; the futex sleeps it as one
  `sleep(2)`, which its waker ends with a note.  So `recv_timeout` and
  `park_timeout` work with no change to the futex, and a timeout is as
  long as the kernel's tick rounds it.
- **`synctest` gained the check its header had promised for this plan**:
  `mpsc_recv_timeout`, the three answers of a channel's timed receive —
  twelve checks.

### The kernel half: `#c/bintime`'s three writes

cons(3)'s writes are served as the donor's `writebintime` has them, in the
processor's native byte order as the read is: `'n'` and eight bytes set
the time; `'d'` and twelve trim it over a period; `'f'` and eight set the
clock's rate.  They are the hostowner's — the donor's file is 0664, eve's
— asked at the write-open and again at the write, since r9's syscall
layer holds no descriptor's mode.

**`port/src/tod.rs`** (the donor's `port/tod.c`) is the clock's state,
written once for both architectures: an anchor, the counter's rate and a
trim — five atomics under a seqlock's version.  A reading locks nothing,
so it is taken from anywhere a clock is read: the words are read between
two readings of the version, and again if a writer stood inside them or
moved it.  The writers — the boot's anchor and the three writes — exclude
each other with a lock.  Each architecture's clock keeps its counter and
its RTC read and asks `Tod` what a reading means; each registers a second
hook beside its reading one.  No `unsafe` was added anywhere.

**Where it reads the donor differently, and why** (each is a choice the
owner may reverse):

| | The donor | Built |
|---|---|---|
| A trim | whole nanoseconds a slow-clock tick (`delta / n`, truncated) | exact nanoseconds of the fast clock; reaches `delta` at the period's end |
| A trim replaced before its period | the part already folded stays, as far as `todget` had run | the part already gone is kept; the new one runs from where the clock stands |
| A delta past its period | the per-tick delta is truncated; the reading stands still under the monotonic guard | the period is lengthened to the delta, so the rate never turns negative |
| A rate change | the reading steps by the correction since the last fix (a second or two) | the reading is continuous at the write; a trim in progress goes on at its own slope |
| An unknown letter | passes in silence (the `switch` has no default) | refused, `Ebadtimectl` |
| A negative `'n'` | a one-tick trim | refused |
| The permission | the file's mode (0664, eve's) at open | the hostowner's rule at the write-open and at the write |

The rate the kernel's own tick and `tos->cyclefreq` go by stays the
timer module's: `'f'` is the wall clock's rate alone.  So after an `'f'`
write `SystemTime` and `Instant` scale the one counter by two rates.

## The design, and why

**The Tos's word is the rate, and nothing else.**  The kernel measures
the TSC against the PIT at boot (`timer::tsc_hz`: CPUID's answer is
believed only within one per cent of a measurement) and writes the rate
at every exec.  The std reads that word once and never asks again: the
kernel never rewrites it.  The rate is checked where it is used, by the
leg, not at every read.

**`SystemTime` takes a descriptor for the length of a read and no
longer.**  A descriptor kept open for the process's life would cost one
of 32 for a clock a program may read once; the donor's `nsec()` opens,
reads and closes too.  The cost is three syscalls, about 5 µs — fine for
a wall clock, which is not a monotonic clock's business (`Instant` is
the one to measure with).

**The leg measures the shortest of five sleeps, and the gate judges the
readings itself.**  CI runs the std gate under TCG on shared runners,
where one late sleep is the host's doing.  A sleep can only be long — the
kernel wakes a sleeper at a tick boundary, or later when the host runs
the guest's processor again — so the shortest of five is the kernel's own
length for it.  The program holds it to ±30 ms; the driver reads each
clock's shortest and the wall clock's seconds and holds them to 80–120 ms
under KVM (the plan's ±20) and 80–133 under TCG, where a runner's load
can hold each of five sleeps a little.

**The kernel's writes are shown, not applied.**  `port/src` and the
architectures are the owner's to approve by diff (D-14's way, the
`smp-port` diff's).  The branch is the whole of the half — kernel, leg
and docs — so it lands whole or not at all; nothing of it is on `main`.

## The RED, kept

- `09-10-RED.log` (at `b80c395`, the overlay as it stood): `Instant::now`
  panics — "time not implemented on this platform", std's `unsupported`
  backend — before the first check; the process dies "rust: abort".
- `09-10-KERNEL-RED.log` (the kernel at `b80c395`, the branch's timetest):
  the nine checks of the std half pass; `bintime-writes` fails at its
  first step, the open for writing — "devcons: user/pid/random/urandom/
  bintime are read-only" — and the program exits 1.

## Verification

| What | Result |
|---|---|
| `timetest` alone, untraced, over the backend (11 KVM guests, 4 TCG) | PASS 9 in every one |
| The std gate on the committed tree, KVM | 115 stages, 111 s |
| The std gate on the committed tree, TCG | 115 stages, 131 s |
| `cargo xtask test` on the committed tree | 1,578 passed, 0 failed, 4 ignored |
| `efac712` alone (clean worktree) | the image builds, no `std` warning; the overlay's tests |
| `e486e00` alone | the image builds (timetest over the `unsupported` backend) |
| `f162930` alone | the image, the overlay's tests, and a guest: PASS 9 |
| `5f4e1f5` alone | the gate, 115 stages under KVM (95 s) and TCG (114 s) |
| The kernel half: `cargo xtask check`, `clippy` | clean over every configuration |
| The kernel half: the std gate, KVM | 117 stages, 98 s |
| The kernel half: the std gate, TCG | 117 stages, 114 s |
| The kernel half: `cargo xtask test` | 1,591 passed, 0 failed, 4 ignored |
| The kernel half: aarch64's smoke gate, TCG | all stages, its clock self-test reading `#c/bintime` advancing |
| CI on the pushed `b80c395` | `xtask` 10 of 10, `gates` 22 of 22 |

The host suite was run six times across the day (four on the committed
tree, two on the branch's) and was red three times, every time on one
test that is not this plan's — `devcons::tests::
swap_reports_the_memory_counters` ("the length is the content's", 482
against 439): it passed alone and single-threaded, and its source and its
subject are byte-identical to `b80c395`.  It is under "Findings".

**In the guest, over the patched kernel** (`timetest`'s measured lines):
a set of two seconds stood 2000.0 ms from the clock it moved; a trim of
two seconds over two, 504.5 ms in, left the clock 1495.5 ms on (a
nanosecond back for each that passes) and, its period gone, 0.0 ms from
where it was found; at twice its rate the clock ran 100.7 ms in 201.4;
and a last set put it back to within 0.0 ms.

**What the tests caught before any guest did.**  The module's own host
tests found three wrongs in the first `adjust`, each of which a guest
would have shown as a clock a second off: a rate change cleared a trim
in progress; then it counted the trim's part gone twice; then it read
that part off the anchor it had just moved.  A fourth test was wrong
itself, not the code — its list of the readings a whole state can give
lacked one, and 4.2 million readings were called mixed: every one of them
that one value.  The seqlock held throughout (23.7 million readings, none
torn).

**What the gate caught**: its whole-capture count refused the leg's own
green run — 8 `ok` lines of 9 — because the count's pattern took letters
and hyphens and one check is named `systemtime-past-2020`.  The count was
right to exist; the pattern takes digits now.

## Findings for the kernel

None is corruption; none is fixed; each is measured against the host's
own clock unless said, and is the owner's to weigh.

1. **A sleep returns up to one tick early.**  `sys_sleep` arms
   `ticks + ceil(ms / 10)` and `tick_timeouts` wakes the sleeper when the
   count passes it (`x86_64/src/syscall.rs`), so a sleep ends at a tick
   boundary: a 100 ms sleep takes 90–102 ms (91.4 is the least measured),
   and a 50 ms timeout can end at 40.  The donor's
   `tsleep` is a relative timer on the fast clock and has no such error.
   What it costs `std`: `thread::sleep(d)` returns up to 10 ms before
   `d`, and a `recv_timeout` can end a tick early.
2. **The tick is not worth 10 ms.**  `tick()` re-arms the TSC-deadline
   one-shot from the handler's entry — `rdtsc() + delta`
   (`x86_64/src/platform/q35/timer.rs`) — so each tick is longer than the
   last by the interrupt's own latency, and it accumulates.  A single
   sleep stands anywhere in 91–102 ms (the phase it starts at); each
   sleep after the first in a run of them measures the tick's own length,
   and those measured 100.4–101.9 ms for ten by both of the guest's
   clocks (most within 100.9–101.5).  Fifty ticks took 497–510 ms of the
   host's clock — the loops' overheads included — while the guest's TSC
   clock read 495.5–504.8 over the same instants.  So the 100 Hz
   timebase runs about 1.3 % slow (nineteen minutes a day), while the
   nanosecond clock — TSC-anchored, what `Instant` and `SystemTime` are —
   runs at the host's rate.  Under TCG the periodic LAPIC tick measures
   101.4–102.2 for ten; that is the emulator's, and was not chased.  The
   usual shape arms the next deadline from the last one, not from now.
3. **The wall clock stands up to 1.3 s behind real time, by
   construction.**  The anchor takes the RTC's whole second at the instant
   of the read, without the fraction of that second already gone (the
   module says so: "one second of it at most, at the anchor: the RTC's
   granularity"); in QEMU the emulated second's boundary is itself a
   little late.  Measured against the host at the kernel's own boot line,
   eight boots: 0.30–1.12 s behind; at a std program's reading, six: 0.48–1.32.
   The rate is right (the instants above); only the anchor is coarse.
   Setting the clock is what `'n'` is for — the kernel half.  A
   sub-second anchor would wait for the RTC's second to turn (up to a
   second of boot).
4. **A host test races**: `devcons::tests::
   swap_reports_the_memory_counters` reads `#c/swap` over several
   regenerations of the file and compares the byte count with one more
   regeneration, so a counter another test moves in between fails it
   (482 against 439: one counter line left).  Red in 3 of 6 full runs
   today (2 of 4 on the committed tree, 1 of 2 on the branch's), 1 of 3
   runs of `port`'s tests alone; green alone and with
   `--test-threads=1`.  Untouched by this plan.  A fix is the owner's
   call under the `port` rule: compare against a length taken while the
   counters are held (as evicting tests hold the stats lock), or assert
   the text's own lines and not the file's length twice.

   **Fixed at the owner's word the same day (`5682158`) — and the cause
   was not a counter moved but the hooks.**  The test never installed the
   stub swap hooks itself, so what it read was the stubs' snapshot or the
   all-zero default's (43 bytes the shorter: 482 − 439) by whether a
   sibling test's `install_swap_hooks_once()` had fired yet.  The file is
   read three times (whole, its length, at an offset), and the `Once`
   landing between two of the reads failed the test at three of its
   assertions by turn — the length, the offset read, and "nothing after
   the blocks line", where the streaming read had set the end of one
   content behind another.  Red in 19 of 80 runs of `port`'s test binary
   on the unfixed tree.  The fix is the test's own line, the install
   first; 0 red of 300 runs after.  Found beside it by reading:
   `pageout`'s whole-block test counts into the block counters the file
   prints (twice out, once in) without the guard the page cache's tests
   hold — 0 to 2 keeps the digits, so it would have torn the offset read
   and not the length; it holds `stats_test_guard()` now.

## Limits, recorded

None of these is corruption observed; each is a limit until the plan
named.

- **x86_64 only.**  The overlay's `sys::pal::r9` is selected for x86_64
  alone; the time arm is too (`raw::rdtsc` and `raw::cyclefreq` are
  x86_64's by `cfg`).  aarch64's std is plan 09-14's; its clock is ready
  for it (the same `Tod`).
- **`SystemTime::now` costs three syscalls** and panics at a process's
  32nd descriptor; **`Instant::now` panics** if the kernel publishes a
  rate of 0 (it never has: the timer refuses to publish one it does not
  trust).
- **A timed wait is the tick's**: up to a tick early and 1.3 % long
  (findings 1 and 2), and its wake is still a note (09-09's limit).
- **The wall clock is the RTC's**, a whole second behind at boot
  (finding 3), until something sets it.  No program of the image writes
  `#c/bintime` yet; a timesync is a plan of its own.
- **Under TCG the rate is the host's** as measured through an emulated
  PIT; the leg's bound under TCG is loose on purpose.
- **A trim's delta is kept when it is replaced**; the donor's depends on
  when its `todget` last ran.  A choice, recorded above.

## What differs from the plan

- **Two halves.**  The plan's tasks are the std's (the arm, the backend,
  the example and the leg); D-15 adds the writes to it.  The std half is
  on `main`; the kernel half is the branch, for the owner's word.
- **The shortest of five sleeps**, where the plan says "the cross-check
  against sleep": CI's TCG runners made one sleep's reading the host's.
- **The gate judges the readings** (each clock's shortest, the wall
  clock's seconds), where the plan's leg names the bounds.
- **`synctest` grew by one** (its header's promise of a timed receive
  with this plan).
- **The backend's file is `sys/time/r9.rs`** as the plan names, reached
  through `crate::sys::pal::raw` — `pal::r9` is a private module, and the
  fs backend's route is the glob re-export in `pal/mod.rs`.

## Found beside the plan

- **The std of the pushed 09-09 built with five warnings of its own**
  (`drop` of a copied syscall result in `futex.rs`), unnoticed in the
  gates' logs: fixed in `efac712`; the build's line is gone.  `bigblock`'s
  unused `mut` (`examples/bigblock/src/main.rs:519`, the large-memory
  gate's) is not this plan's and still stands.
- **`sleep` is not in the chain image** ("sleep: namec: does not exist"):
  the host's clock was brought against the guest's through timetest's own
  lines instead.
- **The gate's count takes digits in a check's name.**
- **Tools** (scratch, `target/ap-debug/p9-10/`): `run-many.sh` (n
  untraced guests of the image as it stands), `hostrate.expect` (every
  line of timetest stamped with the host's clock), `bootlag.expect` (the
  kernel's boot clock line against the host's), `gate-leg.sh` (the std
  gate once, its capture kept), `run-wt-guest.sh` (a scratch boot over
  another checkout's image), `verify-commits.sh`.

## Open

- **The kernel half is landed** (2026-12-05): `60dce53`, `fb67103`,
  `0386e26` on `main`.  What keeps STD-06 unticked is its allocator half:
  large buffers through `segattach` were never built — the owner's to
  build, or to retire.
- The three findings above that stand: which to fix, and in what order.
  The first two are one place each (`sys_sleep`'s deadline; `tick()`'s
  re-arm); the fourth is fixed (`5682158`).
- **The push is made**: the std half and its records went to `origin`
  2026-12-05 at the owner's word for the race's fix (`16403c9`, CI green
  on both workflows); the kernel half, landed, goes with plan 09-11's
  records at the owner's word "I approve the push of all committed work".
- aarch64: the std is plan 09-14's.
- Plan 09-11 (`std::process`, `std::env`, pipes and stdio) is done;
  09-12 (`std::net`) is what remains `unsupported`.
