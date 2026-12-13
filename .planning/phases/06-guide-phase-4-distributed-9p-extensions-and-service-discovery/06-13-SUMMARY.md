# Plan 06-13 — Signed `MeshBeaconV1` daemons, lifecycle gate and Owner Stop 3

**Status (2026-12-13).  COMPLETE.  `DIST-09`, `DIST-10` and `DIST-11`
are ticked, and the live two-VM discovery gate is **GREEN** on HVF ×2
and TCG.  The owner-accepted harness defect is **CLOSED** (see below);
the discovery CI jobs are re-enabled in `.github/workflows/gates.yml`.**

Commits on top of `a0942dec`:

- `7f8bbb15` — `beacon`/`discover` pure cores and shells, `domctl
  sign-pub`, `testuser` registration.
- `fa944a80` — the two-VM discovery gate, flake apps, CI jobs,
  manifests/suite regeneration and the threat-model row.
- `f8961b84` — the RED record, this summary and Owner Stop 3.
- `fa1461e8` — Owner Stop 3 cleared, `DIST-09..11` ticked and the
  discovery CI jobs deferred; merged to `origin/main`.
- `f3838678` — the live-gate close-out: the harness drain/handshake,
  the beacon/discover factotum RPC fixes, the mesh exporter's
  per-peer session reuse and plain reclaim, the 12-page kernel stack,
  the lifecycle schedule and the ordered log assertions.  The CI jobs
  and this record are the follow-up close-out commit.

RED evidence: `06-13-RED.log` (all 8 matrix invariants fail before the
implementation; the host legs are green after it).

## Landed

### `sys/src/libstd_r9/examples/beacon` (`#![forbid(unsafe_code)]`)

- Exact 208-byte `MeshBeaconV1` (`R9MSH1`): 144-byte TBS + 64-byte
  Ed25519 signature, little-endian fields, strict magic/version/reserved
  and NUL-padded text checks, `net_addr` IPv4-mapped/IPv6 and the dial text.
- `BeaconMachine`: `5 s / meshscale`, an immediate signed cycle on every
  IP or `#l0/ifstats` `linkgen` change (the startup endpoint is never
  frozen), nonce seeded from the wall clock so a restart moves forward.
- The shell reads `/env/meshscale`, derives the node id from the
  `/mnt/factotum/ctl` `mesh_id` certificate, signs the 144-byte TBS via
  `/mnt/factotum/rpc` `proto=mesh_beacon_sign`, and emits to
  `ff02::9:9!9999`, `239.9.9.9!9999` (ttl 2), `ff05::9:9!9999` and the
  `/net/mesh/*/data` overlay when present.

### `sys/src/libstd_r9/examples/discover` (`#![forbid(unsafe_code)]`)

- `Validator`: length/magic/domain/family/CRL/signature/anti-replay in
  the RFC §3.3 order; the verifier seam calls factotum
  `proto=mesh_beacon_verify` in the shell.
- `RelayCache` (60 s `(node_id, nonce)`), the outer 40-byte
  `MeshRouteHeader` shim with `hop_limit` decrement, and a `Relay`
  action.  The signed 144-byte body is never altered; relay hop
  accounting lives in the outer shim.
- `Discovery`: per-peer `(net_addr, port)` tracking, an authenticated
  endpoint change emits `rebind <mount_id> <new_fd>`; the 30 s/330 s
  staged lifecycle (Healthy → Unhealthy with the channel open → Dead
  with `/srv` + `/n/dom` pruned and grants zeroized); alternate-path
  recovery without re-keying; Roaring `revoked.roar` hot reload and the
  live `done revoked` prune; `acl_allows` (`(caller_mask & req_group)
  == 0` refuses).
- The shell opens explicit IPv4/IPv6 `headers` listeners with
  `addmulti`, watches `#l0/ifstats`, re-announces on a link generation
  change, performs the 1-RTT `Noise_IKpsk2` client handshake through
  factotum, posts `/srv/<node>_<class>_<instance>` and `.status`,
  projects `/n/dom/<dom>/services/...`, updates `#m/health
  <replica> up|down`, and writes rebind fds to `/dev/mnt/ctl` (falling
  back to `#m/ctl`).

### Gate wiring

- `gates/mesh/two-vm-discovery.expect`: A exports through factotum and
  runs the timed beacon control script; B mounts the live `/n/remote`,
  runs `discover`, and asserts `/srv`, `/n/dom`, the 3 s/33 s
  transitions, the mount survival, the roaming rebind and the CRL prune.
- `nix/gates/mesh-discovery-{a64,x64}.sh`, the flake apps
  `boot-r9-mesh-discovery-{a64,x64}`, and the two TCG CI jobs (deferred
  until the accepted harness defect is fixed).
- `xtask/manifests/{amd64/chain.toml,arm64/bootfs.toml}` stage
  `/amd64/bin/{beacon,discover}` and `/arm64/bin/{beacon,discover}`;
  `suite.toml` was regenerated with `cargo xtask std-upstream-manifest`.
- `docs/threat-model.md`: the forged-beacon class and the discovery
  trust boundary now state the signed/CRL/nonce verification.
- `gates/mesh/two-vm-l2-{a,b}.expect` and the shared feed loader now use
  the Phase 12 Rust `ramfs` correctly (`ramfs`, no operand) and pace the
  factotum feed; the existing 2-VM stream gate passes again.

## Verification

| Check | Result |
|---|---|
| `cargo xtask test-user` (beacon 8, discover 12, plus shells) | **PASS** |
| `cargo xtask check` / `clippy` | rc=0 |
| `cargo test -p xtask --test threat_model` | **10/10** |
| `cargo xtask std --arch {aarch64,x86-64} --program {beacon,discover}` | both built |
| `cargo xtask build --arch x86-64` | **PASS** |
| `cargo xtask test` (host) | **RC=0** (no failing result line; suite manifests regenerated) |
| `boot-r9-smoke` (HVF) | **PASS** |
| `boot-r9-mesh-two-vm-stream-a64` (HVF) | **PASS** |
| `boot-r9-mesh-discovery-a64` (HVF run 1) | **PASS**, 18/18 markers, image `4f8bccdca260…` |
| `boot-r9-mesh-discovery-a64` (HVF run 2) | **PASS**, 18/18, image `2e1c26537f2a…` |
| `R9_ACCEL=tcg boot-r9-mesh-discovery-a64` | **PASS**, 18/18, image `e72d94d6ea16…` |

## The live leg: RED history (superseded)

The first live runs were RED at the kernel `#m` mount (B's
`mesh: dialing` never reached A's `mesh: incoming call accepted`) and,
after the console and daemon fixes, at the lifecycle and roaming stages.
The host pins were green throughout; the failures were in the harness's
guest-console handling, the beacon/discover factotum RPCs and the mesh
exporter's reconnect/reclaim path.  The RED record is kept in
`06-13-RED.log` and in the run logs under `target/gates/`.

## Harness defect — CLOSED (2026-12-13)

The gate is green.  The defects and their fixes:

- **Guest console wedge.**  Node A's expect loop stopped reading the PTY
  after `mesh: announce ok`, so qemu's console write eventually blocked
  the guest.  A now drains the PTY every 500 ms, publishes `R9_A_READY`
  and exits on `R9_STOP`; B waits for `R9_A_READY` before mounting.
- **Beacon lifecycle.**  `kill \`{cat /tmp/bpid}` was replaced by the
  Plan 9 `/proc/$bpid/note` write, and the beacon's factotum RPC reads
  now use a ≥64-byte buffer (factotum's `MIN_RPC_READ`), so
  `mesh_beacon_sign` returns `ok done <sig>` instead of a phase error.
- **Discover's Noise client.**  The shell drove the server's cleartext
  bootstrap as raw Noise messages; it now sends
  `Tversion`/`Tauth`/`Twrite(Msg1)`/`Tread` through `r9-9p`, accepts the
  `9P2000.aead` Rversion epoch tail and the page-padded `Rread` body,
  and decodes `ok done ok|revoked` for `mesh_beacon_verify`.
- **Roaming rebind.**  The mesh exporter kept a fresh, fid-less session
  per Noise connection; it now keeps one `ExportSession` per
  authenticated peer node and adopts the new Noise transport on
  reconnect.  It issues its capability token in `EXT_CAP_TOKEN` on
  new-fid replies, seals those replies with the fid's stateful handle,
  and answers the plain `Treclaim`
  (`handle[8] epoch[2] token[32]` → `new_handle[8] status[2]`).  The
  sealed bootstrap's `ExportSession` moved to the heap and the kernel
  stack is 12 pages on both arches.
- **Roam IP change.**  `hipconfig` clones a new `ipifc` and fails
  `interface already bound`; the schedule writes
  `add <roam-ip> <mask>` to the bound `/net/ipifc/0/ctl`, matching the
  two-argument `remove`.
- **Gate schedule.**  The first outage is now 15 s (unhealthy only,
  below the 33 s dead timer); the second is 50 s (dead, then restart);
  the roaming outage follows a 20 s beacon run.  The B assertions read
  the guest capture from the offset after the previous match
  (`wait_marker`), so the relay/probe console flood cannot make the
  matcher skip a stage; the CRL revoke is matched from the position
  before the write (the prune may precede the shell's `CRL-OK` echo).
- **Arch neutrality.**  `/n/remote/lib/namespace` replaces the
  arch-specific `rhello`; the x64 NIC is
  `virtio-net-pci-non-transitional`.

### Live evidence (2026-12-13)

| Run | Result |
|---|---|
| `nix run .#boot-r9-mesh-discovery-a64` (HVF) | **PASS**, 18/18 markers, image `4f8bccdca260…` |
| `nix run .#boot-r9-mesh-discovery-a64` (HVF) | **PASS**, 18/18, image `2e1c26537f2a…` |
| `R9_ACCEL=tcg nix run .#boot-r9-mesh-discovery-a64` | **PASS**, 18/18, image `e72d94d6ea16…` |
| `nix run .#boot-r9-mesh-two-vm-stream-a64` (HVF) | **PASS** |
| `cargo xtask check && cargo xtask clippy && cargo xtask test` | **rc=0** |

The discovery CI jobs `boot-r9-mesh-discovery-{a64,x64}` are re-enabled
under explicit TCG.

## Next

Wave 4 (`06-14` `aead_pager`) may start; Owner Stop 4 remains its pause.
