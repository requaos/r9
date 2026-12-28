//! Detached canonical R9US signatures for Plan 9 `users` text. Rows supply names only.
//! Leaders and members must resolve, but never grant membership. Header bytes 4 and 5
//! are reserved zero.

use super::wire::{
    DIRECTORY_HEADER_LEN, DIRECTORY_MAGIC, DIRECTORY_TBS_LEN, USERS_SIG_LABEL,
};
use super::{Gid, RootPin, Uid, valid_name};
use crate::key::{DalekEd25519, Ed25519Signer, Ed25519Verifier};
use crate::mac::blake3_hash;
use alloc::vec::Vec;

pub use super::wire::{
    DIRECTORY_HEADER_LEN as HEADER_LEN, DIRECTORY_MAX_BODY as MAX_BODY,
    DIRECTORY_MAX_LINE as MAX_LINE, DIRECTORY_MAX_ROWS as MAX_ROWS,
};

const TBS: usize = DIRECTORY_TBS_LEN;
const LABEL: &[u8] = USERS_SIG_LABEL;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Length,
    Limit,
    Unsupported,
    InvalidHeader,
    DomainMismatch,
    IssuerMismatch,
    Signature,
    BodyDigest,
    Stale,
    InvalidRow,
    Duplicate,
    UnknownName,
    Allocation,
}

struct Rows<'a> {
    users: Vec<(Uid, &'a str)>,
    groups: Vec<(Gid, &'a str)>,
}

fn table<T>(len: usize) -> Result<Vec<T>, Error> {
    let mut rows = Vec::new();
    rows.try_reserve_exact(len).map_err(|_| Error::Allocation)?;
    Ok(rows)
}

fn order<T: Copy + Ord>(rows: &mut [(T, &str)]) -> Result<(), Error> {
    rows.sort_unstable_by_key(|row| row.0);
    if rows.windows(2).any(|pair| pair[0].0 == pair[1].0) {
        return Err(Error::Duplicate);
    }
    Ok(())
}

impl<'a> Rows<'a> {
    fn parse(body: &'a [u8]) -> Result<Self, Error> {
        let text = core::str::from_utf8(body).map_err(|_| Error::InvalidRow)?;
        let lines = text.split_terminator('\n');
        let mut count = 0;
        let mut n_groups = 0;
        for line in lines.clone() {
            if line.len() > MAX_LINE || count == MAX_ROWS {
                return Err(Error::Limit);
            }
            count += 1;
            n_groups += usize::from(line.starts_with('g'));
        }
        let mut users = table(count - n_groups)?;
        let mut groups = table(n_groups)?;
        let mut names = table(count)?;
        for line in lines.clone() {
            let mut fields = line.split(':');
            let id = fields.next().ok_or(Error::InvalidRow)?;
            let name = fields.next().filter(|s| valid_name(s)).ok_or(Error::InvalidRow)?;
            if fields.count() != 2 {
                return Err(Error::InvalidRow);
            }
            if let Some(gid) = id.strip_prefix('g') {
                groups.push((gid.parse().map_err(|_| Error::InvalidRow)?, name));
            } else {
                users.push((id.parse().map_err(|_| Error::InvalidRow)?, name));
            }
            names.push(name);
        }
        order(&mut users)?;
        order(&mut groups)?;
        names.sort_unstable();
        if names.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(Error::Duplicate);
        }
        // Check forward references without allocating member lists.
        for line in lines {
            let mut fields = line.rsplit(':');
            let members = fields.next().unwrap();
            let leader = fields.next().unwrap();
            if !leader.is_empty() && names.binary_search(&leader).is_err() {
                return Err(Error::UnknownName);
            }
            if !members.is_empty() && members.split(',').any(|m| names.binary_search(&m).is_err()) {
                return Err(Error::UnknownName);
            }
        }
        Ok(Self { users, groups })
    }
}

/// Sign the exact validated bytes. The publisher owns durable sequence allocation.
pub fn sign(
    root: &RootPin,
    sequence: u64,
    body: &[u8],
    seed: &[u8; 32],
) -> Result<[u8; HEADER_LEN], Error> {
    if body.len() > MAX_BODY {
        return Err(Error::Limit);
    }
    if sequence == 0 {
        return Err(Error::InvalidHeader);
    }
    if DalekEd25519.pubkey_from_seed(seed) != root.key.ed25519_pub {
        return Err(Error::IssuerMismatch);
    }
    Rows::parse(body)?;
    let mut h = [0; DIRECTORY_HEADER_LEN];
    h[..4].copy_from_slice(DIRECTORY_MAGIC);
    h[6..8].copy_from_slice(&root.key.kid.get().to_le_bytes());
    h[8..16].copy_from_slice(&sequence.to_le_bytes());
    h[16..32].copy_from_slice(&root.domain.0);
    h[32..48].copy_from_slice(root.key.issuer_id.as_bytes());
    h[48..52].copy_from_slice(&u32::try_from(body.len()).map_err(|_| Error::Limit)?.to_le_bytes());
    h[64..96].copy_from_slice(&blake3_hash(body));
    let signature = DalekEd25519.sign(seed, LABEL, &h[..TBS]);
    h[TBS..].copy_from_slice(&signature);
    Ok(h)
}

/// Names borrow the authenticated body. No public construction from unverified rows.
pub struct VerifiedDirectory<'a> {
    root: RootPin,
    sequence: u64,
    digest: [u8; 32],
    rows: Rows<'a>,
}

impl<'a> VerifiedDirectory<'a> {
    /// Supply an independently trusted serving root and inclusive durable sequence floor.
    pub fn verify(
        signature: &[u8],
        body: &'a [u8],
        root: &RootPin,
        min_sequence: u64,
    ) -> Result<Self, Error> {
        let h: &[u8; DIRECTORY_HEADER_LEN] = signature.try_into().map_err(|_| Error::Length)?;
        if &h[..4] != DIRECTORY_MAGIC || h[4] != 0 {
            return Err(Error::Unsupported);
        }
        if h[5] != 0 || h[52..64] != [0; 12] {
            return Err(Error::InvalidHeader);
        }
        if body.len() > MAX_BODY {
            return Err(Error::Limit);
        }
        if h[48..52] != u32::try_from(body.len()).map_err(|_| Error::Limit)?.to_le_bytes() {
            return Err(Error::Length);
        }
        if h[16..32] != root.domain.0 {
            return Err(Error::DomainMismatch);
        }
        if &h[32..48] != root.key.issuer_id.as_bytes()
            || h[6..8] != root.key.kid.get().to_le_bytes()
        {
            return Err(Error::IssuerMismatch);
        }
        if !DalekEd25519.verify_strict(
            &root.key.ed25519_pub,
            LABEL,
            &h[..TBS],
            h[TBS..].try_into().unwrap(),
        ) {
            return Err(Error::Signature);
        }
        let sequence = u64::from_le_bytes(h[8..16].try_into().unwrap());
        if sequence == 0 {
            return Err(Error::InvalidHeader);
        }
        if sequence < min_sequence {
            return Err(Error::Stale);
        }
        let digest = blake3_hash(body);
        if h[64..96] != digest {
            return Err(Error::BodyDigest);
        }
        Ok(Self { root: *root, sequence, digest, rows: Rows::parse(body)? })
    }

    pub fn root(&self) -> &RootPin {
        &self.root
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn digest(&self) -> &[u8; 32] {
        &self.digest
    }

    pub fn user_name(&self, uid: Uid) -> Option<&'a str> {
        let i = self.rows.users.binary_search_by_key(&uid, |row| row.0).ok()?;
        Some(self.rows.users[i].1)
    }

    /// All serving group labels in strictly increasing numeric GID order.
    pub fn groups(&self) -> &[(Gid, &'a str)] {
        &self.rows.groups
    }
}
