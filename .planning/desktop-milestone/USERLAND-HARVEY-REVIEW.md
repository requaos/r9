# Userland vs Harvey C review checklist

Tail-end task (owner request 2026-12-16): review each r9 userland program against its Harvey C counterpart (`/Users/neilskinner/code/harvey/sys/src/cmd`, read-only) for the class of defect found in acme — wrong process/namespace/9P model (e.g. 9P over stdio instead of pipe+mount or /srv), missing /dev or /srv integration, mount/bind order, file-server conventions (/mnt/<name>, /srv/<name>), rfork/namespace semantics, behaviour that only works on the host.
Inventory source: every `source = "rust"` /bin or /boot member in xtask/manifests/{arm64,amd64}/*.toml; `h`-prefixed names are Harvey-compat aliases folded onto the base command. Counterpart path is a best-effort name match — confirm during review.

Programs: 230 unique; 158 with a Harvey counterpart (TODO), 72 r9-only (N/A). Status: TODO / OK / ISSUE(<note>) / N/A.

| Crate (ELF) | Program | Aliases | Harvey counterpart | Status |
|---|---|---|---|---|
| acme | acme |  | sys/src/cmd/acme | ISSUE: stdio 9P FIXED (pipe+mount, rio client); remaining: view draws placeholder quads not text, event-file handoff of external commands differs from Harvey |
| alloctest | alloctest |  | — (r9-only) | N/A |
| archivetools | tar | htar | sys/src/cmd/tar.c | TODO |
| auxtools | aescbc | haescbc | sys/src/cmd/auth/secstore/aescbc.c | TODO |
| auxtools | as | has | sys/src/cmd/auth/as.c | TODO |
| auxtools | asn12dsa | hasn12dsa | sys/src/cmd/auth/asn12dsa.c | TODO |
| auxtools | asn12rsa | hasn12rsa | sys/src/cmd/auth/asn12rsa.c | TODO |
| auxtools | authsrv | hauthsrv | sys/src/cmd/auth/authsrv.c | TODO |
| auxtools | auxtools |  | — (r9-only) | N/A |
| auxtools | changeuser | hchangeuser | sys/src/cmd/auth/changeuser.c | TODO |
| auxtools | convkeys | hconvkeys | sys/src/cmd/auth/convkeys.c | TODO |
| auxtools | convkeys2 | hconvkeys2 | sys/src/cmd/auth/convkeys2.c | TODO |
| auxtools | cron | hcron | sys/src/cmd/auth/cron.c | TODO |
| auxtools | debug | hdebug | sys/src/cmd/auth/debug.c | TODO |
| auxtools | dsa2pub | hdsa2pub | sys/src/cmd/auth/dsa2pub.c | TODO |
| auxtools | dsa2ssh | hdsa2ssh | sys/src/cmd/auth/dsa2ssh.c | TODO |
| auxtools | dsagen | hdsagen | sys/src/cmd/auth/dsagen.c | TODO |
| auxtools | hguard.srv |  | — (r9-only) | N/A |
| auxtools | keyfs | hkeyfs | sys/src/cmd/auth/keyfs.c | TODO |
| auxtools | login | hlogin | sys/src/cmd/auth/login.c | TODO |
| auxtools | netkey | hnetkey | sys/src/cmd/auth/netkey.c | TODO |
| auxtools | newns | hnewns | sys/src/cmd/auth/newns.c | TODO |
| auxtools | none | hnone | sys/src/cmd/auth/none.c | TODO |
| auxtools | passwd | hpasswd | sys/src/cmd/auth/passwd.c | TODO |
| auxtools | pemdecode | hpemdecode | sys/src/cmd/auth/pemdecode.c | TODO |
| auxtools | pemencode | hpemencode | sys/src/cmd/auth/pemencode.c | TODO |
| auxtools | printnetkey | hprintnetkey | sys/src/cmd/auth/printnetkey.c | TODO |
| auxtools | readnvram | hreadnvram | sys/src/cmd/auth/readnvram.c | TODO |
| auxtools | rsa2csr | hrsa2csr | sys/src/cmd/auth/rsa2csr.c | TODO |
| auxtools | rsa2pub | hrsa2pub | sys/src/cmd/auth/rsa2pub.c | TODO |
| auxtools | rsa2ssh | hrsa2ssh | sys/src/cmd/auth/rsa2ssh.c | TODO |
| auxtools | rsa2x509 | hrsa2x509 | sys/src/cmd/auth/rsa2x509.c | TODO |
| auxtools | rsafill | hrsafill | sys/src/cmd/auth/rsafill.c | TODO |
| auxtools | rsagen | hrsagen | sys/src/cmd/auth/rsagen.c | TODO |
| auxtools | secstore | hsecstore | sys/src/cmd/auth/secstore | TODO |
| auxtools | secstored | hsecstored | sys/src/cmd/auth/secstore/secstored.c | TODO |
| auxtools | secuser | hsecuser | sys/src/cmd/auth/secstore/secuser.c | TODO |
| auxtools | tcp9902 |  | — (r9-only) | N/A |
| auxtools | warning | hwarning | sys/src/cmd/auth/warning.c | TODO |
| auxtools | wrkey | hwrkey | sys/src/cmd/auth/wrkey.c | TODO |
| auxtools,guitools | plumber |  | sys/src/cmd/plumb/plumber.c | TODO |
| beacon | beacon |  | — (r9-only) | N/A |
| bigblock | bigblock |  | — (r9-only) | N/A |
| bind | bind |  | sys/src/cmd/bind.c | TODO |
| boot | boot |  | sys/src/9k/boot (corrected by H1a) | TODO |
| cat | cat | hcat | sys/src/cmd/cat.c | TODO |
| clitest | clitest |  | — (r9-only) | N/A |
| coreutils | awk | hawk | sys/src/cmd/awk | TODO |
| coreutils | basename | hbasename | sys/src/cmd/basename.c | TODO |
| coreutils | bc | hbc | sys/src/cmd/bc.c | TODO |
| coreutils | cal | hcal | sys/src/cmd/cal.c | TODO |
| coreutils | chmod | hchmod | sys/src/cmd/chmod.c | TODO |
| coreutils | cmp | hcmp | sys/src/cmd/cmp.c | TODO |
| coreutils | comm | hcomm | sys/src/cmd/comm.c | TODO |
| coreutils | coreutils |  | — (r9-only) | N/A |
| coreutils | cp | hcp | sys/src/cmd/cp.c | TODO |
| coreutils | date | hdate | sys/src/cmd/date.c | TODO |
| coreutils | dc | hdc | sys/src/cmd/dc.c | TODO |
| coreutils | dd | hdd | sys/src/cmd/dd.c | TODO |
| coreutils | du | hdu | sys/src/cmd/du.c | TODO |
| coreutils | ed | hed | sys/src/cmd/ed.c | TODO |
| coreutils | fmt | hfmt | sys/src/cmd/fmt.c | TODO |
| coreutils | grep | hgrep | sys/src/cmd/grep | TODO |
| coreutils | join | hjoin | sys/src/cmd/join.c | TODO |
| coreutils | look | hlook | sys/src/cmd/look.c | TODO |
| coreutils | md5sum | hmd5sum | sys/src/cmd/md5sum.c | TODO |
| coreutils | mkdir | hmkdir | sys/src/cmd/mkdir.c | TODO |
| coreutils | mntgen | hmntgen | sys/src/cmd/mntgen.c | TODO |
| coreutils | mv | hmv | sys/src/cmd/mv.c | TODO |
| coreutils | pr | hpr | sys/src/cmd/pr.c | TODO |
| coreutils | ps | hps | sys/src/cmd/ps.c | TODO |
| coreutils | read | hread | sys/src/cmd/read.c | TODO |
| coreutils | rm | hrm | sys/src/cmd/rm.c | TODO |
| coreutils | sed | hsed | sys/src/cmd/sed.c | TODO |
| coreutils | seq | hseq | sys/src/cmd/seq.c | TODO |
| coreutils | sha1sum | hsha1sum | sys/src/cmd/sha1sum.c | TODO |
| coreutils | sleep | hsleep | sys/src/cmd/sleep.c | TODO |
| coreutils | sort | hsort | sys/src/cmd/sort.c | TODO |
| coreutils | split | hsplit | sys/src/cmd/split.c | TODO |
| coreutils | srv | hsrv | sys/src/cmd/srv.c | TODO |
| coreutils | strings | hstrings | sys/src/cmd/strings.c | TODO |
| coreutils | sum | hsum | sys/src/cmd/sum.c | TODO |
| coreutils | syscall |  | sys/src/cmd/syscall | TODO |
| coreutils | tail | htail | sys/src/cmd/tail.c | TODO |
| coreutils | tee | htee | sys/src/cmd/tee.c | TODO |
| coreutils | test | htest | sys/src/cmd/test.c | TODO |
| coreutils | time | htime | sys/src/cmd/time.c | TODO |
| coreutils | touch | htouch | sys/src/cmd/touch.c | TODO |
| coreutils | tr | htr | sys/src/cmd/tr.c | TODO |
| coreutils | uniq | huniq | sys/src/cmd/uniq.c | TODO |
| coreutils | units | hunits | sys/src/cmd/units.c | TODO |
| coreutils | xd | hxd | sys/src/cmd/xd.c | TODO |
| cpusrv | cpu | hcpu | sys/src/cmd/cpu.c | TODO |
| cpusrv | cpusrv |  | — (r9-only) | N/A |
| devtools | cpp | hcpp | sys/src/cmd/cpp | TODO |
| devtools | lex | hlex | sys/src/cmd/lex | TODO |
| devtools | mk | hmk | sys/src/cmd/mk | TODO |
| devtools | nm | hnm | sys/src/cmd/nm.c | TODO |
| devtools | yacc | hyacc | sys/src/cmd/yacc.c | TODO |
| discover | discover |  | — (r9-only) | N/A |
| domctl | domctl |  | — (r9-only) | N/A |
| drawstress | drawstress |  | — (r9-only) | N/A |
| echo | echo | hecho | sys/src/cmd/echo.c | TODO |
| echo | tcp9901 |  | — (r9-only) | N/A |
| elftest | elftest |  | — (r9-only) | N/A |
| factotum | factotum | hfactotum | sys/src/cmd/auth/factotum | TODO |
| factotumtest | factotumtest |  | — (r9-only) | N/A |
| fbcons | fbcons |  | — (r9-only) | N/A |
| fstest | fstest |  | — (r9-only) | N/A |
| fstools | exportfs | hexportfs | sys/src/cmd/exportfs | TODO |
| games | 4s |  | harvey/.build/9front-donor/sys/src/games/4s.c (9front donor) | TODO |
| games | 5s |  | harvey/.build/9front-donor/sys/src/games/5s.c (9front donor) | TODO |
| games | ana |  | harvey/.build/9front-donor/sys/src/games/ana.c (9front donor) | TODO |
| games | blabs |  | harvey/.build/9front-donor/sys/src/games/blabs (9front donor) | TODO |
| games | catclock |  | harvey/.build/9front-donor/sys/src/games/catclock.c (9front donor) | TODO |
| games | festoon |  | harvey/.build/9front-donor/sys/src/games/festoon.c (9front donor) | TODO |
| games | games |  | — (r9-only) | N/A |
| games | juggle |  | harvey/.build/9front-donor/sys/src/games/juggle.c (9front donor) | TODO |
| games | jukebox |  | — (r9-only) | N/A |
| games | jukefs |  | — (r9-only) | N/A |
| games | life |  | harvey/.build/9front-donor/sys/src/games/life.c (9front donor) | TODO |
| games | mahjongg |  | harvey/.build/9front-donor/sys/src/games/mahjongg (9front donor) | TODO |
| games | memo |  | harvey/.build/9front-donor/sys/src/games/memo.c (9front donor) | TODO |
| games | mp3dec |  | — (r9-only) | N/A |
| games | mp3enc |  | — (r9-only) | N/A |
| games | playlistfs |  | — (r9-only) | N/A |
| games | sokoban |  | harvey/.build/9front-donor/sys/src/games/sokoban (9front donor) | TODO |
| games | sudoku |  | harvey/.build/9front-donor/sys/src/games/sudoku (9front donor) | TODO |
| games | xs |  | harvey/.build/9front-donor/sys/src/games/xs.c (9front donor) | TODO |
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
| guitools | awd |  | sys/src/cmd/awd.c | TODO |
| guitools | guitools |  | — (r9-only) | N/A |
| guitools | plumb |  | sys/src/cmd/plumb | TODO |
| ls | ls | hls | sys/src/cmd/ls.c | TODO |
| mount | mount |  | sys/src/cmd/mount.c | TODO |
| mousetrace | mousetrace |  | — (r9-only) | N/A |
| nettest | nettest |  | — (r9-only) | N/A |
| nettools | 6in4 | h6in4 | sys/src/cmd/ip/6in4.c | TODO |
| nettools | aan |  | sys/src/cmd/aan.c | TODO |
| nettools | at | hat | sys/src/cmd/dial/at.c | TODO |
| nettools | cs | hcs | sys/src/cmd/ndb/cs.c | TODO |
| nettools | csquery | hcsquery | sys/src/cmd/ndb/csquery.c | TODO |
| nettools | dhcpclient | hdhcpclient | sys/src/cmd/ip/dhcpclient.c | TODO |
| nettools | dhcpd | hdhcpd | sys/src/cmd/ip/dhcpd | TODO |
| nettools | dns | hdns | sys/src/cmd/ndb/dns.c | TODO |
| nettools | dnsdebug | hdnsdebug | sys/src/cmd/ndb/dnsdebug.c | TODO |
| nettools | dnsquery | hdnsquery | sys/src/cmd/ndb/dnsquery.c | TODO |
| nettools | dnstcp | hdnstcp | sys/src/cmd/ndb/dnstcp.c | TODO |
| nettools | drain | hdrain | sys/src/cmd/dial/drain.c | TODO |
| nettools | expect | hexpect | sys/src/cmd/dial/expect.c | TODO |
| nettools | ftpd | hftpd | sys/src/cmd/ip/ftpd.c | TODO |
| nettools | ftpfs | hftpfs | sys/src/cmd/ip/ftpfs | TODO |
| nettools | hogports | hhogports | sys/src/cmd/ip/hogports.c | TODO |
| nettools | httpd | hhttpd | sys/src/cmd/ip/httpd | TODO |
| nettools | httpfile | hhttpfile | sys/src/cmd/ip/httpfile.c | TODO |
| nettools | imagemap | himagemap | sys/src/cmd/ip/httpd/imagemap.c | TODO |
| nettools | import | himport | sys/src/cmd/import.c | TODO |
| nettools | inform | hinform | sys/src/cmd/ndb/inform.c | TODO |
| nettools | ipconfig | hipconfig | sys/src/cmd/ip/ipconfig | TODO |
| nettools | ipquery | hipquery | sys/src/cmd/ndb/ipquery.c | TODO |
| nettools | iscsisrv | hiscsisrv | sys/src/cmd/ip/iscsisrv.c | TODO |
| nettools | linklocal | hlinklocal | sys/src/cmd/ip/linklocal.c | TODO |
| nettools | listen | hlisten | sys/src/cmd/aux/listen.c | TODO |
| nettools | listen1 | hlisten1 | sys/src/cmd/aux/listen1.c | TODO |
| nettools | man2html | hman2html | sys/src/cmd/ip/httpd/man2html.c | TODO |
| nettools | mkdb | hmkdb | sys/src/cmd/ndb/mkdb.c | TODO |
| nettools | mkhash | hmkhash | sys/src/cmd/ndb/mkhash.c | TODO |
| nettools | mkhosts | hmkhosts | sys/src/cmd/ndb/mkhosts.c | TODO |
| nettools | netlib_find | hnetlib_find | sys/src/cmd/ip/httpd/netlib_find.c | TODO |
| nettools | netlib_history | hnetlib_history | sys/src/cmd/ip/httpd/netlib_history.c | TODO |
| nettools | nettools |  | — (r9-only) | N/A |
| nettools | pass | hpass | sys/src/cmd/4l/pass.c | TODO |
| nettools | ping |  | sys/src/cmd/cifs/ping.c | TODO |
| nettools | ppp | hppp | sys/src/cmd/ip/ppp | TODO |
| nettools | pppoe | hpppoe | sys/src/cmd/ip/pppoe.c | TODO |
| nettools | pptp | hpptp | sys/src/cmd/ip/pptp.c | TODO |
| nettools | pptpd | hpptpd | sys/src/cmd/ip/pptpd.c | TODO |
| nettools | query | hquery | sys/src/cmd/git/query.c | TODO |
| nettools | rarpd | hrarpd | sys/src/cmd/ip/rarpd.c | TODO |
| nettools | rexexec | hrexexec | sys/src/cmd/ip/rexexec.c | TODO |
| nettools | rip | hrip | sys/src/cmd/ip/rip.c | TODO |
| nettools | rlogind | hrlogind | sys/src/cmd/ip/rlogind.c | TODO |
| nettools | save | hsave | sys/src/cmd/git/save.c | TODO |
| nettools | snoopy | hsnoopy | sys/src/cmd/ip/snoopy | TODO |
| nettools | telnet | htelnet | sys/src/cmd/ip/telnet.c | TODO |
| nettools | telnetd | htelnetd | sys/src/cmd/ip/telnetd.c | TODO |
| nettools | tftpd | htftpd | sys/src/cmd/ip/tftpd.c | TODO |
| nettools | traceroute | htraceroute | sys/src/cmd/ip/traceroute.c | TODO |
| nettools | udpecho |  | sys/src/cmd/ip/udpecho.c | TODO |
| nettools | webls | hwebls | sys/src/cmd/ip/httpd/webls.c | TODO |
| nettools | websocket | hwebsocket | sys/src/cmd/ip/httpd/websocket.c | TODO |
| nettools | wikipost | hwikipost | sys/src/cmd/ip/httpd/wikipost.c | TODO |
| nettools | wol | hwol | sys/src/cmd/ip/wol.c | TODO |
| paqfs | paqfs |  | sys/src/cmd/paqfs | TODO |
| perfbench | perfbench |  | — (r9-only) | N/A |
| proctest | proctest |  | — (r9-only) | N/A |
| r9-rebuild | r9-rebuild |  | — (r9-only) | N/A |
| ramfs | ramfs | hramfs | sys/src/cmd/ramfs.c | TODO |
| rc | rc | hrc | sys/src/cmd/rc | TODO |
| rhello | rhello |  | — (r9-only) | N/A |
| ringtest | ringtest |  | — (r9-only) | N/A |
| rio | rio |  | sys/src/cmd/rio | TODO |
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
| upas-tools | imap4d | himap4d | sys/src/cmd/ip/imap4d | TODO |
| ventitest | ventitest |  | — (r9-only) | N/A |
| wc | wc | hwc | sys/src/cmd/wc.c | TODO |

Priority: (1) file servers / namespace-sensitive: rio, sam, plumber, factotum, ramfs, paqfs, exportfs, cpu, mount, bind, srv, mntgen, keyfs, secstored, cs, dns, listen, ipconfig, imap4d, httpd, ftpfs; (2) GUI clients: games, guitools members, awd; (3) filters/coreutils.
Games have no Harvey `sys/src/cmd` counterpart; where present, the 9front donor tree (`/Users/neilskinner/code/harvey/.build/9front-donor/sys/src/games`) is the reference.
Batch by crate so each review agent reads one r9 crate against its Harvey directories; record findings here and file fixes as separate work packages.
