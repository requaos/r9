# H27 owner-review proposal — `/proc/n/notepg` (window hangup via the note group)

Status: DIFF READY, NOT APPLIED. `port/src` edits need owner approval. The diff is
`.planning/desktop-milestone/H27-kernel.diff` (`git apply`-able on c8340eb2+). The
userspace half (rio posts `hangup` on close) is committed separately and is a no-op on
today's kernel.

## Why

Harvey rio opens `/proc/<pid>/notepg` of each window's shell when the shell starts
(wind.c `wsetpid`, `open(..., OWRITE|OCEXEC)`) and writes `hangup` to it when the window
is deleted (wind.c `wctlmesg` `Deleted` arm, before `wclosewin`). r9 devproc has no
`notepg` file, so H19's teardown can only post `kill` to the shell's own `/proc/<pid>/note`;
everything else in the window's note group (a foreground `cat`, `sleep` or a GUI client
the shell is waiting on) keeps running and keeps the deleted window's fids.

## What r9 already has (no tracking needed)

Note groups are tracked already: `Proc.noteid` on both arches (aarch64/x86_64 `proc.rs`),
a fresh id per new proc (`NEXT_NOTEID`), RFPROC without RFNOTEG inherits the parent's
group, non-RFPROC `rfork(RFNOTEG)` re-groups the caller (`rfork_noteg_split`). devcons'
DEL path already posts to groups (`post_note_group_of_members`). So the diff adds only the
file and its two arch hooks.

## Harvey mapping

| Harvey (sys/src/9/port) | r9 (this diff) |
|---|---|
| devproc.c dirtab `"notepg", Qnotepg, 0000` (perm 0 → `p->procmode`, default 0640) | `PID_FILES` `(b"notepg", SLOT_NOTEPG = 7, 0o640)`; qid `pid*8 + 7` (slot 7 was the last free one) |
| procopen `Qnotepg`: `nonone(p)`; `omode != OWRITE` → Eperm; `c->pgrpid.vers = p->noteid` (latch at open) | `open`: OWRITE only; `nonone` (user `none` may open only its own pid unless eve); latch `noteid` hook's answer in the new `Chan.noteid` (the donor's `c->pgrpid.vers`); a missing/Moribund pid is "no such process" (Eprocdied) |
| procopen `pg->pgrpid == 1` → Eperm (the boot namespace group) | NOT ported: r9 has no pgrp ids and its `newns` is a no-op (H20.5), so every user process is still in the boot namespace and the check would refuse rio itself. Revisit with H20.5's namespace work |
| procread: notepg is not readable (open refuses OREAD) | `open` refuses OREAD/ORDWR; `read` of the slot errors "write-only" like note |
| procwrite `Qnotepg` → `pgrpnote(NOTEID(c->pgrpid), va, n, NUser); return n` | `write`: `c.noteid` → `NoteGroupHooks.post(noteid, buf)`; returns `n` whatever the members took |
| pgrp.c pgrpnote: `n >= ERRMAX-1` → Etoobig | the same bound and the same "devproc: note too big" as note |
| pgrpnote walk: skip `Dead`; skip `up` (the writer); skip `kp`; `postnote` failures ignored under waserror | arch `post_note_group_except`: every proc with that `noteid`, `!is_kproc`, not the writer (`current()`); `push_note` refuses Moribund and full queues, refusals ignored |
| `postnote(PNGROUP, pid, msg)` (libc) | works unchanged: libc opens `/proc/<pid>/notepg` |

"Deliver to the writer's group too": as in Harvey, a writer may open and write its own
pid's notepg; the note goes to every other member of the group and never to the writer
itself (pgrpnote's `up != p`).

Not included (minimal): Harvey's `/proc/n/noteid` read/write file (join another group of
the same user). Nothing in the desktop needs it yet.

## Diff contents (`H27-kernel.diff`)

- `port/src/devproc.rs`: `SLOT_NOTEPG`, the `notepg` listing entry, `NoteGroupHooks`
  `{ noteid, post, current }` + `set_note_group_hooks` (its own set-once lock, separate from
  `ProcHooks` so H20.5's `ProcHooks` additions do not collide), `nonone`, open latch, write
  arm, read refusal, header doc.
- `port/src/dat.rs`: `Chan.noteid: u64` (0 = none), copied by `dup`/`op_clone`.
- `aarch64/src/proc.rs`, `x86_64/src/proc.rs`: `proc_noteid`, `post_note_group`
  (`post_note_group_except` for the host test).
- `aarch64/src/main.rs`, `x86_64/src/main.rs`: register the hooks next to `set_post_hook`.
- Tests: new `port/tests/devproc_notepg_test.rs`; aarch64 `note_group_tests`; the three
  existing pid-dir listing assertions (`devproc_test.rs`, `kdev_parity.rs`,
  `proc_mig_test.rs`) gain `notepg`.

## Tests

- `port/tests/devproc_notepg_test.rs` (fake proc table): OREAD/ORDWR opens refused; a
  missing pid refused; the open latches the group and a write after the target is gone still
  posts to the latched group; `ERRMAX-1` bytes refused and post nothing, `ERRMAX-2` post;
  read refused; the writer's own notepg opens and posts to its group; a walked, unopened chan
  has no latch.
- aarch64 `note_group_tests::a_group_note_reaches_every_live_user_member_but_the_writer`
  (real `PROC_TABLE`, mock procs): writer, two members, a kproc, a Moribund member and an
  outsider; only the two live user members get `hangup`; the latch answers the group and
  refuses the Moribund pid.
- x86_64 has the same code but no `test_support` mocks; it is covered by clippy and CI.

Results with the diff applied (worktree on c8340eb2, host aarch64-apple-darwin, port
changes reverted afterwards):

- `cargo xtask test`: exit 0, 3291 tests passed, 0 failed (the aarch64 note-group test
  runs in both aarch64 legs, default and virtshell).
- `cargo xtask clippy --arch aarch64` and `--arch x86-64`: exit 0, no warnings in the
  touched code (the existing warnings are elsewhere).
- `git apply --check H27-kernel.diff` on a clean HEAD: applies.
- rio (`sys/src/libstd_r9/examples/rio`): `cargo test` 304 passed; `cargo clippy
  --all-targets` adds no warnings.

## Gates after approval

- aarch64 kernel byte change: the quick pass (tier-1 on HVF and TCG; smoke, net-smoke, cpu
  once on HVF).
- x86_64 kernel byte change: CORR-02 has landed, so green CI on the commit.
- Desktop evidence (live check, after the kernel lands): open a rio window, run a
  foreground `sleep 1000` (or `cat`), `ps` shows it; Delete the window; `ps` no longer shows
  the shell or the `sleep`. On today's kernel the `sleep` survives (only the shell gets
  `kill`). Also check `postnote(PNGROUP, ...)` from a C program and that rio itself is not
  hung up (it is not in the window's group: std `Command::spawn` forks with RFNOTEG).

## Userspace half (committed: `feat(rio): post hangup to the window note group on close (H27)`)

- `rio::desktop::NoteGroup`: `/proc/<pid>/notepg` opened right after the window's shell is
  spawned (Harvey `wsetpid`), held in `LiveWindow`, `hangup()` written once at the start of
  `LiveWindow::teardown` (Harvey writes `hangup` before `wclosewin`), then the existing H19
  teardown and `kill` note run unchanged. On today's kernel the open fails (no such name)
  and `hangup()` does nothing.
- The latch matters: rio's shell-exit path tears down after the shell is gone, when
  `/proc/<pid>` no longer exists; opening at spawn (as Harvey does) keeps the group
  reachable. Divergence: Harvey only hangs up on Deleted and lets a window whose shell
  exited linger until its last fid closes; r9 closes the window when the shell exits (H19),
  so it hangs up on that path too.
- Note groups: std `Command::spawn` already forks children with
  `RFPROC|RFFDG|RFNAMEG|RFENVG|RFNOTEG|RFREND` (overlay `sys/process/r9.rs`), and
  `rio --win-shell` only adds `rfork_self(RFNAMEG)` before exec'ing rc, so each window's rc
  is in its own note group like Harvey's (libthread `_schedexec` RFNOTEG). No std gap.
- Limit (Harvey has it too): rc's `cmd &` forks with RFNOTEG (rc havefork.c `Xasync`), so a
  background job is in a group of its own and does not get the window's hangup. The H19
  lingering-background-child case is still handled by H19's deleted-window errors, not by
  this note.

## Combining with H20.5 (devproc: `/proc/n/ns`, ctl `kill`, status user, RFNOMNT)

- Qid slots: this diff takes slot 7, the last free one under `pid*8 + slot`. `/proc/n/ns`
  needs another slot, so H20.5 must widen the encoding (e.g. `pid*16`, as Harvey's
  `QSHIFT` does) — that touches `dir_qid`/`file_qid`, the walk overflow bound
  `(u64::MAX - 7) / 8`, `audit_t2a_devproc.rs` and the `pid*8` assertions in
  `devproc_test.rs`.
- Recommended order: land H27 first (smaller, fits the current encoding), then H20.5 rebases
  and widens. Expected textual conflicts: the `PID_FILES` array (length and entries), the
  slot constants, the `open` and `read` slot matches, the module header's slot list, and
  the pid-dir listing assertions in `devproc_test.rs`, `kdev_parity.rs`,
  `proc_mig_test.rs` (each test gains both `notepg` and `ns`). All mechanical.
- No semantic overlap: H27 uses its own `NoteGroupHooks`, so H20.5's `ProcHooks`/`ProcInfo`
  changes (status user, kill) do not conflict; the two registration blocks in each arch
  `main.rs` sit next to each other (adjacent-line conflict at most). ctl `kill` posts to one
  process; notepg posts to the group — independent paths sharing `push_note`.
- If H20.5 introduces pgrp ids for RFNOMNT/newns, port Harvey's `pgrpid == 1` refusal into
  the notepg open at that point.

## Owner decisions

- E1: approve the diff as is (file + `Chan.noteid` + separate hook set)?
- E2: skip Harvey's boot-pgrp (`pgrpid == 1`) refusal until H20.5 gives r9 pgrp ids
  (recommended), or block H27 on it?
