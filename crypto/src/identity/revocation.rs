use super::{CertificateRef, Domain, IssuerId, Revocations, RootPin, Uid};
use crate::cert::{DalekEd25519, Ed25519Signer, Ed25519Verifier};
use crate::crl::{Advance, CrlStamp, Freshness, Stale, freshness};
use crate::mac::blake3_hash;
use alloc::vec::Vec;
use ds::idset64::{self, IdSet64, Limits};

const MAGIC: &[u8; 8] = b"R9CRL002";
const LABEL: &[u8] = b"r9 mesh crl v2\0";
const TBS_LEN: usize = 112;
pub const CRL_HEADER_LEN: usize = 176;
pub const MAX_CRL_ISSUERS: usize = 4096;
pub const MAX_REVOCATIONS_PER_UPDATE: usize = 4096;
pub const CRL_LIMITS: Limits = Limits {
    bytes: 16 * 1024 * 1024,
    buckets: 262_144,
    containers: 524_288,
    members: 1 << 32,
    charge: 96 * 1024 * 1024,
};
pub const MAX_CRL_LEN: usize = CRL_HEADER_LEN + 16 * MAX_CRL_ISSUERS + CRL_LIMITS.bytes;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CrlError {
    Unsupported,
    Length,
    Limit,
    Allocation,
    InvalidField,
    InvalidDirectory,
    Set(idset64::Error),
    DomainMismatch,
    IssuerMismatch,
    Signature,
    BodyDigest,
    Freshness(Freshness),
    SequenceRollback,
    SequenceConflict,
    FloorRollback,
}

use CrlError as Error;

impl From<idset64::Error> for Error {
    fn from(err: idset64::Error) -> Self {
        Self::Set(err)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CrlFields {
    /// Nonzero domain sequence, shared across root key rotations.
    pub seq: u64,
    pub min_valid_epoch: u16,
    /// Nonzero signed epoch, at least the emergency floor.
    pub current_epoch: u16,
}

impl CrlFields {
    fn validate(self) -> Result<(), Error> {
        if self.seq == 0 || self.current_epoch == 0 || self.min_valid_epoch > self.current_epoch {
            return Err(Error::InvalidField);
        }
        Ok(())
    }

    /// Sign one complete list with the pinned root. Supply nonempty serial sets in
    /// strictly increasing issuer order. The publisher owns durable sequence allocation.
    pub fn sign(
        self,
        root: &RootPin,
        uids: &IdSet64,
        issuers: &[(IssuerId, &IdSet64)],
        seed: &[u8; 32],
    ) -> Result<Vec<u8>, Error> {
        self.validate()?;
        if issuers.len() > MAX_CRL_ISSUERS {
            return Err(Error::Limit);
        }
        if DalekEd25519.pubkey_from_seed(seed) != root.key.ed25519_pub {
            return Err(Error::IssuerMismatch);
        }
        let uid_len = uids.encoded_len()?;
        let mut available = CRL_LIMITS.bytes.checked_sub(uid_len).ok_or(Error::Limit)?;
        let mut previous = None;
        for &(id, set) in issuers {
            check_entry(previous, id, set)?;
            previous = Some(id);
            available = available.checked_sub(set.encoded_len()?).ok_or(Error::Limit)?;
        }
        let frame_bytes = CRL_LIMITS.bytes - available;
        let total = CRL_HEADER_LEN + 16 * issuers.len() + frame_bytes;
        let mut out = Vec::new();
        out.try_reserve_exact(total).map_err(|_| Error::Allocation)?;
        out.resize(total, 0);
        let (header, body) = out.split_at_mut(CRL_HEADER_LEN);
        let mut remaining = CRL_LIMITS;
        let mut at = write_frame(uids, body, &mut remaining)?;
        for &(id, set) in issuers {
            body[at..at + 16].copy_from_slice(id.as_bytes());
            at += 16;
            at += write_frame(set, &mut body[at..], &mut remaining)?;
        }
        debug_assert_eq!(at, body.len());
        header[..8].copy_from_slice(MAGIC);
        header[8..12].copy_from_slice(&wire_size(total)?);
        header[12..14].copy_from_slice(&root.key.kid.get().to_le_bytes());
        header[16..32].copy_from_slice(&root.domain.0);
        header[32..48].copy_from_slice(root.key.issuer_id.as_bytes());
        header[48..56].copy_from_slice(&self.seq.to_le_bytes());
        header[56..58].copy_from_slice(&self.min_valid_epoch.to_le_bytes());
        header[58..60].copy_from_slice(&self.current_epoch.to_le_bytes());
        header[60..64].copy_from_slice(&wire_size(issuers.len())?);
        header[64..68].copy_from_slice(&wire_size(uid_len)?);
        header[80..112].copy_from_slice(&blake3_hash(body));
        let signature = DalekEd25519.sign(seed, LABEL, &header[..TBS_LEN]);
        header[TBS_LEN..].copy_from_slice(&signature);
        Ok(out)
    }
}

fn check_entry(previous: Option<IssuerId>, id: IssuerId, set: &IdSet64) -> Result<(), Error> {
    if previous.is_some_and(|prev| prev >= id) || set.is_empty() {
        return Err(Error::InvalidDirectory);
    }
    Ok(())
}

fn decode_frame(frame: &[u8], remaining: &mut Limits) -> Result<IdSet64, Error> {
    let set = IdSet64::decode_charged(frame, remaining)?;
    if set.contains(0) {
        return Err(Error::InvalidField);
    }
    Ok(set)
}

fn write_frame(set: &IdSet64, dest: &mut [u8], remaining: &mut Limits) -> Result<usize, Error> {
    let len = set.encode_into(dest)?;
    // Apply the receiver's aggregate budget before signing; discard each temporary set.
    decode_frame(&dest[..len], remaining)?;
    Ok(len)
}

fn wire_size(size: usize) -> Result<[u8; 4], Error> {
    Ok(u32::try_from(size).map_err(|_| Error::Limit)?.to_le_bytes())
}

fn size(bytes: &[u8]) -> Result<usize, Error> {
    usize::try_from(u32::from_le_bytes(bytes.try_into().unwrap())).map_err(|_| Error::Limit)
}

/// Preflight a fixed header before reading the variable body. Not authentication.
pub fn crl_total_len(header: &[u8; CRL_HEADER_LEN]) -> Result<usize, Error> {
    if &header[..8] != MAGIC {
        return Err(Error::Unsupported);
    }
    if header[14..16] != [0; 2] || header[68..80] != [0; 12] {
        return Err(Error::InvalidField);
    }
    let total = size(&header[8..12])?;
    let count = size(&header[60..64])?;
    let uid_len = size(&header[64..68])?;
    if count > MAX_CRL_ISSUERS || uid_len > CRL_LIMITS.bytes || total > MAX_CRL_LEN {
        return Err(Error::Limit);
    }
    let frames = total.checked_sub(CRL_HEADER_LEN + 16 * count).ok_or(Error::Length)?;
    if frames > CRL_LIMITS.bytes {
        return Err(Error::Limit);
    }
    // A present UID frame can be empty; each serial frame needs at least one member.
    if uid_len < 32 || frames < uid_len + count * 50 || (count == 0 && frames != uid_len) {
        return Err(Error::Length);
    }
    Ok(total)
}

/// Authenticated candidate, not a freshness decision or a revocation checker.
pub struct VerifiedCrl {
    root: RootPin,
    fields: CrlFields,
    published_unix: u64,
    header: [u8; CRL_HEADER_LEN],
    uids: IdSet64,
    issuers: Vec<(IssuerId, IdSet64)>,
}

impl VerifiedCrl {
    /// Use the independently trusted root and the file's publication time, not
    /// the time of a cache read. Verify the signature and body before allocation.
    pub fn verify(bytes: &[u8], root: &RootPin, published_unix: u64) -> Result<Self, Error> {
        let (h, mut body) = bytes.split_first_chunk::<CRL_HEADER_LEN>().ok_or(Error::Length)?;
        if crl_total_len(h)? != bytes.len() {
            return Err(Error::Length);
        }
        if h[16..32] != root.domain.0 {
            return Err(Error::DomainMismatch);
        }
        if &h[32..48] != root.key.issuer_id.as_bytes()
            || h[12..14] != root.key.kid.get().to_le_bytes()
        {
            return Err(Error::IssuerMismatch);
        }
        let signature = h[TBS_LEN..].try_into().unwrap();
        if !DalekEd25519.verify_strict(&root.key.ed25519_pub, LABEL, &h[..TBS_LEN], signature) {
            return Err(Error::Signature);
        }
        if blake3_hash(body) != h[80..112] {
            return Err(Error::BodyDigest);
        }
        let fields = CrlFields {
            seq: u64::from_le_bytes(h[48..56].try_into().unwrap()),
            min_valid_epoch: u16::from_le_bytes(h[56..58].try_into().unwrap()),
            current_epoch: u16::from_le_bytes(h[58..60].try_into().unwrap()),
        };
        fields.validate()?;
        let mut remaining = CRL_LIMITS;
        let uid_len = size(&h[64..68])?;
        let uids = decode_frame(&body[..uid_len], &mut remaining)?;
        body = &body[uid_len..];
        let count = size(&h[60..64])?;
        let mut issuers = Vec::new();
        issuers.try_reserve_exact(count).map_err(|_| Error::Allocation)?;
        let mut previous = None;
        for _ in 0..count {
            let (id, rest) = body.split_first_chunk::<16>().ok_or(Error::Length)?;
            let id = IssuerId::new(*id).map_err(|_| Error::InvalidDirectory)?;
            let len = u64::from_le_bytes(rest.get(8..16).ok_or(Error::Length)?.try_into().unwrap());
            let len = usize::try_from(len).map_err(|_| Error::Limit)?;
            let (frame, rest) = rest.split_at_checked(len).ok_or(Error::Length)?;
            let set = decode_frame(frame, &mut remaining)?;
            check_entry(previous, id, &set)?;
            issuers.push((id, set));
            previous = Some(id);
            body = rest;
        }
        if !body.is_empty() {
            return Err(Error::Length);
        }
        Ok(Self { root: *root, fields, published_unix, header: *h, uids, issuers })
    }

    pub fn fields(&self) -> CrlFields {
        self.fields
    }

    /// Authority-side addition to an authenticated complete list. The publisher
    /// must serialize against its witnessed predecessor before releasing the result.
    pub fn revoke_certificates(
        mut self,
        references: &[CertificateRef],
        seed: &[u8; 32],
    ) -> Result<Option<Vec<u8>>, Error> {
        if references.len() > MAX_REVOCATIONS_PER_UPDATE {
            return Err(Error::Limit);
        }
        let mut changed = false;
        for reference in references {
            if reference.domain != self.root.domain {
                return Err(Error::DomainMismatch);
            }
            let id = reference.issuer_id;
            let i = match self.issuers.binary_search_by_key(&id, |entry| entry.0) {
                Ok(i) => i,
                Err(i) => {
                    if self.issuers.len() == MAX_CRL_ISSUERS {
                        return Err(Error::Limit);
                    }
                    self.issuers.try_reserve(1).map_err(|_| Error::Allocation)?;
                    self.issuers.insert(i, (id, IdSet64::new()));
                    i
                }
            };
            changed |= self.issuers[i].1.insert(reference.serial.get());
        }
        if !changed {
            return Ok(None);
        }
        self.fields.seq = self.fields.seq.checked_add(1).ok_or(Error::Limit)?;
        let sets: Vec<_> = self.issuers.iter().map(|(id, set)| (*id, set)).collect();
        self.fields.sign(&self.root, &self.uids, &sets, seed).map(Some)
    }

    fn check_age(&self, newest_epoch: u16, now_unix: u64) -> Result<(), Error> {
        let stamp = CrlStamp {
            seq: self.fields.seq,
            epoch: self.fields.current_epoch,
            published_unix: self.published_unix,
        };
        freshness(Some(&stamp), newest_epoch, now_unix).into_result().map_err(Error::Freshness)
    }
}

/// One domain's in-memory publication point. Serialize writers and durably retain
/// the last accepted list across restarts. An empty state is for first use only.
#[derive(Default)]
pub struct CrlState {
    current: Option<VerifiedCrl>,
}

impl CrlState {
    /// Restore trusted last-accepted bytes after re-verification, even if now stale.
    pub fn restore(accepted: VerifiedCrl) -> Self {
        Self { current: Some(accepted) }
    }

    /// Replace only after all checks pass. A key rotation requires an authenticated
    /// pin update at verification; neither the domain nor the root issuer may change.
    pub fn publish(&mut self, next: VerifiedCrl, now_unix: u64) -> Result<Advance, Error> {
        let mut advance = Advance::Newer;
        if let Some(old) = &self.current {
            if next.root.domain != old.root.domain {
                return Err(Error::DomainMismatch);
            }
            let (before, after) = (old.root.key, next.root.key);
            if before.issuer_id != after.issuer_id
                || (before.kid == after.kid && before.ed25519_pub != after.ed25519_pub)
            {
                return Err(Error::IssuerMismatch);
            }
            if next.fields.seq < old.fields.seq {
                return Err(Error::SequenceRollback);
            }
            if next.fields.seq == old.fields.seq {
                // The complete header includes the signature and verified exact-body hash.
                if next.header != old.header {
                    return Err(Error::SequenceConflict);
                }
                advance = Advance::Same;
            }
            if next.fields.min_valid_epoch < old.fields.min_valid_epoch {
                return Err(Error::FloorRollback);
            }
        }
        let newest = self.current.as_ref().map_or(0, |old| old.fields.current_epoch);
        next.check_age(newest, now_unix)?;
        self.current = Some(next);
        Ok(advance)
    }

    /// Reacquire for each mesh decision. Console-only stale policy belongs to login.
    pub fn fresh(&self, now_unix: u64) -> Result<FreshCrl<'_>, Error> {
        let list = self.current.as_ref().ok_or(Error::Freshness(Freshness::Stale(Stale::NoCrl)))?;
        list.check_age(list.fields.current_epoch, now_unix)?;
        Ok(FreshCrl(list))
    }
}

/// A checked, immutable view for a single decision in [`Revocations::domain`].
pub struct FreshCrl<'a>(&'a VerifiedCrl);

impl FreshCrl<'_> {
    pub fn fields(&self) -> CrlFields {
        self.0.fields
    }
}

impl Revocations for FreshCrl<'_> {
    fn domain(&self) -> Domain {
        self.0.root.domain
    }

    fn min_valid_epoch(&self) -> u16 {
        self.0.fields.min_valid_epoch
    }

    fn is_certificate_revoked(&self, reference: CertificateRef) -> bool {
        let entries = &self.0.issuers;
        reference.domain == self.domain()
            && entries
                .binary_search_by_key(&reference.issuer_id, |&(id, _)| id)
                .is_ok_and(|i| entries[i].1.contains(reference.serial.get()))
    }

    fn is_user_revoked(&self, domain: Domain, uid: Uid) -> bool {
        domain == self.domain() && self.0.uids.contains(uid.get())
    }
}
