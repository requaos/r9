# Plan r9 `roadssrv` Co-Signed Arbitrator & `roads` Authority Daemon Specification

```text
Network Working Group                                     Plan r9 Architecture Group
Design Specification: R9-ROADSSRV-01                                     J. Doe, Ed.
Document Path: docs/r9-roadssrv-daemon-design.md
Target Crate: sys/src/libstd_r9/examples/roadssrv/                   Plan r9 Systems
Integrates: R9-ROADS-01, R9-RBAC-01, RFC 9200 (9P2000.aead), RFC 9591  December 2026
```

> **Codebase Alignment Note (2026-12-11):** Standalone `libstd_r9` daemons follow the `sys/src/libstd_r9/examples/<name>/` workspace convention (compiled to native static **ELF64** via `cargo xtask std --arch {x86-64,aarch64} --program roadssrv` per `STD-K06`, registered in `xtask/src/testuser.rs::USER_CORES`), alongside `sys/src/libstd_r9/examples/{factotum,domctl,r9-9p}/`. In the code listings below, `ScrubBytes<32>` maps to `zeroize::Zeroizing<[u8; 32]>` and `AeadPrimitives` maps to `crypto::cert` / `crypto::noise_ik` / `crypto::mac::Blake3`. Companion specs: `docs/r9-roads-federated-identity-spec.md` (`R9-ROADS-01`), `docs/r9-rbac-stacked-acl-spec.md` (`R9-RBAC-01`), `docs/r9-domctl-rbac-design.md` (`R9-DOMCTL-RBAC-01`), and `docs/enrollsrv-claim-responder-design.md`.

## Abstract

This document specifies **`roadssrv`** (`sys/src/libstd_r9/examples/roadssrv/`), the authority and arbitration daemon executing on **`arb01`** nodes for the **`roads`** federated identity fabric (`R9-ROADS-01`). `roadssrv` extends Plan r9's single-domain `enrollsrv` (`R9EB1` / `R9QR1`) claim-and-Proof-of-Possession pipeline into an internet- and consortium-scale root of trust capable of operating either as a **Single-Operator Authority** (for public civic or thematic TLDs such as `commons.roads` or `clinical.roads`) or as a **$k$-of-$n$ Threshold Co-Signed Arbitrator** (for exclusive B2B joint ventures and multi-institution consortia such as `litho-jv.roads`).

`roadssrv` enforces four tightly coupled lifecycles over pure `9P2000.aead` synthetic and `QTLEASED` file trees without altering a single wire byte of `MeshCert` (152B), `SignedCrlHeader` (144B), `Noise_IKpsk2` (`Msg1` 296B / `Msg2` 112B), or `EnrollBundle` (`R9EB1`, 500B):
1. **Multi-Party Operator Quorum & RFC 9591 FROST Ed25519 Co-Signing (`quorum_frost.rs`):** Holds zero unsplit master signing keys on `arb01` in co-signed mode. Instead, partner domain operators (`acme.r9`, `foundry.r9`) inspect pending enrollment, gateway, or CRL proposals mounted at `/mnt/arb/pending/<req_hex>/` and submit two-round `FROST(Ed25519, SHA-512)` commitments and signature shares from their own sovereign `factotum` vaults, aggregating into a standard 64-byte Ed25519 signature verifiable by unmodified `crypto::cert::MeshCert::verify`.
2. **Anti-Squatting `PENDING_POP` Handshake Activation & Pairwise Sub-Tickets (`pop_registry.rs`):** Stages newly co-signed user `MeshCert` serials in `PENDING_POP`, promotes them to `ACTIVE` only upon receiving a 56-byte `PopProofRecord` from `arb01`'s `factotum` / `exportfs` confirming a completed 1-RTT `Noise_IKpsk2` (`es` + `ss`) handshake, automatically sweeps unclaimed/squatted serials into `revoked.roar` without burning the user's `roads_uid`, and mints unlinkable pairwise sub-certificates (`issue_pairwise`) backed by an encrypted master-to-pairwise Roaring Bitmap vault.
3. **Domain Public Gateway Registration & Categorical Service Directory (`gateway_dir.rs`):** Validates domain-control proofs, issues flat `CertFlags::NODE` (`0x01`) gateway certificates (strictly withholding `CertFlags::AUTHORITY` `0x04`), and projects `/n/dom/<roads>/domains/<member_dom>/` alongside signed wide-area resource records in `/n/dom/<roads>/services/<res_class>/<res_instance>/<domain>!<node_hex>`.
4. **Live `QTLEASED` Roaring CRL Publication (`crl_publisher.rs`):** Publishes `revoked.roar` under `EXT_QID_VOLATILITY = Leased` (`0x40`), pushing asynchronous `Tlease_revoke` (`134`) invalidations across `MeshLane::Control` to all subscribed domain `da01` mirrors for instant $\mathcal{O}(1)$ global user cutoff.

---

## 1. Process Isolation, Threat Model & Architectural Invariants

An internet-facing or cross-company `arb01` node sits at the intersection of untrusted public enrollment traffic and high-value consortium governance. `roadssrv` hardens this boundary through six non-negotiable invariants:

1. **Process & Memory Hardening (`STATE.md` v3.0 Rules):** On startup, `roadssrv` writes `"noswap"` and `"private"` to `/proc/self/ctl` and invokes `rfork(RFNAMEG | RFENVG | RFNOTEG | RFNOLEGACY)` (using zero retired `RFCKEY` / `PKEY` flags). Any connection mediated by `port/src/legacy_9p.rs` is rejected by the kernel before reaching `roadssrv`.
2. **Web Frontend Decoupling (`web01` $\leftrightarrow$ `arb01`):** Just as with `enrollsrv`, public HTTPS/web portals (`web01`) hold **zero** signing keys or operator privileges. `web01` writes 80-byte `ClaimRequest` frames (`ticket_id[16] || build_ticket_claim_body[64]`) or structured application bundles over an attenuated `9P2000.aead` mount (`GROUP_WEB_INGRESS`) into `/mnt/enroll/submit` and polls `/mnt/enroll/status/<req_hex>` for the resulting 500-byte `R9EB1` `EnrollBundle`.
3. **Flat Leaf Issuance Invariant (`No Authority Delegation`):** `roadssrv` masks every outgoing `MeshCert.cert_flags` against `!(CertFlags::AUTHORITY)` (`!0x04`) at the byte-serialization gate right before signing:
   * Enrolled Users receive `CertFlags::NODE | CertFlags::USER` (`0x03`) with `principal_uid >= 1`.
   * Registered Domain Gateways (`edge01.acme.r9`) receive `CertFlags::NODE` (`0x01`) with `principal_uid = 0`.
   * `roadssrv` **CANNOT** construct a `MeshCert` with bit `0x04` asserted, structurally preventing sub-CA proliferation across federated domains.
4. **Zero Master Key Residency in Threshold Mode:** When `arbitrationMode = "co-signed"` ($k$-of-$n$, $2 \le k \le n \le 16$), `arb01` stores **only** the 32-byte FROST group public key `ca.pub` and each partner operator's 32-byte verifying share `Y_i` + operator `NodeId`. Compromising `arb01` root storage or RAM yields zero private signing scalars; an attacker still cannot forge a `MeshCert` or `SignedCrlHeader` without compromising $k$ independent partner operator vaults.
5. **100% `#![forbid(unsafe_code)]` Rust:** Every module in `sys/src/libstd_r9/examples/roadssrv/`—including the synthetic 9P2000 file tree, RFC 9591 FROST coordinator, atomic ticket state machine, `PENDING_POP` min-heap expiry sweeper, and `SignedServiceRecord` codec—forbids `unsafe` blocks and raw pointer casts.
6. **128-Byte `exec(2)` `argv` Safety:** `roadssrv` takes a single short configuration flag (`roadssrv -c /cfg/r9/roads.cfg`) well under Plan r9's 128-byte per-argument kernel `exec(2)` limit.

---

## 2. Synthetic & Published File Trees on `arb01`

`roadssrv` projects three distinct `9P2000.aead` file hierarchies with disjoint RBAC `ScopeId` policies (`R9-RBAC-01`):

```text
1. Partner Operator Control Plane (`/mnt/arb/` — RBAC: `partner_operator` role only)
/mnt/arb/
├── info                            (OREAD)  Mode (`single` | `frost-2-of-2`), ca_kid, epoch, crl_seq
├── propose                         (OWRITE) Submit gateway reg, user claim, or global CRL revocation
└── pending/
    └── <req_id_32hex>/
        ├── manifest                (OREAD)  Human + canonical hex summary of proposed TBS payload
        ├── tbs.bin                 (OREAD)  Exact 88B MeshCert TBS or 80B SignedCrlHeader TBS bytes
        ├── round1_commit           (OWRITE) Operator i writes 66B FROST NonceCommitment (Hiding||Binding)
        ├── round2_package          (OREAD)  Deterministic SigningPackage (TBS + sorted commitments)
        ├── round2_share            (OWRITE) Operator i writes 34B FROST SignatureShare z_i
        └── status                  (OREAD)  `AWAITING_R1 (1/2)` -> `AWAITING_R2` -> `ISSUED_PENDING_POP`

2. Enrollment & PoP Ingress Plane (`/mnt/enroll/` — RBAC: `web_ingress` / `factotum_pop`)
/mnt/enroll/
├── claim                           (ORDWR)  80B Ticket ClaimRequest -> 500B `R9EB1` EnrollBundle
├── pop_notify                      (OWRITE) 56B `PopProofRecord` emitted by arb01 `factotum` on 1st Msg1
└── issue_pairwise                  (ORDWR)  Authenticated Tier-1 user requests unlinkable pairwise cert

3. Public `roads` Directory Tree (`/n/dom/<roads_domain>/` — Tier 0 & Tier 1 `QTIMMUTABLE`/`QTLEASED`)
/n/dom/<roads_domain>/
├── ca.pub                          (QTIMMUTABLE) 32B Ed25519 / FROST Group Root Public Key
├── manifest                        (QTLEASED)    Provider claim bit schema & epoch clock
├── revoked.roar                    (QTLEASED)    144B SignedCrlHeader + RoaringBitmap (serials & UIDs)
├── domains/
│   └── <member_domain>/
│       ├── <gw_name>.cert          (QTIMMUTABLE) 152B `roads`-signed `CertFlags::NODE` gateway cert
│       └── endpoints               (QTLEASED)    Verified dial coordinates (`tcp!...!564`, `mesh!<id>`)
└── services/
    └── <res_class>/
        └── <res_instance>/
            └── <domain>!<node_hex> (QTLEASED)    256B `SignedServiceRecord` (`R9RSVC01`)
```

---

## 3. Wire Structures & Cryptographic Envelopes

### 3.1 Fixed Binary Record Formats

All multi-byte fields use little-endian byte order (`align == 1`, zero host-endian struct casts):

1. **`ClaimRequest` (`80` Bytes, written to `/mnt/enroll/claim`):**
   * `ticket_id[0..16]`: 128-bit single-use invitation or approved application ticket ID.
   * `claim_body[16..80]`: 64-byte `build_ticket_claim_body` binding the applicant's locally generated `static_x25519_pub[32]`, `client_nonce[16]`, and 16-byte `Keyed_BLAKE3(ticket_secret, "r9 ticket claim", ...)` authenticator.
2. **`EnrollBundle` (`500` Bytes, `magic = b"R9EB1\x00\x00\x00"`, read from `/mnt/enroll/claim`):**
   * `magic[0..8]`: `b"R9EB1\x00\x00\x00"`.
   * `ca_kid_le[8..10]`: `u16` active `roads` root key ID.
   * `flags_le[10..12]`: `u16` (`0x0001` = `HAS_ARB_EDGE_CERT`, bit `0x0002` = `HAS_SUBCA_CERT` always `0` on `roads`).
   * `ca_pub[12..44]`: 32-byte `roads` Ed25519 root public key.
   * `user_cert[44..196]`: 152-byte co-signed user `MeshCert` (`CertFlags::NODE | CertFlags::USER`, currently in `PENDING_POP`).
   * `subca_cert[196..348]`: 152-byte zeroed `MeshCert::empty()` (preserving exact 500B `R9EB1` compatibility with `enrollctl` and `r9term` clients).
   * `edge_cert[348..500]`: 152-byte `CertFlags::NODE` certificate for `arb01`'s own `exportfs` gateway so the newly enrolled user can immediately dial `arb01` in 1-RTT to complete `PENDING_POP` activation and mount `/n/dom/<roads_domain>/`.
3. **`PopProofRecord` (`56` Bytes, written to `/mnt/enroll/pop_notify` by local `factotum`):**
   * `magic[0..8]`: `b"R9POP01\x00"`.
   * `serial_id_le[8..12]`: `u32` certificate serial proven during `Noise_IKpsk2` `Msg1` (`es` + `ss`).
   * `principal_uid_le[12..16]`: `u32` `roads_uid`.
   * `proven_x25519_pub[16..48]`: 32-byte initiator static X25519 key `s_c` authenticated by the Noise handshake.
   * `handshake_epoch_le[48..50]`: `u16`, `reserved[50..56]`: `[0u8; 6]`.
4. **`SignedServiceRecord` (`256` Bytes, `magic = b"R9RSVC01"`, published in `/n/dom/<roads>/services/...`):**
   * `magic[0..8]`: `b"R9RSVC01"`.
   * `version_le[8..10]`: `1u16`, `gateway_cert_serial_le[10..14]`: `u32` (links service lifecycle directly to the hosting domain's gateway `MeshCert` serial so revoking a domain gateway invalidates its service announcements in $\mathcal{O}(1)$).
   * `required_roads_claims_le[14..22]`: `u64` (`roads` claim bits required by the hosting domain).
   * `published_epoch_le[22..24]`: `u16`, `expires_epoch_le[24..26]`: `u16`, `port_le[26..28]`: `u16`, `reserved[28..32]`: `[0u8; 4]`.
   * `roads_domain_hash[32..48]`: `[u8; 16]`, `provider_member_domain_hash[48..64]`: `[u8; 16]`, `gateway_node_id[64..80]`: `[u8; 16]`.
   * `res_class[80..96]`: Null-padded UTF-8 (`"gpu"`, `"venti"`, `"fossil"`, `"chat"`, `"dataset"`).
   * `res_instance[96..112]`: Null-padded UTF-8 (`"spot-infer"`, `"open-weights"`, `"jv-tapeout"`).
   * `dial_endpoint[112..176]`: Null-padded UTF-8 dial string (`"tcp!edge.acme.com!564"`).
   * `tags[176..192]`: Null-padded capability tags (`"venus,24G"`).
   * `ed25519_sig[192..256]`: 64-byte Ed25519 signature by `roads` (`b"r9 roads svc sig" || bytes[0..192]`).

---

## 4. Crate Structure & `Cargo.toml` (`sys/src/libstd_r9/examples/roadssrv/`)

```text
sys/src/libstd_r9/examples/roadssrv/
├── Cargo.toml
└── src/
    ├── main.rs            # Hardening (`noswap`, `private`, `RFNOLEGACY`), mount loop & sweeper tick
    ├── types.rs           # Wire codecs: `ClaimRequest`, `EnrollBundle`, `PopProofRecord`, `SignedServiceRecord`
    ├── quorum_frost.rs    # Single-operator + k-of-n FROST(Ed25519) 2-round ceremony state machine
    ├── pop_registry.rs    # Atomic ticket burn, `PENDING_POP` min-heap & pairwise Roaring vault
    ├── gateway_dir.rs     # Domain `CertFlags::NODE` gateway registry & `/n/dom/<roads>/services/` publisher
    └── crl_publisher.rs   # Monotonic `SignedCrlHeader` + RoaringBitmap atomic `QTLEASED` writer
```

```toml
# sys/src/libstd_r9/examples/roadssrv/Cargo.toml
[package]
name = "roadssrv"
version = "0.1.0"
edition = "2021"
authors = ["Plan r9 Architecture Group"]
description = "Plan r9 `roads` centrally arbitrated & FROST co-signed identity authority daemon"
license = "MIT OR Apache-2.0"

[dependencies]
crypto = { path = "../../../../crypto" }
ds = { path = "../../../../ds" }
r9-rbac = { path = "../../../lib/r9-rbac" }

# Pure-Rust RFC 9591 FROST(Ed25519, SHA-512) coordinator primitives (no C/FFI, `#![forbid(unsafe_code)]`)
frost-ed25519 = { version = "2.1", default-features = false, features = ["alloc"] }
```

---

## 5. `#![forbid(unsafe_code)]` Core Module Implementations

### 5.1 Wire Envelopes & Flat-Leaf Serialization Gate (`src/types.rs`)

`types.rs` centralizes binary encoding/decoding and enforces the **Hard Flat-Leaf Gate** (`(cert_flags & CertFlags::AUTHORITY) == 0`) so no code path in `roadssrv` can ever emit a sub-CA certificate.

```rust
// sys/src/libstd_r9/examples/roadssrv/src/types.rs
#![forbid(unsafe_code)]

use crypto::cert::{CertFlags, Ed25519Verifier, MeshCert, MESH_CERT_LEN};
use crypto::lane::AeadPrimitives;

pub const CLAIM_REQ_LEN: usize = 80;
pub const ENROLL_BUNDLE_LEN: usize = 500;
pub const POP_PROOF_LEN: usize = 56;
pub const SERVICE_REC_LEN: usize = 256;

pub const ENROLL_BUNDLE_MAGIC: &[u8; 8] = b"R9EB1\x00\x00\x00";
pub const POP_PROOF_MAGIC: &[u8; 8] = b"R9POP01\x00";
pub const SERVICE_REC_MAGIC: &[u8; 8] = b"R9RSVC01";
pub const SERVICE_SIG_DOMAIN: &[u8; 16] = b"r9 roads svc sig";

pub const BUNDLE_FLAG_HAS_EDGE_CERT: u16 = 0x0001;

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum RoadsWireError {
    InvalidLength,
    BadMagicOrVersion,
    AuthorityFlagForbiddenOnRoads,
    InvalidPrincipalUidForRole,
    MalformedUtf8Field,
    SignatureInvalid,
}

/// Unsigned 88-byte To-Be-Signed `MeshCert` prefix (`bytes[0..88]`).
/// Enforces `R9-ROADS-01` Section 1 Invariant 2: `CertFlags::AUTHORITY` (`0x04`) is structurally barred.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UnsignedRoadsCert {
    pub cert_flags: u8,
    pub valid_from_epoch: u16,
    pub expires_epoch: u16,
    pub issuer_key_id: u16,
    pub serial_id: u32,
    pub principal_uid: u32,
    pub roads_claims_mask: u64,
    pub roads_domain_hash: [u8; 16],
    pub node_id: [u8; 16],
    pub static_x25519_pub: [u8; 32],
}

impl UnsignedRoadsCert {
    pub fn new_user<C: AeadPrimitives>(
        crypto: &C,
        issuer_key_id: u16,
        valid_from_epoch: u16,
        expires_epoch: u16,
        serial_id: u32,
        roads_uid: u32,
         is_pairwise_anonymous_uid: bool,
        roads_claims_mask: u64,
        roads_domain_hash: [u8; 16],
        static_x25519_pub: [u8; 32],
    ) -> Result<Self, RoadsWireError> {
        if (!is_pairwise_anonymous_uid && roads_uid == 0) || serial_id == 0 {
            return Err(RoadsWireError::InvalidPrincipalUidForRole);
        }
        let node_id = crypto::noise_ik::node_id_from_pubkey(crypto, &static_x25519_pub);
        Ok(Self {
            cert_flags: CertFlags::NODE.bits() | CertFlags::USER.bits(), // 0x03 exact
            valid_from_epoch,
            expires_epoch,
            issuer_key_id,
            serial_id,
            principal_uid: if is_pairwise_anonymous_uid { 0 } else { roads_uid },
            roads_claims_mask,
            roads_domain_hash,
            node_id,
            static_x25519_pub,
        })
    }

    pub fn new_domain_gateway<C: AeadPrimitives>(
        crypto: &C,
        issuer_key_id: u16,
        valid_from_epoch: u16,
        expires_epoch: u16,
        serial_id: u32,
        roads_domain_hash: [u8; 16],
        gateway_x25519_pub: [u8; 32],
    ) -> Result<Self, RoadsWireError> {
        if serial_id == 0 {
            return Err(RoadsWireError::InvalidPrincipalUidForRole);
        }
        let node_id = crypto::noise_ik::node_id_from_pubkey(crypto, &gateway_x25519_pub);
        Ok(Self {
            cert_flags: CertFlags::NODE.bits(), // 0x01 exact; principal_uid MUST be 0
            valid_from_epoch,
            expires_epoch,
            issuer_key_id,
            serial_id,
            principal_uid: 0,
            roads_claims_mask: 0,
            roads_domain_hash,
            node_id,
            static_x25519_pub: gateway_x25519_pub,
        })
    }

    /// Serializes bytes `[0..88]` of `MeshCert` for single-operator or FROST signing.
    pub fn to_tbs_bytes(&self) -> Result<[u8; 88], RoadsWireError> {
        if (self.cert_flags & CertFlags::AUTHORITY.bits()) != 0 {
            return Err(RoadsWireError::AuthorityFlagForbiddenOnRoads);
        }
        let mut tbs = [0u8; 88];
        tbs[0] = 0x01; // MESH_CERT_VERSION
        tbs[1] = self.cert_flags & !CertFlags::AUTHORITY.bits();
        tbs[2..4].copy_from_slice(&self.valid_from_epoch.to_le_bytes());
        tbs[4..6].copy_from_slice(&self.expires_epoch.to_le_bytes());
        tbs[6..8].copy_from_slice(&self.issuer_key_id.to_le_bytes());
        tbs[8..12].copy_from_slice(&self.serial_id.to_le_bytes());
        tbs[12..16].copy_from_slice(&self.principal_uid.to_le_bytes());
        tbs[16..24].copy_from_slice(&self.roads_claims_mask.to_le_bytes());
        tbs[24..40].copy_from_slice(&self.roads_domain_hash);
        tbs[40..56].copy_from_slice(&self.node_id);
        tbs[56..88].copy_from_slice(&self.static_x25519_pub);
        Ok(tbs)
    }

    /// Combines the 88-byte TBS body and 64-byte Ed25519/FROST signature into a 152-byte `MeshCert`.
    pub fn finalize_cert(&self, signature: &[u8; 64]) -> Result<[u8; MESH_CERT_LEN], RoadsWireError> {
        let tbs = self.to_tbs_bytes()?;
        let mut raw = [0u8; MESH_CERT_LEN];
        raw[0..88].copy_from_slice(&tbs);
        raw[88..152].copy_from_slice(signature);
        Ok(raw)
    }
}

/// 500-byte `R9EB1` Enrollment Bundle returned to newly enrolled `roads` users.
pub fn encode_enroll_bundle(
    ca_kid: u16,
    ca_pub: &[u8; 32],
    user_cert_152: &[u8; MESH_CERT_LEN],
    arb_edge_cert_152: &[u8; MESH_CERT_LEN],
) -> [u8; ENROLL_BUNDLE_LEN] {
    let mut out = [0u8; ENROLL_BUNDLE_LEN];
    out[0..8].copy_from_slice(ENROLL_BUNDLE_MAGIC);
    out[8..10].copy_from_slice(&ca_kid.to_le_bytes());
    out[10..12].copy_from_slice(&BUNDLE_FLAG_HAS_EDGE_CERT.to_le_bytes());
    out[12..44].copy_from_slice(ca_pub);
    out[44..196].copy_from_slice(user_cert_152);
    // out[196..348] stays all-zero (`subca_cert` omitted under flat-leaf issuance invariant)
    out[348..500].copy_from_slice(arb_edge_cert_152);
    out
}

/// 56-byte Proof-of-Possession notification written by `arb01` `factotum` to `/mnt/enroll/pop_notify`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PopProofRecord {
    pub serial_id: u32,
    pub principal_uid: u32,
    pub proven_x25519_pub: [u8; 32],
    pub handshake_epoch: u16,
}

impl PopProofRecord {
    pub fn from_bytes(buf: &[u8]) -> Result<Self, RoadsWireError> {
        if buf.len() != POP_PROOF_LEN {
            return Err(RoadsWireError::InvalidLength);
        }
        if &buf[0..8] != POP_PROOF_MAGIC {
            return Err(RoadsWireError::BadMagicOrVersion);
        }
        let serial_id = u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]);
        let principal_uid = u32::from_le_bytes([buf[12], buf[13], buf[14], buf[15]]);
        let mut proven_x25519_pub = [0u8; 32];
        proven_x25519_pub.copy_from_slice(&buf[16..48]);
        let handshake_epoch = u16::from_le_bytes([buf[48], buf[49]]);
        Ok(Self {
            serial_id,
            principal_uid,
            proven_x25519_pub,
            handshake_epoch,
        })
    }

    pub fn to_bytes(&self) -> [u8; POP_PROOF_LEN] {
        let mut out = [0u8; POP_PROOF_LEN];
        out[0..8].copy_from_slice(POP_PROOF_MAGIC);
        out[8..12].copy_from_slice(&self.serial_id.to_le_bytes());
        out[12..16].copy_from_slice(&self.principal_uid.to_le_bytes());
        out[16..48].copy_from_slice(&self.proven_x25519_pub);
        out[48..50].copy_from_slice(&self.handshake_epoch.to_le_bytes());
        out
    }
}

/// 256-byte signed categorical service record projected under `/n/dom/<roads>/services/<class>/<inst>/`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SignedServiceRecord {
    pub gateway_cert_serial: u32,
    pub required_roads_claims: u64,
    pub published_epoch: u16,
    pub expires_epoch: u16,
    pub port: u16,
    pub roads_domain_hash: [u8; 16],
    pub member_domain_hash: [u8; 16],
    pub gateway_node_id: [u8; 16],
    pub res_class: String,
    pub res_instance: String,
    pub dial_endpoint: String,
    pub tags: String,
    pub ed25519_sig: [u8; 64],
}

impl SignedServiceRecord {
    pub fn to_tbs_192(&self) -> Result<[u8; 192], RoadsWireError> {
        let mut tbs = [0u8; 192];
        tbs[0..8].copy_from_slice(SERVICE_REC_MAGIC);
        tbs[8..10].copy_from_slice(&1u16.to_le_bytes());
        tbs[10..14].copy_from_slice(&self.gateway_cert_serial.to_le_bytes());
        tbs[14..22].copy_from_slice(&self.required_roads_claims.to_le_bytes());
        tbs[22..24].copy_from_slice(&self.published_epoch.to_le_bytes());
        tbs[24..26].copy_from_slice(&self.expires_epoch.to_le_bytes());
        tbs[26..28].copy_from_slice(&self.port.to_le_bytes());
        tbs[32..48].copy_from_slice(&self.roads_domain_hash);
        tbs[48..64].copy_from_slice(&self.member_domain_hash);
        tbs[64..80].copy_from_slice(&self.gateway_node_id);
        pack_fixed_utf8(&self.res_class, &mut tbs[80..96])?;
        pack_fixed_utf8(&self.res_instance, &mut tbs[96..112])?;
        pack_fixed_utf8(&self.dial_endpoint, &mut tbs[112..176])?;
        pack_fixed_utf8(&self.tags, &mut tbs[176..192])?;
        Ok(tbs)
    }

    pub fn build_sig_input(tbs_192: &[u8; 192]) -> [u8; 208] {
        let mut msg = [0u8; 208];
        msg[0..16].copy_from_slice(SERVICE_SIG_DOMAIN);
        msg[16..208].copy_from_slice(tbs_192);
        msg
    }

    pub fn to_bytes(&self) -> Result<[u8; SERVICE_REC_LEN], RoadsWireError> {
        let tbs = self.to_tbs_192()?;
        let mut raw = [0u8; SERVICE_REC_LEN];
        raw[0..192].copy_from_slice(&tbs);
        raw[192..256].copy_from_slice(&self.ed25519_sig);
        Ok(raw)
    }

    pub fn verify_from_bytes<V: Ed25519Verifier>(
        verifier: &V,
        roads_ca_pub: &[u8; 32],
        expected_roads_hash: &[u8; 16],
        raw: &[u8],
    ) -> Result<Self, RoadsWireError> {
        if raw.len() != SERVICE_REC_LEN {
            return Err(RoadsWireError::InvalidLength);
        }
        if &raw[0..8] != SERVICE_REC_MAGIC || u16::from_le_bytes([raw[8], raw[9]]) != 1 {
            return Err(RoadsWireError::BadMagicOrVersion);
        }
        let mut tbs = [0u8; 192];
        tbs.copy_from_slice(&raw[0..192]);
        let mut sig = [0u8; 64];
        sig.copy_from_slice(&raw[192..256]);

        let sig_msg = Self::build_sig_input(&tbs);
        if !verifier.verify_ed25519(roads_ca_pub, &sig_msg, &sig) {
            return Err(RoadsWireError::SignatureInvalid);
        }

        let mut roads_domain_hash = [0u8; 16];
        roads_domain_hash.copy_from_slice(&raw[32..48]);
        if &roads_domain_hash != expected_roads_hash {
            return Err(RoadsWireError::SignatureInvalid);
        }
        let mut member_domain_hash = [0u8; 16];
        member_domain_hash.copy_from_slice(&raw[48..64]);
        let mut gateway_node_id = [0u8; 16];
        gateway_node_id.copy_from_slice(&raw[64..80]);

        Ok(Self {
            gateway_cert_serial: u32::from_le_bytes([raw[10], raw[11], raw[12], raw[13]]),
            required_roads_claims: u64::from_le_bytes([
                raw[14], raw[15], raw[16], raw[17], raw[18], raw[19], raw[20], raw[21],
            ]),
            published_epoch: u16::from_le_bytes([raw[22], raw[23]]),
            expires_epoch: u16::from_le_bytes([raw[24], raw[25]]),
            port: u16::from_le_bytes([raw[26], raw[27]]),
            roads_domain_hash,
            member_domain_hash,
            gateway_node_id,
            res_class: unpack_fixed_utf8(&raw[80..96])?,
            res_instance: unpack_fixed_utf8(&raw[96..112])?,
            dial_endpoint: unpack_fixed_utf8(&raw[112..176])?,
            tags: unpack_fixed_utf8(&raw[176..192])?,
            ed25519_sig: sig,
        })
    }
}

fn pack_fixed_utf8(src: &str, dst: &mut [u8]) -> Result<(), RoadsWireError> {
    let bytes = src.as_bytes();
    if bytes.len() > dst.len() || bytes.contains(&0) {
        return Err(RoadsWireError::MalformedUtf8Field);
    }
    dst.fill(0);
    dst[..bytes.len()].copy_from_slice(bytes);
    Ok(())
}

fn unpack_fixed_utf8(src: &[u8]) -> Result<String, RoadsWireError> {
    let end = src.iter().position(|&b| b == 0).unwrap_or(src.len());
    if src[end..].iter().any(|&b| b != 0) {
        return Err(RoadsWireError::MalformedUtf8Field);
    }
    core::str::from_utf8(&src[..end])
        .map(str::to_owned)
        .map_err(|_| RoadsWireError::MalformedUtf8Field)
}
```

---

### 5.2 Multi-Party Quorum & RFC 9591 FROST Ed25519 Arbitrator (`src/quorum_frost.rs`)

`quorum_frost.rs` coordinates the exact signing lifecycle across both deployment modes:
* **`SigningBackend::SingleOperator`:** Used on standalone `roads` roots where `arb01` holds a locally unsealed `r9nvram` signing key (`ScrubBytes<32>`). Optionally enforces an $m$-of-$n$ operator Ed25519 approval quorum before signing immediately in 1 step.
* **`SigningBackend::FrostThreshold` ($k$-of-$n$ RFC 9591 `FROST(Ed25519, SHA-512)`):** `arb01` holds **zero** private key material—only `PublicKeyPackage` (`verifying_key` = 32B `ca.pub` + `verifying_shares` for operators $1..=n$).
  1. **Proposal Creation:** `roadssrv` stages an immutable `ArbitrationProposal` (`UserEnrollment`, `GatewayRegistration`, `ServiceAnnouncement`, or `GlobalCrlRevocation`) keyed by a 16-byte `req_id` and freezes its exact To-Be-Signed (`tbs_payload`) bytes.
  2. **Round 1 (`/mnt/arb/pending/<req_hex>/round1_commit`):** Authenticated partner operators (verified via `SessionCaller { operator_id, principal_uid }`) write their 66-byte commitment (`operator_id_le[2] || hiding[32] || binding[32]`). Once $k$ distinct authorized operators commit, `roadssrv` freezes the signing set and constructs the deterministic RFC 9591 `SigningPackage`.
  3. **Round 2 (`/mnt/arb/pending/<req_hex>/round2_share`):** Those $k$ operators read `round2_package`, compute their partial signature `z_i` inside their own sovereign `factotum`, and write `operator_id_le[2] || share[32]`.
  4. **Cheater-Identifying Aggregation (`frost_ed25519::aggregate`):** `roadssrv` verifies every share against the operator's `VerifyingShare` `Y_i` (pinpointing and logging any faulty or malicious operator share immediately!) and emits a standard 64-byte Ed25519 signature `[u8; 64]` over `tbs_payload`.

```rust
// sys/src/libstd_r9/examples/roadssrv/src/quorum_frost.rs
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use crypto::lane::ScrubBytes;
use frost_ed25519 as frost;

use crate::types::{SignedServiceRecord, UnsignedRoadsCert};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProposalAction {
    IssueUserCert {
        ticket_id: [u8; 16],
        applicant_handle: String,
        cert: UnsignedRoadsCert,
    },
    RegisterDomainGateway {
        member_domain: String,
        gateway_name: String,
        endpoints: Vec<String>,
        cert: UnsignedRoadsCert,
    },
    PublishDomainService {
        member_domain: String,
        record: SignedServiceRecord,
    },
    GlobalRevoke {
        add_serials: Vec<u32>,
        add_uids: Vec<u32>,
        reason: String,
        new_crl_seq: u64,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CeremonyPhase {
    AwaitingRound1Commitments,
    AwaitingRound2Shares,
    Completed,
    AbortedCheatingShare { culprit_operator_id: u16 },
    Expired,
}

#[derive(Debug, Eq, PartialEq)]
pub enum QuorumError {
    UnauthorizedOperator,
    ProposalNotFound,
    InvalidCeremonyPhase,
    DuplicateOperatorSubmission,
    OperatorNotInFrozenRound1Set,
    MalformedCommitmentBytes,
    MalformedSignatureShareBytes,
    FrostAggregationFailed { culprit_operator_id: Option<u16> },
}

/// Maps an authenticated 9P2000.aead caller `(provider_slot, principal_uid)` to a partner operator slot `1..=n`.
#[derive(Clone, Debug)]
pub struct PartnerOperatorInfo {
    pub operator_id: u16,          // 1-based FROST Identifier (1..=n)
    pub partner_domain: String,    // e.g., "acme.r9", "foundry.r9"
    pub bound_roads_uid: u32,      // Authenticated operator UID
}

pub trait SingleEd25519Signer {
    fn sign_ed25519(&self, sk: &ScrubBytes<32>, msg: &[u8]) -> [u8; 64];
}

pub enum SigningBackend<S: SingleEd25519Signer> {
    /// Single-operator mode (optional `min_approvals` operator vote gate + local NVRAM key).
    SingleOperator {
        signer: S,
        secret_key: ScrubBytes<32>,
        ca_pub: [u8; 32],
        min_approvals: usize,
    },
    /// Zero-master-key-residency RFC 9591 FROST(Ed25519, SHA-512) k-of-n threshold arbitrator.
    FrostThreshold {
        threshold: usize,
        pubkey_package: frost::keys::PublicKeyPackage,
        ca_pub: [u8; 32],
    },
}

pub struct PendingCeremony {
    pub req_id: [u8; 16],
    pub created_ms: u64,
    pub expires_ms: u64,
    pub action: ProposalAction,
    /// Exact bytes signed by Ed25519 / FROST (88B MeshCert TBS, 208B Service sig msg, or CRL TBS).
    pub tbs_message: Vec<u8>,
    pub phase: CeremonyPhase,
    pub single_mode_approvals: BTreeSet<u16>,
    pub r1_commitments: BTreeMap<frost::Identifier, frost::round1::SigningCommitments>,
    pub r1_operator_ids: BTreeSet<u16>,
    pub signing_package: Option<frost::SigningPackage>,
    pub r2_shares: BTreeMap<frost::Identifier, frost::round2::SignatureShare>,
    pub final_signature: Option<[u8; 64]>,
}

pub struct ArbitrationCoordinator<S: SingleEd25519Signer> {
    pub ca_kid: u16,
    pub backend: SigningBackend<S>,
    pub operators_by_uid: BTreeMap<u32, PartnerOperatorInfo>,
    pub ceremonies: BTreeMap<[u8; 16], PendingCeremony>,
}

impl<S: SingleEd25519Signer> ArbitrationCoordinator<S> {
    pub fn ca_pub(&self) -> [u8; 32] {
        match &self.backend {
            SigningBackend::SingleOperator { ca_pub, .. } => *ca_pub,
            SigningBackend::FrostThreshold { ca_pub, .. } => *ca_pub,
        }
    }

    /// Stages a new proposal. In `SingleOperator` mode with `min_approvals == 0` (automated
    /// ticket claim), signs immediately in-memory and returns `Some([u8; 64])`.
    pub fn submit_proposal(
        &mut self,
        req_id: [u8; 16],
        now_ms: u64,
        ttl_ms: u64,
        action: ProposalAction,
        tbs_message: Vec<u8>,
    ) -> Option<[u8; 64]> {
        if let SigningBackend::SingleOperator {
            signer,
            secret_key,
            min_approvals: 0,
            ..
        } = &self.backend
        {
            let sig = signer.sign_ed25519(secret_key, &tbs_message);
            self.ceremonies.insert(
                req_id,
                PendingCeremony {
                    req_id,
                    created_ms: now_ms,
                    expires_ms: now_ms.saturating_add(ttl_ms),
                    action,
                    tbs_message,
                    phase: CeremonyPhase::Completed,
                    single_mode_approvals: BTreeSet::new(),
                    r1_commitments: BTreeMap::new(),
                    r1_operator_ids: BTreeSet::new(),
                    signing_package: None,
                    r2_shares: BTreeMap::new(),
                    final_signature: Some(sig),
                },
            );
            return Some(sig);
        }

        self.ceremonies.insert(
            req_id,
            PendingCeremony {
                req_id,
                created_ms: now_ms,
                expires_ms: now_ms.saturating_add(ttl_ms),
                action,
                tbs_message,
                phase: CeremonyPhase::AwaitingRound1Commitments,
                single_mode_approvals: BTreeSet::new(),
                r1_commitments: BTreeMap::new(),
                r1_operator_ids: BTreeSet::new(),
                signing_package: None,
                r2_shares: BTreeMap::new(),
                final_signature: None,
            },
        );
        None
    }

    /// Single-operator quorum approval vote (`/mnt/arb/pending/<req_hex>/approve`).
    pub fn record_single_mode_vote(
        &mut self,
        caller_uid: u32,
        req_id: &[u8; 16],
    ) -> Result<Option<[u8; 64]>, QuorumError> {
        let op = self
            .operators_by_uid
            .get(&caller_uid)
            .ok_or(QuorumError::UnauthorizedOperator)?;
        let c = self
            .ceremonies
            .get_mut(req_id)
            .ok_or(QuorumError::ProposalNotFound)?;
        if c.phase != CeremonyPhase::AwaitingRound1Commitments {
            return Err(QuorumError::InvalidCeremonyPhase);
        }
        if !c.single_mode_approvals.insert(op.operator_id) {
            return Err(QuorumError::DuplicateOperatorSubmission);
        }

        if let SigningBackend::SingleOperator {
            signer,
            secret_key,
            min_approvals,
            ..
        } = &self.backend
        {
            if c.single_mode_approvals.len() >= *min_approvals {
                let sig = signer.sign_ed25519(secret_key, &c.tbs_message);
                c.phase = CeremonyPhase::Completed;
                c.final_signature = Some(sig);
                return Ok(Some(sig));
            }
        }
        Ok(None)
    }

    /// FROST Round 1: Partner operator writes serialized `SigningCommitments` to `round1_commit`.
    /// Freezes the `SigningPackage` automatically as soon as `k` distinct partner operators commit.
    pub fn submit_frost_round1(
        &mut self,
        caller_uid: u32,
        req_id: &[u8; 16],
        commitment_bytes: &[u8],
    ) -> Result<CeremonyPhase, QuorumError> {
        let op = self
            .operators_by_uid
            .get(&caller_uid)
            .ok_or(QuorumError::UnauthorizedOperator)?;
        let threshold = match &self.backend {
            SigningBackend::FrostThreshold { threshold, .. } => *threshold,
            SigningBackend::SingleOperator { .. } => return Err(QuorumError::InvalidCeremonyPhase),
        };

        let c = self
            .ceremonies
            .get_mut(req_id)
            .ok_or(QuorumError::ProposalNotFound)?;
        if c.phase != CeremonyPhase::AwaitingRound1Commitments {
            return Err(QuorumError::InvalidCeremonyPhase);
        }

        let frost_id = frost::Identifier::try_from(op.operator_id)
            .map_err(|_| QuorumError::UnauthorizedOperator)?;
        if c.r1_commitments.contains_key(&frost_id) {
            return Err(QuorumError::DuplicateOperatorSubmission);
        }

        let commitment = frost::round1::SigningCommitments::deserialize(commitment_bytes)
            .map_err(|_| QuorumError::MalformedCommitmentBytes)?;
        c.r1_commitments.insert(frost_id, commitment);
        c.r1_operator_ids.insert(op.operator_id);

        if c.r1_commitments.len() == threshold {
            let pkg = frost::SigningPackage::new(c.r1_commitments.clone(), &c.tbs_message);
            c.signing_package = Some(pkg);
            c.phase = CeremonyPhase::AwaitingRound2Shares;
        }
        Ok(c.phase)
    }

    /// Exports the frozen Round-2 `SigningPackage` for `/mnt/arb/pending/<req_hex>/round2_package`.
    pub fn export_round2_package(&self, req_id: &[u8; 16]) -> Result<Vec<u8>, QuorumError> {
        let c = self
            .ceremonies
            .get(req_id)
            .ok_or(QuorumError::ProposalNotFound)?;
        let pkg = c
            .signing_package
            .as_ref()
            .ok_or(QuorumError::InvalidCeremonyPhase)?;
        pkg.serialize()
            .map_err(|_| QuorumError::InvalidCeremonyPhase)
    }

    /// FROST Round 2: Partner operator writes serialized `SignatureShare` to `round2_share`.
    /// Upon collecting all `k` shares, verifies shares against `PublicKeyPackage` and returns
    /// the standard 64-byte Ed25519 group signature `[u8; 64]`.
    pub fn submit_frost_round2(
        &mut self,
        caller_uid: u32,
        req_id: &[u8; 16],
        share_bytes: &[u8],
    ) -> Result<Option<[u8; 64]>, QuorumError> {
        let op = self
            .operators_by_uid
            .get(&caller_uid)
            .ok_or(QuorumError::UnauthorizedOperator)?;
        let (threshold, pubkey_pkg) = match &self.backend {
            SigningBackend::FrostThreshold {
                threshold,
                pubkey_package,
                ..
            } => (*threshold, pubkey_package),
            SigningBackend::SingleOperator { .. } => return Err(QuorumError::InvalidCeremonyPhase),
        };

        let c = self
            .ceremonies
            .get_mut(req_id)
            .ok_or(QuorumError::ProposalNotFound)?;
        if c.phase != CeremonyPhase::AwaitingRound2Shares {
            return Err(QuorumError::InvalidCeremonyPhase);
        }
        if !c.r1_operator_ids.contains(&op.operator_id) {
            return Err(QuorumError::OperatorNotInFrozenRound1Set);
        }

        let frost_id = frost::Identifier::try_from(op.operator_id)
            .map_err(|_| QuorumError::UnauthorizedOperator)?;
        if c.r2_shares.contains_key(&frost_id) {
            return Err(QuorumError::DuplicateOperatorSubmission);
        }

        let share = frost::round2::SignatureShare::deserialize(share_bytes)
            .map_err(|_| QuorumError::MalformedSignatureShareBytes)?;
        c.r2_shares.insert(frost_id, share);

        if c.r2_shares.len() < threshold {
            return Ok(None);
        }

        let signing_pkg = c
            .signing_package
            .as_ref()
            .ok_or(QuorumError::InvalidCeremonyPhase)?;

        match frost::aggregate(signing_pkg, &c.r2_shares, pubkey_pkg) {
            Ok(group_sig) => {
                let serialized = group_sig
                    .serialize()
                    .map_err(|_| QuorumError::FrostAggregationFailed {
                        culprit_operator_id: None,
                    })?;
                let mut sig64 = [0u8; 64];
                sig64.copy_from_slice(&serialized[..64]);
                c.phase = CeremonyPhase::Completed;
                c.final_signature = Some(sig64);
                Ok(Some(sig64))
            }
            Err(frost::Error::InvalidSignatureShare { culprit }) => {
                // Map culprit Identifier back to 1..=n operator_id for audit logging
                let culprit_u16 = c.r1_operator_ids.iter().copied().find(|&oid| {
                    frost::Identifier::try_from(oid).ok() == Some(culprit)
                });
                c.phase = CeremonyPhase::AbortedCheatingShare {
                    culprit_operator_id: culprit_u16.unwrap_or(0),
                };
                Err(QuorumError::FrostAggregationFailed {
                    culprit_operator_id: culprit_u16,
                })
            }
            Err(_) => Err(QuorumError::FrostAggregationFailed {
                culprit_operator_id: None,
            }),
        }
    }
}
```

---

### 5.3 Atomic Ticket Burn, `PENDING_POP` Handshake Tracker & Pairwise Vault (`src/pop_registry.rs`)

`pop_registry.rs` closes two subtle internet-scale vulnerabilities from `R9-ROADS-01` Section 4:
1. **Anti-Key-Squatting (`PENDING_POP` $\to$ `ACTIVE` or Auto-Revoke):** When a certificate is signed for a user's `static_x25519_pub`, `roadssrv` records its `serial_id` in `PendingPopEntry` with a bounded deadline (default: 15 minutes).
   * When the user mounts `arb01` over `9P2000.aead`, `arb01`'s `factotum` completes `Noise_IKpsk2` `Msg1` (`es` and `ss` Diffie-Hellman proof of `!priv`) and writes the 56-byte `PopProofRecord` to `/mnt/enroll/pop_notify`. `verify_and_activate_pop` checks constant-time equality against `expected_x25519_pub` and transitions the serial to `ACTIVE`.
   * If a squatter pasted someone else's public key into an enrollment portal, the squatter cannot complete `Msg1`. When `sweep_expired_pending_pop` runs, `roadssrv` **revokes only the squatted `serial_id` in `revoked.roar`**—never revoking `principal_uid`—so the legitimate applicant can re-claim cleanly without losing their `roads_uid`.
2. **Pairwise Unlinkable Sub-Certificate Vault (`Mode 2` Privacy):** When an `ACTIVE` Tier-1 user writes a fresh per-destination `pairwise_x25519_pub[32]` to `/mnt/enroll/issue_pairwise`, `roadssrv` allocates a fresh `serial_id` with `principal_uid = 0` (`UnsignedRoadsCert::new_user(..., is_pairwise_anonymous_uid = true)`), preserving cross-domain unlinkability across visited servers while recording `master_roads_uid -> BTreeSet<u32>` (backed on disk by an AEAD-sealed Roaring Bitmap) so revoking `master_roads_uid` sweeps **all** of that user's pairwise serials into `revoked.roar` in one atomic batch.

```rust
// sys/src/libstd_r9/examples/roadssrv/src/pop_registry.rs
#![forbid(unsafe_code)]

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use crypto::cert::MESH_CERT_LEN;
use crypto::lane::{AeadPrimitives, ScrubBytes};

use crate::types::{PopProofRecord, UnsignedRoadsCert};

pub const DEFAULT_POP_WINDOW_MS: u64 = 15 * 60 * 1_000; // 15 minutes

#[derive(Clone, Debug)]
pub struct StagedInviteTicket {
    pub ticket_id: [u8; 16],
    pub ticket_secret: ScrubBytes<32>,
    pub assigned_roads_uid: u32,
    pub granted_claims_mask: u64,
    pub expires_ms: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SerialLifecycle {
    PendingPop,
    Active,
    ExpiredSquatted,
    Revoked,
}

#[derive(Clone, Debug)]
pub struct IssuedUserRecord {
    pub serial_id: u32,
    pub master_roads_uid: u32,
    pub is_pairwise: bool,
    pub expected_x25519_pub: [u8; 32],
    pub claims_mask: u64,
    pub signed_cert_bytes: [u8; MESH_CERT_LEN],
    pub pop_deadline_ms: u64,
    pub state: SerialLifecycle,
}

#[derive(Debug, Eq, PartialEq)]
pub enum PopError {
    TicketNotFoundOrBurned,
    TicketExpired,
    TicketMacMismatch,
    SerialNotFound,
    PublicKeyMismatch,
    CallerNotActiveMasterIdentity,
}

pub struct PopAndPairwiseRegistry {
    next_serial_id: u32,
    /// Single-use tickets (removed atomically on first valid MAC verification).
    tickets: BTreeMap<[u8; 16], StagedInviteTicket>,
    /// All issued user & pairwise certificates indexed by `serial_id`.
    by_serial: BTreeMap<u32, IssuedUserRecord>,
    /// Min-heap of `(pop_deadline_ms, serial_id)` for O(1) expiry checks.
    pop_expiry_heap: BinaryHeap<Reverse<(u64, u32)>>,
    /// Encrypted vault index mapping `master_roads_uid -> {all active + pairwise serial_ids}`.
    serials_by_master_uid: BTreeMap<u32, BTreeSet<u32>>,
}

impl PopAndPairwiseRegistry {
    pub fn new(starting_serial: u32) -> Self {
        Self {
            next_serial_id: starting_serial.max(1000),
            tickets: BTreeMap::new(),
            by_serial: BTreeMap::new(),
            pop_expiry_heap: BinaryHeap::new(),
            serials_by_master_uid: BTreeMap::new(),
        }
    }

    pub fn alloc_serial(&mut self) -> u32 {
        let s = self.next_serial_id;
        self.next_serial_id = self.next_serial_id.checked_add(1).expect("u32 serial space exhausted");
        s
    }

    pub fn stage_ticket(&mut self, ticket: StagedInviteTicket) {
        self.tickets.insert(ticket.ticket_id, ticket);
    }

    /// Atomically verifies and burns an 80-byte `ClaimRequest` (`ticket_id[16] || pub[32] || nonce[16] || mac[16]`).
    /// Prevents TOCTOU double-claims and brute-force timing probes.
    pub fn verify_and_burn_ticket<C: AeadPrimitives>(
        &mut self,
        crypto: &C,
        claim_req_80: &[u8; 80],
        now_ms: u64,
    ) -> Result<(u32, u64, [u8; 32]), PopError> {
        let mut ticket_id = [0u8; 16];
        ticket_id.copy_from_slice(&claim_req_80[0..16]);

        let Some(ticket) = self.tickets.get(&ticket_id) else {
            return Err(PopError::TicketNotFoundOrBurned);
        };
        if now_ms > ticket.expires_ms {
            self.tickets.remove(&ticket_id);
            return Err(PopError::TicketExpired);
        }

        // Verify 16-byte truncated Keyed BLAKE3 authenticator over `ticket_id[16] || pub[32] || nonce[16]`
        let full_mac = crypto.keyed_blake3(
            ticket.ticket_secret.expose(),
            b"r9 ticket claim",
            &claim_req_80[0..64],
        );
        if !crypto.ct_eq(&full_mac[0..16], &claim_req_80[64..80]) {
            return Err(PopError::TicketMacMismatch);
        }

        // Single-winner burn: remove & drop `ScrubBytes<32>` immediately
        let burned = self.tickets.remove(&ticket_id).ok_or(PopError::TicketNotFoundOrBurned)?;
        let mut applicant_x25519_pub = [0u8; 32];
        applicant_x25519_pub.copy_from_slice(&claim_req_80[16..48]);

        Ok((
            burned.assigned_roads_uid,
            burned.granted_claims_mask,
            applicant_x25519_pub,
        ))
    }

    /// Registers a newly signed user or pairwise certificate in `PENDING_POP`.
    pub fn record_issued_pending_pop(
        &mut self,
        master_roads_uid: u32,
        is_pairwise: bool,
        unsigned: &UnsignedRoadsCert,
        signed_cert_bytes: [u8; MESH_CERT_LEN],
        now_ms: u64,
        pop_window_ms: u64,
    ) {
        let deadline = now_ms.saturating_add(pop_window_ms);
        let rec = IssuedUserRecord {
            serial_id: unsigned.serial_id,
            master_roads_uid,
            is_pairwise,
            expected_x25519_pub: unsigned.static_x25519_pub,
            claims_mask: unsigned.roads_claims_mask,
            signed_cert_bytes,
            pop_deadline_ms: deadline,
            state: SerialLifecycle::PendingPop,
        };
        self.by_serial.insert(unsigned.serial_id, rec);
        self.pop_expiry_heap
            .push(Reverse((deadline, unsigned.serial_id)));
        self.serials_by_master_uid
            .entry(master_roads_uid)
            .or_default()
            .insert(unsigned.serial_id);
    }

    /// Processes `/mnt/enroll/pop_notify` from `arb01` `factotum` on the user's first 1-RTT
    /// `Noise_IKpsk2` handshake, flipping `PENDING_POP -> ACTIVE`.
    pub fn verify_and_activate_pop<C: AeadPrimitives>(
        &mut self,
        crypto: &C,
        proof: &PopProofRecord,
    ) -> Result<u32, PopError> {
        let rec = self
            .by_serial
            .get_mut(&proof.serial_id)
            .ok_or(PopError::SerialNotFound)?;

        if !crypto.ct_eq(&rec.expected_x25519_pub, &proof.proven_x25519_pub) {
            return Err(PopError::PublicKeyMismatch);
        }

        if rec.state == SerialLifecycle::PendingPop {
            rec.state = SerialLifecycle::Active;
        }
        Ok(rec.master_roads_uid)
    }

    /// Sweeps `PENDING_POP` certificates that missed their handshake proof-of-possession window.
    /// Returns ONLY the expired `serial_id` list for `revoked.roar` (preserving `master_roads_uid`!).
    pub fn sweep_expired_pending_pop(&mut self, now_ms: u64) -> Vec<u32> {
        let mut expired_serials = Vec::new();
        while let Some(&Reverse((deadline, serial))) = self.pop_expiry_heap.peek() {
            if deadline > now_ms {
                break;
            }
            self.pop_expiry_heap.pop();
            if let Some(rec) = self.by_serial.get_mut(&serial) {
                if rec.state == SerialLifecycle::PendingPop {
                    rec.state = SerialLifecycle::ExpiredSquatted;
                    expired_serials.push(serial);
                }
            }
        }
        expired_serials
    }

    /// Validates that an authenticated caller holds at least one `ACTIVE` master credential
    /// before minting a Mode-2 unlinkable pairwise sub-ticket (`principal_uid = 0`).
    pub fn validate_pairwise_requester(&self, caller_roads_uid: u32, caller_serial: u32) -> Result<u64, PopError> {
        let rec = self
            .by_serial
            .get(&caller_serial)
            .ok_or(PopError::CallerNotActiveMasterIdentity)?;
        if rec.master_roads_uid != caller_roads_uid
            || rec.is_pairwise
            || rec.state != SerialLifecycle::Active
        {
            return Err(PopError::CallerNotActiveMasterIdentity);
        }
        Ok(rec.claims_mask)
    }

    /// Collects every `serial_id` (both accountable Mode-1 and unlinkable Mode-2 pairwise serials)
    /// tied to `master_roads_uid` so revoking a user cuts off all pairwise tickets simultaneously.
    pub fn collect_all_serials_for_uid_revocation(&mut self, master_roads_uid: u32) -> Vec<u32> {
        let Some(set) = self.serials_by_master_uid.get(&master_roads_uid) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(set.len());
        for &s in set {
            if let Some(rec) = self.by_serial.get_mut(&s) {
                rec.state = SerialLifecycle::Revoked;
            }
            out.push(s);
        }
        out
    }
}
```

---

### 5.4 Domain Public Gateway Registry & `/n/dom/<roads>/services/` Publisher (`src/gateway_dir.rs`)

`gateway_dir.rs` manages `/n/dom/<roads>/domains/` and `/n/dom/<roads>/services/`. Every wide-area `SignedServiceRecord` binds to the hosting domain's `gateway_cert_serial`, ensuring that if a domain's gateway certificate is revoked in `revoked.roar`, all of its categorical service announcements are pruned atomically from `/n/dom/<roads>/services/`.

```rust
// sys/src/libstd_r9/examples/roadssrv/src/gateway_dir.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use crypto::cert::MESH_CERT_LEN;

use crate::types::{RoadsWireError, SignedServiceRecord};

#[derive(Clone, Debug)]
pub struct RegisteredGateway {
    pub member_domain: String,
    pub gateway_name: String,
    pub cert_serial: u32,
    pub node_id: [u8; 16],
    pub cert_bytes: [u8; MESH_CERT_LEN],
    pub endpoints: Vec<String>,
}

#[derive(Debug, Eq, PartialEq)]
pub enum DirectoryError {
    UnknownOrRevokedGatewaySerial(u32),
    GatewayDomainMismatch,
    InvalidPathComponent,
    Wire(RoadsWireError),
    Io(String),
}

pub struct GatewayAndServiceDirectory {
    pub dom_export_root: String, // e.g., "/n/dom/litho-jv.roads"
    /// Indexed by `gateway_cert_serial`.
    gateways_by_serial: BTreeMap<u32, RegisteredGateway>,
    /// Indexed by `(res_class, res_instance, "<member_domain>!<node_hex>")`.
    services: BTreeMap<(String, String, String), SignedServiceRecord>,
}

impl GatewayAndServiceDirectory {
    pub fn new(dom_export_root: String) -> Self {
        Self {
            dom_export_root,
            gateways_by_serial: BTreeMap::new(),
            services: BTreeMap::new(),
        }
    }

    /// Commits a co-signed `CertFlags::NODE` (`0x01`) domain public gateway certificate into
    /// `/n/dom/<roads>/domains/<member_domain>/<gateway_name>.cert` and `endpoints`.
    pub fn publish_gateway(&mut self, gw: RegisteredGateway) -> Result<(), DirectoryError> {
        validate_safe_component(&gw.member_domain)?;
        validate_safe_component(&gw.gateway_name)?;

        let dir = format!("{}/domains/{}", self.dom_export_root, gw.member_domain);
        fs::create_dir_all(&dir).map_err(|e| DirectoryError::Io(e.to_string()))?;

        let cert_path = format!("{dir}/{}.cert", gw.gateway_name);
        atomic_write(&cert_path, &gw.cert_bytes)?;

        let ep_body = format!("{}\n", gw.endpoints.join("\n"));
        let ep_path = format!("{dir}/endpoints");
        atomic_write(&ep_path, ep_body.as_bytes())?;

        self.gateways_by_serial.insert(gw.cert_serial, gw);
        Ok(())
    }

    /// Publishes a co-signed 256-byte `SignedServiceRecord` into
    /// `/n/dom/<roads>/services/<res_class>/<res_instance>/<member_domain>!<node_hex>`.
    pub fn publish_service(
        &mut self,
        member_domain: &str,
        rec: SignedServiceRecord,
    ) -> Result<(), DirectoryError> {
        validate_safe_component(member_domain)?;
        validate_safe_component(&rec.res_class)?;
        validate_safe_component(&rec.res_instance)?;

        let gw = self
            .gateways_by_serial
            .get(&rec.gateway_cert_serial)
            .ok_or(DirectoryError::UnknownOrRevokedGatewaySerial(rec.gateway_cert_serial))?;

        if gw.member_domain != member_domain || gw.node_id != rec.gateway_node_id {
            return Err(DirectoryError::GatewayDomainMismatch);
        }

        let raw = rec.to_bytes().map_err(DirectoryError::Wire)?;
        let svc_dir = format!(
            "{}/services/{}/{}",
            self.dom_export_root, rec.res_class, rec.res_instance
        );
        fs::create_dir_all(&svc_dir).map_err(|e| DirectoryError::Io(e.to_string()))?;

        let entry_name = format!("{}!{}", member_domain, hex_encode_16(&rec.gateway_node_id));
        let full_path = format!("{svc_dir}/{entry_name}");
        atomic_write(&full_path, &raw)?;

        self.services
            .insert((rec.res_class.clone(), rec.res_instance.clone(), entry_name), rec);
        Ok(())
    }

    /// Automatically prunes any `/n/dom/<roads>/services/...` entries backed by a revoked gateway serial.
    pub fn prune_revoked_gateway_services(&mut self, revoked_serials: &[u32]) {
        for &s in revoked_serials {
            self.gateways_by_serial.remove(&s);
        }
        let to_remove: Vec<(String, String, String)> = self
            .services
            .iter()
            .filter(|(_, rec)| revoked_serials.contains(&rec.gateway_cert_serial))
            .map(|(k, _)| k.clone())
            .collect();

        for key in to_remove {
            self.services.remove(&key);
            let path = format!(
                "{}/services/{}/{}/{}",
                self.dom_export_root, key.0, key.1, key.2
            );
            let _ = fs::remove_file(&path);
        }
    }
}

fn validate_safe_component(s: &str) -> Result<(), DirectoryError> {
    if s.is_empty()
        || s == "."
        || s == ".."
        || s.contains('/')
        || s.contains('\0')
        || s.contains('!')
    {
        return Err(DirectoryError::InvalidPathComponent);
    }
    Ok(())
}

pub(crate) fn atomic_write(path: &str, data: &[u8]) -> Result<(), DirectoryError> {
    let tmp = format!("{path}.tmp");
    {
        let mut f = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&tmp)
            .map_err(|e| DirectoryError::Io(e.to_string()))?;
        f.write_all(data)
            .map_err(|e| DirectoryError::Io(e.to_string()))?;
        f.flush().map_err(|e| DirectoryError::Io(e.to_string()))?;
    }
    if Path::new(&tmp).exists() {
        fs::rename(&tmp, path).map_err(|e| DirectoryError::Io(e.to_string()))?;
    }
    Ok(())
}

fn hex_encode_16(bytes: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(32);
    for &b in bytes {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 0x0f) as usize] as char);
    }
    s
}
```

---

### 5.5 Monotonic `SignedCrlHeader` + Roaring Bitmap CRL Publisher (`src/crl_publisher.rs`)

`crl_publisher.rs` maintains the authoritative `revoked_serials` and `revoked_principals` Roaring sets for the `roads` authority, builds the exact 80-byte To-Be-Signed `SignedCrlHeader` prefix (`144B` total header = `80B TBS + 64B Ed25519/FROST sig`), and atomically renames `revoked.roar.tmp` $\to$ `/n/dom/<roads>/revoked.roar` so `exportfs` dispatches `Tlease_revoke` (`134`) across `MeshLane::Control` to every subscribed domain mirror.

```rust
// sys/src/libstd_r9/examples/roadssrv/src/crl_publisher.rs
#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use crypto::lane::AeadPrimitives;

use crate::gateway_dir::{atomic_write, DirectoryError};

pub const CRL_HEADER_LEN: usize = 144;
pub const CRL_TBS_LEN: usize = 80;
pub const CRL_MAGIC: &[u8; 8] = b"R9CRL001";
pub const CRL_SIG_DOMAIN: &[u8; 14] = b"r9 crl hdr sig";

/// Trait over `ds::roaring::RoaringBitmap` deterministic serializer.
pub trait RoaringEncoder {
    fn encode_sorted_u32s(sorted_values: &[u32]) -> Vec<u8>;
}

pub struct StagedCrlUpdate {
    pub next_crl_seq: u64,
    pub tbs_80: [u8; CRL_TBS_LEN],
    pub sig_input_94: [u8; 94],
    pub body_bytes: Vec<u8>,
}

pub struct RoadsCrlPublisher {
    pub roads_domain_hash: [u8; 16],
    pub issuer_kid: u16,
    pub crl_seq: u64,
    pub min_valid_epoch: u16,
    pub crl_out_path: String, // e.g., "/n/dom/litho-jv.roads/revoked.roar"
    revoked_serials: BTreeSet<u32>,
    revoked_uids: BTreeSet<u32>,
}

impl RoadsCrlPublisher {
    pub fn new(roads_domain_hash: [u8; 16], issuer_kid: u16, crl_out_path: String) -> Self {
        Self {
            roads_domain_hash,
            issuer_kid,
            crl_seq: 0,
            min_valid_epoch: 1,
            crl_out_path,
            revoked_serials: BTreeSet::new(),
            revoked_uids: BTreeSet::new(),
        }
    }

    pub fn is_serial_revoked(&self, serial: u32) -> bool {
        self.revoked_serials.contains(&serial)
    }

    /// Stages a monotonic `crl_seq + 1` Roaring Bitmap CRL update for single-operator or
    /// k-of-n FROST co-signing.
    pub fn stage_revocation<C: AeadPrimitives, R: RoaringEncoder>(
        &self,
        crypto: &C,
        add_serials: &[u32],
        add_uids: &[u32],
    ) -> StagedCrlUpdate {
        let mut next_serials = self.revoked_serials.clone();
        for &s in add_serials {
            if s != 0 {
                next_serials.insert(s);
            }
        }
        let mut next_uids = self.revoked_uids.clone();
        for &u in add_uids {
            if u != 0 {
                next_uids.insert(u);
            }
        }

        let serial_vec: Vec<u32> = next_serials.into_iter().collect();
        let uid_vec: Vec<u32> = next_uids.into_iter().collect();

        let serials_roar = R::encode_sorted_u32s(&serial_vec);
        let uids_roar = R::encode_sorted_u32s(&uid_vec);

        let mut body_bytes = Vec::with_capacity(serials_roar.len() + uids_roar.len());
        body_bytes.extend_from_slice(&serials_roar);
        body_bytes.extend_from_slice(&uids_roar);

        let body_digest = crypto::blake3_hash_with_prefix(b"r9 crl body v1", &body_bytes);
        let _ = crypto; // Keeps trait symmetry with `SignedCrlHeader::decode_and_verify`

        let next_seq = self.crl_seq.saturating_add(1);
        let serials_len_u32 = u32::try_from(serials_roar.len()).expect("CRL serial bitmap > 4GiB");
        let uids_len_u32 = u32::try_from(uids_roar.len()).expect("CRL uid bitmap > 4GiB");

        let mut tbs_80 = [0u8; CRL_TBS_LEN];
        tbs_80[0..8].copy_from_slice(CRL_MAGIC);
        tbs_80[8..10].copy_from_slice(&1u16.to_le_bytes()); // version = 1
        tbs_80[10..12].copy_from_slice(&self.issuer_kid.to_le_bytes());
        tbs_80[12..14].copy_from_slice(&self.min_valid_epoch.to_le_bytes());
        tbs_80[14..16].copy_from_slice(&0u16.to_le_bytes());
        tbs_80[16..24].copy_from_slice(&next_seq.to_le_bytes());
        tbs_80[24..40].copy_from_slice(&self.roads_domain_hash);
        tbs_80[40..44].copy_from_slice(&serials_len_u32.to_le_bytes());
        tbs_80[44..48].copy_from_slice(&uids_len_u32.to_le_bytes());
        tbs_80[48..80].copy_from_slice(&body_digest);

        let mut sig_input_94 = [0u8; 94];
        sig_input_94[0..14].copy_from_slice(CRL_SIG_DOMAIN);
        sig_input_94[14..94].copy_from_slice(&tbs_80);

        StagedCrlUpdate {
            next_crl_seq: next_seq,
            tbs_80,
            sig_input_94,
            body_bytes,
        }
    }

    /// Finalizes and atomically writes `/n/dom/<roads>/revoked.roar` once the 64-byte
    /// single-operator or FROST signature completes, triggering `QTLEASED` `Tlease_revoke` push.
    pub fn commit_signed_crl(
        &mut self,
        staged: StagedCrlUpdate,
        add_serials: &[u32],
        add_uids: &[u32],
        signature_64: &[u8; 64],
    ) -> Result<u64, DirectoryError> {
        let mut full = Vec::with_capacity(CRL_HEADER_LEN + staged.body_bytes.len());
        full.extend_from_slice(&staged.tbs_80);
        full.extend_from_slice(signature_64);
        full.extend_from_slice(&staged.body_bytes);

        atomic_write(&self.crl_out_path, &full)?;

        for &s in add_serials {
            if s != 0 {
                self.revoked_serials.insert(s);
            }
        }
        for &u in add_uids {
            if u != 0 {
                self.revoked_uids.insert(u);
            }
        }
        self.crl_seq = staged.next_crl_seq;
        Ok(self.crl_seq)
    }
}
```

---

## 6. Operational Co-Signing Workflow (`arb01.litho-jv.roads`)

Below is the end-to-end 2-of-2 B2B arbitration ceremony when `acme.r9` and `foundry.r9` co-operate `arb01.litho-jv.roads` to onboard a foundry engineer and register `foundry.r9`'s public `exportfs` gateway:

```rc
#!/bin/rc
# Step 1 (On arb01): Propose `foundry.r9` public gateway & service announcement
mount -c /net/tcp!arb01.litho-jv.roads!564 /mnt/arb

echo 'propose-gateway dom=foundry.r9 gw=edge01 pub=7a91c0... ep=tcp!edge.foundry.com!564' \
    > /mnt/arb/propose
# -> Creates /mnt/arb/pending/4f81a90c22e1b7049910aa320019c8e1/

# Step 2 (Acme Operator on cpu01.acme.r9): Inspect manifest & submit FROST Round-1 commitment
req=4f81a90c22e1b7049910aa320019c8e1
cat /mnt/arb/pending/$req/manifest
domctl frost-r1 --vault /mnt/factotum --kid 1 \
    --out-commit /mnt/arb/pending/$req/round1_commit

# Step 3 (Foundry Operator on cpu01.foundry.r9): Inspect manifest & submit FROST Round-1 commitment
cat /mnt/arb/pending/$req/manifest
domctl frost-r1 --vault /mnt/factotum --kid 1 \
    --out-commit /mnt/arb/pending/$req/round1_commit
# -> Threshold k=2 reached! `roadssrv` freezes /mnt/arb/pending/$req/round2_package

# Step 4 (Both Operators): Sign frozen Round-2 package inside local `factotum`
domctl frost-r2 --vault /mnt/factotum --kid 1 \
    --pkg /mnt/arb/pending/$req/round2_package \
    --out-share /mnt/arb/pending/$req/round2_share

# -> `roadssrv` aggregates 64-byte Ed25519 signature, verifies CertFlags::AUTHORITY == 0,
#    and atomically publishes /n/dom/litho-jv.roads/domains/foundry.r9/edge01.cert!
```

---

## 7. Deterministic Verification Gate Suite (`tests/roadssrv_gates.rs`)

These five host-runnable (`cargo test -p roadssrv`) and `minimega` verification gates pin every security boundary of `roadssrv`:

```rust
// sys/src/libstd_r9/examples/roadssrv/tests/roadssrv_gates.rs
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use crypto::cert::{hash_auth_domain, CertFlags, Ed25519Verifier, MeshCert};
use frost_ed25519 as frost;

use roadssrv::pop_registry::{PopAndPairwiseRegistry, StagedInviteTicket};
use roadssrv::quorum_frost::{
    ArbitrationCoordinator, CeremonyPhase, PartnerOperatorInfo, ProposalAction, QuorumError,
    SigningBackend, SingleEd25519Signer,
};
use roadssrv::types::{PopProofRecord, RoadsWireError, SignedServiceRecord, UnsignedRoadsCert};

struct DummySingleSigner;
impl SingleEd25519Signer for DummySingleSigner {
    fn sign_ed25519(&self, _sk: &crypto::lane::ScrubBytes<32>, _msg: &[u8]) -> [u8; 64] {
        [0u8; 64]
    }
}

struct FrostEd25519VerifierAdapter;
impl Ed25519Verifier for FrostEd25519VerifierAdapter {
    fn verify_ed25519(&self, pk_bytes: &[u8; 32], msg: &[u8], sig_bytes: &[u8; 64]) -> bool {
        let Ok(vk) = frost::VerifyingKey::deserialize(pk_bytes) else {
            return false;
        };
        let Ok(sig) = frost::Signature::deserialize(sig_bytes) else {
            return false;
        };
        vk.verify(msg, &sig).is_ok()
    }
}

#[test]
fn roadssrv_frost_2_of_2_cosigned_user_and_service_verify_as_standard_ed25519() {
    // 1. Trusted-dealer / DKG setup for 2-of-2 `litho-jv.roads` (`acme.r9` op 1 + `foundry.r9` op 2)
    let mut rng = frost::rand_core::OsRng;
    let (shares, pubkey_package) =
        frost::keys::generate_with_dealer(2, 2, frost::keys::IdentifierList::Default, &mut rng)
            .expect("2-of-2 FROST keygen");

    let id1 = frost::Identifier::try_from(1u16).unwrap();
    let id2 = frost::Identifier::try_from(2u16).unwrap();
    let kp1 = frost::keys::KeyPackage::try_from(shares[&id1].clone()).unwrap();
    let kp2 = frost::keys::KeyPackage::try_from(shares[&id2].clone()).unwrap();

    let vk_bytes = pubkey_package.verifying_key().serialize().unwrap();
    let mut ca_pub = [0u8; 32];
    ca_pub.copy_from_slice(&vk_bytes[..32]);

    let mut ops = BTreeMap::new();
    ops.insert(
        9001,
        PartnerOperatorInfo {
            operator_id: 1,
            partner_domain: "acme.r9".into(),
            bound_roads_uid: 9001,
        },
    );
    ops.insert(
        9002,
        PartnerOperatorInfo {
            operator_id: 2,
            partner_domain: "foundry.r9".into(),
            bound_roads_uid: 9002,
        },
    );

    let mut coord: ArbitrationCoordinator<DummySingleSigner> = ArbitrationCoordinator {
        ca_kid: 1,
        backend: SigningBackend::FrostThreshold {
            threshold: 2,
            pubkey_package,
            ca_pub,
        },
        operators_by_uid: ops,
        ceremonies: BTreeMap::new(),
    };

    let crypto = crypto::DefaultAeadPrimitives;
    let roads_hash = hash_auth_domain(&crypto, "litho-jv.roads");
    let user_pub = [0x33u8; 32];
    let unsigned = UnsignedRoadsCert::new_user(
        &crypto, 1, 1, 50, 1001, 4011, false, 0x0001, roads_hash, user_pub,
    )
    .unwrap();
    let tbs = unsigned.to_tbs_bytes().unwrap();

    let req_id = [0xAAu8; 16];
    assert!(coord
        .submit_proposal(
            req_id,
            0,
            60_000,
            ProposalAction::IssueUserCert {
                ticket_id: [0x11; 16],
                applicant_handle: "eng4011".into(),
                cert: unsigned,
            },
            tbs.to_vec(),
        )
        .is_none());

    // 2. Round 1 commitments from Acme (9001) and Foundry (9002)
    let (nonces1, comm1) = frost::round1::commit(kp1.signing_share(), &mut rng);
    let (nonces2, comm2) = frost::round1::commit(kp2.signing_share(), &mut rng);

    assert_eq!(
        coord
            .submit_frost_round1(9001, &req_id, &comm1.serialize().unwrap())
            .unwrap(),
        CeremonyPhase::AwaitingRound1Commitments
    );
    assert_eq!(
        coord
            .submit_frost_round1(9002, &req_id, &comm2.serialize().unwrap())
            .unwrap(),
        CeremonyPhase::AwaitingRound2Shares
    );

    // 3. Round 2 partial shares inside each partner's sovereign vault
    let pkg_bytes = coord.export_round2_package(&req_id).unwrap();
    let pkg = frost::SigningPackage::deserialize(&pkg_bytes).unwrap();
    let share1 = frost::round2::sign(&pkg, &nonces1, &kp1).unwrap();
    let share2 = frost::round2::sign(&pkg, &nonces2, &kp2).unwrap();

    assert!(coord
        .submit_frost_round2(9001, &req_id, &share1.serialize())
        .unwrap()
        .is_none());
    let sig64 = coord
        .submit_frost_round2(9002, &req_id, &share2.serialize())
        .unwrap()
        .expect("2-of-2 aggregated Ed25519 signature");

    // 4. Finalized 152-byte MeshCert verifies cleanly via standard Ed25519Verifier with AUTHORITY == 0
    let cert_raw = unsigned.finalize_cert(&sig64).unwrap();
    let parsed = MeshCert::from_bytes(&cert_raw).unwrap();
    assert_eq!(parsed.cert_flags() & CertFlags::AUTHORITY.bits(), 0);
    assert!(FrostEd25519VerifierAdapter.verify_ed25519(&ca_pub, &cert_raw[0..88], &sig64));

    // 5. Verify SignedServiceRecord wire round-trip
    let mut svc = SignedServiceRecord {
        gateway_cert_serial: 2001,
        required_roads_claims: 0x0001,
        published_epoch: 1,
        expires_epoch: 50,
        port: 564,
        roads_domain_hash: roads_hash,
        member_domain_hash: hash_auth_domain(&crypto, "foundry.r9"),
        gateway_node_id: [0x55; 16],
        res_class: "fossil".into(),
        res_instance: "jv-tapeout".into(),
        dial_endpoint: "tcp!edge.foundry.com!564".into(),
        tags: "leased,nvme".into(),
        ed25519_sig: [0u8; 64],
    };
    let svc_tbs = svc.to_tbs_192().unwrap();
    let svc_msg = SignedServiceRecord::build_sig_input(&svc_tbs);

    // Quick 2-of-2 sign on service announcement
    let req2 = [0xBBu8; 16];
    coord.submit_proposal(
        req2,
        0,
        60_000,
        ProposalAction::PublishDomainService {
            member_domain: "foundry.r9".into(),
            record: svc.clone(),
        },
        svc_msg.to_vec(),
    );
    let (n1b, c1b) = frost::round1::commit(kp1.signing_share(), &mut rng);
    let (n2b, c2b) = frost::round1::commit(kp2.signing_share(), &mut rng);
    coord.submit_frost_round1(9001, &req2, &c1b.serialize().unwrap()).unwrap();
    coord.submit_frost_round1(9002, &req2, &c2b.serialize().unwrap()).unwrap();
    let pkg2 = frost::SigningPackage::deserialize(&coord.export_round2_package(&req2).unwrap()).unwrap();
    let s1b = frost::round2::sign(&pkg2, &n1b, &kp1).unwrap();
    let s2b = frost::round2::sign(&pkg2, &n2b, &kp2).unwrap();
    coord.submit_frost_round2(9001, &req2, &s1b.serialize()).unwrap();
    svc.ed25519_sig = coord
        .submit_frost_round2(9002, &req2, &s2b.serialize())
        .unwrap()
        .unwrap();

    let svc_wire = svc.to_bytes().unwrap();
    let decoded_svc = SignedServiceRecord::verify_from_bytes(
        &FrostEd25519VerifierAdapter,
        &ca_pub,
        &roads_hash,
        &svc_wire,
    )
    .expect("256B SignedServiceRecord verified");
    assert_eq!(decoded_svc.dial_endpoint, "tcp!edge.foundry.com!564");
}

#[test]
fn roadssrv_flat_leaf_gate_forbids_authority_flag_and_cheater_share_is_pinpointed() {
    let mut bad = UnsignedRoadsCert {
        cert_flags: CertFlags::NODE.bits() | CertFlags::AUTHORITY.bits(),
        valid_from_epoch: 1,
        expires_epoch: 10,
        issuer_key_id: 1,
        serial_id: 77,
        principal_uid: 0,
        roads_claims_mask: 0,
        roads_domain_hash: [0x11; 16],
        node_id: [0x22; 16],
        static_x25519_pub: [0x33; 32],
    };
    assert_eq!(
        bad.to_tbs_bytes().unwrap_err(),
        RoadsWireError::AuthorityFlagForbiddenOnRoads
    );
    bad.cert_flags = CertFlags::NODE.bits();
    assert!(bad.to_tbs_bytes().is_ok());

    // Verify FROST cheater identification pinpoints operator 2 if a corrupted share is submitted
    let mut rng = frost::rand_core::OsRng;
    let (shares, pubkey_package) =
        frost::keys::generate_with_dealer(2, 2, frost::keys::IdentifierList::Default, &mut rng)
            .unwrap();
    let id1 = frost::Identifier::try_from(1u16).unwrap();
    let id2 = frost::Identifier::try_from(2u16).unwrap();
    let kp1 = frost::keys::KeyPackage::try_from(shares[&id1].clone()).unwrap();
    let kp2 = frost::keys::KeyPackage::try_from(shares[&id2].clone()).unwrap();
    let vk_bytes = pubkey_package.verifying_key().serialize().unwrap();
    let mut ca_pub = [0u8; 32];
    ca_pub.copy_from_slice(&vk_bytes[..32]);

    let mut ops = BTreeMap::new();
    ops.insert(
        1,
        PartnerOperatorInfo {
            operator_id: 1,
            partner_domain: "acme.r9".into(),
            bound_roads_uid: 1,
        },
    );
    ops.insert(
        2,
        PartnerOperatorInfo {
            operator_id: 2,
            partner_domain: "foundry.r9".into(),
            bound_roads_uid: 2,
        },
    );

    let mut coord: ArbitrationCoordinator<DummySingleSigner> = ArbitrationCoordinator {
        ca_kid: 1,
        backend: SigningBackend::FrostThreshold {
            threshold: 2,
            pubkey_package,
            ca_pub,
        },
        operators_by_uid: ops,
        ceremonies: BTreeMap::new(),
    };

    let req = [0xCC; 16];
    let tbs = bad.to_tbs_bytes().unwrap();
    coord.submit_proposal(
        req,
        0,
        60_000,
        ProposalAction::RegisterDomainGateway {
            member_domain: "foundry.r9".into(),
            gateway_name: "edge01".into(),
            endpoints: vec!["tcp!edge.foundry.com!564".into()],
            cert: bad,
        },
        tbs.to_vec(),
    );

    let (n1, c1) = frost::round1::commit(kp1.signing_share(), &mut rng);
    let (_n2, c2) = frost::round1::commit(kp2.signing_share(), &mut rng);
    coord.submit_frost_round1(1, &req, &c1.serialize().unwrap()).unwrap();
    coord.submit_frost_round1(2, &req, &c2.serialize().unwrap()).unwrap();

    let pkg = frost::SigningPackage::deserialize(&coord.export_round2_package(&req).unwrap()).unwrap();
    let valid_s1 = frost::round2::sign(&pkg, &n1, &kp1).unwrap();
    // Operator 2 submits an invalid scalar (re-using operator 1's share under operator 2's ID!)
    coord.submit_frost_round2(1, &req, &valid_s1.serialize()).unwrap();
    let err = coord
        .submit_frost_round2(2, &req, &valid_s1.serialize())
        .unwrap_err();
    assert_eq!(
        err,
        QuorumError::FrostAggregationFailed {
            culprit_operator_id: Some(2)
        }
    );
}

#[test]
fn roadssrv_pending_pop_activation_squatter_expiry_and_pairwise_vault_revocation() {
    let crypto = crypto::DefaultAeadPrimitives;
    let roads_hash = hash_auth_domain(&crypto, "commons.roads");
    let mut reg = PopAndPairwiseRegistry::new(1000);

    // 1. Stage & claim ticket for `roads_uid = 500`
    let ticket_id = [0x77u8; 16];
    let secret_raw = [0x99u8; 32];
    reg.stage_ticket(StagedInviteTicket {
        ticket_id,
        ticket_secret: crypto::lane::ScrubBytes::new(secret_raw),
        assigned_roads_uid: 500,
        granted_claims_mask: 0x0003,
        expires_ms: 10_000,
    });

    let user_pub = [0x44u8; 32];
    let mut claim_80 = [0u8; 80];
    claim_80[0..16].copy_from_slice(&ticket_id);
    claim_80[16..48].copy_from_slice(&user_pub);
    claim_80[48..64].copy_from_slice(&[0x12u8; 16]);
    let mac = crypto.keyed_blake3(&secret_raw, b"r9 ticket claim", &claim_80[0..64]);
    claim_80[64..80].copy_from_slice(&mac[0..16]);

    let (uid, claims, extracted_pub) = reg.verify_and_burn_ticket(&crypto, &claim_80, 1_000).unwrap();
    assert_eq!(uid, 500);
    // Double-claim replay is rejected immediately
    assert!(reg.verify_and_burn_ticket(&crypto, &claim_80, 1_001).is_err());

    let s_master = reg.alloc_serial();
    let u_master = UnsignedRoadsCert::new_user(
        &crypto, 1, 1, 50, s_master, uid, false, claims, roads_hash, extracted_pub,
    )
    .unwrap();
    reg.record_issued_pending_pop(uid, false, &u_master, [0u8; 152], 1_000, 5_000);

    // Before PoP handshake, pairwise sub-ticket issuance is refused!
    assert!(reg.validate_pairwise_requester(500, s_master).is_err());

    // 2. Complete 1-RTT Noise_IKpsk2 PoP -> promotes `s_master` to ACTIVE
    reg.verify_and_activate_pop(
        &crypto,
        &PopProofRecord {
            serial_id: s_master,
            principal_uid: 500,
            proven_x25519_pub: user_pub,
            handshake_epoch: 1,
        },
    )
    .unwrap();
    assert_eq!(reg.validate_pairwise_requester(500, s_master).unwrap(), 0x0003);

    // 3. Mint two unlinkable pairwise sub-tickets (`principal_uid == 0`) + one squatted serial
    for pw_byte in [0xA1u8, 0xA2u8] {
        let s_pw = reg.alloc_serial();
        let u_pw = UnsignedRoadsCert::new_user(
            &crypto, 1, 1, 50, s_pw, uid, true, claims, roads_hash, [pw_byte; 32],
        )
        .unwrap();
        assert_eq!(u_pw.principal_uid, 0);
        reg.record_issued_pending_pop(uid, true, &u_pw, [0u8; 152], 2_000, 5_000);
        reg.verify_and_activate_pop(
            &crypto,
            &PopProofRecord {
                serial_id: s_pw,
                principal_uid: 0,
                proven_x25519_pub: [pw_byte; 32],
                handshake_epoch: 1,
            },
        )
        .unwrap();
    }

    // Simulate a squatted certificate for UID 501 that never completes Noise_IKpsk2
    let s_squat = reg.alloc_serial();
    let u_squat = UnsignedRoadsCert::new_user(
        &crypto, 1, 1, 50, s_squat, 501, false, 0x01, roads_hash, [0xEE; 32],
    )
    .unwrap();
    reg.record_issued_pending_pop(501, false, &u_squat, [0u8; 152], 2_000, 5_000);

    // Advance clock past `2_000 + 5_000`: only `s_squat` expires into CRL; active certs survive
    let swept = reg.sweep_expired_pending_pop(8_000);
    assert_eq!(swept, vec![s_squat]);

    // 4. Global revocation of `roads_uid = 500` sweeps master serial + both unlinkable pairwise serials!
    let all_revoked = reg.collect_all_serials_for_uid_revocation(500);
    assert_eq!(all_revoked.len(), 3);
}
```