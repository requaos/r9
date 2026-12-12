# nettools

Plan 9's networking, IP, NDB, dial and web userland as one multi-call
binary, in safe Rust (`#![forbid(unsafe_code)]`) over `/net` and
`std::net`.  Run as `hget …` it is `hget`; run as `nettools hget …` it is
the same; `nettools -l` lists every name.

## Families

* **`ip/`** — `ipconfig`, `dhcpclient`, `dhcpd`, `dhcpleases`,
  `linklocal`, `ping`, `gping`, `traceroute`, `udpecho`, `hogports`,
  `wol`, `snoopy`, `netstat`, `rarpd`, `6in4`, `ppp`, `pppoe`, `pptp`,
  `pptpd`.
* **`ndb/`** — `query`, `ipquery`, `mkdb`, `mkhash`, `mkhosts`,
  `inform`, `csquery`, `dnsquery`, `dnsdebug`, `cs`, `dns`, `dnstcp`.
  The `ndb(6)` parser follows `database=`/`file=` chains, `ndbipinfo`'s
  network inheritance, and implements RFC 1035 with name compression.
* **`remote/`** — `listen`, `listen1`, `aan`, `import`, `rx`,
  `rexexec`, `telnet`, `telnetd`, `rlogind`, `con`, `hayes`, `xms`,
  `xmr`, `at`, `drain`, `expect`, `pass`, `tlsclient`, `tlssrv`,
  `ssh2`.
* **`web/`** — `hget`, `httpfile`, `webfs`, `webfsget`, `webcookies`,
  `httpd`, `imagemap`, `man2html`, `webls`, `websocket`, `save`,
  `wikipost`, `netlib_find`, `netlib_history`, `ftpd`, `ftpfs`,
  `tftpd`, `iscsisrv`.

## Structure

Everything that touches the kernel is behind a trait:

* `netio::NetFs` is `/net`: `RealNet` mounts a root and `MockNet` is an
  in-memory tree whose `clone` files number conversations, so control
  strings, DHCP exchanges and packet decoders are host-tested without
  root or external network.
* `r9-9p` carries `ndb/cs`, `ndb/dns`, `httpfile`, `webfs` and `ftpfs`
  over standard input/output or a TCP connection (`-a addr`).
* `crypto/` supplies HKDF-SHA256, ChaCha20 and keyed BLAKE3 for the
  `tlsclient`/`tlssrv` tunnel and `ssh2`'s transport.

## Honest boundaries

* `hget` is HTTP/1.1 only.  HTTPS is a different transport; `tlsclient`
  carries its own r9 AEAD tunnel instead of pretending to speak TLS.
* `ssh2` advertises `r9-chacha20-blake3` and `r9-blake3` in KEXINIT.  The
  state machine and framing are SSH-2's, but the algorithm names are this
  repository's; an OpenSSH-only peer is refused at negotiation.
* `httpfile` and `ftpfs` serve the filesystem over 9P; mounting it needs
  `mount(8)`/the kernel, which a host test cannot do.
* `dhcpclient`/`dhcpd` bind ports 68/67 when run live, which needs the
  privilege the platform requires; their wire codecs and DORA state
  machine are exercised on unprivileged host sockets.

## Build and test

```sh
cargo test  --manifest-path sys/src/libstd_r9/examples/nettools/Cargo.toml
cargo clippy --manifest-path sys/src/libstd_r9/examples/nettools/Cargo.toml --all-targets
cargo xtask std --arch x86-64 --program nettools
```
