# Phase 12 Harvey Retirement Inventory (USER-06)

**Status:** inventory only. No manifest in `xtask/manifests/` was edited for
this record; `port/`, `x86_64/`, `aarch64/`, the kernel, and Phase 11's six
tools are untouched.

## Scope and method

* Read every `[[file]]` entry in every manifest under
  `xtask/manifests/amd64/` and `xtask/manifests/arm64/`.
* Kept the entries whose staged Harvey file is a Plan 9 `a.out` executable:
  magic `0x00008a97` (amd64) or `0x00008c47` (arm64). Non-binaries — rc
  scripts, `rcmain`, the timezone table, READMEs, plumber rules, fonts,
  sentinels, C/asm fixtures — are not binaries and are not in this list.
* Grouped by the Harvey source file; the **Staged as** column names every
  destination path that refers to it. The number is how many manifest files
  reference the source.
* `PORTED` means a Phase 12 (or already-landed Phase 9 `wc`) replacement is
  ready to swap in. `PHASE-11` is one of Phase 11's six tools.
  `BOOTSTRAP-KEEP` is a compiler/assembler/linker or APE member that is
  deliberately retained. `RETIRE` names the reason the C binary should go.

**Totals:** 240 unique Harvey `a.out` binaries
(154 amd64 + 86 arm64).

| Class | Count |
|---|---:|
| PORTED | 31 |
| PHASE-11 | 10 |
| BOOTSTRAP-KEEP | 3 |
| RETIRE | 196 |

## What Phase 12 makes ready

| Harvey binary | Replacement | Note |
|---|---|---|
| `ramfs` | `sys/src/libstd_r9/examples/ramfs` | `-i`, `-s [name]`/`-S`, `-m`, `-b`/`-a`/`-c`, `-D`; 21 host tests |
| `paqfs` | `sys/src/libstd_r9/examples/paqfs` | exact big-endian `paqfs` format, DeflateEnc via `miniz_oxide`, `-i`, `-s [name]`/`-S`, `-m`, `-p`, `-v`; 17 host tests |
| `cp`, `mv`, `rm`, `mkdir`, `grep`, `sed`, `sort`, `uniq`, `tail`, `tr`, `seq`, `sleep`, `date`, `ps` | `sys/src/libstd_r9/examples/coreutils` | one multi-call binary, `coreutils <tool>` or argv[0]; 81 host tests. `head`, `kill`, `ns` and `diff` are also in the crate and have no Harvey binary in these manifests to retire. |

The `coreutils` binary is one ELF; a manifest swap either stages it once and
invokes it as `coreutils <tool>`, or stages hard links/binds under each tool
name. `cargo xtask std --arch {aarch64,x86-64} --program coreutils` builds it.

## amd64 binaries

| Harvey source | Staged as | Class | Reason / replacement | Manifests |
|---|---|---|---:|---:|
| `amd64/bin/auth/aescbc` | `/amd64/bin/haescbc` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 2 |
| `amd64/bin/auth/as` | `/amd64/bin/has` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 3 |
| `amd64/bin/auth/asn12dsa` | `/amd64/bin/hasn12dsa` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/asn12rsa` | `/amd64/bin/hasn12rsa` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/authsrv` | `/amd64/bin/authsrv`<br>`/amd64/bin/hauthsrv`<br>`/boot/tcp9902` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 3 |
| `amd64/bin/auth/changeuser` | `/amd64/bin/hchangeuser` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 3 |
| `amd64/bin/auth/convkeys` | `/amd64/bin/hconvkeys` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/convkeys2` | `/amd64/bin/hconvkeys2` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/cron` | `/amd64/bin/hcron` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/debug` | `/amd64/bin/hdebug` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 3 |
| `amd64/bin/auth/dsa2pub` | `/amd64/bin/hdsa2pub` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/dsa2ssh` | `/amd64/bin/hdsa2ssh` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/dsagen` | `/amd64/bin/hdsagen` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/guard.srv` | `/amd64/bin/hguard.srv` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/keyfs` | `/amd64/bin/hkeyfs` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 3 |
| `amd64/bin/auth/login` | `/amd64/bin/hlogin` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/netkey` | `/amd64/bin/hnetkey` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/newns` | `/amd64/bin/hnewns` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/none` | `/amd64/bin/hnone` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/passwd` | `/amd64/bin/hpasswd` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/pemdecode` | `/amd64/bin/hpemdecode` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/pemencode` | `/amd64/bin/hpemencode` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/printnetkey` | `/amd64/bin/hprintnetkey` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/readnvram` | `/amd64/bin/hreadnvram` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/rsa2csr` | `/amd64/bin/hrsa2csr` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/rsa2pub` | `/amd64/bin/hrsa2pub` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/rsa2ssh` | `/amd64/bin/hrsa2ssh` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/rsa2x509` | `/amd64/bin/hrsa2x509` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/rsafill` | `/amd64/bin/hrsafill` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/rsagen` | `/amd64/bin/hrsagen` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/secstore` | `/amd64/bin/hsecstore` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 3 |
| `amd64/bin/auth/secstored` | `/amd64/bin/hsecstored` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 2 |
| `amd64/bin/auth/secuser` | `/amd64/bin/hsecuser` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 2 |
| `amd64/bin/auth/uniq` | `/amd64/bin/huniq` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/warning` | `/amd64/bin/hwarning` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/auth/wrkey` | `/amd64/bin/hwrkey` | RETIRE | Harvey auth daemon or tool; Phase 6 factotum and RBAC own this surface | 1 |
| `amd64/bin/awd` | `/amd64/bin/awd` | RETIRE | Window system; the rio/acme Phase 12 track owns the replacement | 1 |
| `amd64/bin/awk` | `/amd64/bin/awk`<br>`/amd64/bin/hawk` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `amd64/bin/basename` | `/amd64/bin/hbasename` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/bind` | `/amd64/bin/bind` | PHASE-11 | Phase 11 tool (rc/bind/mount/cat/echo/ls family) | 4 |
| `amd64/bin/cal` | `/amd64/bin/hcal` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/cat` | `/amd64/bin/cat`<br>`/amd64/bin/hcat` | PHASE-11 | Phase 11 tool (rc/bind/mount/cat/echo/ls family) | 11 |
| `amd64/bin/cmp` | `/amd64/bin/hcmp` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/comm` | `/amd64/bin/hcomm` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/cpu` | `/amd64/bin/cpu`<br>`/amd64/bin/hcpu` | RETIRE | Namespace/export service; no Phase 12 replacement | 2 |
| `amd64/bin/date` | `/amd64/bin/hdate` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 2 |
| `amd64/bin/dc` | `/amd64/bin/dc`<br>`/amd64/bin/hdc` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 4 |
| `amd64/bin/dd` | `/amd64/bin/dd` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/dial/at` | `/amd64/bin/hat` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/dial/drain` | `/amd64/bin/hdrain` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/dial/expect` | `/amd64/bin/hexpect` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/dial/pass` | `/amd64/bin/hpass` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/du` | `/amd64/bin/hdu` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/echo` | `/amd64/bin/echo`<br>`/amd64/bin/hecho`<br>`/boot/tcp9901` | PHASE-11 | Phase 11 tool (rc/bind/mount/cat/echo/ls family) | 11 |
| `amd64/bin/exportfs` | `/amd64/bin/hexportfs` | RETIRE | Namespace/export service; no Phase 12 replacement | 3 |
| `amd64/bin/fmt` | `/amd64/bin/hfmt` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/ftpfs` | `/amd64/bin/hftpfs` | RETIRE | Harvey service or debugger not in Phase 12 scope | 1 |
| `amd64/bin/grep` | `/amd64/bin/grep`<br>`/amd64/bin/hgrep` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `amd64/bin/import` | `/amd64/bin/himport` | RETIRE | Namespace/export service; no Phase 12 replacement | 1 |
| `amd64/bin/ip/6in4` | `/amd64/bin/h6in4` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/dhcpclient` | `/amd64/bin/hdhcpclient` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/dhcpd` | `/amd64/bin/hdhcpd` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/ftpd` | `/amd64/bin/hftpd` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/hogports` | `/amd64/bin/hhogports` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/httpd/httpd` | `/amd64/bin/hhttpd` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/httpd/imagemap` | `/amd64/bin/himagemap` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/httpd/man2html` | `/amd64/bin/hman2html` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/httpd/netlib_find` | `/amd64/bin/hnetlib_find` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/httpd/netlib_history` | `/amd64/bin/hnetlib_history` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/httpd/save` | `/amd64/bin/hsave` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/httpd/webls` | `/amd64/bin/hwebls` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/httpd/websocket` | `/amd64/bin/hwebsocket` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/httpd/wikipost` | `/amd64/bin/hwikipost` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/httpfile` | `/amd64/bin/hhttpfile` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/imap4d` | `/amd64/bin/himap4d` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/ipconfig` | `/amd64/bin/hipconfig`<br>`/amd64/bin/ip/ipconfig` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 6 |
| `amd64/bin/ip/iscsisrv` | `/amd64/bin/hiscsisrv` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/linklocal` | `/amd64/bin/hlinklocal` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/ping` | `/amd64/bin/ip/ping` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 2 |
| `amd64/bin/ip/ppp` | `/amd64/bin/hppp` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/pppoe` | `/amd64/bin/hpppoe` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/pptp` | `/amd64/bin/hpptp` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/pptpd` | `/amd64/bin/hpptpd` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/rarpd` | `/amd64/bin/hrarpd` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/rexexec` | `/amd64/bin/hrexexec` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/rip` | `/amd64/bin/hrip` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/rlogind` | `/amd64/bin/hrlogind` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/telnet` | `/amd64/bin/htelnet` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/telnetd` | `/amd64/bin/htelnetd` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/tftpd` | `/amd64/bin/htftpd` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/traceroute` | `/amd64/bin/htraceroute` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/ip/udpecho` | `/amd64/bin/ip/udpecho` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 2 |
| `amd64/bin/ip/wol` | `/amd64/bin/hwol` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 1 |
| `amd64/bin/join` | `/amd64/bin/hjoin` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/listen` | `/amd64/bin/aux/listen`<br>`/amd64/bin/hlisten` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 2 |
| `amd64/bin/listen1` | `/amd64/bin/hlisten1` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `amd64/bin/ls` | `/amd64/bin/hls`<br>`/amd64/bin/ls` | PHASE-11 | Phase 11 tool (rc/bind/mount/cat/echo/ls family) | 11 |
| `amd64/bin/md5sum` | `/amd64/bin/hmd5sum` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/mntgen` | `/amd64/bin/hmntgen` | RETIRE | Namespace/export service; no Phase 12 replacement | 3 |
| `amd64/bin/ndb/cs` | `/amd64/bin/hcs` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `amd64/bin/ndb/csquery` | `/amd64/bin/hcsquery` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `amd64/bin/ndb/dns` | `/amd64/bin/hdns` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `amd64/bin/ndb/dnsdebug` | `/amd64/bin/hdnsdebug` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `amd64/bin/ndb/dnsquery` | `/amd64/bin/hdnsquery` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `amd64/bin/ndb/dnstcp` | `/amd64/bin/hdnstcp` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `amd64/bin/ndb/inform` | `/amd64/bin/hinform` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `amd64/bin/ndb/ipquery` | `/amd64/bin/hipquery` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `amd64/bin/ndb/mkdb` | `/amd64/bin/hmkdb` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `amd64/bin/ndb/mkhash` | `/amd64/bin/hmkhash` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `amd64/bin/ndb/mkhosts` | `/amd64/bin/hmkhosts` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `amd64/bin/ndb/query` | `/amd64/bin/hquery` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `amd64/bin/nm` | `/amd64/bin/hnm` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/paqfs` | `/boot/paqfs` | PORTED | Phase 12 `paqfs` is ready (`sys/src/libstd_r9/examples/paqfs`) | 11 |
| `amd64/bin/plumb` | `/amd64/bin/plumb` | RETIRE | Harvey service or debugger not in Phase 12 scope | 1 |
| `amd64/bin/plumber` | `/amd64/bin/plumber` | RETIRE | Harvey service or debugger not in Phase 12 scope | 1 |
| `amd64/bin/pr` | `/amd64/bin/hpr` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/ps` | `/amd64/bin/hps`<br>`/amd64/bin/ps` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 11 |
| `amd64/bin/ramfs` | `/amd64/bin/hramfs`<br>`/amd64/bin/ramfs` | PORTED | Phase 12 `ramfs` is ready (`sys/src/libstd_r9/examples/ramfs`) | 5 |
| `amd64/bin/rc` | `/amd64/bin/hrc`<br>`/amd64/bin/rc` | PHASE-11 | Phase 11 tool (rc/bind/mount/cat/echo/ls family) | 11 |
| `amd64/bin/read` | `/amd64/bin/hread` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/rio` | `/amd64/bin/rio` | RETIRE | Window system; the rio/acme Phase 12 track owns the replacement | 1 |
| `amd64/bin/sed` | `/amd64/bin/hsed`<br>`/amd64/bin/sed` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 4 |
| `amd64/bin/seq` | `/amd64/bin/hseq` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 4 |
| `amd64/bin/sha1sum` | `/amd64/bin/hsha1sum`<br>`/amd64/bin/sha1sum` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 5 |
| `amd64/bin/sleep` | `/amd64/bin/hsleep` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 4 |
| `amd64/bin/snoopy` | `/amd64/bin/hsnoopy` | RETIRE | Harvey service or debugger not in Phase 12 scope | 1 |
| `amd64/bin/sort` | `/amd64/bin/hsort` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 4 |
| `amd64/bin/srv` | `/amd64/bin/hsrv` | RETIRE | Namespace/export service; no Phase 12 replacement | 3 |
| `amd64/bin/strings` | `/amd64/bin/hstrings` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/sum` | `/amd64/bin/hsum` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/syscall` | `/amd64/bin/syscall` | RETIRE | Harvey service or debugger not in Phase 12 scope | 1 |
| `amd64/bin/tail` | `/amd64/bin/htail` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 2 |
| `amd64/bin/test` | `/amd64/bin/htest`<br>`/amd64/bin/test` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 6 |
| `amd64/bin/time` | `/amd64/bin/htime` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/tr` | `/amd64/bin/htr` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 2 |
| `amd64/bin/uniq` | `/amd64/bin/huniq` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 1 |
| `amd64/bin/units` | `/amd64/bin/hunits` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/bin/wc` | `/amd64/bin/hwc`<br>`/amd64/bin/wc` | PORTED | Phase 9 `wc` is already a rust stand-in in chain/bootfs; the other manifests still name Harvey wc | 4 |
| `amd64/bin/xd` | `/amd64/bin/hxd` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 2 |
| `amd64/init` | `/amd64/init` | RETIRE | Boot init; Phase 12 does not replace the boot chain | 11 |
| `build/x86_64/out/authprobe` | `/amd64/bin/hauthprobe` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/x86_64/out/boot` | `/boot/boot` | RETIRE | Boot loader; Phase 12 does not replace the boot chain | 11 |
| `build/x86_64/out/mkdir` | `/amd64/bin/hmkdir` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 1 |
| `build/x86_64/out/netblast` | `/amd64/bin/netblast` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/x86_64/out/svctcpecho` | `/amd64/bin/hsvctcpecho` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 2 |
| `build/x86_64/out/tcpblast` | `/amd64/bin/tcpblast` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/x86_64/out/tcpecho` | `/amd64/bin/tcpecho` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/x86_64/smoke-out/churncats` | `/amd64/bin/churncats` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/x86_64/smoke-out/churnmark` | `/amd64/churnmark` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/x86_64/smoke-out/churnsem` | `/amd64/churnsem` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/x86_64/smoke-out/fpprobe` | `/amd64/bin/fpprobe` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/x86_64/smoke-out/init` | `/amd64/init` | RETIRE | Boot init; Phase 12 does not replace the boot chain | 1 |
| `build/x86_64/smoke-out/randread` | `/amd64/init` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/x86_64/smoke-out/smokesleep` | `/amd64/smokesleep` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |

## arm64 binaries

| Harvey source | Staged as | Class | Reason / replacement | Manifests |
|---|---|---|---:|---:|
| `arm64/bin/7a` | `/arm64/bin/h7a` | BOOTSTRAP-KEEP | Harvey arm64 assembler/linker (7a/7c/7l); the bootstrap toolchain stays | 3 |
| `arm64/bin/7c` | `/arm64/bin/h7c` | BOOTSTRAP-KEEP | Harvey arm64 assembler/linker (7a/7c/7l); the bootstrap toolchain stays | 3 |
| `arm64/bin/7l` | `/arm64/bin/h7l` | BOOTSTRAP-KEEP | Harvey arm64 assembler/linker (7a/7c/7l); the bootstrap toolchain stays | 3 |
| `arm64/bin/aan` | `/arm64/bin/aan` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `arm64/bin/awk` | `/arm64/bin/hawk` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/basename` | `/arm64/bin/hbasename` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/bc` | `/arm64/bin/hbc` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/bind` | `/arm64/bin/bind` | PHASE-11 | Phase 11 tool (rc/bind/mount/cat/echo/ls family) | 3 |
| `arm64/bin/cal` | `/arm64/bin/hcal` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/cat` | `/arm64/bin/cat`<br>`/arm64/bin/hcat` | PHASE-11 | Phase 11 tool (rc/bind/mount/cat/echo/ls family) | 3 |
| `arm64/bin/chmod` | `/arm64/bin/hchmod` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/cmp` | `/arm64/bin/hcmp` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/comm` | `/arm64/bin/hcomm` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/cp` | `/arm64/bin/cp`<br>`/arm64/bin/hcp` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `arm64/bin/cpp` | `/arm64/bin/hcpp` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/date` | `/arm64/bin/date`<br>`/arm64/bin/hdate` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `arm64/bin/dc` | `/arm64/bin/hdc` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/dd` | `/arm64/bin/dd`<br>`/arm64/bin/hdd` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/du` | `/arm64/bin/hdu` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/echo` | `/arm64/bin/echo`<br>`/arm64/bin/hecho` | PHASE-11 | Phase 11 tool (rc/bind/mount/cat/echo/ls family) | 3 |
| `arm64/bin/ed` | `/arm64/bin/hed` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/fmt` | `/arm64/bin/hfmt` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/grep` | `/arm64/bin/grep`<br>`/arm64/bin/hgrep` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `arm64/bin/ip/ipconfig` | `/arm64/bin/hipconfig`<br>`/arm64/bin/ip/ipconfig` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `arm64/bin/ip/ping` | `/arm64/bin/ip/ping` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `arm64/bin/ip/udpecho` | `/arm64/bin/ip/udpecho` | RETIRE | Network service or tool; mesh/service work is outside Phase 12, no port yet | 3 |
| `arm64/bin/join` | `/arm64/bin/hjoin` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/lex` | `/arm64/bin/hlex` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/look` | `/arm64/bin/hlook` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/ls` | `/arm64/bin/hls`<br>`/arm64/bin/ls` | PHASE-11 | Phase 11 tool (rc/bind/mount/cat/echo/ls family) | 3 |
| `arm64/bin/md5sum` | `/arm64/bin/hmd5sum` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/mk` | `/arm64/bin/hmk` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/mkdir` | `/arm64/bin/hmkdir`<br>`/arm64/bin/mkdir` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `arm64/bin/mv` | `/arm64/bin/hmv`<br>`/arm64/bin/mv` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `arm64/bin/nm` | `/arm64/bin/hnm` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/paqfs` | `/boot/paqfs` | PORTED | Phase 12 `paqfs` is ready (`sys/src/libstd_r9/examples/paqfs`) | 3 |
| `arm64/bin/pr` | `/arm64/bin/hpr` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/ps` | `/arm64/bin/hps`<br>`/arm64/bin/ps` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `arm64/bin/ramfs` | `/arm64/bin/ramfs` | PORTED | Phase 12 `ramfs` is ready (`sys/src/libstd_r9/examples/ramfs`) | 3 |
| `arm64/bin/rc` | `/arm64/bin/hrc`<br>`/arm64/bin/rc` | PHASE-11 | Phase 11 tool (rc/bind/mount/cat/echo/ls family) | 3 |
| `arm64/bin/read` | `/arm64/bin/hread` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/rm` | `/arm64/bin/hrm`<br>`/arm64/bin/rm` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `arm64/bin/sed` | `/arm64/bin/hsed`<br>`/arm64/bin/sed` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `arm64/bin/seq` | `/arm64/bin/hseq` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `arm64/bin/sha1sum` | `/arm64/bin/hsha1sum` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/sleep` | `/arm64/bin/hsleep` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `arm64/bin/sort` | `/arm64/bin/hsort` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `arm64/bin/split` | `/arm64/bin/hsplit` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/strings` | `/arm64/bin/hstrings` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/sum` | `/arm64/bin/hsum` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/tail` | `/arm64/bin/htail` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `arm64/bin/tar` | `/arm64/bin/htar` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/tee` | `/arm64/bin/htee` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/test` | `/arm64/bin/htest`<br>`/arm64/bin/test` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/time` | `/arm64/bin/htime` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/touch` | `/arm64/bin/htouch` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/tr` | `/arm64/bin/htr` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `arm64/bin/uniq` | `/arm64/bin/huniq` | PORTED | Phase 12 `coreutils` has this tool, with host tests | 3 |
| `arm64/bin/units` | `/arm64/bin/hunits` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/wc` | `/arm64/bin/hwc`<br>`/arm64/bin/wc` | PORTED | Phase 9 `wc` is already a rust stand-in in chain/bootfs; the other manifests still name Harvey wc | 3 |
| `arm64/bin/xd` | `/arm64/bin/hxd` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/bin/yacc` | `/arm64/bin/hyacc` | RETIRE | No pure-Rust replacement yet; outside the Phase 12 tool list | 3 |
| `arm64/init` | `/arm64/init` | RETIRE | Boot init; Phase 12 does not replace the boot chain | 3 |
| `build/aarch64/out/boot` | `/boot/boot` | RETIRE | Boot loader; Phase 12 does not replace the boot chain | 3 |
| `build/aarch64/out/brkprobe` | `/arm64/bin/brkprobe` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 3 |
| `build/aarch64/out/cexecprobe` | `/arm64/bin/cexecprobe` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 3 |
| `build/aarch64/out/cpuprobe` | `/arm64/bin/cpuprobe` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 3 |
| `build/aarch64/out/forkstress` | `/arm64/bin/forkstress` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 3 |
| `build/aarch64/out/fpprobe` | `/arm64/bin/fpprobe` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 3 |
| `build/aarch64/out/hdisktest` | `/arm64/bin/hdisktest` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 3 |
| `build/aarch64/out/htdraw` | `/arm64/bin/htdraw` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 3 |
| `build/aarch64/out/netblast` | `/arm64/bin/netblast` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 3 |
| `build/aarch64/out/rcloseprobe` | `/arm64/bin/rcloseprobe` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 3 |
| `build/aarch64/out/rfdprobe` | `/arm64/bin/rfdprobe` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 3 |
| `build/aarch64/out/sslprobe` | `/arm64/bin/sslprobe` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 3 |
| `build/aarch64/out/stacksmoke` | `/arm64/bin/stacksmoke` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 3 |
| `build/aarch64/out/tcpblast` | `/arm64/bin/tcpblast` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 3 |
| `build/aarch64/out/tcpecho` | `/arm64/bin/tcpecho` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 3 |
| `build/aarch64/smoke-out/churnmark` | `/churnmark` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/aarch64/smoke-out/churnsem` | `/churnsem` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/aarch64/smoke-out/hello` | `/hello` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/aarch64/smoke-out/init` | `/init` | RETIRE | Boot init; Phase 12 does not replace the boot chain | 1 |
| `build/aarch64/smoke-out/smokefork` | `/smokefork` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/aarch64/smoke-out/smokenote` | `/smokenote` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/aarch64/smoke-out/smokesleep` | `/smokesleep` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |
| `build/aarch64/smoke-out/stacksmoke` | `/stacksmoke` | RETIRE | Harvey test/probe binary; the r9 suites and gates supersede it | 1 |

## Notes on the four classes

* **PORTED.** `ramfs` and `paqfs` are complete Phase 12 crates. The fourteen
  coreutils above are complete; `wc` was already replaced by Phase 9 and is
  listed as PORTED because its replacement is ready. The Harvey-built
  `mkdir` probe under `build/x86_64/out/` is covered by the same tool.
* **PHASE-11.** `rc`, `bind`, `cat`, `echo` and `ls` are referenced here;
  `mount` is Phase 11's sixth tool but no manifest in these two trees stages
  a Harvey `mount`. Their `h*` aliases are the same source file and are
  listed together.
* **BOOTSTRAP-KEEP.** The only bootstrap members in these manifests are the
  arm64 `7a`/`7c`/`7l` assemblers and linker, staged as `h7a`/`h7c`/`h7l`.
  There are no `6c`/`6a`/`6l` or APE binaries in `xtask/manifests/{amd64,
  arm64}/`; if a future manifest adds them, they are the same class.
* **RETIRE.** 196 binaries. The large groups are the Harvey auth suite
  (Phase 6 factotum/RBAC owns it), the network and ndb services (mesh /
  service work, no Phase 12 port), the Harvey test probes built under
  `build/*/out` (the r9 suites and gates supersede them), the boot chain
  (`boot`, `init`), and the remaining userland tools outside the Phase 12
  list (`awk`, `basename`, `bc`, `cal`, `chmod`, `cmp`, `comm`, `cpp`, `dc`,
  `dd`, `du`, `ed`, `fmt`, `join`, `lex`, `look`, `md5sum`, `mk`, `nm`,
  `pr`, `read`, `sha1sum`, `split`, `strings`, `sum`, `tar`, `tee`, `test`,
  `time`, `touch`, `units`, `xd`, `yacc`).
