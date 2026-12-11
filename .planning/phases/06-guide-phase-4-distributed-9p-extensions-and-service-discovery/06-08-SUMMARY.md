# Plan 06-08 — two-VM harness and Owner Stop 1: summary

**Status (2026-12-11).**  **Option 1 implementation landed; the live
gate is not green.**  After the owner authorized the 06-06-deferred
listener and TCP/AEAD mount path, `#m` (`port/src/mesh.rs`) and the
supporting transport fixes are in the tree.  The aarch64 slirp pair
connects and exchanges `Tversion`, `Tauth` and `Twrite`; Node A then
hangs before the `Rwrite` reply, so Node B's read sees EOF.  The exact
point is in `06-08-RED.log`.  `DIST-15` Part B stays open; no harness
app or CI job is committed while it would red `main`/`CI`.

## What landed (`8cf7f79c`)

- `port/src/mesh.rs` (`#![forbid(unsafe_code)]`): `#m/ctl`
  `export <port>` / `mount <ip> <port> <at>`.
  - exporter: `#I/tcp/clone` → `announce` → `listen` → the accepted
    conv's two `data` halves → `ServerBootstrapDriver`/`ExportSession`
    over `RootVfs` (the boot paqfs root);
  - dialer: `connect` → `aead_loop::finish_mount` → `attach` → bind in
    the writing process's namespace (`MeshNsHooks`);
  - waits for the ether core before a wildcard announce, and retries a
    mount three times.
- `#m` registry/device dispatch on both arches (`DEV_MESH` 13).
- `devip::proto::tcp_read_data`: mid-handshake sockets
  (`Listen`/`SynSent`/`SynReceived`) block instead of reporting EOF.
- `Mnt::negotiate_dialect` accepts the optional D-05 `epoch[2]`.
- `ExportVfs::walk(from, name)` — the fid's current qid is the walk
  base (the 06-06 simple-root assumption removed).
- `aead_loop`'s sealed client machinery (`ClientSealed`, the sealed
  adapters, `finish_mount`) shared with the live dialer.
- `devip::stack::ether_bound()` for the listener's medium gate.

## Venue

The direct `-netdev socket,udp=…` pair required by the RFC did not
forward frames between the two guests on this Mac: each guest's TX was
proven with a host UDP listener, but the pair never delivered.  The
working unprivileged venue is **slirp on both guests**:

- A: `-netdev user,id=mesh0,hostfwd=tcp:127.0.0.1:19564-:564`
- B: `-netdev user,id=mesh0`, dialing `10.0.2.2:19564`
  (the host loopback alias), guest addresses 10.0.2.15/24 via the
  explicit mask (the C `hipconfig` rejects a CIDR add).

The aarch64 drivers that produced the evidence are recorded under
`target/red06/` in the working tree only (not committed).

## Residual RED

```
A: serve frame typ=100 (Tversion) -> Rversion written
A: serve frame typ=102 (Tauth)    -> Rauth written
A: serve frame typ=118 (Twrite)   -> no Rwrite
B: aeadloop: loopback eof before a message completed
```

A hangs in `ServerBootstrapDriver::on_plain_frame`'s TWRITE arm (the
print after it never runs); the same three messages pass in
`port/tests/aead_exportfs.rs` over the in-memory link.  The next step
is to find the live-context block (the TWRITE arm is pure encode/absorb
in the host pin, so the suspect is the process/transport context around
it, not the codec).

## Verification standing

| Check | Result |
|---|---|
| `cargo xtask test` | 1,962 passed, 0 failed, 4 ignored |
| `cargo xtask test-9p` | 24 legs / 346 tests |
| `cargo xtask check` / `clippy` | rc=0 |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| `boot-r9-smoke` | ALL STAGES PASS |
| two-VM gate | not written; RED at the plain TWRITE |

## Owner Stop

`06-OWNER-STOP-1.md` and the regenerated
`06-WAVE-1-PORT-DIFF.patch` carry the cumulative `port/src` diff for
review.  Work pauses here unless the owner directs the next move on the
residual hang.
