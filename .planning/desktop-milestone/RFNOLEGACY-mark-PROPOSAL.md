# Proposal: mark legacy 9P mounts `untrusted_wire` so RFNOLEGACY trips

Status: owner-gated. This touches the kernel (`port/src`, `x86_64/src`,
`aarch64/src`). The diff is `RFNOLEGACY-mark-kernel.diff`, beside this
file. It has not been committed. It was verified applied, then reverted
(see "Verification").

## The gap

- RFNOLEGACY (D-10) refuses walk, open, bind and mount of a chan whose
  `untrusted_wire` is set (`port/src/namec.rs:79-87`,
  `port/src/dat.rs:128-132`). It also refuses the rfork itself while an fd
  holds such a chan (`port/src/fdgrp.rs:63-67`).
- Nothing in the kernel ever sets that bit. Its only writer,
  `legacy_9p::mark_untrusted` (`port/src/legacy_9p.rs:340`), is called by
  one test alone (`port/tests/legacy_9p_test.rs:160`).
- `sys_mount` copies the bit from the fd's chan to the mount root
  (`x86_64/src/syscall.rs:944-977`, `aarch64/src/syscall.rs:940-974`). The
  bit is never set, so the copy is always `false`.
- devmnt's walk, clone and open legs build each new chan with
  `Chan::new` and drop the bit (`port/src/devmnt.rs` `walk_with_deadline`,
  `clone_chan`, `open`). A marked mount root would therefore unmark itself
  one walk down. A chan opened from it would also escape the fdgrp
  inheritance check.

The result is that RFNOLEGACY containment never trips today.

## Which mounts are legacy

`sys_mount` accepts two kinds of fd: a `#|` pipe (DEV_PIPE) or a `#D`
ssl data chan (DEV_SSL). It refuses everything else as "not a 9P
connection".

- **DEV_SSL is the legacy wire.** It is rc4_256/sha1 devssl, keyed by a
  p9any/p9sk1 exchange outside the domain. This is the Harvey `cpu -R`
  /mnt/term path (19-08's comment at `x86_64/src/syscall.rs:950-952`) and
  Harvey's `import -E ssl`. Under the 2026-12-16 mesh-only decision it is
  exactly what RFNOLEGACY exists to exclude.
- **DEV_PIPE is not marked.** The pipe is the transport of every local
  server: factotum's `/srv/factotum`, ramfs, rio, srv -e and the userland
  exportfs. It is also cpusrv's sealed bridge (`#|/data1` on /mnt/term,
  pumped from 9P2000.aead, `docs/cpusrv-r9cpu-daemon-design.md:20`,
  `:43-47`). Marking pipes would cut factotum and cpusrv, both RFNOLEGACY
  processes, off from their own mounts.
- Anything already marked stays marked. That covers a pipe, or any chan,
  that inherits the bit from the legacy gateway once the gateway marks its
  chans.

## The change

1. `port/src/legacy_9p.rs`: add `legacy_mount_fd(&Chan) -> bool`. It
   returns true when the chan is already `untrusted_wire` or is DEV_SSL.
   This is the one predicate both architectures' `sys_mount` call.
2. `x86_64/src/syscall.rs` and `aarch64/src/syscall.rs`: `sys_mount`
   computes `legacy_wire` with that predicate. The existing refusal
   (`mount: permission denied: RFNOLEGACY`) and the mount-root mark then
   take effect.
3. `port/src/devmnt.rs`: `walk_with_deadline`, `clone_chan` and `open`
   carry the bit from the chan they derive from. Everything reached
   through a legacy mount is then legacy, as the `dat.rs` comment already
   promises ("threaded through every dup and clone").
4. Pins:
   - `port/tests/legacy_9p_test.rs`: DEV_SSL is legacy, DEV_PIPE is not,
     and a marked chan of any device is.
   - `port/tests/devmnt_test.rs`: the mark survives walk, clone and open
     through a fake server's mount.

## What it does not cover

- A userland process that pumps a cleartext network conversation into a
  `#|` pipe and mounts that. The kernel cannot see past the pipe. Under
  mesh-only that is policy: no staged tool does it. The userland exportfs
  has no network role, and import is deferred to a mesh design
  (`exportfs-mesh-notes.md`).
- The legacy gateway's own chans still need its attach and walk to call
  `mark_untrusted`, as its module doc says. That wiring belongs to the
  gateway's call site in `port/src/mesh.rs` once delegation is live. It is
  not part of this diff.

## Verification (partial, handed off)

With the diff applied: `cargo test -p port --test legacy_9p_test --test
devmnt_test` passed (29 + 6, the two new pins among them). The full
`cargo xtask test` run (clippy legs) was stopped unfinished when this
proposal moved to a dedicated agent; it is that agent's to complete.
The kernel files are reverted on this branch.
