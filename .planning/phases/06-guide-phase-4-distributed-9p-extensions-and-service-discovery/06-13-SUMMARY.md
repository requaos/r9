# Plan 06-13 — Signed `MeshBeaconV1` daemons, lifecycle gate and Owner Stop 3

**Status (2026-12-13).  COMPLETE on the owner-accepted host evidence.
`DIST-09`, `DIST-10` and `DIST-11` are ticked.  The live two-VM
discovery gate remains RED at the kernel `#m` mount and is recorded as
an **open harness defect** (see below); the discovery CI jobs are
deferred until it is fixed.**

Commits on top of `a0942dec`:

- `7f8bbb15` — `beacon`/`discover` pure cores and shells, `domctl
  sign-pub`, `testuser` registration.
- `fa944a80` — the two-VM discovery gate, flake apps, CI jobs,
  manifests/suite regeneration and the threat-model row.
- `f8961b84` — the RED record, this summary and Owner Stop 3.
- `fa1461e8` — Owner Stop 3 cleared, `DIST-09..11` ticked and the
  discovery CI jobs deferred; merged to `origin/main`.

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
| `cargo xtask test-user` (beacon 7, discover 11, plus shells) | **PASS** |
| `cargo xtask check` / `clippy` | rc=0 |
| `cargo test -p xtask --test threat_model` | **10/10** |
| `cargo xtask std --arch {aarch64,x86-64} --program {beacon,discover}` | both built |
| `cargo xtask test` (host) | **RC=0** (no failing result line; suite manifests regenerated) |
| `boot-r9-smoke` (HVF) | **PASS** |
| `boot-r9-mesh-two-vm-stream-a64` (HVF) | **PASS** |
| `boot-r9-mesh-discovery-a64` (HVF) | **RED — see below** |

## RED: the two-VM discovery leg

The B guest's TCP connect to `169.254.9.1!564` times out and A's log
never prints `mesh: incoming call accepted`, although A prints
`mesh: announce ok` and A's `/net/ether0/ifstats` and B's show
`link: 1`.  The host pins prove the same wire/Noise/lifecycle code and
the existing 2-VM stream gate's A/B mount the same export.  The
remaining delta is isolated to this gate's two guests (MACs now match
the working 2-VM gate; `meshscale` and the A feed were also varied).
This is a live harness/kernel-accept blocker, not a host-pin failure.

`DIST-09`, `DIST-10` and `DIST-11` are ticked on the host evidence by
the owner's Owner Stop 3 decision.  The red live leg is the **open
harness defect** below, not a host or wire failure.

## Open harness defect (owner-accepted)

`boot-r9-mesh-discovery-{a64,x64}`: B's kernel `#m` mount never reaches
A's exporter.  A prints `mesh: announce ok conv=0; waiting for a call`
and both guests report `/net/ether0/ifstats` `link: 1`; B prints
`mesh: dialing 169.254.9.1!564` and never sees `mesh: incoming call
accepted`.  The same A/B image, feed shape and QEMU stream venue pass
`boot-r9-mesh-two-vm-stream-a64`, so the defect is isolated to this
gate's two-guest `#I/tcp` accept path.  The discovery CI jobs are deferred
until it is fixed.

## Next

Wave 4 (`06-14` `aead_pager`) may start; Owner Stop 4 remains its
pause.
