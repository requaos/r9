# Plan 06-08 — two-VM harness and Owner Stop 1: summary

**Status (2026-12-11).**  **The two-guest gate is certified on aarch64
over the owner's `socket_vmnet` bridge with the factotum
`proto=noise_ik` seam.**  The guests carry real Ethernet frames (no
slirp hostfwd); A's factotum performs the Noise/MeshCert exchange, B
mounts the sealed tree, and the remote ELF64 runs.  The live in-band
re-key now fires at a lowered threshold and both ends advance generation
while the mount/ELF64 continue.  A three-host vde chain adds a second
L2 venue: A serves B, B re-exports to C, and C executes B's ELF64.  The
fixed-seam slirp gate remains green.  `DIST-15` stays unticked pending the x86_64 CI leg and the
owner's review.

The original Twrite hang was a kernel-stack overrun from the ~2 KiB
BLAKE3 transcript in `ServerBootstrapDriver`; boxing the driver fixed
it.  The certified path then exposed a second one in
`FactotumRpc::req`'s 4 KiB reply buffer (`06-08-RED.log`).

## Commits

1. `8cf7f79c` — `#m` listener/dialer, shared `finish_mount`, fid-aware
   `ExportVfs::walk`, D-05 epoch tail, devip pre-established read fix.
2. `9c8069fe` — the non-console `BOOT_STAGE` marker (`#m/status` and the
   aarch64 halt dump).
3. `1f182ce5` — **box the bootstrap driver**: the live TWRITE absorb no
   longer overruns the kernel stack.
4. `e6e75d12` — the two-guest gate: `gates/mesh/two-vm-virtionet.expect`,
   the aarch64 and x86_64 wrappers, the flake apps, the two TCG CI jobs,
   the chain image's `hipconfig`, and the regenerated suite manifest.
5. `d8514ad7` — the additive D-16 factotum seam: `FactotumRpcChan`
   `begin`/`exchange`, `finish_mount_noise`, `#m` factotum grammar, live
   `FactotumRpc`, and the generated-secret host pin.
6. `ec37b4d3` — **heap-allocate the factotum RPC reply buffer**: the
   second kstack overrun on the deep begin/exchange chains.
7. `b6d1da0f` — **the certified `socket_vmnet` gate**:
   `gates/mesh/two-vm-vmnet.expect`, the wrapper, the aarch64-darwin
   flake app, `cargo xtask gate --vmnet`, per-run `domctl` domain/key/feed
   generation, and the a64 wrapper's shellcheck quoting.
8. `f346e7b1` — **the CI `stream` venue**: the shared L2 driver selects
   `vmnet|stream`, A/B use QEMU's Unix-socket point-to-point L2 link,
   the all-systems `boot-r9-mesh-two-vm-stream-a64` app and the
   `ubuntu-latest` TCG CI job, and `cargo xtask gate --stream`.
9. `0eeea1b5` — **the signed-CRL host pin**: `domctl pack-crl` bytes
   through `mesh_crl path=...` and `MeshEnv::read_file`, asserting
   `RevokedSerial(9)`.
10. `016e95c1` — **the live revoked-client stream gate**: A's feed
    carries an inline `mesh_crl` for B's serial, B's mount is refused
    and no ELF64 runs; the bootstrap-refusal path closes its data
    halves; the `stream-crl` app, CI job and
    `cargo xtask gate --stream-crl`.
11. `e97fa3b8` — **the `mesh_rekey_after=N` boot switch**: exact-token
    parse, `TransportConfig` override, arch prologue call, host test,
    and the gate's `-append`/`R9_MESH_REKEY_AFTER` plumbing.
12. `229f6999` — **the live in-band re-key**: a factotum-backed
    `SessionExchange`, the client pump over both raw halves, server
    dispatch of the multi-packet exchange, the cached-secret reset, the
    A/B two-process driver, and the stream-rekey app/CI/xtask leg.
13. `37487974` — **the three-host vde chain**: A→B→C over an
    unprivileged `vde_switch`; generic B/C client script, B's server
    identity and C's peer feed, the `boot-r9-mesh-three-vm-vde-a64`
    app/CI job, and `cargo xtask gate --three-vm-vde`.

## The gates

### Fixed-seam slirp gate (unchanged, default)

Two slirp guests, no root, no host bridge:

- Node A: `-netdev user,hostfwd=tcp:127.0.0.1:19564-:564`; binds
  `#l`/`#I`, configures 10.0.2.15/24, then `echo export 564 > '#m/ctl'`
  (the write blocks in the kernel serve loop).
- Node B: `-netdev user`; configures 10.0.2.15/24, then
  `echo mount 10.0.2.2 19564 /mnt > '#m/ctl'; /mnt/arm64/bin/rhello`.

The driver is `gates/mesh/two-vm-virtionet.expect`; the wrappers are
`nix/gates/mesh-two-vm-{a64,x64}.sh`; the apps are
`boot-r9-mesh-two-vm-{a64,x64}`; the CI jobs are the same names under
explicit TCG.

### Certified `socket_vmnet` gate

`socket_vmnet_client /var/run/socket_vmnet qemu-system-aarch64 …` with
`-netdev socket,id=mesh0,fd=3` and distinct MACs
`52:54:00:09:00:01`/`…:02`.  The clients use link-local
`169.254.9.1/16` and `169.254.9.2/16`; the bridge forwards the ARP and
the TCP session, so no slirp translation is in the path.

- The client relies on its connected socket landing on **fd 3**.
  Expect leaves fds 3..7 open, so the driver first closes them in a
  shell (`for fd in $(seq 3 255); do eval "exec $fd>&-"; done`) and then
  execs `socket_vmnet_client`.
- Node A: `ramfs /tmp`, `factotum -s factotum -m /mnt`, CA + A identity
  + peer PSK feed, `cd /mnt`, link-local address, then
  `echo export 564 factotum factotum/rpc mesh > '#m/ctl'`.
- Node B: the matching CA + B identity + A `mesh_peer` feed, then
  `echo mount 169.254.9.1 564 /mnt factotum factotum/rpc mesh <A-node>
  > '#m/ctl'`, `cd /mnt`, `/mnt/arm64/bin/rhello`.
- The feeds are generated fresh per run by the host `domctl`: CA, both
  X25519 keys/NodeIds, both `MeshCert`s, A's identity relabelled
  `role=server`, and the domain PSK.  No private key is committed.
- The wrapper is `nix/gates/mesh-two-vm-l2-a64.sh`; the vmnet app is
  `boot-r9-mesh-two-vm-vmnet-a64` (aarch64-darwin only); the entry point
  is `cargo xtask gate --vmnet --accel hvf`.

### Certified `stream` venue (CI)

CI cannot depend on the owner's `socket_vmnet` daemon.  The same driver
now takes `R9_MESH_VENUE=stream`:

- Node A: `-netdev stream,id=mesh0,server=on,addr.type=unix,addr.path=<socket>`.
- Node B: the same with `server=off`.
- Distinct MACs and the same link-local addresses; the Unix socket is
  a point-to-point L2 link, so full Ethernet frames flow with no slirp,
  no root, no bridge and no daemon.
- The app is `boot-r9-mesh-two-vm-stream-a64` (all systems); the CI job
  is the same name under explicit TCG; the local entry point is
  `cargo xtask gate --stream`.
- The wrapper defaults to `stream`; the owner's app explicitly selects
  `vmnet`.

### Revoked client (stream-CRL)

The same stream gate with `R9_MESH_EXPECT=refused` and
`R9_MESH_REVOKE_B=1`: A's feed gains
`key proto=mesh_crl dom=mesh serials=2 floor=0`, revoking B's
certificate serial.  B's mount fails closed (`mesh: mount retry:
… bootstrap refused`, then `mesh: mount did not complete`) and the
driver asserts no `hello from std` ever appears.  The app is
`boot-r9-mesh-two-vm-stream-crl-a64`, the CI job is the same name under
explicit TCG, and the local entry point is
`cargo xtask gate --stream-crl`.

The signed-file direction is pinned by
`factotum_noise_ik_loads_a_signed_crl_file_and_revokes` in the factotum
host suite: the exact 144-byte `SignedCrlHeader` + Roaring bodies that
`domctl pack-crl` writes, read through `mesh_crl path=...`, produce
`RevokedSerial(9)`.

### Re-key threshold

`mesh_rekey_after=N` is parsed from the DTB/Multiboot2 command line and
installs a lower `TransportConfig::rekey_after_packets` before any
transport is built.  The wrapper puts the switch on **B only**
(`R9_APPEND_B`), so the client initiates and the server answers.

The live pump:
- `FactotumExchange` (`port/src/devmnt.rs`) maps `SessionExchange::step`
  to the factotum `begin`/`exchange`/`session_secret` seam.
- `ClientSealed` owns both raw halves; `Mnt::maybe_rekey` takes the
  reader/writer tokens and drives the six-message exchange plus both
  cutovers, routing ordinary replies to the tag queue.
- `ExportSession::handle_packet` recognizes `NOTAG`/`AFID_REKEY`
  traffic, runs the server side of the exchange, and returns the
  multiple sealed packets for the serve loop to write.
- `FactotumRpc::begin` clears its cached secret: a second `start` on the
  same RPC fid must return the new transcript's secret, not the
  handshake's.  This was the live failure the new gate exposed.

With `N=8`, both guests print `mesh: rekey after=8`; both report a
generation advance (`mesh: rekey client/server generation=…`) and the
sealed mount/ELF64 still pass.  The app is
`boot-r9-mesh-two-vm-stream-rekey-a64`, the CI job is the same name
under explicit TCG, and the local entry point is
`cargo xtask gate --stream-rekey`.

### Three-host vde chain

The second L2 venue is an unprivileged `vde_switch` (from `pkgs.vde2`),
started daemonized on a private control directory and killed by the EXIT
trap.  The chain is:

- A exports its bootfs on `169.254.9.1:564`;
- B mounts A at `/tmp`, executes A's `rhello`, then re-exports **its own**
  bootfs on `169.254.9.2:565`;
- C mounts B at `/tmp` and executes B's `rhello`.

B's feed carries both the client identity for A and a server identity
for C, plus peer entries for A and the domain PSK; C's feed carries the
peer entry for B.  The app is `boot-r9-mesh-three-vm-vde-a64`, the CI
job is the same name under explicit TCG, and the local entry point is
`cargo xtask gate --three-vm-vde`.

## Verification

| Check | Result |
|---|---|
| `cargo xtask gate --vmnet --accel hvf` | **PASS** — bridge, factotum Noise exchange, sealed mount, `hello from std on r9: 1 argument(s), pid 36` |
| `nix run .#boot-r9-mesh-two-vm-vmnet-a64` | **PASS** twice (the direct app run and the xtask wrapper) |
| `nix run .#boot-r9-mesh-two-vm-stream-a64` (HVF) | **PASS** — `two-vm-l2: PASS (stream)`, pid 36 |
| `nix run .#boot-r9-mesh-two-vm-stream-a64` (TCG) | **PASS** — the CI-shaped run, pid 36 |
| `cargo xtask gate --stream --accel hvf` | **PASS** — `GATE PASS stream aarch64` |
| `boot-r9-mesh-two-vm-a64` (fixed seam, TCG) | **PASS** — remote `hello from std on r9: 1 argument(s), pid 11` |
| `boot-r9-mesh-two-vm-a64` (fixed seam, HVF ×2) | PASS (earlier green, unchanged) |
| `cargo test -p port --test aead_exportfs` | 4/4 |
| signed `pack-crl` through `mesh_crl path=` | `factotum_noise_ik_loads_a_signed_crl_file_and_revokes` — PASS |
| `cargo xtask gate --stream-crl --accel hvf` | **PASS** — revoked client refused, no ELF64 |
| `boot-r9-mesh-two-vm-stream-crl-a64` (TCG) | **PASS** — the CI-shaped negative run |
| `boot-r9-mesh-two-vm-stream-a64` (TCG) | **PASS** — positive CI-shaped run, pid 36 |
| `cargo xtask gate --stream-rekey --accel hvf` | **PASS** — `GATE PASS stream-rekey aarch64` |
| `boot-r9-mesh-two-vm-stream-rekey-a64` (HVF/TCG) | **PASS** — boot switch, both generations, mount/exec pid 36 |
| `boot-r9-mesh-three-vm-vde-a64` (HVF/TCG) | **PASS** — A→B→C chain; B executes A's ELF64, C executes B's ELF64 |
| `cargo xtask gate --three-vm-vde --accel hvf` | **PASS** — `GATE PASS three-vm-vde aarch64` |
| `cargo xtask test` | 1,969 passed, 0 failed, 4 ignored |
| `cargo xtask test-9p` | 24 legs / 350 tests |
| `cargo xtask check` / `clippy` | rc=0 |
| `cargo xtask build --arch {aarch64,x86-64}` | rc=0 |
| `boot-r9-smoke` | ALL STAGES PASS |
| `boot-r9-mesh-two-vm-x64` | committed for the Linux/CI venue, not run on this Mac |

## Open

- The x86_64 two-guest gate is the Linux/KVM+TCG CI leg; it is not run
  on this Mac.  The certified aarch64 `stream` job is wired into CI and
  has been reproduced locally under TCG; GitHub has not run it yet.
- The live two-VM gate covers the positive `Noise_IKpsk2` + `MeshCert`
  path, the inline-CRL fail-closed direction, and the live re-key.
  The signed-CRL file form is the host pin above.
- `DIST-15` is now eligible to tick once the x86_64 CI leg is green and
  the owner reviews this stop; the a64 legs (positive, CRL, rekey, and
  the three-host vde chain) are all green under HVF and TCG.
- The legacy gateway's live interop and the x86_64 gates are CI tasks.

## Owner Stop 1

`06-OWNER-STOP-1.md` and the regenerated `06-WAVE-1-PORT-DIFF.patch`
carry the stop-time package.  The wave has since been pushed; the
certified-venue commits are local pending the owner's word.
