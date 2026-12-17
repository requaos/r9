# Userland vs Harvey C review checklist

Tail-end task (owner request 2026-12-16): review each r9 userland program against its Harvey C counterpart (`/Users/neilskinner/code/harvey/sys/src/cmd`, read-only) for the class of defect found in acme — wrong process/namespace/9P model (e.g. 9P over stdio instead of pipe+mount or /srv), missing /dev or /srv integration, mount/bind order, file-server conventions (/mnt/<name>, /srv/<name>), rfork/namespace semantics, behaviour that only works on the host.
Inventory source: every `source = "rust"` /bin or /boot member in xtask/manifests/{arm64,amd64}/*.toml; `h`-prefixed names are Harvey-compat aliases folded onto the base command. Counterpart path is a best-effort name match — confirm during review.

Programs: 230 unique; 158 with a Harvey counterpart, 72 r9-only. Status: TODO / OK / ISSUE(<note>) / N/A.

Status cells updated 2026-12-17 from the H20 reconcile against feat/declarative-desktop a8807d0e (`H20-RECONCILE.md`, one row per H1 defect with its fix commit and file:line): 84 OK, 46 ISSUE, 100 N/A, 0 TODO. N/A now also covers names unstaged under H20.4 or retired by the mesh-only decision (2026-12-16). Some counterpart and crate cells were corrected too: ping, query, save, pass, the games/music suite, mp3dec/mp3enc, plumber, plumb and exportfs. Staged programs that have a Harvey counterpart but were never reviewed (cron, plus the multicall members reachable on images) are listed in `H20-RECONCILE.md` under "Never reviewed".

| Crate (ELF) | Program | Aliases | Harvey counterpart | Status |
|---|---|---|---|---|
| acme | acme |  | sys/src/cmd/acme | ISSUE: stdio 9P FIXED (pipe+mount, rio client); remaining: view draws placeholder quads not text, event-file handoff of external commands differs from Harvey |
| alloctest | alloctest |  | — (r9-only) | N/A |
| archivetools | tar | htar | sys/src/cmd/tar.c | OK |
| auxtools | aescbc | haescbc | sys/src/cmd/auth/secstore/aescbc.c | N/A(unstaged c9918332; no role under mesh-only) |
| auxtools | as | has | sys/src/cmd/auth/as.c | N/A(unstaged c9918332; mesh-only, do not port) |
| auxtools | asn12dsa | hasn12dsa | sys/src/cmd/auth/asn12dsa.c | N/A(unstaged c9918332; no role under mesh-only) |
| auxtools | asn12rsa | hasn12rsa | sys/src/cmd/auth/asn12rsa.c | N/A(unstaged c9918332; no role under mesh-only) |
| auxtools | authsrv | hauthsrv | sys/src/cmd/auth/authsrv.c | N/A(unstaged c9918332; mesh-only, do not port) |
| auxtools | auxtools |  | — (r9-only) | N/A |
| auxtools | changeuser | hchangeuser | sys/src/cmd/auth/changeuser.c | N/A(unstaged c9918332; mesh-only, do not port) |
| auxtools | convkeys | hconvkeys | sys/src/cmd/auth/convkeys.c | N/A(unstaged c9918332; mesh-only, do not port) |
| auxtools | convkeys2 | hconvkeys2 | sys/src/cmd/auth/convkeys2.c | N/A(unstaged c9918332; mesh-only, do not port) |
| auxtools | cron | hcron | sys/src/cmd/auth/cron.c | ISSUE(not reviewed in H1; one tick then exit without -d; -u defaults to glenda; staged as hcron) |
| auxtools | debug | hdebug | sys/src/cmd/auth/debug.c | N/A(unstaged c9918332; mesh-only, do not port) |
| auxtools | dsa2pub | hdsa2pub | sys/src/cmd/auth/dsa2pub.c | N/A(unstaged c9918332; no role under mesh-only) |
| auxtools | dsa2ssh | hdsa2ssh | sys/src/cmd/auth/dsa2ssh.c | N/A(unstaged c9918332; no role under mesh-only) |
| auxtools | dsagen | hdsagen | sys/src/cmd/auth/dsagen.c | N/A(unstaged c9918332; no role under mesh-only) |
| auxtools | hguard.srv |  | — (r9-only) | N/A |
| auxtools | keyfs | hkeyfs | sys/src/cmd/auth/keyfs.c | N/A(unstaged c9918332; mesh-only, do not port) |
| auxtools | login | hlogin | sys/src/cmd/auth/login.c | N/A(unstaged c9918332; mesh-only, do not port) |
| auxtools | netkey | hnetkey | sys/src/cmd/auth/netkey.c | N/A(unstaged c9918332; mesh-only, do not port) |
| auxtools | newns | hnewns | sys/src/cmd/auth/newns.c | OK (rfork RFNAMEG, live namespace, exec, -a, /bin fallback) |
| auxtools | none | hnone | sys/src/cmd/auth/none.c | N/A(unstaged c9918332; not reimplemented, could reuse the live newns) |
| auxtools | passwd | hpasswd | sys/src/cmd/auth/passwd.c | N/A(unstaged c9918332; mesh-only, do not port) |
| auxtools | pemdecode | hpemdecode | sys/src/cmd/auth/pemdecode.c | N/A(unstaged c9918332; no role under mesh-only) |
| auxtools | pemencode | hpemencode | sys/src/cmd/auth/pemencode.c | N/A(unstaged c9918332; no role under mesh-only) |
| auxtools | printnetkey | hprintnetkey | sys/src/cmd/auth/printnetkey.c | N/A(unstaged c9918332; mesh-only, do not port) |
| auxtools | readnvram | hreadnvram | sys/src/cmd/auth/readnvram.c | N/A(unstaged c9918332; mesh-only, do not port) |
| auxtools | rsa2csr | hrsa2csr | sys/src/cmd/auth/rsa2csr.c | N/A(unstaged c9918332; no role under mesh-only) |
| auxtools | rsa2pub | hrsa2pub | sys/src/cmd/auth/rsa2pub.c | N/A(unstaged c9918332; no role under mesh-only) |
| auxtools | rsa2ssh | hrsa2ssh | sys/src/cmd/auth/rsa2ssh.c | N/A(unstaged c9918332; no role under mesh-only) |
| auxtools | rsa2x509 | hrsa2x509 | sys/src/cmd/auth/rsa2x509.c | N/A(unstaged c9918332; no role under mesh-only) |
| auxtools | rsafill | hrsafill | sys/src/cmd/auth/rsafill.c | N/A(unstaged c9918332; no role under mesh-only) |
| auxtools | rsagen | hrsagen | sys/src/cmd/auth/rsagen.c | N/A(unstaged c9918332; no role under mesh-only) |
| auxtools | secstore | hsecstore | sys/src/cmd/auth/secstore | ISSUE(fenced legacy, no PAK; passphrase from argv/env; still staged as hsecstore, so unstage or retire) |
| auxtools | secstored | hsecstored | sys/src/cmd/auth/secstore/secstored.c | N/A(fails closed until MeshCert auth, mesh-only; 00860726) |
| auxtools | secuser | hsecuser | sys/src/cmd/auth/secstore/secuser.c | N/A(unstaged c9918332; mesh-only, do not port) |
| auxtools | tcp9902 |  | — (r9-only) | N/A(alias removed c9918332) |
| auxtools | warning | hwarning | sys/src/cmd/auth/warning.c | N/A(unstaged c9918332; mesh-only, do not port) |
| auxtools | wrkey | hwrkey | sys/src/cmd/auth/wrkey.c | N/A(unstaged c9918332; mesh-only, do not port) |
| plumber | plumber |  | sys/src/cmd/plumb/plumber.c | OK (Harvey rules engine, /srv/plumb.$user.$pid, /mnt/plumb, -p; own plumber.elf) |
| beacon | beacon |  | — (r9-only) | N/A(r9-only; /net/udp and factotum idiom correct) |
| bigblock | bigblock |  | — (r9-only) | N/A |
| bind | bind |  | sys/src/cmd/bind.c | OK |
| boot | boot |  | sys/src/9k/boot (corrected by H1a) | OK (/srv/boot lasting, as 9k srvcreate) |
| cat | cat | hcat | sys/src/cmd/cat.c | OK |
| clitest | clitest |  | — (r9-only) | N/A |
| coreutils | awk | hawk | sys/src/cmd/awk | OK (streams records, full builtins, 9033285d) |
| coreutils | basename | hbasename | sys/src/cmd/basename.c | OK |
| coreutils | bc | hbc | sys/src/cmd/bc.c | OK (line at a time) |
| coreutils | cal | hcal | sys/src/cmd/cal.c | OK |
| coreutils | chmod | hchmod | sys/src/cmd/chmod.c | OK (+/- keep a/l/t) |
| coreutils | cmp | hcmp | sys/src/cmd/cmp.c | OK |
| coreutils | comm | hcomm | sys/src/cmd/comm.c | OK |
| coreutils | coreutils |  | — (r9-only) | N/A |
| coreutils | cp | hcp | sys/src/cmd/cp.c | ISSUE(same-file check by fd2path, not qid, so a bind alias truncates the source; -g/-u only warn) |
| coreutils | date | hdate | sys/src/cmd/date.c | OK |
| coreutils | dc | hdc | sys/src/cmd/dc.c | OK (line at a time) |
| coreutils | dd | hdd | sys/src/cmd/dd.c | ISSUE(minor: count=0 copies nothing; conv=noerror stops at the first error; iseek ignored on stdin. Streaming fixed) |
| coreutils | du | hdu | sys/src/cmd/du.c | ISSUE(qid dedup collides across 9P mounts until devmnt fixes type/dev, kernel; tool fixed) |
| coreutils | ed | hed | sys/src/cmd/ed.c | ISSUE(minor: `w` of an empty buffer writes a newline; interactive and ! fixed) |
| coreutils | fmt | hfmt | sys/src/cmd/fmt.c | OK |
| coreutils | grep | hgrep | sys/src/cmd/grep | OK (streams) |
| coreutils | join | hjoin | sys/src/cmd/join.c | OK |
| coreutils | look | hlook | sys/src/cmd/look.c | OK |
| coreutils | md5sum | hmd5sum | sys/src/cmd/md5sum.c | OK |
| coreutils | mkdir | hmkdir | sys/src/cmd/mkdir.c | OK (create DMDIR|mode) |
| coreutils | mntgen | hmntgen | sys/src/cmd/mntgen.c | OK (postmountsrv detach, MAFTER; confirm on target) |
| coreutils | mv | hmv | sys/src/cmd/mv.c | ISSUE(the same-dir test by qid is fooled across 9P mounts (kernel devmnt), so a cross-mount mv can rename in place and delete the target; tool fixed in H28) |
| coreutils | pr | hpr | sys/src/cmd/pr.c | OK (minor no-op flags) |
| coreutils | ps | hps | sys/src/cmd/ps.c | OK (minor: kernel zero times/memory, no `name ?`) |
| coreutils | read | hread | sys/src/cmd/read.c | OK (one byte per read on a dup of fd 0) |
| coreutils | rm | hrm | sys/src/cmd/rm.c | OK (minor: rm -r drops child errors) |
| coreutils | sed | hsed | sys/src/cmd/sed.c | ISSUE(`r` output comes before the current line; n/N do not flush appends; -l missing) |
| coreutils | seq | hseq | sys/src/cmd/seq.c | OK |
| coreutils | sha1sum | hsha1sum | sys/src/cmd/sha1sum.c | OK |
| coreutils | sleep | hsleep | sys/src/cmd/sleep.c | OK |
| coreutils | sort | hsort | sys/src/cmd/sort.c | OK |
| coreutils | split | hsplit | sys/src/cmd/split.c | OK |
| coreutils | srv | hsrv | sys/src/cmd/srv.c | OK (srv.c flow, lasting 0666 post, dial; auth superseded by mesh-only; -e child lacks RFNOTEG, minor) |
| coreutils | strings | hstrings | sys/src/cmd/strings.c | OK |
| coreutils | sum | hsum | sys/src/cmd/sum.c | OK |
| coreutils | syscall |  | sys/src/cmd/syscall | N/A(unstaged stub, c9918332; xtask multicall STUBS) |
| coreutils | tail | htail | sys/src/cmd/tail.c | OK (minor: -f re-reads the file every 100 ms) |
| coreutils | tee | htee | sys/src/cmd/tee.c | OK |
| coreutils | test | htest | sys/src/cmd/test.c | OK (minor: -x by any mode bit) |
| coreutils | time | htime | sys/src/cmd/time.c | ISSUE(user/sys always 0.00; status collapsed to 1) |
| coreutils | touch | htouch | sys/src/cmd/touch.c | OK (nulldir wstat) |
| coreutils | tr | htr | sys/src/cmd/tr.c | ISSUE(a rune split across reads is corrupted when an invalid byte comes earlier in the same read) |
| coreutils | uniq | huniq | sys/src/cmd/uniq.c | ISSUE(minor: -c prints `N<tab>`, Harvey `%4d `) |
| coreutils | units | hunits | sys/src/cmd/units.c | ISSUE(built-in table only, no /lib/units) |
| coreutils | xd | hxd | sys/src/cmd/xd.c | OK |
| cpusrv | cpu | hcpu | sys/src/cmd/cpu.c | OK (mesh cpu client, Harvey /mnt/term semantics inside the sealed channel; live gate pending) |
| cpusrv | cpusrv |  | — (r9-only) | N/A |
| devtools | cpp | hcpp | sys/src/cmd/cpp | ISSUE(minor: -M ignored, -+ rejected) |
| devtools | lex | hlex | sys/src/cmd/lex | OK |
| devtools | mk | hmk | sys/src/cmd/mk | ISSUE(minor: serial only, $NPROC ignored) |
| devtools | nm | hnm | sys/src/cmd/nm.c | ISSUE(minor: -s is symdef, not no-sort; -h/-T ignored) |
| devtools | yacc | hyacc | sys/src/cmd/yacc.c | OK |
| discover | discover |  | — (r9-only) | N/A(r9-only; status write fixed by fc392af7) |
| domctl | domctl |  | — (r9-only) | N/A |
| drawstress | drawstress |  | — (r9-only) | N/A |
| echo | echo | hecho | sys/src/cmd/echo.c | OK |
| echo | tcp9901 |  | — (r9-only) | N/A |
| elftest | elftest |  | — (r9-only) | N/A |
| factotum | factotum | hfactotum | sys/src/cmd/auth/factotum | OK (transport, -g; secstore/nvram/-k/-u are legacy, fenced under -L, mesh-only) |
| factotumtest | factotumtest |  | — (r9-only) | N/A |
| fbcons | fbcons |  | — (r9-only) | N/A |
| fstest | fstest |  | — (r9-only) | N/A |
| exportfs | exportfs | hexportfs | sys/src/cmd/exportfs | OK (local and in-channel only, by mesh-only; network/auth flags refused) |
| games | 4s |  | harvey/.build/9front-donor/sys/src/games/4s.c (9front donor) | OK |
| games | 5s |  | harvey/.build/9front-donor/sys/src/games/5s.c (9front donor) | OK |
| games | ana |  | harvey/.build/9front-donor/sys/src/games/ana.c (9front donor) | ISSUE(CLI inverted: word from argv, dictionary from stdin; no /sys/games/lib/anawords) |
| games | blabs |  | harvey/.build/9front-donor/sys/src/games/blabs (9front donor) | ISSUE(wrong program: Markov text, not the libdraw animation) |
| games | catclock |  | harvey/.build/9front-donor/sys/src/games/catclock.c (9front donor) | ISSUE(low: starts at -h/-m, not local time) |
| games | festoon |  | harvey/.build/9front-donor/sys/src/games/festoon.c (9front donor) | ISSUE(low: plain text, fixed date, no troff -mm or flags) |
| games | games |  | — (r9-only) | N/A |
| games | juggle |  | harvey/.build/9front-donor/sys/src/games/juggle.c (9front donor) | OK |
| games | jukebox |  | sys/src/games/music/jukebox (corrected H20 reconcile) | ISSUE(text dump, not a libdraw client of /mnt/playlist, playctl, juke) |
| games | jukefs |  | sys/src/games/music/jukefs (corrected H20 reconcile) | ISSUE(pipe/post/mount fixed; tree is music/ not juke/, no map database, silent placeholder bodies) |
| games | life |  | harvey/.build/9front-donor/sys/src/games/life.c (9front donor) | ISSUE(RLE only; no ./x files, no /sys/games/lib/life lookup, no -3/-o/-r flags) |
| games | mahjongg |  | harvey/.build/9front-donor/sys/src/games/mahjongg (9front donor) | OK |
| games | memo |  | harvey/.build/9front-donor/sys/src/games/memo.c (9front donor) | OK |
| games | mp3dec |  | sys/src/games/mp3dec (corrected H20 reconcile) | OK (PCM to -o or /dev/audio, as Harvey) |
| games | mp3enc |  | sys/src/games/mp3enc (corrected H20 reconcile) | ISSUE(low: no encoder; refuses instead of writing silence) |
| games | playlistfs |  | sys/src/games/music/playlistfs (corrected H20 reconcile) | ISSUE(pipe/post/mount fixed; wrong file set, playlist replaces not appends, playctl does not block, no player) |
| games | sokoban |  | harvey/.build/9front-donor/sys/src/games/sokoban (9front donor) | OK |
| games | sudoku |  | harvey/.build/9front-donor/sys/src/games/sudoku (9front donor) | OK |
| games | xs |  | harvey/.build/9front-donor/sys/src/games/xs.c (9front donor) | N/A(xs.c is the shared 4s/5s engine; the alias to 5s is harmless) |
| gateprobes | brkprobe |  | — (r9-only) | N/A |
| gateprobes | cexecprobe |  | — (r9-only) | N/A |
| gateprobes | churncats |  | — (r9-only) | N/A |
| gateprobes | cpuprobe |  | — (r9-only) | N/A |
| gateprobes | forkstress |  | — (r9-only) | N/A |
| gateprobes | fpprobe |  | — (r9-only) | N/A |
| gateprobes | hauthprobe |  | — (r9-only) | N/A |
| gateprobes | hdisktest |  | — (r9-only) | N/A |
| gateprobes | hsvctcpecho |  | — (r9-only) | N/A |
| gateprobes | htdraw |  | — (r9-only) | N/A |
| gateprobes | netblast |  | — (r9-only) | N/A |
| gateprobes | rcloseprobe |  | — (r9-only) | N/A |
| gateprobes | rfdprobe |  | — (r9-only) | N/A |
| gateprobes | sslprobe |  | — (r9-only) | N/A |
| gateprobes | stacksmoke |  | — (r9-only) | N/A |
| gateprobes | tcpblast |  | — (r9-only) | N/A |
| gateprobes | tcpecho |  | — (r9-only) | N/A |
| guitools | awd |  | sys/src/cmd/awd.c | OK (name/dumpdir to /dev/acme/ctl) |
| guitools | guitools |  | — (r9-only) | N/A |
| plumb | plumb |  | sys/src/cmd/plumb | OK (Harvey flags; own plumb.elf) |
| ls | ls | hls | sys/src/cmd/ls.c | OK (minor: times in UTC) |
| mount | mount |  | sys/src/cmd/mount.c | OK (sealed MAEAD mount first, then the no-afd fallback) |
| mousetrace | mousetrace |  | — (r9-only) | N/A |
| nettest | nettest |  | — (r9-only) | N/A |
| nettools | 6in4 | h6in4 | sys/src/cmd/ip/6in4.c | N/A(unstaged c9918332; stub exits 0 via `nettools <tool>`) |
| nettools | aan |  | sys/src/cmd/aan.c | N/A(unstaged c9918332; stub exits 0, private AAN1 wire; netip-aan fixture and sweep still staged) |
| nettools | at | hat | sys/src/cmd/dial/at.c | OK |
| nettools | cs | hcs | sys/src/cmd/ndb/cs.c | ISSUE(post/mount fixed; `*` refused so announces fail while cs is mounted, no `!attr` query, no dns fallback, `tcp!` reply form, all-at-once framing, hard-coded services) |
| nettools | csquery | hcsquery | sys/src/cmd/ndb/csquery.c | OK |
| nettools | dhcpclient | hdhcpclient | sys/src/cmd/ip/dhcpclient.c | OK |
| nettools | dhcpd | hdhcpd | sys/src/cmd/ip/dhcpd | ISSUE(invented range flags, no ndb config; -s/-l/-f misparsed) |
| nettools | dns | hdns | sys/src/cmd/ndb/dns.c | ISSUE(post/mount fixed; RR-format answers instead of ndb form, all-at-once framing, -s UDP on 127.0.0.1 only) |
| nettools | dnsdebug | hdnsdebug | sys/src/cmd/ndb/dnsdebug.c | OK |
| nettools | dnsquery | hdnsquery | sys/src/cmd/ndb/dnsquery.c | OK |
| nettools | dnstcp | hdnstcp | sys/src/cmd/ndb/dnstcp.c | ISSUE(self-listens on 127.0.0.1:53; not a listen service) |
| nettools | drain | hdrain | sys/src/cmd/dial/drain.c | OK |
| nettools | expect | hexpect | sys/src/cmd/dial/expect.c | OK |
| nettools | ftpd | hftpd | sys/src/cmd/ip/ftpd.c | ISSUE(STOR/RETR errors reported as 226, CWD no-op; real users fail closed on retired p9cr; /lib/namespace.ftp unstaged. Listen fd 0, no default account, none+newns fixed) |
| nettools | ftpfs | hftpfs | sys/src/cmd/ip/ftpfs | ISSUE(host operand and /n/ftp mount fixed; tree is a url/data/error stub, not the remote directory) |
| nettools | hogports | hhogports | sys/src/cmd/ip/hogports.c | OK |
| nettools | httpd | hhttpd | sys/src/cmd/ip/httpd | ISSUE(self-listens on :80 serving cwd as the caller; no namespace.httpd, becomenone, magic dispatch or keep-alive) |
| nettools | httpfile | hhttpfile | sys/src/cmd/ip/httpfile.c | OK (pipe, -s post, -m mount MBEFORE; r9-only -a TCP extra) |
| nettools | imagemap | himagemap | sys/src/cmd/ip/httpd/imagemap.c | ISSUE(standalone CLI, not an httpd magic program) |
| nettools | import | himport | sys/src/cmd/import.c | ISSUE(one-file plain-TCP 9P stub still staged as himport; mesh import design waits on owner questions) |
| nettools | inform | hinform | sys/src/cmd/ndb/inform.c | ISSUE(different program: ip= sys= to /net/ndb, no RFC 2136 update) |
| nettools | ipconfig | hipconfig | sys/src/cmd/ip/ipconfig | ISSUE(DHCP conv fixed 7b3b6ee9; no dhcpwatch renewal, no cs/dns refresh, remove/unbind act on a fresh clone) |
| nettools | ipquery | hipquery | sys/src/cmd/ndb/ipquery.c | OK |
| nettools | iscsisrv | hiscsisrv | sys/src/cmd/ip/iscsisrv.c | OK |
| nettools | linklocal | hlinklocal | sys/src/cmd/ip/linklocal.c | OK |
| nettools | listen | hlisten | sys/src/cmd/aux/listen.c | OK (d71b2c52; announces fail while r9 cs is mounted, see cs) |
| nettools | listen1 | hlisten1 | sys/src/cmd/aux/listen1.c | OK (d71b2c52; same cs caveat) |
| nettools | man2html | hman2html | sys/src/cmd/ip/httpd/man2html.c | ISSUE(standalone CLI, not an httpd magic program) |
| nettools | mkdb | hmkdb | sys/src/cmd/ndb/mkdb.c | OK |
| nettools | mkhash | hmkhash | sys/src/cmd/ndb/mkhash.c | OK |
| nettools | mkhosts | hmkhosts | sys/src/cmd/ndb/mkhosts.c | OK |
| nettools | netlib_find | hnetlib_find | sys/src/cmd/ip/httpd/netlib_find.c | ISSUE(standalone CLI, not an httpd magic program) |
| nettools | netlib_history | hnetlib_history | sys/src/cmd/ip/httpd/netlib_history.c | ISSUE(standalone CLI, not an httpd magic program) |
| nettools | nettools |  | — (r9-only) | N/A |
| nettools | pass | hpass | sys/src/cmd/dial/pass.c (corrected H20 reconcile) | OK |
| nettools | ping |  | sys/src/cmd/ip/ping.c (corrected H20 reconcile) | OK |
| nettools | ppp | hppp | sys/src/cmd/ip/ppp | N/A(unstaged c9918332; stub exits 0 via `nettools <tool>`) |
| nettools | pppoe | hpppoe | sys/src/cmd/ip/pppoe.c | N/A(unstaged c9918332; stub exits 0 via `nettools <tool>`) |
| nettools | pptp | hpptp | sys/src/cmd/ip/pptp.c | N/A(unstaged c9918332; stub exits 0 via `nettools <tool>`) |
| nettools | pptpd | hpptpd | sys/src/cmd/ip/pptpd.c | N/A(unstaged c9918332; stub exits 0 via `nettools <tool>`) |
| nettools | query | hquery | sys/src/cmd/ndb/query.c (corrected H20 reconcile) | OK |
| nettools | rarpd | hrarpd | sys/src/cmd/ip/rarpd.c | N/A(unstaged c9918332; stub exits 0 via `nettools <tool>`) |
| nettools | rexexec | hrexexec | sys/src/cmd/ip/rexexec.c | OK (mesh NoiseIk b8bfa98c, runs under listen; no tcp17009 service staged) |
| nettools | rip | hrip | sys/src/cmd/ip/rip.c | N/A(unimplemented; hrip unstaged c9918332) |
| nettools | rlogind | hrlogind | sys/src/cmd/ip/rlogind.c | N/A(retired: login-decisions #6, unstaged 38257872; code still in the nettools multicall) |
| nettools | save | hsave | sys/src/cmd/ip/httpd/save.c (corrected H20 reconcile) | ISSUE(writes form fields to dir/name; not an httpd magic program) |
| nettools | snoopy | hsnoopy | sys/src/cmd/ip/snoopy | N/A(unstaged c9918332; stub exits 0 via `nettools <tool>`) |
| nettools | telnet | htelnet | sys/src/cmd/ip/telnet.c | OK |
| nettools | telnetd | htelnetd | sys/src/cmd/ip/telnetd.c | N/A(retired: login-decisions #6, unstaged 38257872; code still in the nettools multicall) |
| nettools | tftpd | htftpd | sys/src/cmd/ip/tftpd.c | ISSUE(serves cwd as the caller; no none/newns, no /lib/tftpd; ACK before write) |
| nettools | traceroute | htraceroute | sys/src/cmd/ip/traceroute.c | N/A(unstaged c9918332; stub exits 0 via `nettools <tool>`) |
| nettools | udpecho |  | sys/src/cmd/ip/udpecho.c | OK |
| nettools | webls | hwebls | sys/src/cmd/ip/httpd/webls.c | ISSUE(standalone CLI, not an httpd magic program) |
| nettools | websocket | hwebsocket | sys/src/cmd/ip/httpd/websocket.c | ISSUE(prints the accept key only; no upgrade or relay) |
| nettools | wikipost | hwikipost | sys/src/cmd/ip/httpd/wikipost.c | ISSUE(writes dir/page.html, not into wikifs) |
| nettools | wol | hwol | sys/src/cmd/ip/wol.c | OK |
| paqfs | paqfs |  | sys/src/cmd/paqfs | OK (detaches, MREPL|MCREATE; -c/-M ignored, minor) |
| perfbench | perfbench |  | — (r9-only) | N/A |
| proctest | proctest |  | — (r9-only) | N/A |
| r9-rebuild | r9-rebuild |  | — (r9-only) | N/A |
| ramfs | ramfs | hramfs | sys/src/cmd/ramfs.c | OK (child holds /srv posting; -u/-p no-ops, minor) |
| rc | rc | hrc | sys/src/cmd/rc | ISSUE(rfork m still refused although the kernel has RFNOMNT) |
| rhello | rhello |  | — (r9-only) | N/A |
| ringtest | ringtest |  | — (r9-only) | N/A |
| rio | rio |  | sys/src/cmd/rio | ISSUE(attach spec `new` and riowctl missing; shell fds are pipes, not /dev/cons; no kbdin, -i/-k/-s/-f, B2 plumb. /srv/rio.$user.$pid, $wsys, /mnt/wsys and text/wdir/cursor/screen are fixed) |
| sdtest | sdtest |  | — (r9-only) | N/A |
| segshare | segshare |  | — (r9-only) | N/A |
| segtest | segtest |  | — (r9-only) | N/A |
| semrace | semrace |  | — (r9-only) | N/A |
| srvtest | srvtest |  | — (r9-only) | N/A |
| stdsuite | stdsuite |  | — (r9-only) | N/A |
| swapstress | swapstress |  | — (r9-only) | N/A |
| synctest | synctest |  | — (r9-only) | N/A |
| thrtest | thrtest |  | — (r9-only) | N/A |
| timetest | timetest |  | — (r9-only) | N/A |
| upas-tools | imap4d | himap4d | sys/src/cmd/ip/imap4d | N/A(unstaged c9918332; fails closed per login-decisions #7 after c1244b98; no upas/fs) |
| ventitest | ventitest |  | — (r9-only) | N/A |
| wc | wc | hwc | sys/src/cmd/wc.c | OK (minor: lossy names) |

Priority: (1) file servers / namespace-sensitive: rio, sam, plumber, factotum, ramfs, paqfs, exportfs, cpu, mount, bind, srv, mntgen, keyfs, secstored, cs, dns, listen, ipconfig, imap4d, httpd, ftpfs; (2) GUI clients: games, guitools members, awd; (3) filters/coreutils.
Games have no Harvey `sys/src/cmd` counterpart; where present, the 9front donor tree (`/Users/neilskinner/code/harvey/.build/9front-donor/sys/src/games`) is the reference.
Batch by crate so each review agent reads one r9 crate against its Harvey directories; record findings here and file fixes as separate work packages.
