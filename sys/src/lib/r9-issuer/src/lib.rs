//! One durable serial namespace per issuer. See the README for the required
//! storage guarantees, trust boundary and recovery protocol.

#![forbid(unsafe_code)]

mod storage;

use crypto::identity::{AuthorityKey, CertificateRef, Domain, Serial};
use std::fmt;
use std::io;
use std::ops::RangeInclusive;
use std::path::Path;
use std::sync::Mutex;
use storage::Directory;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IssuerId {
    pub domain: [u8; 16],
    pub issuer_id: [u8; 16],
}

/// The caller authenticates the binding and validates the public key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Binding {
    pub kid: u16,
    pub public_key: [u8; 32],
}

impl Binding {
    fn validate(self) -> Result<()> {
        if self.kid == 0 || self.public_key == [0; 32] {
            return Err(Error::InvalidKey);
        }
        Ok(())
    }
}

/// On reopen, require this exact active binding and at least this watermark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub issuer: IssuerId,
    pub active: Binding,
    pub last_reserved: u64,
    pub retired: bool,
}

#[derive(Debug)]
pub struct Reservation {
    pub checkpoint: Checkpoint,
    pub serials: RangeInclusive<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    issuer: IssuerId,
    bindings: Vec<Binding>,
    last_reserved: u64,
    retired: bool,
}

impl Record {
    pub fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            issuer: self.issuer,
            active: *self.bindings.last().expect("nonempty binding history"),
            last_reserved: self.last_reserved,
            retired: self.retired,
        }
    }

    /// In installation order. Historical keys do not authorize new issuance.
    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    fn advance(&mut self, count: u64) -> Result<()> {
        self.last_reserved = self.last_reserved.checked_add(count).ok_or(Error::SerialExhausted)?;
        Ok(())
    }

    fn install(&mut self, next: Binding) -> Result<()> {
        next.validate()?;
        if self.bindings.len() == usize::from(u16::MAX) {
            return Err(Error::KeyExhausted);
        }
        if self.bindings.iter().any(|b| b.kid == next.kid) {
            return Err(Error::KeyInUse);
        }
        self.bindings.push(next);
        Ok(())
    }
}

/// Exclusive writer. Share one handle among request threads (e.g. via `Arc`).
pub struct Issuer {
    directory: Directory,
    current: Mutex<Option<Record>>,
}

impl Issuer {
    /// Only for a newly assigned ID. Never call this as a fallback from `open`.
    pub fn register(root: impl AsRef<Path>, issuer: IssuerId, first: Binding) -> Result<Self> {
        first.validate()?;
        let record = Record { issuer, bindings: vec![first], last_reserved: 0, retired: false };
        let directory = Directory::create(root.as_ref(), &record)?;
        Ok(Self::new(directory, record))
    }

    /// `expected` must come from a trusted source independent of this ledger.
    pub fn open(root: impl AsRef<Path>, expected: Checkpoint) -> Result<Self> {
        if expected.retired {
            return Err(Error::Retired);
        }
        expected.active.validate()?;
        let (directory, record) = Directory::recover(root.as_ref(), expected.issuer)?;
        if record.retired {
            return Err(Error::Retired);
        }
        if record.checkpoint().active != expected.active
            || record.last_reserved < expected.last_reserved
        {
            return Err(Error::Stale);
        }
        Ok(Self::new(directory, record))
    }

    /// Recover and inspect even retired records. This is not a trust anchor.
    pub fn inspect(root: impl AsRef<Path>, issuer: IssuerId) -> Result<Record> {
        Directory::recover(root.as_ref(), issuer).map(|(_, record)| record)
    }

    fn new(directory: Directory, record: Record) -> Self {
        Self { directory, current: Mutex::new(Some(record)) }
    }

    pub fn checkpoint(&self) -> Result<Checkpoint> {
        let current = self.current.lock().map_err(|_| Error::Fenced)?;
        Ok(current.as_ref().ok_or(Error::Fenced)?.checkpoint())
    }

    /// Reserve one full-width reference. Persist the returned checkpoint externally before use.
    pub fn reserve_certificate(
        &self,
        domain: Domain,
        key: AuthorityKey,
    ) -> Result<(CertificateRef, Checkpoint)> {
        let active = Binding { kid: key.kid.get(), public_key: key.ed25519_pub };
        let issuer = IssuerId { domain: domain.0, issuer_id: *key.issuer_id.as_bytes() };
        let checkpoint = self.update(active, |record| {
            if record.issuer != issuer {
                return Err(Error::InvalidIssuer);
            }
            record.advance(1)
        })?;
        let serial = Serial::new(checkpoint.last_reserved).map_err(|_| Error::Corrupt)?;
        Ok((CertificateRef { domain, issuer_id: key.issuer_id, serial }, checkpoint))
    }

    /// Burns the entire inclusive range before returning. Never recycle unused serials.
    pub fn reserve(&self, active: Binding, count: u64) -> Result<Reservation> {
        if count == 0 {
            return Err(Error::EmptyRange);
        }
        let checkpoint = self.update(active, |record| record.advance(count))?;
        let end = checkpoint.last_reserved;
        Ok(Reservation { checkpoint, serials: (end - count + 1)..=end })
    }

    /// Compare the old binding under the writer lock, then install an authenticated successor.
    pub fn rotate(&self, active: Binding, next: Binding) -> Result<Checkpoint> {
        self.update(active, |record| record.install(next))
    }

    /// Permanently stop issuance while retaining all bindings and the watermark.
    pub fn retire(&self, active: Binding) -> Result<Checkpoint> {
        self.update(active, |record| {
            record.retired = true;
            Ok(())
        })
    }

    fn update(
        &self,
        active: Binding,
        change: impl FnOnce(&mut Record) -> Result<()>,
    ) -> Result<Checkpoint> {
        let mut current = self.current.lock().map_err(|_| Error::Fenced)?;
        let record = current.as_ref().ok_or(Error::Fenced)?;
        if record.retired {
            return Err(Error::Retired);
        }
        if record.checkpoint().active != active {
            return Err(Error::Stale);
        }
        let mut next = record.clone();
        change(&mut next)?;
        // An I/O failure can mean either side of the commit. Fence until recovery.
        let previous = current.take().unwrap();
        self.directory.commit(&previous, &next)?;
        let checkpoint = next.checkpoint();
        *current = Some(next);
        Ok(checkpoint)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    InvalidIssuer,
    InvalidKey,
    AlreadyRegistered,
    Busy,
    Retired,
    KeyInUse,
    KeyExhausted,
    EmptyRange,
    SerialExhausted,
    Corrupt,
    Stale,
    Fenced,
    Io(io::Error),
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            other => write!(f, "issuer: {other:?}"),
        }
    }
}

impl std::error::Error for Error {}
