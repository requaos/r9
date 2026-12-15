//! Fixed binary `roads` wire records and the flat-leaf issuance gate.
//!
//! All records are little-endian, `align == 1`, and decoded only through
//! bounds-checked slices. The flat-leaf gate rejects `CertFlags::AUTHORITY`
//! before any certificate TBS leaves the daemon.

#![forbid(unsafe_code)]

use std::fmt;

use crypto::cert::{
    CERT_SIGN_DOMAIN, CertFlags, Ed25519Signer, Ed25519Verifier, MESH_CERT_LEN, MESH_CERT_VERSION,
    MeshCert,
};

pub const CLAIM_REQ_LEN: usize = 80;
pub const ENROLL_BUNDLE_LEN: usize = 500;
pub const POP_PROOF_LEN: usize = 56;
pub const SERVICE_REC_LEN: usize = 256;

pub const ENROLL_BUNDLE_MAGIC: &[u8; 8] = b"R9EB1\x00\x00\x00";
pub const POP_PROOF_MAGIC: &[u8; 8] = b"R9POP01\x00";
pub const SERVICE_REC_MAGIC: &[u8; 8] = b"R9RSVC01";
pub const SERVICE_SIG_DOMAIN: &[u8; 16] = b"r9 roads svc sig";

pub const BUNDLE_FLAG_HAS_EDGE_CERT: u16 = 0x0001;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RoadsWireError {
    InvalidLength,
    BadMagicOrVersion,
    AuthorityFlagForbiddenOnRoads,
    InvalidPrincipalUidForRole,
    MalformedUtf8Field,
    SignatureInvalid,
}

impl fmt::Display for RoadsWireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength => write!(f, "invalid roads record length"),
            Self::BadMagicOrVersion => write!(f, "bad roads record magic or version"),
            Self::AuthorityFlagForbiddenOnRoads => {
                write!(f, "roads certificates must not assert CertFlags::AUTHORITY")
            }
            Self::InvalidPrincipalUidForRole => {
                write!(f, "invalid principal UID for this road role")
            }
            Self::MalformedUtf8Field => write!(f, "malformed fixed UTF-8 field"),
            Self::SignatureInvalid => write!(f, "roads signature is invalid"),
        }
    }
}

impl std::error::Error for RoadsWireError {}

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

/// The unsigned 88-byte `MeshCert` TBS with the flat-leaf gate applied.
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
    #[allow(clippy::too_many_arguments)]
    pub fn new_user(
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
        if (!is_pairwise_anonymous_uid && (roads_uid == 0 || roads_uid == r9_rbac::ANON_UID))
            || serial_id == 0
            || valid_from_epoch > expires_epoch
            || static_x25519_pub == [0u8; 32]
        {
            return Err(RoadsWireError::InvalidPrincipalUidForRole);
        }
        let node_id = crypto::noise_ik::node_id_from_pubkey(&static_x25519_pub);
        Ok(Self {
            cert_flags: CertFlags::NODE | CertFlags::USER,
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

    #[allow(clippy::too_many_arguments)]
    pub fn new_domain_gateway(
        issuer_key_id: u16,
        valid_from_epoch: u16,
        expires_epoch: u16,
        serial_id: u32,
        roads_domain_hash: [u8; 16],
        gateway_x25519_pub: [u8; 32],
    ) -> Result<Self, RoadsWireError> {
        if serial_id == 0
            || valid_from_epoch > expires_epoch
            || gateway_x25519_pub == [0u8; 32]
        {
            return Err(RoadsWireError::InvalidPrincipalUidForRole);
        }
        let node_id = crypto::noise_ik::node_id_from_pubkey(&gateway_x25519_pub);
        Ok(Self {
            cert_flags: CertFlags::NODE,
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

    pub fn to_tbs_bytes(&self) -> Result<[u8; 88], RoadsWireError> {
        if self.cert_flags & CertFlags::AUTHORITY != 0 {
            return Err(RoadsWireError::AuthorityFlagForbiddenOnRoads);
        }
        let mut tbs = [0u8; 88];
        tbs[0] = MESH_CERT_VERSION;
        tbs[1] = self.cert_flags & !CertFlags::AUTHORITY;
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

    pub fn finalize_cert(
        &self,
        signature: &[u8; 64],
    ) -> Result<[u8; MESH_CERT_LEN], RoadsWireError> {
        let tbs = self.to_tbs_bytes()?;
        let mut raw = [0u8; MESH_CERT_LEN];
        raw[0..88].copy_from_slice(&tbs);
        raw[88..152].copy_from_slice(signature);
        MeshCert::from_bytes(&raw).map_err(|_| RoadsWireError::InvalidLength).map(|_| raw)
    }

    pub fn sign<S: Ed25519Signer>(
        &self,
        signer: &S,
        authority_seed: &[u8; 32],
    ) -> Result<MeshCert, RoadsWireError> {
        let tbs = self.to_tbs_bytes()?;
        let signature = signer.sign(authority_seed, CERT_SIGN_DOMAIN, &tbs);
        let raw = self.finalize_cert(&signature)?;
        MeshCert::from_bytes(&raw).map_err(|_| RoadsWireError::InvalidLength)
    }
}

/// The decoded 500-byte `R9EB1` enrollment bundle.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DecodedEnrollBundle {
    pub ca_kid: u16,
    pub flags: u16,
    pub ca_pub: [u8; 32],
    pub user_cert: MeshCert,
    pub edge_cert: MeshCert,
}

pub fn encode_enroll_bundle(
    ca_kid: u16,
    ca_pub: &[u8; 32],
    user_cert: &MeshCert,
    edge_cert: &MeshCert,
) -> [u8; ENROLL_BUNDLE_LEN] {
    let mut out = [0u8; ENROLL_BUNDLE_LEN];
    out[0..8].copy_from_slice(ENROLL_BUNDLE_MAGIC);
    out[8..10].copy_from_slice(&ca_kid.to_le_bytes());
    out[10..12].copy_from_slice(&BUNDLE_FLAG_HAS_EDGE_CERT.to_le_bytes());
    out[12..44].copy_from_slice(ca_pub);
    out[44..196].copy_from_slice(&user_cert.to_bytes());
    out[348..500].copy_from_slice(&edge_cert.to_bytes());
    out
}

pub fn decode_enroll_bundle(raw: &[u8]) -> Result<DecodedEnrollBundle, RoadsWireError> {
    if raw.len() != ENROLL_BUNDLE_LEN {
        return Err(RoadsWireError::InvalidLength);
    }
    if &raw[0..8] != ENROLL_BUNDLE_MAGIC {
        return Err(RoadsWireError::BadMagicOrVersion);
    }
    let flags = u16::from_le_bytes([raw[10], raw[11]]);
    if flags & !BUNDLE_FLAG_HAS_EDGE_CERT != 0 {
        return Err(RoadsWireError::BadMagicOrVersion);
    }
    if raw[196..348].iter().any(|&b| b != 0) {
        return Err(RoadsWireError::AuthorityFlagForbiddenOnRoads);
    }
    let mut ca_pub = [0u8; 32];
    ca_pub.copy_from_slice(&raw[12..44]);
    let user_cert =
        MeshCert::from_bytes(&raw[44..196]).map_err(|_| RoadsWireError::InvalidLength)?;
    let edge_cert =
        MeshCert::from_bytes(&raw[348..500]).map_err(|_| RoadsWireError::InvalidLength)?;
    if user_cert.cert_flags & CertFlags::AUTHORITY != 0
        || edge_cert.cert_flags & CertFlags::AUTHORITY != 0
    {
        return Err(RoadsWireError::AuthorityFlagForbiddenOnRoads);
    }
    Ok(DecodedEnrollBundle {
        ca_kid: u16::from_le_bytes([raw[8], raw[9]]),
        flags,
        ca_pub,
        user_cert,
        edge_cert,
    })
}

/// The 56-byte Proof-of-Possession notification.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PopProofRecord {
    pub serial_id: u32,
    pub principal_uid: u32,
    pub proven_x25519_pub: [u8; 32],
    pub handshake_epoch: u16,
}

impl PopProofRecord {
    pub fn from_bytes(raw: &[u8]) -> Result<Self, RoadsWireError> {
        if raw.len() != POP_PROOF_LEN {
            return Err(RoadsWireError::InvalidLength);
        }
        if &raw[0..8] != POP_PROOF_MAGIC || raw[50..56].iter().any(|&b| b != 0) {
            return Err(RoadsWireError::BadMagicOrVersion);
        }
        let mut proven_x25519_pub = [0u8; 32];
        proven_x25519_pub.copy_from_slice(&raw[16..48]);
        Ok(Self {
            serial_id: u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]),
            principal_uid: u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]),
            proven_x25519_pub,
            handshake_epoch: u16::from_le_bytes([raw[48], raw[49]]),
        })
    }

    pub fn to_bytes(self) -> [u8; POP_PROOF_LEN] {
        let mut out = [0u8; POP_PROOF_LEN];
        out[0..8].copy_from_slice(POP_PROOF_MAGIC);
        out[8..12].copy_from_slice(&self.serial_id.to_le_bytes());
        out[12..16].copy_from_slice(&self.principal_uid.to_le_bytes());
        out[16..48].copy_from_slice(&self.proven_x25519_pub);
        out[48..50].copy_from_slice(&self.handshake_epoch.to_le_bytes());
        out
    }
}

/// The 256-byte signed categorical service record.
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

    pub fn sign<S: Ed25519Signer>(
        self,
        signer: &S,
        seed: &[u8; 32],
    ) -> Result<Self, RoadsWireError> {
        let tbs = self.to_tbs_192()?;
        let sig = signer.sign(seed, SERVICE_SIG_DOMAIN, &tbs);
        Ok(Self { ed25519_sig: sig, ..self })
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
        if &raw[0..8] != SERVICE_REC_MAGIC
            || u16::from_le_bytes([raw[8], raw[9]]) != 1
            || raw[28..32].iter().any(|&b| b != 0)
        {
            return Err(RoadsWireError::BadMagicOrVersion);
        }
        let mut tbs = [0u8; 192];
        tbs.copy_from_slice(&raw[0..192]);
        let mut sig = [0u8; 64];
        sig.copy_from_slice(&raw[192..256]);
        if !verifier.verify_strict(roads_ca_pub, SERVICE_SIG_DOMAIN, &tbs, &sig) {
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
