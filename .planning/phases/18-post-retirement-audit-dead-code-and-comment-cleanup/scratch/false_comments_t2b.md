# Wave 2 Tier 2B (`port` Net / Mesh / 9P) — Glaringly False Comments for Wave 4

Recorded per Stage 2 instructions (no broad comment cleanup done in Stage 2):

1. `port/src/devether.rs:68` and `port/src/devether.rs:734`
   - Claims `addmulti` and `remmulti` are "loud-unimplemented" (`"devether: multicast not implemented this era"`).
   - Reality: `port/src/devether.rs:759-768` implements both `addmulti` and `remmulti` via `netif::add_multicast` / `netif::remove_multicast`.

2. `port/src/netif.rs:16-18` and `port/src/netif.rs:835`
   - Claims: "No multicast table ... `addmulti`/`remmulti` are loud-unimplemented in devether, so `activemulti` is always false".
   - Reality: `Netif` has `multi: [[u8; 6]; MAX_MULTI]`, `nmulti: usize`, `add_multicast`, `remove_multicast`, and `rx_ingress` actively filters multicast destinations against `multi[..nmulti]`.

3. `port/src/devip/stack.rs:649` and `port/src/devip/ipifc.rs:812-814`
   - Claims `slaac=false` / "smoltcp's auto `slaac` is OFF" on the ether core.
   - Reality: `port/src/devip/stack.rs:661` sets `cfg.slaac = true` when constructing the ether `smoltcp::iface::Interface`.

4. `port/src/devip/conv.rs:70`, `port/src/devip/conv.rs:500`, and `port/src/devip/conv.rs:793`
   - Refers to `16 per proto` / `16-slot table` / `the table's 16 slots`.
   - Reality: `NCONV` at `port/src/devip/conv.rs:74` is `64`.

5. `port/src/devip/stack.rs:747`
   - Refers to `conv TABLES (DevMid 12)` lock rank.
   - Reality: `conv::TABLES` (`port/src/devip/conv.rs:429`) is an unranked `Lock::new`, not `LockRank::DevMid`.
