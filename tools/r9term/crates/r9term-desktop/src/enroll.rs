//! Canonical offline enrollment import and the guided `enroll --name` flow.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};

use crypto::identity::ParsedCredential;
use r9term_proto::enrollment::{
    EnrollmentQr, HEADER_LEN, MAX_BUNDLE_LEN, MAX_URI_LEN, ParsedBundle, QrKind,
};
use zeroize::Zeroizing;

use crate::cli::EnrollOptions;
use crate::profile::{ClientIdentity, EnrolledProfile, ProfileError, ProfileStore, hex_encode};
use crate::session::{
    EnrolledLogin, SessionError, parse_dial_endpoint, validate_auth_domain, validate_remote_user,
};

/// A refused enrollment step.  Messages never include invitation bytes, PSKs
/// or client private keys.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnrollError {
    message: String,
}

impl EnrollError {
    pub(crate) fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }

    /// The human-readable reason.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for EnrollError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for EnrollError {}

impl From<ProfileError> for EnrollError {
    fn from(error: ProfileError) -> Self {
        Self::new(error.message().to_string())
    }
}

impl From<SessionError> for EnrollError {
    fn from(error: SessionError) -> Self {
        Self::new(error.message().to_string())
    }
}

/// The verified contents of a canonical offline enrollment file and its
/// verification QR.
#[derive(Clone, Eq, PartialEq)]
pub struct OfflineInvite {
    pub domain: String,
    pub root_kid: u16,
    pub root_issuer: [u8; 16],
    pub root_ed25519_pub: [u8; 32],
    pub user_cred: Vec<u8>,
    pub gateway_cred: Vec<u8>,
    pub endpoint: String,
    pub psk: Zeroizing<[u8; 32]>,
    pub server_pub: [u8; 32],
    pub sas_digits: u32,
    pub observed_epoch: u16,
    uid: u64,
    serial: u64,
    groups: Vec<u64>,
}

impl fmt::Debug for OfflineInvite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OfflineInvite")
            .field("domain", &self.domain)
            .field("root_kid", &self.root_kid)
            .field("root_issuer", &hex_encode(&self.root_issuer))
            .field("root_ed25519_pub", &hex_encode(&self.root_ed25519_pub))
            .field("user_cred", &hex_encode(&crypto::mac::blake3_hash(&self.user_cred)))
            .field("gateway_cred", &hex_encode(&crypto::mac::blake3_hash(&self.gateway_cred)))
            .field("endpoint", &self.endpoint)
            .field("psk", &"<redacted>")
            .field("server_pub", &hex_encode(&self.server_pub))
            .field("sas_digits", &self.sas_digits)
            .field("observed_epoch", &self.observed_epoch)
            .field("uid", &self.uid)
            .field("serial", &self.serial)
            .field("groups", &self.groups)
            .finish()
    }
}

impl OfflineInvite {
    /// The client credential's principal uid.
    pub fn uid(&self) -> u64 {
        self.uid
    }

    /// The client credential's serial.
    pub fn serial(&self) -> u64 {
        self.serial
    }

    /// The client credential's full-width granted groups.
    pub fn groups(&self) -> &[u64] {
        &self.groups
    }

    /// Parse the client credential without trusting it.
    pub fn user_credential(&self) -> Result<ParsedCredential, EnrollError> {
        ParsedCredential::from_bytes(&self.user_cred)
            .map_err(|error| EnrollError::new(format!("client credential refused: {error:?}")))
    }

    /// Parse the gateway credential without trusting it.
    pub fn gateway_credential(&self) -> Result<ParsedCredential, EnrollError> {
        ParsedCredential::from_bytes(&self.gateway_cred)
            .map_err(|error| EnrollError::new(format!("server credential refused: {error:?}")))
    }
}

fn read_bounded_file(path: &Path, max_len: usize, what: &str) -> Result<Vec<u8>, EnrollError> {
    let metadata =
        fs::symlink_metadata(path).map_err(|error| EnrollError::new(format!("{what}: {error}")))?;
    if !metadata.file_type().is_file() {
        return Err(EnrollError::new(format!("{what} is not a regular file")));
    }
    if metadata.len() > max_len as u64 {
        return Err(EnrollError::new(format!("{what} is too large")));
    }
    let file = File::open(path).map_err(|error| EnrollError::new(format!("{what}: {error}")))?;
    let mut raw = Vec::new();
    file.take((max_len + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|error| EnrollError::new(format!("{what} read: {error}")))?;
    if raw.len() > max_len {
        return Err(EnrollError::new(format!("{what} is too large")));
    }
    Ok(raw)
}

fn parse_qr_uri(uri: &str) -> Result<EnrollmentQr, EnrollError> {
    EnrollmentQr::from_uri(uri)
        .map_err(|error| EnrollError::new(format!("enrollment URI refused: {error:?}")))
}

fn parse_qr_file(path: &Path) -> Result<EnrollmentQr, EnrollError> {
    let raw = read_bounded_file(path, MAX_URI_LEN + 2, "enrollment QR file")?;
    if let Ok(text) = std::str::from_utf8(&raw) {
        let trimmed = text.trim();
        if !trimmed.is_empty()
            && (trimmed.starts_with("r9enroll://")
                || trimmed.bytes().all(|b| b.is_ascii_graphic() || b.is_ascii_whitespace()))
        {
            return parse_qr_uri(trimmed);
        }
    }
    EnrollmentQr::from_bytes(&raw)
        .map_err(|error| EnrollError::new(format!("enrollment QR refused: {error:?}")))
}

fn parse_qr_source(source: &str) -> Result<EnrollmentQr, EnrollError> {
    let source = source.trim();
    if source.is_empty() {
        return Err(EnrollError::new("no enrollment verification QR provided"));
    }
    let source = source
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .or_else(|| source.strip_prefix('\'').and_then(|value| value.strip_suffix('\'')))
        .unwrap_or(source);
    if source.starts_with("r9enroll://") {
        parse_qr_uri(source)
    } else {
        parse_qr_file(Path::new(source))
    }
}

fn parse_offline_bundle(
    qr: EnrollmentQr,
    bundle: &[u8],
    expected_domain: Option<&str>,
    expected_epoch: Option<u16>,
) -> Result<OfflineInvite, EnrollError> {
    let QrKind::OfflineFile { .. } = qr.kind() else {
        return Err(EnrollError::new(
            "online enrollment tickets are not supported; use an offline bundle",
        ));
    };
    if let Some(expected) = expected_domain
        && qr.domain() != expected
    {
        return Err(EnrollError::new("enrollment bundle is for another domain"));
    }
    validate_auth_domain(qr.domain())?;
    let endpoint = qr.gateway().to_string();
    let _ = parse_dial_endpoint(&endpoint)?;
    let parsed = ParsedBundle::from_bytes(bundle)
        .map_err(|error| EnrollError::new(format!("enrollment bundle refused: {error:?}")))?;
    qr.check_file_commitment(bundle)
        .map_err(|error| EnrollError::new(format!("enrollment bundle refused: {error:?}")))?;
    let root = *parsed.root();
    if root != *qr.anchor() {
        return Err(EnrollError::new("enrollment bundle root does not match verification QR"));
    }
    let (user_cred, gateway_cred) = parsed.credential_bytes();
    if bundle.len() != HEADER_LEN + user_cred.len() + gateway_cred.len() {
        return Err(EnrollError::new(
            "offline enrollment bundle carries a wrapped PSK without an online ticket token",
        ));
    }
    let bundle_epoch = parsed.epoch();
    let epoch = match expected_epoch {
        Some(0) => return Err(EnrollError::new("enrollment epoch must be non-zero")),
        Some(epoch) => {
            if bundle_epoch > epoch {
                return Err(EnrollError::new("enrollment bundle epoch is in the future"));
            }
            epoch
        }
        None => bundle_epoch,
    };
    let user_pub = parsed.user_credential().leaf().fields.static_x25519_pub;
    let gateway_pub = parsed.gateway_credential().leaf().fields.static_x25519_pub;
    if gateway_pub == [0u8; 32] {
        return Err(EnrollError::new("server credential binds an all-zero public key"));
    }
    let pair = crate::canonical::verify_pair(
        &root,
        user_cred,
        gateway_cred,
        &user_pub,
        &gateway_pub,
        epoch,
    )
    .map_err(EnrollError::new)?;
    let psk = Zeroizing::new([0u8; 32]);
    Ok(OfflineInvite {
        domain: qr.domain().to_string(),
        root_kid: root.key.kid.get(),
        root_issuer: *root.key.issuer_id.as_bytes(),
        root_ed25519_pub: root.key.ed25519_pub,
        user_cred: user_cred.to_vec(),
        gateway_cred: gateway_cred.to_vec(),
        endpoint,
        psk,
        server_pub: gateway_pub,
        sas_digits: qr.sas_digits(),
        observed_epoch: epoch,
        uid: pair.uid,
        serial: pair.user_serial,
        groups: pair.user_groups,
    })
}

/// Parse and verify a canonical offline enrollment QR URI against the
/// enrollment file at `bundle_path`.
pub fn parse_offline_invite(
    qr_uri: &str,
    bundle_path: &Path,
    expected_domain: Option<&str>,
    expected_epoch: Option<u16>,
) -> Result<OfflineInvite, EnrollError> {
    let qr = parse_qr_uri(qr_uri.trim())?;
    let bundle = read_bounded_file(bundle_path, MAX_BUNDLE_LEN, "enrollment bundle")?;
    parse_offline_bundle(qr, &bundle, expected_domain, expected_epoch)
}

/// Parse and verify a canonical offline enrollment QR URI against exact
/// enrollment file bytes.
pub fn parse_offline_invite_bytes(
    qr_uri: &str,
    bundle: &[u8],
    expected_domain: Option<&str>,
    expected_epoch: Option<u16>,
) -> Result<OfflineInvite, EnrollError> {
    let qr = parse_qr_uri(qr_uri.trim())?;
    parse_offline_bundle(qr, bundle, expected_domain, expected_epoch)
}

/// Build the validated enrolled login from a prepared identity and invite.
pub fn login_from_invite(
    identity: ClientIdentity,
    user: &str,
    invite: OfflineInvite,
) -> Result<EnrolledLogin, EnrollError> {
    let login = EnrolledLogin {
        client_static_secret: identity.static_secret,
        user_cred: invite.user_cred,
        gateway_cred: invite.gateway_cred,
        psk: invite.psk,
        server_pub: invite.server_pub,
        domain: invite.domain,
        uname: user.to_string(),
        endpoint: invite.endpoint,
        root_kid: invite.root_kid,
        root_issuer: invite.root_issuer,
        root_ed25519_pub: invite.root_ed25519_pub,
        observed_epoch: invite.observed_epoch,
    };
    login.verify()?;
    Ok(login)
}

fn format_sas(digits: u32) -> String {
    format!("{:03}-{:03}", digits / 1_000, digits % 1_000)
}

fn sas_confirmation_matches(answer: &str, digits: u32) -> bool {
    let answer = answer.trim();
    if answer.eq_ignore_ascii_case("y") || answer.eq_ignore_ascii_case("yes") {
        return true;
    }
    let normalized: String = answer.chars().filter(|ch| !matches!(ch, '-' | ' ')).collect();
    normalized == format!("{:06}", digits)
}

fn read_confirmation(
    input: &mut dyn BufRead,
    output: &mut dyn Write,
    prompt: &str,
) -> Result<Zeroizing<String>, EnrollError> {
    write!(output, "{prompt}").map_err(enroll_io)?;
    output.flush().map_err(enroll_io)?;
    let mut line = Zeroizing::new(String::new());
    let read = input.read_line(&mut line).map_err(enroll_io)?;
    if read == 0 {
        return Err(EnrollError::new("enrollment input ended before confirmation"));
    }
    Ok(line)
}

fn enroll_io(error: io::Error) -> EnrollError {
    EnrollError::new(format!("enrollment I/O: {error}"))
}

fn trim_path_quotes(text: &str) -> &str {
    let text = text.trim();
    text.strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .or_else(|| text.strip_prefix('\'').and_then(|value| value.strip_suffix('\'')))
        .unwrap_or(text)
}

/// Run the interactive `enroll --name` flow against a profile store.
pub fn enroll_interactive(
    options: &EnrollOptions,
    store: &ProfileStore,
    input: &mut dyn BufRead,
    output: &mut dyn Write,
) -> Result<EnrolledProfile, EnrollError> {
    validate_remote_user(&options.user)?;
    let identity = store.prepare_identity(&options.name)?;
    let public_hex = hex_encode(&identity.public_key);
    writeln!(output, "Client X25519 public key: {public_hex}").map_err(enroll_io)?;
    writeln!(
        output,
        "Run `meshsetup` on the Pi, give it this public key, then supply the offline R9ENROL file and the r9enroll:// verification QR."
    )
    .map_err(enroll_io)?;
    output.flush().map_err(enroll_io)?;

    let qr = if let Some(path) = &options.qr_file {
        parse_qr_file(Path::new(path))?
    } else {
        let line = read_confirmation(input, output, "Verification QR URI or QR file path: ")?;
        parse_qr_source(&line)?
    };
    let bundle_path: PathBuf = if let Some(path) = &options.bundle {
        PathBuf::from(path)
    } else {
        let line = read_confirmation(input, output, "Enrollment bundle file: ")?;
        PathBuf::from(trim_path_quotes(&line))
    };
    let bundle = read_bounded_file(&bundle_path, MAX_BUNDLE_LEN, "enrollment bundle")?;
    let invite =
        parse_offline_bundle(qr, &bundle, options.expected_domain.as_deref(), options.epoch)?;

    writeln!(
        output,
        "Domain: {}  user: {}  endpoint: {}",
        invite.domain, options.user, invite.endpoint
    )
    .map_err(enroll_io)?;
    writeln!(
        output,
        "Root: kid={} issuer={} key={}  uid={}  serial={}  groups={:?}",
        invite.root_kid,
        hex_encode(&invite.root_issuer),
        hex_encode(&invite.root_ed25519_pub),
        invite.uid(),
        invite.serial(),
        invite.groups()
    )
    .map_err(enroll_io)?;
    writeln!(output, "Server public key: {}", hex_encode(&invite.server_pub))
        .map_err(enroll_io)?;
    writeln!(output, "SAS: {}", format_sas(invite.sas_digits)).map_err(enroll_io)?;
    output.flush().map_err(enroll_io)?;

    if let Some(expected) = options.sas {
        if expected != invite.sas_digits {
            return Err(EnrollError::new("SAS confirmation did not match"));
        }
    } else {
        let prompt = format!(
            "Confirm SAS {} matches the Pi (enter SAS or 'yes'): ",
            format_sas(invite.sas_digits)
        );
        let answer = read_confirmation(input, output, &prompt)?;
        if !sas_confirmation_matches(&answer, invite.sas_digits) {
            return Err(EnrollError::new("SAS confirmation did not match"));
        }
    }

    let login = login_from_invite(identity, &options.user, invite)?;
    store.save_enrolled(&options.name, &login)?;
    writeln!(
        output,
        "Saved enrollment profile '{}' for {}@{} at {}.",
        options.name, login.uname, login.domain, login.endpoint
    )
    .map_err(enroll_io)?;
    output.flush().map_err(enroll_io)?;
    Ok(EnrolledProfile { name: options.name.clone(), login })
}
