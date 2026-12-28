//! Explicit host-only publication in a durable, trusted directory with cooperating writers.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crypto::identity::CredentialError;
use crypto::key::{DalekEd25519, Ed25519Signer};

use super::{
    CrlState, Dh25519, Error, LoginVault, ParsedCredential, Principal, RootPin, Secret, X25519,
    companion_basename, read_companion,
};
use crate::vault::{DEFAULT_KDF, NONCE_LEN, Plaintext, SALT_LEN, seal};

pub const VAULT_NAME: &str = "mesh.vault";

#[derive(Debug, Eq, PartialEq)]
pub enum PublishError {
    Refused(Error),
    EmptyPassphrase,
    Cancelled,
    Busy,
    UnsafePath,
    Io(ErrorKind),
    /// The rename succeeded. Reconcile on disk before another attempt.
    CommitUncertain(ErrorKind),
}

impl From<std::io::Error> for PublishError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err.kind())
    }
}

/// In-memory only. Give the issuer just `public_key()`; drop to abandon the attempt.
pub struct PendingIdentity {
    secret: Secret,
}

impl PendingIdentity {
    pub fn generate() -> Result<Self, PublishError> {
        let mut secret = Secret::new();
        let mut rng = File::open("/dev/urandom")?;
        rng.read_exact(secret.private.as_mut())?;
        rng.read_exact(secret.sign.as_mut())?;
        if *secret.private == [0; 32]
            || *secret.sign == [0; 32]
            || secret.private == secret.sign
        {
            return Err(PublishError::Refused(Error::IdentityMismatch));
        }
        Ok(Self { secret })
    }

    pub fn public_key(&self) -> [u8; 32] {
        X25519.pubkey_from_secret(&self.secret.private)
    }

    pub fn beacon_public_key(&self) -> [u8; 32] {
        DalekEd25519.pubkey_from_seed(&self.secret.sign)
    }
}

pub struct Publication<'a> {
    pub directory: &'a Path,
    pub passphrase: &'a [u8],
    pub now_unix: u64,
    /// Set once to request cancellation. The final check precedes the commit rename.
    pub cancelled: &'a AtomicBool,
}

impl LoginVault {
    /// Borrow the same local authority and list for verification of both enrollment roles.
    pub fn enrollment_state(&self) -> (&str, &RootPin, &CrlState, u16) {
        (&self.domain, &self.root, &self.crl, self.epoch_floor)
    }

    /// Recheck the exact user chain against this pending key and current local trust.
    /// The enrollment caller must first verify the scan, SAS, bundle and gateway.
    /// Publication never changes the resident identity; unlock is a separate decision.
    pub fn provision(
        &self,
        pending: &PendingIdentity,
        user: &[u8],
        target: Publication<'_>,
    ) -> Result<(), PublishError> {
        if target.passphrase.is_empty() {
            return Err(PublishError::EmptyPassphrase);
        }
        if target.cancelled.load(Ordering::Acquire) {
            return Err(PublishError::Cancelled);
        }
        let credential = ParsedCredential::from_bytes(user)
            .map_err(|e| PublishError::Refused(Error::Credential(e)))?;
        let (verified, _, _) = self
            .verify(&credential, &pending.secret, target.now_unix)
            .map_err(PublishError::Refused)?;
        let Principal::User(_, uid) = verified.principal() else {
            return Err(PublishError::Refused(Error::IdentityMismatch));
        };
        let expected_sign = pending.beacon_public_key();
        if verified.leaf().fields.beacon_signing_pub() != Some(&expected_sign) {
            return Err(PublishError::Refused(Error::Credential(CredentialError::KeyBinding)));
        }
        let leaf = verified.leaf().fields.reference;
        publish(&target, user, |digest| {
            let mut salt = [0; SALT_LEN];
            let mut nonce = [0; NONCE_LEN];
            let mut rng = File::open("/dev/urandom")?;
            rng.read_exact(&mut salt)?;
            rng.read_exact(&mut nonce)?;
            let prefix = format!(
                "key proto=mesh_id dom={} uid={uid} issuer={} serial={} cred={digest} !priv=",
                self.domain, leaf.issuer_id, leaf.serial
            );
            // Reserve before appending private bytes; never format a secret into a String.
            let mut line = Plaintext(Vec::with_capacity(prefix.len() + 65 + 7 + 65));
            line.0.extend_from_slice(prefix.as_bytes());
            append_hex(&mut line.0, pending.secret.private.as_ref().as_slice());
            line.0.extend_from_slice(b" !sign=");
            append_hex(&mut line.0, pending.secret.sign.as_ref().as_slice());
            line.0.push(b'\n');
            seal(target.passphrase, line.bytes(), DEFAULT_KDF, salt, nonce)
                .map_err(|e| PublishError::Refused(Error::Vault(e)))
        })
    }
}

fn append_hex(out: &mut Vec<u8>, bytes: &[u8]) {
    let hex = b"0123456789abcdef";
    for &byte in bytes {
        out.push(hex[usize::from(byte >> 4)]);
        out.push(hex[usize::from(byte & 15)]);
    }
}

struct Temporary(PathBuf);

impl Temporary {
    fn write(dir: &Path, bytes: &[u8], mode: u32) -> Result<Self, PublishError> {
        let mut random = [0; 16];
        File::open("/dev/urandom")?.read_exact(&mut random)?;
        let path = dir.join(format!(".provision-{:032x}", u128::from_le_bytes(random)));
        let mut file = OpenOptions::new().write(true).create_new(true).mode(mode).open(&path)?;
        let temp = Self(path);
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(temp)
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn regular(path: &Path) -> Result<bool, PublishError> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_file() && meta.mode() & 0o022 == 0 => Ok(true),
        Ok(_) => Err(PublishError::UnsafePath),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn check_slot(slot: &Path, digest: &str, user: &[u8]) -> Result<File, PublishError> {
    let file = File::open(slot)?;
    if read_companion(&file, digest).map_err(PublishError::Refused)? != user {
        return Err(PublishError::Refused(Error::Companion));
    }
    Ok(file)
}

fn publish(
    target: &Publication<'_>,
    user: &[u8],
    protect: impl FnOnce(&str) -> Result<Vec<u8>, PublishError>,
) -> Result<(), PublishError> {
    let dir = std::path::absolute(target.directory)?;
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.mode() & 0o022 != 0 {
        return Err(PublishError::UnsafePath);
    }
    let lock = File::open(&dir)?;
    lock.try_lock().map_err(|e| match e {
        TryLockError::WouldBlock => PublishError::Busy,
        TryLockError::Error(e) => e.into(),
    })?;
    let vault = dir.join(VAULT_NAME);
    regular(&vault)?;
    let digest = companion_basename(user);
    let slot = dir.join(&digest);
    if !regular(&slot)? {
        let temp = Temporary::write(&dir, user, 0o400)?;
        // A hard link publishes the complete file without ever replacing a digest slot.
        fs::hard_link(&temp.0, &slot)?;
    }
    check_slot(&slot, &digest, user)?.sync_all()?;
    lock.sync_all()?;
    let sealed = protect(&digest)?;
    let temp = Temporary::write(&dir, &sealed, 0o600)?;
    let held = lock.metadata()?;
    let found = dir.symlink_metadata()?;
    if (held.dev(), held.ino()) != (found.dev(), found.ino()) || !regular(&slot)? {
        return Err(PublishError::UnsafePath);
    }
    check_slot(&slot, &digest, user)?;
    if target.cancelled.load(Ordering::Acquire) {
        return Err(PublishError::Cancelled);
    }
    fs::rename(&temp.0, vault)?;
    lock.sync_all().map_err(|e| PublishError::CommitUncertain(e.kind()))
}

#[cfg(test)]
#[test]
fn failures_after_companion_sync_do_not_switch_the_vault() {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};

    let user = super::tests::direct();
    let dir = std::env::temp_dir().join(format!("factotum-publication-{}", std::process::id()));
    fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
    let vault = dir.join(VAULT_NAME);
    fs::write(&vault, b"previous").unwrap();
    fs::set_permissions(&vault, fs::Permissions::from_mode(0o600)).unwrap();
    let slot = dir.join(companion_basename(&user));
    let cancelled = AtomicBool::new(false);
    let target = Publication {
        directory: &dir,
        passphrase: b"synthetic",
        now_unix: 0,
        cancelled: &cancelled,
    };
    let failed = publish(&target, &user, |digest| {
        assert_eq!(fs::read(dir.join(digest)).unwrap(), user);
        Err(PublishError::Io(ErrorKind::WriteZero))
    });
    assert_eq!(failed, Err(PublishError::Io(ErrorKind::WriteZero)));
    let aborted = publish(&target, &user, |_| {
        cancelled.store(true, Ordering::Release);
        Ok(b"candidate".to_vec())
    });
    assert_eq!(aborted, Err(PublishError::Cancelled));
    cancelled.store(false, Ordering::Release);
    let changed = publish(&target, &user, |_| {
        fs::remove_file(&slot)?;
        let mut altered = user.clone();
        altered[32] ^= 1;
        fs::write(&slot, altered)?;
        fs::set_permissions(&slot, fs::Permissions::from_mode(0o400))?;
        Ok(b"candidate".to_vec())
    });
    assert_eq!(changed, Err(PublishError::Refused(Error::Digest)));
    assert_eq!(fs::read(&vault).unwrap(), b"previous");
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    fs::remove_dir_all(dir).unwrap();
}
