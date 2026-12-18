//! Ed25519 mesh certificates, signed CRL headers and revocation lookups.
//!
//! The 152-byte `MeshCert` carries a 16-byte domain hash and `u32` serial
//! and principal IDs for revocation lookups. The 144-byte `SignedCrlHeader`
//! binds the bitmap digest and a monotonic `crl_seq` to prevent rollback.
//!
//! [`Ed25519Verifier`] and [`Ed25519Signer`] operate on `domain_sep || TBS`.

use zeroize::Zeroizing;

use crate::mac::Blake3;
use crate::noise_ik::node_id_from_pubkey;

/// Certificate format version.
pub const MESH_CERT_VERSION: u8 = 1;
/// The signed body length: 88 bytes.
pub const MESH_CERT_TBS_LEN: usize = 88;
/// The whole certificate: 88-byte body + 64-byte Ed25519 signature.
pub const MESH_CERT_LEN: usize = 152;

/// The CRL envelope's magic.
pub const SIGNED_CRL_MAGIC: [u8; 4] = *b"R9CR";
/// The CRL envelope's version.
pub const SIGNED_CRL_VERSION: u8 = 1;
/// The signed CRL body length: 80 bytes.
pub const SIGNED_CRL_TBS_LEN: usize = 80;
/// The whole signed CRL header: 80-byte body + 64-byte signature.
pub const SIGNED_CRL_HDR_LEN: usize = 144;

/// The certificate signature domain separator.
pub const CERT_SIGN_DOMAIN: &[u8] = b"r9 mesh cert sig";
/// The CRL signature domain separator.
pub const CRL_SIGN_DOMAIN: &[u8] = b"r9 mesh crl sig";
/// The auth-domain hash domain separator.
pub const AUTHDOM_HASH_DOMAIN: &[u8] = b"r9 mesh authdom";
/// The dual-key authority binding domain separator.
pub const AUTHKEY_BIND_DOMAIN: &[u8] = b"r9 mesh auth key";
/// The `[MeshCert 152][ed25519_sign_pub 32]` delegated authority record.
pub const DELEGATED_AUTH_RECORD_LEN: usize = MESH_CERT_LEN + 32;
/// The hard upper bound on certificate chain hops.
pub const MAX_CERT_CHAIN_DEPTH: usize = 3;
/// The most delegated authorities a peer may present above its leaf.
pub const MAX_PRESENTED_AUTHORITIES: usize = MAX_CERT_CHAIN_DEPTH - 1;

/// A delegated authority as a peer presents it: its AUTHORITY certificate
/// and the Ed25519 signing key that certificate's NodeId binds.
pub type PresentedAuthority = (MeshCert, [u8; 32]);

/// Certificate role flags.
pub struct CertFlags;
impl CertFlags {
    /// Uncertified static/pinned mode.
    pub const NONE: u8 = 0x00;
    /// Authorized to terminate or initiate node channels.
    pub const NODE: u8 = 0x01;
    /// Carries a user principal and groups mask.
    pub const USER: u8 = 0x02;
    /// Permitted to sign sub-certificates and CRLs.
    pub const AUTHORITY: u8 = 0x04;
}

/// Strict Ed25519 verification over `domain_sep || msg`.
pub trait Ed25519Verifier {
    /// Verify `signature` under `pubkey`; the implementation must reject
    /// non-canonical `S` and small-order `R`.
    fn verify_strict(
        &self,
        pubkey: &[u8; 32],
        domain_sep: &[u8],
        msg: &[u8],
        signature: &[u8; 64],
    ) -> bool;
}

/// Ed25519 signing for offline authority tools such as `domctl`.
pub trait Ed25519Signer {
    /// The public key for a 32-byte Ed25519 seed.
    fn pubkey_from_seed(&self, seed: &[u8; 32]) -> [u8; 32];
    /// Sign `domain_sep || msg` under a 32-byte seed.
    fn sign(&self, seed: &[u8; 32], domain_sep: &[u8], msg: &[u8]) -> [u8; 64];
}

/// Revocation queries against a verified CRL.
pub trait CrlChecker {
    /// The CRL's emergency epoch floor: a certificate older than this is
    /// refused.
    fn min_valid_epoch(&self) -> u16;
    /// Whether a certificate serial is revoked.
    fn is_serial_revoked(&self, serial_id: u32) -> bool;
    /// Whether a principal UID is revoked.
    fn is_principal_revoked(&self, principal_uid: u32) -> bool;
}

/// An empty CRL: nothing revoked, epoch floor 0.
#[derive(Copy, Clone, Debug, Default)]
pub struct NoRevocations;

impl CrlChecker for NoRevocations {
    fn min_valid_epoch(&self) -> u16 {
        0
    }
    fn is_serial_revoked(&self, _serial_id: u32) -> bool {
        false
    }
    fn is_principal_revoked(&self, _principal_uid: u32) -> bool {
        false
    }
}

/// The certificate and CRL refusals.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum CertError {
    /// The input is shorter than the fixed layout.
    Truncated,
    /// A version other than [`MESH_CERT_VERSION`].
    UnsupportedVersion(u8),
    /// The certificate's domain hash is not the expected one.
    DomainMismatch,
    /// The issuer key id is not in the local authority set.
    UnknownIssuerKey(u16),
    /// The Ed25519 signature did not verify.
    SignatureInvalid,
    /// The certificate is not yet inside its validity window.
    NotYetValid { current: u16, valid_from: u16 },
    /// The certificate is past its expiry.
    Expired { current: u16, expires: u16 },
    /// The certificate predates the CRL's epoch floor.
    BelowCrlEpochFloor { cert_epoch: u16, floor: u16 },
    /// A required role bit is absent.
    MissingRequiredRole(u8),
    /// The Noise static X25519 key is not the certificate's bound key.
    PublicKeyMismatch,
    /// The certificate's NodeId is not derived from its X25519 key.
    NodeIdMismatch,
    /// The authority certificate's NodeId is not the dual-key binding.
    AuthoritySigningKeyBindingMismatch,
    /// A child certificate asserts group bits its parent does not hold.
    GroupMaskEscalation { requested: u64, allowed: u64 },
    /// A delegated authority attempted to mint another authority.
    SubDelegationForbidden { depth: u8 },
    /// The chain is longer than [`MAX_CERT_CHAIN_DEPTH`].
    ChainDepthExceeded { max_depth: u8 },
    /// The chain revisits an issuer key id.
    ChainCycleDetected(u16),
    /// A presented authority is not on the leaf's path to the root.
    UnusedIntermediate,
    /// The certificate serial is revoked.
    RevokedSerial(u32),
    /// The principal UID is revoked.
    RevokedPrincipal(u32),
    /// The CRL magic, version or reserved bytes are wrong.
    CrlMagicOrVersionInvalid,
    /// The CRL sequence is older than the accepted one.
    CrlStaleSequence { incoming: u64, current: u64 },
    /// The CRL body's BLAKE3 digest does not match the header.
    CrlBodyDigestMismatch,
}

/// `BLAKE3_128("r9 mesh authdom" || domain)`.
pub fn hash_auth_domain(domain: &str) -> [u8; 16] {
    let mut hasher = Blake3::new();
    hasher.update(AUTHDOM_HASH_DOMAIN);
    hasher.update(domain.as_bytes());
    let full = hasher.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&full[..16]);
    out
}

/// `BLAKE3_128("r9 mesh auth key" || static_x25519_pub || ed25519_sign_pub)`:
/// the 16-byte dual-key commitment an AUTHORITY certificate carries as its
/// NodeId.
pub fn authority_binding_id(static_x25519_pub: &[u8; 32], ed25519_sign_pub: &[u8; 32]) -> [u8; 16] {
    let mut hasher = Blake3::new();
    hasher.update(AUTHKEY_BIND_DOMAIN);
    hasher.update(static_x25519_pub);
    hasher.update(ed25519_sign_pub);
    let full = hasher.finalize();
    let mut out = [0u8; 16];
    out.copy_from_slice(&full[..16]);
    out
}

/// Resolution result for an `issuer_key_id` during chain traversal.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum IssuerTrustAnchor {
    /// A directly pinned Root Domain Authority Ed25519 public key.
    RootAuthority { ed25519_pub: [u8; 32] },
    /// A delegated authority: its AUTHORITY certificate and signing key.
    DelegatedAuthority { cert: MeshCert, ed25519_pub: [u8; 32] },
}

/// Zero-allocation lookup of the key an `issuer_key_id` names.
pub trait AuthorityDirectory {
    /// Resolve `issuer_key_id` to its trust anchor.
    fn resolve_issuer(&self, issuer_key_id: u16) -> Option<IssuerTrustAnchor>;
}

/// The authenticated identity and ancestry a verified chain carries.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct VerifiedChainOutcome {
    /// The leaf certificate's principal UID.
    pub principal_uid: u32,
    /// The leaf certificate's serial.
    pub leaf_serial: u32,
    /// The immediate delegating authority's serial, or 0 for a root-signed leaf.
    pub delegated_parent_serial: u32,
    /// The immediate delegating authority's principal UID, or 0 for a root-signed leaf.
    pub delegated_parent_uid: u32,
    /// The leaf's group mask, verified within every ancestor's.
    pub effective_groups_mask: u64,
    /// The minimum expiry across the chain.
    pub effective_expires_epoch: u16,
    /// The number of signatures verified (1 = root-signed leaf).
    pub chain_depth: u8,
}

/// A stack-only authority directory: one pinned root plus at most one
/// delegated authority (`r9term`'s first-contact `EnrollBundle` path).
#[derive(Copy, Clone, Debug)]
pub struct InlineAuthorityDir {
    /// The pinned root authority key id.
    pub root_kid: u16,
    /// The pinned root authority Ed25519 public key.
    pub root_ed25519_pub: [u8; 32],
    /// The delegated authority's key id, certificate and signing public key.
    pub delegated: Option<(u16, MeshCert, [u8; 32])>,
}

impl AuthorityDirectory for InlineAuthorityDir {
    fn resolve_issuer(&self, issuer_key_id: u16) -> Option<IssuerTrustAnchor> {
        if issuer_key_id == self.root_kid {
            return Some(IssuerTrustAnchor::RootAuthority { ed25519_pub: self.root_ed25519_pub });
        }
        if let Some((sub_kid, cert, sign_pub)) = self.delegated
            && issuer_key_id == sub_kid
        {
            return Some(IssuerTrustAnchor::DelegatedAuthority { cert, ed25519_pub: sign_pub });
        }
        None
    }
}

/// The pinned root plus the authorities a peer presented, each answering
/// for the key id the certificate below it names.
struct PresentedDir<'a> {
    root_kid: Option<u16>,
    root_ed25519_pub: [u8; 32],
    kids: [u16; MAX_PRESENTED_AUTHORITIES],
    hops: &'a [PresentedAuthority],
}

impl AuthorityDirectory for PresentedDir<'_> {
    fn resolve_issuer(&self, issuer_key_id: u16) -> Option<IssuerTrustAnchor> {
        if self.hops.is_empty() || self.root_kid == Some(issuer_key_id) {
            return Some(IssuerTrustAnchor::RootAuthority { ed25519_pub: self.root_ed25519_pub });
        }
        let at = self.kids[..self.hops.len()].iter().position(|&k| k == issuer_key_id)?;
        let (cert, ed25519_pub) = self.hops[at];
        Some(IssuerTrustAnchor::DelegatedAuthority { cert, ed25519_pub })
    }
}

/// The 152-byte fixed-layout Ed25519 certificate.
#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MeshCert {
    /// 0: format version (1), or 0 for an empty slot.
    pub version: u8,
    /// 1: [`CertFlags`] bitmask.
    pub cert_flags: u8,
    /// 2..4: inclusive start epoch.
    pub valid_from_epoch_le: [u8; 2],
    /// 4..6: inclusive expiry epoch.
    pub expires_epoch_le: [u8; 2],
    /// 6..8: the active Domain Authority Ed25519 key id.
    pub issuer_key_id_le: [u8; 2],
    /// 8..12: dense `u32` certificate serial for the Roaring CRL.
    pub serial_id_le: [u8; 4],
    /// 12..16: the principal UID, mapped to `client_id`.
    pub principal_uid_le: [u8; 4],
    /// 16..24: 64-bit volume / group ACL mask.
    pub groups_mask_le: [u8; 8],
    /// 24..40: `BLAKE3_128("r9 mesh authdom" || domain)`.
    pub domain_hash: [u8; 16],
    /// 40..56: `BLAKE3_128("r9 mesh node id" || static_x25519_pub)`.
    pub node_id: [u8; 16],
    /// 56..88: the bound Noise_IK X25519 static public key.
    pub static_x25519_pub: [u8; 32],
    /// 88..152: the Ed25519 signature over bytes 0..88.
    pub signature: [u8; 64],
}

const _: () = assert!(core::mem::size_of::<MeshCert>() == MESH_CERT_LEN);
const _: () = assert!(core::mem::align_of::<MeshCert>() == 1);

impl MeshCert {
    /// The all-zero empty slot.
    pub const fn empty() -> MeshCert {
        MeshCert {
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

    /// Whether this is the empty slot.
    pub const fn is_empty(&self) -> bool {
        self.version == 0 && self.cert_flags == CertFlags::NONE
    }

    /// Whether the AUTHORITY role bit is set.
    pub const fn is_authority(&self) -> bool {
        (self.cert_flags & CertFlags::AUTHORITY) != 0
    }

    /// The inclusive start epoch.
    pub fn valid_from_epoch(&self) -> u16 {
        u16::from_le_bytes(self.valid_from_epoch_le)
    }
    /// The inclusive expiry epoch.
    pub fn expires_epoch(&self) -> u16 {
        u16::from_le_bytes(self.expires_epoch_le)
    }
    /// The issuer key id.
    pub fn issuer_key_id(&self) -> u16 {
        u16::from_le_bytes(self.issuer_key_id_le)
    }
    /// The certificate serial.
    pub fn serial_id(&self) -> u32 {
        u32::from_le_bytes(self.serial_id_le)
    }
    /// The principal UID.
    pub fn principal_uid(&self) -> u32 {
        u32::from_le_bytes(self.principal_uid_le)
    }
    /// The groups mask.
    pub fn groups_mask(&self) -> u64 {
        u64::from_le_bytes(self.groups_mask_le)
    }

    /// The 88-byte signed body.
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

    /// Sign the body in place with an authority seed.
    pub fn sign_in_place<S: Ed25519Signer>(&mut self, signer: &S, authority_seed: &[u8; 32]) {
        let tbs = self.tbs_bytes();
        self.signature = signer.sign(authority_seed, CERT_SIGN_DOMAIN, &tbs);
    }

    /// The 152-byte wire form.
    pub fn to_bytes(&self) -> [u8; MESH_CERT_LEN] {
        let mut out = [0u8; MESH_CERT_LEN];
        out[0..MESH_CERT_TBS_LEN].copy_from_slice(&self.tbs_bytes());
        out[MESH_CERT_TBS_LEN..MESH_CERT_LEN].copy_from_slice(&self.signature);
        out
    }

    /// Decode the 152-byte wire form.
    pub fn from_bytes(buf: &[u8]) -> Result<MeshCert, CertError> {
        if buf.len() < MESH_CERT_LEN {
            return Err(CertError::Truncated);
        }
        let mut cert = MeshCert::empty();
        cert.version = buf[0];
        cert.cert_flags = buf[1];
        cert.valid_from_epoch_le.copy_from_slice(&buf[2..4]);
        cert.expires_epoch_le.copy_from_slice(&buf[4..6]);
        cert.issuer_key_id_le.copy_from_slice(&buf[6..8]);
        cert.serial_id_le.copy_from_slice(&buf[8..12]);
        cert.principal_uid_le.copy_from_slice(&buf[12..16]);
        cert.groups_mask_le.copy_from_slice(&buf[16..24]);
        cert.domain_hash.copy_from_slice(&buf[24..40]);
        cert.node_id.copy_from_slice(&buf[40..56]);
        cert.static_x25519_pub.copy_from_slice(&buf[56..88]);
        cert.signature.copy_from_slice(&buf[88..152]);
        Ok(cert)
    }

    /// Validate one certificate's structure, role, domain, key binding, epoch
    /// window and CRL membership.  Signature verification is the caller's.
    #[allow(clippy::too_many_arguments)]
    fn validate_fields_and_crl<R: CrlChecker>(
        &self,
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
        if !ct_eq(&self.domain_hash, expected_domain_hash) {
            return Err(CertError::DomainMismatch);
        }
        if expected_x25519_pub.is_some_and(|expected| !ct_eq(&self.static_x25519_pub, expected)) {
            return Err(CertError::PublicKeyMismatch);
        }
        if let Some(sign_pub) = bound_ed25519_sign_pub {
            let binding = authority_binding_id(&self.static_x25519_pub, sign_pub);
            if !ct_eq(&self.node_id, &binding) {
                return Err(CertError::AuthoritySigningKeyBindingMismatch);
            }
        } else if !self.is_authority() {
            let derived = node_id_from_pubkey(&self.static_x25519_pub);
            if !ct_eq(&self.node_id, &derived) {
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

    /// Verify a leaf certificate through a delegated AUTHORITY chain.
    ///
    /// Enforces the leaf role, domain and key binding, every intermediate's
    /// AUTHORITY role and dual-key binding, monotonic group-mask attenuation,
    /// the sub-delegation lock, epoch containment, ancestral CRL membership and
    /// strict Ed25519 signatures at every hop.
    #[allow(clippy::too_many_arguments)]
    pub fn verify_chain<V: Ed25519Verifier, R: CrlChecker, D: AuthorityDirectory>(
        &self,
        ed25519: &V,
        crl: &R,
        authorities: &D,
        expected_domain_hash: &[u8; 16],
        required_leaf_role_mask: u8,
        current_epoch: u16,
        expected_leaf_x25519_pub: Option<&[u8; 32]>,
    ) -> Result<VerifiedChainOutcome, CertError> {
        self.validate_fields_and_crl(
            crl,
            expected_domain_hash,
            required_leaf_role_mask,
            current_epoch,
            expected_leaf_x25519_pub,
            None,
        )?;

        let leaf_groups = self.groups_mask();
        let mut effective_expires = self.expires_epoch();
        let mut delegated_parent_serial = 0;
        let mut delegated_parent_uid = 0;
        let mut visited_kids = [0u16; MAX_CERT_CHAIN_DEPTH];
        let mut current_cert = *self;
        let mut depth = 0usize;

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

            let anchor = authorities.resolve_issuer(kid).ok_or(CertError::UnknownIssuerKey(kid))?;

            match anchor {
                IssuerTrustAnchor::RootAuthority { ed25519_pub } => {
                    let tbs = current_cert.tbs_bytes();
                    if !ed25519.verify_strict(
                        &ed25519_pub,
                        CERT_SIGN_DOMAIN,
                        &tbs,
                        &current_cert.signature,
                    ) {
                        return Err(CertError::SignatureInvalid);
                    }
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
                IssuerTrustAnchor::DelegatedAuthority { cert: parent_cert, ed25519_pub } => {
                    if current_cert.is_authority() {
                        return Err(CertError::SubDelegationForbidden { depth: (depth + 1) as u8 });
                    }

                    parent_cert.validate_fields_and_crl(
                        crl,
                        expected_domain_hash,
                        CertFlags::AUTHORITY,
                        current_epoch,
                        None,
                        Some(&ed25519_pub),
                    )?;

                    let child_groups = current_cert.groups_mask();
                    let parent_groups = parent_cert.groups_mask();
                    if (child_groups & !parent_groups) != 0 {
                        return Err(CertError::GroupMaskEscalation {
                            requested: child_groups,
                            allowed: parent_groups,
                        });
                    }

                    let child_tbs = current_cert.tbs_bytes();
                    if !ed25519.verify_strict(
                        &ed25519_pub,
                        CERT_SIGN_DOMAIN,
                        &child_tbs,
                        &current_cert.signature,
                    ) {
                        return Err(CertError::SignatureInvalid);
                    }

                    if delegated_parent_serial == 0 {
                        delegated_parent_serial = parent_cert.serial_id();
                        delegated_parent_uid = parent_cert.principal_uid();
                    }
                    effective_expires = effective_expires.min(parent_cert.expires_epoch());

                    current_cert = parent_cert;
                    depth += 1;
                }
            }
        }
    }

    /// Full offline verification of a single certificate whose issuer is a
    /// pinned root key.
    #[allow(clippy::too_many_arguments)]
    pub fn verify<V: Ed25519Verifier, R: CrlChecker>(
        &self,
        ed25519: &V,
        crl: &R,
        expected_domain_hash: &[u8; 16],
        authority_pubkey: &[u8; 32],
        required_role_mask: u8,
        current_epoch: u16,
        expected_x25519_pub: Option<&[u8; 32]>,
    ) -> Result<(), CertError> {
        struct SingleRoot<'a>(&'a [u8; 32]);
        impl AuthorityDirectory for SingleRoot<'_> {
            fn resolve_issuer(&self, _issuer_key_id: u16) -> Option<IssuerTrustAnchor> {
                Some(IssuerTrustAnchor::RootAuthority { ed25519_pub: *self.0 })
            }
        }
        self.verify_chain(
            ed25519,
            crl,
            &SingleRoot(authority_pubkey),
            expected_domain_hash,
            required_role_mask,
            current_epoch,
            expected_x25519_pub,
        )
        .map(|_| ())
    }

    /// Verify a leaf with the delegated authorities its holder presented,
    /// nearest issuer first, up to the pinned root.
    ///
    /// Every presented authority must be on the path and passes
    /// [`MeshCert::verify_chain`]'s checks (signature, AUTHORITY role and
    /// key binding, domain, epochs, CRL serial and principal, group
    /// attenuation, the sub-delegation lock).  With nothing presented, any
    /// issuer key id names the root, as [`MeshCert::verify`] does; a chain
    /// needs the root's key id.
    #[allow(clippy::too_many_arguments)]
    pub fn verify_presented<V: Ed25519Verifier, R: CrlChecker>(
        &self,
        ed25519: &V,
        crl: &R,
        root_kid: Option<u16>,
        root_ed25519_pub: &[u8; 32],
        presented: &[PresentedAuthority],
        expected_domain_hash: &[u8; 16],
        required_leaf_role_mask: u8,
        current_epoch: u16,
        expected_leaf_x25519_pub: Option<&[u8; 32]>,
    ) -> Result<VerifiedChainOutcome, CertError> {
        if presented.len() > MAX_PRESENTED_AUTHORITIES {
            return Err(CertError::ChainDepthExceeded { max_depth: MAX_CERT_CHAIN_DEPTH as u8 });
        }
        if !presented.is_empty() && root_kid.is_none() {
            return Err(CertError::UnknownIssuerKey(self.issuer_key_id()));
        }
        let mut kids = [0u16; MAX_PRESENTED_AUTHORITIES];
        let mut issuer = self.issuer_key_id();
        for (slot, (cert, _)) in kids.iter_mut().zip(presented) {
            *slot = issuer;
            issuer = cert.issuer_key_id();
        }
        let dir =
            PresentedDir { root_kid, root_ed25519_pub: *root_ed25519_pub, kids, hops: presented };
        let outcome = self.verify_chain(
            ed25519,
            crl,
            &dir,
            expected_domain_hash,
            required_leaf_role_mask,
            current_epoch,
            expected_leaf_x25519_pub,
        )?;
        if usize::from(outcome.chain_depth) != presented.len() + 1 {
            return Err(CertError::UnusedIntermediate);
        }
        Ok(outcome)
    }
}

/// Encode a delegated authority as `[MeshCert 152][ed25519_sign_pub 32]`.
pub fn encode_delegated_auth_record(
    cert: &MeshCert,
    ed25519_sign_pub: &[u8; 32],
) -> [u8; DELEGATED_AUTH_RECORD_LEN] {
    let mut out = [0u8; DELEGATED_AUTH_RECORD_LEN];
    out[..MESH_CERT_LEN].copy_from_slice(&cert.to_bytes());
    out[MESH_CERT_LEN..].copy_from_slice(ed25519_sign_pub);
    out
}

/// Decode a 184-byte delegated authority record.
pub fn decode_delegated_auth_record(buf: &[u8]) -> Result<(MeshCert, [u8; 32]), CertError> {
    if buf.len() != DELEGATED_AUTH_RECORD_LEN {
        return Err(CertError::Truncated);
    }
    let cert = MeshCert::from_bytes(&buf[..MESH_CERT_LEN])?;
    let mut sign_pub = [0u8; 32];
    sign_pub.copy_from_slice(&buf[MESH_CERT_LEN..]);
    Ok((cert, sign_pub))
}

/// The 144-byte signed header prefixing `/n/dom/<dom>/revoked.roar`.
///
/// The file layout is `[header 144][serials_roar][uids_roar]`; the header's
/// lengths name the two slices and `body_blake3` covers their concatenation.
#[repr(C)]
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SignedCrlHeader {
    /// 0..4: `b"R9CR"`.
    pub magic: [u8; 4],
    /// 4: [`SIGNED_CRL_VERSION`].
    pub version: u8,
    /// 5: reserved (0).
    pub flags: u8,
    /// 6..8: the signing Domain Authority key id.
    pub issuer_key_id_le: [u8; 2],
    /// 8..16: strictly monotonic CRL sequence.
    pub crl_seq_le: [u8; 8],
    /// 16..18: emergency domain-wide epoch floor.
    pub min_valid_epoch_le: [u8; 2],
    /// 18..20: the domain's current epoch (1 epoch = 1 day), monotonic
    /// across CRLs; 0 in a CRL that predates it.
    pub current_epoch_le: [u8; 2],
    /// 20..24: zero.
    pub reserved: [u8; 4],
    /// 24..40: the auth-domain hash.
    pub domain_hash: [u8; 16],
    /// 40..44: the serials Roaring bitmap's byte length.
    pub serials_roar_len_le: [u8; 4],
    /// 44..48: the UIDs Roaring bitmap's byte length.
    pub uids_roar_len_le: [u8; 4],
    /// 48..80: BLAKE3 over `serials_roar || uids_roar`.
    pub body_blake3: [u8; 32],
    /// 80..144: the Ed25519 signature over bytes 0..80.
    pub signature: [u8; 64],
}

const _: () = assert!(core::mem::size_of::<SignedCrlHeader>() == SIGNED_CRL_HDR_LEN);
const _: () = assert!(core::mem::align_of::<SignedCrlHeader>() == 1);

impl SignedCrlHeader {
    /// The issuer key id.
    pub fn issuer_key_id(&self) -> u16 {
        u16::from_le_bytes(self.issuer_key_id_le)
    }
    /// The anti-rollback sequence.
    pub fn crl_seq(&self) -> u64 {
        u64::from_le_bytes(self.crl_seq_le)
    }
    /// The emergency epoch floor.
    pub fn min_valid_epoch(&self) -> u16 {
        u16::from_le_bytes(self.min_valid_epoch_le)
    }
    /// The domain's current epoch the authority published (0: none).
    pub fn current_epoch(&self) -> u16 {
        u16::from_le_bytes(self.current_epoch_le)
    }
    /// The serials bitmap's byte length.
    pub fn serials_roar_len(&self) -> usize {
        u32::from_le_bytes(self.serials_roar_len_le) as usize
    }
    /// The UIDs bitmap's byte length.
    pub fn uids_roar_len(&self) -> usize {
        u32::from_le_bytes(self.uids_roar_len_le) as usize
    }

    /// The 80-byte signed body.
    pub fn tbs_bytes(&self) -> [u8; SIGNED_CRL_TBS_LEN] {
        let mut out = [0u8; SIGNED_CRL_TBS_LEN];
        out[0..4].copy_from_slice(&self.magic);
        out[4] = self.version;
        out[5] = self.flags;
        out[6..8].copy_from_slice(&self.issuer_key_id_le);
        out[8..16].copy_from_slice(&self.crl_seq_le);
        out[16..18].copy_from_slice(&self.min_valid_epoch_le);
        out[18..20].copy_from_slice(&self.current_epoch_le);
        out[20..24].copy_from_slice(&self.reserved);
        out[24..40].copy_from_slice(&self.domain_hash);
        out[40..44].copy_from_slice(&self.serials_roar_len_le);
        out[44..48].copy_from_slice(&self.uids_roar_len_le);
        out[48..80].copy_from_slice(&self.body_blake3);
        out
    }

    /// The 144-byte wire form.
    pub fn to_bytes(&self) -> [u8; SIGNED_CRL_HDR_LEN] {
        let mut out = [0u8; SIGNED_CRL_HDR_LEN];
        out[0..SIGNED_CRL_TBS_LEN].copy_from_slice(&self.tbs_bytes());
        out[SIGNED_CRL_TBS_LEN..SIGNED_CRL_HDR_LEN].copy_from_slice(&self.signature);
        out
    }

    /// Build and sign a header for a body with the authority seed, with no
    /// current epoch (see [`SignedCrlHeader::sign_at_epoch`]).
    #[allow(clippy::too_many_arguments)]
    pub fn sign<S: Ed25519Signer>(
        signer: &S,
        seed: &[u8; 32],
        issuer_key_id: u16,
        crl_seq: u64,
        min_valid_epoch: u16,
        domain_hash: &[u8; 16],
        serials_roar: &[u8],
        uids_roar: &[u8],
    ) -> SignedCrlHeader {
        Self::sign_at_epoch(
            signer,
            seed,
            issuer_key_id,
            crl_seq,
            min_valid_epoch,
            0,
            domain_hash,
            serials_roar,
            uids_roar,
        )
    }

    /// Build and sign a header that publishes the domain's `current_epoch`.
    #[allow(clippy::too_many_arguments)]
    pub fn sign_at_epoch<S: Ed25519Signer>(
        signer: &S,
        seed: &[u8; 32],
        issuer_key_id: u16,
        crl_seq: u64,
        min_valid_epoch: u16,
        current_epoch: u16,
        domain_hash: &[u8; 16],
        serials_roar: &[u8],
        uids_roar: &[u8],
    ) -> SignedCrlHeader {
        let mut body = Blake3::new();
        body.update(serials_roar);
        body.update(uids_roar);
        let digest = body.finalize();
        let mut header = SignedCrlHeader {
            magic: SIGNED_CRL_MAGIC,
            version: SIGNED_CRL_VERSION,
            flags: 0,
            issuer_key_id_le: issuer_key_id.to_le_bytes(),
            crl_seq_le: crl_seq.to_le_bytes(),
            min_valid_epoch_le: min_valid_epoch.to_le_bytes(),
            current_epoch_le: current_epoch.to_le_bytes(),
            reserved: [0; 4],
            domain_hash: *domain_hash,
            serials_roar_len_le: (serials_roar.len() as u32).to_le_bytes(),
            uids_roar_len_le: (uids_roar.len() as u32).to_le_bytes(),
            body_blake3: digest,
            signature: [0; 64],
        };
        let tbs = header.tbs_bytes();
        header.signature = signer.sign(seed, CRL_SIGN_DOMAIN, &tbs);
        header
    }

    /// Verify the envelope and return the header and the two bitmap slices.
    pub fn decode_and_verify<'a, V: Ed25519Verifier>(
        ed25519: &V,
        raw_file: &'a [u8],
        expected_domain_hash: &[u8; 16],
        min_accepted_seq: u64,
        resolve_authority_key: impl FnOnce(u16) -> Option<[u8; 32]>,
    ) -> Result<(SignedCrlHeader, &'a [u8], &'a [u8]), CertError> {
        if raw_file.len() < SIGNED_CRL_HDR_LEN {
            return Err(CertError::Truncated);
        }
        if raw_file[0..4] != SIGNED_CRL_MAGIC
            || raw_file[4] != SIGNED_CRL_VERSION
            || raw_file[5] != 0
        {
            return Err(CertError::CrlMagicOrVersionInvalid);
        }
        if raw_file[20..24] != [0u8; 4] {
            return Err(CertError::CrlMagicOrVersionInvalid);
        }
        let mut header = SignedCrlHeader {
            magic: SIGNED_CRL_MAGIC,
            version: raw_file[4],
            flags: raw_file[5],
            issuer_key_id_le: [raw_file[6], raw_file[7]],
            crl_seq_le: [0; 8],
            min_valid_epoch_le: [raw_file[16], raw_file[17]],
            current_epoch_le: [raw_file[18], raw_file[19]],
            reserved: [0; 4],
            domain_hash: [0; 16],
            serials_roar_len_le: [0; 4],
            uids_roar_len_le: [0; 4],
            body_blake3: [0; 32],
            signature: [0; 64],
        };
        header.crl_seq_le.copy_from_slice(&raw_file[8..16]);
        header.domain_hash.copy_from_slice(&raw_file[24..40]);
        header.serials_roar_len_le.copy_from_slice(&raw_file[40..44]);
        header.uids_roar_len_le.copy_from_slice(&raw_file[44..48]);
        header.body_blake3.copy_from_slice(&raw_file[48..80]);
        header.signature.copy_from_slice(&raw_file[80..144]);

        if !ct_eq(&header.domain_hash, expected_domain_hash) {
            return Err(CertError::DomainMismatch);
        }
        let seq = header.crl_seq();
        if seq < min_accepted_seq {
            return Err(CertError::CrlStaleSequence { incoming: seq, current: min_accepted_seq });
        }
        let serials_len = header.serials_roar_len();
        let uids_len = header.uids_roar_len();
        let expected_total = SIGNED_CRL_HDR_LEN
            .checked_add(serials_len)
            .and_then(|n| n.checked_add(uids_len))
            .ok_or(CertError::Truncated)?;
        if raw_file.len() != expected_total {
            return Err(CertError::Truncated);
        }
        let authority = resolve_authority_key(header.issuer_key_id())
            .ok_or(CertError::UnknownIssuerKey(header.issuer_key_id()))?;
        if !ed25519.verify_strict(
            &authority,
            CRL_SIGN_DOMAIN,
            &raw_file[0..SIGNED_CRL_TBS_LEN],
            &header.signature,
        ) {
            return Err(CertError::SignatureInvalid);
        }
        let serials = &raw_file[SIGNED_CRL_HDR_LEN..SIGNED_CRL_HDR_LEN + serials_len];
        let uids = &raw_file[SIGNED_CRL_HDR_LEN + serials_len..expected_total];
        let mut body = Blake3::new();
        body.update(serials);
        body.update(uids);
        if !ct_eq(&body.finalize(), &header.body_blake3) {
            return Err(CertError::CrlBodyDigestMismatch);
        }
        Ok((header, serials, uids))
    }

    /// Verify a CRL signed by the root or by an active delegated authority.
    ///
    /// A delegated signer's own certificate must pass full chain verification
    /// against `previous_crl`, so revoking the delegate cuts off its future
    /// CRLs at the next refresh.
    #[allow(clippy::too_many_arguments)]
    pub fn decode_and_verify_chained<'a, V, R, D>(
        ed25519: &V,
        previous_crl: &R,
        authorities: &D,
        raw_file: &'a [u8],
        expected_domain_hash: &[u8; 16],
        current_epoch: u16,
        min_accepted_seq: u64,
    ) -> Result<(SignedCrlHeader, &'a [u8], &'a [u8]), CertError>
    where
        V: Ed25519Verifier,
        R: CrlChecker,
        D: AuthorityDirectory,
    {
        Self::decode_and_verify(ed25519, raw_file, expected_domain_hash, min_accepted_seq, |kid| {
            match authorities.resolve_issuer(kid)? {
                IssuerTrustAnchor::RootAuthority { ed25519_pub } => Some(ed25519_pub),
                IssuerTrustAnchor::DelegatedAuthority { cert, ed25519_pub } => {
                    cert.verify_chain(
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
            }
        })
    }
}

/// The pinned Ed25519 backend: 32-byte seeds, strict verification.
#[derive(Copy, Clone, Debug, Default)]
pub struct DalekEd25519;

/// The domain separator plus a message must fit this stack buffer.  The
/// certificate (88) and CRL (80) bodies leave ample room.
const SIGNED_MESSAGE_MAX: usize = 256;

impl Ed25519Signer for DalekEd25519 {
    fn pubkey_from_seed(&self, seed: &[u8; 32]) -> [u8; 32] {
        ed25519_dalek::SigningKey::from_bytes(seed).verifying_key().to_bytes()
    }

    fn sign(&self, seed: &[u8; 32], domain_sep: &[u8], msg: &[u8]) -> [u8; 64] {
        use ed25519_dalek::Signer as _;
        let key = ed25519_dalek::SigningKey::from_bytes(seed);
        let mut buf = Zeroizing::new([0u8; SIGNED_MESSAGE_MAX]);
        let Some(len) = domain_sep.len().checked_add(msg.len()) else {
            return [0u8; 64];
        };
        if len > SIGNED_MESSAGE_MAX {
            return [0u8; 64];
        }
        buf[..domain_sep.len()].copy_from_slice(domain_sep);
        buf[domain_sep.len()..len].copy_from_slice(msg);
        key.sign(&buf[..len]).to_bytes()
    }
}

impl Ed25519Verifier for DalekEd25519 {
    fn verify_strict(
        &self,
        pubkey: &[u8; 32],
        domain_sep: &[u8],
        msg: &[u8],
        signature: &[u8; 64],
    ) -> bool {
        let Ok(key) = ed25519_dalek::VerifyingKey::from_bytes(pubkey) else {
            return false;
        };
        let Some(len) = domain_sep.len().checked_add(msg.len()) else {
            return false;
        };
        if len > SIGNED_MESSAGE_MAX {
            return false;
        }
        let mut buf = [0u8; SIGNED_MESSAGE_MAX];
        buf[..domain_sep.len()].copy_from_slice(domain_sep);
        buf[domain_sep.len()..len].copy_from_slice(msg);
        let signature = ed25519_dalek::Signature::from_bytes(signature);
        key.verify_strict(&buf[..len], &signature).is_ok()
    }
}

/// Compare equal-length inputs without exiting on the first mismatch.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut acc = 0u8;
    for (x, y) in a.iter().zip(b) {
        acc |= x ^ y;
    }
    acc == 0
}

/// BLAKE3 over the serialized serial bitmap followed by the UID bitmap.
pub fn body_digest(serials: &[u8], uids: &[u8]) -> [u8; 32] {
    let mut hasher = Blake3::new();
    hasher.update(serials);
    hasher.update(uids);
    hasher.finalize()
}

/// The `MeshCert`'s 16-byte domain hash from a domain name.
pub fn domain_hash(domain: &str) -> [u8; 16] {
    hash_auth_domain(domain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cert_layout_lengths_are_fixed() {
        assert_eq!(MESH_CERT_LEN, 152);
        assert_eq!(MESH_CERT_TBS_LEN, 88);
        assert_eq!(SIGNED_CRL_HDR_LEN, 144);
        assert_eq!(SIGNED_CRL_TBS_LEN, 80);
        assert_eq!(core::mem::size_of::<MeshCert>(), MESH_CERT_LEN);
        assert_eq!(core::mem::size_of::<SignedCrlHeader>(), SIGNED_CRL_HDR_LEN);
    }

    #[test]
    fn cert_body_digest_changes_with_each_bitmap() {
        let a = body_digest(b"serials-a", b"uids-a");
        assert_eq!(a, body_digest(b"serials-a", b"uids-a"));
        assert_ne!(a, body_digest(b"serials-b", b"uids-a"));
        assert_ne!(a, body_digest(b"serials-a", b"uids-b"));
    }
}

/// CRL serials or UIDs stored as sorted `u32` values for binary search.
///
/// The wire form uses no-run Roaring containers, with an offset table for
/// four or more containers. Each high-16-bit key selects a sorted array
/// or, above 4096 members, an 8192-byte bitmap.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RoaringSet {
    values: alloc::vec::Vec<u32>,
}

/// The no-run-container cookie (Roaring portable format).
pub const ROARING_COOKIE_NO_RUN: u32 = 12346;

impl RoaringSet {
    /// An empty set.
    pub fn new() -> RoaringSet {
        RoaringSet { values: alloc::vec::Vec::new() }
    }

    /// Build from an iterator of values.
    pub fn from_values(values: impl IntoIterator<Item = u32>) -> RoaringSet {
        let mut set = RoaringSet { values: values.into_iter().collect() };
        set.values.sort_unstable();
        set.values.dedup();
        set
    }

    /// Whether `value` is a member.
    pub fn contains(&self, value: u32) -> bool {
        self.values.binary_search(&value).is_ok()
    }

    /// The number of members.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    /// The sorted members.
    pub fn values(&self) -> &[u32] {
        &self.values
    }

    /// Serialize the set in CRL wire order.
    pub fn to_bytes(&self) -> alloc::vec::Vec<u8> {
        let mut containers: alloc::vec::Vec<(u16, alloc::vec::Vec<u16>)> = alloc::vec::Vec::new();
        for value in &self.values {
            let key = (value >> 16) as u16;
            let low = *value as u16;
            match containers.last_mut() {
                Some((k, vals)) if *k == key => vals.push(low),
                _ => containers.push((key, alloc::vec![low])),
            }
        }
        let mut out = alloc::vec::Vec::new();
        out.extend_from_slice(&ROARING_COOKIE_NO_RUN.to_le_bytes());
        out.extend_from_slice(&(containers.len() as u32).to_le_bytes());
        for (key, vals) in &containers {
            out.extend_from_slice(&key.to_le_bytes());
            out.extend_from_slice(&((vals.len() - 1) as u16).to_le_bytes());
        }
        let header_len =
            8 + 4 * containers.len() + if containers.len() >= 4 { 4 * containers.len() } else { 0 };
        if containers.len() >= 4 {
            let mut offset = header_len;
            for (_, vals) in &containers {
                out.extend_from_slice(&(offset as u32).to_le_bytes());
                let body_len = if vals.len() <= 4096 { 2 * vals.len() } else { 8192 };
                offset += body_len;
            }
        }
        for (_, vals) in &containers {
            if vals.len() <= 4096 {
                for value in vals {
                    out.extend_from_slice(&value.to_le_bytes());
                }
            } else {
                let mut bitmap = [0u64; 1024];
                for &value in vals {
                    bitmap[(value >> 6) as usize] |= 1u64 << (value & 63);
                }
                for word in bitmap {
                    out.extend_from_slice(&word.to_le_bytes());
                }
            }
        }
        out
    }

    /// Parse the no-run Roaring encoding, validating container
    /// key ordering, offset-table entries, array value ordering, and bitmap
    /// cardinality.
    pub fn from_bytes(buf: &[u8]) -> Result<RoaringSet, CertError> {
        if buf.len() < 8 {
            return Err(CertError::Truncated);
        }
        let cookie = u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]);
        if cookie != ROARING_COOKIE_NO_RUN {
            return Err(CertError::CrlMagicOrVersionInvalid);
        }
        let count = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
        if count > 65_536 {
            return Err(CertError::Truncated);
        }
        let descriptors = 8 + 4 * count;
        let offset_table = if count >= 4 { 4 * count } else { 0 };
        let data_start = descriptors + offset_table;
        if buf.len() < data_start {
            return Err(CertError::Truncated);
        }
        let mut values = alloc::vec::Vec::new();
        let mut at = data_start;
        let mut prev_key: Option<u16> = None;
        for i in 0..count {
            let desc = 8 + 4 * i;
            let key = u16::from_le_bytes([buf[desc], buf[desc + 1]]);
            if let Some(pk) = prev_key
                && key <= pk
            {
                return Err(CertError::CrlMagicOrVersionInvalid);
            }
            prev_key = Some(key);
            if count >= 4 {
                let off_pos = descriptors + 4 * i;
                let recorded = u32::from_le_bytes([
                    buf[off_pos],
                    buf[off_pos + 1],
                    buf[off_pos + 2],
                    buf[off_pos + 3],
                ]) as usize;
                if recorded != at {
                    return Err(CertError::CrlMagicOrVersionInvalid);
                }
            }
            let card = u16::from_le_bytes([buf[desc + 2], buf[desc + 3]]) as usize + 1;
            if card <= 4096 {
                let end = at.checked_add(2 * card).ok_or(CertError::Truncated)?;
                if end > buf.len() {
                    return Err(CertError::Truncated);
                }
                let mut prev_low: Option<u16> = None;
                for j in 0..card {
                    let low = u16::from_le_bytes([buf[at + 2 * j], buf[at + 2 * j + 1]]);
                    if let Some(pl) = prev_low
                        && low <= pl
                    {
                        return Err(CertError::CrlMagicOrVersionInvalid);
                    }
                    prev_low = Some(low);
                    values.push(((key as u32) << 16) | low as u32);
                }
                at = end;
            } else {
                let end = at.checked_add(8192).ok_or(CertError::Truncated)?;
                if end > buf.len() {
                    return Err(CertError::Truncated);
                }
                let mut pop = 0usize;
                for w in 0..1024 {
                    let base = at + 8 * w;
                    let mut word = u64::from_le_bytes([
                        buf[base],
                        buf[base + 1],
                        buf[base + 2],
                        buf[base + 3],
                        buf[base + 4],
                        buf[base + 5],
                        buf[base + 6],
                        buf[base + 7],
                    ]);
                    pop += word.count_ones() as usize;
                    while word != 0 {
                        let bit = word.trailing_zeros();
                        values.push(((key as u32) << 16) | ((w as u32) * 64 + bit));
                        word &= word - 1;
                    }
                }
                if pop != card {
                    return Err(CertError::CrlMagicOrVersionInvalid);
                }
                at = end;
            }
        }
        if at != buf.len() {
            return Err(CertError::Truncated);
        }
        Ok(RoaringSet { values })
    }
}

/// A CRL backed by two [`RoaringSet`]s and an epoch floor.
#[derive(Clone, Debug, Default)]
pub struct RoaringCrl {
    /// Revoked certificate serials.
    pub serials: RoaringSet,
    /// Revoked principal UIDs.
    pub uids: RoaringSet,
    /// The emergency epoch floor.
    pub min_valid_epoch: u16,
}

impl CrlChecker for RoaringCrl {
    fn min_valid_epoch(&self) -> u16 {
        self.min_valid_epoch
    }
    fn is_serial_revoked(&self, serial_id: u32) -> bool {
        self.serials.contains(serial_id)
    }
    fn is_principal_revoked(&self, principal_uid: u32) -> bool {
        self.uids.contains(principal_uid)
    }
}

#[cfg(test)]
mod roaring_tests {
    use super::*;

    #[test]
    fn cert_roaring_array_round_trips_and_membership_is_o1() {
        let set = RoaringSet::from_values([7u32, 1, 0x1_0001, 0x1_0003, 0x2_0000]);
        let bytes = set.to_bytes();
        let back = RoaringSet::from_bytes(&bytes).expect("the set decodes");
        assert_eq!(back, set);
        assert!(back.contains(1));
        assert!(back.contains(0x1_0003));
        assert!(!back.contains(2));
        assert!(!back.contains(0x2_0001));
    }

    #[test]
    fn cert_roaring_empty_set_round_trips() {
        let set = RoaringSet::new();
        let bytes = set.to_bytes();
        assert_eq!(bytes.len(), 8);
        assert_eq!(RoaringSet::from_bytes(&bytes), Ok(set));
    }

    #[test]
    fn cert_roaring_dense_chunk_over_4096_round_trips_and_malformed_streams_fail() {
        // Exercise a dense bitmap and the offset table in the same set.
        let mut items: alloc::vec::Vec<u32> = (0..5000u32).collect();
        items.extend([0x1_0005, 0x2_0009, 0x3_0001, 0x4_0002]);
        let dense = RoaringSet::from_values(items);
        let wire = dense.to_bytes();
        let decoded = RoaringSet::from_bytes(&wire).expect("dense CRL RoaringSet round-trips");
        assert_eq!(decoded, dense);
        assert!(decoded.contains(4999));
        assert!(!decoded.contains(5000));
        assert!(decoded.contains(0x4_0002));

        // Corrupt an offset-table entry (container count = 5 >= 4).
        let mut bad_offset = wire.clone();
        let off0 = 8 + 4 * 5;
        bad_offset[off0] ^= 0x04;
        assert_eq!(RoaringSet::from_bytes(&bad_offset), Err(CertError::CrlMagicOrVersionInvalid));

        // Unsorted values inside an array container must be rejected.
        let small = RoaringSet::from_values([10u32, 20u32]);
        let mut unsorted = small.to_bytes();
        let n = unsorted.len();
        unsorted.swap(n - 4, n - 2);
        unsorted.swap(n - 3, n - 1);
        assert_eq!(RoaringSet::from_bytes(&unsorted), Err(CertError::CrlMagicOrVersionInvalid));
    }
}
