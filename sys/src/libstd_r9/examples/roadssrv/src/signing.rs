//! `roads` signing backends: the single-operator seed and the RFC 9591
//! `FROST(Ed25519, SHA-512)` k-of-n coordinator.
//!
//! `SingleOperatorSigner` is the standalone authority's locally unsealed
//! Ed25519 key. `ThresholdSigner` holds zero private shares: partner
//! operators submit a 66-byte round-1 commitment and a 34-byte round-2
//! share from their own vaults, and only a full k-of-n quorum produces a
//! 64-byte Ed25519 signature. Neither backend can emit a leaf with
//! `CertFlags::AUTHORITY`.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::Read;

use crypto::cert::{
    CERT_SIGN_DOMAIN, CRL_SIGN_DOMAIN, CertFlags, DalekEd25519, Ed25519Signer, Ed25519Verifier,
    MeshCert, hash_auth_domain,
};
use zeroize::Zeroizing;

use crate::crl_publisher::{CrlPublisher, PublishedCrl, StagedCrl};
use crate::frost::{self, FrostError, PublicKeyPackage};
use crate::pop_registry::PopRegistry;
use crate::types::{RoadsWireError, SignedServiceRecord, UnsignedRoadsCert, encode_enroll_bundle};

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SigningError {
    ZeroSeed,
    Wire(RoadsWireError),
    Frost(FrostError),
    QuorumRequired,
    UnauthorizedOperator(u32),
    ProposalNotFound([u8; 16]),
    DuplicateProposal([u8; 16]),
    CeremonyConsumed([u8; 16]),
    StaleCrl { staged: u64, active: u64 },
}

impl fmt::Display for SigningError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroSeed => write!(f, "authority seed must not be all-zero"),
            Self::Wire(error) => write!(f, "{error}"),
            Self::Frost(error) => write!(f, "frost: {error}"),
            Self::QuorumRequired => write!(f, "k-of-n operator quorum is required"),
            Self::UnauthorizedOperator(uid) => {
                write!(f, "principal {uid} is not a bound partner operator")
            }
            Self::ProposalNotFound(req_id) => write!(f, "no proposal {}", hex(req_id)),
            Self::DuplicateProposal(req_id) => write!(f, "proposal {} already exists", hex(req_id)),
            Self::CeremonyConsumed(req_id) => {
                write!(f, "proposal {} was already finalized", hex(req_id))
            }
            Self::StaleCrl { staged, active } => {
                write!(f, "staged CRL sequence {staged} is not newer than active {active}")
            }
        }
    }
}

impl std::error::Error for SigningError {}

impl From<RoadsWireError> for SigningError {
    fn from(error: RoadsWireError) -> Self {
        Self::Wire(error)
    }
}

impl From<FrostError> for SigningError {
    fn from(error: FrostError) -> Self {
        Self::Frost(error)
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

/// A partner operator bound to an authenticated `roads` principal.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OperatorBinding {
    pub operator_id: u16,
    pub partner_domain: String,
}

impl OperatorBinding {
    pub fn new(operator_id: u16, partner_domain: impl Into<String>) -> Self {
        Self { operator_id, partner_domain: partner_domain.into() }
    }
}

/// The observable state of one threshold ceremony.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FrostPhase {
    AwaitingCommitments,
    AwaitingShares,
    Completed,
    Aborted,
}

impl FrostPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AwaitingCommitments => "AWAITING_R1",
            Self::AwaitingShares => "AWAITING_R2",
            Self::Completed => "COMPLETED",
            Self::Aborted => "ABORTED",
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct CeremonyStatus {
    pub phase: FrostPhase,
    pub commitments: usize,
    pub shares: usize,
    pub threshold: u16,
    pub culprit: Option<u16>,
}

/// What a completed ceremony produces.
#[derive(Clone)]
enum CeremonyTarget {
    MeshCert(UnsignedRoadsCert),
    Crl(StagedCrl),
}

struct Ceremony {
    target: CeremonyTarget,
    message: Vec<u8>,
    phase: FrostPhase,
    commitments: BTreeMap<u16, frost::NonceCommitment>,
    package: Option<frost::SigningPackage>,
    package_bytes: Vec<u8>,
    shares: BTreeMap<u16, frost::SignatureShare>,
    signature: Option<[u8; 64]>,
    culprit: Option<u16>,
    consumed: bool,
}

/// The k-of-n `FROST(Ed25519, SHA-512)` coordinator.
///
/// The group public key is the `roads` `ca.pub`; the coordinator stores no
/// signing share. Duplicate operator IDs, duplicate submissions, subsets
/// smaller than k, commitments replayed under another operator's ID and
/// forged shares all fail closed.
pub struct ThresholdSigner {
    pub ca_kid: u16,
    pub roads_domain: String,
    pub roads_hash: [u8; 16],
    ca_pub: [u8; 32],
    public: PublicKeyPackage,
    operators_by_uid: BTreeMap<u32, OperatorBinding>,
    ceremonies: BTreeMap<[u8; 16], Ceremony>,
}

impl ThresholdSigner {
    pub fn new(
        ca_kid: u16,
        roads_domain: impl Into<String>,
        public: PublicKeyPackage,
        operators: impl IntoIterator<Item = (u32, OperatorBinding)>,
    ) -> Result<Self, SigningError> {
        let roads_domain = roads_domain.into();
        let threshold = public.threshold();
        let max = public.max_participants;
        if threshold < 2 || threshold > max || max > frost::MAX_PARTICIPANTS {
            return Err(SigningError::Frost(FrostError::InvalidThreshold));
        }
        let mut operators_by_uid = BTreeMap::new();
        let mut ids = BTreeSet::new();
        for (uid, binding) in operators {
            if uid == 0
                || uid == r9_rbac::ANON_UID
                || !ids.insert(binding.operator_id)
                || operators_by_uid.insert(uid, binding).is_some()
            {
                return Err(SigningError::Frost(FrostError::DuplicateIdentifier));
            }
        }
        let expected = public.participant_ids();
        if ids != expected {
            return Err(SigningError::Frost(FrostError::DuplicateIdentifier));
        }
        let ca_pub = public.ca_pub();
        Ok(Self {
            ca_kid,
            roads_hash: hash_auth_domain(&roads_domain),
            roads_domain,
            ca_pub,
            public,
            operators_by_uid,
            ceremonies: BTreeMap::new(),
        })
    }

    pub fn ca_pub(&self) -> [u8; 32] {
        self.ca_pub
    }

    pub fn threshold(&self) -> u16 {
        self.public.threshold()
    }

    pub fn participants(&self) -> u16 {
        self.public.max_participants
    }

    pub fn public_key_package(&self) -> &PublicKeyPackage {
        &self.public
    }

    pub fn operator(&self, caller_uid: u32) -> Option<&OperatorBinding> {
        self.operators_by_uid.get(&caller_uid)
    }

    pub fn operators(&self) -> impl Iterator<Item = (u32, &OperatorBinding)> + '_ {
        self.operators_by_uid.iter().map(|(uid, binding)| (*uid, binding))
    }

    /// Stages a `MeshCert` TBS; the message signed is
    /// `CERT_SIGN_DOMAIN || tbs` so the aggregate verifies as a plain
    /// `MeshCert` signature.
    pub fn begin_mesh_cert(
        &mut self,
        req_id: [u8; 16],
        unsigned: UnsignedRoadsCert,
    ) -> Result<CeremonyStatus, SigningError> {
        let tbs = unsigned.to_tbs_bytes()?;
        let mut message = Vec::with_capacity(CERT_SIGN_DOMAIN.len() + tbs.len());
        message.extend_from_slice(CERT_SIGN_DOMAIN);
        message.extend_from_slice(&tbs);
        self.begin(req_id, CeremonyTarget::MeshCert(unsigned), message)
    }

    /// Stages the publisher's next CRL; the message signed is
    /// `CRL_SIGN_DOMAIN || tbs`.
    pub fn begin_crl(
        &mut self,
        req_id: [u8; 16],
        publisher: &CrlPublisher,
    ) -> Result<CeremonyStatus, SigningError> {
        let staged = publisher.stage_next();
        let mut message = Vec::with_capacity(CRL_SIGN_DOMAIN.len() + staged.tbs.len());
        message.extend_from_slice(CRL_SIGN_DOMAIN);
        message.extend_from_slice(&staged.tbs);
        self.begin(req_id, CeremonyTarget::Crl(staged), message)
    }

    fn begin(
        &mut self,
        req_id: [u8; 16],
        target: CeremonyTarget,
        message: Vec<u8>,
    ) -> Result<CeremonyStatus, SigningError> {
        if self.ceremonies.contains_key(&req_id) {
            return Err(SigningError::DuplicateProposal(req_id));
        }
        if message.is_empty() {
            return Err(SigningError::Frost(FrostError::EmptyMessage));
        }
        let ceremony = Ceremony {
            target,
            message,
            phase: FrostPhase::AwaitingCommitments,
            commitments: BTreeMap::new(),
            package: None,
            package_bytes: Vec::new(),
            shares: BTreeMap::new(),
            signature: None,
            culprit: None,
            consumed: false,
        };
        self.ceremonies.insert(req_id, ceremony);
        Ok(CeremonyStatus {
            phase: FrostPhase::AwaitingCommitments,
            commitments: 0,
            shares: 0,
            threshold: self.public.threshold(),
            culprit: None,
        })
    }

    pub fn status(&self, req_id: [u8; 16]) -> Option<CeremonyStatus> {
        self.ceremonies.get(&req_id).map(|ceremony| CeremonyStatus {
            phase: ceremony.phase,
            commitments: ceremony.commitments.len(),
            shares: ceremony.shares.len(),
            threshold: self.public.threshold(),
            culprit: ceremony.culprit,
        })
    }

    pub fn proposal_ids(&self) -> impl Iterator<Item = [u8; 16]> + '_ {
        self.ceremonies.keys().copied()
    }

    /// Round one: an authenticated operator commits a 66-byte nonce.
    pub fn submit_frost_round1(
        &mut self,
        caller_uid: u32,
        req_id: [u8; 16],
        commitment_bytes: &[u8],
    ) -> Result<CeremonyStatus, SigningError> {
        let operator_id = self
            .operators_by_uid
            .get(&caller_uid)
            .ok_or(SigningError::UnauthorizedOperator(caller_uid))?
            .operator_id;
        let threshold = self.public.threshold() as usize;
        let ceremony =
            self.ceremonies.get_mut(&req_id).ok_or(SigningError::ProposalNotFound(req_id))?;
        if ceremony.phase != FrostPhase::AwaitingCommitments {
            return Err(SigningError::Frost(FrostError::CeremonyFrozen));
        }
        if ceremony.commitments.len() >= threshold {
            return Err(SigningError::Frost(FrostError::CeremonyFrozen));
        }
        let commitment = frost::NonceCommitment::from_bytes(commitment_bytes)?;
        if commitment.identifier != operator_id {
            return Err(SigningError::Frost(FrostError::CommitmentIdentifierMismatch));
        }
        if ceremony.commitments.contains_key(&operator_id) {
            return Err(SigningError::Frost(FrostError::DuplicateCommitment));
        }
        ceremony.commitments.insert(operator_id, commitment);
        if ceremony.commitments.len() == threshold {
            let commitments = ceremony.commitments.values().copied().collect();
            let package = frost::SigningPackage::new(commitments, &ceremony.message)?;
            ceremony.package_bytes = package.to_bytes();
            ceremony.package = Some(package);
            ceremony.phase = FrostPhase::AwaitingShares;
        }
        Ok(CeremonyStatus {
            phase: ceremony.phase,
            commitments: ceremony.commitments.len(),
            shares: ceremony.shares.len(),
            threshold: self.public.threshold(),
            culprit: ceremony.culprit,
        })
    }

    /// The frozen deterministic `round2_package` bytes, once k committed.
    pub fn export_round2_package(&self, req_id: [u8; 16]) -> Result<&[u8], SigningError> {
        let ceremony =
            self.ceremonies.get(&req_id).ok_or(SigningError::ProposalNotFound(req_id))?;
        if ceremony.package.is_none() {
            return Err(SigningError::Frost(FrostError::QuorumNotReached));
        }
        Ok(&ceremony.package_bytes)
    }

    /// Round two: an authenticated operator submits a 34-byte share. The
    /// share is verified against its `VerifyingShare` before it is kept;
    /// the aggregate is returned only when every frozen participant has an
    /// accepted share.
    pub fn submit_frost_round2(
        &mut self,
        caller_uid: u32,
        req_id: [u8; 16],
        share_bytes: &[u8],
    ) -> Result<Option<[u8; 64]>, SigningError> {
        let operator_id = self
            .operators_by_uid
            .get(&caller_uid)
            .ok_or(SigningError::UnauthorizedOperator(caller_uid))?
            .operator_id;
        let ceremony =
            self.ceremonies.get_mut(&req_id).ok_or(SigningError::ProposalNotFound(req_id))?;
        if ceremony.phase != FrostPhase::AwaitingShares {
            return Err(SigningError::Frost(FrostError::CeremonyFrozen));
        }
        let package =
            ceremony.package.as_ref().ok_or(SigningError::Frost(FrostError::QuorumNotReached))?;
        if package.commitment(operator_id).is_none() {
            return Err(SigningError::Frost(FrostError::ParticipantNotInCommitmentSet));
        }
        if ceremony.shares.contains_key(&operator_id) {
            return Err(SigningError::Frost(FrostError::DuplicateSignatureShare));
        }
        let share = frost::SignatureShare::from_bytes(share_bytes)?;
        if share.identifier != operator_id {
            return Err(SigningError::Frost(FrostError::CommitmentIdentifierMismatch));
        }
        if !frost::verify_signature_share(&self.public, package, &share) {
            ceremony.phase = FrostPhase::Aborted;
            ceremony.culprit = Some(operator_id);
            return Err(SigningError::Frost(FrostError::ShareVerificationFailed {
                participant_id: operator_id,
            }));
        }
        ceremony.shares.insert(operator_id, share);
        if ceremony.shares.len() < package.commitments().len() {
            return Ok(None);
        }
        let shares: Vec<frost::SignatureShare> = ceremony.shares.values().copied().collect();
        match frost::aggregate(&self.public, package, &shares) {
            Ok(signature) => {
                ceremony.phase = FrostPhase::Completed;
                ceremony.signature = Some(signature);
                Ok(Some(signature))
            }
            Err(error) => {
                ceremony.phase = FrostPhase::Aborted;
                if let FrostError::ShareVerificationFailed { participant_id } = error {
                    ceremony.culprit = Some(participant_id);
                }
                Err(SigningError::Frost(error))
            }
        }
    }

    /// Finalizes a completed certificate ceremony. A second call refuses.
    pub fn finish_mesh_cert(&mut self, req_id: [u8; 16]) -> Result<MeshCert, SigningError> {
        let ceremony =
            self.ceremonies.get_mut(&req_id).ok_or(SigningError::ProposalNotFound(req_id))?;
        if ceremony.consumed {
            return Err(SigningError::CeremonyConsumed(req_id));
        }
        let CeremonyTarget::MeshCert(unsigned) = ceremony.target else {
            return Err(SigningError::ProposalNotFound(req_id));
        };
        if ceremony.phase != FrostPhase::Completed {
            return Err(SigningError::Frost(FrostError::QuorumNotReached));
        }
        let signature =
            ceremony.signature.ok_or(SigningError::Frost(FrostError::QuorumNotReached))?;
        let tbs = unsigned.to_tbs_bytes()?;
        if !DalekEd25519.verify_strict(&self.ca_pub, CERT_SIGN_DOMAIN, &tbs, &signature) {
            return Err(SigningError::Frost(FrostError::InvalidAggregateSignature));
        }
        ceremony.consumed = true;
        let raw = unsigned.finalize_cert(&signature)?;
        MeshCert::from_bytes(&raw).map_err(|_| SigningError::Wire(RoadsWireError::InvalidLength))
    }

    /// Finalizes a completed CRL ceremony into the publisher.
    pub fn finish_crl(
        &mut self,
        req_id: [u8; 16],
        publisher: &mut CrlPublisher,
    ) -> Result<PublishedCrl, SigningError> {
        let ceremony =
            self.ceremonies.get_mut(&req_id).ok_or(SigningError::ProposalNotFound(req_id))?;
        if ceremony.consumed {
            return Err(SigningError::CeremonyConsumed(req_id));
        }
        let CeremonyTarget::Crl(staged) = &ceremony.target else {
            return Err(SigningError::ProposalNotFound(req_id));
        };
        if ceremony.phase != FrostPhase::Completed {
            return Err(SigningError::Frost(FrostError::QuorumNotReached));
        }
        if staged.crl_seq <= publisher.crl_seq {
            return Err(SigningError::StaleCrl {
                staged: staged.crl_seq,
                active: publisher.crl_seq,
            });
        }
        let signature =
            ceremony.signature.ok_or(SigningError::Frost(FrostError::QuorumNotReached))?;
        if !DalekEd25519.verify_strict(&self.ca_pub, CRL_SIGN_DOMAIN, &staged.tbs, &signature) {
            return Err(SigningError::Frost(FrostError::InvalidAggregateSignature));
        }
        let staged = staged.clone();
        ceremony.consumed = true;
        Ok(publisher.commit_staged(staged, &signature))
    }
}

/// Which signing backend an authority runs.
pub enum AuthoritySigner {
    Single(SingleOperatorSigner),
    Threshold(Box<ThresholdSigner>),
}

impl AuthoritySigner {
    pub fn ca_pub(&self) -> [u8; 32] {
        match self {
            Self::Single(signer) => signer.ca_pub,
            Self::Threshold(signer) => signer.ca_pub(),
        }
    }

    pub fn ca_kid(&self) -> u16 {
        match self {
            Self::Single(signer) => signer.ca_kid,
            Self::Threshold(signer) => signer.ca_kid,
        }
    }

    pub fn roads_hash(&self) -> [u8; 16] {
        match self {
            Self::Single(signer) => signer.roads_hash,
            Self::Threshold(signer) => signer.roads_hash,
        }
    }

    pub fn roads_domain(&self) -> &str {
        match self {
            Self::Single(signer) => &signer.roads_domain,
            Self::Threshold(signer) => &signer.roads_domain,
        }
    }

    pub fn mode(&self) -> &'static str {
        match self {
            Self::Single(_) => "single",
            Self::Threshold(signer) => {
                if signer.threshold() == signer.participants() {
                    "frost-k-of-n"
                } else {
                    "frost-threshold"
                }
            }
        }
    }

    pub fn single(&self) -> Option<&SingleOperatorSigner> {
        match self {
            Self::Single(signer) => Some(signer),
            Self::Threshold(_) => None,
        }
    }

    pub fn threshold(&self) -> Option<&ThresholdSigner> {
        match self {
            Self::Single(_) => None,
            Self::Threshold(signer) => Some(signer),
        }
    }

    pub fn threshold_mut(&mut self) -> Option<&mut ThresholdSigner> {
        match self {
            Self::Single(_) => None,
            Self::Threshold(signer) => Some(signer),
        }
    }

    /// Issues a flat leaf immediately in single-operator mode; threshold
    /// mode refuses until a quorum ceremony completes.
    pub fn sign_user_cert(&self, unsigned: &UnsignedRoadsCert) -> Result<MeshCert, SigningError> {
        match self {
            Self::Single(signer) => signer.sign_user_cert(unsigned),
            Self::Threshold(_) => Err(SigningError::QuorumRequired),
        }
    }

    pub fn sign_service_record(
        &self,
        record: SignedServiceRecord,
    ) -> Result<SignedServiceRecord, SigningError> {
        match self {
            Self::Single(signer) => signer.sign_service_record(record),
            Self::Threshold(_) => Err(SigningError::QuorumRequired),
        }
    }

    pub fn sign_crl(&self, publisher: &mut CrlPublisher) -> Result<PublishedCrl, SigningError> {
        match self {
            Self::Single(signer) => Ok(signer.sign_crl(publisher)),
            Self::Threshold(_) => Err(SigningError::QuorumRequired),
        }
    }
}

/// 64 bytes from `/dev/urandom`; failure is fail-closed, never a weak
/// fallback.
pub fn os_randomness_64() -> Result<[u8; 64], SigningError> {
    let mut out = [0u8; 64];
    let mut file = std::fs::File::open("/dev/urandom")
        .map_err(|_| SigningError::Frost(FrostError::RandomnessUnavailable))?;
    file.read_exact(&mut out)
        .map_err(|_| SigningError::Frost(FrostError::RandomnessUnavailable))?;
    Ok(out)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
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
