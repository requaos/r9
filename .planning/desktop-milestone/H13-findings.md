# H13 findings: arm64 net-smoke `dhcp recv: timeout`

Investigated without QEMU at cc90b599. Log: scratchpad `qp/net-smoke.log`, lines 21633-21650.

## Verdict

Class (1) userland ipconfig bug, made visible by (4). The kernel is not at fault and no port/src change is proposed.

- (4): Harvey's C ipconfig was replaced by the Rust nettools ipconfig on 2026-12-12 (d758c404 "swap(wave1): nettools ipconfig", then c547f54c). On the same day aaf10e1c added the `meshscale` stage to the gate before the netip legs. It timed out at 680a6162 and d4e0c66a, so the DHCP leg never ran with the Rust ipconfig on arm64 until meshscale started passing. The last evidence of `stage ok — dhcp-ok` is from the Harvey-ipconfig era: `.planning/milestones/v3.0-phases/04-.../owner-stop-2/return/round2/gate-full.log:1833` (x64, 2026-11-25). That run used the same port/src devip DHCP path.
- (1): the Rust DHCP client in `sys/src/libstd_r9/examples/nettools/src/ip/{config,dhcp}.rs` differs from Harvey `sys/src/cmd/ip/ipconfig/main.c` in three places. Each one alone stops the exchange.
- The same binary, and so the same bug, explains the x64 `dhcp recv timeout` in H11.

Confidence: high that DISCOVER never reached the wire and that no reply could have been delivered. The code paths below are deterministic. Confidence that the fix gets a lease from slirp: medium-high, pending one QEMU run.

## Evidence (pre-fix code at cc90b599)

1. **No `add :: ::` preconfig, so the DISCOVER is dropped in the kernel.**
   - Harvey `main.c:925-926` does `fprint(conf.cfd, "add %I %I", IPnoaddr, IPnoaddr)` before `openlisten`, and `:962-963` removes it after.
   - The Rust path (old `config.rs:169-196`) bound the medium and then ran DORA with no address at all.
   - In devip, `udp_write_data` (`port/src/devip/proto.rs:1585-1601`) chooses the source address. With no ifc address, `find_local_ip` returns none. An unspecified source is allowed only when `selftab_acceptall()` is true, and only `add` of IPnoaddr or 0.0.0.0 sets that flag (`port/src/devip.rs:179-189`, via `ipifc.rs:1048-1084` add_self_link). Otherwise `local_address` is None.
   - smoltcp 0.14 `socket/udp.rs:543-556` then logs "cannot find suitable source address, dropping." and returns Ok. The write succeeds and nothing is transmitted.
2. **The reply conversation was freed as soon as it was announced.**
   - The old `NetDhcpTransport::new` (`dhcp.rs:387-389`) used the default `NetFs::announce`. That reads `udp/clone` and closes it, then writes `announce *!68` on a newly opened `N/ctl`.
   - `conv_close` (`port/src/devip/conv.rs:581-605`) resets the conv when `inuse` reaches 0. Opening `N/ctl` on an inuse==0 conv does not raise the count (`conv.rs:565-573`), so the announce's own close tears the conv down.
   - The reader thread's per-read open of `N/data` then hits an idle, unannounced conv. This is H1-B's finding, confirmed here.
3. **No `headers` mode, and requests went out on a second conv.**
   - Harvey `openlisten` (`main.c:1381-1408`) announces `udp!*!68`, writes `headers`, and both sends and receives on that one data fd. `dhcpsend` (`main.c:1110`) puts raddr=IPv4bcast and rport 67 in the 52-byte Udphdr.
   - In r9's udp, datagrams that reach an announced conv without headers are spawned into Fsnewcall incall convs (`proto.rs:1667-1690`, "Headers-mode convs are skipped"). A direct read of the announcer's `data` never sees them, even if the conv had survived.
   - The old code sent from a separate conv connected to `255.255.255.255!67`, from an ephemeral port.
4. Secondary defects (not the timeout):
   - The DHCP branch fell through to the generic `apply()` tail. That would clone ipifc again and re-write `bind ether`.
   - The post-lease `add` went to a second, freshly cloned ipifc conv. It only worked because IFC state is keyed by conv id and devip's `first_free` reissues closed slots (H1-B kernel note, conv.rs:424).
   - `-x` was ignored.
   - There was one DISCOVER with no resend. Harvey resends every 4 s within 10 s (`main.c:950-958`, dhcptimer).

The receive side is fine once 1-3 are fixed:
- smoltcp accepts IPv4 to 255.255.255.255 on an unaddressed ifc (`iface/interface/ipv4.rs:66-68, 185-187`).
- The headers-mode read synthesizes the 52-byte prefix (`proto.rs:1469-1499`).
- `remove :: ::` matches the absorbed lifc (`ipifc.rs:563-577`, where `::` parses as a mask through parse_v6).

## The `devmnt: server error: file does not exist` noise

This is not causal. The same noise comes before the static ipconfig, which succeeds (log 21562-21575).

The Rust rc's `exec_search` (`sys/src/libstd_r9/examples/rc/src/interp.rs:1572-1600`) tries each `$path` element, `(. /bin)`. For a bare name like `cat` or `ip/ipconfig` it first execs `./name` in the cwd. The cwd is the paqfs root, which is mounted through devmnt. That walk gets an Rerror, which `devmnt.rs:994/1020` prints, and then `/bin/name` succeeds.

Medium confidence. The occasional silent exec is probably serial interleaving across the fork. A cheap check on the next boot is `echo $path; pwd` at the prompt. If it is fixed at all, it belongs in rc or devmnt logging verbosity, not in networking.

## Fix (committed, userland only)

`fix(ipconfig): DHCP preconfigures the ifc and uses one headers-mode conv (H13)`:
- `netio.rs`: a new `NetFs::open_conv`. `RealNet` holds the clone fd, as `connect` already did. `announce` uses it, so an announced conv survives.
- `dhcp.rs`:
  - `NetDhcpTransport` is Harvey's openlisten: one `udp *!68` conv, `headers`, a 52-byte prefix to 255.255.255.255!67 on send, and the prefix stripped on read.
  - `dora` resends each step up to `DHCP_TRIES` (3) times at `DHCP_WAIT_MS` (3 s) each, and skips malformed packets.
- `config.rs`: `dhcp_configure` runs on ONE held ipifc conv: `bind` → `add :: ::` → DORA → `remove :: ::` (also on failure) → `add <lease> <mask>`, iproute default, ndb. The DHCP branch now returns instead of falling into `apply()`, and it honours `-x`.
- Host tests:
  - `dhcp_preconfigures_one_ifc_conv_around_the_dora`: the exact ctl, iproute and ndb write sequence against a LeaseTable server.
  - `a_failed_dora_still_removes_the_preconfig`
  - `a_lost_discover_is_resent`
  - `dora_gives_up_after_the_tries`
  - `the_headers_prefix_names_the_broadcast_server`
- `cargo test` in nettools: all pass (127 unit + integration). `cargo xtask std --program nettools` builds for x86_64 and aarch64.

Still open from H1-B/H20.7 and out of scope here: dhcpwatch renewal, the cs/dns `refresh`, and the kernel `first_free` inuse hook (needs owner approval).

## QEMU confirmation (one run)

`nix run .#boot-r9-net-smoke` at the fix commit. It should pass `dhcp-ok`, `dhcp-l2`, `dhcp-done` and `dhcp-prompt`, with `ipconfig: dhcp lease 10.0.2.15/86400` in the capture, and then continue into the `unbind-eth2` and loopback legs.

If it still times out, the next suspect is the egress of the src-0.0.0.0 broadcast. Run `cat /net/log` with `echo set ip udp > /net/log` before the leg, or a pcap on the slirp netdev, to see whether the DISCOVER leaves the guest.

Then `nix run .#boot-r9-net-smoke-x64` for H11's DHCP signature.
