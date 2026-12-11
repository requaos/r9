# Plan 06-05 — `factotum` `proto=noise_ik` + MeshCert/CRL & `domctl` (`DIST-14` Part B): summary

**Status (2026-12-10).**  Part B is executed on the owner's
`aarch64-darwin` host from `main` at `a3699c42`.  `DIST-14` is **ticked**:
Part A's `crypto/` primitives and this plan's factotum/domctl surface are
both built and pinned.  `factotum`'s existing `p9sk1`/`p9any`/`pass`
tests and the C-oracle vectors are unchanged and green.

## Commits

1. **`4b7e784a`** — *docs(phase-06): plan 06-05's RED pin — `proto=noise_ik` and `domctl` are absent*
   `06-05-RED.log`: the new factotum tests fail on `a3699c42` with
   `unresolved module or unlinked crate crypto`; the domctl crate does
   not exist.
2. **`4ed3cd54`** — *feat(factotum): `proto=noise_ik`, mesh ctl keys and Roaring CRL reload*
   `examples/factotum/Cargo.toml` (crypto/ds paths), `src/env.rs`
   (`read_file`), `src/proto/mod.rs` (the five new `ProtoKind`s, the
   `NoiseIk` state and dispatch), `src/proto/noise_ik.rs`,
   `src/main.rs` (`read_file` through `std::fs`), `src/lib.rs` (the
   three host tests), `Cargo.lock`, `crypto/src/{cert,lib}.rs` (the
   array-only portable `RoaringSet` used by the CRL body).
3. **`a078dbe7`** — *feat(domctl): the Domain Authority CLI*
   `examples/domctl/{Cargo.toml, src/lib.rs, src/main.rs}`.
4. **`b6f4bf59`** — *feat(user,images): register `domctl` in test-user and stage `/bin/domctl` on both architectures*
   `xtask/src/testuser.rs` (`USER_CORES`/`USER_SHELLS`),
   `xtask/manifests/amd64/chain.toml` and
   `xtask/manifests/arm64/bootfs.toml` (and the regenerated
   `amd64/suite.toml`, `arm64/suite.toml`).

## factotum

The key ring now holds the mesh types beside the legacy protocols:
`mesh_ca` (`pub`, `epoch`), `mesh_id` (`!priv`, optional `cert`),
`mesh_peer` (`rs`, optional `!psk`) and `mesh_crl` (`path` or inline
`serials=`/`uids=`/`floor`).  `ProtoKind::from_name` accepts them and
`takes_keys()` stores them through `KeyRing::replace_key`; the existing
`format_ctl_line` masks every `!` field as `!priv?` / `!psk?`, which the
`factotum_ctl_never_echoes_bang_prefixed_private_fields` test pins.

`proto=noise_ik`:

- Client `start proto=noise_ik role=client dom=<d> node=<32hex>` →
  `ok`; `read` → `write <296B Msg1>`; `write <112B Msg2>` → `ok`;
  `read` → `done <S_session[32]><cap_token[32]><peer_node_id[16]>`.
- Server `start proto=noise_ik role=server dom=<d>` → `ok`;
  `write <Msg1>` → `ok`; `read` → `write <Msg2>`; `read` → `done ...`.
- The client's `mesh_id` supplies the X25519 static seed and the
  152-byte certificate (`cert=<304hex>`), the `mesh_peer` supplies the
  responder static `rs` and the optional `!psk`, and the `mesh_ca`
  supplies the Ed25519 authority `pub` and `epoch`.
- The server verifies the carried certificate when
  `AUTH_FLAG_HAS_CERT` is set: domain hash, NodeId derivation, the
  X25519 binding to the live static key, the epoch window, the CA
  signature and the CRL's revoked serial/principal sets.  The CRL can
  be an inline `serials=...`/`uids=...` key or a `path=` file read
  through `Env::read_file`; the file form re-reads on every `start`
  (hot reload) and `SignedCrlHeader::decode_and_verify` enforces its
  monotone sequence and body digest.
- The 48-byte `CapGrant` carries the client's principal, serial and
  groups; the `done` payload is the 80-byte concatenation of the session
  secret, the cap token and this side's peer NodeId.  (The two sides'
  peer ids are the other end by design; the test compares the first 64
  bytes and each side's peer id separately.)

The server's `se` mix was corrected in plan 06-04 to
`DH(e_responder, s_initiator)`, the same secret the initiator computes.
The RPC test drives both ends through the real `CoreCtx`/`FsState`
read/write pages, not a shortcut.

## domctl

`sys/src/libstd_r9/examples/domctl/` is a standalone workspace with a
pure `lib.rs` and a portable `main.rs`:

- `init-ca dom=<d> kid=<u16> [epoch=] out=<dir> ca_key=<path>` — writes
  the 32-byte Ed25519 seed, the domain PSK, `peers/` and an empty
  `revoked.roar` at sequence 1; prints the `key proto=mesh_ca ...` line.
- `gen-node out=<keyfile>` — a 32-byte X25519 seed, its public key and
  the 16-byte NodeId.
- `issue-cert ... pub=<64hex> serial=... uid=... groups=... from=...
  expires=... role=node,user,authority [out_dir=] [priv_file=]` — signs
  the 152-byte `MeshCert`, writes `<node_id>.cert`, prints `cert=`
  (and the full `mesh_id` line when `priv_file` is given).
- `pack-crl ... [seq=] [min_epoch=] [serials=1,2] [uids=10,20]
  out=<revoked.roar>` — increments the existing file's `crl_seq`,
  packs the two array-only `RoaringSet` bodies, signs the 144-byte
  header and writes atomically through a sibling temp file.
- `inspect file=<.cert|revoked.roar> dom=<d> ca_pub=<64hex>` — verifies
  the signature/body and prints the fields.

The pure core's end-to-end test runs `init-ca` → `gen-node` →
`issue-cert` → `pack-crl` → `inspect`, checks the monotone sequence,
and rejects a tampered CRL body and a certificate from another
authority.

## Verification

| Check | Result |
|---|---|
| `cargo xtask test-user` | **factotum 22 tests, domctl 2 tests, all cores green — twice** |
| `cargo xtask test-9p` | 22 legs / 336 tests — twice |
| `cargo xtask test` | **1,947 passed, 0 failed, 4 ignored — twice** |
| `cargo xtask check` | rc=0 — twice |
| `cargo xtask clippy` | rc=0 — twice |
| `cargo xtask std --arch {x86-64,aarch64} --program {factotum,domctl}` | four builds rc=0 |
| `boot-r9-std-a64` | **ALL STAGES PASS under HVF twice consecutively and TCG once; `factotumtest: PASS 12 checks` each time** |

The aarch64 gate carries the new `factotum` (and `/arm64/bin/domctl`)
in the bootfs image; the twelve-check `factotumtest` leg still passes,
so the `USER-05` closure from 06-02 holds.

## Deviations and notes

- The design listing's `AeadPrimitives`/`ScrubBytes`/`RoaringCodec`
  sketch was adapted to the concrete `DalekEd25519`/`X25519` and the
  `crypto::cert::RoaringSet` codec (array containers only).  This keeps
  `domctl` zero-dependency and the CRL bodies portable.
- `mesh_crl path=` re-reads on every `start`; the inline form is for
  tests and small static sets.  The `SignedCrlHeader` sequence and body
  digest checks are the crypto module's, already pinned in 06-04.
- The plan's exact test name is
  `factotum_noise_ik_discovers_peer_cert_and_enforces_roaring_crl`; the
  test uses a revoked serial 9 and asserts `RevokedSerial(9)`.
- `factotum`'s `src/main.rs` keeps one `unsafe` block for
  `std::os::r9::fork` (from 06-01); no new `unsafe` was added.  `domctl`
  has zero.
- The x86_64 std gate (`boot-r9-std-x64`) is Linux-host only, as in
  previous plans; the x86_64 `factotum`/`domctl` ELF64 builds are green.

## Requirements

`DIST-14` ticked in `.planning/REQUIREMENTS.md`: Part A's pinned
X25519/Ed25519, `Noise_IKpsk2`, `MeshCert` and signed CRL, and Part B's
factotum `proto=noise_ik` + MeshCert/CRL hot-reload and the `domctl`
CLI on both architectures.

**Next:** plan `06-06` — real `#M` (`port/src/exportfs.rs`), TCP/mesh
`devmnt` (`Rversion` `epoch[2]`, `H_0`, in-band re-key, callback demux,
`Session::poll`), and the kernel 9P listener (`DIST-15` Part A).
