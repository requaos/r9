//! Host-side canonical R9ENROL\0 file intake. No factotum, network or live identity writes.

#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use crypto::identity::{
    AuthorityKey, CertificateRef, CrlState, Domain, Principal, RootPin, Uid, VerifiedCrl,
    crl_total_len,
};
use crypto::mac::blake3_hash;
use r9term_proto::enrollment::{
    EnrollmentQr, EnrollmentTrust, ParsedBundle, QrKind, VerifiedEnrollment, bundle_total_len,
};

fn invalid(reason: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason.into())
}

fn refused(err: impl std::fmt::Debug) -> io::Error {
    invalid(format!("enrollment refused: {err:?}"))
}

pub fn hex32(hex: &str) -> io::Result<[u8; 32]> {
    if hex.len() != 64 || !hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return Err(invalid("expected 64 lowercase hex digits"));
    }
    let mut bytes = [0; 32];
    for (i, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).map_err(refused)?;
    }
    Ok(bytes)
}

fn valid_host(host: &str) -> bool {
    host.len() <= 253
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

pub fn check_dial(dial: &str) -> io::Result<()> {
    if let Some((host, port)) = dial.strip_prefix("tcp!").and_then(|s| s.split_once('!'))
        && valid_host(host)
        && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|p| p != 0)
    {
        return Ok(());
    }
    Err(invalid("expected tcp!host!port"))
}

fn read_frame<const N: usize>(
    mut input: impl Read,
    preflight: impl FnOnce(&[u8; N]) -> io::Result<usize>,
) -> io::Result<Vec<u8>> {
    let mut header = [0; N];
    input.read_exact(&mut header)?;
    let total = preflight(&header)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(total).map_err(io::Error::other)?;
    bytes.extend_from_slice(&header);
    bytes.resize(total, 0);
    input.read_exact(&mut bytes[N..])?;
    if input.read(&mut [0])? != 0 {
        return Err(invalid("trailing bytes"));
    }
    Ok(bytes)
}

/// The independently provisioned last accepted snapshot. Its publisher owns rollback protection.
pub struct Snapshot {
    domain: String,
    pin: RootPin,
    crl: CrlState,
    epoch_floor: u16,
    digest: [u8; 32],
    published_unix: u64,
}

impl Snapshot {
    pub fn read(trusted_record: impl Read, crl: impl Read) -> io::Result<Self> {
        let mut text = String::new();
        trusted_record.take(513).read_to_string(&mut text)?;
        if text.len() > 512 {
            return Err(invalid("oversized trust record"));
        }
        let fields: Vec<_> = text.split_ascii_whitespace().collect();
        let [domain, issuer, kid, key, floor, published, digest] = fields.as_slice() else {
            return Err(invalid(
                "expected domain issuer kid root_pub epoch_floor published_unix crl_hash",
            ));
        };
        if !valid_host(domain) {
            return Err(invalid("bad domain"));
        }
        let pin = RootPin {
            domain: Domain::from_name(domain),
            key: AuthorityKey {
                issuer_id: issuer.parse().map_err(refused)?,
                kid: kid.parse().map_err(refused)?,
                ed25519_pub: hex32(key)?,
            },
        };
        let epoch_floor = floor.parse().map_err(refused)?;
        let published = published.parse().map_err(refused)?;
        let bytes = read_frame(crl, |h| crl_total_len(h).map_err(refused))?;
        let digest = hex32(digest)?;
        if blake3_hash(&bytes) != digest {
            return Err(invalid("not the pinned CRL snapshot"));
        }
        let accepted = VerifiedCrl::verify(&bytes, &pin, published).map_err(refused)?;
        Ok(Self {
            domain: domain.to_string(),
            pin,
            crl: CrlState::restore(accepted),
            epoch_floor,
            digest,
            published_unix: published,
        })
    }

    /// Exact independently pinned publication; a later refresh has a distinct timestamp.
    pub fn publication(&self) -> (RootPin, [u8; 32], u64) {
        (self.pin, self.digest, self.published_unix)
    }

    pub fn domain(&self) -> &str {
        &self.domain
    }

    pub fn trust<'a>(&'a self, pending: &'a [u8; 32]) -> io::Result<EnrollmentTrust<'a>> {
        let now_unix =
            SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?.as_secs();
        Ok(EnrollmentTrust {
            pin: &self.pin,
            crl: &self.crl,
            now_unix,
            epoch_floor: self.epoch_floor,
            user_x25519_pub: pending,
        })
    }
}

/// One read of the picked file. A digest match alone is not authentication.
pub struct OfflineFile {
    scan: EnrollmentQr,
    bytes: Vec<u8>,
}

impl OfflineFile {
    pub fn read(uri: &str, input: impl Read) -> io::Result<Self> {
        let scan = EnrollmentQr::from_uri(uri).map_err(refused)?;
        let QrKind::OfflineFile { file_bytes, .. } = scan.kind() else {
            return Err(invalid("expected an offline verification QR"));
        };
        check_dial(scan.gateway())?;
        if !valid_host(scan.domain()) {
            return Err(invalid("bad domain"));
        }
        let bytes = read_frame(input, |h| {
            let total = bundle_total_len(h).map_err(refused)?;
            if total != *file_bytes as usize {
                return Err(invalid("QR length mismatch"));
            }
            Ok(total)
        })?;
        scan.check_file_commitment(&bytes).map_err(refused)?;
        Ok(Self { scan, bytes })
    }

    /// Supply the six independently compared digits. Drop the file on cancellation.
    pub fn with_verified<T>(
        &self,
        snapshot: &Snapshot,
        pending: &[u8; 32],
        sas: &str,
        consume: impl FnOnce(&EnrollmentQr, &VerifiedEnrollment<'_>) -> io::Result<T>,
    ) -> io::Result<T> {
        self.with_verified_trust(snapshot.domain(), &snapshot.trust(pending)?, sas, consume)
    }

    /// Verify the retained selection against the protected owner's current trust view.
    pub fn with_verified_trust<T>(
        &self,
        domain: &str,
        trust: &EnrollmentTrust<'_>,
        sas: &str,
        consume: impl FnOnce(&EnrollmentQr, &VerifiedEnrollment<'_>) -> io::Result<T>,
    ) -> io::Result<T> {
        if sas != format!("{:06}", self.scan.sas_digits()) {
            return Err(invalid("SAS mismatch or cancelled"));
        }
        if domain != self.scan.domain() {
            return Err(invalid("domain mismatch"));
        }
        let bundle = ParsedBundle::from_bytes(&self.bytes).map_err(refused)?;
        let verified = bundle.verify_offline(&self.scan, trust).map_err(refused)?;
        consume(&self.scan, &verified)
    }
}

pub struct Staged {
    pub uid: Uid,
    pub reference: CertificateRef,
    pub epoch: u16,
    pub user_digest: String,
    pub gateway_digest: String,
}

fn companion(dir: &Path, bytes: &[u8]) -> io::Result<String> {
    let digest: String = blake3_hash(bytes).iter().map(|b| format!("{b:02x}")).collect();
    let mut output = File::create_new(dir.join(&digest))?;
    output.write_all(bytes)?;
    output.sync_all()?;
    Ok(digest)
}

/// Only stage public companions under a trusted parent. Never replace an existing directory.
pub fn stage(verified: &VerifiedEnrollment<'_>, dir: &Path) -> io::Result<Staged> {
    let Principal::User(_, uid) = verified.user().principal() else {
        return Err(invalid("expected named user"));
    };
    let (user, gateway) = verified.credential_bytes();
    fs::create_dir(dir)?;
    let user_digest = companion(dir, user)?;
    let gateway_digest = companion(dir, gateway)?;
    // An interrupted attempt has no completion marker. Never recursively remove a replaceable path.
    File::create_new(dir.join("ready"))?;
    Ok(Staged {
        uid,
        reference: verified.user().leaf().fields.reference,
        epoch: verified.verified_at_epoch(),
        user_digest,
        gateway_digest,
    })
}
