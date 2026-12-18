# QLock: FIFO handoff with a revocable reservation

**Owner review requested.** Base `96b71e83ab2626b0f5b7fbf087936590f90d88b1`, branch `proposal/qlock-fifo`. [QLOCK-FIFO-kernel.diff](QLOCK-FIFO-kernel.diff) is the proposed patch against that base. Only the proposal and patch are committed. The prototype ran in a `git archive HEAD` copy under ignored `target/qlock-scratch/` with its own Cargo target directory.

**Decision:** reserve the next acquisition for the oldest ticket. Give that waiter 250 ms to claim it before another contender can skip it. Time only the gap between owners. A DRAW writer retains ownership across every packet and pause, however long the write takes.

## What failed

`target/gates/desktop-evidence/iter11-drawstress/1024x768/` (read-only; `meta.txt` reports `96b71e83ab26`, dirty, aarch64 HVF, four CPUs) records these guest times in `drawstress.txt`:

| Event | Start (epoch ms) | End | Duration |
| --- | ---: | ---: | ---: |
| `off` write 1 | 1797507582857 | 1797507615966 | 33,109 ms |
| `off` write 2 | 1797507615966 | 1797507648993 | 33,027 ms |
| `win` write 1 | 1797507648993 | 1797507669647 | 20,654 ms |

`win` first reported ready **66,136 ms** after `off`, exactly when `off` finished write 2. Its start marker follows connect, image allocation and a flush; the log shows the symptom, not the instant of kernel enqueue. Today release empties `ClientSet`, clears `held` and wakes everybody to race from scratch. The writer already running can take DRAW again before a woken process gets CPU time. Yielding inside the write helps the CPU but cannot admit a second writer.

`drawstress-summary.txt` shows 14,798 successful forks over 60,003 ms, max gap 17 ms. `drawstress-stats.txt` spans **128,145 ms** of draws, including the tail after the fork worker stopped. Its 68,114 ms gap failed the 16,554 ms limit. This is not evidence that forks stalled for 68 s. FIFO alone cannot guarantee that the two measurement windows end together.

## Harvey comparison

[Harvey `sys/src/9/port/qlock.c`](https://github.com/Harvey-OS/harvey/blob/main/sys/src/9/port/qlock.c): `qlock` links `up` at the tail via `qnext`, sets `Queueing`, drops `q->use` and calls `sched`. `qunlock` removes the head and calls `ready(p)` after dropping `use`, leaving `locked` set through the handoff; only an empty queue clears it. `canqlock` never queues. A returning sleeper owns the lock directly.

Here a wake can also be a note, a timer, or stale. A frozen process may remain parked even after `wake_pending` is set. The R9 equivalent of keeping `locked` set is an exclusive **reservation**, claimed under the gate before touching the payload. No stored `Proc` or stack pointers, and no reliance on PID ordering or the reason for wakeup.

## Gate transitions and progress

| State under the MCS gate | Action |
| --- | --- |
| `held` | Only the owner runs the payload. A process contender takes a tail ticket once, prepares and parks. Notes and timer wakes re-arm that same position. Recursive `with` still trips the owner check. |
| Free, no tickets | Any acquirer may claim. No timer or queue work on an uncontended release. |
| Free, tickets pending | Release has stamped the offer and targets just the head PID after dropping the gate. Only the front ticket can pop itself and become owner. A returning writer has no ticket, so joins behind **all** waiters. |
| Unclaimed for ≥250 ms | A non-head observer can retire **one** stale ticket. The next ticket gets a fresh interval; if it belongs to the observer, it can claim immediately. Otherwise a process observer signals that successor after dropping the gate and parks. An empty queue is free. |

The gate serializes a late claim against revocation. A head that runs first can still claim; a skipped waiter that later thaws has lost its ticket and rejoins at the tail if contended. A pending note does not abort a `with` or create duplicate entries. The timeout starts on release or promotion, never on enqueue. A held or paused writer cannot be revoked.

`ds/src/waitqueue.rs` assigns wrapping `u64` tickets in O(1). A fixed 64-slot ring caches full-width wake PIDs for the leading tickets (~1 KiB per QLock on these targets); it is **not** a queue length limit. More distant tickets keep their order and populate a slot on retry when in range. Missing hints cost a timer retry. Popping clears the slot. Ticket identity, not a PID match, grants entry. This assumes no outstanding ticket survives a full 2^64 issue cycle. No queue growth, waiter snapshot, heap allocation or deallocation on the kernel gate path.

### Why a prepared timed park

All contenders sleep for at most **50 scheduler ticks per park** unless woken sooner (1 kHz on virt/q35; scheduling latency is additional). Thus a lone live sleeper behind a dead head can drive progress without a new arrival, a second unlock or a cooperative wake from the dead process. Offer age uses the lock-free `console::now_us` counter scaled to ms, falling back to `smp::ticks`. With normal tick service allow roughly 250 ms plus one recheck and dispatch latency per stale head. Repeated unsuccessful probes do not extend the interval.

`kproc_sleep_ms` on both architectures calls `prepare_block()` internally. Using it after registration would clear a wake that just landed. The patch adds `KprocHooks::block_for` on aarch64 and x86_64 instead:

1. Under the gate, check eligibility, `prepare_block`, register or re-arm, then drop the gate. Wake any promoted successor outside it.
2. In the existing `block`/`sched` path, consume `wake_pending` under `PROC_TABLE` first. If already set, return without arming anything. Otherwise install `sleep_until` alongside the Blocked transition under the same lock. No second prepare. The existing CPU 0 `tick_timeouts` sweep handles expiry.
3. On resume clear the timed deadline under `PROC_TABLE` so an early wake cannot leak a timeout into a later wait. The existing untimed entry points pass zero and preserve caller-managed deadlines. No change to the context switch or IRQ sweep.

## DRAW and lock ordering

- `try_with` still uses `try_lock`, never registers, parks or skips a live reservation. `with_spin` still polls shootdowns, never parks and is intended for boot. Both can retire an expired head. On a failed nonparking probe the next sleeper uses its own timer; the probe does not call the scheduler to wake it. Successful releases still dispatch the head through the injected or registered hooks.
- The gate and payload are never nested. `prepare_block` only clears the current process flag. The gate drops before scheduler locks, wakes and sleeps. The payload drops before release or a `with_pauses` pause. DRAW → LIVE_GPU, mouse and deferred queues retain their existing order; resize still drops LIVE_GPU first.
- `devdraw.rs` is untouched. The print mirror appends to bounded `CONS_DEFERRED` and probes; `after_release` retries. A reservation can defer the drain until the queue empties. `ref_open` still enqueues under the fd-group lock; `device_of` applies `DEFERRED_REFS` before a later close. No new sleeping path under MIRROR or the fd-group lock. No change to flush capture or packet boundaries.

## Verification

In the isolated archive, pinned `nightly-2026-01-30`, `nice -n 15`, `CARGO_BUILD_JOBS=2`, `CARGO_TARGET_DIR=$PWD/target`, offline and locked:

```sh
cargo test --offline --locked -p ds --lib waitqueue::
cargo test --offline --locked -p port --lib -- qlock:: kproc:: devdraw::sleeplock_tests:: devdraw::yield_tests:: --test-threads=1
cargo clippy --offline --locked -p port -p ds --lib --tests
```

- DS: 1 passed (overflow, re-arm, slot reuse and ticket wrap). Port: 15 passed. Controlled host scheduling checks three non-PID-ordered waiters, a note before release, single-target wakes, releaser last, non-barging try, two stale heads with fresh deadlines, late thaw and try-only recovery. A separate condvar test leaves just one live sleeper with a dead predecessor and no further wake. Existing exclusion, paused writer, deferred print/dup, yield and hook tests are included.
- Clippy passed on host and for the two kernel bins (`--target aarch64-unknown-none` with `config_virtdesktop.toml` cfgs; `--target x86_64-unknown-none` with `config_q35shell.toml` cfgs). Warnings outside the changed lines. `git apply --check --whitespace=error-all .planning/desktop-milestone/QLOCK-FIFO-kernel.diff` against the base and reverse check against the scratch tree pass.
- No boot or QEMU. Host parking is injected; real tick expiry, SMP dispatch, freeze/thaw and performance remain for owner validation.

## Suggested drawstress assertion (harness unchanged)

After both clients complete setup, synchronize their first submissions with a barrier. Record per-client `R9DS-DRAW` intervals. Require strictly positive overlap (`max(first_start) < min(last_end)` across clients), a completed write from each, and, for two continuously submitting single-hold writers, no two completions by A strictly inside a pending write by B, symmetrically. Use a small timestamp tolerance or event sequence numbers for ties. The current trace fails even the overlap check (equality). For the stronger check, time the data write separately: `win` currently includes a separate `flush`, and setup can require several DRAW acquisitions. FIFO is per acquisition, not per whole client operation. Keep the fork worker running through the last draw or score gaps only during its active overlap with draw load.

**Review risks:** 250/50 is a starting tradeoff, not a measured scheduling bound. A runnable head delayed past the grace can lose its turn. Long holds cost about 20 timed rechecks/s per sleeper at 1 kHz; pending notes can wake more often. Recovery requires timer and scheduler progress and cannot recover a dead actual owner. A continuously nonempty queue can delay console presentation and exercise the existing 64 KiB cap. Validate those cases and the two arch deadline paths before adoption.
