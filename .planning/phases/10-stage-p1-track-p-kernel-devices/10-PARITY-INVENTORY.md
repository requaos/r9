# Phase 10 — Harvey Devtab Parity Inventory (KDEV-01)

**Scope.** The six non-network kernel devices of Stage P1: `#c` (`devcons`),
`#d` (`devdup`), `#e` (`devenv`), `#s` (`devsrv`), `#|` (`devpipe`) and
`#p` (`devproc`).  `#I` (`devip*`) is **not** part of this phase's work; it
is recorded in the deferred section only and no `devip*` file is modified.

**Reference.** Harvey at the flake-pinned revision
`c697666ba315f137ca2fd11768f835d04bd9f018` (`flake.lock`, input `harvey`).
The C read for this inventory is
`sys/src/9/port/dev{cons,dup,env,srv,pipe,proc}.c` and, for the deferred
section, `sys/src/9/ip/devip.c`.  The lazy flake store tree was not realised
in this environment, so the same revision was read from the local checkout
at `/Users/neilskinner/code/harvey` after verifying
`git log -1 == c697666ba`; the pinned and local trees are the same commit.

**r9 sources.** `port/src/devcons.rs`, `devdup.rs`, `devenv.rs`, `devsrv.rs`,
`devpipe.rs`, `devproc.rs`; tests in `port/tests/kdev_parity.rs` (this phase)
and the pre-existing per-device suites.

**Status legend.**

| Status | Meaning |
|---|---|
| `PARITY` | r9 already matches Harvey's observable behaviour. |
| `PARITY (closed)` | A gap existed and was closed in this phase; the test is named. |
| `GAP` | Missing or divergent and **not** closed — none remain in the six devices except the deferred register below. |
| `INTENTIONALLY-DIFFERENT` | Deliberate r9 divergence, with the reason. |
| `DEFERRED` | Blocked by a boundary named exactly below (pinned test, arch hook surface, or Phase 6 ownership). |

**Boundary used throughout.** This phase's worktree diff is limited to
`port/src/dev{cons,dup,env,srv,pipe,proc}.rs`, `port/tests/kdev_parity.rs`
and this file.  Two committed tests pin the *exact* device file sets:
`port/tests/namespace_test.rs` (`CONS_FILES`, 13 `#c` names, used by the
union-listing test) and `port/tests/devproc_test.rs` (the per-pid listing is
exactly `args, ctl, note, status`).  Consequently no *new* file may be added
to `#c` or `/proc/<pid>` in this phase without breaking a committed test
that the diff boundary forbids editing.  Those additions are in the deferred
register with that reason, not silently dropped.

---

## 1. `#c` — `devcons` (`devcons.c` 1,353 lines)

### 1.1 File surface

Harvey `consdir` (`devcons.c:604-629`); r9 `FILES` (`devcons.rs`).

| File | Harvey qid / mode / length | r9 qid / mode / length | Status |
|---|---|---|---|
| `.` | `Qdir`, `DMDIR\|0555`, 0 | root listing, no dot entry | `INTENTIONALLY-DIFFERENT` — r9's directory listings omit `.`/`..` device-wide; no in-tree reader consumes them. |
| `bintime` | `Qbintime`, 0664, 24 | `QID_BINTIME`, 0664, 24 | `PARITY` |
| `cons` | `Qcons`, 0660, 0 | `QID_CONS`, 0666, 0 | `INTENTIONALLY-DIFFERENT` — single-user collapse: r9's open path does not run `devpermcheck`, so 0660 would advertise an unenforced write restriction; the permissive 0666 is kept and documented. |
| `consctl` | `Qconsctl`, 0220, 0 | `QID_CONSCTL`, 0664, mode word | `INTENTIONALLY-DIFFERENT` — r9 additionally serves the current mode word on read (a host-test pin) and records `ctlpon`/`ctlpoff` as deferred with the Ctrl-P debugger. |
| `cputime` | `Qcputime`, 0444, `6*NUMSIZE` | absent | `DEFERRED` — six per-proc times are not on the `ProcHooks` surface; adding them is an arch-file edit (outside the boundary).  Adding the file also changes `CONS_FILES`. |
| `drivers` | `Qdrivers`, 0444, 0 | absent | `DEFERRED` — the port crate has no devtab name table to enumerate, and the file changes `CONS_FILES`. |
| `hostdomain` | `Qhostdomain`, 0664, `DOMLEN` (48) | absent | `DEFERRED` — no auth-domain model in r9 (`auth.c:143-156`), and the file changes `CONS_FILES`. |
| `hostowner` | `Qhostowner`, 0664, 0 | `QID_HOSTOWNER`, 0664, stored length | `PARITY (closed)` — the unset read now answers the donor's `eve` default (`glenda`) instead of EOF; the write gate and 128-byte bound already matched.  Test: `devcons_parity_time_hostowner_user_pid_swap`. |
| `kmesg` | `Qkmesg`, 0440, ring | absent | `DEFERRED` — the console log (`kmesgputs`, `devcons.c:102-135`) belongs to `port/src/console.rs`, outside the file boundary; the file also changes `CONS_FILES`. |
| `kprint` | `Qkprint`, `DMEXCL\|0440`, 0 | absent | `DEFERRED` — exclusive console reader; `console.rs` owns the output sink and exclusive-open state, outside the boundary.  (This is the `DMEXCL` file the phase brief mentions; Harvey's `devsrv` has no `DMEXCL`.) |
| `null` | `Qnull`, 0666, 0 | `QID_NULL`, 0666, 0 | `PARITY` — read EOF, write consumed. |
| `osversion` | `Qosversion`, 0444, `"2000"` | absent | `DEFERRED` — file-set pin (`CONS_FILES`). |
| `pgrpid` | `Qpgrpid`, 0444, `NUMSIZE` | absent | `DEFERRED` — the calling pgrp id is not on `PID_HOOK`; adding it is an arch hook edit, and the file changes `CONS_FILES`. |
| `pid` | `Qpid`, 0444, `NUMSIZE` (12) | `QID_PID`, 0444, decimal digits | `PARITY` for the served value; the **padding** is `INTENTIONALLY-DIFFERENT` — r9 serves unpadded decimal ASCII (the committed `devcons_test.rs` pin; libc `getpid` uses `atol`, so the value is identical), while Harvey right-aligns into `NUMSIZE`. |
| `ppid` | `Qppid`, 0444, `NUMSIZE` | absent | `DEFERRED` — parent pid is not on `PID_HOOK`/`ProcInfo`; arch edit + `CONS_FILES`. |
| `random` | `Qrandom`, 0444, 0 | `QID_RANDOM`, 0444, 0 | `PARITY` — non-blocking bytes from the r9 DRBG. |
| `urandom` | absent | `QID_URANDOM`, 0444, 0 | `INTENTIONALLY-DIFFERENT` — r9 extra (D-17); identical to `random` this era. |
| `reboot` | `Qreboot`, 0660, 0 | absent | `DEFERRED` — `halt`/`reboot`/`panic` need the arch reset path; file-set pin. |
| `swap` | `Qswap`, 0664, 0 | `QID_SWAP`, 0664, generated | `PARITY` for the donor's seven `readstr` lines; `INTENTIONALLY-DIFFERENT` for the appended r9 zram/pager/memory-counter lines (r9's MEM-22 diagnostics). |
| `sysname` | `Qsysname`, 0664, 0 | `QID_SYSNAME`, 0664, stored length | `PARITY` — `nil` reads 0, `readstr` offsets, trailing-newline drop, NUL end, `n >= 256` Ebadarg. |
| `sysstat` | `Qsysstat`, 0666, 0 | `QID_SYSSTAT`, 0666, generated | `PARITY` — ten `NUMSIZE` fields per online CPU; a write resets the counts. |
| `time` | `Qtime`, 0664, 78 | `QID_TIME`, 0664, 78 | `PARITY (closed)` — donor `readtime`/`writetime` replaced the accept-and-echo store.  Test: `devcons_parity_time_hostowner_user_pid_swap`. |
| `user` | `Quser`, 0666, 0 | `QID_USER`, 0666, current length | `PARITY (closed)` — mode and `userwrite` (exactly `"none"`) implemented.  Test: `devcons_parity_time_hostowner_user_pid_swap`. |
| `zero` | `Qzero`, 0444, 0 | absent | `DEFERRED` — file-set pin (`CONS_FILES`). |
| `config` | `Qconfig`, 0444, 0 | absent | `DEFERRED` — no `configfile`/plan9.ini model, and the file changes `CONS_FILES`. |

### 1.2 Operations and control verbs

| Operation | Harvey | r9 | Status |
|---|---|---|---|
| `attach` | `devattach('c', spec)` | empty spec only | `PARITY` |
| `walk` | `devwalk` over `consdir` | single component, unknown → `devcons: name not found` | `PARITY` |
| `stat` / root listing | `devstat`/`devdirread`, 41-byte fixed part + 4 strings | same wire shape; `dev` = `DEV_CONS`, uid/gid/muid `glenda` | `PARITY`; timestamps are 0 where Harvey writes `seconds()`/`kerndate` — `INTENTIONALLY-DIFFERENT` (no wall-time in the port stat writer; statcheck ignores it). |
| `Qcons` read | cooked/raw line discipline; `\b`, `^U`, `\n`, `^D`, DEL interrupt; blocks | same (bounded queue, DEL note to console readers), echo at drain | `PARITY` in observable shape; deltas recorded in the module header (echo timing, 4 KiB queue, Ctrl-P deferred). |
| `Qcons` write | `putstrn0`, `\n`→CRLF on serial | `console::write_bytes` | `PARITY` |
| `Qnull` read/write | 0 / n | 0 / n | `PARITY` |
| `Quser` read | `readstr(up->user)` | current-user hook | `PARITY` |
| `Quser` write | exactly `"none"`, else Eperm | same | `PARITY (closed)` |
| `Qhostowner` read | `readstr(eve)` | stored, or `glenda` default | `PARITY (closed)` |
| `Qhostowner` write | `iseve`, `1..127`, then store **and rename the writer** | `iseve`, `1..127`, store; rename **not** ported | `PARITY (closed)` for gate/bound; rename is `INTENTIONALLY-DIFFERENT` — the committed `devcons_test.rs` pins fail-closed behaviour and no in-tree writer exists. |
| `Qtime` read | `readtime`: secs, nsec, ticks, fasthz in 12/22/22/22 fields | same | `PARITY (closed)` |
| `Qtime` write | `iseve`, `n < 13`, `strtol(...,0,0) > 0`, `todset(i*1e9,0,0)` | same through `Adjust::Nanoseconds` | `PARITY (closed)` |
| `Qbintime` read | 24/16/8/0 whole numbers, native order, offset not moved | same | `PARITY` |
| `Qbintime` write | `'n'`, `'d'`, `'f'`; `iseve`; unknown letter silently ignored; returns `n-1` | same commands; unknown letter Ebadtimectl; returns the command's bytes | `INTENTIONALLY-DIFFERENT` — the committed `devcons_test.rs`/`tod.rs` tests pin the stricter, documented r9 rule. |
| `Qconsctl` write | `rawon`, `rawoff`, `ctlpon`, `ctlpoff` (space-separated prefix scan) | `rawon`/`rawoff`; other words ignored | `INTENTIONALLY-DIFFERENT`/`DEFERRED` — Ctrl-P (`ctlpon`/`ctlpoff`) entry is deferred with the debugger; the prefix scan matches. |
| `Qpid` read | `readnum(offset, ..., up->pid, NUMSIZE)` | unpadded decimal, `readstr` offset | `INTENTIONALLY-DIFFERENT` (padding; see above) |
| `Qsysstat` read | 10 fields × `NUMSIZE` per active CPU | same | `PARITY` |
| `Qsysstat` write | zero the six per-CPU counts | `smp::reset_cpu_counts` | `PARITY` |
| `Qswap` read | seven fixed lines | seven donor lines + r9 extension | `INTENTIONALLY-DIFFERENT` (extension) |
| `Qswap` write | `n >= 256` Egreg; `"start"` kicks; else `iseve`, first byte digit, `strtoul`, `fdtochan` | same bound, same `start`, hostowner check, leading-decimal `strtoul` form; no block device → named refusal | `PARITY (closed)` for the bound/parser; the attach refusal is the recorded Phase 13 boundary.  Test above. |
| `Qsysname` read | `nil` → 0, else `readstr` | same | `PARITY` |
| `Qsysname` write | `offset != 0` Ebadarg; `n <= 0 \|\| n >= 256` Ebadarg; trailing newline dropped; NUL end | same except the offset check | `PARITY`; the offset check is `DEFERRED` — `devcons::write` takes no offset (namec strips it). |
| `Qrandom` read | `randomread` | DRBG read | `PARITY` |
| `Qzero` read | `memset(buf,0,n)` | absent | `DEFERRED` (file-set pin) |
| `Qdrivers` read | `#<dc> <name>\n` per devtab entry | absent | `DEFERRED` (no name table; file-set pin) |
| `Qosversion` read | `"2000"` | absent | `DEFERRED` (file-set pin) |
| `Qreboot` write | `halt`/`reboot`/`panic`, `iseve` | absent | `DEFERRED` (arch reset; file-set pin) |
| `Qconfig` read/write | `configfile` / Eperm | absent | `DEFERRED` (no config file; file-set pin) |

### 1.3 Error mapping (device-local)

| Condition | Harvey | r9 |
|---|---|---|
| unknown walk name | `Enonexist` | `devcons: name not found` |
| directory opened for write | `Eperm` (via `devopen`) | `devcons: directory opens OREAD only` |
| read-only file opened for write | `Eperm` | `devcons: pid/random/urandom are read-only` |
| non-eve 0664 write-open | `Eperm` | `devcons: {bintime,time,sysname} is the hostowner's to write` |
| bad time control | `Ebadtimectl` | `bad time control message` |
| bad `#c/time` seconds | `Ebadtimectl` | `bad time control message` |
| bad `#c/swap` arg | `Ebadarg`/`Egreg` | `devcons: bad arg to swap write` |
| `#c/hostowner` too long/empty | `Ebadarg` | `devcons: bad arg to hostowner write` |
| `#c/sysname` bad bound | `Ebadarg` | `devcons: bad arg to sysname write` |

---

## 2. `#d` — `devdup` (`devdup.c` 146 lines)

| Operation | Harvey | r9 | Status |
|---|---|---|---|
| qid encoding | `(2*fd + is_ctl) + 1` | same | `PARITY` |
| root listing (`dupgen`) | one `N` + one `Nctl` per open fd; skips nil; names decimal | same through the `list` hook | `PARITY` |
| fd-file perm | `perm[f->mode&3]` = 0400/0200/0600 | same | `PARITY` |
| ctl-file perm | 0400 | 0400 | `PARITY` |
| root stat name | `"."` (`DMDIR\|0555`) | `"#d"` | `INTENTIONALLY-DIFFERENT` — r9 names device roots by their registry name; statcheck does not care. |
| `open` directory | `omode != 0` → Eisdir | access == OREAD | `PARITY`; an `OCEXEC`-only dir open is `INTENTIONALLY-DIFFERENT` (namec strips fd-state bits before the device). |
| `open` fd file | `fdtochan(fd, openmode(omode), 0, 1)`; returns the referenced chan; mode must match or target is ORDWR | same | `PARITY` |
| `open` ctl file | opens itself (`f = c`) in any access mode | same | `PARITY` |
| `open` QTAUTH | `c->qid.type & QTAUTH` → Eperm (the *walked* qid is QTFILE, so unreachable) | not checked; also unreachable | `PARITY` |
| `read` ctl | resolve fd, `procfdprint`, `readstr` | same | `PARITY (closed)` — the line now prints the chan's `devno` and the donor's qid.vers width.  Test: `devdup_parity_surface_and_ctl_line`. |
| `read` fd file | panic (unreachable: open returned the target) | loud error | `PARITY` (defensive) |
| `read` root | `devdirread` | stat-wire listing, streaming offset | `PARITY` |
| `write` | Eperm always | `devdup: not writable ...` | `PARITY` |
| `stat` | `devstat`/`dupgen` | same names/permissions/qids | `PARITY` |
| `close` | no-op | no-op | `PARITY` |

Deferred: the dot/dotdot entries (device-wide r9 listing convention).

---

## 3. `#e` — `devenv` (`devenv.c` 440 lines)

| Operation | Harvey | r9 | Status |
|---|---|---|---|
| `attach` | empty, or `"c"` for the config group | empty only; `#ec` errors fail-soft | `INTENTIONALLY-DIFFERENT` — the seeded root group replaces the config-env mechanism this era. |
| `walk` / `envgen` | name → entry, unknown → `Enonexist` | same, current group resolved per op | `PARITY` |
| listing | one entry per env var, insertion order, 0666 | same | `PARITY` |
| root stat | `"#e"`, `DMDIR\|0775`, `eg->vers` | same | `PARITY` |
| `create` | `Eexist` on duplicate, single name `< genbuf` | `Eexist`; single component `<= PATHMAX` | `PARITY`; the bound is `INTENTIONALLY-DIFFERENT` — SCALE-02 replaces the 128-byte genbuf with `PATHMAX`. |
| `open` | key exists; `OTRUNC` empties; non-OREAD needs `envwriteable` (always true for the root group) | same | `PARITY` |
| `OTRUNC` version | bumps `e->qid.vers` **only if a value existed** | was unconditional; now conditional | `PARITY (closed)`.  Test: `devenv_parity_trunc_and_remove_semantics`. |
| `read` | clamp at `e->len`, EOF 0, offset discipline | same | `PARITY` |
| `write` | `n <= 0` 0; `offset > 16300 || n > 16300-offset` Etoobig; zero-gap growth; bumps entry and group vers | same | `PARITY` |
| `remove` | drop entry, **swap the last entry into the hole**, bump group vers | was insertion-order removal; now `swap_remove` | `PARITY (closed)`.  Test above. |
| `close` (`CRCLOSE`) | `envremove` | namec's remove-on-close dispatch | `PARITY` |
| `stat` | name, 0666, value length, entry qid/vers | same | `PARITY` |
| `envcpy` | deep copy, fresh qid paths | same | `PARITY` |

Deferred: `#ec` config group (intentional), dot entries (global).

---

## 4. `#s` — `devsrv` (`devsrv.c` 359 lines)

| Operation | Harvey | r9 | Status |
|---|---|---|---|
| registry | singly linked `Srv` list, qid path sequence | `Vec<SrvEntry>`, sequence | `PARITY` |
| `walk` / `srvgen` | name → service; dotdot `"#s"` 0555 | same; unknown → error | `PARITY` |
| listing | name, owner, perm, qid | same | `PARITY (closed)` — owner is now recorded at create and served as uid/muid (gid `glenda`).  Test: `devsrv_parity_remove_rules_perms_and_posted_fd_guards`. |
| `create` | OWRITE only; Eexist; owner `up->user`; perm `&0777`; `OCEXEC` panic | OWRITE only; Eexist; owner recorded (host default `glenda`); perm `&0777` | `PARITY (closed)` |
| `open` | `Eshutdown` if unposted; `OTRUNC` "srv file already exists"; mode match; `devpermcheck(owner, perm, omode)`; returns the posted chan | same plus `devpermcheck` | `PARITY (closed)` |
| `read` | dir listing only (`isdir`) | dir listing; service-file read errors | `PARITY` |
| `write` (post fd) | `n < 32`; `strtoul`; `fdtochan`; refuses `CCEXEC`, `CRCLOSE`, `QTAUTH`; second post Ebadusefd | `n < 32`; all-digit decimal; refuses `cexec`, `rclose`, `QTAUTH`; second post errors | `PARITY (closed)` for the guards; the all-digit grammar is `INTENTIONALLY-DIFFERENT` — stricter than `strtoul` (no measured caller writes trailing garbage). |
| `remove` | `#s/boot` immortal; eve-owned system service needs eve; personal service needs owner or eve | same | `PARITY (closed)`.  Test above. |
| `close` (`CRCLOSE`) | `srvremove` | namec remove-on-close | `PARITY` |
| `stat` | name, owner, perm, length 0 | same | `PARITY (closed)` |
| `wstat` | change perm/owner/name, owner or eve | absent | `DEFERRED` — `namec` has no wstat dispatch for local devices (STD-02's recorded limit); adding it edits `namec.rs` (Phase 6-active). |
| `DMEXCL` | **not** a devsrv bit | not applicable | `PARITY` — the phase brief's `DMEXCL` file is `#c/kprint` (deferred with `console.rs`). |

---

## 5. `#|` — `devpipe` (`devpipe.c` 423 lines)

| Operation | Harvey | r9 | Status |
|---|---|---|---|
| `attach` | fresh `Pipe`, two queues, `conf.pipeqsize` (32 KiB single CPU / 256 KiB SMP) | fresh `Arc<Pipe>`, two 4 KiB queues | `INTENTIONALLY-DIFFERENT` — the bounded 4 KiB era queue; observable blocking/EOF semantics match. |
| `walk` / `pipegen` | `data`, `data1`; dotdot `"#\|"` 0555 | same; unknown → error | `PARITY` |
| root stat | `"."`, `DMDIR\|0555` | `"#\|"`, `DMDIR\|0555` | `INTENTIONALLY-DIFFERENT` (root naming convention). |
| `open` | dir OREAD only; end bumps `qref`, sets `iounit = qiomaxatomic` | dir OREAD only; end bumps qref, **now sets iounit 64 KiB** | `PARITY (closed)` — `qiomaxatomic` is qio.c's `Maxatomic = 64*1024`.  Test: `devpipe_parity_iounit_stat_qlen_and_close`. |
| `read` | dir listing with `qlen`; end `qread` (blocks empty, EOF on hangup, ignores offset) | same | `PARITY` |
| `write` | end i writes q[1-i]; blocks when full; splits at `Maxatomic`; closed queue posts `"sys: write on closed pipe"` NUser | same queue direction/blocking; closed queue returns an error; no note | `PARITY` for data/blocking; the note is `DEFERRED` — no arch note-post hook in `PipeHooks`. |
| `close` | last close of side i hangs up q[1-i] and closes q[i]; both zero → `qreopen` | same, plus it **clears** the queues on `qreopen` | `INTENTIONALLY-DIFFERENT` — Harvey's `qreopen` retains queued bytes; r9 clears them (pinned by `devpipe_test.rs` as the safer behaviour). |
| `stat` | name, `p->perm`, `qlen(q[side])` | name, 0600, `buf.len()` | `PARITY`; `p->perm` is fixed 0600 because wstat is absent (`DEFERRED` below). |
| `wstat` | eve only; change `p->perm`, uid must be empty, dir Eisdir | absent | `DEFERRED` — `namec` has no wstat dispatch (same reason as `#s`). |
| `qreopen` data retention | retains | clears | `INTENTIONALLY-DIFFERENT` (pinned) |

---

## 6. `#p` — `devproc` (`devproc.c` 1,598 lines)

### 6.1 File surface (`procdir`, `devproc.c:78-98`; default `p->procmode = 0640`, `proc.c:1419`)

| File | Harvey mode / length | r9 | Status |
|---|---|---|---|
| `args` | 0660, 0 | 0444, generated | `PARITY` for the read (exec-recorded argv, empty pre-exec); `DEFERRED` for the 0660/write `setargs` surface — no `set_args` hook, and the mode is pinned to read-only rather than advertising a refused write. |
| `ctl` | `procmode` (0640), 0 | 0640, 0 | `PARITY (closed)` — mode now the donor default; verbs below.  The donor's `p->privatemem` refusal on `ctl` is `DEFERRED` (D-9). |
| `fd` | 0444, 0 | absent | `DEFERRED` — target fd table not on `ProcHooks`; arch edit + `devproc_test.rs` listing pin. |
| `fpregs` | `procmode` (0640), `sizeof(FPsave)` | absent | `DEFERRED` — FP state not on hooks; listing pin. |
| `kregs` | 0440, `sizeof(Ureg)` | absent | `DEFERRED` — kernel register frame not on hooks; listing pin. |
| `mem` | `procmode` (0640), 0 | absent | `DEFERRED` — no memory-IO surface; listing pin. |
| `note` | `procmode` (0640), 0 | 0640, 0 | `PARITY (closed)` for the mode and the `n >= ERRMAX-1` bound; the read arm and the `p->privatemem` refusal are `DEFERRED` (D-9). |
| `noteid` | 0664, `NUMSIZE` | absent | `DEFERRED` — per-proc note id not on hooks; listing pin. |
| `notepg` | `procmode` (0640), 0 | absent | `DEFERRED` — pgrp-note write needs `pgrpnote`/noteid, not on hooks; listing pin. |
| `ns` | 0444, 0 | absent | `DEFERRED` — target namespace not reachable from the hook surface; listing pin. |
| `proc` | 0440, `sizeof(Proc)` | absent | `DEFERRED` — raw proc image; listing pin. |
| `regs` | `procmode` (0640), `sizeof(Ureg)` | absent | `DEFERRED` — saved registers not on hooks; listing pin. |
| `segment` | 0444, 0 | absent | `DEFERRED` — segment table not on hooks; listing pin. |
| `status` | 0444, `STATSIZE` (176) | 0444, generated | `PARITY` for field order/count (12 fields: name, user, state, six times, memory, basepri, pri); `INTENTIONALLY-DIFFERENT` for the fixed-width 176-byte layout — the committed `devproc_test.rs` pins the variable-width line and SCALE-02 allows names past `KNAMELEN`. |
| `text` | `procmode` (0640), 0 | absent | `DEFERRED` — text image chan not on hooks; listing pin. |
| `wait` | 0400, 0 | absent | `DEFERRED` — child wait records are delivered by `await(2)` in r9; listing pin. |
| `profile` | 0400, 0 | absent | `DEFERRED` — profiling not in the port; listing pin. |
| `syscall` | 0400, 0 | absent | `DEFERRED` — syscall trace not in the port; listing pin. |
| `trace` (root file, `procgen`) | 0444, 0 | absent | `DEFERRED` — trace event ring not in the port; listing pin. |

### 6.2 Operations

| Operation | Harvey | r9 | Status |
|---|---|---|---|
| root listing | `procgen`: per live pid, decimal name, `DMDIR\|0555`, `qid.vers = pid` | same; `qid.vers` now the pid | `PARITY (closed)`.  Test: `devproc_parity_qids_ctl_pri_and_note_bound`. |
| root stat | `"#p"` | now `"#p"` | `PARITY (closed)` |
| pid dir stat | decimal pid, `DMDIR\|0555`, `qid.vers = pid` | same | `PARITY (closed)` |
| pid dir listing | args/ctl/fd/.../status (19 files) | args/ctl/note/status (4) | `DEFERRED` — exact set pinned by `devproc_test.rs`; arch data absent for the rest. |
| `open` | dirs OREAD; `note`/`ctl`/`mem` refuse a private proc; `status`/`args`/... nonone | dirs OREAD; status/args OREAD; note/ctl OWRITE | `PARITY` for the files present; the donor's `p->privatemem` refusal is `DEFERRED` (D-9); missing files/verbs are `DEFERRED` below. |
| `status` read | fixed 176-byte fields from `p->text/user/psstate/time/seg/basepri/priority` | 12 whitespace fields in the same order, six times + memory zero | `PARITY` order/count; `INTENTIONALLY-DIFFERENT` widths; the zero time/memory fields are the single-user/no-accounting era (SMP-14 later). |
| `args` read | `procargs`: `%q`-quoted argv, `setargs` form `"text [args]"` | exec-recorded argv space-joined | `PARITY` for simple argv; `INTENTIONALLY-DIFFERENT`/`DEFERRED` for `%q` quoting and `setargs` — the committed test pins the simple form. |
| `note` write | `n < ERRMAX-1`; `postnote(p, 0, msg, NUser)` | now `n < ERRMAX-1`; arch post hook | `PARITY (closed)` bound.  Test above. |
| `note` read | drains the first pending note into the buffer | write-only error | `DEFERRED` — the arch note queue is not exposed for reads. |
| `ctl` write | 27 verbs (`close`, `closefiles`, `fixedpri`, `hang`, `kill`, `nohang`, `noswap`, `pri`, `private`, `profile`, `start`, `startstop`, `startsyscall`, `stop`, `waitstop`, `wired`, `trace`, EDF set, `event`) | `pri`, `fixedpri`, `private`, `noswap`, `waitstop` | `PARITY (closed)` for those five — `pri`/`fixedpri` now carry the donor's `PriNormal`/eve gate, `waitstop` is the r9 exit-wait; the rest are `DEFERRED` (no scheduler/debugger/EDF state on the arch hooks). |
| `ctl` unknown verb | `lookupcmd` Ebadarg | loud `devproc: unknown ctl verb` | `PARITY` |
| `stat` | `devstat`/`procgen` | stat-wire record; status/args lengths computed | `PARITY` |
| `wstat` | `procmode`, uid; owner/eve gate | absent | `DEFERRED` — `namec` has no wstat dispatch. |

---

## 7. Gap-closure ledger (KDEV-01/02/04/05)

Every entry below was RED first (`port/tests/kdev_parity.rs` failed against
the pre-fix device), then fixed in the named module, then GREEN twice.

| # | Device | Closed gap | Status | Test |
|---|---|---|---|---|---|
| C-1 | `#c` | `time` read is Harvey's `readtime` (secs/nsec/ticks/fasthz, 12/22/22/22, length 78); write is `writetime` (hostowner, `n<13`, positive `strtol`, clock adjust) | `PARITY (closed)` | `devcons_parity_time_hostowner_user_pid_swap` |
| C-2 | `#c` | `user` is 0666 and `userwrite` accepts exactly `"none"` | `PARITY (closed)` | same |
| C-3 | `#c` | `hostowner` unset read answers the eve default (`glenda`) | `PARITY (closed)` | same |
| C-4 | `#c` | `swap` write bound is 256 and the fd form is `strtoul`'s leading decimal | `PARITY (closed)` | same |
| D-1 | `#d` | `#d/Nctl` prints the chan's `devno` and the donor's qid.vers width | `PARITY (closed)` | `devdup_parity_surface_and_ctl_line` |
| E-1 | `#e` | `OTRUNC` bumps the entry vers only when a value existed | `PARITY (closed)` | `devenv_parity_trunc_and_remove_semantics` |
| E-2 | `#e` | `remove` swaps the last entry into the hole | `PARITY (closed)` | same |
| S-1 | `#s` | owner recorded at create, served as uid/muid | `PARITY (closed)` | `devsrv_parity_remove_rules_perms_and_posted_fd_guards` |
| S-2 | `#s` | `devpermcheck` on open | `PARITY (closed)` | same |
| S-3 | `#s` | remove rules: `boot` immortal, eve services, personal services | `PARITY (closed)` | same |
| S-4 | `#s` | posted-fd guards: CCEXEC, CRCLOSE, QTAUTH | `PARITY (closed)` | same |
| P-1 | `#\|` | pipe ends carry `iounit = 64*1024` (`qiomaxatomic`) | `PARITY (closed)` | `devpipe_parity_iounit_stat_qlen_and_close` |
| P-2 | `#p` | pid dir/file qids carry the pid in `qid.vers` | `PARITY (closed)` | `devproc_parity_qids_ctl_pri_and_note_bound` |
| P-3 | `#p` | root stat name `"#p"` | `PARITY (closed)` | same |
| P-4 | `#p` | `ctl`/`note` use the donor's `p->procmode` default 0640 | `PARITY (closed)` | same |
| P-5 | `#p` | note writes are bounded `n < ERRMAX-1` | `PARITY (closed)` | same |
| P-6 | `#p` | `pri`/`fixedpri` record and enforce `pri > PriNormal ⇒ hostowner` | `PARITY (closed)` | same |

No `GAP` rows remain for the six devices.  Every unclosed item is in the
deferred register below with its exact blocker.

---

## 8. Deferred register (exact blockers)

**D-1 — Committed file-set pins (the dominant blocker).**
`port/tests/namespace_test.rs` pins `CONS_FILES` (13 `#c` names) as the
union-listing contract, and `port/tests/devproc_test.rs` pins the per-pid
listing as exactly `args, ctl, note, status`.  Adding `cputime`, `drivers`,
`hostdomain`, `pgrpid`, `ppid`, `zero`, `kmesg`, `kprint`, `osversion`,
`reboot`, `config`, or any `/proc` file in this phase would fail those
committed tests, which this phase's diff boundary forbids editing.  These
additions land in the phase that may update the harness tests; their data
sources are also absent (below).

**D-2 — Arch hook surface.**  `devproc::ProcInfo` lends only
`name`, `state`, `args` and `pri`; `devcons` has `PID_HOOK` only.  Fds,
segments, namespaces, note ids, pgrp ids, parent pids and per-proc times
would require new fields on `ProcHooks`/`ProcInfo` or new devcons hooks, and
therefore edits to `x86_64/` and `aarch64/` (`main.rs`, `proc.rs`) — outside
this phase's file boundary and shared with the active Phase 6 work.

**D-3 — `#I` (Phase 6 ownership).**  No `devip*` file is read for change or
modified here.  For completeness, Harvey's `sys/src/9/ip/devip.c` (1,457
lines) is the IP protocol device: the top directory (`arp`, `bootp`, `ndb`,
`iproute`, `ipselftab`, `log`), one directory per protocol
(`clone`, `stats`), and one directory per conversation
(`ctl`, `data`, `err`, `listen`, `local`, `remote`, `status`, and `snoop` for
`ipifc`), with qids packed as
`QID(p,c,y) = (p<<(Logtype+Logconv)) | (c<<Logtype) | y`,
`Logtype=5`, `Logconv=12`, `Logproto=8`.  `clone` allocates a conversation;
`ctl` accepts `connect`, `announce`, `bind`, `ttl`, `tos`, `ignoreadvice`,
`addmulti`, `remmulti`, `maxfragsize` and proto-specific verbs; `data` is the
read/write byte stream; `err` is the error queue; `listen` accepts a
connection; `local`/`remote`/`status` are read-only text.  r9's
`port/src/devip.rs` + submodules already implement that tree over smoltcp
(its module header records the deltas: single stack, owner collapse, dropped
protocols).  `KDEV-03` is therefore tracked to Phase 6's completion; this
phase leaves it untouched.

**D-4 — Console-owned surface.**  `#c/kmesg` (the `kmesgputs` ring) and
`#c/kprint` (`DMEXCL` exclusive reader) need `port/src/console.rs`'s output
path; not in the allowed file set.

**D-5 — Reset/EDF/debugger surfaces.**  `#c/reboot`, `#p` `kill`/`stop`/
`start`/`hang`/`trace`/`profile`/EDF verbs and `#|`'s closed-write note need
arch reset, scheduler, debugger, EDF or note-post paths; none is on the
current hook surface.

**D-6 — wstat.**  `#s`, `#|` and `/proc` `wstat` require a `namec` dispatch
arm that does not exist; `namec.rs` is Phase 6-active and outside the
boundary.  Their stat surfaces still report the donor default modes/owners.

**D-7 — `#c/time` offset check.**  Harvey's `sysname` write rejects
`offset != 0`; r9's `devcons::write(c, buf)` API carries no offset (namec
strips it), so the check is recorded rather than invented.

**D-8 — `#p` status/args formatting.**  The donor's fixed 176-byte
`STATSIZE` status layout and `%q` argv quoting are not adopted: the committed
`devproc_test.rs` pins the exact variable-width line and the raw
space-joined argv, and SCALE-02 permits process names longer than
`KNAMELEN`.

**D-9 — `#p` private-memory enforcement.**  The donor refuses `note`/`ctl`
opens on a proc with `p->privatemem` set (factotum's `private` verb).  r9
records the verb through `set_private` but `ProcHooks` has no getter, so the
refusal cannot be enforced without extending the arch hook surface (D-2).
The port-side recording is the existing, documented degradation; no `/proc`
memory file exists yet to protect.

---

## 9. Verification map

| Requirement | Evidence |
|---|---|
| KDEV-01 inventory committed, seven devices covered | this file, sections 1–8 |
| KDEV-02 `#c #d #e #s #\|` files/semantics | closed ledger C-1..C-4, D-1, E-1..E-2, S-1..S-4, P-1; `kdev_parity.rs`; existing per-device suites green |
| KDEV-03 `#I` `/net` | deferred to Phase 6 (section 8.3) — untouched |
| KDEV-04 `#p` process files | closed ledger P-2..P-6; `procgen`/status/args/ctl/note tests; the file set is the pinned four plus the deferred register |
| KDEV-05 no unsafe in device logic | `port/src/lib.rs` still carries `#[forbid(unsafe_code)]` on all six module declarations; `kdev_parity.rs` uses no `unsafe`; `cargo clippy -p port --all-targets` has 0 errors and 0 undocumented unsafe blocks |

**Commands (run twice consecutively inside `nix develop`):**

1. `cargo test -p port --test kdev_parity`
2. `cargo test -p port --lib`
3. `cargo clippy -p port --all-targets`
4. `cargo xtask build --arch aarch64 --config virtshell`
5. `cargo xtask build --arch x86-64 --config q35cpu`

## 10. Verification record (final tree)

The implementation and suite were committed first at `881b009e`
(`fix(devices): close Harvey parity gaps for #c #d #e #s #| #p`).  Two
complete rounds were then run back to back on that tree inside
`nix develop`:

| Check | Round 1 | Round 2 |
|---|---|---|
| `cargo test -p port --test kdev_parity` | 6 passed, 0 failed | 6 passed, 0 failed |
| `cargo test -p port --lib` | 438 passed, 0 failed, 1 ignored | 438 passed, 0 failed, 1 ignored |
| `cargo clippy -p port --all-targets` | 0 errors | 0 errors |
| `cargo xtask build --arch aarch64 --config virtshell` | rc=0 | rc=0 |
| `cargo xtask build --arch x86-64 --config q35cpu` | rc=0 | rc=0 |

The pre-existing device suites also pass unmodified on the same tree:
`devcons_test` 3, `devenv_test` 2, `devdup_devsrv_test` 6, `devpipe_test`
10, `devproc_test` 1, `namespace_test` 12 — 34 tests, 0 failures.  The
clippy warnings that remain are the tree's pre-existing set (unused
imports/dead code in Phase 6/13 modules); the six device modules add none,
and there is no new `unsafe`.

Diff scope on the phase branch: `10-PARITY-INVENTORY.md`,
`port/src/dev{cons,dup,env,srv,pipe,proc}.rs`, and
`port/tests/kdev_parity.rs` — no `devip*`, `devmnt`, `namec`, `mesh` or
`xtask/manifests` entry.

