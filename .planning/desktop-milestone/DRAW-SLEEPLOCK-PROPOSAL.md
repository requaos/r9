# DRAW lock → sleeping lock (proposal, port/src needs owner approval)

Base: `feat/declarative-desktop` at a49712f9. Branch `proposal/draw-sleeping-lock`.
Kernel diff: `.planning/desktop-milestone/DRAW-SLEEPLOCK-kernel.diff` (`git apply` on a49712f9; also committed on the branch, NOT approved).
Reference: Harvey `sys/src/9/port/devdraw.c` (`drawlock` QLock, `dlock`/`candlock`/`dunlock`, the refresh read's unlock-sleep-relock at 1234-1264, `drawblankscreen`'s `candlock`), `sys/src/9/pc/vga.c` `vgascreenputs` (`canqlock(&drawlock)`).

## Problem

`static DRAW: Lock<Option<DrawDevice>>` is a `mcslock::Lock`: an MCS **spin** lock, unranked (no rank check, no watchdog), and it does not mask IRQs itself. But r9 runs **every syscall with local IRQs masked** (`aarch64/src/syscall.rs` header), so a holder and every contender run IRQ-masked for as long as the hold lasts:

- a contender on another CPU spins with IRQs masked: no tick, no preemption, its run queue stalls. It does keep acking TLB shootdowns, because the MCS spin polls them.
- the holder's CPU takes no tick either. If that is CPU 0, the input pump, the net `tick_check`, the session poll, the cons wake and the debug watchdog all stop.
- the holder does **not** poll shootdowns while it computes, so every `request_shootdown` on every other CPU waits out the whole draw. This happens whatever kind of lock DRAW is.
- `console_write` (the println mirror) takes DRAW, so any kernel print on any CPU waits behind a long draw. It waits while still holding `MIRROR` and whatever spin locks the printing code holds.

Harvey avoids all of this because its `drawlock` is a QLock and its syscalls run with interrupts enabled.

## Existing primitives

- `Lock` / `IrqSpinLock` (mcslock.rs): spin only. No QLock, sleeping mutex or Rendez exists in port or the arches. `rendez.rs` is the rendezvous(2) tag table, not a sleep/wakeup primitive.
- **Sleep/wake does exist**: the `kproc` hooks (`current`, `block`, `wake`) plus `smp::prepare_block()`, which closes the SMP-03 lost-wakeup window. devpipe, devcons and the mouse/refresh readers all block mid-syscall this way.

So the minimum new primitive is small. `port/src/qlock.rs` (about 130 lines, no `unsafe`) builds a QLock on those hooks:

- A gate (`Lock<{held, owner, waiters: ds::ClientSet}>`, a few instructions per critical section) sits in front of the payload's own `Lock<T>`. Only the gate holder ever takes the payload lock, so nobody spins on it.
- A contender calls `prepare_block()`, adds its pid to the gate's waiters, drops the gate and calls `block()`.
- Release clears `held` and wakes every waiter, and they compete again. There is no handoff, so a stale or exited pid can never strand the lock. The cost is that it is not FIFO.
- API: `with` (may park; process context only), `try_with` (never blocks), `with_spin` (boot or proc-less context; spins, polling shootdowns). A recursive `with` by the holder panics.

## Acquirer inventory

| Acquirer | Context | Can it sleep? | Proposed |
|---|---|---|---|
| `attach`, `walk`, `open`, `read`, `write`, `stat` (namec dispatch) | syscall (IRQ-masked), no spin lock held | yes | `with` |
| `read_refresh` poll loop | syscall; blocks only after releasing DRAW (Harvey 1234-1264 shape) | yes | `with` |
| `close` (namec `close_chan`; exit and fd-group release dispatch it after the group lock drops) | syscall / exit tail | yes | `with` |
| `resize_live_screen` via `devgpu::poll_resize` | syscall; LIVE_GPU released first | yes | `with` |
| **`ref_open` via `Chan::dup`** | **under the fd-group spin lock** (`fdgrp::copy_of` for RFFDG, `ref_clone` for dup/devsrv) | **no** | queue the path on a leaf `Lock<Vec<u64>>`; every DRAW acquire applies the queue before its own work, so a dup always lands before any later close |
| **`console_write`** (print mirror) | any thread context; runs under `MIRROR`, and the printer may hold arbitrary spin locks. Never IRQ (print asserts `!in_interrupt`; `iprint` has no mirror) | **no** | Harvey's `canqlock` shape: append to a bounded 64 KiB `CONS_DEFERRED`, then `try_with` to draw it. A holder's release drains whatever was deferred meanwhile |
| `publish_screen`, `install_host_blit`, `set_scanout_hook`→`console_write`, `boot_check` | boot, no current process | no (no pid) | `with_spin` (uncontended in practice) |
| tick: `mouse_pending`, `live_screen_size`, the input pump's `push_mouse` | CPU 0 timer IRQ | n/a | already DRAW-free (MOUSE/MOUSEX locks, atomics). Keep it that way |
| inside the hold: host blit → `LIVE_GPU` (spin, virtio polled) | under DRAW | n/a | allowed (sleeping → spin). Order DRAW → LIVE_GPU kept; `poll_resize` still drops LIVE_GPU before DRAW |

Today a print from code that already holds DRAW would deadlock on the spin lock. With `try_with` it defers instead.

## Hold times (measured, host release build, Apple silicon; HVF guest about the same, TCG 10-50× slower)

Probe: `cargo test -p port --lib --release hold_probe -- --ignored --nocapture` (in the diff), 1920×1080 RGBA32.

| Work under one DRAW hold | Time |
|---|---|
| one `d`, full screen, alpha source (image or replicated tile) | 9.2 ms |
| 100 such `d` in one write | 887 ms |
| `L` across the screen, radius 100 / 400 / 1000 | 2.0 / 6.0 / 8.9 ms |
| `E` filled r=900; `e` r=900 thick 200 | 8.2 ms; 3.4 ms |
| costliest metered message (65536-point `P`, from the H8 review) | 62 ms |
| worst unmetered `d` (16 M-pixel image, `MAX_IMAGE_PIXELS`) | about 75 ms (extrapolated) |

The work budget `MAX_MESSAGE_UNITS` limits **one message**. Nothing limits a **write**: one `devdraw::write` holds DRAW across every packet in the window (`MAX_IO_PIN` = 256 KiB, so about 5,800 45-byte packets). Worst cases:

- a full-screen repaint of 20 windows: about 0.2 s
- a hostile client sending 256 KiB of full-screen `d`: about 53 s
- the same of near-budget `L`/`P`: several minutes

A 1 ms tick and a 5 s (HVF) watchdog are small next to these numbers. On `virtdesktop` (`smp = 4`), three such clients can hold all four CPUs IRQ-masked. Any process that can open `#i` can do this.

## Options

- **A. Keep the spin lock and cap per-write work** (refuse or short-write past N units). Harvey has no such cap, libdraw treats a short write as an error, and a cap does nothing for contenders who still spin. Rejected.
- **B. QLock DRAW, defer the two spin-context acquirers, poll shootdowns per packet** (the diff). Contenders park, so their CPUs stay free. Prints never wait for draw work. Shootdown latency drops from the whole write to one packet (≤ ~75 ms). It mirrors Harvey's structure. The holder's own CPU stays IRQ-masked for the whole write (r9's syscall model), so a long write still delays that CPU's tick.
- **C. B plus a voluntary preemption point between packets** (a port-visible `reschedule` hook, safe once DRAW is a QLock because nobody spins on it). This fixes the holder-CPU latency but changes scheduler-facing code. Proposed as a follow-up, not in this diff.
- **D. Do nothing.** It is acceptable while one draw client at a time is normal. It fails under composite rio plus several clients on SMP, and against any hostile client.

## Recommendation

Take **B** now and treat **C** as the follow-up. The change is worth it, because hold times are not small: the per-message budget does not bound a write. But a sleeping lock alone only frees the contenders. The per-packet shootdown poll in the diff, and later C, are what bound the holder.

## The diff (`DRAW-SLEEPLOCK-kernel.diff`)

- `port/src/qlock.rs` (new) + `lib.rs` `#[forbid(unsafe_code)] pub mod qlock`.
- `port/src/devdraw.rs`:
  - `DRAW` becomes a `QLock`
  - `with_device` uses `with`; boot paths use `with_spin`
  - `console_write` uses append-then-`try_with`; `after_release()` drains deferred text
  - `ref_open` queues into `DEFERRED_REFS`, which `device_of()` applies on every acquire
  - `write()` takes `pending_flush` in the same hold as the write. This closes a pre-existing window where a print between the two holds could overwrite a `v` flush. A `v` in a write that fails later is still presented
  - `write_data` calls `smp::poll_shootdown_if_pending()` per packet
- Tests:
  - `qlock::tests`: 4 threads × 200 contended increments, with parks observed and one holder at a time; `try_with` never parks; a waiter parked behind `try_with` is woken on release
  - `devdraw::sleeplock_tests`: a print while DRAW is held defers, and the release draws and presents it; a dup queued while DRAW is held keeps the client alive through the next close
  - `devdraw::hold_probe` (ignored): the timings above

## Test plan

- Host: `cargo xtask test` and `cargo xtask clippy` (default, and `--arch aarch64 --config virtdesktop`). Results are in the commit message and the report.
- Owner gates (not run here, no QEMU): desktop boot (rio, fbcons, acme), `boot_check`'s `devdraw: #i client … flush ok` line, the H8/H6 composite gates on `-smp 4` HVF. A stress script: two clients each looping a 256 KiB full-screen `d` write while a third runs a `print`-heavy and `fork`-heavy job. Expect the forks to make progress and the prints to appear; before the change, the other CPUs freeze.

## Risks and lock ordering

- **A `with` caller under a spin lock** would sleep holding it. The audit found only `ref_open` (now queued) and `console_write` (now `try_with`). Any new DRAW acquirer must follow the same rule. Only a recursive `with` is caught; a "no spin lock held" assert would need rank tracking for unranked locks, which r9 does not have.
- **Order**: DRAW (gate, then payload) → {LIVE_GPU, MOUSE/MOUSEX, CONS_DEFERRED, DEFERRED_REFS, HeapAlloc}. Nothing takes DRAW while holding those. `poll_resize` keeps LIVE_GPU released before DRAW.
- **Proc-less contention**: `with` calls `current()` only when contended. Boot paths use `with_spin`. If a future boot-time caller uses `with` and hits contention, it panics loudly ("no current process").
- **Fairness**: wake-all with no FIFO ordering means a waiter can lose repeatedly. That is acceptable for ≤ 64 clients. Handoff was rejected because a waiter that is frozen, migrated or exiting would strand the lock.
- **Notes**: like Harvey's qlock, a parked waiter is not interruptible. A note wakes it, it finds the lock held and parks again.
- **Deferred console**: holds at most 64 KiB, dropping the oldest bytes, and is drawn on the next release. After rio claims the console, `console_write` is a no-op as before.
- **`DEFERRED_REFS` allocates** under the fd-group lock (a `Vec` push). The old code allocated nothing there. fd-group is unranked and below HeapAlloc, so this is legal, but it is a change.
