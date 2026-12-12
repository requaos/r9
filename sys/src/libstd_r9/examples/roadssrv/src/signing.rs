//! Single-operator `roads` signing backend.
//!
//! The co-signed FROST backend is deliberately not wired here yet; this mode
//! is the standalone authority's locally unsealed Ed25519 key.

#![forbid(unsafe_code)]

use crypto::cert::{
    CERT_SIGN_DOMAIN, CertFlags, DalekEd25519, Ed25519Signer, Ed25519Verifier, MeshCert,
    hash_auth_domain,
};
use zeroize::Zeroizing;

use crate::crl_publisher::{CrlPublisher, PublishedCrl};
use crate::pop_registry::PopRegistry;
use crate::types::{RoadsWireError, SignedServiceRecord, UnsignedRoadsCert, encode_enroll_bundle};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SigningError {
    ZeroSeed,
    Wire(RoadsWireError),
}

impl std::fmt::Display for SigningError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ZeroSeed => write!(f, "authority seed must not be all-zero"),
            Self::Wire(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for SigningError {}

impl From<RoadsWireError> for SigningError {
    fn from(error: RoadsWireError) -> Self {
        Self::Wire(error)
    }
}

/// The single-operator authority signer: one Ed25519 seed, flat leaves only.
pub struct SingleOperatorSigner {
    seed: Zeroizing<[u8; 32]>,
    pub ca_kid: u16,
    pub roads_domain: String,
    pub roads_hash: [u8; 16],
    pub ca_pub: [u8; 32],
}

impl SingleOperatorSigner {
    pub fn new(
        seed: [u8; 32],
        ca_kid: u16,
        roads_domain: impl Into<String>,
    ) -> Result<Self, SigningError> {
        if seed == [0u8; 32] {
            return Err(SigningError::ZeroSeed);
        }
        let roads_domain = roads_domain.into();
        let ca_pub = DalekEd25519.pubkey_from_seed(&seed);
        Ok(Self {
            seed: Zeroizing::new(seed),
            ca_kid,
            roads_hash: hash_auth_domain(&roads_domain),
            roads_domain,
            ca_pub,
        })
    }

    fn seed_ref(&self) -> &[u8; 32] {
        &self.seed
    }

    pub fn sign_user_cert(&self, unsigned: &UnsignedRoadsCert) -> Result<MeshCert, SigningError> {
        Ok(unsigned.sign(&DalekEd25519, self.seed_ref())?)
    }

    pub fn sign_gateway_cert(
        &self,
        unsigned: &UnsignedRoadsCert,
    ) -> Result<MeshCert, SigningError> {
        Ok(unsigned.sign(&DalekEd25519, self.seed_ref())?)
    }

    pub fn sign_service_record(
        &self,
        record: SignedServiceRecord,
    ) -> Result<SignedServiceRecord, SigningError> {
        Ok(record.sign(&DalekEd25519, self.seed_ref())?)
    }

    pub fn sign_crl(&self, publisher: &mut CrlPublisher) -> PublishedCrl {
        publisher.publish(&DalekEd25519, self.seed_ref())
    }

    pub fn encoded_enroll_bundle(
        &self,
        user_cert: &MeshCert,
        edge_cert: &MeshCert,
    ) -> [u8; crate::types::ENROLL_BUNDLE_LEN] {
        encode_enroll_bundle(self.ca_kid, &self.ca_pub, user_cert, edge_cert)
    }

    pub fn verify_user_cert(&self, cert: &MeshCert) -> bool {
        cert.cert_flags & CertFlags::AUTHORITY == 0
            && cert.domain_hash == self.roads_hash
            && DalekEd25519.verify_strict(
                &self.ca_pub,
                CERT_SIGN_DOMAIN,
                &cert.tbs_bytes(),
                &cert.signature,
            )
    }

    pub fn enroll_cert(
        &self,
        registry: &mut PopRegistry,
        unsigned: &UnsignedRoadsCert,
        pop_deadline_ms: u64,
    ) -> Result<(MeshCert, crate::pop_registry::IssuedUserRecord), SigningError> {
        if unsigned.principal_uid == 0 {
            return Err(SigningError::Wire(RoadsWireError::InvalidPrincipalUidForRole));
        }
        self.stage_cert(registry, unsigned.principal_uid, false, unsigned, pop_deadline_ms)
    }

    /// Issues a pairwise leaf whose certificate carries `principal_uid = 0`
    /// while the vault keeps it attached to the authenticated master UID.
    pub fn enroll_pairwise_cert(
        &self,
        registry: &mut PopRegistry,
        master_roads_uid: u32,
        unsigned: &UnsignedRoadsCert,
        pop_deadline_ms: u64,
    ) -> Result<(MeshCert, crate::pop_registry::IssuedUserRecord), SigningError> {
        if unsigned.principal_uid != 0 {
            return Err(SigningError::Wire(RoadsWireError::InvalidPrincipalUidForRole));
        }
        self.stage_cert(registry, master_roads_uid, true, unsigned, pop_deadline_ms)
    }

    fn stage_cert(
        &self,
        registry: &mut PopRegistry,
        master_roads_uid: u32,
        is_pairwise: bool,
        unsigned: &UnsignedRoadsCert,
        pop_deadline_ms: u64,
    ) -> Result<(MeshCert, crate::pop_registry::IssuedUserRecord), SigningError> {
        let cert = self.sign_user_cert(unsigned)?;
        let record = crate::pop_registry::IssuedUserRecord {
            serial_id: unsigned.serial_id,
            master_roads_uid,
            is_pairwise,
            expected_x25519_pub: unsigned.static_x25519_pub,
            claims_mask: unsigned.roads_claims_mask,
            signed_cert_bytes: cert.to_bytes(),
            pop_deadline_ms,
            state: crate::pop_registry::SerialLifecycle::PendingPop,
        };
        registry
            .stage_issued(record.clone())
            .map_err(|_| RoadsWireError::InvalidPrincipalUidForRole)?;
        Ok((cert, record))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::CertFlags;
    use crypto::noise_ik::Dh25519;

    #[test]
    fn issues_flat_leaf_user_and_gateway_certs() {
        let signer = SingleOperatorSigner::new([0x42u8; 32], 1, "litho-jv.roads").unwrap();
        let user_pub = crypto::noise_ik::X25519.pubkey_from_secret(&[0x11u8; 32]);
        let unsigned = UnsignedRoadsCert::new_user(
            1,
            1,
            100,
            77,
            500,
            false,
            0x0003,
            signer.roads_hash,
            user_pub,
        )
        .unwrap();
        let cert = signer.sign_user_cert(&unsigned).unwrap();
        assert_eq!(cert.cert_flags, CertFlags::NODE | CertFlags::USER);
        assert!(signer.verify_user_cert(&cert));

        let gateway = UnsignedRoadsCert::new_domain_gateway(
            1,
            1,
            100,
            78,
            signer.roads_hash,
            crypto::noise_ik::X25519.pubkey_from_secret(&[0x22u8; 32]),
        )
        .unwrap();
        let cert = signer.sign_gateway_cert(&gateway).unwrap();
        assert_eq!(cert.cert_flags, CertFlags::NODE);
        assert_eq!(cert.principal_uid(), 0);
    }

    #[test]
    fn rejects_an_authority_leaf_at_the_gate() {
        let signer = SingleOperatorSigner::new([0x42u8; 32], 1, "litho-jv.roads").unwrap();
        let mut unsigned = UnsignedRoadsCert::new_user(
            1,
            1,
            100,
            77,
            500,
            false,
            0,
            signer.roads_hash,
            [0x11u8; 32],
        )
        .unwrap();
        unsigned.cert_flags |= CertFlags::AUTHORITY;
        assert!(matches!(
            unsigned.to_tbs_bytes(),
            Err(RoadsWireError::AuthorityFlagForbiddenOnRoads)
        ));
    }
}
