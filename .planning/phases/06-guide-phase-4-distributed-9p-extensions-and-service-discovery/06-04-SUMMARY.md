# Plan 06-04 — `Noise_IKpsk2`, Ed25519 `MeshCert` and Roaring CRLs in `crypto/` (`DIST-14` Part A): summary

**Status (2026-12-10).**  Part A is executed on the owner's
`aarch64-darwin` host from `main` at `cbce5979`.  `DIST-14` is **not**
ticked: Part B (factotum's `proto=noise_ik`, MeshCert/CRL hot-reload and
the `domctl` CLI) is plan 06-05.  No `unsafe` was added; `crypto/`
remains crate-level `#![forbid(unsafe_code)]`.

## Commits

1. **`ab056601`** — *docs(phase-06): plan 06-04's RED pin — `crypto::cert` and `crypto::noise_ik` do not exist on `cbce5979`*
   `06-04-RED.log`: the two new test files fail at `unresolved import`
   against the pre-implementation tip.
2. **`fd662ec6`** — *feat(crypto): Ed25519 `MeshCert`, signed Roaring CRL envelope and `Noise_IKpsk2`*
   `crypto/src/cert.rs`, `crypto/src/noise_ik.rs`, `crypto/tests/{cert,noise_ik}.rs`,
   `crypto/Cargo.toml`, `Cargo.lock`, `UNSAFE-AUDIT.md`.
3. **`0a0896bd`** — *test(xtask): run `noise_ik` and `cert` in `test-9p`, and name the kernel targets explicitly*
   `xtask/src/test9p.rs` (22 legs with twins), `xtask/src/config.rs`
   (`CARGO_CFG_CURVE25519_DALEK_BACKEND=serial` for kernel builds),
   `xtask/src/main.rs` (explicit `--target` for the x86_64 check/clippy
   legs, working around a Cargo resolver panic).

## Fixed layouts

`crypto/src/cert.rs` (all `#[repr(C)]`, `align == 1`):

```
MeshCert (152)                       SignedCrlHeader (144)
 0   version                           0..4   magic "R9CR"
 1   cert_flags                        4      version (1)
 2..4   valid_from_epoch_le            5      flags (0)
 4..6   expires_epoch_le               6..8   issuer_key_id_le
 6..8   issuer_key_id_le               8..16  crl_seq_le (monotonic)
 8..12  serial_id_le                   16..18 min_valid_epoch_le
12..16  principal_uid_le               18..24 reserved (0)
16..24  groups_mask_le                 24..40 domain_hash
24..40  domain_hash                    40..44 serials_roar_len_le
40..56  node_id                        44..48 uids_roar_len_le
56..88  static_x25519_pub              48..80 body_blake3
88..152 signature (Ed25519)            80..144 signature (Ed25519)
```

`MeshCert::verify` checks version, required role bits
(`CertFlags::{NODE,USER,AUTHORITY}`), domain, the optional Noise static
X25519 binding, the derived NodeId, the inclusive epoch window, the
CRL epoch floor, revoked serial/principal and the strict Ed25519
signature.  A `NODE`-only certificate asked for `AUTHORITY` is
`MissingRequiredRole`; an `AUTHORITY` certificate signs a child, which
is the delegated chain the test pins.

`SignedCrlHeader::decode_and_verify` checks magic/version/flags/reserved,
domain, `crl_seq >= min_accepted_seq`, the two bitmap lengths and the
exact file length, the issuer key id, the Ed25519 signature over the
80-byte TBS and the BLAKE3 digest over `serials_roar || uids_roar`.
The `CrlChecker` trait is the O(1) interface factotum's Roaring sets
implement in 06-05; `NoRevocations` is the empty test implementation.

`crypto/src/noise_ik.rs`:

- `NOISE_PROTOCOL_NAME = "Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3"`.
- `ClientAuthPayload` 168B: 16-byte metadata + the 152B `MeshCert`;
  Message 1 is 296B (`e_c[32]`, sealed `s_c[64]`, sealed payload[200]).
- `CapGrant` 48B: `cap_token[32]`, `principal_uid_le[4]`,
  `cert_serial_le[4]`, `groups_mask_le[8]`; Message 2 is 112B.
- The symmetric state follows Noise: `ck`/`k` from each DH mix, a PSK
  mix also hashes a derived `temp_h`, AEAD tags are Keyed BLAKE3 under
  `"r9 noise aead"` over `H(h || ciphertext)`, the nonce is
  `0^4 || n_le`, and `S_session` is
  `HKDF-Expand(ck, "9P2000.aead S_session", 32)`.  Ephemeral scalars and
  the state are `Zeroizing`.
- `node_id_from_pubkey` is `BLAKE3_128("r9 mesh node id" || pubkey)`.

### One correction to the design listing

The docs' responder `write_msg2` computes `se` as
`DH(s_responder, s_initiator)` (a static-static mix).  The initiator
computes `DH(s_initiator, e_responder)`.  Those are not the same secret
and the roundtrip failed with `MacVerificationFailed`; the responder now
uses `DH(e_responder, s_initiator)`, which is the Noise IK `se` mix and
matches the initiator.  The corrected path is the one the roundtrip pin
proves.

## Backends and the kernel targets

- `x25519-dalek = 2.0.1` (`static_secrets`, `zeroize`) and
  `ed25519-dalek = 2.1.1` (`zeroize`), both `default-features = false`.
- `curve25519-dalek = 4.1.2` is pinned directly with no SIMD feature;
  `xtask/src/config.rs` exports
  `CARGO_CFG_CURVE25519_DALEK_BACKEND=serial` for every kernel build,
  so the crate's build script chooses the serial integer backend on
  x86_64 (its default would be SIMD).  A disassembly of the x86_64
  kernel's curve25519/ed25519 symbol range contains **0** vector/FP
  instructions; the aarch64 kernel is built with the same serial
  selection (aarch64 was already serial by default).
- `UNSAFE-AUDIT.md` grows the eight direct crates and the transitive
  table (`curve25519-dalek`, `curve25519-dalek-derive`, `ed25519`,
  `fiat-crypto`, `subtle`, `rand_core`, `cpufeatures 0.2.17`).

## Verification

| Check | Result |
|---|---|
| `cargo xtask test-9p` | **22 legs (11 default + 11 scalar twins), 336 tests, 0 failed — twice consecutively** |
| `cargo xtask test` | **1,934 passed, 0 failed, 4 ignored — twice consecutively** |
| `cargo xtask check` | rc=0 — twice |
| `cargo xtask clippy` | rc=0 — twice |
| `cargo xtask build --arch x86-64 --config q35cpu` | rc=0 |
| `cargo xtask build --arch aarch64 --config virtshell` | rc=0 |
| `cargo xtask clippy --arch x86-64 --config q35cpu` | rc=0 |
| `cargo xtask clippy --arch aarch64 --config virtshell` | rc=0 |
| `boot-r9-smoke` | **ALL STAGES PASS** (the kernel with the new `crypto` deps) |

The `test-9p` per-module counts (each default and soft twin):
`crypto --lib session` 9, `crypto --lib noise_ik` 2, `crypto --lib cert`
2, `crypto --test session` 11, `crypto --test noise_ik` 2,
`crypto --test cert` 4, `aead_wire` 20, `aead_tlv` 13,
`aead_transport` 59, `aead_fid` 35, `aead_negotiate` 11.
Captures: `target/red06/final-06-04-*.log`.

## Deviations and notes

- The docs' `AeadPrimitives`/`ScrubBytes` traits are a sketch; the
  modules call `crate::kdf`, `crate::mac`, `crate::page` directly and
  use `Zeroizing` for secrets.  No `unsafe` and no `alloc`.
- The Ed25519 backend signs `domain_sep || msg` in a fixed 256-byte
  stack buffer; the certificate (88) and CRL (80) bodies leave ample
  room.  A longer message is refused rather than allocated.
- `cargo xtask check`/`clippy` now pass `--target` explicitly for the
  x86_64 crate: Cargo's resolver panics on `curve25519-dalek`'s
  target-specific proc-macro dependency when the per-package target is
  implicit.  The targets are the same ones the per-package
  `default-target` named; the change only makes them explicit.
- The `crypto/tests/noise_ik.rs` single-bit test covers the six mixes
  by construction: flipping Message 1's ephemeral (`es`), sealed static
  key (`s`) or sealed auth payload (`ss`), Message 2's ephemeral
  (`ee`/`se`) or sealed grant, and a wrong `psk`/`rs`.

**Next:** plan `06-05` — factotum `proto=noise_ik`, `MeshCert`/CRL
hot-reload and `examples/domctl` (`DIST-14` Part B).
