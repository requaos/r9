//! RFC 9591 `FROST(Ed25519, SHA-512)` threshold signing.
//!
//! The group is edwards25519 and the ciphersuite is the RFC's Ed25519 one,
//! so an aggregated signature is a standard 64-byte Ed25519 signature and
//! verifies under `crypto::key::DalekEd25519` without a threshold-aware
//! verifier. Proofs, commitments and shares never leave this module as raw
//! curve points: the transport forms are the fixed 66-byte commitment and
//! 34-byte share records of `R9-ROADSSRV-01`.
//!
//! Key generation is the trusted-dealer fixture of RFC 9591 Appendix C.
//! The dealer material lives only in tests and provisioning tools; the
//! daemon holds a [`PublicKeyPackage`] and no private share.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crypto::key::{DalekEd25519, Ed25519Verifier};
use r9_roads::wire::FROST_PACKAGE_MAGIC;
use curve25519_dalek::edwards::{CompressedEdwardsY, EdwardsPoint};
use curve25519_dalek::scalar::Scalar;
use curve25519_dalek::traits::Identity;
use sha2::{Digest, Sha512};

/// The RFC 9591 context string for this ciphersuite.
pub const FROST_CONTEXT: &[u8] = b"FROST-ED25519-SHA512-v1";
/// `operator_id_le[2] || hiding[32] || binding[32]`.
pub const COMMITMENT_LEN: usize = 66;
/// `operator_id_le[2] || share[32]`.
pub const SIGNATURE_SHARE_LEN: usize = 34;
/// The signing-package transport magic.
pub const SIGNING_PACKAGE_MAGIC: &[u8; 8] = FROST_PACKAGE_MAGIC;
/// The largest participant count a `roads` authority may configure.
pub const MAX_PARTICIPANTS: u16 = 16;

/// A FROST refusal. Every variant is a fail-closed configuration or
/// ceremony error; none is recoverable by retrying the same bytes.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum FrostError {
    InvalidThreshold,
    TooManyParticipants,
    DuplicateIdentifier,
    InvalidIdentifier,
    MalformedCommitment,
    MalformedSignatureShare,
    MalformedSigningPackage,
    CommitmentIdentifierMismatch,
    DuplicateCommitment,
    DuplicateSignatureShare,
    ParticipantNotInCommitmentSet,
    CeremonyFrozen,
    QuorumNotReached,
    ShareVerificationFailed { participant_id: u16 },
    InvalidAggregateSignature,
    RandomnessUnavailable,
    EmptyMessage,
}

impl fmt::Display for FrostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidThreshold => write!(f, "threshold must satisfy 1 <= k <= n"),
            Self::TooManyParticipants => {
                write!(f, "participant count exceeds {MAX_PARTICIPANTS}")
            }
            Self::DuplicateIdentifier => write!(f, "duplicate FROST participant identifier"),
            Self::InvalidIdentifier => write!(f, "FROST participant identifier must be non-zero"),
            Self::MalformedCommitment => write!(f, "malformed FROST nonce commitment"),
            Self::MalformedSignatureShare => write!(f, "malformed FROST signature share"),
            Self::MalformedSigningPackage => write!(f, "malformed FROST signing package"),
            Self::CommitmentIdentifierMismatch => {
                write!(f, "commitment identifier does not match the authenticated operator")
            }
            Self::DuplicateCommitment => write!(f, "operator already committed a nonce"),
            Self::DuplicateSignatureShare => write!(f, "operator already submitted a share"),
            Self::ParticipantNotInCommitmentSet => {
                write!(f, "operator is not in the frozen round-1 set")
            }
            Self::CeremonyFrozen => write!(f, "the round-1 signing set is already frozen"),
            Self::QuorumNotReached => write!(f, "fewer than k signature shares"),
            Self::ShareVerificationFailed { participant_id } => {
                write!(f, "operator {participant_id} submitted an invalid signature share")
            }
            Self::InvalidAggregateSignature => {
                write!(f, "aggregated Ed25519 signature did not verify")
            }
            Self::RandomnessUnavailable => write!(f, "no operating-system randomness"),
            Self::EmptyMessage => write!(f, "refusing to sign an empty message"),
        }
    }
}

impl std::error::Error for FrostError {}

/// The public group information an authority holds.
#[derive(Clone, Debug)]
pub struct PublicKeyPackage {
    pub verifying_key: EdwardsPoint,
    pub verifying_shares: BTreeMap<u16, EdwardsPoint>,
    pub threshold: u16,
    pub max_participants: u16,
}

impl PublicKeyPackage {
    pub fn new(
        threshold: u16,
        max_participants: u16,
        verifying_key: EdwardsPoint,
        verifying_shares: BTreeMap<u16, EdwardsPoint>,
    ) -> Result<Self, FrostError> {
        validate_parameters(threshold, max_participants)?;
        if verifying_key == EdwardsPoint::identity() || !verifying_key.is_torsion_free() {
            return Err(FrostError::InvalidIdentifier);
        }
        if verifying_shares.len() != max_participants as usize {
            return Err(FrostError::InvalidThreshold);
        }
        for (&identifier, share) in &verifying_shares {
            if identifier == 0 || identifier > max_participants {
                return Err(FrostError::InvalidIdentifier);
            }
            if *share == EdwardsPoint::identity() || !share.is_torsion_free() {
                return Err(FrostError::InvalidIdentifier);
            }
        }
        Ok(Self { verifying_key, verifying_shares, threshold, max_participants })
    }

    /// The 32-byte Ed25519 group public key (`ca.pub`).
    pub fn ca_pub(&self) -> [u8; 32] {
        self.verifying_key.compress().to_bytes()
    }

    pub fn threshold(&self) -> u16 {
        self.threshold
    }

    pub fn participant_ids(&self) -> BTreeSet<u16> {
        self.verifying_shares.keys().copied().collect()
    }
}

/// One operator's secret share, held only by that operator's vault.
#[derive(Clone)]
pub struct KeyPackage {
    pub identifier: u16,
    pub signing_share: Scalar,
    pub verifying_share: EdwardsPoint,
    pub group_public: EdwardsPoint,
}

impl fmt::Debug for KeyPackage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyPackage")
            .field("identifier", &self.identifier)
            .field("signing_share", &"<redacted>")
            .field("verifying_share", &self.verifying_share.compress().to_bytes())
            .finish()
    }
}

impl KeyPackage {
    pub fn verifying_share_bytes(&self) -> [u8; 32] {
        self.verifying_share.compress().to_bytes()
    }

    pub fn group_public_bytes(&self) -> [u8; 32] {
        self.group_public.compress().to_bytes()
    }
}

/// A one-time nonce pair. It must never be reused for a second signature.
#[derive(Clone)]
pub struct Nonce {
    hiding: Scalar,
    binding: Scalar,
}

impl fmt::Debug for Nonce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Nonce")
            .field("hiding", &"<redacted>")
            .field("binding", &"<redacted>")
            .finish()
    }
}

/// The public half of a nonce, on the wire and in the signing package.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NonceCommitment {
    pub identifier: u16,
    pub hiding: EdwardsPoint,
    pub binding: EdwardsPoint,
}

impl NonceCommitment {
    pub fn to_bytes(self) -> [u8; COMMITMENT_LEN] {
        let mut out = [0u8; COMMITMENT_LEN];
        out[0..2].copy_from_slice(&self.identifier.to_le_bytes());
        out[2..34].copy_from_slice(&self.hiding.compress().to_bytes());
        out[34..66].copy_from_slice(&self.binding.compress().to_bytes());
        out
    }

    pub fn from_bytes(raw: &[u8]) -> Result<Self, FrostError> {
        if raw.len() != COMMITMENT_LEN {
            return Err(FrostError::MalformedCommitment);
        }
        let identifier = u16::from_le_bytes([raw[0], raw[1]]);
        if identifier == 0 {
            return Err(FrostError::InvalidIdentifier);
        }
        let hiding = decode_element(&raw[2..34]).ok_or(FrostError::MalformedCommitment)?;
        let binding = decode_element(&raw[34..66]).ok_or(FrostError::MalformedCommitment)?;
        Ok(Self { identifier, hiding, binding })
    }
}

/// The coordinator-frozen set of commitments and the message to sign.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SigningPackage {
    message: Vec<u8>,
    commitments: Vec<NonceCommitment>,
}

impl SigningPackage {
    /// Build a package; commitments are sorted and must be unique.
    pub fn new(mut commitments: Vec<NonceCommitment>, message: &[u8]) -> Result<Self, FrostError> {
        if message.is_empty() {
            return Err(FrostError::EmptyMessage);
        }
        if commitments.is_empty() {
            return Err(FrostError::QuorumNotReached);
        }
        if commitments.len() > MAX_PARTICIPANTS as usize {
            return Err(FrostError::TooManyParticipants);
        }
        for commitment in &commitments {
            if commitment.identifier == 0 {
                return Err(FrostError::InvalidIdentifier);
            }
            if commitment.hiding == EdwardsPoint::identity()
                || !commitment.hiding.is_torsion_free()
                || commitment.binding == EdwardsPoint::identity()
                || !commitment.binding.is_torsion_free()
            {
                return Err(FrostError::MalformedCommitment);
            }
        }
        commitments.sort_by_key(|commitment| commitment.identifier);
        if commitments.windows(2).any(|pair| pair[0].identifier == pair[1].identifier) {
            return Err(FrostError::DuplicateIdentifier);
        }
        Ok(Self { message: message.to_vec(), commitments })
    }

    pub fn message(&self) -> &[u8] {
        &self.message
    }

    pub fn commitments(&self) -> &[NonceCommitment] {
        &self.commitments
    }

    pub fn participant_ids(&self) -> impl Iterator<Item = u16> + '_ {
        self.commitments.iter().map(|commitment| commitment.identifier)
    }

    pub fn commitment(&self, identifier: u16) -> Option<&NonceCommitment> {
        self.commitments.iter().find(|commitment| commitment.identifier == identifier)
    }

    /// The deterministic `round2_package` wire form.
    pub fn to_bytes(&self) -> Vec<u8> {
        let msg_len = self.message.len() as u32;
        let count = self.commitments.len() as u16;
        let mut out = Vec::with_capacity(14 + self.message.len() + 66 * self.commitments.len());
        out.extend_from_slice(SIGNING_PACKAGE_MAGIC);
        out.extend_from_slice(&msg_len.to_le_bytes());
        out.extend_from_slice(&self.message);
        out.extend_from_slice(&count.to_le_bytes());
        for commitment in &self.commitments {
            out.extend_from_slice(&commitment.to_bytes());
        }
        out
    }

    pub fn from_bytes(raw: &[u8]) -> Result<Self, FrostError> {
        if raw.len() < 14 || &raw[0..8] != SIGNING_PACKAGE_MAGIC {
            return Err(FrostError::MalformedSigningPackage);
        }
        let msg_len = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]) as usize;
        let msg_end = 12usize.checked_add(msg_len).ok_or(FrostError::MalformedSigningPackage)?;
        let count_end = msg_end.checked_add(2).ok_or(FrostError::MalformedSigningPackage)?;
        if raw.len() < count_end {
            return Err(FrostError::MalformedSigningPackage);
        }
        let message = raw[12..msg_end].to_vec();
        let count = u16::from_le_bytes([raw[msg_end], raw[msg_end + 1]]) as usize;
        if count == 0 || count > MAX_PARTICIPANTS as usize {
            return Err(FrostError::MalformedSigningPackage);
        }
        let expected = msg_end
            .checked_add(2)
            .and_then(|n| n.checked_add(count * COMMITMENT_LEN))
            .ok_or(FrostError::MalformedSigningPackage)?;
        if raw.len() != expected {
            return Err(FrostError::MalformedSigningPackage);
        }
        let mut commitments = Vec::with_capacity(count);
        let mut at = msg_end + 2;
        for _ in 0..count {
            commitments.push(NonceCommitment::from_bytes(&raw[at..at + COMMITMENT_LEN])?);
            at += COMMITMENT_LEN;
        }
        if commitments.windows(2).any(|pair| pair[0].identifier >= pair[1].identifier) {
            return Err(FrostError::MalformedSigningPackage);
        }
        Self::new(commitments, &message)
    }
}

/// A partial Ed25519 signature share.
#[derive(Clone, Copy, Debug)]
pub struct SignatureShare {
    pub identifier: u16,
    pub share: Scalar,
}

impl SignatureShare {
    pub fn to_bytes(self) -> [u8; SIGNATURE_SHARE_LEN] {
        let mut out = [0u8; SIGNATURE_SHARE_LEN];
        out[0..2].copy_from_slice(&self.identifier.to_le_bytes());
        out[2..34].copy_from_slice(&self.share.to_bytes());
        out
    }

    pub fn from_bytes(raw: &[u8]) -> Result<Self, FrostError> {
        if raw.len() != SIGNATURE_SHARE_LEN {
            return Err(FrostError::MalformedSignatureShare);
        }
        let identifier = u16::from_le_bytes([raw[0], raw[1]]);
        if identifier == 0 {
            return Err(FrostError::InvalidIdentifier);
        }
        let share = decode_scalar(&raw[2..34]).ok_or(FrostError::MalformedSignatureShare)?;
        Ok(Self { identifier, share })
    }
}

fn validate_parameters(threshold: u16, max_participants: u16) -> Result<(), FrostError> {
    if max_participants == 0 || max_participants > MAX_PARTICIPANTS {
        return Err(FrostError::TooManyParticipants);
    }
    if threshold == 0 || threshold > max_participants {
        return Err(FrostError::InvalidThreshold);
    }
    Ok(())
}

/// The trusted-dealer key generation fixture of RFC 9591 Appendix C.
///
/// A production deployment runs a DKG and hands each operator only its own
/// [`KeyPackage`]. This dealer is for provisioning and host tests.
pub fn generate_with_dealer(
    threshold: u16,
    max_participants: u16,
    seed: &[u8; 32],
) -> Result<(Vec<KeyPackage>, PublicKeyPackage), FrostError> {
    validate_parameters(threshold, max_participants)?;
    for attempt in 0u32..64 {
        let mut coefficients = Vec::with_capacity(threshold as usize);
        for index in 0..threshold {
            coefficients.push(dealer_scalar(seed, index, attempt));
        }
        if coefficients[0] == Scalar::ZERO {
            continue;
        }
        let group_public = EdwardsPoint::mul_base(&coefficients[0]);
        let mut packages = Vec::with_capacity(max_participants as usize);
        let mut verifying_shares = BTreeMap::new();
        let mut valid = true;
        for identifier in 1..=max_participants {
            let x = scalar_from_u16(identifier);
            let share = evaluate_polynomial(&coefficients, &x);
            if share == Scalar::ZERO {
                valid = false;
                break;
            }
            let verifying_share = EdwardsPoint::mul_base(&share);
            verifying_shares.insert(identifier, verifying_share);
            packages.push(KeyPackage {
                identifier,
                signing_share: share,
                verifying_share,
                group_public,
            });
        }
        if !valid {
            continue;
        }
        let public =
            PublicKeyPackage::new(threshold, max_participants, group_public, verifying_shares)?;
        return Ok((packages, public));
    }
    Err(FrostError::InvalidThreshold)
}

fn dealer_scalar(seed: &[u8; 32], index: u16, attempt: u32) -> Scalar {
    let mut msg = Vec::with_capacity(46);
    msg.extend_from_slice(b"r9 frost dealer coefficient");
    msg.extend_from_slice(seed);
    msg.extend_from_slice(&index.to_le_bytes());
    msg.extend_from_slice(&attempt.to_le_bytes());
    hash_to_scalar(b"dealer", &msg)
}

fn evaluate_polynomial(coefficients: &[Scalar], x: &Scalar) -> Scalar {
    let mut value = Scalar::ZERO;
    for coefficient in coefficients.iter().rev() {
        value = value * x + coefficient;
    }
    value
}

/// Round one: generate a nonce pair and its public commitments.
///
/// `randomness` is 64 bytes from a CSPRNG. Retrying with the same bytes
/// and share leaks the share, so callers must use it once.
pub fn commit(
    key_package: &KeyPackage,
    randomness: &[u8; 64],
) -> Result<(Nonce, NonceCommitment), FrostError> {
    if key_package.identifier == 0 || key_package.signing_share == Scalar::ZERO {
        return Err(FrostError::InvalidIdentifier);
    }
    let mut hiding_input = [0u8; 32];
    hiding_input.copy_from_slice(&randomness[..32]);
    let mut binding_input = [0u8; 32];
    binding_input.copy_from_slice(&randomness[32..]);
    let hiding = nonce_generate(&key_package.signing_share, &hiding_input);
    let binding = nonce_generate(&key_package.signing_share, &binding_input);
    let commitment = NonceCommitment {
        identifier: key_package.identifier,
        hiding: EdwardsPoint::mul_base(&hiding),
        binding: EdwardsPoint::mul_base(&binding),
    };
    if commitment.hiding == EdwardsPoint::identity()
        || commitment.binding == EdwardsPoint::identity()
    {
        return Err(FrostError::RandomnessUnavailable);
    }
    Ok((Nonce { hiding, binding }, commitment))
}

fn nonce_generate(secret: &Scalar, randomness: &[u8; 32]) -> Scalar {
    let mut msg = Vec::with_capacity(64);
    msg.extend_from_slice(randomness);
    msg.extend_from_slice(&secret.to_bytes());
    hash_to_scalar(b"nonce", &msg)
}

/// Round two: compute this operator's signature share for a frozen package.
pub fn sign(
    package: &SigningPackage,
    nonce: &Nonce,
    key_package: &KeyPackage,
) -> Result<SignatureShare, FrostError> {
    let commitment = package
        .commitment(key_package.identifier)
        .ok_or(FrostError::ParticipantNotInCommitmentSet)?;
    let own = NonceCommitment {
        identifier: key_package.identifier,
        hiding: EdwardsPoint::mul_base(&nonce.hiding),
        binding: EdwardsPoint::mul_base(&nonce.binding),
    };
    if *commitment != own {
        return Err(FrostError::ParticipantNotInCommitmentSet);
    }
    if key_package.verifying_share != EdwardsPoint::mul_base(&key_package.signing_share) {
        return Err(FrostError::InvalidIdentifier);
    }

    let binding_factors = binding_factors(&key_package.group_public, package)?;
    let rho = binding_factors[&key_package.identifier];
    let group_commitment = group_commitment(package, &binding_factors);
    let lambda = derive_interpolating_value(package, key_package.identifier)?;
    let challenge = challenge(&group_commitment, &key_package.group_public, package.message());
    let share = nonce.hiding + rho * nonce.binding + lambda * key_package.signing_share * challenge;
    Ok(SignatureShare { identifier: key_package.identifier, share })
}

/// Verify one share against its verifying share before aggregation.
pub fn verify_signature_share(
    public: &PublicKeyPackage,
    package: &SigningPackage,
    share: &SignatureShare,
) -> bool {
    if share.identifier == 0 {
        return false;
    }
    let Some(verifying_share) = public.verifying_shares.get(&share.identifier) else {
        return false;
    };
    let Some(commitment) = package.commitment(share.identifier) else {
        return false;
    };
    let Ok(binding_factors) = binding_factors(&public.verifying_key, package) else {
        return false;
    };
    let Ok(rho) = binding_factors
        .get(&share.identifier)
        .copied()
        .ok_or(FrostError::ParticipantNotInCommitmentSet)
    else {
        return false;
    };
    let Ok(lambda) = derive_interpolating_value(package, share.identifier) else {
        return false;
    };
    let group_commitment = group_commitment(package, &binding_factors);
    let challenge = challenge(&group_commitment, &public.verifying_key, package.message());
    let commitment_share = commitment.hiding + commitment.binding * rho;
    EdwardsPoint::mul_base(&share.share)
        == commitment_share + *verifying_share * (challenge * lambda)
}

/// Aggregates a complete set of shares into a standard Ed25519 signature.
///
/// Every commitment in the package must have exactly one share and no
/// share may name a participant outside the frozen set. The aggregate is
/// re-verified under the group key before it is returned.
pub fn aggregate(
    public: &PublicKeyPackage,
    package: &SigningPackage,
    shares: &[SignatureShare],
) -> Result<[u8; 64], FrostError> {
    let committed: BTreeSet<u16> = package.participant_ids().collect();
    if shares.len() < public.threshold as usize {
        return Err(FrostError::QuorumNotReached);
    }
    let mut seen = BTreeSet::new();
    for share in shares {
        if !committed.contains(&share.identifier) {
            return Err(FrostError::ParticipantNotInCommitmentSet);
        }
        if !seen.insert(share.identifier) {
            return Err(FrostError::DuplicateSignatureShare);
        }
        if !verify_signature_share(public, package, share) {
            return Err(FrostError::ShareVerificationFailed { participant_id: share.identifier });
        }
    }
    if seen != committed {
        return Err(FrostError::QuorumNotReached);
    }

    let binding_factors = binding_factors(&public.verifying_key, package)?;
    let group_commitment = group_commitment(package, &binding_factors);
    if group_commitment == EdwardsPoint::identity() {
        return Err(FrostError::InvalidAggregateSignature);
    }
    let mut z = Scalar::ZERO;
    for share in shares {
        z += share.share;
    }
    let mut signature = [0u8; 64];
    signature[0..32].copy_from_slice(&group_commitment.compress().to_bytes());
    signature[32..64].copy_from_slice(&z.to_bytes());
    let ca_pub = public.ca_pub();
    if !DalekEd25519.verify_strict(&ca_pub, b"", package.message(), &signature) {
        return Err(FrostError::InvalidAggregateSignature);
    }
    Ok(signature)
}

fn binding_factors(
    group_public: &EdwardsPoint,
    package: &SigningPackage,
) -> Result<BTreeMap<u16, Scalar>, FrostError> {
    let mut group_commitment_bytes = Vec::with_capacity(package.commitments.len() * 96);
    for commitment in &package.commitments {
        group_commitment_bytes
            .extend_from_slice(&serialize_scalar(&scalar_from_u16(commitment.identifier)));
        group_commitment_bytes.extend_from_slice(&commitment.hiding.compress().to_bytes());
        group_commitment_bytes.extend_from_slice(&commitment.binding.compress().to_bytes());
    }
    let group_public_bytes = group_public.compress().to_bytes();
    let msg_hash = h4(package.message());
    let commitment_hash = h5(&group_commitment_bytes);
    let mut factors = BTreeMap::new();
    for commitment in &package.commitments {
        let mut rho_input = Vec::with_capacity(32 + 64 + 64 + 32);
        rho_input.extend_from_slice(&group_public_bytes);
        rho_input.extend_from_slice(&msg_hash);
        rho_input.extend_from_slice(&commitment_hash);
        rho_input.extend_from_slice(&serialize_scalar(&scalar_from_u16(commitment.identifier)));
        factors.insert(commitment.identifier, h1(&rho_input));
    }
    Ok(factors)
}

fn group_commitment(
    package: &SigningPackage,
    binding_factors: &BTreeMap<u16, Scalar>,
) -> EdwardsPoint {
    let mut group = EdwardsPoint::identity();
    for commitment in &package.commitments {
        let rho = binding_factors[&commitment.identifier];
        group += commitment.hiding + commitment.binding * rho;
    }
    group
}

fn challenge(
    group_commitment: &EdwardsPoint,
    group_public: &EdwardsPoint,
    message: &[u8],
) -> Scalar {
    let mut input = Vec::with_capacity(64 + 32 + message.len());
    input.extend_from_slice(&group_commitment.compress().to_bytes());
    input.extend_from_slice(&group_public.compress().to_bytes());
    input.extend_from_slice(message);
    h2(&input)
}

fn derive_interpolating_value(
    package: &SigningPackage,
    identifier: u16,
) -> Result<Scalar, FrostError> {
    let ids: Vec<u16> = package.participant_ids().collect();
    if !ids.contains(&identifier) {
        return Err(FrostError::ParticipantNotInCommitmentSet);
    }
    let xi = scalar_from_u16(identifier);
    let mut numerator = Scalar::ONE;
    let mut denominator = Scalar::ONE;
    for other in ids {
        if other == identifier {
            continue;
        }
        let xj = scalar_from_u16(other);
        numerator *= xj;
        denominator *= xj - xi;
    }
    let inverse = denominator.invert();
    if inverse == Scalar::ZERO {
        return Err(FrostError::DuplicateIdentifier);
    }
    Ok(numerator * inverse)
}

fn h1(message: &[u8]) -> Scalar {
    hash_to_scalar(b"rho", message)
}

fn h2(message: &[u8]) -> Scalar {
    let mut hasher = Sha512::new();
    hasher.update(message);
    digest_to_scalar(hasher.finalize())
}

fn h4(message: &[u8]) -> [u8; 64] {
    let mut hasher = Sha512::new();
    hasher.update(FROST_CONTEXT);
    hasher.update(b"msg");
    hasher.update(message);
    let digest = hasher.finalize();
    let mut out = [0u8; 64];
    out.copy_from_slice(&digest);
    out
}

fn h5(message: &[u8]) -> [u8; 64] {
    let mut hasher = Sha512::new();
    hasher.update(FROST_CONTEXT);
    hasher.update(b"com");
    hasher.update(message);
    let digest = hasher.finalize();
    let mut out = [0u8; 64];
    out.copy_from_slice(&digest);
    out
}

fn hash_to_scalar(separator: &[u8], message: &[u8]) -> Scalar {
    let mut hasher = Sha512::new();
    hasher.update(FROST_CONTEXT);
    hasher.update(separator);
    hasher.update(message);
    digest_to_scalar(hasher.finalize())
}

fn digest_to_scalar(digest: impl AsRef<[u8]>) -> Scalar {
    let bytes = digest.as_ref();
    let mut wide = [0u8; 64];
    wide.copy_from_slice(&bytes[..64]);
    Scalar::from_bytes_mod_order_wide(&wide)
}

fn scalar_from_u16(value: u16) -> Scalar {
    Scalar::from(value as u64)
}

fn serialize_scalar(scalar: &Scalar) -> [u8; 32] {
    scalar.to_bytes()
}

fn decode_scalar(raw: &[u8]) -> Option<Scalar> {
    if raw.len() != 32 {
        return None;
    }
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(raw);
    Option::from(Scalar::from_canonical_bytes(bytes))
}

fn decode_element(raw: &[u8]) -> Option<EdwardsPoint> {
    if raw.len() != 32 {
        return None;
    }
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(raw);
    let point = CompressedEdwardsY(bytes).decompress()?;
    if point == EdwardsPoint::identity() || !point.is_torsion_free() {
        return None;
    }
    Some(point)
}
