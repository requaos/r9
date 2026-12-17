# CLOSE-INFLIGHT stage 2: every counted device holds its open across an fd op

Status: **proposal, NOT approved.** The kernel change is on branch
`proposal/close-inflight-stage2` (base `feat/declarative-desktop` a8807d0e),
one commit per device (plus a comment commit and a test-order fix), and the same change is in
`CLOSE-INFLIGHT-STAGE2-kernel.diff` (`git apply` on a8807d0e). It touches
`port/src` and one comment in `aarch64/src/proc.rs`, so it needs owner
approval before it is merged.

Stage 1 (`DEVIP-CLOSE-INFLIGHT-PROPOSAL.md`, merged d69ac782) added
`Chan::hold_op_open` / `release_op_open`, taken in `FdGroup::op_ref` under
the fd-group lock and released by the arch `fd_op_done` after the lock, for
devip conv files only. This stage gives the same hold to every other device
whose open count `Chan::dup` moves, and makes devip's listen hold its
announcer.

## The rule (Harvey)

Paths are under `/Users/neilskinner/code/harvey/sys/src/9`.

- A syscall holds its own chan reference: `fdtochan(..., iref=1)` increfs
  under the fgrp lock (`port/sysfile.c:120-134`), and `cclose` drops it after
  the device op (`port/sysfile.c:691`).
- `close` only drops the fd's reference. The device close runs at the last
  reference (`port/chan.c:490-502`, `if(decref(c)) return;`).
- So a sibling's close is invisible to an in-flight op. The device close
  runs in whichever holder lets go last, which can be the op's own
  `cclose`.

r9 has no chan refcount; each device counts its opens and `Chan::dup` bumps
the count. The fd op's `op_clone` is uncounted, so before this change a
sibling's close ran the device close under the op. With the hold, the op is
a counted open from `op_ref` to `fd_op_done`, which is Harvey's lifetime.

## Per device

Every pin takes the op reference first, closes the fd the way a sibling
thread does (`take`/`drain_all` plus `namec::close_chan`), and then runs the
device op on the op chan. Each pin failed before its fix (output below) and
passes after it. The pass/fail runs toggled only that device's arms in
`hold_op_open` / `release_op_open`.

### devether `#l` (highest priority: slot reuse, the devip class)

- **Bug.** A blocked `N/data` reader holds an uncounted op. A sibling's
  closefgrp drops `inuse` to 0, so `netif::conv_close` resets the
  conversation (type 0, queue drained, readers woken) and `conv_alloc` hands
  slot N to the next clone. The old reader then reads the new owner's
  frames.
- **Harvey.** `netifclose` (`port/netif.c:398-425`) runs
  `if(--(f->inuse) == 0)` only at the last cclose. The reader keeps the
  conversation and its type.
- **Fix.** `hold_op_open` → `devether::ref_open` (`netif::conv_ref`);
  `release_op_open` → `devether::close` (netifclose).
- **Pin.** `devether_tests::a_close_under_an_inflight_read_keeps_the_conversation`:
  the reader blocks on an ARP conversation; inside the park the sibling
  closes every fd, clones an IPv4 conversation, and delivers one ARP and one
  IPv4 frame. Asserts: the new clone gets another slot, `inuse == 1` (the
  op's), the reader returns the ARP frame, the new owner keeps the IPv4
  frame, and `op_done` is the last close (`Pop::Closed`). Before:
  `a clone never gets the slot an in-flight reader holds: left 0, right 0`.

### devpipe `#|`

- **Bug.** Closing the only fd naming end 0 under a read on end 0 drops
  `qref[0]` to 0, so pipeclose hangs up the peer queue and closes the
  reader's own queue: the peer's writes fail with "write on closed pipe".
  If both ends close, `qreopen` clears the queues under the reader. There is
  no cross-talk (one `Arc` per pipe).
- **Harvey.** `pipeclose` (`port/devpipe.c:247-283`) runs at the last
  cclose, so the reader keeps its end open and goes on reading.
- **Fix.** `hold_op_open` → `devpipe::ref_open_end`; `release_op_open` →
  `devpipe::close`.
- **Pin.** `close_inflight_tests::pipe_close_under_an_inflight_read_keeps_the_end_open`:
  after the sibling's close the peer writes `hi`, and the op reads it; after
  `op_done` the peer's write fails (the release was the end's last close).
  Before: `the peer writes to a held end: left Err("devpipe: write on closed pipe"), right Ok(2)`.
- Not pinned: the blocked-read form (devpipe's hooks are set once per
  process, and the kproc tests own the fallback). The pin's op-then-close
  order is the same window.

### devssl `#D`

- **Bug.** The last `refc` drop frees the slot (the next clone takes the
  same id), hangs up the conv and closes both io chans under an in-flight
  op. The last close also claims both direction cells. A reader parked
  mid-record holds the in-direction, so the closer parked behind it.
- **Harvey.** `sslclose` (`port/devssl.c:364-399`) runs `--s->ref` only at
  the last cclose.
- **Fix.** `hold_op_open` → `devssl::ref_open`; `release_op_open` →
  `devssl::close`. The release runs after the op has dropped its own
  direction claim, so the last close's claims are uncontended, which is what
  the code's comment already assumed.
- **Pin.** `devssl_tests::a_close_under_an_inflight_write_keeps_the_conversation`
  (clear mode over a real pipe): after a sibling closes every fd, a new
  clone gets another id, the op's write reaches the conv's own wire, and
  after `op_done` the slot is free again. Before:
  `a clone never gets the slot an in-flight op holds: left 0, right 0`.

### devdraw `#i`

- **Bug.** The last client ref frees the client's images, screens and names
  under an in-flight op, so the op fails `devdraw: unknown client`. For a
  blocked `refresh` read, the client vanishes under it.
- **Harvey.** `drawclose` (`port/devdraw.c:1109-1150`) runs
  `decref(&cl->r)==0` at the last cclose.
- **Fix.** `hold_op_open` → `devdraw::ref_open`, which already queues the
  bump (DRAW is a sleeping QLock, and the fd-group lock is a spin lock).
  Every DRAW acquire applies the queue first, so the hold lands before the
  op's own work and before any close. `release_op_open` → `devdraw::close`
  (a `with`, outside the fd-group lock). The queue moved onto
  `fdgrp::RefQueue`, which drains in place and keeps its capacity. The old
  `mem::take` dropped the buffer on every drain, so every draw op would have
  allocated under the fd-group lock.
- **Pin.** `close_inflight_tests::draw_close_under_an_inflight_op_keeps_the_client`:
  the op reads `new` (144 bytes) after the sibling's close; after `op_done`
  the client is gone. Before:
  `the client outlives the close: left Err("devdraw: unknown client"), right Ok(144)`.

### devgpu `#G`

- **Bug.** The last context close runs `teardown_context` (detach and unref
  every resource, `CTX_DESTROY`, release the blob rings) under an in-flight
  op. The op then fails `devgpu: no such context`, or a submit races the
  destroy.
- **Fix.** `hold_op_open` → `devgpu::ref_open`; `release_op_open` →
  `devgpu::close`. `ref_open` now **queues** into `fdgrp::RefQueue`, applied
  in `live_device` before every op. LIVE_GPU is a spin lock held across
  virtio round trips (submit, fence poll). An op hold that spun on it under
  the fd-group lock would stall every fd op of the whole fd group behind a
  GPU command.
- **Pin.** `close_inflight_tests::gpu_close_under_an_inflight_op_keeps_the_context`
  (the `MockGpu` 2D backend, now published once per test process for this pin
  and the namec `#G` pin): the op reads `clone` after the sibling's close;
  after `op_done` it is `no such context`. Before: `the context outlives the
  close` (the read was `Err`).

### devvm `#V`

- **Bug.** The last node close destroys the backend VM under an in-flight op
  on another fd copy.
- **Fix.** The same hold and release. `ref_open` queues for the reason
  devgpu's does, but a stronger one: LIVE_VM is held across
  `run_vcpu_until_exit`, which runs the guest.
- **Pin.** `close_inflight_tests::vm_close_under_an_inflight_op_keeps_the_vm`
  (MockHypervisor): clone, read the id, open `ctl`, close the clone; then
  the sibling closes the ctl fd under the op. The op's ctl read works, and
  after `op_done` it is `devvm: no such VM`. Before: `the VM outlives the
  close` (the read was `Err`).
- The existing integration pin `port/tests/audit_t2c_devvm.rs`
  (`duping_open_vm_directory_does_not_leak_vm_on_close`) calls
  `devvm::ref_open` directly. The queued bump is applied at its next
  `devvm::walk`, so it still passes.

### devvirtioport `#P`

- **Bug.** The last guest close sends `PORT_OPEN(0)` to the host under an
  in-flight read or write. The host then sees the port closed while the
  guest is still using it.
- **Fix.** The same hold and release, with the bump queued (LIVE_PORTS is
  held across transport queue work).
- **Pin.** `close_inflight_tests::vport_close_under_an_inflight_op_keeps_the_guest_open`
  (MockVirtioPortBackend, one announced port): `ctl` shows `guest_open=1`
  after the sibling's close and `guest_open=0` after `op_done`. Before:
  `the port stays open under the op` failed (`guest_open=0`).

### devip listen (stage 2b)

- **Bug.** `listen_open` checked `Announced` and waited without a reference
  on the announcer. A sibling's close of the announcer's ctl fd ran
  closeconv under the listen, and the next clone took the slot. The listen
  then woke into "listen hungup", or, if the slot was re-announced, took the
  new owner's call.
- **Harvey.** `ipopen`'s Qlisten arm (`ip/devip.c:461-499`) does
  `cv->inuse++` before the wait and `closeconv(cv)` on success and on error.
- **Fix.** The state check and `inuse += 1` happen under one TABLES hold.
  Announced implies `inuse >= 1`, so this cannot revive a reset conv. The
  wait moved into `listen_wait`, and `conv::conv_close` runs on every exit
  after it.
- **Pre-existing bug found here.** The re-pop after arming
  (`tcp_listen_pop`, added in b9da6f6c) ran for every proto. A **udp** listen
  that had to park read the tcp table's slot of the same number. That slot
  is not Announced, so the listen failed "listen hungup" at once. No udp
  listen in r9 could block until this fix. Existing pins never parked: the
  spawn pin queues the call before the listen. It is now gated on
  `p == Proto::Tcp`.
- **Pins** (`devip_tests`):
  - `udp_listen_parks_until_a_call_arrives`: the listen parks, a datagram
    from a new quad arrives in the park, and the listen returns the spawned
    conv. Before the gating fix: `"listen hungup"`.
  - `udp_listen_holds_the_announcer_across_a_sibling_close`: inside the
    listen's park the sibling closes the announcer's only fd and clones udp;
    then the call arrives. Asserts: the new clone gets another slot,
    `inuse == 1` (the listen's), the listen returns the call on port 7, and
    the listen's release is the last close (Idle). Before the hold:
    `a clone never gets the announcer a listen holds: left 0, right 0`.

## Lock analysis (what runs under the fd-group spin lock)

`hold_op_open` runs inside `FdGroup::op_ref`, under the fd-group `Lock`
(an unranked MCS spin lock, with syscalls IRQ-masked). Every arm must be
short and must never sleep. `release_op_open` runs after the lock (the
arch `fd_op_done`), so it may sleep, allocate and take any device lock, as
`close_chan` does.

| Device | Hold under fd-group | Locks taken | Allocates | Same as `Chan::dup` today? |
| --- | --- | --- | --- | --- |
| devip | `conv_ref` | TABLES (spin) | no | yes (stage 1) |
| devether | `netif::conv_ref` | NETIF (spin) | no | yes |
| devpipe | `ref_open_end` | the pipe's `Lock<Pipe>` (leaf spin) | no | yes |
| devssl | `ref_open` | DSSTATE then the conv's `shared` (spin, brief) | no | yes |
| devdraw | `ref_open`: queue push (MOUSEX: `IrqSpinLock` dup) | drawrefs (leaf spin); MOUSEX | only when the queue grows past its peak | yes (DRAW-SLEEPLOCK's deferral) |
| devgpu | `ref_open`: queue push | gpurefs (leaf spin) | only on growth | **changed**: it took LIVE_GPU before |
| devvm | `ref_open`: queue push | vmrefs (leaf spin) | only on growth | **changed**: it took LIVE_VM before |
| devvirtioport | `ref_open`: queue push | vportrefs (leaf spin) | only on growth | **changed**: it took LIVE_PORTS before |

- **No new nesting for the first five.** `sys_dup` and the RFFDG copy
  (`ref_clone`, `copy_of` → `Chan::dup`) already take each of these under
  the fd-group lock. What is new is how often: every op, not only a dup.
- **gpu, vm, vport: the nesting is removed, not added.** Those device locks
  are spin locks held across backend work (virtio round trips, a vcpu run),
  so the per-op hold must not wait on them. `ref_open` now pushes the path
  onto `fdgrp::RefQueue`, and `live_device` applies the queue before every
  op, close included. This also fixes `Chan::dup` (an rfork with an open
  `#V` fd no longer spins on LIVE_VM under the group lock).
- **Order.** fd-group → {TABLES, NETIF, a pipe, DSSTATE → conv shared,
  MOUSEX, drawrefs, gpurefs, vmrefs, vportrefs}. Device lock → its own refs
  queue: DRAW → drawrefs, LIVE_GPU → gpurefs, LIVE_VM → vmrefs,
  LIVE_PORTS → vportrefs. No path takes the fd-group lock or a device lock
  while it holds a refs queue (`apply` runs `ref_open` on the device, a map
  lookup and a counter).
- **Why the queue is correct.** A hold or dup is pushed under the fd-group
  lock while its slot still holds a counted open. A close of that slot needs
  the same lock to `take` it, so every push is in the queue before any close
  that could reach zero. Every device acquire, including the close's,
  applies the queue first. So a bump always lands before the close it
  protects against, and before the op's own work.
- **Allocation.** `RefQueue::apply` drains in place, so steady-state pushes
  reuse the capacity. A push allocates only when more holds and dups are
  pending between two acquires than ever before. Allocating under the
  fd-group lock is legal (it is unranked and sits below HeapAlloc), and
  DRAW-SLEEPLOCK already accepted it.
- **The release runs where Harvey's last cclose runs.** A device's last
  close can now run inside the reader's or writer's own `fd_op_done`: devssl
  closes its io chans there, devgpu destroys the context, devvm destroys the
  VM, devvirtioport sends `PORT_OPEN(0)`, and devdraw takes the DRAW QLock.
  All of these run with no fd-group lock held, the same context as
  `close_chan`.

## Verification (Darwin arm64 host)

- `cargo test -p port --lib` for each pin: each failed before its fix (the
  messages above) and passes after it.
- `cargo xtask test`: exit 0, 180 `test result: ok` suites (port lib: 634 passed, 2 ignored).
- `cargo xtask clippy`: exit 0.
- `cargo xtask clippy --arch aarch64 --config virtshell`: exit 0.
- `cargo xtask clippy --arch aarch64 --config virtdesktop`: exit 0.
- `cargo xtask clippy --arch x86-64 --config q35cpu`: exit 0.
- An order-dependent test failure, fixed in 139183da (test code only):
  `devdraw::sleeplock_tests::print_and_dup_under_a_held_draw_defer_to_the_release`
  failed with "the deferred text was presented" whenever a pin that opens
  `#i/new` ran before it, because that open claims the console for the
  rest of the process. On the base commit it already failed under
  `cargo test -p port --lib draw`, where namec's draw pin runs first. The
  new draw pin sorts earlier and made it fail in the full run. The pin now
  unclaims the console itself. The three pins that use the global DRAW
  device serialize on `devdraw::GLOBAL_DRAW_TESTS` (cfg(test)).

None of the four clippy runs warns on a changed file.

QEMU and boot gates were not run, per the brief.

## Live gates for the owner

- **Boot**: aarch64 virtshell and virtdesktop, x86-64 q35cpu. All three boot
  to a shell, and devdraw's `boot_check` line `devdraw: #i client ... flush
  ok` still prints.
- **Desktop (virtdesktop, HVF `-smp 4`)**: rio, acme and fbcons. Every draw
  write now queues and applies one client bump, so check that interactive
  latency is unchanged. Run the H8/H6 composite gates.
- **Network**: the ipconfig DHCP case (stage 1's), a tcp listener (`aux/listen`
  or `cpu` server) accepting several connections, and a **udp listener that
  blocks**, which could not work before this change (for example
  `aux/listen1 udp!*!7` with `echo` from the host).
- **Ether**: `snoopy` or a raw `#l/ether0` reader killed by its process
  group while blocked; the next `clone` must get a fresh conversation.
- **ssl**: `cpu -R` (pushssl over tcp) through a full session and its exit.
- **gpu/vm/vport** (configs that bind them): the `#G` boot check, a `#V`
  guest run with an rfork'd monitor, and the `dev_vport` cc gate
  (`cc_boot_check`).
- **Exit storms**: a libthread program whose proc blocks reading a pipe
  while another proc exits the group. The reader must stay blocked until
  its own note, and the pipe's peer must not see EOF early.

## Risks

- **Pairing.** Every `fd_op_ref` must reach `fd_op_done`, as in stage 1
  (all arch call sites were checked then; none were added). A leaked hold
  now pins a pipe end, an ssl slot, a draw client, a GPU context, a VM or a
  guest port open, not only a devip conv. It leaks; it never cross-talks.
- **Ops that never return** (a reader ignoring notes) keep the resource
  forever instead of losing it, which is Plan 9's behaviour.
- **Cost.** Each op on a counted fd takes two short device critical
  sections (the hold and the release). For draw, gpu, vm and vport it is one
  queue push and one apply. The release of a non-last reference is a
  decrement under the device lock. For DRAW that is one more `with`
  acquire per op.
- **Queued bumps for gpu, vm, vport.** These moved from synchronous to
  applied-at-next-acquire. Any code that reads the counts without
  `live_device` (`blob_segment`, `cc_port`, `live_bound*`) reads only state
  the counts do not gate.
