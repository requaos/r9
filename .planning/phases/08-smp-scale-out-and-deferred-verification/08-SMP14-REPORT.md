# Phase 8 — `#c/sysstat` per-CPU accounting (`SMP-14`) and >2-CPU bring-up (`SMP-10`)

**Date:** 2026-12-12
**Branch:** `phase-08/sysstat-smp-scale` (worktree `.worktrees/phase-08-sysstat-smp-scale`)
**Commits:** `c7379d2b` (per-CPU accounting), `3773327c` (gate DTB
override), and the report/evidence commit on top of them.
**Venue:** aarch64 `virt` under QEMU 11.1.2 HVF on darwin-aarch64.
The x86_64 `q35cpu` kernel is build-only on this host (no KVM/TCG x86
venue here).

---

## 1. What landed (`SMP-14`)

`#c/sysstat` keeps Plan 9's exact `cons(3)` shape: one line per online
CPU, ten numbers in twelve-wide fields (121 bytes a line including the
newline), `0666`, and a write resets every count.  Its last three
numbers are now accounted on every processor:

| Field | Meaning | Source |
|------:|---------|--------|
| 7 | load average, milli-CPUs, decayed | `smp::account_tick(runnable)` |
| 8 | idle time, percent (0..=100) | `smp::enter_idle` / `smp::exit_idle` |
| 9 | interrupt time, percent (0..=100) | `smp::enter_irq` / `smp::exit_irq` |

### Design

- `CpuCounters` gained `load_milli`, `idle_cycles`, `irq_cycles`,
  `total_cycles`, the in-flight window starts and the interrupt nesting
  depth, all `AtomicU64`/`AtomicBool`, and the whole slot is
  `#[repr(align(64))]` so a CPU's tick never false-shares a neighbour's
  counters.  Every hot-path hook is relaxed atomics on the calling CPU's
  own slot; no lock is taken on the tick, interrupt or idle path, and
  `port/src/smp.rs` stays `#[forbid(unsafe_code)]`.
- The load is the fixed-point decaying average the task named:
  `load = (load * 19 + runnable * 1000) / 20`, no floating point.
  `runnable` is the CPU's own runnable count: its lock-free run-queue
  length (`RunQueues::runnable_for_cpu`, raised under the queue lock and
  read relaxed) plus one when a process is running (the CPU is not in
  its idle window).
- Idle and interrupt time follow the donor's `proc.c::accounttime`
  shape: clock deltas at the idle window's edges and around interrupt
  handlers, accumulated in cycles; `total_cycles` accumulates the
  between-tick deltas.  Percentages are computed on read, clamped to
  `0..=100`, so no frequency is needed (a share is a ratio of the same
  counter).  A nested handler raises the depth but arms the start only
  at the outermost entry, so overlapping handlers are one window.
- The arch supplies one new `SmpArch::cycles` hook: TSC on x86_64,
  `CNTPCT_EL0` on aarch64 `virt`, `rdtime` on riscv64 (which doubles as
  its watchdog clock).
- Wiring: both timer ticks call `account_tick(proc::runnable_count())`;
  both `trap::idle_wait()` arms open/close the idle window; both
  `dispatch_irq()` paths open the interrupt window after the spurious
  check and close it **before** `preempt()` (which may not return — a
  window left open would count all later time as interrupt).
- A `#c/sysstat` write zeroes the load and both windows with the counts
  (`CpuCounters::reset`); the interrupt nesting depth is deliberately
  left alone so an already-entered handler still pairs its decrement.

### Cost, relative to what the owner named

The owner's deferral named "the clock read at every trap's entry and
exit and at the idle window's edges".  This implementation reads the
clock **only** at interrupt and idle window edges (plus once per tick
for `total_cycles`): syscall and page-fault entry/exit are untouched, so
the measured cost is a subset of the shape the owner described.  The
before/after table is in §3.

### Tests

`port/src/smp.rs` pins: 0 runnable decays to 0; 1 runnable converges to
`981..=1000`; 2 runnable to `1981..=2000`; idle 100 % when the window is
all idle and 0 % when all busy; interrupt share sums nested handlers
once; percentages clamp.  `port/src/devcons.rs` pins: exactly
`cpus * 121` bytes and ten fields a line for 1, 2, 4 and 8 CPUs; a write
zeroes every counted column (1..9) on every processor while column 0
stays the CPU index.  `port/tests/sysstat_accounting.rs` drives the same
public API through a **registered** `SmpArch::cycles` hook (integration
binaries have no `cfg(test)` override).

---

## 2. `SMP-10` audit: hidden two-CPU assumptions

Searched both arch crates, `port/` and the boot/AP-bringup paths for
literal 2-CPU bounds, fixed two-slot per-CPU tables and CPU-count
comparisons (`MAX_CPUS`, `[_; 2]`, `== 1`, `cpu < 2`, `nclu`,
`conf.nmach`).  Every per-CPU table found is sized by
`port::smp::MAX_CPUS = 64`; no fixed two-slot per-CPU array exists.

| Area | Finding |
|------|---------|
| `x86_64/src/platform/q35/acpi.rs` | MADT CPU array `[MadtCpu; MAX_CPUS]` (64); overflow counted in `dropped_cpus`. |
| `x86_64/src/smp.rs` | `AP_MACH_VAS: [AtomicU64; MAX_CPUS]`; `start_aps` starts every non-BSP MADT CPU with dense ids `1..started`; one mailbox, serialized by the online wait.  Each per-CPU `Mach` owns its GDT/IDT/TSS. |
| `x86_64/src/platform/q35/lapic.rs` | IPI routing by published APIC id; xAPIC/x2APIC both covered. |
| `aarch64/src/smp.rs` | `PER_CPU: [PerCpu; MAX_CPUS]`; DTB `/cpus` discovery capped at `MAX_CPUS`; PSCI `CPU_ON` per node (dense QEMU ids). |
| `aarch64/src/platform/virt/gic/*` | GICv3 SGI target list `1 << cpu`; GICv2 target bits 16..23 (8 PEs); per-CPU GICR/interface init. |
| `aarch64/src/l.S` | `SECONDARY_STACKS` is 8 x 64 KiB, index = cpu id — exactly covers `-smp 8` (ids 1..7).  **>8 CPUs on aarch64 needs this table grown**; not a 4/8 blocker. |
| `port/src/sched.rs` | `idle_mask` is one `u64` (64 CPUs); queues `[CpuQueue; 64]`. |
| `{x86_64,aarch64}/src/kstack.rs` | Per-**process** stacks, not per-CPU; no CPU count in the arena. |
| `{x86_64,aarch64}/src/proc.rs` | Run queues `RunQueues<64>`; no two-CPU branch. |

**Blockers found and fixed:** none prevented 4 or 8 CPUs from booting.
The one functional gap for a scale-out *gate* run was the committed
machine DTB, which declares two CPU nodes; a `-smp 4` QEMU with that DTB
never starts CPUs 2..3 (PSCI `INVALID_PARAMETERS`).  The aarch64 smoke
gate now honours `R9_DTB_SRC` (a QEMU `-machine dumpdtb` file at the
requested `-smp`) while its default stays the package's two-CPU DTB
(`3773327c`).

---

## 3. `perfbench` before/after

Venue: `nix run .#boot-r9-swap` on aarch64 `virt`, HVF, `-smp 2`,
1 GiB, the swap image's `perfbench`, `R9_PERF_RUNS=3`.  "Before" is
`main` at `70a119ea`; "after" is this branch's kernel.  Values are
`per=` nanoseconds per call; `median` is of the three runs.

| measurement | before r1 | before r2 | before r3 | before med | after r1 | after r2 | after r3 | after med | Δ med |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| `nsec` (syscall floor) | 989 | 1659 | 1022 | **1022** | 1035 | 1037 | 1098 | **1037** | +15 (+1.5 %) |
| `fork_exit_await` | 334958 | 557367 | 428405 | **428405** | 342910 | 432991 | 408194 | **408194** | −20 211 (−4.7 %) |
| `pwrite_100` | 396 | 673 | 391 | **396** | 424 | 494 | 517 | **494** | +98 |
| `pwrite_4k` | 389 | 617 | 414 | **414** | 424 | 518 | 452 | **452** | +38 |
| `pwrite_12k` | 484 | 665 | 627 | **627** | 574 | 689 | 617 | **617** | −10 |
| `pread_12k` | 16449 | 19883 | 18691 | **18691** | 16261 | 18445 | 17315 | **17315** | −1 376 |
| `pwrite_100_shared` | 663 | 717 | 635 | **663** | 593 | 718 | 653 | **653** | −10 |
| `attach_detach` | 1547 | 2487 | 1471 | **1547** | 1530 | 1384 | 1463 | **1463** | −84 |
| `attach_detach_shared` | 2443 | 2669 | 5533 | **2669** | 2656 | 2635 | 2517 | **2635** | −34 |
| `touch_shared` round 2 / page | 7241 | 9431 | 9657 | **9431** | 5184 | 10919 | 8685 | **8685** | −746 |
| `touch_private` round 2 / page | 466758 | 486973 | 432879 | **466758** | 329534 | 304597 | 297191 | **304597** | −162 161 |

**Reading:** the one metric that isolates syscall entry/exit with no
user-buffer work (`nsec`) moved +15 ns (1.5 %), an order of magnitude
inside its own run-to-run spread (989–1659 ns before); the syscall path
has no new work at all.  Every other delta is inside the venue's
run-to-run noise, in both directions.  The accounting's real added work
is one cycle read plus four relaxed stores per 1 ms tick per CPU (and
two cycle reads per interrupt/idle edge): at 1 kHz that is roughly
4,000 atomics/s/CPU, below the measurement's noise floor on this venue.
The `#c/sysstat` read path only adds three relaxed loads per CPU.

Raw captures:

- before: `/Users/neilskinner/code/r9/target/gates/swap-r9/swap-r9.log`
- after:  `.worktrees/phase-08-sysstat-smp-scale/target/gates/swap-r9/swap-r9.log`

---

## 4. `-smp 4` / `-smp 8` serial evidence

Driver: `.planning/phases/08-smp-scale-out-and-deferred-verification/sysstat-smp.expect`
through the real smoke gate, with a QEMU-generated machine DTB:

```sh
qemu-system-aarch64 -M virt,gic-version=3 -cpu cortex-a72 -smp 4 -m 1024M \
  -machine dumpdtb=/tmp/virt-smp4.dtb -display none
R9_SMP=4 R9_DTB_SRC=/tmp/virt-smp4.dtb R9_ACCEL=hvf \
R9_SMOKE_DRIVER=$PWD/.planning/phases/08-smp-scale-out-and-deferred-verification/sysstat-smp.expect \
  nix run .#boot-r9-smoke
```

Each run asserted every CPU's `smp: cpu N online` line (1..smp-1) and
`smp: tlb shootdown ok`, reached rc's prompt, then read the file.  The
`since-boot` rows are the raw Plan 9 fields (`load`, `idle %`, `irq %`
shown; the rest are the counts).  Both rounds are listed; every round
passed.  Every live `#c/sysstat` line in the captures is exactly **120
bytes** (ten 12-wide fields) plus the newline — 121 a line — and `cat`
returned 4 lines at `-smp 4` and 8 at `-smp 8`, twice per boot (before
and after the reset).

### `-smp 4` (HVF), round 1

```
SYSSTAT-EVIDENCE since-boot cpu=0 load=362 idle=63 irq=1 cs=120 intr=220 syscall=427 pf=70 tlbpurge=0
SYSSTAT-EVIDENCE since-boot cpu=1 load=433 idle=71 irq=0 cs=135 intr=187 syscall=375 pf=57 tlbpurge=1
SYSSTAT-EVIDENCE since-boot cpu=2 load=77  idle=66 irq=0 cs=10  intr=66  syscall=624 pf=37 tlbpurge=1
SYSSTAT-EVIDENCE since-boot cpu=3 load=3   idle=98 irq=0 cs=19  intr=67  syscall=28  pf=4  tlbpurge=1
SYSSTAT-EVIDENCE since-boot lines=4 cpus=4
SYSSTAT-EVIDENCE wc-lines=4 cpus=4
SYSSTAT-EVIDENCE reset syscalls before=1454 after=65
```

After the write (a fresh window; the live guest keeps counting):

```
SYSSTAT-EVIDENCE after-reset cpu=0 load=0   idle=100 irq=13 cs=9  intr=23 syscall=32 pf=0 tlbpurge=0
SYSSTAT-EVIDENCE after-reset cpu=1 load=186 idle=60  irq=0  cs=18 intr=12 syscall=33 pf=5 tlbpurge=0
SYSSTAT-EVIDENCE after-reset cpu=2 load=41  idle=98  irq=0  cs=0  intr=4  syscall=0  pf=0 tlbpurge=0
SYSSTAT-EVIDENCE after-reset cpu=3 load=41  idle=97  irq=0  cs=0  intr=4  syscall=0  pf=0 tlbpurge=0
```

Round 2 (same command, fresh boot): all 4 online, `wc-lines=4`,
`since-boot` load `270/629/0/44`, idle `64/36/100/98`, irq `1/0/0/0`,
reset syscalls `1452 -> 65`.

### `-smp 8` (HVF), round 1

```
SYSSTAT-EVIDENCE since-boot cpu=0 load=442 idle=43 irq=3 cs=128 intr=74 syscall=413 pf=67 tlbpurge=0
SYSSTAT-EVIDENCE since-boot cpu=1 load=826 idle=35 irq=0 cs=144 intr=133 syscall=1014 pf=101 tlbpurge=1
SYSSTAT-EVIDENCE since-boot cpu=2 load=0   idle=74 irq=0 cs=0 intr=80 syscall=0 pf=0 tlbpurge=1
SYSSTAT-EVIDENCE since-boot cpu=3 load=0   idle=77 irq=0 cs=0 intr=79 syscall=0 pf=0 tlbpurge=1
SYSSTAT-EVIDENCE since-boot cpu=4 load=0   idle=76 irq=0 cs=2 intr=78 syscall=3 pf=0 tlbpurge=1
SYSSTAT-EVIDENCE since-boot cpu=5 load=0   idle=76 irq=0 cs=0 intr=80 syscall=0 pf=0 tlbpurge=1
SYSSTAT-EVIDENCE since-boot cpu=6 load=0   idle=73 irq=0 cs=1 intr=75 syscall=3 pf=0 tlbpurge=1
SYSSTAT-EVIDENCE since-boot cpu=7 load=0   idle=76 irq=0 cs=9 intr=74 syscall=21 pf=0 tlbpurge=1
SYSSTAT-EVIDENCE since-boot lines=8 cpus=8
SYSSTAT-EVIDENCE wc-lines=8 cpus=8
SYSSTAT-EVIDENCE reset syscalls before=1454 after=65
```

After the write:

```
SYSSTAT-EVIDENCE after-reset cpu=0 load=97  idle=27 irq=7 cs=18 intr=15 syscall=43 pf=5 tlbpurge=0
SYSSTAT-EVIDENCE after-reset cpu=1 load=129 idle=85 irq=0 cs=9  intr=17 syscall=22 pf=0 tlbpurge=0
SYSSTAT-EVIDENCE after-reset cpu=2 load=41  idle=99 irq=0 cs=0  intr=5  syscall=0  pf=0 tlbpurge=0
SYSSTAT-EVIDENCE after-reset cpu=3 load=41  idle=97 irq=0 cs=0  intr=4  syscall=0  pf=0 tlbpurge=0
SYSSTAT-EVIDENCE after-reset cpu=4 load=41  idle=99 irq=0 cs=0  intr=4  syscall=0  pf=0 tlbpurge=0
SYSSTAT-EVIDENCE after-reset cpu=5 load=41  idle=98 irq=0 cs=1  intr=4  syscall=0  pf=0 tlbpurge=0
SYSSTAT-EVIDENCE after-reset cpu=6 load=41  idle=98 irq=0 cs=0  intr=4  syscall=0  pf=0 tlbpurge=0
SYSSTAT-EVIDENCE after-reset cpu=7 load=41  idle=99 irq=1 cs=0  intr=4  syscall=0  pf=0 tlbpurge=0
```

Round 2 (same command, fresh boot): all 8 online, `wc-lines=8`,
`since-boot` load `352/646/0/0/0/0/0/0`, idle `73/29/100/99/99/97/99/99`,
irq `1/0/0/0/0/0/0/0`, reset syscalls `1454 -> 65`.

**Truthfulness notes:** the secondary CPUs spend the prompt wait in
their idle windows, so their idle share climbs toward 100 % and their
interrupt share rounds to 0 (a secondary's tick handler is only the
re-arm, the heartbeat, the shootdown poll and this accounting — well
under 1 % of a 1 ms tick on HVF).  CPU 0 carries the console sweep, so
its interrupt share is nonzero (1–13 % depending on window and load).
The load follows the runnable count: CPUs with work since boot read
hundreds of milli-CPUs, and a freshly reset idle CPU reads 0–41 as its
window starts.

---

## 5. Verification (inside `nix develop`, twice consecutively)

| Step | Round 1 | Round 2 |
|---|---|---|
| `cargo xtask check` | pass | pass |
| `cargo xtask clippy` | pass | pass |
| `cargo xtask test` | pass (131 suites, 0 failed) | pass (131 suites, 0 failed) |
| `cargo xtask build --arch x86-64 --config q35cpu` | pass | pass |
| `cargo xtask build --arch aarch64 --config virtshell` | pass | pass |
| `nix run .#boot-r9-smoke` (`-smp 2`) | pass, ALL STAGES | pass, ALL STAGES |
| `nix run .#boot-r9-std-a64` (`-smp 2`) | pass | venue note below |
| smoke `-smp 4` + sysstat driver | pass | pass |
| smoke `-smp 8` + sysstat driver | pass | pass |

**`boot-r9-std-a64` venue note:** the first round passed every stage,
including `thrtest: available_parallelism = 2 (#c/sysstat holds 2
lines)` and `thrtest: after a write #c/sysstat counts 4 system calls (it
counted 6079)`.  Two later attempts failed **only** `timetest`'s
sleep-rate check (shortest of five 100 ms sleeps: 147.5 ms and 148.0 ms
against a 130 ms bound), while the host was at load average ~20–27 with
another venue's QEMU holding a core.  A control run on unmodified
`main` at the same moment failed identically (146.6 ms), so the failure
is host contention, not this change; the thrtest `#c/sysstat`
parallelism and reset checks were green in every attempt.

### Captures

- perf before: `/Users/neilskinner/code/r9/target/gates/swap-r9/swap-r9.log`
- perf after: `.worktrees/.../target/gates/swap-r9/swap-r9.log`
- smoke `-smp 2`: `.worktrees/.../target/gates/smoke-r9/smoke-r9.log`
- std `-smp 2`: `.worktrees/.../target/gates/std-r9-a64/std-r9-a64.log`
- smoke `-smp 4`: `.worktrees/.../target/gates-tmp/sysstat-smp4*/smoke-r9.log`
- smoke `-smp 8`: `.worktrees/.../target/gates-tmp/sysstat-smp8*/smoke-r9.log`
