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
* Upstream wire codecs: `simple-dns` for RFC 1035 packets, `httparse`
  for HTTP/1.x heads, `etherparse` for `snoopy`, and `rustls` with the
  pure-Rust `rustls-rustcrypto` provider for TLS 1.2/1.3.  `crypto/`
  still supplies HKDF-SHA256 and keyed BLAKE3 for the legacy `R9TL`
  tunnel and `ssh2`'s r9 algorithms.

## Honest boundaries

* `hget` is HTTP/1.1 only.  `tlsclient`/`tlssrv` speak real TLS 1.2/1.3
  by default (`-c cert -K key` on the server; `-r roots.pem`, `-t
  thumbprint` or `-i` on the client).  `-a`/`--r9-aead` selects the
  legacy `R9TL` tunnel for old peers.
* `ssh2` advertises OpenSSH's `curve25519-sha256`, `ssh-ed25519` and
  `chacha20-poly1305@openssh.com` first, with `r9-curve25519-blake3`,
  `r9-blake3` and `r9-chacha20-blake3` second.  Transport negotiation and
  the encrypted packet layer interop with OpenSSH; user authentication
  and the full connection protocol remain out of this wave.
* `websocket` keeps its small RFC 6455 framer.  `tungstenite 0.30` pulls
  `rand 0.10` with default features, hence `getrandom 0.4`'s `sys_rng`
  backend, which has no `libstd_r9` target; the framer needs no OS RNG.
* `httpfile` and `ftpfs` serve the filesystem over 9P; mounting it needs
  `mount(8)`/the kernel, which a host test cannot do.
* `dhcpclient`/`dhcpd` bind ports 68/67 when run live, which needs the
  privilege the platform requires; their wire codecs and DORA state
  machine are exercised on unprivileged host sockets.

## Dependency boundary

`Cargo.lock` is the full resolver record, so it still names optional
packages that the r9 target never selects: `ring` is
`rustls-webpki`'s optional provider, `libc` is `cpufeatures`'
target-only dependency, and `cc` is `blake3`'s build-dependency crate.
`cargo tree --target sys/src/libstd_r9/targets/x86_64-unknown-r9.json`
shows none of them in the actual graph, `blake3` is built with `pure`
(its build script runs no C compiler), and `llvm-nm -u` reports no
undefined symbols in either `nettools.elf`.

## Build and test

```sh
cargo test  --manifest-path sys/src/libstd_r9/examples/nettools/Cargo.toml
cargo clippy --manifest-path sys/src/libstd_r9/examples/nettools/Cargo.toml --all-targets
cargo xtask std --arch x86-64 --program nettools
```
