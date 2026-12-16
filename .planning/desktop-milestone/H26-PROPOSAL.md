# H26 — virtio-gpu control request contention: findings and proposal

Status: port/src change, NEEDS OWNER APPROVAL. Diff: `.planning/desktop-milestone/H26-kernel.diff`
(git-apply-able on feat/declarative-desktop c8340eb2; includes the reproducing tests). Nothing
under port/src is committed. No QEMU run was made (the slot was taken).

## Symptom

iter4 1920x1080 (`target/gates/desktop-evidence/iter4/1920x1080/serial.log`, revision 77a1e4a8,
HVF, smp 4, `-display none`): the boot reaches `gpu: boot check PASS` (line 4338). The first
fbcons start (line 4801) already fails with
`fbcons: virtio-gpu: a control request is already outstanding (os error 2); authentication remains closed`.
termrc respawns fbcons, and every respawn fails the same way, 127 times. No
`controlq response did not arrive` line appears anywhere. iter4 1024x768 and iter5 (both sizes)
boot cleanly.

## How the controlq is serialised today

- One request at a time. `GpuQueue` (port/src/virtio.rs:1295) owns one descriptor chain (request
  pages from descriptor 0, the response page last) and one `outstanding: Option<u32>` slot.
  `post` refuses a second request while the slot is full (virtio.rs:1398-1400, the logged
  message) and fills the slot after the notify (virtio.rs:1446). Only `reap` empties it
  (virtio.rs:1466-1471).
- Completions are polled, not taken by IRQ. The avail ring sets NO_INTERRUPT (virtio.rs:1357), the
  arch bind sets `PCI_COMMAND_INTX_DISABLE` (aarch64/src/platform/virt/pci.rs:2555), and no ISR
  touches the queue. `VirtioGpuBackend::transact` (virtio.rs:1636-1645 before the diff) posts,
  then calls `reap` up to `GPU_POLL_SPINS` = 2,000,000 times (virtio.rs:1588).
- Callers are serialised by `LIVE_GPU` (port/src/devgpu.rs:2368), a plain MCS `Lock`. It does not
  mask IRQs and has no rank. Every path goes through `live_device`: #G read/write/ctl,
  `poll_resize` (each #G and #i read/write), the #i scanout hook (`scanout_hook`, devgpu.rs:2490),
  and host blit. Two posts therefore cannot race: the lock holds across post and poll.
- The x86_64 bind (x86_64/src/platform/q35/pci.rs:2925-2960) uses the same portable
  `VirtioGpuBackend`, so it has the same behaviour.

## Root cause

When a reply misses the poll budget, the queue stays latched for good.

1. `transact` gives up after `GPU_POLL_SPINS` polls and returns
   `Err("virtio-gpu: controlq response did not arrive")`. The `outstanding` slot stays `Some`:
   the device still owns the chain, so this part is correct.
2. Nothing ever reaps again. `reap` is only called from inside `transact` after a successful
   `post`, and every later `post` fails at virtio.rs:1398 before it gets there. The device's late
   used entry sits in the used ring for the rest of the boot. Every later control request fails:
   transfer, flush, set_scanout, display info, capset, SUBMIT_3D. No retry can recover, because
   the code that would drain the entry is never reached.
3. The first timeout is invisible. On dev_gpu aarch64, every kernel console write is mirrored to
   the screen (`port::console::set_mirror(port::devdraw::console_write)`,
   aarch64/src/platform/virt/devcons.rs:41). That covers each `println!` and each EL0 write to
   cons (`console::write_bytes`, port/src/console.rs:315). `devdraw::console_write` then flushes
   the whole boot-console framebuffer (`pending_flush = Some((fb, None))`, devdraw.rs:955):
   TRANSFER_TO_HOST_2D plus RESOURCE_FLUSH. It throws the result away (`let _ = hook(&fb, dirty)`,
   port/src/devdraw.rs:2536). So the request that timed out was most likely one of these console
   flushes, and its error was dropped. fbcons, the first caller that reports errors, then sees
   only the latched state.

Why only 1920x1080, and only sometimes: the budget is a spin count, not a time. On HVF each poll
is a `dmb` plus a load, so 2M polls is a few tens of milliseconds. At 1920x1080 each console
flush is an 8 MiB guest copy (with a cache clean of about 2025 pages), then an 8 MiB host
transfer. That is 2.6 times the 1024x768 work. Once the boot console has filled its 135 rows,
every line is a full-screen scroll and flush. In the iter4 and iter5 kernels (both before H10),
about 14k `fault: ... page-in` lines were printed and mirrored this way. QEMU serves the
controlq on its main loop, under the BQL, which it shares with the PL011 serial flood and four
vCPUs. One slow reply is enough to latch the queue for the whole boot.

Confidence:
- High that this is the mechanism. Under the lock, the only way to reach a permanent
  `already outstanding` is a `transact` timeout. The host test below reproduces the permanent
  wedge on HEAD, including after the late reply has arrived.
- Medium on which request timed out. It is not logged, by construction. A console-mirror flush is
  the best fit: errors there are dropped, it ran most often, and its frames are the largest.

It is not:
- A concurrent second caller. `LIVE_GPU` serialises them.
- A missed or masked IRQ. The queue is polled by design.
- A descriptor leak. The chain is fixed and reused.

Related: H10 (merged in eb470635, after iter4/iter5's revision) removes most of the console flood,
so the trigger is now rarer. The latch is still there: any slow reply (a display event resize, a
B2 named-image flush or a host blit under load) still wedges the GPU for the rest of the boot.

## Fix (the diff)

`VirtioGpuBackend` (port/src/virtio.rs) remembers the request whose reply timed out, then drains
its reply before it posts again. A timeout is no longer permanent.

- New field `in_flight: Option<Vec<u8>>`: the timed-out request's 24-byte control header.
- At the start of `transact`, if `in_flight` is set, the backend polls for that late used entry
  (one more `GPU_POLL_SPINS` budget, in the new `wait_reply`).
  - If it arrives: `reap` frees the slot, and `reply_hdr` runs on the late reply, so a timed-out
    SUBMIT_3D still retires its fence for `fence_completed`. The new request is then posted.
  - If it is still missing: the backend returns
    `Err("virtio-gpu: an earlier controlq request is still in flight")` and posts nothing. The
    chain and response page still belong to the device (virtio 1.x §2.7: the driver must not
    reuse buffers before the device has used them). The next call tries again.
- If the new request times out, its header is saved in `in_flight` and the error stays the same
  (`controlq response did not arrive`).

`GpuQueue` keeps its one-slot guard. It is still the right invariant for one chain, and with the
diff it is unreachable through the backend.

### Lock and IRQ analysis

- No new locks and no IRQ path. The drain runs inside the existing `LIVE_GPU` critical section,
  on the same polled queue.
- The worst-case hold of `LIVE_GPU` per call grows from one budget to two, only while a stale
  request is still pending. Callers spin on `LIVE_GPU` meanwhile, as they do today.
- The console mirror path holds `cons-mirror` (port/src/console.rs:60) across the whole GPU round
  trip. So every CPU's console writes wait behind a GPU round trip: this is the case today, and
  the diff does not change it.
- The drain deliberately prints nothing. A `println!` under `LIVE_GPU` would mirror back into
  `console_write`, then the scanout hook, then `LIVE_GPU` on the same CPU, and the non-reentrant
  MCS lock would deadlock.

### Effect on callers

- fbcons: at most one paint fails (that start exits, and termrc respawns it). The next start
  drains the late reply and draws. The login appears.
- Console mirror: each flush is full-frame, so the next console line repaints whatever a lost
  flush missed.
- Lost dirty-rect flushes from draw clients (rio, acme, B2 presentation) are not retried: the
  client gets the error from its write. That matches a Plan 9 device error. Clients that redraw
  on the next frame recover, as before.

### Not in the diff (follow-ups, owner's choice)

1. A time-based deadline instead of a spin count. For example, a monotonic-µs hook like
   `console::ConsoleClock`, with a budget of about 1 s. The budget would then stop depending on
   HVF versus TCG and on core speed.
2. Several requests in flight with per-request completion, as the virtio 1.x spec allows (a
   descriptor-chain pool keyed by used-ring id, one response page per slot). This brings no
   benefit while every caller is synchronous under `LIVE_GPU`. It is the shape to use if
   presentation becomes asynchronous (B2), together with the controlq IRQ.
3. The console mirror should send only the dirty rows, not the whole frame, and should stop
   mirroring once a draw client owns the screen. This shrinks the 8 MiB-per-line load that
   exposed the bug.
4. virtio-sound has the same latch (`SoundControlQueue`, virtio.rs:3319/3334/3366). The same iter4
   boot logged `virtio-sound: control reply did not arrive`. The same drain-before-post fix
   applies there. File it as a sibling item.
5. Count controlq timeouts and drains (for example in #G ctl), so that a future recurrence is
   visible without a kernel print.

## Tests in the diff

port/src/virtio_gpu_tests.rs: the simulator `SimDevice` gains a slow mode. An avail publish is
recorded but not answered; `complete_late` answers it later.

- `a_late_controlq_reply_is_drained_instead_of_wedging_the_queue`:
  1. A transfer times out.
  2. The next request is refused without reposting (the device still owns the chain).
  3. Once the late reply lands, four flushes succeed.
  4. The device saw exactly 1 transfer and 4 flushes.
- `a_drained_late_submit_retires_its_fence`: a timed-out SUBMIT_3D's fence is retired when its
  late reply is drained.

On HEAD without the fix, both fail with `virtio-gpu: a control request is already outstanding`,
which reproduces the wedge. With the fix, both pass.

## Verification done (diff applied in the worktree, then reverted)

- `cargo xtask test`: exit 0, 165 suites, 3290 passed, 0 failed (port lib 578 passed, 1 ignored;
  both new tests pass).
- `cargo xtask clippy`: exit 0 for default, `--arch aarch64 --config virtshell`,
  `--arch aarch64 --config virtdesktop` and `--arch x86-64 --config q35cpu`. None of the existing
  warnings falls on the changed lines of virtio.rs or virtio_gpu_tests.rs (no baseline-count
  comparison was made).
- `git apply --check .planning/desktop-milestone/H26-kernel.diff` is clean on c8340eb2 after the
  revert.

## Recommended QEMU confirmation (after approval; needs the QEMU slot)

This is an aarch64 kernel byte change, so it needs the quick pass under Standing Owner Rules. It
is also an x86_64 kernel byte change, so it follows the x86_64 rules (CI or boot-iso).

1. The desktop evidence venue at 1920x1080, N = 10 consecutive boots:
   - Zero `already outstanding` lines.
   - `fbcons` reaches its user prompt every time.
   - Report any `still in flight` or `did not arrive` lines. They may appear, but must not be
     followed by a wedge.
2. To force the trigger: one or two boots at 1920x1080 with `debug=fault` on the kernel command
   line, which brings back the H10 page-in flood and so the console-flush load. Same pass rule.
3. One 1024x768 evidence boot plus `boot-r9-desktop` as a regression check.
