# H26b — virtio-sound control-queue latch: findings and proposal

Status: port/src change, NEEDS OWNER APPROVAL. Diff: `.planning/desktop-milestone/H26b-sound-kernel.diff`.
It is relative to H26 applied: apply `H26-kernel.diff` first, then this one. It includes the
reproducing tests. Nothing under port/src is committed. No QEMU run was made (the slot was taken).

Line numbers below are for virtio.rs with H26 applied (H26 only touches the gpu backend, so the
sound lines are the same as on c8340eb2).

## Symptom

Every desktop evidence boot on record fails to configure the PCM stream at bind time:

    virtio-sound: PCM stream not configured: virtio-sound: control reply did not arrive

This happens in all 11 captures under `target/gates/desktop-evidence/`: dbg1, iter1-iter5 and
20261215T232605Z, at both 1024x768 and 1920x1080. All of them are HVF, smp 4,
`-audiodev coreaudio`. No capture in the tree shows `PCM stream 0 configured`. The audio smoke
gate (`gates/audio/audio-smoke-a64.sh`, `-audiodev none`, TCG) does not look for that line, so
it would pass either way. After the failure `#A` is published, and `audio: boot check PASS`
still prints because it only reads audiostat. Every later PCM write then fails with
`virtio-sound: output stream is not configured`, for the rest of the boot.

## The sound queues today (port/src/virtio.rs)

- Control queue. `SoundControlQueue` (:3230) is one fixed chain: request descriptor 0, then
  the response page, descriptor 1. It has one `outstanding: Option<u32>` slot.
  - `post_at` refuses a second request while the slot is full (:3318-3319) and fills it after
    the notify (:3334).
  - Only `reap` empties it (:3350-3353).
  - `transact` (:3366-3375) posts, then calls `reap` up to `SOUND_POLL_SPINS` = 2,000,000 times
    (:3071). If no reply comes, it returns `control reply did not arrive` and leaves the slot
    `Some`.
- Callers of the control queue, all in `SoundQueues`: `pcm_info` (:3790), `configure` (:3798:
  SET_PARAMS, PREPARE, START) and `release` (:3830). Live, only `configure` runs, once, from the
  arch bind (aarch64/src/platform/virt/pci.rs:3399, x86_64/src/platform/q35/pci.rs:3490). Nothing
  calls it again. `play` refuses while `!configured` (:3844).
- PCM TX/RX. `SoundPcmQueue` has `SOUND_PCM_BUFFERS` = 4 three-descriptor slots, each with its
  own `posted` flag. `play` (:3843) and `capture` (:3878) reap one used entry, post one slot,
  then poll `reap` for the same budget. If the budget runs out, the slot stays posted
  (correctly, since the device still owns it).
- Event queue: there is no synchronous wait, so it is not affected.
- Completions are polled, not taken by IRQ. The avail ring sets NO_INTERRUPT (:3288), the arch
  bind sets `PCI_COMMAND_INTX_DISABLE` (aarch64 pci.rs:3328), and no ISR touches the queues.
- Locks. Boot `configure` runs in the arch bind, single-threaded, with no lock held. After
  `publish_live`, every backend call (`#A` write, then `pump`, then `service`, then `play`;
  `#A` read, then `capture`) runs under `LIVE_AUDIO` (port/src/devaudio.rs:924), a plain MCS
  `Lock`. It does not mask IRQs, has no rank, and is not taken from IRQ context.
  `devaudio::pump()` (:993) has no caller outside devaudio.rs. Two posts cannot race.
- The x86_64 bind uses the same portable code, so it behaves the same way.

## Root cause

There are two defects. The second one is the H26 latch.

1. **A boot timeout is never retried.** If any of SET_PARAMS, PREPARE or START misses the poll
   budget, `configure` fails, `configured` stays false, and nothing calls `configure` again. The
   stream stays dead for the whole boot.
2. **The control queue latches (same as H26).** When `transact` gives up, `outstanding` stays
   `Some`. `reap` is only called from inside `transact` after a successful `post_at`, and every
   later `post_at` fails at :3318-3319. So even a retry could never get through: it would get
   `a control request is already outstanding` forever, while the device's late used entry sits
   unread in the used ring.

**Why the reply is late, on every desktop boot.** This is from reading qemu 11.1's
`hw/audio/virtio-snd.c`, the version this venue runs (`qemu-system-aarch64 --version` = 11.1.2).

- qemu answers every control request; no handler drops one. The only exception is a request
  shorter than the 4-byte header, which ours never are.
- The work is synchronous inside the queue handler. PREPARE calls `virtio_snd_pcm_open`, which
  opens the host backend voice (`audio_be_open_out`). SET_PARAMS closes it.
- virtio-pci keeps `VIRTIO_PCI_FLAG_USE_IOEVENTFD` set; only record/replay clears it. qemu's
  memory core emulates the ioeventfd when the accelerator has none, so this holds under HVF too.
  The handler therefore runs on qemu's main loop, not in the vCPU's MMIO exit, while the vCPU
  keeps spinning. H26 relies on the same fact for the gpu.
- The budget is a spin count, not a time. On HVF, 2M polls of a `dmb` plus a load take a few
  milliseconds to a few tens of milliseconds (H26 found the same).
- With `-audiodev coreaudio`, opening a CoreAudio output voice, plus main-loop latency at boot,
  takes longer than that. That fits a 100 % failure rate on HVF with coreaudio.

I could not confirm which step times out. The boot line names only the error, and no QEMU run
was possible. PREPARE, the one that opens the voice, is the most likely.

Confidence:
- High that the queue latches and that a boot timeout stays permanent. Both are reproduced by the
  host tests below.
- Medium on why the reply is late (the coreaudio open on the main loop).

It is not:
- A device-side refusal. qemu replies to every well-formed request with a status code. Nothing
  in virtio-snd.c calls `virtio_error`.
- A missing bus master. The bind sets MEMORY | MASTER (aarch64 pci.rs:3325-3328).
- A wrong notify offset. The notify offset is computed the same way as for the working gpu,
  net and console binds.

**PCM TX/RX.** There is no permanent latch here, because each queue has 4 slots and each call
reaps one stale entry first. But the pattern has a related bug: a late completion from an
earlier transfer that timed out is taken as the completion of the transfer just posted (:3859,
:3890). That transfer's status, and for RX its data slot, come from the wrong chain. A late
error status fails the new write, and the new transfer stays posted without being noticed.
Timeouts there are realistic: qemu's virtio-snd returns a TX buffer only once the audio backend
has accepted it (`virtio_snd_pcm_out_cb`), so returns are paced by the backend, not immediate.

## Fix (the diff)

The same drain-before-post as H26, plus a retry that picks up where the last attempt stopped.

- **`sound_poll`.** A new shared helper polls a reap closure `SOUND_POLL_SPINS` times. It is used
  by the control and PCM waits. H26's gpu `wait_reply` is not changed: moving it onto this
  helper would change H26, and the two budgets are separate constants.
- **`SoundControlQueue`** gets a new field, `in_flight: bool`. It is set when `transact` times
  out.
  - The new `drain_late()` waits one more budget for the late used entry. While the device
    still owns the chain, it returns
    `Err("virtio-sound: an earlier control request is still in flight")` and posts nothing
    (virtio 1.x §2.7). The next call tries again.
  - `transact` calls `drain_late()` first, then posts as before. The one-slot `outstanding`
    guard stays, and the backend can no longer reach it.
- **`SoundQueues`.** The `configured: bool` field becomes `stage` (how many of SET_PARAMS,
  PREPARE and START the device has acknowledged), plus `pending_step` (the step whose reply
  was late) and `format`.
  - Every control call first settles a late reply. If the late reply is S_OK for the pending
    step, `stage` moves past that step.
  - `configure` then resumes at `stage`. Resuming matters because qemu refuses START on a
    started stream, and SET_PARAMS on a STARTED or STOPPED one, so a retry that started over
    would fail forever if the late step was START.
  - A format change restarts at SET_PARAMS, which qemu accepts from PARAMS_SET and PREPARED.
  - `configure` on a running stream releases it first. Before, that path sent SET_PARAMS to a
    STARTED stream and got BAD_MSG.
  - `release` resets `stage` to 0.
  - The boot wire sequence is unchanged: SET_PARAMS, PREPARE, START.
- **`VirtioSoundBackend::service`** calls `configure(format)` when the stream is not configured.
  So the first `#A` write after a failed boot configure retries it, and by then the late reply
  has long arrived. Without this, fixing the latch would have no visible effect, because nothing
  would post again.
- **PCM `play` and `capture`.** Before posting, the new `reap_ready()` retires every transfer the
  device has already returned. Their statuses are dropped, since those callers already got a
  timeout, but a malformed used entry is still reported as an error. The new `wait_slot(slot)`
  then waits for that specific slot: a late earlier completion that arrives during the wait is
  retired, not taken for this transfer. `capture` reads the posted slot's data page.

### Lock and IRQ analysis

- There are no new locks and no IRQ path. The drain runs on the same polled queue:
  - at boot, in the bind context;
  - live, inside the existing `LIVE_AUDIO` critical section.
- Worst-case `LIVE_AUDIO` hold on an `#A` write is bounded:
  - device answers in time: the configure retry is at most one drain budget plus three step
    budgets;
  - device still silent: it stops after the one drain budget ("still in flight").
  - Today the write returns at once ("not configured"). Other `#A` callers spin on the lock
    meanwhile, as they do today during `play`'s TX wait.
- The configure retry runs only while the stream is unconfigured, so a healthy stream pays
  nothing.
- No prints were added. A `println!` under `LIVE_AUDIO` would be safe (the console mirror goes
  to the gpu, not to audio), but none is needed.

### Effect on callers

- Boot: the bind line `PCM stream not configured: ... did not arrive` can still appear, because
  the budget is unchanged. It is no longer permanent.
- First `#A` write: it drains the late reply, finishes the configure from where it stopped, and
  plays. If the device has not replied even by then, that write fails with "still in flight",
  and a later write tries again.
- `#A` audiostat and boot_check: unchanged.

### Not in the diff (follow-ups, owner's choice)

1. A time-based deadline instead of a spin count, shared with H26 follow-up 1. For example, use
   the backend's `now_ns` clock with a budget of about 1 s. That would make the boot configure
   itself succeed with coreaudio.
2. TX pacing. qemu returns TX buffers at the backend's pace, so a synchronous wait per
   4096-byte period (about 21 ms at 48 kHz/2/16) on a spin budget will often time out. The
   right shape is asynchronous TX: post up to 4 slots, then reap them on the next `service`.
   That is a separate design item.
3. The audio smoke gate should assert `virtio-sound: PCM stream 0 configured` or a successful
   first `#A` write, so this class of failure fails the gate.
4. Name the failing configure step in the boot line. This is arch-side, and needs a step-aware
   error from port.

## Tests in the diff (port/tests/virtio_sound_test.rs)

The test file gets two new slow fakes and one test helper:

- `SlowControl`, a control device that holds back a chosen request code until
  `complete_late`. It models qemu's refusal of START or SET_PARAMS on a started stream.
- `SlowTx`, a 4-slot TX device that holds back publishes while `slow` is set and later
  completes them with a chosen status.
- `MockMem` keeps only the first 64 Ki log ops, because a timed-out wait polls 2M times.

The three new tests:

- `a_late_control_reply_is_drained_instead_of_wedging_the_queue`:
  1. PCM_INFO times out.
  2. `configure` is refused with "still in flight" and posts nothing (the device saw 1 request).
  3. After the late reply, `configure` succeeds.
  4. The device saw INFO, SET_PARAMS, PREPARE, START.
- `a_boot_configure_that_timed_out_is_resumed_by_the_first_write`:
  1. The boot configure's START reply comes late.
  2. An `#A` write and pump through `VirtioSoundBackend` consume 40 frames.
  3. The device saw exactly one START.
- `a_late_tx_completion_is_not_taken_for_the_next_transfer`:
  1. Two `play` calls time out.
  2. Their slots come back late with IO_ERR.
  3. The next `play` succeeds, and no TX slot is left posted.

On the H26 base without this diff, all three fail. The base needs a one-line `configured()`
accessor just to compile the tests. The failures:

- the first: `left: Some("virtio-sound: a control request is already outstanding")`, which
  reproduces the latch;
- the second: `"virtio-sound: output stream is not configured"`;
- the third: `"virtio-sound: TX transfer failed"`, from the stale error status.

With the diff, all three pass, and the 5 existing sound tests still pass.

## Verification done (H26 + H26b applied in the worktree, then reverted)

- `cargo xtask test`: exit 0, 165 suites, 3293 passed, 0 failed. That is 3 more than H26's 3290:
  the three new sound tests.
- `cargo xtask clippy`: exit 0 for default, `--arch aarch64 --config virtshell`,
  `--arch aarch64 --config virtdesktop` and `--arch x86-64 --config q35cpu`. No warning falls
  on the changed lines of virtio.rs (the sound section, about :3060-4050) or on
  virtio_sound_test.rs.
- Apply order checked on c8340eb2: `git apply H26-kernel.diff && git apply
  H26b-sound-kernel.diff` is clean. The two diffs touch disjoint hunks, so H26b also applies
  alone (with offsets), but the tested and intended order is H26 first, then H26b.

## Recommended QEMU confirmation (after approval; needs the QEMU slot)

This changes aarch64 kernel bytes, so it needs the quick pass under Standing Owner Rules. It
also changes x86_64 kernel bytes, so the x86_64 rules apply (CI or boot-iso). Run it together
with H26's confirmation on the integration branch.

1. Desktop evidence venue, both sizes, N = 10 boots (HVF, coreaudio, as now):
   - Zero permanent sound wedges. The boot line `PCM stream not configured: ... did not arrive`
     may still appear until follow-up 1 lands.
   - The first `#A` write succeeds: for example `cat /some/pcm > '#A/audio'`, or the evidence
     script's audio step if one is added, followed by `#A/audiostat` showing consumed frames.
   - Zero `already outstanding` lines from virtio-sound.
2. The audio smoke gate (`nix develop --command gates/audio/audio-smoke-a64.sh`, TCG; then
   `R9_ACCEL=hvf`) as a regression check. Also grep its log for `PCM stream 0 configured`.
   With `-audiodev none` it should configure at boot.
3. Optional, to force the trigger: one HVF boot with the audio smoke on `-audiodev coreaudio`,
   which reproduces the desktop condition in the small kernel.
