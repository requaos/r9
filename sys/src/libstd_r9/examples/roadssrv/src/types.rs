//! Canonical `roads` wire records and the flat-leaf issuance gate.
//!
//! All records are little-endian, `align == 1`, and decoded only through
//! bounds-checked slices. Certificates are canonical `R9MC` records inside
//! `R9CRED\0\0` credentials; group sets are full-width canonical `R9IDSET\0`
//! frames. Retired identity, enrollment, PoP, service, and FROST images are
//! rejected.

#![forbid(unsafe_code)]

use std::fmt;

use crypto::identity::{
    BundledCertificate, Certificate, CertificateFields, CertificateRef, CredentialError, Domain,
    GROUP_LIMITS, IssuerId, KeyId, NodeId, ParsedCredential, RootPin, Serial, Subject, Uid,
};
use crypto::key::{Ed25519Signer, Ed25519Verifier};
use crypto::mac::{Blake3, node_id_from_pubkey};
use ds::idset64::{self, IdSet64};
use r9_roads::wire::{
    GROUPS_LABEL, POP_MAGIC, POP_PROOF_LABEL, SERVICE_HEADER_LEN, SERVICE_REC_BASE_LEN,
    SERVICE_REC_MAGIC, SERVICE_SIG_LABEL,
};
use r9term_proto::enrollment::{self, ParsedBundle};

pub use r9_roads::wire::{CLAIM_REQ_LEN, POP_LEN};

pub const SERVICE_REC_LEN: usize = SERVICE_REC_BASE_LEN;
pub const BUNDLE_FLAG_HAS_EDGE_CERT: u16 = 0x0001;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RoadsWireError {
    InvalidLength,
    BadMagicOrVersion,
    AuthorityFlagForbiddenOnRoads,
    InvalidPrincipalUidForRole,
    MalformedUtf8Field,
    SignatureInvalid,
    InvalidIdentity,
    InvalidGroups,
    UnsupportedImage,
}

impl fmt::Display for RoadsWireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength => write!(f, "invalid roads record length"),
            Self::BadMagicOrVersion => write!(f, "bad roads record magic or version"),
            Self::AuthorityFlagForbiddenOnRoads => {
                write!(f, "roads certificates must not assert an AUTHORITY leaf")
            }
            Self::InvalidPrincipalUidForRole => {
                write!(f, "invalid principal UID for this road role")
            }
            Self::MalformedUtf8Field => write!(f, "malformed fixed UTF-8 field"),
            Self::SignatureInvalid => write!(f, "roads signature is invalid"),
            Self::InvalidIdentity => write!(f, "invalid roads identity"),
            Self::InvalidGroups => write!(f, "invalid roads group set"),
            Self::UnsupportedImage => write!(f, "retired or unsupported roads identity image"),
        }
    }
}

impl std::error::Error for RoadsWireError {}

impl From<idset64::Error> for RoadsWireError {
    fn from(_: idset64::Error) -> Self {
        Self::InvalidGroups
    }
}

/// The 80-byte `ClaimRequest` written to `/mnt/enroll/claim`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClaimRequest {
    pub ticket_id: [u8; 16],
    pub claim_body: [u8; 64],
}

impl ClaimRequest {
    pub fn from_bytes(raw: &[u8]) -> Result<Self, RoadsWireError> {
        if raw.len() != CLAIM_REQ_LEN {
            return Err(RoadsWireError::InvalidLength);
        }
        let mut ticket_id = [0u8; 16];
        ticket_id.copy_from_slice(&raw[0..16]);
        let mut claim_body = [0u8; 64];
        claim_body.copy_from_slice(&raw[16..80]);
        Ok(Self { ticket_id, claim_body })
    }

    pub fn to_bytes(self) -> [u8; CLAIM_REQ_LEN] {
        let mut out = [0u8; CLAIM_REQ_LEN];
        out[0..16].copy_from_slice(&self.ticket_id);
        out[16..80].copy_from_slice(&self.claim_body);
        out
    }
}

/// An unsigned canonical `R9MC` certificate with its full-width group set and
/// flat-leaf gate applied.
#[derive(Clone)]
pub struct UnsignedRoadsCert {
    pub fields: CertificateFields,
    pub groups: IdSet64,
}

impl UnsignedRoadsCert {
    fn validate(
        valid_from_epoch: u16,
        expires_epoch: u16,
        serial_id: u64,
        static_x25519_pub: [u8; 32],
        beacon_signing_pub: [u8; 32],
        issuer_kid: u16,
        subject: Subject,
    ) -> Result<(KeyId, Serial), RoadsWireError> {
        if serial_id == 0
            || valid_from_epoch > expires_epoch
            || static_x25519_pub == [0u8; 32]
            || issuer_kid == 0
        {
            return Err(RoadsWireError::InvalidPrincipalUidForRole);
        }
        let issuer_kid = KeyId::new(issuer_kid).map_err(|_| RoadsWireError::InvalidIdentity)?;
        let serial = Serial::new(serial_id).map_err(|_| RoadsWireError::InvalidIdentity)?;
        if !matches!(subject, Subject::Authority(_)) && beacon_signing_pub == [0u8; 32] {
            return Err(RoadsWireError::InvalidIdentity);
        }
        Ok((issuer_kid, serial))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_user(
        issuer_kid: u16,
        valid_from_epoch: u16,
        expires_epoch: u16,
        serial_id: u64,
        uid: Uid,
        groups: IdSet64,
        roads_domain_hash: [u8; 16],
        static_x25519_pub: [u8; 32],
        beacon_signing_pub: [u8; 32],
    ) -> Result<Self, RoadsWireError> {
        let (kid, serial) = Self::validate(
            valid_from_epoch,
            expires_epoch,
            serial_id,
            static_x25519_pub,
            beacon_signing_pub,
            issuer_kid,
            Subject::User(uid),
        )?;
        let issuer_id = r9_roads::issuer_id_for_domain_hash(&roads_domain_hash)
            .map_err(|_| RoadsWireError::InvalidIdentity)?;
        Ok(Self {
            fields: CertificateFields {
                reference: CertificateRef { domain: Domain(roads_domain_hash), issuer_id, serial },
                issuer_kid: kid,
                valid_from: valid_from_epoch,
                expires: expires_epoch,
                static_x25519_pub,
                beacon_signing_pub,
                subject: Subject::User(uid),
            },
            groups,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_pairwise(
        issuer_kid: u16,
        valid_from_epoch: u16,
        expires_epoch: u16,
        serial_id: u64,
        groups: IdSet64,
        roads_domain_hash: [u8; 16],
        static_x25519_pub: [u8; 32],
        beacon_signing_pub: [u8; 32],
    ) -> Result<Self, RoadsWireError> {
        let (kid, serial) = Self::validate(
            valid_from_epoch,
            expires_epoch,
            serial_id,
            static_x25519_pub,
            beacon_signing_pub,
            issuer_kid,
            Subject::Node,
        )?;
        let issuer_id = r9_roads::issuer_id_for_domain_hash(&roads_domain_hash)
            .map_err(|_| RoadsWireError::InvalidIdentity)?;
        Ok(Self {
            fields: CertificateFields {
                reference: CertificateRef { domain: Domain(roads_domain_hash), issuer_id, serial },
                issuer_kid: kid,
                valid_from: valid_from_epoch,
                expires: expires_epoch,
                static_x25519_pub,
                beacon_signing_pub,
                subject: Subject::Node,
            },
            groups,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_domain_gateway(
        issuer_kid: u16,
        valid_from_epoch: u16,
        expires_epoch: u16,
        serial_id: u64,
        roads_domain_hash: [u8; 16],
        gateway_x25519_pub: [u8; 32],
        beacon_signing_pub: [u8; 32],
    ) -> Result<Self, RoadsWireError> {
        let (kid, serial) = Self::validate(
            valid_from_epoch,
            expires_epoch,
            serial_id,
            gateway_x25519_pub,
            beacon_signing_pub,
            issuer_kid,
            Subject::Node,
        )?;
        let issuer_id = r9_roads::issuer_id_for_domain_hash(&roads_domain_hash)
            .map_err(|_| RoadsWireError::InvalidIdentity)?;
        Ok(Self {
            fields: CertificateFields {
                reference: CertificateRef { domain: Domain(roads_domain_hash), issuer_id, serial },
                issuer_kid: kid,
                valid_from: valid_from_epoch,
                expires: expires_epoch,
                static_x25519_pub: gateway_x25519_pub,
                beacon_signing_pub,
                subject: Subject::Node,
            },
            groups: IdSet64::new(),
        })
    }

    pub fn serial_id(&self) -> u64 {
        self.fields.reference.serial.get()
    }

    pub fn principal_uid(&self) -> Option<Uid> {
        match self.fields.subject {
            Subject::User(uid) => Some(uid),
            _ => None,
        }
    }

    pub fn roads_domain_hash(&self) -> [u8; 16] {
        self.fields.reference.domain.0
    }

    pub fn group_digest(&self) -> Result<[u8; 32], RoadsWireError> {
        let len = self.groups.encoded_len()?;
        if len > GROUP_LIMITS.bytes || self.groups.len() > u128::from(GROUP_LIMITS.members) {
            return Err(RoadsWireError::InvalidGroups);
        }
        let mut frame = vec![0u8; len];
        self.groups.encode_into(&mut frame)?;
        IdSet64::decode_exact(&frame, GROUP_LIMITS)?;
        let mut hasher = Blake3::new();
        hasher.update(GROUPS_LABEL);
        hasher.update(&self.fields.reference.domain.0);
        hasher.update(&frame);
        Ok(hasher.finalize())
    }

    /// The 192-byte signed certificate prefix.
    pub fn to_tbs_bytes(&self) -> Result<[u8; 192], RoadsWireError> {
        if matches!(self.fields.subject, Subject::Authority(_)) {
            return Err(RoadsWireError::AuthorityFlagForbiddenOnRoads);
        }
        let cert = Certificate {
            fields: self.fields,
            group_digest: self.group_digest()?,
            signature: [0u8; 64],
        };
        let bytes = cert.to_bytes();
        let mut tbs = [0u8; 192];
        tbs.copy_from_slice(&bytes[..192]);
        Ok(tbs)
    }

    pub fn finalize_cert(&self, signature: &[u8; 64]) -> Result<Certificate, RoadsWireError> {
        let cert = Certificate {
            fields: self.fields,
            group_digest: self.group_digest()?,
            signature: *signature,
        };
        Certificate::from_bytes(&cert.to_bytes()).map_err(|_| RoadsWireError::SignatureInvalid)
    }

    pub fn sign<S: Ed25519Signer>(
        &self,
        _signer: &S,
        authority_seed: &[u8; 32],
    ) -> Result<ParsedCredential, RoadsWireError> {
        let fields = self.fields;
        let leaf = BundledCertificate::sign(fields, &self.groups, authority_seed)
            .map_err(|e| match e {
                CredentialError::Limit => RoadsWireError::InvalidGroups,
                CredentialError::Groups(_) => RoadsWireError::InvalidGroups,
                _ => RoadsWireError::InvalidIdentity,
            })?;
        ParsedCredential::new(leaf, None).map_err(|_| RoadsWireError::InvalidIdentity)
    }

    /// Build a credential from an externally produced (e.g. FROST) signature.
    pub fn credential_with_signature(
        &self,
        signature: &[u8; 64],
    ) -> Result<ParsedCredential, RoadsWireError> {
        let cert = Certificate {
            fields: self.fields,
            group_digest: self.group_digest()?,
            signature: *signature,
        };
        // Validate canonical fields and key bindings before assembling a credential.
        let _ = Certificate::from_bytes(&cert.to_bytes())
            .map_err(|_| RoadsWireError::InvalidIdentity)?;
        let len = self.groups.encoded_len()?;
        if len > GROUP_LIMITS.bytes {
            return Err(RoadsWireError::InvalidGroups);
        }
        let mut raw = Vec::with_capacity(256 + len);
        raw.extend_from_slice(&cert.to_bytes());
        let mut frame = vec![0u8; len];
        self.groups.encode_into(&mut frame)?;
        raw.extend_from_slice(&frame);
        let leaf = BundledCertificate::from_bytes(&raw)
            .map_err(|_| RoadsWireError::InvalidIdentity)?;
        ParsedCredential::new(leaf, None).map_err(|_| RoadsWireError::InvalidIdentity)
    }
}

/// Canonical `R9ENROL\0` public enrollment bundle wrapper.
pub type DecodedEnrollBundle<'a> = ParsedBundle<'a>;

pub fn encode_enroll_bundle(
    root: &RootPin,
    epoch: u16,
    pop_ttl_secs: u16,
    user: &ParsedCredential,
    gateway: &ParsedCredential,
) -> Result<Vec<u8>, RoadsWireError> {
    enrollment::encode_bundle(root, epoch, pop_ttl_secs, user, gateway, None)
        .map_err(|_| RoadsWireError::UnsupportedImage)
}

pub fn decode_enroll_bundle(raw: &[u8]) -> Result<DecodedEnrollBundle<'_>, RoadsWireError> {
    ParsedBundle::from_bytes(raw).map_err(|_| RoadsWireError::UnsupportedImage)
}

/// The canonical 100-byte `R9POP\0\0\0` activation proof.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PopProofRecord {
    pub domain_hash: [u8; 16],
    pub issuer_id: IssuerId,
    pub serial_id: u64,
    pub principal_uid: Uid,
    pub handshake_epoch: u16,
    pub node_id: NodeId,
    pub proof_tag: [u8; 20],
}

pub fn activation_proof_tag(proven_x25519_pub: &[u8; 32]) -> [u8; 20] {
    let digest = blake3_hash_labeled(POP_PROOF_LABEL, proven_x25519_pub);
    let mut out = [0u8; 20];
    out.copy_from_slice(&digest[..20]);
    out
}

fn blake3_hash_labeled(label: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut hasher = Blake3::new();
    hasher.update(label);
    hasher.update(msg);
    hasher.finalize()
}

impl PopProofRecord {
    pub fn new(
        domain_hash: [u8; 16],
        issuer_id: IssuerId,
        serial_id: u64,
        principal_uid: Uid,
        handshake_epoch: u16,
        proven_x25519_pub: [u8; 32],
    ) -> Result<Self, RoadsWireError> {
        if domain_hash == [0u8; 16] || serial_id == 0 || proven_x25519_pub == [0u8; 32] {
            return Err(RoadsWireError::InvalidIdentity);
        }
        Ok(Self {
            domain_hash,
            issuer_id,
            serial_id,
            principal_uid,
            handshake_epoch,
            node_id: NodeId(node_id_from_pubkey(&proven_x25519_pub)),
            proof_tag: activation_proof_tag(&proven_x25519_pub),
        })
    }

    pub fn from_bytes(raw: &[u8]) -> Result<Self, RoadsWireError> {
        if raw.len() != POP_LEN {
            return Err(RoadsWireError::InvalidLength);
        }
        if &raw[0..8] != POP_MAGIC || raw[58..64] != [0u8; 6] {
            return Err(RoadsWireError::BadMagicOrVersion);
        }
        let issuer_id = IssuerId::new(raw[24..40].try_into().unwrap())
            .map_err(|_| RoadsWireError::InvalidIdentity)?;
        let serial_id = u64::from_le_bytes(raw[40..48].try_into().unwrap());
        let principal_uid = Uid::new(u64::from_le_bytes(raw[48..56].try_into().unwrap()))
            .map_err(|_| RoadsWireError::InvalidIdentity)?;
        if serial_id == 0 {
            return Err(RoadsWireError::InvalidIdentity);
        }
        let mut node_id = [0u8; 16];
        node_id.copy_from_slice(&raw[64..80]);
        let mut proof_tag = [0u8; 20];
        proof_tag.copy_from_slice(&raw[80..100]);
        Ok(Self {
            domain_hash: raw[8..24].try_into().unwrap(),
            issuer_id,
            serial_id,
            principal_uid,
            handshake_epoch: u16::from_le_bytes([raw[56], raw[57]]),
            node_id: NodeId(node_id),
            proof_tag,
        })
    }

    pub fn to_bytes(self) -> [u8; POP_LEN] {
        let mut out = [0u8; POP_LEN];
        out[0..8].copy_from_slice(POP_MAGIC);
        out[8..24].copy_from_slice(&self.domain_hash);
        out[24..40].copy_from_slice(self.issuer_id.as_bytes());
        out[40..48].copy_from_slice(&self.serial_id.to_le_bytes());
        out[48..56].copy_from_slice(&self.principal_uid.get().to_le_bytes());
        out[56..58].copy_from_slice(&self.handshake_epoch.to_le_bytes());
        out[64..80].copy_from_slice(&self.node_id.0);
        out[80..100].copy_from_slice(&self.proof_tag);
        out
    }

    pub fn proves_key(&self, proven_x25519_pub: &[u8; 32]) -> bool {
        if proven_x25519_pub == &[0u8; 32] {
            return false;
        }
        node_id_from_pubkey(proven_x25519_pub) == self.node_id.0
            && ct_eq_20(&activation_proof_tag(proven_x25519_pub), &self.proof_tag)
    }
}

fn ct_eq_20(a: &[u8; 20], b: &[u8; 20]) -> bool {
    let mut diff = 0u8;
    for i in 0..20 {
        diff |= a[i] ^ b[i];
    }
    diff == 0
}

/// The canonical signed categorical service record. Layout:
/// 192-byte signed header, canonical `R9IDSET\0` required-groups frame, then
/// a 64-byte Ed25519 signature under `r9 roads svc sig\0`.
#[derive(Clone)]
pub struct SignedServiceRecord {
    pub gateway_cert_serial: u64,
    pub required_groups: IdSet64,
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
    fn header_and_frame(&self) -> Result<([u8; SERVICE_HEADER_LEN], Vec<u8>), RoadsWireError> {
        let frame_len = self.required_groups.encoded_len()?;
        if frame_len > GROUP_LIMITS.bytes
            || self.required_groups.len() > u128::from(GROUP_LIMITS.members)
        {
            return Err(RoadsWireError::InvalidGroups);
        }
        let frame_len_u32 =
            u32::try_from(frame_len).map_err(|_| RoadsWireError::InvalidGroups)?;
        let mut frame = vec![0u8; frame_len];
        self.required_groups.encode_into(&mut frame)?;
        IdSet64::decode_exact(&frame, GROUP_LIMITS)?;
        let mut header = [0u8; SERVICE_HEADER_LEN];
        header[0..8].copy_from_slice(SERVICE_REC_MAGIC);
        header[10..18].copy_from_slice(&self.gateway_cert_serial.to_le_bytes());
        header[18..22].copy_from_slice(&frame_len_u32.to_le_bytes());
        header[22..24].copy_from_slice(&self.published_epoch.to_le_bytes());
        header[24..26].copy_from_slice(&self.expires_epoch.to_le_bytes());
        header[26..28].copy_from_slice(&self.port.to_le_bytes());
        header[32..48].copy_from_slice(&self.roads_domain_hash);
        header[48..64].copy_from_slice(&self.member_domain_hash);
        header[64..80].copy_from_slice(&self.gateway_node_id);
        pack_fixed_utf8(&self.res_class, &mut header[80..96])?;
        pack_fixed_utf8(&self.res_instance, &mut header[96..112])?;
        pack_fixed_utf8(&self.dial_endpoint, &mut header[112..176])?;
        pack_fixed_utf8(&self.tags, &mut header[176..192])?;
        Ok((header, frame))
    }

    pub fn sign<S: Ed25519Signer>(
        self,
        signer: &S,
        seed: &[u8; 32],
    ) -> Result<Self, RoadsWireError> {
        let (header, frame) = self.header_and_frame()?;
        let mut message = Vec::with_capacity(SERVICE_HEADER_LEN + frame.len());
        message.extend_from_slice(&header);
        message.extend_from_slice(&frame);
        let sig = signer.sign(seed, SERVICE_SIG_LABEL, &message);
        Ok(Self { ed25519_sig: sig, ..self })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, RoadsWireError> {
        let (header, frame) = self.header_and_frame()?;
        let mut raw = Vec::with_capacity(SERVICE_HEADER_LEN + frame.len() + 64);
        raw.extend_from_slice(&header);
        raw.extend_from_slice(&frame);
        raw.extend_from_slice(&self.ed25519_sig);
        Ok(raw)
    }

    pub fn verify_from_bytes<V: Ed25519Verifier>(
        verifier: &V,
        roads_ca_pub: &[u8; 32],
        expected_roads_hash: &[u8; 16],
        raw: &[u8],
    ) -> Result<Self, RoadsWireError> {
        if raw.len() < SERVICE_REC_BASE_LEN + 32 {
            return Err(RoadsWireError::InvalidLength);
        }
        if &raw[0..8] != SERVICE_REC_MAGIC || raw[8..10] != [0u8; 2] || raw[28..32] != [0u8; 4] {
            return Err(RoadsWireError::BadMagicOrVersion);
        }
        let frame_len =
            u32::from_le_bytes(raw[18..22].try_into().unwrap()) as usize;
        let signed_end = SERVICE_HEADER_LEN
            .checked_add(frame_len)
            .ok_or(RoadsWireError::InvalidLength)?;
        if raw.len() != signed_end.checked_add(64).ok_or(RoadsWireError::InvalidLength)? {
            return Err(RoadsWireError::InvalidLength);
        }
        let frame = &raw[SERVICE_HEADER_LEN..signed_end];
        let required_groups = IdSet64::decode_exact(frame, GROUP_LIMITS)?;
        let mut sig = [0u8; 64];
        sig.copy_from_slice(&raw[signed_end..]);
        if !verifier.verify_strict(
            roads_ca_pub,
            SERVICE_SIG_LABEL,
            &raw[..signed_end],
            &sig,
        ) {
            return Err(RoadsWireError::SignatureInvalid);
        }
        let roads_domain_hash: [u8; 16] = raw[32..48].try_into().unwrap();
        if &roads_domain_hash != expected_roads_hash {
            return Err(RoadsWireError::SignatureInvalid);
        }
        Ok(Self {
            gateway_cert_serial: u64::from_le_bytes(raw[10..18].try_into().unwrap()),
            required_groups,
            published_epoch: u16::from_le_bytes([raw[22], raw[23]]),
            expires_epoch: u16::from_le_bytes([raw[24], raw[25]]),
            port: u16::from_le_bytes([raw[26], raw[27]]),
            roads_domain_hash,
            member_domain_hash: raw[48..64].try_into().unwrap(),
            gateway_node_id: raw[64..80].try_into().unwrap(),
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

impl fmt::Debug for SignedServiceRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignedServiceRecord")
            .field("gateway_cert_serial", &self.gateway_cert_serial)
            .field("required_groups_len", &self.required_groups.len())
            .field("published_epoch", &self.published_epoch)
            .field("expires_epoch", &self.expires_epoch)
            .field("port", &self.port)
            .field("roads_domain_hash", &self.roads_domain_hash)
            .field("member_domain_hash", &self.member_domain_hash)
            .field("gateway_node_id", &self.gateway_node_id)
            .field("res_class", &self.res_class)
            .field("res_instance", &self.res_instance)
            .field("dial_endpoint", &self.dial_endpoint)
            .field("tags", &self.tags)
            .finish()
    }
}

impl PartialEq for SignedServiceRecord {
    fn eq(&self, other: &Self) -> bool {
        self.gateway_cert_serial == other.gateway_cert_serial
            && self.required_groups.len() == other.required_groups.len()
            && self.required_groups.iter().eq(other.required_groups.iter())
            && self.published_epoch == other.published_epoch
            && self.expires_epoch == other.expires_epoch
            && self.port == other.port
            && self.roads_domain_hash == other.roads_domain_hash
            && self.member_domain_hash == other.member_domain_hash
            && self.gateway_node_id == other.gateway_node_id
            && self.res_class == other.res_class
            && self.res_instance == other.res_instance
            && self.dial_endpoint == other.dial_endpoint
            && self.tags == other.tags
            && self.ed25519_sig == other.ed25519_sig
    }
}
impl Eq for SignedServiceRecord {}
