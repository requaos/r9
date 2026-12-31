# Plan 06-15 — setup wedge and root-mount dropped replies

**Status: COMPLETE on the x86_64 KVM venue (2026-12-31), landed on `main` and pushed at the owner's word. The setup wedge was captured with the new autopsy and named: a kproc spinning on the `mesh-cert-poll` MCS lock on cpu 0 (IRQs masked) while its holder, the listener kproc, was parked in a devmnt contention wait under `poll_publication`; the spin froze the tick and the block IRQ. Fixed behind a RED test (the poll gate is a parked token now). The gate dropped replies are the D1 interrupted-owner shape. Stream corruption after an interrupted read was found and fixed red-first. 200 setup boots on the fixed kernel, no wedge; two final KVM gate runs PASS.**

Base: the owner branch was prepared over `9d47793799644efea397af19bbac8ed729d40fb8`; rebased onto `origin/main` `2f9806ae0fbac34a522353b13f796a891fe57849` and completed on the x86_64 host in worktree `wt-0615`.

Commits:

- `82a87dbd` — RED pins and `06-15-RED.log`.
- `66b5099f` — diagnostics and the two lifecycle fixes.
- `ad96dc3f` — atomic abandonment publication with queue removal.
- `f19dcc6a` — independent-review fixes for MCS nodes, snapshot drops, and bounded mount history.
- `4c754738` — resume a partial frame across an interrupted read (stream-resume fix; RED tests in `stream_resume_tests`).
- `45fb4dc9`, `b230e639` — wedge autopsy additions: the tick count, the lock a cpu spins on, the cpu a proc runs on, the contention-park message, and the mount token/tx state.
- `22a7be65` — park on the publication poll gate instead of spinning (`PollGate`); `wait_once` parks a tick for kprocs; the rename/admission waits bound themselves by the wall deadline.
- `72f9a2d1` — the x86_64 venue RED evidence in `06-15-RED.log`.

## Implemented

### One-shot wedge autopsy

`x86_64/src/proc.rs` now snapshots mount, pipe, and run-queue state before taking `PROC_TABLE`. While holding the table it only reads owned snapshots/plain process fields and prints, preserving the plan's `PROC_TABLE -> Console` boundary without allocation, deallocation, or subsystem locks under the table. Snapshot storage is borrowed during printing and explicitly dropped after the table guard is released.

The dump adds:

- each live process's `on_cpu` and run-queue membership;
- for a `blocked_in_kernel` process, its syscall name/number and rendezvous tag;
- every registered mount's id, mount-point history, session read timeout, and queued RPCs;
- each queued RPC's tag, request type, owner pid, age, effective timeout, and `send_complete` bit;
- the associated pipe's id, open-end counts, per-direction queued byte counts, hangup/close flags, reader pids, and writer pids.

For the root postmount pipe, queue side 0 is client requests read by `fossilsrv`; side 1 is server replies read by the mount. Byte counts need not contain a whole frame, and waiter registrations can be stale after a note, so the dump reads them together with process state rather than treating either alone as proof.

Run-queue membership is a snapshot, not a scheduler proof: a peer can have popped a pid and be waiting for `PROC_TABLE`, and stale queue entries remain possible. Mount points are a bounded eight-entry recent history; all mounts are printed because the Fossil session is mounted at `/root` before that tree is bound onto `/`. The pipe snapshot describes the root's permanent pipe; a rebound mesh transport must not be inferred from it.

`x86_64/src/syscall.rs` records the dispatch number and active rendezvous tag. The syscall line prints only for a process blocked in the kernel, so a running process's last syscall is not mislabeled as its current wait. The one-dump-per-boot `take_wedge_dump` behavior is unchanged.

### Dropped-reply provenance

`debugflags::wedge_enabled()` arms `devmnt`'s diagnostics at boot (`debug=wedge`, or the existing non-GPU wedge default). The ordinary read and rekey `unexpected reply tag … (dropped)` sites retain their original line and, under the same wedge flag, add:

- mount id and all recorded mount points;
- session read timeout, reply type, and tag;
- up to eight recent abandoned requests with tag, request type, owner pid, age, effective timeout, `send_complete`, exit class, and original error text.

Exit classes are `interrupted`, `read-timeout`, `send-failed`, `read-failed`, and `reader-contention-failed`. Both `devmnt: read deadline expired` and the production TCP `connection timed out` are timeouts. Queue removal and history publication share the queue critical section, so a late reader cannot observe the unowned tag before its record exists. `abandoned=0` is explicit evidence that no recently abandoned owner was recorded; it is not classified as D1.

The client has no `Tflush` generation path. The D1 shape this instrumentation can prove is therefore: a note makes the pipe/device operation return `interrupted`, the owner dequeues, and the original server reply arrives late. It is not evidence that the server was asked to cancel the request.

### Defects fixed RED-first

1. **Post-send reader-contention error orphaned a live slot.** `transact_raw_inner_opts` returned `contention_wait()`'s error without dequeuing. The complete request could already be on the wire; its late reply then routed into an ownerless slot and disappeared without even the unexpected-tag line. The error arm now dequeues and records `reader-contention-failed`. The canonical x86 boot installs a contention hook, so this is not claimed as the cause of its captures.
2. **Deadline conversion failed after queue insertion.** `u64::MAX` returned `devmnt: request deadline overflow` while leaving an unsent slot queued. Conversion now happens before slot creation/queueing, so the error sends nothing and leaves no slot.
3. **Abandonment publication raced the late reader.** The first diagnostic cut removed the slot before appending its history, allowing an immediate drop to see no record. Removal and publication now share the queue critical section; a test-only post-removal hook proves the lock is not released early.
4. **Independent review found three diagnostic hazards.** The nested abandonment lock now has a distinct MCS `LockNode`; mount/run-queue snapshot storage drops after `PROC_TABLE`; and mount-point history is bounded to eight recent entries. The bounded-history test was RED before the cap. Re-review of `f19dcc6a` found all three resolved and no remaining concrete correctness issue.

No check was removed or weakened, no setup timeout was added, and `nix/launch/*` was not edited.

## RED evidence

`06-15-RED.log` contains:

- the old tree's compile failure for the missing diagnostic APIs;
- `reader_contention_error_after_send_dequeues_the_rpc` failing with a live slot after its owner returned;
- `request_deadline_overflow_never_queues_or_sends` failing with a queued unsent slot;
- `abandonment_is_published_before_the_queue_lock_is_released` failing when a late reader could pass between removal and history publication;
- `mount_point_history_is_bounded_and_keeps_the_latest` failing with ten retained points, plus the independent review's MCS-node and snapshot-drop findings.

The contention test also proves the late reply must become foreign after the fix. The interrupted-request test drives host ticks and requires a late `Rread` to correlate with its abandoned `Tread`, age 25 ms, effective timeout zero, `send_complete=true`, and `interrupted` error. A separate test distinguishes a read timeout.

## Host verification

- `cargo xtask check` — PASS, including the `x86_64` check leg.
- `cargo xtask clippy` — PASS.
- `cargo test -p port --lib` within final full-suite pass 1 — 754 passed, 0 failed, 2 ignored (30.45 s).
- `cargo test -p port --test devmnt_test --test devpipe_test` — 34 + 10 passed, 0 failed.
- Focused `wedge_debug`, contention-cleanup, and deadline-overflow tests after the final metadata changes — PASS.
- One full-suite attempt on `f19dcc6a` was not counted: 753 port tests passed and the unrelated schedule-sensitive `qlock::tests::contenders_park_and_every_increment_lands` failed its `some contender parked` assertion while clippy also ran; the leg passed alone in 0.01 s. It was not edited or weakened.
- Final `cargo xtask test` on `f19dcc6a` — PASS twice consecutively; port was 754 passed / 0 failed / 2 ignored in each (30.45 s and 31.39 s).

## x86_64 KVM venue results (2026-12-31)

All work below ran on the x86_64 KVM host (`R9_ACCEL=kvm`), per the owner's direction of 2026-12-31 that this venue proves x86_64 KVM runs while CI owns TCG.

### The stream-corruption defect (fixed, 4c754738)

A canonical gate run of the branch tree (capture `c0615a`) hit the root-mount stream corruption after the `drop-link` phase: `hangup`/`kill` notes interrupted exec reads on the root mount; a read that had already taken part of a reply frame from the pipe (`PIPE_Q_CAP` is 4096, so large replies are split) returned `interrupted` and discarded the bytes already read. The next reader parsed from the middle of the frame: `devmnt: TLV area length is not a multiple of 8`, `chan: unknown FrameFlags bit`, then `oom: Layout { size: 1988970724 }` panicking node A. This is a pre-existing defect on main, not introduced by the branch; `debug=proc`'s extra output shifted the timing into it. Fixed: `LocalExtReadIo::fill_one` and `Mnt::frame_one` keep the partial header/body across an interrupted read and resume it; the extended reader bounds a reply by the negotiated msize before allocating its body; a partially written request frame is finished before the next frame starts (`ResumableWriteIo`). RED tests: `an_interrupted_extended_read_resumes_the_partial_frame`, `an_interrupted_plain_read_resumes_the_partial_frame`, `an_extended_reply_over_msize_is_refused_before_the_body_is_read`, `a_partial_request_write_is_completed_before_the_next_frame`.

### The setup wedge (captured, classified, fixed, 22a7be65)

Hand-driven pairs from the branch gate's images (`target/gates/c0615c..e`, `c0615a/setupboot.sh`, `debug=wedge,proc`), never-used capture names. Four wedges in 23 setup boots before the fix: `b005`, `b011`, `b018`, `b022` (kept under `target/gates/c0615a-keep/` with SHA-256 sums).

The b022 dump names the cause:

- `wedgedbg: ticks=33171 cpus=2 dump_cpu=1` and `wedgedbg: spin cpu=0 lock=mesh-cert-poll` — cpu 0 is spinning in an MCS acquire on the export's poll lock; TICKS is frozen (cpu 0 owns the timebase and its tick never runs).
- `wedgedbg: park pid=110 note=devmnt: concurrent rpc this era` — the listener kproc (pid 110) holds `mesh-cert-poll` across `poll_publication` -> `stage_reload` -> the publication file read, which blocks in devmnt's contention park (one tick, `sleep_until = ticks + 1`).
- `mnt id=1 (/root) queued=1 reader_busy=true`, `mnt-rpc tag=2925 Tread owner_pid=109 send_complete=true`; pid 109 (the setup's `sleep 1` child) is in `exec(7)` waiting for that reply; `pipe side=1 waiters=[109]`; fossilsrv (pid 5) is blocked in `pread(50)` on the disk.
- pid 111 (`mesh-export`, the watchdog kproc) is `Running on_cpu=true cpu=Some(0)` spinning; every sleeper holds `sleep_until=ticks+1` and never expires.

Chain: the listener holds the poll lock while its publication read waits on a mount (the root mount's reader token is held by pid 109's exec, itself waiting for fossilsrv's disk read); the watchdog spins on the same MCS lock on cpu 0 with IRQs masked; the spin freezes TICKS and the block IRQ, so fossilsrv's disk read never completes and nothing wakes. None of W1–W4 exactly: the exec's Tread was sent and queued (`send_complete=true`), the root pipe was healthy, the child blocked in `exec` on its reply — the wedge is a spin-lock/timebase deadlock in the export's poll path.

Fix: `poll_lock: Lock<()>` became `PollGate` (`BusyCell<()>`), a parked token — a second poller sleeps one tick and retries, never spins (the codebase's rule for a token held across blocking I/O). `wait_once` now parks a tick for kprocs instead of a bare spin, and `acquire_shared`/`acquire_exclusive`/`drain_within` bound themselves by the wall deadline now that a retry sleeps. RED test `a_second_poller_parks_while_the_first_blocks_in_a_publication_read` (compile-failed on the old code for the missing `poll_parks`, drives two `step_successor` callers with a blocking read hook). GREEN twice; the 200-boot soak: 200 setup boots on the fixed kernel (`b024..b223`, three parallel lanes): all PASS, no `wedgedbg` dump.

### The dropped replies (D1)

Captures with the provenance under `debug=wedge`:

- `c0615a` (before the stream fix): four drops — tag 13335 `Twalk` on `/root` (owner 135), tags 7810 `Topen` and 7811 `Tclunk` on `/tmp` and tag 16156 `Tclunk` on `/root` (owner 145). Each: `read_timeout_ms=0`, `effective_timeout_ms=0`, `send_complete=true`, `exit=interrupted error=interrupted`; each owner was killed by a `kill` note (`process N exited: "kill"`).
- `c0615b` (the fixed-tree gate run, `CANONICAL-EXPORT-REXEC-PASS`): one drop — tag 21831 `Twalk` on `/root`, owner 155, the same shape; four `hangup` notes during the publish phase no longer corrupted the stream (0 TLV/FrameFlags/panic lines).

All are the D1 shape: a note interrupts the mount RPC, the owner dequeues (`interrupted`), and the server's late reply arrives and is dropped. No timeout, no other exit class, no mesh mount, and the abandoned record matched every drop. Recorded as the design working.

### Final-tree KVM gate runs

Both on the final tree, unique `R9_GATE_OUT`:

- `c0615-final1` (tree `72f9a2d1`): `CANONICAL-EXPORT-REXEC-PASS`, exit 0
- `c0615-final2`: `CANONICAL-EXPORT-REXEC-PASS`, exit 0

### Host checks on the final tree

`cargo xtask check` PASS; `cargo xtask clippy` PASS; `cargo test -p port --lib` 759 passed / 0 failed / 2 ignored; `cargo test -p port --test devmnt_test --test devpipe_test` 34 + 10 passed.

### Records

Evidence: `target/gates/c0615a-keep/` (b005, b011, b018, b022 captures with SHA-256 sums, `node-a.log` of the c0615a corruption capture), `target/gates/c0615a/boots/runs.txt` (every capture name and verdict), `target/gates/c0615a/boots/<tag>/serial.kept.log` (per-boot serial logs), `target/gates/c0615b/` (the fixed-tree gate run), `target/gates/c0615c..e` (the per-build ISO/kernel pairs).
