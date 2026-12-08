# Deferred items — Phase 13 (plan 13-01)

Out-of-scope discoveries made during plan 13-01, not fixed by it.  The owner's
word on the first four, at the plan's landing (2026-12-07): "We do want to
address these at some point, perhaps after factotum lands."  And on the
fourth's fix, in the same breath: "excellent, I like that plan to fix errors,
let's do that after factotum lands."  Each was read in
the code, not inferred; the lines are `main`'s at `2a9d4eb`, and beside each
stands what the donor does, read in Harvey's C at `c697666`.

- **A directory something was bound onto lists its head alone; lookups do fall
  through.**  Observed on aarch64: after `bind -a '#S' /dev`, `ls -l /dev`
  lists `#c`'s twelve files and no disk, while `/dev/sdF0`, `/dev/sdF0/ctl`
  and `/dev/sdctl` all answer from `#S`.  Mechanism: `port/src/namec.rs` walks
  a component through the pgrp's union chain (`walk_one_union`, and the
  walker's loop over `chain_snapshot`), but nothing reads a union — a
  directory read goes to the head's device alone (the `sys_pread` dispatch,
  each arch's `syscall.rs`).  The donor
  reads one in the kernel: `sysread`'s directory leg sends a chan that has a
  union head to `unionread` (`9/port/sysfile.c:323`), which opens each member
  in turn, reads it to its end and moves to the next, keeping the member and
  its index on the chan; a rewind at offset 0 starts over, and `mountfix`
  rewrites the entries that are bind or mount points with what is mounted
  there (`9/port/sysfile.c:537`).  A fix is that leg: the
  member index and the member's chan on r9's Chan, the members from the chain
  snapshot, each opened OREAD and read to 0 — with a host test over two mock
  devices and a gate leg that lists a bound directory.  Until then a gate
  asks for members by name and lists the device by its own name.
  Owner: the owner, after factotum lands.  status: acknowledged
- **errstr(2)'s write half is missing, so `werrstr()` sets nothing.**  Observed:
  `dd` after a short write printed `write: namec: does not exist` — the error
  init met at its boot-time `#c/sysname` walk, inherited through the forks — though
  `cmd/dd.c` calls `werrstr("")` just before that write.  Mechanism: errstr(2)
  "swaps the contents of that buffer with the contents of the array" holding
  the process's error string (errstr(2)); r9's `ERRSTR(41)` copies OUT alone
  (`x86_64/src/syscall.rs:1891` `sys_errstr`, `aarch64/src/syscall.rs:2207` the
  same shape) and never stores the buffer's bytes into `proc.errstr`.  The donor's
  `generrstr` (`9/port/sysproc.c:644-661`) saves the buffer, copies the
  process's string out and stores the saved bytes back.  So every userland
  `werrstr()` is a no-op on the kernel's string, and `%r` after it prints
  whatever the process — or the parent it was forked from — last met; the r9
  std overlay uses the read half alone, so Rust programs never noticed.  A fix
  is the swap on both arches: take the buffer's bytes as the new string (to
  its NUL, at most ERRMAX), pinned by a unit test on each arch and a gate leg
  that sets an error and reads it back.
  Owner: the owner, after factotum lands.  status: acknowledged
- **`#c` has no `sysname`.**  Observed: `init: can't open #c/sysname: namec:
  does not exist` on every boot of either arch's gate; init goes on with an
  empty name.  Mechanism: `port/src/devcons.rs:132-143`'s table serves twelve files
  (`cons`, `null`, `user`, `hostowner`, `time`, `consctl`, `pid`, `random`,
  `urandom`, `sysstat`, `bintime`, `swap`) and no `sysname`; the word stands
  nowhere in `port/`, `x86_64/` or `aarch64/`.  The donor's `#c/sysname`
  (`9/port/devcons.c:623`, mode 0664) reads the kernel's `sysname` — 0 bytes
  while it is unset — and a write stores it, a trailing newline dropped
  (`:932-935`, `:1113-1122`); `init` reads it into `systemname` for its
  password prompt (`cmd/init.c:61`, `:87`).  A fix is a thirteenth entry in
  the table with those two arms.
  Owner: the owner, after factotum lands.  status: acknowledged
- **namec turns every walk refusal into "does not exist".**  Observed: a
  program opening a deleted partition got `namec: does not exist` where the
  donor's kernel says `file does not exist`.  Mechanism: the walk loop asks
  the device for a component (`dev_walk`) and throws the device's answer away
  — `Err(_) => return Err("namec: does not exist")` in the plain case
  (`port/src/namec.rs:322`), and in the union loop an `Err` from one member
  only means "try the next", all of them failing into the same fixed words
  (`:301`, `:307`); `walk_one_union` ends the same way (`:401-425`).  The words
  lost are each device's own: `devcons: name not found` (and devenv's,
  devpipe's, devsrv's, devcap's and devssl's), `devproc: not a numeric process
  name`, `devproc: unknown per-process name`, `devsd: file does not exist`,
  and a mount's `devmnt: name not found` or `devmnt: server error`.  Two
  things go with them.  A caller cannot tell "no such entry" from any other
  refusal by the words (namec itself catches a walk through a non-directory
  first, at `:260`, with its own `namec: walk of a non-directory`); and the
  message carries no path.  The donor's kernel keeps both: `devwalk`'s not-found
  is `Enonexist`, "file does not exist" (`error.h:9`; `9/port/dev.c:229-231`),
  a walk through a non-directory is `Enotdir`, and `namec` reports
  `"<the path to the failing element> <the error>"`
  (`namelenerror`, `9/port/chan.c:1250-1292`); in a union, a member's not-found
  only moves on to the next, while an error raised outside `devwalk`'s own
  `waserror` — `isdir` at its top — stops the walk at once.  What it costs
  today: the std overlay sorts errors by substrings (`does not exist` or
  `not found` is `NotFound`), so Rust programs are served; a program that
  compares the whole string with Plan 9's `file does not exist`, as upas's
  `e_nonexistent` does (`cmd/upas/common/libsys.c:514`), never matches r9's;
  and none is told which element failed.  One layer down the same family
  stands: a 9P server's own words reach no caller either — `devmnt`'s reply
  check answers every Rerror with `devmnt: server error` and prints the
  server's words on the serial log (`port/src/devmnt.rs:621-628`, `check_reply`),
  which a walk through namec then turns into the same "does not exist".  It
  is not named by the word above; it belongs with this item when that is
  taken up.
  A fix keeps two classes apart: a device's not-found
  (try the next member, and when all say it, report it) against any other
  refusal (stop, with the device's words), and the failing path before them,
  as the donor writes it — with the std overlay's mapping and every gate that
  pins an error line read again.
  Owner: the owner, after factotum lands; they asked for these details first
  and approved the fix's shape (2026-12-07): the three parts above, as its own
  small plan, red first, with the `devmnt` passthrough beside them put to them
  again in that plan.  status: acknowledged

The plan's other findings — the NIC's own BAR moves keeping the
low-half-first order, the cache policy and the id check written once per arch,
`BlkQueue::reap`'s barrier resting on its caller's read of the status byte,
and the FLUSH-after-write path covered by host tests alone — were reported in
`13-01-SUMMARY.md` and are not named by the word above; they stay there,
awaiting one.
