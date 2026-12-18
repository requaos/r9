# H1 findings, batch C: coreutils + ls, cat, echo, wc, rc

Scope: the 76 tools in `sys/src/libstd_r9/examples/coreutils` (mntgen skipped, it is batch A) plus the standalone `ls`, `cat`, `echo`, `wc` and `rc` crates. Each was compared with Harvey `sys/src/cmd` (and `rc/bin` for the `kill`/`slay` scripts). Read-only review, done 2026-12-16.

Paths are shortened: `cu/` = `sys/src/libstd_r9/examples/coreutils/src/`, `std/` = `sys/src/libstd_r9/overlay/files/std/src/`, `H/` = `/Users/neilskinner/code/harvey/sys/src/cmd/`.

## Summary

- 80 programs reviewed: **32 ISSUE**, **48 OK**, 0 N/A. That is 75 coreutils tools plus 5 standalone crates. The multicall `coreutils` entry is r9-only and already marked N/A.
- No program has the acme-class 9P-over-stdio defect. `srv -e` builds its pipe correctly, but posting and lifetime still differ from Harvey (C5).
- The largest class of defect is **host-only behaviour**. The host unit tests pass because Linux/macOS `rename`, `utimes` and streaming behave the POSIX way. On r9 the same code goes through wstat-rename, an unsupported `set_times`, or an 8 KiB `BufReader`, and does something else.

### Top issues, ranked

1. **C1 mv**: a move into another directory, on the same server, becomes a rename in place. It can also delete a non-empty target directory. Data loss.
2. **C2 touch**: fails on every file on r9, because `File::set_times` is `unsupported()`. The same gap silently drops the mtime in `cp -x`, `mv` copy fallback and `fcp -x`.
3. **C3 lock**: the lock file is never removed, so after the first use every later `lock` fails. No DMEXCL, and no default `rc`.
4. **C4 systemic slurp-to-EOF**: `head`, `grep`, `sed`, `uniq`, `tr`, `awk`, `ed`, `bc`, `dc`, `dd`, `file` read all input before any output. They hang or OOM on endless sources (`/dev/zero`, `tail -f |`, event files), and `ed`/`bc`/`dc` are not interactive.
5. **C5 srv**: srv stays in the foreground until the server exits. The `/srv` posting is ORCLOSE (removed on exit) with mode 0600. There is no dial, no `amount`, and the default mountpoint is wrong.
6. **C6 read**: reads up to 8 KiB from fd 0 through the std `BufReader`, so the bytes after the first line are lost to the next command.
7. **C7 chmod** `+`/`-` clears DMAPPEND/DMEXCL/DMTMP. **C8 mkdir -m** drops DMDIR in its wstat, so the server refuses it.
8. **C9 ns**: always fails, because the kernel serves no `/proc/n/ns`. **C10 kill -s**: the kernel's ctl has no `kill` verb, and `status` always says user `glenda`.

---

## Per-program status

### Namespace, /proc, /srv and file-op tools

#### mv: ISSUE (C1)
- **Defect class:** behaviour that only works on host; wrong wstat-rename model; data loss.
- **r9:** `cu/cmd/mv.rs:54-57` removes the target and then calls `fs::rename(from, to)`. `std/sys/fs/r9.rs:933-955` turns `rename` into a wstat that changes only the *last element* of `to`, in `from`'s own directory.
  - `mv /a/x /b/y` renames `/a/x` to `/a/y`, after deleting `/b/y`, and reports success.
  - `mv /tmp/f /usr/glenda` does a wstat to the same name. It succeeds and the file never moves.
  - `cu/cmd/mv.rs:83-93` `remove_any` deletes a target *directory tree*. For example `mv d1 d2`, where `d2` is non-empty, wipes `d2`.
- **Harvey:** `H/mv.c:100-124` tries `dirwstat` only when `samefile(fromdir, todir)`, and otherwise copies (`:128-164`). `hardremove` (`:227-236`) uses a plain `remove`, which fails on a non-empty directory. A directory can be renamed only within its own parent (`:119-132`).
- **Impact:** files land in the wrong directory or are destroyed. Scripts that run `mv tmp final` across directories break silently.
- **Fix scope:** port `mv1` faithfully: split dir/elem, compare qid/dev/type via `MetadataExt`, use wstat only when the directory is the same, otherwise copy and remove; no recursive delete. Optionally make `std::fs::rename` refuse a `new` whose parent differs from `old`'s, to protect other callers.
- **Suggested test:** an r9 gate on ramfs `/tmp`. `mkdir /tmp/a /tmp/b; echo x >/tmp/a/f; mv /tmp/a/f /tmp/b/g`, then assert `/tmp/b/g` exists and `/tmp/a/g` does not. Second case: `mv /tmp/a /tmp/b`, where `b` is non-empty, must fail and leave `b` intact.

#### touch: ISSUE (C2)
- **Defect class:** works only on host; missing wstat of mtime.
- **r9:** `cu/text.rs:125-129` `set_mtime` opens the file for write and calls `File::set_modified`, which is `unsupported()` at `std/sys/fs/r9.rs:776-778` (path variant `:966`). Every `touch` on r9 exits 1. The write-open also fails on directories and read-only files.
- **Harvey:** `H/touch.c:45-62` uses `dirwstat` with `nulldir`+`mtime`, and on failure does `create(OEXCL)` plus `dirfwstat`.
- **Impact:** `touch` is broken. Any script that tests its status, such as mk-style stamps or `test -older`, misbehaves.
- **Fix scope:** implement `set_times`/`File::set_times` in the std overlay as a wstat/fwstat of the mtime/atime fields. K3 wstat is in place, so this is a small std change. Make `touch` use a path wstat rather than a write-open.
- **Suggested test:** an r9 gate. Run `touch -t 1000000 /tmp/f; mtime /tmp/f` and expect `1000000`. Also `touch /tmp/dir` must succeed.

#### cp: ISSUE (minor, C2 follow-on)
- **r9:** `cu/cmd/cp.rs:256-263`: in `-x` the mtime is lost silently through the same `set_times` gap. `-g`/`-u` only warn (`:177-179`), although the Plan 9 gid/uid are strings and could now be set by wstat.
- **Harvey:** `H/cp.c:119-138` creates with `mode&0777`, then for -x/-g/-u does `dirfwstat` with mtime, the full mode and uid/gid.
- **Fix:** do one fwstat after the copy (full mode, mtime, uid/gid). **Test:** after `cp -x`, `mtime` of the target equals that of the source.

#### rm: OK
Plan 9 `remove` semantics hold. Minor: `rm -r` swallows the errors from children (`cu/cmd/rm.rs:66-70`), where Harvey reports each one.

#### mkdir: ISSUE (C8)
- **Defect class:** mode word / DMDIR handling.
- **r9:** `cu/cmd/mkdir.rs:90-93`: `-m` calls `text::set_permission_mode`. That function (`cu/text.rs:84-88`) does `Permissions::set_mode(mode)`, which replaces the *whole* mode word (`std/os/r9/fs.rs:100-102`). The wstat sends `0755` without DMDIR, servers refuse it ("attempt to change directory bit"), and `mkdir -m 755 d` exits 1 after creating `d`.
- **Harvey:** `H/mkdir.c:24` uses `create(s, OREAD, DMDIR|mode)`, with no wstat.
- **Fix:** create with the mode, through `DirBuilderExt::mode` or a create with perm. If a wstat is still needed, keep the high bits: `(old & !0o777) | mode`. The same helper is used by `cp`/`mv`. On new files it drops DMAPPEND/DMEXCL; make it preserve the high bits.
- **Test:** an r9 gate. `mkdir -m 700 /tmp/m && ls -ld /tmp/m` shows `d-rwx------`.

#### chmod: ISSUE (C7)
- **Defect class:** Plan 9 mode bits (DMAPPEND/DMEXCL/DMTMP).
- **r9:** `cu/cmd/chmod.rs:45` starts `mask` with the three special bits. For `+`/`-` it only ORs more bits in (`:94-100`) and never does Harvey's `mask &= mode`. So `chmod +x f` (or `u+w`) **clears** append-only, exclusive and tmp on `f`. The unit test at `:130` pins the wrong mask.
- **Harvey:** `H/chmod.c:102-105` uses `if(op=='+'||op=='-') mask &= mode;`.
- **Impact:** mailboxes and lock files (`a`/`l` bits) silently lose their semantics after a routine chmod.
- **Fix:** mirror `parsemode`. Harvey accepts one clause, not comma lists; keeping comma lists is fine if each clause applies the `&=` rule.
- **Test:** `chmod +al f; chmod +x f; ls -l f` still shows `al`.

#### chgrp: ISSUE
- **Defect class:** Unix model on a Plan 9 system.
- **r9:** `cu/cmd/chgrp.rs:26-31,43-54` wants a *numeric* gid and calls Unix `chown`. On r9 it always errors "not supported".
- **Harvey:** `H/chgrp.c` uses `dirwstat` with a string gid (and uid with `-u`).
- **Fix:** a wstat of the gid/uid strings (std `MetadataExt` plus a wstat helper). **Test:** `chgrp sys /tmp/f; ls -l /tmp/f` shows group `sys` (ramfs permitting).

#### srv: ISSUE (C5)
- **Defect class:** /srv lifetime and process model; mount and auth conventions.
- **r9:** `cu/cmd/srv.rs`:
  - `:109` holds the posting from `post_service`. That is opened `.mode(0o600)` and `.remove_on_close(true)` (`std/os/r9/mod.rs:348-354`), so `/srv/<name>` **disappears when srv exits**.
  - `:128` waits for the child, so `srv -e cmd name` blocks in the foreground for the server's lifetime.
  - `:97-99`: there is no dial (`net!host`) at all.
  - `:111` uses the default mtpt `/n/srv`; Harvey uses `/n/<host-or-name>`.
  - `:125` does a plain `mount`, never `amount`/auth, even without `-n`. `-q` is parsed but ignored.
  - An existing `/srv/name` is not reused for `-m` and the "already exists" exit is missing.
  - Three operands do not imply a mount. `-a`+`-b` is not rejected.
- **Harvey:** `H/srv.c:40-61` `connectcmd`: fork, `RFNOTEG`, dup the pipe to 0/1, `rc -c`; the parent returns. Then `:194` posts with `create(0666)`, not ORCLOSE, and srv **exits** (`:196-212`). The kernel's srv entry keeps the fd alive. `:163-174` reuses or replaces an existing entry; `:130-156` derives the srv name and mtpt.
- **Impact:** standard idioms such as `srv -e 'ramfs -i' ram; mount -c /srv/ram /n/ram` do not work. Neither does `srv tcp!host` from scripts such as termrc/cpurc.
- **Fix scope:** post without ORCLOSE, mode 0666. Detach: return after the post and mount, and let the child run on. Add dial through the existing net stack, the Harvey argument derivation and auth, and reuse of existing entries. A medium-sized change that may need a std seam for a persistent post.
- **Suggested test:** an r9 gate. Run `srv -e 'ramfs -i' t`; the shell gets its prompt back; `ls /srv/t` succeeds; `mount -c /srv/t /n/t; echo hi >/n/t/x; cat /n/t/x`.

#### unmount: OK
Argument order and semantics match `H/unmount.c`.

#### ns: ISSUE (C9, kernel cross-ref)
- **Defect class:** missing /proc integration.
- **r9:** `cu/cmd/ns.rs:362-369` opens `/proc/<pid>/ns`. `port/src/devproc.rs:96-103` `PID_FILES` has no `ns` (only args/ctl/dirty/note/snap/status), so `ns` always exits 2 with an open error. The formatter itself is faithful to `H/ns.c`. One small difference: Harvey reads one entry per `read()` and r9 splits on newlines, so the kernel must emit `\n`-terminated lines.
- **Fix scope:** kernel. Add a `ns` file to devproc that renders the mount table in the donor's format. The tool needs no change. That is a kernel change, so it needs owner approval.
- **Test:** `ns | grep '^bind.*/proc'` shows the `bind #p /proc` line.

#### kill: ISSUE (C10, partly kernel)
- The default path matches `rc/bin/kill`: it prints `echo kill >/proc/N/note`, and the kernel note write works.
- **r9:** `cu/cmd/kill.rs:264` `-s` (slay) prints `>/proc/N/ctl`, but `port/src/devproc.rs:592-677` has no `kill` ctl verb and returns "unknown ctl verb". Also `devproc.rs:419` hard-codes the user `glenda` in `status`. `kill.rs:258` filters by `$user` or `/dev/user`, so any non-glenda login matches nothing.
- **Harvey:** `rc/bin/kill`, `rc/bin/slay`; devproc `ctl` `kill`.
- **Fix:** kernel. Add the ctl `kill` verb and the real proc user in `status`. Optionally read `/dev/user` before `$user`, as the script does.
- **Test:** `sleep 100 & slay sleep | rc; ps | grep sleep` shows nothing.

#### ps: OK
Columns and fields match `H/ps.c:110-118`. The kernel zero-fills times and memory (`devproc.rs:413-425`), which is a kernel gap, not a ps bug. Minor: an unreadable `args` prints the bare name where Harvey prints `name ?`.

#### lock: ISSUE (C3)
- **Defect class:** Plan 9 file-mode semantics (DMEXCL); lifetime.
- **r9:** `cu/cmd/lock.rs:52-66` takes the lock with `create_new` (O_EXCL) and **never removes** the file, so every later `lock` on that name fails. `-w` gives up after 1 s (`:58-61`). With no command it returns at once (`:37-41`); Harvey runs `rc`. The command runs through `Command::new` directly, with no `/bin/` fallback and no `RFENVG`.
- **Harvey:** `H/lock.c:42-65` keeps a persistent lock file with DMEXCL set and opens it ORDWR (exclusive open). `-w` retries forever. A child process re-opens every 60 s to keep the lease (`:104-111`). The default command is `rc` (`:94`).
- **Fix:** port faithfully, using `chmod +l` semantics through a mode wstat. **Test:** running `lock /tmp/L echo a` twice succeeds both times. A concurrent `lock /tmp/L sleep 5` makes a second plain `lock` fail.

#### read: ISSUE (C6)
- **Defect class:** host-only behaviour; stdin sharing between processes.
- **r9:** `cu/main.rs:41` passes `io::stdin().lock()`, an 8 KiB `BufReader` (`std/sys/stdio/r9.rs:70`). `cu/cmd/read.rs:80-95` reads one byte at a time *from that buffer*, so the first read pulls up to 8 KiB off fd 0. `{read; read}` and `while(x=`{read})` loops over a pipe or file lose data.
- **Harvey:** `H/read.c:18` uses `read(fd, &c, 1)` on the raw fd.
- **Fix:** read fd 0 unbuffered, through `File::from_raw_fd(0)` or the `std::io::stdin()` raw handle, without `lock()`. rc already does this deliberately (`rc/src/main.rs:22-26`).
- **Test:** `{read; read} </tmp/two-lines` prints both lines. `echo -n 'a
b' | {read; cat}` prints `a` and then `b`.

#### test: ISSUE (minor)
- **r9:** `cu/cmd/test.rs`:
  - `:172-180`: `-older` treats its right side as a file. Harvey `H/test.c:328-386` takes a duration (`1d`, `10m`, ...), as in `test f -older 7d`.
  - `:147`: `-t` is always false (Harvey uses `isatty`, default fd 1).
  - `:128`: `-c -b -u -g` are true for any existing file; Harvey always returns false.
  - A missing file in `-ot`/`-nt` is a syntax error (2); Harvey returns false.
  - `-r/-w/-x` test any mode bit rather than `access()`.
- **Fix:** port `isolder`, `isatty` and the false-returning cases. **Test:** `test /bin/rc -older 1s` exits 0, and `test -t 0` is true on the console.

#### du: ISSUE
- **Defect class:** namespace model (unions and binds).
- **r9:** `cu/cmd/du.rs:65-88`:
  - There is no qid `seen` cache, so files reached twice through binds or unions are counted twice.
  - The first unreadable entry aborts the whole walk through `?`, which matters on `/proc` and `/srv` style trees; Harvey warns and continues.
  - Blocks are rounded on the total rather than per file.
  - `-q`, `-t`, `-u`, `-e`, `-f` are accepted and ignored (`:22`), as is `-p`.
- **Harvey:** `H/du.c:225-290` (`seen` at `:276`).
- **Fix:** use `MetadataExt` qid/dev/type for dedup, continue on errors, round per file. **Test:** `du -s /` completes with status 0 on r9 while `/proc` is bound.

#### walk: ISSUE
- **r9:** `cu/cmd/walk.rs:186-196` fabricates fields: `q` is the constant `0.0.00`, `U`/`G`/`M` print `none`, and `a` prints the mtime. `x` is masked to 0o7777 (Harvey prints the full mode). `-t` (only DMTMP files) is ignored (`:34`, `:178`). The starting directory is never printed. `ls` already uses `std::os::r9::fs::MetadataExt` correctly.
- **Harvey:** `H/walk.c:56-73`.
- **Fix:** use `MetadataExt` (qid, uid, gid, muid, atime, mode). **Test:** `walk -e q /tmp` prints qid fields that match `ls -q`.

#### file: ISSUE
- **r9:** `cu/cmd/file.rs:12-21` uses `fs::read` on the whole file. A directory errors, and a device (`/dev/cons`, `/dev/zero`) blocks or OOMs. The output omits the `name:` prefix (`:13`), and there is no `-m`.
- **Harvey:** `H/file.c:245-300`: `dirfstat` first, then `directory` and `special file #%C/name`, a bounded `readn`, and always the `name: ` padding.
- **Fix:** stat first, read a bounded prefix, print the Harvey prefix. **Test:** `file /dev/cons /tmp` prints `/dev/cons: special file #c/cons` and `/tmp: directory`.

#### dd: ISSUE (part of C4)
- **r9:** `cu/cmd/dd.rs:18-29` reads the *entire* input (`fs::read` / `read_to_end`) before writing. `dd -if /dev/zero -count 1` never terminates, and reading a disk device loads all of it. Record (read) boundaries, which matter for devices, the `ibs`/`obs`/`conv` semantics and the counts, are lost. The output is always opened with truncate (`:43`).
- **Harvey:** `H/dd.c:29,86,225`: a loop of `ibs`-sized reads.
- **Fix:** a block loop. **Test:** `dd -if /dev/zero -bs 512 -count 2 | wc -c` gives 1024.

#### time: ISSUE (minor)
`cu/cmd/time.rs:15-35` reports user and system time as `0.00`, although the r9 wait message could carry them, and it collapses the child's exit status to 1. Harvey `H/time.c:27-68` uses `w->time[]`, falls back to `/bin/<cmd>`, and passes the status string through.

#### syscall: ISSUE (minor, stub)
`cu/cmd/syscall.rs:52-60` refuses every call. Harvey `H/syscall/` executes arbitrary system calls. This is a debugging tool, so it is low priority, but the file should say it is a stub.

#### pwd, pbd, mtime, seconds, cleanname, sleep, tee, ecp, pump, fcp: OK
- `pwd` uses `fd2path` on `.` (`std/sys/pal/r9/os.rs:17`), as Harvey does.
- `fcp`: OK, but it ignores `-g/-u` and loses the mtime under `-x` (C2).

### Text filters (C4: systemic slurp-to-EOF)

These tools call `text::read_source` / `read_to_end` / `read_to_string` and produce **no output until EOF**: `cu/text.rs:12-20` and the `stdin.read_to_*` calls in each tool. Harvey streams through Bio. On the host every unit test passes, because the input is a finite `Cursor`. On r9:
- Endless producers hang: `tail -f log | grep x`, `cat /dev/kprint | sed ...`, plumber and acme event files piped through `sed`/`awk`.
- `head -1` on an endless source never returns.
- `ed`, `bc` and `dc` cannot be used interactively.

**Fix scope:** a line-at-a-time `BufRead` loop in each streaming tool. `sort`, `tail`, `tac`-like tools and the hash tools legitimately need EOF. **Suggested test:** an r9 gate. `{echo a; sleep 5; echo b} | grep a` prints `a` before 5 s have passed. `yes`-equivalent `cat /dev/zero | head -c 10 | wc -c` gives 10.

| Program | Status | Notes |
|---|---|---|
| head | ISSUE (C4) | `cu/cmd/head.rs:70` slurps. Endless input hangs. |
| grep | ISSUE (C4) | `cu/cmd/grep.rs:54` slurps. Flags OK (`-bchiLlnsv`, `-e`, `-f`). |
| sed | ISSUE (C4) | `cu/cmd/sed.rs:149-158` slurps. Commands OK; `-g`/`-l` absent (minor). |
| uniq | ISSUE (C4) | `cu/cmd/uniq.rs:34` slurps. |
| tr | ISSUE (C4) | `cu/cmd/tr.rs:47` slurps. |
| awk | ISSUE (C4 + subset) | `cu/cmd/awk.rs:1725` slurps. The language is a subset (`:1-7`): no `function`, `getline` (any form), `system()`, `close()`, `match()`, `ENVIRON`, `ARGV` or `SUBSEP`. Real Plan 9 rc/bin scripts use these. The `\|` output pipe runs `rc -c` (`:1323`), which is correct. Harvey: `H/awk/`. |
| ed | ISSUE (C4) | `cu/cmd/ed.rs:602-607` reads the whole script before running any command, so interactive editing shows nothing until ^D. No `!cmd` shell escape. Harvey `H/ed.c` is line-interactive. |
| bc | ISSUE (C4) | `cu/cmd/bc.rs:708` slurps and is not interactive. Harvey `H/bc.y` compiles and pipes to a forked `dc`; r9 is standalone (acceptable), but needs to be interactive. |
| dc | ISSUE (C4) | `cu/cmd/dc.rs:326` slurps and is not interactive. |
| sort | OK | Needs EOF anyway. Flags cover Harvey's set. |
| tail | OK | Minor: `+n` on a pipe waits for EOF; `-f` re-reads the whole file every 100 ms (`cu/cmd/tail.rs:90-103`). Harvey seeks and polls every 1 s. |
| cat (standalone) | OK | Streams in 16 KiB blocks; status string via `exit`. |
| wc (standalone) | OK | Output `%7` columns match `H/wc.c:60-71`. Minor: non-UTF-8 file names are converted lossily. |
| echo (standalone) | OK | One write per invocation, so `echo kill >/proc/N/note` is a single write. `-n` matches. |
| ls (standalone) | OK | `-l` columns (`%M %C dev uid gid len time`), `-q` qids, the 13 donor flags and DMAPPEND/DMEXCL/DMTMP are handled correctly through `MetadataExt`. Minor: `asciitime` uses UTC with no `timezone` (`ls/src/lib.rs:536`); Harvey's `ctime` is local time. |
| cmp, comm, join, look, md5sum, sha1sum, sum, strings, xd, split, bsplit, seq, fmt, pr, col, mc, basename, cal, ascii, unicode, factor, primes, freq, histogram, random, iconv, fortune | OK | Output formats spot-checked. Minor flags that are accepted but do nothing, in one line: `pr -t -d -f -m -s -w`, `look -b -t`, `split -x -i` (no regex split `-e`), `fmt` ignores `-i` edge cases, `xd` lacks `-u`/`-a`/`-s`. Not substantive. |
| diff | ISSUE (minor) | `cu/cmd/diff.rs:1-6` lacks `-e` (ed script), `-f`, `-n` and `-c`, all in `H/diff/main.c:190-193`. Scripts that rely on `diff -e` (replica-style) fail with usage. |
| units | ISSUE (minor) | A built-in table only (`cu/cmd/units.rs:1-4`). It never reads `/lib/units`, as `H/units.y:290` does. |
| calendar | ISSUE (minor) | The default file is `/lib/calendar` (`cu/cmd/calendar.rs:50`); Harvey uses `/usr/$user/lib/calendar` (`H/calendar.c:84`). |
| p | ISSUE (minor) | `cu/cmd/p.rs:1-4`: never opens `/dev/cons` and does not page; it writes form feeds instead. Harvey `H/p.c:20-83` reads commands from `/dev/cons`, including `!cmd`. It also slurps its input. |
| idiff | ISSUE (minor) | `cu/cmd/idiff.rs:1-4`: not interactive. Harvey uses `/tmp` ORCLOSE temporary files and console prompts. |
| date | OK | `-n`/`-u`, the `ctime` form and the `timezone` env / `/env/timezone` / `/adm/timezone/local` chain all match `H/date.c`. |

### rc (standalone): OK
- Builtins match Harvey: `cd whatis eval exec exit shift wait . finit flag rfork`.
- `/env` is used as raw files with `fn#` (`rc/src/env.rs`). rcmain is identical to Harvey's: `xtask/fixtures/root/rc/lib/rcmain` matches `harvey/rc/lib/rcmain` byte for byte.
- `<{}` uses `/fd/N` (`rc/src/interp.rs:1257-1277`), and the boot namespace binds `#d /fd`.
- Children are created through `os::r9::fork`, not `Command::spawn`. Command input is read unbuffered, one byte at a time.
- The one divergence: `rfork m` (RFNOMNT) is refused by name (`rc/src/builtins.rs:460-466`) because the kernel lacks RFNOMNT. That is a kernel gap; note it for `auth/none`-style scripts.

## Cross-references for kernel and std work (not tool bugs)
- **std:** `File::set_times` / `fs::set_times` → wstat (fixes C2, cp/mv/fcp `-x`).
- **std:** `fs::rename` should refuse a `new` whose parent differs from the source directory, as protection for C1.
- **std:** `post_service` needs a non-ORCLOSE, 0666 option for `srv`-style persistent posts (C5).
- **std:** `Permissions::set_mode` replaces the whole word. Callers that mean "permission bits" must keep DMDIR/DMAPPEND/DMEXCL (C8).
- **Kernel** (owner approval required):
  - devproc `ns` file (C9)
  - ctl `kill` verb, plus the real user in `status` (C10)
  - real time and memory fields in `status` (for ps)
  - RFNOMNT (rc `rfork m`)
