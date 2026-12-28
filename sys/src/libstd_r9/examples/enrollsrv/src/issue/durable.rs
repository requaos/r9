//! Host enrollment owner. The private directories must be durable and protected from rollback.

use super::*;
use crypto::identity::MAX_CREDENTIAL_LEN;
use crypto::mac::blake3_hash;
use r9_identity_store::Store;
use std::fs::{self, File};
use std::io::{self, Read, Write};
#[cfg(not(target_os = "r9"))]
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
#[cfg(target_os = "r9")]
use std::os::r9::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

#[cfg(not(target_os = "r9"))]
fn file_identity(meta: &fs::Metadata) -> (u64, u64) {
    (meta.dev(), meta.ino())
}

#[cfg(target_os = "r9")]
fn file_identity(meta: &fs::Metadata) -> (u64, u64) {
    (u64::from(meta.dev()), meta.qid().path)
}

mod delivery;
pub use delivery::{ExpiryRoute, MAX_BATCH_BYTES, RouteRole};
pub mod wire;

#[cfg(test)]
mod tests;

const MAX_STATE: usize = 64 << 20;

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Storage(e)
    }
}

struct Directory {
    path: PathBuf,
    handle: File,
}

impl Directory {
    fn create(path: &Path) -> Result<Self, Error> {
        fs::DirBuilder::new().mode(0o700).create(path)?;
        let dir = Self::open(path)?;
        File::open(dir.path.parent().ok_or(Error::InvalidStore)?)?.sync_all()?;
        Ok(dir)
    }

    fn open(path: &Path) -> Result<Self, Error> {
        if !path.symlink_metadata()?.is_dir() {
            return Err(Error::InvalidStore);
        }
        let path = path.canonicalize()?;
        let dir = Self { handle: File::open(&path)?, path };
        dir.check()?;
        Ok(dir)
    }

    fn check(&self) -> Result<(), Error> {
        let held = self.handle.metadata()?;
        let entry = self.path.symlink_metadata()?;
        if !entry.is_dir()
            || entry.mode() & 0o077 != 0
            || file_identity(&held) != file_identity(&entry)
        {
            return Err(Error::InvalidStore);
        }
        Ok(())
    }

    fn read(&self, name: &str, max: usize) -> Result<Vec<u8>, Error> {
        self.check()?;
        let path = self.path.join(name);
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || meta.len() > max as u64 {
            return Err(Error::InvalidStore);
        }
        let mut bytes = Vec::new();
        File::open(path)?.take(max as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() != meta.len() as usize {
            return Err(Error::InvalidStore);
        }
        Ok(bytes)
    }
}

/// All gateways for a domain share one permanent namespace, independent of activation GC.
pub struct TicketBook {
    dir: Directory,
    domain: Domain,
    namespace: [u8; 16],
}

impl TicketBook {
    pub fn create(path: &Path, domain: Domain) -> Result<Self, Error> {
        let dir = Directory::create(path)?;
        let mut namespace = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut namespace)?;
        let mut marker = File::create_new(dir.path.join("domain"))?;
        marker.write_all(&domain.0)?;
        marker.write_all(&namespace)?;
        marker.sync_all()?;
        dir.handle.sync_all()?;
        Ok(Self { dir, domain, namespace })
    }

    pub fn open(path: &Path, domain: Domain) -> Result<Self, Error> {
        let dir = Directory::open(path)?;
        let marker = dir.read("domain", 32)?;
        if marker.len() != 32 || marker[..16] != domain.0 {
            return Err(Error::InvalidStore);
        }
        Ok(Self { dir, domain, namespace: marker[16..].try_into().unwrap() })
    }
}

impl SpentTickets for TicketBook {
    fn consume(&mut self, domain: Domain, id: [u8; 16]) -> bool {
        if domain != self.domain || self.dir.check().is_err() {
            return false;
        }
        // A failed sync never releases a reservation, even when the caller sees a refusal.
        File::create_new(self.dir.path.join(domctl::hex_encode(&id)))
            .and_then(|marker| marker.sync_all())
            .and_then(|_| self.dir.handle.sync_all())
            .is_ok()
    }
}

/// One gateway, one writer. No decision is returned after an uncertain commit.
pub struct Owner {
    publication: Store,
    dir: Directory,
    tickets: TicketBook,
    claims: Claims,
    fenced: bool,
    previous: Option<[u8; 32]>,
}

impl Owner {
    pub fn create(
        path: &Path,
        tickets: TicketBook,
        claims: Claims,
        publication: Store,
    ) -> Result<Self, Error> {
        let mut owner = Self::acquire(Directory::create(path)?, tickets, claims, publication)?;
        owner.commit()?;
        Ok(owner)
    }

    pub fn open(
        path: &Path,
        tickets: TicketBook,
        claims: Claims,
        publication: Store,
    ) -> Result<Self, Error> {
        let mut owner = Self::acquire(Directory::open(path)?, tickets, claims, publication)?;
        let bytes = owner.dir.read("state", MAX_STATE)?;
        owner.restore(&bytes)?;
        owner.previous = Some(blake3_hash(&bytes));
        owner.dir.handle.sync_all()?;
        Ok(owner)
    }

    fn acquire(
        dir: Directory,
        tickets: TicketBook,
        claims: Claims,
        publication: Store,
    ) -> Result<Self, Error> {
        if !claims.members.is_empty() || tickets.domain != claims.pin.domain {
            return Err(Error::InvalidStore);
        }
        dir.handle.try_lock().map_err(|_| Error::Fenced)?;
        Ok(Self { dir, tickets, claims, publication, fenced: false, previous: None })
    }

    pub fn publication(&self) -> &Store {
        &self.publication
    }

    fn ready(&self) -> Result<(), Error> {
        if self.fenced {
            return Err(Error::Fenced);
        }
        self.dir.check()
    }

    fn current(&self, snapshot: &Snapshot) -> Result<u64, Error> {
        self.ready()?;
        let key = &self.claims.gateway.leaf().fields.static_x25519_pub;
        let now = pinned(snapshot, &self.claims.pin, key)?.now_unix;
        let current = self
            .publication
            .with_crl(now, |_, floor| (floor.signer, floor.digest, floor.published_unix))
            .map_err(|_| Error::Snapshot)?;
        if current != snapshot.publication() {
            return Err(Error::Snapshot);
        }
        Ok(now)
    }

    pub fn claim(
        &mut self,
        snapshot: &Snapshot,
        writer: &mut Writer<'_>,
        order: Order<'_>,
        approval: &[u8; 64],
        request: &[u8],
    ) -> Result<Vec<u8>, Error> {
        self.current(snapshot)?;
        let reply =
            self.claims.prepare(snapshot, writer, order, approval, request, &mut self.tickets)?;
        self.commit()?;
        // A slow sync cannot extend either the invitation or proof deadline.
        if !(reply.checked_at..reply.valid_until).contains(&self.current(snapshot)?) {
            return Err(Error::Expired);
        }
        Ok(reply.bytes)
    }

    pub fn confirm(&mut self, snapshot: &Snapshot, record: &[u8]) -> Result<Outcome, Error> {
        self.current(snapshot)?;
        let result = self.claims.confirm(snapshot, record);
        if matches!(result, Ok(Outcome::Activated(_)) | Err(Error::Expired)) {
            self.commit()?;
        }
        self.current(snapshot)?;
        result
    }

    pub fn active(
        &self,
        snapshot: &Snapshot,
        reference: CertificateRef,
    ) -> Result<VerifiedCredential<'_>, Error> {
        self.current(snapshot)?;
        let verified = self.claims.active(snapshot, reference)?;
        self.current(snapshot)?;
        Ok(verified)
    }

    pub fn expired(&mut self, now: u64) -> Result<Vec<CertificateRef>, Error> {
        self.ready()?;
        let changed = self
            .claims
            .members
            .values()
            .any(|m| matches!(m.state, State::Pending { deadline } if now >= deadline));
        let outbox = self.claims.expired(now);
        if changed {
            self.commit()?;
        }
        Ok(outbox)
    }

    pub fn reconcile(&mut self, snapshot: &Snapshot) -> Result<(), Error> {
        self.current(snapshot)?;
        let count = self.claims.members.len();
        self.claims.reconcile(snapshot)?;
        if self.claims.members.len() != count {
            self.commit()?;
        }
        Ok(())
    }

    fn key(&self) -> Result<Zeroizing<[u8; 32]>, Error> {
        let pin = self.claims.pin;
        let mut binding = wire::CLAIM_BINDING_LABEL.to_vec();
        binding.extend_from_slice(&self.tickets.namespace);
        binding.extend_from_slice(&pin.domain.0);
        binding.extend_from_slice(pin.key.issuer_id.as_bytes());
        binding.extend_from_slice(&pin.key.kid.get().to_le_bytes());
        binding.extend_from_slice(&pin.key.ed25519_pub);
        binding.extend_from_slice(&blake3_hash(&self.claims.gateway.to_bytes()?));
        Ok(Zeroizing::new(blake3_keyed(&self.claims.notify, &binding)))
    }

    fn commit(&mut self) -> Result<(), Error> {
        self.fenced = true;
        self.dir.check()?;
        if let Some(previous) = self.previous
            && blake3_hash(&self.dir.read("state", MAX_STATE)?) != previous
        {
            return Err(Error::InvalidStore);
        }
        let mut bytes = wire::CLAIM_MAGIC.to_vec();
        for member in self.claims.members.values() {
            let (tag, deadline) = match member.state {
                State::Pending { deadline } => (1, deadline),
                State::Active => (2, 0),
                State::AwaitingRevocation => (3, 0),
            };
            let credential = member.credential.to_bytes()?;
            if bytes.len() + 13 + credential.len() + 32 > MAX_STATE {
                return Err(Error::Capacity);
            }
            bytes.push(tag);
            bytes.extend_from_slice(&deadline.to_le_bytes());
            bytes.extend_from_slice(&(credential.len() as u32).to_le_bytes());
            bytes.extend_from_slice(&credential);
        }
        bytes.extend_from_slice(&blake3_keyed(&*self.key()?, &bytes));
        let temp = self.dir.path.join("state.new");
        match fs::remove_file(&temp) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            result => result?,
        }
        let mut file = File::create_new(&temp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(temp, self.dir.path.join("state"))?;
        self.dir.handle.sync_all()?;
        self.previous = Some(blake3_hash(&bytes));
        self.fenced = false;
        Ok(())
    }

    fn restore(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() < 40 || !bytes.starts_with(wire::CLAIM_MAGIC) {
            return Err(Error::InvalidStore);
        }
        let (data, mac) = bytes.split_at(bytes.len() - 32);
        verify_keyed(&*self.key()?, data, mac).map_err(|_| Error::InvalidStore)?;
        let mut rest = &data[8..];
        let mut last = None;
        while !rest.is_empty() {
            if self.claims.members.len() >= self.claims.capacity {
                return Err(Error::Capacity);
            }
            let (header, tail) = rest.split_at_checked(13).ok_or(Error::InvalidStore)?;
            let deadline = u64::from_le_bytes(header[1..9].try_into().unwrap());
            let state = match (header[0], deadline) {
                (1, 1..) => State::Pending { deadline },
                (2, 0) => State::Active,
                (3, 0) => State::AwaitingRevocation,
                _ => return Err(Error::InvalidStore),
            };
            let len = u32::from_le_bytes(header[9..].try_into().unwrap()) as usize;
            if len > MAX_CREDENTIAL_LEN {
                return Err(Error::InvalidStore);
            }
            let (raw, next) = tail.split_at_checked(len).ok_or(Error::InvalidStore)?;
            let credential = ParsedCredential::from_bytes(raw)?;
            let leaf = credential.leaf().fields;
            if leaf.reference.domain != self.claims.pin.domain
                || !matches!(leaf.subject, Subject::User(_))
                || last.is_some_and(|r| r >= leaf.reference)
            {
                return Err(Error::InvalidStore);
            }
            last = Some(leaf.reference);
            self.claims.members.insert(leaf.reference, Member { credential, state });
            rest = next;
        }
        Ok(())
    }
}
