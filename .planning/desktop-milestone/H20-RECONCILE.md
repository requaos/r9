# H20 reconcile: H1 Harvey-review findings against the current code

Date: 2026-12-17. Base: feat/declarative-desktop a8807d0e. Branch docs/h20-reconcile.
Inputs: H1-findings-{A,B,C,D}.md, USERLAND-HARVEY-REVIEW.md, TRACKER.md rows H20.1–H20.11, and the history from `git log a8807d0e --grep='H20\.'` plus later commits per crate (login steps, plumber, sam, cpusrv, H13 ipconfig, H8 draw). Owner decisions applied: MESH-ONLY 2026-12-16 (memory `mesh-only-authority`) and login-decisions 2026-12-16 (#3 hostowner, #6 drop telnetd/rlogind, #7 IMAP/FTP clients stay fail-closed).

## Method and limits

- Each H1 ISSUE was split into one row per distinct defect: every numbered item, every "Also:" bullet and every minor note that names a defect. This produced 351 rows. The 5 corrections to checklist counterpart cells are applied in USERLAND-HARVEY-REVIEW.md and are not counted.
- **FIXED** means the fix was read in the code at a8807d0e, not taken from a commit subject. Each row cites the commit and the file:line where the fix was confirmed.
- **PARTIAL** rows say what remains. **OPEN** rows cite the file:line that still shows the defect.
- **SUPERSEDED** means the defect is made moot by MESH-ONLY, a login decision, or the program being unstaged or retired.
- **WRONG** means the finding itself was mistaken.
- Rows marked "new" or "NEW" are defects found during this check that H1 did not list.
- Nothing was run on target or in QEMU. Fixes that need a live check (mntgen, cs sweep, DHCP lease, cpu gate) are FIXED in code and say "confirm on target" in Remaining.
- Class: **S** = silent data corruption or loss, **SEC** = security, **C** = correctness (does not work, wrong result, hangs), **F** = fidelity (flags, formats, minor divergence).
- Verification was split by batch across five read-only passes. The S-class and headline claims were then re-read directly: tr.rs:85-89, devmnt.rs stat passthrough (Harvey mntstat calls mntdirfix), ftp.rs:480-491 STOR, and the cited commits.

## Summary counts

Per batch:

| Batch | FIXED | PARTIAL | OPEN | SUPERSEDED | WRONG | Total |
|---|---|---|---|---|---|---|
| A (file servers, namespace) | 34 | 3 | 12 | 13 | 2 | 64 |
| B (network, mail) | 43 | 3 | 39 | 17 | 0 | 102 |
| C (coreutils, ls/cat/echo/wc/rc) | 56 | 4 | 35 | 2 | 0 | 97 |
| D (games, guitools, devtools, tar, fstools) | 47 | 0 | 40 | 0 | 1 | 88 |
| **All** | **180** | **10** | **126** | **32** | **3** | **351** |

Per H20 theme. `none` means the row fits no H20.n theme: most are httpd magic programs, cron, time, units and other fidelity items.

| Theme | FIXED | PARTIAL | OPEN | SUPERSEDED | WRONG | Total |
|---|---|---|---|---|---|---|
| H20.1 stdio-9P servers | 23 | 0 | 7 | 0 | 0 | 30 |
| H20.2 daemonise | 9 | 0 | 1 | 0 | 0 | 10 |
| H20.3 /srv lifetime | 11 | 0 | 0 | 1 | 0 | 12 |
| H20.4 staging | 3 | 0 | 2 | 15 | 0 | 20 |
| H20.5 namespace/proc | 13 | 2 | 7 | 0 | 0 | 22 |
| H20.6 security | 12 | 0 | 4 | 13 | 0 | 29 |
| H20.7 networking | 20 | 3 | 17 | 3 | 2 | 45 |
| H20.8 file ops | 20 | 1 | 6 | 0 | 0 | 27 |
| H20.9 streaming filters | 28 | 3 | 13 | 0 | 0 | 44 |
| H20.10 GUI/apps | 26 | 1 | 29 | 0 | 1 | 57 |
| H20.11 dev tools | 13 | 0 | 5 | 0 | 0 | 18 |
| none | 2 | 0 | 35 | 0 | 0 | 37 |
| **All** | **180** | **10** | **126** | **32** | **3** | **351** |

Per class:

| Class | FIXED | PARTIAL | OPEN | SUPERSEDED | WRONG | Total |
|---|---|---|---|---|---|---|
| S | 9 | 0 | 10 | 0 | 0 | 19 |
| SEC | 13 | 0 | 5 | 5 | 0 | 23 |
| C | 123 | 7 | 30 | 13 | 0 | 173 |
| F | 35 | 3 | 81 | 14 | 3 | 136 |
| **All** | **180** | **10** | **126** | **32** | **3** | **351** |

All 10 open S rows are new or corrected findings. Every S defect that H1 listed is fixed: mv (C1), chmod (C7), read (C6), dd, mk -e, tar modes and mp3enc. The open S rows come from verifying those fixes, or from looking past H1's description (for example, the fstools servers are not read-only: they lose writes).

## WRONG findings and corrections to H1

- **A-secstore-5, A-cpu-3, and the fossilsrv/ventisrv/secstored notes:** H1 said std `TcpListener`/`TcpStream` bypass /net. They do not: r9 std announces and dials through /net/tcp (overlay `sys/net/connection/r9.rs:543,561-576`, commit 1be878c0, before H1) and resolves names through /net/cs (cfaad9a8).
- **D9-catclock-2:** the clock never ran 60x fast. It advances one second per four 250 ms ticks. It does start at -h/-m instead of local time, which stays open as D9-catclock-1.
- **Corrections that did not change dispositions:**
  - **D4 mp3dec:** H1 judged it against 9front's stdout contract. Harvey's mp3dec writes to `-o file`, otherwise to /dev/audio, which is what r9 now does.
  - **D13 dossrv/ext2srv/partfs/wikifs:** they are not "read-only". They accept writes into memory and never write back, so they are re-classed as S.
  - **upas/fs:** it posts with `-s`, not `-p`. r9 matches Harvey.
  - **nntpfs:** the Harvey source is cmd/nntpfs.c.
  - **Music suite:** Harvey has jukebox, jukefs, playlistfs, mp3dec and mp3enc under sys/src/games; the checklist called them r9-only. It is corrected now.
- **TRACKER drift:** H20.1–H20.3 and H20.5–H20.11 still say QUEUED, but their fixes merged in 1ad674d5. The H20.3 row still lists the discover /srv write, which fc392af7 fixed. This document is now the open list for H20.

## Top 10 open items

1. **C-kx-2 / C-mv-5 (S, kernel; needs owner approval).** devmnt `stat` copies the server's type/dev unchanged, because nothing like mntdirfix exists (port/src/devmnt.rs:2468-2486). ramfs reports 0/0 and root qid 0, so two ramfs mounts look like the same directory. `mv /n/a/x /n/b/x` then takes the same-directory wstat branch: it deletes the target on the other mount and renames in place, which is the original C1 bug again. The same cause makes du and walk skip distinct directories.
2. **C-tr-2 (S).** tr corrupts a multi-byte rune split across two reads whenever an invalid byte appears earlier in the same read. The whole pending buffer is decoded lossily, including the incomplete tail (coreutils/src/cmd/tr.rs:85-92).
3. **C-cp-3 (S).** The cp/fcp same-file check compares fd2path names, not qid/dev/type. Copying a file onto a bind alias of itself truncates the source (cp.rs:93-104, fcp.rs:66-77).
4. **D13 dossrv/ext2srv/partfs/wikifs (S, unstaged).** Writes are accepted into the in-memory image or tree and never reach the device or directory (fat.rs:318, ext2.rs:663, partfs.rs:177-193, wikifs.rs:238-253).
5. **B-ftpd-5 (S, staged hftpd).** STOR ignores read and write errors and always answers 226 (nettools/src/web/ftp.rs:480-491). CWD is a no-op and LIST ignores its argument. tftpd has the same pattern: it ACKs before the write (ftp.rs:839-841).
6. **C-std-2 (S, std).** `fs::rename` still wstats only the last element of `new`, in `old`'s directory, whatever `new`'s parent is (overlay std/sys/fs/r9.rs:997-1009). mv now guards itself, but any other std caller misplaces files silently.
7. **B-cs-7 (C, new).** r9 cs refuses host `*` (ndb/cs.rs:157-172), and listen passes the cs write error straight up (remote/listen.rs:86-89). While /net/cs is mounted, every `announce tcp!*!port` from listen or listen1 fails. B-cs-5 (no `!attr=value` query, so the sweep's `!ipinfo` fails) and B-cs-4 (no dns fallback) are in the same cs batch.
8. **B-tftpd-1/2 and B-httpd-1/2 (SEC, staged htftpd/hhttpd).** tftpd serves cwd as the caller, with no none, newns or /lib/tftpd. httpd listens on :80 itself and serves cwd as the caller, with no namespace.httpd or becomenone.
9. **Insecure or dead code still reachable (SEC, staging hygiene).**
   - himport is staged: it speaks plain-TCP 9P to 17007 as glenda (B-import-4).
   - hsecstore is staged: it takes the passphrase from argv or env (A-secstore-3).
   - telnetd/rlogind are unstaged, but `nettools telnetd -a` on the arm64 desktop still hands an unauthenticated `none` shell to the caller (remote/telnetd.rs:116-121).
   - The p9cr/cram call sites are still in ftpd and imap4d (fence plan step 4).
   - The unstaged nettools stubs (traceroute, snoopy, ppp…) still exit 0 through the multicall.
10. **A-rio-1/2 (C, desktop).** rio's attach spec `new` cannot create a window (rio/src/windev.rs:724-732), so window(1), wloc and nested rio do not work. The window shell's fds 0/1/2 are rio pipes, not /dev/cons, so `consctl rawon` never reaches stdin (desktop.rs:2894-2898, main.rs:47).

## Prioritised open list by crate, with suggested fix batches

Batches are ordered silent-data-loss first, then security, then correctness, then fidelity. IDs refer to the full table below. Batches marked "owner" need port/src approval.

### Batch R1: silent data loss, userspace (do first)
- **coreutils:**
  - C-tr-2: hold any incomplete trailing sequence even when the chunk has invalid bytes. Also C-tr-3: one U+FFFD per byte, as chartorune does.
  - C-cp-3: samefile by qid/dev/type for cp and fcp, as cp.c does.
- **std overlay:**
  - C-std-2: `fs::rename` refuses a `new` whose parent differs from `old`'s, returning `CrossesDevices`.
  - C-std-4 (PARTIAL): `Permissions::set_mode` keeps DMAPPEND/DMEXCL/DMTMP.
- **nettools:**
  - B-ftpd-5: STOR, RETR and LIST errors become 450/550, and CWD and the LIST path are implemented.
  - B-tftpd-2 Remaining: write before the final ACK.
- **fstools (unstaged, so the exposure is latent):** D13-dossrv-2, D13-ext2srv-2, D13-partfs-2, D13-wikifs-2. Either write through to the device, or refuse writes (EPERM, mount read-only) until write-back exists. Refusing is the one-line safe fix.

### Batch R2: kernel (owner)
- C-kx-2: add a devmnt `mntdirfix` that patches type/dev in stat and dirread replies. It fixes C-mv-5, and du/walk dedup across mounts.
- C-file-3: device stat reports type 0 (port/src/devcons.rs:839 and similar), so `file /dev/cons` blocks. Fill in the device type char. An alternative is a tool-side check of dev.
- C-ps-1: real times and memory in /proc/n/status.
- C-dd-7: an OOM kill shows a wild-PC dump (H20.9-dd-oom-findings §4).

### Batch R3: security and staging hygiene
- **xtask manifests:**
  - Unstage himport (B-import-4) and hsecstore (A-secstore-3).
  - Stage a tcp17009 service for the fixed rexexec, or unstage hrexexec (B-rexexec-4).
  - Remove the dead netip-aan fixture and the aan sweep at xtask/src/main.rs:2392 (B-aan-1).
- **nettools:**
  - Delete the telnetd/rlogind code. login-decisions #6 retired them, but `nettools telnetd -a` still gives a none shell.
  - Make the unstaged stubs exit non-zero (traceroute, snoopy, ppp, pppoe, pptp, pptpd, 6in4, rarpd, aan).
  - B-tftpd-1: become none, run newns, default to /lib/tftpd, add the -r restricted mode.
  - B-httpd-1/2: run under listen with the call on fd 0, then namespace.httpd and becomenone.
- **nettools and upas-tools:** remove the p9cr/cram call sites in ftpd and imap4d (AUTH-LEGACY-FENCE step 4). Both stay fail-closed until MeshCert login exists.
- **coreutils:** remove syscall from the coreutils dispatch, or make it say it is a stub (C-syscall-1 Remaining).

### Batch R4: networking correctness (nettools, upas-tools)
- **cs:**
  - B-cs-7: `*` translates to `ip=*`; listen falls back to the literal on a cs error.
  - B-cs-5: `!attr=value rattr`.
  - B-cs-4: dns fallback.
  - B-cs-2/3/6 (F): `/net/tcp/clone` reply form, one answer per read, services from ndb.
- **dns:** B-dns-2: ndb-form answers. B-dns-3: -s UDP binds `*`.
- **dnstcp, smtpd (and httpd from R3):** take the call on fd 0 under listen (B-dnstcp-1, B-smtpd-1, B-RC2).
- **ipconfig and netio:**
  - B-ipconfig-5: the dhcpwatch renewal daemon.
  - B-ipconfig-7: remove and unbind on the device's own ifc.
  - B-ipconfig-6: `refresh` to cs and dns.
  - B-RC3: hold the clone fd in `NetFs::clone_conv` and the free `clone_conv`.
- **dhcpd:** B-dhcpd-2: declare -s/-l as valued and -f as boolean. B-dhcpd-1 (F): ndb config.
- **No sh on r9 (B-send-1, B-RC5):** upas-tools send.rs:194, auxtools cron.rs:200, fstools pipefs.rs:64 and stub.rs:27 should use /bin/rc.
- **import (B-import-1):** blocked on the owner questions in exportfs-mesh-notes.md:51-76 (aname route or cpusrv).

### Batch R5: coreutils, rc and std correctness
- sed:
  - C-sed-3: queue `r` output like `a`.
  - C-sed-4: `n`/`N` flush the append queue first.
  - C-sed-2: add `-l`.
- dd:
  - C-dd-4: count=0 means unlimited.
  - C-dd-5: conv=noerror skips the bad block and continues.
  - C-dd-6: iseek on stdin.
- ed: C-ed-3: `w` of an empty buffer writes 0 bytes.
- read: C-read-2: fail loudly if dup(0) fails, rather than falling back to the buffered stdin.
- rc: C-rc-1: pass RFNOMNT for `rfork m`. The kernel has had it since c6a816a7.
- std uid/gid wstat, then C-chgrp-1 (PARTIAL), C-cp-2 and C-fcp-2 (-g/-u).
- test: C-test-5: access-style -x and directory -r/-w.
- head and uniq: C-head-2 (no added newline), C-uniq-2 (`%4d `).

### Batch R6: rio, sam, init and cron
- rio:
  - A-rio-1: attach spec `new` creates a window, plus /srv/riowctl.$user.$pid.
  - A-rio-2: rfork RFFDG|RFENVG, then reopen 0/1/2 on /dev/cons.
  - A-rio-3: kbdin.
  - A-rio-4: -i/-k/-s/-f.
  - A-rio-5: B2 plumb, now that the plumber is real.
  - A-rio-6: mark `--stdio` test-only.
- sam: A-sam-1: `-r` over a mesh session.
- init: A-init-5: note handler, and retry a wait that a note interrupted.
- auxtools: A-cron-1/2: a daemon loop and getuser. Cron was never reviewed in H1, so review it fully.

### Batch R7: apps and music (games)
- playlistfs:
  - D1-playlistfs-2: the Harvey four files playctl, playlist, playvol, playstat.
  - D1-playlistfs-3: DMAPPEND, plus OTRUNC to reset.
  - D1-playlistfs-4: blocking playctl reads.
  - D1-playlistfs-5: a player thread.
- jukefs:
  - D2-jukefs-2: a `juke/` root.
  - D2-jukefs-4: real file bodies.
  - D2-jukefs-3: the map database.
- jukebox: D3-jukebox-1: a rio client.
- D9-ana-1: fix the inverted CLI.

### Batch R8: fidelity (any order)
- **guitools:** the D7 accessories (page, vt, stats, winwatch, faces, lens, gview, screenlock, mug, kbmap, vncv, vncs) as rio clients, plus the never-reviewed members listed below.
- **games:** D9-life-1/2/3, D9-blabs-1, D9-catclock-1, D9-festoon-1.
- **nettools:**
  - The httpd magic programs (B-imagemap-1 … B-wikipost-1, B-httpd-3/4).
  - B-webfs-2 (clone tree) and B-ftpfs-3 (remote directory tree).
  - B-inform-1, B-nntpfs-2, B-imap4d-5.
- **devtools:** D10-mk-6 ($NPROC), D-nm-1/2, D-cpp-1/2.
- **coreutils:** C-time-1/2, C-units-1, C-tail-1/2, C-rm-1, C-ps-2, C-kill-3, C-srv-9, C-dd-6, C-p-1, C-idiff-1, C-calendar-1.
- **ls, wc:** C-ls-1 (local time), C-wc-1.
- **auxtools, ramfs, paqfs:** A-none-1, A-ramfs-2, A-paqfs-3/4.
- **fstools:** D13-9660srv-2 (block reads), D13-cdfs-1 (cdfs is not 9660srv), D13-pipefile-1.
- **audiomux:** D-audiomux-1.

## Never reviewed

Every checklist row with a Harvey counterpart was covered by an H1 batch, except two. acme was reviewed separately before H1, as H2. cron was only noted in H1-A as outside the directive's scope; its first look is in this reconcile (A-cron-1/2).

The checklist was built from programs staged under their own names. The H1 batches therefore missed programs that are reachable on a staged image only through a multicall ELF's argv[1] dispatch, and programs in crates that no manifest stages. All of the following have a Harvey (or 9front) counterpart, which was checked to exist.

**Reachable on staged images, never reviewed (55):**
- **auxtools** (staged as `auxtools`, and `hcron` on amd64), 33 programs:
  - 9pcon, antiword, clog, consolefs, cron, data2s, depend, disksim, flashfs
  - getflags, gpsfs, htmlsanitize, lines, mklatinkbd, mouse, msexceltables, mswordstrings
  - olefs, portmap, rdwr, reboot, searchfs, statusbar, stub, timesync
  - usb/audio, usb/disk, usb/ether, usb/kb, usb/print, usb/serial, usb/usbd, which also answer to their bare names audio, disk, ether, kb, print, serial and usbd
  - consolefs, flashfs, gpsfs, olefs and searchfs are file servers, which is the H20.1 risk class. Review them first.
- **nettools** (staged as `/arm64/bin/nettools`), 12 programs: dhcpleases, netstat, con, hayes, xms, xmr, tlsclient, tlssrv, ssh2, hget, webfsget, webcookies.
- **guitools** (staged as `/arm64/bin/guitools`), 10 programs: crop, resample, tweak, getmap, plot, graph, scat, astro, map, abaco. A first look in the D pass found them all to be wrong-program stubs that write PPM or text.

**Built but not staged anywhere, never compared (94):**
- **fstools file servers (12):** cfs, cifs, aquarela, cwfs, fscfs, ramcfs, ratfs, srvold9p, 9nfs, nfs, lnfs, unlnfs. H1-D marked fstools "others" N/A as offline image tools, which is true only for fdisk, prep, mbr, format, mkfs, mkext, exsort, dump9660, mk9660, history and the replica tools.
- **upas-tools (20):** addhash, aliasmail, bayes, deliver, filter, list, marshal, mlmgr, mlowner, msgtok, nedmail, news, pop3, qer, runq, scanmail, smtp, token, unesc, vf.
- **devtools (19):** cb, calls, ar, size, strip, hoc, ratrace, iostats, snap, acid, db, prof, tprof, kprof, ktrace, trace, rdbfs, spin, git (9front). The devtools ELF is staged only under its hcpp, hlex, hmk, hnm and hyacc names.
- **archivetools (19):** gzip, gunzip, bzip2, bunzip2, lzip, compress, uncompress, tarsplit, vac, unvac, vacfs, tarfs, zipfs, cpiofs, v6fs, v10fs, 32vfs, tpfs, tapfs. vacfs and the tapefs family are file servers. The archivetools ELF is staged only as htar.
- **doctools (24):** deroff, dict, eqn, grap, html2ms, htmlfmt, htmlroff, lpdaemon, lpdsend, lpsend, ms2html, p9bitpost, pic, postprint, postreverse, proof, spell, tbl, tcs, text2post, tonet, tr2post, troff, troff2html. H1-D marked them N/A as unstaged, without a Harvey comparison.

Total never reviewed with a counterpart: 149 (55 reachable plus 94 unstaged). H1-C also reviewed about 32 coreutils members that have no checklist row: head, kill, ns, lock, chgrp, file, walk, diff, p, idiff, calendar and others. They are in the table below, but the checklist does not list them.

## Full row table

Theme is normalised to H20.n (`none` = no H20 theme). Path shorthands used in the cells:
- A: paths are under `sys/src/libstd_r9/examples/`.
- B: `nt/` and `N/` = nettools/src, `U/` = upas-tools/src, `P/` = upas/src, `std/` = the overlay std net/connection directory, `9p/` = r9-9p/src, `svc` = xtask/manifests/amd64/services.toml.
- C: `cu/` = coreutils/src, `std/` = the std overlay src.
- D: paths are under `examples/`, except `r9-draw/` = sys/src/lib/r9-draw.

| ID | Program | Harvey ref | Defect | Theme | Class | Disposition | Evidence (commit, file:line) | Remaining |
|---|---|---|---|---|---|---|---|---|
| A-rio-1 | rio | rio/fsys.c:152-170,237-241 | no session /srv/rio.$user.$pid, $wsys, /mnt/wsys | H20.5 | C | PARTIAL | 1a93d8b3; rio/src/desktop.rs:3114-3150 (one posting `rio.<user>.<pid>`), :2885 (`wsys` env), rio/src/main.rs:50-53 (mount /mnt/wsys MREPL, bind -b /dev) | attach spec `new` cannot make a window (windev.rs:724-732 takes only "" or a numeric id), so window(1) and nested rio do not work; no /srv/riowctl.$user.$pid |
| A-rio-2 | rio | rio/wind.c:1355-1373 | shell fd 0/1/2 are rio pipes, not /dev/cons; no RFFDG | H20.5 | C | OPEN | rio/src/desktop.rs:2894-2898 (stdin piped, stdout/stderr to the rio pipe); rio/src/main.rs:47 (RFNAMEG only), :59-60 (exec rc with the inherited fds) | reopen 0/1/2 on /dev/cons after the mount (consctl rawon does not apply to fd 0) |
| A-rio-3 | rio | rio/fsys.c:28-42 | window files cursor/kbdin/screen/text/wdir/wsys missing | H20.5 | F | PARTIAL | 1a93d8b3; rio/src/windev.rs:126-147 (cursor, screen, text, wdir, wsys served) | `kbdin` still missing |
| A-rio-4 | rio | rio/rio.c:134-155 | no -f/-i/-k/-s flags | H20.10 | F | OPEN | rio/src/config.rs:21 (USAGE), :47-56 (only -c/--stdio/--win-shell) | `rio -i riostart`, `-s`, `-k` and `-f` all give a usage error |
| A-rio-5 | rio | rio/rio.c:72,718 (wplumb) | no B2 plumb | H20.10 | F | OPEN | `grep plumb rio/src/*.rs` finds nothing | rio does not send selections to the plumber |
| A-rio-6 | rio | - | `--stdio` WsysFs over stdin/stdout in the shipped USAGE | H20.1 | F | OPEN | rio/src/lib.rs:49-53; rio/src/config.rs:21 | mark it test-only or drop it from USAGE |
| A-sam-1 | sam | sam/sam.c:44-66, io.c:179-210 | no samterm; `sam file` refused; no -r/-R/-t/-s/-a | H20.10 | C | PARTIAL | 174b3d52, 2ab4d05e, fb5a36e6, 18580984; sam/src/main.rs:14-16 (samterm), :94-101 (startup/-R), :49-74 (-a/-t) | `-r machine` is refused (main.rs:65-72) until a mesh session client carries sam |
| A-sam-2 | sam | sam/sam.c error() | -d batch; first error discards everything | H20.10 | C | FIXED | 174b3d52; sam/src/host/mod.rs:264-283 (cmdloop, hiccough prints and continues) | - |
| A-sam-3 | sam | sam/xec.c, cmdtab | missing `! < > \|`, r, f, n, k, D, cd | H20.10 | F | FIXED | 174b3d52; sam/src/host/cmd.rs:70-102 (full CMDTAB) | - |
| A-plumber-1 | plumber | plumb/plumber.c, match.c, rules.c, fsys.c | spool stub: no rules, ports or dispatch | H20.10 | C | FIXED | 81980bfc; plumber/src/rules.rs:738 (readrules), matching.rs:271 (matchruleset), fsys.rs:156-175 (ports made from rules) | - |
| A-plumber-2 | plumber | plumb/fsys.c:206-219, plumber.c:51 | union mount on /mnt; no /srv/plumb.*; no -p | H20.10 | C | FIXED | 81980bfc; plumber/src/main.rs:82-91 (`/env/plumbsrv`, held posting plumb.$user.$pid, MREPL on /mnt/plumb), :39 (-p) | - |
| A-plumber-3 | plumber | lib/profile | termrc `plumber &` races rio | H20.10 | C | FIXED | 9b0a3bd6; xtask/fixtures/desktop/termrc:44-47 (foreground) | - |
| A-plumber-4 | plumber | - | amd64 stages a dead guitools.elf plumber | H20.4 | C | FIXED | c9918332, b6cb8f0b; xtask/manifests/amd64/cpu.toml:344-347 (plumber.elf) | - |
| A-plumb-1 | plumb | plumb/plumb.c:50-93 | not implemented; amd64 dead alias, arm64 none | H20.10 | C | FIXED | b5ddbc05, b6cb8f0b; plumb/src/lib.rs:65-71 (-a -d -i -t/-k -p -s -w), plumb/src/main.rs:23 (opens send); amd64/cpu.toml:337-340, arm64/desktop.toml:110-112 | - |
| A-A0a | authsrv, tcp9902, keyfs, login, passwd, changeuser, wrkey, guard.srv, netkey, readnvram, printnetkey, convkeys*, secuser, debug, warning, as | cmd/auth/*.c | ticket/key tools staged as auxtools.elf with no handler | H20.4 | C | SUPERSEDED | MESH-ONLY 2026-12-16; unstaged by c9918332 (auxtools/src/lib.rs:109-110 asserts tcp9902/hauthsrv resolve to None; no manifest names them); AUTH-LEGACY-FENCE.md:82,91 RETIRE; login replaced by mesh login (c34032dc factotum/src/login.rs, 5528764a fbcons) | do not port |
| A-A0b | rsa*, dsa*, pem*, asn12*, aescbc | cmd/auth/rsagen.c etc. | crypto filters staged but dead | H20.4 | F | SUPERSEDED | c9918332 unstaged them; no identity role under MESH-ONLY 2026-12-16 | not in the image; port later only if ssh/x509 tooling is wanted |
| A-A0c | xtask | - | add a host test that staged multi-call names dispatch | H20.4 | F | FIXED | c32fb404; xtask/src/multicall.rs:100 (check), :298 (test over committed manifests); run from xtask/src/main.rs:3070,3305 | - |
| A-none-1 | none | cmd/auth/none.c:28,38 | `none` (rfork RFENVG\|RFNAMEG + newns none) not implemented | H20.5 | F | OPEN (unstaged) | c9918332 dropped `hnone`; no `none` handler in any crate (grep) | trivial on the now-real newns (auxtools/src/newns.rs:306-322) if a none-user sandbox is wanted |
| A-newns-1 | newns | cmd/auth/newns.c:32,51-54 | dry run: no rfork, no binds | H20.5 | C | FIXED | 002d595c, a5c27a8c; auxtools/src/newns.rs:339-349 (rfork RFNAMEG, SessionNamespace live build for /dev/user) | - |
| A-newns-2 | newns | newns.c:27 | no command prints ops instead of exec rc -i | H20.5 | F | FIXED | 002d595c; auxtools/src/newns.rs:149-151 | - |
| A-newns-3 | newns | newns.c:51-54 | -a (addns) ignored | H20.5 | F | FIXED | 002d595c; auxtools/src/newns.rs:131, :312-313 | - |
| A-newns-4 | newns | newns.c:55-61 | Command::status (lingering wrapper) not exec | H20.5 | F | FIXED | 002d595c; auxtools/src/newns.rs:351 (exec) | - |
| A-newns-5 | newns | newns.c:55-61 | no /bin fallback for unrooted names | H20.5 | F | FIXED | 002d595c; auxtools/src/newns.rs:352-356, :156-158 | - |
| A-secstore-1 | secstore | secstore/secstore.c:495-560 | r9 CLI: -G rejected, -g takes no file, no -p/-r | H20.6 | F | SUPERSEDED | AUTH-LEGACY-FENCE.md:83 (FENCE: re-base on mesh or retire); auxtools/src/cli.rs:316 | still staged as hsecstore (amd64/cpu.toml:256-259, services.toml:552-555); unstage or retire |
| A-secstore-2 | secstore | secstore.c | no -c/-i, -n is not nvram | H20.6 | F | SUPERSEDED | AUTH-LEGACY-FENCE.md:83; nvram is legacy -L (MESH-ONLY 2026-12-16) | - |
| A-secstore-3 | secstore | secstore/util.c:36-70 | passphrase from argv -P or env, not a rawon prompt | H20.6 | SEC | OPEN (fenced) | auxtools/src/cli.rs:325-329 | the leak stays while hsecstore is staged; secstored refuses, so it has no peer. Unstaging closes it |
| A-secstore-4 | secstore | secstore.c ($auth default) | default user hard-coded glenda; server required | H20.6 | F | SUPERSEDED | auxtools/src/cli.rs:320-324; fenced per AUTH-LEGACY-FENCE.md:83 | - |
| A-secstore-5 | secstore | secstore.c (tcp!host!5356) | std TcpStream, not /net and cs | H20.7 | F | WRONG | r9 std TcpStream dials through /net/tcp (1be878c0, which predates H1) and resolves names through /net/cs (cfaad9a8); auxtools/src/cli.rs:331-332 | only the `host:port` syntax differs, which is moot under the fence |
| A-secstore-6 | secstore | secstore PAK+SSL | private framed protocol, not PAK | H20.6 | SEC | SUPERSEDED | MESH-ONLY 2026-12-16 (no PAK; separate password store is FENCE, AUTH-LEGACY-FENCE.md:83) | - |
| A-secstored-1 | secstored | secstored.c:320-399, secstore.h:2 | TcpListener; no -x/-S/-R/-v; no daemonize; root /usr/glenda/secstore | H20.6 | F | SUPERSEDED | 00860726 (it no longer serves at all); MESH-ONLY 2026-12-16 (password services fail closed) | the TcpListener part is wrong anyway: std announces on /net (see A-cpu-3) |
| A-secstored-2 | secstored | secstored.c dologin | no authentication: any peer reads/overwrites/deletes vaults | H20.6 | SEC | FIXED | 00860726; auxtools/src/cli.rs:388-396 (refuses to serve, exit 1) | fail-closed until MeshCert auth |
| A-factotum-1 | factotum | factotum/fs.c:163-181 | no secstore fetch at startup | H20.6 | C | SUPERSEDED | MESH-ONLY 2026-12-16; local passphrase vault replaces secstore (2727caef; factotum/src/main.rs:595-604, `-v`) | - |
| A-factotum-2 | factotum | fs.c:147-158 | -k (re-key nvram) ignored | H20.6 | F | SUPERSEDED | /adm/nvram is legacy, fenced to -L (MESH-ONLY 2026-12-16); factotum/src/main.rs:532 | - |
| A-factotum-3 | factotum | libauthsrv/readnvram.c:29-55 | no #S/sdXX/nvram probe table | H20.6 | F | SUPERSEDED | nvram key read only under -L (factotum/src/main.rs:563-575, 432-445); never extend (MESH-ONLY 2026-12-16) | - |
| A-factotum-4 | factotum | factotum/util.c:674-691 | -u without $user does not prompt | H20.6 | F | SUPERSEDED | login-decisions 2026-12-16 #3 (terminal hostowner = logged-in user, set by mesh login); factotum/src/main.rs:577-579 | - |
| A-factotum-5 | factotum | fs.c:124-129 | -g unsupported | H20.6 | F | FIXED | 2727caef; factotum/src/main.rs:531, :551-556, :279-291 (askuser prompts and writes ctl) | - |
| A-X0 | post helper (ramfs, boot, srv) | lib9p/srv.c:839, cmd/srv.c:216-228 | /srv posting dies with the poster (ORCLOSE held by a parent) | H20.3 | C | FIXED | ef68deeb, 24f517ce, c570325a; r9-9p/src/post.rs:7-33 (Posting::Held by the serving child, or Lasting without ORCLOSE) | - |
| A-ramfs-1 | ramfs | cmd/ramfs.c:197-209,236-246 | -s/-S posting removed when the parent exits | H20.3 | C | FIXED | f2bd3e27, 758cc5d1; ramfs/src/main.rs:56 (postmount::start), :77 (Held 0666 by the child) | - |
| A-ramfs-2 | ramfs | ramfs.c | -u (cap) and -p (private) accepted but no-ops | none | F | OPEN | ramfs/src/main.rs:102; the header (main.rs:11-13) still claims that -p makes memory private | implement -p (private/noswap ctl) or fix the doc |
| A-paqfs-1 | paqfs | paqfs/paqfs.c:247-258 | never daemonizes; blocks the caller | H20.2 | C | FIXED | 418faa8e; paqfs/src/main.rs:67 (postmount::start), :64 (serve_child) | - |
| A-paqfs-2 | paqfs | paqfs.c:256 | mounts MREPL, not MREPL\|MCREATE | H20.2 | F | FIXED | paqfs/src/main.rs:74 | - |
| A-paqfs-3 | paqfs | paqfs.c (-s bool, -S name) | -s takes an optional name | none | F | OPEN | paqfs/src/main.rs:120-127, :136-138 | harmless superset |
| A-paqfs-4 | paqfs | paqfs.c:184-206 | -c cachesize / -M msize parsed and ignored | none | F | OPEN | paqfs/src/main.rs:143-145 | honour -M (msize) at least |
| A-mntgen-1 | mntgen | cmd/mntgen.c:240, lib9p/post.c:27 | never daemonizes (`mntgen /mnt` hangs) | H20.2 | C | FIXED | eae30632, 24f517ce; coreutils/src/cmd/mntgen.rs:176-184, :227-228 | confirm on target (H12 note) |
| A-mntgen-2 | mntgen | mntgen.c:240 | MAFTER\|MCREATE instead of MAFTER | H20.2 | F | FIXED | coreutils/src/cmd/mntgen.rs:179 (MAFTER only) | - |
| A-srv-1 | srv | cmd/srv.c:194-228 | blocks until the server exits; posting is ORCLOSE | H20.2 | C | FIXED | 3a0c3976; coreutils/src/cmd/srv.rs:304-311 (Lasting, no ORCLOSE), :213-217 (returns), :279-289 (no wait on -e cmd) | - |
| A-srv-2 | srv | srv.c:146-151 | three operands do not imply mount | H20.2 | C | FIXED | 3a0c3976; coreutils/src/cmd/srv.rs:107-111 | - |
| A-srv-3 | srv | srv.c:131-145 | default srvname `srv`, mtpt /n/srv | H20.2 | F | FIXED | 3a0c3976; coreutils/src/cmd/srv.rs:94-105 (from the address basename and host) | - |
| A-srv-4 | srv | srv.c | `[net!]host` dial refused | H20.7 | C | FIXED | 3a0c3976; coreutils/src/cmd/srv.rs:127-152 (netmkaddr, dial_target), :291-298 (std dials via /net) | only the net/tcp networks are dialable |
| A-srv-5 | srv | srv.c:160-172 | no reuse of an existing /srv entry; -q means quiet | H20.2 | F | FIXED | 3a0c3976; coreutils/src/cmd/srv.rs:174-181 (reuse/remove), :67-70 (-q = post only) | - |
| A-srv-6 | srv | srv.c amount | no auth (amount) | H20.6 | F | SUPERSEDED | MESH-ONLY 2026-12-16 (no p9any); coreutils/src/cmd/srv.rs:313-325 (plain mount) | could try the sealed MAEAD mount first, as mount(1) does (a55ba191) |
| A-mount-1 | mount | cmd/mount.c:11-27,85-88 | refuses every mount without -n | H20.5 | C | FIXED | 27c2bc16, 078d69fc, a55ba191; mount/src/lib.rs:199-212 (sealed MAEAD first, plain no-afd fallback per PLAIN_FALLBACK :51-57) | - |
| A-exportfs-1 | exportfs | cmd/exportfs/exportfs.c | stub (not_ported) staged over Harvey's | H20.4 | C | FIXED | 9ce01b54, 5e1d217b; exportfs/src/lib.rs:70-92 (Harvey flags; -a/-A/-B/-e/-k/-N refused per MESH-ONLY), main.rs:10-18 (conversation on fd 0); amd64/cpu.toml:166-175 | local and in-channel only, by design |
| A-cpu-1 | cpu | cmd/cpu.c:137,247-258 | `cpu` is a usage printer | H20.10 | C | FIXED | 5d6b4194, 9daee289; cpusrv/src/main.rs:97-100, :115-119; cpusrv/src/client.rs:53 (parse -h/-c/-R), :203-220 (exportfs -m msize) | live check only |
| A-cpu-2 | cpusrv | cpu.c:347,358-360,691-701 | server authenticates only: no session, /mnt/term or rc | H20.10 | C | FIXED | 5d6b4194, f33016a9, b74f94db; cpusrv/src/session.rs:231,342 (mount /mnt/term), :382-383 (cons as 0/1), :401 (cpunote); main.rs:183-213 | - |
| A-cpu-3 | cpusrv | cpu.c (listen) | host-style TcpListener::bind, not /net announce | H20.7 | F | WRONG | r9 std TcpListener announces on /net/tcp and accepts via `listen` (overlay/files/std/src/sys/net/connection/r9.rs:543, :561-576; 1be878c0, which predates H1) | the address is `addr=ip:port`, not a dialstring (cosmetic) |
| A-init-1 | init | cmd/init.c:132-134 | cpurc/rc get a copied ns/env (RFNAMEG\|RFENVG) | H20.5 | C | FIXED | 002d595c; init/src/lib.rs:279-305 (os::r9::fork shares ns/env, RFNOTEG only, then exec) | - |
| A-init-2 | init | libauth/newns.c:187-211 | first failing /lib/namespace line aborts the rest | H20.5 | C | FIXED | 002d595c; init/src/newns.rs:301-335 (each line runs; failures go in the report) | - |
| A-init-3 | init | libauth/newns.c import | `import` always fails (no exportfs) | H20.7 | F | SUPERSEDED | MESH-ONLY 2026-12-16 (no tcp17007/p9any import); init/src/newns.rs:697-705; mesh lines mount sealed instead (a5c27a8c, auxtools/src/newns.rs:275-284) | - |
| A-init-4 | init | init.c:155-160 | exec-failure "sleep forever" missing | H20.5 | F | FIXED | 002d595c; init/src/lib.rs:211-218 | - |
| A-init-5 | init | init.c:118-124,141-150 | no note handler (pinhead); wait interrupted by a note is not retried | H20.5 | F | OPEN | init/src/lib.rs:296-304 (wait Err returns; no notify) | a note to init may kill or stop the rc loop |
| A-boot-1 | boot | 9k/boot/boot.c:144, aux.c:125-138 | /srv/boot removed after the root mount | H20.3 | C | FIXED | d55275b6; boot/src/lib.rs:281-291 (create 0666, no ORCLOSE, fd closed) | - |
| A-cron-1 | cron | cmd/auth/cron.c | not a daemon: one tick and exit without -d | none | C | OPEN | auxtools/src/cli.rs:292-307 | not in the H1 directive scope; still staged as hcron (amd64/services.toml:149-152) |
| A-cron-2 | cron | cron.c | -u defaults to glenda, not getuser | none | F | OPEN | auxtools/src/cli.rs:264 | - |
| B-RC1 | cs, dns, httpfile, webfs, ftpfs, upas fs, nntpfs | ndb/cs.c:295-329, upas/fs/fs.c:236-250 | 9P served on stdio, not pipe + /srv post + mount | H20.1 | C | FIXED | ef68deeb, c570325a 9p/postmount.rs:77-101,205-257; 4b1580d2 nt/ndb/mod.rs:289-297,353-355, nt/web/fs.rs:274-404, nt/web/ftp.rs:614-650; aaa3130a upas/src/main.rs:30-51, upas-tools/src/cli.rs:1079-1111 | per-program details: the other half (ftpfs onward) |
| B-RC2 | rexexec, telnetd, rlogind, ftpd, httpd, dnstcp, imap4d (+smtpd) | aux/listen.c:401-427 (call on fd 0/1/2) | daemons self-listen with std TcpListener instead of running under listen | H20.7 | C | PARTIAL | fixed: b8bfa98c nt/remote/exec.rs:581-632 (rexexec call_pair); ftpd nt/web/ftp.rs:346-365; telnetd/rlogind nt/remote/telnetd.rs:281-296; imap4d upas-tools/src/cli.rs:629-670 (stdio) | still self-listening: dnstcp nt/ndb/mod.rs:762, httpd nt/web/http.rs:561, smtpd upas-tools/src/cli.rs:370 |
| B-RC3 | netio users (ipconfig, dhcp, listen) | ipconfig/main.c:814-817; libc announce.c | the clone fd is closed after clone/announce, so the conv resets on last close | H20.7 | C | PARTIAL | 7b3b6ee9 nt/netio.rs:47-57,139-156 (RealNet open_conv/announce hold the clone); d71b2c52 nt/remote/listen.rs:120-141 (Announced holds ctl) | `NetFs::clone_conv` default (nt/netio.rs:36-43) and free `clone_conv` (:244-251) still close it; used by ipconfig remove/unbind (nt/ip/config.rs:262,279) and ndb clone_path (nt/ndb/mod.rs:811-813); no MockNet last-close mode |
| B-RC4 | std (telnet, hget, smtp, rx, import, ...) | libc 9sys/dial.c csdial | `lookup_host` refuses every name | H20.7 | C | FIXED | cfaad9a8 std/r9.rs:1046-1080 (writes tcp!host!port to /net/cs, reads back); std/r9/cs.rs:29-82 (both reply forms); a286a830 std/r9/cs.rs:18 (NotFound) | names resolve only from ndb, because r9 cs never asks dns (B-cs-4) |
| B-RC5 | listen, rexexec, upas send | rexexec.c:38 (`rc -lc`), listen1.c:117-119 | `sh -c` spawned; r9 has no sh | H20.7 | C | PARTIAL | d71b2c52 nt/remote/listen.rs:617-632 (execs the service); b8bfa98c nt/remote/exec.rs:649-656 (`/bin/rc -lc`) | upas-tools/src/send.rs:194 still defaults to `sh`; also outside B's list: auxtools/src/cron.rs:200, fstools/src/pipefs.rs:64, fstools/src/stub.rs:27 |
| B-cs-1 | cs | ndb/cs.c:251-256,295-329 | stdio 9P; no /srv/cs; no mount on /net/cs; a backgrounded cs eats the console | H20.1 | C | FIXED | 4b1580d2 nt/ndb/mod.rs:289-297 (Held /srv/cs, MAFTER /net), :309-318 (retire), :328-356 | confirm sweep leg on target |
| B-cs-2 | cs | ndb/cs.c:1247-1250,1485 | reply is `tcp!ip!port`, not `/net/tcp/clone ip!port` | H20.7 | F | OPEN | nt/ndb/cs.rs:66-68,187-189 | r9 std (std/r9/cs.rs:49-51) and listen (nt/remote/listen.rs:97) cope; Harvey-format dialers and nettrans-style clone rerooting do not |
| B-cs-3 | cs, dns | cs.c rread (one translation per read); dns.c | all answers returned at once, addressed by offset | H20.7 | F | OPEN | nt/ndb/serve.rs:95-103,117-124 | one record per read |
| B-cs-4 | cs | ndb/cs.c:1416-1427 (dnsiplookup) | unknown hosts never passed to dns | H20.7 | C | OPEN | nt/ndb/cs.rs:157-175 (ndb tuples only) | ask /net/dns; until then RC4 covers ndb names only |
| B-cs-5 | cs | ndb/cs.c `!attr=value rattr` | generic `!ipinfo ...` query missing | H20.7 | C | OPEN | nt/ndb/cs.rs:106-122 (`!ipinfo …` becomes an "unknown service" error); sweep:201 asks `!ipinfo dom=probehost ip` | SVC-FAIL cs expected on target |
| B-cs-6 | cs | ndb/cs.c (tcp=/udp= from ndb) | services come from a hard-coded table | H20.7 | F | OPEN | nt/ndb/cs.rs:13-48,121 | read tcp=/udp= tuples |
| B-cs-7 (new) | cs, listen, listen1 | ndb/cs.c:1276,1376-1383 (`*` → ip=*) | host `*` refused ("no translation for host"), so with /net/cs mounted every `announce tcp!*!port` fails | H20.7 | C | OPEN | nt/ndb/cs.rs:157-172; nt/remote/listen.rs:86-89 (cs write error propagates, no identity fallback) | breaks listen/listen1 (and the sweep's hlisten leg) whenever cs is running; confirm on target |
| B-csquery-1 | csquery | ndb/csquery.c:22,60 | in-process translation from /lib/ndb/local; never opens /net/cs | H20.1 | C | FIXED | 4b1580d2 nt/ndb/mod.rs:413-480 (opens server ORDWR, write, seek, read loop) | — |
| B-csquery-2 | csquery | ndb/csquery.c | `/net/cs` operand taken as a query | H20.1 | C | FIXED | 4b1580d2 nt/ndb/mod.rs:431,457-459 | — |
| B-dns-1 | dns | ndb/dns.c:224,300-335 | only a UDP server; /net/dns and /srv/dns never served | H20.1 | C | FIXED | 4b1580d2 nt/ndb/mod.rs:671-705 (DnsFile via postmount; `-s` adds UDP), :289-297 (Lasting /srv/dns) | — |
| B-dns-2 | dns | ndb/dns.c (`name attr value` ndb form) | answers in RR presentation format (`IN A`), not Plan 9 ndb form | H20.7 | F | OPEN | nt/ndb/dns.rs:156-164,643-651 | the sweep's `*127.0.0.1*` match still passes; Harvey parsers (cs dnsiplookup, ndb tools) do not |
| B-dns-3 (new) | dns | dnudpserver.c:284 (`udp!*!dns`) | `-s` UDP binds 127.0.0.1:53 only | H20.7 | F | OPEN | nt/ndb/mod.rs:685-687 | bind `*` unless -a |
| B-dnsquery-1 | dnsquery | ndb/dnsquery.c:20-30,125 | never mounts /srv/dns | H20.1 | C | FIXED | 4b1580d2 nt/ndb/mod.rs:522-544,570-577 (MBEFORE when /net/dns absent) | — |
| B-dnsquery-2 | dnsquery | ndb/dnsquery.c stdin loop | needs a name operand; ignores stdin | H20.1 | C | FIXED | 4b1580d2 nt/ndb/mod.rs:545-567, :484-499 (bare-name/ptr rules) | — |
| B-dnstcp-1 | dnstcp | ndb/dnstcp.c (run by listen, call on fd 0) | self-binds 127.0.0.1:53 TCP; cannot be a tcp53 service | H20.7 | C | OPEN | nt/ndb/mod.rs:746-789; still staged as hdnstcp cpu.toml:148, svc:219 | serve one call on fd 0/1 |
| B-listen-1 | listen | aux/listen.c:335-357 | no service directory scan or rescan | H20.7 | C | FIXED | d71b2c52 nt/remote/listen.rs:221-258 (scan_entries/findserv), :635-712 (listendir, 60 s rescan) | — |
| B-listen-2 | listen | aux/listen.c:99-102 | operands taken as a shell command; `-a host:port`, default port 7; no -q/-t | H20.7 | C | FIXED | d71b2c52 nt/remote/listen.rs:278-309 (-d/-t/-n/-q/-i, proto operand, /bin/service) | — |
| B-listen-3 | listen | aux/listen.c:401-427 | serial accept loop | H20.7 | C | FIXED | d71b2c52 nt/remote/listen.rs:742-783 (spawn per call) | — |
| B-listen-4 | listen | — | `set_read_timeout` refused by std; error ignored | H20.7 | C | FIXED | d71b2c52 (gone; listen.rs uses /net listen files :145-154) | — |
| B-listen-5 | listen | aux/listen.c:401-427 | `sh -c` with pumped pipes, stderr dropped | H20.7 | C | FIXED | d71b2c52 nt/remote/listen.rs:523-545 (data on 0/1/2), :617-632 (bind /dev/cons, exec) | — |
| B-listen-6 | listen | aux/listen.c:176-192,187,367-375 | foreground; no rfork; no becomenone/newns | H20.7 | SEC | FIXED | d71b2c52 nt/remote/listen.rs:366-397 (detach, return), :512-521,645 (becomenone + newns unless -t); 7ac5caf0 (newns::load Option) | — |
| B-listen1-1 | listen1 | aux/listen1.c:52-135 | takes one call then exits | H20.7 | C | FIXED | d71b2c52 nt/remote/listen.rs:564-591 | — |
| B-listen1-2 | listen1 | aux/listen1.c | dial-string operand ignored (it became the shell command); port 7 | H20.7 | C | FIXED | d71b2c52 nt/remote/listen.rs:321-336,557 | B-cs-7 when cs is mounted |
| B-listen1-3 | listen1 | aux/listen1.c:117-119 | `sh -c`; no fd 0/1/2 handoff; no $net | H20.7 | C | FIXED | d71b2c52 nt/remote/listen.rs:536-543 (0/1/2, `net=`), :431-437,626-628 (/bin retry) | — |
| B-listen1-4 | listen1 | aux/listen1.c | does not become none unless -t | H20.7 | SEC | FIXED | d71b2c52 nt/remote/listen.rs:550-555 | — |
| B-ipconfig-1 | ipconfig | ipconfig/main.c:814-817 | every ctl write reopens ipifc/N/ctl after the clone was closed | H20.7 | C | FIXED | 7b3b6ee9 nt/netio.rs:139-156; nt/ip/config.rs:101-107,147-150 (open_conv held) | N/ctl is still reopened per verb (survives now); Harvey writes through the clone fd (F) |
| B-ipconfig-2 | ipconfig | ipconfig/main.c dhcpquery | DHCP binds on one conv and `add`s on a second | H20.7 | C | FIXED | 7b3b6ee9 nt/ip/config.rs:113-141 (one held conv: bind, `add :: ::`, DORA, remove, lease) | — |
| B-ipconfig-3 | ipconfig | ipconfig/main.c openlisten | DHCP `udp *!68` announce closes the clone; reply conv reset; reader revives an idle conv | H20.7 | C | FIXED | 7b3b6ee9 nt/ip/dhcp.rs:430-445 (held announce, headers mode, one data reader); d69ac782 (devip in-flight close keeps conv) | confirm netip-dhcp lease marker on target |
| B-ipconfig-4 | ipconfig | ipconfig/main.c (-x) | `-x` ignored on the DHCP path | H20.7 | C | FIXED | 7b3b6ee9 nt/ip/config.rs:208-215 | — |
| B-ipconfig-5 | ipconfig | ipconfig/main.c:976-992 | no dhcpwatch; leases never renewed | H20.7 | C | OPEN | nt/ip/config.rs:216-231 (prints lease, returns 0; no renew anywhere in ip/) | daemonised renewal |
| B-ipconfig-6 | ipconfig | ipconfig/main.c:1833-1850 | no `refresh` to cs/dns after the ndb write | H20.7 | F | OPEN | nt/ip/config.rs:137-139,155-157 | write `refresh` to /net/cs and /net/dns |
| B-ipconfig-7 (new) | ipconfig | ipconfig/main.c:659-700 (doremove/dounbind find the dev's ifc) | `remove`/`unbind` write to a freshly cloned conv (closed clone), not the device's interface | H20.7 | C | OPEN | nt/ip/config.rs:258-291 | look up the ifc by device via readipifc |
| B-ipconfig-K | devip (kernel) | 9/ip/devip.c:1310-1316, ipifc.c:272-278 | `first_free` reissues a bound but closed ipifc conv | H20.7 | C | FIXED | 0f757969 port/src/devip/conv.rs:436-446 (`!c.bound`), :333-347 (reset keeps bound); port/src/devip/ipifc.rs:243,300 | — |
| B-import-1 | import | import.c:238,267 | reads one file to stdout; no namespace mount | H20.7 | C | OPEN | nt/remote/exec.rs:44-84 (unchanged) | mesh design in exportfs-mesh-notes.md:51-76 waits on owner questions (aname route vs cpusrv) |
| B-import-2 | import | import.c:304-317 | no `exportfs` dial and no `auth_proxy p9any` | H20.6 | SEC | SUPERSEDED | MESH-ONLY 2026-12-16 (no p9any, no tcp17007 import); exportfs local-only 9ce01b54 | becomes the mesh mount (B-import-1) |
| B-import-3 | import | import.c:194,220-230 | no `impo` negotiation; no aan filter | H20.7 | F | SUPERSEDED | MESH-ONLY 2026-12-16; exportfs-mesh-notes.md:67-68 (drop -E ssl, -p aan, -B) | tree/OK exchange stays in the mesh design |
| B-import-4 (new) | import | — | stub still staged: plain-TCP 9P to 17007 as `glenda` | H20.4 | SEC | OPEN | nt/remote/exec.rs:22-25,65-66; svc:342-345 (himport); GATE-RESCOPE-MESH-ONLY.md:44 marks staging RETIRE, still open | unstage himport |
| B-rexexec-1 | rexexec | ip/rexexec.c:7-39 (auth_proxy p9any) | no authentication | H20.6 | SEC | FIXED | da3b2eb7, 435fc71b (fail closed); b8bfa98c nt/remote/exec.rs:166-196,481-561 (NoiseIk server, REXEC_GROUPS, CRL, capuse) per MESH-ONLY 2026-12-16 | — |
| B-rexexec-2 | rexexec | ip/rexexec.c (run by listen); ndb/common:289-290 | self-listens on 0.0.0.0:17007, the exportfs port | H20.7 | SEC | FIXED | b8bfa98c nt/remote/exec.rs:575-632 (call_pair, fds 0/1); :20 (17009) | — |
| B-rexexec-3 | rexexec | ip/rexexec.c:38 | runs `sh -c`; does not refuse none | H20.6 | C | FIXED | b8bfa98c nt/remote/exec.rs:513-515 (refuse none), :529 (newns), :649-656 (`/bin/rc -lc`, service=rx) | — |
| B-rexexec-4 (new) | rexexec | /rc/bin/service/tcp17009 | no tcp17009 service file, so the fixed rexexec cannot be reached on any image | H20.4 | C | OPEN | only `hrexexec` staged svc:538-541; no tcp17009 in manifests or root-tree | stage a service script, or unstage |
| B-rx-1 | rx | rx.c:69-74 | no authentication | H20.6 | SEC | FIXED | b8bfa98c nt/remote/exec.rs:317-356,375-421 (NoiseIk client, CRL ready check) | — |
| B-rx-2 | rx | ndb/common:290 | dials 17007 instead of rexexec 17009 | H20.7 | C | FIXED | b8bfa98c nt/remote/exec.rs:20,409 | — |
| B-rx-3 | rx, rexexec | rx.c / rexexec.c wire | private protocol; incompatible with Harvey peers | H20.7 | F | SUPERSEDED | MESH-ONLY 2026-12-16 (no p9any peers); sealed record wire nt/remote/exec.rs:202-294 | — |
| B-tcp9902-1 | tcp9902 (authsrv) | auth/authsrv.c | tcp9902→authsrv alias has no dispatch arm | H20.4 | C | SUPERSEDED | c9918332 (authsrv, tcp9902 and the alias unstaged); MESH-ONLY 2026-12-16 (no authsrv) | — |
| B-rip-1 | rip | ip/rip.c | hrip staged but nettools has no `rip` | H20.4 | C | SUPERSEDED | c9918332 (hrip unstaged; no hrip left in xtask/manifests); nt/lib.rs has no rip | unimplemented (unstaged) |
| B-ftpfs-1 | ftpfs | ip/ftpfs/ftpfs.c:97-100,189 | 9P on stdio; no mount on /n/ftp | H20.1 | C | FIXED | 4b1580d2; N/web/ftp.rs:614-617 (`/n/ftp`, MREPL\|MCREATE), :646-651 (serve_child / start_tool) | — |
| B-ftpfs-2 | ftpfs | ip/ftpfs/ftpfs.c | no `system` operand; serves an empty FtpFs::default() | H20.1 | C | FIXED | 4b1580d2; N/web/ftp.rs:633-645 (the operand is required; URL built from system/-r/-a) | login is anonymous only, with no factotum `-k` (fail-closed per login-decisions #7) |
| B-ftpfs-3 | ftpfs | ip/ftpfs/{ftpfs,proto,file}.c | the H1 test (`ls /n/ftp`) still fails: the tree has only url/data/error, the directory read is empty, and no dial is made at start | H20.1 | F | OPEN | N/web/ftp.rs:554-564 (three names), :574-576 (dir read returns 0), :526-531 (fetch happens on the first read only) | port the remote-directory tree, and dial at startup as ftpfs.c does |
| B-httpfile-1 | httpfile | ip/httpfile.c:575-604,656 | 9P on stdio; no -s post and no -m mount | H20.1 | C | FIXED | 4b1580d2; N/web/fs.rs:274-278 (-s/-m, default `.`, MBEFORE), :301-334 | the r9-only `-a` TCP 9P listener is still there (fs.rs:328-330, :336-348) |
| B-webfs-1 | webfs | webfs/main.c:13,65 | 9P on stdio; no /mnt/web mount | H20.1 | C | FIXED | 4b1580d2; N/web/fs.rs:282-284 (`/mnt/web` MREPL, -s post), :383-405 | `-a` TCP listener (r9 extra) |
| B-webfs-2 | webfs | webfs/fs.c:85-93 | the H1 test fails: no `/mnt/web/clone`, numbered connection dirs or parsed/; flat url/body/ctl/status/error | H20.1 | F | OPEN | N/web/fs.rs:196-206 (walk1), :219-226 (dir read returns only a "." stat) | port the Harvey webfs tree; hget-over-webfs scripts still break |
| B-ftpd-1 | ftpd | ip/ftpd.c (run by listen) | self-listens on :21 | H20.7 | C | FIXED | d62f34bc; N/web/ftp.rs:346-365 (call_pair takes the call on fd 0, cmdlib/src/auth/live.rs:9-19) | — |
| B-ftpd-2 | ftpd | ip/ftpd.c:120 | default ftp/ftp login | H20.6 | SEC | FIXED | d62f34bc; N/web/ftp.rs:218-221 (anon_ok false by default), :273-290 (anonymous/ftp map to none and need -a/-A/-e) | — |
| B-ftpd-3 | ftpd | ip/ftpd.c:136,500,553-563 | serves `-r`/cwd with no namespace jail and never becomes none | H20.6 | SEC | FIXED | d62f34bc; N/web/ftp.rs:306-314 (become_none, then newns `/lib/namespace.ftp`), :252-257 (refuses if newns fails) | /lib/namespace.ftp is staged in no manifest, so on an image anonymous login always gets 530 (fail-closed) |
| B-ftpd-4 | ftpd | ip/ftpd.c passcmd | real users skip auth_userpasswd | H20.6 | SEC | FIXED (fail-closed) | d62f34bc; N/web/ftp.rs:295-303 (`proto=p9cr` via factotum), :330-339 (auth_chuid). The mesh factotum has no p9cr (AUTH-LEGACY-FENCE §2), so it refuses: MESH-ONLY 2026-12-16, login-decisions #7 | remove the p9cr call site (fence plan step 4); a MeshCert login comes later |
| B-ftpd-5 | ftpd | ip/ftpd.c | (new) STOR/RETR/LIST errors are swallowed and 226 is always sent; CWD is a no-op; PWD is always "/"; LIST ignores its argument | H20.8 | S | OPEN | N/web/ftp.rs:464-491 (`let _ = std::fs::write`, then 226 at :491), :407-412 | report the write or read failure as 550 or 451; implement CWD and the LIST path |
| B-tftpd-1 | tftpd | ip/tftpd.c:745-757 | serves as the invoking user; never becomes none or runs newns | H20.6 | SEC | OPEN | N/web/ftp.rs:764-789 (no setuser or newns); staged as htftpd (services.toml:643) | WRQ is unrestricted (Harvey's -r restricted mode is missing) |
| B-tftpd-2 | tftpd | ip/tftpd.c:96 | default root is cwd, not /lib/tftpd | H20.6 | SEC | OPEN | N/web/ftp.rs:774 (`-r` default ".") | the final ACK goes out before fs::write (ftp.rs:839-841), so a failed write reaches the peer only as a late error |
| B-telnetd-1 | telnetd | ip/telnetd.c:82-173 | echo server; no login, auth or rc | H20.6 | SEC | SUPERSEDED | login-decisions #6 / MESH-ONLY 2026-12-16; 38257872 unstaged it (services.toml) and added it to STUBS (xtask/src/multicall.rs:88). Interim 952b177e: p9cr plus `rc -il` (N/remote/telnetd.rs:108-133, :194-206) | code is still dispatched (N/remote/mod.rs:35) and reachable as `nettools telnetd` on arm64 desktop; with `-a` it hands an unauthenticated `none` shell to the caller (telnetd.rs:116-121); delete the code |
| B-rlogind-1 | rlogind | ip/rlogind.c:7-21 | echo server; no login | H20.6 | SEC | SUPERSEDED | login-decisions #6; 38257872 (STUBS multicall.rs:87). Interim 952b177e: start message, then telnetd -n -u (N/remote/telnetd.rs:298-340) | still dispatched (remote/mod.rs:36); p9cr call site; delete the code |
| B-httpd-1 | httpd | ip/httpd/httpd.c:59-154 | self-listens on :80 instead of taking the call from listen on fd 0 | H20.7 | C | OPEN | N/web/http.rs:551-577 (TcpListener::bind at :561) | — |
| B-httpd-2 | httpd | ip/httpd/httpd.c (namespace.httpd, becomenone) | serves `-d`/cwd as the caller; no /lib/namespace.httpd and no becomenone | H20.6 | SEC | OPEN | N/web/http.rs:559 (root defaults to "."); `..` is refused (http.rs:458) | staged as hhttpd (services.toml:321) |
| B-httpd-3 | httpd | ip/httpd/httpd.c (execs /bin/ip/httpd/<magic>) | no /magic/ dispatch | none | F | OPEN | N/web/http.rs:579-628 (static files only; there is no "magic" in http.rs) | — |
| B-httpd-4 | httpd | ip/httpd/httpd.c:352,483 | one request per connection; no HTTP/1.1 persistence | none | F | OPEN | N/web/http.rs:579-600 (a single head per serve_connection) | low |
| B-imagemap-1 | imagemap | ip/httpd/imagemap.c | standalone CLI (`-x -y`), not an httpd magic program (no HConnect args, no HTTP reply on fd 1) | none | F | OPEN | N/web/aux.rs:103-104 | staged as himagemap |
| B-man2html-1 | man2html | ip/httpd/man2html.c | standalone filter, not magic | none | F | OPEN | N/web/aux.rs:231-232 | staged as hman2html |
| B-webls-1 | webls | ip/httpd/webls.c:294-311 | `webls dir` CLI, not magic | none | F | OPEN | N/web/aux.rs:259-260 | staged as hwebls |
| B-websocket-1 | websocket | ip/httpd/websocket.c | prints the accept key; no upgrade or relay | none | F | OPEN | N/web/aux.rs:460-461 | staged as hwebsocket |
| B-save-1 | save | ip/httpd/save.c | writes each form field to dir/name; not magic | none | F | OPEN | N/web/aux.rs:510-511 | staged as hsave |
| B-wikipost-1 | wikipost | ip/httpd/wikipost.c:124-127 | writes dir/page.html instead of posting into wikifs (/mnt/wiki) | none | F | OPEN | N/web/aux.rs:541-542 | staged as hwikipost |
| B-netlib_find-1 | netlib_find | ip/httpd/netlib_find.c | history-file grep CLI, not magic | none | F | OPEN | N/web/aux.rs:617-618 | staged as hnetlib_find |
| B-netlib_history-1 | netlib_history | ip/httpd/netlib_history.c | history-file CLI, not magic | none | F | OPEN | N/web/aux.rs:577-578 | staged as hnetlib_history |
| B-aan-1 | aan | aan.c | stub: one Hello, then exit; no relay or reconnect (`import -p` and `cpu -p` cannot work) | H20.4 | C | SUPERSEDED(unstaged) | c9918332 removed /arm64/bin/aan (bootfs, suite and swap); STUBS multicall.rs:81 | aan.rs:165 still exits 0; the netip-aan.rc fixture is still staged (arm64 bootfs, suite, swap) and xtask/src/main.rs:2392 still drives an aan sweep that has no aan to run |
| B-aan-2 | aan | aan.c | private `AAN1` wire format | H20.4 | F | SUPERSEDED(unstaged) | c9918332; N/remote/aan.rs:11 | a port must speak aan.c's wire format |
| B-traceroute-1 | traceroute | ip/traceroute.c:333-376 | prints a plan; sends no probes; exits 0 | H20.4 | C | SUPERSEDED(unstaged) | c9918332 (htraceroute); STUBS multicall.rs:90 | N/ip/icmp.rs:332-352 still exits 0 via `nettools traceroute`; the finding's "exit non-zero" is not done |
| B-snoopy-1 | snoopy | ip/snoopy/main.c:62,150 | pcap file only; never opens /net/etherN | H20.4 | C | SUPERSEDED(unstaged) | c9918332 (hsnoopy); STUBS multicall.rs:89 | N/ip/snoopy.rs:299 still runs via the multicall |
| B-ppp-1 | ppp | ip/ppp | prints LCP frame sizes; exits 0 | H20.4 | C | SUPERSEDED(unstaged) | c9918332 (hppp); STUBS multicall.rs:82 | N/ip/misc.rs:532-551 still exits 0 |
| B-pppoe-1 | pppoe | ip/pppoe.c | prints a PADI frame; exits 0 | H20.4 | C | SUPERSEDED(unstaged) | c9918332 (hpppoe); STUBS multicall.rs:83 | N/ip/pppoe.rs:121-157 still exits 0 |
| B-pptp-1 | pptp | ip/pptp.c | prints frames; no GRE; exits 0 | H20.4 | C | SUPERSEDED(unstaged) | c9918332 (hpptp); STUBS multicall.rs:84 | N/ip/pptp.rs:153-170 still exits 0 |
| B-pptpd-1 | pptpd | ip/pptpd.c | prints frames; serves nothing; exits 0 | H20.4 | C | SUPERSEDED(unstaged) | c9918332 (hpptpd); STUBS multicall.rs:85 | N/ip/pptp.rs:172-186 still exits 0 |
| B-6in4-1 | 6in4 | ip/6in4.c:169,239 | prints fixed sample verbs; no tunnel; exits 0 | H20.4 | C | SUPERSEDED(unstaged) | c9918332 (h6in4); STUBS multicall.rs:80 | N/ip/misc.rs:278-295 still exits 0 |
| B-rarpd-1 | rarpd | ip/rarpd.c | decodes a packet file; serves nothing | H20.4 | C | SUPERSEDED(unstaged) | c9918332 (hrarpd); STUBS multicall.rs:86 | N/ip/misc.rs:188-221 still exits 0 when the file decodes |
| B-dhcpd-1 | dhcpd | ip/dhcpd/dhcpd.c | invented -r/-t/-m/-g/-d range flags (default 10.0.0.10-100); no ndb ipnet/dhcp=/ether= config | none | F | OPEN | N/ip/misc.rs:359-387; staged as hdhcpd (services.toml:191) | — |
| B-dhcpd-2 | dhcpd | ip/dhcpd/dhcpd.c | (new) `-s` and `-l` are read as values but not declared as valued (`"ramgdft"`), so `-s addr` ends flag parsing and the server id is always 10.0.0.1; `-f` is declared valued but documented as boolean, so it swallows the next argument | none | C | OPEN | N/ip/misc.rs:360, :373, :388, :404-409 | — |
| B-inform-1 | inform | ndb/inform.c:92-166 | a different program: prints and appends `ip= sys=` to /net/ndb; no RFC 2136 DNS update | none | F | OPEN | N/ndb/mod.rs:232-272; staged as hinform (services.toml:349) | — |
| B-imap4d-1 | imap4d | ip/imap4d/imap4d.c | password taken from argv `-p` (visible in ps) | H20.6 | SEC | FIXED | c1244b98; U/cli.rs:634 (valued flags are only `drs`; -p is now the cram mode) | — |
| B-imap4d-2 | imap4d | ip/imap4d/imap4d.c | default glenda with an empty password is accepted | H20.6 | SEC | FIXED | c1244b98; U/cli.rs:658 (default NoPlaintext); U/imap_auth.rs:124-130 (test refuses `LOGIN glenda ""`) | — |
| B-imap4d-3 | imap4d | ip/imap4d/auth.c, imap4d.c:533 | LOGIN checked against argv, not factotum; no AUTHENTICATE CRAM-MD5 | H20.6 | SEC | FIXED (fail-closed) | c1244b98; U/imap_auth.rs:59-83 (`proto=cram` and `proto=p9cr` via factotum, which the mesh factotum lacks). MESH-ONLY 2026-12-16 retires cram, so AUTHENTICATE is SUPERSEDED; login-decisions #7 | remove the cram/p9cr call sites (fence plan step 4); MeshCert login later; unstaged (c9918332 himap4d) |
| B-imap4d-4 | imap4d | ip/imap4d/auth.c:66-78 | no per-user newns or chuid | H20.6 | SEC | FIXED | c1244b98; U/imap_auth.rs:54-57 (auth_chuid), U/cli.rs:640-644 (-a newns) | — |
| B-imap4d-5 | imap4d | ip/imap4d/auth.c:89 | reads /mail/box directly instead of exec'ing `upas/fs -np` | H20.1 | F | OPEN | U/cli.rs:639, :659 (FileMailStore over mail_root, :152) | moot while unstaged and fail-closed |
| B-upasfs-1 | upas/fs | upas/fs/fs.c:157-250 | 9P on stdio; no /srv/upasfs.$user and no /mail/fs mount | H20.1 | C | FIXED | aaa3130a; P/main.rs:39-53 (serve_child / postmount::start), :101-110 (`-s` posts /srv/upasfs.$user 0600, else MREPL on /mail/fs) | the finding's "-p posts" is wrong: Harvey uses -s (fs.c:190-192), and r9 matches it; `-p` (plumbing) is parsed and ignored (main.rs:63); no image stages upas |
| B-upasfs-2 | upas/fs | upas/fs/fs.c:218-227 | MailFs is empty; no mbox is loaded | H20.1 | C | FIXED | aaa3130a; P/main.rs:41-49 (load_mbox `-f` or /mail/box/$user/mbox), P/mailfs.rs:372 | untested on target (unstaged) |
| B-nntpfs-1 | nntpfs | nntpfs.c:1032,1099 (not upas/nntpfs) | 9P on stdio | H20.1 | C | FIXED | aaa3130a; U/cli.rs:1079-1081 (`/mnt/news` MREPL, -s post), :1088-1120 | finding's Harvey path is wrong: it is cmd/nntpfs.c |
| B-nntpfs-2 | nntpfs | nntpfs.c:211-215,1090 | (new) never dials the NNTP server; serves the `-f` spool file only | H20.7 | F | OPEN | U/cli.rs:1094-1103 | — |
| B-smtpd-1 | smtpd | upas/smtp/smtpd.c (run by listen) | self-listens on 0.0.0.0:25 | H20.7 | C | OPEN | U/cli.rs:357-375 (TcpListener::bind at :370) | unstaged (no upas-tools in any manifest) |
| B-send-1 | send | upas/send (pipe via /bin/rc) | pipe delivery spawns `$R9_SHELL` or `sh -c`; r9 has no sh | H20.7 | C | OPEN | U/send.rs:194-195 | use /bin/rc as Harvey does |
| C-mv-1 | mv | H/mv.c:100-164 | cross-dir move became a rename in place (C1) | H20.8 | S | FIXED | 7ccc84c2 cu/cmd/mv.rs:188-204 (wstat only if same dir), 206-241 (copy to temp, rename, then remove source) | still exposed through C-kx-2 (qid collision across mounts) |
| C-mv-2 | mv | H/mv.c:227-236 | remove_any deleted a non-empty target dir | H20.8 | S | FIXED | 7ccc84c2 cu/cmd/mv.rs:84-90 (plain remove), 246-253 hardremove fatal | — |
| C-mv-3 | mv | H/mv.c:128-164 | copy fallback kept the source / clobbered the target first (H28) | H20.8 | S | FIXED | 7ccc84c2 cu/cmd/mv.rs:215-240 (target removed only after the copy succeeds; source removed last) | — |
| C-mv-4 | mv | H/mv.c dirfwstat | copy fallback lost mtime/mode (C2) | H20.8 | C | FIXED | 8c5e464d/7ccc84c2 cu/cmd/mv.rs:109-119, 221-225 | — |
| C-mv-5 | mv | H/mv.c samefile | NEW: same_file compares (dev,type,qid); two 9P mounts report identical ids, so mv takes the rename branch, deletes the other fs's target and renames in place | H20.8 | S | OPEN | cu/cmd/mv.rs:47-51,188-196; cause: C-kx-2 | kernel mntdirfix (C-kx-2) |
| C-touch-1 | touch | H/touch.c:45-62 | every touch failed: set_times was unsupported (C2) | H20.8 | C | FIXED | e7a0ef59 std/sys/fs/r9.rs:821-824,1022-1025; 8c5e464d cu/cmd/touch.rs:25-27,100-113 | — |
| C-touch-2 | touch | H/touch.c | write-open failed on dirs and read-only files | H20.8 | C | FIXED | 8c5e464d cu/text.rs:305-307 (path wstat), cu/cmd/touch.rs:29-37 (create only as fallback) | — |
| C-cp-1 | cp | H/cp.c:119-138 | -x lost the mtime silently | H20.8 | C | FIXED | 8c5e464d cu/cmd/cp.rs:113-117, cu/text.rs:278-288 stamp | — |
| C-cp-2 | cp | H/cp.c:119-138 | -g/-u only warn | H20.8 | F | OPEN | cu/cmd/cp.rs:29-31 | std wstat of uid/gid (same gap as C-chgrp-1) |
| C-cp-3 | cp, fcp | H/cp.c:57-75 | NEW: same-file check uses canonicalize (fd2path), not qid; a bind alias passes it and the open truncates the source | H20.8 | S | OPEN | cu/cmd/cp.rs:93-99 then 104 truncate; cu/cmd/fcp.rs:66-77 | compare qid/dev/type as samefile does |
| C-fcp-1 | fcp | H/fcp.c | -x lost the mtime | H20.8 | C | FIXED | 8c5e464d cu/cmd/fcp.rs:81 | — |
| C-fcp-2 | fcp | H/fcp.c | -g/-u accepted and silently ignored | H20.8 | F | OPEN | cu/cmd/fcp.rs:20 | std owner wstat |
| C-rm-1 | rm | H/rm.c | rm -r drops child errors (OK-minor) | none | F | OPEN | cu/cmd/rm.rs:64-69 (`let _ = error`) | report each failure |
| C-mkdir-1 | mkdir | H/mkdir.c:24 | -m wstat dropped DMDIR, so mkdir -m exited 1 (C8) | H20.8 | C | FIXED | 8c5e464d cu/cmd/mkdir.rs:33 (create DMDIR\|mode); std/sys/fs/r9.rs:922-928 | — |
| C-mkdir-2 | cp/mv helper | — | set_permission_mode wiped DMAPPEND/DMEXCL | H20.8 | C | FIXED | 8c5e464d cu/text.rs:234-242, 265-267 set_mode_word | — |
| C-chmod-1 | chmod | H/chmod.c:102-105 | +/- cleared DMAPPEND/DMEXCL/DMTMP (C7) | H20.8 | S | FIXED | 8c5e464d cu/cmd/chmod.rs:103,134-136 (`mask &= mode`) | — |
| C-chgrp-1 | chgrp | H/chgrp.c | numeric gid + Unix chown; always failed on r9 | H20.9 | C | PARTIAL | 1e651815 takes a name (cu/cmd/chgrp.rs:33-45) | r9 change() still always errors, cu/cmd/chgrp.rs:49-54; needs std uid/gid wstat |
| C-srv-1 | srv | H/srv.c:194 | posting was ORCLOSE 0600 and vanished on exit (C5) | H20.3 | C | FIXED | 3a0c3976 cu/cmd/srv.rs:305-311 (Posting::Lasting(0o666)) | — |
| C-srv-2 | srv | H/srv.c:40-61,196-212 | -e stayed in the foreground for the server's life | H20.2 | C | FIXED | 3a0c3976 cu/cmd/srv.rs:279-289 (no wait), 220-237 returns | — |
| C-srv-3 | srv | H/srv.c | no dial (net!host) | H20.3 | C | FIXED | cu/cmd/srv.rs:124-150,291-298 | only tcp/net dial; other nets refused |
| C-srv-4 | srv | H/srv.c:130-156 | default mtpt /n/srv | H20.3 | F | FIXED | cu/cmd/srv.rs:98-104 (/n/<host>) | — |
| C-srv-5 | srv | H/srv.c amount | no amount/auth | H20.3 | SEC | SUPERSEDED | mesh-only owner decision 2026-12-16; 27c2bc16; cu/cmd/srv.rs:313-326 mount with afd None | — |
| C-srv-6 | srv | H/srv.c | -q parsed and ignored | H20.3 | F | FIXED | cu/cmd/srv.rs:66-69 | — |
| C-srv-7 | srv | H/srv.c:163-174 | no reuse of an existing /srv entry, no "already exists" | H20.3 | C | FIXED | cu/cmd/srv.rs:172-182 | — |
| C-srv-8 | srv | H/srv.c | 3 operands did not imply mount; -a+-b accepted | H20.3 | F | FIXED | cu/cmd/srv.rs:89-91,105-109 | — |
| C-srv-9 | srv | H/srv.c:40-61 | NEW: -e child not in its own note group (RFNOTEG) | H20.2 | F | OPEN | cu/cmd/srv.rs:279-289 (plain Command::spawn) | — |
| C-std-1 | std | — | File/fs set_times unsupported (cross-ref) | H20.8 | C | FIXED | e7a0ef59 std/sys/fs/r9.rs:821-824,1022-1025 | — |
| C-std-2 | std | H/mv.c | fs::rename should refuse a new path whose parent differs (cross-ref) | H20.8 | S | OPEN | std/sys/fs/r9.rs:997-1009 (wstats the last element of `new` only) | any other std caller still renames in place silently |
| C-std-3 | std | H/srv.c | post_service has no persistent 0666 post (cross-ref) | H20.3 | C | FIXED | done through r9_9p::post::Posting::Lasting (c570325a/3a0c3976), r9-9p/src/post.rs:31,190-199; std/os/r9/mod.rs:353-359 is still ORCLOSE 0600 (by design for lib9p) | — |
| C-std-4 | std | — | Permissions::set_mode replaces the whole word (cross-ref) | H20.8 | C | PARTIAL | std/sys/fs/r9.rs:968-975 keeps DMDIR; callers keep high bits (cu/text.rs:234-242) | DMAPPEND/DMEXCL still dropped by any std caller that sets 0o7xx |
| C-ns-1 | ns | H/ns.c | kernel served no /proc/n/ns (C9) | H20.5 | C | FIXED | c6a816a7 port/src/devproc.rs:114,552-560,631 | — |
| C-kill-1 | kill -s | rc/bin/slay | no ctl `kill` verb (C10) | H20.5 | C | FIXED | c6a816a7 port/src/devproc.rs:726-733 | — |
| C-kill-2 | kill/ps | devproc.c | status user hard-coded glenda | H20.5 | C | FIXED | c6a816a7 port/src/devproc.rs:489 (info.user) | — |
| C-kill-3 | kill | rc/bin/kill | $user is read before /dev/user (the script uses /dev/user only) | H20.5 | F | OPEN | cu/cmd/kill.rs:14-25 | optional |
| C-ps-1 | ps | devproc.c | kernel zero-fills times and memory (OK-minor) | H20.5 | F | OPEN | port/src/devproc.rs:481-492 (`0 0 0 0 0 0 0`) | kernel change, owner approval |
| C-ps-2 | ps | H/ps.c | unreadable args prints the bare name, not `name ?` | none | F | OPEN | cu/cmd/ps.rs:107-113 | — |
| C-lock-1 | lock | H/lock.c:42-65 | lock file never removed, O_EXCL create (C3) | H20.8 | C | FIXED | 8c5e464d cu/cmd/lock.rs:60-76 (persistent file, ORDWR open) | — |
| C-lock-2 | lock | H/lock.c:48-55 | no DMEXCL | H20.8 | C | FIXED | cu/cmd/lock.rs:62-67; ramfs enforces it (ramfs/src/fs.rs:24,481) | — |
| C-lock-3 | lock | H/lock.c:57-60,104-111 | -w gave up after 1 s; no keepalive | H20.8 | C | FIXED | cu/cmd/lock.rs:69-74,119-124 | — |
| C-lock-4 | lock | H/lock.c:94 | no default rc; no /bin fallback | H20.8 | F | FIXED | cu/cmd/lock.rs:106-109,144-158 | — |
| C-read-1 | read | H/read.c:18 | 8 KiB BufReader lost bytes after line 1 (C6) | H20.9 | S | FIXED | 01a4d5cf cu/lib.rs:103, cu/main.rs:43-50 (dup fd0, BufReader cap 1 bypassed), cu/text.rs:82-85, cu/cmd/read.rs:78-95 (1-byte reads) | — |
| C-read-2 | read, dd | — | NEW: if dup(0) fails, main silently falls back to the 8 KiB buffered stdin | H20.9 | C | OPEN | cu/main.rs:45 (`.and_then(Result::ok)`) | fail loudly instead (low likelihood) |
| C-test-1 | test | H/test.c:328-386 | -older took a file, not a duration | H20.9 | C | FIXED | 078af2b4 cu/cmd/test.rs:128,189-222 | — |
| C-test-2 | test | H/test.c isatty | -t always false | H20.9 | C | FIXED | cu/cmd/test.rs:106-117,246-254 | fd>2 is always false |
| C-test-3 | test | H/test.c | -c -b -u -g true for any file | H20.9 | C | FIXED | cu/cmd/test.rs:101-104 | — |
| C-test-4 | test | H/test.c | missing file in -ot/-nt was a syntax error | H20.9 | C | FIXED | cu/cmd/test.rs:129-136,180-182 | — |
| C-test-5 | test | H/test.c access() | -r/-w/-x tested any mode bit | H20.9 | F | PARTIAL | -r/-w try an open, cu/cmd/test.rs:168-181 | -x and dir -r/-w still use any-class bits, test.rs:174-177 |
| C-du-1 | du | H/du.c:276 | no qid seen cache | H20.9 | C | FIXED | 09b3a250 cu/cmd/du.rs:29,238; cu/text.rs:116-118 | across mounts ids collide (C-kx-2): distinct dirs are skipped |
| C-du-2 | du | H/du.c | the first unreadable entry aborted the walk | H20.9 | C | FIXED | cu/cmd/du.rs:132-146,198-222 | — |
| C-du-3 | du | H/du.c | blocks rounded on the total | H20.9 | C | FIXED | cu/cmd/du.rs:196,225 | — |
| C-du-4 | du | H/du.c | -q -t -u -e -f -p accepted and ignored | H20.9 | F | FIXED | cu/cmd/du.rs:53-88,153-180 | — |
| C-walk-1 | walk | H/walk.c:56-73 | invented q/U/G/M/a fields; x masked | H20.9 | C | FIXED | 09b3a250 cu/cmd/walk.rs:205-228; cu/text.rs:121-139 | — |
| C-walk-2 | walk | H/walk.c | -t ignored; start dir not printed | H20.9 | F | FIXED | cu/cmd/walk.rs:194-196 (QTTMP); start printed last (test walk.rs:331) | dedup subject to C-kx-2 |
| C-file-1 | file | H/file.c:245-300 | fs::read of the whole file; dir errors | H20.9 | C | FIXED | e8325591 cu/cmd/file.rs:56-79 (stat first, take(6000)) | — |
| C-file-2 | file | H/file.c | no `name:` prefix, no -m | H20.9 | F | FIXED | cu/cmd/file.rs:15-16,36-44 | — |
| C-file-3 | file | H/file.c special | r9 devices stat type 0, so the special-file branch never fires; `file /dev/cons` blocks reading up to 6000 bytes | H20.9 | C | OPEN | cu/cmd/file.rs:84-93; port/src/devcons.rs:839 (`w.u16(0)`) | kernel type char, or judge by dev in the tool |
| C-dd-1 | dd | H/dd.c:232,266-293 | read all input before writing; OOM on /dev/random (C4) | H20.9 | S | FIXED | e8325591 cu/cmd/dd.rs:110-173 (one read per record, no refill); tests 6d9ce396, 6fb967ff | — |
| C-dd-2 | dd | H/dd.c | output always truncated | H20.9 | F | FIXED | cu/cmd/dd.rs:46-50 (`trunc`) | — |
| C-dd-3 | dd | H/dd.c | ibs/obs/conv/record counts lost | H20.9 | C | FIXED | cu/cmd/dd.rs:143-150,175-206,285-296 | EBCDIC/block conv not ported |
| C-dd-4 | dd | H/dd.c:266 | NEW: count=0 copies nothing; Harvey treats 0 as unlimited | H20.9 | C | OPEN | cu/cmd/dd.rs:120 | — |
| C-dd-5 | dd | H/dd.c:272-283 | NEW: conv=noerror ends the copy at the first read error (no skip of the block) | H20.9 | C | OPEN | cu/cmd/dd.rs:126-142 | seek past ibs and continue |
| C-dd-6 | dd | H/dd.c:251-254 | NEW: iseek/iseekb ignored on stdin | H20.9 | F | OPEN | cu/cmd/dd.rs:26-41 (seek only for -if) | — |
| C-dd-7 | kernel | — | OOM kill shows a wild-PC dump; evictor steals the faulting pc page (H20.9-dd-oom-findings §4) | none | F | OPEN | aarch64/src/fault.rs:204-206,811,825 unchanged | owner approval |
| C-head-1 | head | — (no Harvey head) | slurped to EOF (C4) | H20.9 | C | FIXED | 01a4d5cf cu/cmd/head.rs:70,96-124 | — |
| C-head-2 | head | — | NEW: adds a newline to a final unterminated line | H20.9 | F | OPEN | cu/cmd/head.rs:101 (write_line) | — |
| C-grep-1 | grep | H/grep/main.c | slurped to EOF (C4) | H20.9 | C | FIXED | 01a4d5cf cu/cmd/grep.rs:54,67-103 (line loop, flush per line) | — |
| C-sed-1 | sed | H/sed.c | slurped to EOF (C4) | H20.9 | C | FIXED | 01a4d5cf cu/cmd/sed.rs:157-188,197-284 ($ peeks only when asked) | — |
| C-sed-2 | sed | H/sed.c | -g/-l absent | H20.9 | F | PARTIAL | -g at cu/cmd/sed.rs:91 | -l still "unknown option", sed.rs:121 |
| C-sed-3 | sed | H/sed.c:1260 | NEW: `r file` is written at once, before the current line; Harvey queues it like `a` | H20.9 | C | OPEN | cu/cmd/sed.rs:429-437 | push onto state.append |
| C-sed-4 | sed | H/sed.c:1227,1236 | NEW: `n`/`N` do not flush the append queue before reading the next line, so text lands after the wrong line | H20.9 | C | OPEN | cu/cmd/sed.rs:348-370 | drain append before input.next |
| C-uniq-1 | uniq | H/uniq.c | slurped to EOF (C4) | H20.9 | C | FIXED | 01a4d5cf cu/cmd/uniq.rs:34-71 | — |
| C-uniq-2 | uniq | H/uniq.c:121 | NEW: -c prints `N\t`; Harvey prints `%4d ` | H20.9 | F | OPEN | cu/cmd/uniq.rs:89 | — |
| C-tr-1 | tr | H/tr.c readrune | slurped to EOF (C4) | H20.9 | C | FIXED | 01a4d5cf cu/cmd/tr.rs:59,70-104 (per-read translate + flush; incomplete tail held) | — |
| C-tr-2 | tr | H/tr.c | NEW: when a read chunk has an invalid byte, the whole chunk is decoded lossily, so a valid rune split at the read boundary becomes 2 U+FFFD | H20.9 | S | OPEN | cu/cmd/tr.rs:85-89 (`Err(_) => pending.len()`) | hold the trailing incomplete sequence in every case |
| C-tr-3 | tr | H/tr.c chartorune | NEW: one U+FFFD per maximal invalid subpart; Harvey gives one per byte | H20.9 | F | OPEN | cu/cmd/tr.rs:92 (from_utf8_lossy) | — |
| C-awk-1 | awk | H/awk | slurped to EOF (C4) | H20.9 | C | FIXED | 9033285d cu/cmd/awk.rs:1269-1309,1529-1556 (record at a time, flush before read) | — |
| C-awk-2 | awk | H/awk | subset: no function/getline/system/close/match/ENVIRON/ARGV/SUBSEP | H20.9 | C | FIXED | 9033285d cu/cmd/awk.rs:43,454,1378-1394,1597-1655,1879,1941,1953 | — |
| C-ed-1 | ed | H/ed.c | read the whole script first; not interactive (C4) | H20.9 | C | FIXED | 67b2a2db cu/cmd/ed.rs:48-56 (flush, then one line) | — |
| C-ed-2 | ed | H/ed.c | no !cmd | H20.9 | F | FIXED | cu/cmd/ed.rs:251-259,552-555 | — |
| C-ed-3 | ed | H/ed.c | NEW: `w` of an empty buffer writes one newline | none | C | OPEN | cu/cmd/ed.rs:203 | — |
| C-bc-1 | bc | H/bc.y | slurped; not interactive (C4) | H20.9 | C | FIXED | 67b2a2db cu/cmd/bc.rs:780-805 | — |
| C-dc-1 | dc | H/dc.c | slurped; not interactive (C4) | H20.9 | C | FIXED | 67b2a2db cu/cmd/dc.rs:348-372 | — |
| C-p-1 | p | H/p.c:20-83 | no /dev/cons paging or !cmd; slurps input | H20.9 | F | OPEN | cu/cmd/p.rs:1-4,30-36 | not staged under any name; reachable only as `coreutils p` |
| C-idiff-1 | idiff | H/idiff.c | not interactive | none | F | OPEN | cu/cmd/idiff.rs:1-4 | not staged under any name |
| C-calendar-1 | calendar | H/calendar.c:84 | default file /lib/calendar, not /usr/$user/lib/calendar | none | F | OPEN | cu/cmd/calendar.rs:50 | not staged under any name |
| C-units-1 | units | H/units.y:290 | built-in table only; never reads /lib/units | none | F | OPEN | cu/cmd/units.rs:1-4 | staged as hunits |
| C-diff-1 | diff | H/diff/main.c:190-193 | no -e/-f/-n/-c | H20.9 | C | FIXED | 67a2d6fc cu/cmd/diff.rs:96-97,153,221-233 | — |
| C-time-1 | time | H/time.c:27-68 | user/sys always 0.00 | none | F | OPEN | cu/cmd/time.rs:31 | needs child times from the wait message |
| C-time-2 | time | H/time.c | exit status collapsed to 1; no /bin fallback | none | F | OPEN | cu/cmd/time.rs:15,35 | — |
| C-syscall-1 | syscall | H/syscall | refuses every call (stub) | H20.4 | F | SUPERSEDED | c9918332 unstaged; xtask/src/multicall.rs:69 STUBS guard; no manifest stages it | still dispatchable as `coreutils syscall` (cu/lib.rs:163) |
| C-tail-1 | tail | H/tail.c | -f re-reads the whole file every 100 ms (OK-minor) | none | F | OPEN | cu/cmd/tail.rs:90-103 | seek + 1 s poll |
| C-tail-2 | tail | H/tail.c | +n on a pipe waits for EOF (OK-minor) | H20.9 | F | OPEN | cu/cmd/tail.rs:48 (read_source) | — |
| C-ls-1 | ls | H/ls.c ctime | asciitime is UTC, no timezone (OK-minor) | none | F | OPEN | ls/src/lib.rs:536-546 (no timezone read) | — |
| C-wc-1 | wc | H/wc.c | non-UTF-8 names converted lossily (OK-minor) | none | F | OPEN | wc/src/main.rs:22 | — |
| C-rc-1 | rc | rc/plan9.c:50-98 | `rfork m` refused by name | H20.5 | C | OPEN | sys/src/libstd_r9/examples/rc/src/builtins.rs:445,460-466 | the kernel has RFNOMNT now (c6a816a7 port/src/rfork.rs:33); rc only needs to pass it |
| C-kx-1 | kernel | — | RFNOMNT missing (cross-ref) | H20.5 | C | FIXED | c6a816a7 port/src/rfork.rs:4,33 | rc side is C-rc-1 |
| C-kx-2 | kernel | 9k devmnt mntdirfix | NEW: devmnt stat passes the server's type/dev (ramfs gives 0/0, root qid 0), so files on different mounts share one identity | H20.5 | S | OPEN | port/src/devmnt.rs:2469-2486 (no fixup); ramfs/src/fs.rs:94,135-136 | patch type/dev in stat and dirread (owner approval); hits mv (C-mv-5), du, walk |
| D1-playlistfs-1 | playlistfs | H games/music/playlistfs/main.c:76-93 | 9P on stdio; no pipe, no /srv post, no mount; no -m/-s/-d | H20.1 | C | FIXED | 4b4c1cfd games/src/tools.rs:76-127 (music_options, Post::new(playlist.<s>, /mnt, MBEFORE), start_tool/serve_child); r9-9p/src/postmount.rs:77-90, 207-257 (pipe, spawn, post, mount) | no -i stdio mode (not needed) |
| D1-playlistfs-2 | playlistfs | H playlistfs/fs.c:17-23 | Wrong file set: ctl/playlist/index/now/state/tracks, not playctl/playlist/playvol/playstat | H20.10 | C | OPEN | games/src/jukefs.rs:240-256 | Reshape to the H four files. H jukebox/juke.rc cannot talk to it |
| D1-playlistfs-3 | playlistfs | H fs.c:20 (DMAPPEND) | A write to playlist replaces the list; no DMAPPEND, no OTRUNC reset | H20.10 | C | OPEN | games/src/jukefs.rs:445-448 (Playlist::parse replaces); stat mode 0644 jukefs.rs:61 | Append semantics plus Trunc |
| D1-playlistfs-4 | playlistfs | H playlistfs/fs.c workers | Reads of playctl/playstat never block until the state changes | H20.10 | C | OPEN | games/src/jukefs.rs:425-430 (static slice read) | Blocking read on state change |
| D1-playlistfs-5 | playlistfs | H playlistfs/player.c | No player proc; never writes /dev/audio | H20.10 | C | OPEN | games/src/audio.rs:184-199 AudioDevice has no caller; only mp3dec plays | Player thread |
| D2-jukefs-1 | jukefs | H games/music/jukefs/server.c:101-179 | 9P on stdio; no /srv/jukefs.<s>, no mount | H20.1 | C | FIXED | 4b4c1cfd games/src/tools.rs:56, 101-106 (jukefs.<s>, /mnt MBEFORE) | none |
| D2-jukefs-2 | jukefs | H jukefs/fs.c:223, jukebox/client.c:9 | Tree root is `music/`, not `juke/`, so /mnt/juke is absent | H20.10 | C | OPEN | games/src/jukefs.rs:96-121 | Serve juke/ as H does |
| D2-jukefs-3 | jukefs | H jukefs/server.c (DEFAULTMAP) | The map database is not parsed; the operand is r9's playlist format | H20.10 | F | OPEN | games/src/tools.rs:65-68, 116-120 | Parse the H map format |
| D2-jukefs-4 | jukefs | H jukefs | File bodies are silent placeholder MP3s | H20.10 | C | OPEN | games/src/jukefs.rs:111-115; audio.rs:343-344 | Serve real files or paths |
| D3-jukebox-1 | jukebox | H games/music/jukebox/music.c, playlist.c:11-14 | Prints text; not a libdraw client of /mnt/playlist, /mnt/playctl, /mnt/juke | H20.10 | F | OPEN | games/src/tools.rs:405-417 | Rio client, after D1/D2 |
| D4-mp3enc-1 | mp3enc | H games/mp3enc (LAME) | Outputs silence of the input's length (data loss) | H20.10 | S | FIXED | dcff0086 games/src/tools.rs:391-395 returns MP3ENC_UNAVAILABLE (audio.rs:316-317) | No encoder. The tool refuses (functional gap, no data loss) |
| D4-mp3dec-1 | mp3dec | H games/mp3dec/main.c:184-198 | Printed a summary; PCM was written only with -o | H20.10 | C | FIXED | dcff0086 games/src/tools.rs:335-381 (PCM to -o file, else /dev/audio plus /dev/volume speed) | Matches Harvey. The 9F stdout contract the finding cites is not Harvey's. Pipelines use `-o /fd/1` |
| D5-awd-1 | awd | H cmd/awd.c:23-37 | Wrong program: PPM to stdout, not name/dumpdir to /dev/acme/ctl | H20.10 | C | FIXED | 15d6592a guitools/src/awd.rs:10-17; tools.rs:354-359; staged xtask/manifests/amd64/cpu.toml:62-67 | none |
| D6-imgview-1 | png jpg gif bmp ppm tga ico yuv v210 | H cmd/jpg/png.c:54-91 | Direction inverted (encoded into the format); no -9/-c/-t/-d/-k/-e/-v; no display | H20.10 | C | FIXED | 0051f772 guitools/src/jpgtools.rs:300-360 (flags), 403-447 show_tool decodes, 389-401 output, 483+ view (rio client) | none |
| D6-imgconv-1 | topng togif toppm toico | H cmd/jpg/topng.c:13,59 | Direction inverted (decoded the format to a Plan 9 image) | H20.10 | C | FIXED | 0051f772 guitools/src/jpgtools.rs:586 read_plan9; 656, 682, 728, 791 | none |
| D7-page-1 | page | H cmd/page/page.c:220 | Not a rio client; renders a text-pages PPM | H20.10 | F | OPEN | guitools/src/tools.rs:226-238 | Port as a rio client |
| D7-vt-1 | vt | H cmd/vt | Not a rio client; feeds stdin text, prints text or a PPM | H20.10 | F | OPEN | guitools/src/tools.rs:212-224 | Rio client |
| D7-stats-1 | stats | H cmd/stats.c:30-36 | Parses stdin text, not /dev/sysstat or /dev/swap; no window | H20.10 | F | OPEN | guitools/src/tools.rs:304-314 | Read /dev files and draw |
| D7-winwatch-1 | winwatch | H cmd/winwatch.c:75-83 | Parses stdin, not /dev/wsys/N/label; no window | H20.10 | F | OPEN | guitools/src/tools.rs:316-327 | Read /dev/wsys |
| D7-faces-1 | faces | H cmd/faces | Parses stdin text, not /mail/fs; PPM out | H20.10 | F | OPEN | guitools/src/tools.rs:329-333 | Port |
| D7-lens-1 | lens | H cmd/lens.c | Magnifies a stdin image into a PPM; does not read the screen; no window | H20.10 | F | OPEN | guitools/src/tools.rs:295-302 | Port |
| D7-gview-1 | gview | H cmd/gview.c | PPM out; no window | H20.10 | F | OPEN | guitools/src/tools.rs:361-369 | Port |
| D7-screenlock-1 | screenlock | H cmd/screenlock.c | Renders a PPM; locks nothing (default `-p secret`) | H20.10 | F | OPEN | guitools/src/tools.rs:335-338 | Port, with factotum auth |
| D7-mug-1 | mug | H cmd/mug.c | Contact-sheet PPM; not the H face-crop GUI | H20.10 | F | OPEN | guitools/src/tools.rs:192-210 | Port |
| D7-kbmap-1 | kbmap | H cmd/kbmap.c | Dumps or translates a stdin map; does not write /dev/kbmap; no window | H20.10 | F | OPEN | guitools/src/tools.rs:340-352 | Port |
| D7-vncv-1 | vncv | H cmd/vnc/vncv.c:61,117,135 | RFB over stdio and a PPM out; no tcp dial, no initdraw | H20.10 | F | OPEN | guitools/src/tools.rs:464-490 | Dial tcp!host!5900+n and draw |
| D7-vncs-1 | vncs | H cmd/vnc/vncs.c | RFB over stdio on a synthetic framebuffer; no listener, no draw export | H20.10 | F | OPEN | guitools/src/tools.rs:437-462 | Port |
| D7-plumb-stage | plumb, plumber | H cmd/plumb | amd64 staged guitools.elf as plumb/plumber, which guitools does not know | none | C | FIXED | b6cb8f0b xtask/manifests/amd64/cpu.toml:336-348 (plumb.elf, plumber.elf); guitools.elf now staged only as awd (cpu.toml:62-67) | none |
| D8-4s5s-1 | 4s 5s | H games/xs.c:586-621 | Any B3 press quits | H20.10 | C | FIXED | 122067c9 games/src/play.rs:144-146 (B3 rotates right); gui.rs:97-111 (menus only for games that have one) | none |
| D8-4s5s-2 | 4s 5s | H xs.c:622-646 | Key map differs (j down, z ccw, Esc quits) | H20.10 | F | FIXED | 122067c9 games/src/play.rs:113-118 | none |
| D8-4s5s-3 | 4s 5s | H xs.c:727-750 | No pause | H20.10 | F | FIXED | 122067c9 games/src/play.rs:105-111, 119 | none |
| D8-4s5s-4 | 4s 5s | H xs.c:586-621 | No mouse play | H20.10 | F | FIXED | 122067c9 games/src/play.rs:123-147 | none |
| D8-sokoban-1 | sokoban | H games/sokoban/sokoban.c:340 | Arrow keys ignored | H20.10 | C | FIXED | 122067c9 games/src/play.rs:324-327; r9-draw/src/keyboard.rs:7-12 | none |
| D8-sokoban-2 | sokoban | H sokoban.c | No `p` for the previous level | H20.10 | F | FIXED | games/src/play.rs:322 | none |
| D8-sokoban-3 | sokoban | H sokoban.c:253-302 | No B1 route-walk | H20.10 | F | FIXED | games/src/play.rs:332-344 | none |
| D8-sokoban-4 | sokoban | H sokoban.c:253-302 | No B2 level menu or B3 menu; B3 quits | H20.10 | C | FIXED | games/src/play.rs:267-292 | none |
| D8-sudoku-1 | sudoku | H games/sudoku/sudoku.c:358,370 | Window is draw-only: no input, no menus | H20.10 | C | FIXED | 122067c9 games/src/play.rs:636 (menu), 694-714 (B1 click, q/Del) | none |
| D8-mahjongg-1 | mahjongg | H games/mahjongg/mahjongg.c:172 | Window is draw-only: no input, no menus | H20.10 | C | FIXED | 122067c9 games/src/play.rs:787 (menu), 805-850 (input) | none |
| D8-mahjongg-2 | mahjongg | H mahjongg layouts | Layout is not the classic one | H20.10 | F | FIXED | 122067c9 games/src/mahjongg.rs:96, 151-157 (reads H default.layout, else classic_layout) | none |
| D8-memo-1 | memo | H games/memo.c:134 | No window at all | H20.10 | C | FIXED | 122067c9 games/src/tools.rs:281-285; play.rs:952-1040 (MemoGui with B3 menu) | none |
| D8-r9draw-1 | r9-draw | H libdraw emenuhit, keyboard.h | No menuhit helper and no K* runes | H20.10 | F | FIXED | 9bee40f2 r9-draw/src/menu.rs:43-224; keyboard.rs:3-20 | none |
| D9-life-1 | life | H games/life.c:302-334 | Only RLE is parsed; `.`/`x` pattern files are silently replaced by a built-in | H20.10 | F | OPEN | games/src/tools.rs:170-186 | Parse `.`/`x` rows |
| D9-life-2 | life | H life.c:301 | No /sys/games/lib/life/<name> fallback | H20.10 | F | OPEN | games/src/tools.rs:165-166 | Add the fallback |
| D9-life-3 | life | H life.c:123-129, 216-223 | No -3 -o -r -b -d flags | H20.10 | F | OPEN | games/src/tools.rs:190 (only -g) | Add the flags |
| D9-catclock-1 | catclock | H games/catclock.c:223 | Starts at -h/-m (default 12:00), not localtime | H20.10 | F | OPEN | games/src/tools.rs:250-254 | Use wall time |
| D9-catclock-2 | catclock | — | Clock "runs 60x fast" | H20.10 | F | WRONG | Code at review time (4b4c1cfd^ tools.rs:413-416) and now (play.rs:1143-1146) both run `advance(1)` (1 second) every 4×250 ms ticks, which is real time | none |
| D9-blabs-1 | blabs | H games/blabs/blabs.c | Wrong program: a Markov text generator, not the libdraw animation | H20.10 | F | OPEN | games/src/tools.rs:320-333; textfun.rs:200 | Port the animation; rename the Markov tool |
| D9-ana-1 | ana | H games/ana.c:8,164,418-449 | CLI inverted: word from argv, dictionary from stdin; no /sys/games/lib/anawords | H20.10 | C | OPEN | games/src/tools.rs:292-310 | Read words from stdin, argv[1] = fixed count |
| D9-festoon-1 | festoon | H games/festoon.c:1436-1500 | Plain text, hard-coded date, no troff -mm, no -p -t -e -z -sN | H20.10 | F | OPEN | games/src/textfun.rs:174-196 (date at 184); tools.rs:312-318 | Emit .TL/.AU/.MT |
| D10-mk-1 | mk | H cmd/mk/run.c:84 | rc run without -e, so failing recipe steps are ignored | H20.11 | S | FIXED | 16b424aa devtools/src/build/mk.rs:139-158 (plan_for adds -e unless :E:, 164-166) | none |
| D10-mk-2 | mk | H mk/rc.c:4 | rc run without -I | H20.11 | F | FIXED | 16b424aa devtools/src/build/mk.rs:145-147 | none |
| D10-mk-3 | mk | H mk/plan9.c:159-200 exportenv | Lists flattened into one space-joined env value | H20.11 | C | FIXED | 16b424aa devtools/src/build/mk.rs:108-131 (NUL-separated on r9; empty list removed) | none |
| D10-mk-4 | mk | H plan9.c execsh | Recipe pre-expanded textually, even inside rc quotes | H20.11 | C | FIXED | 16b424aa devtools/src/build/mk.rs:1124 (raw node.recipe to rc on stdin, 173-181); display_recipe (789) is used only for echo | none |
| D10-mk-5 | mk | H cmd/mkfile:3,15,16 | No `` `{cmd} `` in assignments | H20.11 | C | FIXED | 16b424aa devtools/src/build/mk.rs:377, 578-640 (substitute_backquotes) | none |
| D10-mk-6 | mk | H mk NPROC | nproc fixed at 1; builds are always serial | H20.11 | F | OPEN | devtools/src/build/mk.rs:1624-1627 (main calls the serial `build`); build_parallel at 1240 is unused; no $NPROC | Honour NPROC through build_parallel |
| D11-yacc-1 | yacc | H /sys/lib/yaccpar | `yyval = ... : 0` breaks %union YYSTYPE | H20.11 | C | FIXED | f5be23d6 devtools/src/build/yacc.rs:1387-1392, 1423 (static yyzero) | none |
| D11-yacc-2 | yacc | H yaccpar | No `error` token recovery, no yyerrflag | H20.11 | C | FIXED | f5be23d6 devtools/src/build/yacc.rs:1395, 1413-1452 | none |
| D11-yacc-3 | yacc | H yacc.c:16-17 | y.tab.c includes stdio.h/stdlib.h, not Plan 9 headers | H20.11 | F | FIXED | f5be23d6 devtools/src/build/yacc.rs:1236-1251 (includes nothing; the prologue supplies them, as H does) | none |
| D11-yacc-4 | yacc | H yacc.c:1190-1210 | -D n, -s stem, -S rejected | H20.11 | F | FIXED | f5be23d6 devtools/src/build/yacc.rs:1610-1660 | -S accepted but has no effect (no stdio skeleton) |
| D11-yacc-5 | yacc | H yacc.c | y.tab.h, y.output, y.tab.rs always written | H20.11 | F | FIXED | devtools/src/build/yacc.rs:1611 (only y.tab.c unless -d/-v/-R) | none |
| D11-lex-1 | lex | H cmd/lex/lmain.c:98-119 | -t ignored: stdout empty, lex.yy.c written | H20.11 | C | FIXED | 74af23c9 devtools/src/build/lexgen.rs:924, 991-995 | none |
| D11-lex-2 | lex | H lmain.c | -9 (Plan 9 C) rejected | H20.11 | F | FIXED | 74af23c9 devtools/src/build/lexgen.rs:925, 728-741 (u.h/libc.h) | none |
| D11-lex-3 | lex | H lmain.c | Extra lex.yy.rs always written | H20.11 | F | FIXED | devtools/src/build/lexgen.rs:928, 1003-1012 (only with -R) | none |
| D12-tar-1 | tar | H cmd/tar.c (dirstat mode) | On r9 every mode recorded as 0644/0755; set_mode a no-op | H20.8 | S | FIXED | 89a00558 archivetools/src/tarcmd.rs:208-221 (r9 PermissionsExt), 366-385 create with mode, 396-410 wrmeta fwstat | none |
| D12-tar-2 | tar | H tar.c:1275-1335 | Keys T m R r u g P s i rejected | H20.8 | C | FIXED | 89a00558 archivetools/src/tarcmd.rs:80-98 | p/P/s/i accepted but have no effect (documented at tarcmd.rs:10-13) |
| D12-tar-3 | tar | H tar.c:136 relative | An absolute path aborts the whole extract | H20.8 | C | FIXED | 89a00558 archivetools/src/tarcmd.rs:256, 278-284 (`/x` becomes `./x`) | `..` names still refused (deliberate) |
| D12-tar-4 | tar | H tar.c match | Operand selection is a bare prefix match (`a` selects `ab/`) | H20.8 | C | FIXED | 89a00558 archivetools/src/tarcmd.rs:287-299 (whole-element match after cleanname) | none |
| D13-9660srv-1 | 9660srv | H cmd/9660srv | 9P on stdio; no /srv/9660 | H20.1 | C | FIXED | 806c1a99/c570325a fstools/src/cli.rs:507-525, 539-543 (posts /srv/9660; device at attach, fstools/src/device.rs:39-53; -s is stdio) | none |
| D13-9660srv-2 | 9660srv | H 9660srv | Image read whole into memory | none | F | OPEN | fstools/src/cli.rs:528-531 (read_file) | Read blocks from the device (read-only is correct here) |
| D13-cdfs-1 | cdfs | H cmd/cdfs/main.c:700,737 | cdfs is an alias of 9660srv; H cdfs is the CD-writer fs at /mnt/cd (new) | H20.1 | F | OPEN | fstools/src/cli.rs:26 | Drop the alias or port cdfs. Not staged |
| D13-dossrv-1 | dossrv | H cmd/dossrv | 9P on stdio; no /srv/dos | H20.1 | C | FIXED | 806c1a99 fstools/src/cli.rs:546-552, 507-525 | none |
| D13-dossrv-2 | dossrv | H dossrv | "Read-only, image slurped". In fact writes are accepted in memory and never reach the image | none | S | OPEN | fstools/src/cli.rs:533-535 (read_file); fat.rs:494-512 (in-memory write_file); no write-back anywhere | Write through to the device. The finding's "read-only" is inaccurate: the real effect is silent loss |
| D13-ext2srv-1 | ext2srv | H cmd/ext2srv | 9P on stdio; no /srv/ext2 | H20.1 | C | FIXED | 806c1a99 fstools/src/cli.rs:554-559 | none |
| D13-ext2srv-2 | ext2srv | H ext2srv | Image slurped; writes kept in memory and lost | none | S | OPEN | fstools/src/cli.rs:537-539; ext2.rs:483, 663 (in-memory) | Write through |
| D13-srvfs-1 | srvfs | H cmd/srvfs.c | 9P on stdio; no /srv/<name> | H20.1 | C | FIXED | 806c1a99/c570325a fstools/src/cli.rs:562-589 (Lasting post, perm 0600 or -p) | Serves its own HostFs and does not exec exportfs; -e and -P are parsed but not used |
| D13-partfs-1 | partfs | H cmd/disk/partfs.c | 9P on stdio; no mount on /dev | H20.1 | C | FIXED | 806c1a99 fstools/src/cli.rs:148-169 (-m /dev MBEFORE, -s) | none |
| D13-partfs-2 | partfs | H disk/partfs.c | Disk image slurped; partition writes go to the in-memory copy only | none | S | OPEN | fstools/src/cli.rs:160; partfs.rs:177-193 | Write through to the image |
| D13-archfs-1 | archfs | H cmd/archfs.c | 9P on stdio; no /mnt/arch | H20.1 | C | FIXED | 806c1a99 fstools/src/cli.rs:623-648 | none (read-only matches H) |
| D13-wikifs-1 | wikifs | H cmd/wikifs | 9P on stdio; no post or mount | H20.1 | C | FIXED | 806c1a99 fstools/src/cli.rs:660-691 (/mnt/wiki MREPL\|MCREATE, -s) | none |
| D13-wikifs-2 | wikifs | H wikifs | Dir loaded into memory; page writes committed in memory, never to the dir | none | S | OPEN | fstools/src/cli.rs:672-686; wikifs.rs:238-253 (no std::fs) | Persist to the wiki dir |
| D13-pipefile-1 | pipefile | H cmd/pipefile.c:7-53 | `-i` stdio 9P only; wrong model and CLI (H: `pipefile [-d] [-r cmd] [-w cmd] file` binds a pipe over a file) | H20.1 | C | OPEN | fstools/src/cli.rs:592-611; stub.rs:20-35 | Port the H model. Not staged |
| D14-discover-1 | discover | — (r9-only) | Status text written to /srv/<name>.status, which devsrv rejects | H20.3 | C | FIXED | fc392af7 discover/src/lib.rs:659-661 (status_path = `<project_path>.status`), 491-494; main.rs:301-310 | none |
| D-audiomux-1 | audiomux | 9F mixfs (analogue) | `serve` is 9P on stdio only | H20.1 | F | OPEN | audiomux/src/main.rs:107-133 | r9-only, not staged |
| D-pixel-1 | games, guitools | — | Apps sent kernel-order RGBA; tested helpers sent BGRA (latent) | none | F | FIXED | 05bed72c r9-draw Image::load_rgba packs per channel (r9-draw/src/image.rs:214-229); apps use load_rgba: games/src/gui.rs:178, render.rs:39, guitools/src/tools.rs:532, canvas.rs:135, jpgtools.rs:550 | wire_bgra helpers remain test-only (games/src/canvas.rs:279, guitools/src/pixel.rs:202) |
| D-nm-1 | nm | H cmd/nm.c:61,269 | -s means "symdef" in r9 but "don't sort" in H | H20.11 | F | OPEN | devtools/src/obj/nm.rs:26, 55-61 | Match H |
| D-nm-2 | nm | H nm.c:59 | -h (no file prefix) ignored; -T ignored | H20.11 | F | OPEN | devtools/src/obj/nm.rs:28, 150 | Match H |
| D-cpp-1 | cpp | H cmd/cpp/nlist.c:137 | -M (dependency output) accepted and ignored | H20.11 | F | OPEN | devtools/src/build/cpp.rs:551 | Emit deps |
| D-cpp-2 | cpp | H cpp/nlist.c:143 | `-+` rejected (the match is on "+") | H20.11 | F | OPEN | devtools/src/build/cpp.rs:551, 566-568 | Match "-+" |
