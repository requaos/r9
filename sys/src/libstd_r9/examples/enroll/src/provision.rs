//! Protected import of a completed public `stage` selection.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

pub use factotum::vault::identity::provision::{
    PendingIdentity, Publication, PublishError, VAULT_NAME,
};
use factotum::vault::identity::{LoginVault, companion_basename};
use r9_enroll::OfflineFile;
use r9term_proto::enrollment::EnrollmentTrust;

#[derive(Debug, Eq, PartialEq)]
pub enum Error {
    Intake(io::ErrorKind),
    Publish(PublishError),
}

fn check_file(path: &Path, expected: &[u8]) -> io::Result<()> {
    let meta = path.symlink_metadata()?;
    if !meta.is_file() || meta.len() != expected.len() as u64 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut file = File::open(path)?;
    let mut buffer = [0; 4096];
    for chunk in expected.chunks(buffer.len()) {
        file.read_exact(&mut buffer[..chunk.len()])?;
        if &buffer[..chunk.len()] != chunk {
            return Err(io::ErrorKind::InvalidData.into());
        }
    }
    if file.read(&mut [0])? != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

/// Recheck both roles and the independent digits for every attempt. `staged` is
/// stable public input, never the authority for bytes, digest, key or identity.
pub fn provision(
    vault: &LoginVault,
    pending: &PendingIdentity,
    selection: &OfflineFile,
    sas: &str,
    staged: &Path,
    target: Publication<'_>,
) -> Result<(), Error> {
    let (domain, pin, crl, epoch_floor) = vault.enrollment_state();
    let trust = EnrollmentTrust {
        pin,
        crl,
        epoch_floor,
        now_unix: target.now_unix,
        user_x25519_pub: &pending.public_key(),
    };
    selection
        .with_verified_trust(domain, &trust, sas, |_, verified| {
            if !staged.symlink_metadata()?.is_dir() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            check_file(&staged.join("ready"), &[])?;
            let (user, gateway) = verified.credential_bytes();
            for bytes in [user, gateway] {
                check_file(&staged.join(companion_basename(bytes)), bytes)?;
            }
            Ok(vault.provision(pending, user, target))
        })
        .map_err(|e| Error::Intake(e.kind()))?
        .map_err(Error::Publish)
}
