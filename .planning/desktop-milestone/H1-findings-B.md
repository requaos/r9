# H1 findings, batch B: network and mail

Read-only review against Harvey (`/Users/neilskinner/code/harvey/sys/src/cmd`) on 2026-12-16. r9 root is `sys/src/libstd_r9/examples/`. Findings come from reading the code; nothing was run on target. Where a finding conflicts with a sweep marker recorded as passing, it is marked "confirm on target".

## Summary

| Program | Status | Top defect |
|---|---|---|
| cs | ISSUE (high) | acme-class: serves 9P on stdin/stdout; no /srv/cs, no mount on /net/cs; wrong reply format; no dns, no `!attr` queries |
| csquery | ISSUE (high) | never opens /net/cs; translates in-process from /lib/ndb/local; `/net/cs` operand taken as a query |
| dns | ISSUE (high) | only an RFC 1035 UDP server on 127.0.0.1:53; never serves /net/dns or posts /srv/dns |
| dnsquery | ISSUE (high) | never mounts /srv/dns; needs a name operand and ignores stdin (the sweep pipes the query in) |
| dnstcp | ISSUE | runs its own listener instead of serving the call on stdin from listen |
| dnsdebug | OK | in-process resolver, as Harvey's is |
| listen | ISSUE (high) | no service directory; operands taken as a shell command; default port 7; serial; runs in the foreground; `sh` |
| listen1 | ISSUE (high) | takes one call then exits; dial-string operand ignored; runs `sh -c`, no fd 0/1/2 handoff, no $net |
| ipconfig | ISSUE (high) | DHCP path: the reply conversation is announced, then freed at once; ifc conv not held; no dhcpwatch; no cs refresh |
| import | ISSUE (high) | reads one file to stdout; no exportfs dial, auth, or mount |
| rexexec | ISSUE (high, security) | no auth_proxy; self-listens on 17007 (the exportfs port); runs `sh -c` |
| rx (not in checklist) | ISSUE | same no-auth, 17007, private protocol |
| tcp9902 | ISSUE | auxtools has no authsrv (cross-ref batch A) |
| tcp9901 | OK | plain echo; the defect is listen's |
| rip | ISSUE | staged as /amd64/bin/hrip, but nettools has no `rip` tool |
| ftpfs | ISSUE | acme-class: stdio 9P, no host operand, no mount on /n/ftp |
| httpfile | ISSUE | acme-class: stdio 9P, no -s/-m post or mount |
| webfs (not in checklist) | ISSUE | acme-class: stdio 9P, no /mnt/web mount |
| ftpd | ISSUE (security) | self-listens; default login ftp/ftp over cwd; no newns, no auth_userpasswd |
| tftpd | ISSUE (security) | serves cwd as a user that has not become none; no /lib/tftpd |
| telnetd | ISSUE | echo server; no login, auth, or rc |
| rlogind | ISSUE | echo server; no login |
| telnet | OK | apart from the shared no-name-resolution gap |
| httpd | ISSUE | self-listens on :80 serving cwd; no namespace.httpd, becomenone, or magic dispatch |
| imagemap, man2html, webls, save, wikipost, netlib_find, netlib_history, websocket | ISSUE | standalone CLIs, not httpd magic programs (no HConnect args, no HTTP on fd 1) |
| aan | ISSUE | stub: sends one hello and exits; private "AAN1" wire; no relay |
| traceroute | ISSUE | prints a plan; sends no probes |
| snoopy | ISSUE | reads pcap files only; never opens /net/etherN |
| ppp, pppoe, pptp, pptpd | ISSUE | print frames and plans; no device, ipifc, or GRE |
| 6in4 | ISSUE | prints fixed sample verbs; no tunnel |
| rarpd | ISSUE | decodes a packet file; serves nothing |
| dhcpd | ISSUE (low) | invented -r/-t range flags; no ndb-driven config |
| inform | ISSUE (low) | prints ndb tuples; Harvey's sends an RFC 2136 update to the DNS server |
| imap4d | ISSUE (security) | password from argv, default glenda with an empty password; no factotum, newns, or upas/fs |
| upas (fs, not in checklist) | ISSUE | acme-class: stdio 9P with an empty mailbox; no /srv/upasfs.$user, no /mail/fs mount |
| nntpfs (upas-tools) | ISSUE | acme-class: stdio 9P |
| smtpd, send (upas-tools) | ISSUE (low) | smtpd self-listens on :25; pipe delivery runs `sh` |
| ping, udpecho, hogports, wol, linklocal, dhcpclient | OK | |
| query, ipquery, mkdb, mkhash, mkhosts | OK | |
| at, drain, expect, pass | OK | stdio filters, no namespace interaction |
| iscsisrv | OK | announces itself, as Harvey's does |

Counts: 58 checklist programs. 37 ISSUE (12 high or security), 21 OK, 0 N/A. Six more programs outside the checklist (rx, webfs, upas fs, nntpfs, smtpd, send) are all ISSUE.

## Cross-cutting root causes

1. **9P served on stdio, not on a pipe plus mount or a /srv post** (the acme defect). cs, httpfile, webfs, ftpfs, upas and nntpfs all do it. If one is started in the background (`hcs &`), it reads 9P from the console, and its mount point never appears. Shared fix: one helper in nettools/upas that does pipe → post `/srv/<name>` (or `#s/<name>`) → fork (RFFDG|RFPROC|RFNAMEG) → mount the other end at the Harvey mount point → serve in the child. The parent then exits, as Harvey's `mountinit` does (ndb/cs.c:295-329, ndb/dns.c:300-335, upas/fs/fs.c:236-250). Scope: userspace.
2. **Daemons self-listen with `std::net::TcpListener` instead of being run by listen.** In Harvey, rexexec, telnetd, rlogind, ftpd, httpd, dnstcp and imap4d all expect the call on fds 0/1/2 and the netdir in argv. The r9 versions take `-a host:port`, serve one call at a time, and skip every rfork, newns or becomenone step. Scope: userspace.
3. **Holding conversation fds.** `RealNet` overrides only `connect` to keep the clone fd (netio.rs:109-129). The default `announce` (netio.rs:47-51), `clone_conv` (netio.rs:36-43, 214-221) and `announce_net` (listen.rs:177-182) all read `clone` and close it. Every later ctl or data access is a separate open and close, so on r9's devip the last close resets the conversation (port/src/devip/conv.rs:576-660; `conv_open` at :544-558 revives a slot in its reset state). Scope: userspace.
4. **No name resolution in std.** `lookup_host` refuses every name (libstd_r9/overlay/files/std/src/sys/net/connection/r9.rs:1041-1046). As a result, telnet, hget, smtp, aan, rx, import, tlsclient, ssh2, ftpfs and `dnsquery -s` work only with literal addresses. Harvey's dial goes through /net/cs. Fix: query /net/cs (once it is mounted) from `lookup_host`. Scope: userspace std overlay, not port/src.
5. **`sh` does not exist on r9.** listen.rs:56, exec.rs:136 and upas-tools send.rs:194-195 spawn `sh -c`. Harvey uses `/bin/rc -lc` (rexexec.c:38) or execs the service file directly (listen1.c:117-119). This works only on the host. Scope: userspace.

## Programs with issues

### cs: ISSUE (high, acme class)
- r9: nettools/src/ndb/mod.rs:278-305 (`cmd_cs` serves `serve::serve` on stdin/stdout; `-a` gives a TCP listener at :311-336).
- Harvey: ndb/cs.c:251-256 (`#s/cs` servefile, unmount, then mountinit) and :295-329 (pipe, create /srv/cs ORCLOSE, rfork RFFDG|RFPROC|RFNAMEG, mount MAFTER on /net, parent exits).
- Also:
  - Wrong reply format. r9 answers `tcp!1.2.3.4!80\n` (cs.rs:66-68). Harvey answers `/net/tcp/clone 1.2.3.4!80`, one translation per read (cs.c:1247-1250, :1485), which is what dial(2) parses.
  - serve.rs:75-103 returns every line at once, offset-addressed, so a dial-style reader gets the wrong framing.
  - Unknown hosts are never passed to dns (Harvey: cs.c:1416-1427 `dnsiplookup`).
  - The `!attr=value rattr` generic query form is missing. `translate` (cs.rs:101-137) turns `!ipinfo …` into "unknown service".
  - Services come from a hard-coded table (cs.rs:13-48), not from ndb `tcp=`/`udp=` entries.
- Impact:
  - services-sweep.rc:199-210 (`hcs -f /env/svcndb &`; `svc_waitpath /net/cs`) and auth-sweep.rc:307-313 must print SVC-FAIL cs and AUTH-FAIL cs. Confirm on target.
  - The background cs eats console input.
- Fix scope: userspace (nettools ndb/).
- Test:
  - Image leg: `hcs &` makes `/net/cs` and `/srv/cs` appear.
  - `hcsquery /net/cs 'tcp!127.0.0.1!564'` prints `/net/tcp/clone 127.0.0.1!564`.
  - `'!ipinfo dom=probehost ip'` answers `ip=127.0.0.1`.

### csquery: ISSUE (high)
- r9: ndb/mod.rs:353-398 builds `cs::Cs` in-process from `-f` or /lib/ndb/local (:365) and treats every operand as a request.
- Harvey: ndb/csquery.c:22, :60 opens the server file (default /net/cs; the optional first operand) ORDWR, writes the query and prints each read.
- Impact:
  - `hcsquery /net/cs '<q>'` (both sweeps) queries the string "/net/cs".
  - It never tests the running cs, so it can disagree with what dial sees.
- Scope: userspace.
- Test: the same image leg as cs; a host test that `csquery /tmp/fake-cs q` writes q to that file.

### dns: ISSUE (high, acme class)
- r9: ndb/mod.rs:517-560 binds UDP `127.0.0.1:53` and answers packets. `DnsFile` (ndb/dns.rs:611-651, the /net/dns text file) is never served.
- Harvey: ndb/dns.c:224 (`#s/dns`) and :300-335 (pipe, create /srv/dns, mount on /net). The UDP server is the `-s` option.
- Also: reply lines use RR presentation format (dns.rs:156-164), not Harvey's `name attr value` ndb form (`ip`, `mx`, `ns` …). Type `ip` is the Plan 9 name for A.
- Impact: services-sweep.rc:221-232 waits for /srv/dns, which never appears (SVC-FAIL dns). cs cannot reach dns.
- Scope: userspace.
- Test: `hdns -f ndb &` makes /srv/dns appear, and `mount /srv/dns /net` exposes /net/dns. `echo 'probehost.test ip' | hdnsquery` prints 127.0.0.1.

### dnsquery: ISSUE (high)
- r9: ndb/mod.rs:400-434 requires `name [type]` operands, answers in-process through `DnsFile`, and reads no stdin.
- Harvey: ndb/dnsquery.c:20-30 (mount /srv/dns on /net MBEFORE when /net/dns is absent), :125 (`/srv/dns`), then a stdin query loop.
- Impact: the sweep's `echo 'probehost.test ip' | hdnsquery` prints a usage error.
- Scope: userspace.
- Test: as for dns.

### dnstcp: ISSUE
- r9: ndb/mod.rs:563-600 self-binds `127.0.0.1:53` TCP.
- Harvey: ndb/dnstcp.c is run by listen with the call on fd 0.
- Impact: it cannot be a `/rc/bin/service/tcp53` script, and it never reaches the running dns.
- Scope: userspace.
- Test: under listen1, `tcp!*!53` answers one length-prefixed query.

### listen: ISSUE (high)
- r9: remote/listen.rs.
  - :186-220: `-a host:port`, default `0.0.0.0:7`. The first operand is a shell command (:195-201).
  - :146-156: serial accept loop.
  - :149: `set_read_timeout`, which r9 std refuses; the error is ignored.
  - :54-73: `sh -c` with pumped pipes and stderr dropped.
- Harvey: aux/listen.c.
  - :99-102: `-q`/`-t` flags.
  - :176-192: rfork, and the parent returns.
  - :187, :367-375: becomenone and newns unless `-t`.
  - :335-357: scandir of the service directory, one announce per `<proto><port>` file, rescanned.
  - :401-427: rfork per call, findserv, accept, exec of the service with the call on fds 0/1/2.
- Impact:
  - cpurc (`/amd64/bin/aux/listen -t /bin/service tcp`, root-tree/rc/bin/cpurc leg 6) blocks the script on port 7, so LISTEN-17010 and DONE never print. The image stages nettools.elf at /amd64/bin/aux/listen (cpu.toml:81-85).
  - services-sweep.rc:280 (`hlisten -q -t /boot tcp &`) never announces 9901/9902, so SVC-FAIL listen and SVC-FAIL authsrv.
  - Confirm on target: the phase-11 pass predates RETIRE-02.
- Scope: userspace.
- Test: `hlisten -q -t /boot tcp &` announces tcp9901 and tcp9902, and `hsvctcpecho 'tcp!127.0.0.1!9901'` prints a line starting `tcp9901`. Two concurrent connects are both served.

### listen1: ISSUE (high)
- r9: listen.rs:228-230 is `listen_common(once = true)`: one call, then exit. The dial-string operand (`tcp!*!567`) becomes the shell command (:197-198), and the port defaults to 7.
- Harvey: aux/listen1.c:52-135. It parses `-t`/`-v`, becomes none unless trusted, and announces argv[0]. For each call it forks, then puts $net in the environment, binds data on /dev/cons, dups the call onto 0/1/2 and execs argv[1] (also trying /bin/argv[1]). It loops forever.
- Impact: cpurc leg 4 and auth-sweep.rc:280 (`hlisten1 -t 'tcp!*!567' /amd64/bin/authsrv -d &`) never listen on 567, so AUTHSRV-LISTEN fails.
- Scope: userspace.
- Test: `hlisten1 'tcp!*!7777' /bin/echo hi &`; two sequential connects each read `hi`.

### ipconfig: ISSUE (high)
- r9: ip/config.rs and ip/dhcp.rs.
  - config.rs:101-107, :110-121: every ctl write reopens `ipifc/N/ctl` after `clone_conv` closed the clone.
  - The DHCP path (:169-222) binds on one cloned conv (:173) and then clones a second ipifc conv (:198) for `add`.
  - dhcp.rs:381-398: `NetDhcpTransport` announces `udp *!68` through the default `NetFs::announce`, which closes the clone. The announce write's own close then resets the conv (conv.rs:576-660), and the reader thread's per-read open of `N/data` (dhcp.rs:390-396) revives an idle, unannounced conv.
  - `-x` is ignored on the DHCP path (`RealNet::net()` at :172).
- Harvey: ip/ipconfig/main.c.
  - :814-817: holds the ipifc clone fd and writes every verb through it.
  - :976-992: dhcpwatch, a renewal daemon.
  - :1833-1850: `refresh` written to cs and dns after the ndb write.
- Impact:
  - `ip/ipconfig ether /net/ether0` (aarch64 lib/netip-dhcp.rc:60) should never receive an OFFER. Confirm on target.
  - Leases are never renewed.
  - The static path works only because ether and loopback bindings survive close.
- Kernel note (owner approval needed): r9's `first_free` (port/src/devip/conv.rs:424-434) hands out any slot with `inuse == 0`. Harvey also checks `p->inuse`, which is `ipifcinuse` (sys/src/9/ip/devip.c:1315, ipifc.c:272, :817). On r9 a bound but closed ipifc conv can therefore be reset and reissued by the next ipifc clone.
- Fix scope: userspace. Keep the clone fd (`RealNet::announce` and `clone_conv` held, like `connect`) and use one ifc conv per run. Kernel: Proto inuse hook.
- Test:
  - Host: a MockNet mode that frees a conv on last close and asserts `announce` keeps its fd.
  - Target: the netip-dhcp leg reaches its lease marker.

### import: ISSUE (high)
- r9: remote/exec.rs:28-67 dials (default port 17007), reads one file with a private 9P client as `glenda`, and writes it to stdout.
- Harvey: import.c.
  - :304-317: dial `exportfs`, then `auth_proxy p9any role=client`.
  - :194: `impo` negotiation; :220-230: aan filter.
  - :238: `mount(fd, mntpt, flags)` of the remote tree; :267: rfork.
- Impact: `import host /path /mnt` can never give a namespace.
- Scope: userspace, plus a working exportfs (batch A: stub).
- Test: `import -a 127.0.0.1 /boot /n/x; ls /n/x` against an hexportfs under listen.

### rexexec and rx: ISSUE (high, security)
- r9: exec.rs:175-203 (rexexec self-listens on `0.0.0.0:17007`, reads `cmd NUL` and runs `sh -c` with no authentication). exec.rs:71-123 (rx sends the bare command to 17007).
- Harvey: ip/rexexec.c:7-39 (run by listen; `auth_proxy p9any role=server`; refuses none; `rc -lc`). rx.c:69-74 (dials `rexexec`). ndb/common:289-290 (exportfs is 17007, rexexec is 17009).
- Impact: anyone who can reach the port runs commands unauthenticated, once `sh` exists. It collides with exportfs's port. It is incompatible with Harvey peers.
- Scope: userspace.
- Test: rexexec under listen refuses a client without p9any, and `rx` with factotum keys runs `echo ok`.

### tcp9902: ISSUE (cross-ref batch A)
- r9: auxtools/src/lib.rs:84 maps tcp9902 to `authsrv`, but `cli::dispatch` (cli.rs:189-229) has no `authsrv` arm, so the result is "unknown tool". The binary is staged at services.toml:1126-1130, and /amd64/bin/authsrv points at the same ELF (cpu.toml:71-73).
- Harvey: auth/authsrv.c.
- Impact: SVC-OK authsrv is impossible, even with listen fixed. Batch A already records this.
- Scope: userspace.

### rip: ISSUE
- r9: no `rip` in nettools `TOOLS` (lib.rs:25-39), but services.toml:730-734 stages `/amd64/bin/hrip` from nettools.elf.
- Harvey: ip/rip.c.
- Impact: hrip prints "unknown tool".
- Scope: userspace (implement it, or drop the manifest entry).

### ftpfs: ISSUE (acme class)
- r9: web/ftp.rs:480-499 takes no host operand and serves an empty `FtpFs::default()` on stdio.
- Harvey: ip/ftpfs/ftpfs.c:97-100 (default `/n/ftp`), dials the system, then :189 mounts MREPL|MCREATE.
- Impact: `ftpfs host` cannot work.
- Scope: userspace.
- Test: `ftpfs -m /n/ftp 127.0.0.1; ls /n/ftp` against ftpd.

### httpfile and webfs: ISSUE (acme class)
- r9: web/fs.rs:271-305 (httpfile) and :349-371 (webfs) serve 9P on stdio, or on TCP with `-a`.
- Harvey: ip/httpfile.c:575-604, :656 (`threadpostmountsrv(srvname, mtpt, MBEFORE)`, default mtpt "."); webfs/main.c:13, :65 (`/mnt/web`, MREPL).
- Impact: hget-over-webfs scripts and `/mnt/web/clone` users break.
- Scope: userspace.
- Test: `webfs &` makes `/mnt/web/clone` appear.

### ftpd: ISSUE (security)
- r9: web/ftp.rs:200-228 self-listens on :21. The user and password default to `ftp`/`ftp` (:210-211), and it serves `-r`, default cwd.
- Harvey: ip/ftpd.c:120, :136 (`/lib/namespace.ftp`), :500 (newns for the user), :553-563 (anonymous becomes none in namespace.ftp). It is run by listen.
- Impact: a fixed credential over cwd, with no namespace jail.
- Scope: userspace.
- Test: anonymous login sees only namespace.ftp; a real user goes through `auth_userpasswd`.

### tftpd: ISSUE (security)
- r9: web/ftp.rs:612-635 serves `-r`, default cwd, as the invoking user.
- Harvey: ip/tftpd.c:96 (`/lib/tftpd`), :174 (announce), :754-757 (become none, newns).
- Impact: files outside the tftp tree are exposed.
- Scope: userspace.

### telnetd and rlogind: ISSUE
- r9: remote/telnet.rs:217-271 does option negotiation and then echoes. remote/rlogin.rs:76-131 decodes the start message and echoes.
- Harvey: ip/telnetd.c:82-173 (run by listen; p9cr auth via `auth_challenge`/`auth_response` :252-261; newns; `rc -il`). ip/rlogind.c:7-21 (execs telnetd).
- Impact: neither provides a login session.
- Scope: userspace.

### httpd and its magic programs: ISSUE
- r9: web/http.rs:551-577 self-listens on :80, serves `-d`, default cwd, and handles one request per connection. The magic tools are standalone CLIs: web/aux.rs:104 imagemap, :232 man2html, :260 webls (`webls dir`), :461 websocket (prints the accept key), :511 save, :542 wikipost (writes `dir/page.html`), :578 and :618 netlib_*.
- Harvey: ip/httpd/httpd.c:59-154 (run by listen; `/lib/namespace.httpd`; becomenone via newns and addns; execs `/bin/ip/httpd/<magic>` with HConnect args). webls.c:294-311 (`init(argc, argv)` HConnect, HTTP reply on fd 1). Harvey wikipost posts into wikifs.
- Impact: Harvey's `/magic/` URLs and its namespace sandbox are gone.
- Scope: userspace.

### aan: ISSUE
- r9: remote/aan.rs:165-208 connects, sends one Hello, prints and exits. The wire format is a private `AAN1` (:11).
- Harvey: aan.c (client `-c dialstring` and server modes relaying fd 0/1 across reconnects; used by import.c:23, :141, :382-420).
- Impact: `import -p` and `cpu -p` cannot work.
- Scope: userspace.

### traceroute, snoopy, ppp, pppoe, pptp, pptpd, 6in4, rarpd: ISSUE (stubs)
- r9:
  - ip/icmp.rs:332-352: traceroute prints a plan and "the live socket path needs /net/udp".
  - ip/snoopy.rs:299-345: pcap file only.
  - ip/misc.rs:532-551 (ppp), :278-295 (6in4, fixed sample addresses), :188-221 (rarpd, packet file).
  - ip/pppoe.rs:121-156 and ip/pptp.rs:153-188 print frames.
- Harvey:
  - ip/traceroute.c:333-376.
  - ip/snoopy/main.c:62, :150 (dials `etherN!-1`).
  - ip/6in4.c:169, :239.
  - ip/ppp, ip/pppoe.c, ip/pptp.c, ip/rarpd.c.
- Impact: these names succeed with exit 0 while doing nothing. A script cannot tell, which is worse than a refusal.
- Scope: userspace. Either implement them, or exit non-zero with "not implemented".

### dhcpd: ISSUE (low)
- r9: ip/misc.rs:359-412 configures its address range with invented `-r`/`-t`/`-m`/`-g`/`-d` flags. The default range is 10.0.0.10-100, and it binds `0.0.0.0:67`.
- Harvey: ip/dhcpd/dhcpd.c reads its configuration from ndb (`ipnet` / `dhcp=`, static `ether=` tuples).
- Scope: userspace.

### inform: ISSUE (low, different program)
- r9: ndb/mod.rs:230-268 prints `ip= sys=` tuples for the ipifc addresses.
- Harvey: ndb/inform.c:1, :92-166 (an RFC 2136 update to the DNS server over udp).
- Scope: userspace.

### imap4d: ISSUE (security)
- r9: upas-tools/src/cli.rs:629-653 takes the user and password from `-u`/`-p`, defaulting to `glenda` and an empty password (:632-633). It reads /mail/box files directly and checks LOGIN against the argv password (imap.rs:255-266).
- Harvey: ip/imap4d/auth.c:66-78 (`auth_chuid`, `newns(username)`), :89 (execs `upas/fs -np`). imap4d.c:533 (AUTHENTICATE, CRAM-MD5 via factotum).
- Impact: the password is visible in ps and the service script. A default invocation accepts glenda with an empty password. There is no per-user namespace.
- Scope: userspace (needs auth_userpasswd/factotum glue).
- Test: under listen1, `LOGIN glenda ""` is refused without factotum, and a valid factotum key is accepted.

### upas (fs) and nntpfs: ISSUE (acme class)
- r9:
  - upas/src/main.rs:8 and lib.rs:20-24: `serve_stdio` with `MailFs::new()`, which is empty; no mbox is loaded.
  - upas-tools/src/cli.rs:1059-1080: nntpfs on `upas::Stdio`.
- Harvey: upas/fs/fs.c:157-250 (pipe; `-p` posts `/srv/upasfs.$user`, otherwise mounts MREPL on `/mail/fs`; loads /mail/box/$user/mbox). upas/nntpfs mounts /mnt/news.
- Impact: nedmail, imap4d and plumbing cannot use /mail/fs.
- Scope: userspace.
- Test: `upas/fs -f mbox` makes `/mail/fs/mbox/1/subject` readable.

### smtpd, send: ISSUE (low)
- r9: upas-tools/src/cli.rs:357-370 (smtpd self-listens on `0.0.0.0:25`). send.rs:194-195 (pipe delivery spawns `$R9_SHELL` or `sh`).
- Harvey: upas/smtp/smtpd.c is run by listen. Pipe delivery uses `/bin/rc`.
- Scope: userspace.

## OK (checked, no substantive defect)
- **ping and gping:** `/net/icmp` with the clone fd held (icmp.rs:176-200). Literal addresses only (root cause 4).
- **udpecho:** announce, then echo. Matches ip/udpecho.c:27-38.
- **hogports, wol:** std sockets over /net. wol's `set_broadcast` refusal is ignored, and the send rides the broadcast route.
- **linklocal:** prints the address, as ip/linklocal.c does.
- **dhcpclient:** std UDP DORA (dhcp.rs:331-366).
- **query, ipquery, mkdb, mkhash, mkhosts:** ndb file tools with no namespace role. mkhash writes a text index to stdout rather than `<file>.<attr>`, but r9's ndb parser never reads hash files.
- **dnsdebug:** an in-process resolver, as in Harvey.
- **telnet:** a client over std TCP (the resolver gap only).
- **at, drain, expect, pass:** stdio filters.
- **iscsisrv:** self-announcing, like Harvey's.
- **tcp9901:** this is echo.

## Checklist corrections
The USERLAND-HARVEY-REVIEW.md counterparts are wrong for:
- `ping`: ip/ping.c, not cifs/ping.c.
- `query`: ndb/query.c, not git/query.c.
- `save`: ip/httpd/save.c, not git/save.c.
- `pass`: dial/pass.c, not 4l/pass.c.
- `rip`: unimplemented, as above.
