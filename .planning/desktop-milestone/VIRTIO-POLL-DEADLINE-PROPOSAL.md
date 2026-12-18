# VIRTIO-POLL-DEADLINE — virtio-gpu/sound reply waits end at a clock deadline

Status: port/src change, NEEDS OWNER APPROVAL. Branch `proposal/virtio-poll-deadline` (one commit on
a8807d0e, not merged). Diff: `.planning/desktop-milestone/VIRTIO-POLL-DEADLINE-kernel.diff`
(`git apply` on a8807d0e; the tests are included). No QEMU run was made, because the orchestrator
owns the slot.

Follow-up 1 of H26 and of H26b.

## Problem

`VirtioGpuBackend::wait_reply` polls the controlq used ring `GPU_POLL_SPINS` = 2,000,000 times.
`sound_poll` (the sound control queue's transact and drain, and the PCM `wait_slot`) polls
`SOUND_POLL_SPINS` = 2,000,000 times. Both budgets count polls, not time, so the real timeout
depends on the core and the accelerator:

- HVF: one poll is a `dmb` plus a load, so the budget is a few ms to a few tens of ms (H26, H26b).
  That is shorter than a slow 1920x1080 TRANSFER_TO_HOST_2D under main-loop load, which was H26's
  trigger, and shorter than qemu's synchronous CoreAudio voice open in PREPARE, which is why every
  desktop evidence boot logs `PCM stream not configured` (H26b).
- TCG: each poll is 10-50 times slower, so the same count is a far longer wait.

H26 and H26b made a timeout recoverable: the late reply is drained before the next post, and the
queue is never left latched. They kept the spin budgets. This change replaces the budgets with time.

## Clock choice

These waits run with interrupts masked, in two places:

- Boot bind (`bind_virtio_gpu`, `bind_virtio_sound`). This is inside the arming window, before
  IRQs are unmasked.
- Live: every syscall runs IRQ-masked (aarch64/src/syscall.rs header; DRAW-SLEEPLOCK-PROPOSAL).
  The waits run under `LIVE_GPU` or `LIVE_AUDIO`, and for the gpu under DRAW, the sleeping QLock.

So the timer tick (`timer::ticks`, `devip` set_clock) cannot be used: it does not advance while the
waiting CPU is masked, and on CPU 0 it does not advance at all. The kernel already has a clock that
does not need interrupts: `port::console`'s `ConsoleClock`. That is the arch's free-running counter
in µs: CNTPCT_EL0/CNTFRQ_EL0 on aarch64 (`console_now_us`, aarch64/src/main.rs), and the
calibrated TSC on x86_64 (`console_now_us`, x86_64/src/main.rs). It exists to bound `iprint`'s
IRQ-context lock wait, and it is registered before every device bind on both arches
(aarch64 main.rs:406 before the binds at :421-458; x86_64 main.rs:290 before :313-348). The diff
adds a one-line accessor, `console::now_us()`. No arch file changes.

## The change

port/src/virtio.rs:

- `poll_deadline(clock, budget_us, fallback_spins, reap)` is the one polled-wait helper:
  - it reaps first;
  - it reads the clock every `POLL_CLOCK_STRIDE` = 64 reaps, which keeps the counter read, with its
    u128 divide, off the hot path;
  - it gives up once `now - start >= budget_us`, or when the clock returns None;
  - it has a backstop of `POLL_BACKSTOP_SPINS` = 2^32 reaps, so even a frozen counter (a hardware
    or hypervisor bug) gives a bounded wait;
  - with no clock (host tests, or a bind before registration, which cannot happen today) it falls
    back to the old `fallback_spins` count. All existing tests keep their behaviour.
- `VirtioGpuBackend` gains a `clock: PollClock` field, which defaults to `console::now_us`.
  `with_poll_clock` is the test seam. `wait_reply` uses
  `poll_deadline(clock, GPU_POLL_DEADLINE_US, GPU_POLL_SPINS, ..)`.
- `SoundControlQueue` and `SoundPcmQueue` each gain a `clock` field with the same default.
  `SoundQueues::with_poll_clock` sets all three. `sound_poll` takes the clock and a budget: the
  control transact and drain use `SOUND_CONTROL_DEADLINE_US`, and `wait_slot` uses
  `SOUND_PCM_DEADLINE_US`.
- `GPU_POLL_SPINS` and `SOUND_POLL_SPINS` stay, as the no-clock fallback.

Constructor signatures are unchanged, so the arch binds and every existing test compile as they
are.

### What stays the same (H26/H26b)

- The drain guarantee. The `in_flight` logic is untouched; only the wait primitive changes. A
  timeout still records the request. The next call drains the late used entry within one more
  deadline, or refuses with `... still in flight` and posts nothing (virtio 1.x §2.7). The queue is
  never latched.
- Lock ordering. There are no new locks, and `console::now_us` takes none: it is a `OnceStatic`
  read plus a counter read. The order stays DRAW (QLock) → LIVE_GPU (spin) → controlq poll.
  `poll_resize` still drops LIVE_GPU before DRAW.
- Bounded worst case. A gpu call waits at most 2 × `GPU_POLL_DEADLINE_US` (drain plus its own
  request). A sound control call waits at most (1 + 3) × `SOUND_CONTROL_DEADLINE_US`, because the
  configure resume is one drain plus up to three steps, and a step that times out stops the
  sequence. In practice it is one deadline.

## Budgets

| Constant | Value | Why |
|---|---|---|
| `GPU_POLL_DEADLINE_US` | 1 s | The largest legitimate reply is a full-screen 1920x1080 TRANSFER_TO_HOST_2D (8 MiB host copy) or FLUSH, served on qemu's main loop under the BQL. That takes a few ms, and tens of ms under serial-flood or vCPU contention. 1 s gives about 20-100 times headroom on HVF and TCG alike, because device latency is host time, not guest instructions. It is also the bound H26 proposed. The cost is the hold: a dead device keeps LIVE_GPU (spin, IRQ-masked) up to 1 s, or 2 s with the drain, while other CPUs spin on it. |
| `SOUND_CONTROL_DEADLINE_US` | 2 s | PREPARE opens the host voice synchronously in the queue handler (`audio_be_open_out`). With `-audiodev coreaudio` this is the measured-in-practice failure (H26b, 11 of 11 boots). A CoreAudio open can take hundreds of ms on a cold device. The boot configure runs once, single-threaded, before userland. Live, it runs only while the stream is unconfigured, so a healthy stream never pays it. |
| `SOUND_PCM_DEADLINE_US` | 500 ms | qemu returns a TX buffer once the backend accepts it, at the backend's pace. One 4096-byte period is about 21 ms at 48 kHz, stereo, 16-bit. With 4 slots queued, the wait for the slot just posted can be up to about 85 ms plus backend latency. 500 ms is about 5 times that, and it bounds the LIVE_AUDIO hold per period. |
| `POLL_CLOCK_STRIDE` | 64 | One CNTPCT/RDTSC read plus a u128 divide per 64 cheap reaps. The overshoot past the deadline is at most 63 reaps, which is under a µs on HVF. |
| `POLL_BACKSTOP_SPINS` | 2^32 | This is reached only if the clock stops advancing. That is several seconds on HVF and minutes on TCG, which is bounded and far beyond every deadline at any realistic poll cost (at ≥ 1 ns per poll it is ≥ 4.3 s). |

Change from today: on HVF the gpu timeout grows from tens of ms to 1 s, and a truly dead device
stalls longer. That is the intended trade: a slow reply now succeeds instead of erroring and
draining. On TCG the budgets become shorter than or equal to the spin count's, and they are now
deterministic.

Known and unchanged: a CPU in a polled wait is IRQ-masked and does not poll TLB shootdowns. Other
CPUs' `request_shootdown` waits out the reply, as it did before. The worst case is now bounded by
time rather than by a CPU-speed-dependent count.

## Tests (in the diff)

port/src/virtio_gpu_tests.rs. The fake clock is thread-local and advances 1 ms per read.

- `a_timed_wait_ends_at_its_deadline_not_a_spin_count`: a 50 ms budget ends after exactly 51 clock
  reads and 50 × 64 reaps, with no regard to the fallback count.
- `a_timed_wait_returns_the_reply_that_lands_before_the_deadline`.
- `without_a_clock_the_wait_falls_back_to_the_spin_count`: exactly `fallback_spins` reaps.
- `a_clock_that_disappears_ends_the_wait`: a None mid-wait stops after one stride.
- `the_controlq_times_out_by_clock_and_drains_the_late_reply`: the deadline is hit after
  `GPU_POLL_DEADLINE_US/1000 + 1` reads. The next call drains for one more deadline and refuses
  without reposting. After the late reply, three flushes succeed, and the device saw exactly
  transfer, flush, flush, flush, so the queue is not latched.

port/tests/virtio_sound_test.rs:

- `a_control_reply_deadline_is_clock_time_and_the_late_reply_is_drained`: PREPARE times out at
  `SOUND_CONTROL_DEADLINE_US`. The next configure drains for one deadline and refuses without
  reposting. After the late reply, configure resumes, and the device saw SET_PARAMS, PREPARE,
  START once each.
- `a_pcm_transfer_deadline_is_clock_time`: a TX wait ends at `SOUND_PCM_DEADLINE_US`. The late
  slot is retired, and the next play succeeds with no slot left posted.

All H26 and H26b tests pass unchanged, on the no-clock fallback.

## Verification done

On the branch (a8807d0e plus this commit):

- `cargo xtask test`: exit 0. 180 suites, 3645 passed, 0 failed.
- `cargo xtask clippy`: exit 0 for all four configurations:
  - default: 135 warnings;
  - `--arch aarch64 --config virtshell`: 110;
  - `--arch aarch64 --config virtdesktop`: 114;
  - `--arch x86-64 --config q35cpu`: 139.

  None falls on a changed line. I mapped every `-->` location against the diff's hunks.
- rustfmt (repo config) reports no diff on the changed lines.

## Recommended QEMU confirmation (after approval; needs the slot)

aarch64 and x86_64 kernel bytes both change, so the quick pass and the x86_64 rules apply.

1. The desktop evidence venue at 1920x1080 (HVF, coreaudio), N = 10 consecutive boots:
   - zero `already outstanding` lines;
   - fbcons reaches its prompt every time;
   - count `did not arrive` and `still in flight` lines. They are expected to be 0 now.
2. The same venue: `virtio-sound: PCM stream 0 configured 48000/2/16` should now appear at bind. It
   has never appeared in any capture (H26b). Count `PCM stream not configured` lines; expect 0.
3. The audio smoke (`gates/audio/audio-smoke-a64.sh`, TCG, then `R9_ACCEL=hvf`). It fails on
   `PCM stream not configured` with branch fix/audio-smoke-pcm.
4. One 1024x768 evidence boot plus `boot-r9-desktop` as a regression check. One `debug=fault`
   1920x1080 boot to force the console-flush load.
