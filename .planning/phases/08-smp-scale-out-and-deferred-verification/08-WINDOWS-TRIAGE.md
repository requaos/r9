# Phase 8 (`SMP-06` / `SMP-10`) — Live `WINDOWS.md` Re-Homing & Triage Plan (`#49`, `#66`, `#70`)

**Date:** 2026-12-12  
**Live Ledger:** `.planning/WINDOWS.md` *(preserving all 23 existing v3.x rows + re-homed Phase 8 items from frozen `.planning/legacy/WINDOWS.md`)*  
**Live Ledger Counts:** `15 open` · `2 waived` · `9 fixed` · `26 total`

---

## 1. Ledger Re-Homing Summary

- `.planning/legacy/WINDOWS.md` remains **frozen and untouched** (v2.0–v2.1 archive: 72 rows).
- `.planning/WINDOWS.md` (already tracking 23 live v3.x rows, IDs `1..23`) now carries the three Phase 8 `SMP-06` legacy items re-homed as live IDs `24..26` with zero loss to existing v3.x entries:

| Live ID | Legacy ID | Topic | Status in `.planning/WINDOWS.md` |
|---|---|---|---|
| **#24** | legacy `#49` | aarch64 HVF fork-child stale instructions / `rc` argv fault | **`fixed`** (closed 2026-12-12; `SMP-05` series is standing reopener) |
| **#25** | legacy `#66` | x86_64 silent triple fault under 8-way bulk transfer (`boot-r9-stress-x64`) | **`waived`** (live pending x86_64 KVM re-test post-`667b545`/`b13744a`/`10f675e`) |
| **#26** | legacy `#70` | aarch64 `sched_loop` `Resume::Return(frame)` skips note delivery | **`open`** (Phase 8 kernel fix required) |

### Historical Legacy Open-Entry Note
The remaining 50 `open` rows in frozen `.planning/legacy/WINDOWS.md` are v2.0–v2.1 Harvey-repo harness/build deviations or early stubs already superseded on r9 `main` (`#11` devcons RX, `#12` devproc status/args, `#19` `#c/pid`, `#21` 4-string `stat(5)` muid, `#52` `touser`, `#53` x86_64 demand text, `#54` & `#69` x86_64 `nsec()` + `#c/bintime`). Only the three Phase 8 `SMP-06` kernel items (`#49`, `#66`, `#70`) needed re-homing into the active v3.x `.planning/WINDOWS.md` ledger.

---

## 2. WINDOWS `#49` — Closed (`fixed`)

- **Original symptom:** Intermittent HVF-only `rc` fork-child corruption (`pushword but no argv!`, `strncmp` fault at `0x1`, or bogus jump to `0x318e7` on `pid 49`).
- **Root causes & landed fixes (all on `main`):**
  1. `cb9cde3` — `isb` after `TTBR0_EL1` / `TTBR1_EL1` writes in `aarch64/src/vm.rs::switch()`.
  2. `57e2952` — `dsb ishst` + full `tlbi vmalle1is` hardening before table switches.
  3. `79c55b1` — `clean_dcache_to_pou` + `invalidate_icache_all` (`ic ialluis; dsb ish; isb`) in `rfork_copy` (fixing the `CTR_EL0.DIC=0` stale-instruction residual).
  4. `46a5c87` — `TextCopy` single text-copy path + deterministic boot-time selftest (`icache: rfork text-copy selftest 64/64 fresh`; panics unless `64/64`).
  5. `339036f` — Phase 5 `-smp 2` HVF kernel-stack ownership fixes.
- **Verification since fix:** Zero fork-child stale-instruction or `pushword` fires across Phase 9's `boot-r9-std-a64` + `boot-r9-std-suite-a64` (29/29 binaries) HVF passes and Phase 6's multi-VM HVF gates (`vmnet`, `stream`, `stream-crl`, `stream-rekey`, `three-vm-vde`, `three-vm-vde-star`).
- **Standing reopener:** Any fork-child stale-instruction fault or `rc` `pushword`/argv corruption observed during the Phase 8 `SMP-05` full HVF confidence series (`smoke 1753`, `net-smoke 36`, `tier-1 10`, `cpu 36`).

---

## 3. WINDOWS `#70` — Reproduction & Fix Plan (`open`, `aarch64`)

### Root Cause
In `aarch64/src/proc.rs:3080-3133`, `sched_loop()` runs on the per-CPU scheduler stack with IRQs masked:
```rust
Some(Resume::Return(frame)) => unsafe { crate::trap::trap_return(frame) },
```
Any `Ready` process whose `blocked_in_kernel == false` — i.e., a process preempted at EL0 or a fork child taking its very first run — re-enters EL0 directly via `trap_return(frame)` without crossing `crate::trap::deliver_notes(frame)`. A note posted while that process was off-CPU therefore sits undelivered until the process's next tick, syscall, or demand fault.

### Fix Design Options

1. **Option A (Recommended) — Per-proc kstack trampoline (`resume_el0_with_notes`):**
   - When `pick_next()` selects a `Resume::Return(frame)` proc, check whether the proc has any pending notes (`!p.notes.is_empty()` or `has_pending_notes()`) while still holding `PROC_TABLE`.
   - **Fast path (no pending notes, 99.9%+ of switches):** keep the existing `trap_return(frame)` path untouched (zero overhead on normal switches).
   - **Note-pending path:** `pick_next()` already installed this proc's `cur_frame` and `cur_kstack` and claimed its kstack-ownership token, so this CPU exclusively owns the proc's kstack. Switch `SP_EL1` onto that proc's kstack (below `frame`) and branch to a small Rust trampoline `fn resume_el0_with_notes(frame: *mut TrapFrame) -> !`:
     1. Calls `crate::trap::deliver_notes(unsafe { &mut *frame })` (now running on the proc's own kstack — safe to take `PROC_TABLE`, touch `usermem` / `ensure_user_resident`, or diverge into `exit_tail()` which cleanly `swtch`es back to `sched_context()` if the note kills the process!).
     2. If `deliver_notes` returns (handler frame installed on user stack), calls `unsafe { crate::trap::trap_return(frame) }`.
   - **Invariant preserved:** `sched_loop()` never runs `exit_tail()` or user-memory page-ins on the scheduler stack, and `PROC_TABLE` is dropped before `deliver_notes` runs.

2. **Option B (Alternative — hybrid kill-in-sched):**
   - Handle no-handler lethal notes inside `pick_next()` (transition directly to `Moribund` and loop), and still use the Option A kstack trampoline when a user `notify` handler is installed. Option A handles both cases through one uniform path (`deliver_notes`), avoiding split semantics with `PROC-04` stack-safe note validation.

### Reproduction & Verification Plan
1. **RED test (deterministic, `-smp 2` or single-CPU):**
   - Spawn child B with a `notify` handler (or default lethal action), park/preempt B off-CPU in a tight user-space loop (`Ready`, `blocked_in_kernel == false`), post a note to `/proc/<B>/note` from parent A, and assert that B receives the note **immediately upon resuming EL0** (before executing a single user syscall or waiting for a tick — e.g., B writes a shared atomic flag on entry to its note handler while A checks latency / `fpprobe` note-fault round criterion).
   - Also add a host unit test in `aarch64/src/proc.rs` pinning that `pick_next()` returns `Resume::ReturnWithNotes(frame)` (or equivalent) when a `Ready` non-blocked proc has a queued note, and `Resume::Return(frame)` when its note queue is empty.
2. **GREEN twice:** Run the new test + `boot-test --arch aarch64 --config virtnotes` + `boot-r9-std-a64` (`synctest` timed-park notes) + `boot-r9-smp-stress` under both HVF and TCG, twice consecutively.
3. **Close `#70` in `.planning/WINDOWS.md`** with commit hashes and gate evidence.

---

## 4. WINDOWS `#66` — Reproduction & Triage Plan (`waived`/live, `x86_64`)

### Historical State
- **Symptom:** Silent CPU reset (triple-fault class, zero kernel trap dump) ~25 s into an 8-way concurrent bulk TCP transfer on `x86_64` KVM (~8% failure rate when last measured on 2026-11-13 at `r9 8f3ff11`).
- **Committed reproduction instrument:** `nix run .#boot-r9-stress-x64` (`nix/gates/stress-r9-net-x64.sh` + `gates/x86_64/stress-r9.expect`, `flake.nix:1653-1664`).
- **Key change since last measurement:** `#66` has **never been re-run** since four major x86_64 stability fixes landed on `main`:
  1. `667b545`, `9a2b5a3`, `3ff89ab` (2026-11-27): fixed two CPUs sharing one kernel stack and scheduler running on a dying process's CR3 (which caused the exact silent-triple-fault class under 600-cat churn).
  2. `b13744a` (2026-11-28): expanded kernel stacks to 32 KiB with an unmapped guard page.
  3. `10f675e`, `6f8de40`, `f1cd71b` (2026-11-22, WINDOWS `#71`–`#73`): `IA32_FMASK = IF|TF|DF|NT|AC`, `cld` first in `intrcommon`, and `rdmsr(IA32_GS_BASE)` in `intrspecial`.
  4. `b9da6f6`, `194987d`, `12440e3`, `8ba6085`, `41721185`: `devip` lost-wake fix, TCP stress fixes, and `NCONV = 64`.

### Step-by-Step Triage Plan (Requires an `x86_64` KVM Host Venue)

1. **Step 1 — Re-baseline on current `main` (25-run series):**
   - On an `x86_64` Linux KVM host inside `nix develop`:
     ```sh
     for i in $(seq 1 25); do
       echo "=== stress run $i/25 ==="
       nix run .#boot-r9-stress-x64 || { echo "FIRED on run $i"; break; }
     done
     ```
   - At the historic ~8%/run fire rate, 25 clean runs gives `(0.92)^25 ≈ 12%` false-negative probability; extend to **50 clean runs** (`(0.92)^50 ≈ 1.5%`) if 25/25 pass, and cross-check under `-smp 2` and `-smp 4` (`SMP-10`).
   - If 50/50 pass cleanly across `-smp 1` / `-smp 2` / `-smp 4`, attribute closure to the landed `667b545`/`b13744a`/`10f675e` fix chain and close `#66` as `fixed` with the full log.

2. **Step 2 — If `#66` still fires, break the KVM silent-triple-fault capture ceiling:**
   - **Non-perturbing IST1 `#DF` handler (`x86_64/src/trap.rs` + TSS):**
     - Allocate a dedicated per-CPU 16 KiB `#DF` stack in `tss.ist[0]` and set `IST = 1` on IDT vector 8 (`#DF`).
     - On `#DF`, write `RIP`, `CS`, `RFLAGS`, `RSP`, `CR2`, `CR3`, `IA32_GS_BASE`, and the last 8 stack words directly via lock-free `iprint!` (zero locks, zero heap alloc, zero perturbation of normal runtime timing) and halt (`cli; hlt`).
     - Because `b13744a` added kstack guard pages, a kernel stack overflow that previously triple-faulted silently will now land deterministically in the IST1 `#DF` handler with full register/backtrace visibility.
   - **QEMU capture flags (if a triple fault still bypasses `#DF`, e.g., bad IDT/CR3):**
     - Run QEMU with `-no-reboot -d cpu_reset,guest_errors -D /tmp/r9-66-reset.log` (and `-s` GDB stub if needed) to inspect `CR3`, `IDTR`, `GDTR`, `RSP`, and `RIP` at reset without altering guest timing.
   - **Narrowing matrix:**
     - Isolate whether the fire requires `-smp >= 2` vs `-smp 1`, `burstn=8` vs `burstn=4`, or `virtio-net` RX IRQ concurrency vs loopback-only bulk I/O.

3. **Close criterion for `#66`:**
   - Either 50/50 clean runs on current `main` (confirming already cured by `667b545`/`b13744a`/`10f675e`), OR root-cause commit + deterministic regression pin + 25/25 clean runs of `boot-r9-stress-x64` on `x86_64` KVM.
