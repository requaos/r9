# DEVIP-CLOSE-INFLIGHT: closing a devip conv under an in-flight read

Status: **proposal, NOT approved.** The kernel change is on branch
`proposal/devip-close-inflight`, and the same change is in
`DEVIP-CLOSE-INFLIGHT-kernel.diff`. It touches `port/src` and the two arch
`proc.rs` files, so it needs owner approval before it is merged.

This is the follow-up that `UDP-CONNECT-findings.md` left open ("devip close
with in-flight read (Harvey waits)"). UDP-CONNECT (65bce0b9) made a blocked
udp read honour a pending note. That removed the trigger in practice, but
the slot reuse underneath is still there.

## Problem

A thread blocks reading `udp/N/data`. A sibling thread that shares the fd
table closes every fd: std's exit `release()`, or any `close` of the data
fd and the ctl fd. The conv is reset while the read is still in flight, and
the next `clone` gets the same slot. The old reader is now a zombie reader
of the new owner's conversation: it takes the new owner's datagrams.

The r9 path, file:line on a49712f9:

1. `sys_pread` takes an op reference: `proc.fd_op_ref(fd)`
   (`x86_64/src/syscall.rs:452`, `aarch64/src/syscall.rs:405`) →
   `FdGroup::op_ref` (`port/src/fdgrp.rs:143-150`) → `Chan::op_clone`
   (`port/src/dat.rs:396-419`). The clone deliberately does **not** count as
   a device open. Its own doc says "devip's conv inuse must NOT move".
2. The sibling's `sys_close` takes the slot (`fd_take`) and calls
   `namec::close_chan` (`x86_64/src/syscall.rs:1625-1640`,
   `aarch64/src/syscall.rs:1670`). The `DEV_IP` arm
   (`port/src/namec.rs:1267-1274`) calls `devip::close`
   (`port/src/devip.rs:948-956`), which calls `conv::conv_close`
   (`port/src/devip/conv.rs:593`).
3. `conv_close` decrements `inuse` (`conv.rs:611-618`). The fd table held
   the only counted references (clone ctl plus data open), so `inuse`
   reaches 0. It removes the socket, wakes the waiters and runs
   `close_reset` (`conv.rs:343-348`).
4. The reader wakes. It finds an Idle slot with no socket and blocks again
   on slot N.
5. The next clone: `first_free` (`conv.rs:436-446`) hands out slot N
   because `inuse == 0`. The zombie reader and the new owner now share it.

**Root cause:** r9 has no per-chan reference count. Each device counts its
opens itself, through `Chan::dup` → `ref_open`. The op reference an fd
syscall holds while it runs outside the fd-group lock is not counted, so
`close_chan` runs the device close as soon as the last fd slot lets go,
even with an op in flight.

The new host pin reproduces it before the fix:

```
devip_tests::udp_close_under_an_inflight_read_keeps_the_slot
  assertion `left != right` failed: inflight: a clone never gets a slot an in-flight reader holds
  left: 0
 right: 0
devip_tests::udp_inflight_reader_still_reads_its_conv_after_a_sibling_close
  assertion `left == right` failed: inflight: the datagram reaches the in-flight reader
  left: Err("interrupted")
 right: Ok(57)
```

## Harvey semantics (the target)

All paths are under `/Users/neilskinner/code/harvey/sys/src/9`.

- **A syscall holds its own chan reference.** `fdtochan(fd, mode, chkmnt,
  iref)` increfs under the fgrp lock when `iref` is set
  (`port/sysfile.c:120-134`). `read` calls it with `iref = 1`
  (`port/sysfile.c:637`) and drops the reference with `cclose(c)` after the
  device read returns (`port/sysfile.c:691`), or on error
  (`port/sysfile.c:640`).
- **close only drops the fd's reference.** `sysclose` → `fdclose`
  (`port/sysfile.c:285-311`, `314-320`) empties the slot and calls
  `cclose`. Exit's `closefgrp` does the same for each fd
  (`port/pgrp.c:207-227`).
- **The device close runs only at the last reference.** In `cclose`
  (`port/chan.c:490-502`), `if(decref(c)) return;`, then
  `devtab[c->type]->close(c)`.
- **closeconv runs at the last open of the conv.** `ipclose`
  (`ip/devip.c:586-612`) calls `closeconv` for Qdata/Qctl/Qerr when COPEN.
  `closeconv` (`ip/devip.c:553-584`) does `if(--cv->inuse > 0) return;`
  and only then sweeps and resets the conv (`cv->p->close(cv)`,
  `state = Idle`). `Fsprotoclone` reuses a slot only when
  `c->inuse == 0` (`ip/devip.c:1315`).
- **What the blocked reader sees.** Nothing changes for it while it holds
  its reference. The sibling's close only decrefs the chan. The conv keeps
  `inuse >= 1`, the socket stays and `rq` stays open, so the reader goes on
  sleeping in `qread`. It returns in one of three ways:
  - data for its own conv arrives, and the read returns it;
  - a note arrives: the interruptible `sleep` raises `Eintr`
    (`port/proc.c:871-877`), and on an exiting proc with `closingfgrp` set
    it calls `forceclosefgrp` first;
  - the conv is hung up (`qhangup`, `port/qio.c:1418-1431`, from advise or
    a ctl `hangup`), and the read errors.

  Its own `cclose` is then the last reference, and `closeconv` →
  `udpclose` (`ip/udp.c:158-177`) → `qclose` (`port/qio.c:1386-1411`)
  runs then. `qclose`'s "readers wake and read EOF" arm (`qwait` returning
  0, `port/qio.c:849-862`; `qread` returning 0, `port/qio.c:1083-1089`) is
  only seen by a reader that does not hold the conv. Through the syscall
  layer that cannot happen.
- Listen follows the same rule: the listen open bumps `cv->inuse` for as
  long as it waits (`ip/devip.c:466-471`), and drops it with `closeconv` on
  error.

**Plan 9 result to match:** a close by a sibling thread is invisible to an
in-flight read. The conv and its slot outlive the close until the read
returns, so a new clone cannot get the slot. The reader is not woken by the
close. It returns with its own conv's data, `Eintr` on a note, or the
hangup error. Its release is the last close, and that runs closeconv.

## Generic or devip-specific?

**It is generic: a chan-lifetime gap in the fd op reference.** The fix is
needed per device, and so far only devip has it. `op_clone` never counts as
an open, so every device whose `close_chan` arm acts on a per-open count
runs its close under an in-flight op:

| Device | close_chan arm | Effect of a sibling close under an in-flight op | Severity |
| --- | --- | --- | --- |
| devip `#I` | `conv_close` (closeconv) | slot reset and **reused**: a zombie reader takes the new owner's data | high, **fixed here** |
| devether `#l` | `netif::conv_close` | the ether conversation is reset and its slot reusable under a blocked reader; the same shape as devip | high, stage 2 |
| devpipe `#\|` | `qref--`; at 0 hangs up the peer and closes its own queue | the in-flight reader is not woken, the peer's writes fail, and if both ends close the queue is reopened under it. In Plan 9 the reader would keep the end alive and keep reading. There is no slot reuse (one `Arc` per pipe), so there is no crosstalk. | medium, stage 2 |
| devssl `#D` | `refc--`; at 0 frees the slot | the slot is freed under an op that still holds the conv `Arc`. A new conv can take the slot id, but the old op keeps its own `Arc`. | medium, stage 2 |
| devdraw, devgpu, devvm, devvirtioport | per-client, per-context or per-port open counts | the last close frees images, destroys the context or VM, or sends PORT_OPEN(0) under an in-flight op | medium, stage 2 |
| devmnt `#M` | `clunk_if_last` on the fid `Arc` | **already Harvey-correct**: `op_clone` shares the fid `Arc`, and `drop_op_ref` Tclunks at the last holder | n/a |
| ORCLOSE (`#s`, `#e`) | `remove_if_last_rclose` | **already correct**: the token `Arc` is shared, and the last holder removes | n/a |
| cons `#c`, root, env, proc, ... | no close arm | unaffected | n/a |

## Fix: stage 1, on the branch

This is the smallest correct first stage. The fd op reference holds a
devip conv reference for the length of the op, as `fdtochan`'s incref
does. The op's release is a close, so the last one runs closeconv.

- `port/src/dat.rs`
  - `Chan::hold_op_open(&self)`: for an open `DEV_IP` chan,
    `devip::ref_open` (the same `conv_ref` bump `dup` uses; ctl, data and
    err only).
  - `Chan::release_op_open(self)`: for an open `DEV_IP` chan,
    `devip::close` (conv_close). The last reference runs closeconv.
  - `drop_op_ref` now takes `&self`, so the fid and ORCLOSE checks can run
    under the lock while the chan lives on for the release.
- `port/src/fdgrp.rs`
  - `op_ref` calls `hold_op_open` under the group lock. The slot still
    holds its chan, so `inuse >= 1` and the bump cannot race a close that
    reaches 0 (`sys_close`'s `take` is under the same lock).
  - New `op_finish(fd, c) -> Chan`: the old `op_done` body (offset
    write-back and `drop_op_ref`), which returns the chan.
  - `op_done` = `op_finish` + `release_op_open`, for callers whose table
    is not behind a kernel lock (the host tests).
- `x86_64/src/proc.rs`, `aarch64/src/proc.rs`: `fd_op_done` runs
  `op_finish` under the fd-group lock and `release_op_open` **after** it is
  dropped. conv_close takes TABLES and STACK and calls the wake hook, and
  the fd-group lock is a leaf (the `close_chan` rule). The op chan itself
  is now dropped outside the lock too.

Lock order: `op_ref` → `conv_ref` nests fd-group → TABLES. `sys_dup` and
the RFFDG copy already do this (`ref_clone` and `copy_of` → `Chan::dup` →
`devip::ref_open` under the group lock), so no new nesting is added.

With the fix, the ipconfig case runs like this. The exit's closes drop
`inuse` from 3 to 1. The reader keeps slot 0 and goes on reading its own
`*!68` conv. udpecho's clone gets slot 1. The kill note ends the read
(UDP-CONNECT). `fd_op_done` drops the last reference, and closeconv resets
slot 0.

## Tests

The new pins are in `port/src/devip_tests.rs`, next to the UDP-CONNECT pin.
They model ipconfig's DHCP fd shape in one `FdGroup`: the clone's ctl fd
plus an opened data fd, `announce *!68` and `headers`, `inuse == 2`.

- `udp_close_under_an_inflight_read_keeps_the_slot`: the read takes
  `op_ref` and blocks. Inside the park, a sibling drains and
  close-dispatches every fd (closefgrp), then clones udp again.
  - Asserts: the new clone's id is not the reader's slot; `inuse` after the
    closes is 1 (the op's reference); the reader stays parked until its
    note and returns `Err("interrupted")`; the conv still has `lport` 68.
  - After `op_done`: `inuse == 0`, the state is Idle and the slot is reset.
  - Before the fix it fails with clone id 0 == reader slot 0.
- `udp_inflight_reader_still_reads_its_conv_after_a_sibling_close`: the
  same close happens inside the park, then a datagram arrives at `:68`.
  - Asserts: the in-flight reader returns it (`52 + 5` bytes, payload
    `offer`); `op_done` is the last close (`inuse == 0`).
  - Before the fix the socket is gone, the datagram is lost, and the read
    ends `Err("interrupted")` through the fallback note.
- Test support: `NOTE_ON_NEXT_BLOCK` posts the note at the next park, so a
  regressed read that parks again ends instead of spinning. It is reset per
  pin.

## Verification (Darwin arm64 host)

- `cargo test -p port --lib inflight`: both pins fail before the fix (output
  above) and pass after it.
- `cargo xtask test`: exit 0, 180 `test result: ok` suites.
- `cargo xtask clippy`: exit 0.
- `cargo xtask clippy --arch aarch64 --config virtshell`: exit 0.
- `cargo xtask clippy --arch x86-64 --config q35cpu`: exit 0.
- None of the three clippy runs warns on a changed file or line. The
  existing warnings are elsewhere, for example `aarch64/src/proc.rs:1045`,
  `:1874`, `:3063` and `:4337`.

QEMU and boot gates were not run, per the brief.

## Risks

- **Cost.** Every pread, pwrite, fstat, fwstat, seek and segattach on an
  open devip ctl, data or err fd now takes the TABLES lock twice more (one
  bump, one decrement). Both are short critical sections, already on the
  read path's lock.
- **The last close can move into the reader's syscall.** closeconv (socket
  removal, tcp FIN and linger, waking other waiters) can now run inside
  `fd_op_done` of the read or write that was in flight, not inside
  `close`. That is Harvey's order (`read`'s `cclose`, `sysfile.c:691`). It
  runs with no fd-group lock held.
- **Slots held longer.** A reader that never returns (it ignores notes and
  gets no data) now keeps its slot forever instead of losing it. That
  matches Plan 9, and a leaked slot is better than crosstalk. UDP-CONNECT's
  note probe makes it rare.
- **Pairing.** Every `fd_op_ref` must reach `fd_op_done`. All 16 x86_64 and
  17 aarch64 call sites were checked. Each early return goes through
  `fd_op_done`, and `op_ref` is used only by the arch `fd_op_ref`. If a
  future caller dropped an op chan without `fd_op_done`, it would leak an
  `inuse` and the slot would never be reused, but nothing would cross-talk.
- **`conv_ref` only bumps a live conv (`inuse > 0`).** An open chan in a
  slot always has `inuse >= 1`, so the hold and the release stay
  symmetric. If that invariant were already broken, the release would
  decrement once without a matching bump. This is the same exposure
  `Chan::dup` has today.
- The devmnt and ORCLOSE checks (`drop_op_ref`) still run under the
  fd-group lock, as before. Only the chan's drop moved out of it.

## Staged plan for the rest

- **Stage 2, per device, the same mechanism.** Extend `hold_op_open` and
  `release_op_open` to each device that `Chan::dup` counts: devether (the
  same slot-reuse class, highest priority), devpipe, devssl, devdraw,
  devgpu, devvm and devvirtioport. Each needs its own pin. devpipe also
  needs a check that a reader holding a ref keeps the end open (Harvey
  `pipeclose`, `port/devpipe.c:247-283`).
- **Stage 2b, devip listen.** `listen_open` (`port/src/devip.rs:759`) does
  not hold the announcer as Harvey does (`ip/devip.c:466-471`). A sibling's
  close of the announcer's ctl under a blocked listen resets the conv; the
  listen then sees "listen hungup", or, if the slot is re-cloned and
  re-announced, it can pop the new owner's incall. Fix: `conv_ref` at
  entry, and `conv_close` on every exit from the listen.
- **Stage 3, optional.** Replace the per-device `dup`/`hold` arms with one
  counted open token on `Chan` (an `Arc` shared by `dup` and `op_clone`,
  whose last drop dispatches the device close). That is the shape of
  Harvey's `Chan.ref`. It is a larger refactor of `Chan`'s lifetime, and
  only worth doing once stage 2 shows the per-device arms are uniform.
