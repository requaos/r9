use super::{Binding, Error, IssuerId, Record, Result};
use crypto::mac::blake3_hash;
use std::fmt::Write as _;
use std::fs::{self, File, TryLockError};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

const LEDGER: &str = "ledger";
const FLOOR: &str = "floor";

pub(super) struct Directory {
    path: PathBuf,
    lock: File,
}

impl Directory {
    fn acquire(root: &Path, issuer: IssuerId, create: bool) -> Result<Self> {
        if issuer.issuer_id == [0; 16] {
            return Err(Error::InvalidIssuer);
        }
        let mut name = String::with_capacity(65);
        for byte in issuer.domain {
            write!(name, "{byte:02x}").unwrap();
        }
        name.push('-');
        for byte in issuer.issuer_id {
            write!(name, "{byte:02x}").unwrap();
        }
        let root = root.canonicalize()?;
        let path = root.join(name);
        if create {
            match fs::create_dir(&path) {
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                    return Err(Error::AlreadyRegistered);
                }
                result => result?,
            }
            File::open(root)?.sync_all()?;
        }
        if !path.symlink_metadata()?.is_dir() {
            return Err(Error::Corrupt);
        }
        // The directory is permanent; neither replaceable file is a lock target.
        let lock = File::open(&path)?;
        match lock.try_lock() {
            Ok(()) => Ok(Self { path, lock }),
            Err(TryLockError::WouldBlock) => Err(Error::Busy),
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }

    pub(super) fn create(root: &Path, record: &Record) -> Result<Self> {
        let directory = Self::acquire(root, record.issuer, true)?;
        directory.publish(record)?;
        Ok(directory)
    }

    pub(super) fn recover(root: &Path, issuer: IssuerId) -> Result<(Self, Record)> {
        let directory = Self::acquire(root, issuer, false)?;
        let ledger = directory.read(LEDGER, issuer)?;
        let floor = directory.read(FLOOR, issuer)?;
        // Finish a possibly interrupted directory sync before advancing the floor.
        directory.lock.sync_all()?;
        if ledger != floor {
            if !ledger.succeeds(&floor) {
                return Err(Error::Stale);
            }
            directory.replace(FLOOR, &ledger.encode())?;
        }
        Ok((directory, ledger))
    }

    pub(super) fn commit(&self, previous: &Record, next: &Record) -> Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let held = self.lock.metadata()?;
            let found = self.path.symlink_metadata()?;
            if (held.dev(), held.ino()) != (found.dev(), found.ino()) {
                return Err(Error::Stale);
            }
        }
        for name in [LEDGER, FLOOR] {
            if self.read(name, previous.issuer)? != *previous {
                return Err(Error::Stale);
            }
        }
        self.publish(next)
    }

    fn publish(&self, record: &Record) -> Result<()> {
        let bytes = record.encode();
        self.replace(LEDGER, &bytes)?;
        self.replace(FLOOR, &bytes)
    }

    fn replace(&self, name: &str, bytes: &[u8]) -> Result<()> {
        let staging = self.path.join(format!("{name}.new"));
        // Only the locked writer may discard an uncommitted staging file.
        match fs::remove_file(&staging) {
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            result => result?,
        }
        let mut file = File::create_new(&staging)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(staging, self.path.join(name))?;
        self.lock.sync_all()?;
        Ok(())
    }

    fn read(&self, name: &str, issuer: IssuerId) -> Result<Record> {
        let path = self.path.join(name);
        let meta = path.symlink_metadata()?;
        if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
            return Err(Error::Corrupt);
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        File::open(path)?.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        Record::decode(&bytes, issuer)
    }
}

const MAGIC: &[u8; 8] = b"R9ISSU\0\0";
const HEADER: usize = 52;
const ENTRY: usize = 34;
const DIGEST: usize = 32;
const MAX_BYTES: usize = HEADER + ENTRY * u16::MAX as usize + DIGEST;

impl Record {
    // At most one unacknowledged transition can separate the two durable copies.
    fn succeeds(&self, old: &Self) -> bool {
        if old.retired {
            return false;
        }
        if self.bindings == old.bindings {
            return if self.retired {
                self.last_reserved == old.last_reserved
            } else {
                self.last_reserved > old.last_reserved
            };
        }
        !self.retired
            && self.last_reserved == old.last_reserved
            && self.bindings.len() == old.bindings.len() + 1
            && self.bindings.starts_with(&old.bindings)
    }

    fn encode(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(HEADER + ENTRY * self.bindings.len() + DIGEST);
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&self.issuer.domain);
        bytes.extend_from_slice(&self.issuer.issuer_id);
        bytes.extend_from_slice(&self.last_reserved.to_le_bytes());
        bytes.extend_from_slice(&u16::try_from(self.bindings.len()).unwrap().to_le_bytes());
        bytes.extend_from_slice(&[u8::from(self.retired), 0]);
        for key in &self.bindings {
            bytes.extend_from_slice(&key.kid.to_le_bytes());
            bytes.extend_from_slice(&key.public_key);
        }
        bytes.extend_from_slice(&blake3_hash(&bytes));
        bytes
    }

    fn decode(bytes: &[u8], issuer: IssuerId) -> Result<Self> {
        if bytes.len() < HEADER + DIGEST || &bytes[..8] != MAGIC {
            return Err(Error::Corrupt);
        }
        let count = usize::from(u16::from_le_bytes([bytes[48], bytes[49]]));
        let end = HEADER + ENTRY * count;
        if count == 0
            || bytes.len() != end + DIGEST
            || bytes[50] > 1
            || bytes[51] != 0
            || bytes[8..24] != issuer.domain
            || bytes[24..40] != issuer.issuer_id
            || blake3_hash(&bytes[..end]) != bytes[end..]
        {
            return Err(Error::Corrupt);
        }
        let mut seen = vec![false; usize::from(u16::MAX) + 1];
        let mut bindings = Vec::with_capacity(count);
        for chunk in bytes[HEADER..end].chunks_exact(ENTRY) {
            let binding = Binding {
                kid: u16::from_le_bytes([chunk[0], chunk[1]]),
                public_key: chunk[2..].try_into().unwrap(),
            };
            binding.validate().map_err(|_| Error::Corrupt)?;
            if std::mem::replace(&mut seen[usize::from(binding.kid)], true) {
                return Err(Error::Corrupt);
            }
            bindings.push(binding);
        }
        Ok(Self {
            issuer,
            bindings,
            last_reserved: u64::from_le_bytes(bytes[40..48].try_into().unwrap()),
            retired: bytes[50] == 1,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_nonzero_kids_fit_once_and_exhaust_without_wrap() {
        let issuer = IssuerId { domain: [0; 16], issuer_id: [1; 16] };
        let mut record = Record {
            issuer,
            bindings: (1..=u16::MAX).map(|kid| Binding { kid, public_key: [1; 32] }).collect(),
            last_reserved: 42,
            retired: false,
        };
        let bytes = record.encode();
        assert_eq!(bytes.len(), MAX_BYTES);
        assert_eq!(MAX_BYTES, 2_228_274);
        assert_eq!(&bytes[..8], b"R9ISSU\0\0");
        let mut decoded = Record::decode(&bytes, issuer).unwrap();
        assert!(matches!(decoded.install(record.bindings[0]), Err(Error::KeyExhausted)));
        assert_eq!(decoded, record);
        record.bindings[0].kid = 2;
        assert!(matches!(Record::decode(&record.encode(), issuer), Err(Error::Corrupt)));
    }

    fn reseal(bytes: &mut Vec<u8>) {
        let end = bytes.len() - DIGEST;
        let digest = blake3_hash(&bytes[..end]);
        bytes[end..].copy_from_slice(&digest);
    }

    #[test]
    fn old_magic_and_nonzero_reserved_or_retired_are_rejected() {
        let issuer = IssuerId { domain: [1; 16], issuer_id: [2; 16] };
        let record = Record {
            issuer,
            bindings: vec![Binding { kid: 1, public_key: [3; 32] }],
            last_reserved: 0,
            retired: false,
        };
        let canonical = record.encode();
        assert!(Record::decode(&canonical, issuer).is_ok());
        for bad in [
            {
                let mut bytes = canonical.clone();
                bytes[..8].copy_from_slice(b"R9ISSU01");
                reseal(&mut bytes);
                bytes
            },
            {
                let mut bytes = canonical.clone();
                bytes[51] = 1;
                reseal(&mut bytes);
                bytes
            },
            {
                let mut bytes = canonical.clone();
                bytes[50] = 2;
                reseal(&mut bytes);
                bytes
            },
        ] {
            assert!(matches!(Record::decode(&bad, issuer), Err(Error::Corrupt)));
        }
    }
}
