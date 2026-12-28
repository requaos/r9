# WP5 `MeshBeacon`/discovery — planned disjoint groups

Blocked until WP4 and canonical credential-bound beacon key provisioning exist. Follow
contract §§2–3.

- A: `crypto/src/beacon.rs` (new owner module), `crypto/src/lib.rs`, `crypto/tests/beacon.rs`;
  `MeshBeacon` type/codec/constants/limits, `R9BEACON` magic, `r9 mesh beacon sig\0`,
  `r9 mesh beacon key pop\0`, 136-byte header, ≤984-byte canonical set, frame 232..=1184,
  every-bit/malformed/old-rejection tests, checked heap signing/verification.
- B: beacon crate `sys/src/libstd_r9/examples/beacon/src/{lib,main}.rs` + tests; re-export
  `crypto::beacon::MeshBeacon`, remove `MeshBeaconV1`/alias/old constants, canonical
  credential reference/group set CLI/RPC, Factotum sign/verify path, no mask/narrow serial.
- C: Factotum beacon proto `sys/src/libstd_r9/examples/factotum/src/proto/mesh_beacon.rs`,
  `proto/mod.rs`, Factotum `meshkey`/sign-key provisioning (`!sign` independent Ed25519
  seed, PoP, install verification, vault persistence), beacon tests in `src/lib.rs`;
  canonical `mesh_beacon_sign`/`mesh_beacon_verify` trust/fresh-CRL/full-ref checks.
- D: discover crate `sys/src/libstd_r9/examples/discover/**` + tests; canonical bounded
  beacon decode, full-width subset admission, canonical segmented Noise dial, full refs,
  health/reaping/roaming/revocation/relay semantics, buffers 52+1184+1 / 40+1184; remove
  legacy cert/CRL/masks/R9CR/fixed Noise.
- E: migctl + downstream descriptors `sys/src/libstd_r9/examples/migctl/**`,
  `rio/src/vdesk.rs` rustdoc, `nix/modules/r9/{network-time,boot-storage}.nix` if
  descriptors/manifests, `xtask/manifests/{arm64,amd64}/`, discovery gates/fixtures
  (`gates/mesh/discovery-*`, `two-vm-discovery.expect`, `nix/gates/mesh-discovery-*`),
  `sys/src/libstd_r9/examples/is4live/**` canonical identities; full-width descriptors,
  group filtering, revocation, repositories/tests; golden frames/conformance oracle.
- F: docs active design examples are WP7, not WP5; coordinate any exact captured-frame files.
