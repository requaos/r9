//! Monotonic `SignedCrlHeader` + Roaring bitmap publisher.

#![forbid(unsafe_code)]

use std::fmt;

use crypto::cert::{
    CRL_SIGN_DOMAIN, Ed25519Signer, Ed25519Verifier, RoaringSet, SIGNED_CRL_HDR_LEN,
    SIGNED_CRL_MAGIC, SIGNED_CRL_TBS_LEN, SIGNED_CRL_VERSION, SignedCrlHeader,
};

#[derive(Clone, Debug)]
pub struct CrlPublisher {
    pub issuer_kid: u16,
    pub domain_hash: [u8; 16],
    pub crl_seq: u64,
    pub min_valid_epoch: u16,
    pub serials: RoaringSet,
    pub uids: RoaringSet,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PublishedCrl {
    pub crl_seq: u64,
    pub bytes: Vec<u8>,
}

/// A CRL header and body staged for a signing ceremony.
#[derive(Clone, Debug)]
pub struct StagedCrl {
    pub crl_seq: u64,
    /// The exact 80-byte `SignedCrlHeader` TBS to sign.
    pub tbs: [u8; SIGNED_CRL_TBS_LEN],
    /// `serials_roar || uids_roar`.
    pub body: Vec<u8>,
    pub serials: RoaringSet,
    pub uids: RoaringSet,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedCrl {
    pub crl_seq: u64,
    pub min_valid_epoch: u16,
    pub domain_hash: [u8; 16],
    pub serials: RoaringSet,
    pub uids: RoaringSet,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CrlError {
    Malformed,
    StaleSequence,
    SignatureInvalid,
    BodyDigestMismatch,
}

impl fmt::Display for CrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed => write!(f, "roads CRL is malformed"),
            Self::StaleSequence => write!(f, "roads CRL sequence is stale"),
            Self::SignatureInvalid => write!(f, "roads CRL signature is invalid"),
            Self::BodyDigestMismatch => write!(f, "roads CRL body digest does not match"),
        }
    }
}

impl std::error::Error for CrlError {}

impl CrlPublisher {
    pub fn new(issuer_kid: u16, domain_hash: [u8; 16]) -> Self {
        Self {
            issuer_kid,
            domain_hash,
            crl_seq: 0,
            min_valid_epoch: 1,
            serials: RoaringSet::new(),
            uids: RoaringSet::new(),
        }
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
            crl_seq,
            min_valid_epoch,
            serials: RoaringSet::new(),
            uids: RoaringSet::new(),
        }
    }

    pub fn revoke_serial(&mut self, serial: u32) -> bool {
        let mut values = self.serials.values().to_vec();
        values.push(serial);
        let before = self.serials.len();
        self.serials = RoaringSet::from_values(values);
        self.serials.len() != before
    }

    pub fn revoke_uid(&mut self, uid: u32) -> bool {
        let mut values = self.uids.values().to_vec();
        values.push(uid);
        let before = self.uids.len();
        self.uids = RoaringSet::from_values(values);
        self.uids.len() != before
    }

    /// Revokes a master UID and every pairwise serial in one atomic batch.
    pub fn revoke_uid_with_serials(
        &mut self,
        master_uid: u32,
        pairwise_serials: impl IntoIterator<Item = u32>,
    ) -> usize {
        let mut changed = usize::from(self.revoke_uid(master_uid));
        for serial in pairwise_serials {
            changed += usize::from(self.revoke_serial(serial));
        }
        changed
    }

    pub fn is_serial_revoked(&self, serial: u32) -> bool {
        self.serials.contains(serial)
    }

    pub fn serial_count(&self) -> usize {
        self.serials.len()
    }

    pub fn uid_count(&self) -> usize {
        self.uids.len()
    }

    /// Signs the current state at `crl_seq + 1`, advancing the monotonic counter.
    pub fn publish<S: Ed25519Signer>(
        &mut self,
        signer: &S,
        authority_seed: &[u8; 32],
    ) -> PublishedCrl {
        let staged = self.stage_next();
        let signature = signer.sign(authority_seed, CRL_SIGN_DOMAIN, &staged.tbs);
        self.commit_staged(staged, &signature)
    }

    /// Signs the current state without advancing the counter.
    pub fn encode_at_current_seq<S: Ed25519Signer>(
        &self,
        signer: &S,
        authority_seed: &[u8; 32],
    ) -> Vec<u8> {
        let staged = self.stage_at(self.crl_seq.max(1));
        let signature = signer.sign(authority_seed, CRL_SIGN_DOMAIN, &staged.tbs);
        self.encode_staged(&staged, &signature)
    }

    /// Stages the current sets at `crl_seq + 1` for single or FROST signing.
    pub fn stage_next(&self) -> StagedCrl {
        self.stage_at(self.crl_seq.saturating_add(1).max(1))
    }

    fn stage_at(&self, crl_seq: u64) -> StagedCrl {
        let serials = self.serials.to_bytes();
        let uids = self.uids.to_bytes();
        let mut body = Vec::with_capacity(serials.len() + uids.len());
        body.extend_from_slice(&serials);
        body.extend_from_slice(&uids);
        let mut body_hasher = crypto::mac::Blake3::new();
        body_hasher.update(&serials);
        body_hasher.update(&uids);
        let header = SignedCrlHeader {
            magic: SIGNED_CRL_MAGIC,
            version: SIGNED_CRL_VERSION,
            flags: 0,
            issuer_key_id_le: self.issuer_kid.to_le_bytes(),
            crl_seq_le: crl_seq.to_le_bytes(),
            min_valid_epoch_le: self.min_valid_epoch.to_le_bytes(),
            current_epoch_le: [0; 2],
            reserved: [0; 4],
            domain_hash: self.domain_hash,
            serials_roar_len_le: (serials.len() as u32).to_le_bytes(),
            uids_roar_len_le: (uids.len() as u32).to_le_bytes(),
            body_blake3: body_hasher.finalize(),
            signature: [0; 64],
        };
        StagedCrl {
            crl_seq,
            tbs: header.tbs_bytes(),
            body,
            serials: self.serials.clone(),
            uids: self.uids.clone(),
        }
    }

    /// The `[144-byte header][serials][uids]` image for a staged TBS.
    pub fn encode_staged(&self, staged: &StagedCrl, signature: &[u8; 64]) -> Vec<u8> {
        let mut out = Vec::with_capacity(SIGNED_CRL_HDR_LEN + staged.body.len());
        out.extend_from_slice(&staged.tbs);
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

    pub fn verify<V: Ed25519Verifier>(
        verifier: &V,
        raw: &[u8],
        expected_domain_hash: &[u8; 16],
        min_accepted_seq: u64,
        authority_pub: &[u8; 32],
    ) -> Result<VerifiedCrl, CrlError> {
        let (header, serials_raw, uids_raw) = SignedCrlHeader::decode_and_verify(
            verifier,
            raw,
            expected_domain_hash,
            min_accepted_seq,
            |_| Some(*authority_pub),
        )
        .map_err(|error| match error {
            crypto::cert::CertError::CrlStaleSequence { .. } => CrlError::StaleSequence,
            crypto::cert::CertError::SignatureInvalid => CrlError::SignatureInvalid,
            crypto::cert::CertError::CrlBodyDigestMismatch => CrlError::BodyDigestMismatch,
            _ => CrlError::Malformed,
        })?;
        let serials = RoaringSet::from_bytes(serials_raw).map_err(|_| CrlError::Malformed)?;
        let uids = RoaringSet::from_bytes(uids_raw).map_err(|_| CrlError::Malformed)?;
        Ok(VerifiedCrl {
            crl_seq: header.crl_seq(),
            min_valid_epoch: header.min_valid_epoch(),
            domain_hash: header.domain_hash,
            serials,
            uids,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crypto::cert::DalekEd25519;

    #[test]
    fn publishes_monotonic_signed_crls() {
        let seed = [0x42u8; 32];
        let ca_pub = crypto::cert::DalekEd25519.pubkey_from_seed(&seed);
        let domain_hash = crypto::cert::hash_auth_domain("litho-jv.roads");
        let mut publisher = CrlPublisher::new(1, domain_hash);
        publisher.revoke_serial(77);
        publisher.revoke_uid_with_serials(500, [78, 79]);
        let first = publisher.publish(&DalekEd25519, &seed);
        assert_eq!(first.crl_seq, 1);
        let verified =
            CrlPublisher::verify(&DalekEd25519, &first.bytes, &domain_hash, 1, &ca_pub).unwrap();
        assert!(verified.serials.contains(77));
        assert!(verified.serials.contains(78));
        assert!(verified.uids.contains(500));

        let second = publisher.publish(&DalekEd25519, &seed);
        assert_eq!(second.crl_seq, 2);
        assert_eq!(
            CrlPublisher::verify(&DalekEd25519, &first.bytes, &domain_hash, 2, &ca_pub),
            Err(CrlError::StaleSequence)
        );

        let mut tampered = second.bytes.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert_eq!(
            CrlPublisher::verify(&DalekEd25519, &tampered, &domain_hash, 1, &ca_pub),
            Err(CrlError::BodyDigestMismatch)
        );
    }
}
