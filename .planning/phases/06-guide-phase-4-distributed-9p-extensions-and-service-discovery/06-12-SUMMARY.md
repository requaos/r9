# Plan 06-12 — multicast RX, link/roaming hygiene, `meshscale=` and `MeshBeaconV1` RPC

**Status (2026-12-12).**  Complete.  `DIST-09`'s kernel/auth prerequisites
are live: multicast group receive without promiscuous mode, virtio-net
config-change link state + `linkgen`, the idle-guest `devip` poller,
address-removal TCP/ARP hygiene, `fe80::/64` EUI-64 and RA6/SLAAC
acceptance, the normalized `meshscale=` boot token, and factotum's
`mesh_beacon_sign` / `mesh_beacon_verify` RPCs.

## Landed

### Multicast receive (`DIST-09` prereq)

- `netif::INGRESS` carries a fixed-capacity multicast MAC table
  (`MAX_MULTI = 16`), updated by `add_multicast`/`remove_multicast`.
  `rx_ingress` drops a non-broadcast group frame only when no
  conversation is promiscuous **and** the group MAC is unsubscribed.
- `devether ctl addmulti <12-hex-mac>` / `remmulti` drive that table.
- `devip`'s UDP `addmulti` records the `(group, ifc)` membership, joins
  the smoltcp interface group (`join_multicast_group`), and registers the
  derived Ethernet MAC (`01:00:5e:…` / `33:33:…`) with netif;
  `remmulti` leaves the group and drops the MAC.
- `netif::multicast_mac` is the one v4/v6 derivation (unit-pinned).

### Link change and roaming hygiene

- `netif::LINK_UP` / `LINK_GEN` are atomics; `#l0/ifstats` begins with
  `link: <0|1>` and `linkgen: <n>` before the vq lines.
- Both virtio-net IRQ handlers read `VIRTIO_NET_S_LINK_UP` on every
  `VIRTIO_ISR_CONFIG` and call `port::devether::on_link_change` after the
  device guard drops (the IRQ path allocates and locks nothing).
- `devip` spawns one `devip-poll` kproc on ether bind.  `note_rx_pending`,
  `tick_check` and `link_changed` wake it; it drains the stack/link debt
  and drives the interface from kernel context, so an idle guest answers
  ARP/NDP/ICMP/RA.  `ipifc unbind` parks it.
- A link change flushes the devip ARP/neighbor view and smoltcp's
  neighbor cache (`update_ip_addrs(|_| {})`).
- `ipifc remove` hangs up every TCP conversation bound to the removed
  local address (`devip: local address removed`) and wakes its waiters;
  surviving addresses and the loopback core are untouched.
- `StackCore::new_ether` installs `fe80::/64` from the MAC (EUI-64,
  U/L bit flipped) and enables `Config.slaac` with the
  `proto-ipv6-slaac` feature; static v6 test behavior is preserved by the
  scripted core.

### `meshscale=` (D-13)

`port::devenv::meshscale` parses the optional boot value, defaults to
`1`, and clamps to `1..=1000`.  Both arches drop the raw bootconf pair
and seed exactly one normalized `meshscale` key in the root env group;
`/lib/namespace` binds `#e` at `/env` as before.

### `MeshBeaconV1` RPC

`factotum` gains `proto=mesh_beacon_sign` and `proto=mesh_beacon_verify`
(`#![forbid(unsafe_code)]`):

- sign: `write <144-byte TBS>` → `read -> done <64-byte Ed25519 sig>`
  under `"r9 mesh beacon sig"`, using the `mesh_id` `!sign` seed (or
  `!priv` fallback);
- verify: `write <208-byte frame>` → `read -> done ok|revoked|bad`.
  It checks the magic/version, the local `domain_hash`, the loaded
  `mesh_crl` serial (inline or `revoked.roar`), an optional `mesh_ca`
  certificate chain, and the signature with the `mesh_peer` `sign`/`pub`
  key.

## Tests

- `devether_tests`: multicast subscription delivery; link generation.
- `devip_tests`: UDP `addmulti` group join/MAC; link-local derivation;
  `ipifc remove` TCP hangup; link-change ARP flush.
- `devenv`: `meshscale` default/clamp.
- `factotum`: sign → verify → CRL revoke round trip.
- `smoke-r9-net.expect`: `#e/meshscale` is `1`, and `/net/ether0/ifstats`
  carries `link: 1` / `linkgen: N` after the static bind.
- `06-12-RED.log` records the pre-fix behavior.

## Verification

| Check | Result |
|---|---|
| `cargo xtask check` / `clippy` | rc=0 |
| `cargo xtask test` | 2,533 passed, 0 failed (fresh worktree) |
| `cargo xtask test-9p` | 32 legs / 422 tests |
| `cargo xtask test-user` | 19 passed |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| `boot-r9-net-smoke` (TCG) twice | **PASS** |

The two net-smoke runs include the meshscale/link stages and retain their
captures under `target/gates/smoke-r9-net/`.

## Next

`06-13` starts only after its two pre-start gates: authenticated UDP
`MeshRouteHeader` endpoint roaming and the fd-based
`/dev/mnt/ctl rebind <node_id> <new_fd>` surface.  Owner Stop 3 remains
the Wave 3 pause.
