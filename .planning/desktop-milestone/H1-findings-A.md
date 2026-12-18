# H1 findings, batch A: file servers and namespace-sensitive programs

Read-only review against Harvey (`/Users/neilskinner/code/harvey/sys/src`) on 2026-12-16. Line numbers were verified by reading. Behaviour was found by reading the code, not by running it on target; findings that conflict with recorded sweep results are marked "confirm on target".

## Summary

| Program | Status | Top defect |
|---|---|---|
| rio | ISSUE | no session /srv/rio.$user.$pid, no $wsys or /mnt/wsys; shell fds are not /dev/cons; text/wdir/cursor/screen files missing; -i/-k/-s missing |
| sam | ISSUE | no samterm; `sam file` refused; -d is batch and aborts on the first error |
| plumber | ISSUE | spool stub with no rules or ports; mounts as a union on /mnt; no /srv/plumb.*; amd64 manifest points at guitools.elf (dead) |
| plumb | ISSUE | not implemented; amd64 replaces Harvey's plumb with a dead alias |
| factotum | ISSUE (minor) | transport OK; no secstore fetch, -k/-g, or nvram probe table |
| authsrv, tcp9902, keyfs, login, none, passwd, changeuser, wrkey, guard.srv, netkey, readnvram, convkeys*, ... | ISSUE | staged as auxtools.elf, but auxtools has no handler for them (usage or unknown tool, exit 2) |
| rsa*/dsa*/pem*/asn12*/aescbc | N/A (filters), dead per A0 | |
| newns | ISSUE | dry run only: no rfork, no binds; the command runs in the parent's namespace |
| secstore | ISSUE | non-Harvey CLI (no -G), password taken from argv, private protocol |
| secstored | ISSUE (security) | no authentication; std TcpListener |
| ramfs | ISSUE | -s/-S posting removed when the parent exits |
| paqfs | ISSUE | never daemonizes (blocks the caller) |
| mntgen | ISSUE | never daemonizes (blocks the caller); MCREATE added |
| srv | ISSUE | blocks, posting is ORCLOSE, 3 operands do not mount, wrong defaults, no dial |
| mount | ISSUE | refuses every mount without -n (no fauth fallback) |
| bind | OK | |
| exportfs | ISSUE | not ported (stub), yet it replaces Harvey's |
| cpu/cpusrv | ISSUE | `cpu` is a usage printer; the server authenticates only, with no session or /mnt/term |
| init | ISSUE | cpurc and rc get copied namespace and env (RFNAMEG|RFENVG); newns aborts at the first failing line |
| boot | ISSUE | /srv/boot removed right after the root mount |
| fossilsrv, ventisrv | N/A | r9-native |

Counts: 21 rows. 18 ISSUE (one covers ~33 dead auth names), 1 OK, 2 N/A.

# H1 batch A, part 1: rio, sam, plumber, plumb

r9 root `sys/src/libstd_r9/examples/`; Harvey root `harvey/sys/src/cmd/`.

## rio — ISSUE

Native mode (`serve_native`) draws through `/dev/draw`, posts one 9P server per window on an internal pipe, and the window child mounts it on `/dev`. The acme-class transport defect is not present. The wsys/namespace contract has gaps:

1. **No session wsys service, no `$wsys`, no `/mnt/wsys`** (class: /srv posting + mount target).
   - r9: `rio/src/desktop.rs:2962-2963` posts `/srv/rio.<pid>.<winid>` per window. `desktop.rs:2923` (`ReleaseOnRead`) removes the posting on the first read. `rio/src/main.rs:47-49` does `rfork(RFNAMEG)` and then mounts the window fs **directly on /dev MBEFORE**.
   - Harvey: `rio/fsys.c:152-153` posts `/srv/riowctl.<user>.<pid>`. `fsys.c:169-170` posts `/srv/rio.<user>.<pid>` for the whole session and sets `$wsys`. `fsys.c:237-241` mounts with spec `N<id>` on `/mnt/wsys` MREPL, then binds `/mnt/wsys` onto `/dev` MBEFORE.
   - Impact: nothing can attach `new` to make a window (`window(1)`, `wloc`, nested rio, `rio -i` scripts that run `window`). `/mnt/wsys/...` paths are missing. The srv name has no user. No `riowctl` service.
   - Fix: userspace (rio). Keep a session-wide multiplexed server that takes `new`/`N<id>` attach specs, post `/srv/rio.$user.$pid` with ORCLOSE semantics, put `wsys` in env, and use mount `/mnt/wsys` + `bind -b /mnt/wsys /dev`.
   - Test: inside a rio window, `ls /mnt/wsys`, `echo $wsys`, `ls /srv/rio.*`, and `window 'rc -c date'` (or `mount $wsys /n/w new; cat /n/w/winid`) all succeed.

2. **Window shell's fd 0/1/2 are rio pipes, not the window's /dev/cons; RFFDG/RFENVG missing** (class: /dev integration, rfork).
   - r9: `desktop.rs:2720-2724` gives the shell `stdin(piped)`, stdout/stderr on a pipe that rio reads, and `winid`/`window` via `Command::env`. `main.rs:47` forks only RFNAMEG.
   - Harvey: `rio/wind.c:1355` does `rfork(RFNAMEG|RFFDG|RFENVG)`. `wind.c:1361-1373` reopens fd 0 and fd 1 on the window's `/dev/cons`, then `dup(1,2)`.
   - Impact: programs that read stdin skip the window's cons. `consctl` `rawon`/hold mode does not apply to fd 0. Output on fd 1 and output to `/dev/cons` take two paths and can interleave out of order. Without RFENVG, if r9's `Command::env` writes into the shared `/env` group, `$winid` leaks between windows. Verify against r9 std process code.
   - Fix: userspace (rio `--win-shell`). Add RFFDG|RFENVG and reopen 0/1/2 on `/dev/cons` after the mount, so the per-window fs becomes the only console path.
   - Test: in two windows, `cat /dev/winid; echo $winid` must match per window. `echo rawon > /dev/consctl; read` behaves raw on fd 0.

3. **Missing window files** (class: /dev integration).
   - r9: `rio/src/windev.rs:56-67` serves 10 files: winname, winid, window, wctl, mouse, cons, consctl, label, snarf, scroll.
   - Harvey: `rio/fsys.c:28-42` also serves `cursor`, `kbdin`, `screen`, `text`, `wdir` and `wsys/`.
   - Impact: `cat /dev/text` (window contents, used by scripts and `snarf`), `/dev/wdir` (rio's cwd tracking for plumbing), `/dev/cursor` (GUI programs set cursors) and `/dev/screen` (screenshots) all fail inside windows.
   - Fix: userspace (rio windev).
   - Test: inside a window, `cat /dev/text`, `echo /tmp > /dev/wdir`, and `cat /dev/screen | wc -c` all succeed.

4. **Missing core flags** (class: flags).
   - r9: `rio/src/config.rs:20,53-55` accepts only `-c`, `--stdio`, `--win-shell` and `--version`.
   - Harvey: `rio/rio.c:134-155` accepts `-f font`, `-i initcmd`, `-k kbdcmd` and `-s`.
   - Impact: the stock `rio -i riostart` profile line and `rio -s` do not work. A usage error exits 2.
   - Fix: userspace. Map `-i` onto the launch plan, `-s` onto the scroll default, and `-f` onto the font.
   - Test: `rio -i /bin/riostart -s` starts and runs riostart.

5. **No button-2 `plumb`** (class: plumbing).
   - r9: `rio/src/` has no plumb send at all.
   - Harvey: `rio/rio.c:72`, `rio.c:718` (`wplumb`).
   - Impact: rio cannot send a selection to the plumber.
   - Fix: userspace.
   - Test: select `/sys/lib/plumb/basic`, use B2 > plumb, and the message arrives at `/mnt/plumb/edit`.

6. **Minor: `--stdio` serves a separate `WsysFs` over stdin/stdout** (`rio/src/lib.rs:50-54`). It is acme-class, but it is only a host and test harness mode and not the desktop path. Document it as non-production, or remove it from the shipped USAGE.

## sam — ISSUE

1. **Command language only. No samterm, `-r`, `-R`, `-t`, `-s` or `-a`, and the default mode is refused** (class: missing core flags, host-only shape).
   - r9: `sam/src/main.rs:8-11,55-57`. Without `-d`/`-c`, sam prints usage and exits 1. `sam/src/lib.rs:6-7` documents the missing frontend.
   - Harvey: `sam/sam.c:44-66` (flags) and `sam/io.c:179-210` (bootterm execs `/bin/aux/samterm`, or uses `rx` for `-r`).
   - Impact: `sam file` (the normal interactive use) fails. There is no GUI and no remote editing. `B` from the plumber (`Tplumb`, `sam/mesg.c:517`) cannot work.
   - Fix: userspace (samterm frontend over r9-draw).
   - Test: `sam /lib/profile` opens a window, and `plumb -d edit /lib/profile` opens the file in the running sam.

2. **`-d` is not interactive and one error discards everything** (class: semantics a script relies on).
   - r9: `sam/src/main.rs:59-63` reads stdin to EOF before running anything. `main.rs:76` and `sam/src/cmd.rs:187-193` (`execute_command(...)?`) abort on the first error. When the run fails, `main` drops the buffered output.
   - Harvey: `sam -d` runs each command line as it reads it. `error()` prints `?message` and returns to the command loop, so later commands still run.
   - Impact: `sam -d` cannot be used interactively or as a coprocess. A script with one bad address loses all earlier `p` output and every later edit.
   - Fix: userspace. Make the loop line-driven, print `?err` and continue, and flush output per command.
   - Test: `printf ',p\n/nomatch/\n1p\n' | sam -d f` prints the whole file, `?search`, then line 1.

3. **Missing commands** (class: missing semantics).
   - r9: `sam/src/cmd.rs:933-1029` (`parse_command`) has no `! < > |`, `r`, `f`, `n`, `k`, `D` or `cd`.
   - Harvey: `sam/xec.c` and `sam/cmdtab` (full table).
   - Impact: the common `| fmt`, `< date` and `,>wc` pipelines, and the file-menu commands, give "unknown command".
   - Fix: userspace.
   - Test: `echo ',|tr a-z A-Z' | sam -d f`, then `,p` is uppercase.

## plumber — ISSUE

The mount flow is a pipe: the plumber re-execs itself with `--stdio`, its stdin/stdout are the server end, and the parent mounts the client end. The acme stdio defect is not present at runtime, but the server is a stub.

1. **No rules engine, ports or dispatch** (class: missing core semantics).
   - r9: `auxtools/src/plumber.rs:1-14` describes a "spool only" design. `plumber.rs:176-190` appends every `send` write to a single `inbox`. `plumber.rs:139-149` walks only `plumb/{rules,send,inbox}`.
   - Harvey: `plumb/plumber.c:50-71` loads the rules file (`-p`, default `$home/lib/plumbing`). `plumb/match.c` and `plumb/rules.c` do the matching. `plumb/fsys.c` creates one port file per rule (`edit`, `web`, `image`, ...).
   - Impact: plumbing does nothing. No app can open `/mnt/plumb/edit`. The shipped rules (`/sys/lib/plumb/basic`, `/usr/glenda/lib/plumbing`) are never read. Messages are not parsed in plumb message format.
   - Fix: userspace (a real plumber: message parse, rule parse/match, per-port read queues, `rules` write replaces the ruleset).
   - Test: `plumb /lib/profile` while `cat /mnt/plumb/edit` is blocked, and the reader receives a well-formed message with `dst=edit`.

2. **Wrong mount target, no /srv posting, no `-p`** (class: mount target + /srv posting + flags).
   - r9: `auxtools/src/cli.rs:821` mounts on `/mnt` MBEFORE (a union over all of /mnt) and posts nothing. `cli.rs:781-793` accepts only `[--stdio]`.
   - Harvey: `plumb/fsys.c:206-213` posts `/srv/plumb.<user>.<pid>` and sets `$plumbsrv`. `plumb/fsys.c:219` mounts on `/mnt/plumb` MREPL. `plumber.c:51-52` handles `-p`.
   - Impact: namespaces that do not share the starter's pgrp (cpu sessions, `newns`, an RFNAMEG window spawned before the mount) cannot attach to the plumber. `unmount /mnt/plumb` fails. A shipped `/mnt/plumb` dir exists (`xtask/manifests/amd64/cpu.toml:601`) but goes unused.
   - Fix: userspace.
   - Test: `ls /srv/plumb.*`; `echo $plumbsrv`; `mount $plumbsrv /n/p && ls /n/p` works from a fresh `newns`.

3. **Startup race in termrc** (class: mount order).
   - r9: `xtask/fixtures/desktop/termrc:28-29` runs `plumber &` then `exec rio`. r9's plumber already returns only after mounting, so the `&` lets rio's first window rfork RFNAMEG (`rio/src/main.rs:47`) before `/mnt/plumb` exists.
   - Harvey: the profile runs `plumber` in the foreground, and it daemonizes after the mount.
   - Fix: userspace fixture (drop the `&`).
   - Test: in the first rio window, `ls /mnt/plumb` succeeds on every boot.

4. **amd64 ships a binary that cannot run as plumber** (class: packaging / multicall dispatch).
   - r9: `xtask/manifests/amd64/cpu.toml:404-409` sets `/amd64/bin/plumber` to `guitools.elf` and `replaces` the Harvey binary. `guitools/src/lib.rs:30-35` (`TOOLS`) has no `plumber`, so `guitools/src/main.rs:14-37` prints "unknown tool" and exits 2. arm64 correctly uses auxtools.elf (`xtask/manifests/arm64/desktop.toml:60-63`).
   - Fix: manifest only (point at auxtools.elf).
   - Test: on amd64, `plumber; ls /mnt/plumb`.

## plumb — ISSUE

1. **No r9 implementation exists. amd64 ships a dead alias, and arm64 has no plumb at all** (class: missing program / packaging).
   - r9: `xtask/manifests/amd64/cpu.toml:397-402` sets `/amd64/bin/plumb` to `guitools.elf` and replaces Harvey's plumb. `guitools/src/lib.rs:30-35` has no `plumb`, so `plumb file` becomes "guitools: unknown tool file" with exit 2. No crate in `examples/` implements a plumb client (`git grep` finds none).
   - Harvey: `plumb/plumb.c:50-93`, flags `-a -d -i -t -k -p -s -w`, writes to `plumbopen("send")`.
   - Impact: no command-line plumbing. Scripts and `B` cannot be used. On amd64, the working Harvey binary was replaced by a broken one.
   - Fix: userspace. Write a plumb client (message pack plus `-s -d -t -a -w -i`) and fix the manifest. Until then, drop `replaces` so Harvey's plumb stays.
   - Test: `plumb -d edit -t text hello`, with a reader on `/mnt/plumb/edit` that sees `src=plumb dst=edit type=text`.

## H1 batch A, part 2: factotum and the auxtools auth tools

r9 root: `sys/src/libstd_r9/examples`. Harvey root: `/Users/neilskinner/code/harvey/sys/src`.

### A0 (cross-cutting, highest impact): most auth names shipped as auxtools.elf do not dispatch
- **Status:** ISSUE
- **Defect class:** missing program (manifest/dispatch mismatch). The ELF is staged under a Harvey name but runs no Harvey tool.
- **r9:** `auxtools/src/lib.rs:33-79` (TOOLS has no authsrv, keyfs, login, none, passwd, changeuser, guard.srv, wrkey, netkey, convkeys*, rsa*/dsa*/asn12*/pem*, readnvram, printnetkey, warning, debug, as, aescbc, secuser). `lib.rs:84` aliases `tcp9902` to `authsrv`, but `cli.rs:189-233` has no `"authsrv"` arm, so it ends in `cli.rs:228-231` ("unknown tool", exit 2). For `hauthsrv`, `hkeyfs`, `hlogin` and the rest, `canonical()` (`lib.rs:88-96`) returns None. `main.rs` then treats argv[1] as the tool name, and with no argv[1] it prints the usage text and exits 2.
- **Manifests** stage these names from `target/std/*/auxtools.elf`. Examples: `xtask/manifests/amd64/auth.toml:71-75` (`/amd64/bin/authsrv`), `auth.toml:127-131` (hauthsrv), the hkeyfs, hchangeuser and hsecuser entries, and `services.toml:1126-1130` (`/boot/tcp9902`). Names affected: authsrv, tcp9902, haescbc, has, hasn12dsa, hasn12rsa, hauthsrv, hchangeuser, hconvkeys, hconvkeys2, hdebug, hdsa2pub, hdsa2ssh, hdsagen, hguard.srv, hkeyfs, hlogin, hnetkey, hnone, hpasswd, hpemdecode, hpemencode, hprintnetkey, hreadnvram, hrsa2csr, hrsa2pub, hrsa2ssh, hrsa2x509, hrsafill, hrsagen, hsecuser, hwarning, hwrkey. The names that do dispatch are hcron, hnewns, hsecstore, hsecstored and plumber.
- **Harvey:** `cmd/auth/{authsrv.c:44,keyfs.c:140,login.c:149,none.c:15,passwd.c:42,changeuser.c:19,guard.srv.c:32,wrkey.c:6,...}`.
- **Impact:** there is no ticket server (the tcp9902 listener exec gets exit 2), no /mnt/keys, no login, no none, no wrkey/nvram writer and no key converters. `xtask/fixtures/root/build/x86_64/services-sweep.rc:312-375` expects `SVC-OK keyfs` and `SVC-OK authsrv` from these ELFs, so the sweep must fail or be stale. The checklist row "auxtools | authsrv | ..." is misleading: no Rust implementation exists.
- **Fix scope:** userspace. Either implement the tools, or stop staging auxtools.elf under these names and keep the Harvey C binaries, removing the `replaces` entries. The second is the immediate fix.
- **Suggested test:** a host test over the manifests. For every `[[file]]` whose `from` is `auxtools.elf`, assert `auxtools::canonical(basename(path)).is_some()` and that `cli::dispatch` has an arm for it. On target, `tcp9902 </dev/null; echo $status` must not print the auxtools usage text.

### newns (hnewns)
- **Status:** ISSUE
- **Defect class:** namespace semantics (dry-run only, so no namespace is built).
- **r9:** `auxtools/src/cli.rs:313-350`.
  - It applies `/lib/namespace` to a `RecordingBackend` (`cli.rs:323`, `newns.rs:162`) that only records strings.
  - It never calls rfork(RFNAMEG) or bind/mount/cd.
  - It then spawns the command in the caller's unchanged namespace, passing only `R9_NAMESPACE=<path>` (`cli.rs:339-342`), which nothing in the tree reads.
  - With no command it prints the operations (`cli.rs:333-337`) instead of exec'ing `/bin/rc -i`.
  - `-a` (addns) is accepted and ignored (`cli.rs:314`).
  - It uses Command::status (fork+wait) instead of exec, so the wrapper process lingers.
  - It has no `/bin/<cmd>` fallback for unrooted names.
- **Harvey:** `cmd/auth/newns.c:32` (rfork(RFNAMEG)), `:51-54` (newns/addns for getuser()), `:55-61` (exec with /bin fallback), `:27` (default `/bin/rc -i`).
- **Impact:** `newns cmd` runs cmd with the parent's namespace. Anything that relies on newns for isolation or setup (cpu sessions, login, `none`) silently gets the wrong namespace. `$user` and `$sysname` expansion happen only into text.
- **Fix scope:** userspace. `init/src/newns.rs:254-330` already has `LiveNamespace` (RFENVG|RFCNAMEG, real bind/mount). newns should rfork(RFNAMEG), run `init::newns::load` or `add` over LiveNamespace with user from /dev/user, then exec. Keep RecordingBackend for `-d`.
- **Suggested test:** on target, run `newns -n /tmp/ns.test rc -c 'ls /tmp/marker'` where ns.test binds a marker dir that is absent from the parent. It must list the marker, and the parent's `ns` must be unchanged afterwards.

### secstore (hsecstore)
- **Status:** ISSUE
- **Defect class:** missing core flags/semantics; /dev/cons integration; incompatible protocol.
- **r9:** `auxtools/src/cli.rs:352-423`.
  - The CLI is r9-specific: `-w/-g/-l/-d` toggles with `-n name`. `-G` is rejected as an unknown flag (flags `"srbuPn"`/`"Swgldh"`, `cli.rs:353`). `-g` takes no file and `-p file`/`-r file` are missing.
  - There is no `-c` (change password), no `-i` (password on stdin), and `-n` does not mean "password from nvram".
  - The passphrase comes from `-P` on argv or `$R9_SECSTORE_PASS` (`cli.rs:362-366`), never from a `/dev/consctl rawon` prompt, so it is visible in `/proc/*/args` and env.
  - The default user is the hard-coded `glenda` (`cli.rs:361`), not getuser(). The default server is required, where Harvey defaults to `$auth`.
  - It dials with std TcpStream to `host:5356` (`cli.rs:368-369`), not `tcp!host!5356` via /net and cs.
  - The wire format is a private length-framed protocol (`secstore.rs:460-505`), not Harvey PAK+SSL.
- **Harvey:** `cmd/auth/secstore/secstore.c:495-560` (flags, `$auth` default, tcp!host!5356), `util.c:36-70` (getpassm: rawon on /dev/consctl), `secstore.c:261` (writes factotum/ctl line by line).
- **Impact:** standard usage (`auth/secstore -G factotum > /mnt/factotum/ctl` in profiles, `ipso`) fails. It cannot talk to any Harvey secstored. Passwords leak via argv.
- **Fix scope:** userspace.
- **Suggested test:** `secstore -G factotum` against a local secstored. The prompt must appear with echo off (check that consctl received `rawon`), and output must go to stdout. Unit-test the flag table against Harvey's usage line.

### secstored (hsecstored)
- **Status:** ISSUE (security)
- **Defect class:** auth/factotum usage (no authentication); host-only networking; wrong paths.
- **r9:**
  - `auxtools/src/cli.rs:425-445`: binds std `TcpListener` on `0.0.0.0:port` (`:429`), not `announce("/net/tcp!*!5356")`. `-x` netmtpt, `-S`, `-R` and `-v` are missing. It does not daemonize (Harvey rforks RFNOTEG|RFPROC|RFFDG). The root defaults to `/usr/glenda/secstore` (`:426`) rather than `/adm/secstore/store`.
  - `secstore.rs:378-416`: serves Put, Get, List and Remove for any `user` named in the request with no authentication. There is no PAK and no password check, and nothing ties a request to an account.
- **Harvey:** `cmd/auth/secstore/secstored.c:320-399` (announce/listen/accept, fork per connection, dologin PAK), `secstore.h:2` (SECSTORE_DIR /adm/secstore).
- **Impact:** any network peer can list, overwrite or delete any user's vault, or download it for an offline passphrase attack. It is also not interoperable with Harvey clients.
- **Fix scope:** userspace (PAK or factotum-mediated auth, plus /net announce).
- **Suggested test:** a host unit test where a client for user A requests `Get` or `Remove` with `user=B` without a credential. It must be refused. A target test checks that secstored appears under `/net/tcp/*/local` on 5356 via announce.

### factotum (hfactotum)
- **Status:** ISSUE (minor). The transport model is OK.
- **OK items** (`factotum/src/main.rs`):
  - Pipe, fork, and RFNAMEG|RFNOTEG in the child (`:382-437`).
  - The parent mounts at `-m` (default /mnt) with MBEFORE (`:450`), matching `lib9p/post.c:11-56` and `factotum/fs.c:183`.
  - `/srv/<service>` is posted 0666, OCEXEC, ORCLOSE, before the fork (`:274-290`), matching `lib9p/srv.c:839` plus `fs.c:184-193`.
  - `#p/<pid>/ctl` gets private and noswap (`:257-272`), `#¤/caphash` is opened (`:353`), and `#c/hostowner` is written (`:224-234`).
- **Issues:**
  1. Secstore fetch at startup is missing. Harvey fetches keys from secstore unless `-n`/`-S` (`fs.c:163-181`). r9 treats `-n` and `-k` as no-ops (`main.rs:330`) and never contacts secstore. A factotum started without explicit ctl writes has no keys.
  2. `-k` (re-key nvram) is ignored. Harvey, through `getnvramkey(NVwriteonerr)`, prompts for and writes the key when nvram is bad (`fs.c:147-158`). r9 only warns (`main.rs:355-362`).
  3. NVRAM lookup only reads `$nvram`, or `/adm/nvram` (`main.rs:237`). It has no `#S/sdXX/nvram` or `#r/nvram` probe table (`libauthsrv/readnvram.c:29-55,155-163`). A disk-installed `-S` CPU/auth server will not find its machine key.
  4. Without `$user`, `-u` does nothing (`main.rs:364-366`). Harvey prompts `user[none]:` on the console (`factotum/util.c:674-691`), so hostowner stays as it is at boot.
  5. `-g` is unsupported (`main.rs:345-348`; Harvey `fs.c:124-129`).
- **Fix scope:** userspace. Issue 1 depends on secstore being fixed first.
- **Suggested test:** a target run of `factotum -S` with `nvram=#S/sdE0/nvram` unset. The key must be found via the probe table. Also run `factotum -u` with `user` unset and check that it prompts on cons.

### authsrv / tcp9902 (hauthsrv)
- **Status:** ISSUE. Not implemented; see A0.
- **Harvey:** `cmd/auth/authsrv.c:44`.
- **Fix:** userspace. Keep the C binary or port it.
- **Test:** `services-sweep.rc` SVC-OK authsrv.

### keyfs (hkeyfs)
- **Status:** ISSUE. Not implemented; see A0.
- **Harvey:** `keyfs.c:179-188` rfork(RFPROC|RFNAMEG|RFNOTEG|RFNOWAIT|RFENVG|RFFDG), then mount on `/mnt/keys` with MREPL|MCREATE.
- **Test:** `services-sweep.rc:312-348`.

### login (hlogin)
- **Status:** ISSUE. Not implemented; see A0.
- **Harvey:** `login.c:88` (#¤/capuse), `:109` (mounts new factotum at /mnt MBEFORE), `:121` (/srv/factotum.XXXX), `:161` (rfork RFENVG|RFNAMEG), `:186` (newns(cuid)).

### none (hnone)
- **Status:** ISSUE. Not implemented; see A0.
- **Harvey:** `none.c:28` (rfork(RFENVG|RFNAMEG)), `:38` (newns("none")).

### passwd, changeuser, wrkey, guard.srv, netkey, readnvram, printnetkey, convkeys, convkeys2, debug, warning, as, secuser (h-prefixed)
- **Status:** ISSUE. Not implemented; see A0.
- **Notes:**
  - wrkey and readnvram need nvram device access.
  - changeuser and convkeys need /mnt/keys and keyfs.
  - guard.srv is the SecureID listener.
- **Fix:** userspace. Restore the C binaries until they are ported.

### rsagen, rsafill, rsa2pub, rsa2ssh, rsa2x509, rsa2csr, dsagen, dsa2pub, dsa2ssh, asn12rsa, asn12dsa, pemencode, pemdecode, aescbc (h-prefixed)
- **Status:** N/A for namespace or /dev; these are pure filters.
- **Caveat:** they are non-functional per A0, because the names do not dispatch.

### cron (hcron)
Out of directive scope, not reviewed. It is noted only because it dispatches: `-u` defaults to `glenda` (`cli.rs:266`), and without `-d` it runs one tick and exits (`cli.rs:296-309`), whereas Harvey cron is a daemon.

## H1 batch A, part 3: file servers, namespace and boot

r9 root: `sys/src/libstd_r9/examples`. Harvey root: `harvey/sys/src`.

### X0 (cross-cutting): a `/srv` posting dies with the process that made it
- **Defect class:** /srv posting lifetime.
- **r9:** `std::os::r9::post_service` (`libstd_r9/overlay/files/std/src/os/r9/mod.rs:341-357`) creates the entry with ORCLOSE and OCEXEC. The kernel removes it when the last fd closes (`port/src/devsrv.rs:320-323`). Harvey's `postfd` (`lib9p/srv.c:839`) is also ORCLOSE|OCEXEC. The difference is that in Harvey the *serving* process holds that fd: `postmountsrv` forks with a shared fd table (`lib9p/post.c:22-27`), and ramfs/paqfs post before `rfork(RFFDG|...)` (`cmd/ramfs.c:203,236`). `srv(1)` and 9k boot post without ORCLOSE (`cmd/srv.c:216-228`, `9k/boot/aux.c:125-138`), so their entries outlive them.
- **In r9:** a parent that spawns the server with `Command` (exec closes OCEXEC fds), posts, and then returns or execs drops the posting immediately. This affects ramfs, boot and srv below.
- **Fix scope:** userspace. Either give `post_service` a non-ORCLOSE variant for srv(1) and boot, or post in the serving child.
- **Test:** `ramfs -s x; ls /srv/x` must list x. On a booted system, `ls /srv/boot`.

### ramfs (hramfs)
- **Status:** ISSUE
- **Defect class:** /srv posting (X0).
- **r9:** `ramfs/src/main.rs:173-190`. The `-i` child is spawned first, then the parent posts `/srv/<name>` and returns `Ok(())` at line 190. The parent's exit closes the ORCLOSE posting, so `ramfs -s` / `-S name` leaves no `/srv` entry.
- **Harvey:** `cmd/ramfs.c:197-209,236-246`. The posting fd is inherited by the server child, so `/srv/ramfs` lives as long as ramfs.
- **Impact:** `ramfs -s; mount /srv/ramfs /n/r` fails. The default `-m /tmp` path works.
- **Minor:** `-u` (memory cap) and `-p` (private memory) are accepted but do nothing.
- **Fix scope:** userspace. Post from the `-i` child (pass the name), or keep the parent alive.
- **Test:** `ramfs -S rt; mount -n /srv/rt /n/rt; touch /n/rt/a; ls /n/rt`.

### paqfs
- **Status:** ISSUE
- **Defect class:** process model (does not daemonize).
- **r9:** `paqfs/src/main.rs:183-205` serves on a thread and `join`s it. It never returns while the mount is live.
- **Harvey:** `cmd/paqfs/paqfs.c:247-258` uses `rfork(RFFDG|RFPROC|RFNAMEG|RFNOTEG)`. The parent mounts and exits, and the child serves.
- **Impact:** `paqfs file.paq` blocks the calling shell or script for good. The workaround is `paqfs ... &`, but then the mount is made in a background process; with rc's `&` that is still the shared namespace, which is fine, but `if(paqfs ...)` idioms hang.
- **Minor:** mount flags are MREPL, where Harvey uses MREPL|MCREATE (`paqfs.c:256`). `-s` takes an optional name (Harvey's `-s` is a boolean and the name comes from `-S`). `-c`/`-M` are parsed and ignored.
- **Fix scope:** userspace (the ramfs pattern: re-exec `-i` child, parent mounts and exits; post in the child).
- **Test:** `paqfs -m /n/p x.paq; ls /n/p` returns to the prompt.

### mntgen (hmntgen)
- **Status:** ISSUE
- **Defect class:** process model (does not daemonize).
- **r9:** `coreutils/src/cmd/mntgen.rs:223-259` serves on a thread and joins. `mntgen /mnt` never returns.
- **Harvey:** `cmd/mntgen.c:240` calls `postmountsrv(..., MAFTER)`, which forks the server and returns (`lib9p/post.c:27`, `rfork.c:10`).
- **Impact:** the fixtures' `if($B/hmntgen /mnt){...}` (`xtask/fixtures/root/build/x86_64/services-sweep.rc:123`, `auth-sweep.rc:192`) and a termrc `mntgen` without `&` should hang. That conflicts with the recorded SVC-OK, so confirm on target. The mount flags are MAFTER|MCREATE (`mntgen.rs:242`) where Harvey uses MAFTER, which lets creates under the union land in mntgen (it refuses them).
- **Fix scope:** userspace.
- **Test:** `mntgen -s mg /n; echo done; ls -d /n/anything`; done prints immediately.

### srv (hsrv)
- **Status:** ISSUE
- **Defect classes:** /srv posting (X0), missing core semantics.
- **r9:** `coreutils/src/cmd/srv.rs`:
  1. `:109` posts with ORCLOSE, and `:128` waits for the command, so srv blocks until the server exits and the `/srv` entry vanishes with srv. In Harvey, srv returns at once and the entry stays (`cmd/srv.c:194-212`, no ORCLOSE at `:223`).
  2. Three operands do not imply mount (`srv.rs:110`). In Harvey, `case 3` sets `domount` (`srv.c:146-151`). So the fixture's `hsrv -n -e '...' xprobe /mnt/xprobe` (`services-sweep.rc:256`) does no mount.
  3. The default srvname is the literal `srv` (`:34`) and the default mtpt is `/n/srv` (`:111`). Harvey derives both from the address basename: `/srv/<p>` and `/n/<host>` (`srv.c:131-145`).
  4. Dialing `[net!]host` is refused (`:97-98`). `srv tcp!fs` is the primary use.
  5. There is no reuse of an existing `/srv/<name>` (Harvey `srv.c:160-172`). `-q` means quiet here, but in Harvey it means post-only.
  6. No auth (`amount`).
- **Impact:** srv(1) as used by scripts and profiles does not work.
- **Fix scope:** userspace (the dial needs /net, which already exists).
- **Test:** `srv -e 'ramfs -i' rt /n/rt` returns, then `ls /srv/rt /n/rt`. Also `srv tcp!127.0.0.1!564 x`.

### mount
- **Status:** ISSUE
- **Defect class:** auth/factotum usage (breaks the default path).
- **r9:** `mount/src/lib.rs:175-185`. Without `-n`, mount always refuses with "auth fd unsupported this era (D-02)" and never tries the mount.
- **Harvey:** `cmd/mount.c:11-27,85-88`. `amount0` calls `fauth`. If the server needs no auth (fauth fails), it mounts with `afd=-1`.
- **Impact:** every `mount /srv/x /n/x` without `-n` fails, including most scripts, `/lib/namespace` lines (newns uses its own code, so not affected), and user habit. Failing closed is safe but not compatible.
- **Fix scope:** userspace. Try `fauth`. On error, mount with no afd. With an afd, run p9any via factotum (`/mnt/factotum/rpc`), or refuse only then.
- **Test:** `mount /srv/boot /n/b` (no `-n`) succeeds against a no-auth server. A server that needs auth gets a clear auth error.

### bind
- **Status:** OK. The flags, the MREPL default, the -a/-b exclusion, -q, and the diagnostics match `cmd/bind.c`.

### exportfs (hexportfs)
- **Status:** ISSUE
- **Defect class:** missing program (dispatch).
- **r9:** `fstools/src/lib.rs:41` maps `hexportfs` to `exportfs`, but `exportfs` is not in TOOLS (`:30-36`) and `cli.rs:14-39` has no arm for it. It falls to `stub::not_ported` (`stub.rs:13-16`, exit 1). The manifests stage it as the replacement for Harvey's exportfs (`xtask/manifests/amd64/{auth.toml:204-207,cpu.toml:221-224,services.toml:337-340}`).
- **Harvey:** `cmd/exportfs/exportfs.c`.
- **Impact:** no exportfs means no `import`, no `srv -e exportfs`, and no cpu `/mnt/term`. `services-sweep.rc:256` SVC-OK exportfs cannot pass with this binary. The nearby `srvfs` serves host paths through `std::fs` over stdio only, and it is not exportfs (no `-r`/`-S`/`-s`, no Tversion/attach to the caller's namespace semantics beyond std::fs).
- **Fix scope:** userspace (exportfs over r9_9p backed by the caller's namespace, stdio transport, which is correct for exportfs). Until then, drop `replaces`.
- **Test:** `srv -e 'exportfs -r /boot' x /n/x; cmp /boot/sentinel.txt /n/x/sentinel.txt`.

### cpu (hcpu) / cpusrv
- **Status:** ISSUE
- **Defect class:** missing program / namespace model.
- **r9:**
  - `cpusrv/src/lib.rs:18` folds `cpu`/`hcpu` onto `cpusrv`. `cpusrv/src/main.rs:141-144` prints usage unless argv[1] is `serve`, so `cpu -h host` never runs as a client.
  - The server (`main.rs:153-196`) uses host-style `TcpListener::bind` (not /net announce). Per connection it only runs the Noise handshake and prints the identity. No session is started: `sealed_session` and `gen1_bridge` are not called, there is no `/mnt/term`, and there is no rc.
- **Harvey:** `cmd/cpu.c:137` (main, `-h`/`-R`), `:247-258` (client execs exportfs), `:347` (server mounts `/mnt/term` MCREATE|MREPL), `:358-360` (fd 0/1 from `/mnt/term/dev/cons`), `:691-701` (note proc).
- **Impact:** there are no remote cpu sessions. `cpu` on the path replaces Harvey's binary with a usage printer (manifest `replaces`, if staged so).
- **Fix scope:** userspace (needs exportfs first). This is r9's own design (noise_ik), but the `cpu` name should not shadow Harvey's until it is a client.
- **Test:** `cpu -h localhost -c 'ls /mnt/term/dev'` lists the client's devices.

### init
- **Status:** ISSUE
- **Defect classes:** rfork/namespace; newns error handling.
- **r9 issue 1:** `init/src/lib.rs:192-200,260-264`. cpurc and each console rc are spawned with `std::process::Command`, which forks with RFNAMEG|RFENVG (a *copy* of the namespace and env; `overlay/files/std/src/sys/process/r9.rs:15-20`). Harvey's `fexec` uses a plain `fork()` (shared namespace and env group) plus RFNOTEG (`cmd/init.c:132-134`).
  - Impact: everything `/rc/bin/cpurc` binds or mounts (mntgen /mnt, cs/dns on /net, factotum, `/srv` users) and every env var it sets are gone in the console `rc` that init starts next. Restarted rcs also lose what an earlier rc did, where Harvey shares the namespace.
- **r9 issue 2:** `init/src/newns.rs:84,97` (`apply(...)` and `load_file` propagate `?`). The first failing `bind`/`mount` line aborts the rest of `/lib/namespace`. Harvey's `nsop` ignores per-line failures (prints only under `newnsdebug`) and goes on (`libauth/newns.c:187-211`).
  - Impact: one absent device or service line (say `mount -a /srv/slashn /n`) silently drops every later bind, including `/bin` unions, `/tmp` and `cd`.
- **Minor:** `import` always fails (`newns.rs:303-310`, no exportfs). The init exec-failure "sleep forever" path and note handling (`init.c:136-160`) are not reproduced.
- **Fix scope:** userspace for both. The spawn needs fork+exec without RFNAMEG|RFENVG: either a CommandExt to choose the rfork flags (a std overlay change, userspace) or `std::os::r9::fork` + exec.
- **Test:** a cpurc that does `bind '#|' /n/pipe` and `echo x > /env/marker`, then check in the console rc (`ls /n/pipe; echo $marker`). Add a namespace file with a failing first line and a later `bind /boot /n/b`; `/n/b` must be bound.

### boot
- **Status:** ISSUE
- **Defect class:** /srv posting (X0).
- **r9:** `boot/src/lib.rs:279-280`. `_posting` for `/srv/boot` is dropped when `mount_bootfs` returns (and is OCEXEC across the init exec anyway), so `/srv/boot` is removed right after the root mount.
- **Harvey:** `9k/boot/boot.c:144` and `aux.c:125-138` call `srvcreate("boot")` with plain OWRITE, so it persists for the system's life (`settime.c:9` and later `mount /srv/boot` users).
- **Impact:** `mount /srv/boot /n/boot` (the termrc/cpurc idiom), re-rooting, and anything else that re-attaches the root fs fail. The checklist row's counterpart (`cmd/disk/9660/boot.c`) is wrong; the right one is `9k/boot`.
- **Fix scope:** userspace (a non-ORCLOSE post).
- **Test:** after boot, `ls /srv/boot && mount -n /srv/boot /n/b && ls /n/b`.

### fossilsrv / ventisrv
- **Status:** N/A. These are r9-native servers (long-option CLI, Venti wire over TCP/stdio, fossil over a posted pipe) with no Harvey CLI to match.
- **Note:** both use host-style `std::net::TcpListener` (`ventisrv/src/main.rs:95`, fossilsrv `--listen`) rather than /net announce. fossilsrv `--post-srv` holds its posting while serving (`fossilsrv/src/main.rs:258-268`), which is correct. There is no `/srv/fscons` console, so Harvey `fossil/conf` scripts do not apply.
