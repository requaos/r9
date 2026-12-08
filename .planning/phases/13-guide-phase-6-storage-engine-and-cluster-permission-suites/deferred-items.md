# Deferred items — Phase 13 (plan 13-01)

Out-of-scope discoveries made during plan 13-01, not fixed by it.  The owner's
word on the first four, at the plan's landing (2026-12-07): "We do want to
address these at some point, perhaps after factotum lands."  And on the
fourth's fix, in the same breath: "excellent, I like that plan to fix errors,
let's do that after factotum lands."  Each was read in
the code, not inferred; the lines are `main`'s at `2a9d4eb`, and beside each
stands what the donor does, read in Harvey's C at `c697666`.

**Six of them are fixed (2026-12-08).**  Items 1 to 4 — the four the word names —
and, by the owner's decision of 2026-12-08 ("the unmount findings do join the fix
list"), items 5 and 6, the two kernel findings of plan 09-19: each its own commit
on the branch `plan-13-deferred-fixes` over `main` at `2e47428`, red first,
landed on `main` and pushed the same day (`13-01-DEFERRED-SUMMARY.md`, `13-01-DEFERRED-RED.log`,
`13-01-DEFERRED-DIFF.patch`).  The items are left as they were written; each
carries a dated line at its end.  What the fixing found and did not build stands
after them, awaiting a word.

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
  Fixed 2026-12-08 (`9356c3d`): `Chan::union_dir` and `port::namec::UnionRead` — the donor's
  `unionread`; a mount's member is read through a fid of its own; the per-device
  read dispatch moved into `port::namec::dev_read`.  srvtest's `ns-bind-after` and
  the aarch64 storage gate's `union-list` read it.  Not built: `mountfix` (below).
  status: fixed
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
  Fixed 2026-12-08 (`0711c42`): `port::errstr::generrstr`, the donor's swap, called by
  both arches' `sys_errstr`; an n of 0 is `bad arg in system call` now.  Both swap
  gates take swapstress's line as a stage.  status: fixed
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
  Fixed 2026-12-08 (`41dff40`): the thirteenth entry, 0664, with the donor's two arms;
  both smoke gates read the unset file, write it and read the name back.
  status: fixed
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
  only moves on to the next.  *(Corrected 2026-12-08, when the item was taken up:
  so does every other refusal — `isdir` does stand before `devwalk`'s own
  `waserror` (`dev.c:176` against `:181`), but `ewalk` catches its error with
  the rest (`chan.c:952`) and `walk` moves on to the next mount
  (`:1034-1036`), the words left being the last member's; what stops a walk at
  once is `walk`'s own check that the chan it holds is a directory
  (`:995-1003`).)*  What it costs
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
  Fixed 2026-12-08 (`c6c1c66`): `port::errstr::{Words, namelenerror, nameerror}` — the
  donor's report, `<the path to the failing element> <the error>`, pinned against
  the C as compiled (108,597 inputs, 0 differences); `namec` returns each
  device's own words, and through a union the last member's; both arches carry
  them to the errstr, a `#!` interpreter's lookup failure included.  The
  `devmnt` passthrough is built for WALK alone — a server's `Rerror` words, and
  a zero-qid `Rwalk` as "file does not exist" — though the word was to put it to
  the owner again in the fix's plan; it is the owner's to keep or undo
  (`13-01-DEFERRED-SUMMARY.md`).  A union tries every member on any refusal, as
  the donor does, where the shape approved stopped on a refusal that was not a
  not-found.  The other `devmnt` RPCs still say `devmnt: server error`.
  status: fixed (the walk's refusals)

- **A mount leaves only by its mount point** (plan 09-19's third kernel
  finding, pinned live there as the kernel had it).  Observed: `unmount
  /srv/srvtest /mnt` answered `unmount: name not in union (os error 6)` and
  the mount stood — a mount left by its point alone.  Mechanism:
  `Pgrp::unmount` matched the named chan against the mounted chan's own
  identity, and a service's file is not the mounted tree: opening `/srv/x`
  hands out the pipe end the mount was made over.  The donor's `cunmount`
  (`9/port/chan.c:764`) takes either — the mounted chan, or the
  conversation it was mounted over (`f->to->mchan`).  Beside it: a mount's
  chans left the table without a close, so the attach fid was never clunked
  until its session died, where the donor's `mountfree` closes each.
  Fixed 2026-12-08 (`fb9abe3`): `devmnt::session_of` — a chan's 9P session,
  the mount fd's own or the one fversion parked on a posted pipe end — is
  handed to the table's unmount, which names an entry whose session it is;
  and `Pgrp::unmount` returns the mount's chans, closed by `sys_unmount`
  outside the group lock.  Red first: the host test over a real pipe
  (`unmount: name not in union` under the identity rule) and srvtest's
  `srv-unmount-by-name`.  Not changed: the underlying directory's entry is
  still not removable by name (the donor's `cunmount` would match it), and
  an MREPL bind's replaced chans are still dropped unclosed.
  Owner: the owner ("the unmount findings do join the fix list",
  2026-12-08).  status: fixed
- **The kernel holds its end of a mounted pipe past the unmount** (plan
  09-19's fourth kernel finding).  Observed: with the service unmounted,
  its mount fd and its `/srv` file closed, the server's read never returned
  ("five seconds on, the server's read has returned: no"), and a daemon
  that exits at the end of its pipe slept for good.  Mechanism:
  `devmnt::fversion` parks the session on the pipe's end and the pipe held
  it strongly; the session holds two dups of that end for its io — a circle
  no unmount or close broke.  The donor's shape: each mount chan holds the
  connection (`c->mchan`, incref'd by mntattach) and lets it go as it is
  closed (`cclose(c->mchan)` in chanfree); the Mnt holds no reference back.
  Fixed 2026-12-08 (`ba8be9c`): the pipe's slot holds the session weakly — it
  goes when no chan names it, `Mnt`'s drop closes its two io dups, and the
  pipe hangs the server's read up, as it does for any ended pipe.  Red
  first: the host test over a real pipe (a write into the kernel's end
  still went in) and srvtest's `srv-the-end`, which requires the read to
  return within five seconds.
  Owner: the owner, the same decision.  status: fixed

**Found while fixing them — observed or read, not built, awaiting a word**
(`13-01-DEFERRED-SUMMARY.md`, "What it found"):

- **An open or a create refused after its walk carries no path.**  After a
  successful walk the donor's `namec` leaves `e.nerror` at every element,
  so its waserror handler prefixes an open's or a create's own refusal with
  the whole quoted path too (`'dir/file' permission denied`).  r9 prefixes
  walk refusals alone; the fix was scoped to them.
- **`devmnt`'s other RPCs keep `devmnt: server error`.**  Only WALK passes a
  server's `Rerror` words through; open, create, read, write, stat and
  remove answer with the fixed words and print the server's on the serial
  log, as before.
- **`#S` with no driver published refuses to list**, where the donor lists
  `sdctl`.  Observed: srvtest's first form, asking `#S` itself for a listing
  in the std gate's image, which boots with no disk — `devsd: no block
  device bound`.  Mechanism: `devsd::attach` builds the root's listing from
  the driver's table (`with_table`), which is empty until a driver
  publishes its ops, while `sdctl` itself walks and opens without it; the
  donor's `sdgen` answers `sdctl` at `Qtopdir` before it looks at any device
  (`9/port/devsd.c:492`).
- **`mountfix` is not built** (item 1): the donor's rewrite of the bind and
  mount entries' names in what a union read returns.
- **An MREPL bind's replaced chans are dropped unclosed**, and **the
  underlying directory's entry (mountid 0) is not removable by name**
  (items 5 and 6).

The plan's other findings — the NIC's own BAR moves keeping the
low-half-first order, the cache policy and the id check written once per arch,
`BlkQueue::reap`'s barrier resting on its caller's read of the status byte,
and the FLUSH-after-write path covered by host tests alone — were reported in
`13-01-SUMMARY.md` and are not named by the word above; they stay there,
awaiting one.
