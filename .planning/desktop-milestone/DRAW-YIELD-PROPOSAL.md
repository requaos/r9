# DRAW holder yields between packets (proposal, port/src needs owner approval)

Base: `feat/declarative-desktop` at a8807d0e (DRAW already a sleeping QLock). Branch `proposal/draw-yield`.
Kernel diff: `.planning/desktop-milestone/DRAW-YIELD-kernel.diff` (`git apply` on a8807d0e; also committed on the branch, NOT approved).
Follows: `DRAW-SLEEPLOCK-PROPOSAL.md`, "Option C".

## Problem

The QLock fixed the contenders: they park instead of spinning. The holder is still a problem. r9 runs every syscall with IRQs masked, so the CPU running a long `#i/N/data` write takes no tick for the whole write. A 256 KiB write of full-screen alpha `d` is about 53 s. During that time:

- nothing else runs on that CPU. A forked job queued there waits for the whole write (the drawstress case's `fork_gap`).
- if the holder is on CPU 0, the timebase stops (`TICKS` only moves on CPU 0's tick). So do `tick_timeouts` (sleepers and alarms), the virtio-input pump, net `tick_check`, the session poll and the cons RX poll.

Shootdowns are already acked once per packet.

## What r9 has today for yielding mid-syscall

- **Voluntary reschedule from syscall context: yes.** `sys_sleep(n <= 0)` calls `proc::preempt(true)` → `reschedule()` from inside the syscall, on both arches (aarch64 `syscall.rs:2230`, x86_64 `syscall.rs:2129`). `reschedule` parks the proc's kernel context on its own kstack (`blocked_in_kernel = true`, state stays Running). The sched loop's `release_left_proc` then publishes it Ready from the scheduler stack (the handoff rule) and resumes it later via `swtch`, possibly on another CPU. It has a fast path: if no run queue holds anything, it returns at once. Requirements: no spin lock held, and a user proc (kprocs are never preempted, and `reschedule` stashes `cur_frame` unconditionally).
- **Timed sleep from syscall context: yes.** `kproc::sleep_ms` → `kproc_sleep_ms` → `prepare_block` + `sleep_until` + `block()`. CPU 0's `tick_timeouts` wakes it.
- **An interrupt window in syscall context: no, and it is unsafe as built.** See (b) below.

## Options

**(a) Drop DRAW between packets and reschedule.** This frees the CPU, but other clients' writes and `console_write`'s `try_with` can then interleave inside one write. Harvey never allows that: `drawwrite` holds `drawlock` across the whole `drawmesg`. It also breaks the pending flush. `pending_flush` is one slot, so another client's `v`, or a print's `pending_flush.take()`, would overwrite or steal this write's flush between holds. Rejected in that form. Below, the same reschedule is used with DRAW kept held.

**(b) Open an IRQ window (`DAIFClr`/`sti`) between packets, with or without DRAW. Not safe in r9's design.** The evidence:

- `aarch64/src/trap.S` `handle_interrupt` stores **every** trap's frame into `PerCpu::cur_frame` (`str x9, [x10, #0]`). `trap_return` **reloads** the frame from `cur_frame`, and so do `reschedule`/`block` (`cur.frame = read_curframe()`) and note delivery (`current_frame()`). An EL1h IRQ inside a syscall therefore leaves `cur_frame` naming a dead nested frame below the syscall frame. The syscall's own return would then eret into kernel code with stale registers, and a later block/yield would stash the wrong frame.
- `sched_loop`'s own header records exactly this failure: an IRQ taken outside the idle window "rewrites PerCpu cur_frame with an EL1h frame … the HVF-only fork-sweep tear". That is why the loop calls `mask_irq()` first and why `idle_wait` is "the one deliberate unmask window". It runs on the scheduler stack, where nothing depends on `cur_frame`. x86_64 `trap.rs::mask_irq` states the same contract.
- `mcslock::Lock` does not mask IRQs. Code is safe against IRQ-path locks only because syscall code never runs unmasked. A window would need an audit of every lock the IRQ handlers take (tick: MOUSE/MOUSEX, virtio-input, devip, devmnt sessions, pageout, cons RX) against every lock held up the call chain at the window.

Making (b) safe would mean an arch change in trap.S (save and restore `cur_frame` around EL1-origin entries), the same on x86_64, and that lock audit. That is a change to r9's core "syscalls run masked" invariant. It is not proposed here.

**(c) Bound work per write and return a short count.** libdraw's `doflush` treats `write(d->fd, d->buf, n) != n` as an error (Harvey `libdraw/init.c:427`, "flushimage fail"), and Harvey's devdraw never short-writes. Rejected, as in the sleep-lock proposal's option A.

**(d, proposed) Keep DRAW held, pause between packets, and reschedule (a's mechanism under the lock).** This is Plan 9's own shape: a QLock holder can be preempted, and the other clients sleep on the QLock until the write ends. It is safe here because DRAW is a QLock. At the pause:

- the payload's MCS lock is dropped, so the CPU holds **no spin lock**
- the gate stays `held`, so every other DRAW user either parks (`with`) or defers (`console_write`'s `try_with`)

## The change

- `qlock.rs`: `QLock::with_pauses(step, pause)` runs `step` under the payload lock until it returns `Some`. Between steps it drops the payload lock and runs `pause` with the gate still held, then releases and wakes waiters once at the end. Acquisition and release are factored out of the existing `with_park`/`with_spin` (no behaviour change).
- `kproc.rs`: a new hook, `KprocHooks::yield_now`, plus `kproc::yield_now()`. Arch `proc::kproc_yield` (aarch64, x86_64) calls `reschedule()` unless the current proc is a kproc or frozen. A frozen holder keeps its CPU to the syscall's end, as today, rather than parking while it holds DRAW.
- `console.rs`: `pub fn now_us()`, the hunk from `proposal/virtio-poll-deadline` verbatim, so the two merge cleanly. It reads the registered CNTPCT/TSC clock, which runs with IRQs masked.
- `devdraw.rs`:
  - `DrawDevice::write_data_until(id, bytes, over)`: `write_data` that stops after any **complete** packet once `over()` says so. It returns `Ok(false)` and leaves the remainder in `client.pending`; a call with no new bytes resumes it. `write_data` is now `write_data_until(.., || false)`.
  - `write_held` (the body of `devdraw::write`) uses `DRAW.with_pauses`. The budget is `DRAW_SLICE_US = 2_000`, measured with `console::now_us()` and checked after every packet. At a pause, `Slice::pause` picks one of two actions:
    - **On CPU 0, if `smp::ticks()` has not moved since the slice began** (this hold is masking the timebase), it calls `kproc::sleep_ms(1)`. The tick is already overdue, so it fires at once in the idle `wfi` window. That runs the input pump and `tick_timeouts`, wakes the holder, and the sleep costs about one IRQ plus two switches, not 1 ms. Any other runnable proc also gets the CPU.
    - **Otherwise** it calls `kproc::yield_now()`: switch if anything is queued, else return at once.
  - With no clock registered (early boot), it never pauses.

### Correctness across a pause

- **Draw state.** A pause falls only between complete packets. Each `apply_packet` is atomic with respect to device state, so the device is in a state some unpaced write also reaches. `poly_scan` is reset by every complete `P`/`p` packet (`poly_len`), so no scan offset survives into a pause. The pending stream keeps the same drain-to-`consumed` rule as before. No other holder can run (gate held), so nothing can read the half-done write or change it, and no client can be closed or freed under it.
- **Pending flush.** `pending_flush` stays in the device across pauses. Nobody else can `take()` it, because `console_write`'s `try_with` fails. It is taken in the final step and presented after release, exactly as before. A `v` early in a long write is therefore presented at the end of the write, not at the pause. That is unchanged behaviour (a possible follow-up is to present at pauses).
- **Deferred console.** Prints during the whole write, pauses included, go to `CONS_DEFERRED` (bounded at 64 KiB) and are drawn by `after_release()` once, after the write. This is unchanged.
- **Deferred refs.** `device_of` applies `DEFERRED_REFS` at every step. A close needs the gate, so the rule "a dup lands before any later close" still holds.
- **Per-CPU state.** At a pause the stack holds no MCS guard, no `this_cpu()` borrow and no IRQ-save token. The proc may resume on another CPU, just as `block()` in `read_refresh`/devpipe already does. The user buffer is a pinned `UserSlice` ("pins frames across sleeps", `syscall.rs` header).
- **What can run while the holder is paused.** Ordinary scheduling. IRQs on the holder's CPU are taken only in other procs' EL0 time or in the sched loop's idle window, never on the holder's kstack. That is the invariant (b) would have broken.
- **Lock order.** DRAW → nothing new. The pause takes PROC_TABLE (IrqSpinLock) inside `reschedule`/`block` with no other lock held.
- **Wakeups.** `reschedule` leaves `wake_pending` alone. The tick sleep's `prepare_block` + `block` may consume a stale `wake_pending` and return early. That is harmless (the next slice sleeps again), and every `block()` caller already tolerates early wakes.

## Expected effect

- The holder's CPU is shared at a granularity of about 2 ms plus one packet: up to about 75 ms for the worst metered or unmetered single message (see the sleep-lock proposal's table). A job queued on the holder's CPU waits at most one slice plus one packet. **drawstress `fork_gap` should drop from the write length to about one slice plus one packet, even when the fork job shares the holder's CPU.**
- A holder on CPU 0 lets the tick run at least once per slice plus one packet. Mouse, sleep and alarm latency are bounded the same way. `TICKS` still loses the masked milliseconds within each slice; with a 2 ms slice it falls at most one tick behind per slice instead of the whole write.
- Throughput of a solo write: one `now_us()` per packet (a CNTPCT/TSC read plus a u128 divide, roughly 50–100 ns; about 0.5 ms across 5,800 tiny packets), plus one tick-sleep round trip per 2 ms on CPU 0. Expected cost is a few percent. It is not measured here because there is no guest run.
- Still one holder at a time, and a write is still atomic with respect to other clients (Harvey semantics). Contenders sleep longer while a paused holder is descheduled. That is inherent to a QLock.

## Tests (host)

- `qlock::tests::pauses_keep_the_lock_and_a_parked_waiter_runs_after_the_last_step`: `try_with` fails inside every pause; a contender that parks during a pause runs only after the last step (`[1, 2, 3, 99]`).
- `devdraw::yield_tests` (fake 700 µs/read clock, a local QLock so they never contend with the global DRAW tests):
  - `a_long_write_yields_holding_draw_and_ends_as_an_unpaced_write`: 24 allocs, 24 overlapping coloured strips, an early `v`, and half a trailing packet. It checks that:
    - there are at least 10 yields, each with DRAW still held
    - the early flush survives to the end
    - the half packet stays queued (20 bytes) and the next write completes it
    - the final 64×64 screen is pixel-identical to an unpaced `DrawDevice::write` of the same bytes (more than 20 distinct colours, so not vacuous)
  - `a_failing_packet_after_a_yield_fails_the_write_and_clears_the_stream`: an error after pauses returns Err, clears the stream and releases DRAW.
  - `no_clock_means_one_hold`: with no clock there are zero pauses.
  - `a_starved_cpu0_sleeps_for_its_tick_and_otherwise_yields`: the policy gives `[sleep, yield, yield]` for (CPU 0, ticks frozen), (CPU 0, ticks moved) and (CPU 2).
- Existing `qlock`, `kproc` and `sleeplock_tests` pass unchanged.

`cargo xtask test`; `cargo xtask clippy` (default, `--arch aarch64 --config virtdesktop`, `--arch x86-64 --config q35cpu`): no new warnings. The clippy warnings in touched files predate this change. Results are in the report.

## Owner gates (not run here; no QEMU)

- **drawstress** (`R9_EVIDENCE_CASE=drawstress`, branch `feat/draw-stress-case`) on `-smp 4` HVF. Before: `fork_gap` ≈ write length when the fork job lands on the holder's CPU. After: `fork_gap` ≲ 2 ms plus one packet (about 10 ms worst for the case's full-screen `d`). Also pin the writer to CPU 0 (or run `-smp 1`). Prints and mouse should keep moving, and `sleep(10)` loops in a third job should stay at about 10 ms.
- Desktop boot (rio, fbcons, acme), `boot_check`'s `devdraw: #i client … flush ok`, and the H8/H6 composite gates.

## Risks

- **A new scheduler entry point in a long syscall.** It is the existing `sys_sleep(0)` path, but now reached with a device QLock held. Anything that assumes "a proc in a DRAW write never leaves its CPU" breaks. Audit: nothing in port or the arches reads DRAW state lock-free except the tick's MOUSE/MOUSEX/SCREEN_SIZE atomics, which are DRAW-independent.
- **Frozen procs** (trackdirty freeze) are not parked at a pause; a freeze waits for the write to end, as today. Parking a frozen holder would stall every draw client for the whole freeze.
- **kprocs** never yield (a no-op hook), so a kproc-driven draw write (none today) would behave as before.
- **Timebase.** CPU-0 detection relies on `TICKS` moving only on CPU 0. That holds on both arches (aarch64 `timer.rs::tick`, x86_64 `q35/timer.rs`).
- **The slice length** is a constant. 2 ms is twice the tick. A per-write budget smaller than one packet is impossible without splitting packets, so a single 75 ms message still runs unbroken (the per-message bound is `MAX_MESSAGE_UNITS`).
- **The IRQ-window alternative (b)** stays available as a separate arch proposal if tick service has to be independent of the scheduler. It needs the trap.S `cur_frame` save/restore and the lock audit described above.
