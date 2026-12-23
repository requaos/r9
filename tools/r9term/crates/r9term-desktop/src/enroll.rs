//! Offline enrollment import and the guided `enroll --name` flow.

use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, Read, Write};
use std::path::Path;

use crypto::cert::{CertFlags, MeshCert, NoRevocations};
use crypto::userdir::ANON_UID;
use r9term_proto::qr_enroll::{
    QrEnrollmentInvite, QrError, R9_QR_URI_PREFIX, parse_qr_uri, verify_offline_invite,
};
use zeroize::{Zeroize, Zeroizing};

use crate::cli::EnrollOptions;
use crate::profile::{ClientIdentity, EnrolledProfile, ProfileError, ProfileStore, hex_encode};
use crate::session::{
    EnrolledLogin, SessionError, parse_dial_endpoint, validate_auth_domain, validate_remote_user,
};

const MAX_ENROLLMENT_FILE: usize = 64 * 1024;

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

impl From<QrError> for EnrollError {
    fn from(error: QrError) -> Self {
        Self::new(format!("enrollment bundle refused: {error:?}"))
    }
}

/// The verified contents of an offline `R9QR1` invitation.
#[derive(Clone, Eq, PartialEq)]
pub struct OfflineInvite {
    pub domain: String,
    pub ca_kid: u16,
    pub ca_ed25519_pub: [u8; 32],
    pub client_cert: MeshCert,
    pub edge_cert: MeshCert,
    pub endpoint: String,
    pub psk: Zeroizing<[u8; 32]>,
    pub server_pub: [u8; 32],
    pub sas_digits: u32,
    pub observed_epoch: u16,
}

impl fmt::Debug for OfflineInvite {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OfflineInvite")
            .field("domain", &self.domain)
            .field("ca_kid", &self.ca_kid)
            .field("ca_ed25519_pub", &hex_encode(&self.ca_ed25519_pub))
            .field("client_cert", &"MeshCert")
            .field("edge_cert", &"MeshCert")
            .field("endpoint", &self.endpoint)
            .field("psk", &"<redacted>")
            .field("server_pub", &hex_encode(&self.server_pub))
            .field("sas_digits", &self.sas_digits)
            .field("observed_epoch", &self.observed_epoch)
            .finish()
    }
}

impl OfflineInvite {
    /// The client certificate's principal uid.
    pub fn uid(&self) -> u32 {
        self.client_cert.principal_uid()
    }

    /// The client certificate's serial.
    pub fn serial(&self) -> u32 {
        self.client_cert.serial_id()
    }

    /// The client certificate's group mask.
    pub fn groups(&self) -> u64 {
        self.client_cert.groups_mask()
    }
}

/// Parse and verify an offline invitation URI.
///
/// The epoch defaults to the certificates' validity start when the caller
/// does not pin one; the offline bundle carries no live CRL, so local
/// verification uses an empty revocation view and the server enforces its
/// own CRL during the handshake.
pub fn parse_offline_invite(
    uri: &str,
    expected_domain: Option<&str>,
    expected_epoch: Option<u16>,
) -> Result<OfflineInvite, EnrollError> {
    let invite = parse_qr_uri(uri)
        .map_err(|error| EnrollError::new(format!("enrollment URI refused: {error:?}")))?;
    let QrEnrollmentInvite::OfflineBundle { domain, user_cert, edge_cert, edge_dial, .. } = &invite
    else {
        return Err(EnrollError::new(
            "online enrollment tickets are not supported; use an offline bundle",
        ));
    };
    if let Some(expected) = expected_domain
        && domain != expected
    {
        return Err(EnrollError::new("enrollment bundle is for another domain"));
    }
    validate_auth_domain(domain)?;
    if user_cert.cert_flags != (CertFlags::NODE | CertFlags::USER) {
        return Err(EnrollError::new("client certificate must carry NODE | USER roles"));
    }
    if edge_cert.cert_flags != CertFlags::NODE {
        return Err(EnrollError::new("server certificate must carry the NODE role"));
    }
    let uid = user_cert.principal_uid();
    if uid == 0 || uid == ANON_UID {
        return Err(EnrollError::new("client certificate carries a reserved principal uid"));
    }
    if user_cert.serial_id() == 0 {
        return Err(EnrollError::new("client certificate carries a zero serial"));
    }
    let epoch = match expected_epoch {
        Some(epoch) => epoch,
        None => user_cert.valid_from_epoch().max(edge_cert.valid_from_epoch()).max(1),
    };
    if epoch == 0 {
        return Err(EnrollError::new("enrollment epoch must be non-zero"));
    }
    let _verified = verify_offline_invite(&invite, &NoRevocations, epoch)?;
    let _endpoint = parse_dial_endpoint(edge_dial)?;

    let QrEnrollmentInvite::OfflineBundle {
        domain,
        ca_kid,
        ca_ed25519_pub,
        user_cert,
        edge_cert,
        edge_dial,
        sas_digits,
        domain_psk,
    } = invite
    else {
        unreachable!("checked offline bundle")
    };
    let mut raw_psk = domain_psk.unwrap_or([0u8; 32]);
    let psk = Zeroizing::new(raw_psk);
    raw_psk.zeroize();
    let server_pub = edge_cert.static_x25519_pub;
    if server_pub == [0u8; 32] {
        return Err(EnrollError::new("server certificate binds an all-zero public key"));
    }
    Ok(OfflineInvite {
        domain,
        ca_kid,
        ca_ed25519_pub,
        client_cert: user_cert,
        edge_cert,
        endpoint: edge_dial,
        psk,
        server_pub,
        sas_digits,
        observed_epoch: epoch,
    })
}

fn parse_file_invite(
    path: &Path,
    expected_domain: Option<&str>,
    expected_epoch: Option<u16>,
) -> Result<OfflineInvite, EnrollError> {
    let file =
        File::open(path).map_err(|error| EnrollError::new(format!("enrollment file: {error}")))?;
    let mut raw = Zeroizing::new(Vec::new());
    file.take((MAX_ENROLLMENT_FILE + 1) as u64)
        .read_to_end(&mut raw)
        .map_err(|error| EnrollError::new(format!("enrollment file read: {error}")))?;
    if raw.len() > MAX_ENROLLMENT_FILE {
        return Err(EnrollError::new("enrollment file is too large"));
    }
    let text =
        std::str::from_utf8(&raw).map_err(|_| EnrollError::new("enrollment file is not UTF-8"))?;
    parse_offline_invite(text.trim(), expected_domain, expected_epoch)
}

fn parse_invite_source(
    source: &str,
    expected_domain: Option<&str>,
    expected_epoch: Option<u16>,
) -> Result<OfflineInvite, EnrollError> {
    let source = source.trim();
    if source.is_empty() {
        return Err(EnrollError::new("no enrollment URI provided"));
    }
    if source.starts_with(R9_QR_URI_PREFIX) || source.starts_with("r9enroll://") {
        return parse_offline_invite(source, expected_domain, expected_epoch);
    }
    let source = source
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .or_else(|| source.strip_prefix('\'').and_then(|value| value.strip_suffix('\'')))
        .unwrap_or(source);
    parse_file_invite(Path::new(source), expected_domain, expected_epoch)
}

/// Build the validated enrolled login from a prepared identity and invite.
pub fn login_from_invite(
    identity: ClientIdentity,
    user: &str,
    invite: OfflineInvite,
) -> Result<EnrolledLogin, EnrollError> {
    let login = EnrolledLogin {
        client_static_secret: identity.static_secret,
        client_cert: invite.client_cert,
        edge_cert: invite.edge_cert,
        psk: invite.psk,
        server_pub: invite.server_pub,
        domain: invite.domain,
        uname: user.to_string(),
        endpoint: invite.endpoint,
        ca_kid: invite.ca_kid,
        ca_ed25519_pub: invite.ca_ed25519_pub,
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
        "Run `meshsetup` on the Pi, give it this public key, then paste the r9enroll://v1/... URI or a file path."
    )
    .map_err(enroll_io)?;
    output.flush().map_err(enroll_io)?;

    let invite = if let Some(path) = &options.uri_file {
        parse_file_invite(Path::new(path), options.expected_domain.as_deref(), options.epoch)?
    } else {
        let line = read_confirmation(input, output, "Enrollment URI or file path: ")?;
        let source = line.trim();
        let source = source
            .strip_prefix('"')
            .and_then(|value| value.strip_suffix('"'))
            .or_else(|| source.strip_prefix('\'').and_then(|value| value.strip_suffix('\'')))
            .unwrap_or(source);
        parse_invite_source(source, options.expected_domain.as_deref(), options.epoch)?
    };

    writeln!(
        output,
        "Domain: {}  user: {}  endpoint: {}",
        invite.domain, options.user, invite.endpoint
    )
    .map_err(enroll_io)?;
    writeln!(
        output,
        "Server public key: {}  uid: {}  serial: {}  groups: 0x{:016x}",
        hex_encode(&invite.server_pub),
        invite.uid(),
        invite.serial(),
        invite.groups()
    )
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
