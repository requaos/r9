# Ed25519 `MeshCert` & `RoaringBitmap` CRL Integration for `factotum`

Extending `Noise_IKpsk2` to carry fixed-layout Ed25519 `MeshCert` credentials inside Message 1—and validating both peer certificates and `/n/dom` Certificate Revocation Lists (CRLs) via `RoaringBitmap`—turns `factotum` into an offline-capable PKI agent while fulfilling Section 4.4's $O(1)$ CRL requirement.

Because Message 1's payload is encrypted after both the ephemeral-static (`es`) and static-static (`ss`) Diffie-Hellman mixes (`-> e, es, s, ss`), placing the 152-byte `MeshCert` inside Message 1 hides the initiator's certificate, `principal_uid`, and group memberships from passive wire observers while cryptographically binding `MeshCert.static_x25519_pub` to the live X25519 static key `s` proven in the same packet.

---

## Architectural Deltas Across `crypto`, `ds`, and `factotum`

| Module | Key Types | Design & Wire Layout Delta |
|---|---|---|
| `crypto/src/cert.rs` | `MeshCert`, `SignedCrlHeader`, `Ed25519Verifier`, `Ed25519Signer` | Fixed 152-byte `#[repr(C)]` (`align == 1`) certificate (zero ASN.1/X.509 parsing) + 144-byte signed CRL envelope with monotonic `crl_seq` anti-rollback |
| `crypto/src/noise_ik.rs` | `ClientAuthPayload`, `CapGrant`, `InitiatorHandshake`, `ResponderHandshake` | Grows `MSG1_LEN` from `144` to `296` bytes (`16B` auth header + `152B` `MeshCert`); keeps `MSG2_LEN` at `112` bytes while packing `(cap_token, principal_uid, cert_serial, groups_mask)` into the 48-byte `CapGrant` |
| `sys/src/cmd/factotum/src/rpc.rs` | `DomainTrust`, `VerifiedCrl`, `KeyRing`, `RpcState` | Resolves unpinned responder keys from `/n/dom/<dom>/peers/<node_hex>.cert`, hot-reloads `/n/dom/<dom>/revoked.roar` into `ds` `RoaringBitmap` sets when `QTLEASED` version advances, and widens `QRPC` scratch buffer from `256` to `512` bytes |

---

## 1. Fixed-Layout `MeshCert` & Signed CRL Envelope (`crypto/src/cert.rs`)

Avoiding variable-length X.509/DER keeps the certificate parser in `#![no_std]` with `#![forbid(unsafe_code)]` and deterministic stack bounds. Domain names are hashed into a 16-byte `domain_hash` (`BLAKE3_128("r9 mesh authdom" || domain)`), and each certificate carries a 32-bit `serial_id` alongside a 32-bit `principal_uid` so revocations map directly onto 32-bit `RoaringBitmap` integers.

```rust
#![no_std]
#![forbid(unsafe_code)]

use crate::lane::AeadPrimitives;
use crate::noise_ik::node_id_from_pubkey;

pub const MESH_CERT_VERSION: u8 = 1;
pub const MESH_CERT_TBS_LEN: usize = 88;
pub const MESH_CERT_LEN: usize = 152; // 88B signed body + 64B Ed25519 signature

pub const SIGNED_CRL_MAGIC: [u8; 4] = *b"R9CR";
pub const SIGNED_CRL_VERSION: u8 = 1;
pub const SIGNED_CRL_TBS_LEN: usize = 80;
pub const SIGNED_CRL_HDR_LEN: usize = 144; // 80B signed header + 64B Ed25519 signature

pub const CERT_SIGN_DOMAIN: &[u8] = b"r9 mesh cert sig";
pub const CRL_SIGN_DOMAIN: &[u8]  = b"r9 mesh crl sig";
pub const AUTHDOM_HASH_DOMAIN: &[u8] = b"r9 mesh authdom";

/// Certificate role flags (`MeshCert::cert_flags`).
pub struct CertFlags;
impl CertFlags {
    pub const NONE: u8      = 0x00; // Uncertified static/pinned mode
    pub const NODE: u8      = 0x01; // Authorized to terminate/initiate node channels
    pub const USER: u8      = 0x02; // Carries user principal_uid + groups_mask
    pub const AUTHORITY: u8 = 0x04; // Permitted to sign sub-certificates / CRLs
}

/// Strict Ed25519 verification trait implemented by `crypto/`'s curve backend.
/// Implementations should enforce RFC 8032 / ZIP-215 canonical `S < L` and reject small-order `R`.
pub trait Ed25519Verifier {
    fn verify_strict(
        &self,
        pubkey: &[u8; 32],
        domain_sep: &[u8],
        msg: &[u8],
        signature: &[u8; 64],
    ) -> bool;
}

/// Ed25519 signing trait used by offline/authority tools such as `domctl`.
pub trait Ed25519Signer {
    fn pubkey_from_seed(&self, seed: &[u8; 32]) -> [u8; 32];
    fn sign(&self, seed: &[u8; 32], domain_sep: &[u8], msg: &[u8]) -> [u8; 64];
}

/// Abstract CRL lookup queried during handshake and `exportfs` `EXT_CAP_TOKEN` validation.
pub trait CrlChecker {
    fn min_valid_epoch(&self) -> u16;
    fn is_serial_revoked(&self, serial_id: u32) -> bool;
    fn is_principal_revoked(&self, principal_uid: u32) -> bool;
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

/// 152-byte fixed-layout Ed25519 certificate binding a static X25519 key to an auth domain.
#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MeshCert {
    pub version: u8,                  // 0:      MESH_CERT_VERSION (1), or 0 for empty slot
    pub cert_flags: u8,               // 1:      CertFlags bitmask
    pub valid_from_epoch_le: [u8; 2], // 2..4:   Inclusive start epoch
    pub expires_epoch_le: [u8; 2],    // 4..6:   Inclusive expiry epoch
    pub issuer_key_id_le: [u8; 2],    // 6..8:   Selects active Domain Authority Ed25519 key
    pub serial_id_le: [u8; 4],        // 8..12:  Dense u32 certificate serial for Roaring CRL
    pub principal_uid_le: [u8; 4],    // 12..16: Maps to `client_id` in EXT_CAP_TOKEN
    pub groups_mask_le: [u8; 8],      // 16..24: 64-bit volume / group ACL mask
    pub domain_hash: [u8; 16],        // 24..40: BLAKE3_128("r9 mesh authdom" || dom)
    pub node_id: [u8; 16],            // 40..56: BLAKE3_128("r9 mesh node id" || static_x25519_pub)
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

    pub fn valid_from_epoch(&self) -> u16 { u16::from_le_bytes(self.valid_from_epoch_le) }
    pub fn expires_epoch(&self) -> u16    { u16::from_le_bytes(self.expires_epoch_le) }
    pub fn issuer_key_id(&self) -> u16    { u16::from_le_bytes(self.issuer_key_id_le) }
    pub fn serial_id(&self) -> u32        { u32::from_le_bytes(self.serial_id_le) }
    pub fn principal_uid(&self) -> u32    { u32::from_le_bytes(self.principal_uid_le) }
    pub fn groups_mask(&self) -> u64      { u64::from_le_bytes(self.groups_mask_le) }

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

    pub fn sign_in_place<S: Ed25519Signer>(&mut self, signer: &S, authority_seed: &[u8; 32]) {
        let tbs = self.tbs_bytes();
        self.signature = signer.sign(authority_seed, CERT_SIGN_DOMAIN, &tbs);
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

    /// Full offline verification: version, domain binding, key/NodeId match, epoch window,
    /// RoaringBitmap CRL non-membership, and strict Ed25519 signature check.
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
        let derived_nid = node_id_from_pubkey(crypto, &self.static_x25519_pub);
        if !crypto.ct_eq(&self.node_id, &derived_nid) {
            return Err(CertError::NodeIdMismatch);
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

        let tbs = self.tbs_bytes();
        if !ed25519.verify_strict(authority_pubkey, CERT_SIGN_DOMAIN, &tbs, &self.signature) {
            return Err(CertError::SignatureInvalid);
        }
        Ok(())
    }
}

/// 144-byte signed header prefixing `/n/dom/<dom>/revoked.roar`.
/// Wire file layout:
///   [0..144]                           SignedCrlHeader
///   [144 .. 144 + serials_roar_len]    Serialized RoaringBitmap of revoked cert `serial_id`s
///   [.. + uids_roar_len]               Serialized RoaringBitmap of revoked `principal_uid`s
#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SignedCrlHeader {
    pub magic: [u8; 4],               // 0..4:    b"R9CR"
    pub version: u8,                  // 4:       SIGNED_CRL_VERSION (1)
    pub flags: u8,                    // 5:       Reserved (0)
    pub issuer_key_id_le: [u8; 2],    // 6..8:    Signing Domain Authority key ID
    pub crl_seq_le: [u8; 8],          // 8..16:   Strictly monotonic sequence (anti-rollback)
    pub min_valid_epoch_le: [u8; 2],  // 16..18:  Emergency domain-wide epoch floor
    pub reserved: [u8; 6],            // 18..24:  Zero
    pub domain_hash: [u8; 16],        // 24..40:  BLAKE3_128("r9 mesh authdom" || dom)
    pub serials_roar_len_le: [u8; 4], // 40..44:  Byte length of revoked serials RoaringBitmap
    pub uids_roar_len_le: [u8; 4],    // 44..48:  Byte length of revoked UIDs RoaringBitmap
    pub body_blake3: [u8; 32],        // 48..80:  BLAKE3 over (serials_roar || uids_roar)
    pub signature: [u8; 64],          // 80..144: Ed25519 signature over bytes[0..80]
}

const _: () = assert!(core::mem::size_of::<SignedCrlHeader>() == SIGNED_CRL_HDR_LEN);
const _: () = assert!(core::mem::align_of::<SignedCrlHeader>() == 1);

impl SignedCrlHeader {
    pub fn issuer_key_id(&self) -> u16      { u16::from_le_bytes(self.issuer_key_id_le) }
    pub fn crl_seq(&self) -> u64            { u64::from_le_bytes(self.crl_seq_le) }
    pub fn min_valid_epoch(&self) -> u16    { u16::from_le_bytes(self.min_valid_epoch_le) }
    pub fn serials_roar_len(&self) -> usize { u32::from_le_bytes(self.serials_roar_len_le) as usize }
    pub fn uids_roar_len(&self) -> usize    { u32::from_le_bytes(self.uids_roar_len_le) as usize }

    pub fn tbs_bytes(&self) -> [u8; SIGNED_CRL_TBS_LEN] {
        let mut out = [0u8; SIGNED_CRL_TBS_LEN];
        out[0..4].copy_from_slice(&self.magic);
        out[4] = self.version;
        out[5] = self.flags;
        out[6..8].copy_from_slice(&self.issuer_key_id_le);
        out[8..16].copy_from_slice(&self.crl_seq_le);
        out[16..18].copy_from_slice(&self.min_valid_epoch_le);
        out[18..24].copy_from_slice(&self.reserved);
        out[24..40].copy_from_slice(&self.domain_hash);
        out[40..44].copy_from_slice(&self.serials_roar_len_le);
        out[44..48].copy_from_slice(&self.uids_roar_len_le);
        out[48..80].copy_from_slice(&self.body_blake3);
        out
    }

    pub fn to_bytes(&self) -> [u8; SIGNED_CRL_HDR_LEN] {
        let mut out = [0u8; SIGNED_CRL_HDR_LEN];
        out[0..SIGNED_CRL_TBS_LEN].copy_from_slice(&self.tbs_bytes());
        out[SIGNED_CRL_TBS_LEN..SIGNED_CRL_HDR_LEN].copy_from_slice(&self.signature);
        out
    }

    /// Verifies header framing, monotonic sequence progress, domain match, BLAKE3 body digest,
    /// and Ed25519 authority signature before deserializing the two RoaringBitmap slices.
    pub fn decode_and_verify<'a, C: AeadPrimitives, V: Ed25519Verifier>(
        crypto: &C,
        ed25519: &V,
        raw_file: &'a [u8],
        expected_domain_hash: &[u8; 16],
        min_accepted_seq: u64,
        resolve_authority_key: impl FnOnce(u16) -> Option<[u8; 32]>,
    ) -> Result<(Self, &'a [u8], &'a [u8]), CertError> {
        if raw_file.len() < SIGNED_CRL_HDR_LEN {
            return Err(CertError::Truncated);
        }
        if raw_file[0..4] != SIGNED_CRL_MAGIC || raw_file[4] != SIGNED_CRL_VERSION || raw_file[5] != 0 {
            return Err(CertError::CrlMagicOrVersionInvalid);
        }
        if raw_file[18..24] != [0u8; 6] {
            return Err(CertError::CrlMagicOrVersionInvalid);
        }

        let mut hdr = Self {
            magic: SIGNED_CRL_MAGIC,
            version: raw_file[4],
            flags: raw_file[5],
            issuer_key_id_le: [raw_file[6], raw_file[7]],
            crl_seq_le: [0; 8],
            min_valid_epoch_le: [raw_file[16], raw_file[17]],
            reserved: [0; 6],
            domain_hash: [0; 16],
            serials_roar_len_le: [0; 4],
            uids_roar_len_le: [0; 4],
            body_blake3: [0; 32],
            signature: [0; 64],
        };
        hdr.crl_seq_le.copy_from_slice(&raw_file[8..16]);
        hdr.domain_hash.copy_from_slice(&raw_file[24..40]);
        hdr.serials_roar_len_le.copy_from_slice(&raw_file[40..44]);
        hdr.uids_roar_len_le.copy_from_slice(&raw_file[44..48]);
        hdr.body_blake3.copy_from_slice(&raw_file[48..80]);
        hdr.signature.copy_from_slice(&raw_file[80..144]);

        if !crypto.ct_eq(&hdr.domain_hash, expected_domain_hash) {
            return Err(CertError::DomainMismatch);
        }
        let seq = hdr.crl_seq();
        if seq < min_accepted_seq {
            return Err(CertError::CrlStaleSequence { incoming: seq, current: min_accepted_seq });
        }

        let s_len = hdr.serials_roar_len();
        let u_len = hdr.uids_roar_len();
        let expected_total = SIGNED_CRL_HDR_LEN
            .checked_add(s_len)
            .and_then(|n| n.checked_add(u_len))
            .ok_or(CertError::Truncated)?;
        if raw_file.len() != expected_total {
            return Err(CertError::Truncated);
        }

        let auth_pub = resolve_authority_key(hdr.issuer_key_id())
            .ok_or(CertError::UnknownIssuerKey(hdr.issuer_key_id()))?;
        if !ed25519.verify_strict(
            &auth_pub,
            CRL_SIGN_DOMAIN,
            &raw_file[0..SIGNED_CRL_TBS_LEN],
            &hdr.signature,
        ) {
            return Err(CertError::SignatureInvalid);
        }

        let serials_slice = &raw_file[SIGNED_CRL_HDR_LEN..SIGNED_CRL_HDR_LEN + s_len];
        let uids_slice = &raw_file[SIGNED_CRL_HDR_LEN + s_len..expected_total];
        let computed_digest = crypto.unkeyed_blake3_pair(serials_slice, uids_slice);
        if !crypto.ct_eq(&computed_digest, &hdr.body_blake3) {
            return Err(CertError::CrlBodyDigestMismatch);
        }

        Ok((hdr, serials_slice, uids_slice))
    }
}
```

---

## 2. Updated `Noise_IKpsk2` Message 1 & `CapGrant` (`crypto/src/noise_ik.rs`)

Message 1's encrypted body expands from `16` bytes to `168` bytes (`ClientAuthPayload = 16B metadata + 152B MeshCert`), bringing `MSG1_LEN` to **296 bytes** (`32B e_c + 64B sealed s_c + 200B sealed ClientAuthPayload`). During `DECISION P9` in-band re-keying, the standard-form `Twrite` transcript frame absorbs $4 + 1 + 2 + 4 + 8 + 4 + 296 = 319$ unpadded bytes.

Meanwhile, `MSG2_LEN` remains **112 bytes**, packing `(cap_token[32], principal_uid_le[4], cert_serial_le[4], groups_mask_le[8])` into the existing 48-byte `CapGrant` plaintext.

```rust
#![no_std]
#![forbid(unsafe_code)]

use crate::cert::{CertError, MeshCert, MESH_CERT_LEN};
use crate::lane::{AeadPrimitives, ScrubBytes};

pub const NOISE_PROTOCOL_NAME: &[u8] = b"Noise_IKpsk2_25519_ChaChaBLAKE3_BLAKE3";

pub const CLIENT_AUTH_PAYLOAD_LEN: usize = 16 + MESH_CERT_LEN; // 168 bytes
pub const CAP_GRANT_LEN: usize = 48;

pub const MSG1_LEN: usize = 32 + (32 + 32) + (CLIENT_AUTH_PAYLOAD_LEN + 32); // 296 bytes
pub const MSG2_LEN: usize = 32 + (CAP_GRANT_LEN + 32);                       // 112 bytes

pub const AUTH_FLAG_HAS_CERT: u8 = 0x01;

pub trait Dh25519 {
    fn pubkey_from_secret(&self, secret: &[u8; 32]) -> [u8; 32];
    fn dh(&self, secret: &[u8; 32], peer_pub: &[u8; 32]) -> Option<ScrubBytes<32>>;
}

/// 168-byte plaintext encrypted under `(es, ss)` at the tail of `Noise_IKpsk2` Message 1.
#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ClientAuthPayload {
    pub auth_flags: u8,            // 0:      AUTH_FLAG_HAS_CERT (0x01) or 0x00 (pinned static mode)
    pub reserved: [u8; 3],         // 1..4:   Zero
    pub client_epoch_le: [u8; 2],  // 4..6:   Initiator's observed domain epoch
    pub mount_flags_le: [u8; 2],   // 6..8:   Requested mount policy flags
    pub nonce_salt: [u8; 8],       // 8..16:  Fresh per-mount client entropy
    pub cert: MeshCert,            // 16..168: Initiator's 152-byte Ed25519 MeshCert
}

const _: () = assert!(core::mem::size_of::<ClientAuthPayload>() == CLIENT_AUTH_PAYLOAD_LEN);
const _: () = assert!(core::mem::align_of::<ClientAuthPayload>() == 1);

impl ClientAuthPayload {
    pub fn to_bytes(&self) -> [u8; CLIENT_AUTH_PAYLOAD_LEN] {
        let mut out = [0u8; CLIENT_AUTH_PAYLOAD_LEN];
        out[0] = self.auth_flags;
        out[1..4].copy_from_slice(&self.reserved);
        out[4..6].copy_from_slice(&self.client_epoch_le);
        out[6..8].copy_from_slice(&self.mount_flags_le);
        out[8..16].copy_from_slice(&self.nonce_salt);
        out[16..168].copy_from_slice(&self.cert.to_bytes());
        out
    }

    pub fn from_bytes(buf: &[u8; CLIENT_AUTH_PAYLOAD_LEN]) -> Result<Self, NoiseError> {
        if buf[1..4] != [0u8; 3] {
            return Err(NoiseError::MalformedAuthPayload);
        }
        let cert = MeshCert::from_bytes(&buf[16..168]).map_err(NoiseError::Certificate)?;
        Ok(Self {
            auth_flags: buf[0],
            reserved: [0; 3],
            client_epoch_le: [buf[4], buf[5]],
            mount_flags_le: [buf[6], buf[7]],
            nonce_salt: [buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15]],
            cert,
        })
    }

    pub const fn has_cert(&self) -> bool {
        (self.auth_flags & AUTH_FLAG_HAS_CERT) != 0
    }
}

/// 48-byte capability grant encrypted inside `Noise_IKpsk2` Message 2.
#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct CapGrant {
    pub cap_token: [u8; 32],        // 0..32:  EXT_CAP_TOKEN (Keyed BLAKE3 over principal + serial + epoch)
    pub principal_uid_le: [u8; 4],  // 32..36: Authenticated client_id / UID
    pub cert_serial_le: [u8; 4],    // 36..40: Initiator MeshCert serial_id (for live CRL checks)
    pub groups_mask_le: [u8; 8],    // 40..48: Authorized group/volume bitmask
}

const _: () = assert!(core::mem::size_of::<CapGrant>() == CAP_GRANT_LEN);
const _: () = assert!(core::mem::align_of::<CapGrant>() == 1);

impl CapGrant {
    pub fn to_bytes(&self) -> [u8; CAP_GRANT_LEN] {
        let mut out = [0u8; CAP_GRANT_LEN];
        out[0..32].copy_from_slice(&self.cap_token);
        out[32..36].copy_from_slice(&self.principal_uid_le);
        out[36..40].copy_from_slice(&self.cert_serial_le);
        out[40..48].copy_from_slice(&self.groups_mask_le);
        out
    }

    pub fn from_bytes(buf: &[u8; CAP_GRANT_LEN]) -> Self {
        let mut cap_token = [0u8; 32];
        let mut principal_uid_le = [0u8; 4];
        let mut cert_serial_le = [0u8; 4];
        let mut groups_mask_le = [0u8; 8];
        cap_token.copy_from_slice(&buf[0..32]);
        principal_uid_le.copy_from_slice(&buf[32..36]);
        cert_serial_le.copy_from_slice(&buf[36..40]);
        groups_mask_le.copy_from_slice(&buf[40..48]);
        Self { cap_token, principal_uid_le, cert_serial_le, groups_mask_le }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum NoiseError {
    BufferSizeMismatch,
    LowOrderPoint,
    MacVerificationFailed,
    InvalidStateTransition,
    MalformedAuthPayload,
    Certificate(CertError),
}

pub struct HandshakeOutcome {
    pub session_secret: ScrubBytes<32>,
    pub peer_static_pub: [u8; 32],
    pub peer_node_id: [u8; 16],
    pub cap_grant: CapGrant,
}

pub fn node_id_from_pubkey<C: AeadPrimitives>(crypto: &C, pubkey: &[u8; 32]) -> [u8; 16] {
    let full = crypto.unkeyed_blake3_pair(b"r9 mesh node id", pubkey);
    let mut id = [0u8; 16];
    id.copy_from_slice(&full[0..16]);
    id
}

// Handshake methods on `InitiatorHandshake` & `ResponderHandshake` updated for 296B Msg1:

impl InitiatorHandshake {
    pub fn write_msg1<C: AeadPrimitives, D: Dh25519>(
        &mut self,
        crypto: &C,
        dh: &D,
        auth_payload: &ClientAuthPayload,
        out: &mut [u8; MSG1_LEN],
    ) -> Result<(), NoiseError> {
        if self.msg1_sent {
            return Err(NoiseError::InvalidStateTransition);
        }
        let ephem_pub = dh.pubkey_from_secret(self.local_ephem_sec.expose());
        out[0..32].copy_from_slice(&ephem_pub);
        self.sym.mix_hash(crypto, &ephem_pub);

        let es = dh
            .dh(self.local_ephem_sec.expose(), &self.remote_static_pub)
            .ok_or(NoiseError::LowOrderPoint)?;
        self.sym.mix_key(crypto, es.expose());

        self.sym.encrypt_and_hash(crypto, &self.local_static_pub, &mut out[32..96])?;

        let ss = dh
            .dh(self.local_static_sec.expose(), &self.remote_static_pub)
            .ok_or(NoiseError::LowOrderPoint)?;
        self.sym.mix_key(crypto, ss.expose());

        let plain_auth = auth_payload.to_bytes();
        self.sym.encrypt_and_hash(crypto, &plain_auth, &mut out[96..MSG1_LEN])?;
        self.msg1_sent = true;
        Ok(())
    }

    pub fn read_msg2<C: AeadPrimitives, D: Dh25519>(
        mut self,
        crypto: &C,
        dh: &D,
        msg2: &[u8; MSG2_LEN],
    ) -> Result<HandshakeOutcome, NoiseError> {
        if !self.msg1_sent {
            return Err(NoiseError::InvalidStateTransition);
        }
        let mut peer_ephem_pub = [0u8; 32];
        peer_ephem_pub.copy_from_slice(&msg2[0..32]);
        self.sym.mix_hash(crypto, &peer_ephem_pub);

        let ee = dh
            .dh(self.local_ephem_sec.expose(), &peer_ephem_pub)
            .ok_or(NoiseError::LowOrderPoint)?;
        self.sym.mix_key(crypto, ee.expose());

        let se = dh
            .dh(self.local_static_sec.expose(), &peer_ephem_pub)
            .ok_or(NoiseError::LowOrderPoint)?;
        self.sym.mix_key(crypto, se.expose());

        self.sym.mix_key_and_hash(crypto, self.psk.expose());

        let mut raw_grant = [0u8; CAP_GRANT_LEN];
        self.sym.decrypt_and_hash(crypto, &msg2[32..MSG2_LEN], &mut raw_grant)?;

        self.local_ephem_sec.scrub();
        let session_secret = self.sym.split_session_secret(crypto);
        let peer_node_id = node_id_from_pubkey(crypto, &self.remote_static_pub);

        Ok(HandshakeOutcome {
            session_secret,
            peer_static_pub: self.remote_static_pub,
            peer_node_id,
            cap_grant: CapGrant::from_bytes(&raw_grant),
        })
    }
}

impl ResponderHandshake {
    pub fn read_msg1<C: AeadPrimitives, D: Dh25519>(
        &mut self,
        crypto: &C,
        dh: &D,
        msg1: &[u8; MSG1_LEN],
    ) -> Result<([u8; 32], ClientAuthPayload), NoiseError> {
        if self.peer_static_pub.is_some() {
            return Err(NoiseError::InvalidStateTransition);
        }
        let mut re = [0u8; 32];
        re.copy_from_slice(&msg1[0..32]);
        self.sym.mix_hash(crypto, &re);

        let es = dh
            .dh(self.local_static_sec.expose(), &re)
            .ok_or(NoiseError::LowOrderPoint)?;
        self.sym.mix_key(crypto, es.expose());

        let mut initiator_static_pub = [0u8; 32];
        self.sym.decrypt_and_hash(crypto, &msg1[32..96], &mut initiator_static_pub)?;

        let ss = dh
            .dh(self.local_static_sec.expose(), &initiator_static_pub)
            .ok_or(NoiseError::LowOrderPoint)?;
        self.sym.mix_key(crypto, ss.expose());

        let mut raw_auth = [0u8; CLIENT_AUTH_PAYLOAD_LEN];
        self.sym.decrypt_and_hash(crypto, &msg1[96..MSG1_LEN], &mut raw_auth)?;
        let auth_payload = ClientAuthPayload::from_bytes(&raw_auth)?;

        if auth_payload.has_cert()
            && !crypto.ct_eq(&auth_payload.cert.static_x25519_pub, &initiator_static_pub)
        {
            return Err(NoiseError::Certificate(CertError::PublicKeyMismatch));
        }

        self.peer_ephem_pub = Some(re);
        self.peer_static_pub = Some(initiator_static_pub);
        Ok((initiator_static_pub, auth_payload))
    }

    pub fn write_msg2<C: AeadPrimitives, D: Dh25519>(
        mut self,
        crypto: &C,
        dh: &D,
        grant: &CapGrant,
        out: &mut [u8; MSG2_LEN],
    ) -> Result<HandshakeOutcome, NoiseError> {
        let re = self.peer_ephem_pub.ok_or(NoiseError::InvalidStateTransition)?;
        let rs = self.peer_static_pub.ok_or(NoiseError::InvalidStateTransition)?;

        let ephem_pub = dh.pubkey_from_secret(self.local_ephem_sec.expose());
        out[0..32].copy_from_slice(&ephem_pub);
        self.sym.mix_hash(crypto, &ephem_pub);

        let ee = dh
            .dh(self.local_ephem_sec.expose(), &re)
            .ok_or(NoiseError::LowOrderPoint)?;
        self.sym.mix_key(crypto, ee.expose());

        let se = dh
            .dh(self.local_static_sec.expose(), &rs)
            .ok_or(NoiseError::LowOrderPoint)?;
        self.sym.mix_key(crypto, se.expose());

        self.sym.mix_key_and_hash(crypto, self.psk.expose());

        let raw_grant = grant.to_bytes();
        self.sym.encrypt_and_hash(crypto, &raw_grant, &mut out[32..MSG2_LEN])?;

        self.local_ephem_sec.scrub();
        let session_secret = self.sym.split_session_secret(crypto);
        let peer_node_id = node_id_from_pubkey(crypto, &rs);

        Ok(HandshakeOutcome {
            session_secret,
            peer_static_pub: rs,
            peer_node_id,
            cap_grant: *grant,
        })
    }
}
```

---

## 3. `factotum` `KeyRing`, `/n/dom` Discovery & `RoaringBitmap` CRL (`sys/src/cmd/factotum/src/rpc.rs`)

> **Buffer Size Note:** Because `MSG1_LEN` is now `296` bytes (`"write "` + `296B` = `302` bytes), widen `scratch` in `FactotumServer::handle_read` (`QRPC` arm) and `rpc_msg1` in `port/src/devmnt.rs` from `256` bytes to `512` bytes (`[0u8; 6 + MSG1_LEN]`).

```rust
#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fs;

use crypto::cert::{
    hash_auth_domain, CertError, CertFlags, CrlChecker, Ed25519Verifier, MeshCert,
    SignedCrlHeader, MESH_CERT_LEN,
};
use crypto::lane::{AeadPrimitives, ScrubBytes};
use crypto::noise_ik::{CapGrant, ClientAuthPayload, AUTH_FLAG_HAS_CERT};

pub trait RoaringSet: Default {
    fn deserialize_checked(bytes: &[u8]) -> Result<Self, &'static str>
    where
        Self: Sized;
    fn contains_u32(&self, val: u32) -> bool;
}

pub struct VerifiedCrl<B: RoaringSet> {
    pub crl_seq: u64,
    pub min_valid_epoch: u16,
    pub revoked_serials: B,
    pub revoked_principals: B,
}

impl<B: RoaringSet> Default for VerifiedCrl<B> {
    fn default() -> Self {
        Self {
            crl_seq: 0,
            min_valid_epoch: 1,
            revoked_serials: B::default(),
            revoked_principals: B::default(),
        }
    }
}

impl<B: RoaringSet> CrlChecker for VerifiedCrl<B> {
    fn min_valid_epoch(&self) -> u16 { self.min_valid_epoch }
    fn is_serial_revoked(&self, serial_id: u32) -> bool { self.revoked_serials.contains_u32(serial_id) }
    fn is_principal_revoked(&self, principal_uid: u32) -> bool {
        self.revoked_principals.contains_u32(principal_uid)
    }
}

pub struct LocalIdentity {
    pub user: String,
    pub static_priv: ScrubBytes<32>,
    pub static_pub: [u8; 32],
    pub psk: ScrubBytes<32>,
    pub local_cert: MeshCert,
}

#[derive(Copy, Clone)]
pub struct CachedPeerCert {
    pub cert: MeshCert,
    pub verified_at_crl_seq: u64,
}

pub struct DomainTrust<B: RoaringSet> {
    pub domain_name: String,
    pub domain_hash: [u8; 16],
    pub current_epoch: u16,
    pub allow_unpinned_static_fallback: bool,
    pub authority_keys: HashMap<u16, [u8; 32]>,
    pub identity: Option<LocalIdentity>,
    pub pinned_peers: HashMap<[u8; 16], [u8; 32]>,
    pub cached_peers: HashMap<[u8; 16], CachedPeerCert>,
    pub crl: VerifiedCrl<B>,
}

pub struct KeyRing<B: RoaringSet> {
    domains: HashMap<String, DomainTrust<B>>,
    cap_signing_secret: ScrubBytes<32>,
    dom_mount_root: String,
    next_fallback_uid: u32,
}

impl<B: RoaringSet> KeyRing<B> {
    pub fn refresh_domain_crl<C: AeadPrimitives, V: Ed25519Verifier>(
        &mut self,
        crypto: &C,
        ed25519: &V,
        dom_name: &str,
    ) -> Result<(), CertError> {
        let Some(dom) = self.domains.get_mut(dom_name) else {
            return Ok(());
        };
        if dom.authority_keys.is_empty() {
            return Ok(());
        }

        let crl_path = format!("{}/{}/revoked.roar", self.dom_mount_root, dom_name);
        let Ok(raw) = fs::read(&crl_path) else {
            return Ok(()); // Partition-safe: retain highest verified resident CRL
        };

        let expected_hash = dom.domain_hash;
        let min_seq = dom.crl.crl_seq;
        let auth_map = &dom.authority_keys;

        let (hdr, serials_bytes, uids_bytes) = SignedCrlHeader::decode_and_verify(
            crypto,
            ed25519,
            &raw,
            &expected_hash,
            min_seq,
            |kid| auth_map.get(&kid).copied(),
        )?;

        if hdr.crl_seq() == dom.crl.crl_seq && dom.crl.crl_seq != 0 {
            return Ok(());
        }

        let revoked_serials = B::deserialize_checked(serials_bytes)
            .map_err(|_| CertError::CrlMagicOrVersionInvalid)?;
        let revoked_principals = B::deserialize_checked(uids_bytes)
            .map_err(|_| CertError::CrlMagicOrVersionInvalid)?;

        dom.crl.crl_seq = hdr.crl_seq();
        dom.crl.min_valid_epoch = hdr.min_valid_epoch();
        dom.crl.revoked_serials = revoked_serials;
        dom.crl.revoked_principals = revoked_principals;
        if hdr.min_valid_epoch() > dom.current_epoch {
            dom.current_epoch = hdr.min_valid_epoch();
        }
        Ok(())
    }

    pub fn resolve_responder_pubkey<C: AeadPrimitives, V: Ed25519Verifier>(
        &mut self,
        crypto: &C,
        ed25519: &V,
        dom_name: &str,
        node_id: &[u8; 16],
    ) -> Result<[u8; 32], &'static str> {
        let _ = self.refresh_domain_crl(crypto, ed25519, dom_name);

        let dom = self.domains.get_mut(dom_name).ok_or("unknown domain")?;
        if let Some(&pinned_rs) = dom.pinned_peers.get(node_id) {
            return Ok(pinned_rs);
        }

        if let Some(entry) = dom.cached_peers.get(node_id).copied() {
            let auth_pub = dom
                .authority_keys
                .get(&entry.cert.issuer_key_id())
                .ok_or("missing issuer key")?;
            if entry.verified_at_crl_seq == dom.crl.crl_seq
                && entry.cert.expires_epoch() >= dom.current_epoch
            {
                return Ok(entry.cert.static_x25519_pub);
            }
            if entry
                .cert
                .verify(
                    crypto,
                    ed25519,
                    &dom.crl,
                    &dom.domain_hash,
                    auth_pub,
                    CertFlags::NODE,
                    dom.current_epoch,
                    None,
                )
                .is_ok()
            {
                dom.cached_peers.insert(
                    *node_id,
                    CachedPeerCert { cert: entry.cert, verified_at_crl_seq: dom.crl.crl_seq },
                );
                return Ok(entry.cert.static_x25519_pub);
            }
            dom.cached_peers.remove(node_id);
        }

        let peer_path = format!(
            "{}/{}/peers/{}.cert",
            self.dom_mount_root,
            dom_name,
            hex_encode_16(node_id)
        );
        let raw_cert = fs::read(&peer_path).map_err(|_| "needkey peer cert not in /n/dom")?;
        if raw_cert.len() != MESH_CERT_LEN {
            return Err("malformed peer cert size");
        }
        let cert = MeshCert::from_bytes(&raw_cert).map_err(|_| "corrupt peer cert")?;
        if &cert.node_id != node_id {
            return Err("peer cert node_id mismatch");
        }
        let auth_pub = dom
            .authority_keys
            .get(&cert.issuer_key_id())
            .ok_or("unknown peer cert issuer")?;

        cert.verify(
            crypto,
            ed25519,
            &dom.crl,
            &dom.domain_hash,
            auth_pub,
            CertFlags::NODE,
            dom.current_epoch,
            None,
        )
        .map_err(|_| "peer cert rejected or revoked")?;

        dom.cached_peers.insert(
            *node_id,
            CachedPeerCert { cert, verified_at_crl_seq: dom.crl.crl_seq },
        );
        Ok(cert.static_x25519_pub)
    }

    pub fn verify_initiator_and_mint_grant<C: AeadPrimitives, V: Ed25519Verifier>(
        &mut self,
        crypto: &C,
        ed25519: &V,
        dom_name: &str,
        initiator_pub: &[u8; 32],
        payload: &ClientAuthPayload,
    ) -> Result<CapGrant, &'static str> {
        let _ = self.refresh_domain_crl(crypto, ed25519, dom_name);
        let dom = self.domains.get(dom_name).ok_or("unknown domain")?;

        let (principal_uid, cert_serial, groups_mask, epoch) = if payload.has_cert() {
            let auth_pub = dom
                .authority_keys
                .get(&payload.cert.issuer_key_id())
                .ok_or("unknown initiator cert authority")?;

            payload
                .cert
                .verify(
                    crypto,
                    ed25519,
                    &dom.crl,
                    &dom.domain_hash,
                    auth_pub,
                    CertFlags::NODE,
                    dom.current_epoch,
                    Some(initiator_pub),
                )
                .map_err(|_| "initiator MeshCert invalid or revoked")?;

            let uid = payload.cert.principal_uid().max(1);
            (uid, payload.cert.serial_id(), payload.cert.groups_mask(), dom.current_epoch)
        } else if dom.allow_unpinned_static_fallback || dom.authority_keys.is_empty() {
            let nid = crypto::noise_ik::node_id_from_pubkey(crypto, initiator_pub);
            let Some(pinned_pub) = dom.pinned_peers.get(&nid) else {
                return Err("unpinned peer without MeshCert");
            };
            if !crypto.ct_eq(pinned_pub, initiator_pub) {
                return Err("pinned pubkey mismatch");
            }
            let uid = self.next_fallback_uid.max(1);
            self.next_fallback_uid = uid.wrapping_add(1).max(1);
            (uid, 0u32, u64::MAX, dom.current_epoch)
        } else {
            return Err("domain requires Ed25519 MeshCert");
        };

        let mut token_input = [0u8; 50];
        token_input[0..32].copy_from_slice(initiator_pub);
        token_input[32..36].copy_from_slice(&principal_uid.to_le_bytes());
        token_input[36..40].copy_from_slice(&cert_serial.to_le_bytes());
        token_input[40..48].copy_from_slice(&groups_mask.to_le_bytes());
        token_input[48..50].copy_from_slice(&epoch.to_le_bytes());

        let cap_token = crypto.keyed_blake3(
            self.cap_signing_secret.expose(),
            b"r9 ext cap token",
            &token_input,
        );

        Ok(CapGrant {
            cap_token,
            principal_uid_le: principal_uid.to_le_bytes(),
            cert_serial_le: cert_serial.to_le_bytes(),
            groups_mask_le: groups_mask.to_le_bytes(),
        })
    }

    pub fn load_domain_ca<C: AeadPrimitives>(
        &mut self,
        crypto: &C,
        dom_name: &str,
        kid: u16,
        initial_epoch: u16,
        ed25519_pub: [u8; 32],
    ) {
        let domain_hash = hash_auth_domain(crypto, dom_name);
        let entry = self.domains.entry(dom_name.to_string()).or_insert_with(|| DomainTrust {
            domain_name: dom_name.to_string(),
            domain_hash,
            current_epoch: initial_epoch.max(1),
            allow_unpinned_static_fallback: false,
            authority_keys: HashMap::new(),
            identity: None,
            pinned_peers: HashMap::new(),
            cached_peers: HashMap::new(),
            crl: VerifiedCrl::default(),
        });
        entry.current_epoch = entry.current_epoch.max(initial_epoch);
        entry.authority_keys.insert(kid, ed25519_pub);
    }
}

pub fn build_initiator_auth_payload(
    id: &LocalIdentity,
    current_epoch: u16,
    mount_flags: u16,
    entropy_32: &[u8; 32],
) -> ClientAuthPayload {
    let mut nonce_salt = [0u8; 8];
    nonce_salt.copy_from_slice(&entropy_32[0..8]);
    let has_cert = !id.local_cert.is_empty();
    ClientAuthPayload {
        auth_flags: if has_cert { AUTH_FLAG_HAS_CERT } else { 0 },
        reserved: [0; 3],
        client_epoch_le: current_epoch.to_le_bytes(),
        mount_flags_le: mount_flags.to_le_bytes(),
        nonce_salt,
        cert: id.local_cert,
    }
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

## 4. Live Pooled-Channel Enforcement in `exportfs` & Gate Pins

Store `(principal_uid, cert_serial, groups_mask)` alongside each active `cap_token` in the server's token table so `ExportVfs::verify_cap_token` cuts off revoked certificates or UIDs on existing pooled connections immediately in $O(1)$:

```rust
#[inline]
pub fn verify_active_cap_entry<R: crypto::cert::CrlChecker>(
    crl: &R,
    principal_uid: u32,
    cert_serial: u32,
) -> Option<u32> {
    if cert_serial != 0 && crl.is_serial_revoked(cert_serial) {
        return None;
    }
    if principal_uid != 0 && crl.is_principal_revoked(principal_uid) {
        return None;
    }
    Some(principal_uid)
}
```

### Verification Gate Pins
* `mesh_cert_rejects_mismatched_x25519_key_and_expired_epoch`
* `signed_crl_rejects_stale_sequence_and_tampered_roaring_body`
* `factotum_noise_ik_discovers_peer_cert_and_enforces_roaring_crl`