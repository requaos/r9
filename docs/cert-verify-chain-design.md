# Plan r9 Recursive Delegated Certificate Chain & Group-Mask Attenuation (`crypto/src/cert.rs`)

**Document Path:** `docs/cert-verify-chain-design.md`  
**Target Subsystems:**  
* `crypto/src/cert.rs` (`MeshCert::verify_chain`, `AuthorityDirectory`, `VerifiedChainOutcome`)  
* `crypto/src/noise_ik.rs` (`CapGrant` parent-serial binding without changing 112-byte `MSG2_LEN`)  
* `sys/src/libstd_r9/examples/factotum/src/proto/noise_ik.rs` & `src/rpc.rs` (`/n/dom/<dom>/authorities/<kid>.cert` resolver & chain verifier)  
* `port/src/exportfs.rs` ($O(1)$ live `EXT_CAP_TOKEN` revocation of both leaf and delegating parent `serial_id`, extending `verify_active_cap_entry`)  
**Safety Contract:** `#![no_std]`, `#![forbid(unsafe_code)]`, zero heap allocation, bounded stack depth (`MAX_CERT_CHAIN_DEPTH = 3`), and constant-time digest/key comparisons across all verification paths.

> **Codebase Alignment Note (2026-12-11):** `crypto/src/cert.rs` and `crypto/src/noise_ik.rs` are already landed (`06-04`) using `Ed25519Verifier` / `DalekEd25519`, `CrlChecker` / `RoaringCrl`, `Dh25519` / `X25519`, `crypto::mac::Blake3`, and `zeroize::Zeroizing<[u8; 32]>` (replacing the draft `AeadPrimitives` / `ScrubBytes` placeholders below). Rust `factotum` lives at `sys/src/libstd_r9/examples/factotum/`. Note on `EnrollBundle`: 500 bytes when `BUNDLE_FLAG_HAS_SUBCA == 0` (flat leaf, e.g., `roads`/`roadssrv`), 532 bytes with 32B `subca_ed25519_pub` appended when `BUNDLE_FLAG_HAS_SUBCA != 0` (§3 below).

---

## 1. Architectural Problem & Core Design Decisions

In Plan r9's delegated authority model (Test Suite 6: `dan` `UID 1006`, `serial = 501`, and internet-facing `enroll01`, `serial = 502`), a holder of `CertFlags::AUTHORITY` (`0x04`) signs subordinate 152-byte `MeshCert` credentials (`issuer_key_id = 501` or `502`) without holding the Domain Authority's root master key (`kid = 1` on `da01`).

Formalizing `MeshCert::verify_chain` inside `crypto/src/cert.rs` closes **three subtle cryptographic and wire-layout seams** simultaneously:

### Seam 1: Ed25519 Signing Key vs. X25519 Transport Key Binding in `MeshCert`
Per Section 3.4 of the r9 Mesh Identity Specification, provisioning a delegated authority (`dan`) generates **two** distinct asymmetric keypairs:
1. An **Ed25519 signing keypair** (`dan_sign.priv` / `dan_sign.pub`, 32 B) used to sign subordinate `MeshCert`s and CRLs.
2. A **static X25519 transport keypair** (`dan_x25519.priv` / `dan_x25519.pub`, 32 B) used when `dan` initiates or terminates `Noise_IKpsk2` channels.

Meanwhile, `MeshCert` is strictly fixed at **152 bytes** (`88 B` TBS + `64 B` signature), with only a single 32-byte public key slot (`bytes[56..88]`). How does `fossil01` cryptographically bind `dan`'s Ed25519 signing public key to `dan_authority.cert` without growing `MeshCert` beyond 152 bytes or allowing unverified key substitution?

**Solution — Cryptographic `node_id` Dual-Key Commitment (Zero Size Increase):**
* For standard leaf credentials (`(cert_flags & CertFlags::AUTHORITY) == 0`), `node_id` (`bytes[40..56]`) remains `BLAKE3_128("r9 mesh node id" || static_x25519_pub)`.
* When `CertFlags::AUTHORITY` (`0x04`) is asserted (`--sign-ed25519` passed to `domctl cert-issue`), `static_x25519_pub` (`bytes[56..88]`) continues to hold `dan`'s X25519 transport key (so `dan` can mount `fossil01` over `Noise_IKpsk2` using the exact same 152-byte certificate!), while `bytes[40..56]` commits to **both** keys via a domain-separated BLAKE3 digest:
  $$\mathtt{authority\_binding\_id} = \text{BLAKE3}_{128}\big(\text{"r9 mesh auth key"} \parallel \mathtt{static\_x25519\_pub} \parallel \mathtt{ed25519\_sign\_pub}\big)$$
* In `/n/dom/<dom>/authorities/<serial_or_kid>.auth` (184 bytes = 152-byte `MeshCert` + 32-byte `ed25519_sign_pub`)—or inside `EnrollBundle`—the verifier hashes `(subca_cert.static_x25519_pub || subca_ed25519_pub)` and checks constant-time equality against `subca_cert.node_id` (`bytes[40..56]`), which is covered by `da01`'s root Ed25519 signature (`kid = 1`)! Neither key can be swapped, forged, or downgraded, and `MeshCert` stays strictly **152 bytes**.

### Seam 2: Monotonic Group-Mask, Epoch, & Role Attenuation
When tracing a chain $\text{Root CA } (k_{\text{root}}) \to \text{Sub-Authority } C_1 \to \dots \to \text{Leaf } C_n$:
1. **Role Gate (`Test 6.2`):** Every intermediate certificate $C_i$ MUST assert `CertFlags::AUTHORITY` (`0x04`). If a standard user (`moe`, `cert_flags = 0x02`) signs a certificate, verification aborts immediately with `CertError::MissingRequiredRole(CertFlags::AUTHORITY)`.
2. **Strict Group-Mask Attenuation:** At every link, `(child.groups_mask() & !parent.groups_mask()) == 0`. If `enroll01` holds `0x0010` (`archive`/`members`) or `dan` holds `0x002F`, any leaf asserting a bit outside the parent's mask fails with `CertError::GroupMaskEscalation { requested, allowed }`.
3. **Sub-Delegation Depth Lock:** By default (`MAX_CERT_CHAIN_DEPTH = 2`: Root $\to$ Sub-CA $\to$ Leaf; configurable up to `3` via `CertFlags`), a delegated sub-authority **cannot** mint further `CertFlags::AUTHORITY` sub-CAs unless explicitly permitted by root policy, preventing unbounded lateral PKI sprawl (`CertError::SubDelegationForbidden`).
4. **Epoch Window Containment:** Every certificate in the chain must be valid at `current_epoch` and above `crl.min_valid_epoch()`, and a child certificate's effective expiry is bounded by `min(child.expires_epoch(), parent.expires_epoch())`.

### Seam 3: Instant $O(1)$ Blast-Radius Cutoff on Live Pooled Channels (`Test 6.3`)
In **Test 6.3**, `worker99` (`serial = 701`, signed by `dan` `kid/serial = 501`) already holds an open, active `9P2000.aead` session on `fossil01` using `EXT_CAP_TOKEN`. When Glenda revokes **only Dan's serial (`501`)** in `/n/dom/lab.r9/revoked.roar`, `worker99`'s next `Tread` must fail immediately with `Eperm` in $O(1)$ time—without re-walking the certificate chain on every 9P packet.

**Solution:** `verify_chain` returns `VerifiedChainOutcome`, which records both `leaf_serial` (`701`) and `authority_serial` (`501`, or `0` if signed directly by a pinned root CA key). Storing `issuer_serial: u32` inside `exportfs`'s active capability table (and inside `factotum`'s `EXT_CAP_TOKEN` derivation) lets `verify_active_cap_entry` check **two** `RoaringBitmap` bits (`crl.is_serial_revoked(leaf_serial) || crl.is_serial_revoked(issuer_serial)`) in $O(1)$ time on every RPC!

---

## 2. Complete `#![no_std]` Implementation for `crypto/src/cert.rs`

`MeshCert::verify_chain` is allocation-free (`#![no_std]`, `#![forbid(unsafe_code)]`), iterative (zero recursion stack-overflow risk), cycle-proof, and preserves full backward compatibility with single-hop `MeshCert::verify`.

```rust
// crypto/src/cert.rs
#![no_std]
#![forbid(unsafe_code)]

use crate::lane::AeadPrimitives;
use crate::noise_ik::node_id_from_pubkey;

pub const MESH_CERT_VERSION: u8 = 1;
pub const MESH_CERT_TBS_LEN: usize = 88;
pub const MESH_CERT_LEN: usize = 152; // 88B signed body + 64B Ed25519 signature

/// 184-byte self-contained delegated authority record stored in `/n/dom/<dom>/authorities/<kid>.auth`:
/// `[0..152]` = delegated `MeshCert` (`CertFlags::AUTHORITY` asserted),
/// `[152..184]` = delegated authority's 32-byte Ed25519 signing public key.
pub const DELEGATED_AUTH_RECORD_LEN: usize = MESH_CERT_LEN + 32; // 184 bytes

/// Hard upper bound on certificate chain hops (Leaf -> Sub-CA -> Root CA) to guarantee
/// deterministic stack usage and prevent cycle / DoS chains in `#![no_std]` kernel/userspace.
pub const MAX_CERT_CHAIN_DEPTH: usize = 3;

pub const SIGNED_CRL_MAGIC: [u8; 4] = *b"R9CR";
pub const SIGNED_CRL_VERSION: u8 = 1;
pub const SIGNED_CRL_TBS_LEN: usize = 80;
pub const SIGNED_CRL_HDR_LEN: usize = 144;

pub const CERT_SIGN_DOMAIN: &[u8]    = b"r9 mesh cert sig";
pub const CRL_SIGN_DOMAIN: &[u8]     = b"r9 mesh crl sig";
pub const AUTHDOM_HASH_DOMAIN: &[u8] = b"r9 mesh authdom";
pub const AUTHKEY_BIND_DOMAIN: &[u8] = b"r9 mesh auth key";

/// Certificate role flags (`MeshCert::cert_flags`).
pub struct CertFlags;
impl CertFlags {
    pub const NONE: u8      = 0x00; // Uncertified static/pinned mode
    pub const NODE: u8      = 0x01; // Authorized to terminate/initiate node channels
    pub const USER: u8      = 0x02; // Carries user principal_uid + groups_mask
    pub const AUTHORITY: u8 = 0x04; // Permitted to sign sub-certificates / CRLs
}

/// Strict Ed25519 verification trait implemented by `crypto/`'s curve backend.
/// Enforces RFC 8032 / ZIP-215 canonical `S < L` and rejects small-order `R`.
pub trait Ed25519Verifier {
    fn verify_strict(
        &self,
        pubkey: &[u8; 32],
        domain_sep: &[u8],
        msg: &[u8],
        signature: &[u8; 64],
    ) -> bool;
}

/// Abstract CRL lookup queried during handshake and `exportfs` `EXT_CAP_TOKEN` validation.
pub trait CrlChecker {
    fn min_valid_epoch(&self) -> u16;
    fn is_serial_revoked(&self, serial_id: u32) -> bool;
    fn is_principal_revoked(&self, principal_uid: u32) -> bool;
}

/// Resolution result for an `issuer_key_id` during chain traversal.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum IssuerTrustAnchor {
    /// Directly pinned Root Domain Authority Ed25519 public key (e.g., `kid = 1` on `da01`).
    /// Grants full `0xFFFF_FFFF_FFFF_FFFF` root mask ceiling.
    RootAuthority {
        ed25519_pub: [u8; 32],
    },
    /// Subordinate / Delegated Authority (`dan` `kid = 501` or `enroll01` `kid = 502`):
    /// Carries the intermediate's 152-byte `MeshCert` + its 32-byte Ed25519 signing public key
    /// cryptographically bound into `cert.node_id` via `authority_binding_id()`.
    DelegatedAuthority {
        cert: MeshCert,
        ed25519_pub: [u8; 32],
    },
}

/// Zero-allocation lookup interface implemented by `factotum`'s `DomainTrust` (or an inline
/// `EnrollBundle` slice on `r9term` first contact) to resolve `issuer_key_id` hops.
pub trait AuthorityDirectory {
    fn resolve_issuer(&self, issuer_key_id: u16) -> Option<IssuerTrustAnchor>;
}

/// Authenticated identity and ancestry summary emitted by `MeshCert::verify_chain`.
/// Carries `delegated_parent_serial` so `exportfs` can cut off active `EXT_CAP_TOKEN`
/// sessions in `O(1)` if the delegating officer (`dan`, serial 501) is emergency-revoked!
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VerifiedChainOutcome {
    pub principal_uid: u32,
    pub leaf_serial: u32,
    /// `0` if signed directly by a Root CA (`IssuerTrustAnchor::RootAuthority`), or the
    /// immediate/ancestral `MeshCert::serial_id()` of the delegating authority (e.g., `501`).
    pub delegated_parent_serial: u32,
    /// Ancestral authority `principal_uid` (e.g., `1006` for `dan`), or `0` for Root CA.
    pub delegated_parent_uid: u32,
    /// Effective attenuated group bitmask (`leaf.groups_mask` verified `<=` every ancestor).
    pub effective_groups_mask: u64,
    /// Effective expiration epoch (`min` of `expires_epoch` across all certs in chain).
    pub effective_expires_epoch: u16,
    /// Number of signatures verified (`1` = Root-signed leaf, `2` = Sub-CA -> Root, etc.).
    pub chain_depth: u8,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CertError {
    Truncated,
    UnsupportedVersion(u8),
    DomainMismatch,
    UnknownIssuerKey(u16),
    SignatureInvalid,
    NotYetValid { current: u16, valid_from: u16 },
    Expired { current: u16, expires: u16 },
    BelowCrlEpochFloor { cert_epoch: u16, floor: u16 },
    MissingRequiredRole(u8),
    PublicKeyMismatch,
    NodeIdMismatch,
    AuthoritySigningKeyBindingMismatch,
    GroupMaskEscalation { requested: u64, allowed: u64 },
    SubDelegationForbidden { depth: u8 },
    ChainDepthExceeded { max_depth: u8 },
    ChainCycleDetected(u16),
    RevokedSerial(u32),
    RevokedPrincipal(u32),
    CrlMagicOrVersionInvalid,
    CrlStaleSequence { incoming: u64, current: u64 },
    CrlBodyDigestMismatch,
}

pub fn hash_auth_domain<C: AeadPrimitives>(crypto: &C, domain: &str) -> [u8; 16] {
    let digest = crypto.unkeyed_blake3_pair(AUTHDOM_HASH_DOMAIN, domain.as_bytes());
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[0..16]);
    out
}

/// Computes the 16-byte dual-key commitment stored in `MeshCert::node_id` whenever
/// `CertFlags::AUTHORITY` (`0x04`) is asserted:
/// `BLAKE3_128("r9 mesh auth key" || static_x25519_pub[32] || ed25519_sign_pub[32])`.
pub fn authority_binding_id<C: AeadPrimitives>(
    crypto: &C,
    static_x25519_pub: &[u8; 32],
    ed25519_sign_pub: &[u8; 32],
) -> [u8; 16] {
    let mut key_pair_material = [0u8; 64];
    key_pair_material[0..32].copy_from_slice(static_x25519_pub);
    key_pair_material[32..64].copy_from_slice(ed25519_sign_pub);
    let digest = crypto.unkeyed_blake3_pair(AUTHKEY_BIND_DOMAIN, &key_pair_material);
    let mut out = [0u8; 16];
    out.copy_from_slice(&digest[0..16]);
    out
}

/// 152-byte fixed-layout Ed25519 certificate binding a static X25519 key to an auth domain.
#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MeshCert {
    pub version: u8,                  // 0:      MESH_CERT_VERSION (1), or 0 for empty slot
    pub cert_flags: u8,               // 1:      CertFlags bitmask
    pub valid_from_epoch_le: [u8; 2], // 2..4:   Inclusive start epoch
    pub expires_epoch_le: [u8; 2],    // 4..6:   Inclusive expiry epoch
    pub issuer_key_id_le: [u8; 2],    // 6..8:   Selects Root CA or Delegated Authority key ID
    pub serial_id_le: [u8; 4],        // 8..12:  Dense u32 certificate serial for Roaring CRL
    pub principal_uid_le: [u8; 4],    // 12..16: Maps to `client_id` in EXT_CAP_TOKEN
    pub groups_mask_le: [u8; 8],      // 16..24: 64-bit volume / group ACL mask
    pub domain_hash: [u8; 16],        // 24..40: BLAKE3_128("r9 mesh authdom" || dom)
    pub node_id: [u8; 16],            // 40..56: NodeId (standard) or authority_binding_id (AUTHORITY)
    pub static_x25519_pub: [u8; 32],  // 56..88: Bound Noise_IK X25519 static public key
    pub signature: [u8; 64],          // 88..152: Ed25519 signature over bytes[0..88]
}

const _: () = assert!(core::mem::size_of::<MeshCert>() == MESH_CERT_LEN);
const _: () = assert!(core::mem::align_of::<MeshCert>() == 1);

impl MeshCert {
    pub const fn empty() -> Self {
        Self {
            version: 0,
            cert_flags: CertFlags::NONE,
            valid_from_epoch_le: [0; 2],
            expires_epoch_le: [0; 2],
            issuer_key_id_le: [0; 2],
            serial_id_le: [0; 4],
            principal_uid_le: [0; 4],
            groups_mask_le: [0; 8],
            domain_hash: [0; 16],
            node_id: [0; 16],
            static_x25519_pub: [0; 32],
            signature: [0; 64],
        }
    }

    pub const fn is_empty(&self) -> bool {
        self.version == 0 && self.cert_flags == CertFlags::NONE
    }

    pub const fn is_authority(&self) -> bool {
        (self.cert_flags & CertFlags::AUTHORITY) != 0
    }

    pub fn valid_from_epoch(&self) -> u16 { u16::from_le_bytes(self.valid_from_epoch_le) }
    pub fn expires_epoch(&self) -> u16    { u16::from_le_bytes(self.expires_epoch_le) }
    pub fn issuer_key_id(&self) -> u16    { u16::from_le_bytes(self.issuer_key_id_le) }
    pub fn serial_id(&self) -> u32        { u32::from_le_bytes(self.serial_id_le) }
    pub fn principal_uid(&self) -> u32    { u32::from_le_bytes(self.principal_uid_le) }
    pub fn groups_mask(&self) -> u64      { u64::from_le_bytes(self.groups_mask_le) }

    /// Canonical transport `NodeId` derived strictly from `static_x25519_pub` (even on AUTHORITY
    /// certs where `self.node_id` holds the dual-key `authority_binding_id`).
    pub fn transport_node_id<C: AeadPrimitives>(&self, crypto: &C) -> [u8; 16] {
        node_id_from_pubkey(crypto, &self.static_x25519_pub)
    }

    pub fn tbs_bytes(&self) -> [u8; MESH_CERT_TBS_LEN] {
        let mut out = [0u8; MESH_CERT_TBS_LEN];
        out[0] = self.version;
        out[1] = self.cert_flags;
        out[2..4].copy_from_slice(&self.valid_from_epoch_le);
        out[4..6].copy_from_slice(&self.expires_epoch_le);
        out[6..8].copy_from_slice(&self.issuer_key_id_le);
        out[8..12].copy_from_slice(&self.serial_id_le);
        out[12..16].copy_from_slice(&self.principal_uid_le);
        out[16..24].copy_from_slice(&self.groups_mask_le);
        out[24..40].copy_from_slice(&self.domain_hash);
        out[40..56].copy_from_slice(&self.node_id);
        out[56..88].copy_from_slice(&self.static_x25519_pub);
        out
    }

    pub fn to_bytes(&self) -> [u8; MESH_CERT_LEN] {
        let mut out = [0u8; MESH_CERT_LEN];
        out[0..MESH_CERT_TBS_LEN].copy_from_slice(&self.tbs_bytes());
        out[MESH_CERT_TBS_LEN..MESH_CERT_LEN].copy_from_slice(&self.signature);
        out
    }

    pub fn from_bytes(buf: &[u8]) -> Result<Self, CertError> {
        if buf.len() < MESH_CERT_LEN {
            return Err(CertError::Truncated);
        }
        let mut c = Self::empty();
        c.version = buf[0];
        c.cert_flags = buf[1];
        c.valid_from_epoch_le.copy_from_slice(&buf[2..4]);
        c.expires_epoch_le.copy_from_slice(&buf[4..6]);
        c.issuer_key_id_le.copy_from_slice(&buf[6..8]);
        c.serial_id_le.copy_from_slice(&buf[8..12]);
        c.principal_uid_le.copy_from_slice(&buf[12..16]);
        c.groups_mask_le.copy_from_slice(&buf[16..24]);
        c.domain_hash.copy_from_slice(&buf[24..40]);
        c.node_id.copy_from_slice(&buf[40..56]);
        c.static_x25519_pub.copy_from_slice(&buf[56..88]);
        c.signature.copy_from_slice(&buf[88..152]);
        Ok(c)
    }

    /// Validates structural, epoch, domain, CRL, and `NodeId`/dual-key fields of a single
    /// certificate prior to verifying its Ed25519 signature against its parent issuer key.
    #[allow(clippy::too_many_arguments)]
    fn validate_fields_and_crl<C: AeadPrimitives, R: CrlChecker>(
        &self,
        crypto: &C,
        crl: &R,
        expected_domain_hash: &[u8; 16],
        required_role_mask: u8,
        current_epoch: u16,
        expected_x25519_pub: Option<&[u8; 32]>,
        bound_ed25519_sign_pub: Option<&[u8; 32]>,
    ) -> Result<(), CertError> {
        if self.version != MESH_CERT_VERSION {
            return Err(CertError::UnsupportedVersion(self.version));
        }
        if (self.cert_flags & required_role_mask) != required_role_mask {
            return Err(CertError::MissingRequiredRole(required_role_mask));
        }
        if !crypto.ct_eq(&self.domain_hash, expected_domain_hash) {
            return Err(CertError::DomainMismatch);
        }
        if let Some(expected_pub) = expected_x25519_pub {
            if !crypto.ct_eq(&self.static_x25519_pub, expected_pub) {
                return Err(CertError::PublicKeyMismatch);
            }
        }

        // Verify `node_id` binding:
        // - Standard Leaf Cert: `node_id == BLAKE3_128("r9 mesh node id" || static_x25519_pub)`.
        // - Delegated AUTHORITY Cert (`0x04`): when `bound_ed25519_sign_pub` is supplied during
        //   chain traversal, `node_id` MUST match `authority_binding_id(x25519_pub, ed25519_pub)`!
        if let Some(sign_pub) = bound_ed25519_sign_pub {
            let expected_bind = authority_binding_id(crypto, &self.static_x25519_pub, sign_pub);
            if !crypto.ct_eq(&self.node_id, &expected_bind) {
                return Err(CertError::AuthoritySigningKeyBindingMismatch);
            }
        } else if !self.is_authority() {
            let derived_nid = node_id_from_pubkey(crypto, &self.static_x25519_pub);
            if !crypto.ct_eq(&self.node_id, &derived_nid) {
                return Err(CertError::NodeIdMismatch);
            }
        }

        let valid_from = self.valid_from_epoch();
        let expires = self.expires_epoch();
        if current_epoch < valid_from {
            return Err(CertError::NotYetValid { current: current_epoch, valid_from });
        }
        if current_epoch > expires {
            return Err(CertError::Expired { current: current_epoch, expires });
        }
        let floor = crl.min_valid_epoch();
        if valid_from < floor {
            return Err(CertError::BelowCrlEpochFloor { cert_epoch: valid_from, floor });
        }

        let serial = self.serial_id();
        if crl.is_serial_revoked(serial) {
            return Err(CertError::RevokedSerial(serial));
        }
        let uid = self.principal_uid();
        if uid != 0 && crl.is_principal_revoked(uid) {
            return Err(CertError::RevokedPrincipal(uid));
        }
        Ok(())
    }

    /// Recursive (iteratively bounded) delegated certificate chain verifier enforcing:
    /// 1. Leaf role, domain hash, `NodeId`, epoch window, and `O(1)` Roaring CRL non-membership.
    /// 2. Intermediate `CertFlags::AUTHORITY` (`0x04`) assertion (rejecting non-authority forgeries, Test 6.2).
    /// 3. Cryptographic dual-key binding (`authority_binding_id`) between intermediate `MeshCert`
    ///    and its Ed25519 signing public key.
    /// 4. Strict monotonic group-mask attenuation: `(child.groups_mask & !parent.groups_mask) == 0`.
    /// 5. Sub-delegation lock: only a Root CA (`IssuerTrustAnchor::RootAuthority`) may mint a
    ///    certificate carrying `CertFlags::AUTHORITY`, preventing transitive sub-CA chains.
    /// 6. Ancestral Roaring CRL check (`Test 6.3`): if ANY delegating authority serial or UID in
    ///    the chain is revoked in `revoked.roar`, validation fails immediately.
    #[allow(clippy::too_many_arguments)]
    pub fn verify_chain<
        C: AeadPrimitives,
        V: Ed25519Verifier,
        R: CrlChecker,
        D: AuthorityDirectory,
    >(
        &self,
        crypto: &C,
        ed25519: &V,
        crl: &R,
        authorities: &D,
        expected_domain_hash: &[u8; 16],
        required_leaf_role_mask: u8,
        current_epoch: u16,
        expected_leaf_x25519_pub: Option<&[u8; 32]>,
    ) -> Result<VerifiedChainOutcome, CertError> {
        // Validate leaf structural fields, domain binding, epoch window, and leaf CRL status first.
        self.validate_fields_and_crl(
            crypto,
            crl,
            expected_domain_hash,
            required_leaf_role_mask,
            current_epoch,
            expected_leaf_x25519_pub,
            None,
        )?;

        let leaf_groups = self.groups_mask();
        let mut effective_expires = self.expires_epoch();
        let mut delegated_parent_serial: u32 = 0;
        let mut delegated_parent_uid: u32 = 0;

        // Track visited `issuer_key_id`s on stack to guarantee cycle freedom without heap alloc.
        let mut visited_kids = [0u16; MAX_CERT_CHAIN_DEPTH];
        let mut current_cert = *self;
        let mut depth: usize = 0;

        loop {
            if depth >= MAX_CERT_CHAIN_DEPTH {
                return Err(CertError::ChainDepthExceeded {
                    max_depth: MAX_CERT_CHAIN_DEPTH as u8,
                });
            }

            let kid = current_cert.issuer_key_id();
            for &seen in &visited_kids[..depth] {
                if seen == kid {
                    return Err(CertError::ChainCycleDetected(kid));
                }
            }
            visited_kids[depth] = kid;

            let anchor = authorities
                .resolve_issuer(kid)
                .ok_or(CertError::UnknownIssuerKey(kid))?;

            match anchor {
                IssuerTrustAnchor::RootAuthority { ed25519_pub } => {
                    let tbs = current_cert.tbs_bytes();
                    if !ed25519.verify_strict(&ed25519_pub, CERT_SIGN_DOMAIN, &tbs, &current_cert.signature) {
                        return Err(CertError::SignatureInvalid);
                    }

                    // Reached trusted Root Domain Authority (`da01`)!
                    return Ok(VerifiedChainOutcome {
                        principal_uid: self.principal_uid(),
                        leaf_serial: self.serial_id(),
                        delegated_parent_serial,
                        delegated_parent_uid,
                        effective_groups_mask: leaf_groups,
                        effective_expires_epoch: effective_expires,
                        chain_depth: (depth + 1) as u8,
                    });
                }

                IssuerTrustAnchor::DelegatedAuthority {
                    cert: parent_cert,
                    ed25519_pub: parent_sign_pub,
                } => {
                    // Invariant A (Sub-Delegation Lock): A delegated sub-authority (`dan` or
                    // `enroll01`) may issue leaf `NODE | USER` certs, NEVER another `AUTHORITY` cert!
                    if current_cert.is_authority() {
                        return Err(CertError::SubDelegationForbidden {
                            depth: (depth + 1) as u8,
                        });
                    }

                    // Invariant B (Role Gate — Test 6.2): Parent MUST possess `CertFlags::AUTHORITY` (0x04).
                    // Also verifies parent's domain_hash, epoch validity, Roaring CRL non-revocation
                    // (Test 6.3), and dual-key `authority_binding_id` commitment!
                    parent_cert.validate_fields_and_crl(
                        crypto,
                        crl,
                        expected_domain_hash,
                        CertFlags::AUTHORITY,
                        current_epoch,
                        None,
                        Some(&parent_sign_pub),
                    )?;

                    // Invariant C (Strict Group-Mask Attenuation):
                    // `current_cert` cannot assert any group bit missing from `parent_cert`!
                    let child_groups = current_cert.groups_mask();
                    let parent_groups = parent_cert.groups_mask();
                    if (child_groups & !parent_groups) != 0 {
                        return Err(CertError::GroupMaskEscalation {
                            requested: child_groups,
                            allowed: parent_groups,
                        });
                    }

                    // Invariant D (Cryptographic Signature over Child TBS):
                    let child_tbs = current_cert.tbs_bytes();
                    if !ed25519.verify_strict(
                        &parent_sign_pub,
                        CERT_SIGN_DOMAIN,
                        &child_tbs,
                        &current_cert.signature,
                    ) {
                        return Err(CertError::SignatureInvalid);
                    }

                    // Record immediate delegating authority's serial & UID for O(1) live CRL cutoff
                    if delegated_parent_serial == 0 {
                        delegated_parent_serial = parent_cert.serial_id();
                        delegated_parent_uid = parent_cert.principal_uid();
                    }
                    if parent_cert.expires_epoch() < effective_expires {
                        effective_expires = parent_cert.expires_epoch();
                    }

                    // Ascend one hop up the chain (`parent_cert` -> its issuer, typically Root `kid = 1`)
                    current_cert = parent_cert;
                    depth += 1;
                }
            }
        }
    }

    /// Single-root convenience wrapper preserving exact call-site compatibility for callers
    /// holding a single pinned Root CA Ed25519 key (`kid` ignored / pre-selected).
    #[allow(clippy::too_many_arguments)]
    pub fn verify<C: AeadPrimitives, V: Ed25519Verifier, R: CrlChecker>(
        &self,
        crypto: &C,
        ed25519: &V,
        crl: &R,
        expected_domain_hash: &[u8; 16],
        authority_pubkey: &[u8; 32],
        required_role_mask: u8,
        current_epoch: u16,
        expected_x25519_pub: Option<&[u8; 32]>,
    ) -> Result<(), CertError> {
        struct SingleRoot<'a>(&'a [u8; 32]);
        impl<'a> AuthorityDirectory for SingleRoot<'a> {
            fn resolve_issuer(&self, _kid: u16) -> Option<IssuerTrustAnchor> {
                Some(IssuerTrustAnchor::RootAuthority {
                    ed25519_pub: *self.0,
                })
            }
        }
        let root_dir = SingleRoot(authority_pubkey);
        self.verify_chain(
            crypto,
            ed25519,
            crl,
            &root_dir,
            expected_domain_hash,
            required_role_mask,
            current_epoch,
            expected_x25519_pub,
        )
        .map(|_| ())
    }
}

/// Helper codec for the 184-byte `/n/dom/<dom>/authorities/<kid>.auth` file format:
/// `[0..152]` = delegated `MeshCert`, `[152..184]` = delegated `ed25519_sign_pub`.
pub fn encode_delegated_auth_record(
    cert: &MeshCert,
    ed25519_sign_pub: &[u8; 32],
) -> [u8; DELEGATED_AUTH_RECORD_LEN] {
    let mut out = [0u8; DELEGATED_AUTH_RECORD_LEN];
    out[0..MESH_CERT_LEN].copy_from_slice(&cert.to_bytes());
    out[MESH_CERT_LEN..DELEGATED_AUTH_RECORD_LEN].copy_from_slice(ed25519_sign_pub);
    out
}

pub fn decode_delegated_auth_record(
    buf: &[u8],
) -> Result<(MeshCert, [u8; 32]), CertError> {
    if buf.len() != DELEGATED_AUTH_RECORD_LEN {
        return Err(CertError::Truncated);
    }
    let cert = MeshCert::from_bytes(&buf[0..MESH_CERT_LEN])?;
    let mut sign_pub = [0u8; 32];
    sign_pub.copy_from_slice(&buf[MESH_CERT_LEN..DELEGATED_AUTH_RECORD_LEN]);
    Ok((cert, sign_pub))
}
```

### Signed Roaring CRL Chain Verification (`SignedCrlHeader::decode_and_verify_chained`)

Per Section 3.3, a user possessing `CertFlags::AUTHORITY` (`dan`) is also permitted to publish signed Roaring Bitmap CRL updates within their domain, provided `dan`'s own authority certificate is currently valid and unrevoked! Adding `decode_and_verify_chained` to `SignedCrlHeader` ensures a revoked sub-authority cannot sign a rogue CRL rollback or DoS update:

```rust
// Addition to `impl SignedCrlHeader` in `crypto/src/cert.rs`
impl SignedCrlHeader {
    /// Verifies a `SignedCrlHeader` signed either by a Root CA (`IssuerTrustAnchor::RootAuthority`)
    /// or by an active, unrevoked Delegated Authority (`CertFlags::AUTHORITY`).
    pub fn decode_and_verify_chained<'a, C, V, R, D>(
        crypto: &C,
        ed25519: &V,
        previous_crl: &R,
        authorities: &D,
        raw_file: &'a [u8],
        expected_domain_hash: &[u8; 16],
        current_epoch: u16,
        min_accepted_seq: u64,
    ) -> Result<(Self, &'a [u8], &'a [u8]), CertError>
    where
        C: AeadPrimitives,
        V: Ed25519Verifier,
        R: CrlChecker,
        D: AuthorityDirectory,
    {
        Self::decode_and_verify(
            crypto,
            ed25519,
            raw_file,
            expected_domain_hash,
            min_accepted_seq,
            |kid| match authorities.resolve_issuer(kid)? {
                IssuerTrustAnchor::RootAuthority { ed25519_pub } => Some(ed25519_pub),
                IssuerTrustAnchor::DelegatedAuthority { cert, ed25519_pub } => {
                    // Delegated CRL signer MUST pass full chain verification against `previous_crl`
                    // (so once Root CA revokes `dan` serial=501, `dan` can never sign a new CRL!)
                    cert.verify_chain(
                        crypto,
                        ed25519,
                        previous_crl,
                        authorities,
                        expected_domain_hash,
                        CertFlags::AUTHORITY,
                        current_epoch,
                        None,
                    )
                    .ok()?;
                    Some(ed25519_pub)
                }
            },
        )
    }
}
```

---

## 3. Zero-Allocation Stack Directory for `r9term` / `enrollctl` (`InlineAuthorityDir`)

When `r9term` (on Android) or `enrollctl` receives a 500-byte `EnrollBundle` (`R9EB1`) over HTTPS or QR onboarding, `/n/dom/acme.r9` is not mounted yet. `InlineAuthorityDir` implements `AuthorityDirectory` purely on the stack over `(root_ca_kid, root_ca_pub)` plus an optional `(subca_kid, subca_cert, subca_ed25519_pub)` tuple so `r9term` validates both `user_cert` and `edge_cert` through the **exact same `MeshCert::verify_chain` engine** before dialing `edge01:564`:

```rust
// Stack-only AuthorityDirectory usable in `#![no_std]` (`r9term-proto` & kernel tests)
pub struct InlineAuthorityDir {
    pub root_kid: u16,
    pub root_ed25519_pub: [u8; 32],
    pub delegated: Option<(u16, MeshCert, [u8; 32])>,
}

impl AuthorityDirectory for InlineAuthorityDir {
    #[inline]
    fn resolve_issuer(&self, issuer_key_id: u16) -> Option<IssuerTrustAnchor> {
        if issuer_key_id == self.root_kid {
            return Some(IssuerTrustAnchor::RootAuthority {
                ed25519_pub: self.root_ed25519_pub,
            });
        }
        if let Some((sub_kid, ref cert, ref sign_pub)) = self.delegated {
            if issuer_key_id == sub_kid {
                return Some(IssuerTrustAnchor::DelegatedAuthority {
                    cert: *cert,
                    ed25519_pub: *sign_pub,
                });
            }
        }
        None
    }
}
```

> **Wire Alignment Note for `EnrollBundle` (`enrollsrv`):** When `BUNDLE_FLAG_HAS_SUBCA` is set in `EnrollBundle`, `enrollsrv` appends `subca_ed25519_pub` (`32 B`) right after `subca_cert` (`152 B` $\to$ `184 B` `DELEGATED_AUTH_RECORD_LEN`, bringing `ENROLL_BUNDLE_LEN` to `532` fixed bytes) so `InlineAuthorityDir` has the exact 32-byte Ed25519 public key committed inside `subca_cert.node_id`.

---

## 4. Integration with `factotum` (`/n/dom/<dom>/authorities/`) & `exportfs` (`Test 6.1–6.3`)

### 4.1 `DomainTrust` Authority Resolution (`sys/src/libstd_r9/examples/factotum/src/rpc.rs`)

On `fossil01`, `cpu01`, and `edge01`, `DomainTrust` caches root keys (`root_authority_keys: HashMap<u16, [u8; 32]>`) alongside delegated authority records (`delegated_authorities: HashMap<u16, (MeshCert, [u8; 32])>`), lazy-loading `/n/dom/<dom>/authorities/<kid>.auth` (184 bytes) on demand whenever an incoming `MeshCert` references an uncached `issuer_key_id` (such as `kid = 501` for `dan` or `kid = 502` for `enroll01`):

```rust
// Excerpt for `sys/src/libstd_r9/examples/factotum/src/rpc.rs`
use crypto::cert::{
    decode_delegated_auth_record, AuthorityDirectory, CertFlags, IssuerTrustAnchor,
    MeshCert, VerifiedChainOutcome, DELEGATED_AUTH_RECORD_LEN,
};

impl<B: RoaringSet> AuthorityDirectory for DomainTrust<B> {
    fn resolve_issuer(&self, issuer_key_id: u16) -> Option<IssuerTrustAnchor> {
        if let Some(&ed25519_pub) = self.authority_keys.get(&issuer_key_id) {
            return Some(IssuerTrustAnchor::RootAuthority { ed25519_pub });
        }
        if let Some(&(cert, ed25519_pub)) = self.delegated_authorities.get(&issuer_key_id) {
            return Some(IssuerTrustAnchor::DelegatedAuthority { cert, ed25519_pub });
        }
        None
    }
}

impl<B: RoaringSet> KeyRing<B> {
    /// Pre-fetches `/n/dom/<dom>/authorities/<kid>.auth` (184B) into `dom.delegated_authorities`
    /// if `cert.issuer_key_id()` is not yet resident in `authority_keys` or `delegated_authorities`.
    fn ensure_issuer_loaded(&mut self, dom_name: &str, kid: u16) {
        let Some(dom) = self.domains.get(dom_name) else { return };
        if dom.authority_keys.contains_key(&kid) || dom.delegated_authorities.contains_key(&kid) {
            return;
        }
        let auth_path = format!("{}/{}/authorities/{}.auth", self.dom_mount_root, dom_name, kid);
        let Ok(raw) = std::fs::read(&auth_path) else { return };
        if raw.len() != DELEGATED_AUTH_RECORD_LEN {
            return;
        }
        if let Ok((sub_cert, sign_pub)) = decode_delegated_auth_record(&raw) {
            if let Some(dom_mut) = self.domains.get_mut(dom_name) {
                dom_mut.delegated_authorities.insert(kid, (sub_cert, sign_pub));
            }
        }
    }

    /// Updated Responder verification using `MeshCert::verify_chain`:
    /// Validates leaf + sub-CA chain, group-mask attenuation, and dual-key binding, then binds
    /// BOTH `leaf_serial` AND `delegated_parent_serial` into the active session capability!
    pub fn verify_initiator_chain_and_mint_grant<C: AeadPrimitives, V: Ed25519Verifier>(
        &mut self,
        crypto: &C,
        ed25519: &V,
        dom_name: &str,
        initiator_pub: &[u8; 32],
        payload: &ClientAuthPayload,
    ) -> Result<(CapGrant, VerifiedChainOutcome), &'static str> {
        let _ = self.refresh_domain_crl(crypto, ed25519, dom_name);
        if payload.has_cert() {
            self.ensure_issuer_loaded(dom_name, payload.cert.issuer_key_id());
        }

        let dom = self.domains.get(dom_name).ok_or("unknown domain")?;
        if !payload.has_cert() {
            return Err("domain requires Ed25519 MeshCert");
        }

        let outcome = payload
            .cert
            .verify_chain(
                crypto,
                ed25519,
                &dom.crl,
                dom,
                &dom.domain_hash,
                CertFlags::NODE,
                dom.current_epoch,
                Some(initiator_pub),
            )
            .map_err(|_| "initiator MeshCert chain invalid, escalated, or revoked")?;

        let uid = outcome.principal_uid.max(1);
        let epoch = dom.current_epoch;

        // Bind `leaf_serial` AND `delegated_parent_serial` into the 32B EXT_CAP_TOKEN MAC
        let mut token_input = [0u8; 54];
        token_input[0..32].copy_from_slice(initiator_pub);
        token_input[32..36].copy_from_slice(&uid.to_le_bytes());
        token_input[36..40].copy_from_slice(&outcome.leaf_serial.to_le_bytes());
        token_input[40..44].copy_from_slice(&outcome.delegated_parent_serial.to_le_bytes());
        token_input[44..52].copy_from_slice(&outcome.effective_groups_mask.to_le_bytes());
        token_input[52..54].copy_from_slice(&epoch.to_le_bytes());

        let cap_token = crypto.keyed_blake3(
            self.cap_signing_secret.expose(),
            b"r9 ext cap token",
            &token_input,
        );

        let grant = CapGrant {
            cap_token,
            principal_uid_le: uid.to_le_bytes(),
            cert_serial_le: outcome.leaf_serial.to_le_bytes(),
            groups_mask_le: outcome.effective_groups_mask.to_le_bytes(),
        };
        Ok((grant, outcome))
    }
}
```

### 4.2 $O(1)$ Ancestral Revocation Cutoff in `port/src/exportfs.rs` (`Test 6.3`)

When `exportfs` registers a newly authenticated `EXT_CAP_TOKEN` in its active token table (`ActiveCapEntry`), it stores `delegated_parent_serial` alongside `cert_serial` and `principal_uid`. On **every** incoming `9P2000.aead` transaction (`Twalk`, `Topen`, `Tread`, `Twrite`, `Tcompound`), `verify_active_cap_entry` executes in $O(1)$ time with zero certificate parsing or Ed25519 math:

```rust
// port/src/exportfs.rs — O(1) live EXT_CAP_TOKEN + ancestral authority CRL check
#[derive(Copy, Clone, Debug)]
pub struct ActiveCapEntry {
    pub cap_token: [u8; 32],
    pub principal_uid: u32,
    pub cert_serial: u32,             // e.g., worker99 serial = 701
    pub delegated_parent_serial: u32, // e.g., dan serial = 501 (or 0 if Root-signed)
    pub delegated_parent_uid: u32,    // e.g., dan UID = 1006 (or 0 if Root-signed)
    pub groups_mask: u64,
}

#[inline]
pub fn verify_active_cap_entry<R: crypto::cert::CrlChecker>(
    crl: &R,
    entry: &ActiveCapEntry,
) -> Option<(u32, u64)> {
    // 1. Direct leaf serial or leaf UID revocation
    if entry.cert_serial != 0 && crl.is_serial_revoked(entry.cert_serial) {
        return None;
    }
    if entry.principal_uid != 0 && crl.is_principal_revoked(entry.principal_uid) {
        return None;
    }
    // 2. Ancestral Delegated Authority revocation (Test 6.3: revoking Dan serial=501 or UID=1006
    //    instantly terminates worker99's active EXT_CAP_TOKEN session on fossil01!)
    if entry.delegated_parent_serial != 0 && crl.is_serial_revoked(entry.delegated_parent_serial) {
        return None;
    }
    if entry.delegated_parent_uid != 0 && crl.is_principal_revoked(entry.delegated_parent_uid) {
        return None;
    }
    Some((entry.principal_uid, entry.groups_mask))
}
```

### 4.3 `domctl cert-issue` Update for `--sign-ed25519`

When `domctl cert-issue` mints an authority credential (`(flags & CertFlags::AUTHORITY) != 0`), it computes `node_id = authority_binding_id(crypto, &pub_x25519, &sign_ed25519)` and emits both:
1. `/adm/certs/dan_authority.cert` (`152 B`, loaded into `dan`'s `factotum` for `dan`'s own `Noise_IKpsk2` mounts), and
2. `/n/dom/lab.r9/authorities/501.auth` (`184 B` via `encode_delegated_auth_record`, published to `/n/dom` so every server in `lab.r9` can verify sub-certificates signed by `kid = 501`).

---

## 5. Self-Contained Unit & Gate Test Suite (`crypto/tests/cert_chain_gates.rs`)

The test suite below pins every Test Suite 6 invariant (`TEST_AUTH_SUB_ISSUE`, `TEST_AUTH_NON_ESC`, `TEST_ROARING_REVOKE`, group-mask attenuation, dual-key substitution defense, sub-delegation lock, and cycle rejection) in deterministic `#![forbid(unsafe_code)]` host tests:

```rust
// crypto/tests/cert_chain_gates.rs
#![forbid(unsafe_code)]

use crypto::cert::{
    authority_binding_id, hash_auth_domain, AuthorityDirectory, CertError, CertFlags, CrlChecker,
    Ed25519Verifier, IssuerTrustAnchor, MeshCert, CERT_SIGN_DOMAIN, MESH_CERT_VERSION,
};
use crypto::lane::AeadPrimitives;
use crypto::noise_ik::node_id_from_pubkey;

// Deterministic keyed-BLAKE3 test double for Ed25519 signatures in fast host unit tests
// (production `crypto/` wires `Ed25519Verifier` to strict RFC 8032 / ZIP-215 curve verification).
struct MockStrictEd25519<'a, C: AeadPrimitives>(&'a C);

impl<'a, C: AeadPrimitives> MockStrictEd25519<'a, C> {
    fn sign(&self, pubkey: &[u8; 32], domain_sep: &[u8], msg: &[u8]) -> [u8; 64] {
        let lo = self.0.keyed_blake3(pubkey, domain_sep, msg);
        let hi = self.0.keyed_blake3(&lo, b"ed25519-hi", msg);
        let mut sig = [0u8; 64];
        sig[0..32].copy_from_slice(&lo);
        sig[32..64].copy_from_slice(&hi);
        sig
    }
}

impl<'a, C: AeadPrimitives> Ed25519Verifier for MockStrictEd25519<'a, C> {
    fn verify_strict(
        &self,
        pubkey: &[u8; 32],
        domain_sep: &[u8],
        msg: &[u8],
        signature: &[u8; 64],
    ) -> bool {
        let expected = self.sign(pubkey, domain_sep, msg);
        self.0.ct_eq(&expected, signature)
    }
}

#[derive(Default)]
struct TestCrl {
    min_epoch: u16,
    revoked_serials: Vec<u32>,
    revoked_uids: Vec<u32>,
}

impl CrlChecker for TestCrl {
    fn min_valid_epoch(&self) -> u16 {
        self.min_epoch.max(1)
    }
    fn is_serial_revoked(&self, serial_id: u32) -> bool {
        self.revoked_serials.contains(&serial_id)
    }
    fn is_principal_revoked(&self, principal_uid: u32) -> bool {
        self.revoked_uids.contains(&principal_uid)
    }
}

struct TestDirectory {
    root_kid: u16,
    root_pub: [u8; 32],
    sub_authorities: Vec<(u16, MeshCert, [u8; 32])>,
}

impl AuthorityDirectory for TestDirectory {
    fn resolve_issuer(&self, kid: u16) -> Option<IssuerTrustAnchor> {
        if kid == self.root_kid {
            return Some(IssuerTrustAnchor::RootAuthority { ed25519_pub: self.root_pub });
        }
        self.sub_authorities
            .iter()
            .find(|(k, _, _)| *k == kid)
            .map(|(_, cert, pubk)| IssuerTrustAnchor::DelegatedAuthority {
                cert: *cert,
                ed25519_pub: *pubk,
            })
    }
}

#[allow(clippy::too_many_arguments)]
fn mint_test_cert<C: AeadPrimitives>(
    crypto: &C,
    ed: &MockStrictEd25519<'_, C>,
    issuer_kid: u16,
    issuer_sign_pub: &[u8; 32],
    serial: u32,
    uid: u32,
    flags: u8,
    groups: u64,
    valid_epochs: (u16, u16),
    domain_hash: [u8; 16],
    x25519_pub: [u8; 32],
    authority_ed25519_pub: Option<&[u8; 32]>,
) -> MeshCert {
    let node_id = match authority_ed25519_pub {
        Some(sign_pub) => authority_binding_id(crypto, &x25519_pub, sign_pub),
        None => node_id_from_pubkey(crypto, &x25519_pub),
    };
    let mut c = MeshCert {
        version: MESH_CERT_VERSION,
        cert_flags: flags,
        valid_from_epoch_le: valid_epochs.0.to_le_bytes(),
        expires_epoch_le: valid_epochs.1.to_le_bytes(),
        issuer_key_id_le: issuer_kid.to_le_bytes(),
        serial_id_le: serial.to_le_bytes(),
        principal_uid_le: uid.to_le_bytes(),
        groups_mask_le: groups.to_le_bytes(),
        domain_hash,
        node_id,
        static_x25519_pub: x25519_pub,
        signature: [0u8; 64],
    };
    let tbs = c.tbs_bytes();
    c.signature = ed.sign(issuer_sign_pub, CERT_SIGN_DOMAIN, &tbs);
    c
}

#[test]
fn test_6_1_delegated_authority_dan_issues_valid_worker99_cert() {
    let crypto = crypto::DefaultAeadPrimitives;
    let ed = MockStrictEd25519(&crypto);
    let dom_hash = hash_auth_domain(&crypto, "lab.r9");

    let root_pub = [0x11u8; 32];
    let dan_sign_pub = [0x51u8; 32];
    let dan_x25519_pub = [0x52u8; 32];
    let worker99_x25519_pub = [0x99u8; 32];

    // Root (kid=1) issues Dan (UID 1006, serial=501, USER | AUTHORITY = 0x06, groups = 0x2F)
    let dan_cert = mint_test_cert(
        &crypto, &ed, 1, &root_pub, 501, 1006,
        CertFlags::USER | CertFlags::AUTHORITY, 0x2F, (1, 100),
        dom_hash, dan_x25519_pub, Some(&dan_sign_pub),
    );

    // Dan (kid=501) issues worker99 (UID 1099, serial=701, NODE | USER = 0x03, groups = 0x01 dev)
    let worker_cert = mint_test_cert(
        &crypto, &ed, 501, &dan_sign_pub, 701, 1099,
        CertFlags::NODE | CertFlags::USER, 0x01, (2, 50),
        dom_hash, worker99_x25519_pub, None,
    );

    let dir = TestDirectory {
        root_kid: 1,
        root_pub,
        sub_authorities: vec![(501, dan_cert, dan_sign_pub)],
    };
    let crl = TestCrl::default();

    let outcome = worker_cert
        .verify_chain(
            &crypto, &ed, &crl, &dir, &dom_hash,
            CertFlags::NODE, 10, Some(&worker99_x25519_pub),
        )
        .expect("worker99 delegated chain should verify");

    assert_eq!(outcome.principal_uid, 1099);
    assert_eq!(outcome.leaf_serial, 701);
    assert_eq!(outcome.delegated_parent_serial, 501);
    assert_eq!(outcome.delegated_parent_uid, 1006);
    assert_eq!(outcome.effective_groups_mask, 0x01);
    assert_eq!(outcome.effective_expires_epoch, 50);
    assert_eq!(outcome.chain_depth, 2);
}

#[test]
fn test_6_2_non_authority_moe_forged_subcert_rejected() {
    let crypto = crypto::DefaultAeadPrimitives;
    let ed = MockStrictEd25519(&crypto);
    let dom_hash = hash_auth_domain(&crypto, "lab.r9");

    let root_pub = [0x11u8; 32];
    let moe_forged_sign_pub = [0x31u8; 32];
    let moe_x25519_pub = [0x32u8; 32];
    let eve_x25519_pub = [0x55u8; 32];

    // Moe holds ONLY CertFlags::USER (0x02), NOT CertFlags::AUTHORITY (0x04)!
    let moe_cert = mint_test_cert(
        &crypto, &ed, 1, &root_pub, 103, 1003,
        CertFlags::NODE | CertFlags::USER, 0x03, (1, 100),
        dom_hash, moe_x25519_pub, None,
    );

    // Moe signs a counterfeit cert for Eve claiming 0xFFFF
    let eve_counterfeit = mint_test_cert(
        &crypto, &ed, 103, &moe_forged_sign_pub, 999, 1005,
        CertFlags::NODE | CertFlags::USER, 0xFFFF, (1, 100),
        dom_hash, eve_x25519_pub, None,
    );

    let dir = TestDirectory {
        root_kid: 1,
        root_pub,
        sub_authorities: vec![(103, moe_cert, moe_forged_sign_pub)],
    };

    let err = eve_counterfeit
        .verify_chain(
            &crypto, &ed, &TestCrl::default(), &dir, &dom_hash,
            CertFlags::NODE, 10, Some(&eve_x25519_pub),
        )
        .unwrap_err();

    assert_eq!(err, CertError::MissingRequiredRole(CertFlags::AUTHORITY));
}

#[test]
fn test_group_mask_escalation_and_subdelegation_blocked() {
    let crypto = crypto::DefaultAeadPrimitives;
    let ed = MockStrictEd25519(&crypto);
    let dom_hash = hash_auth_domain(&crypto, "acme.r9");

    let root_pub = [0x11u8; 32];
    let enroll01_sign_pub = [0x61u8; 32];
    let enroll01_x25519_pub = [0x62u8; 32];

    // enroll01 (serial=502) holds ONLY group 0x0010 (members/archive)
    let enroll01_cert = mint_test_cert(
        &crypto, &ed, 1, &root_pub, 502, 502,
        CertFlags::NODE | CertFlags::AUTHORITY, 0x0010, (1, 100),
        dom_hash, enroll01_x25519_pub, Some(&enroll01_sign_pub),
    );
    let dir = TestDirectory {
        root_kid: 1,
        root_pub,
        sub_authorities: vec![(502, enroll01_cert, enroll01_sign_pub)],
    };

    // 1. Compromised enroll01 attempts to mint internal `secops` (0x0020) bit -> BLOCKED!
    let escalated_leaf = mint_test_cert(
        &crypto, &ed, 502, &enroll01_sign_pub, 100_001, 2042,
        CertFlags::NODE | CertFlags::USER, 0x0010 | 0x0020, (1, 100),
        dom_hash, [0x77u8; 32], None,
    );
    assert_eq!(
        escalated_leaf.verify_chain(
            &crypto, &ed, &TestCrl::default(), &dir, &dom_hash, CertFlags::NODE, 10, None
        ),
        Err(CertError::GroupMaskEscalation { requested: 0x0030, allowed: 0x0010 })
    );

    // 2. Compromised enroll01 attempts to mint a sub-sub-CA (`CertFlags::AUTHORITY`) -> BLOCKED!
    let rogue_subca = mint_test_cert(
        &crypto, &ed, 502, &enroll01_sign_pub, 100_002, 2043,
        CertFlags::NODE | CertFlags::AUTHORITY, 0x0010, (1, 100),
        dom_hash, [0x78u8; 32], Some(&[0x79u8; 32]),
    );
    assert_eq!(
        rogue_subca.verify_chain(
            &crypto, &ed, &TestCrl::default(), &dir, &dom_hash, CertFlags::NODE, 10, None
        ),
        Err(CertError::SubDelegationForbidden { depth: 1 })
    );
}

#[test]
fn test_6_3_revoking_dan_serial_501_invalidates_worker99_chain() {
    let crypto = crypto::DefaultAeadPrimitives;
    let ed = MockStrictEd25519(&crypto);
    let dom_hash = hash_auth_domain(&crypto, "lab.r9");

    let root_pub = [0x11u8; 32];
    let dan_sign_pub = [0x51u8; 32];
    let dan_cert = mint_test_cert(
        &crypto, &ed, 1, &root_pub, 501, 1006,
        CertFlags::USER | CertFlags::AUTHORITY, 0x2F, (1, 100),
        dom_hash, [0x52u8; 32], Some(&dan_sign_pub),
    );
    let worker_cert = mint_test_cert(
        &crypto, &ed, 501, &dan_sign_pub, 701, 1099,
        CertFlags::NODE | CertFlags::USER, 0x01, (1, 100),
        dom_hash, [0x99u8; 32], None,
    );

    let dir = TestDirectory {
        root_kid: 1,
        root_pub,
        sub_authorities: vec![(501, dan_cert, dan_sign_pub)],
    };

    // Glenda revokes ONLY Dan's serial (501) in `/n/dom/lab.r9/revoked.roar`
    let crl = TestCrl {
        min_epoch: 1,
        revoked_serials: vec![501],
        revoked_uids: vec![],
    };

    let err = worker_cert
        .verify_chain(&crypto, &ed, &crl, &dir, &dom_hash, CertFlags::NODE, 10, None)
        .unwrap_err();
    assert_eq!(err, CertError::RevokedSerial(501));
}
```