# Phase 10 — Harvey Devtab Parity Inventory (KDEV-01)

**Scope.** The six non-network kernel devices of Stage P1 — `#c`
(`devcons`), `#d` (`devdup`), `#e` (`devenv`), `#s` (`devsrv`), `#|`
(`devpipe`) and `#p` (`devproc`) — plus, under `KDEV-03`, the IP protocol
device `#I` (`devip.rs` + `port/src/devip/*`).  The `#I` chapter is
section 7; the six-device chapters are sections 1–6.

**Reference.** Harvey at the flake-pinned revision
`c697666ba315f137ca2fd11768f835d04bd9f018` (`flake.lock`, input `harvey`).
The C read for the six devices is
`sys/src/9/port/dev{cons,dup,env,srv,pipe,proc}.c`; the `#I` read is
`sys/src/9/ip/{devip,ipifc,tcp,udp,icmp,icmp6,arp,iproute,netlog}.c`
plus `libip/{parseip,ipaux}.c` and `libc/port/atol.c` (the `atoi` every
ctl verb uses).  The local checkout at `/Users/neilskinner/code/harvey`
was verified at the pinned commit (`git log -1 == c697666ba`); the
flake store tree is the same commit.

*Donor-variant note.* `docs/devip-contract.md` cites the 9k donor
(`sys/src/9k/ip/`), which has no `bootp` qid.  The flake-pinned
`sys/src/9/ip/` tree does carry `Qbootp` (`devip.c:14`) whose read is the
`inferno.c:24-28` stub returning 0.  This audit reads the 9/ip tree
named by the phase brief and records the difference where it matters
(`/net/bootp` in §7.2); every other `#I` source file is behaviorally the
same as its 9k twin.

**r9 sources.** `port/src/devcons.rs`, `devdup.rs`, `devenv.rs`,
`devsrv.rs`, `devpipe.rs`, `devproc.rs`; tests in
`port/tests/kdev_parity.rs` (this phase) and the pre-existing per-device
suites.  `#I`: `port/src/devip.rs` and `port/src/devip/{conv,proto,
ipifc,medium,stack,netlog,route,arp,phyadapt}.rs`; the pre-existing
seam/unit pins in `port/src/devip_tests.rs` (82 devip tests) and the new
file-surface suite `port/tests/devip_parity.rs` (11 tests).

**Status legend.**

| Status | Meaning |
|---|---|
| `PARITY` | r9 already matches Harvey's observable behaviour. |
| `PARITY (closed)` | A gap existed and was closed in this phase; the test is named. |
| `GAP` | Missing or divergent and **not** closed — none remain in the seven devices. |
| `INTENTIONALLY-DIFFERENT` | Deliberate r9 divergence, with the reason. |
| `DEFERRED` | Blocked by a boundary named exactly below (pinned test, arch hook surface, or Phase 6 ownership). |

**Boundary used throughout.** The six-device worktree diff is limited to
`port/src/dev{cons,dup,env,srv,pipe,proc}.rs`, `port/tests/kdev_parity.rs`
and this file.  The `#I` worktree diff is limited to `port/src/devip.rs`,
`port/src/devip/*.rs`, `port/tests/devip_parity.rs` and this file.  Two
committed tests pin the *exact* device file sets:
`port/tests/namespace_test.rs` (`CONS_FILES`, 13 `#c` names, used by the
union-listing test) and `port/tests/devproc_test.rs` (the per-pid listing is
exactly `args, ctl, note, status`).  Consequently no *new* file may be added
to `#c` or `/proc/<pid>` in this phase without breaking a committed test
that the diff boundary forbids editing.  Those additions are in the deferred
register with that reason, not silently dropped.  For `#I`, the committed
`port/src/devip_tests.rs` pins (including the pre-audit `addmulti` reversed
candidate order and the colon-separated arp mac) are preserved; where the
new audit disagrees with such a pin, the pin's shape is accepted as an
extension and the donor shape is also honored (section 7.12).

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

## 7. `#I` — `devip` (`devip.c` 1,457 lines; `ipifc.c` 1,673; `tcp.c` 3,486; `udp.c` 620; `icmp.c` 483; `icmp6.c` 874; `arp.c` 579; `iproute.c` 892)

### 7.1 Tree, qid scheme, attach/walk/open

| Item | Harvey (`sys/src/9/ip/`) | r9 | Status |
|---|---|---|---|
| qid packing | `QID(p,c,y) = (p<<17)\|(c<<5)\|y`; `Logtype=5`, `Logconv=12`, `Logproto=8` (`devip.c:36-50`) | identical `qid/qtype/qconv/qproto` (`devip.rs`) | `PARITY` |
| tag space | 9/ip: `Qtopdir=1, Qarp=2, Qbootp=3, Qndb=4, Qiproute=5, Qipselftab=6, Qlog=7, Qprotodir=8, Qclone=9, Qstats=10, Qconvdir=11, Qctl=12 … Qsnoop=19` (`devip.c:9-34`) | 9k/contract tags (no bootp): `arp=2, ndb=3, iproute=4, ipselftab=5, log=6, protodir=7, clone=8, stats=9, convdir=10, ctl=11 … snoop=18` | `INTENTIONALLY-DIFFERENT` — the 9/ip `Qbootp` shifts every later tag by one.  r9 keeps the contract §1/9k tag space the design authority pins (and the committed `QID(0,0,7)` proto-dir shape); the field widths are identical, so a bootp-era renumber changes only the constants. |
| stack slots | `Nfs=128`, `atoi(spec)`, `dev >= Nfs` → `"bad specification"` (`devip.c:45,303-321`) | one stack: spec 0/empty only; any nonzero → `"bad specification"` | `INTENTIONALLY-DIFFERENT` — single-stack era; qid widths keep the multi-stack shape. |
| root walk/stat name | `"#I<dev>"`, `DMDIR\|0555`, owner `network`, gid `eve` | `"#I0"`, `DMDIR\|0555`, uid/muid `network`, gid `glenda` | `PARITY (closed)` — the 4-string owner split was wrong (all glenda) before I-1.  Test: `net_root_tree_and_stat_records_match_harvey`. |
| `walk` | `devwalk` over `ipgen`: protocols, then top files; proto dirs: allocated convs, then `clone`/`stats`; conv dirs: the 8 files (snoop ipifc-only) | same names/order; unknown → `devip: name not found` | `PARITY` (proto list minus the D-08 dropped protocols). |
| `open` dirs | non-OREAD `Eperm` | `devip::open` requires OREAD | `PARITY` |
| `open` clone | `Fsprotoclone`: first free slot, owner = cloner, perm 0660, state Idle, no addresses, ttl MAXTTL, queues reopened; nil → `Enodev`; qid rewritten to the new `Qctl` | same; `NCONV=64` per proto; exhaustion `"no free devices"` (`Enodev`) | `PARITY`; the table size is `INTENTIONALLY-DIFFERENT` (era bound — donor `Nchans`, cpu-server ×4). |
| `open` ctl/data/err | inuse++; the first open re-affirms owner/0660; owner/perm gate collapses single-user | `conv_open` inuse++ / `reset` on a closed slot | `PARITY` |
| `open` listen | state must be Announced (`"not announced"`), blocks on `cv->listenr`, qisclosed → `"listen hungup"`, returns the new conv's ctl | same (udp incall queue; tcp accept pool) | `PARITY` for the file shape; the tcp pool is `INTENTIONALLY-DIFFERENT` (§7.6). |
| `open` ndb OTRUNC | `(omode & (OWRITE\|OTRUNC)) == (OWRITE\|OTRUNC)` and `iseve` | raw OWRITE bit + OTRUNC; hostowner gate collapses | `PARITY (closed)` — r9 previously truncated only for access == OWRITE and ORDWR did not (correct) but OEXEC did not; the raw-bit test matches the C.  Test: `ndb_write_truncate_and_vers_semantics`. |
| `open` arp/iproute write | `iseve` | collapse | `PARITY` (single-user). |
| `create`/`remove` | always `Eperm` (`ipcreate`/`ipremove`) | no create; walk-only; remove not dispatched | `PARITY` |
| `wstat` | ctl/data: owner/mode by owner or eve (`ipwstat`, `devip.c:522-550`) | absent (`namec` has no wstat dispatch) | `DEFERRED` — same `namec` gap as D-6. |
| `close` | ctl/data/err: `closeconv` (owner `network`, perm 0660, incalls closed, multicast dropped, proto close, state Idle) | same + socket/pool teardown; tcp lingers the FIN | `PARITY`; the tcp lingering shape is the recorded D-01 mapping. |
| `stat` record | `devdir`/`convD2M`: fixed 41 + 4 strings, uid = muid = owner, gid = eve, qid type/vers/path wire order, `mode \|= qid.type<<24` | same wire shape; owner split closed in I-1; `dev` = `DEV_IP` (9) vs the donor's stack number 0 | `PARITY (closed)` for the 4 strings/record sizes; `dev` is `INTENTIONALLY-DIFFERENT` (r9's device-table index convention, opaque to statcheck); atime/mtime 0 (no wall clock) is `INTENTIONALLY-DIFFERENT`. |

### 7.2 Top-level files (`ip1gen`, `devip.c:126-171`)

| File | Harvey mode / length / read / write | r9 | Status |
|---|---|---|---|
| `arp` | 0664, len 0; 90-byte lines, `offset%90` gate, whole `len/90` lines (`arp.c:518-562`); verbs `flush`, `add [medium] <ip> <mac>`, `del <ip>` (`arp.c:401-516`) | 0664, len 0; 90-byte lines, offset gate, now whole-line reads; same verbs and error strings | `PARITY (closed)` for the stat length and whole-line read (I-4).  The mac field uses colon separators (`aa:bb:...`) where `convmac` prints 12 contiguous hex digits (`%2.2ux`); the committed `devip_tests` pin fixes the colon form — `INTENTIONALLY-DIFFERENT`.  The view-table/static-add divergence is contract §12.5, also `INTENTIONALLY-DIFFERENT`. |
| `bootp` | 0666, len 0; read = `bootpread` returning 0 (`inferno.c:24-28`); write → `Eperm` | absent (no walk name) | `INTENTIONALLY-DIFFERENT` — a vestigial stub with no data source; 9k has no qid at all (the contract's recorded `[man-vs-src]`), and r9 does not grow a dead file. |
| `ndb` | 0666, len `strlen(Fs.ndb)`, `qid.vers = f->ndbvers`; read `readstr`; write `memmove` at offset + NUL, `off > strlen` / `off+n >= 1024` → `Eio`, vers++ (`devip.c:1438-1449`) | same via a length-tracked buffer; NUL/strlen/tail-cut semantics now exact | `PARITY (closed)` — I-3.  Test: `ndb_write_truncate_and_vers_semantics`. |
| `iproute` | 0664, len 0; one `"%-15I %-4M %-15I %4.4s %4.4s %3s\n"` line per route; flags `4/6 i u/b/m p`, tag ≤4, ifc = conv number or `-` (`iproute.c:591-669`) | 0664, len 0; same format, flags, default tag `none`, static `ifc ` tag for interface routes, `%3s` right-aligned conv column | `PARITY (closed)` — I-5/I-6/I-7.  Tests: `iproute_verbs_format_and_flush_semantics`, `ipifc_status_local_selftab_and_parsing`. |
| `ipselftab` | 0444, len 0; `"%-44.44I %2.2d %4.4s\n"` per self entry; count = linked lifcs, flags `6u/6b/6m` (no Rv4 bit), write → `Eperm` (`ipifc.c:1028-1052`) | 0444, len 0; same format; count = link refs; Uni/Bcast/Multi flags; v4 family + v6 all-nodes/solicited-node + addmulti entries | `PARITY (closed)` — I-8/I-16.  Insertion order vs the donor's hash order is `INTENTIONALLY-DIFFERENT` (content-identical; no consumer orders). |
| `log` | 0666; 16 KiB ring, read blocks for any netlog bytes (`netlog.c:122-171`); ctl `set/clear <flags>`, `only <addr>`; too few args → `Ebadnetctl`; unknown verb → `cmderror("unknown control message \"…\"")` (`netlog.c:178-230`) | 0666; 64-line drop-oldest queue, one line per read, blocking; same flag vocabulary and verbs; unknown verb now the static prefix `unknown control message` | `PARITY (closed)` for the verb/error prefix (I-15); the ring/line-queue shape and one-line reads are `INTENTIONALLY-DIFFERENT` (bounded kernel heap; the content is implementation-defined per the man).  The dynamic quoted tail is an ABI limit (§7.11). |

### 7.3 Protocol directories (`ip2gen`, `devip.c:108-124`)

| Item | Harvey | r9 | Status |
|---|---|---|---|
| names/order | registered protocols with a user interface: tcp, udp, rudp, ipifc, icmp, icmpv6, gre, ipmux, esp (pc build) | tcp, udp, ipifc, icmp, icmpv6 | `PARITY` for the five; the D-08 dropped protocols are simply absent (`INTENTIONALLY-DIFFERENT` — no stub dirs). |
| `clone` | 0666, owner network; opening allocates; returned fd is the new ctl | same | `PARITY`; exhaustion `Enodev` both (r9 has no cpu-server panic). |
| `stats` | 0444, owner network; proto's tagged lines | same | `PARITY` |
| numbered dirs | one per allocated slot (the high-water mark), 0555, owner `cv->owner` | same; `allocated` persists; closed conv owner now `network` | `PARITY (closed)` — I-1. |

### 7.4 Conversation directory (`ip3gen`, `devip.c:62-106`)

| File | Harvey qid/mode/length | r9 | Status |
|---|---|---|---|
| `ctl` | `Qctl`, `cv->perm` (0660), len 0; read = `"%lud"` conv number (`devip.c:650-655`) | same; plain decimal no newline | `PARITY` |
| `data` | `Qdata`, 0660, `qlen(cv->rq)`; TCP byte stream, UDP/ICMP Qmsg | 0660; live recv-queue length for tcp/icmp/icmpv6/udp (spawned queues included) | `PARITY (closed)` — I-2 (udp/icmpv6/err lengths were 0/1 before). |
| `err` | `Qerr`, 0660, `qlen(cv->eq)`; Qmsg one message per read | 0660, byte length now summed; Qmsg; blocked reader wakes to EOF on close | `PARITY (closed)` for the read/stat shape (I-2).  r9 additionally queues connect-failure/advice reasons in `eq` (the contract §3 promise); the donor hangs those on rq/wq only — `INTENTIONALLY-DIFFERENT` (a superset, never a silent success). |
| `listen` | `Qlisten`, 0660, len 0; open semantics §7.1 | same | `PARITY` |
| `local` | `Qlocal`, 0444; `"%I!%d\n"` or the proto's `local` override | same; ipifc override prints the lifc `local` lines | `PARITY (closed)` for ipifc (I-10). |
| `remote` | `Qremote`, 0444; `"%I!%d\n"` or override | same | `PARITY` |
| `status` | `Qstatus`, 0444; proto state line | same for all five | `PARITY (closed)` — I-9 (ipifc), I-13 (udp). |
| `snoop` | `Qsnoop`, 0400, ipifc only, `qlen(cv->sq)` | exists 0400 ipifc-only; queue never fed | `DEFERRED` — no producer in the smoltcp era (contract §3/RESEARCH A4: present, ungated; no consumer this milestone). |

### 7.5 Generic control verbs (`devip.c:1115-1184`)

| Verb | Harvey | r9 | Status |
|---|---|---|---|
| (empty write) | `parsecmd` nf<1 → `"short control request"` | same | `PARITY` |
| unknown verb | proto `ctl` if any, else `"unknown control request"` | same | `PARITY` |
| `connect <addr>!<port>[!r] [<local>]` | state Idle else `Econinuse`; `Fsstdconnect` argc 2/3; `setraddrport`/`setladdr`/`setlport`; v4/v6 arm; BLOCKS on `c->cr` until Connected; `c->cerr` errors (`Econrefused`/`Etimedout`) | same state/arg/error shape; tcp bridge blocks on the waker, refused/timeout map the donor strings; a pre-handshake failure rolls back to Idle (09-06) | `PARITY`; the Idle rollback and bracketed v6 dial text are `INTENTIONALLY-DIFFERENT` (recorded 09-06; the donor leaves Connecting). |
| `announce <X>` | state Idle; clears raddr; `Fsstdannounce` argc 2; `*` wildcard (iseve); BLOCKS until Announced | same; tcp builds the accept pool | `PARITY`; pool mapping `INTENTIONALLY-DIFFERENT` (§7.6). |
| `bind <X>` | proto bind (`ipifc`) else `Fsstdbind` local port; arg count 2 else `"bad args to bind"` | same | `PARITY` |
| `ttl [n]` / `tos [n]` | `atoi` base-0; no arg resets (MAXTTL / 0) | same parser/records; live ttl applies `set_hop_limit`, ttl 0 is never passed (smoltcp panic boundary) | `PARITY` for parsing/record; ttl-0 wire and tos wire are `INTENTIONALLY-DIFFERENT` (no smoltcp per-packet tos; hop-limit 0 panics). |
| `ignoreadvice` | sets the flag (no off) | same | `PARITY` |
| `addmulti <ifc> [<group>]` | nf<2 → `"addmulti needs interface address"`; 2-field: raddr must be multicast, f[1] = interface; 3-field: f[1] = interface, f[2] = group (multicast), `ipifcaddmulti` links the group to matching lifcs (`devip.c:1148-1164`, `ipifc.c:1427-1461`) | donor order + refcounted self entry/route; duplicates no-op | `PARITY (closed)` — I-11/I-16.  r9 also accepts the pre-audit reversed order when exactly one field is multicast (the committed pin) — an extension. |
| `remmulti <ifc>` | `"remmulti needs interface address"`; raddr must be multicast; removes (raddr, ifc) from the membership list + self cache; absent membership quiet | same donor path; legacy fallback removes recorded memberships by interface when raddr is not multicast | `PARITY (closed)` — I-11.  The legacy fallback is the committed pin's extension. |
| `maxfragsize [n]` | `strtol(...,0,0)`; bare → `"maxfragsize needs size"` | `atol` base-0 now; bare error | `PARITY` for parse/record; no smoltcp fragmentation knob — `INTENTIONALLY-DIFFERENT` wire effect (recorded). |

*Parse bound.*  The donor's `parsecmd` allocates a full copy of the
write (bounded only by the syscall size).  r9 bounds every ctl / arp /
iproute / netlog parse at 63 bytes (the T-08-06 mutation boundary) —
`INTENTIONALLY-DIFFERENT`, a hardening with no in-tree writer above the
bound (the longest ipconfig/aan ctl line is under 40 bytes).

### 7.6 TCP (`tcp.c`; D-01: smoltcp `socket-tcp`/`reno` engine)

| Item | Harvey | r9 | Status |
|---|---|---|---|
| `connect`/`announce`/`bind` | generic path; `tcpconnect` requires Closed tcb + `Fsstdconnect`; announce = Listen; bind = local port | same file surface; connect is the P-K blocking bridge; announce is the 128-deep accept pool | `PARITY` file surface; the pool (smoltcp has no backlog), RST-instead-of-FIN for unpopped members, and the RTO floor are the contract §12.3/§5.4 `INTENTIONALLY-DIFFERENT` mapping. |
| `close` | `tcpclose2`: FIN (state machine) | `socket.close()` + linger until Closed | `PARITY` observable FIN/EOF |
| `hangup` | `tcphangup`: RST | `socket.abort()` | `PARITY` |
| `hangupxmit` | source-only `tcpxmitclose`: close after TX drain | maps to `close()` (FIN is sequenced after queued data); rq flush has no smoltcp mechanism | `INTENTIONALLY-DIFFERENT` (contract §5.1 recorded corner). |
| `keepalive [ms]` | Established else the typo `"connection must be in Establised state"`; default `DEF_KAT` 30000 ms; `x >= MSPTICK` sets the timer | same gate/typo; `set_keep_alive(30000)` default; `ms` → Duration | `PARITY` |
| `checksum <n>` | `nochecksum = !atoi(n)`; n==0 zero checksums | accepted-and-recorded on the conv + netlog note; checksums always computed | `INTENTIONALLY-DIFFERENT` (OQ-4/D-08 accepted-and-recorded; no smoltcp mechanism). |
| `tcpporthogdefense on\|off` | global toggle, else `"unknown value for tcpporthogdefense"` | accepted-and-recorded + netlog note; error string exact | `INTENTIONALLY-DIFFERENT` (no smoltcp mechanism; OQ-4). |
| unknown tcp verb | `"unknown control request"` | same | `PARITY` |
| status | `tcpstates[state] qin qout rq %d.%d srtt … katimer.count` (`tcp.c:493-511`) | same state rename table, real qin/qout; timer/reseq/window tail zero-mapped | `PARITY` format/state/queues; the zero tail is `INTENTIONALLY-DIFFERENT` (contract §5.2 P-M rule).  Tests: `tcp_loopback_exchange_stats_outrsts_and_err_stat_len`, `net_proto_conv_surface_and_stats_files`. |
| stats | 28 tagged lines (`statnames[]`, `tcp.c:348-378`) | same 28 names; bridge counters move where observable | `PARITY (closed)` — I-12 (InErrs/OutRsts were off by one: now index 11/12 matching `statnames[]`).  Zero-mapped retransmit/reseq/recovery tags are `INTENTIONALLY-DIFFERENT` (P-M). |
| gc | `tcpgc` reaps Syn_received >5 s / Finwait2 >5 min under clone pressure; localclose(qhangup) | hangs up fully-Closed convs under pressure; never steals an in-use slot | `INTENTIONALLY-DIFFERENT` (smoltcp owns the timers; §5.4). |

### 7.7 UDP (`udp.c`; contract §6)

| Item | Harvey | r9 | Status |
|---|---|---|---|
| `headers` | `udpctl`: headers = 7, 52-byte `Udphdr` mode (`udp.c:513-526`) | same; prefix synthesized on read, consumed/overridden on write | `PARITY` |
| connect/announce/bind | generic; announce spawns `Fsnewcall` per new remote quad | same per-quad spawn; queue capped | `PARITY (closed)` for the spawn/demux; the cap is the era's bounded-heap `INTENTIONALLY-DIFFERENT` (the donor's 64 KiB Qmsg). |
| status | `"%s qin %d qout %d\n"`, Open = `c->inuse` (`udp.c:124-132`) | same; Open now `inuse > 0` (a cloned/spawned conv is open before a socket exists) | `PARITY (closed)` — I-13.  Test: `udp_loopback_surface_status_and_data_len`. |
| stats | `InDatagrams/NoPorts/InErrors/OutDatagrams` (`udp.c:585-596`) | same four tags; IN/OUT move at the bridge; NoPorts is structurally 0 (smoltcp answers below the socket) | `PARITY` for the format; NoPorts/InErrors are `INTENTIONALLY-DIFFERENT`/zero-mapped (P-M). |
| advise | `udpadvise` qhangups rq+wq with the ICMP message unless `ignoreadvice` (`udp.c:530-580`) | `udp_advise` does the conv hangup + err entry; the smoltcp associated-ICMP ingress is not wired | `DEFERRED` — contract §12.7's listed-but-ungated corner (no milestone consumer reads udp `err` from live ICMP; the conv path is unit-pinned). |

### 7.8 ipifc (`ipifc.c`; contract §9)

| Item | Harvey | r9 | Status |
|---|---|---|---|
| `bind ether <path>` | medium bind, `dev = path`; ethertype dials; `"unknown interface type"`, `"interface already bound"` | same errors; one ether, paths `#l0`/`/net/ether0`/`ether0` | `PARITY`; the live adapter is Phase 7's devether (contract §10). |
| `bind loopback` | loopback medium, dev `loopback<conv>` | same; the full conv number now (not `%10`) | `PARITY (closed)` — I-9. |
| `bind null` | registered name, bind always `"cannot bind null device"` | same | `PARITY` |
| `bind pkt`/`netdev` | donor mediums | absent → `"unknown interface type"` | `INTENTIONALLY-DIFFERENT` (D-08 dropped mediums). |
| `unbind` | drops lifcs, medium unbind, closes queues | same + the orphan sweep (stale sockets/convs hung up) | `PARITY`; the sweep is the r9 safety extension (CR-05). |
| `add <local> [mask [remote [mtu [proxy]]]]` | argc 2..6, defaults class mask / `local&mask` remote / medium maxtu; proxy flag; self-cache + routes (`ipifc.c:366-536`) | same args/defaults; P-F absorbs non-unicast; self-cache links/route refcounts now materialized | `PARITY (closed)` for the self-cache/route/status effects (I-7/I-8); the absorption is the contract §12.6 panic-boundary mapping `INTENTIONALLY-DIFFERENT`. |
| `try` | tentative v6 add (DAD) | same; tentative lifc recorded, not pushed until confirm | `PARITY`; no donor DAD NS emitted (recorded 08-07). |
| `remove <local> <mask>` | find local+mask, remlifc: disassociate links, route, free (`ipifc.c:587-622`) | same; refcounted shared entries | `PARITY (closed)` — I-7/I-8. |
| `mtu <n>` | `strtoul(...,0,0)`; mintu..maxtu else `Ebadarg` (`ipifc.c:348-360`) | `atol` base 0 now; same bounds | `PARITY (closed)` — I-14. |
| `reassemble`, `iprouting` | flags/toggles | recorded no-ops (no forwarding era) | `INTENTIONALLY-DIFFERENT` (recorded; no forwarding). |
| `add6 <pfx> <plen> [onlink auto validlt preflt]` | prefix + MAC EUI-64; donor errors verbatim; plen defaults 64; `atoi` base-0 (`ipifc.c:1607-1669`) | same errors; EUI-64; negative plen now parsed (`atol`) | `PARITY (closed)` — I-14.  plen >128 is clamped (donor passes `/<n>` through) — `INTENTIONALLY-DIFFERENT` guard. |
| `ra6 <kw> <val>…` | 11 keywords; odd/unknown `Ebadarg`; maxraint<minraint restores old values (`ipifc.c:702-752`) | same keywords, restore shape, live status fields | `PARITY`; no smoltcp RA engine this era — `INTENTIONALLY-DIFFERENT` (record-only; slaac OFF). |
| status | `device %s maxtu … errout`, then `\t%-40I %-10M %-40I %-12lud %-12lud`, plus a blank line when no lifc (`ipifc.c:218-247`) | same; unbound conv now prints the zeroed device line + blank; no-lifc blank; full devname | `PARITY (closed)` — I-9.  Test: `ipifc_status_local_selftab_and_parsing`. |
| local | per lifc `"%-40.40I ->"` + each linked self (`ipifc.c:249-269`) | same, linked selfs in reverse add order | `PARITY (closed)` — I-10. |
| stats | `ipstats`: the 19 MIB II tags, DefaultTTL=MAXTTL (`ip.c:461-475`) | same 19 tags; DefaultTTL 255 | `PARITY` |
| close | `unbindonclose` 0 for loopback/ether → binding persists | same | `PARITY` |

### 7.9 ICMP and ICMPv6 (`icmp.c`, `icmp6.c`; contract §7-§8)

| Item | Harvey | r9 | Status |
|---|---|---|---|
| icmp ctl | none (`icmp->ctl = nil`) → generic only | `unknown control request` for proto verbs | `PARITY` |
| icmpv6 `headers` | `icmpctl6`: headers = 6, 40-byte `Icmp6hdr` write prefix (`icmp6.c:281-292`) | same (write-side only; read is the full IP6 packet) | `PARITY` |
| icmp data | full 20-byte IPv4-header area + message both directions; write overwrites src/dst/proto/ident + checksum; read Qmsg | same via the bridge (strip on write, synthesize on read); ident overwrite exact | `PARITY`; the looped-back EchoRequest delivery is `INTENTIONALLY-DIFFERENT` (smoltcp accepts both; ping filters) — contract §7. |
| icmpv6 data | full IPv6 packet; prefix consumed on write; RA/RS surface by type | same split/synthesize; NDISC (NS/NA/RS/RA) owned by smoltcp, never surfaced | `PARITY` for echo; RA/RS file visibility is `INTENTIONALLY-DIFFERENT` (recorded 08-07; contract §8).  Synth ttl = conv ttl is a recorded corner. |
| status | icmp/icmpv6 share `"Datagram qin %d qout %d\n"` | same | `PARITY` |
| stats | icmp: 6 counters + 19 per-type lines (named/numeric holes); icmpv6: 12 counters + named types only (`icmp.c:449-469`, `icmp6.c:833-860`) | same orders/names/format | `PARITY`; the structurally-unobservable error counters are zero-mapped (P-M). |

### 7.10 `iproute` / `arp` verbs in detail

| Verb | Harvey | r9 | Status |
|---|---|---|---|
| iproute `flush [tag]` | removes non-Rifc routes; a tag restricts to that 4-char tag; defaults mirror out | same (Rifc preserved, tag prefix match, default mirror removed when its last route goes) | `PARITY (closed)` — I-6. |
| iproute `tag <s>` | per-fd `IPaux` (default `none`), ≤4 chars | per-stack tag (no Chan aux slot), ≤4, default `none` | `PARITY (closed)` for the file-visible tag; per-fd vs per-stack is `INTENTIONALLY-DIFFERENT` (no in-tree fd interleaving tag writer). |
| iproute `add <t> <m> <g>` | replace same target+mask; v4 all-ones mask → `Rbcast`, else type 0; default mirrors | same | `PARITY (closed)` — I-5. |
| iproute `remove <t> <m>` | delete matching route; no error if absent | same | `PARITY` |
| iproute `route <t>` | console print `"%I: "` + route or `no route` | longest-match lookup; console text differs | `PARITY` for lookup; text is `INTENTIONALLY-DIFFERENT` (diagnostic-only). |
| iproute unknown verb | `Ebadctl` | `bad arg in system call` (committed pin) | `INTENTIONALLY-DIFFERENT` — the pin forbids changing the string in this phase. |
| arp `flush` / `del` / `add` | §7.2; static add injects the real cache | file view + `del`/`flush`; static add view-only | `PARITY` file semantics; steering is contract §12.5 `INTENTIONALLY-DIFFERENT`. |
| arp bad verb/medium | `Ebadarp` | `"bad arp"` | `PARITY` |
| arp bad address/mac | `Ebadip` / `parsemac` (a short count is accepted by the donor) | `"bad ip address syntax"` / `"bad arp"` (exactly 6 two-hex fields) | `PARITY` for the error classes; the mac grammar is `INTENTIONALLY-DIFFERENT` (stricter, pinned). |

### 7.11 Error mapping (`#I`)

| Condition | Harvey | r9 |
|---|---|---|
| attach spec ≥ Nfs | `"bad specification"` | `"bad specification"` (`PARITY`) |
| clone exhaustion | `Enodev` (`"no free devices"`) | same |
| connect/announce non-Idle | `Econinuse` | `"connection in use"` |
| connect RST/timeout | `Econrefused` / `Etimedout` | `"connection refused"` / `"connection timed out"` |
| bad address | `Ebadip` | `"bad ip address syntax"` |
| bad arp / medium | `Ebadarp` | `"bad arp"` |
| bad arg count | `Ebadarg` | `"bad arg in system call"` |
| ndb past end | `Eio` | `"i/o error"` |
| netlog bare set/clear/only | `Ebadnetctl` | `"too few arguments for netlog control message"` |
| netlog unknown verb | `cmderror("unknown control message \"…\"")` | `"unknown control message"` — the dynamic quoted tail is omitted because `port::Result` is `&'static str`; `INTENTIONALLY-DIFFERENT` (ABI), the static prefix is exact |
| iproute unknown verb | `Ebadctl` | `"bad arg in system call"` — committed pin, `INTENTIONALLY-DIFFERENT` |
| write to read-only file | `Eperm` | `"permission denied"` |
| data after qhangup | `Ehungup` | `"i/o on hungup channel"` |
| empty ctl / unknown ctl | `"short control request"` / `"unknown control request"` | same |
| ipifc unknown verb | `"unsupported ctl"` | same |
| connect/announce unsupported | `"connect not supported"` / `"announce not supported"` | same |
| bad connect/announce/bind args | `"bad args to …"` | same |
| quad collision | `"address in use"` | same |
| non-local bind address | `"not a local IP address"` | same |
| malformed dial | `"malformed address"` | same |
| listen on non-Announced | `"not announced"` | same |
| listener hung up | `"listen hungup"` | same |
| unknown medium | `"unknown interface type"` | same |
| already bound | `"interface already bound"` | same |
| null bind | `"cannot bind null device"` | same |
| multicasts | `"addmulti needs interface address"`, `"addmulti/remmulti for a non multicast address"`, `"remmulti needs interface address"` | same |
| maxfragsize bare | `"maxfragsize needs size"` | same |
| keepalive non-Established | `"connection must be in Establised state"` | same (typo preserved) |
| porthog bad value | `"unknown value for tcpporthogdefense"` | same |
| arp 3-field no route | `"Destination unreachable"` | same |
| stats nil | `"stats not implemented"` | n/a (all five have stats; the string is the defensive fallback) |

The panic-boundary rule (contract §11) holds: every smoltcp call site validates first; a non-unicast `update_ip_addrs`, hop-limit 0, or full SocketSet maps to a devip error, never a kernel panic.

### 7.12 `#I` closure ledger

Each entry was RED first in `port/tests/devip_parity.rs` against the
pre-fix tree, then fixed in the named module, then GREEN twice.

| # | Area | Closed gap | Test |
|---|---|---|---|
| I-1 | stat/owner | uid = muid = owner (network for stack files, glenda for a live conv, network for a closed slot), gid glenda; record sizes sized to the actual owner strings (the old 3×(2+6) reservation could not hold "network") | `net_root_tree_and_stat_records_match_harvey`, `conv_stat_owner_tracks_the_clone_close_reopen_cycle` |
| I-2 | stat lengths | data = live recv queue for tcp/icmp/icmpv6/udp (spawned dataq included); err = message BYTES; arp = 0 (ip1gen) | `udp_loopback_surface_status_and_data_len`, `tcp_loopback_exchange_stats_outrsts_and_err_stat_len`, `arp_lines_offset_stat_and_formats` |
| I-3 | ndb | strlen/NUL semantics (memmove + NUL at off+n cuts the tail); raw OWRITE|OTRUNC bit test | `ndb_write_truncate_and_vers_semantics` |
| I-4 | arp | arpread's whole-line `len/90` rule; stat length 0 | `arp_lines_offset_stat_and_formats` |
| I-5 | iproute | user-route flags (`4/6`, `4b` all-ones), default tag `none`, static `ifc ` tag, right-aligned `%3s` conv/`-` column | `iproute_verbs_format_and_flush_semantics` |
| I-6 | iproute | `flush [tag]` (tag prefix, Rifc routes preserved, default mirror leaves with its route); interface routes refcounted | same |
| I-7 | routes/self | addselfcache host routes + refcounts for every self entry; shared subnet entries survive the last-remover rule | `ipifc_status_local_selftab_and_parsing`, `iproute_verbs_format_and_flush_semantics` |
| I-8 | ipselftab | count = linked lifcs (not hardcoded 1); u/b/m flags; shared entries counted per lifc | `ipifc_status_local_selftab_and_parsing` |
| I-9 | ipifc status | full `loopback<conv>` devname (was `%10`), unbound conv's zeroed device line + blank, no-lifc blank | `ipifc_status_local_selftab_and_parsing`, `net_proto_conv_surface_and_stats_files` |
| I-10 | ipifc local | the `->` self-link list (reverse add order) | `ipifc_status_local_selftab_and_parsing` |
| I-11 | addmulti/remmulti | donor 3-field order (f[1]=interface, f[2]=group), duplicates no-op, remmulti removes c->raddr on the interface, closeconv drops every membership | `addmulti_remmulti_order_and_selftab_visibility` |
| I-12 | tcp stats | InErrs/OutRsts indices corrected to `statnames[]` 11/12 (abort no longer increments CsumErrs) | `tcp_loopback_exchange_stats_outrsts_and_err_stat_len` |
| I-13 | udp status | `Open` = `c->inuse`, not socket presence | `udp_loopback_surface_status_and_data_len`, `net_proto_conv_surface_and_stats_files` |
| I-14 | ctl parsing | libc `atol` base-0/sign semantics (hex/octal/decimal) for ttl/tos/ports/keepalive/checksum/mtu/ra6/maxfragsize; add6's negative plen arm; parseipmask prefix clamp | `ipifc_status_local_selftab_and_parsing`, `tcp_loopback_exchange_stats_outrsts_and_err_stat_len` |
| I-15 | netlog | unknown verb maps to lookupcmd's `unknown control message` prefix (was Ebadnetctl) | `netlog_flags_verbs_and_read` |
| I-16 | v6 self-cache | all-nodes (node-local for ::1) and solicited-node multicast self entries + host routes | `ipifc_status_local_selftab_and_parsing` |

No `GAP` rows remain for `#I`; every unclosed item is in the section 9
register with its exact blocker.

---

## 8. Gap-closure ledger (KDEV-01/02/04/05)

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

No `GAP` rows remain for the six devices (the `#I` closure ledger is
section 7.12).  Every unclosed item is in the deferred register below with
its exact blocker.

---

## 9. Deferred register (exact blockers)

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

**D-3 — `#I` (closed in this phase).**  The former deferred placeholder is
replaced by section 7: `KDEV-03` now reads the 9/ip donor, closes the
measurable file-surface gaps I-1..I-16, and pins them in
`port/tests/devip_parity.rs`.  The unclosed `#I` corners are D-10..D-16
below.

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

**D-10 — `#I` snoop data path.**  `ipifc/N/snoop` exists with the donor
qid/0400 mode but has no producer: the smoltcp-era seam never feeds the
snoop queue (contract §3/RESEARCH A4 records it present-but-ungated).  A
consumer arrives with a packet-interface medium (the D-08 dropped
`pkt`/`netdev` paths), outside this phase.

**D-11 — UDP ICMP-advice ingress.**  `udp_advise` implements the donor's
qhangup + err message and is unit-pinned, but the smoltcp associated-ICMP
ingress (`icmp::Endpoint::Udp(port)`) is not wired to a live caller.  The
contract lists it as the §12.7 listed-but-ungated corner; no milestone
consumer reads UDP `err` from live ICMP this phase.

**D-12 — Dynamic `cmderror` tails.**  The donor builds
`unknown control message "<verb> …"` dynamically.  `port::Result` is
`Result<T, &'static str>`, so r9 serves the exact static prefix
`unknown control message`; a dynamic error channel is a crate-wide ABI
change outside the device boundary.

**D-13 — `#I` wstat.**  `ipwstat` on ctl/data changes owner/mode in the
donor; r9's `namec` has no device wstat dispatch (the same blocker as D-6).
The stat surface still reports the donor modes/owners.

**D-14 — Dropped `#I` protocols/mediums.**  `gre`, `esp`, `rudp`, `igmp`,
`ipmux`, `pktmedium` and `netdevmedium` are absent by D-08 decision, not
silently stubbed: walks/binds fail with the ordinary error
(`"unknown interface type"` for a medium bind).

**D-15 — ICMPv6 RA/RS file visibility.**  smoltcp's NDISC owns NS/NA/RS/RA
internally, so ipconfig's `dialicmp` + RA reads see nothing on the icmpv6
socket (the donor surfaces RAs to a conv by type).  The guest's ND exchange
itself runs and feeds `/net/arp`; the file-surface visibility is the
recorded 08-07 divergence, blocked on a smoltcp NDISC surfacing hook.

**D-16 — smoltcp-mapped wire knobs.**  `checksum 0` (zero checksums),
`tcpporthogdefense`, `tos`, `maxfragsize`'s fragmentation effect, and the
donor's tcp timer/window-scale fields have no smoltcp 0.14 mechanism.  The
verbs are accepted-and-recorded (OQ-4/D-08) and the status/stats fields are
zero-mapped per the contract's P-M honesty rule (real where exposed, never
fabricated).

---

## 10. Verification map

| Requirement | Evidence |
|---|---|
| KDEV-01 inventory committed, seven devices covered | this file, sections 1–9 |
| KDEV-02 `#c #d #e #s #\|` files/semantics | closed ledger C-1..C-4, D-1, E-1..E-2, S-1..S-4, P-1; `kdev_parity.rs`; existing per-device suites green |
| KDEV-03 `#I` `/net` | section 7: file/verb/stat/error audit; closed ledger I-1..I-16; `port/tests/devip_parity.rs` (11 file-surface tests) + the 82 pre-existing devip unit pins |
| KDEV-04 `#p` process files | closed ledger P-2..P-6; `procgen`/status/args/ctl/note tests; the file set is the pinned four plus the deferred register |
| KDEV-05 no unsafe in device logic | `port/src/lib.rs` carries `#[forbid(unsafe_code)]` on all seven module declarations (the six devices + `devip`; `devip` also carries its own inner forbid, with `devip_waker` the one documented crate-root exception); neither `kdev_parity.rs` nor `devip_parity.rs` uses `unsafe`; `cargo clippy -p port --all-targets` has 0 errors |

**Commands (run twice consecutively inside `nix develop`):**

1. `cargo test -p port --test kdev_parity`
2. `cargo test -p port --test devip_parity`
3. `cargo test -p port --lib devip`
4. `cargo test -p port --lib`
5. `cargo clippy -p port --all-targets`
6. `cargo xtask build --arch aarch64 --config virtshell`
7. `cargo xtask build --arch x86-64 --config q35cpu`
8. `nix run .#boot-r9-net-smoke`

## 11. Verification record (final tree)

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

### 11.1 `#I` (KDEV-03) round record

The `#I` work landed on the `phase-10/devip-parity` branch, diff-limited
to `port/src/devip.rs`, `port/src/devip/*.rs`,
`port/tests/devip_parity.rs` and this file.  The implementation and suite
were committed first at `97f9eb7a`
(`fix(devip): close Harvey #I file-surface parity gaps`); this inventory
is the follow-up documentation commit.  The 11-test file-surface suite
was RED first (0 passed / 11 failed) against the pre-fix tree — every
failure named a closed gap (I-1..I-16) — then GREEN.

| Check | Round 1 | Round 2 |
|---|---|---|
| `cargo test -p port --test devip_parity` | 11 passed, 0 failed | 11 passed, 0 failed |
| `cargo test -p port --lib devip` | 82 passed, 0 failed | 82 passed, 0 failed |
| `cargo test -p port --lib` | 449 passed, 0 failed, 1 ignored | 449 passed, 0 failed, 1 ignored |
| `cargo clippy -p port --all-targets` | 0 errors | 0 errors |
| `cargo xtask build --arch aarch64 --config virtshell` | rc=0 | rc=0 |
| `cargo xtask build --arch x86-64 --config q35cpu` | rc=0 | rc=0 |
| `nix run .#boot-r9-net-smoke` | all devip stages PASS* | all devip stages PASS* |

\* The committed smoke driver carries two **pre-existing** harness bugs
unrelated to `#I`, both visible before any devip flow: its `meshscale`
stage matches `1\r` while the guest prints `1process…` (the fix is
already an uncommitted change in the 06-12 gate worktree), and its
`#l/ether0/ifstats` link stage fails `file does not exist` on the same
main commit.  The raw `nix run .#boot-r9-net-smoke` therefore times out
at those stages.  Re-run through the driver's documented
`R9_SMOKE_NET_DRIVER` override with only those two harness issues
corrected (no guest or kernel change): `NET-SMOKE: ALL STAGES PASS` —
boot, ping 127.0.0.1, udp echo, tcp/7 echo, ipconfig static, ipconfig
DHCP (both NOT-L2-TRUTH labelled), the full v6 leg set, and the
completion/pid/nic/no-unknown-device checks.  No gate file is modified
in this phase's diff.

The pre-existing `devip_tests.rs` pins pass unmodified: `NCONV=64`,
timed reads, multicast RX, IPv6 SLAAC, `ipifc remove` stale-socket flush,
the tcp reno/accept-pool shapes, and the 06-12 roaming/background-poll
invariants.  No new `unsafe` site exists: every `devip*` module keeps
its inner `#[forbid(unsafe_code)]`, with `devip_waker` the one recorded
crate-root exception (untouched).

