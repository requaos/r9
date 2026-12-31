# Plan 06-15 — setup wedge and root-mount dropped replies

**Status: host diagnostics and deterministic RPC-lifecycle fixes are implemented; the plan is not complete. The wedge has not been reproduced, no gate dropped reply has been captured with the new provenance, and no x86_64 KVM run or boot soak has executed. Owner review and the x86_64 venue are required.**

Base: verified `origin/main` `9d47793799644efea397af19bbac8ed729d40fb8`.
Branch/worktree: `fix/06-15-canonical-gate` at `/Users/neilskinner/code/r9-06-15-canonical-gate`.

Commits:

- `82a87dbd` — RED pins and `06-15-RED.log`.
- `66b5099f` — diagnostics and the two lifecycle fixes.
- `ad96dc3f` — atomic abandonment publication with queue removal.
- `f19dcc6a` — independent-review fixes for MCS nodes, snapshot drops, and bounded mount history.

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

## Venue boundary and required x86_64 work

This workspace host is Darwin 27.3.0 `arm64` (`aarch64-darwin`) and has no `/dev/kvm`. The old `target/gates/x64-verify-1229` images and `probe-ce-a/drygate.sh` are absent here. The exact attempted command:

```sh
R9_ACCEL=kvm nix run .#boot-r9-canonical-export-rexec-x64
```

exited 1 before launch because the flake has no `apps.aarch64-darwin.boot-r9-canonical-export-rexec-x64` attribute. The complete error is in `06-15-RED.log`.

Therefore:

- wedge captures: **0**; cause W1/W2/W3/W4: **undecided**;
- new dropped-reply captures: **0**; D1/D2 for the gate: **undecided**;
- initial 100-boot reproduction: **not run**;
- post-fix 200-boot soak: **not run**;
- final-tree KVM gate twice: **not run**;
- no KVM/TCG pass is claimed from this host.

On the x86_64 venue, pull `fix/06-15-canonical-gate`, use the finished-gate images and the venue's `probe-ce-a/drygate.sh` as the plan directs, boot A with `debug=wedge,proc`, and use a never-used capture name for every boot. Copy each serial log as its run ends and hash kept evidence with `shasum -a 256`. Run up to 100 setup boots for the first wedge capture; after a capture-named fix, run the focused test GREEN twice and 200 setup boots with no wedge. Reproduce B's first publication with `churngate` running and preserve A's detailed `devmnt: wedge reply` / `devmnt: wedge abandoned` lines. Only a root mount with effective timeout zero and an `interrupted` abandoned owner is D1; timeout/other exits, a mesh mount, or missing matching history require D2 investigation rather than assumption.

After the capture-named work, the required final-tree command is twice, with unique `R9_GATE_OUT` capture directories:

```sh
R9_ACCEL=kvm R9_GATE_OUT=/short/unique/path nix run .#boot-r9-canonical-export-rexec-x64
```

Both runs must print `CANONICAL-EXPORT-REXEC-PASS`. CI owns TCG; no TCG result is substituted for KVM.
