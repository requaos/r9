use super::*;
use crate::{
    PRIN_FLAG_HAS_DROP_ROLES, PRIN_FLAG_HAS_EXPLICIT_ROLES, PROVIDER_REC_LEN, PermMask,
    RULE_REC_LEN, SCOPE_REC_LEN, USER_OVERRIDE_REC_LEN, le16, le32, le64,
};
use crypto::cert::{DalekEd25519, Ed25519Verifier};
use crypto::identity::directory::VerifiedDirectory;
use crypto::mac::Blake3;

pub(super) const HEADER: usize = 192;
pub(super) const PREFIX: usize = 56;
const CLAIM: usize = 24;
pub(super) const PRINCIPAL: usize = 40;
pub(super) const LABEL: &[u8] = b"r9 rbac hdr sig v2\0";

fn take<'a>(input: &mut &'a [u8], len: usize) -> Result<&'a [u8], Error> {
    let (part, rest) = input.split_at_checked(len).ok_or(Error::Bounds)?;
    *input = rest;
    Ok(part)
}

fn size(count: u32, width: usize) -> Result<usize, Error> {
    usize::try_from(count).ok().and_then(|n| n.checked_mul(width)).ok_or(Error::Bounds)
}

pub(super) fn table<T>(len: usize) -> Result<Vec<T>, Error> {
    let mut rows = Vec::new();
    rows.try_reserve_exact(len).map_err(|_| Error::Allocation)?;
    Ok(rows)
}

fn name<'a>(input: &mut &'a [u8]) -> Result<&'a str, Error> {
    let len = usize::from(take(input, 1)?[0]);
    let text = core::str::from_utf8(take(input, len)?).map_err(|_| Error::InvalidDirectory)?;
    crypto::userdir::valid_name(text).then_some(text).ok_or(Error::InvalidDirectory)
}

struct Directory<'a> {
    len: usize,
    users: Vec<&'a str>,
    labels: Vec<(&'a str, Gid)>,
    projections: Vec<Projection>,
}

impl<'a> Directory<'a> {
    fn read(
        bytes: &'a [u8],
        n_users: usize,
        directory: &VerifiedDirectory<'_>,
    ) -> Result<Self, Error> {
        let mut input = bytes;
        let prefix = take(&mut input, PREFIX)?;
        if &prefix[..8] != b"R9GROUP1"
            || le64(&prefix[16..]) != directory.sequence()
            || &prefix[24..56] != directory.digest()
        {
            return Err(Error::InvalidDirectory);
        }
        let n_labels = size(le32(&prefix[8..]), 1)?;
        if n_labels != directory.groups().len() {
            return Err(Error::InvalidDirectory);
        }
        let projection_bytes = size(le32(&prefix[12..]), 18)?;
        let minimum = n_users
            .checked_mul(2)
            .and_then(|n| n.checked_add(n_labels.checked_mul(10)?))
            .and_then(|n| n.checked_add(projection_bytes))
            .ok_or(Error::Bounds)?;
        if minimum > input.len() {
            return Err(Error::Bounds);
        }
        let mut users = table(n_users)?;
        for _ in 0..n_users {
            users.push(name(&mut input)?);
        }
        let mut labels = table(n_labels)?;
        for &(expected_gid, expected_name) in directory.groups() {
            let gid = Gid(le64(take(&mut input, 8)?));
            let label = name(&mut input)?;
            if (gid, label) != (expected_gid, expected_name) {
                return Err(Error::InvalidDirectory);
            }
            labels.push((label, gid));
        }
        labels.sort_unstable_by_key(|row| row.0);
        let mut names = table(n_users.checked_add(n_labels).ok_or(Error::Bounds)?)?;
        names.extend_from_slice(&users);
        names.extend(labels.iter().map(|row| row.0));
        unique(&mut names)?;

        let rows = take(&mut input, projection_bytes)?.chunks_exact(18);
        let mut projections = table(rows.len())?;
        let mut previous = None;
        for row in rows {
            let slot = le16(row);
            let origin = Gid(le64(&row[2..]));
            ordered(&mut previous, (slot, origin))?;
            projections.push(Projection { slot, origin, serving: Gid(le64(&row[10..])) });
        }
        Ok(Self { len: bytes.len() - input.len(), users, labels, projections })
    }
}

struct Arena<'a> {
    bytes: &'a [u8],
    prefix: usize,
    remaining: PolicyLimits,
}

impl<'a> Arena<'a> {
    fn slice(&mut self, offset: u32, len: usize) -> Result<&'a [u8], Error> {
        let start = usize::try_from(offset).map_err(|_| Error::Bounds)?;
        let end = start.checked_add(len).ok_or(Error::Bounds)?;
        if start < self.prefix {
            return Err(Error::Bounds);
        }
        let bytes = self.bytes.get(start..end).ok_or(Error::Bounds)?;
        let budget = &mut self.remaining.referenced_bytes;
        *budget = budget.checked_sub(len).ok_or(Error::Limit)?;
        Ok(bytes)
    }

    fn set(&mut self, reference: &[u8]) -> Result<IdSet64, Error> {
        let frame = self.slice(le32(reference), size(le32(&reference[4..]), 1)?)?;
        let total = &mut self.remaining.sets;
        let before = Limits {
            bytes: total.bytes.min(GROUP_LIMITS.bytes),
            buckets: total.buckets.min(GROUP_LIMITS.buckets),
            containers: total.containers.min(GROUP_LIMITS.containers),
            members: total.members.min(GROUP_LIMITS.members),
            charge: total.charge.min(GROUP_LIMITS.charge),
        };
        let mut after = before;
        let groups = IdSet64::decode_charged(frame, &mut after)?;
        total.bytes -= before.bytes - after.bytes;
        total.buckets -= before.buckets - after.buckets;
        total.containers -= before.containers - after.containers;
        total.members -= before.members - after.members;
        total.charge -= before.charge - after.charge;
        Ok(groups)
    }
}

impl<'a> GroupPolicy<'a> {
    /// Require the same serving root as the verified directory, current epoch,
    /// durable policy sequence floor and bounded image.
    pub fn verify(
        image: &'a [u8],
        directory: &VerifiedDirectory<'_>,
        epoch: u16,
        min_sequence: u64,
        limits: PolicyLimits,
    ) -> Result<Self, Error> {
        let pin = directory.root();
        if image.len() > limits.image_bytes {
            return Err(Error::Limit);
        }
        let (h, mut body) = image.split_at_checked(HEADER).ok_or(Error::Bounds)?;
        if &h[..8] != b"R9RBAC02" || le16(&h[8..]) != 2 {
            return Err(Error::Unsupported);
        }
        if h[12..16] != [0; 4]
            || h[30..32] != [0; 2]
            || h[88..96] != [0; 8]
            || reserved(&h[28..])
            || le16(&h[26..]) > le16(&h[24..])
        {
            return Err(Error::InvalidRecord);
        }
        let mut hash = Blake3::new();
        hash.update(body);
        if h[32..48] != pin.domain.0
            || &h[72..88] != pin.key.issuer_id.as_bytes()
            || le16(&h[10..]) != pin.key.kid.get()
            || h[96..128] != hash.finalize()
            || !DalekEd25519.verify_strict(
                &pin.key.ed25519_pub,
                LABEL,
                &h[..128],
                h[128..].try_into().unwrap(),
            )
        {
            return Err(Error::UntrustedPolicy);
        }
        let sequence = le64(&h[16..]);
        if sequence < min_sequence || le16(&h[24..]) > epoch {
            return Err(Error::StalePolicy);
        }

        let providers = take(&mut body, size(le32(&h[48..]), PROVIDER_REC_LEN)?)?;
        let claims = take(&mut body, size(le32(&h[52..]), CLAIM)?)?;
        let scopes = take(&mut body, size(le32(&h[56..]), SCOPE_REC_LEN)?)?;
        let rules = take(&mut body, size(le32(&h[60..]), RULE_REC_LEN)?)?;
        let principals = take(&mut body, size(le32(&h[64..]), PRINCIPAL)?)?;
        if body.len() != size(le32(&h[68..]), 1)? {
            return Err(Error::Bounds);
        }

        let Directory { len, users, labels, projections } =
            Directory::read(body, principals.len() / PRINCIPAL, directory)?;
        let mut arena = Arena { bytes: body, prefix: len, remaining: limits };
        let providers = read_providers(providers, pin.domain, &mut arena)?;
        for p in &projections {
            if provider(&providers, p.slot)?.origin == pin.domain {
                return Err(Error::InvalidDirectory);
            }
        }
        validate_role_sections(claims, scopes, rules, &providers, &mut arena)?;
        let mappings = read_mappings(
            principals,
            &users,
            &providers,
            &mut arena,
            scopes.len() / SCOPE_REC_LEN,
        )?;
        if mappings.iter().any(|m| directory.user_name(m.mapped_uid) != Some(m.name)) {
            return Err(Error::InvalidDirectory);
        }
        Ok(Self { domain: pin.domain, sequence, providers, mappings, labels, projections })
    }
}

fn unique<T: Ord>(keys: &mut [T]) -> Result<(), Error> {
    keys.sort_unstable();
    if keys.windows(2).any(|w| w[0] == w[1]) {
        return Err(Error::Collision);
    }
    Ok(())
}

fn ordered<T: Ord>(previous: &mut Option<T>, key: T) -> Result<(), Error> {
    if previous.as_ref().is_some_and(|prev| prev >= &key) {
        return Err(Error::InvalidRecord);
    }
    *previous = Some(key);
    Ok(())
}

fn reserved(bytes: &[u8]) -> bool {
    PermMask(le16(bytes)).has_reserved_bits()
}

fn read_providers(
    bytes: &[u8],
    serving: Domain,
    arena: &mut Arena<'_>,
) -> Result<Vec<Provider>, Error> {
    let rows = bytes.chunks_exact(PROVIDER_REC_LEN);
    let mut providers = table(rows.len())?;
    let mut origins = table(rows.len())?;
    let mut previous = None;
    for row in rows {
        let slot = le16(row);
        let origin = Domain(row[4..20].try_into().unwrap());
        ordered(&mut previous, slot)?;
        if (slot == 0) != (origin == serving)
            || row[2] > 1
            || row[3] != 1
            || reserved(&row[28..])
            || row[40..] != [0; 8]
        {
            return Err(Error::InvalidRecord);
        }
        arena.slice(le32(&row[32..]), size(u32::from(le16(&row[30..])), 2)?)?;
        let ceiling = arena.set(&row[20..28])?;
        providers.push(Provider { slot, origin, enabled: row[2] == 1, ceiling });
        origins.push(origin);
    }
    unique(&mut origins)?;
    Ok(providers)
}

fn read_mappings<'a>(
    bytes: &[u8],
    names: &[&'a str],
    providers: &[Provider],
    arena: &mut Arena<'_>,
    scopes: usize,
) -> Result<Vec<Mapping<'a>>, Error> {
    let mut mappings = table(names.len())?;
    let mut local_ids = table(names.len())?;
    let mut previous = None;
    for (row, &name) in bytes.chunks_exact(PRINCIPAL).zip(names) {
        let slot = le16(row);
        provider(providers, slot)?;
        let uid = Uid::new(le64(&row[4..])).map_err(|_| Error::InvalidRecord)?;
        let mapped_uid = Uid::new(le64(&row[12..])).map_err(|_| Error::InvalidRecord)?;
        ordered(&mut previous, (slot, uid))?;
        if le16(&row[2..]) & !(PRIN_FLAG_HAS_EXPLICIT_ROLES | PRIN_FLAG_HAS_DROP_ROLES) != 0 {
            return Err(Error::InvalidRecord);
        }
        let roles = size(le32(&row[32..]), 2)?;
        let overrides = size(le32(&row[36..]), USER_OVERRIDE_REC_LEN)?;
        let len = roles.checked_add(overrides).ok_or(Error::Bounds)?;
        let data = arena.slice(le32(&row[28..]), len)?;
        let mut prev_scope = None;
        for ov in data[roles..].chunks_exact(USER_OVERRIDE_REC_LEN) {
            ordered(&mut prev_scope, le16(ov))?;
            if usize::from(le16(ov)) >= scopes
                || reserved(&ov[2..])
                || reserved(&ov[4..])
                || ov[6..] != [0; 2]
            {
                return Err(Error::InvalidRecord);
            }
        }
        let projected = arena.set(&row[20..28])?;
        mappings.push(Mapping { slot, uid, mapped_uid, name, projected });
        local_ids.push(mapped_uid);
    }
    unique(&mut local_ids)?;
    for m in &mappings {
        if (m.slot != 0 || m.uid != m.mapped_uid)
            && mappings.binary_search_by_key(&(0, m.mapped_uid), |p| (p.slot, p.uid)).is_ok()
        {
            return Err(Error::Collision);
        }
    }
    Ok(mappings)
}

// Check framing and references even for sections that cannot grant membership.
fn validate_role_sections(
    claims: &[u8],
    scopes: &[u8],
    rules: &[u8],
    providers: &[Provider],
    arena: &mut Arena<'_>,
) -> Result<(), Error> {
    let mut previous = None;
    for row in claims.chunks_exact(CLAIM) {
        provider(providers, le16(row))?;
        ordered(&mut previous, (le16(row), Gid(le64(&row[8..])), le16(&row[2..])))?;
        if row[4..8] != [0; 4] {
            return Err(Error::InvalidRecord);
        }
        arena.set(&row[16..24])?;
    }
    for (i, row) in scopes.chunks_exact(SCOPE_REC_LEN).enumerate() {
        if usize::from(le16(&row[10..])) != i
            || usize::from(le16(&row[8..])) >= i.max(1)
            || row[12] > 2
            || row[13] != 0
            || row[22..] != [0; 2]
        {
            return Err(Error::InvalidRecord);
        }
        let path = arena.slice(le32(&row[16..]), usize::from(le16(&row[20..])))?;
        if path.is_empty() || core::str::from_utf8(path).is_err() {
            return Err(Error::InvalidRecord);
        }
    }
    let mut previous = None;
    for row in rules.chunks_exact(RULE_REC_LEN) {
        ordered(&mut previous, (le16(row), le16(&row[2..])))?;
        if usize::from(le16(row)) >= scopes.len() / SCOPE_REC_LEN
            || reserved(&row[4..])
            || reserved(&row[6..])
        {
            return Err(Error::InvalidRecord);
        }
    }
    Ok(())
}
