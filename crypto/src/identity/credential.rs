use super::wire::{
    CERT_LABEL, CERT_LEN, CERT_MAGIC, CERT_TBS_LEN, CREDENTIAL_HEADER_LEN as HEADER_LEN,
    CREDENTIAL_MAGIC as MAGIC, GROUP_LIMITS, GROUP_LABEL, MAX_CREDENTIAL_LEN, MAX_DIRECT_LEN,
};
use super::{
    CertificateRef, Domain, Gid, IdError, IssuerId, KeyId, NodeId, Principal, Serial, Uid,
};
use crate::key::{DalekEd25519, Ed25519Signer, Ed25519Verifier};
use crate::mac::{Blake3, authority_binding_id, node_id_from_pubkey};
use alloc::vec::Vec;
use ds::idset64::{self, IdSet64};

const TBS_LEN: usize = CERT_TBS_LEN;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CredentialError {
    Unsupported,
    Length,
    Limit,
    Allocation,
    InvalidField,
    Identifier(IdError),
    Groups(idset64::Error),
    GroupDigest,
    KeyBinding,
    IssuerMismatch,
    DomainMismatch,
    Signature,
    OutsideValidity,
    BelowEpochFloor,
    GroupEscalation,
    RevokedCertificate(CertificateRef),
    RevokedUser(Domain, Uid),
}

use CredentialError as Error;

impl From<IdError> for Error {
    fn from(err: IdError) -> Self {
        Self::Identifier(err)
    }
}

impl From<idset64::Error> for Error {
    fn from(err: idset64::Error) -> Self {
        Self::Groups(err)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AuthorityKey {
    pub issuer_id: IssuerId,
    pub kid: KeyId,
    pub ed25519_pub: [u8; 32],
}

/// Selected from trusted local state, never from a presented credential.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RootPin {
    pub domain: Domain,
    pub key: AuthorityKey,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Subject {
    Node,
    User(Uid),
    Authority(AuthorityKey),
}

fn valid_beacon_key(key: &[u8; 32]) -> bool {
    if *key == [0; 32] {
        return false;
    }
    let Ok(verifying) = ed25519_dalek::VerifyingKey::from_bytes(key) else {
        return false;
    };
    if verifying.is_weak() {
        return false;
    }
    curve25519_dalek::edwards::CompressedEdwardsY(*key)
        .decompress()
        .is_some_and(|point| point.compress().to_bytes() == *key)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CertificateFields {
    pub reference: CertificateRef,
    pub issuer_kid: KeyId,
    pub valid_from: u16,
    pub expires: u16,
    pub static_x25519_pub: [u8; 32],
    pub beacon_signing_pub: [u8; 32],
    pub subject: Subject,
}

impl CertificateFields {
    pub fn node_id(&self) -> NodeId {
        NodeId(match self.subject {
            Subject::Authority(key) => {
                authority_binding_id(&self.static_x25519_pub, &key.ed25519_pub)
            }
            _ => node_id_from_pubkey(&self.static_x25519_pub),
        })
    }

    /// The issuer-signed Ed25519 beacon signing key, absent for authorities.
    pub fn beacon_signing_pub(&self) -> Option<&[u8; 32]> {
        match self.subject {
            Subject::Authority(_) => None,
            Subject::Node | Subject::User(_) => Some(&self.beacon_signing_pub),
        }
    }

    fn validate(&self) -> Result<(), Error> {
        if self.valid_from > self.expires || self.static_x25519_pub == [0; 32] {
            return Err(Error::InvalidField);
        }
        match self.subject {
            Subject::Authority(key) => {
                if key.issuer_id == self.reference.issuer_id
                    || key.ed25519_pub == [0; 32]
                    || self.beacon_signing_pub != [0; 32]
                {
                    return Err(Error::InvalidField);
                }
            }
            Subject::Node | Subject::User(_) => {
                if !valid_beacon_key(&self.beacon_signing_pub) {
                    return Err(Error::InvalidField);
                }
            }
        }
        Ok(())
    }

    fn tbs(&self, digest: &[u8; 32]) -> [u8; TBS_LEN] {
        let mut out = [0; TBS_LEN];
        out[..4].copy_from_slice(CERT_MAGIC);
        out[4] = 0;
        out[5] = match self.subject {
            Subject::Node => {
                out[144..176].copy_from_slice(&self.beacon_signing_pub);
                1
            }
            Subject::User(uid) => {
                out[56..64].copy_from_slice(&uid.get().to_le_bytes());
                out[144..176].copy_from_slice(&self.beacon_signing_pub);
                3
            }
            Subject::Authority(key) => {
                out[8..10].copy_from_slice(&key.kid.get().to_le_bytes());
                out[144..160].copy_from_slice(key.issuer_id.as_bytes());
                out[160..192].copy_from_slice(&key.ed25519_pub);
                4
            }
        };
        out[6..8].copy_from_slice(&self.issuer_kid.get().to_le_bytes());
        out[10..12].copy_from_slice(&self.valid_from.to_le_bytes());
        out[12..14].copy_from_slice(&self.expires.to_le_bytes());
        out[16..32].copy_from_slice(&self.reference.domain.0);
        out[32..48].copy_from_slice(self.reference.issuer_id.as_bytes());
        out[48..56].copy_from_slice(&self.reference.serial.get().to_le_bytes());
        out[64..80].copy_from_slice(&self.node_id().0);
        out[80..112].copy_from_slice(&self.static_x25519_pub);
        out[112..144].copy_from_slice(digest);
        out
    }
}

/// An R9MC record alone is insufficient to establish identity or membership.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Certificate {
    pub fields: CertificateFields,
    pub group_digest: [u8; 32],
    pub signature: [u8; 64],
}

impl Certificate {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let b: &[u8; CERT_LEN] = bytes.try_into().map_err(|_| Error::Length)?;
        if &b[..4] != CERT_MAGIC || b[4] != 0 {
            return Err(Error::Unsupported);
        }
        let uid = u64::from_le_bytes(b[56..64].try_into().unwrap());
        let subject_kid = u16::from_le_bytes([b[8], b[9]]);
        if b[14..16] != [0; 2] {
            return Err(Error::InvalidField);
        }
        let subject = match b[5] {
            1 if uid == 0 && subject_kid == 0 && b[176..192] == [0; 16] => Subject::Node,
            3 if subject_kid == 0 && b[176..192] == [0; 16] => Subject::User(Uid::new(uid)?),
            4 if uid == 0 => Subject::Authority(AuthorityKey {
                issuer_id: IssuerId::new(b[144..160].try_into().unwrap())?,
                kid: KeyId::new(subject_kid)?,
                ed25519_pub: b[160..192].try_into().unwrap(),
            }),
            _ => return Err(Error::InvalidField),
        };
        let fields = CertificateFields {
            reference: CertificateRef {
                domain: Domain(b[16..32].try_into().unwrap()),
                issuer_id: IssuerId::new(b[32..48].try_into().unwrap())?,
                serial: Serial::new(u64::from_le_bytes(b[48..56].try_into().unwrap()))?,
            },
            issuer_kid: KeyId::new(u16::from_le_bytes([b[6], b[7]]))?,
            valid_from: u16::from_le_bytes([b[10], b[11]]),
            expires: u16::from_le_bytes([b[12], b[13]]),
            static_x25519_pub: b[80..112].try_into().unwrap(),
            beacon_signing_pub: if b[5] == 4 { [0; 32] } else { b[144..176].try_into().unwrap() },
            subject,
        };
        fields.validate()?;
        if b[64..80] != fields.node_id().0 {
            return Err(Error::KeyBinding);
        }
        Ok(Self {
            fields,
            group_digest: b[112..144].try_into().unwrap(),
            signature: b[TBS_LEN..].try_into().unwrap(),
        })
    }

    pub fn to_bytes(&self) -> [u8; CERT_LEN] {
        let mut out = [0; CERT_LEN];
        out[..TBS_LEN].copy_from_slice(&self.fields.tbs(&self.group_digest));
        out[TBS_LEN..].copy_from_slice(&self.signature);
        out
    }

    /// The issuer-signed Ed25519 beacon signing key, absent for authorities.
    pub fn beacon_signing_pub(&self) -> Option<&[u8; 32]> {
        self.fields.beacon_signing_pub()
    }

    fn verify(&self, key: &AuthorityKey, epoch: u16, crl: &impl Revocations) -> Result<(), Error> {
        let fields = &self.fields;
        if fields.reference.issuer_id != key.issuer_id || fields.issuer_kid != key.kid {
            return Err(Error::IssuerMismatch);
        }
        let tbs = fields.tbs(&self.group_digest);
        if !DalekEd25519.verify_strict(&key.ed25519_pub, CERT_LABEL, &tbs, &self.signature) {
            return Err(Error::Signature);
        }
        if !(fields.valid_from..=fields.expires).contains(&epoch) {
            return Err(Error::OutsideValidity);
        }
        if fields.valid_from < crl.min_valid_epoch() {
            return Err(Error::BelowEpochFloor);
        }
        if crl.is_certificate_revoked(fields.reference) {
            return Err(Error::RevokedCertificate(fields.reference));
        }
        if let Subject::User(uid) = fields.subject
            && crl.is_user_revoked(fields.reference.domain, uid)
        {
            return Err(Error::RevokedUser(fields.reference.domain, uid));
        }
        Ok(())
    }
}

pub(super) fn digest_frame(domain: Domain, frame: &[u8]) -> [u8; 32] {
    let mut hash = Blake3::new();
    hash.update(GROUP_LABEL);
    hash.update(&domain.0);
    hash.update(frame);
    hash.finalize()
}

fn buffer(size: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(size).map_err(|_| Error::Allocation)?;
    bytes.resize(size, 0);
    Ok(bytes)
}

/// One signed record and its immutable, digest-matched set. Still untrusted.
pub struct BundledCertificate {
    cert: Certificate,
    groups: IdSet64,
}

impl BundledCertificate {
    /// Sign a new record with this issuer's seed and an already reserved serial.
    pub fn sign(
        fields: CertificateFields,
        groups: &IdSet64,
        seed: &[u8; 32],
    ) -> Result<Self, Error> {
        fields.validate()?;
        let len = groups.encoded_len()?;
        if len > GROUP_LIMITS.bytes || groups.len() > u128::from(GROUP_LIMITS.members) {
            return Err(Error::Limit);
        }
        let mut frame = buffer(len)?;
        groups.encode_into(&mut frame)?;
        // Apply the same bucket, container and charge limits as receivers before signing.
        let groups = IdSet64::decode_exact(&frame, GROUP_LIMITS)?;
        let group_digest = digest_frame(fields.reference.domain, &frame);
        let signature = DalekEd25519.sign(seed, CERT_LABEL, &fields.tbs(&group_digest));
        Ok(Self { cert: Certificate { fields, group_digest, signature }, groups })
    }

    /// Read one R9MC + R9IDSET\0 pair, e.g. the parent supplied to a delegated issuer.
    /// Only a complete credential can be verified against the root pin.
    pub fn from_bytes(mut bytes: &[u8]) -> Result<Self, Error> {
        let pair = Self::read(&mut bytes)?;
        if !bytes.is_empty() {
            return Err(Error::Length);
        }
        Ok(pair)
    }

    fn read(input: &mut &[u8]) -> Result<Self, Error> {
        let (bytes, rest) = input.split_at_checked(CERT_LEN).ok_or(Error::Length)?;
        let cert = Certificate::from_bytes(bytes)?;
        let len = u64::from_le_bytes(rest.get(8..16).ok_or(Error::Length)?.try_into().unwrap());
        let len = usize::try_from(len).map_err(|_| Error::Limit)?;
        if len > GROUP_LIMITS.bytes {
            return Err(Error::Limit);
        }
        let (frame, rest) = rest.split_at_checked(len).ok_or(Error::Length)?;
        if digest_frame(cert.fields.reference.domain, frame) != cert.group_digest {
            return Err(Error::GroupDigest);
        }
        let groups = IdSet64::decode_exact(frame, GROUP_LIMITS)?;
        *input = rest;
        Ok(Self { cert, groups })
    }

    pub fn certificate(&self) -> &Certificate {
        &self.cert
    }

    fn encoded_len(&self) -> Result<usize, Error> {
        let len = self.groups.encoded_len()?;
        if len > GROUP_LIMITS.bytes {
            return Err(Error::Limit);
        }
        Ok(CERT_LEN + len)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        let mut bytes = buffer(self.encoded_len()?)?;
        self.write(&mut bytes)?;
        Ok(bytes)
    }

    fn write(&self, dest: &mut [u8]) -> Result<usize, Error> {
        let (head, frame) = dest.split_at_mut_checked(CERT_LEN).ok_or(Error::Length)?;
        head.copy_from_slice(&self.cert.to_bytes());
        Ok(CERT_LEN + self.groups.encode_into(frame)?)
    }
}

/// Parsed, never authenticated by construction. Exactly one leaf and at most one parent.
pub struct ParsedCredential {
    leaf: BundledCertificate,
    authority: Option<BundledCertificate>,
}

impl ParsedCredential {
    pub fn new(
        leaf: BundledCertificate,
        authority: Option<BundledCertificate>,
    ) -> Result<Self, Error> {
        let child = &leaf.cert.fields;
        if matches!(child.subject, Subject::Authority(_)) {
            return Err(Error::InvalidField);
        }
        if let Some(parent) = &authority {
            let fields = &parent.cert.fields;
            let Subject::Authority(key) = fields.subject else { return Err(Error::InvalidField) };
            if fields.reference.domain != child.reference.domain {
                return Err(Error::DomainMismatch);
            }
            if (key.issuer_id, key.kid) != (child.reference.issuer_id, child.issuer_kid) {
                return Err(Error::IssuerMismatch);
            }
        }
        Ok(Self { leaf, authority })
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, Error> {
        let (header, mut rest) = bytes.split_at_checked(HEADER_LEN).ok_or(Error::Length)?;
        if &header[..8] != MAGIC {
            return Err(Error::Unsupported);
        }
        let count = header[12];
        if !matches!(count, 1 | 2) || header[13..] != [0; 3] {
            return Err(Error::InvalidField);
        }
        let total = u32::from_le_bytes(header[8..12].try_into().unwrap());
        let total = usize::try_from(total).map_err(|_| Error::Limit)?;
        let max = if count == 1 { MAX_DIRECT_LEN } else { MAX_CREDENTIAL_LEN };
        if total > max {
            return Err(Error::Limit);
        }
        if total != bytes.len() {
            return Err(Error::Length);
        }
        let leaf = BundledCertificate::read(&mut rest)?;
        let authority = if count == 2 { Some(BundledCertificate::read(&mut rest)?) } else { None };
        if !rest.is_empty() {
            return Err(Error::Length);
        }
        Self::new(leaf, authority)
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, Error> {
        let mut total = HEADER_LEN + self.leaf.encoded_len()?;
        if let Some(parent) = &self.authority {
            total = total.checked_add(parent.encoded_len()?).ok_or(Error::Limit)?;
        }
        let wire_len = u32::try_from(total).map_err(|_| Error::Limit)?;
        let mut out = buffer(total)?;
        out[..8].copy_from_slice(MAGIC);
        out[8..12].copy_from_slice(&wire_len.to_le_bytes());
        out[12] = if self.authority.is_some() { 2 } else { 1 };
        let at = HEADER_LEN + self.leaf.write(&mut out[HEADER_LEN..])?;
        if let Some(parent) = &self.authority {
            parent.write(&mut out[at..])?;
        }
        Ok(out)
    }

    pub fn leaf(&self) -> &Certificate {
        &self.leaf.cert
    }

    pub fn authority(&self) -> Option<&Certificate> {
        self.authority.as_ref().map(|parent| &parent.cert)
    }

    /// Supply an independently pinned root, authenticated peer static key, trusted
    /// current epoch and complete, fresh domain revocation snapshot.
    pub fn verify(
        &self,
        root: &RootPin,
        peer_x25519_pub: &[u8; 32],
        epoch: u16,
        crl: &impl Revocations,
    ) -> Result<VerifiedCredential<'_>, Error> {
        let leaf = self.leaf();
        if leaf.fields.reference.domain != root.domain || crl.domain() != root.domain {
            return Err(Error::DomainMismatch);
        }
        if &leaf.fields.static_x25519_pub != peer_x25519_pub {
            return Err(Error::KeyBinding);
        }
        if let Some(parent) = &self.authority {
            parent.cert.verify(&root.key, epoch, crl)?;
            let Subject::Authority(key) = parent.cert.fields.subject else {
                return Err(Error::InvalidField);
            };
            if key.ed25519_pub == root.key.ed25519_pub {
                return Err(Error::IssuerMismatch);
            }
            leaf.verify(&key, epoch, crl)?;
            if !self.leaf.groups.difference(&parent.groups).is_empty() {
                return Err(Error::GroupEscalation);
            }
        } else {
            leaf.verify(&root.key, epoch, crl)?;
        }
        let principal = match leaf.fields.subject {
            Subject::Node => Principal::Node(root.domain, leaf.fields.node_id()),
            Subject::User(uid) => Principal::User(root.domain, uid),
            Subject::Authority(_) => return Err(Error::InvalidField),
        };
        Ok(VerifiedCredential { credential: self, principal })
    }
}

/// Implement for a single authenticated, current IS-2 snapshot. The caller must
/// reject missing or stale lists before verification; there is no empty default.
pub trait Revocations {
    fn domain(&self) -> Domain;
    fn min_valid_epoch(&self) -> u16;
    fn is_certificate_revoked(&self, reference: CertificateRef) -> bool;
    fn is_user_revoked(&self, domain: Domain, uid: Uid) -> bool;
}

/// Verified at one epoch and snapshot. Retain both certificates for live rechecks.
pub struct VerifiedCredential<'a> {
    credential: &'a ParsedCredential,
    principal: Principal,
}

impl VerifiedCredential<'_> {
    /// Borrow the signed chain for a fresh decision under a different publication.
    pub fn parsed(&self) -> &ParsedCredential {
        self.credential
    }

    pub fn principal(&self) -> Principal {
        self.principal
    }

    pub fn leaf(&self) -> &Certificate {
        self.credential.leaf()
    }

    pub fn authority(&self) -> Option<&Certificate> {
        self.credential.authority()
    }

    pub fn granted_groups(&self) -> &IdSet64 {
        &self.credential.leaf.groups
    }

    /// Test the issuer's grant, before any local policy or foreign projection.
    pub fn grants_group(&self, domain: Domain, gid: Gid) -> bool {
        self.leaf().fields.reference.domain == domain && self.granted_groups().contains(gid.0)
    }
}
