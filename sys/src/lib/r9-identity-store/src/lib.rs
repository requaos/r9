//! Signed membership and revocation decisions, with optional Unix host publication.
//! See IS4-PUBLICATION.md for the trusted clock, checkpoint and filesystem contract.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]
#![cfg_attr(not(feature = "host"), no_std)]

extern crate alloc;
use alloc::vec;

mod current;
pub use current::{Authorized, Current, Source};
mod witness;
#[cfg(feature = "host")]
pub use witness::Witness;
pub use witness::{RECEIPT_LEN, verify_receipt};
#[cfg(feature = "host")]
mod storage;

#[cfg(all(test, feature = "host"))]
mod tests;

#[cfg(feature = "host")]
use crypto::identity::MAX_CRL_LEN;
use crypto::identity::directory::{self, VerifiedDirectory};
use crypto::identity::{CrlError, CrlFields, CrlState, FreshCrl, RootPin, VerifiedCrl};
use crypto::mac::{Blake3, blake3_hash};
pub use r9_rbac::membership::PolicyLimits;
use r9_rbac::membership::{self, GroupPolicy};
#[cfg(feature = "host")]
use std::{
    path::Path,
    sync::{Mutex, RwLock},
};
#[cfg(feature = "host")]
use storage::{CRL, Directory, PAIR};

pub type Digest = [u8; 32];
pub type Result<T> = core::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    #[cfg(feature = "host")]
    Io(std::io::Error),
    Busy,
    Corrupt,
    Fenced,
    Limit,
    Pin,
    Rollback,
    Conflict,
    Unwitnessed,
    NoPair,
    Credential(crypto::identity::CredentialError),
    Directory(directory::Error),
    Policy(membership::Error),
    Crl(CrlError),
}

#[cfg(feature = "host")]
impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<CrlError> for Error {
    fn from(e: CrlError) -> Self {
        Self::Crl(e)
    }
}

/// Exact input bytes; the detached signature is part of directory identity.
#[derive(Clone, Copy)]
pub struct Pair<'a> {
    pub signature: &'a [u8],
    pub users: &'a [u8],
    pub policy: &'a [u8],
}

#[derive(Clone, Copy)]
pub struct Publication<'a> {
    pub crl: &'a [u8],
    /// Trusted source publication time. Never substitute a cache read time.
    pub published_unix: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PairFloor {
    pub signer: RootPin,
    pub directory_sequence: u64,
    pub signature_digest: Digest,
    pub users_digest: Digest,
    pub policy_sequence: u64,
    pub policy_digest: Digest,
    pub issued_epoch: u16,
    pub min_valid_epoch: u16,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CrlFloor {
    pub signer: RootPin,
    pub fields: CrlFields,
    pub digest: Digest,
    pub published_unix: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PinHistory {
    pub count: u16,
    pub digest: Digest,
}

/// Persist independently and monotonically before relying on either stream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Checkpoint {
    pub pins: PinHistory,
    pub pair: Option<PairFloor>,
    pub crl: CrlFloor,
}

/// One decision. The origin needs its own current CRL if it is foreign.
pub struct Snapshot<'a> {
    pub directory: VerifiedDirectory<'a>,
    pub policy: GroupPolicy<'a>,
    pub crl: FreshCrl<'a>,
    pub floor: PairFloor,
    pub crl_floor: CrlFloor,
}

#[cfg(feature = "host")]
struct Membership {
    record: Digest,
    bytes: Vec<u8>,
    floor: Option<PairFloor>,
}

#[cfg(feature = "host")]
struct Revocation {
    record: Digest,
    state: CrlState,
    floor: CrlFloor,
}

/// Share this handle. Lock order is membership then revocation; CRL writers
/// never acquire the membership lock, including during recovery from staleness.
#[cfg(feature = "host")]
pub struct Store {
    directory: Directory,
    active: RootPin,
    pins: PinHistory,
    limits: PolicyLimits,
    pair: RwLock<Membership>,
    crl: RwLock<Revocation>,
    refresh: Mutex<()>,
}

#[cfg(feature = "host")]
impl Store {
    /// First provision only. Start with a fresh list; deny membership until the first pair.
    pub fn create(
        path: impl AsRef<Path>,
        active: RootPin,
        limits: PolicyLimits,
        initial: Publication<'_>,
        now_unix: u64,
    ) -> Result<Self> {
        let limit = pair_limit(limits)?;
        let pins = PinHistory::of(&[active])?;
        let (verified, floor) = initial.verify(active)?;
        let mut state = CrlState::default();
        state.publish(verified, now_unix)?;
        let directory = Directory::acquire(path.as_ref(), true)?;
        let record =
            directory.commit(CRL, None, initial.published_unix, initial.crl, MAX_CRL_LEN)?;
        let crl = RwLock::new(Revocation { record, state, floor });
        let record = directory.commit(PAIR, None, 0, &[], limit)?;
        let pair = RwLock::new(Membership { record, bytes: Vec::new(), floor: None });
        Ok(Self { directory, active, pins, limits, pair, crl, refresh: Mutex::new(()) })
    }

    /// `pins` is an authenticated history, oldest first. Only the last pin may
    /// admit updates. `expected` is the caller's independent inclusive floor.
    pub fn open(
        path: impl AsRef<Path>,
        pins: &[RootPin],
        limits: PolicyLimits,
        expected: Checkpoint,
    ) -> Result<Self> {
        let active = *pins.last().ok_or(Error::Pin)?;
        let prefix = pins.get(..usize::from(expected.pins.count)).ok_or(Error::Pin)?;
        if PinHistory::of(prefix)? != expected.pins {
            return Err(Error::Pin);
        }
        let history = PinHistory::of(pins)?;
        pair_limit(limits)?;
        let directory = Directory::acquire(path.as_ref(), false)?;
        let list = directory.recover(CRL, limits)?;
        let signer = select(pins, &list.bytes, 12, Some(expected.crl.signer))?;
        let source = Publication { crl: &list.bytes, published_unix: list.published_unix };
        let (verified, floor) = source.verify(signer)?;
        floor.check(expected.crl)?;
        let state = CrlState::restore(verified);
        let crl = RwLock::new(Revocation { record: list.digest, state, floor });

        let image = directory.recover(PAIR, limits)?;
        if image.published_unix != 0 {
            return Err(Error::Corrupt);
        }
        let pair_floor = if image.bytes.is_empty() {
            if expected.pair.is_some() {
                return Err(Error::Rollback);
            }
            None
        } else {
            let pair = Pair::split(&image.bytes)?;
            let signer = select(pins, pair.signature, 6, expected.pair.map(|p| p.signer))?;
            Some(pair.admit(signer, floor.fields.current_epoch, limits, expected.pair)?)
        };
        directory.finish(CRL, &list)?;
        directory.finish(PAIR, &image)?;
        let pair =
            RwLock::new(Membership { record: image.digest, bytes: image.bytes, floor: pair_floor });
        Ok(Self { directory, active, pins: history, limits, pair, crl, refresh: Mutex::new(()) })
    }

    pub fn checkpoint(&self) -> Result<Checkpoint> {
        let pair = self.pair.read().map_err(|_| Error::Fenced)?;
        let crl = self.crl.read().map_err(|_| Error::Fenced)?;
        self.directory.check()?;
        Ok(Checkpoint { pins: self.pins, pair: pair.floor, crl: crl.floor })
    }

    /// Compile outside the store. The policy and detached directory move together.
    pub fn publish_pair(&self, input: Pair<'_>, now_unix: u64) -> Result<PairFloor> {
        let mut old = self.pair.write().map_err(|_| Error::Fenced)?;
        let epoch = self.with_crl(now_unix, |crl, _| crl.fields().current_epoch)?;
        let floor = input.admit(self.active, epoch, self.limits, old.floor)?;
        let limit = pair_limit(self.limits)?;
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(input.signature.len() + input.users.len() + input.policy.len())
            .map_err(|_| Error::Limit)?;
        bytes.extend_from_slice(input.signature);
        bytes.extend_from_slice(input.users);
        bytes.extend_from_slice(input.policy);
        let record = self.directory.commit(PAIR, Some(old.record), 0, &bytes, limit)?;
        *old = Membership { record, bytes, floor: Some(floor) };
        Ok(floor)
    }

    /// Refresh from the authoritative source, even with no pair or an expired old list.
    pub fn publish_crl(&self, input: Publication<'_>, now_unix: u64) -> Result<CrlFloor> {
        let _writer = self.refresh.lock().map_err(|_| Error::Fenced)?;
        self.install_crl(input, now_unix)
    }

    /// Authority only. Consume authorized expiry requests against the exact
    /// witnessed list. Duplicate delivery returns the original bytes and timestamp.
    pub fn revoke_certificates(
        &self,
        expected: CrlFloor,
        references: &[crypto::identity::CertificateRef],
        seed: &[u8; 32],
        now_unix: u64,
    ) -> Result<(CrlFloor, Vec<u8>)> {
        let _writer = self.refresh.lock().map_err(|_| Error::Fenced)?;
        if expected.signer != self.active || self.with_crl(now_unix, |_, floor| floor)? != expected
        {
            return Err(Error::Unwitnessed);
        }
        let old = self.directory.recover(CRL, self.limits)?;
        let input = Publication { crl: &old.bytes, published_unix: old.published_unix };
        let (list, floor) = input.verify(self.active)?;
        if floor != expected {
            return Err(Error::Unwitnessed);
        }
        let Some(bytes) = list.revoke_certificates(references, seed)? else {
            return Ok((floor, old.bytes));
        };
        let next =
            self.install_crl(Publication { crl: &bytes, published_unix: now_unix }, now_unix)?;
        Ok((next, bytes))
    }

    fn install_crl(&self, input: Publication<'_>, now_unix: u64) -> Result<CrlFloor> {
        self.directory.check()?;
        let (verified, floor) = input.verify(self.active)?;
        let mut old = self.crl.write().map_err(|_| Error::Fenced)?;
        floor.check(old.floor)?;
        // No reader can see the swap until commit; an uncertain commit fences all use.
        old.state.publish(verified, now_unix)?;
        old.record = self.directory.commit(
            CRL,
            Some(old.record),
            input.published_unix,
            input.crl,
            MAX_CRL_LEN,
        )?;
        old.floor = floor;
        Ok(floor)
    }

    /// Callbacks run under read locks. Keep them short and do not reenter the store.
    pub fn with_crl<T>(
        &self,
        now_unix: u64,
        f: impl FnOnce(FreshCrl<'_>, CrlFloor) -> T,
    ) -> Result<T> {
        let crl = self.crl.read().map_err(|_| Error::Fenced)?;
        self.directory.check()?;
        Ok(f(crl.state.fresh(now_unix)?, crl.floor))
    }

    /// Verify borrowed indexes before locking revocations. The signed CRL
    /// epoch can only advance since this pair's admission.
    pub fn with_snapshot<T>(&self, now_unix: u64, f: impl FnOnce(Snapshot<'_>) -> T) -> Result<T> {
        let pair = self.pair.read().map_err(|_| Error::Fenced)?;
        let epoch = self.with_crl(now_unix, |crl, _| crl.fields().current_epoch)?;
        let floor = pair.floor.ok_or(Error::NoPair)?;
        let (directory, policy) =
            Pair::split(&pair.bytes)?.verify(floor.signer, epoch, self.limits, Some(floor))?;
        self.with_crl(now_unix, |crl, crl_floor| {
            f(Snapshot { directory, policy, crl, floor, crl_floor })
        })
    }
}

#[cfg(feature = "host")]
fn pair_limit(limits: PolicyLimits) -> Result<usize> {
    limits.image_bytes.checked_add(directory::HEADER_LEN + directory::MAX_BODY).ok_or(Error::Limit)
}

#[cfg(feature = "host")]
fn users_len(signature: &[u8; directory::HEADER_LEN]) -> usize {
    u32::from_le_bytes(signature[48..52].try_into().unwrap()) as usize
}

impl<'a> Pair<'a> {
    #[cfg(feature = "host")]
    fn split(bytes: &'a [u8]) -> Result<Self> {
        let (signature, rest) =
            bytes.split_first_chunk::<{ directory::HEADER_LEN }>().ok_or(Error::Corrupt)?;
        let size = users_len(signature);
        let (users, policy) = rest.split_at_checked(size).ok_or(Error::Corrupt)?;
        Ok(Self { signature, users, policy })
    }

    fn verify(
        self,
        signer: RootPin,
        epoch: u16,
        limits: PolicyLimits,
        old: Option<PairFloor>,
    ) -> Result<(VerifiedDirectory<'a>, GroupPolicy<'a>)> {
        let directory = VerifiedDirectory::verify(
            self.signature,
            self.users,
            &signer,
            old.map_or(1, |p| p.directory_sequence),
        )
        .map_err(Error::Directory)?;
        let policy = GroupPolicy::verify(
            self.policy,
            &directory,
            epoch,
            old.map_or(1, |p| p.policy_sequence.max(1)),
            limits,
        )
        .map_err(Error::Policy)?;
        Ok((directory, policy))
    }

    #[cfg(feature = "host")]
    fn admit(
        self,
        signer: RootPin,
        epoch: u16,
        limits: PolicyLimits,
        old: Option<PairFloor>,
    ) -> Result<PairFloor> {
        let (directory, policy) = self.verify(signer, epoch, limits, old)?;
        let floor = self.floor(&directory, &policy);
        if let Some(old) = old {
            floor.check(old)?;
        }
        Ok(floor)
    }

    fn floor(self, directory: &VerifiedDirectory<'_>, policy: &GroupPolicy<'_>) -> PairFloor {
        PairFloor {
            signer: *directory.root(),
            directory_sequence: directory.sequence(),
            signature_digest: blake3_hash(self.signature),
            users_digest: *directory.digest(),
            policy_sequence: policy.sequence(),
            policy_digest: blake3_hash(self.policy),
            issued_epoch: le16(&self.policy[24..26]),
            min_valid_epoch: le16(&self.policy[26..28]),
        }
    }
}

impl PairFloor {
    fn check(self, old: Self) -> Result<()> {
        if self.directory_sequence < old.directory_sequence
            || self.policy_sequence < old.policy_sequence
            || self.issued_epoch < old.issued_epoch
            || self.min_valid_epoch < old.min_valid_epoch
        {
            return Err(Error::Rollback);
        }
        if (self.policy_sequence == old.policy_sequence && self != old)
            || (self.directory_sequence == old.directory_sequence
                && (self.signature_digest != old.signature_digest
                    || self.users_digest != old.users_digest))
        {
            return Err(Error::Conflict);
        }
        Ok(())
    }
}

impl Publication<'_> {
    fn verify(self, signer: RootPin) -> Result<(VerifiedCrl, CrlFloor)> {
        let verified = VerifiedCrl::verify(self.crl, &signer, self.published_unix)?;
        let floor = CrlFloor {
            signer,
            fields: verified.fields(),
            digest: blake3_hash(self.crl),
            published_unix: self.published_unix,
        };
        Ok((verified, floor))
    }
}

impl CrlFloor {
    fn check(self, old: Self) -> Result<()> {
        if self.fields.seq < old.fields.seq
            || self.fields.min_valid_epoch < old.fields.min_valid_epoch
            || self.fields.current_epoch < old.fields.current_epoch
            || self.published_unix < old.published_unix
        {
            return Err(Error::Rollback);
        }
        if self.fields.seq == old.fields.seq
            && (self.digest != old.digest || self.signer != old.signer)
        {
            return Err(Error::Conflict);
        }
        Ok(())
    }
}

impl PinHistory {
    fn of(pins: &[RootPin]) -> Result<Self> {
        let first = pins.first().ok_or(Error::Pin)?;
        let count = u16::try_from(pins.len()).map_err(|_| Error::Pin)?;
        let mut hash = Blake3::new();
        hash.update(b"r9 publication pins\0");
        hash.update(&first.domain.0);
        hash.update(first.key.issuer_id.as_bytes());
        let mut seen = vec![false; usize::from(u16::MAX) + 1];
        for pin in pins {
            if pin.domain != first.domain
                || pin.key.issuer_id != first.key.issuer_id
                || pin.key.ed25519_pub == [0; 32]
                || core::mem::replace(&mut seen[usize::from(pin.key.kid.get())], true)
            {
                return Err(Error::Pin);
            }
            hash.update(&pin.key.kid.get().to_le_bytes());
            hash.update(&pin.key.ed25519_pub);
        }
        Ok(Self { count, digest: hash.finalize() })
    }
}

fn le16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes(bytes.try_into().unwrap())
}

#[cfg(feature = "host")]
fn select(
    pins: &[RootPin],
    wire: &[u8],
    offset: usize,
    previous: Option<RootPin>,
) -> Result<RootPin> {
    let kid = le16(wire.get(offset..offset + 2).ok_or(Error::Corrupt)?);
    let start = match previous {
        Some(pin) => pins.iter().position(|p| *p == pin).ok_or(Error::Pin)?,
        None => 0,
    };
    pins[start..].iter().find(|p| p.key.kid.get() == kid).copied().ok_or(Error::Pin)
}
