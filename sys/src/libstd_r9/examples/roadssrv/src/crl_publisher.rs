//! Monotonic canonical `R9CRL\0\0\0` publisher.

#![forbid(unsafe_code)]

use std::fmt;

use crypto::identity::{
    CertificateRef, CrlError as CanonicalCrlError, CrlFields, CrlState, Domain, FreshCrl,
    IssuerId, KeyId, Revocations, RootPin, Serial, Uid, VerifiedCrl as CanonicalVerifiedCrl,
};
use crypto::mac::blake3_hash;
use ds::idset64::{IdSet64, Limits};
use r9_roads::wire::CRL_SIGN_LABEL;

const CRL_MAGIC: &[u8; 8] = b"R9CRL\0\0\0";
const CRL_HEADER_LEN: usize = 176;
const CRL_TBS_LEN: usize = 112;
const CRL_LIMITS: Limits = Limits {
    bytes: 16 * 1024 * 1024,
    buckets: 262_144,
    containers: 524_288,
    members: 1 << 32,
    charge: 96 * 1024 * 1024,
};

#[derive(Clone)]
pub struct CrlPublisher {
    pub issuer_kid: u16,
    pub domain_hash: [u8; 16],
    pub issuer_id: IssuerId,
    pub crl_seq: u64,
    pub min_valid_epoch: u16,
    pub current_epoch: u16,
    pub serials: IdSet64,
    pub uids: IdSet64,
}

impl fmt::Debug for CrlPublisher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CrlPublisher")
            .field("issuer_kid", &self.issuer_kid)
            .field("domain_hash", &self.domain_hash)
            .field("issuer_id", &self.issuer_id)
            .field("crl_seq", &self.crl_seq)
            .field("min_valid_epoch", &self.min_valid_epoch)
            .field("current_epoch", &self.current_epoch)
            .field("serials_len", &self.serials.len())
            .field("uids_len", &self.uids.len())
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishedCrl {
    pub crl_seq: u64,
    pub bytes: Vec<u8>,
}

/// A canonical CRL header and body staged for a signing ceremony.
#[derive(Clone)]
pub struct StagedCrl {
    pub crl_seq: u64,
    /// The exact 112-byte canonical `R9CRL\0\0\0` signed prefix.
    pub tbs: [u8; CRL_TBS_LEN],
    pub header: [u8; CRL_HEADER_LEN],
    pub body: Vec<u8>,
    pub serials: IdSet64,
    pub uids: IdSet64,
}

impl fmt::Debug for StagedCrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StagedCrl")
            .field("crl_seq", &self.crl_seq)
            .field("body_len", &self.body.len())
            .field("serials_len", &self.serials.len())
            .field("uids_len", &self.uids.len())
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CrlError {
    Malformed,
    StaleSequence,
    SignatureInvalid,
    BodyDigestMismatch,
    Stale,
}

impl fmt::Display for CrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed => write!(f, "roads CRL is malformed"),
            Self::StaleSequence => write!(f, "roads CRL sequence is stale"),
            Self::SignatureInvalid => write!(f, "roads CRL signature is invalid"),
            Self::BodyDigestMismatch => write!(f, "roads CRL body digest does not match"),
            Self::Stale => write!(f, "roads CRL is stale"),
        }
    }
}

impl std::error::Error for CrlError {}

pub struct VerifiedCrl {
    pub crl_seq: u64,
    pub min_valid_epoch: u16,
    pub current_epoch: u16,
    pub domain_hash: [u8; 16],
    pub issuer_id: IssuerId,
    pub issuer_kid: u16,
    state: CrlState,
    published_unix: u64,
}

impl fmt::Debug for VerifiedCrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VerifiedCrl")
            .field("crl_seq", &self.crl_seq)
            .field("min_valid_epoch", &self.min_valid_epoch)
            .field("current_epoch", &self.current_epoch)
            .field("domain_hash", &self.domain_hash)
            .field("issuer_id", &self.issuer_id)
            .field("issuer_kid", &self.issuer_kid)
            .finish()
    }
}

impl VerifiedCrl {
    pub fn fresh(&self, now_unix: u64) -> Result<FreshCrl<'_>, CrlError> {
        self.state.fresh(now_unix).map_err(|error| match error {
            CanonicalCrlError::Freshness(_) => CrlError::Stale,
            _ => CrlError::Malformed,
        })
    }

    pub fn contains_serial(&self, serial: u64) -> bool {
        let Ok(serial) = Serial::new(serial) else { return false };
        let reference = CertificateRef {
            domain: Domain(self.domain_hash),
            issuer_id: self.issuer_id,
            serial,
        };
        self.fresh(self.published_unix)
            .is_ok_and(|fresh| fresh.is_certificate_revoked(reference))
    }

    pub fn contains_uid(&self, uid: Uid) -> bool {
        self.fresh(self.published_unix)
            .is_ok_and(|fresh| fresh.is_user_revoked(Domain(self.domain_hash), uid))
    }

    pub fn check_certificate(&self, reference: CertificateRef, now_unix: u64) -> Result<(), CrlError> {
        let fresh = self.fresh(now_unix)?;
        if fresh.is_certificate_revoked(reference) {
            Err(CrlError::StaleSequence)
        } else {
            Ok(())
        }
    }
}

impl CrlPublisher {
    pub fn new(issuer_kid: u16, domain_hash: [u8; 16]) -> Self {
        Self::with_state(issuer_kid, domain_hash, 0, 1)
    }

    pub fn with_state(
        issuer_kid: u16,
        domain_hash: [u8; 16],
        crl_seq: u64,
        min_valid_epoch: u16,
    ) -> Self {
        Self {
            issuer_kid,
            domain_hash,
            issuer_id: r9_roads::issuer_id_for_domain_hash(&domain_hash)
                .expect("non-zero roads domain hash"),
            crl_seq,
            min_valid_epoch,
            current_epoch: min_valid_epoch.max(1),
            serials: IdSet64::new(),
            uids: IdSet64::new(),
        }
    }

    pub fn revoke_serial(&mut self, serial: u64) -> bool {
        serial != 0 && self.serials.insert(serial)
    }

    pub fn revoke_uid(&mut self, uid: Uid) -> bool {
        self.uids.insert(uid.get())
    }

    /// Revokes a master UID and every pairwise serial in one atomic batch.
    pub fn revoke_uid_with_serials(
        &mut self,
        master_uid: Uid,
        pairwise_serials: impl IntoIterator<Item = u64>,
    ) -> usize {
        let mut changed = usize::from(self.revoke_uid(master_uid));
        for serial in pairwise_serials {
            changed += usize::from(self.revoke_serial(serial));
        }
        changed
    }

    pub fn is_serial_revoked(&self, serial: u64) -> bool {
        self.serials.contains(serial)
    }

    pub fn serial_count(&self) -> usize {
        self.serials.len().min(usize::MAX as u128) as usize
    }

    pub fn uid_count(&self) -> usize {
        self.uids.len().min(usize::MAX as u128) as usize
    }

    pub fn root_pin(&self, authority_pub: [u8; 32]) -> RootPin {
        RootPin {
            domain: Domain(self.domain_hash),
            key: crypto::identity::AuthorityKey {
                issuer_id: self.issuer_id,
                kid: KeyId::new(self.issuer_kid).expect("non-zero issuer kid"),
                ed25519_pub: authority_pub,
            },
        }
    }

    /// Signs the current state at `crl_seq + 1`, advancing the monotonic counter.
    pub fn publish<S: crypto::key::Ed25519Signer>(
        &mut self,
        signer: &S,
        authority_seed: &[u8; 32],
    ) -> PublishedCrl {
        let staged = self.stage_next();
        let signature = signer.sign(authority_seed, CRL_SIGN_LABEL, &staged.tbs);
        self.commit_staged(staged, &signature)
    }

    /// Signs the current state without advancing the counter.
    pub fn encode_at_current_seq<S: crypto::key::Ed25519Signer>(
        &self,
        signer: &S,
        authority_seed: &[u8; 32],
    ) -> Vec<u8> {
        let staged = self.stage_at(self.crl_seq.max(1));
        let signature = signer.sign(authority_seed, CRL_SIGN_LABEL, &staged.tbs);
        self.encode_staged(&staged, &signature)
    }

    /// Stages the current sets at `crl_seq + 1` for single or FROST signing.
    pub fn stage_next(&self) -> StagedCrl {
        self.stage_at(self.crl_seq.saturating_add(1).max(1))
    }

    fn encode_frame(set: &IdSet64) -> Result<Vec<u8>, CrlError> {
        let len = set.encoded_len().map_err(|_| CrlError::Malformed)?;
        if len > CRL_LIMITS.bytes || set.len() > u128::from(CRL_LIMITS.members) {
            return Err(CrlError::Malformed);
        }
        let mut frame = vec![0u8; len];
        set.encode_into(&mut frame).map_err(|_| CrlError::Malformed)?;
        let mut remaining = CRL_LIMITS;
        let decoded = IdSet64::decode_charged(&frame, &mut remaining)
            .map_err(|_| CrlError::Malformed)?;
        if decoded.contains(0) {
            return Err(CrlError::Malformed);
        }
        Ok(frame)
    }

    fn stage_at(&self, crl_seq: u64) -> StagedCrl {
        let build = || -> Result<StagedCrl, CrlError> {
            if self.issuer_kid == 0 || self.domain_hash == [0u8; 16] {
                return Err(CrlError::Malformed);
            }
            let mut remaining = CRL_LIMITS;
            let uid_frame = Self::encode_frame(&self.uids)?;
            remaining.bytes -= uid_frame.len();
            let mut body = Vec::new();
            body.extend_from_slice(&uid_frame);
            let mut issuer_count = 0u32;
            if !self.serials.is_empty() {
                if self.serials.contains(0) {
                    return Err(CrlError::Malformed);
                }
                let serial_frame = Self::encode_frame(&self.serials)?;
                remaining.bytes = remaining
                    .bytes
                    .checked_sub(16 + serial_frame.len())
                    .ok_or(CrlError::Malformed)?;
                body.extend_from_slice(self.issuer_id.as_bytes());
                body.extend_from_slice(&serial_frame);
                issuer_count = 1;
            }
            let total = CRL_HEADER_LEN
                .checked_add(body.len())
                .ok_or(CrlError::Malformed)?;
            let mut header = [0u8; CRL_HEADER_LEN];
            header[0..8].copy_from_slice(CRL_MAGIC);
            header[8..12].copy_from_slice(
                &u32::try_from(total).map_err(|_| CrlError::Malformed)?.to_le_bytes(),
            );
            header[12..14].copy_from_slice(&self.issuer_kid.to_le_bytes());
            header[16..32].copy_from_slice(&self.domain_hash);
            header[32..48].copy_from_slice(self.issuer_id.as_bytes());
            header[48..56].copy_from_slice(&crl_seq.to_le_bytes());
            header[56..58].copy_from_slice(&self.min_valid_epoch.to_le_bytes());
            header[58..60].copy_from_slice(&self.current_epoch.to_le_bytes());
            header[60..64].copy_from_slice(&issuer_count.to_le_bytes());
            header[64..68].copy_from_slice(
                &u32::try_from(uid_frame.len()).map_err(|_| CrlError::Malformed)?.to_le_bytes(),
            );
            header[80..112].copy_from_slice(&blake3_hash(&body));
            let mut tbs = [0u8; CRL_TBS_LEN];
            tbs.copy_from_slice(&header[..CRL_TBS_LEN]);
            Ok(StagedCrl {
                crl_seq,
                tbs,
                header,
                body,
                serials: self.serials.clone(),
                uids: self.uids.clone(),
            })
        };
        build().expect("roadssrv CRL state is canonical")
    }

    /// The canonical `[176-byte header][body]` image for a staged TBS.
    pub fn encode_staged(&self, staged: &StagedCrl, signature: &[u8; 64]) -> Vec<u8> {
        let mut out = Vec::with_capacity(CRL_HEADER_LEN + staged.body.len());
        out.extend_from_slice(&staged.header[..CRL_TBS_LEN]);
        out.extend_from_slice(signature);
        out.extend_from_slice(&staged.body);
        out
    }

    /// Commits a signed staged CRL and adopts its revocation sets.
    pub fn commit_staged(&mut self, staged: StagedCrl, signature: &[u8; 64]) -> PublishedCrl {
        let bytes = self.encode_staged(&staged, signature);
        self.serials = staged.serials;
        self.uids = staged.uids;
        self.crl_seq = staged.crl_seq;
        PublishedCrl { crl_seq: staged.crl_seq, bytes }
    }

    pub fn verify(
        raw: &[u8],
        root: &RootPin,
        min_accepted_seq: u64,
        published_unix: u64,
    ) -> Result<VerifiedCrl, CrlError> {
        let verified = CanonicalVerifiedCrl::verify(raw, root, published_unix).map_err(
            |error| match error {
                CanonicalCrlError::Signature => CrlError::SignatureInvalid,
                CanonicalCrlError::BodyDigest => CrlError::BodyDigestMismatch,
                CanonicalCrlError::SequenceRollback | CanonicalCrlError::SequenceConflict => {
                    CrlError::StaleSequence
                }
                CanonicalCrlError::Freshness(_) => CrlError::Stale,
                _ => CrlError::Malformed,
            },
        )?;
        let fields = verified.fields();
        if fields.seq < min_accepted_seq {
            return Err(CrlError::StaleSequence);
        }
        let key = root.key;
        Ok(VerifiedCrl {
            crl_seq: fields.seq,
            min_valid_epoch: fields.min_valid_epoch,
            current_epoch: fields.current_epoch,
            domain_hash: root.domain.0,
            issuer_id: key.issuer_id,
            issuer_kid: key.kid.get(),
            state: CrlState::restore(verified),
            published_unix,
        })
    }
}

// Keep the canonical field helper type used in tests/consumers available.
pub fn assert_canonical_crl_fields(_: CrlFields) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::identity::{AuthorityKey, Domain, KeyId, Uid};
    use crypto::key::{DalekEd25519, Ed25519Signer};

    fn setup() -> (RootPin, [u8; 32], [u8; 16]) {
        let seed = [0x42u8; 32];
        let domain_hash = crypto::mac::hash_auth_domain("litho-jv.roads");
        let issuer_id = r9_roads::issuer_id_for_domain_hash(&domain_hash).unwrap();
        let root = RootPin {
            domain: Domain(domain_hash),
            key: AuthorityKey {
                issuer_id,
                kid: KeyId::new(1).unwrap(),
                ed25519_pub: DalekEd25519.pubkey_from_seed(&seed),
            },
        };
        (root, seed, domain_hash)
    }

    #[test]
    fn publishes_monotonic_signed_crls() {
        let (root, seed, domain_hash) = setup();
        let mut publisher = CrlPublisher::new(1, domain_hash);
        publisher.revoke_serial(77);
        publisher.revoke_uid_with_serials(Uid::new(500).unwrap(), [78, 79]);
        let first = publisher.publish(&DalekEd25519, &seed);
        assert_eq!(first.crl_seq, 1);
        let verified = CrlPublisher::verify(&first.bytes, &root, 1, 100).unwrap();
        assert!(verified.contains_serial(77));
        assert!(verified.contains_serial(78));
        assert!(verified.contains_uid(Uid::new(500).unwrap()));

        let second = publisher.publish(&DalekEd25519, &seed);
        assert_eq!(second.crl_seq, 2);
        assert_eq!(
            CrlPublisher::verify(&first.bytes, &root, 2, 100).err(),
            Some(CrlError::StaleSequence)
        );

        let mut tampered = second.bytes.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert_eq!(
            CrlPublisher::verify(&tampered, &root, 1, 100).err(),
            Some(CrlError::BodyDigestMismatch)
        );
    }

    #[test]
    fn staged_header_matches_canonical_fields_signing() {
        let (root, seed, domain_hash) = setup();
        let mut publisher = CrlPublisher::new(1, domain_hash);
        publisher.revoke_serial(77);
        let staged = publisher.stage_next();
        let signature = DalekEd25519.sign(&seed, CRL_SIGN_LABEL, &staged.tbs);
        let raw = publisher.encode_staged(&staged, &signature);
        let verified = CrlPublisher::verify(&raw, &root, 1, 0).unwrap();
        assert!(verified.contains_serial(77));
        let _ = AuthorityKey {
            issuer_id: root.key.issuer_id,
            kid: root.key.kid,
            ed25519_pub: root.key.ed25519_pub,
        };
    }
}
