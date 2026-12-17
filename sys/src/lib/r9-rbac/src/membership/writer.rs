//! Host compiler for the membership-only R9RBAC02 profile. Policy input is numeric;
//! only a verified serving-domain directory can supply names.

use super::wire::{HEADER, LABEL, PRINCIPAL, table};
use super::{Error, GroupPolicy, PolicyLimits};
use crate::PROVIDER_REC_LEN;
use alloc::{string::String, vec::Vec};
use crypto::cert::{DalekEd25519, Ed25519Signer};
use crypto::identity::{Domain, GROUP_LIMITS, Gid, RootPin, Uid};
use crypto::mac::Blake3;
use crypto::userdir::{RowId, verify_signed};
pub use ds::idset64::IdSet64;

/// One immutable snapshot. Its pin also selects the policy signer and serving domain.
pub struct VerifiedLabels {
    pin: RootPin,
    sequence: u64,
    users: Vec<(Uid, String)>,
    groups: Vec<(Gid, String)>,
}

impl VerifiedLabels {
    /// Only user rows in the current `users` format have compatible semantics.
    /// Refuse the entire directory if it names a group bit; never infer a GID.
    pub fn verify_users(
        pin: &RootPin,
        domain: &str,
        signature: &[u8],
        body: &[u8],
        min_sequence: u64,
    ) -> Result<Self, Error> {
        if Domain::from_name(domain) != pin.domain {
            return Err(Error::InvalidDirectory);
        }
        let verified = verify_signed(&DalekEd25519, signature, body, domain, min_sequence, |kid| {
            (kid == pin.key.kid.get()).then_some(pin.key.ed25519_pub)
        })
        .map_err(|_| Error::InvalidDirectory)?;
        let mut users = table(verified.directory.rows().len())?;
        for row in verified.directory.rows() {
            let RowId::User(id) = row.id else { return Err(Error::Unsupported) };
            let uid = Uid::new(u64::from(id)).map_err(|_| Error::InvalidDirectory)?;
            users.push((uid, row.name.clone()));
        }
        Ok(Self { pin: *pin, sequence: verified.seq, users, groups: Vec::new() })
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    fn user(&self, mapped: Uid) -> Result<&str, Error> {
        let i =
            self.users.binary_search_by_key(&mapped, |row| row.0).map_err(|_| Error::Unmapped)?;
        Ok(&self.users[i].1)
    }

    /// Check both signatures' common pin and exact label agreement at the host boundary.
    /// Directory and policy sequence floors are independent.
    pub fn verify_policy<'a>(
        &self,
        image: &'a [u8],
        epoch: u16,
        min_sequence: u64,
        limits: PolicyLimits,
    ) -> Result<GroupPolicy<'a>, Error> {
        let policy = GroupPolicy::verify(image, &self.pin, epoch, min_sequence, limits)?;
        if policy.labels.len() != self.groups.len()
            || self
                .groups
                .iter()
                .any(|(gid, name)| policy.group_id(self.pin.domain, name) != Some(*gid))
        {
            return Err(Error::InvalidDirectory);
        }
        for row in &policy.mappings {
            if self.user(row.mapped_uid)? != row.name {
                return Err(Error::InvalidDirectory);
            }
        }
        Ok(policy)
    }
}

#[derive(Clone)]
pub struct Provider {
    pub slot: u16,
    pub origin: Domain,
    pub enabled: bool,
    /// Serving-domain GIDs, even for a foreign provider.
    pub ceiling: IdSet64,
}

#[derive(Clone)]
pub struct Mapping {
    pub slot: u16,
    pub uid: Uid,
    pub mapped_uid: Uid,
    /// Serving-domain allowlist, not additional grants.
    pub projected: IdSet64,
}

#[derive(Clone, Copy)]
pub struct Projection {
    pub slot: u16,
    pub origin: Gid,
    pub serving: Gid,
}

#[derive(Clone)]
pub struct Policy {
    pub domain: Domain,
    pub sequence: u64,
    pub issued_epoch: u16,
    pub min_valid_epoch: u16,
    pub providers: Vec<Provider>,
    pub mappings: Vec<Mapping>,
    pub projections: Vec<Projection>,
}

fn le_count(n: usize) -> Result<[u8; 4], Error> {
    Ok(u32::try_from(n).map_err(|_| Error::Bounds)?.to_le_bytes())
}

/// Fixed tables followed by one arena. Bound each extension before reserving it.
struct Image {
    bytes: Vec<u8>,
    arena: usize,
    limit: usize,
}

impl Image {
    fn offset(&self) -> Result<[u8; 4], Error> {
        le_count(self.bytes.len() - self.arena)
    }

    fn append(&mut self, len: usize) -> Result<&mut [u8], Error> {
        let start = self.bytes.len();
        let end = start.checked_add(len).ok_or(Error::Bounds)?;
        le_count(end - self.arena)?;
        if end > self.limit {
            return Err(Error::Limit);
        }
        self.bytes.try_reserve(len).map_err(|_| Error::Allocation)?;
        self.bytes.resize(end, 0);
        Ok(&mut self.bytes[start..])
    }

    fn name(&mut self, text: &str) -> Result<(), Error> {
        let len = u8::try_from(text.len()).map_err(|_| Error::InvalidDirectory)?;
        let out = self.append(1 + text.len())?;
        out[0] = len;
        out[1..].copy_from_slice(text.as_bytes());
        Ok(())
    }

    fn set(&mut self, groups: &IdSet64) -> Result<[u8; 8], Error> {
        let len = groups.encoded_len()?;
        if len > GROUP_LIMITS.bytes || groups.len() > u128::from(GROUP_LIMITS.members) {
            return Err(Error::Limit);
        }
        let mut reference = [0; 8];
        reference[..4].copy_from_slice(&self.offset()?);
        reference[4..].copy_from_slice(&le_count(len)?);
        groups.encode_into(self.append(len)?)?;
        Ok(reference)
    }
}

impl Policy {
    /// Sort by wire keys, sign, then admit the complete candidate through the shared
    /// reader before releasing any bytes. Empty role sections confer no permissions.
    pub fn sign(
        mut self,
        directory: &VerifiedLabels,
        seed: &[u8; 32],
        limits: PolicyLimits,
    ) -> Result<Vec<u8>, Error> {
        let pin = &directory.pin;
        if self.domain != pin.domain || DalekEd25519.pubkey_from_seed(seed) != pin.key.ed25519_pub {
            return Err(Error::UntrustedPolicy);
        }
        let providers = le_count(self.providers.len())?;
        let mappings = le_count(self.mappings.len())?;
        let principals = self
            .providers
            .len()
            .checked_mul(PROVIDER_REC_LEN)
            .and_then(|n| HEADER.checked_add(n))
            .ok_or(Error::Bounds)?;
        let arena = self
            .mappings
            .len()
            .checked_mul(PRINCIPAL)
            .and_then(|n| principals.checked_add(n))
            .ok_or(Error::Bounds)?;
        if arena > limits.image_bytes {
            return Err(Error::Limit);
        }
        self.providers.sort_unstable_by_key(|p| p.slot);
        self.mappings.sort_unstable_by_key(|m| (m.slot, m.uid));
        self.projections.sort_unstable_by_key(|p| (p.slot, p.origin));

        let mut image = Image { bytes: table(arena)?, arena, limit: limits.image_bytes };
        image.bytes.resize(arena, 0);
        let prefix = image.append(16)?;
        prefix[..8].copy_from_slice(b"R9GROUP1");
        prefix[8..12].copy_from_slice(&le_count(directory.groups.len())?);
        prefix[12..16].copy_from_slice(&le_count(self.projections.len())?);
        for m in &self.mappings {
            image.name(directory.user(m.mapped_uid)?)?;
        }
        for (gid, name) in &directory.groups {
            image.append(8)?.copy_from_slice(&gid.0.to_le_bytes());
            image.name(name)?;
        }
        for p in &self.projections {
            let row = image.append(18)?;
            row[..2].copy_from_slice(&p.slot.to_le_bytes());
            row[2..10].copy_from_slice(&p.origin.0.to_le_bytes());
            row[10..].copy_from_slice(&p.serving.0.to_le_bytes());
        }
        let no_roles = image.offset()?;
        for (i, p) in self.providers.iter().enumerate() {
            let ceiling = image.set(&p.ceiling)?;
            let start = HEADER + i * PROVIDER_REC_LEN;
            let row = &mut image.bytes[start..start + PROVIDER_REC_LEN];
            row[..2].copy_from_slice(&p.slot.to_le_bytes());
            row[2] = u8::from(p.enabled);
            row[3] = 1; // CRL fail closed
            row[4..20].copy_from_slice(&p.origin.0);
            row[20..28].copy_from_slice(&ceiling);
            row[32..36].copy_from_slice(&no_roles);
        }
        for (i, m) in self.mappings.iter().enumerate() {
            let projected = image.set(&m.projected)?;
            let start = principals + i * PRINCIPAL;
            let row = &mut image.bytes[start..start + PRINCIPAL];
            row[..2].copy_from_slice(&m.slot.to_le_bytes());
            row[4..12].copy_from_slice(&m.uid.get().to_le_bytes());
            row[12..20].copy_from_slice(&m.mapped_uid.get().to_le_bytes());
            row[20..28].copy_from_slice(&projected);
            row[28..32].copy_from_slice(&no_roles);
        }

        let arena_len = image.offset()?;
        let (h, body) = image.bytes.split_at_mut(HEADER);
        h[..8].copy_from_slice(b"R9RBAC02");
        h[8..10].copy_from_slice(&2u16.to_le_bytes());
        h[10..12].copy_from_slice(&pin.key.kid.get().to_le_bytes());
        h[16..24].copy_from_slice(&self.sequence.to_le_bytes());
        h[24..26].copy_from_slice(&self.issued_epoch.to_le_bytes());
        h[26..28].copy_from_slice(&self.min_valid_epoch.to_le_bytes());
        h[32..48].copy_from_slice(&self.domain.0);
        h[48..52].copy_from_slice(&providers);
        h[64..68].copy_from_slice(&mappings);
        h[68..72].copy_from_slice(&arena_len);
        h[72..88].copy_from_slice(pin.key.issuer_id.as_bytes());
        let mut hash = Blake3::new();
        hash.update(body);
        h[96..128].copy_from_slice(&hash.finalize());
        let signature = DalekEd25519.sign(seed, LABEL, &h[..128]);
        h[128..].copy_from_slice(&signature);
        directory.verify_policy(&image.bytes, self.issued_epoch, self.sequence, limits)?;
        Ok(image.bytes)
    }
}

#[cfg(test)]
mod tests;
