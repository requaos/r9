# Phase 12 — Complete Harvey Userland Inventory (Full Source Tree Audit)

**Audit Date:** 2026-12-12  
**Harvey Reference:** `/Users/neilskinner/code/harvey` (`c697666ba315`)  
**Method:** Parsed every single-file `sys/src/cmd/*.c`, every standalone `sys/src/cmd/<dir>/`, every `TARG=`/`ALLTARG=` build target across grouped `mkfile`s (`auth`, `aux`, `con`, `dial`, `disk`, `fossil`, `ip`, `jpg`, `lp`, `ndb`, `postscript`, `replica`, `tapefs`, `upas`, `usb`, `vac`, `venti`, `vnc`), `sys/src/9k/boot/boot.c`, `sys/src/games/`, and `rc/bin/`, cross-referenced against `xtask/manifests/{amd64,arm64}/*.toml` and r9's landed Rust crates (excluding internal library/helper `.c` files).

> **Why this file exists alongside `12-HARVEY-INVENTORY.md`:** `12-HARVEY-INVENTORY.md` audited only the minimal gate binaries staged in `xtask/manifests/*.toml`. This document audits **every buildable userland executable** in the entire Harvey tree — including `boot`, `init`, `sys/src/games/`, compression tools, viewers, `disk/`, `aux/`, and `rc/bin/` — so nothing is missed.

## Summary Counts

| Status | Total Harvey Executables | In `xtask/manifests/` | Missing from Manifests |
|---|---:|---:|---:|
| `PORTED` | 29 | 21 | 8 |
| `PHASE-11` | 6 | 5 | 1 |
| `BOOTSTRAP-KEEP` | 10 | 4 | 6 |
| `SUPERSEDED-BY-R9` | 60 | 32 | 28 |
| `RETIRE-ARCH` | 28 | 0 | 28 |
| `PORT-NEEDED` | 404 | 97 | 307 |
| **Total Compiled Executables** | **537** | **159** | **378** |
| **`rc/bin/` Shell Scripts** | **197** | *(subset staged)* | *(run natively under Rust `rc`)* |

### Status Legend
- **`PORTED`**: Pure-Rust replacement already landed on `main` (ready for manifest swap).
- **`PHASE-11`**: Ported on `plan-11-base-cli` (`rc`, `bind`, `mount`, `cat`, `echo`, `ls`) — ready to merge.
- **`BOOTSTRAP-KEEP`**: Deliberately retained carried bootstrap C compiler/assembler/linker (`6a/6c/6l`, `7a/7c/7l`, `cc`, `ld`, `cpp`, `pcc`, plus classic APE).
- **`SUPERSEDED-BY-R9`**: Replaced architecturally by r9's native subsystem (`factotum`+`domctl`+`enrollsrv`+`roadssrv`+`r9-rbac`, or pure-Rust `fossil/`+`venti/`).
- **`RETIRE-ARCH`**: Legacy Plan 9 compilers for non-r9 ISAs (386, ARM32, MIPS, PowerPC, SPARC, Alpha).
- **`PORT-NEEDED`**: Real Harvey userland executable/daemon/game not yet ported to Rust.

## Boot & Init (2 total — 0 ported/Phase-11, 2 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `boot` | `sys/src/9k/boot/boot.c` | yes (14) | `PORT-NEEDED` | First process exec'd by kernel; mounts bootfs via paqfs and execs /<arch>/init |
| `init` | `sys/src/cmd/init.c` | yes (14) | `PORT-NEEDED` | PID-1 namespace/env setup (newns /lib/namespace, pri 10, cpurc/termrc, /bin/rc loop) |

## Core CLI & Namespace (62 total — 23 ported/Phase-11, 39 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `basename` | `sys/src/cmd/basename.c` | yes (5) | `PORT-NEEDED` |  |
| `bind` | `sys/src/cmd/bind.c` | yes (7) | `PHASE-11` | Ported on plan-11-base-cli (ready to merge) |
| `bsplit` | `sys/src/cmd/bsplit.c` | no | `PORT-NEEDED` |  |
| `cat` | `sys/src/cmd/cat.c` | yes (14) | `PHASE-11` | Ported on plan-11-base-cli (ready to merge) |
| `chgrp` | `sys/src/cmd/chgrp.c` | no | `PORT-NEEDED` |  |
| `chmod` | `sys/src/cmd/chmod.c` | yes (3) | `PORT-NEEDED` |  |
| `cleanname` | `sys/src/cmd/cleanname.c` | no | `PORT-NEEDED` |  |
| `cmp` | `sys/src/cmd/cmp.c` | yes (5) | `PORT-NEEDED` |  |
| `comm` | `sys/src/cmd/comm.c` | yes (5) | `PORT-NEEDED` |  |
| `cp` | `sys/src/cmd/cp.c` | yes (3) | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `date` | `sys/src/cmd/date.c` | yes (5) | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `dd` | `sys/src/cmd/dd.c` | yes (5) | `PORT-NEEDED` |  |
| `diff` | `sys/src/cmd/diff/` | no | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `du` | `sys/src/cmd/du.c` | yes (5) | `PORT-NEEDED` |  |
| `echo` | `sys/src/cmd/echo.c` | yes (14) | `PHASE-11` | Ported on plan-11-base-cli (ready to merge) |
| `ecp` | `sys/src/cmd/ecp.c` | no | `PORT-NEEDED` |  |
| `fcp` | `sys/src/cmd/fcp.c` | no | `PORT-NEEDED` |  |
| `file` | `sys/src/cmd/file.c` | no | `PORT-NEEDED` |  |
| `grep` | `sys/src/cmd/grep/` | yes (6) | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `idiff` | `sys/src/cmd/idiff.c` | no | `PORT-NEEDED` |  |
| `join` | `sys/src/cmd/join.c` | yes (5) | `PORT-NEEDED` |  |
| `lock` | `sys/src/cmd/lock.c` | no | `PORT-NEEDED` |  |
| `ls` | `sys/src/cmd/ls.c` | yes (14) | `PHASE-11` | Ported on plan-11-base-cli (ready to merge) |
| `md5sum` | `sys/src/cmd/md5sum.c` | yes (5) | `PORT-NEEDED` |  |
| `mkdir` | `sys/src/cmd/mkdir.c` | yes (3) | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `mntgen` | `sys/src/cmd/mntgen.c` | yes (3) | `PORT-NEEDED` |  |
| `mount` | `sys/src/cmd/mount.c` | no | `PHASE-11` | Ported on plan-11-base-cli (ready to merge) |
| `mtime` | `sys/src/cmd/mtime.c` | no | `PORT-NEEDED` |  |
| `mv` | `sys/src/cmd/mv.c` | yes (3) | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `nmount` | `sys/src/cmd/nmount.c` | no | `PORT-NEEDED` |  |
| `ns` | `sys/src/cmd/ns.c` | no | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `pbd` | `sys/src/cmd/pbd.c` | no | `PORT-NEEDED` |  |
| `pipefile` | `sys/src/cmd/pipefile.c` | no | `PORT-NEEDED` |  |
| `ps` | `sys/src/cmd/ps.c` | yes (14) | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `pump` | `sys/src/cmd/pump.c` | no | `PORT-NEEDED` |  |
| `pwd` | `sys/src/cmd/pwd.c` | no | `PORT-NEEDED` |  |
| `rc` | `sys/src/cmd/rc/` | yes (14) | `PHASE-11` | Ported on plan-11-base-cli (ready to merge) |
| `read` | `sys/src/cmd/read.c` | yes (5) | `PORT-NEEDED` |  |
| `rm` | `sys/src/cmd/rm.c` | yes (3) | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `seconds` | `sys/src/cmd/seconds.c` | no | `PORT-NEEDED` |  |
| `sed` | `sys/src/cmd/sed.c` | yes (7) | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `seq` | `sys/src/cmd/seq.c` | yes (7) | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `sha1sum` | `sys/src/cmd/sha1sum.c` | yes (8) | `PORT-NEEDED` |  |
| `sleep` | `sys/src/cmd/sleep.c` | yes (7) | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `sort` | `sys/src/cmd/sort.c` | yes (7) | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `split` | `sys/src/cmd/split.c` | yes (3) | `PORT-NEEDED` |  |
| `srv` | `sys/src/cmd/srv.c` | yes (3) | `PORT-NEEDED` |  |
| `srvfs` | `sys/src/cmd/srvfs.c` | no | `PORT-NEEDED` |  |
| `strings` | `sys/src/cmd/strings.c` | yes (5) | `PORT-NEEDED` |  |
| `sum` | `sys/src/cmd/sum.c` | yes (5) | `PORT-NEEDED` |  |
| `swap` | `sys/src/cmd/swap.c` | no | `PORT-NEEDED` |  |
| `tail` | `sys/src/cmd/tail.c` | yes (5) | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `tee` | `sys/src/cmd/tee.c` | yes (3) | `PORT-NEEDED` |  |
| `test` | `sys/src/cmd/test.c` | yes (9) | `PORT-NEEDED` |  |
| `time` | `sys/src/cmd/time.c` | yes (5) | `PORT-NEEDED` |  |
| `touch` | `sys/src/cmd/touch.c` | yes (3) | `PORT-NEEDED` |  |
| `tr` | `sys/src/cmd/tr.c` | yes (5) | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `uniq` | `sys/src/cmd/uniq.c` | yes (4) | `PORTED` | sys/src/libstd_r9/examples/coreutils/ |
| `unmount` | `sys/src/cmd/unmount.c` | no | `PORT-NEEDED` |  |
| `walk` | `sys/src/cmd/walk.c` | no | `PORT-NEEDED` |  |
| `wc` | `sys/src/cmd/wc.c` | yes (7) | `PORTED` | sys/src/libstd_r9/examples/wc/ |
| `xd` | `sys/src/cmd/xd.c` | yes (5) | `PORT-NEEDED` |  |

## Text, Math & Utilities (26 total — 0 ported/Phase-11, 26 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `ascii` | `sys/src/cmd/ascii.c` | no | `PORT-NEEDED` |  |
| `awk` | `sys/src/cmd/awk/` | yes (6) | `PORT-NEEDED` |  |
| `bc` | `sys/src/cmd/bc.c` | yes (3) | `PORT-NEEDED` |  |
| `cal` | `sys/src/cmd/cal.c` | yes (5) | `PORT-NEEDED` |  |
| `calendar` | `sys/src/cmd/calendar.c` | no | `PORT-NEEDED` |  |
| `col` | `sys/src/cmd/col.c` | no | `PORT-NEEDED` |  |
| `dc` | `sys/src/cmd/dc.c` | yes (7) | `PORT-NEEDED` |  |
| `deroff` | `sys/src/cmd/deroff.c` | no | `PORT-NEEDED` |  |
| `dict` | `sys/src/cmd/dict/` | no | `PORT-NEEDED` |  |
| `factor` | `sys/src/cmd/factor.c` | no | `PORT-NEEDED` |  |
| `fmt` | `sys/src/cmd/fmt.c` | yes (5) | `PORT-NEEDED` |  |
| `fortune` | `sys/src/cmd/fortune.c` | no | `PORT-NEEDED` |  |
| `freq` | `sys/src/cmd/freq.c` | no | `PORT-NEEDED` |  |
| `histogram` | `sys/src/cmd/histogram.c` | no | `PORT-NEEDED` |  |
| `hoc` | `sys/src/cmd/hoc/` | no | `PORT-NEEDED` |  |
| `iconv` | `sys/src/cmd/iconv.c` | no | `PORT-NEEDED` |  |
| `look` | `sys/src/cmd/look.c` | yes (3) | `PORT-NEEDED` |  |
| `mc` | `sys/src/cmd/mc.c` | no | `PORT-NEEDED` |  |
| `p` | `sys/src/cmd/p.c` | no | `PORT-NEEDED` |  |
| `pr` | `sys/src/cmd/pr.c` | yes (5) | `PORT-NEEDED` |  |
| `primes` | `sys/src/cmd/primes.c` | no | `PORT-NEEDED` |  |
| `random` | `sys/src/cmd/random.c` | no | `PORT-NEEDED` |  |
| `spell` | `sys/src/cmd/spell/` | no | `PORT-NEEDED` |  |
| `tcs` | `sys/src/cmd/tcs/` | no | `PORT-NEEDED` |  |
| `unicode` | `sys/src/cmd/unicode.c` | no | `PORT-NEEDED` |  |
| `units` | `sys/src/cmd/units.c` | yes (5) | `PORT-NEEDED` |  |

## Compression & Archives (17 total — 0 ported/Phase-11, 17 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `bzip2` | `sys/src/cmd/bzip2/` | no | `PORT-NEEDED` |  |
| `compress` | `sys/src/cmd/compress/` | no | `PORT-NEEDED` |  |
| `gzip` | `sys/src/cmd/gzip/` | no | `PORT-NEEDED` |  |
| `lzip` | `sys/src/cmd/lzip/` | no | `PORT-NEEDED` |  |
| `tapefs/32vfs` | `sys/src/cmd/tapefs/` | no | `PORT-NEEDED` |  |
| `tapefs/cpiofs` | `sys/src/cmd/tapefs/` | no | `PORT-NEEDED` |  |
| `tapefs/tapfs` | `sys/src/cmd/tapefs/` | no | `PORT-NEEDED` |  |
| `tapefs/tarfs` | `sys/src/cmd/tapefs/` | no | `PORT-NEEDED` |  |
| `tapefs/tpfs` | `sys/src/cmd/tapefs/` | no | `PORT-NEEDED` |  |
| `tapefs/v10fs` | `sys/src/cmd/tapefs/` | no | `PORT-NEEDED` |  |
| `tapefs/v6fs` | `sys/src/cmd/tapefs/` | no | `PORT-NEEDED` |  |
| `tapefs/zipfs` | `sys/src/cmd/tapefs/` | no | `PORT-NEEDED` |  |
| `tar` | `sys/src/cmd/tar.c` | yes (3) | `PORT-NEEDED` |  |
| `tarsplit` | `sys/src/cmd/tarsplit/` | no | `PORT-NEEDED` |  |
| `vac/unvac` | `sys/src/cmd/vac/` | no | `PORT-NEEDED` |  |
| `vac/vac` | `sys/src/cmd/vac/` | no | `PORT-NEEDED` |  |
| `vac/vacfs` | `sys/src/cmd/vac/` | no | `PORT-NEEDED` |  |

## GUI, Windowing & Media (43 total — 3 ported/Phase-11, 40 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `abaco` | `sys/src/cmd/abaco/` | no | `PORT-NEEDED` |  |
| `acme` | `sys/src/cmd/acme/` | no | `PORTED` | sys/src/libstd_r9/examples/acme/ |
| `astro` | `sys/src/cmd/astro/` | no | `PORT-NEEDED` |  |
| `awd` | `sys/src/cmd/awd.c` | yes (1) | `PORT-NEEDED` |  |
| `clock` | `sys/src/cmd/clock.c` | no | `PORT-NEEDED` |  |
| `colors` | `sys/src/cmd/colors.c` | no | `PORT-NEEDED` |  |
| `crop` | `sys/src/cmd/crop.c` | no | `PORT-NEEDED` |  |
| `faces` | `sys/src/cmd/faces/` | no | `PORT-NEEDED` |  |
| `getmap` | `sys/src/cmd/getmap.c` | no | `PORT-NEEDED` |  |
| `graph` | `sys/src/cmd/graph/` | no | `PORT-NEEDED` |  |
| `gview` | `sys/src/cmd/gview.c` | no | `PORT-NEEDED` |  |
| `jpg/bmp` | `sys/src/cmd/jpg/` | no | `PORT-NEEDED` |  |
| `jpg/gif` | `sys/src/cmd/jpg/` | no | `PORT-NEEDED` |  |
| `jpg/ico` | `sys/src/cmd/jpg/` | no | `PORT-NEEDED` |  |
| `jpg/jpg` | `sys/src/cmd/jpg/` | no | `PORT-NEEDED` |  |
| `jpg/png` | `sys/src/cmd/jpg/` | no | `PORT-NEEDED` |  |
| `jpg/ppm` | `sys/src/cmd/jpg/` | no | `PORT-NEEDED` |  |
| `jpg/tga` | `sys/src/cmd/jpg/` | no | `PORT-NEEDED` |  |
| `jpg/togif` | `sys/src/cmd/jpg/` | no | `PORT-NEEDED` |  |
| `jpg/toico` | `sys/src/cmd/jpg/` | no | `PORT-NEEDED` |  |
| `jpg/topng` | `sys/src/cmd/jpg/` | no | `PORT-NEEDED` |  |
| `jpg/toppm` | `sys/src/cmd/jpg/` | no | `PORT-NEEDED` |  |
| `jpg/v210` | `sys/src/cmd/jpg/` | no | `PORT-NEEDED` |  |
| `jpg/yuv` | `sys/src/cmd/jpg/` | no | `PORT-NEEDED` |  |
| `kbmap` | `sys/src/cmd/kbmap.c` | no | `PORT-NEEDED` |  |
| `lens` | `sys/src/cmd/lens.c` | no | `PORT-NEEDED` |  |
| `map` | `sys/src/cmd/map/` | no | `PORT-NEEDED` |  |
| `mclock` | `sys/src/cmd/mclock.c` | no | `PORT-NEEDED` |  |
| `mug` | `sys/src/cmd/mug.c` | no | `PORT-NEEDED` |  |
| `page` | `sys/src/cmd/page/` | no | `PORT-NEEDED` |  |
| `plot` | `sys/src/cmd/plot/` | no | `PORT-NEEDED` |  |
| `plumb` | `sys/src/cmd/plumb/` | yes (1) | `PORTED` | sys/src/libstd_r9/examples/acme/ (plumber core) |
| `resample` | `sys/src/cmd/resample.c` | no | `PORT-NEEDED` |  |
| `rio` | `sys/src/cmd/rio/` | yes (1) | `PORTED` | sys/src/libstd_r9/examples/rio/ |
| `samterm` | `sys/src/cmd/samterm/` | no | `PORT-NEEDED` |  |
| `scat` | `sys/src/cmd/scat/` | no | `PORT-NEEDED` |  |
| `screenlock` | `sys/src/cmd/screenlock.c` | no | `PORT-NEEDED` |  |
| `stats` | `sys/src/cmd/stats.c` | no | `PORT-NEEDED` |  |
| `tweak` | `sys/src/cmd/tweak.c` | no | `PORT-NEEDED` |  |
| `vnc/vncs` | `sys/src/cmd/vnc/` | no | `PORT-NEEDED` |  |
| `vnc/vncv` | `sys/src/cmd/vnc/` | no | `PORT-NEEDED` |  |
| `vt` | `sys/src/cmd/vt/` | no | `PORT-NEEDED` |  |
| `winwatch` | `sys/src/cmd/winwatch.c` | no | `PORT-NEEDED` |  |

## Games & Media (`sys/src/games/`) (18 total — 0 ported/Phase-11, 18 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `games/4s` | `sys/src/games/4s` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/5s` | `sys/src/games/5s` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/ana` | `sys/src/games/ana` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/blabs` | `sys/src/games/blabs` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/catclock` | `sys/src/games/catclock` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/festoon` | `sys/src/games/festoon` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/juggle` | `sys/src/games/juggle` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/life` | `sys/src/games/life` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/mahjongg` | `sys/src/games/mahjongg` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/memo` | `sys/src/games/memo` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/mp3dec` | `sys/src/games/mp3dec` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/mp3enc` | `sys/src/games/mp3enc` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/music/jukebox` | `sys/src/games/music/jukebox` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/music/jukefs` | `sys/src/games/music/jukefs` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/music/playlistfs` | `sys/src/games/music/playlistfs` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/sokoban` | `sys/src/games/sokoban` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/sudoku` | `sys/src/games/sudoku` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |
| `games/xs` | `sys/src/games/xs` | no | `PORT-NEEDED` | Not in boot manifests; uses r9-draw / devaudio |

## Editors & Document Tools (42 total — 1 ported/Phase-11, 41 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `ed` | `sys/src/cmd/ed.c` | yes (3) | `PORT-NEEDED` |  |
| `eqn` | `sys/src/cmd/eqn/` | no | `PORT-NEEDED` |  |
| `grap` | `sys/src/cmd/grap/` | no | `PORT-NEEDED` |  |
| `gs` | `sys/src/cmd/gs/` | no | `PORT-NEEDED` |  |
| `html2ms` | `sys/src/cmd/html2ms.c` | no | `PORT-NEEDED` |  |
| `htmlfmt` | `sys/src/cmd/htmlfmt/` | no | `PORT-NEEDED` |  |
| `htmlroff` | `sys/src/cmd/htmlroff/` | no | `PORT-NEEDED` |  |
| `lp/LOCK` | `sys/src/cmd/lp/` | no | `PORT-NEEDED` |  |
| `lp/lpdaemon` | `sys/src/cmd/lp/` | no | `PORT-NEEDED` |  |
| `lp/lpdsend` | `sys/src/cmd/lp/` | no | `PORT-NEEDED` |  |
| `lp/lpsend` | `sys/src/cmd/lp/` | no | `PORT-NEEDED` |  |
| `lp/tonet` | `sys/src/cmd/lp/` | no | `PORT-NEEDED` |  |
| `ms2html` | `sys/src/cmd/ms2html.c` | no | `PORT-NEEDED` |  |
| `pic` | `sys/src/cmd/pic/` | no | `PORT-NEEDED` |  |
| `postscript/cropmarks` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/download` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/g3p9bit` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/grabit` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/hardcopy` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/mpictures` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/p9bitpost` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/picpack` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/postbgi` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/postdaisy` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/postdmd` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/postgif` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/postmd` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/postprint` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/postreverse` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/posttek` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/printfont` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/psencoding` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/psfiles` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/tcpostio` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/text2post` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/tr2post` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `postscript/trofftable` | `sys/src/cmd/postscript/` | no | `PORT-NEEDED` |  |
| `proof` | `sys/src/cmd/proof/` | no | `PORT-NEEDED` |  |
| `sam` | `sys/src/cmd/sam/` | no | `PORTED` | sys/src/libstd_r9/examples/sam/ |
| `tbl` | `sys/src/cmd/tbl/` | no | `PORT-NEEDED` |  |
| `troff` | `sys/src/cmd/troff/` | no | `PORT-NEEDED` |  |
| `troff2html` | `sys/src/cmd/troff2html/` | no | `PORT-NEEDED` |  |

## Filesystems & Storage (67 total — 4 ported/Phase-11, 35 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `9660srv` | `sys/src/cmd/9660srv/` | no | `PORT-NEEDED` |  |
| `9nfs` | `sys/src/cmd/9nfs/` | no | `PORT-NEEDED` |  |
| `aquarela` | `sys/src/cmd/aquarela/` | no | `PORT-NEEDED` |  |
| `archfs` | `sys/src/cmd/archfs.c` | no | `PORT-NEEDED` |  |
| `cdfs` | `sys/src/cmd/cdfs/` | no | `PORT-NEEDED` |  |
| `cfs` | `sys/src/cmd/cfs/` | no | `PORT-NEEDED` |  |
| `cifs` | `sys/src/cmd/cifs/` | no | `PORT-NEEDED` |  |
| `cwfs` | `sys/src/cmd/cwfs/` | no | `PORT-NEEDED` |  |
| `disk/9660/dump9660` | `sys/src/cmd/disk/` | no | `PORT-NEEDED` |  |
| `disk/9660/mk9660` | `sys/src/cmd/disk/` | no | `PORT-NEEDED` |  |
| `disk/exsort` | `sys/src/cmd/disk/` | no | `PORT-NEEDED` |  |
| `disk/format` | `sys/src/cmd/disk/` | no | `PORT-NEEDED` |  |
| `disk/kfs` | `sys/src/cmd/disk/` | no | `PORT-NEEDED` |  |
| `disk/kfscmd` | `sys/src/cmd/disk/` | no | `PORT-NEEDED` |  |
| `disk/mbr` | `sys/src/cmd/disk/` | no | `PORT-NEEDED` |  |
| `disk/mkext` | `sys/src/cmd/disk/` | no | `PORT-NEEDED` |  |
| `disk/mkfs` | `sys/src/cmd/disk/` | no | `PORT-NEEDED` |  |
| `disk/partfs` | `sys/src/cmd/disk/` | no | `PORT-NEEDED` |  |
| `disk/prep` | `sys/src/cmd/disk/` | no | `PORT-NEEDED` |  |
| `disk/prep/fdisk` | `sys/src/cmd/disk/` | no | `PORT-NEEDED` |  |
| `dossrv` | `sys/src/cmd/dossrv/` | no | `PORT-NEEDED` |  |
| `ext2srv` | `sys/src/cmd/ext2srv/` | no | `PORT-NEEDED` |  |
| `fossil/conf` | `sys/src/cmd/fossil/` | no | `SUPERSEDED-BY-R9` | Harvey fossil admin tool; r9 uses pure-Rust fossil/ + fossilsrv/ (port CLI subcommands as needed) |
| `fossil/flchk` | `sys/src/cmd/fossil/` | no | `SUPERSEDED-BY-R9` | Harvey fossil admin tool; r9 uses pure-Rust fossil/ + fossilsrv/ (port CLI subcommands as needed) |
| `fossil/flfmt` | `sys/src/cmd/fossil/` | no | `SUPERSEDED-BY-R9` | Harvey fossil admin tool; r9 uses pure-Rust fossil/ + fossilsrv/ (port CLI subcommands as needed) |
| `fossil/fossil` | `sys/src/cmd/fossil/` | no | `PORTED` | fossil/ + sys/src/libstd_r9/examples/fossilsrv/ |
| `fossil/last` | `sys/src/cmd/fossil/` | no | `SUPERSEDED-BY-R9` | Harvey fossil admin tool; r9 uses pure-Rust fossil/ + fossilsrv/ (port CLI subcommands as needed) |
| `fossil/view` | `sys/src/cmd/fossil/` | no | `SUPERSEDED-BY-R9` | Harvey fossil admin tool; r9 uses pure-Rust fossil/ + fossilsrv/ (port CLI subcommands as needed) |
| `fscfs` | `sys/src/cmd/fscfs/` | no | `PORT-NEEDED` |  |
| `history` | `sys/src/cmd/history.c` | no | `PORT-NEEDED` |  |
| `lnfs` | `sys/src/cmd/lnfs.c` | no | `PORT-NEEDED` |  |
| `nfs` | `sys/src/cmd/nfs.c` | no | `PORT-NEEDED` |  |
| `paqfs` | `sys/src/cmd/paqfs/` | yes (14) | `PORTED` | sys/src/libstd_r9/examples/paqfs/ |
| `ramcfs` | `sys/src/cmd/ramcfs/` | no | `PORT-NEEDED` |  |
| `ramfs` | `sys/src/cmd/ramfs.c` | yes (8) | `PORTED` | sys/src/libstd_r9/examples/ramfs/ |
| `ratfs` | `sys/src/cmd/ratfs/` | no | `PORT-NEEDED` |  |
| `replica/applychanges` | `sys/src/cmd/replica/` | no | `PORT-NEEDED` |  |
| `replica/applylog` | `sys/src/cmd/replica/` | no | `PORT-NEEDED` |  |
| `replica/compactdb` | `sys/src/cmd/replica/` | no | `PORT-NEEDED` |  |
| `replica/updatedb` | `sys/src/cmd/replica/` | no | `PORT-NEEDED` |  |
| `srvold9p` | `sys/src/cmd/srvold9p/` | no | `PORT-NEEDED` |  |
| `unlnfs` | `sys/src/cmd/unlnfs.c` | no | `PORT-NEEDED` |  |
| `venti/copy` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/read` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/ro` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/buildindex` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/checkarenas` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/checkindex` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/clumpstats` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/conf` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/findscore` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/fixarenas` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/fmtarenas` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/fmtbloom` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/fmtindex` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/fmtisect` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/mirrorarenas` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/printarena` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/printarenapart` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/rdarena` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/syncindex` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/venti` | `sys/src/cmd/venti/` | no | `PORTED` | venti/ + sys/src/libstd_r9/examples/ventisrv/ |
| `venti/srv/verifyarena` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/srv/wrarena` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/sync` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `venti/write` | `sys/src/cmd/venti/` | no | `SUPERSEDED-BY-R9` | Harvey venti admin tool; r9 uses pure-Rust venti/ + ventisrv/ (port CLI subcommands as needed) |
| `wikifs` | `sys/src/cmd/wikifs/` | no | `PORT-NEEDED` |  |

## Networking, IP, NDB & Remote (79 total — 2 ported/Phase-11, 77 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `aan` | `sys/src/cmd/aan.c` | yes (3) | `PORT-NEEDED` |  |
| `cec` | `sys/src/cmd/cec/` | no | `PORT-NEEDED` |  |
| `con/con` | `sys/src/cmd/con/` | no | `PORT-NEEDED` |  |
| `con/hayes` | `sys/src/cmd/con/` | no | `PORT-NEEDED` |  |
| `con/xmr` | `sys/src/cmd/con/` | no | `PORT-NEEDED` |  |
| `con/xms` | `sys/src/cmd/con/` | no | `PORT-NEEDED` |  |
| `cpu` | `sys/src/cmd/cpu.c` | yes (2) | `PORTED` | sys/src/libstd_r9/examples/cpusrv/ |
| `dial/at` | `sys/src/cmd/dial/` | yes (1) | `PORT-NEEDED` |  |
| `dial/drain` | `sys/src/cmd/dial/` | yes (1) | `PORT-NEEDED` |  |
| `dial/expect` | `sys/src/cmd/dial/` | yes (1) | `PORT-NEEDED` |  |
| `dial/pass` | `sys/src/cmd/dial/` | yes (1) | `PORT-NEEDED` |  |
| `execnet` | `sys/src/cmd/execnet/` | no | `PORT-NEEDED` |  |
| `exportfs` | `sys/src/cmd/exportfs/` | yes (3) | `PORTED` | port/src/exportfs.rs + port/src/mesh.rs (#m) |
| `fax` | `sys/src/cmd/fax/` | no | `PORT-NEEDED` |  |
| `hget` | `sys/src/cmd/hget.c` | no | `PORT-NEEDED` |  |
| `il` | `sys/src/cmd/il/` | no | `PORT-NEEDED` |  |
| `import` | `sys/src/cmd/import.c` | yes (1) | `PORT-NEEDED` |  |
| `ip/6in4` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/dhcpclient` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/dhcpd` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/dhcpd/dhcpleases` | `sys/src/cmd/ip/` | no | `PORT-NEEDED` |  |
| `ip/ftpd` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/ftpfs` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/gping` | `sys/src/cmd/ip/` | no | `PORT-NEEDED` |  |
| `ip/hogports` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/httpd` | `sys/src/cmd/ip/` | no | `PORT-NEEDED` |  |
| `ip/httpd/imagemap` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/httpd/man2html` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/httpd/netlib_find` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/httpd/netlib_history` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/httpd/save` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/httpd/webls` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/httpd/websocket` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/httpd/wikipost` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/httpfile` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/imap4d` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/ipconfig` | `sys/src/cmd/ip/` | yes (9) | `PORT-NEEDED` |  |
| `ip/iscsisrv` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/linklocal` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/ping` | `sys/src/cmd/ip/` | yes (5) | `PORT-NEEDED` |  |
| `ip/ppp` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/pppoe` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/pptp` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/pptpd` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/rarpd` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/rexexec` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/rip` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/rlogind` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/snoopy` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/telnet` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/telnetd` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/tftpd` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/traceroute` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ip/udpecho` | `sys/src/cmd/ip/` | yes (5) | `PORT-NEEDED` |  |
| `ip/wol` | `sys/src/cmd/ip/` | yes (1) | `PORT-NEEDED` |  |
| `ndb/cs` | `sys/src/cmd/ndb/` | yes (3) | `PORT-NEEDED` |  |
| `ndb/csquery` | `sys/src/cmd/ndb/` | yes (3) | `PORT-NEEDED` |  |
| `ndb/dns` | `sys/src/cmd/ndb/` | yes (3) | `PORT-NEEDED` |  |
| `ndb/dnsdebug` | `sys/src/cmd/ndb/` | yes (3) | `PORT-NEEDED` |  |
| `ndb/dnsquery` | `sys/src/cmd/ndb/` | yes (3) | `PORT-NEEDED` |  |
| `ndb/dnstcp` | `sys/src/cmd/ndb/` | yes (3) | `PORT-NEEDED` |  |
| `ndb/inform` | `sys/src/cmd/ndb/` | yes (3) | `PORT-NEEDED` |  |
| `ndb/ipquery` | `sys/src/cmd/ndb/` | yes (3) | `PORT-NEEDED` |  |
| `ndb/mkdb` | `sys/src/cmd/ndb/` | yes (3) | `PORT-NEEDED` |  |
| `ndb/mkhash` | `sys/src/cmd/ndb/` | yes (3) | `PORT-NEEDED` |  |
| `ndb/mkhosts` | `sys/src/cmd/ndb/` | yes (3) | `PORT-NEEDED` |  |
| `ndb/query` | `sys/src/cmd/ndb/` | yes (3) | `PORT-NEEDED` |  |
| `netstat` | `sys/src/cmd/netstat.c` | no | `PORT-NEEDED` |  |
| `news` | `sys/src/cmd/news.c` | no | `PORT-NEEDED` |  |
| `nntpfs` | `sys/src/cmd/nntpfs.c` | no | `PORT-NEEDED` |  |
| `rx` | `sys/src/cmd/rx.c` | no | `PORT-NEEDED` |  |
| `ssh1` | `sys/src/cmd/ssh1/` | no | `PORT-NEEDED` |  |
| `ssh2` | `sys/src/cmd/ssh2/` | no | `PORT-NEEDED` |  |
| `telco` | `sys/src/cmd/telco/` | no | `PORT-NEEDED` |  |
| `tlsclient` | `sys/src/cmd/tlsclient.c` | no | `PORT-NEEDED` |  |
| `tlssrv` | `sys/src/cmd/tlssrv.c` | no | `PORT-NEEDED` |  |
| `webcookies` | `sys/src/cmd/webcookies.c` | no | `PORT-NEEDED` |  |
| `webfs` | `sys/src/cmd/webfs/` | no | `PORT-NEEDED` |  |
| `webfsget` | `sys/src/cmd/webfsget.c` | no | `PORT-NEEDED` |  |

## Mail, Chat & Messaging (24 total — 1 ported/Phase-11, 23 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `upas/alias/aliasmail` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/bayes` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/bayes/addhash` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/bayes/msgtok` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/filterkit/deliver` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/filterkit/list` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/filterkit/token` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/fs` | `sys/src/cmd/upas/` | no | `PORTED` | sys/src/libstd_r9/examples/upas/ (+ native r9-rbac) |
| `upas/marshal` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/ml` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/ml/mlmgr` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/ml/mlowner` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/ned/nedmail` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/pop3` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/q/qer` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/q/runq` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/scanmail` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/scanmail/testscan` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/send` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/send/filter` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/smtp` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/smtp/smtpd` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/unesc` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |
| `upas/vf` | `sys/src/cmd/upas/` | no | `PORT-NEEDED` |  |

## Auth & Security (38 total — 1 ported/Phase-11, 5 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `auth/as` | `sys/src/cmd/auth/` | yes (3) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/asn12dsa` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/asn12rsa` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/authsrv` | `sys/src/cmd/auth/` | yes (3) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/changeuser` | `sys/src/cmd/auth/` | yes (3) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/convkeys` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/convkeys2` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/cron` | `sys/src/cmd/auth/` | yes (1) | `PORT-NEEDED` |  |
| `auth/debug` | `sys/src/cmd/auth/` | yes (3) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/dsa2pub` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/dsa2ssh` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/dsagen` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/factotum` | `sys/src/cmd/auth/` | no | `PORTED` | sys/src/libstd_r9/examples/factotum/ |
| `auth/factotum/fgui` | `sys/src/cmd/auth/` | no | `PORT-NEEDED` |  |
| `auth/guard.srv` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/keyfs` | `sys/src/cmd/auth/` | yes (3) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/login` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/netkey` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/newns` | `sys/src/cmd/auth/` | yes (1) | `PORT-NEEDED` |  |
| `auth/none` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/passwd` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/pemdecode` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/pemencode` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/printnetkey` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/readnvram` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/rsa2csr` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/rsa2pub` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/rsa2ssh` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/rsa2x509` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/rsafill` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/rsagen` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/secstore` | `sys/src/cmd/auth/` | yes (3) | `PORT-NEEDED` |  |
| `auth/secstore/aescbc` | `sys/src/cmd/auth/` | yes (2) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/secstore/secstored` | `sys/src/cmd/auth/` | yes (2) | `PORT-NEEDED` |  |
| `auth/secstore/secuser` | `sys/src/cmd/auth/` | yes (2) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/uniq` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/warning` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |
| `auth/wrkey` | `sys/src/cmd/auth/` | yes (1) | `SUPERSEDED-BY-R9` | Superseded by r9 factotum + domctl + enrollsrv + roadssrv + r9-rbac |

## Dev, Build & Debug Tools (25 total — 0 ported/Phase-11, 24 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `acid` | `sys/src/cmd/acid/` | no | `PORT-NEEDED` |  |
| `ar` | `sys/src/cmd/ar.c` | no | `PORT-NEEDED` |  |
| `calls` | `sys/src/cmd/calls.c` | no | `PORT-NEEDED` |  |
| `cb` | `sys/src/cmd/cb/` | no | `PORT-NEEDED` |  |
| `db` | `sys/src/cmd/db/` | no | `PORT-NEEDED` |  |
| `git` | `sys/src/cmd/git/` | no | `PORT-NEEDED` |  |
| `go` | `sys/src/cmd/go/` | no | `PORT-NEEDED` |  |
| `iostats` | `sys/src/cmd/iostats/` | no | `PORT-NEEDED` |  |
| `kprof` | `sys/src/cmd/kprof.c` | no | `PORT-NEEDED` |  |
| `ktrace` | `sys/src/cmd/ktrace.c` | no | `PORT-NEEDED` |  |
| `lex` | `sys/src/cmd/lex/` | yes (3) | `PORT-NEEDED` |  |
| `mk` | `sys/src/cmd/mk/` | yes (3) | `PORT-NEEDED` |  |
| `nm` | `sys/src/cmd/nm.c` | yes (5) | `PORT-NEEDED` |  |
| `pcc` | `sys/src/cmd/pcc.c` | no | `BOOTSTRAP-KEEP` | Carried C compiler/toolchain binary |
| `prof` | `sys/src/cmd/prof.c` | no | `PORT-NEEDED` |  |
| `ptrace` | `sys/src/cmd/ptrace/` | no | `PORT-NEEDED` |  |
| `ratrace` | `sys/src/cmd/ratrace.c` | no | `PORT-NEEDED` |  |
| `rdbfs` | `sys/src/cmd/rdbfs.c` | no | `PORT-NEEDED` |  |
| `size` | `sys/src/cmd/size.c` | no | `PORT-NEEDED` |  |
| `snap` | `sys/src/cmd/snap/` | no | `PORT-NEEDED` |  |
| `spin` | `sys/src/cmd/spin/` | no | `PORT-NEEDED` |  |
| `strip` | `sys/src/cmd/strip.c` | no | `PORT-NEEDED` |  |
| `tprof` | `sys/src/cmd/tprof.c` | no | `PORT-NEEDED` |  |
| `trace` | `sys/src/cmd/trace.c` | no | `PORT-NEEDED` |  |
| `yacc` | `sys/src/cmd/yacc.c` | yes (3) | `PORT-NEEDED` |  |

## Hardware & System Helpers (aux/usb) (56 total — 0 ported/Phase-11, 56 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `aux/8prefix` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/9pcon` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/accupoint` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/acidleak` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/antiword` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/apm` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/astarld` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/cddb` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/clog` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/consolefs` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/data2s` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/depend` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/disksim` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/flashfs` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/flashfs/mkflashfs` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/getflags` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/gps/gpsevermore` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/gps/gpsfs` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/htmlsanitize` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/lines` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/listen` | `sys/src/cmd/aux/` | yes (2) | `PORT-NEEDED` |  |
| `aux/listen1` | `sys/src/cmd/aux/` | yes (3) | `PORT-NEEDED` |  |
| `aux/mklatinkbd` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/mnihongo` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/mouse` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/ms2` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/msexceltables` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/mswordstrings` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/na` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/nfsmount` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/olefs` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/pcmcia` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/portmap` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/rdwr` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/realemu` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/reboot` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/searchfs` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/statusbar` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/stub` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/timesync` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/trampoline` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/usage` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/vga` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/watchdog` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/wpa` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/write` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `aux/zerotrunc` | `sys/src/cmd/aux/` | no | `PORT-NEEDED` |  |
| `jtagfs` | `sys/src/cmd/jtagfs/` | no | `PORT-NEEDED` |  |
| `scuzz` | `sys/src/cmd/scuzz/` | no | `PORT-NEEDED` |  |
| `usb/audio` | `sys/src/cmd/usb/` | no | `PORT-NEEDED` |  |
| `usb/disk` | `sys/src/cmd/usb/` | no | `PORT-NEEDED` |  |
| `usb/ether` | `sys/src/cmd/usb/` | no | `PORT-NEEDED` |  |
| `usb/kb` | `sys/src/cmd/usb/` | no | `PORT-NEEDED` |  |
| `usb/print` | `sys/src/cmd/usb/` | no | `PORT-NEEDED` |  |
| `usb/serial` | `sys/src/cmd/usb/` | no | `PORT-NEEDED` |  |
| `usb/usbd` | `sys/src/cmd/usb/` | no | `PORT-NEEDED` |  |

## Carried Bootstrap Compilers (9 total — 0 ported/Phase-11, 0 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `6a` | `sys/src/cmd/6a/` | no | `BOOTSTRAP-KEEP` | Carried bootstrap C compiler/assembler/linker (x86_64/arm64) |
| `6c` | `sys/src/cmd/6c/` | no | `BOOTSTRAP-KEEP` | Carried bootstrap C compiler/assembler/linker (x86_64/arm64) |
| `6l` | `sys/src/cmd/6l/` | no | `BOOTSTRAP-KEEP` | Carried bootstrap C compiler/assembler/linker (x86_64/arm64) |
| `7a` | `sys/src/cmd/7a/` | yes (3) | `BOOTSTRAP-KEEP` | Carried bootstrap C compiler/assembler/linker (x86_64/arm64) |
| `7c` | `sys/src/cmd/7c/` | yes (3) | `BOOTSTRAP-KEEP` | Carried bootstrap C compiler/assembler/linker (x86_64/arm64) |
| `7l` | `sys/src/cmd/7l/` | yes (3) | `BOOTSTRAP-KEEP` | Carried bootstrap C compiler/assembler/linker (x86_64/arm64) |
| `cc` | `sys/src/cmd/cc/` | no | `BOOTSTRAP-KEEP` | Carried bootstrap C compiler/assembler/linker (x86_64/arm64) |
| `cpp` | `sys/src/cmd/cpp/` | yes (3) | `BOOTSTRAP-KEEP` | Carried bootstrap C compiler/assembler/linker (x86_64/arm64) |
| `ld` | `sys/src/cmd/ld/` | no | `BOOTSTRAP-KEEP` | Carried bootstrap C compiler/assembler/linker (x86_64/arm64) |

## Legacy Non-Target Arch Compilers (Retire) (28 total — 0 ported/Phase-11, 0 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `4a` | `sys/src/cmd/4a/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `4c` | `sys/src/cmd/4c/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `4l` | `sys/src/cmd/4l/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `5a` | `sys/src/cmd/5a/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `5c` | `sys/src/cmd/5c/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `5i` | `sys/src/cmd/5i/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `5l` | `sys/src/cmd/5l/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `8a` | `sys/src/cmd/8a/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `8c` | `sys/src/cmd/8c/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `8l` | `sys/src/cmd/8l/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `9a` | `sys/src/cmd/9a/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `9c` | `sys/src/cmd/9c/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `9l` | `sys/src/cmd/9l/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `ia` | `sys/src/cmd/ia/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `ic` | `sys/src/cmd/ic/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `ka` | `sys/src/cmd/ka/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `kc` | `sys/src/cmd/kc/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `ki` | `sys/src/cmd/ki/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `kl` | `sys/src/cmd/kl/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `qa` | `sys/src/cmd/qa/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `qc` | `sys/src/cmd/qc/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `qi` | `sys/src/cmd/qi/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `ql` | `sys/src/cmd/ql/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `unix` | `sys/src/cmd/unix/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `va` | `sys/src/cmd/va/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `vc` | `sys/src/cmd/vc/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `vi` | `sys/src/cmd/vi/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |
| `vl` | `sys/src/cmd/vl/` | no | `RETIRE-ARCH` | Non-target Plan 9 ISA compiler/assembler/linker (386/mips/arm32/ppc/sparc/alpha) |

## Other Utilities (1 total — 0 ported/Phase-11, 1 to port)

| Executable | Harvey Source | In Manifests? | Status | r9 Replacement / Notes |
|---|---|---|---|---|
| `syscall` | `sys/src/cmd/syscall/` | yes (1) | `PORT-NEEDED` |  |

## `rc/bin/` Shell Scripts (197 scripts — Pure `rc`, No C Port Needed)

These run natively once Rust `rc` (`plan-11-base-cli`) and the underlying Rust CLI binaries are staged:

```text
  0a, 0c, 0l, 9fat:, 9fs, B
  C, E, a:, addaoe, addpsfonts, ap
  await, b:, broke, bundle, c:, cpurc
  cpurc.local, dbcalc, delkey, diffy, dircp, diskparts
  dmaon, doc2ps, doc2txt, doctype, dontkill, dosmnt
  dpost, eject, fax, fedex, fshalt, go.fishing
  homespool, ipso, ipv6on, iwhois, juke, kill
  kmem, label, lc, leak, loadfossil, lookman
  lp, mail, man, map, mapdemo, membername
  mkusbboot, mousereset, nroff, pci, pdf2ps, printfont
  ps2gif, ps2pdf, psfax, psu, readweb, reboot
  rwd, seemail, setrtc, sig, slay, soelim
  spell, src, srvssh, ssh, start, startupasfs
  stock, stop, tel, termrc, termrc.local, thesaurus
  tinyurl, tlsclienttunnel, tlssrvtunnel, troff2gif, troff2png, umem
  uncompress, ups, uptime, usbeject, usbfat:, usbstart
  usps, vwhois, wdoc2txt, weather, who, whois
  window, wloc, wurl2txt, xa, xc, xl
  xls2txt, yesterday, ape/ar89, ape/c89, ape/cat, ape/chown
  ape/dircp, ape/egrep, ape/false, ape/fgrep, ape/grep, ape/install
  ape/ld, ape/ln, ape/ls, ape/printf, ape/psh, ape/ranlib
  ape/rmdir, ape/true, ape/umask, ape/yacc, inst/bootsetup, ipconf/inside
  ipconf/lra, ipconf/outside, ipconf/theworld, patch/applied, patch/apply, patch/create
  patch/diff, patch/list, patch/move, patch/note, patch/notify, patch/okay
  patch/remove, patch/save, patch/sorry, patch/undo, pc/bootfloppy, pc/bootplan9
  pc/bootwin9x, pc/bootwinnt, pc/defs, pc/isfat, pc/personalize, pc/setup.9fat
  pc/setup.disk, pc/update, postscript/psencoding, replica/changes, replica/defs, replica/pull
  replica/push, replica/scan, replica/setupdirs, service/!il17007, service/!il17008, service/!il17031
  service/!tcp17013, service/!tcp515, service/!tcp564, service/startcifs, service/startnfs, service/tcp110
  service/tcp113, service/tcp143, service/tcp17005, service/tcp17006, service/tcp17007, service/tcp17009
  service/tcp17010, service/tcp19, service/tcp21, service/tcp22, service/tcp23, service/tcp25
  service/tcp513, service/tcp53, service/tcp565, service/tcp7, service/tcp9, service/tcp993
  service/tcp995, service/telcodata, service/telcofax, service.auth/authsrv.il566, service.auth/authsrv.tcp567
```

## Recommended Parallel Porting Waves for `PORT-NEEDED` Executables

1. **Wave U1 — Harvey-Free Boot Core (Critical for Phase 16):** `boot` (`/boot/boot`), `init` (`/<arch>/init` + pure-Rust `newns` `/lib/namespace`), `unmount`, `chgrp`, `chmod`, `cleanname`, `pwd`, `test`, `tee`, `touch`, `read`, `srv`, `mntgen`, `syscall`, `dd`, `du`, `cmp`, `comm`, `basename`, `ed`, `fmt`, `join`, `look`, `pr`, `split`, `strings`, `sum`, `md5sum`, `sha1sum`, `time`, `xd`, `awk`, `bc`, `dc`, `cal`, `units`.
2. **Wave U2 — Networking, IP, NDB & Web Tools:** `ip/ipconfig`, `ip/ping`, `ip/traceroute`, `ip/dhcpclient`, `ip/dhcpd`, `ip/udpecho`, `ip/linklocal`, `ip/snoopy`, `ip/httpd/*`, `ndb/{cs,dns,query,csquery,dnsquery,dnstcp,dnsdebug,ipquery,inform,mkdb,mkhash,mkhosts}`, `aux/listen`, `aux/listen1`, `aan`, `import`, `hget`, `webfs`, `tlsclient`, `tlssrv`, `ssh2`, `ftpfs`, `netstat`, `rx`.
3. **Wave U3 — Compression, Archives & Disk/FS Tools:** `tar`, `gzip`, `bzip2`, `lzip`, `compress`, `tarsplit`, `vac/{vac,unvac,vacfs}`, `tapefs/{tarfs,zipfs,cpiofs,...}`, `disk/{fdisk,prep,partfs,format,mkfs,mkext}`, `dossrv`, `9660srv`, `ext2srv`, `srvfs`, `pipefile`, `archfs`, `wikifs`, `replica/*`.
4. **Wave U4 — Build, Debugging & Profiling Tools:** `mk`, `yacc`, `lex`, `ar`, `nm`, `size`, `strip`, `hoc`, `cb`, `ratrace`, `iostats`, `snap`, `acid`, `db`, `prof`/`tprof`/`kprof`/`trace`.
5. **Wave U5 — GUI Apps, Image Codecs, Document Tools & Games (`r9-draw` / `r9-gpui` / `#A`):** `games/{4s,5s,ana,blabs,catclock,festoon,juggle,life,mahjongg,memo,mp3dec,mp3enc,music/*,sokoban,sudoku,xs}`, `vt`, `page`, `faces`, `clock`, `mclock`, `colors`, `lens`, `stats`, `winwatch`, `screenlock`, `crop`, `tweak`, `resample`, `gview`, `jpg/{jpg,png,gif,bmp,ppm,ico,tga,yuv,...}`, `plot`, `graph`, `abaco`, `vnc/{vncs,vncv}`, `troff`/`eqn`/`tbl`/`pic`/`grap`/`proof`/`tcs`/`spell`/`dict`/`htmlfmt`.
6. **Wave U6 — Mail Extras, Auth Extras & `aux/`/`usb/`:** remaining `upas/{send,smtp,smtpd,ned/nedmail,marshal,alias/aliasmail,pop3,...}`, `auth/{cron,newns,secstore,secstore/secstored}`, and r9-relevant `aux/*` / `usb/*` helpers.
